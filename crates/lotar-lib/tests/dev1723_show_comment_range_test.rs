//! DEV-1723: a `lotar show --comment` range may run past the last comment.
use crate::common;
use common::cli::{Run, silent_in};
use serde_json::{Value, json};
use std::path::Path;

const HAS: &str = "it has comments #1 to #3, #5";

/// Exit code, stdout and stderr.
fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = silent_in(dir).output_of(args);
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (out.status.code().unwrap(), text(&out.stdout), text(&out.stderr))
}

/// Exit code, the numbers of the printed comments, and stderr's lines.
fn comments(dir: &Path, id: &str, list: &str) -> (i32, Vec<String>, Vec<String>) {
    let (code, stdout, stderr) = run(dir, &["show", id, "--comment", list]);
    let numbers = stdout.lines().filter_map(|line| line.strip_prefix('#')?.split_once(' ')).map(|(number, _)| number.to_string()).collect();
    (code, numbers, stderr.lines().map(str::to_string).collect())
}

/// The first ticket of `project` gets five comments, `#4` deleted; the second none.
fn fill(dir: &Path, project: &str) {
    let first = format!("{project}-1");
    for title in ["First", "Second"] {
        silent_in(dir).succeeds(&["add", title, "-p", project]);
    }
    for number in 1..=5 {
        silent_in(dir).succeeds(&["comment", &first, "-m", &format!("Note {number}")]);
    }
    silent_in(dir).succeeds(&["comment", &first, "--delete", "4"]);
}

fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    fill(tmp.path(), "SH");
    tmp
}

#[test]
fn a_range_prints_the_comments_it_holds() {
    let tmp = workspace();
    let dir = tmp.path();
    assert_eq!(comments(dir, "SH-1", "1-3"), (0, vec!["1".into(), "2".into(), "3".into()], vec![]));
    // Past the end, over the deleted `#4`, from 0, and two ranges: one line each time.
    for (list, expected) in [("1-30", vec!["1", "2", "3", "5"]), ("3-5", vec!["3", "5"]), ("0-1", vec!["1"]), ("0-2,4-9", vec!["1", "2", "5"])] {
        let (code, numbers, stderr) = comments(dir, "SH-1", list);
        assert_eq!((code, numbers), (0, expected.into_iter().map(String::from).collect()), "{list}");
        assert!(stderr.len() == 1 && stderr[0].contains("SH-1") && stderr[0].ends_with(HAS), "{list}: {stderr:?}");
    }
    let usual = run(dir, &["show", "SH-1", "--comment", "1-30"]);
    for command in [&["view"][..], &["task", "show"]] {
        assert_eq!(run(dir, &[command, &["SH-1", "--comment", "1-30"]].concat()), usual, "{command:?}");
    }
}

#[test]
fn a_range_without_a_comment_is_one_error() {
    let tmp = workspace();
    let dir = tmp.path();
    for (id, list, has) in [("SH-1", "20-30", HAS), ("SH-1", "4-4", HAS), ("SH-2", "1-9", "it has no comments")] {
        let (code, numbers, stderr) = comments(dir, id, list);
        assert!(code == 1 && numbers.is_empty() && stderr.len() == 1, "{list}: {numbers:?} {stderr:?}");
        assert!(stderr[0].ends_with(&format!("{id} has no comment in {list}: {has}")), "{stderr:?}");
    }
    // Each empty range has its own error; the others still print.
    let (code, numbers, stderr) = comments(dir, "SH-1", "20-30,1-2,40-50");
    assert_eq!((code, numbers), (1, vec!["1".into(), "2".into()]));
    assert!(stderr.len() == 2 && stderr[0].contains("in 20-30: ") && stderr[1].contains("in 40-50: "), "{stderr:?}");
}

#[test]
fn a_number_given_alone_must_exist() {
    let tmp = workspace();
    let dir = tmp.path();
    let usual = |number: &str| run(dir, &["show", "SH-1", "--comment", number]).2.trim_end().to_string();
    // `4` and `9` are also inside the range of the last two.
    for (list, expected, missing) in
        [("1-3,9", vec!["1", "2", "3"], "9"), ("1-2,4", vec!["1", "2"], "4"), ("3-5,4", vec!["3", "5"], "4"), ("5-5,3,0", vec!["3", "5"], "0")]
    {
        let (code, numbers, stderr) = comments(dir, "SH-1", list);
        assert_eq!((code, numbers), (1, expected.into_iter().map(String::from).collect()), "{list}");
        assert_eq!(stderr, [usual(missing)], "{list}");
    }
    let (code, numbers, stderr) = comments(dir, "SH-1", "5-9,9");
    assert_eq!((code, numbers), (1, vec!["5".into()]));
    assert!(stderr.len() == 2 && stderr[0].ends_with(HAS) && stderr[1] == usual("9"), "{stderr:?}");
}

#[test]
fn json_names_only_missing_numbers_given_alone() {
    let tmp = workspace();
    let dir = tmp.path();
    let parse = |text: &str| serde_json::from_str::<Value>(text).unwrap_or_else(|err| panic!("no JSON: {err}; raw: {text}"));
    let all = silent_in(dir).json_ok(&["--format", "json", "show", "SH-1"])["comments"].clone();
    for (list, code, expected, not_found, lines) in [
        ("3-9", 0, json!([all[2], all[3]]), json!([]), 1),
        ("3-9,4", 1, json!([all[2], all[3]]), json!([4]), 2),
        ("20-30", 1, json!([]), json!([]), 1),
        ("20-30,1", 1, json!([all[0]]), json!([]), 1),
    ] {
        let (status, stdout, stderr) = run(dir, &["--format", "json", "show", "SH-1", "--comment", list]);
        assert_eq!((status, parse(&stdout)), (code, json!({ "id": "SH-1", "comments": expected, "not_found": not_found })), "{list}");
        assert_eq!(stderr.lines().map(parse).collect::<Vec<_>>().len(), lines, "{list}: {stderr}");
    }
}

#[test]
fn works_for_a_ticket_of_another_registered_repo() {
    let sandbox = tempfile::tempdir().unwrap();
    let (app, other) = (sandbox.path().join("app"), sandbox.path().join("other"));
    for (dir, project, config) in [(&app, "APP", "default:\n  project: APP\nrepos:\n  other: ../other\n"), (&other, "OTH", "default:\n  project: OTH\n")] {
        std::fs::create_dir_all(dir.join(".tasks")).unwrap();
        std::fs::write(dir.join(".tasks/config.yml"), config).unwrap();
        fill(dir, project);
    }
    for command in [&["show"][..], &["view"], &["task", "show"]] {
        let (code, stdout, stderr) = run(&app, &[command, &["OTH-1", "--comment", "5-9"]].concat());
        assert!(code == 0 && stdout.starts_with("From repo other: ") && stdout.contains("\n#5  "), "{stdout}{stderr}");
        assert!(stderr.lines().count() == 1 && stderr.trim_end().ends_with(HAS), "{stderr}");
        let (code, stdout, stderr) = run(&app, &[command, &["OTH-1", "--comment", "20-30"]].concat());
        assert!(code == 1 && stdout.is_empty() && stderr.lines().count() == 1 && stderr.contains("OTH-1 has no comment in 20-30"), "{stdout}{stderr}");
    }
}
