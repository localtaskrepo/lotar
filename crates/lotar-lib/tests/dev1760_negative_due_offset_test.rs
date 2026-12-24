//! A due date that starts with a dash (DEV-1760): `-1d` is a date, not an option.

use crate::common::cli::lotar_in;
use tempfile::TempDir;

/// `AB-1`, due on a day no offset here means.
fn workspace() -> TempDir {
    let temp = crate::common::temp_dir();
    lotar_in(&temp).args(["add", "First", "--project=AB", "--due=2030-01-01"]).assert().success();
    temp
}

/// Whether the command succeeded, and what it wrote to stderr.
fn run(temp: &TempDir, args: &[&str]) -> (bool, String) {
    let output = lotar_in(temp).args(args).output().unwrap();
    (output.status.success(), String::from_utf8_lossy(&output.stderr).into_owned())
}

fn task(temp: &TempDir, id: &str) -> serde_json::Value {
    let output = lotar_in(temp).args(["--format", "json", "show", id]).assert().success().get_output().stdout.clone();
    let shown: serde_json::Value = serde_json::from_slice(&output).unwrap();
    shown.get("task").cloned().unwrap_or(shown)
}

fn due(temp: &TempDir, id: &str) -> Option<String> {
    task(temp, id)["due_date"].as_str().map(str::to_string)
}

/// Each command with the date as its own argument, and the ticket it writes.
const COMMANDS: [(&[&str], &str); 8] = [
    (&["due-date", "1"], "AB-1"),
    (&["task", "due-date", "1"], "AB-1"),
    (&["edit", "1", "--due"], "AB-1"),
    (&["edit", "1", "-d"], "AB-1"),
    (&["edit", "1", "--priority", "High", "-d"], "AB-1"),
    (&["task", "edit", "1", "--due"], "AB-1"),
    (&["add", "X", "--project=AB", "--due"], "AB-2"),
    (&["task", "add", "X", "--project=AB", "--due"], "AB-2"),
];

#[test]
fn a_negative_offset_is_saved_as_the_date_it_means() {
    for offset in ["-1d", "-2w", "-1 day"] {
        for (command, id) in COMMANDS {
            let temp = workspace();
            let (ok, stderr) = run(&temp, &[command, &[offset]].concat());
            assert!(ok, "{command:?} {offset}: {stderr}");
            let saved = due(&temp, id);
            // The form that always worked, right after, so midnight can't split them.
            lotar_in(&temp).args(["due-date", id, "--", offset]).assert().success();
            assert_eq!(saved, due(&temp, id), "{command:?} {offset}");
        }
    }
}

#[test]
fn a_value_that_is_no_date_is_refused_and_nothing_is_saved() {
    // The date parser has no negative business days.
    for value in ["-1x", "-1", "-1bd"] {
        for (command, _) in COMMANDS {
            let temp = workspace();
            let (ok, stderr) = run(&temp, &[command, &[value]].concat());
            assert!(!ok && stderr.contains("Invalid date format") && stderr.contains(value), "{command:?} {value}: {stderr}");
            assert_eq!(due(&temp, "AB-1").as_deref(), Some("2030-01-01"));
            assert!(!run(&temp, &["show", "AB-2"]).0, "{command:?} {value} created a ticket");
        }
    }
}

#[test]
fn an_option_after_due_is_not_saved_as_the_date() {
    let temp = workspace();
    for args in [&["edit", "1", "--due", "--title", "x"][..], &["edit", "1", "--due", "--dry-run"], &["add", "X", "--due", "--type=Bug"]] {
        let (ok, stderr) = run(&temp, args);
        assert!(!ok && stderr.contains("a value is required for '--due"), "{args:?}: {stderr}");
    }
    let task = task(&temp, "AB-1");
    assert_eq!((task["title"].as_str(), task["due_date"].as_str()), (Some("First"), Some("2030-01-01")));
    assert!(!run(&temp, &["show", "AB-2"]).0);
}

#[test]
fn text_that_names_the_option_is_not_joined_with_an_offset() {
    let temp = workspace();
    assert!(!run(&temp, &["edit", "1", "--description", "--due", "-1d"]).0);
    assert!(run(&temp, &["edit", "1", "--description", "-1d"]).0);
    assert_eq!(task(&temp, "AB-1")["description"], "-1d");
    assert_eq!(due(&temp, "AB-1").as_deref(), Some("2030-01-01"));
}

#[test]
fn options_of_due_date_keep_working() {
    let temp = workspace();
    let unchanged = [&["-n"][..], &["-e"], &["--dry-run"], &["-p", "AB"], &["-1d", "-n"], &["-n", "-1d"], &["-ne", "-1d", "-p", "AB"], &["--clear", "-n"]];
    for options in unchanged {
        let (ok, stderr) = run(&temp, &[&["due-date", "1"], options].concat());
        assert!(ok, "{options:?}: {stderr}");
        assert_eq!(due(&temp, "AB-1").as_deref(), Some("2030-01-01"), "{options:?}");
    }
    for (options, error) in [
        (&["--claer"][..], "--clear"),
        (&["-x"], "unexpected argument"),
        (&["-1d", "--clear"], "cannot be used with"),
        (&["-1d", "today"], "unexpected argument"),
    ] {
        let (ok, stderr) = run(&temp, &[&["due-date", "1"], options].concat());
        assert!(!ok && stderr.contains(error), "{options:?}: {stderr}");
    }
    assert!(!run(&temp, &["due-date", "-1d"]).0);
    assert_eq!(due(&temp, "AB-1").as_deref(), Some("2030-01-01"));

    assert!(run(&temp, &["due-date", "1", "-1d", "-p", "AB"]).0);
    assert_ne!(due(&temp, "AB-1").as_deref(), Some("2030-01-01"));
    assert!(run(&temp, &["due-date", "1", "--clear"]).0);
    assert_eq!(due(&temp, "AB-1"), None);
}

#[test]
fn the_help_shows_a_negative_offset() {
    let output = crate::common::lotar_cmd().unwrap().args(["due-date", "--help"]).output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("lotar due-date 7 -1d"));
}
