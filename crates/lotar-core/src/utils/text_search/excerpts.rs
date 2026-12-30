//! Where a query matched a task, as one-line excerpts (DEV-2354).

use super::{
    Field, FoldedField, Matcher, SearchDocument, SearchQuery, Term, exact_score, folded_fields, is_combining_mark, push_folded, within_typos, word_indices,
};
use serde::Serialize;
use std::cmp::Reverse;
use std::ops::Range;

/// Most characters of an excerpt, its `… ` and ` …` included.
const MAX_CHARS: usize = 200;
/// What the text of an excerpt cut on both sides can take of them.
const CUT_CHARS: usize = MAX_CHARS - 4;
/// Characters shown before the match.
const LEAD_CHARS: usize = 60;
/// Most excerpts of one task.
const MAX_EXCERPTS: usize = 3;

/// One place where a query matched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TextMatch {
    /// `subtitle`, `description`, `acceptance_criteria`, `reference` or `comment`.
    pub field: &'static str,
    /// The number `lotar show <ID> --comment <N>` takes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<usize>,
    pub excerpt: String,
}

/// The places where a query matched one task.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TextMatches {
    pub matches: Vec<TextMatch>,
    /// How many more excerpts the task has.
    #[serde(rename = "matches_omitted", skip_serializing_if = "is_zero")]
    pub omitted: usize,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde passes a reference")]
fn is_zero(count: &usize) -> bool {
    *count == 0
}

impl Field {
    /// The name of a field with excerpts: a list prints the others in full.
    fn excerpt_name(self) -> Option<&'static str> {
        match self {
            Field::Id | Field::Title | Field::Tag => None,
            Field::Subtitle => Some("subtitle"),
            Field::Description => Some("description"),
            Field::AcceptanceCriteria => Some("acceptance_criteria"),
            Field::Reference => Some("reference"),
            Field::Comment => Some("comment"),
        }
    }
}

/// An excerpt that could be shown: the part of a text, and the terms that
/// match in it.
struct Place {
    text: usize,
    part: Range<usize>,
    terms: Vec<usize>,
}

impl SearchQuery {
    /// Whether [`Self::matches_in`] can find anything: a term that is not
    /// excluded searches a field with excerpts.
    pub fn has_excerpts(&self) -> bool {
        self.terms.iter().any(|term| !term.negated && term.scope.is_none_or(|scope| scope.iter().any(|field| field.excerpt_name().is_some())))
    }

    /// Where the query matched a task that it found. Of more places than fit,
    /// those that show every term come first, then those in other texts.
    pub fn matches_in(&self, doc: &SearchDocument<'_>) -> TextMatches {
        let terms: Vec<&Term> = self.terms.iter().filter(|term| !term.negated).collect();
        doc.with_texts(&terms, |doc| Self::places_in(doc, &terms))
    }

    /// [`Self::matches_in`] for the terms that are not excluded.
    fn places_in(doc: &SearchDocument<'_>, terms: &[&Term]) -> TextMatches {
        let fields = folded_fields(doc, terms);
        // The search tolerates typos in a word only when no task contains it,
        // so a found task without the word matched by one.
        let with_typos: Vec<bool> = terms.iter().map(|term| !term.matchers.iter().any(|matcher| exact_score(matcher, term, &fields).is_some())).collect();

        let texts: Vec<(&FoldedField<'_>, &'static str, Line)> =
            fields.iter().filter_map(|field| Some((field, field.field.excerpt_name()?, Line::new(field.raw)))).collect();
        let mut places: Vec<Place> = Vec::new();
        for (text, (field, _, line)) in texts.iter().enumerate() {
            let mut found: Vec<(Range<usize>, usize)> = Vec::new();
            for (t, term) in terms.iter().enumerate().filter(|(_, term)| term.searches(field.field)) {
                for matcher in &term.matchers {
                    found.extend(line.find(matcher, field.raw, with_typos[t]).into_iter().map(|range| (range, t)));
                }
            }
            found.sort_by_key(|(range, _)| (range.start, range.end));
            places.extend(line.parts(&found).into_iter().map(|(part, terms)| Place { text, part, terms }));
        }

        let mut shown: Vec<usize> = Vec::new();
        while shown.len() < MAX_EXCERPTS.min(places.len()) {
            let new_terms = |place: &Place| (0..terms.len()).filter(|t| place.terms.contains(t) && !shown.iter().any(|&i| places[i].terms.contains(t))).count();
            let new_text = |place: &Place| !shown.iter().any(|&i| places[i].text == place.text);
            let rest = places.iter().enumerate().filter(|(i, _)| !shown.contains(i));
            let Some((best, _)) = rest.max_by_key(|(i, place)| (new_terms(place), new_text(place), Reverse(*i))) else { break };
            shown.push(best);
        }
        shown.sort_unstable();
        let matches = shown.iter().map(|&i| {
            let (field, name, line) = &texts[places[i].text];
            TextMatch { field: name, comment: field.comment, excerpt: line.excerpt(&places[i].part) }
        });
        TextMatches { matches: matches.collect(), omitted: places.len() - shown.len() }
    }
}

/// A text on one line, each run of whitespace a single space.
struct Line {
    text: String,
    /// For each byte of the original text, and its end, the place in `text`.
    from_raw: Vec<usize>,
    /// `text` folded, as words and phrases are matched.
    folded: String,
    /// For each byte of `folded`, the start of its character in `text`.
    from_folded: Vec<usize>,
}

impl Line {
    fn new(raw: &str) -> Self {
        let mut text = String::with_capacity(raw.len());
        let mut from_raw = Vec::with_capacity(raw.len() + 1);
        let mut space = false;
        for c in raw.chars() {
            if c.is_whitespace() {
                space = !text.is_empty();
            } else if std::mem::take(&mut space) {
                text.push(' ');
            }
            from_raw.resize(from_raw.len() + c.len_utf8(), text.len());
            if !c.is_whitespace() {
                text.push(c);
            }
        }
        from_raw.push(text.len());

        let mut folded = String::with_capacity(text.len());
        let mut from_folded = Vec::with_capacity(text.len());
        for (start, c) in text.char_indices() {
            push_folded(&mut folded, c);
            from_folded.resize(folded.len(), start);
        }
        Self { text, from_raw, folded, from_folded }
    }

    /// Where a matcher matches, as places in `text`.
    fn find(&self, matcher: &Matcher, raw: &str, with_typos: bool) -> Vec<Range<usize>> {
        match matcher {
            Matcher::Word(word) if with_typos => {
                let Some(max_edits) = matcher.typo_budget() else { return Vec::new() };
                let term: Vec<char> = word.chars().collect();
                word_indices(&self.folded)
                    .filter(|(_, word)| within_typos(&term, word, max_edits))
                    .map(|(start, word)| self.unfold(start..start + word.len()))
                    .collect()
            }
            Matcher::Word(text) | Matcher::Phrase(text) => {
                self.folded.match_indices(text.as_str()).map(|(start, found)| self.unfold(start..start + found.len())).collect()
            }
            Matcher::Regex(regex) => {
                let place = |found: regex::Match<'_>| self.from_raw[found.start()]..self.from_raw[found.end()];
                let found: Vec<_> = regex.find_iter(raw).map(place).filter(|range| !range.is_empty()).collect();
                // A pattern such as `/^/` matches without any text.
                if found.is_empty() { regex.find(raw).map(place).into_iter().collect() } else { found }
            }
            // Only IDs, which have no excerpt.
            Matcher::Exact(_) => Vec::new(),
        }
    }

    /// The place in `text` of a non-empty place in `folded`.
    fn unfold(&self, folded: Range<usize>) -> Range<usize> {
        let last = self.from_folded[folded.end - 1];
        let width = self.text[last..].chars().next().map_or(0, char::len_utf8);
        self.from_folded[folded.start]..last + width
    }

    /// The parts of `text` that show the places `found`, sorted by start, each
    /// with the terms found in it. A place that a part shows whole gets no
    /// part of its own.
    fn parts(&self, found: &[(Range<usize>, usize)]) -> Vec<(Range<usize>, Vec<usize>)> {
        let chars: Vec<(usize, char)> = self.text.char_indices().collect();
        let mut parts: Vec<(Range<usize>, Vec<usize>)> = Vec::new();
        for (place, term) in found {
            match parts.last_mut() {
                Some((part, terms)) if place.end <= part.end => terms.push(*term),
                _ => parts.push((self.part_around(&chars, place), vec![*term])),
            }
        }
        parts
    }

    /// What an excerpt shows around one place: cut between words where it can,
    /// never inside a character or before its accent.
    fn part_around(&self, chars: &[(usize, char)], place: &Range<usize>) -> Range<usize> {
        if chars.len() <= MAX_CHARS {
            return 0..self.text.len();
        }
        let index = |byte: usize| chars.partition_point(|(start, _)| *start < byte);
        let is_space = |i: usize| chars[i].1 == ' ';
        let is_accent = |i: usize| is_combining_mark(chars[i].1);
        let (first, after) = (index(place.start), index(place.end));

        let mut start = first.saturating_sub(LEAD_CHARS).min(chars.len() - CUT_CHARS);
        let mut end = start + CUT_CHARS;
        if start > 0 && !is_space(start - 1) {
            let between_words = (start..first).find(|&i| is_space(i));
            start = between_words.unwrap_or_else(|| (start..first).find(|&i| !is_accent(i)).unwrap_or(first));
        }
        if end < chars.len() && !is_space(end) {
            // A match longer than the excerpt is cut itself.
            let earliest = if after <= end { after } else { first + 1 };
            let between_words = (earliest..end).rev().find(|&i| is_space(i));
            end = between_words.unwrap_or_else(|| (earliest..=end).rev().find(|&i| !is_accent(i)).unwrap_or(end));
        }
        chars[start].0..chars.get(end).map_or(self.text.len(), |(byte, _)| *byte)
    }

    fn excerpt(&self, part: &Range<usize>) -> String {
        let before = if part.start > 0 { "… " } else { "" };
        let after = if part.end < self.text.len() { " …" } else { "" };
        format!("{before}{}{after}", self.text[part.clone()].trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::task_row::References;
    use crate::types::TaskComment;

    /// The matches of a query in a ticket with this description, title "Alpha".
    fn matches(query: &str, description: &str) -> TextMatches {
        let doc = SearchDocument {
            id: "WEB-1",
            title: "Alpha",
            subtitle: None,
            description: Some(description),
            tags: &[],
            acceptance_criteria: &[],
            comments: &[],
            references: References::Whole(&[]),
            moved_from: &[],
            file: None,
        };
        let query = SearchQuery::parse(query);
        assert!(query.score(&doc).is_some(), "the ticket is found");
        query.matches_in(&doc)
    }

    fn excerpts(query: &str, description: &str) -> Vec<String> {
        matches(query, description).matches.into_iter().map(|found| found.excerpt).collect()
    }

    #[test]
    fn a_short_text_is_shown_whole_on_one_line() {
        for query in ["push", "\"push gave\"", "/push\\s+gave/", "comes push", "psuh", "/^/", "/x*/"] {
            assert_eq!(excerpts(query, "  It comes:\n\n- `git push`\n  push gave\tup\n"), ["It comes: - `git push` push gave up"], "{query}");
        }
    }

    #[test]
    fn a_long_text_is_cut_between_words_around_the_match() {
        let text = format!("{} the needle here {}", "before ".repeat(100), "after ".repeat(100));
        for query in ["needle", "\"the needle\"", "/the\\sneedle/", "needel"] {
            let [excerpt] = excerpts(query, &text).try_into().unwrap();
            assert!(excerpt.starts_with("… before ") && excerpt.contains(" the needle here after ") && excerpt.ends_with(" after …"), "{query}: {excerpt}");
            assert!(excerpt.chars().count() <= MAX_CHARS, "{query}: {excerpt}");
        }
        assert!(excerpts("first", &format!("first {}", "after ".repeat(100)))[0].starts_with("first after"));
        assert!(excerpts("last", &format!("{} last", "before ".repeat(100)))[0].ends_with("before last"));
    }

    #[test]
    fn cutting_and_folding_keep_characters_whole() {
        // Without spaces the cut falls between any two characters.
        for unit in ["ß", "日本", "🦀", "e\u{301}", "ǽx", "İ"] {
            for shift in 0..4 {
                let text = format!("{}{}needle{}", "x".repeat(shift), unit.repeat(150), unit.repeat(150));
                let [excerpt] = excerpts("needle", &text).try_into().unwrap();
                assert!(excerpt.contains("needle") && excerpt.chars().count() <= MAX_CHARS, "{unit}: {excerpt}");
                assert!(!excerpt.starts_with("… \u{301}"), "{excerpt}");
                let last = excerpt.trim_end_matches(" …");
                assert!(!unit.ends_with('\u{301}') || last.ends_with('\u{301}'), "{excerpt}");
            }
        }
        assert_eq!(excerpts("uber", "Ärger ÜBER Größe"), ["Ärger ÜBER Größe"]);
        assert_eq!(excerpts("grosse", "Ärger über Größe"), ["Ärger über Größe"]);
    }

    #[test]
    fn a_match_longer_than_an_excerpt_is_cut() {
        let text = format!("start {} stop", "word ".repeat(200));
        let [excerpt] = excerpts("/start.*stop/", &text).try_into().unwrap();
        assert!(excerpt.starts_with("start word") && excerpt.ends_with("word …") && excerpt.chars().count() <= MAX_CHARS, "{excerpt}");
    }

    #[test]
    fn every_term_is_shown_before_a_second_place_of_one() {
        let gap = "filler ".repeat(60);
        let text = format!("one a {gap} one b {gap} one c {gap} one d {gap} two");
        let found = matches("one two", &text);
        assert_eq!((found.matches.len(), found.omitted), (MAX_EXCERPTS, 2));
        assert!(found.matches[0].excerpt.starts_with("one a") && found.matches[2].excerpt.ends_with("two"), "{found:?}");
    }

    #[test]
    fn a_match_in_another_text_comes_before_a_second_place_of_one() {
        let gap = "filler ".repeat(60);
        let long = format!("needle {gap} needle {gap} needle {gap} needle");
        let comment = |text: &str, deleted: bool| {
            let mut comment = TaskComment::new("2026-01-01".into(), None, text.into());
            comment.deleted_at = deleted.then(|| "2026-01-02".to_string());
            comment
        };
        let comments = [comment("needle deleted", true), comment("needle kept", false)];
        let doc = SearchDocument {
            id: "WEB-1",
            title: "Needle",
            subtitle: Some("A needle"),
            description: Some(&long),
            tags: &[],
            acceptance_criteria: &[],
            comments: &comments,
            references: References::Whole(&[]),
            moved_from: &[],
            file: None,
        };
        let found = SearchQuery::parse("needle").matches_in(&doc);
        let shown: Vec<_> = found.matches.iter().map(|found| (found.field, found.comment)).collect();
        assert_eq!((shown, found.omitted), (vec![("subtitle", None), ("description", None), ("comment", Some(2))], 3));
    }

    #[test]
    fn exclusions_and_fields_the_list_prints_have_no_excerpt() {
        assert_eq!(matches("alpha", "Nothing here"), TextMatches::default());
        // The title has the word, so no typo of it counts.
        assert_eq!(matches("alpha", "An alpah"), TextMatches::default());
        assert_eq!(matches("title:alpha -beta", "alpha"), TextMatches::default());
        for (query, expected) in
            [("", false), ("-login", false), ("title:login id:WEB-1", false), ("login", true), ("-draft comment:login", true), ("desc:/x/", true)]
        {
            assert_eq!(SearchQuery::parse(query).has_excerpts(), expected, "{query}");
        }
    }
}
