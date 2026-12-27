//! One spelling for values that differ only in letter case in the ticket files.

use std::collections::HashMap;

/// One spelling for each status, priority, type, person, tag or custom field
/// value, whatever the letter case in the ticket files (DEV-1930, DEV-2158, DEV-2184).
#[derive(Default)]
pub(crate) struct Spellings {
    known: HashMap<String, String>,
    exact: bool,
}

impl Spellings {
    /// Every value keeps its own spelling: projects and versions.
    pub(crate) fn exact() -> Self {
        Self { exact: true, ..Self::default() }
    }

    /// The spelling to count `value` under. One that isn't known yet keeps its own.
    /// Letter case is ignored as the task filters do, also for non-English letters.
    pub(crate) fn of(&mut self, value: String) -> String {
        if self.exact {
            return value;
        }
        self.known.entry(value.to_lowercase()).or_insert(value).clone()
    }

    /// The spellings to count one ticket's `values` under, each once.
    pub(crate) fn once(&mut self, values: impl IntoIterator<Item = String>) -> Vec<String> {
        let mut kept = Vec::new();
        for value in values {
            let value = self.of(value);
            if !kept.contains(&value) {
                kept.push(value);
            }
        }
        kept
    }
}
