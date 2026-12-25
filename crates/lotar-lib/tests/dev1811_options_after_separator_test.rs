//! DEV-1811: what follows `--` is search text, so options there say so and
//! name the call that works.

use crate::common::cli::{Run, silent_in};

const NAMED: &str = "after `--`";

fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join(".tasks").join("CP");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: CP\nissue:\n  states: [Todo, Done]\n").unwrap();
    for (num, title, status) in [(1, "Hub page", "Todo"), (2, "Refuse --limit 0", "Todo"), (3, "Zebra", "Done")] {
        std::fs::write(
            project.join(format!("{num}.yml")),
            format!("title: {title}\nstatus: {status}\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:0{num}Z\n"),
        )
        .unwrap();
    }
    tmp
}

/// Stdout and stderr of a successful `lotar args`.
fn run(ws: &tempfile::TempDir, args: &[&str]) -> (String, String) {
    let out = silent_in(ws.path()).succeeds(args);
    (String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
}

/// The warning of `lotar args`, from the first option it names on.
fn warning(ws: &tempfile::TempDir, args: &[&str]) -> Option<String> {
    let (stdout, stderr) = run(ws, args);
    assert!(!stdout.contains(NAMED), "{args:?}: {stdout}");
    let found: Vec<&str> = stderr.lines().filter(|line| line.contains(NAMED)).collect();
    assert!(found.len() < 2, "{args:?}: {stderr}");
    found.first().map(|line| line[line.find('`').unwrap()..].to_string())
}

#[test]
fn an_option_after_the_separator_names_the_call_that_works() {
    let ws = workspace();
    for (args, expected) in [
        (
            &["list", "--", "-status:Done", "--limit", "100"][..],
            "`--limit` after `--` is search text, not an option. To use it: lotar list -status:Done --limit 100",
        ),
        (
            &["list", "--", "-status:Done", "--limit=100"],
            "`--limit=100` after `--` is search text, not an option. To use it: lotar list -status:Done --limit=100",
        ),
        (&["list", "--", "hub", "-s", "Todo"], "`-s` after `--` is search text, not an option. To use it: lotar list hub -s Todo"),
        (
            &["--project", "CP", "list", "--", "-status:Done", "--tasks-dir", "my tasks", "--limit", "5"],
            "`--tasks-dir`, `--limit` after `--` are search text, not options. To use them: lotar --project CP list -status:Done --tasks-dir 'my tasks' --limit 5",
        ),
        // The value of an option before the command is no command.
        (
            &["--log-level", "warn", "--config", "default.project=list", "release", "backlog", "--", "--limit", "5"],
            "`--limit` after `--` is search text, not an option. To use it: lotar --log-level warn --config default.project=list release backlog --limit 5",
        ),
        (&["ls", "--", "--all-repos"], "`--all-repos` after `--` is search text, not an option. To use it: lotar ls --all-repos"),
        (&["task", "list", "--", "--limit", "1"], "`--limit` after `--` is search text, not an option. To use it: lotar task list --limit 1"),
        (
            &["sprint", "backlog", "--", "-status:Done", "--limit", "5"],
            "`--limit` after `--` is search text, not an option. To use it: lotar sprint backlog -status:Done --limit 5",
        ),
        (
            &["release", "backlog", "--", "-status:Done", "-p", "CP"],
            "`-p` after `--` is search text, not an option. To use it: lotar release backlog -status:Done -p CP",
        ),
    ] {
        assert_eq!(warning(&ws, args).as_deref(), Some(expected), "{args:?}");
    }
    let (found, _) = run(&ws, &["list", "-status:Done", "--limit", "100"]);
    assert!(found.contains("CP-1") && found.contains("CP-2") && !found.contains("CP-3"), "{found}");
}

#[test]
fn it_replaces_the_hint_for_any_of_the_words() {
    let ws = workspace();
    let (stdout, stderr) = run(&ws, &["list", "--", "-status:Done", "--limit", "100"]);
    assert!(stderr.contains("No tasks found") && !format!("{stdout}{stderr}").contains("Every word must match"), "{stdout}{stderr}");
}

#[test]
fn it_is_printed_also_when_tickets_match_and_in_json() {
    let ws = workspace();
    let (stdout, stderr) = run(&ws, &["list", "--", "--limit", "0"]);
    assert!(stdout.contains("CP-2") && stderr.contains(NAMED), "{stdout}{stderr}");
    let (stdout, stderr) = run(&ws, &["--format", "json", "list", "--", "-status:Done", "--limit", "100"]);
    let payload: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!((&payload["total"], &payload["message"]), (&0.into(), &"No tasks found".into()), "{stdout}");
    assert!(payload.get("warnings").is_none(), "{stdout}");
    let warning: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
    assert_eq!(warning["status"], "warning");
    assert!(warning["message"].as_str().unwrap().contains("lotar --format json list -status:Done --limit 100"), "{stderr}");
}

#[test]
fn a_call_that_would_mean_something_else_keeps_the_separator() {
    let ws = workspace();
    let advice = "`--limit` after `--` is search text, not an option. To use it, put it before `--`.";
    for args in [
        // `-oauth` alone would be read as short flags.
        &["list", "--", "-oauth", "--limit", "5"][..],
        &["list", "--", "-error:42", "--limit", "5"],
        // `-q` with its query, unless `quarter` is a declared field.
        &["list", "--", "-quarter=Q1 merge", "--limit", "5"],
        &["list", "--", "hub", "--", "--limit", "5"],
        // No value, or one the option refuses.
        &["list", "--", "--limit"],
        &["list", "--", "--limit", "many"],
        &["sprint", "backlog", "--", "-oauth", "--limit", "5"],
        &["release", "backlog", "--", "-oauth", "--limit", "5"],
    ] {
        assert_eq!(warning(&ws, args).as_deref(), Some(advice), "{args:?}");
    }
}

#[test]
fn other_calls_have_no_warning() {
    let ws = workspace();
    for args in [
        &["list", "--", "-status:Done"][..],
        &["list", "--limit", "100", "--", "-status:Done"],
        &["list", "-status:Done", "--limit", "100"],
        &["list", "--", "\"--limit 0\""],
        &["list", "--", "--limits"],
        // An option of `list` only.
        &["release", "backlog", "--", "--tag", "ui"],
        // `--` is the value of `--search` here, so `--limit` is an option.
        &["list", "--search", "--", "--limit", "5"],
        &["sprint", "backlog", "--", "-status:Done"],
        &["release", "backlog", "--limit", "5", "--", "-status:Done"],
    ] {
        assert_eq!(warning(&ws, args), None, "{args:?}");
    }
}
