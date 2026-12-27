//! DEV-2095: a sprint command's messages only ask for what then works.

use jiff::{SignedDuration, Timestamp};
use lotar::services::sprint_service::SprintService;
use lotar::storage::manager::Storage;
use lotar::storage::sprint::{Sprint, SprintActual, SprintPlan};

use crate::common::{TestFixtures, cargo_bin_in};

/// The exit code of a usage error.
const USAGE_ERROR: i32 = 1;

fn usage_error(fixtures: &TestFixtures, args: &[&str]) -> String {
    let assert = cargo_bin_in(fixtures).args(args).assert().code(USAGE_ERROR);
    String::from_utf8(assert.get_output().stderr.clone()).expect("utf-8 stderr")
}

fn succeeds(fixtures: &TestFixtures, args: &[&str]) {
    cargo_bin_in(fixtures).args(args).assert().success();
}

/// The error names the alternatives once in its list and once in its usage line.
fn assert_alternatives(error: &str, alternatives: &str) {
    let named: Vec<&str> = error.lines().filter(|line| line.contains(alternatives)).collect();
    assert_eq!(named.len(), 2, "expected {alternatives} in the list and the usage line: {error}");
    assert_eq!(error.matches("--").count(), alternatives.matches("--").count() * 2 + "--help".matches("--").count(), "no spelling on its own: {error}");
}

#[test]
fn order_names_before_and_after_as_alternatives() {
    let fixtures = TestFixtures::new();
    for title in ["One", "Two"] {
        succeeds(&fixtures, &["add", title, "--project", "TEST"]);
    }

    assert_alternatives(&usage_error(&fixtures, &["sprint", "order", "TEST-1"]), "<--before <BEFORE>|--after <AFTER>>");

    succeeds(&fixtures, &["sprint", "order", "TEST-1", "--after", "TEST-2"]);
    succeeds(&fixtures, &["sprint", "order", "TEST-1", "--before", "TEST-2"]);
    let both = usage_error(&fixtures, &["sprint", "order", "TEST-1", "--before", "TEST-2", "--after", "TEST-2"]);
    assert!(both.contains("cannot be used with"), "{both}");
}

#[test]
fn update_and_delete_name_the_sprint_spellings_as_alternatives() {
    let fixtures = TestFixtures::new();
    for label in ["One", "Two"] {
        succeeds(&fixtures, &["sprint", "create", "--label", label]);
    }

    for (command, option) in [("update", ["--label", "New"].as_slice()), ("delete", ["--force"].as_slice())] {
        let run = |sprint: &[&'static str]| [["sprint", command].as_slice(), sprint, option].concat();

        assert_alternatives(&usage_error(&fixtures, &["sprint", command]), "<SPRINT_ID|--sprint <SPRINT_ID>>");

        let both = usage_error(&fixtures, &run(&["1", "--sprint", "1"]));
        assert!(both.contains("cannot be used with"), "{both}");
        succeeds(&fixtures, &run(&["1"]));
        succeeds(&fixtures, &run(&["--sprint", "2"]));
    }
}

/// What `sprint velocity` says about left out sprints, for one that started
/// (or starts) and ends the given days from now.
fn velocity_hint(started: bool, start_days: i64, end_days: i64, args: &[&str]) -> String {
    let fixtures = TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root);
    let at = |days: i64| Some((Timestamp::now() + SignedDuration::from_hours(24 * days)).to_string());
    let sprint = Sprint {
        plan: Some(SprintPlan { starts_at: at(start_days), ends_at: at(end_days), ..SprintPlan::default() }),
        actual: started.then(|| SprintActual { started_at: at(start_days), closed_at: None }),
        ..Sprint::default()
    };
    SprintService::create(&mut storage, sprint, None).expect("create sprint");

    let json = cargo_bin_in(&fixtures).args(["--format", "json", "sprint", "velocity"]).assert().success().get_output().stdout.clone();
    let payload: serde_json::Value = serde_json::from_slice(&json).expect("velocity json");
    assert_eq!(payload["skipped_incomplete"], true, "the JSON field covers every state: {payload}");

    let output = cargo_bin_in(&fixtures).args(["sprint", "velocity"]).args(args).assert().success().get_output().clone();
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

#[test]
fn velocity_offers_include_active_only_for_sprints_it_adds() {
    for (state, start_days, end_days) in [("active", -2, 5), ("overdue", -20, -5)] {
        let hint = velocity_hint(true, start_days, end_days, &[]);
        assert!(hint.contains("Active or overdue sprints omitted; re-run with --include-active to include them."), "{state}: {hint}");
        assert!(!hint.contains("pending"), "{state}: {hint}");

        let included = velocity_hint(true, start_days, end_days, &["--include-active"]);
        assert!(included.contains("showing 1 of 1 sprint") && !included.contains("omitted"), "{state}: {included}");
    }

    let pending = velocity_hint(false, 5, 12, &[]);
    assert!(pending.contains("showing 0 of 0 sprints") && !pending.contains("--include-active"), "{pending}");
}
