//! DEV-1919: `--explain` prints its explanation when `status`, `priority`,
//! `assignee`, `due-date` and `effort` write, find the value unchanged or
//! only preview it, and names what the input was read as.

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};
use serde_json::Value;

/// A folder with ALPH-1, unassigned, where `@me` is tester.
fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        "default:\n  project: ALPH\n  reporter: tester\nissue:\n  states: [Todo, InProgress, Done]\n  priorities: [Low, Medium, High]\n",
    )
    .unwrap();
    text(&fixtures, &["add", "one"]);
    fixtures
}

fn text(fixtures: &TestFixtures, args: &[&str]) -> String {
    lotar_in(fixtures.get_temp_path()).stdout_ok(args)
}

/// The output as JSON; panics when stdout is not one JSON document.
fn json(fixtures: &TestFixtures, args: &[&str]) -> Value {
    lotar_in(fixtures.get_temp_path()).json_ok(&[&["--format", "json"], args].concat())
}

fn stored(fixtures: &TestFixtures) -> String {
    std::fs::read_to_string(fixtures.tasks_root.join("ALPH/1.yml")).unwrap()
}

/// `change` previewed, made, and made again, in text and JSON, on a ticket
/// `setup` prepared: with `--explain` each output has `explanation`, without
/// it the output is the same less that explanation.
fn explains(setup: &[&str], change: &[&str], explanation: &str) {
    let prepared = || {
        let fixtures = workspace();
        if !setup.is_empty() {
            text(&fixtures, setup);
        }
        fixtures
    };
    let (explained, plain) = (prepared(), prepared());
    let (explained_json, plain_json) = (prepared(), prepared());
    for (case, flags) in [("dry run", &["--dry-run"][..]), ("change", &[]), ("unchanged", &[])] {
        let label = format!("{change:?}, {case}");
        let args = [change, flags].concat();
        let with_explain = [&args[..], &["--explain"]].concat();
        let before = stored(&explained);

        let shown = text(&explained, &with_explain);
        assert!(shown.contains(explanation), "{label}: {shown}");
        assert!(!shown.contains("no write") && !shown.contains("normalized"), "{label}: {shown}");
        assert_eq!(stored(&explained) != before, case == "change", "{label}: only the change writes");
        let without: Vec<&str> = shown.lines().filter(|line| !line.contains(explanation)).collect();
        assert_eq!(without, text(&plain, &args).lines().collect::<Vec<_>>(), "{label}");

        let mut shown = json(&explained_json, &with_explain);
        let explain = shown.as_object_mut().unwrap().remove("explain").unwrap_or_default();
        assert!(explain.as_str().is_some_and(|text| text.contains(explanation)), "{label}: {explain} {shown}");
        assert_eq!(shown, json(&plain_json, &args), "{label}");
    }
}

#[test]
fn due_date_names_the_date_it_read() {
    explains(&[], &["due-date", "ALPH-1", "2027-01-09"], "'2027-01-09' read as 2027-01-09");
    explains(&["due-date", "ALPH-1", "2027-01-09"], &["due-date", "ALPH-1", "--clear"], "--clear removes the due date");

    let fixtures = workspace();
    let set = json(&fixtures, &["due-date", "ALPH-1", "in 2 weeks", "--explain"]);
    assert_eq!(set["explain"], format!("'in 2 weeks' read as {}", set["new_due_date"].as_str().unwrap()), "{set}");
}

#[test]
fn effort_names_the_saved_value() {
    explains(&[], &["effort", "ALPH-1", "2d"], "'2d' read as 16.00h");
    explains(&["effort", "ALPH-1", "2d"], &["effort", "ALPH-1", "--clear"], "--clear removes the effort");
}

#[test]
fn assignee_names_who_me_is() {
    explains(&[], &["assignee", "ALPH-1", "@me"], "'@me' read as tester, a valid assignee");
    explains(&[], &["assignee", "ALPH-1", "@bob"], "'@bob' read as bob, a valid assignee");
    for clear in ["--clear", ""] {
        explains(&["assignee", "ALPH-1", "bob"], &["assignee", "ALPH-1", clear], "--clear or an empty value removes the assignee");
    }
}

#[test]
fn status_names_the_status_and_the_assignee() {
    explains(&[], &["status", "ALPH-1", "in_progress"], "'in_progress' read as InProgress, a valid status");
    explains(&[], &["status", "ALPH-1", "done", "--assignee", "@me"], "'done' read as Done, a valid status for this project; '@me' read as tester");
    explains(&["assignee", "ALPH-1", "bob"], &["status", "ALPH-1", "done", "--assignee", ""], "an empty assignee clears it");
}

#[test]
fn priority_names_the_allowed_values() {
    explains(&[], &["priority", "ALPH-1", "high"], "'high' matched configured priority 'High' (allowed: Low, Medium, High)");
}
