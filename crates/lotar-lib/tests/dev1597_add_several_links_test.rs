//! DEV-1597: `lotar task relationships add` takes several links and kinds in
//! one call, all or none, with or without a running instance.

use crate::common::cli::{Run, silent_in};
use serde_json::{Value, json};
use std::path::Path;

/// RL-1 to RL-6: RL-2 depends on RL-1, and RL-1's parent is RL-6.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("RL")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: RL\n").unwrap();
    for n in 1..=6 {
        std::fs::write(
            tasks.join(format!("RL/{n}.yml")),
            format!("title: Task {n}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-11-01T00:00:00Z\n"),
        )
        .unwrap();
    }
    for (id, target, kind) in [("RL-2", "RL-1", "depends-on"), ("RL-1", "RL-6", "parent")] {
        let (ok, out) = add(tmp.path(), &[id, target, "--kind", kind]);
        assert!(ok, "{out}");
    }
    tmp
}

fn add(dir: &Path, args: &[&str]) -> (bool, String) {
    silent_in(dir).text(&[&["task", "relationships", "add"][..], args].concat())
}

fn links(dir: &Path, id: &str) -> Value {
    let (ok, out) = silent_in(dir).text(&["--format", "json", "show", id]);
    assert!(ok, "{out}");
    serde_json::from_str::<Value>(out.trim()).unwrap()["relationships"].clone()
}

fn files(dir: &Path) -> Vec<String> {
    (1..=6).map(|n| std::fs::read_to_string(dir.join(format!(".tasks/RL/{n}.yml"))).unwrap()).collect()
}

#[test]
fn mixed_kinds_are_stored_in_one_write_with_a_line_each() {
    let tmp = workspace();
    let dir = tmp.path();
    let (ok, out) = add(dir, &["1", "--depends-on", "3", "--related", "RL-4", "--related", "5", "--related", "RL-5", "--blocks", "RL-2", "--parent", "6"]);
    assert!(ok, "{out}");
    assert_eq!(
        out.trim().lines().collect::<Vec<_>>(),
        [
            "RL-1 depends-on RL-3: added",
            "RL-1 blocks RL-2: exists already",
            "RL-1 related RL-4: added",
            "RL-1 related RL-5: added",
            "RL-1 parent RL-6: exists already",
        ]
    );
    assert_eq!(links(dir, "RL-1"), json!({"depends_on": ["RL-3"], "blocks": ["RL-2"], "related": ["RL-4", "RL-5"], "parent": "RL-6"}));
    assert_eq!(links(dir, "RL-3"), json!({"blocks": ["RL-1"]}));
    assert_eq!(links(dir, "RL-5"), json!({"related": ["RL-1"]}));
}

#[test]
fn several_targets_of_one_kind_and_json() {
    let tmp = workspace();
    let dir = tmp.path();
    let (ok, out) = silent_in(dir).text(&["--format", "json", "task", "relationships", "add", "RL-6", "RL-1", "RL-3", "RL-4", "--kind", "children"]);
    assert!(ok, "{out}");
    let report: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(
        report["links"],
        json!([
            {"kind": "children", "target": "RL-1", "added": false},
            {"kind": "children", "target": "RL-3", "added": true},
            {"kind": "children", "target": "RL-4", "added": true},
        ])
    );
    assert_eq!((&report["changed"], &report["changed_tasks"]), (&json!(true), &json!(["RL-3", "RL-4", "RL-6"])));
    assert_eq!(links(dir, "RL-4")["parent"], "RL-6");

    let before = files(dir);
    let (ok, out) = add(dir, &["RL-6", "RL-3", "RL-4", "--kind", "children"]);
    assert!(ok && out.matches("exists already").count() == 2, "{out}");
    assert_eq!(files(dir), before);
}

#[test]
fn one_refused_link_stores_none_and_every_refused_one_is_named() {
    let tmp = workspace();
    let dir = tmp.path();
    let before = files(dir);
    let (ok, out) = add(
        dir,
        &["RL-1", "--related", "RL-3", "--related", "RL-99", "--related", "not an id", "--depends-on", "RL-2", "--parent", "RL-5", "--related", "none:RL-1"],
    );
    assert!(!ok, "{out}");
    for line in [
        "No link was added to RL-1; refused 5 of 6:",
        "- related RL-99: Relationship task 'RL-99' is missing",
        "- related not an id: Invalid relationship task 'not an id'",
        "- related none:RL-1: cross-repo task is unresolved",
        "- depends_on RL-2: creates a cycle",
        "- parent RL-5: RL-1 already has parent RL-6",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(!out.contains("RL-3"), "{out}");
    assert_eq!(files(dir), before);

    // Links that only conflict with each other.
    let (ok, out) = add(dir, &["RL-3", "--depends-on", "RL-4", "--blocks", "RL-4"]);
    assert!(!ok && out.contains("- depends_on RL-4: creates a cycle") && out.contains("- blocks RL-4: creates a cycle"), "{out}");
    let (ok, out) = add(dir, &["RL-5", "RL-1", "RL-3", "--kind", "children"]);
    assert!(!ok && out.contains("- children RL-1: RL-1 already has parent RL-6"), "{out}");
    assert_eq!(files(dir), before);
}

#[test]
fn kind_does_not_mix_with_link_flags_and_expected_current_takes_one_link() {
    let tmp = workspace();
    let dir = tmp.path();
    let before = files(dir);
    for (args, error) in [
        (&["RL-3", "RL-4", "--kind", "related", "--blocks", "RL-5"][..], "--kind <KIND> or with link flags such as --blocks <ID>, not both"),
        (&["RL-3", "--kind", "related", "--blocks", "RL-5"], "not both"),
        (&["RL-3", "RL-4", "--blocks", "RL-5"], "not both"),
        (&["RL-3", "RL-4"], "--kind <KIND>"),
        (&["RL-3"], "--kind <KIND>"),
        (&["RL-3", "--kind", "related"], "<TARGET>"),
        (&["RL-1", "--parent", "RL-5", "--related", "RL-3", "--expected-current", "RL-6"], "--expected-current works with a single link"),
    ] {
        let (ok, out) = add(dir, args);
        assert!(!ok && out.contains(error), "{args:?}: {out}");
    }
    assert_eq!(files(dir), before);

    let (ok, out) = add(dir, &["RL-1", "--parent", "RL-5", "--expected-current", "RL-6"]);
    assert!(ok, "{out}");
    assert_eq!(links(dir, "RL-1")["parent"], "RL-5");
}

#[test]
fn a_single_link_answers_as_before() {
    let tmp = workspace();
    let dir = tmp.path();
    for args in [&["RL-3", "RL-4", "--kind", "related"][..], &["RL-3", "--related", "RL-5"]] {
        let (ok, out) = add(dir, args);
        assert!(ok, "{out}");
        assert!(out.starts_with("revision: ") && out.contains("\nchanged: true\nchanged_tasks: 2\n  RL-3\n"), "{out}");
    }
    let (ok, out) = silent_in(dir).text(&["--format", "json", "task", "relationships", "add", "RL-3", "RL-4", "--kind", "related"]);
    assert!(ok, "{out}");
    let report: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(report.as_object().unwrap().keys().collect::<Vec<_>>(), ["changed", "changed_tasks", "revision"]);
    assert_eq!(report["changed"], false);
}
