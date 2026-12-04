//! History entries that git already keeps in full are stored as summaries
//! (DEV-1001 relationships, DEV-1028 descriptions), and legacy entries can be
//! compacted to the same form.

use crate::types::TaskChange;
use std::collections::BTreeMap;

/// A description change records how many lines were added and removed, not
/// the texts: `lotar task diff` and `lotar task at` read them from git.
pub(crate) fn description_change(before: Option<&str>, after: Option<&str>) -> TaskChange {
    let before = before.unwrap_or_default();
    let after = after.unwrap_or_default();
    let mut remaining = BTreeMap::new();
    for line in before.lines() {
        *remaining.entry(line).or_insert(0usize) += 1;
    }
    let mut added = 0;
    for line in after.lines() {
        match remaining.get_mut(line) {
            Some(count) if *count > 0 => *count -= 1,
            _ => added += 1,
        }
    }
    let removed: usize = remaining.values().sum();
    TaskChange { field: "description".into(), old: None, new: Some(format!("+{added} -{removed} lines")) }
}

fn is_description_summary(change: &TaskChange) -> bool {
    let Some(new) = change.new.as_deref() else {
        return false;
    };
    let counts = |text: &str, sign: char| text.strip_prefix(sign).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    change.old.is_none()
        && new.strip_suffix(" lines").and_then(|counts_text| counts_text.split_once(' ')).is_some_and(|(plus, minus)| counts(plus, '+') && counts(minus, '-'))
}

/// The compact form of a legacy relationship or description change, or
/// `None` when it is compact already or its payload is not recognized.
pub fn compact_legacy_change(change: &TaskChange) -> Option<TaskChange> {
    match change.field.as_str() {
        "relationships" => super::relationship_history::compact_legacy_change(change),
        "description" if !is_description_summary(change) => Some(description_change(change.old.as_deref(), change.new.as_deref())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy(old: Option<&str>, new: Option<&str>) -> TaskChange {
        TaskChange { field: "description".into(), old: old.map(str::to_string), new: new.map(str::to_string) }
    }

    #[test]
    fn description_summary_counts_added_and_removed_lines() {
        assert_eq!(description_change(None, Some("a\nb")).new.as_deref(), Some("+2 -0 lines"));
        assert_eq!(description_change(Some("a\nb\nc"), None).new.as_deref(), Some("+0 -3 lines"));
        assert_eq!(description_change(Some("a\nb\nb"), Some("b\nc\na")).new.as_deref(), Some("+1 -1 lines"));
    }

    #[test]
    fn legacy_description_entries_compact_once() {
        let compact = compact_legacy_change(&legacy(Some("old"), Some("old\nnew"))).unwrap();
        assert_eq!(compact, legacy(None, Some("+1 -0 lines")));
        assert_eq!(compact_legacy_change(&compact), None);
        // A legacy entry that set the description from empty is compacted too.
        assert_eq!(compact_legacy_change(&legacy(None, Some("+1 more lines"))), Some(legacy(None, Some("+1 -0 lines"))));
        assert_eq!(compact_legacy_change(&TaskChange { field: "title".into(), old: Some("a".into()), new: Some("b".into()) }), None);
    }
}
