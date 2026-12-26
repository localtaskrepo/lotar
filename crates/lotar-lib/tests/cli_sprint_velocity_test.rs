use lotar::api_types::{TaskCreate, TaskUpdate};
use lotar::services::sprint_service::SprintService;
use lotar::services::task_service::TaskService;
use lotar::storage::manager::Storage;
use lotar::storage::sprint::{Sprint, SprintActual, SprintCapacity, SprintPlan};
use lotar::utils::paths;
use predicates::prelude::*;
use serde_json::Value;

use crate::common;

/// Creates and updates a ticket of the sprint, both dated `at`.
fn create_task(storage: &mut Storage, title: &str, status: &str, effort: Option<&str>, sprint_id: u32, at: &str) {
    let task = TaskService::create(
        storage,
        TaskCreate {
            title: title.to_string(),
            project: Some("TEST".to_string()),
            status: None,
            priority: Some("Medium".to_string()),
            task_type: Some("Feature".to_string()),
            reporter: None,
            assignee: None,
            due_date: None,
            effort: None,
            description: None,
            tags: Vec::new(),
            acceptance_criteria: Vec::new(),
            relationships: None,
            custom_fields: None,
            sprints: Vec::new(),
            releases: Vec::new(),
        },
    )
    .expect("create task");

    TaskService::update(
        storage,
        &task.id,
        TaskUpdate { status: Some(status.to_string()), effort: effort.map(|value| value.to_string()), sprints: Some(vec![sprint_id]), ..TaskUpdate::default() },
    )
    .expect("update task");

    let mut stored = storage.get(&task.id, "TEST").expect("stored task");
    stored.created = at.to_string();
    stored.modified = at.to_string();
    for entry in &mut stored.history {
        entry.at = at.to_string();
    }
    storage.edit(&task.id, &stored).expect("backdate task");
}

#[test]
fn sprint_velocity_reports_recent_completed_sprints() {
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

    // Older completed sprint
    let sprint_alpha = Sprint {
        plan: Some(SprintPlan {
            label: Some("Sprint Alpha".to_string()),
            starts_at: Some("2025-09-01T09:00:00Z".to_string()),
            ends_at: Some("2025-09-12T17:00:00Z".to_string()),
            capacity: Some(SprintCapacity { points: Some(30), hours: None }),
            ..SprintPlan::default()
        }),
        ..Sprint::default()
    };
    let alpha_created = SprintService::create(&mut storage, sprint_alpha, None).expect("create sprint alpha");
    let alpha_id = alpha_created.record.id;
    let mut alpha_doc = alpha_created.record.sprint;
    alpha_doc.actual = Some(SprintActual { started_at: Some("2025-09-01T09:00:00Z".to_string()), closed_at: Some("2025-09-12T17:00:00Z".to_string()) });
    SprintService::update(&mut storage, alpha_id, alpha_doc).expect("close sprint alpha");

    create_task(&mut storage, "Ship alpha feature", "Done", Some("13pt"), alpha_id, "2025-09-02T09:00:00Z");
    create_task(&mut storage, "Carry alpha bug", "Blocked", Some("5pt"), alpha_id, "2025-09-02T09:00:00Z");

    // Recent completed sprint
    let sprint_beta = Sprint {
        plan: Some(SprintPlan {
            label: Some("Sprint Beta".to_string()),
            starts_at: Some("2025-10-01T09:00:00Z".to_string()),
            ends_at: Some("2025-10-14T17:00:00Z".to_string()),
            capacity: Some(SprintCapacity { points: Some(24), hours: Some(120) }),
            ..SprintPlan::default()
        }),
        ..Sprint::default()
    };
    let beta_created = SprintService::create(&mut storage, sprint_beta, None).expect("create sprint beta");
    let beta_id = beta_created.record.id;
    let mut beta_doc = beta_created.record.sprint;
    beta_doc.actual = Some(SprintActual { started_at: Some("2025-10-01T09:00:00Z".to_string()), closed_at: Some("2025-10-15T15:00:00Z".to_string()) });
    SprintService::update(&mut storage, beta_id, beta_doc).expect("close sprint beta");

    create_task(&mut storage, "Finish beta story", "Done", Some("8pt"), beta_id, "2025-10-02T09:00:00Z");
    create_task(&mut storage, "Stretch beta story", "InProgress", Some("5pt"), beta_id, "2025-10-02T09:00:00Z");

    // Active sprint (should be skipped by default)
    let sprint_gamma = Sprint {
        plan: Some(SprintPlan {
            label: Some("Sprint Gamma".to_string()),
            starts_at: Some("2025-10-20T09:00:00Z".to_string()),
            length: Some("2w".to_string()),
            ..SprintPlan::default()
        }),
        ..Sprint::default()
    };
    let gamma_created = SprintService::create(&mut storage, sprint_gamma, None).expect("create sprint gamma");
    let gamma_id = gamma_created.record.id;
    let mut gamma_doc = gamma_created.record.sprint;
    gamma_doc.actual = Some(SprintActual { started_at: Some("2025-10-20T09:00:00Z".to_string()), ..SprintActual::default() });
    SprintService::update(&mut storage, gamma_id, gamma_doc).expect("start sprint gamma");

    create_task(&mut storage, "Gamma story", "InProgress", Some("3pt"), gamma_id, "2025-10-21T09:00:00Z");

    // JSON output defaults to points metric
    let mut json_cmd = common::cargo_bin_in(&fixtures);
    let output = json_cmd.args(["--format", "json", "sprint", "velocity"]).assert().success().get_output().stdout.clone();

    let payload: Value = serde_json::from_slice(&output).expect("parse velocity json");

    assert_eq!(payload["status"], "ok");
    assert_eq!(payload["metric"].as_str(), Some("points"));
    assert_eq!(payload["count"].as_u64(), Some(2));
    assert_eq!(payload["truncated"].as_bool(), Some(false));
    assert!(payload.get("include_active").is_none());
    assert_eq!(payload["skipped_incomplete"].as_bool(), Some(true));

    let entries = payload["entries"].as_array().expect("entries array");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["summary"]["label"].as_str(), Some("Sprint Beta"));
    assert_eq!(entries[0]["completed"].as_f64(), Some(8.0));
    assert_eq!(entries[0]["capacity_consumed_ratio"].as_f64(), Some(8.0 / 24.0));
    assert!(entries[0]["window"].as_str().unwrap().contains("->"));

    // Text mode with tasks metric and include active flag
    let mut text_cmd = common::cargo_bin_in(&fixtures);
    text_cmd
        .args(["sprint", "velocity", "--metric", "tasks", "--include-active", "--limit", "3"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Sprint velocity (tasks metric"))
        .stdout(predicate::str::contains("Sprint Beta"))
        .stdout(predicate::str::contains("Sprint Alpha"))
        .stdout(predicate::str::contains("Sprint Gamma"))
        .stderr(predicate::str::is_empty());
}

/// DEV-1591: a started sprint without an end or length is in progress, not
/// overdue since its file last changed.
#[test]
fn sprint_velocity_leaves_a_missing_end_out() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());
    let create = |storage: &mut Storage, label: &str, started_at: &str, closed_at: Option<&str>| {
        let sprint = Sprint {
            plan: Some(SprintPlan { label: Some(label.to_string()), ..SprintPlan::default() }),
            actual: Some(SprintActual { started_at: Some(started_at.to_string()), closed_at: closed_at.map(str::to_string) }),
            ..Sprint::default()
        };
        SprintService::create(storage, sprint, None).expect("create sprint");
    };
    create(&mut storage, "Open end", "2025-10-20T09:00:00Z", None);
    create(&mut storage, "Closed", "2025-10-01T09:00:00Z", Some("2025-10-15T15:00:00Z"));

    let mut json_cmd = common::cargo_bin_in(&fixtures);
    let output = json_cmd.args(["--format", "json", "sprint", "velocity", "--include-active"]).assert().success().get_output().stdout.clone();
    let payload: Value = serde_json::from_slice(&output).expect("parse velocity json");

    let open = &payload["entries"][0];
    assert_eq!(open["summary"]["label"], "Open end");
    assert_eq!(open["window"], "2025-10-20 -> ?");
    assert_eq!(open["relative"], "in progress");
    assert!(open.get("end").is_none(), "expected no end in {open}");
    assert!(open.get("duration_days").is_none(), "expected no duration in {open}");
    assert_eq!(payload["entries"][1]["window"], "2025-10-01 -> 2025-10-15 (14d 6h)");

    let mut text_cmd = common::cargo_bin_in(&fixtures);
    text_cmd
        .args(["sprint", "velocity", "--include-active"])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!("{:<20} - ", "Open end")))
        .stdout(predicate::str::contains("in progress"));
}
