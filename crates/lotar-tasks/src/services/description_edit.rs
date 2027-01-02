//! Small edits of a stored description: add text at its end, tick or clear
//! its checkboxes. The rest stays byte for byte (DEV-1553).

use crate::errors::{LoTaRError, LoTaRResult};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::fmt::Write;
use std::ops::Range;

/// Changes to make on a description as it is stored when they are applied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DescriptionEdit {
    /// Added at the end, after one blank line.
    pub append: Option<String>,
    /// Checkboxes to tick: a position from 1, or part of the item's text.
    pub check: Vec<String>,
    /// Checkboxes to clear, named the same way.
    pub uncheck: Vec<String>,
}

/// A Markdown checkbox of a description.
struct Checkbox {
    /// The character between the brackets.
    mark: Range<usize>,
    ticked: bool,
    /// The item's own text on one line, without nested items.
    text: String,
}

impl DescriptionEdit {
    pub fn is_empty(&self) -> bool {
        self.append.is_none() && self.check.is_empty() && self.uncheck.is_empty()
    }

    /// Refuse what is wrong whatever the description says.
    pub fn validate(&self) -> LoTaRResult<()> {
        if self.append.as_deref().is_some_and(|text| text.trim().is_empty()) {
            return Err(LoTaRError::ValidationError("The text to append is blank".into()));
        }
        if self.check.iter().chain(&self.uncheck).any(|wanted| wanted.trim().is_empty()) {
            return Err(LoTaRError::ValidationError("A checkbox to check or uncheck is blank: give its number or part of its text".into()));
        }
        Ok(())
    }

    /// The description after the edit. Every checkbox is looked up in the
    /// given description; one that can't be told fails the whole edit.
    pub fn apply(&self, description: Option<&str>) -> LoTaRResult<String> {
        self.validate()?;
        let mut result = description.unwrap_or_default().to_string();
        if !self.check.is_empty() || !self.uncheck.is_empty() {
            self.set_checkboxes(&mut result)?;
        }
        if let Some(text) = &self.append {
            append(&mut result, text);
        }
        Ok(result)
    }

    fn set_checkboxes(&self, description: &mut String) -> LoTaRResult<()> {
        let boxes = checkboxes(description);
        let mut wanted: Vec<Option<bool>> = vec![None; boxes.len()];
        let mut problems = Vec::new();
        let values = self.check.iter().map(|value| (value, true)).chain(self.uncheck.iter().map(|value| (value, false)));
        for (value, tick) in values {
            match find(&boxes, value) {
                Ok(index) if wanted[index] == Some(!tick) => problems.push(format!("Checkbox {} is both checked and unchecked", index + 1)),
                Ok(index) => wanted[index] = Some(tick),
                Err(problem) => problems.push(problem),
            }
        }
        if !problems.is_empty() {
            return Err(LoTaRError::ValidationError(format!("{}. {}", problems.join(". "), listing(&boxes))));
        }
        // From the end, so the earlier positions stay right.
        for (checkbox, tick) in boxes.iter().zip(wanted).rev() {
            if let Some(tick) = tick.filter(|tick| *tick != checkbox.ticked) {
                description.replace_range(checkbox.mark.clone(), if tick { "x" } else { " " });
            }
        }
        Ok(())
    }
}

/// The index of the one checkbox `wanted` names, or why there is none.
fn find(boxes: &[Checkbox], wanted: &str) -> Result<usize, String> {
    let wanted = one_line(wanted);
    if wanted.bytes().all(|byte| byte.is_ascii_digit()) {
        return wanted
            .parse::<usize>()
            .ok()
            .filter(|number| (1..=boxes.len()).contains(number))
            .map(|number| number - 1)
            .ok_or(format!("No checkbox {wanted}"));
    }
    let matching: Vec<usize> = boxes.iter().enumerate().filter(|(_, checkbox)| checkbox.text.contains(&wanted)).map(|(index, _)| index).collect();
    match matching.as_slice() {
        [index] => Ok(*index),
        [] => Err(format!("No checkbox matches '{wanted}'")),
        several => {
            let numbers: Vec<String> = several.iter().map(|index| (index + 1).to_string()).collect();
            Err(format!("'{wanted}' matches checkboxes {}", numbers.join(", ")))
        }
    }
}

fn listing(boxes: &[Checkbox]) -> String {
    if boxes.is_empty() {
        return "The description has no checkboxes".into();
    }
    let mut text = String::from("The description's checkboxes:");
    for (index, checkbox) in boxes.iter().enumerate() {
        let _ = write!(text, "\n{}. [{}] {}", index + 1, if checkbox.ticked { 'x' } else { ' ' }, checkbox.text);
    }
    text
}

/// How many checkboxes of a description are ticked, and how many it has.
pub fn count_checkboxes(description: &str) -> (usize, usize) {
    let boxes = checkboxes(description);
    (boxes.iter().filter(|checkbox| checkbox.ticked).count(), boxes.len())
}

/// The checkboxes not ticked yet: the number `--check` takes and the item's
/// text on one line.
pub fn open_checkboxes(description: &str) -> Vec<(usize, String)> {
    let numbered = checkboxes(description).into_iter().zip(1..);
    numbered.filter(|(checkbox, _)| !checkbox.ticked).map(|(checkbox, number)| (number, checkbox.text)).collect()
}

/// The checkboxes in the order they are written. The Markdown parser finds
/// them, so one shown in a code block or an HTML comment is none.
fn checkboxes(description: &str) -> Vec<Checkbox> {
    let mut boxes: Vec<Checkbox> = Vec::new();
    // Where the text of the last checkbox starts, until its end is found.
    let mut open: Option<usize> = None;
    for (event, range) in Parser::new_ext(description, Options::ENABLE_TASKLISTS).into_offset_iter() {
        let text_end = match &event {
            Event::Start(Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. } | Tag::Image { .. }) => None,
            Event::Start(_) => Some(range.start),
            Event::End(TagEnd::Item | TagEnd::Paragraph) => Some(range.end),
            _ => None,
        };
        if let (Some(end), Some(start)) = (text_end, open)
            && let Some(last) = boxes.last_mut()
        {
            last.text = one_line(&description[start..end.max(start)]);
            open = None;
        }
        if let Event::TaskListMarker(ticked) = event {
            boxes.push(Checkbox { mark: range.start + 1..range.end - 1, ticked, text: String::new() });
            open = Some(range.end);
        }
    }
    boxes
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Add `text` after one blank line; a blank description becomes the text.
fn append(description: &mut String, text: &str) {
    if description.trim().is_empty() {
        *description = text.to_string();
        return;
    }
    let tail = &description[description.trim_end().len()..];
    let breaks = tail.matches('\n').count();
    // A last line of only spaces is the blank line once it is ended.
    let missing = 2_usize.saturating_sub(breaks).max(usize::from(!tail.ends_with('\n')));
    description.push_str(&"\n".repeat(missing));
    description.push_str(text.trim_start_matches(['\n', '\r']));
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "Intro.\n\n## Done when\n\n- [ ] the `list` command works\n  on wrapped lines\n- [x] docs list it\n  - [ ] nested **bold** item\n* [X] shouted\n1. [ ] numbered\n\n```md\n- [ ] in a fence\n```\n\n    - [ ] indented code\n\n<!--\n- [ ] in a comment\n-->\n";

    fn edit(append: Option<&str>, check: &[&str], uncheck: &[&str]) -> DescriptionEdit {
        let owned = |values: &[&str]| values.iter().map(|value| (*value).to_string()).collect();
        DescriptionEdit { append: append.map(str::to_string), check: owned(check), uncheck: owned(uncheck) }
    }

    #[test]
    fn counts_the_ticked_checkboxes() {
        assert_eq!(count_checkboxes(TEXT), (2, 5));
        assert_eq!(count_checkboxes("No boxes, only [x] text."), (0, 0));
    }

    #[test]
    fn lists_the_open_checkboxes_with_their_numbers() {
        let open = [(1, "the `list` command works on wrapped lines"), (3, "nested **bold** item"), (5, "numbered")];
        assert_eq!(open_checkboxes(TEXT), open.map(|(number, text)| (number, text.to_string())));
    }

    fn error(edit: &DescriptionEdit, description: &str) -> String {
        match edit.apply(Some(description)) {
            Err(LoTaRError::ValidationError(message)) => message,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn append_leaves_one_blank_line_and_the_rest_as_it_is() {
        for (before, after) in [
            ("", "new"),
            (" \n", "new"),
            ("old", "old\n\nnew"),
            ("old  ", "old  \n\nnew"),
            ("old\n", "old\n\nnew"),
            ("old\r\n", "old\r\n\nnew"),
            ("old\n\n", "old\n\nnew"),
            ("old\n  ", "old\n  \nnew"),
            ("\told \n\n\n", "\told \n\n\nnew"),
        ] {
            assert_eq!(edit(Some("new"), &[], &[]).apply(Some(before)).unwrap(), after, "{before:?}");
        }
        assert_eq!(edit(Some("new"), &[], &[]).apply(None).unwrap(), "new");
        assert_eq!(edit(Some("\n\n  new\n"), &[], &[]).apply(Some("old")).unwrap(), "old\n\n  new\n");
    }

    #[test]
    fn only_the_mark_of_the_named_box_changes() {
        let by_text = edit(None, &["command works on wrapped"], &["docs list"]).apply(Some(TEXT)).unwrap();
        assert_eq!(by_text, TEXT.replace("- [ ] the `list`", "- [x] the `list`").replace("- [x] docs", "- [ ] docs"));
        assert_eq!(edit(None, &["1"], &["2"]).apply(Some(TEXT)).unwrap(), by_text);
        assert_eq!(edit(None, &["nested **bold**", "5"], &["4"]).apply(Some(TEXT)).unwrap(), {
            TEXT.replace("- [ ] nested", "- [x] nested").replace("[X]", "[ ]").replace("1. [ ]", "1. [x]")
        });
        // Already in that state: nothing changes, `[X]` included.
        assert_eq!(edit(None, &["shouted", "2"], &["1"]).apply(Some(TEXT)).unwrap(), TEXT);
        let crlf = "- [ ] eins\r\n- [ ] zwölf ü\r\n";
        assert_eq!(edit(None, &["zwölf"], &[]).apply(Some(crlf)).unwrap(), "- [ ] eins\r\n- [x] zwölf ü\r\n");
    }

    #[test]
    fn a_box_that_cannot_be_told_fails_with_the_list() {
        let list = "The description's checkboxes:\n1. [ ] the `list` command works on wrapped lines\n2. [x] docs list it\n3. [ ] nested **bold** item\n4. [x] shouted\n5. [ ] numbered";
        for (check, problem) in [
            ("list", "'list' matches checkboxes 1, 2"),
            ("in a fence", "No checkbox matches 'in a fence'"),
            ("Shouted", "No checkbox matches 'Shouted'"),
            ("0", "No checkbox 0"),
            ("6", "No checkbox 6"),
            ("99999999999999999999999", "No checkbox 99999999999999999999999"),
        ] {
            assert_eq!(error(&edit(None, &["1", check], &[]), TEXT), format!("{problem}. {list}"));
        }
        assert_eq!(error(&edit(None, &["1"], &["the `list`"]), TEXT), format!("Checkbox 1 is both checked and unchecked. {list}"));
        assert_eq!(error(&edit(None, &["x"], &[]), "no boxes"), "No checkbox matches 'x'. The description has no checkboxes");
    }

    #[test]
    fn blank_values_are_refused() {
        for blank in [edit(Some(" \n"), &[], &[]), edit(None, &[""], &[]), edit(None, &[], &[" "])] {
            assert!(error(&blank, TEXT).contains("blank"));
        }
    }

    #[test]
    fn boxes_are_matched_before_the_text_is_added() {
        let both = edit(Some("- [ ] numbered too"), &["numbered"], &[]).apply(Some("1. [ ] numbered")).unwrap();
        assert_eq!(both, "1. [x] numbered\n\n- [ ] numbered too");
    }
}
