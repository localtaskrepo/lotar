//! DEV-1818: a refused link says why and what to do, in the words of the
//! call, and nothing is written.

use crate::common::cli::{Run, silent_in};
use std::path::Path;

/// RL-1 to RL-6: RL-1 has the parent RL-6, duplicates RL-5 and depends on RL-2.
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
    for (kind, target) in [("parent", "RL-6"), ("duplicate-of", "RL-5"), ("depends-on", "RL-2")] {
        let (ok, out) = relationships(tmp.path(), &["add", "RL-1", target, "--kind", kind]);
        assert!(ok, "{out}");
    }
    tmp
}

fn relationships(dir: &Path, args: &[&str]) -> (bool, String) {
    silent_in(dir).text(&[&["task", "relationships"][..], args].concat())
}

fn files(dir: &Path) -> Vec<String> {
    (1..=6).map(|n| std::fs::read_to_string(dir.join(format!(".tasks/RL/{n}.yml"))).unwrap()).collect()
}

fn refused(dir: &Path, args: &[&str], reason: &str) {
    let before = files(dir);
    let (ok, out) = relationships(dir, args);
    assert!(!ok && out.contains(reason), "{args:?}: {out}\nexpected: {reason}");
    assert_eq!(files(dir), before, "{args:?}");
}

const PARENT: &str =
    "RL-1 already has parent RL-6; to replace it, set this link in a call of its own with --expected-current RL-6 (REST and MCP: expected_current)";
const DUPLICATE: &str =
    "RL-1 already is a duplicate of RL-5; to replace it, set this link in a call of its own with --expected-current RL-5 (REST and MCP: expected_current)";

#[test]
fn a_refused_replacement_names_the_current_link_and_the_option() {
    let tmp = workspace();
    let dir = tmp.path();
    refused(dir, &["add", "RL-1", "RL-3", "--kind", "parent"], PARENT);
    refused(dir, &["add", "RL-1", "--parent", "RL-3"], PARENT);
    refused(dir, &["add", "RL-3", "RL-1", "--kind", "children"], PARENT);
    refused(dir, &["move", "RL-1", "RL-2", "--from", "depends-on", "--to", "parent"], PARENT);
    refused(dir, &["add", "RL-1", "RL-3", "--kind", "duplicate-of"], DUPLICATE);
    refused(dir, &["add", "RL-1", "--duplicate-of", "RL-3"], DUPLICATE);
    // Several links: the same reasons, one line each.
    refused(dir, &["add", "RL-1", "--parent", "RL-3", "--related", "RL-4"], &format!("- parent RL-3: {PARENT}"));
    refused(dir, &["add", "RL-1", "--duplicate-of", "RL-3", "--related", "RL-4"], &format!("- duplicate_of RL-3: {DUPLICATE}"));

    // The hint works.
    for (link, current) in [("--parent", "RL-6"), ("--duplicate-of", "RL-5")] {
        let (ok, out) = relationships(dir, &["add", "RL-1", link, "RL-3", "--expected-current", current]);
        assert!(ok, "{out}");
    }
}

#[test]
fn a_wrong_expected_current_names_the_right_one() {
    let tmp = workspace();
    let dir = tmp.path();
    refused(dir, &["add", "RL-1", "--parent", "RL-3", "--expected-current", "RL-4"], &format!("RL-4 is not the current one: {PARENT}"));
    refused(dir, &["add", "RL-1", "--duplicate-of", "RL-3", "--expected-current", "RL-4"], &format!("RL-4 is not the current one: {DUPLICATE}"));
    refused(dir, &["add", "RL-2", "--parent", "RL-3", "--expected-current", "RL-4"], "RL-4 is not the current one: RL-2 has no parent");
    refused(dir, &["add", "RL-2", "--duplicate-of", "RL-3", "--expected-current", "RL-4"], "RL-4 is not the current one: RL-2 is not a duplicate of any task");

    // Two parents, written by hand: neither can be the expected one.
    let path = dir.join(".tasks/RL/4.yml");
    let yaml = std::fs::read_to_string(&path).unwrap() + "relationships:\n  children: [RL-1]\n";
    std::fs::write(&path, yaml).unwrap();
    refused(dir, &["add", "RL-1", "--parent", "RL-3"], "RL-1 has several parents (RL-4, RL-6); remove the wrong ones first");
}

#[test]
fn two_parents_in_one_call_are_not_told_to_replace_one() {
    let tmp = workspace();
    let dir = tmp.path();
    refused(dir, &["add", "RL-2", "RL-3", "RL-4", "--kind", "parent"], "- parent RL-4: this call already gives RL-2 the parent RL-3");
    refused(dir, &["add", "RL-2", "RL-3", "RL-4", "--kind", "duplicate-of"], "- duplicate_of RL-4: this call already makes RL-2 a duplicate of RL-3");
}

#[test]
fn a_cycle_and_a_link_to_itself_say_so_in_the_words_of_the_call() {
    let tmp = workspace();
    let dir = tmp.path();
    refused(dir, &["add", "RL-2", "RL-1", "--kind", "depends-on"], "RL-2 depends-on RL-1 creates a cycle");
    refused(dir, &["add", "RL-1", "RL-2", "--kind", "blocks"], "RL-1 blocks RL-2 creates a cycle");
    refused(dir, &["add", "RL-6", "RL-1", "--kind", "parent"], "RL-6 parent RL-1 creates a cycle");
    refused(dir, &["add", "RL-1", "RL-6", "--kind", "children"], "RL-1 children RL-6 creates a cycle");
    refused(dir, &["add", "RL-5", "RL-1", "--kind", "duplicate-of"], "RL-5 duplicate-of RL-1 creates a cycle");
    refused(dir, &["add", "RL-2", "--depends-on", "RL-1", "--related", "RL-4"], "- depends_on RL-1: creates a cycle");

    for kind in ["depends-on", "blocks", "related", "fixes", "parent", "children", "duplicate-of"] {
        refused(dir, &["add", "RL-1", "RL-1", "--kind", kind], &format!("RL-1 {kind} RL-1 links the task to itself"));
    }
    refused(dir, &["add", "RL-1", "--parent", "RL-1", "--related", "RL-4"], "- parent RL-1: links the task to itself");
}
