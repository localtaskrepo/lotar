//! The web search-box syntax, for `lotar list` (DEV-231).
//!
//! A port of `view/composables/useFilterGrammar.ts` (`parseFilterQuery`):
//! plain words become the search text, `key:value` tokens with a known key
//! become filters, `key=value` and `field:name=value` set a filter outright.
//! Unknown `key:value` tokens, URLs, `/regex/` and `tag:/regex/` terms and fully quoted
//! literals stay search text. A leading minus on a filter excludes it
//! (`-status:done`). `name<value`, `name<=value`, `name>value` and
//! `name>=value` compare a version field (DEV-373) or a release's version
//! (`release>=0.15`, DEV-393); comparisons of one field add up into one
//! range (`affects>=0.13 affects<0.14` is `>=0.13 <0.14`).
//! Both parsers are checked against the shared
//! cases in `tests/fixtures/search_syntax_cases.json`, so keep them in step.

use super::custom_fields::{FINDING_BUNDLE_FIELD, FINDING_FIELD, FINDING_SEEN_FIELD};
use super::fields::is_reserved_field;
use super::text_search::{SearchQuery, fold, typo_distance};
use std::collections::BTreeMap;

/// A parsed search: the search text, the filters by canonical key, and the
/// messages for malformed tokens (which are left out of the filters).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedSearch {
    pub text: String,
    pub filters: BTreeMap<String, String>,
    pub errors: Vec<String>,
}

/// A search key: its canonical name and the aliases accepted before `:`.
pub struct SearchKey {
    pub key: &'static str,
    pub aliases: &'static [&'static str],
    /// Takes yes or no: `mine:no` is the filter `-mine=true`.
    pub flag: bool,
}

/// Keys usable as `key:value`, in the web UI's order.
pub const SEARCH_KEYS: &[SearchKey] = &[
    key("status", &["status", "state"]),
    key("priority", &["priority", "prio"]),
    key("type", &["type", "tasktype", "kind"]),
    key("sprints", &["sprint", "sprints"]),
    key("releases", &["release", "releases"]),
    key("project", &["project", "projectkey"]),
    key("assignee", &["assignee", "owner"]),
    key("parent", &["parent"]),
    key("tags", &["tag", "tags"]),
    key("due", &["due", "duedate", "dueon"]),
    key("recent", &["recent"]),
    key("needs", &["needs", "need"]),
    key("has", &["has", "with"]),
    key("agent", &["agent", "agents"]),
    key("due_within", &["due_within", "duewithin"]),
    key("effort_min", &["effort_min", "effortmin"]),
    key("effort_max", &["effort_max", "effortmax"]),
    SearchKey { key: "mine", aliases: &["mine", "me"], flag: true },
];

const fn key(key: &'static str, aliases: &'static [&'static str]) -> SearchKey {
    SearchKey { key, aliases, flag: false }
}

/// Multi-select keys: repeated `key:value` tokens add up.
pub const LIST_KEYS: &[&str] = &["status", "priority", "type", "sprints", "releases", "parent", "tags", "needs", "has", "agent"];

/// Routing keys a leading minus cannot exclude.
const UNNEGATABLE_KEYS: &[&str] = &["q", "order", "sort_by", "deletion", "archived"];

/// The search key for an alias, ignoring case.
pub fn find_key(token: &str) -> Option<&'static SearchKey> {
    let lower = token.to_lowercase();
    SEARCH_KEYS.iter().find(|meta| meta.aliases.contains(&lower.as_str()))
}

/// Whether a canonical filter key takes yes or no.
fn is_flag(key: &str) -> bool {
    SEARCH_KEYS.iter().any(|meta| meta.flag && meta.key == key)
}

/// Whether `term`, written without its minus, names a filter that takes yes
/// or no: `mine:no`, `field:mine=no`.
pub fn is_flag_term(term: &str) -> bool {
    let name = if is_field_key(term) { &term["field:".len()..] } else { term };
    name.split([':', '=', '<', '>']).next().and_then(find_key).is_some_and(|meta| meta.flag)
}

/// Builtin target of a `field:<name>` reserved name, if any.
fn reserved_field_alias(name: &str) -> Option<&'static str> {
    let normalized: String = name.to_lowercase().chars().filter(|ch| !matches!(ch, '-' | '_') && !ch.is_whitespace()).collect();
    match normalized.as_str() {
        "q" | "query" | "text" | "textquery" | "search" => return Some("q"),
        "order" | "sort" => return Some("order"),
        "sortby" => return Some("sort_by"),
        "deletion" => return Some("deletion"),
        "archived" => return Some("archived"),
        _ => {}
    }
    SEARCH_KEYS.iter().find_map(|meta| {
        let matches = |alias: &str| alias.replace('_', "") == normalized;
        (matches(meta.key) || meta.aliases.iter().any(|alias| matches(alias))).then_some(meta.key)
    })
}

struct Segment {
    value: String,
    quoted: bool,
    ok: bool,
}

/// A cleanly quoted segment unescapes to its content; anything else is
/// returned as is. Backslash escapes only apply inside quotes.
fn unquote(raw: &str) -> Segment {
    let chars: Vec<char> = raw.chars().collect();
    let Some(&quote) = chars.first().filter(|c| matches!(c, '"' | '\'')) else {
        return Segment { value: raw.to_string(), quoted: false, ok: true };
    };
    let not_ok = || Segment { value: raw.to_string(), quoted: false, ok: false };
    let mut value = String::new();
    let mut i = 1;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' && i + 1 < chars.len() && (chars[i + 1] == quote || chars[i + 1] == '\\') {
            value.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if ch == quote {
            return if i == chars.len() - 1 { Segment { value, quoted: true, ok: true } } else { not_ok() };
        }
        value.push(ch);
        i += 1;
    }
    not_ok()
}

/// Split on separator characters outside quotes, keeping the raw text.
fn split_top_level(raw: &str, is_sep: impl Fn(char) -> bool) -> Vec<String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            if ch == '\\'
                && let Some(&next) = chars.get(i + 1)
                && (next == q || next == '\\')
            {
                current.push(ch);
                current.push(next);
                i += 2;
                continue;
            }
            if ch == q {
                quote = None;
            }
            current.push(ch);
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
            current.push(ch);
        } else if is_sep(ch) {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
        i += 1;
    }
    parts.push(current);
    parts
}

/// Character index of the first `target` outside quotes.
fn find_top_level(raw: &str, target: char) -> Option<usize> {
    let chars: Vec<char> = raw.chars().collect();
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            if ch == '\\' && matches!(chars.get(i + 1), Some(&next) if next == q || next == '\\') {
                i += 2;
                continue;
            }
            if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == target {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn before(raw: &str, index: usize) -> String {
    raw.chars().take(index).collect()
}

fn after(raw: &str, index: usize) -> String {
    raw.chars().skip(index + 1).collect()
}

/// `scheme://` tokens (URLs) never become filters or get split apart.
fn is_url_like(raw: &str) -> bool {
    let mut chars = raw.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    let rest: String = chars.collect();
    let scheme_end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))).unwrap_or(rest.len());
    rest[scheme_end..].starts_with("://")
}

/// A field name usable before a comparison operator: a letter, then
/// letters, digits, `_`, `-` or `.`, not ending in `-` or `.` (so `a->b`
/// stays text).
fn is_comparison_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && !name.ends_with(['-', '.'])
}

/// `name<op>value` with `<op>` one of `<`, `<=`, `>`, `>=`: the key text
/// (`affects` or `field:affects`), the operator and the raw value.
fn split_comparison(raw: &str) -> Option<(String, &'static str, String)> {
    let lt = find_top_level(raw, '<');
    let gt = find_top_level(raw, '>');
    let index = match (lt, gt) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b)?,
    };
    let key = before(raw, index);
    let name = if is_field_key(&key) { key[key.find(':').unwrap_or(0) + 1..].trim() } else { key.as_str() };
    if !is_comparison_name(name) {
        return None;
    }
    let chars: Vec<char> = raw.chars().collect();
    let op = match (chars[index], chars.get(index + 1)) {
        ('<', Some('=')) => "<=",
        ('>', Some('=')) => ">=",
        ('<', _) => "<",
        _ => ">",
    };
    let value: String = chars[index + op.len()..].iter().collect();
    Some((key, op, value))
}

/// `/regex/` or `tag:/regex/`, also with a leading minus.
fn is_regex_term(raw: &str) -> bool {
    let term = raw.strip_prefix('-').unwrap_or(raw);
    let value = match term.split_once(':') {
        Some((key, value)) if matches!(key.to_lowercase().as_str(), "tag" | "tags") => value,
        _ => term,
    };
    value.starts_with('/')
}

fn is_field_key(key: &str) -> bool {
    key.to_lowercase().starts_with("field:")
}

/// Whether a comma segment has the shape of an assignment or a known
/// `key:value` token.
fn looks_like_expression(segment: &str) -> bool {
    if is_url_like(segment) {
        return false;
    }
    if split_comparison(segment).is_some() {
        return true;
    }
    if let Some(eq) = find_top_level(segment, '=') {
        let key_raw = before(segment, eq);
        if find_top_level(&key_raw, ':').is_none() {
            return true;
        }
        return is_field_key(&unquote(&key_raw).value);
    }
    match find_top_level(segment, ':') {
        Some(colon) if colon > 0 => find_key(&unquote(&before(segment, colon)).value).is_some(),
        _ => false,
    }
}

/// Split `a=1,b=2` into tokens, but only when every comma segment is an
/// expression, so values such as `tags:ci,ops` stay whole.
fn split_comma_expressions(token: &str) -> Vec<String> {
    let parts = split_top_level(token, |ch| ch == ',');
    if parts.len() < 2 {
        return vec![token.to_string()];
    }
    let non_empty: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    if non_empty.is_empty() || !non_empty.iter().all(|p| looks_like_expression(p)) {
        return vec![token.to_string()];
    }
    non_empty
}

#[derive(Default)]
struct Parser {
    parsed: ParsedSearch,
    words: Vec<String>,
    /// Whether the last token for a key was an `=` assignment.
    assigned: BTreeMap<String, bool>,
    /// Keys whose value so far comes from comparisons, which add up.
    compared: std::collections::BTreeSet<String>,
    /// Known filters without a value, each with its index in `words` when it
    /// became search text.
    empty: Vec<(EmptyFilter, Option<usize>)>,
}

impl Parser {
    fn assignment(&mut self, raw: &str, eq: usize) {
        let key_seg = unquote(&before(raw, eq));
        let value_seg = unquote(&after(raw, eq));
        if !key_seg.ok || !value_seg.ok {
            self.parsed.errors.push(format!("Unmatched quote in \"{raw}\""));
            return;
        }
        let key_text = if key_seg.quoted { key_seg.value } else { key_seg.value.trim().to_string() };
        let value = if value_seg.quoted { value_seg.value } else { value_seg.value.trim().to_string() };
        let display = {
            let head = before(raw, eq);
            let head = head.trim();
            if head.is_empty() { raw.to_string() } else { head.to_string() }
        };

        if is_field_key(&key_text) {
            let name_raw = key_text[key_text.find(':').unwrap_or(0) + 1..].trim();
            let name_seg = unquote(name_raw);
            if !name_seg.ok {
                self.parsed.errors.push(format!("Unmatched quote in \"{raw}\""));
                return;
            }
            let name = if name_seg.quoted { name_seg.value.clone() } else { name_seg.value.trim().to_string() };
            if name.is_empty() {
                self.parsed.errors.push(format!("Invalid filter name \"{display}\""));
                return;
            }
            if value.is_empty() {
                self.parsed.errors.push(format!("Add a value for \"{display}\""));
                return;
            }
            let builtin = if name_seg.quoted { None } else { reserved_field_alias(&name) };
            let key = builtin.map(str::to_string).unwrap_or_else(|| format!("field:{}", name.to_lowercase()));
            self.assign(key, value);
            return;
        }

        if key_text.is_empty() {
            self.parsed.errors.push("Missing key before \"=\"".to_string());
            return;
        }
        if value.is_empty() {
            self.parsed.errors.push(format!("Add a value for \"{key_text}\""));
            return;
        }
        // Bare equality never maps aliases: `owner=ops` stays a custom
        // `owner` filter, unlike `owner:ops`.
        self.assign(key_text.to_lowercase(), value);
    }

    fn assign(&mut self, key: String, value: String) {
        if is_flag(&key) {
            self.flag(&key, &value, true);
        } else {
            self.set(key, value, true);
        }
    }

    /// `mine:yes` sets `mine`, and `mine:no` excludes it, as `-mine:yes` does.
    fn flag(&mut self, key: &str, value: &str, assigned: bool) {
        match value.to_lowercase().as_str() {
            "true" | "yes" => self.set(key.to_string(), "true".to_string(), assigned),
            "false" | "no" => {
                self.parsed.filters.insert(format!("-{key}"), "true".to_string());
            }
            _ => self.parsed.errors.push(format!("Invalid {key} value '{value}'. Use true, yes, false or no")),
        }
    }

    /// `affects>=0.13`: a range on a version field. Builtin keys cannot be
    /// compared.
    fn comparison(&mut self, raw: &str, key_text: &str, op: &str, value_raw: &str) {
        let value_seg = unquote(value_raw);
        if !value_seg.ok {
            self.parsed.errors.push(format!("Unmatched quote in \"{raw}\""));
            return;
        }
        let value = if value_seg.quoted { value_seg.value } else { value_seg.value.trim().to_string() };
        if value.is_empty() {
            self.parsed.errors.push(format!("Add a value for \"{key_text}\""));
            return;
        }
        let field = is_field_key(key_text);
        let name = if field { key_text[key_text.find(':').unwrap_or(0) + 1..].trim() } else { key_text };
        // `release>=0.15` compares the versions of a ticket's releases.
        let release = !field && find_key(name).is_some_and(|meta| meta.key == "releases");
        if !release && (reserved_field_alias(name).is_some() || find_key(name).is_some()) {
            self.parsed.errors.push(format!("\"{name}\" cannot be compared: only version fields and releases use < and >"));
            return;
        }
        let key = if release {
            "releases".to_string()
        } else if field {
            format!("field:{}", name.to_lowercase())
        } else {
            name.to_lowercase()
        };
        let next = format!("{op}{value}");
        let value = match self.parsed.filters.get(&key) {
            Some(previous) if self.compared.contains(&key) => format!("{previous} {next}"),
            _ => next,
        };
        self.set(key.clone(), value, true);
        self.compared.insert(key);
    }

    fn colon(&mut self, raw: &str, colon: usize) {
        let key_seg = unquote(&before(raw, colon));
        if !key_seg.ok {
            self.parsed.errors.push(format!("Unmatched quote in \"{raw}\""));
            return;
        }
        let Some(meta) = find_key(key_seg.value.trim()) else {
            self.words.push(raw.to_string());
            return;
        };
        let value_seg = unquote(&after(raw, colon));
        if !value_seg.ok {
            self.parsed.errors.push(format!("Unmatched quote in \"{raw}\""));
            return;
        }
        let value = if value_seg.quoted { value_seg.value } else { value_seg.value.trim().to_string() };
        // Only commas or spaces are no value either: `-tag:$A,$B` with both unset.
        if value.chars().all(|ch| ch == ',' || ch.is_whitespace()) {
            let filter = EmptyFilter { key: key_seg.value.trim().to_string(), excluded: false };
            self.empty.push((filter, value.is_empty().then_some(self.words.len())));
        }
        if value.is_empty() {
            self.words.push(raw.to_string());
            return;
        }
        if meta.flag {
            self.flag(meta.key, &value, false);
            return;
        }
        let adds = self.assigned.get(meta.key) == Some(&false) && LIST_KEYS.contains(&meta.key);
        let value = match self.parsed.filters.get(meta.key) {
            Some(previous) if adds => format!("{previous},{value}"),
            _ => value,
        };
        self.set(meta.key.to_string(), value, false);
    }

    /// Parse `raw` (starting with `-`) as an excluded filter; false when the
    /// rest is not a single filter, so the token stays search text.
    fn negation(&mut self, raw: &str) -> bool {
        let mut inner = Parser::default();
        inner.token(&raw[1..]);
        // Such a word is no single filter, so `token` adds it next.
        let next = self.words.len();
        self.empty.extend(inner.empty.drain(..).map(|(filter, word)| (EmptyFilter { excluded: true, ..filter }, word.map(|_| next))));
        if !inner.parsed.errors.is_empty() {
            self.parsed.errors.append(&mut inner.parsed.errors);
            return true;
        }
        if inner.parsed.filters.len() != 1 || !inner.words.is_empty() {
            return false;
        }
        let (key, value) = inner.parsed.filters.into_iter().next().expect("one filter");
        if UNNEGATABLE_KEYS.contains(&key.as_str()) {
            self.parsed.errors.push(format!("\"{raw}\" cannot be excluded"));
            return true;
        }
        // `-mine:no`: excluding an exclusion asks for the filter itself.
        if let Some(positive) = key.strip_prefix('-') {
            self.set(positive.to_string(), value, false);
            return true;
        }
        let negated = format!("-{key}");
        let value = match self.parsed.filters.get(&negated) {
            Some(previous) if !is_flag(&key) => format!("{previous},{value}"),
            _ => value,
        };
        self.parsed.filters.insert(negated, value);
        true
    }

    fn set(&mut self, key: String, value: String, assigned: bool) {
        self.compared.remove(&key);
        self.assigned.insert(key.clone(), assigned);
        self.parsed.filters.insert(key, value);
    }

    fn token(&mut self, raw: &str) {
        // A fully quoted literal is search text; it keeps its double quotes
        // so it is searched as one phrase.
        let whole = unquote(raw);
        if whole.quoted {
            self.words.push(if whole.value.contains('"') { whole.value } else { format!("\"{}\"", whole.value) });
            return;
        }
        // URLs and `/regex/` terms are search text even with `=` or `:`. So is
        // `tag:/regex/`, as `title:/regex/` is: it adds to the tag filter
        // instead of widening it (DEV-2197).
        if is_url_like(raw) || is_regex_term(raw) {
            self.words.push(raw.to_string());
            return;
        }
        // A leading minus on a filter excludes it (DEV-5): `-status:done`,
        // `-field:area=billing`. Negations of one key add up. A minus on
        // anything else (`-oauth`, `-title:draft`) stays search text.
        if raw.len() > 1 && raw.starts_with('-') && !raw.starts_with("--") && self.negation(raw) {
            return;
        }
        if let Some((key, op, value)) = split_comparison(raw) {
            self.comparison(raw, &key, op, &value);
            return;
        }
        let eq = find_top_level(raw, '=');
        let colon = find_top_level(raw, ':');
        if let Some(eq) = eq
            && (colon.is_none_or(|c| c > eq) || is_field_key(&unquote(&before(raw, eq)).value))
        {
            self.assignment(raw, eq);
            return;
        }
        if let Some(colon) = colon {
            self.colon(raw, colon);
            return;
        }
        self.words.push(raw.to_string());
    }
}

/// Parse a search-box query.
pub fn parse(input: &str) -> ParsedSearch {
    run_parser(input).parsed
}

fn run_parser(input: &str) -> Parser {
    let mut parser = Parser::default();
    for raw in split_top_level(input, char::is_whitespace).into_iter().filter(|t| !t.is_empty()) {
        for token in split_comma_expressions(&raw) {
            parser.token(&token);
        }
    }
    parser.parsed.text = parser.words.join(" ");
    parser
}

/// The query that finds tasks with any of `input`'s words, where `input`
/// needs all of them: `hub zebra -status:done` gives `/hub|zebra/
/// -status:done` (DEV-1584). Filters, exclusions and `title:` terms stay as
/// written. `None` with fewer than two plain words, with a phrase or a
/// regular expression, and when the new query would not mean the same.
pub fn any_word_query(input: &str) -> Option<String> {
    let parsed = parse(input);
    if !parsed.errors.is_empty() || parsed.filters.contains_key("q") || SearchQuery::parse(&parsed.text).has_phrase_or_pattern() {
        return None;
    }
    let mut words: Vec<String> = Vec::new();
    let mut kept_text: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    for raw in split_top_level(input, char::is_whitespace).into_iter().filter(|t| !t.is_empty()) {
        let token = parse(&raw);
        if !token.filters.is_empty() {
            kept.push(raw);
            continue;
        }
        for word in token.text.split_whitespace() {
            if !SearchQuery::parse(word).is_plain_word() {
                kept_text.push(word.to_string());
                kept.push(word.to_string());
            } else if !words.iter().any(|known| known == word) {
                words.push(word.to_string());
            }
        }
    }
    if words.len() < 2 {
        return None;
    }
    let pattern = format!("/{}/", words.iter().map(|word| escape_word(word)).collect::<Vec<_>>().join("|"));
    let text = std::iter::once(pattern.clone()).chain(kept_text).collect::<Vec<_>>().join(" ");
    let query = std::iter::once(pattern).chain(kept).collect::<Vec<_>>().join(" ");
    let expected = ParsedSearch { text, ..parsed };
    (parse(&query) == expected && SearchQuery::validate(&expected.text).is_ok()).then_some(query)
}

/// A `key:value` word whose key is no filter, so it is search text, or a
/// `key=value` whose key names an undeclared custom field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownKey {
    pub key: String,
    /// Written with a leading minus.
    pub excluded: bool,
    /// The closest filter as it is written, if one is close: `assignee:`, or
    /// `iteration=` for a custom field.
    pub closest: Option<String>,
}

/// The unknown keys in `input`, each once (DEV-1644). `custom_fields` are the
/// declared names. URLs, phrases, regular expressions and text prefixes such
/// as `title:` are search text on purpose and left out.
pub fn unknown_keys(input: &str, custom_fields: &[&str]) -> Vec<UnknownKey> {
    let parsed = parse(input);
    // `q=` replaces the words.
    if parsed.filters.contains_key("q") {
        return Vec::new();
    }
    let text = SearchQuery::parse(&parsed.text);
    let words: Vec<&str> = text.unscoped_words().collect();
    let mut found: Vec<UnknownKey> = Vec::new();
    for raw in split_top_level(input, char::is_whitespace) {
        let term = raw.strip_prefix('-').unwrap_or(&raw);
        let excluded = term.len() < raw.len();
        // A quoted value may hold spaces, where a search word ends.
        let is_word = term.split_whitespace().next().is_some_and(|word| words.contains(&fold(word).as_str()));
        if !is_word || is_url_like(term) || !parse(term).filters.is_empty() {
            continue;
        }
        let Some((key, value)) = term.split_once(':') else {
            continue;
        };
        // Not `C:\dir`, `12:30`, `main.rs:42` or `std::fs`.
        let is_key = key.len() > 1 && is_comparison_name(key) && !key.contains('.');
        if !is_key || value.is_empty() || value.starts_with(':') || find_key(key).is_some() {
            continue;
        }
        if !found.iter().any(|known| known.excluded == excluded && known.key.eq_ignore_ascii_case(key)) {
            found.push(UnknownKey { key: key.to_string(), excluded, closest: closest_filter(key, excluded, custom_fields) });
        }
    }
    found
}

/// A known filter written without a value, such as `tag:` or `-tag:""`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmptyFilter {
    /// The key as written, without the colon.
    pub key: String,
    /// Written with a leading minus.
    pub excluded: bool,
}

/// The known filters in `input` without a value, each once (DEV-2404). Most
/// become search text, so an excluded one leaves nothing out. Phrases and
/// regular expressions are left out.
pub fn empty_filters(input: &str) -> Vec<EmptyFilter> {
    const MARK: &str = "\u{e000}";
    let parser = run_parser(input);
    // `q=` replaces the words, and the filter with them.
    let replaced = parser.parsed.filters.contains_key("q");
    // Whether the word is a part of a `/regex with spaces/`, not a word of its own.
    let in_pattern = |index: usize| {
        let mut words = parser.words.clone();
        words[index] = MARK.to_string();
        !SearchQuery::parse(&words.join(" ")).unscoped_words().any(|word| word == MARK)
    };
    let mut found: Vec<EmptyFilter> = Vec::new();
    for (filter, word) in &parser.empty {
        let is_filter = replaced || !word.is_some_and(in_pattern);
        if is_filter && !found.iter().any(|known| known.excluded == filter.excluded && known.key.eq_ignore_ascii_case(&filter.key)) {
            found.push(filter.clone());
        }
    }
    found
}

/// The first upper-case `OR` or `AND` directly between two filters in `input`
/// (DEV-2585). It is search text, no operator. Quoted, in a regular expression
/// or next to a search word, it is text on purpose and left out.
pub fn operator_between_filters(input: &str) -> Option<&'static str> {
    // `q=` replaces the words.
    if parse(input).filters.contains_key("q") {
        return None;
    }
    let tokens = tokens(input);
    let is_filter = |token: &str| !parse(token).filters.is_empty();
    tokens.windows(3).enumerate().find_map(|(before, near)| {
        let operator = ["OR", "AND"].into_iter().find(|operator| near[1] == *operator)?;
        (is_filter(&near[0]) && is_filter(&near[2]) && !in_pattern(&tokens, before + 1)).then_some(operator)
    })
}

/// Whether `input` puts parentheses around a filter or a scoped word such as
/// `title:x`: `(tag:a OR tag:b)`, `(login tag:a)` (DEV-2587). They group
/// nothing, but become part of the words and values. Quoted or in a regular
/// expression they are text on purpose and left out.
pub fn has_parenthesized_filter(input: &str) -> bool {
    // `q=` replaces the words.
    if parse(input).filters.contains_key("q") {
        return false;
    }
    let is_filter = |token: &str| {
        let parsed = parse(token);
        let text = SearchQuery::parse(&parsed.text);
        let is_scoped = !token.starts_with('-') && !parsed.text.is_empty() && !text.has_phrase_or_pattern() && text.unscoped_words().next().is_none();
        !parsed.filters.is_empty() || is_scoped
    };
    let count = |token: &str, paren: char| token.matches(paren).count();
    let tokens = tokens(input);
    let mut is_open = false;
    for (index, token) in tokens.iter().enumerate() {
        let opened = token.strip_prefix('-').unwrap_or(token);
        let inner = opened.trim_start_matches('(');
        if inner.len() < opened.len() && !in_pattern(&tokens, index) {
            if is_filter(inner) {
                return true;
            }
            is_open |= count(token, '(') > count(token, ')');
        } else if is_open && token.ends_with(')') && count(token, ')') > count(token, '(') {
            if is_filter(token) {
                return true;
            }
            is_open = false;
        }
    }
    false
}

/// The parts of `input` between spaces outside quotes.
fn tokens(input: &str) -> Vec<String> {
    split_top_level(input, char::is_whitespace).into_iter().filter(|token| !token.is_empty()).collect()
}

/// Whether the token at `index` is part of a `/regex with spaces/`.
fn in_pattern(tokens: &[String], index: usize) -> bool {
    const MARK: &str = "\u{e000}";
    let mut marked = tokens.to_vec();
    marked[index] = MARK.to_string();
    !SearchQuery::parse(&parse(&marked.join(" ")).text).unscoped_words().any(|word| word == MARK)
}

/// The keys of `key=value` filters in `input`, each once, that are no filter,
/// no built-in field and none of the declared `custom_fields` (DEV-1957).
/// Where any custom field is allowed, they match only tickets that have one.
pub fn undeclared_fields(input: &str, custom_fields: &[&str]) -> Vec<UnknownKey> {
    let own = [FINDING_FIELD, FINDING_SEEN_FIELD, FINDING_BUNDLE_FIELD];
    // Built-in, but no `key:value` filter.
    let candidates: Vec<&str> = custom_fields.iter().copied().chain(["reporter"]).collect();
    let mut found: Vec<UnknownKey> = Vec::new();
    for filter in parse(input).filters.into_keys() {
        let term = filter.strip_prefix('-').unwrap_or(&filter);
        let excluded = term.len() < filter.len();
        if UNNEGATABLE_KEYS.contains(&term) || SEARCH_KEYS.iter().any(|meta| meta.key == term) {
            continue;
        }
        let key = term.strip_prefix("field:").unwrap_or(term);
        let known = is_reserved_field(key).is_some() || own.iter().chain(custom_fields).any(|name| name.to_lowercase() == key);
        if !known && !found.iter().any(|other| other.excluded == excluded && other.key == key) {
            found.push(UnknownKey { key: key.to_string(), excluded, closest: closest_filter(key, excluded, &candidates) });
        }
    }
    found
}

/// The filter whose name is a typo away from `key`.
fn closest_filter(key: &str, excluded: bool, custom_fields: &[&str]) -> Option<String> {
    let filters = SEARCH_KEYS.iter().flat_map(|meta| meta.aliases).map(|alias| (*alias, format!("{alias}:")));
    let settings = UNNEGATABLE_KEYS.iter().filter(|_| !excluded).map(|name| (*name, format!("{name}=")));
    let fields = custom_fields.iter().copied().chain([FINDING_FIELD]).map(|name| {
        let written = if is_comparison_name(name) { format!("{name}=") } else { format!("field:\"{name}\"=") };
        (name, written)
    });
    filters
        .chain(settings)
        .chain(fields)
        .filter_map(|(name, written)| Some((typo_distance(key, name)?, written)))
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, written)| written)
}

/// A word as a regular expression that matches it literally. Leaves `-` and
/// `#` alone, unlike `regex::escape`, and writes quotes as codes, which the
/// query syntax and a shell would read as quoting.
fn escape_word(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    for c in word.chars() {
        match c {
            '\'' => out.push_str(r"\x27"),
            '"' => out.push_str(r"\x22"),
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$' => out.extend(['\\', c]),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Case {
        input: String,
        text: String,
        filters: BTreeMap<String, String>,
        #[serde(default)]
        errors: Vec<String>,
    }

    /// The cases the web UI parser is checked against too.
    #[test]
    fn matches_the_shared_cases() {
        let cases: Vec<Case> = serde_json::from_str(include_str!("../../tests/fixtures/search_syntax_cases.json")).unwrap();
        assert!(cases.len() > 20);
        for case in cases {
            let parsed = parse(&case.input);
            assert_eq!(parsed.text, case.text, "text of {:?}", case.input);
            assert_eq!(parsed.filters, case.filters, "filters of {:?}", case.input);
            assert_eq!(parsed.errors, case.errors, "errors of {:?}", case.input);
        }
    }

    #[test]
    fn any_word_query_joins_the_words_and_keeps_the_rest() {
        for (input, expected) in [
            ("hub zebra", "/hub|zebra/"),
            ("hub -status:Done zebra", "/hub|zebra/ -status:Done"),
            ("send-as status:\"In Progress\" footer", "/send-as|footer/ status:\"In Progress\""),
            ("a.b c++ (x|y) $HOME", r"/a\.b|c\+\+|\(x\|y\)|\$HOME/"),
            ("(hub zebra)", r"/\(hub|zebra\)/"),
            ("src/cli docs/", "/src/cli|docs//"),
            ("don't stop", r"/don\x27t|stop/"),
            ("login redirect -oauth title:fix", "/login|redirect/ -oauth title:fix"),
        ] {
            assert_eq!(any_word_query(input).as_deref(), Some(expected), "{input}");
        }
    }

    #[test]
    fn unknown_keys_name_the_closest_filter() {
        for (input, key, closest) in [
            ("asignee:bob", "asignee", Some("assignee:")),
            ("Asignee:bob hub status:todo", "Asignee", Some("assignee:")),
            ("asignee:\"Bob x:y\"", "asignee", Some("assignee:")),
            ("stauts:todo", "stauts", Some("status:")),
            ("prioirty:high", "prioirty", Some("priority:")),
            ("due-within:3", "due-within", Some("due_within:")),
            ("sort-by:due-date", "sort-by", Some("sort_by=")),
            ("findng:lint:x", "findng", Some("finding=")),
            ("Iteration:w2", "Iteration", Some("iteration=")),
            ("reviewd-by:bob", "reviewd-by", Some("field:\"reviewed by\"=")),
            ("created:>2026-01-01", "created", None),
            ("error:42", "error", None),
        ] {
            let expected = UnknownKey { key: key.to_string(), excluded: false, closest: closest.map(str::to_string) };
            assert_eq!(unknown_keys(input, &["iteration", "reviewed by"]), [expected], "{input}");
        }
        let excluded = |key: &str, closest: Option<&str>| UnknownKey { key: key.to_string(), excluded: true, closest: closest.map(str::to_string) };
        assert_eq!(unknown_keys("-asignee:bob -asignee:eve", &[]), [excluded("asignee", Some("assignee:"))]);
        // `-archived=` is an error, so it is not proposed.
        assert_eq!(unknown_keys("-archived:all", &[]), [excluded("archived", None)]);
    }

    #[test]
    fn empty_filters_are_known_keys_without_a_value() {
        let filter = |key: &str, excluded: bool| EmptyFilter { key: key.to_string(), excluded };
        for (input, expected) in [
            ("status:", vec![filter("status", false)]),
            ("status: todo", vec![filter("status", false)]),
            ("status:todo -Tag: -tag:\"\" -tag:''", vec![filter("Tag", true)]),
            ("tag: -tag: -owner: -me:", vec![filter("tag", false), filter("tag", true), filter("owner", true), filter("me", true)]),
            ("-tag:\"\"", vec![filter("tag", true)]),
            ("tag:''", vec![filter("tag", false)]),
            ("-\"tag\":", vec![filter("tag", true)]),
            ("/hub -tag: zebra/ -tag:", vec![filter("tag", true)]),
            ("-tag:, -release:\" \"", vec![filter("tag", true), filter("release", true)]),
            ("status:,tag:ui", vec![filter("status", false)]),
            ("q=hub -tag:", vec![filter("tag", true)]),
        ] {
            assert_eq!(empty_filters(input), expected, "{input}");
        }
        for input in
            ["", "tag:ui -tag:a,", "-\"tag:\"", "'tag:'", "title: -title: note: -note:", "/hub -tag: zebra/", "title:/hub tag: zebra/", "-tag:/x/", "-tag="]
        {
            assert_eq!(empty_filters(input), [], "{input}");
        }
    }

    #[test]
    fn an_operator_between_filters_is_found() {
        for (input, expected) in [
            ("tag:a OR tag:b", "OR"),
            ("tag:a  AND  priority:medium", "AND"),
            ("hub tag:a OR -tag:b", "OR"),
            ("tag:a tag:b OR area=x login", "OR"),
            ("login OR oauth tag:a AND status:\"In Progress\"", "AND"),
            ("/x y/ tag:a OR tag:b", "OR"),
        ] {
            assert_eq!(operator_between_filters(input), Some(expected), "{input}");
        }
        for input in [
            "",
            "OR",
            "tag:a OR",
            "OR tag:b",
            "tag:a,b",
            "tag:a or tag:b",
            "tag:a and tag:b",
            "tag:a \"OR\" tag:b",
            "tag:a 'AND' tag:b",
            "\"tag:a OR tag:b\"",
            "/tag:a OR tag:b/",
            "/x tag:a OR tag:b y/",
            "login OR oauth",
            "login OR tag:b",
            "tag:a AND login",
            "tag:a OR OR tag:b",
            "tag:a OR tag:b q=hub",
        ] {
            assert_eq!(operator_between_filters(input), None, "{input}");
        }
    }

    #[test]
    fn parentheses_around_filters_are_found() {
        for input in [
            "(tag:a OR tag:b)",
            "(tag:a or tag:b)",
            "( (tag:a) OR tag:b )",
            "((tag:a AND priority:high) OR tag:b)",
            "(tag:a)",
            "(-tag:a login)",
            "-(tag:a OR tag:b)",
            "hub (status:\"In Progress\" OR tag:b)",
            "(area=x OR affects>=1)",
            "(login tag:a)",
            "(login OR oauth tag:a) hub",
            "(title:hub OR title:zebra)",
            "(login title:hub)",
            "/x y/ (tag:a)",
        ] {
            assert!(has_parenthesized_filter(input), "{input}");
        }
        for input in [
            "",
            "()",
            "tag:a OR tag:b",
            "(hub zebra)",
            "(hub OR zebra) tag:a",
            "(hub zebra) tag:f(x)",
            "(hub -zebra)",
            "(error:42 http://example.org/a)",
            "tag:a)",
            "call(tag:a)",
            "\"(tag:a OR tag:b)\"",
            "tag:\"(a)\"",
            "/(tag:a|tag:b)/",
            "/x (tag:a y/",
            "(tag:a) q=hub",
        ] {
            assert!(!has_parenthesized_filter(input), "{input}");
        }
    }

    #[test]
    fn undeclared_fields_name_the_closest_filter() {
        let field = |key: &str, excluded: bool, closest: Option<&str>| UnknownKey { key: key.to_string(), excluded, closest: closest.map(str::to_string) };
        for (input, expected) in [
            ("Assigne=bob hub", field("assigne", false, Some("assignee:"))),
            ("assigne=bob field:assigne=eve", field("assigne", false, Some("assignee:"))),
            ("-assigne=bob -assigne=eve", field("assigne", true, Some("assignee:"))),
            ("owner=bob", field("owner", false, Some("owner:"))),
            ("reportr=bob", field("reportr", false, Some("reporter="))),
            ("iteraton=w2", field("iteraton", false, Some("Iteration="))),
            ("q=hub zone=x", field("zone", false, None)),
        ] {
            assert_eq!(undeclared_fields(input, &["Iteration"]), [expected], "{input}");
        }
        for input in ["hub asignee:bob", "status=todo -mine:no order=asc", "reporter=bob created=x", "iteration=w2 finding_seen=x", "field:\"due\"=friday"] {
            assert_eq!(undeclared_fields(input, &["Iteration"]), [], "{input}");
        }
    }

    #[test]
    fn search_text_on_purpose_has_no_unknown_key() {
        for input in [
            "",
            "hub zebra",
            "status:todo -tag:ui owner:bob",
            "http://example.org/a:b",
            "-http://example.org",
            "\"asignee:bob\"",
            "'asignee:bob'",
            "-\"asignee:bob\"",
            "/asignee:bob/",
            "/hub asignee:bob zebra/",
            "title:/hub asignee:bob zebra/",
            "title:hub -title:hub id:DEV-1 ref:x comment:y desc:z criteria:a",
            "asignee: status:",
            "12:30 main.rs:42 std::fs C:\\dir",
            "q=\"hub\" asignee:bob",
        ] {
            assert_eq!(unknown_keys(input, &["iteration"]), [], "{input}");
        }
    }

    #[test]
    fn any_word_query_needs_two_plain_words() {
        for input in [
            "",
            "hub",
            "hub hub",
            "hub -zebra",
            "status:todo -tag:ui",
            "hub status:todo",
            "\"hub zebra\"",
            "\"hub zebra\" login",
            "hub zebra -\"two words\"",
            "/hub|zebra/ login page",
            "title:/^hub/ login page",
            "title:hub title:zebra",
            "q=\"hub zebra\"",
            "hub zebra owner=",
        ] {
            assert_eq!(any_word_query(input), None, "{input}");
        }
    }
}
