//! DEV-2316: `task edit --due ""` and `--effort ""` clear the field, as
//! `--assignee ""` does; the commands with `--clear` name it when they refuse
//! an empty value. The dry run is covered in `dev1922_edit_preview_test`.

use crate::common::TestFixtures;
use crate::common::cli::{Run, lotar_in};

/// A workspace whose ALPH-1 has a due date and an effort.
fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    lotar_in(fixtures.get_temp_path()).succeeds(&["add", "one", "-p", "ALPH", "--due", "2030-01-02", "--effort", "2h"]);
    fixtures
}

fn stored(fixtures: &TestFixtures) -> String {
    std::fs::read_to_string(fixtures.tasks_root.join("ALPH/1.yml")).unwrap()
}

/// Runs a command that must fail and write nothing; returns its error.
fn refused(fixtures: &TestFixtures, args: &[&str]) -> String {
    let before = stored(fixtures);
    let out = lotar_in(fixtures.get_temp_path()).output_of(args);
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
    assert_eq!(stored(fixtures), before, "{args:?} must not write");
    err
}

#[test]
fn an_empty_value_in_an_edit_clears_only_that_field() {
    for blank in ["", "  "] {
        for (flag, cleared, kept) in [("--due", "due_date:", "effort:"), ("--effort", "effort:", "due_date:")] {
            let fixtures = workspace();
            let edit = ["task", "edit", "ALPH-1", flag, blank];
            lotar_in(fixtures.get_temp_path()).succeeds(&edit);
            let task = stored(&fixtures);
            assert!(!task.contains(cleared) && task.contains(kept), "{edit:?}: {task}");

            let again = lotar_in(fixtures.get_temp_path()).stdout_ok(&edit);
            assert!(again.contains("Nothing changed in 'ALPH-1'"), "{edit:?}: {again}");
        }
    }
}

#[test]
fn an_unreadable_value_in_an_edit_is_still_refused() {
    let fixtures = workspace();
    let due = refused(&fixtures, &["task", "edit", "ALPH-1", "--due", "garbage"]);
    assert!(due.contains("Invalid date format: 'garbage'") && due.contains("YYYY-MM-DD"), "{due}");
    let effort = refused(&fixtures, &["task", "edit", "ALPH-1", "--effort", "garbage"]);
    assert!(effort.contains("Effort validation failed"), "{effort}");
}

#[test]
fn the_single_field_commands_refuse_an_empty_value_and_name_clear() {
    let fixtures = workspace();
    for command in ["due-date", "effort"] {
        for args in [&[command, "ALPH-1", ""][..], &["task", command, "ALPH-1", " "], &[command, "ALPH-1", "", "--dry-run"]] {
            let err = refused(&fixtures, args);
            assert!(err.contains(&format!("lotar {command} ALPH-1 --clear")), "{args:?}: {err}");
        }
    }
}

#[test]
fn a_new_ticket_refuses_an_empty_value() {
    let fixtures = workspace();
    for flag in ["--due", "--effort"] {
        refused(&fixtures, &["add", "two", "-p", "ALPH", flag, ""]);
        assert!(!fixtures.tasks_root.join("ALPH/2.yml").exists(), "{flag}");
    }
}
