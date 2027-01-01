//! DEV-2549: `lotar show --description` prints a ticket's description and nothing else.
use crate::common;
use common::cli::{Run, silent_in};
use serde_json::{Value, json};
use std::path::Path;

/// More attachment links than `--brief` prints in full, and indented lines.
const DESCRIPTION: &str = "Why: text\n\n    code\n\n## Done when\n- [x] one\n  - [ ] two\n\n\
    [a](attachment:a.png) [b](attachment:b.png) [c](attachment:c.png) [d](attachment:d.png) [e](attachment:e.png) [f](attachment:f.png)";

/// Exit code, stdout and stderr.
fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = silent_in(dir).output_of(args);
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (out.status.code().unwrap(), text(&out.stdout), text(&out.stderr))
}

fn show(dir: &Path, args: &[&str]) -> String {
    silent_in(dir).stdout_ok(&[&["show"], args, &["--description"]].concat())
}

fn show_json(dir: &Path, args: &[&str]) -> Value {
    silent_in(dir).json_ok(&[&["--format", "json", "show"], args, &["--description"]].concat())
}

/// SH-1 has a description and every other part; SH-2 has only a title.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::create_dir_all(dir.join(".tasks")).unwrap();
    std::fs::write(dir.join(".tasks/config.yml"), "default:\n  project: SH\n").unwrap();
    silent_in(dir).succeeds(&["add", "First", "-a", "ada", "-i", "cli", "-D", DESCRIPTION]);
    silent_in(dir).succeeds(&["add", "Second"]);
    silent_in(dir).succeeds(&["task", "relationships", "add", "SH-1", "--kind", "related", "SH-2"]);
    silent_in(dir).succeeds(&["task", "reference", "add", "link", "SH-1", "https://example.com"]);
    silent_in(dir).succeeds(&["comment", "SH-1", "-m", "- [ ] a checkbox in a comment"]);
    tmp
}

#[test]
fn prints_the_title_line_and_the_description_as_stored() {
    let tmp = workspace();
    let dir = tmp.path();
    assert_eq!(show(dir, &["SH-1"]), format!("SH-1  First\n\n{DESCRIPTION}\n"));
    assert_eq!(show_json(dir, &["SH-1"]), json!({ "id": "SH-1", "title": "First", "description": DESCRIPTION }));
    // The option is a switch: a word after it is an ID.
    assert_eq!(silent_in(dir).stdout_ok(&["show", "--description", "SH-1"]), show(dir, &["SH-1"]));
}

#[test]
fn a_ticket_without_a_description_says_so() {
    let tmp = workspace();
    let dir = tmp.path();
    assert_eq!(show(dir, &["SH-2"]), "SH-2  Second\nNo description for SH-2.\n");
    assert_eq!(show_json(dir, &["SH-2"]), json!({ "id": "SH-2", "title": "Second", "description": null }));
}

#[test]
fn several_tickets_print_and_a_missing_one_is_an_error() {
    let tmp = workspace();
    let dir = tmp.path();
    let (code, stdout, stderr) = run(dir, &["show", "SH-2", "SH-99", "SH-1", "--description"]);
    assert_eq!((code, stdout), (1, format!("{}\n{}", show(dir, &["SH-2"]), show(dir, &["SH-1"]))));
    assert!(stderr.lines().count() == 1 && stderr.contains("SH-99"), "{stderr}");

    let (code, stdout, stderr) = run(dir, &["--format", "json", "show", "SH-2", "SH-99", "SH-1", "--description"]);
    let shown: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!((code, shown), (1, json!({ "tasks": [show_json(dir, &["SH-2"]), show_json(dir, &["SH-1"])], "not_found": ["SH-99"] })));
    assert!(stderr.contains("SH-99"), "{stderr}");
}

#[test]
fn finds_deleted_and_moved_tickets_and_those_of_another_repo() {
    let sandbox = tempfile::tempdir().unwrap();
    let (app, other) = (sandbox.path().join("app"), sandbox.path().join("other"));
    for (dir, project, config) in [(&app, "APP", "default:\n  project: APP\nrepos:\n  other: ../other\n"), (&other, "OTH", "default:\n  project: OTH\n")] {
        std::fs::create_dir_all(dir.join(".tasks")).unwrap();
        std::fs::write(dir.join(".tasks/config.yml"), config).unwrap();
        silent_in(dir).succeeds(&["add", &format!("In {project}"), "-p", project, "-D", "Text"]);
    }
    let stdout = show(&app, &["OTH-1"]);
    assert!(stdout.starts_with("From repo other: ") && stdout.ends_with("\nOTH-1  In OTH\n\nText\n"), "{stdout}");
    assert_eq!(show_json(&app, &["OTH-1"]), json!({ "id": "OTH-1", "title": "In OTH", "description": "Text" }));

    silent_in(&app).succeeds(&["add", "Gone", "-p", "APP", "-D", "Old"]);
    silent_in(&app).succeeds(&["task", "delete", "APP-2", "--yes"]);
    assert_eq!(show(&app, &["APP-2"]), "APP-2  Gone\n\nOld\n");
    assert_eq!(show_json(&app, &["APP-2"]), json!({ "id": "APP-2", "title": "Gone", "description": "Old" }));

    std::fs::create_dir(app.join(".tasks/NEW")).unwrap();
    silent_in(&app).succeeds(&["add", "Target", "-p", "NEW"]);
    silent_in(&app).succeeds(&["task", "move", "APP-1", "--to", "NEW"]);
    assert_eq!(show(&app, &["APP-1"]), "NEW-2  In APP\n\nText\n");
    assert_eq!(show_json(&app, &["APP-1"]), json!({ "id": "NEW-2", "title": "In APP", "description": "Text" }));
}

#[test]
fn refuses_the_options_that_print_other_parts() {
    let tmp = workspace();
    for options in [&["--brief"][..], &["--last", "1"], &["--comment", "1"], &["--fields"], &["--fields=status"]] {
        let option = options[0].split('=').next().unwrap();
        for format in ["text", "json"] {
            let start = ["--format", format, "show", "SH-1"];
            for args in [[&start[..], &["--description"], options].concat(), [&start[..], options, &["--description"]].concat()] {
                let (code, stdout, stderr) = run(tmp.path(), &args);
                assert!(code == 1 && !format!("{stdout}{stderr}").contains("First"), "{args:?}: {stdout}{stderr}");
                let error = format!("{stdout}{stderr}");
                assert!(error.contains("--description") && error.contains(option) && error.contains("cannot be used with"), "{args:?}: {error}");
            }
        }
    }
}
