//! What automation rules changed while a command or a REST request ran
//! (DEV-1779). Whoever wants to know collects on its thread; the rules record
//! each change there. Without a collection nothing is recorded.

use crate::types::TaskChange;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;

/// The key that carries the changes in a REST answer and in `--format json`;
/// left out when no rule changed anything.
pub const KEY: &str = "rule_changes";

/// One field a rule changed on a ticket.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RuleChange {
    pub id: String,
    pub rule: String,
    #[serde(flatten)]
    pub change: TaskChange,
}

/// Longest change shown as text; JSON has it whole.
const SHOWN_CHARS: usize = 300;

impl std::fmt::Display for RuleChange {
    /// "Automation rule 'x' changed DEV-1: status Todo → Done", on one line.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let change = self.change.to_string();
        let mut shown = change.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some((end, _)) = shown.char_indices().nth(SHOWN_CHARS) {
            shown.truncate(end);
            shown.push('…');
        }
        write!(f, "Automation rule '{}' changed {}: {shown}", self.rule, self.id)
    }
}

thread_local! {
    static COLLECTED: RefCell<Option<Vec<RuleChange>>> = const { RefCell::new(None) };
}

/// Collect on this thread from now on, for a process that makes one change
/// and ends; [`take`] hands the changes over.
pub fn start() {
    COLLECTED.with(|collected| {
        collected.borrow_mut().get_or_insert_default();
    });
}

pub fn collecting() -> bool {
    COLLECTED.with(|collected| collected.borrow().is_some())
}

pub fn record(changes: impl IntoIterator<Item = RuleChange>) {
    COLLECTED.with(|collected| {
        if let Some(collected) = collected.borrow_mut().as_mut() {
            collected.extend(changes);
        }
    });
}

/// The changes collected so far, each handed out once.
pub fn take() -> Vec<RuleChange> {
    COLLECTED.with(|collected| collected.borrow_mut().as_mut().map(std::mem::take).unwrap_or_default())
}

/// Restores the collection [`collect`] replaced, also on a panic: a server's
/// threads serve many requests.
struct Scope(Option<Vec<RuleChange>>);

impl Drop for Scope {
    fn drop(&mut self) {
        let outer = self.0.take();
        COLLECTED.with(|collected| *collected.borrow_mut() = outer);
    }
}

/// Run `f`, and return with its result what rules changed on this thread meanwhile.
pub fn collect<T>(f: impl FnOnce() -> T) -> (T, Vec<RuleChange>) {
    let _outer = Scope(COLLECTED.with(|collected| collected.replace(Some(Vec::new()))));
    let result = f();
    (result, take())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(new: &str) -> RuleChange {
        RuleChange { id: "T-1".into(), rule: "r".into(), change: TaskChange { field: "comment".into(), old: None, new: Some(new.into()) } }
    }

    #[test]
    fn only_a_collection_records_and_an_inner_one_keeps_its_own() {
        record([change("lost")]);
        assert!(!collecting() && take().is_empty());
        start();
        record([change("outer")]);
        let ((), inner) = collect(|| record([change("inner")]));
        assert_eq!(inner, [change("inner")]);
        assert_eq!(take(), [change("outer")]);
        assert!(collecting() && take().is_empty());
    }

    #[test]
    fn a_change_shows_on_one_short_line() {
        assert_eq!(change("a\n  b").to_string(), "Automation rule 'r' changed T-1: comment → a b");
        let long = change(&"é".repeat(900)).to_string();
        assert!(long.ends_with("é…") && long.chars().count() < 400, "{long}");
    }
}
