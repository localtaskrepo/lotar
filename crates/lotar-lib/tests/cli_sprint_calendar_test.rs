use jiff::Timestamp;
use lotar::services::sprint_service::SprintService;
use lotar::storage::manager::Storage;
use lotar::storage::sprint::{Sprint, SprintActual, SprintPlan};
use lotar::utils::paths;
use lotar::utils::time;
use lotar::utils::time::Rfc3339;
use predicates::prelude::*;
use serde_json::Value;

use crate::common;
#[test]
fn sprint_calendar_json_reports_timeline() {
    let fixtures = common::TestFixtures::new();

    let config_path = paths::global_config_path(&fixtures.tasks_root);
    std::fs::write(
        &config_path,
        r#"
default.project: TEST
issue.states: [Todo, InProgress, Blocked, Done]
issue.types: [Feature, Bug]
issue.priorities: [Low, Medium, High]
"#,
    )
    .expect("write config");

    let mut storage = Storage::new(&fixtures.tasks_root.clone());
    let now = Timestamp::now();
    let upcoming_start = now + time::days(21);
    let upcoming_end = upcoming_start + time::days(14);
    let active_start = now - time::days(7);
    let completed_end = now - time::days(35);
    let completed_start = completed_end - time::days(14);

    // Upcoming sprint
    let upcoming = Sprint {
        plan: Some(SprintPlan {
            label: Some("Upcoming Sprint".to_string()),
            goal: Some("Ship new analytics panel".to_string()),
            starts_at: Some(upcoming_start.to_rfc3339()),
            ends_at: Some(upcoming_end.to_rfc3339()),
            ..SprintPlan::default()
        }),
        ..Sprint::default()
    };
    SprintService::create(&mut storage, upcoming, None).expect("create upcoming sprint");

    // Active but overdue sprint
    let active = Sprint {
        plan: Some(SprintPlan {
            label: Some("Current Sprint".to_string()),
            goal: Some("Burn down backlog".to_string()),
            starts_at: Some(active_start.to_rfc3339()),
            length: Some("2w".to_string()),
            ..SprintPlan::default()
        }),
        ..Sprint::default()
    };
    let active_created = SprintService::create(&mut storage, active, None).expect("create active sprint");
    let active_id = active_created.record.id;
    let mut active_doc = active_created.record.sprint;
    active_doc.actual = Some(SprintActual { started_at: Some(active_start.to_rfc3339()), ..SprintActual::default() });
    SprintService::update(&mut storage, active_id, active_doc).expect("activate sprint");

    // Completed sprint
    let completed = Sprint {
        plan: Some(SprintPlan {
            label: Some("September Sprint".to_string()),
            goal: Some("Stabilize release".to_string()),
            starts_at: Some(completed_start.to_rfc3339()),
            ends_at: Some(completed_end.to_rfc3339()),
            ..SprintPlan::default()
        }),
        ..Sprint::default()
    };
    let completed_created = SprintService::create(&mut storage, completed, None).expect("create completed sprint");
    let completed_id = completed_created.record.id;
    let mut completed_doc = completed_created.record.sprint;
    completed_doc.actual = Some(SprintActual { started_at: Some(completed_start.to_rfc3339()), closed_at: Some(completed_end.to_rfc3339()) });
    SprintService::update(&mut storage, completed_id, completed_doc).expect("close sprint");

    // A create refuses this date (DEV-1590); older files may still hold it.
    std::fs::write(fixtures.tasks_root.join("@sprints/4.yml"), "plan:\n  label: Broken Sprint\n  starts_at: not-a-timestamp\n").expect("write broken sprint");

    let mut cmd = common::cargo_bin_in(&fixtures);
    let output = cmd.args(["--format", "json", "sprint", "calendar", "--include-complete"]).assert().success().get_output().stdout.clone();

    let payload: Value = serde_json::from_slice(&output).expect("parse calendar json");

    assert_eq!(payload["status"], "ok");
    assert_eq!(payload["count"].as_u64(), Some(4));
    assert_eq!(payload["truncated"].as_bool(), Some(false));
    assert!(payload.get("skipped_complete").is_none());

    let entries = payload["sprints"].as_array().expect("sprints array");
    assert_eq!(entries.len(), 4);

    let upcoming_entry = entries.iter().find(|entry| entry["summary"]["label"].as_str() == Some("Upcoming Sprint")).expect("find upcoming sprint");
    assert!(upcoming_entry["relative"].as_str().unwrap().contains("starts"), "expected upcoming sprint relative status to mention start");

    let current_entry = entries.iter().find(|entry| entry["summary"]["label"].as_str() == Some("Current Sprint")).expect("find current sprint");
    assert!(
        current_entry["relative"].as_str().unwrap().contains("overdue") || current_entry["relative"].as_str().unwrap().contains("ends"),
        "expected active sprint relative status to mention progress"
    );

    let completed_entry = entries.iter().find(|entry| entry["summary"]["label"].as_str() == Some("September Sprint")).expect("find completed sprint");
    assert!(completed_entry["relative"].as_str().unwrap().contains("ended"), "expected completed sprint relative status to mention completion");

    let broken_entry = entries.iter().find(|entry| entry["summary"]["label"].as_str() == Some("Broken Sprint")).expect("find broken sprint");
    assert_eq!(broken_entry["summary"]["has_warnings"].as_bool(), Some(true));
    assert_eq!(broken_entry["has_warnings"].as_bool(), Some(true));
    let warnings = broken_entry["status_warnings"].as_array().expect("warnings array");
    assert!(warnings.iter().any(|warning| warning["code"].as_str() == Some("unparseable_timestamp")), "expected unparseable timestamp warning");
    assert!(broken_entry["window"].as_str().is_some());
}

#[test]
fn sprint_calendar_text_highlights_relative_states() {
    let fixtures = common::TestFixtures::new();

    let config_path = paths::global_config_path(&fixtures.tasks_root);
    std::fs::write(
        &config_path,
        r#"
default.project: TEST
issue.states: [Todo, InProgress, Done]
issue.types: [Feature]
issue.priorities: [Low, High]
"#,
    )
    .expect("write config");

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let now = Timestamp::now();
    let starts_at = now + time::days(2);
    let ends_at = starts_at + time::days(11);

    let pending = Sprint {
        plan: Some(SprintPlan {
            label: Some("Calendar Sprint".to_string()),
            starts_at: Some(starts_at.to_rfc3339()),
            ends_at: Some(ends_at.to_rfc3339()),
            ..SprintPlan::default()
        }),
        ..Sprint::default()
    };
    SprintService::create(&mut storage, pending, None).expect("create pending sprint");

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "calendar"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Sprint calendar:"))
        .stdout(predicate::str::contains("Calendar Sprint"))
        .stdout(predicate::str::contains("starts"));
}

fn store_sprint(storage: &mut Storage, label: &str, plan: SprintPlan, actual: Option<SprintActual>) {
    let sprint = Sprint { plan: Some(SprintPlan { label: Some(label.to_string()), ..plan }), actual, ..Sprint::default() };
    SprintService::create(storage, sprint, None).expect("create sprint");
}

fn assert_left_out(entry: &Value, keys: &[&str]) {
    for key in keys {
        assert!(entry.get(key).is_none(), "expected no {key} in {entry}");
    }
}

/// DEV-1591: the time a sprint's file was created or changed is not its date.
#[test]
fn sprint_calendar_leaves_missing_dates_out() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());
    let now = Timestamp::now();
    let started_at = now - time::days(3);
    let started = || Some(SprintActual { started_at: Some(started_at.to_rfc3339()), closed_at: None });
    let closed_at = now - time::days(20);

    store_sprint(&mut storage, "Undated", SprintPlan::default(), None);
    // A create refuses this date (DEV-1590); older files may still hold it.
    std::fs::write(fixtures.tasks_root.join("@sprints/2.yml"), "plan:\n  label: Unreadable\n  starts_at: not-a-timestamp\n").expect("write unreadable sprint");
    store_sprint(&mut storage, "End only", SprintPlan { ends_at: Some((now + time::days(1)).to_rfc3339()), ..SprintPlan::default() }, None);
    store_sprint(&mut storage, "Open end", SprintPlan::default(), started());
    store_sprint(&mut storage, "With length", SprintPlan { length: Some("2w".to_string()), ..SprintPlan::default() }, started());
    store_sprint(
        &mut storage,
        "Closed",
        SprintPlan::default(),
        Some(SprintActual { started_at: Some((closed_at - time::days(7)).to_rfc3339()), closed_at: Some(closed_at.to_rfc3339()) }),
    );

    let mut json_cmd = common::cargo_bin_in(&fixtures);
    let output = json_cmd.args(["--format", "json", "sprint", "calendar", "--include-complete"]).assert().success().get_output().stdout.clone();
    let payload: Value = serde_json::from_slice(&output).expect("parse calendar json");
    let entries = payload["sprints"].as_array().expect("sprints array");

    let labels: Vec<_> = entries.iter().map(|entry| entry["summary"]["label"].as_str().unwrap_or_default()).collect();
    assert_eq!(labels, ["Closed", "Open end", "With length", "Undated", "Unreadable", "End only"], "sprints without a start come last, by ID");

    let entry = |label: &str| entries.iter().find(|entry| entry["summary"]["label"] == label).expect("find sprint");
    let date = |value: Timestamp| value.strftime("%Y-%m-%d").to_string();

    for label in ["Undated", "Unreadable"] {
        assert_eq!(entry(label)["window"], "window pending");
        assert_eq!(entry(label)["relative"], "start date tbd");
        assert_left_out(entry(label), &["start", "end", "duration_days", "time_until_start_days", "time_until_end_days"]);
    }
    assert_eq!(entry("Unreadable")["status_warnings"][0]["code"], "unparseable_timestamp");

    assert_eq!(entry("End only")["window"], format!("? -> {}", date(now + time::days(1))));
    assert_eq!(entry("End only")["relative"], "start date tbd");
    assert_left_out(entry("End only"), &["start", "time_until_start_days"]);

    assert_eq!(entry("Open end")["window"], format!("{} -> ?", date(started_at)));
    assert_eq!(entry("Open end")["relative"], "in progress");
    assert_eq!(entry("Open end")["start"], started_at.to_rfc3339());
    assert_left_out(entry("Open end"), &["end", "duration_days", "time_until_end_days"]);

    assert_eq!(entry("With length")["end"], (started_at + time::days(14)).to_rfc3339());
    assert_eq!(entry("Closed")["end"], closed_at.to_rfc3339());
    assert_eq!(entry("Closed")["relative"], "ended 20d ago");

    let mut text_cmd = common::cargo_bin_in(&fixtures);
    text_cmd
        .args(["sprint", "calendar"])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!("{:<20} {:<10} {:<30} start date tbd", "Undated", "pending", "window pending")))
        .stdout(predicate::str::contains(format!("{:<20} {:<10} {:<30} in progress", "Open end", "active", format!("{} -> ?", date(started_at)))))
        .stdout(predicate::str::contains("overdue").not());
}
