//! Free-text task search shared by the CLI, REST API, MCP server and web UI
//! (DEV-167).
//!
//! A query is split into terms that must all match, in any order and in any
//! searched field:
//!
//! - `login redirect` matches tasks containing both words anywhere.
//! - `"login redirect"` matches the exact phrase.
//! - `-oauth` excludes tasks containing `oauth` (also `-"two words"`).
//!
//! - `/fix(es|ed)? #\d+/` is a regular expression (DEV-197), matched
//!   case-insensitively against the original text of each field. It runs to
//!   the first `/` followed by a space or the end, so it may contain spaces;
//!   write `(?-i)` to make it case-sensitive.
//! - `title:login`, `comment:"needs repro"` or `desc:/oauth2?/` limit a term
//!   to one field (id, title, subtitle, desc/description, criteria/acceptance,
//!   tag(s), ref(s)/reference(s), comment(s)); `-title:draft` excludes.
//!   A full task ID after `id:` (`id:STD-12`) matches that ID only, not
//!   STD-120; partial IDs (`id:STD`) still match as text. A comma list
//!   (`id:STD-12,STD-14`) matches any of its IDs (DEV-1627).
//!
//! Matching ignores case and common Latin accents (`uber` finds `über`), and
//! keeps the old substring behaviour (`redir` finds `redirect`, `ATLS-2` finds
//! the task ID). Patterns use the Rust `regex` syntax, which always runs in
//! linear time.
//!
//! Words of four or more letters also tolerate typos: one edit, or two from
//! eight letters (`redirct` finds `redirect`). Only a word that no searched
//! task contains does (DEV-2290): once one has `hint`, also inside a longer
//! word, `hint` no longer finds `into`. Each word is decided on its own, a
//! `title:` word by the titles, over the tasks that pass every other filter
//! and exclusion, so [`SearchQuery::scores`] takes them all at once.
//! Exclusions, phrases, regular expressions and words with digits or symbols
//! never tolerate typos.
//!
//! Every match carries a score, so callers can order results by relevance:
//! an exact ID beats an exact title, then a title starting with the query,
//! then matches in the title, subtitle, description and acceptance criteria,
//! tags, and references or comments. Within a field a whole word beats a
//! prefix, an infix or a typo.

mod excerpts;

pub use excerpts::{TextMatch, TextMatches};

use crate::storage::task_row::References;
use crate::types::{TaskComment, live_comments};
#[cfg(feature = "parallel")]
use rayon::prelude::*;

/// The fields a task is searched in, with how much a match in each counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Id,
    Title,
    Tag,
    Subtitle,
    Description,
    AcceptanceCriteria,
    Reference,
    Comment,
}

impl Field {
    fn weight(self) -> u32 {
        match self {
            Field::Id => 10,
            Field::Title => 8,
            Field::Subtitle => 5,
            Field::Description | Field::AcceptanceCriteria => 3,
            Field::Tag => 2,
            Field::Reference | Field::Comment => 1,
        }
    }
}

/// How closely a term matched a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Strength {
    Typo = 1,
    Infix = 2,
    Prefix = 3,
    Word = 4,
}

/// Extra score when the whole query is a task's exact ID.
const EXACT_ID_BONUS: u32 = 1_000;
/// Extra score when the whole query is a task's exact title, or how it starts.
const EXACT_TITLE_BONUS: u32 = 500;
const TITLE_PREFIX_BONUS: u32 = 200;

/// Longest regular expression a search accepts.
const MAX_PATTERN_CHARS: usize = 512;
/// Compiled-size limit for a search pattern (bytes of program and DFA cache).
const PATTERN_SIZE_LIMIT: usize = 1 << 20;

#[derive(Clone, Debug)]
enum Matcher {
    /// Folded text, matched as a substring, or with typos when no task has it.
    Word(String),
    /// Folded text with whitespace collapsed to single spaces.
    Phrase(String),
    Regex(regex::Regex),
    /// Folded text that must equal the whole field: a full task ID after
    /// `id:` (DEV-662), so `id:STD-12` does not also find STD-120.
    Exact(String),
}

#[derive(Clone, Debug)]
struct Term {
    /// Any of these must match: several for a comma list after `id:`, else one.
    matchers: Vec<Matcher>,
    negated: bool,
    /// Limits the term to these fields (`title:`, `comment:` and so on).
    scope: Option<&'static [Field]>,
}

impl Term {
    fn searches(&self, field: Field) -> bool {
        self.scope.is_none_or(|scope| scope.contains(&field))
    }

    /// Whether it searches what a task's row leaves in its file.
    fn searches_texts(&self) -> bool {
        self.searches(Field::Description) || self.searches(Field::Comment)
    }
}

/// A parsed free-text query.
#[derive(Clone, Debug, Default)]
pub struct SearchQuery {
    terms: Vec<Term>,
    /// The whole query, folded, for the exact-ID bonus.
    whole: String,
    /// Full task IDs of `id:A,B` lists that are not excluded, as typed.
    listed_ids: Vec<String>,
}

/// The searchable text of one task. Borrowed, so stored tasks and API task
/// objects can both be scored without copying.
pub struct SearchDocument<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub description: Option<&'a str>,
    pub tags: &'a [String],
    pub acceptance_criteria: &'a [String],
    pub comments: &'a [TaskComment],
    pub references: References<'a>,
    /// Earlier IDs of a moved task (DEV-183): searching an old ID finds it.
    pub moved_from: &'a [String],
    /// The task's file when `description` and `comments` are not in memory
    /// (DEV-2441): read while the task is scored, and only when a term
    /// searches them.
    pub file: Option<&'a std::path::Path>,
}

impl SearchDocument<'_> {
    /// `work` on the document with every text that `terms` search.
    fn with_texts<R>(&self, terms: &[&Term], work: impl FnOnce(&SearchDocument<'_>) -> R) -> R {
        self.with_texts_if(terms, |_| true, work)
    }

    /// [`Self::with_texts`], but without the description and comments when
    /// `wanted` says no to the content of the task's file.
    fn with_texts_if<R>(&self, terms: &[&Term], wanted: impl FnOnce(&str) -> bool, work: impl FnOnce(&SearchDocument<'_>) -> R) -> R {
        let missing = self.file.filter(|_| terms.iter().any(|term| term.searches_texts()));
        match missing.and_then(|file| crate::storage::search::StorageSearch::load_once_if(file, wanted)) {
            Some(task) => work(&SearchDocument { description: task.description.as_deref(), comments: &task.comments, file: None, ..*self }),
            None => work(self),
        }
    }
}

/// Whether any of `terms` can match, without typos, in the description or a
/// comment of the task file with this `content`; false only when none can, so
/// a search parses the few files that hold its words. YAML may write a text
/// other than it is: a backslash escapes, `'` is doubled between single
/// quotes, and a long text wraps, but only at spaces.
fn may_match_texts(terms: &[&Term], content: &str) -> bool {
    if content.contains('\\') {
        return true;
    }
    let folded = fold(content);
    let has = |word: &str| word.contains('\'') || folded.contains(word);
    terms.iter().filter(|term| term.searches_texts()).flat_map(|term| &term.matchers).any(|matcher| match matcher {
        Matcher::Word(text) | Matcher::Phrase(text) => text.split_whitespace().all(has),
        Matcher::Regex(_) | Matcher::Exact(_) => true,
    })
}

/// Tasks that can be searched: stored tasks (CLI, storage filter) and API
/// task objects (REST, MCP) expose the same text.
pub trait Searchable {
    fn search_document<'a>(&'a self, id: &'a str) -> SearchDocument<'a>;
}

impl Searchable for crate::storage::task::Task {
    fn search_document<'a>(&'a self, id: &'a str) -> SearchDocument<'a> {
        SearchDocument {
            id,
            title: &self.title,
            subtitle: self.subtitle.as_deref(),
            description: self.description.as_deref(),
            tags: &self.tags,
            acceptance_criteria: &self.acceptance_criteria,
            comments: &self.comments,
            references: References::Whole(&self.references),
            moved_from: &self.moved_from,
            file: None,
        }
    }
}

impl Searchable for crate::storage::task_row::TaskRow {
    fn search_document<'a>(&'a self, id: &'a str) -> SearchDocument<'a> {
        SearchDocument {
            id,
            title: &self.title,
            subtitle: self.subtitle.as_deref(),
            description: None,
            tags: &self.tags,
            acceptance_criteria: &self.acceptance_criteria,
            comments: &[],
            references: References::Row(&self.references),
            moved_from: &self.moved_from,
            file: Some(&self.path),
        }
    }
}

impl Searchable for crate::api_types::TaskDTO {
    fn search_document<'a>(&'a self, id: &'a str) -> SearchDocument<'a> {
        SearchDocument {
            id,
            title: &self.title,
            subtitle: self.subtitle.as_deref(),
            description: self.description.as_deref(),
            tags: &self.tags,
            acceptance_criteria: &self.acceptance_criteria,
            comments: &self.comments,
            references: References::Whole(&self.references),
            moved_from: &self.moved_from,
            file: None,
        }
    }
}

impl SearchQuery {
    /// Parse a query, treating an invalid regular expression as plain text.
    /// Entry points validate with [`SearchQuery::try_parse`] first, so users
    /// see the error instead.
    pub fn parse(raw: &str) -> Self {
        Self::parse_with(raw, false).unwrap_or_default()
    }

    /// Parse a query, rejecting invalid or oversized regular expressions.
    pub fn try_parse(raw: &str) -> Result<Self, String> {
        Self::parse_with(raw, true)
    }

    /// Check a query without keeping it: the error explains a bad pattern.
    pub fn validate(raw: &str) -> Result<(), String> {
        Self::try_parse(raw).map(|_| ())
    }

    fn parse_with(raw: &str, strict: bool) -> Result<Self, String> {
        let chars: Vec<char> = raw.chars().collect();
        let mut terms = Vec::new();
        let mut listed_ids: Vec<String> = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            if chars[i].is_whitespace() {
                i += 1;
                continue;
            }
            // `-word`, `-"phrase"`, `-/regex/` and `-title:x` exclude; a lone
            // or doubled dash is text.
            let negated = chars[i] == '-' && chars.get(i + 1).is_some_and(|&next| next == '"' || next == '/' || next.is_alphanumeric());
            if negated {
                i += 1;
            }
            let scope = scope_prefix(&chars, i).map(|(fields, len)| {
                i += len;
                fields
            });
            let (matcher, next) = read_value(&chars, i, strict)?;
            let value = i..next;
            i = next;
            let Some(matcher) = matcher else {
                continue;
            };
            let matchers = match matcher {
                Matcher::Word(word) if scope == Some(ID_SCOPE) => {
                    let typed: String = chars[value].iter().collect();
                    let parts: Vec<&str> = typed.split(',').filter(|part| !part.is_empty()).collect();
                    if !typed.contains(',') || parts.is_empty() {
                        // Only commas: text that no ID contains, not an empty
                        // term, which would match every task.
                        vec![id_matcher(word)]
                    } else {
                        for part in parts.iter().filter(|part| !negated && is_full_id(&fold(part))) {
                            if !listed_ids.iter().any(|known| fold(known) == fold(part)) {
                                listed_ids.push((*part).to_string());
                            }
                        }
                        parts.into_iter().map(|part| id_matcher(fold(part))).collect()
                    }
                }
                Matcher::Phrase(text) if scope == Some(ID_SCOPE) && is_full_id(&text) => vec![Matcher::Exact(text)],
                other => vec![other],
            };
            terms.push(Term { matchers, negated, scope });
        }
        Ok(Self { terms, whole: fold(raw.trim()), listed_ids })
    }

    /// True when the query has nothing to match (blank or only quotes).
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Whether a term is a quoted phrase or a regular expression.
    pub fn has_phrase_or_pattern(&self) -> bool {
        self.terms.iter().flat_map(|term| &term.matchers).any(|matcher| matches!(matcher, Matcher::Phrase(_) | Matcher::Regex(_)))
    }

    /// The full task IDs asked for in `id:A,B` lists, as typed and each once,
    /// so a caller can name those that don't exist (DEV-1627).
    pub fn listed_ids(&self) -> &[String] {
        &self.listed_ids
    }

    /// Whether the query is one word that may match in any field: not
    /// excluded, not limited to a field.
    pub fn is_plain_word(&self) -> bool {
        matches!(self.terms.as_slice(), [Term { matchers, negated: false, scope: None }] if matches!(matchers.as_slice(), [Matcher::Word(_)]))
    }

    /// Whether the query is one excluded term limited to a field, such as
    /// `-title:draft`.
    pub fn is_excluded_field_term(&self) -> bool {
        matches!(self.terms.as_slice(), [Term { negated: true, scope: Some(_), .. }])
    }

    /// The words that may match in any field, folded, excluded ones included:
    /// no phrases, regular expressions or `title:` terms.
    pub fn unscoped_words(&self) -> impl Iterator<Item = &str> {
        self.terms.iter().filter(|term| term.scope.is_none()).flat_map(|term| &term.matchers).filter_map(|matcher| match matcher {
            Matcher::Word(word) => Some(word.as_str()),
            _ => None,
        })
    }

    /// Whether a term that must match may match in any field, so that a
    /// comment can bring in a task nobody searched the comments for.
    pub fn searches_every_field(&self) -> bool {
        self.terms.iter().any(|term| !term.negated && term.scope.is_none())
    }

    /// How many of the tasks this query found would not match without their
    /// comments (DEV-2291). The comments still count for which words tolerate
    /// typos.
    pub fn count_only_in_comments(&self, found: &[SearchDocument<'_>]) -> usize {
        let tolerant = self.tolerant_words(&map_docs(found, |doc| self.exact_points(doc)));
        let without_comments = map_docs(found, |doc| {
            doc.with_texts(&self.terms.iter().collect::<Vec<_>>(), |doc| {
                let doc = SearchDocument { comments: &[], ..*doc };
                self.total(&doc, &self.exact_points(&doc)?, &tolerant)
            })
        });
        without_comments.iter().filter(|score| score.is_none()).count()
    }

    /// Whether the whole query is the task's ID, or one it had before a move.
    pub fn is_exact_id(&self, doc: &SearchDocument<'_>) -> bool {
        !self.whole.is_empty() && (fold(doc.id) == self.whole || doc.moved_from.iter().any(|old| fold(old) == self.whole))
    }

    /// Relevance of one task searched alone, or `None` when it does not match.
    pub fn score(&self, doc: &SearchDocument<'_>) -> Option<u32> {
        self.scores(std::slice::from_ref(doc)).pop().flatten()
    }

    /// Relevance of each searched task for this query, or `None` for one that
    /// does not match. An empty query matches everything with a score of 0.
    /// `docs` are all the tasks searched: whether a word tolerates typos
    /// depends on them.
    pub fn scores(&self, docs: &[SearchDocument<'_>]) -> Vec<Option<u32>> {
        if self.terms.is_empty() {
            return vec![Some(0); docs.len()];
        }
        let exact = map_docs(docs, |doc| self.exact_points(doc));
        let tolerant = self.tolerant_words(&exact);
        let rows: Vec<_> = docs.iter().zip(exact).collect();
        map_docs(&rows, |(doc, exact)| self.total(doc, exact.as_ref()?, &tolerant))
    }

    /// Keep the rows whose task matches; `rows` are all the tasks searched.
    pub fn retain_matching<R>(&self, rows: &mut Vec<R>, document: impl for<'a> Fn(&'a R) -> SearchDocument<'a>) {
        if self.terms.is_empty() {
            return;
        }
        let mut scores = self.scores(&rows.iter().map(document).collect::<Vec<_>>()).into_iter();
        rows.retain(|_| scores.next().flatten().is_some());
    }

    /// What each matcher of each term earns without typos, or `None` for a
    /// task with an excluded term.
    fn exact_points(&self, doc: &SearchDocument<'_>) -> Option<Vec<Vec<Option<u32>>>> {
        let terms: Vec<_> = self.terms.iter().collect();
        let points: Vec<Vec<Option<u32>>> = doc.with_texts_if(
            &terms,
            |content| may_match_texts(&terms, content),
            |doc| {
                let fields = folded_fields(doc, &terms);
                terms.iter().map(|term| term.matchers.iter().map(|matcher| exact_score(matcher, term, &fields)).collect()).collect()
            },
        );
        let excluded = self.terms.iter().zip(&points).any(|(term, points)| term.negated && points.iter().any(Option::is_some));
        (!excluded).then_some(points)
    }

    /// Which matchers of each term tolerate typos: words that none of the
    /// searched tasks contains, by their [`Self::exact_points`].
    fn tolerant_words(&self, exact: &[Option<Vec<Vec<Option<u32>>>>]) -> Vec<Vec<bool>> {
        let tolerant = |(t, term): (usize, &Term)| {
            let found = |m: usize| exact.iter().flatten().any(|points| points[t][m].is_some());
            term.matchers.iter().enumerate().map(|(m, matcher)| !term.negated && matcher.typo_budget().is_some() && !found(m)).collect()
        };
        self.terms.iter().enumerate().map(tolerant).collect()
    }

    /// The task's score from its `exact` points, with typos for the words
    /// that are `tolerant`.
    fn total(&self, doc: &SearchDocument<'_>, exact: &[Vec<Option<u32>>], tolerant: &[Vec<bool>]) -> Option<u32> {
        let mut total = 0;
        let mut with_typos = Vec::new();
        for ((term, exact), tolerant) in self.terms.iter().zip(exact).zip(tolerant).filter(|((term, _), _)| !term.negated) {
            match exact.iter().flatten().max() {
                Some(points) => total += points,
                None if tolerant.contains(&true) => with_typos.push((term, tolerant)),
                None => return None,
            }
        }
        if !with_typos.is_empty() {
            let terms: Vec<_> = with_typos.iter().map(|(term, _)| *term).collect();
            total += doc.with_texts(&terms, |doc| {
                let fields = folded_fields(doc, &terms);
                let best = |(term, tolerant): &(&Term, &Vec<bool>)| {
                    let words = term.matchers.iter().zip(*tolerant).filter(|(_, tolerant)| **tolerant);
                    words.filter_map(|(matcher, _)| typo_score(matcher, term, &fields)).max()
                };
                with_typos.iter().map(best).sum::<Option<u32>>()
            })?;
        }
        if !self.whole.is_empty() {
            if self.is_exact_id(doc) {
                total += EXACT_ID_BONUS;
            }
            let title = collapse_whitespace(&fold(doc.title));
            let whole = collapse_whitespace(&self.whole);
            if title == whole {
                total += EXACT_TITLE_BONUS;
            } else if title.starts_with(&whole) {
                total += TITLE_PREFIX_BONUS;
            }
        }
        Some(total)
    }
}

/// `work` on each item, on several threads where the build has them.
fn map_docs<D: Sync, R: Send>(docs: &[D], work: impl Fn(&D) -> R + Sync + Send) -> Vec<R> {
    #[cfg(feature = "parallel")]
    if docs.len() > 1 {
        return docs.par_iter().map(work).collect();
    }
    docs.iter().map(work).collect()
}

impl Matcher {
    /// The edits a word tolerates; `None` for anything matched exactly.
    fn typo_budget(&self) -> Option<usize> {
        match self {
            Matcher::Word(text) => typo_budget(text),
            _ => None,
        }
    }
}

const ID_SCOPE: &[Field] = &[Field::Id];

/// Whether folded text is a whole task ID such as `std-12`: a project
/// prefix, a dash and a number.
fn is_full_id(text: &str) -> bool {
    text.split_once('-').is_some_and(|(prefix, number)| {
        !prefix.is_empty() && prefix.chars().all(char::is_alphanumeric) && !number.is_empty() && number.chars().all(|c| c.is_ascii_digit())
    })
}

/// The matcher of one folded value after `id:`: a full ID matches only itself.
fn id_matcher(text: String) -> Matcher {
    if is_full_id(&text) { Matcher::Exact(text) } else { Matcher::Word(text) }
}

/// A field prefix such as `title:` at `start`, with its length including the
/// colon. Unknown names (`status:todo`, `http://`) stay ordinary text.
fn scope_prefix(chars: &[char], start: usize) -> Option<(&'static [Field], usize)> {
    let name_len = chars[start..].iter().take_while(|c| c.is_ascii_alphabetic()).count();
    let colon = start + name_len;
    if name_len == 0 || chars.get(colon) != Some(&':') {
        return None;
    }
    // The value must follow directly: `title: x` is two plain words.
    if chars.get(colon + 1).is_none_or(|c| c.is_whitespace()) {
        return None;
    }
    let name: String = chars[start..colon].iter().collect::<String>().to_ascii_lowercase();
    let fields: &'static [Field] = match name.as_str() {
        "id" => ID_SCOPE,
        "title" => &[Field::Title],
        // What a list row shows of a task (DEV-2512).
        "name" => &[Field::Id, Field::Title],
        "subtitle" => &[Field::Subtitle],
        "desc" | "description" => &[Field::Description],
        "criteria" | "acceptance" => &[Field::AcceptanceCriteria],
        "tag" | "tags" => &[Field::Tag],
        "ref" | "refs" | "reference" | "references" => &[Field::Reference],
        "comment" | "comments" => &[Field::Comment],
        _ => return None,
    };
    Some((fields, name_len + 1))
}

/// Read one value at `start`: a quoted phrase, a `/regex/` or a word. Returns
/// the matcher (none for blank input) and the index after the value.
fn read_value(chars: &[char], start: usize, strict: bool) -> Result<(Option<Matcher>, usize), String> {
    if chars.get(start) == Some(&'"') {
        let end = chars[start + 1..].iter().position(|&c| c == '"').map_or(chars.len(), |offset| start + 1 + offset);
        let text: String = chars[start + 1..end].iter().collect();
        let phrase = collapse_whitespace(&fold(&text));
        let matcher = (!phrase.is_empty()).then_some(Matcher::Phrase(phrase));
        return Ok((matcher, (end + 1).min(chars.len())));
    }
    // A pattern starts right after the slash: `/ x/` and stray slashes are text.
    if chars.get(start) == Some(&'/')
        && chars.get(start + 1).is_some_and(|c| !c.is_whitespace())
        && let Some(close) = regex_end(chars, start)
    {
        let pattern: String = chars[start + 1..close].iter().collect::<String>().replace("\\/", "/");
        match compile_pattern(&pattern) {
            Ok(regex) => return Ok((Some(Matcher::Regex(regex)), close + 1)),
            Err(error) if strict => return Err(error),
            // Lenient parsing searches for the text as typed.
            Err(_) => {}
        }
    }
    let end = chars[start..].iter().position(|c| c.is_whitespace()).map_or(chars.len(), |offset| start + offset);
    let word = fold(&chars[start..end].iter().collect::<String>());
    Ok(((!word.is_empty()).then_some(Matcher::Word(word)), end))
}

/// Index of the `/` closing a pattern that opens at `start`: the first
/// unescaped `/` followed by whitespace or the end. `None` for a lone `/`,
/// `//` or text without a closing slash, which stay plain words.
fn regex_end(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            '/' if chars.get(i + 1).is_none_or(|c| c.is_whitespace()) => {
                return (i > start + 1).then_some(i);
            }
            _ => i += 1,
        }
    }
    None
}

fn compile_pattern(pattern: &str) -> Result<regex::Regex, String> {
    if pattern.chars().count() > MAX_PATTERN_CHARS {
        return Err(format!("Search pattern is too long (max {MAX_PATTERN_CHARS} characters)"));
    }
    regex::RegexBuilder::new(pattern).case_insensitive(true).size_limit(PATTERN_SIZE_LIMIT).dfa_size_limit(PATTERN_SIZE_LIMIT).build().map_err(|error| {
        // The library's message spans several lines with a caret marker;
        // its last line names the problem.
        let detail = error.to_string();
        let reason = detail.lines().last().unwrap_or("invalid pattern").trim();
        let reason = reason.strip_prefix("error: ").unwrap_or(reason);
        format!("Invalid search pattern /{pattern}/: {reason}")
    })
}

/// Lowercase text with common Latin accents removed, also those stored as
/// combining marks after their letter (DEV-1865), and whitespace runs kept
/// as-is (phrase matching collapses them separately). Marks on letters outside
/// Latin stay: `й` is another letter than `и`.
pub fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        push_folded(&mut out, c);
    }
    out
}

/// Add the next character of a text to its folded form.
fn push_folded(out: &mut String, c: char) {
    for lower in c.to_lowercase() {
        match fold_accent(lower) {
            Some(plain) => out.push_str(plain),
            None if is_combining_mark(lower) && out.ends_with(|base: char| base.is_ascii_alphabetic()) => {}
            None => out.push(lower),
        }
    }
}

/// Whether a character is an accent on the letter before it (the Unicode block
/// Combining Diacritical Marks).
fn is_combining_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}')
}

/// Accent-free spelling for lowercase Latin letters stored with their accent as
/// one character: all that Unicode splits into a letter and combining marks
/// (DEV-1873), and letters such as `ø` and `ß` that it doesn't.
fn fold_accent(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ǟ' | 'ǡ' | 'ǻ' | 'ȁ' | 'ȃ' | 'ȧ' | 'ḁ' | 'ạ' | 'ả' | 'ấ' | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' | 'ắ'
        | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' => "a",
        'æ' | 'ǣ' | 'ǽ' => "ae",
        'ḃ' | 'ḅ' | 'ḇ' => "b",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' | 'ḉ' => "c",
        'ď' | 'đ' | 'ð' | 'ḋ' | 'ḍ' | 'ḏ' | 'ḑ' | 'ḓ' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ȅ' | 'ȇ' | 'ȩ' | 'ḕ' | 'ḗ' | 'ḙ' | 'ḛ' | 'ḝ' | 'ẹ' | 'ẻ' | 'ẽ' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => {
            "e"
        }
        'ḟ' => "f",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' | 'ǧ' | 'ǵ' | 'ḡ' => "g",
        'ĥ' | 'ħ' | 'ȟ' | 'ḣ' | 'ḥ' | 'ḧ' | 'ḩ' | 'ḫ' | 'ẖ' => "h",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ǐ' | 'ȉ' | 'ȋ' | 'ḭ' | 'ḯ' | 'ỉ' | 'ị' => "i",
        'ĳ' => "ij",
        'ĵ' | 'ǰ' => "j",
        'ķ' | 'ǩ' | 'ḱ' | 'ḳ' | 'ḵ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' | 'ḷ' | 'ḹ' | 'ḻ' | 'ḽ' => "l",
        'ḿ' | 'ṁ' | 'ṃ' => "m",
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ǹ' | 'ṅ' | 'ṇ' | 'ṉ' | 'ṋ' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ơ' | 'ǒ' | 'ǫ' | 'ǭ' | 'ǿ' | 'ȍ' | 'ȏ' | 'ȫ' | 'ȭ' | 'ȯ' | 'ȱ' | 'ṍ' | 'ṏ' | 'ṑ' | 'ṓ' | 'ọ'
        | 'ỏ' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ớ' | 'ờ' | 'ở' | 'ỡ' | 'ợ' => "o",
        'œ' => "oe",
        'ṕ' | 'ṗ' => "p",
        'ŕ' | 'ŗ' | 'ř' | 'ȑ' | 'ȓ' | 'ṙ' | 'ṛ' | 'ṝ' | 'ṟ' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' | 'ṡ' | 'ṣ' | 'ṥ' | 'ṧ' | 'ṩ' => "s",
        'ß' => "ss",
        'ţ' | 'ť' | 'ŧ' | 'ț' | 'ṫ' | 'ṭ' | 'ṯ' | 'ṱ' | 'ẗ' => "t",
        'þ' => "th",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ư' | 'ǔ' | 'ǖ' | 'ǘ' | 'ǚ' | 'ǜ' | 'ȕ' | 'ȗ' | 'ṳ' | 'ṵ' | 'ṷ' | 'ṹ' | 'ṻ' | 'ụ' | 'ủ'
        | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' => "u",
        'ṽ' | 'ṿ' => "v",
        'ŵ' | 'ẁ' | 'ẃ' | 'ẅ' | 'ẇ' | 'ẉ' | 'ẘ' => "w",
        'ẋ' | 'ẍ' => "x",
        'ý' | 'ÿ' | 'ŷ' | 'ȳ' | 'ẏ' | 'ẙ' | 'ỳ' | 'ỵ' | 'ỷ' | 'ỹ' => "y",
        'ź' | 'ż' | 'ž' | 'ẑ' | 'ẓ' | 'ẕ' => "z",
        _ => return None,
    })
}

struct FoldedField<'a> {
    field: Field,
    /// Folded text for words and phrases.
    text: String,
    /// Original text for regular expressions.
    raw: &'a str,
    /// Of a comment, its place among the ticket's comments, deleted ones
    /// included, from 1: the number `lotar show --comment` takes.
    comment: Option<usize>,
}

/// The task's texts that any of `terms` searches; folding the others would
/// be most of the work for a `title:` word.
fn folded_fields<'a>(doc: &SearchDocument<'a>, terms: &[&Term]) -> Vec<FoldedField<'a>> {
    let mut fields = Vec::with_capacity(4 + doc.tags.len() + doc.comments.len());
    let mut push = |field: Field, text: &'a str, comment: Option<usize>| {
        if terms.iter().any(|term| term.searches(field)) && !text.trim().is_empty() {
            fields.push(FoldedField { field, text: fold(text), raw: text, comment });
        }
    };
    push(Field::Id, doc.id, None);
    for old in doc.moved_from {
        push(Field::Id, old, None);
    }
    push(Field::Title, doc.title, None);
    for tag in doc.tags {
        push(Field::Tag, tag, None);
    }
    if let Some(subtitle) = doc.subtitle {
        push(Field::Subtitle, subtitle, None);
    }
    if let Some(description) = doc.description {
        push(Field::Description, description, None);
    }
    for criterion in doc.acceptance_criteria {
        push(Field::AcceptanceCriteria, criterion, None);
    }
    for (_, value) in doc.references.values() {
        push(Field::Reference, value, None);
    }
    for (index, comment) in live_comments(doc.comments) {
        push(Field::Comment, &comment.text, Some(index + 1));
    }
    fields
}

/// The fields a term may search.
fn in_scope<'f, 'd>(term: &'f Term, fields: &'f [FoldedField<'d>]) -> impl Iterator<Item = &'f FoldedField<'d>> {
    fields.iter().filter(|field| term.searches(field.field))
}

/// The best score a matcher earns without typos in any field its term may
/// search, or `None` when it matches none.
fn exact_score(matcher: &Matcher, term: &Term, fields: &[FoldedField<'_>]) -> Option<u32> {
    let points = |field: &FoldedField<'_>| {
        let strength = match matcher {
            Matcher::Word(text) => substring_strength(&field.text, text),
            Matcher::Phrase(text) => collapse_whitespace(&field.text).contains(text.as_str()).then_some(Strength::Word),
            Matcher::Regex(regex) => regex.is_match(field.raw).then_some(Strength::Word),
            Matcher::Exact(text) => (field.text == *text).then_some(Strength::Word),
        }?;
        Some(field.field.weight() * strength as u32)
    };
    in_scope(term, fields).filter_map(points).max()
}

/// The best score a mistyped word earns, or `None` when no word comes close.
fn typo_score(matcher: &Matcher, term: &Term, fields: &[FoldedField<'_>]) -> Option<u32> {
    let Matcher::Word(text) = matcher else { return None };
    let max_edits = typo_budget(text)?;
    let term_chars: Vec<char> = text.chars().collect();
    in_scope(term, fields)
        .filter(|field| words(&field.text).any(|word| within_typos(&term_chars, word, max_edits)))
        .map(|field| field.field.weight() * Strength::Typo as u32)
        .max()
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How the term occurs in the text: as a whole word, at the start of a word,
/// or inside one. The strongest occurrence wins.
fn substring_strength(text: &str, term: &str) -> Option<Strength> {
    let mut best = None;
    for (start, _) in text.match_indices(term) {
        let end = start + term.len();
        let starts_word = !text[..start].chars().next_back().is_some_and(is_word_char);
        let ends_word = !text[end..].chars().next().is_some_and(is_word_char);
        let strength = match (starts_word, ends_word) {
            (true, true) => Strength::Word,
            (true, false) => Strength::Prefix,
            _ => Strength::Infix,
        };
        best = Some(best.map_or(strength, |current: Strength| current.max(strength)));
        if strength == Strength::Word {
            break;
        }
    }
    best
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    word_indices(text).map(|(_, word)| word)
}

/// The words of a text and where each starts.
fn word_indices(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut next = 0;
    text.split_inclusive(|c: char| !is_word_char(c)).filter_map(move |piece| {
        let start = next;
        next += piece.len();
        let word = piece.trim_end_matches(|c: char| !is_word_char(c));
        (!word.is_empty()).then_some((start, word))
    })
}

/// Allowed edits for a term: none below four characters (too many false
/// hits), one up to seven, two from eight. Terms with digits or symbols (IDs,
/// versions, paths) are matched exactly.
fn typo_budget(term: &str) -> Option<usize> {
    if !term.chars().all(char::is_alphabetic) {
        return None;
    }
    match term.chars().count() {
        0..=3 => None,
        4..=7 => Some(1),
        _ => Some(2),
    }
}

/// True when `word`, or the start of it, is within `max_edits` of the term.
/// The prefix check lets a mistyped beginning (`redri`) find a longer word
/// (`redirect`), matching how plain substrings behave.
fn within_typos(term: &[char], word: &str, max_edits: usize) -> bool {
    let word: Vec<char> = word.chars().collect();
    if word.len() + max_edits < term.len() {
        return false;
    }
    if word.len() <= term.len() + max_edits && edit_distance(term, &word, max_edits) <= max_edits {
        return true;
    }
    if word.len() > term.len() {
        // Compare against prefixes around the term's length.
        let shortest = term.len().saturating_sub(max_edits).max(1);
        let longest = (term.len() + max_edits).min(word.len());
        return (shortest..=longest).any(|len| edit_distance(term, &word[..len], max_edits) <= max_edits);
    }
    false
}

/// How many mistakes apart two names are when one may be a typo of the other:
/// one mistake, or two when the longer name has eight characters or more.
pub fn typo_distance(a: &str, b: &str) -> Option<usize> {
    let (a, b): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.to_lowercase().chars().collect());
    let limit = match a.len().max(b.len()) {
        0..=3 => 0,
        4..=7 => 1,
        _ => 2,
    };
    Some(edit_distance(&a, &b, limit)).filter(|distance| *distance <= limit)
}

/// Optimal string alignment distance (insertions, deletions, substitutions
/// and adjacent transpositions), stopping early once it exceeds `limit`.
fn edit_distance(a: &[char], b: &[char], limit: usize) -> usize {
    if a.len().abs_diff(b.len()) > limit {
        return limit + 1;
    }
    let width = b.len() + 1;
    let mut before: Vec<usize> = vec![0; width];
    let mut previous: Vec<usize> = (0..width).collect();
    let mut current: Vec<usize> = vec![0; width];
    for i in 1..=a.len() {
        current[0] = i;
        let mut row_min = current[0];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut value = (previous[j] + 1).min(current[j - 1] + 1).min(previous[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                value = value.min(before[j - 2] + 1);
            }
            current[j] = value;
            row_min = row_min.min(value);
        }
        if row_min > limit {
            return limit + 1;
        }
        std::mem::swap(&mut before, &mut previous);
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc<'a>(id: &'a str, title: &'a str, description: Option<&'a str>, tags: &'a [String]) -> SearchDocument<'a> {
        SearchDocument {
            id,
            title,
            subtitle: None,
            description,
            tags,
            acceptance_criteria: &[],
            comments: &[],
            references: References::Whole(&[]),
            moved_from: &[],
            file: None,
        }
    }

    fn matches(query: &str, document: &SearchDocument<'_>) -> bool {
        SearchQuery::parse(query).score(document).is_some()
    }

    #[test]
    fn words_match_in_any_order_and_any_field() {
        let tags = vec!["auth".to_string()];
        let task = doc("WEB-12", "Fix the login redirect loop", Some("Happens after OAuth"), &tags);
        assert!(matches("redirect login", &task));
        assert!(matches("loop oauth auth", &task));
        assert!(!matches("redirect logout", &task));
    }

    /// A row leaves the description and comments in its file, and a search
    /// parses only the files whose content may match (DEV-2441).
    #[test]
    fn a_row_scores_as_its_whole_task_however_yaml_writes_the_texts() {
        let texts = [
            "Plain login text",
            "It doesn't start: 'quoted' and \"double\"",
            "Tab\tand bell\u{7} before login",
            "Zu\u{308}rich, Ågård und Straße",
            "first line\nsecond line of the login page\n\n- item",
            "# looks like a comment",
        ];
        let dir = tempfile::tempdir().unwrap();
        let tasks: Vec<_> = texts
            .iter()
            .enumerate()
            .flat_map(|(n, text)| {
                let commented = TaskComment::new("2026-01-01T00:00:00Z".to_string(), None, (*text).to_string());
                [
                    crate::storage::task::Task { title: format!("Task {n}"), description: Some((*text).to_string()), ..Default::default() },
                    crate::storage::task::Task { title: format!("Task {n}"), comments: vec![commented], ..Default::default() },
                ]
            })
            .collect();
        let rows: Vec<_> = tasks
            .iter()
            .enumerate()
            .map(|(n, task)| {
                let path = dir.path().join(format!("{n}.yml"));
                std::fs::write(&path, serde_yaml_ng::to_string(task).unwrap()).unwrap();
                crate::storage::search::StorageSearch::row_of_file(&path).unwrap()
            })
            .collect();
        let queries = [
            "login",
            "-login",
            "doesn't",
            "\"doesn't start\"",
            "\"line of the login\"",
            "\"line second\"",
            "/log.n/",
            "desc:login",
            "comment:login",
            "title:login",
            "bell",
            "zurich",
            "agard strasse",
            "logni",
            "absent",
        ];
        for query in queries {
            let search = SearchQuery::parse(query);
            let whole = search.scores(&tasks.iter().map(|task| task.search_document("TEST-1")).collect::<Vec<_>>());
            let from_rows = search.scores(&rows.iter().map(|row| row.search_document("TEST-1")).collect::<Vec<_>>());
            assert_eq!(from_rows, whole, "{query}");
        }
    }

    #[test]
    fn only_files_that_may_match_are_parsed() {
        let may_match = |query: &str, content: &str| may_match_texts(&SearchQuery::parse(query).terms.iter().collect::<Vec<_>>(), content);
        assert!(may_match("Login", "description: the login page"));
        assert!(!may_match("login", "description: the start page"));
        assert!(!may_match("\"login page\"", "description: the start page"));
        assert!(!may_match("title:start", "description: the start page"), "a title is in the row");
        assert!(may_match("login", "description: \"lo\\x67in\""));
        assert!(may_match("doesn't", "description: 'it doesn\'\'t'"));
    }

    #[test]
    fn keeps_substring_and_id_matching() {
        let task = doc("WEB-12", "Fix the login redirect loop", None, &[]);
        assert!(matches("redir", &task));
        assert!(matches("web-12", &task));
        assert!(matches("EB-1", &task));
        assert!(matches("  ", &task));
    }

    #[test]
    fn phrases_need_the_words_together() {
        let task = doc("WEB-12", "Fix the login   redirect loop", None, &[]);
        assert!(matches("\"login redirect\"", &task));
        assert!(!matches("\"redirect login\"", &task));
        // An unterminated quote runs to the end of the query.
        assert!(matches("\"redirect loop", &task));
    }

    /// The IDs of the tasks a query finds among those titled `titles`,
    /// numbered from 1.
    fn found(query: &str, titles: &[&str]) -> Vec<usize> {
        let mut rows: Vec<(usize, &str)> = titles.iter().copied().enumerate().map(|(index, title)| (index + 1, title)).collect();
        SearchQuery::parse(query).retain_matching(&mut rows, |(_, title)| doc("WEB-1", title, None, &[]));
        rows.into_iter().map(|(number, _)| number).collect()
    }

    #[test]
    fn a_word_some_task_contains_tolerates_no_typos() {
        // DEV-2290: `hint` also found "Lint" and "into".
        let titles = ["Show a hint", "Lint into CI", "Hints for the login"];
        assert_eq!(found("hint", &titles), [1, 3]);
        assert_eq!(found("hnit", &titles), [1, 3]);
        assert_eq!(found("hint", &titles[1..2]), [1]);
        // Each word is decided on its own.
        assert_eq!(found("hint lgoin", &titles), [3]);
        // An excluded task does not count.
        assert_eq!(found("hint -show -login", &titles), [2]);
        assert_eq!(found("", &titles), [1, 2, 3]);
    }

    #[test]
    fn exclusions_remove_matches() {
        let task = doc("WEB-12", "Fix the login redirect loop", Some("OAuth only"), &[]);
        assert!(!matches("login -oauth", &task));
        assert!(matches("login -saml", &task));
        assert!(!matches("-\"redirect loop\"", &task));
        // A lone or doubled dash is plain text, not an exclusion.
        let flags = doc("CLI-1", "Document the --dry-run flag", None, &[]);
        assert!(matches("--dry-run", &flags));
        let lone = SearchQuery::parse("-");
        assert_eq!(lone.terms.len(), 1);
        assert!(!lone.terms[0].negated);
    }

    #[test]
    fn ignores_case_and_accents() {
        let task = doc("DOC-1", "Über die Straße zum Café", None, &[]);
        assert!(matches("uber strasse cafe", &task));
        assert!(matches("CAFÉ", &task));
    }

    #[test]
    fn ignores_accents_stored_as_combining_marks() {
        let composed = doc("DOC-1", "vier f\u{fc}r alle", None, &[]);
        let decomposed = doc("DOC-2", "drei fu\u{308}r alle", None, &[]);
        for task in [&composed, &decomposed] {
            for word in ["fur", "f\u{fc}r", "fu\u{308}r", "FU\u{308}R"] {
                assert!(matches(word, task), "{word:?} in {:?}", task.title);
                assert!(matches(&format!("\"{word} alle\""), task), "phrase {word:?} in {:?}", task.title);
                assert!(!matches(&format!("alle -{word}"), task), "-{word:?} in {:?}", task.title);
            }
        }
        // Several marks on one letter.
        assert!(matches("\"viet nam\"", &doc("DOC-3", "Vie\u{323}\u{302}t Nam", None, &[])));
        // Patterns match the original text.
        assert!(matches("/fu\u{308}r/", &decomposed));
        assert!(!matches("/fur/", &decomposed));
        assert!(!matches("/f\u{fc}r/", &decomposed));
    }

    #[test]
    fn ignores_accents_beyond_latin_extended_a() {
        // One character per letter, then combining marks, then no accents.
        for forms in [
            ["fra\u{21b}i", "frat\u{326}i", "frati"],
            ["vi\u{1ec7}t", "vie\u{323}\u{302}t", "viet"],
            ["\u{219}i", "s\u{326}i", "si"],
            ["h\u{1ce}o", "ha\u{30c}o", "hao"],
            ["\u{1b0}\u{1edb}c", "u\u{31b}o\u{31b}\u{301}c", "uoc"],
            ["VI\u{1ec6}T", "VIE\u{323}\u{302}T", "VIET"],
        ] {
            for text in forms {
                let title = format!("{text} one");
                let task = doc("DOC-1", &title, None, &[]);
                for word in forms {
                    assert!(matches(&format!("\"{word} one\""), &task), "{word:?} in {text:?}");
                    assert!(!matches(&format!("one -{word}"), &task), "-{word:?} in {text:?}");
                }
            }
        }
        // Patterns match the original text.
        let task = doc("DOC-1", "vi\u{1ec7}t one", None, &[]);
        assert!(matches("/vi\u{1ec7}t/", &task));
        assert!(!matches("/viet/", &task));
    }

    #[test]
    fn keeps_marks_on_letters_outside_latin() {
        for (short_i, plain) in [("мо\u{439}", "мои"), ("мои\u{306}", "мо\u{438}\u{301}")] {
            let task = doc("DOC-1", short_i, None, &[]);
            assert!(matches(short_i, &task));
            assert!(!matches(plain, &task));
        }
    }

    #[test]
    fn tolerates_typos_in_longer_words_only() {
        let task = doc("WEB-12", "Fix the login redirect loop", Some("Authentication breaks"), &[]);
        assert!(matches("redirct", &task));
        assert!(matches("rdeirect", &task));
        assert!(matches("athentcation", &task));
        assert!(matches("redri", &task));
        // Short words, numbers and exclusions are exact.
        assert!(!matches("lop", &task));
        assert!(!matches("web-13", &task));
        assert!(matches("login -redirct", &task));
        assert!(!matches("redirect -redirect", &task));
    }

    #[test]
    fn scores_rank_ids_titles_whole_words_and_typos() {
        let query = SearchQuery::parse("login");
        let title = doc("A-1", "Login page", None, &[]);
        let prefix = doc("A-2", "Logins are slow", None, &[]);
        let description = doc("A-3", "Page", Some("The login page"), &[]);
        let typo = doc("A-4", "Lgoin page", None, &[]);
        let scores: Vec<u32> = [&title, &prefix, &description, &typo].iter().map(|task| query.score(task).unwrap()).collect();
        assert!(scores[0] > scores[1], "{scores:?}");
        assert!(scores[1] > scores[2], "{scores:?}");
        assert!(scores[2] > scores[3], "{scores:?}");

        let exact = SearchQuery::parse("a-1");
        assert!(exact.score(&title).unwrap() >= EXACT_ID_BONUS);
        assert_eq!(SearchQuery::parse("").score(&title), Some(0));
    }

    #[test]
    fn searches_comments_criteria_and_references() {
        let comments = vec![TaskComment::new("2026-01-01".into(), None, "Reproduced on Safari".into())];
        let criteria = vec!["Works offline".to_string()];
        let references = vec![crate::types::ReferenceEntry { code: Some("web/src/sync/queue.ts#20-33".into()), ..Default::default() }];
        let task = SearchDocument {
            id: "WEB-1",
            title: "Sync",
            subtitle: None,
            description: None,
            tags: &[],
            acceptance_criteria: &criteria,
            comments: &comments,
            references: References::Whole(&references),
            moved_from: &[],
            file: None,
        };
        assert!(matches("safari", &task));
        assert!(matches("offline", &task));
        assert!(matches("queue.ts", &task));
    }

    #[test]
    fn regex_terms_match_original_text_case_insensitively() {
        let tags = vec!["release-2.4".to_string()];
        let task = doc("WEB-12", "Fixes #142 in the Café login", Some("Seen on Safari 17"), &tags);
        assert!(matches(r"/fix(es|ed)? #\d+/", &task));
        assert!(matches("/café/", &task));
        assert!(matches(r"/^fixes/", &task));
        assert!(!matches(r"/^login/", &task));
        assert!(matches(r"/safari \d+/", &task));
        assert!(matches(r"/release-\d+\.\d+/", &task));
        // Opt out of case-insensitivity inline.
        assert!(!matches("/(?-i)FIXES/", &task));
        assert!(matches("login -/firefox|chrome/", &task));
        assert!(!matches("-/safari/", &task));
    }

    #[test]
    fn regex_delimiters_leave_paths_and_slashes_as_text() {
        let task = doc("WEB-12", "Route /api/tasks/list returns 500", None, &[]);
        // Runs to the last slash before a space: the pattern is `api/tasks/list`.
        assert!(matches("/api/tasks/list/", &task));
        // No closing slash: a plain word.
        assert!(matches("/api/tasks", &task));
        let lone = SearchQuery::parse("/ //");
        assert_eq!(lone.terms.len(), 2);
        assert!(lone.terms.iter().flat_map(|term| &term.matchers).all(|matcher| matches!(matcher, Matcher::Word(_))));
    }

    #[test]
    fn invalid_patterns_are_errors_when_strict_and_text_when_lenient() {
        let error = SearchQuery::try_parse("login /fix(/").unwrap_err();
        assert!(error.starts_with("Invalid search pattern /fix(/:"), "{error}");
        assert!(!error.contains('\n'), "{error}");
        let long = format!("/{}/", "a".repeat(MAX_PATTERN_CHARS + 1));
        assert!(SearchQuery::try_parse(&long).unwrap_err().contains("too long"));
        assert!(SearchQuery::validate("/(a|b)+/ ok").is_ok());
        // Lenient parsing keeps the text searchable as typed.
        let task = doc("WEB-1", "Document /fix(/ syntax", None, &[]);
        assert!(matches("/fix(/", &task));
    }

    #[test]
    fn field_scopes_limit_terms_to_one_field() {
        let comments = vec![TaskComment::new("2026-01-01".into(), None, "Needs repro on Safari".into())];
        let tags = vec!["frontend".to_string()];
        let task = SearchDocument {
            id: "WEB-7",
            title: "Login page",
            subtitle: None,
            description: Some("OAuth redirect"),
            tags: &tags,
            acceptance_criteria: &[],
            comments: &comments,
            references: References::Whole(&[]),
            moved_from: &[],
            file: None,
        };
        assert!(matches("title:login", &task));
        assert!(!matches("title:oauth", &task));
        assert!(matches("desc:oauth", &task));
        assert!(matches("DESCRIPTION:redirct", &task));
        assert!(matches("comment:\"needs repro\"", &task));
        assert!(matches("comments:/safari$/", &task));
        assert!(matches("tag:front", &task));
        assert!(matches("id:web-7", &task));
        assert!(!matches("title:safari", &task));
        assert!(matches("safari -title:safari", &task));
        assert!(!matches("login -title:login", &task));
        // Unknown names stay plain text, and so does `title:` followed by a
        // space (a literal word that this task does not contain).
        assert!(!matches("status:todo", &task));
        assert!(!matches("title: login", &task));
    }

    #[test]
    fn id_scope_takes_a_comma_list() {
        // DEV-1627: `id:A,B` found nothing.
        let twelve = doc("STD-12", "Twelve", None, &[]);
        let longer = doc("STD-120", "Mentions STD-12", None, &[]);
        let moved = SearchDocument { moved_from: &["STD-14".to_string()], ..doc("WEB-3", "Moved", None, &[]) };
        for query in ["id:STD-12,STD-14", "id:std-14,std-12", "id:STD-12,,STD-14,", "id:STD-12,STD-14,STD-12,NO-1"] {
            assert!(matches(query, &twelve), "{query}");
            assert!(matches(query, &moved), "{query}");
            assert!(!matches(query, &longer), "{query}");
        }
        assert!(!matches("-id:STD-12,STD-14", &twelve));
        assert!(!matches("-id:STD-12,STD-14", &moved));
        assert!(matches("-id:STD-12,STD-14", &longer));
        assert!(matches("id:STD-12,STD-14 title:twelve", &twelve));
        assert!(!matches("id:STD-12,STD-14 title:twelve", &moved));
        // Each entry matches as it does alone: a partial ID as text.
        assert!(matches("id:WEB,STD-12", &moved));
        assert!(!matches("id:WEB,STD-12", &longer));
        // Only commas is no empty term, which would match every task.
        assert!(!matches("id:,", &twelve));
        // Quoted values and other fields keep their commas.
        assert!(!matches("id:\"STD-12,STD-14\"", &twelve));
        assert!(!matches("title:twelve,moved", &twelve));

        assert_eq!(SearchQuery::parse("id:std-12,STD-12,WEB,NO-1 -id:STD-3,STD-4 id:STD-5").listed_ids(), ["std-12", "NO-1"]);
    }

    #[test]
    fn id_scope_with_a_full_id_matches_that_task_only() {
        // DEV-662: `id:STD-12` must not select STD-120 to STD-129.
        let exact = doc("STD-12", "Twelve", None, &[]);
        let longer = doc("STD-120", "Mentions STD-12", None, &[]);
        for query in ["id:STD-12", "id:std-12", "id:\"STD-12\""] {
            assert!(matches(query, &exact), "{query}");
            assert!(!matches(query, &longer), "{query}");
        }
        assert!(!matches("-id:STD-12", &exact));
        assert!(matches("-id:STD-12", &longer));
        // A moved task keeps its old ID.
        let moved = SearchDocument { moved_from: &["STD-12".to_string()], ..doc("WEB-3", "Moved", None, &[]) };
        assert!(matches("id:STD-12", &moved));
        // Partial IDs still match as text.
        assert!(matches("id:STD", &longer));
        assert!(matches("id:120", &longer));
        assert!(matches("STD-12", &longer));
    }

    #[test]
    fn edit_distance_counts_transpositions_once() {
        let chars = |s: &str| s.chars().collect::<Vec<_>>();
        assert_eq!(edit_distance(&chars("redirect"), &chars("redirect"), 2), 0);
        assert_eq!(edit_distance(&chars("redirect"), &chars("rediretc"), 2), 1);
        assert_eq!(edit_distance(&chars("redirect"), &chars("redrect"), 2), 1);
        assert_eq!(edit_distance(&chars("abc"), &chars("xyzabc"), 1), 2);
    }
}
