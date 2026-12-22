//! DEV-1554: `lotar show` takes several tickets, and several comments of one.
use crate::common;
use common::cli::{Run, silent_in};
use serde_json::Value;
use std::path::Path;

/// Exit code, stdout and stderr.
fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = silent_in(dir).output_of(args);
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (out.status.code().unwrap(), text(&out.stdout), text(&out.stderr))
}

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|err| panic!("no JSON: {err}; raw: {text}"))
}

/// SH-1 to SH-3; SH-1 has five comments, `#4` deleted.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for title in ["First", "Second", "Third"] {
        silent_in(dir).succeeds(&["add", title, "-p", "SH"]);
    }
    for number in 1..=5 {
        silent_in(dir).succeeds(&["comment", "SH-1", "-m", &format!("Note {number}\n\nDetail {number}")]);
    }
    silent_in(dir).succeeds(&["comment", "SH-1", "--delete", "4"]);
    tmp
}

/// The numbers of the comments in text output, from their `#N  ` headers.
fn numbers(stdout: &str) -> Vec<&str> {
    stdout.lines().filter_map(|line| line.strip_prefix('#')?.split_once(' ')).map(|(number, _)| number).collect()
}

#[test]
fn several_tickets_print_in_order_each_once() {
    let tmp = workspace();
    let dir = tmp.path();
    let one = |args: &[&str]| silent_in(dir).stdout_ok(&[&["show"], args].concat());
    let expected = format!("{}\n{}", one(&["SH-3"]), one(&["SH-1"]));
    for command in [&["show"][..], &["view"], &["task", "show"], &["task", "view"]] {
        // `1` and `SH-1` are the same ticket.
        let args = [command, &["SH-3", "SH-1", "SH-3", "1", "-p", "SH"]].concat();
        assert_eq!(silent_in(dir).stdout_ok(&args), expected, "{args:?}");
    }
    assert!(expected.starts_with("SH-3  Third\n") && expected.contains("\n\nSH-1  First\n"), "{expected}");

    let brief = silent_in(dir).stdout_ok(&["show", "SH-1", "SH-2", "--brief"]);
    assert_eq!(brief, format!("{}\n{}", one(&["SH-1", "--brief"]), one(&["SH-2", "--brief"])));
    assert!(brief.contains("Note 1…") && !brief.contains("Detail 1"), "{brief}");
}

#[test]
fn a_missing_ticket_is_an_error_and_the_others_still_print() {
    let tmp = workspace();
    let dir = tmp.path();
    let (_, _, usual) = run(dir, &["show", "SH-98"]);
    let (code, stdout, stderr) = run(dir, &["show", "SH-98", "SH-2", "SH-99", "SH-98", "SH-3"]);
    assert_eq!(code, 1);
    assert!(stdout.starts_with("SH-2  Second\n") && stdout.contains("\n\nSH-3  Third\n") && !stdout.contains("SH-9"), "{stdout}");
    assert_eq!(stderr, format!("{usual}{}", usual.replace("SH-98", "SH-99")));

    let (code, stdout, stderr) = run(dir, &["show", "SH-98", "SH-99"]);
    assert!(code == 1 && stdout.is_empty() && stderr.lines().count() == 2, "{stdout}{stderr}");
}

#[test]
fn several_tickets_are_one_json_document() {
    let tmp = workspace();
    let dir = tmp.path();
    let one = |args: &[&str]| silent_in(dir).json_ok(&[&["--format", "json", "show"], args].concat());
    let both = one(&["SH-2", "SH-1"]);
    assert_eq!(both, serde_json::json!({ "tasks": [one(&["SH-2"]), one(&["SH-1"])], "not_found": [] }));
    assert_eq!(one(&["SH-2", "SH-1", "--brief"])["tasks"][1], one(&["SH-1", "--brief"]));
    assert_eq!(one(&["SH-2"])["id"], "SH-2");

    let (code, stdout, stderr) = run(dir, &["--format", "json", "show", "SH-99", "SH-2", "SH-98"]);
    let shown = json(&stdout);
    assert_eq!(code, 1);
    assert_eq!(shown["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(shown["not_found"], serde_json::json!(["SH-99", "SH-98"]));
    assert!(stderr.lines().count() == 2 && stderr.lines().all(|line| json(line)["status"] == "error"), "{stderr}");

    let (code, stdout, _) = run(dir, &["--format", "json", "show", "SH-99", "SH-98"]);
    assert_eq!((code, json(&stdout)), (1, serde_json::json!({ "tasks": [], "not_found": ["SH-99", "SH-98"] })));
}

#[test]
fn finds_each_ticket_also_in_another_registered_repo() {
    let sandbox = tempfile::tempdir().unwrap();
    let (app, other) = (sandbox.path().join("app"), sandbox.path().join("other"));
    for (dir, project, config) in [(&app, "APP", "default:\n  project: APP\nrepos:\n  other: ../other\n"), (&other, "OTH", "default:\n  project: OTH\n")] {
        std::fs::create_dir_all(dir.join(".tasks")).unwrap();
        std::fs::write(dir.join(".tasks/config.yml"), config).unwrap();
        silent_in(dir).succeeds(&["add", &format!("In {project}"), "-p", project]);
    }
    let stdout = silent_in(&app).stdout_ok(&["show", "OTH-1", "APP-1", "other:OTH-1"]);
    assert!(stdout.starts_with("From repo other: ") && stdout.contains("\nOTH-1  In OTH\n") && stdout.contains("\n\nAPP-1  In APP\n"), "{stdout}");
    assert_eq!(stdout.matches("In OTH").count(), 1, "{stdout}");

    let (code, stdout, stderr) = run(&app, &["show", "OTH-9", "APP-1"]);
    assert!(code == 1 && stdout.starts_with("APP-1  In APP") && stderr.contains("in repo other: "), "{stdout}{stderr}");
}

#[test]
fn comment_takes_a_list_and_ranges() {
    let tmp = workspace();
    let dir = tmp.path();
    let one = |number: &str| silent_in(dir).stdout_ok(&["show", "SH-1", "--comment", number]);
    for command in [&["show"][..], &["view"], &["task", "show"]] {
        let stdout = silent_in(dir).stdout_ok(&[command, &["SH-1", "--comment", "5,1-3,2"]].concat());
        assert_eq!(stdout, [one("1"), one("2"), one("3"), one("5")].join("\n"), "{command:?}");
    }

    let (code, stdout, stderr) = run(dir, &["show", "SH-1", "--comment", "0,3-6"]);
    assert_eq!((code, numbers(&stdout)), (1, vec!["3", "5"]), "{stdout}");
    let usual: String = ["0", "4", "6"].map(|number| run(dir, &["show", "SH-1", "--comment", number]).2).concat();
    assert_eq!(stderr, usual);

    for (bad, reason) in [("3,", "not a comment number"), ("1-x", "not a comment number"), ("5-3", "backwards"), ("1-5000", "longer than 1000")] {
        let (code, stdout, stderr) = run(dir, &["show", "SH-1", "--comment", bad]);
        assert!(code == 1 && stdout.is_empty() && stderr.contains(reason), "{bad}: {stdout}{stderr}");
    }
}

#[test]
fn last_prints_the_newest_comments() {
    let tmp = workspace();
    let dir = tmp.path();
    // `#4` is deleted and doesn't count.
    for (last, expected) in [("1", vec!["5"]), ("2", vec!["3", "5"]), ("99", vec!["1", "2", "3", "5"])] {
        let stdout = silent_in(dir).stdout_ok(&["show", "SH-1", "--last", last]);
        assert_eq!(numbers(&stdout), expected, "{stdout}");
        assert!(stdout.contains("Detail 5"), "{stdout}");
    }
    assert!(silent_in(dir).stdout_ok(&["show", "SH-2", "--last", "2"]).contains("No comments for SH-2"));
    let (code, stdout, stderr) = run(dir, &["show", "SH-1", "--last", "0"]);
    assert!(code == 1 && stdout.is_empty() && stderr.contains(">= 1"), "{stdout}{stderr}");
}

#[test]
fn several_comments_are_one_json_document() {
    let tmp = workspace();
    let dir = tmp.path();
    let show = |args: &[&str]| silent_in(dir).json_ok(&[&["--format", "json", "show"], args].concat());
    let all = show(&["SH-1"])["comments"].clone();
    // One number keeps the comment itself; a list, range or `--last` never does.
    assert_eq!(show(&["SH-1", "--comment", "3"])["text"], all[2]["text"]);
    assert_eq!(show(&["SH-1", "--comment", "2,1"]), serde_json::json!({ "id": "SH-1", "comments": [all[0], all[1]], "not_found": [] }));
    assert_eq!(show(&["SH-1", "--last", "1"]), serde_json::json!({ "id": "SH-1", "comments": [all[3]], "not_found": [] }));
    assert_eq!(show(&["SH-2", "--last", "1"]), serde_json::json!({ "id": "SH-2", "comments": [], "not_found": [] }));

    let (code, stdout, stderr) = run(dir, &["--format", "json", "show", "SH-1", "--comment", "3-4,9"]);
    assert_eq!((code, json(&stdout)), (1, serde_json::json!({ "id": "SH-1", "comments": [all[2]], "not_found": [4, 9] })));
    assert_eq!(stderr.lines().count(), 2, "{stderr}");
}

#[test]
fn refuses_options_that_do_not_go_together() {
    let tmp = workspace();
    let dir = tmp.path();
    for option in [["--comment", "1"], ["--last", "1"]] {
        let (code, stdout, stderr) = run(dir, &[&["show", "SH-1", "SH-2"][..], &option].concat());
        assert!(code == 1 && stdout.is_empty() && stderr.contains("one ticket"), "{option:?}: {stdout}{stderr}");
    }
    for options in [&["--brief", "--comment", "1"][..], &["--brief", "--last", "1"], &["--comment", "1", "--last", "1"]] {
        let (code, stdout, stderr) = run(dir, &[&["show", "SH-1"], options].concat());
        assert!(code == 1 && stdout.is_empty() && stderr.contains("cannot be used with"), "{options:?}: {stdout}{stderr}");
    }
}
