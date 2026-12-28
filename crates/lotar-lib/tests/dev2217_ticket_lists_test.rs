//! DEV-2217: `--related A,B` and the other link flags, the targets of `task
//! relationships add` and the IDs of `show` read a comma list, as `--tag a,b`.

use crate::common::cli::{Run, silent_in};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// RL-1 to RL-4 in `<sandbox>/here`, and DEV-1 in the repo registered as `lotar`.
fn workspace() -> (tempfile::TempDir, PathBuf) {
    let sandbox = tempfile::tempdir().unwrap();
    let here = sandbox.path().join("here");
    let tickets = [("here", "RL", 4, "repos:\n  lotar: ../lotar\n"), ("lotar", "DEV", 1, "")];
    for (folder, project, count, config) in tickets {
        let tasks = sandbox.path().join(folder).join(".tasks");
        std::fs::create_dir_all(tasks.join(project)).unwrap();
        std::fs::write(tasks.join("config.yml"), format!("default:\n  project: {project}\n{config}")).unwrap();
        for n in 1..=count {
            let task = format!("title: {project} task {n}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-11-01T00:00:00Z\n");
            std::fs::write(tasks.join(format!("{project}/{n}.yml")), task).unwrap();
        }
    }
    (sandbox, here)
}

fn links(dir: &Path, id: &str) -> Value {
    let out = silent_in(dir).stdout_ok(&["--format", "json", "show", id]);
    serde_json::from_str::<Value>(out.trim()).unwrap()["relationships"].clone()
}

fn refused(dir: &Path, args: &[&str]) -> String {
    let (ok, out) = silent_in(dir).text(args);
    assert!(!ok, "{args:?} was accepted: {out}");
    out
}

fn files(dir: &Path) -> Vec<Option<String>> {
    (1..=5).map(|n| std::fs::read_to_string(dir.join(format!(".tasks/RL/{n}.yml"))).ok()).collect()
}

#[test]
fn add_reads_lists_repeated_flags_and_every_form_of_an_id() {
    for command in [&["add"][..], &["task", "add"]] {
        let (_sandbox, dir) = workspace();
        let flags = [
            "Linked",
            "--related",
            "RL-1, 2 ,lotar:DEV-1,,RL-02",
            "--related",
            "3,RL-1",
            "--depends-on",
            "RL-1,DEV-1",
            "--blocks",
            "RL-2,RL-3",
            "--fixes",
            "3,4,",
        ];
        silent_in(&dir).text_ok(&[command, &flags].concat());
        assert_eq!(
            links(&dir, "RL-5"),
            json!({
                "related": ["RL-1", "RL-2", "lotar:DEV-1", "RL-3"],
                "depends_on": ["RL-1", "lotar:DEV-1"],
                "blocks": ["RL-2", "RL-3"],
                "fixes": ["RL-3", "RL-4"],
            })
        );
    }
}

#[test]
fn relationships_add_reads_lists_of_targets_and_flags() {
    let (_sandbox, dir) = workspace();
    let add = ["task", "relationships", "add"];
    let out = silent_in(&dir).text_ok(&[&add[..], &["RL-1", "RL-2, 3,lotar:DEV-1", "2", "--kind", "related"]].concat());
    assert_eq!(out.trim().lines().collect::<Vec<_>>(), ["RL-1 related RL-2: added", "RL-1 related RL-3: added", "RL-1 related lotar:DEV-1: added"]);
    silent_in(&dir).text_ok(&[&add[..], &["RL-4", "--depends-on", "RL-2,3", "--blocks", "RL-1"]].concat());
    assert_eq!(links(&dir, "RL-4"), json!({"depends_on": ["RL-2", "RL-3"], "blocks": ["RL-1"]}));
}

#[test]
fn show_reads_a_list_as_several_ids() {
    let (_sandbox, dir) = workspace();
    let several = silent_in(&dir).text_ok(&["show", "RL-1", "2", "lotar:DEV-1"]);
    assert!(several.contains("RL task 1") && several.contains("RL task 2") && several.contains("DEV task 1"), "{several}");
    for ids in [&["RL-1,2,lotar:DEV-1"][..], &["RL-1, 2 , lotar:DEV-1"], &["RL-1,", "2,", "lotar:DEV-1"], &["RL-1,RL-1", "2,lotar:DEV-1"]] {
        assert_eq!(silent_in(&dir).text_ok(&[&["show"], ids].concat()), several, "{ids:?}");
    }

    let out = silent_in(&dir).output_of(&["--format", "json", "show", "RL-1,RL-99"]);
    assert!(!out.status.success());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((&report["tasks"][0]["id"], &report["not_found"]), (&json!("RL-1"), &json!(["RL-99"])));
}

#[test]
fn one_bad_id_in_a_list_is_named_alone_and_nothing_is_written() {
    let (_sandbox, dir) = workspace();
    let before = files(&dir);
    for flag in ["--related", "--depends-on", "--blocks", "--fixes"] {
        for (list, bad) in [("RL-1,oops,RL-2", "'oops'"), ("RL-1,RL-99,RL-2", "'RL-99'")] {
            let on_add = refused(&dir, &["add", "Linked", flag, list]);
            let on_relationships = refused(&dir, &["task", "relationships", "add", "RL-3", flag, list]);
            for out in [on_add, on_relationships] {
                assert!(out.contains(bad) && !out.contains("RL-1") && !out.contains("RL-2"), "{flag} {list}: {out}");
            }
        }
    }
    let out = refused(&dir, &["task", "relationships", "add", "RL-3", "RL-1,oops", "--kind", "related"]);
    assert!(out.contains("'oops'") && !out.contains("RL-1"), "{out}");
    // A value without any ID is no empty list.
    for (blank, error) in [("", "Task ID cannot be empty"), (" , ", "Invalid task ID format: ' , '")] {
        let out = refused(&dir, &["add", "Linked", "--related", "RL-1", "--related", blank]);
        assert!(out.contains(error), "{out}");
    }
    assert_eq!(files(&dir), before);
}

#[test]
fn parent_and_duplicate_of_take_one_ticket() {
    let (_sandbox, dir) = workspace();
    let before = files(&dir);
    for flag in ["--parent", "--duplicate-of"] {
        for command in [&["add", "Linked"][..], &["task", "add", "Linked"], &["task", "relationships", "add", "RL-3"]] {
            let out = refused(&dir, &[command, &[flag, "RL-1,RL-2"]].concat());
            assert!(out.contains(flag) && out.contains("takes one ticket, not a list"), "{out}");
        }
    }
    let out = refused(&dir, &["task", "relationships", "add", "RL-3", "RL-1,RL-2", "--kind", "parent"]);
    assert!(out.contains("this call already gives RL-3 the parent RL-1"), "{out}");
    assert_eq!(files(&dir), before);
}
