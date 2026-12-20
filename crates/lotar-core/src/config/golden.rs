//! Golden scenarios over every config field (DEV-1211, DEV-1509, DEV-1510),
//! shared with the crate that registers a [`crate::config::section`]: it runs
//! them with its section and its own keys, against fixtures recorded before
//! its keys moved out of lotar-core (DEV-1506).

use serde_json::{Map, Value};

/// A registered section's part of the golden scenarios.
pub trait GoldenExtras {
    /// Values for the section's keys that the defaults leave out, in global layer `n`.
    fn hand_values(&self, n: u8) -> Map<String, Value>;
    /// A flat field that is not a top-level key of `GlobalConfig`.
    fn nested_field(&self, flat: &str) -> bool;
    /// The section's keys a project sets blank, over a project that sets every key.
    fn blank_project_values(&self) -> Map<String, Value>;
    /// One of the section's keys set alone in a project.
    fn one_project_key(&self) -> Map<String, Value>;
    /// How many keys the section adds to `ProjectConfig`.
    fn project_keys(&self) -> usize;
    /// `config set` values for the section's fields.
    fn set_values(&self) -> &'static [&'static str];
}

/// No section: lotar-core's own scenarios.
pub struct NoExtras;

impl GoldenExtras for NoExtras {
    fn hand_values(&self, _n: u8) -> Map<String, Value> {
        Map::new()
    }
    fn nested_field(&self, _flat: &str) -> bool {
        false
    }
    fn blank_project_values(&self) -> Map<String, Value> {
        Map::new()
    }
    fn one_project_key(&self) -> Map<String, Value> {
        Map::new()
    }
    fn project_keys(&self) -> usize {
        0
    }
    fn set_values(&self) -> &'static [&'static str] {
        &[]
    }
}

/// The layer merges' output.
pub fn merge_output(extras: &dyn GoldenExtras) -> String {
    crate::config::resolution::merge_golden_tests::output(extras)
}

/// Canonical YAML and `config inspect` labels.
pub fn canonical_output(extras: &dyn GoldenExtras) -> String {
    crate::config::source_labels::canonical_golden_tests::output(extras)
}

/// `config set`, validate and clear of every settable field.
pub fn set_output(extras: &dyn GoldenExtras) -> String {
    crate::config::operations::set_golden_tests::output(extras)
}

/// The layer fixtures set every field, and a layer over the defaults comes through whole.
pub fn check_fixtures(extras: &dyn GoldenExtras) {
    crate::config::resolution::merge_golden_tests::check_fixtures_set_every_field(extras);
    crate::config::resolution::merge_golden_tests::check_every_field_is_taken(extras);
}

/// Compare `actual` with the golden file at `path`; with `LOTAR_UPDATE_GOLDEN`
/// set, write it instead.
pub fn compare(path: &str, actual: &str) {
    if std::env::var_os("LOTAR_UPDATE_GOLDEN").is_some() {
        std::fs::write(path, actual).expect("writes the golden file");
        return;
    }
    let expected = std::fs::read_to_string(path).expect("the golden file exists; regenerate with LOTAR_UPDATE_GOLDEN=1");
    if actual != expected {
        let first = actual.lines().zip(expected.lines()).position(|(a, e)| a != e).unwrap_or(0);
        panic!(
            "output differs from {path} at line {}:\n  actual:   {}\n  expected: {}",
            first + 1,
            actual.lines().nth(first).unwrap_or(""),
            expected.lines().nth(first).unwrap_or("")
        );
    }
}
