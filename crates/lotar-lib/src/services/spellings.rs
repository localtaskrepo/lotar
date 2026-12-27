//! One spelling for values that differ only in letter case in the ticket files.

use std::collections::HashMap;

/// One spelling for each status, priority, type or person, whatever the letter
/// case in the ticket files (DEV-1930, DEV-2158).
#[derive(Default)]
pub(crate) struct Spellings(HashMap<String, String>);

impl Spellings {
    /// The spelling to count `value` under. One that isn't known yet keeps its own.
    pub(crate) fn of(&mut self, value: String) -> String {
        self.0.entry(value.to_ascii_lowercase()).or_insert(value).clone()
    }
}
