//! DEV-2164: `lotar task timeline` prints a link change in words, from the
//! JSON the history stores, and the stored values stay as they are.

use crate::common::TestFixtures;
use crate::common::cli::{Run, lotar_in};
use serde_json::{Value, json};

/// LC-1 to LC-3 without links.
fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: LC\n").unwrap();
    for title in ["One", "Two", "Three"] {
        lotar_in(fixtures.get_temp_path()).succeeds(&["add", title]);
    }
    fixtures
}

/// What the timeline of LC-1 says after the actor, one line per entry.
fn timeline(fixtures: &TestFixtures) -> Vec<String> {
    let text = lotar_in(fixtures.get_temp_path()).stdout_ok(&["task", "timeline", "1"]);
    text.trim_end().lines().map(|line| line.split_once(": ").unwrap_or_else(|| panic!("not an entry: {line:?} in\n{text}")).1.to_string()).collect()
}

/// The changes `--format json` gives for LC-1.
fn json_changes(fixtures: &TestFixtures) -> Vec<Value> {
    let text = lotar_in(fixtures.get_temp_path()).stdout_ok(&["--format", "json", "task", "timeline", "1"]);
    let timeline: Value = serde_json::from_str(&text).unwrap();
    timeline["entries"].as_array().unwrap().iter().flat_map(|entry| entry["changes"].as_array().unwrap().clone()).collect()
}

/// Gives LC-1 one history entry with these relationship values.
fn write_history(fixtures: &TestFixtures, old: Option<&str>, new: Option<&str>) {
    let file = fixtures.tasks_root.join("LC/1.yml");
    let mut task: Value = serde_yaml_ng::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let mut change = json!({"field": "relationships"});
    for (key, value) in [("old", old), ("new", new)] {
        if let Some(value) = value {
            change[key] = json!(value);
        }
    }
    task["history"] = json!([{"at": "2026-01-02T03:04:05Z", "actor": "ana", "changes": [change]}]);
    std::fs::write(&file, serde_yaml_ng::to_string(&task).unwrap()).unwrap();
}

#[test]
fn link_changes_read_in_words_and_stay_stored_as_json() {
    let fixtures = workspace();
    for (args, shown) in [
        (&["add", "LC-1", "--depends-on", "LC-2", "--related", "LC-3"][..], "relationships + depends-on LC-2, + related LC-3"),
        (&["remove", "LC-1", "LC-3", "--kind", "related"], "relationships - related LC-3"),
        (&["move", "LC-1", "LC-2", "--from", "depends-on", "--to", "blocks"], "relationships - depends-on LC-2, + blocks LC-2"),
        (&["add", "LC-1", "--parent", "LC-3"], "relationships + parent LC-3"),
    ] {
        lotar_in(fixtures.get_temp_path()).succeeds(&[&["task", "relationships"], args].concat());
        assert_eq!(timeline(&fixtures).last().unwrap(), shown);
    }
    assert_eq!(
        json_changes(&fixtures)[2],
        json!({"field": "relationships", "old": r#"removed: {"depends_on":["LC-2"]}"#, "new": r#"added: {"blocks":["LC-2"]}"#})
    );
}

#[test]
fn a_recorded_link_change_names_every_id_and_kind() {
    let fixtures = workspace();
    for (old, new, shown) in [
        (Some(r#"removed: {"parent":"LC-2"}"#), Some(r#"added: {"parent":"LC-3"}"#), "- parent LC-2, + parent LC-3"),
        (None, Some(r#"added: {"related":["LC-2","LC-3"],"duplicate_of":"std:STD-4"}"#), "+ related LC-2, LC-3, + duplicate-of std:STD-4"),
        // Kinds lotar does not know keep their key.
        (None, Some(r#"added: {"informs_on":["LC-2"],"blocks":["LC-3"],"weight":2}"#), "+ blocks LC-3, + informs_on LC-2, + weight 2"),
    ] {
        write_history(&fixtures, old, new);
        assert_eq!(timeline(&fixtures), [format!("relationships {shown}")]);
    }
}

#[test]
fn an_unreadable_value_prints_as_stored_on_one_line() {
    let fixtures = workspace();
    for (old, new, shown) in [
        (Some(r#"{"related":["LC-2"]}"#), Some(r#"{"related":["LC-3"]}"#), r#"{"related":["LC-2"]} → {"related":["LC-3"]}"#),
        (None, Some("added:\nodd:\n  1: LC-2"), "→ added: odd: 1: LC-2"),
        (None, Some("by hand"), "→ by hand"),
        (Some(r#"removed: {"related":["LC-2"]}"#), Some("by hand"), r#"removed: {"related":["LC-2"]} → by hand"#),
        (None, Some(r#"added: {"related":5}"#), r#"→ added: {"related":5}"#),
        (Some("removed: {}"), None, "removed: {} → (cleared)"),
    ] {
        write_history(&fixtures, old, new);
        assert_eq!(timeline(&fixtures), [format!("relationships {shown}")]);
    }
}
