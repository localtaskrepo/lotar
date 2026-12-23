//! DEV-1676: a quoted query that starts with an excluded filter finds the same
//! tasks as with the search word in front, and short flags stay flags.

use crate::common;
use common::cli::{Run, silent_in};
use serde_json::Value;
use std::path::Path;

/// AB-1 and AB-2 match the word `merge`; only AB-1 matches the excluded values.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("AB")).unwrap();
    std::fs::write(
        tasks.join("config.yml"),
        "default:\n  project: AB\nissue:\n  states: [Todo, In Progress, Done]\n  types: [Feature, Bug]\n  priorities: [Low, High]\ncustom:\n  fields: [iteration]\n",
    )
    .unwrap();
    for (number, fields) in [
        (1, "title: draft merge effort:1h\nstatus: In Progress\npriority: Low\ntype: Bug\nassignee: mallox\ntags: [spare]\ncustom_fields:\n  iteration: one\n"),
        (2, "title: final merge\nstatus: Todo\npriority: High\ntype: Feature\nassignee: alice\n"),
        (3, "title: other\nstatus: Todo\npriority: High\ntype: Feature\n"),
    ] {
        std::fs::write(tasks.join(format!("AB/{number}.yml")), format!("{fields}created: 2026-01-01T00:00:00Z\n")).unwrap();
    }
    tmp
}

fn ids(ws: &Path, args: &[&str]) -> Vec<String> {
    let out = silent_in(ws).succeeds(&[&["--format", "json"], args].concat());
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut ids: Vec<String> =
        json["tasks"].as_array().unwrap_or_else(|| panic!("{json}")).iter().map(|task| task["id"].as_str().unwrap().to_string()).collect();
    ids.sort();
    ids
}

#[test]
fn a_query_may_start_with_an_exclusion() {
    let ws = workspace();
    for command in [&["list"][..], &["ls"], &["task", "list"], &["sprint", "backlog"], &["release", "backlog"], &["-p", "AB", "list"]] {
        for exclusion in [
            "-assignee:mallox",
            "-status:Done,InProgress",
            "-status:\"In Progress\"",
            "-tag:spare",
            "-title:draft",
            "-type:Bug",
            "-priority:Low",
            "-effort:1h",
            "-id:AB-1",
            "-iteration=one",
            "-field:iteration=one",
            "-tag:spare -status:Done",
        ] {
            for query in [format!("merge {exclusion}"), format!("{exclusion} merge")] {
                assert_eq!(ids(ws.path(), &[command, &[&query]].concat()), ["AB-2"], "{command:?} {query}");
            }
        }
    }
}

#[test]
fn short_flags_and_option_values_stay_as_they_are() {
    let ws = workspace();
    for (args, expected) in [
        (&["-s", "Todo"][..], &["AB-2", "AB-3"][..]),
        (&["-s=Todo"], &["AB-2", "AB-3"]),
        (&["-sTodo"], &["AB-2", "AB-3"]),
        (&["-sIn Progress"], &["AB-1"]),
        (&["-t", "Bug"], &["AB-1"]),
        (&["-a", "mallox"], &["AB-1"]),
        (&["-qstatus:Todo merge"], &["AB-2"]),
        (&["-qiteration=one merge"], &["AB-1"]),
        (&["-q", "-status:Todo merge"], &["AB-1"]),
        (&["-Rq", "-status:Todo merge"], &["AB-1"]),
        (&["-Rq", "-status:Todo"], &["AB-1"]),
        (&["--search", "-effort:1h merge"], &["AB-2"]),
        (&["--", "-status:Todo merge"], &["AB-1"]),
    ] {
        assert_eq!(ids(ws.path(), &[&["list"], args].concat()), expected, "{args:?}");
    }
    // An option that takes no such value still says that its value is missing.
    let (ok, text) = silent_in(ws.path()).text(&["list", "--assignee", "-status:Todo merge"]);
    assert!(!ok && text.contains("a value is required for '--assignee"), "{text}");
}

#[test]
fn text_of_other_commands_is_not_a_query() {
    let ws = workspace();
    for (id, text) in [("AB-4", "-status:Done"), ("AB-5", "-status:Done is ignored")] {
        silent_in(ws.path()).succeeds(&["add", "list", "-D", text]);
        let shown = silent_in(ws.path()).stdout_ok(&["show", id]);
        assert!(shown.contains(text), "{shown}");
    }
}
