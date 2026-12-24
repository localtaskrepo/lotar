//! DEV-1708: `lotar show --last` with `--brief` and with several tickets.
use crate::common;
use common::cli::{Run, silent_in};
use serde_json::{Value, json};
use std::path::Path;

/// Exit code, stdout and stderr.
fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = silent_in(dir).output_of(args);
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (out.status.code().unwrap(), text(&out.stdout), text(&out.stderr))
}

fn show(dir: &Path, args: &[&str]) -> String {
    silent_in(dir).stdout_ok(&[&["show"], args].concat())
}

fn show_json(dir: &Path, args: &[&str]) -> Value {
    silent_in(dir).json_ok(&[&["--format", "json", "show"], args].concat())
}

fn comment(dir: &Path, id: &str, numbers: std::ops::RangeInclusive<usize>) {
    for number in numbers {
        let text = format!("Note {number}\n\nDetail {number}");
        silent_in(dir).succeeds(&["comment", id, "-m", &text, "--next", &format!("Step {number}")]);
    }
}

/// SH-1 has five comments, `#4` deleted; SH-2 has none; SH-3 has one.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for title in ["First", "Second", "Third"] {
        silent_in(dir).succeeds(&["add", title, "-p", "SH"]);
    }
    comment(dir, "SH-1", 1..=5);
    silent_in(dir).succeeds(&["comment", "SH-1", "--delete", "4"]);
    comment(dir, "SH-3", 1..=1);
    tmp
}

/// `--brief` output with the one-line comments `numbers` replaced by their full form.
fn brief_with_whole(dir: &Path, id: &str, numbers: &[usize]) -> String {
    let (full, brief) = (show(dir, &[id]), show(dir, &[id, "--brief"]));
    let (body, footer) = brief.split_once("\n  One in full").unwrap();
    // The parts are the ticket itself, then one per comment, each starting with its number.
    let parts = body.split("\n  #").zip(full.trim_end().split("\n  #"));
    let whole = |part: &str| numbers.iter().any(|number| part.starts_with(&format!("{number}  ")));
    let parts: Vec<_> = parts.map(|(brief, full)| if whole(full) { full } else { brief }).collect();
    format!("{}\n  One in full{footer}", parts.join("\n  #"))
}

#[test]
fn brief_keeps_the_newest_comments_in_full() {
    let tmp = workspace();
    let dir = tmp.path();
    // `#4` is deleted and doesn't count.
    for (last, whole) in [("1", &[5][..]), ("2", &[3, 5]), ("99", &[1, 2, 3, 5])] {
        let stdout = show(dir, &["SH-1", "--brief", "--last", last]);
        assert_eq!(stdout, brief_with_whole(dir, "SH-1", whole), "--last {last}");
        for number in 1..=5 {
            let expected = whole.contains(&number);
            assert_eq!(stdout.contains(&format!("Detail {number}")), expected, "#{number}: {stdout}");
            assert_eq!(stdout.contains(&format!("Step {number}")), expected, "#{number}: {stdout}");
            assert_eq!(stdout.contains(&format!("Note {number}…")), !expected && number != 4, "#{number}: {stdout}");
        }
    }
    assert_eq!(show(dir, &["SH-2", "--brief", "--last", "2"]), show(dir, &["SH-2", "--brief"]));
}

#[test]
fn several_tickets_print_their_newest_comments_under_their_title() {
    let tmp = workspace();
    let dir = tmp.path();
    let newest = |id: &str, last: &str| show(dir, &[id, "--last", last]);
    for last in ["1", "2", "99"] {
        let expected = format!("SH-3  Third\n{}\nSH-2  Second\nNo comments for SH-2.\n\nSH-1  First\n{}", newest("SH-3", last), newest("SH-1", last));
        assert_eq!(show(dir, &["SH-3", "SH-2", "SH-1", "SH-3", "--last", last]), expected);
    }
}

#[test]
fn several_brief_tickets_keep_their_newest_comments_in_full() {
    let tmp = workspace();
    let dir = tmp.path();
    let options = ["--brief", "--last", "1"];
    let one = |id: &str| show(dir, &[&[id][..], &options].concat());
    let several = show(dir, &[&["SH-3", "SH-2", "SH-1"][..], &options].concat());
    assert_eq!(several, [one("SH-3"), one("SH-2"), one("SH-1")].join("\n"));
}

#[test]
fn a_missing_ticket_is_an_error_and_the_others_still_print() {
    let tmp = workspace();
    let dir = tmp.path();
    let (_, _, usual) = run(dir, &["show", "SH-99", "SH-1"]);
    for options in [&["--last", "1"][..], &["--brief", "--last", "1"]] {
        let (code, stdout, stderr) = run(dir, &[&["show", "SH-99", "SH-1"], options].concat());
        assert_eq!((code, &stderr), (1, &usual));
        assert!(stdout.starts_with("SH-1  First\n") && stdout.contains("Detail 5"), "{stdout}");

        let (code, stdout, _) = run(dir, &[&["--format", "json", "show", "SH-99", "SH-1"], options].concat());
        let shown: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!((code, &shown["not_found"], &shown["tasks"][0]["id"]), (1, &json!(["SH-99"]), &json!("SH-1")));
    }
}

#[test]
fn json_limits_or_shortens_the_older_comments() {
    let tmp = workspace();
    let dir = tmp.path();
    let full = show_json(dir, &["SH-1"]);
    let brief = show_json(dir, &["SH-1", "--brief"]);

    // Several tickets: whole tasks, with only their newest comments.
    let mut limited = full.clone();
    limited["comments"] = json!([full["comments"][2], full["comments"][3]]);
    let several = show_json(dir, &["SH-2", "SH-1", "--last", "2"]);
    assert_eq!(several, json!({ "tasks": [show_json(dir, &["SH-2"]), limited], "not_found": [] }));

    // `--brief`: all comments, the newest whole.
    let mut mixed = brief.clone();
    mixed["comments"][3] = full["comments"][3].clone();
    assert_ne!(mixed, brief);
    let options = ["--brief", "--last", "1"];
    assert_eq!(show_json(dir, &[&["SH-1"][..], &options].concat()), mixed);
    assert_eq!(show_json(dir, &[&["SH-1", "SH-2"][..], &options].concat())["tasks"][0], mixed);
}

#[test]
fn works_for_tickets_of_another_registered_repo() {
    let sandbox = tempfile::tempdir().unwrap();
    let (app, other) = (sandbox.path().join("app"), sandbox.path().join("other"));
    for (dir, project, config) in [(&app, "APP", "default:\n  project: APP\nrepos:\n  other: ../other\n"), (&other, "OTH", "default:\n  project: OTH\n")] {
        std::fs::create_dir_all(dir.join(".tasks")).unwrap();
        std::fs::write(dir.join(".tasks/config.yml"), config).unwrap();
        silent_in(dir).succeeds(&["add", &format!("In {project}"), "-p", project]);
        comment(dir, &format!("{project}-1"), 1..=2);
    }
    let stdout = show(&app, &["OTH-1", "APP-1", "--last", "1"]);
    assert!(stdout.starts_with("From repo other: ") && stdout.contains("\nOTH-1  In OTH\n#2  ") && stdout.contains("\n\nAPP-1  In APP\n#2  "), "{stdout}");
    assert!(stdout.matches("Detail 2").count() == 2 && !stdout.contains("Note 1"), "{stdout}");

    let stdout = show(&app, &["OTH-1", "--brief", "--last", "1"]);
    assert!(stdout.starts_with("From repo other: ") && stdout.contains("Note 1…") && stdout.contains("Detail 2"), "{stdout}");
}
