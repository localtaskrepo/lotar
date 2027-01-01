use jiff::SignedDuration;
use jiff::Timestamp;
use lotar::config::types::SprintDefaultsConfig;
use lotar::services::sprint_service::SprintService;
use lotar::storage::TaskFilter;
use lotar::storage::manager::Storage;
use lotar::storage::sprint::{Sprint, SprintCapacity, SprintPlan, SprintTaskEntry};
use lotar::types::{Priority, custom_value_string};
use lotar::utils::paths;
use lotar::utils::time;
use lotar::utils::time::Rfc3339;
use lotar::{Task, TaskStatus};
use predicates::prelude::*;
use serde_json::Value;

use crate::common;

/// A ticket last changed on 2025-01-02, while the closed sprints of these tests ran.
fn task_from_the_sprint(fixtures: &common::TestFixtures, title: &str) -> Task {
    let mut task = Task::new(fixtures.tasks_root.clone(), title.to_string(), Priority::from("Medium"));
    task.created = "2025-01-02T09:00:00Z".to_string();
    task.modified = task.created.clone();
    task
}

fn append_sprint_tasks(storage: &mut Storage, sprint_id: u32, task_ids: &[String]) {
    let mut record = SprintService::get(storage, sprint_id).expect("sprint exists");
    let mut tasks = record.sprint.tasks;
    for id in task_ids {
        if tasks.iter().any(|entry| entry.id == *id) {
            continue;
        }
        tasks.push(SprintTaskEntry { extra: Default::default(), id: id.clone(), order: None });
    }
    record.sprint.tasks = tasks;
    SprintService::update(storage, sprint_id, record.sprint).expect("update sprint");
}

fn sprint_task_ids(storage: &Storage, sprint_id: u32) -> Vec<String> {
    SprintService::get(storage, sprint_id).map(|record| record.sprint.tasks.iter().map(|entry| entry.id.clone()).collect::<Vec<_>>()).unwrap_or_default()
}

fn task_sprint_ids(storage: &Storage, task_id: &str) -> Vec<u32> {
    let mut memberships: Vec<(u32, usize)> = SprintService::list(storage)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|record| record.sprint.tasks.iter().enumerate().find(|(_, entry)| entry.id == task_id).map(|(index, _)| (record.id, index)))
        .collect();
    memberships.sort_by(|(sprint_a, index_a), (sprint_b, index_b)| sprint_a.cmp(sprint_b).then_with(|| index_a.cmp(index_b)));
    memberships.into_iter().map(|(sprint_id, _)| sprint_id).collect()
}

#[test]
fn sprint_delete_requires_force_without_interactive_confirmation() {
    for format in ["json", "text"] {
        let fixtures = common::TestFixtures::new();
        let mut storage = Storage::new(&fixtures.tasks_root);
        SprintService::create(&mut storage, Sprint::default(), None).expect("create sprint");
        let sprint_path = fixtures.tasks_root.join("@sprints/1.yml");
        let original = std::fs::read(&sprint_path).expect("read original sprint");

        let mut cmd = common::cargo_bin_in(&fixtures);
        cmd.args(["--format", format, "sprint", "delete", "1", "--cleanup-missing"])
            .write_stdin("yes\n")
            .assert()
            .failure()
            .stderr(predicate::str::contains("--force"));

        assert_eq!(
            std::fs::read(&sprint_path).expect("refused deletion must preserve sprint"),
            original,
            "output format {format} must not bypass confirmation"
        );
    }
}

#[test]
fn sprint_delete_force_works_in_text_and_json() {
    for format in ["json", "text"] {
        let fixtures = common::TestFixtures::new();
        let mut storage = Storage::new(&fixtures.tasks_root);
        SprintService::create(&mut storage, Sprint::default(), None).expect("create sprint");

        let mut cmd = common::cargo_bin_in(&fixtures);
        let result = cmd.args(["--format", format, "sprint", "delete", "1", "--force"]).assert().success();
        assert!(!fixtures.tasks_root.join("@sprints/1.yml").exists());
        if format == "json" {
            let payload: Value = serde_json::from_slice(&result.get_output().stdout).expect("one structured deletion response");
            assert_eq!(payload["deleted"], true);
            assert_eq!(payload["sprint_id"], 1);
        } else {
            result.stdout(predicate::str::contains("Deleted"));
        }
    }
}

/// Deleting a sprint takes its tasks out of it, so the text answer counts
/// them as `sprint summary` does: without soft-deleted ones (DEV-2186).
#[test]
fn sprint_delete_says_how_many_tasks_it_took_out() {
    for (tasks, deleted, expected) in [
        (0, 0, "Deleted Sprint A.\n"),
        (0, 1, "Deleted Sprint A.\n"),
        (1, 0, "Deleted Sprint A. Took 1 task out of it.\n"),
        (2, 1, "Deleted Sprint A. Took 2 tasks out of it.\n"),
    ] {
        let fixtures = common::TestFixtures::new();
        let mut storage = Storage::new(&fixtures.tasks_root);
        let sprint = Sprint { plan: Some(SprintPlan { label: Some("Sprint A".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
        SprintService::create(&mut storage, sprint, None).expect("create sprint");
        let ids: Vec<String> = (0..tasks + deleted)
            .map(|index| {
                let mut task = task_from_the_sprint(&fixtures, "In the sprint");
                task.deleted_at = (index >= tasks).then(|| task.created.clone());
                storage.add(&task, "TEST", None).expect("add task")
            })
            .collect();
        append_sprint_tasks(&mut storage, 1, &ids);
        let task_files =
            || ids.iter().map(|id| std::fs::read(fixtures.tasks_root.join(format!("TEST/{}.yml", &id[5..]))).expect("task file")).collect::<Vec<_>>();
        let before = task_files();

        let mut cmd = common::cargo_bin_in(&fixtures);
        cmd.args(["sprint", "delete", "1", "--force"]).assert().success().stdout(predicate::str::ends_with(expected));
        assert_eq!(task_files(), before, "the tasks themselves stay unchanged");
    }
}

#[test]
fn sprint_list_reports_empty_state() {
    let fixtures = common::TestFixtures::new();

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "list"]).assert().success().stdout(predicate::str::contains("No sprints found."));
}

#[test]
fn sprint_list_and_show_surface_created_sprint() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint = Sprint {
        plan: Some(SprintPlan {
            label: Some("Sprint 42".to_string()),
            goal: Some("Ship onboarding".to_string()),
            starts_at: Some("2030-10-10T09:00:00Z".to_string()),
            ends_at: Some("2030-10-24T17:00:00Z".to_string()),
            notes: Some("Kickoff Monday".to_string()),
            ..SprintPlan::default()
        }),
        ..Sprint::default()
    };

    let outcome = SprintService::create(&mut storage, sprint, None).expect("create sprint");
    assert_eq!(outcome.record.id, 1);

    // list should show the sprint with pending status and label
    let mut list_cmd = common::cargo_bin_in(&fixtures);
    list_cmd.args(["sprint", "list"]).assert().success().stdout(predicate::str::contains("Sprint 42")).stdout(predicate::str::contains("[pending]"));

    // show should print the detailed output including goal and notes
    let mut show_cmd = common::cargo_bin_in(&fixtures);
    show_cmd
        .args(["sprint", "show", "1"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Sprint 1 - Sprint 42 [pending]"))
        .stdout(predicate::str::contains("Goal: Ship onboarding"))
        .stdout(predicate::str::contains("notes:"));
}

#[test]
fn sprint_list_ignores_lock_and_backup_artifacts() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root);

    let sprint = Sprint { plan: Some(SprintPlan { label: Some("Sprint Live".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    SprintService::create(&mut storage, sprint, None).expect("create sprint");
    drop(storage);

    let sprints_dir = fixtures.tasks_root.join("@sprints");
    assert!(sprints_dir.join(".sprints.lock").exists(), "sprint mutation must leave the storage lock file behind");
    std::fs::write(sprints_dir.join("1.yml.bak"), "plan:\n  label: Sprint Yml Backup\n").expect("write yml backup");
    std::fs::write(sprints_dir.join("2.bak"), "plan:\n  label: Sprint Numeric Backup\n").expect("write numeric backup");
    std::fs::write(sprints_dir.join(".1.yml.tmp-123-7"), "partial write\n").expect("write stale temp file");

    let mut cmd = common::lotar_cmd().unwrap();
    cmd.args(["sprint", "list"])
        .current_dir(fixtures.get_temp_path())
        .assert()
        .success()
        .stdout(predicate::str::contains("Sprint Live"))
        .stdout(predicate::str::contains("Sprint Yml Backup").not())
        .stdout(predicate::str::contains("Sprint Numeric Backup").not())
        .stderr(predicate::str::contains("Skipping unreadable").not());
}

#[test]
fn sprint_list_still_warns_for_corrupt_sprint_yaml() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root);

    let sprint = Sprint { plan: Some(SprintPlan { label: Some("Sprint Healthy".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    SprintService::create(&mut storage, sprint, None).expect("create sprint");
    drop(storage);

    let sprints_dir = fixtures.tasks_root.join("@sprints");
    std::fs::write(sprints_dir.join("2.yaml"), "plan:\n  label: Sprint Yaml Extension\n").expect("write yaml-extension sprint");
    std::fs::write(sprints_dir.join("3.yml"), "plan: [oops\n").expect("write corrupt sprint");

    let mut cmd = common::lotar_cmd().unwrap();
    cmd.args(["sprint", "list"])
        .current_dir(fixtures.get_temp_path())
        .assert()
        .success()
        .stdout(predicate::str::contains("Sprint Healthy"))
        .stdout(predicate::str::contains("Sprint Yaml Extension"))
        .stderr(predicate::str::contains("Skipping unreadable"))
        .stderr(predicate::str::contains("3.yml"))
        .stderr(predicate::str::contains(".sprints.lock").not())
        .stderr(predicate::str::contains("2.yaml").not());
}

#[test]
fn sprint_create_applies_defaults_from_global_config() {
    let fixtures = common::TestFixtures::new();

    let config_path = paths::global_config_path(&fixtures.tasks_root);
    std::fs::write(
        &config_path,
        r#"
default.project: TEST
issue.states: [Todo, InProgress, Done]
issue.types: [Feature, Bug]
issue.priorities: [Low, Medium, High]
sprints:
  defaults:
    capacity_points: 30
    length: "2w"
"#,
    )
    .expect("write config");

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "create", "--label", "Sprint 42"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Created sprint #1 (Sprint 42)."))
        .stdout(predicate::str::contains("Applied sprint defaults:"))
        .stdout(predicate::str::contains("capacity_points"))
        .stdout(predicate::str::contains("length"));

    let sprint_file = fixtures.tasks_root.join("@sprints/1.yml");
    let contents = std::fs::read_to_string(&sprint_file).expect("sprint file written");
    assert!(contents.contains("points: 30"));
    assert!(contents.contains("length: 2w"));
}

#[test]
fn sprint_create_surfaces_conflicting_default_warning() {
    let fixtures = common::TestFixtures::new();

    let config_path = paths::global_config_path(&fixtures.tasks_root);
    std::fs::write(
        &config_path,
        r#"
default.project: TEST
issue.states: [Todo, InProgress, Done]
issue.types: [Feature, Bug]
issue.priorities: [Low, Medium, High]
sprints:
  defaults:
    length: "2w"
"#,
    )
    .expect("write config");

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "create", "--label", "Sprint 99", "--ends-at", "2025-10-24T17:00:00Z"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Created sprint #1 (Sprint 99)."))
        .stderr(predicate::str::contains("plan.length was ignored because plan.ends_at was provided."));

    let sprint_file = fixtures.tasks_root.join("@sprints/1.yml");
    let contents = std::fs::read_to_string(&sprint_file).expect("sprint file written");
    assert!(contents.contains("ends_at: 2025-10-24T17:00:00Z"));
    assert!(!contents.contains("length:"));
}

#[test]
fn sprint_create_respects_no_defaults_flag() {
    let fixtures = common::TestFixtures::new();

    let config_path = paths::global_config_path(&fixtures.tasks_root);
    std::fs::write(
        &config_path,
        r#"
default.project: TEST
issue.states: [Todo, InProgress, Done]
issue.types: [Feature, Bug]
issue.priorities: [Low, Medium, High]
sprints:
  defaults:
    capacity_points: 12
    length: "1w"
"#,
    )
    .expect("write config");

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "create", "--label", "Sprint 10", "--no-defaults"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Created sprint #1 (Sprint 10)."))
        .stdout(predicate::str::contains("Applied sprint defaults:").not());

    let sprint_file = fixtures.tasks_root.join("@sprints/1.yml");
    let contents = std::fs::read_to_string(&sprint_file).expect("sprint file written");
    assert!(!contents.contains("points:"));
    assert!(!contents.contains("length:"));
}

#[test]
fn sprint_service_applies_defaults_for_direct_callers() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let defaults =
        SprintDefaultsConfig { capacity_points: Some(18), capacity_hours: None, length: Some("1w".to_string()), overdue_after: Some("8h".to_string()) };

    let outcome = SprintService::create(&mut storage, Sprint::default(), Some(&defaults)).expect("create sprint with defaults");

    assert_eq!(outcome.record.id, 1);
    assert_eq!(outcome.applied_defaults, vec!["capacity_points".to_string(), "length".to_string(), "overdue_after".to_string()]);

    let sprint_file = fixtures.tasks_root.join("@sprints/1.yml");
    let contents = std::fs::read_to_string(&sprint_file).expect("sprint file written");
    assert!(contents.contains("points: 18"));
    assert!(contents.contains("length: 1w"));
    assert!(contents.contains("overdue_after: 8h"));
}

#[test]
fn sprint_update_modifies_plan_and_actual_fields() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint = Sprint {
        plan: Some(SprintPlan { label: Some("Sprint 7".to_string()), goal: Some("Initial goal".to_string()), ..SprintPlan::default() }),
        ..Sprint::default()
    };

    let outcome = SprintService::create(&mut storage, sprint, None).expect("create sprint");
    assert_eq!(outcome.record.id, 1);

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "update", "1", "--goal", "Updated goal", "--actual-started-at", "2025-10-01T09:00:00Z", "--length", "2w"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Updated sprint #1 (Sprint 7)."))
        .stdout(predicate::str::contains("Computed end:"));

    let sprint_file = fixtures.tasks_root.join("@sprints/1.yml");
    let contents = std::fs::read_to_string(&sprint_file).expect("sprint file written");
    assert!(contents.contains("goal: Updated goal"));
    assert!(contents.contains("started_at: 2025-10-01T09:00:00Z"));
    assert!(contents.contains("length: 2w"));
}

#[test]
fn sprint_start_auto_selects_pending_sprint() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint_one = Sprint {
        plan: Some(SprintPlan {
            label: Some("Sprint Alpha".to_string()),
            starts_at: Some("2000-01-01T09:00:00Z".to_string()),
            length: Some("2w".to_string()),
            ..SprintPlan::default()
        }),
        ..Sprint::default()
    };

    let sprint_two = Sprint {
        plan: Some(SprintPlan { label: Some("Sprint Beta".to_string()), starts_at: Some("2035-01-01T09:00:00Z".to_string()), ..SprintPlan::default() }),
        ..Sprint::default()
    };

    SprintService::create(&mut storage, sprint_one, None).expect("create sprint one");
    SprintService::create(&mut storage, sprint_two, None).expect("create sprint two");

    let start_at = "2025-10-01T09:00:00Z";

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "start", "--at", start_at])
        .assert()
        .success()
        .stdout(predicate::str::contains("Auto-selected sprint #1"))
        .stdout(predicate::str::contains("Started sprint #1 (Sprint Alpha)."))
        .stdout(predicate::str::contains("Started at: 2025-10-01T09:00:00+00:00"));

    let sprint_file = fixtures.tasks_root.join("@sprints/1.yml");
    let contents = std::fs::read_to_string(&sprint_file).expect("sprint file written");
    assert!(contents.contains("started_at: 2025-10-01T09:00:00+00:00"));

    let sprint_two_file = fixtures.tasks_root.join("@sprints/2.yml");
    let contents_two = std::fs::read_to_string(&sprint_two_file).expect("sprint file written");
    assert!(!contents_two.contains("started_at:"));
}

#[test]
fn sprint_close_defaults_to_last_active_sprint() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint = Sprint { plan: Some(SprintPlan { label: Some("Sprint Gamma".to_string()), ..SprintPlan::default() }), ..Sprint::default() };

    SprintService::create(&mut storage, sprint, None).expect("create sprint");

    let mut cmd_start = common::cargo_bin_in(&fixtures);
    cmd_start.args(["sprint", "start", "1", "--at", "2025-10-01T09:00:00Z"]).assert().success();

    let mut cmd_close = common::cargo_bin_in(&fixtures);
    cmd_close
        .args(["sprint", "close", "--at", "2025-10-15T17:00:00Z"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Auto-selected sprint #1"))
        .stdout(predicate::str::contains("Closed sprint #1 (Sprint Gamma)."))
        .stdout(predicate::str::contains("Closed at: 2025-10-15T17:00:00+00:00"));

    let sprint_file = fixtures.tasks_root.join("@sprints/1.yml");
    let contents = std::fs::read_to_string(&sprint_file).expect("sprint file written");
    assert!(contents.contains("closed_at: 2025-10-15T17:00:00+00:00"));
}

#[test]
fn sprint_start_warns_about_parallel_active_sprints() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint_alpha = Sprint {
        plan: Some(SprintPlan { label: Some("Sprint Alpha".to_string()), length: Some("2w".to_string()), ..SprintPlan::default() }),
        ..Sprint::default()
    };

    let sprint_beta = Sprint {
        plan: Some(SprintPlan { label: Some("Sprint Beta".to_string()), length: Some("2w".to_string()), ..SprintPlan::default() }),
        ..Sprint::default()
    };

    SprintService::create(&mut storage, sprint_alpha, None).expect("create sprint alpha");
    SprintService::create(&mut storage, sprint_beta, None).expect("create sprint beta");

    let mut start_alpha = common::cargo_bin_in(&fixtures);
    start_alpha.args(["sprint", "start", "1", "--at", "2025-10-01T09:00:00Z"]).assert().success();

    let mut start_beta = common::cargo_bin_in(&fixtures);
    start_beta
        .args(["sprint", "start", "2", "--at", "2025-10-05T09:00:00Z"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Started sprint #2 (Sprint Beta)."))
        .stderr(predicate::str::contains(
            "Another sprint is still running: #1 (Sprint Alpha) is active. This does not stop the start; --no-warn hides the warning.",
        ))
        .stderr(predicate::str::contains("--force").not());

    // A recorded start still needs --force, which doesn't hide the warning.
    let mut restart = common::cargo_bin_in(&fixtures);
    restart.args(["sprint", "start", "2", "--at", "2025-10-06T09:00:00Z"]).assert().failure().stderr(predicate::str::contains("use --force to override"));

    let mut forced = common::cargo_bin_in(&fixtures);
    forced
        .args(["sprint", "start", "2", "--at", "2025-10-06T09:00:00Z", "--force"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Started sprint #2 (Sprint Beta)."))
        .stderr(predicate::str::contains("Another sprint is still running: #1 (Sprint Alpha) is active."));

    let mut silenced = common::cargo_bin_in(&fixtures);
    silenced
        .args(["sprint", "start", "2", "--at", "2025-10-07T09:00:00Z", "--force", "--no-warn"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Started sprint #2 (Sprint Beta)."))
        .stderr(predicate::str::contains("Another sprint").not());
}

#[test]
fn sprint_close_warns_about_remaining_active_sprints() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint_alpha = Sprint {
        plan: Some(SprintPlan { label: Some("Sprint Alpha".to_string()), length: Some("2w".to_string()), ..SprintPlan::default() }),
        ..Sprint::default()
    };

    let sprint_beta = Sprint {
        plan: Some(SprintPlan { label: Some("Sprint Beta".to_string()), length: Some("2w".to_string()), ..SprintPlan::default() }),
        ..Sprint::default()
    };

    SprintService::create(&mut storage, sprint_alpha, None).expect("create sprint alpha");
    SprintService::create(&mut storage, sprint_beta, None).expect("create sprint beta");

    let mut start_alpha = common::cargo_bin_in(&fixtures);
    start_alpha.args(["sprint", "start", "1", "--at", "2025-10-01T09:00:00Z"]).assert().success();

    let mut start_beta = common::cargo_bin_in(&fixtures);
    start_beta.args(["sprint", "start", "2", "--at", "2025-10-05T09:00:00Z"]).assert().success();

    let mut close_alpha = common::cargo_bin_in(&fixtures);
    close_alpha
        .args(["sprint", "close", "1", "--at", "2025-10-10T17:00:00Z"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Closed sprint #1 (Sprint Alpha)."))
        .stderr(predicate::str::contains("Additional sprints remain active: #2 (Sprint Beta) is active."));
}

#[test]
fn sprint_start_warns_when_start_time_far_in_future() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint = Sprint { plan: Some(SprintPlan { label: Some("Sprint Delta".to_string()), ..SprintPlan::default() }), ..Sprint::default() };

    SprintService::create(&mut storage, sprint, None).expect("create sprint");

    let future_start = (Timestamp::now() + SignedDuration::from_hours(24)).to_rfc3339();

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "start", "1", "--at"])
        .arg(&future_start)
        .assert()
        .success()
        .stdout(predicate::str::contains("Started sprint #1 (Sprint Delta)."))
        .stderr(predicate::str::contains("is more than 12 hours in the future. This does not stop the start; --no-warn hides the warning."))
        .stderr(predicate::str::contains("--force").not());

    let later_start = (Timestamp::now() + SignedDuration::from_hours(36)).to_rfc3339();

    let mut cmd_force = common::cargo_bin_in(&fixtures);
    cmd_force
        .args(["sprint", "start", "1", "--at"])
        .arg(&later_start)
        .arg("--force")
        .assert()
        .success()
        .stderr(predicate::str::contains("more than 12 hours in the future"));

    let mut silenced = common::cargo_bin_in(&fixtures);
    silenced
        .args(["sprint", "start", "1", "--at"])
        .arg(&later_start)
        .args(["--force", "--no-warn"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Started sprint #1 (Sprint Delta)."))
        .stderr(predicate::str::contains("more than 12 hours in the future").not());
}

#[test]
fn sprint_start_warns_when_planned_start_is_overdue() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let planned_start = (Timestamp::now() - SignedDuration::from_hours(36)).to_rfc3339();

    let sprint = Sprint {
        plan: Some(SprintPlan { label: Some("Sprint Overdue Start".to_string()), starts_at: Some(planned_start.clone()), ..SprintPlan::default() }),
        ..Sprint::default()
    };

    SprintService::create(&mut storage, sprint, None).expect("create sprint");

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "start", "1"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Started sprint #1 (Sprint Overdue Start)."))
        .stderr(predicate::str::contains("was scheduled to start at"))
        .stderr(predicate::str::contains(&planned_start));
}

#[test]
fn sprint_close_warns_when_past_planned_end() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let planned_start = Timestamp::now() - time::days(14);
    let planned_start_str = planned_start.to_rfc3339();
    let computed_end = time::add_local_span(planned_start, jiff::Span::new().weeks(1)).unwrap().to_rfc3339();

    let sprint = Sprint {
        plan: Some(SprintPlan {
            label: Some("Sprint Overdue Close".to_string()),
            starts_at: Some(planned_start_str.clone()),
            length: Some("1w".to_string()),
            ..SprintPlan::default()
        }),
        ..Sprint::default()
    };

    SprintService::create(&mut storage, sprint, None).expect("create sprint");

    let mut cmd_start = common::cargo_bin_in(&fixtures);
    cmd_start.args(["sprint", "start", "1", "--at", &planned_start_str]).assert().success();

    let close_at = time::now_rfc3339();

    let mut cmd_close = common::cargo_bin_in(&fixtures);
    cmd_close
        .args(["sprint", "close", "1", "--at"])
        .arg(&close_at)
        .assert()
        .success()
        .stdout(predicate::str::contains("Closed sprint #1 (Sprint Overdue Close)."))
        .stderr(predicate::str::contains("was scheduled to end by"))
        .stderr(predicate::str::contains(&computed_end));
}

#[test]
fn sprint_parallel_warnings_can_be_disabled_via_config() {
    let fixtures = common::TestFixtures::new();

    let config_path = paths::global_config_path(&fixtures.tasks_root);
    std::fs::write(
        &config_path,
        r#"
default.project: TEST
issue.states: [Todo, InProgress, Done]
issue.types: [Feature, Bug]
issue.priorities: [Low, Medium, High]
sprints:
  notifications:
    enabled: false
"#,
    )
    .expect("write config");

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint_alpha = Sprint {
        plan: Some(SprintPlan { label: Some("Sprint Alpha".to_string()), length: Some("2w".to_string()), ..SprintPlan::default() }),
        ..Sprint::default()
    };

    let sprint_beta = Sprint {
        plan: Some(SprintPlan { label: Some("Sprint Beta".to_string()), length: Some("2w".to_string()), ..SprintPlan::default() }),
        ..Sprint::default()
    };

    SprintService::create(&mut storage, sprint_alpha, None).expect("create sprint alpha");
    SprintService::create(&mut storage, sprint_beta, None).expect("create sprint beta");

    let mut start_alpha = common::cargo_bin_in(&fixtures);
    start_alpha.args(["sprint", "start", "1", "--at", "2025-10-01T09:00:00Z"]).assert().success();

    let mut start_beta = common::cargo_bin_in(&fixtures);
    start_beta
        .args(["sprint", "start", "2", "--at", "2025-10-05T09:00:00Z"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Started sprint #2 (Sprint Beta)."))
        .stderr(predicate::str::contains("Another sprint is still running").not());
}

#[test]
fn sprint_no_warn_suppresses_lifecycle_warnings() {
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint_alpha = Sprint {
        plan: Some(SprintPlan { label: Some("Sprint Alpha".to_string()), length: Some("1w".to_string()), ..SprintPlan::default() }),
        ..Sprint::default()
    };

    let sprint_beta = Sprint {
        plan: Some(SprintPlan { label: Some("Sprint Beta".to_string()), length: Some("1w".to_string()), ..SprintPlan::default() }),
        ..Sprint::default()
    };

    SprintService::create(&mut storage, sprint_alpha, None).expect("create sprint alpha");
    SprintService::create(&mut storage, sprint_beta, None).expect("create sprint beta");

    let start_alpha_at = Timestamp::now() - SignedDuration::from_hours(1);
    let mut start_alpha = common::cargo_bin_in(&fixtures);
    start_alpha.args(["sprint", "start", "1", "--at"]).arg(start_alpha_at.to_rfc3339()).assert().success();

    let future_start = (Timestamp::now() + SignedDuration::from_hours(24)).to_rfc3339();

    let mut start_beta = common::cargo_bin_in(&fixtures);
    start_beta
        .args(["sprint", "start", "2", "--at"])
        .arg(&future_start)
        .arg("--no-warn")
        .assert()
        .success()
        .stdout(predicate::str::contains("Started sprint #2 (Sprint Beta)."))
        .stderr(predicate::str::contains("Another sprint").not())
        .stderr(predicate::str::contains("more than 12 hours in the future").not());

    let close_time = (Timestamp::now() + time::days(14)).to_rfc3339();

    let mut close_beta = common::cargo_bin_in(&fixtures);
    close_beta
        .args(["sprint", "close", "2", "--at"])
        .arg(&close_time)
        .arg("--no-warn")
        .assert()
        .success()
        .stderr(predicate::str::contains("was scheduled to end by").not())
        .stderr(predicate::str::contains("Additional sprints remain active").not());
}

#[test]
fn sprint_review_reports_remaining_work_and_status_breakdown() {
    let fixtures = common::TestFixtures::new();

    let config_path = paths::global_config_path(&fixtures.tasks_root);
    std::fs::write(
        &config_path,
        r#"
default.project: TEST
issue.states: [Todo, InProgress, Done]
issue.types: [Feature]
issue.priorities: [Medium]
"#,
    )
    .expect("write config");

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint = Sprint { plan: Some(SprintPlan { label: Some("Sprint Review".to_string()), ..SprintPlan::default() }), ..Sprint::default() };

    SprintService::create(&mut storage, sprint, None).expect("create sprint");

    let mut start_cmd = common::cargo_bin_in(&fixtures);
    start_cmd.args(["sprint", "start", "1", "--at", "2025-01-01T09:00:00Z"]).assert().success();

    let mut close_cmd = common::cargo_bin_in(&fixtures);
    close_cmd.args(["sprint", "close", "1", "--at", "2025-01-14T17:00:00Z"]).assert().success();

    let mut task_done = task_from_the_sprint(&fixtures, "Finish release notes");
    task_done.status = TaskStatus::from("Done");
    let task_done_id = storage.add(&task_done, "TEST", Some("Test Project")).expect("failed to add done task");

    let mut task_in_progress = task_from_the_sprint(&fixtures, "Implement feature");
    task_in_progress.status = TaskStatus::from("InProgress");
    let task_in_progress_id = storage.add(&task_in_progress, "TEST", Some("Test Project")).expect("failed to add in-progress task");

    let mut task_todo = task_from_the_sprint(&fixtures, "Backlog refinement");
    task_todo.status = TaskStatus::from("Todo");
    let task_todo_id = storage.add(&task_todo, "TEST", Some("Test Project")).expect("failed to add todo task");

    let task_ids = vec![task_done_id, task_in_progress_id, task_todo_id];
    append_sprint_tasks(&mut storage, 1, &task_ids);

    let mut review_cmd = common::cargo_bin_in(&fixtures);
    review_cmd
        .args(["sprint", "review", "1"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Sprint review for #1 (Sprint Review)."))
        .stdout(predicate::str::contains("Tasks: 3 total • 1 done • 2 remaining"))
        .stdout(predicate::str::contains("Status breakdown:"))
        .stdout(predicate::str::contains("Implement feature [InProgress]"))
        .stdout(predicate::str::contains("Backlog refinement [Todo]"));
}

#[test]
fn sprint_review_lists_remaining_tasks_by_status_then_ticket_id() {
    let fixtures = common::TestFixtures::new();
    std::fs::write(
        paths::global_config_path(&fixtures.tasks_root),
        "default.project: TEST\nissue.states: [Todo, InProgress, Done]\nissue.types: [Feature]\nissue.priorities: [Medium]\n",
    )
    .expect("write config");
    let mut storage = Storage::new(&fixtures.tasks_root.clone());
    SprintService::create(&mut storage, Sprint::default(), None).expect("create sprint");

    let task_ids: Vec<String> = (1..=12)
        .map(|number| {
            let mut task = task_from_the_sprint(&fixtures, &format!("Task {number}"));
            task.status = TaskStatus::from(if number == 11 { "InProgress" } else { "Todo" });
            storage.add(&task, "TEST", None).expect("add task")
        })
        .collect();
    append_sprint_tasks(&mut storage, 1, &task_ids);
    common::cargo_bin_in(&fixtures).args(["sprint", "start", "1"]).assert().success();

    let review = |format: &str| {
        let output = common::cargo_bin_in(&fixtures).args(["--format", format, "sprint", "review", "1"]).output().expect("run review");
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).expect("utf8")
    };
    let expected = [11, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12].map(|number| format!("TEST-{number}"));

    let json: Value = serde_json::from_str(&review("json")).expect("json");
    let ids: Vec<&str> = json["remaining_tasks"].as_array().expect("remaining_tasks").iter().filter_map(|task| task["id"].as_str()).collect();
    assert_eq!(ids, expected);

    let text = review("text");
    let ids: Vec<&str> = text.lines().filter_map(|line| line.strip_prefix("  - TEST-")?.split(':').next()).collect();
    assert_eq!(ids, expected.each_ref().map(|id| &id["TEST-".len()..]), "{text}");
}

#[test]
fn sprint_stats_reports_capacity_and_timeline() {
    let fixtures = common::TestFixtures::new();

    let config_path = paths::global_config_path(&fixtures.tasks_root);
    std::fs::write(
        &config_path,
        r#"
default.project: TEST
issue.states: [Todo, InProgress, Done]
issue.types: [Feature]
issue.priorities: [Medium]
"#,
    )
    .expect("write config");

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint = Sprint {
        plan: Some(SprintPlan {
            label: Some("Sprint Stats".to_string()),
            starts_at: Some("2025-01-01T09:00:00Z".to_string()),
            ends_at: Some("2025-01-08T09:00:00Z".to_string()),
            capacity: Some(SprintCapacity { points: Some(30), hours: Some(80) }),
            ..SprintPlan::default()
        }),
        ..Sprint::default()
    };

    SprintService::create(&mut storage, sprint, None).expect("create sprint");

    drop(storage);

    let mut start_cmd = common::cargo_bin_in(&fixtures);
    start_cmd.args(["sprint", "start", "1", "--at", "2025-01-01T09:00:00Z"]).assert().success();

    let mut close_cmd = common::cargo_bin_in(&fixtures);
    close_cmd.args(["sprint", "close", "1", "--at", "2025-01-08T09:00:00Z"]).assert().success();

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let mut done_hours_task = task_from_the_sprint(&fixtures, "Complete API work");
    done_hours_task.status = TaskStatus::from("Done");
    done_hours_task.effort = Some("8h".to_string());
    let done_hours_id = storage.add(&done_hours_task, "TEST", Some("Test Project")).expect("failed to add done hours task");

    let mut remaining_hours_task = task_from_the_sprint(&fixtures, "Continue UI polish");
    remaining_hours_task.status = TaskStatus::from("InProgress");
    remaining_hours_task.effort = Some("4h".to_string());
    let remaining_hours_id = storage.add(&remaining_hours_task, "TEST", Some("Test Project")).expect("failed to add remaining hours task");

    let mut done_points_task = task_from_the_sprint(&fixtures, "Deploy landing page");
    done_points_task.status = TaskStatus::from("Done");
    done_points_task.effort = Some("3pt".to_string());
    let done_points_id = storage.add(&done_points_task, "TEST", Some("Test Project")).expect("failed to add done points task");

    let mut remaining_points_task = task_from_the_sprint(&fixtures, "Write documentation");
    remaining_points_task.status = TaskStatus::from("Todo");
    remaining_points_task.effort = Some("5pt".to_string());
    let remaining_points_id = storage.add(&remaining_points_task, "TEST", Some("Test Project")).expect("failed to add remaining points task");

    let task_ids = vec![done_hours_id, remaining_hours_id, done_points_id, remaining_points_id];
    append_sprint_tasks(&mut storage, 1, &task_ids);

    drop(storage);

    let mut stats_cmd = common::cargo_bin_in(&fixtures);
    stats_cmd
        .args(["sprint", "stats", "1"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Sprint stats for #1 (Sprint Stats)."))
        .stdout(predicate::str::contains("Tasks: 4 committed • 2 done • 2 remaining (50.0% complete)"))
        .stdout(predicate::str::contains("Points: 8 committed • 3 done • 5 remaining (37.5% complete)"))
        .stdout(predicate::str::contains("  Capacity: 30 planned • 26.7% committed • 10.0% consumed"))
        .stdout(predicate::str::contains("Hours: 12 committed • 8 done • 4 remaining (66.7% complete)"))
        .stdout(predicate::str::contains("  Capacity: 80 planned • 15.0% committed • 10.0% consumed"))
        .stdout(predicate::str::contains("Timeline:"))
        .stdout(predicate::str::contains("  Planned start: 2025-01-01T09:00:00+00:00"))
        .stdout(predicate::str::contains("  Actual end: 2025-01-08T09:00:00+00:00"))
        .stdout(predicate::str::contains("  Actual duration: 7d"));
}

#[test]
fn sprint_review_auto_selects_latest_completed_when_id_omitted() {
    let fixtures = common::TestFixtures::new();

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint_one = Sprint { plan: Some(SprintPlan { label: Some("Sprint One".to_string()), ..SprintPlan::default() }), ..Sprint::default() };

    let sprint_two = Sprint { plan: Some(SprintPlan { label: Some("Sprint Two".to_string()), ..SprintPlan::default() }), ..Sprint::default() };

    SprintService::create(&mut storage, sprint_one, None).expect("create sprint one");
    SprintService::create(&mut storage, sprint_two, None).expect("create sprint two");

    let mut start_first = common::cargo_bin_in(&fixtures);
    start_first.args(["sprint", "start", "1", "--at", "2024-01-01T09:00:00Z"]).assert().success();

    let mut close_first = common::cargo_bin_in(&fixtures);
    close_first.args(["sprint", "close", "1", "--at", "2024-01-07T17:00:00Z"]).assert().success();

    let mut start_second = common::cargo_bin_in(&fixtures);
    start_second.args(["sprint", "start", "2", "--at", "2024-02-01T09:00:00Z"]).assert().success();

    let mut close_second = common::cargo_bin_in(&fixtures);
    close_second.args(["sprint", "close", "2", "--at", "2024-02-14T17:00:00Z"]).assert().success();

    let mut review_cmd = common::cargo_bin_in(&fixtures);
    review_cmd
        .args(["sprint", "review"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Auto-selected sprint #2 for review."))
        .stdout(predicate::str::contains("Sprint review for #2 (Sprint Two)."))
        .stdout(predicate::str::contains("No tasks are linked to this sprint."));
}

#[test]
fn sprint_cleanup_refs_prunes_missing_memberships() {
    let fixtures = common::TestFixtures::new();

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint = Sprint { plan: Some(SprintPlan { label: Some("Sprint Present".to_string()), ..SprintPlan::default() }), ..Sprint::default() };

    SprintService::create(&mut storage, sprint, None).expect("create sprint");

    let mut task = Task::new(fixtures.tasks_root.clone(), "Task with dangling sprint".to_string(), Priority::from("Medium"));
    task.status = TaskStatus::from("Todo");
    task.sprints = vec![1, 99];
    let task_id = storage.add(&task, "TEST", Some("Test Project")).expect("failed to add sprint cleanup task");

    drop(storage);

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "cleanup-refs"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Removed 1 sprint reference(s) across 1 task(s)."))
        .stdout(predicate::str::contains("Sprint #99: removed 1 reference(s)."));

    let storage_after = Storage::new(&fixtures.tasks_root);
    let tasks = storage_after.search(&TaskFilter::default());
    let (_, updated_task) = tasks.into_iter().find(|(id, _)| id == &task_id).expect("task still exists");

    assert_eq!(updated_task.sprints, vec![1]);
    let memberships = task_sprint_ids(&storage_after, &task_id);
    assert_eq!(memberships, vec![1]);
}

#[test]
fn sprint_cleanup_refs_targets_requested_sprint() {
    let fixtures = common::TestFixtures::new();

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let mut task = Task::new(fixtures.tasks_root.clone(), "Task with multiple missing sprints".to_string(), Priority::from("Medium"));
    task.status = TaskStatus::from("Todo");
    task.sprints = vec![5, 6];
    let task_id = storage.add(&task, "TEST", Some("Test Project")).expect("failed to add cleanup target");

    drop(storage);

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "cleanup-refs", "5"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Removed 2 sprint reference(s) across 1 task(s)."))
        .stdout(predicate::str::contains("Sprint #5: removed 1 reference(s)."))
        .stdout(predicate::str::contains("Sprint #6: removed 1 reference(s)."));

    let storage_after = Storage::new(&fixtures.tasks_root);
    let tasks = storage_after.search(&TaskFilter::default());
    let (_, updated_task) = tasks.into_iter().find(|(id, _)| id == &task_id).expect("task still exists");

    assert!(updated_task.sprints.is_empty());
    let memberships = task_sprint_ids(&storage_after, &task_id);
    assert!(memberships.is_empty());
}

#[test]
fn sprint_add_assigns_tasks_to_sprint() {
    let fixtures = common::TestFixtures::new();

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint = Sprint { plan: Some(SprintPlan { label: Some("Sprint Attach".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    SprintService::create(&mut storage, sprint, None).expect("create sprint");

    let mut task_a = Task::new(fixtures.tasks_root.clone(), "Attach Alpha".to_string(), Priority::from("Medium"));
    task_a.status = TaskStatus::from("Todo");
    let mut task_b = Task::new(fixtures.tasks_root.clone(), "Attach Beta".to_string(), Priority::from("Medium"));
    task_b.status = TaskStatus::from("Todo");

    let id_a = storage.add(&task_a, "TEST", Some("Test Project")).expect("failed to add task a");
    let id_b = storage.add(&task_b, "TEST", Some("Test Project")).expect("failed to add task b");
    drop(storage);

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "add", "--sprint", "1", &id_a, &id_b])
        .assert()
        .success()
        .stdout(predicate::str::contains("Attached sprint #1 (Sprint Attach) to 2 task(s)."));

    let storage_after = Storage::new(&fixtures.tasks_root);
    let task_a_after = storage_after.get(&id_a, "TEST").expect("task a exists");
    assert!(task_a_after.sprints.is_empty());
    let task_b_after = storage_after.get(&id_b, "TEST").expect("task b exists");
    assert!(task_b_after.sprints.is_empty());
    let sprint_members = sprint_task_ids(&storage_after, 1);
    assert!(sprint_members.contains(&id_a));
    assert!(sprint_members.contains(&id_b));
}

#[test]
fn leading_sprint_reference_wins_over_task_with_same_number() {
    // DEV-1221: a leading `#1` or `1` was read as task 1 once task 1 existed,
    // so the positional sprint shortcut never worked in a real project.
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());
    let sprint = Sprint { plan: Some(SprintPlan { label: Some("First".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    SprintService::create(&mut storage, sprint, None).expect("create sprint");
    let mut ids = Vec::new();
    for title in ["One", "Two", "Three"] {
        let task = Task::new(fixtures.tasks_root.clone(), title.to_string(), Priority::from("Medium"));
        ids.push(storage.add(&task, "TEST", Some("Test Project")).unwrap());
    }
    drop(storage);

    common::cargo_bin_in(&fixtures).args(["sprint", "add", "#1", "1"]).assert().success().stdout(predicate::str::contains("Attached sprint #1 (First)"));
    common::cargo_bin_in(&fixtures).args(["sprint", "add", "1", "2"]).assert().success().stdout(predicate::str::contains("Attached sprint #1 (First)"));
    assert_eq!(sprint_task_ids(&Storage::new(&fixtures.tasks_root), 1), vec![ids[0].clone(), ids[1].clone()]);

    // `#N` is always a sprint: an unknown one is a sprint error, not a task.
    common::cargo_bin_in(&fixtures).args(["sprint", "add", "#9", "3"]).assert().failure().stderr(predicate::str::contains("Sprint #9 not found"));
    // A bare number without such a sprint stays a task; the error names --sprint.
    common::cargo_bin_in(&fixtures)
        .args(["sprint", "add", "3", "2"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No active sprint found. Pass the sprint with --sprint <id>"));
}

#[test]
fn global_project_flag_does_not_select_every_task() {
    // DEV-260: `-p X` used to fill --select-project (same clap id), so
    // `lotar -p X sprint add|remove <id>` changed every task in X.
    let fixtures = common::TestFixtures::new();
    let mut storage = Storage::new(&fixtures.tasks_root.clone());
    let sprint = Sprint { plan: Some(SprintPlan { label: Some("Scoped".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    SprintService::create(&mut storage, sprint, None).expect("create sprint");
    let mut ids = Vec::new();
    for title in ["One", "Two", "Three"] {
        let mut task = Task::new(fixtures.tasks_root.clone(), title.to_string(), Priority::from("Medium"));
        task.status = TaskStatus::from("Todo");
        ids.push(storage.add(&task, "TEST", Some("Test Project")).unwrap());
    }
    drop(storage);

    for args in
        [vec!["-p", "TEST", "sprint", "add", "--sprint", "1", ids[0].as_str()], vec!["sprint", "add", "--sprint", "1", ids[1].as_str(), "--project", "TEST"]]
    {
        common::cargo_bin_in(&fixtures).args(&args).assert().success();
    }
    let members = sprint_task_ids(&Storage::new(&fixtures.tasks_root), 1);
    assert_eq!(members, vec![ids[0].clone(), ids[1].clone()]);

    common::cargo_bin_in(&fixtures).args(["-p", "TEST", "sprint", "remove", "--sprint", "1", ids[0].as_str()]).assert().success();
    let members = sprint_task_ids(&Storage::new(&fixtures.tasks_root), 1);
    assert_eq!(members, vec![ids[1].clone()], "only the named task leaves");

    // The explicit selector still selects the whole project.
    common::cargo_bin_in(&fixtures).args(["sprint", "add", "--sprint", "1", "--select-project", "TEST"]).assert().success();
    assert_eq!(sprint_task_ids(&Storage::new(&fixtures.tasks_root), 1).len(), 3);
}

#[test]
fn sprint_add_keeps_other_sprints_and_force_moves() {
    let fixtures = common::TestFixtures::new();

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint_one = Sprint { plan: Some(SprintPlan { label: Some("Alpha".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    let sprint_two = Sprint { plan: Some(SprintPlan { label: Some("Beta".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    SprintService::create(&mut storage, sprint_one, None).expect("create sprint #1");
    SprintService::create(&mut storage, sprint_two, None).expect("create sprint #2");

    let mut task = Task::new(fixtures.tasks_root.clone(), "Already Assigned".to_string(), Priority::from("Medium"));
    task.status = TaskStatus::from("Todo");
    let task_id = storage.add(&task, "TEST", Some("Test Project")).expect("failed to add sprint-assigned task");
    let mut sprint_one_record = SprintService::get(&storage, 1).expect("load sprint #1");
    sprint_one_record.sprint.tasks.push(SprintTaskEntry { extra: Default::default(), id: task_id.clone(), order: None });
    SprintService::update(&mut storage, sprint_one_record.id, sprint_one_record.sprint).expect("persist sprint membership");
    drop(storage);

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "add", "--sprint", "2", &task_id]).assert().success().stdout(predicate::str::contains("Attached sprint #2 (Beta) to 1 task(s)."));

    let storage_after = Storage::new(&fixtures.tasks_root.clone());
    let fetched = storage_after.get(&task_id, "TEST").expect("task still exists");
    assert!(fetched.sprints.is_empty());
    let memberships = task_sprint_ids(&storage_after, &task_id);
    assert_eq!(memberships, vec![1, 2]);
    drop(storage_after);

    let mut cmd_force = common::cargo_bin_in(&fixtures);
    cmd_force
        .args(["sprint", "add", "--force", "--sprint", "2", &task_id])
        .assert()
        .success()
        .stdout(predicate::str::contains("Attached sprint #2 (Beta) to 1 task(s)."))
        .stdout(predicate::str::contains("moved from sprint(s) #1"));

    let storage_final = Storage::new(&fixtures.tasks_root);
    let updated = storage_final.get(&task_id, "TEST").expect("task updated");
    assert!(updated.sprints.is_empty());
    let memberships = task_sprint_ids(&storage_final, &task_id);
    assert_eq!(memberships, vec![2]);
}

#[test]
fn sprint_move_reassigns_memberships() {
    let fixtures = common::TestFixtures::new();

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint_one = Sprint { plan: Some(SprintPlan { label: Some("Alpha".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    let sprint_two = Sprint { plan: Some(SprintPlan { label: Some("Release".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    SprintService::create(&mut storage, sprint_one, None).expect("create sprint #1");
    SprintService::create(&mut storage, sprint_two, None).expect("create sprint #2");

    let mut task = Task::new(fixtures.tasks_root.clone(), "Move Me".to_string(), Priority::from("Medium"));
    task.status = TaskStatus::from("Todo");
    let task_id = storage.add(&task, "TEST", Some("Test Project")).expect("failed to add task for sprint move");
    let mut sprint_one_record = SprintService::get(&storage, 1).expect("load sprint #1");
    sprint_one_record.sprint.tasks.push(SprintTaskEntry { extra: Default::default(), id: task_id.clone(), order: None });
    SprintService::update(&mut storage, sprint_one_record.id, sprint_one_record.sprint).expect("persist sprint membership");
    drop(storage);

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "move", "--sprint", "2", &task_id])
        .assert()
        .success()
        .stdout(predicate::str::contains("Moved 1 task(s) to sprint #2 (Release)."))
        .stdout(predicate::str::contains("moved from sprint(s) #1"));

    let storage_after = Storage::new(&fixtures.tasks_root);
    let updated = storage_after.get(&task_id, "TEST").expect("task updated");
    assert!(updated.sprints.is_empty());
    let memberships = task_sprint_ids(&storage_after, &task_id);
    assert_eq!(memberships, vec![2]);
}

#[test]
fn sprint_move_json_reports_reassignment_messages() {
    let fixtures = common::TestFixtures::new();

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint_one = Sprint { plan: Some(SprintPlan { label: Some("Alpha".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    let sprint_two = Sprint { plan: Some(SprintPlan { label: Some("Release".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    SprintService::create(&mut storage, sprint_one, None).expect("create sprint #1");
    SprintService::create(&mut storage, sprint_two, None).expect("create sprint #2");

    let mut task = Task::new(fixtures.tasks_root.clone(), "Move Me".to_string(), Priority::from("Medium"));
    task.status = TaskStatus::from("Todo");
    let task_id = storage.add(&task, "TEST", Some("Test Project")).expect("failed to add task for sprint move json");
    let mut sprint_one_record = SprintService::get(&storage, 1).expect("load sprint #1");
    sprint_one_record.sprint.tasks.push(SprintTaskEntry { extra: Default::default(), id: task_id.clone(), order: None });
    SprintService::update(&mut storage, sprint_one_record.id, sprint_one_record.sprint).expect("persist sprint membership");
    drop(storage);

    let mut cmd = common::cargo_bin_in(&fixtures);
    let assert = cmd.args(["--format", "json", "sprint", "move", "--sprint", "2", &task_id]).assert().success();
    let output = String::from_utf8_lossy(&assert.get_output().stdout);
    let payload: Value = serde_json::from_str(output.trim()).expect("valid json payload");

    let messages = payload.get("messages").and_then(|value| value.as_array()).cloned().unwrap_or_default();
    assert!(messages.iter().any(|message| { message.as_str().map(|text| text.contains("moved from sprint(s) #1")).unwrap_or(false) }));
}

#[test]
fn sprint_add_appends_select_filter_results() {
    let fixtures = common::TestFixtures::new();

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint = Sprint { plan: Some(SprintPlan { label: Some("Select".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    SprintService::create(&mut storage, sprint, None).expect("create sprint");

    let mut manual = Task::new(fixtures.tasks_root.clone(), "Manual".to_string(), Priority::from("Medium"));
    manual.status = TaskStatus::from("Todo");
    let manual_id = storage.add(&manual, "TEST", Some("Test Project")).expect("add manual task");

    let mut selected = Task::new(fixtures.tasks_root.clone(), "Selected".to_string(), Priority::from("Medium"));
    selected.status = TaskStatus::from("Todo");
    selected.custom_fields.insert("iteration".to_string(), custom_value_string("beta"));
    let selected_id = storage.add(&selected, "TEST", Some("Test Project")).expect("add selected task");
    drop(storage);

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "add", "--sprint", "1", &manual_id, "--select", "field:iteration=beta"])
        .assert()
        .success()
        .stdout(predicate::str::contains("2 task(s)"));

    let storage_after = Storage::new(&fixtures.tasks_root);
    let record = SprintService::get(&storage_after, 1).expect("sprint #1 exists");
    let assigned: Vec<String> = record.sprint.tasks.iter().map(|entry| entry.id.clone()).collect();
    assert!(assigned.contains(&manual_id));
    assert!(assigned.contains(&selected_id));
}

#[test]
fn sprint_remove_detaches_tasks() {
    let fixtures = common::TestFixtures::new();

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint = Sprint { plan: Some(SprintPlan { label: Some("Sprint Detach".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    SprintService::create(&mut storage, sprint, None).expect("create sprint");

    let mut task = Task::new(fixtures.tasks_root.clone(), "Detach Me".to_string(), Priority::from("Medium"));
    task.status = TaskStatus::from("Todo");
    let task_id = storage.add(&task, "TEST", Some("Test Project")).expect("failed to add task for sprint remove");
    let mut sprint_record = SprintService::get(&storage, 1).expect("load sprint #1");
    sprint_record.sprint.tasks.push(SprintTaskEntry { extra: Default::default(), id: task_id.clone(), order: None });
    SprintService::update(&mut storage, sprint_record.id, sprint_record.sprint).expect("persist sprint membership");
    drop(storage);

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "remove", "--sprint", "1", &task_id])
        .assert()
        .success()
        .stdout(predicate::str::contains("Removed sprint #1 (Sprint Detach) from 1 task(s)."));

    let storage_after = Storage::new(&fixtures.tasks_root);
    let task_after = storage_after.get(&task_id, "TEST").expect("task exists");
    assert!(task_after.sprints.is_empty());
    let memberships = task_sprint_ids(&storage_after, &task_id);
    assert!(memberships.is_empty());
}

#[test]
fn sprint_backlog_lists_unassigned_tasks() {
    let fixtures = common::TestFixtures::new();

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint = Sprint { plan: Some(SprintPlan { label: Some("Sprint Active".to_string()), ..SprintPlan::default() }), ..Sprint::default() };
    SprintService::create(&mut storage, sprint, None).expect("create sprint");

    let mut backlog_task = Task::new(fixtures.tasks_root.clone(), "Backlog Candidate".to_string(), Priority::from("Medium"));
    backlog_task.status = TaskStatus::from("Todo");
    let backlog_id = storage.add(&backlog_task, "TEST", Some("Test Project")).expect("failed to add backlog task");

    let mut assigned_task = Task::new(fixtures.tasks_root.clone(), "Assigned".to_string(), Priority::from("Medium"));
    assigned_task.status = TaskStatus::from("InProgress");
    let assigned_id = storage.add(&assigned_task, "TEST", Some("Test Project")).expect("failed to add assigned task");
    append_sprint_tasks(&mut storage, 1, std::slice::from_ref(&assigned_id));
    drop(storage);

    let mut cmd = common::cargo_bin_in(&fixtures);
    let output = cmd.args(["sprint", "backlog", "--project", "TEST", "--limit", "5"]).assert().success().get_output().stdout.clone();

    let stdout = String::from_utf8_lossy(&output);
    assert!(stdout.contains(&backlog_id));
    assert!(!stdout.contains("Assigned"));
}

#[test]
fn sprint_normalize_detects_non_canonical_yaml_in_check_mode() {
    let fixtures = common::TestFixtures::new();

    let sprint_dir = fixtures.tasks_root.join("@sprints");
    std::fs::create_dir_all(&sprint_dir).expect("create sprints dir");
    std::fs::write(
        sprint_dir.join("1.yml"),
        r#"plan:
  label: Sprint Dirty
  ends_at: 2030-01-15T17:00:00Z
  length: 2w
"#,
    )
    .expect("write sprint file");

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "normalize"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Sprint normalization required for: #1"))
        .stderr(predicate::str::contains("Sprint #1 canonicalization notice: plan.length was ignored because plan.ends_at was provided."));

    let contents = std::fs::read_to_string(sprint_dir.join("1.yml")).expect("read sprint file");
    assert!(contents.contains("length: 2w"));
}

#[test]
fn sprint_normalize_rewrites_yaml_when_requested() {
    let fixtures = common::TestFixtures::new();

    let sprint_dir = fixtures.tasks_root.join("@sprints");
    std::fs::create_dir_all(&sprint_dir).expect("create sprints dir");
    std::fs::write(
        sprint_dir.join("1.yml"),
        r#"plan:
  label: Sprint Dirty
  ends_at: 2030-01-15T17:00:00Z
  length: 2w
"#,
    )
    .expect("write sprint file");

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "normalize", "--write"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Normalized sprint #1."))
        .stdout(predicate::str::contains("Normalization complete (1 sprint(s) processed, 1 updated)."));

    let contents = std::fs::read_to_string(sprint_dir.join("1.yml")).expect("read sprint file");
    assert!(!contents.contains("length: 2w"));

    let parsed: Sprint = serde_yaml_ng::from_str(&contents).expect("parse canonical sprint");
    let plan = parsed.plan.expect("plan retained");
    assert!(plan.length.is_none());
    assert_eq!(plan.ends_at.as_deref(), Some("2030-01-15T17:00:00Z"));
}

const DIRTY_SPRINT: &str = "plan:\n  label: Sprint Dirty\n  ends_at: 2030-01-15T17:00:00Z\n  length: 2w\n";

fn write_sprint_file(fixtures: &common::TestFixtures, name: &str, contents: &str) -> std::path::PathBuf {
    let sprint_dir = fixtures.tasks_root.join("@sprints");
    std::fs::create_dir_all(&sprint_dir).expect("create sprints dir");
    let path = sprint_dir.join(name);
    std::fs::write(&path, contents).expect("write sprint file");
    path
}

fn canonical_sprint(contents: &str) -> String {
    let mut sprint: Sprint = serde_yaml_ng::from_str(contents).expect("parse sprint");
    sprint.canonicalize();
    sprint.to_yaml().expect("serialize sprint")
}

fn hold_sprints_lock(fixtures: &common::TestFixtures) -> lotar::storage::safety::StorageLock {
    lotar::storage::safety::acquire_storage_lock(&fixtures.tasks_root.join("@sprints"), lotar::storage::safety::sprint_lock_name()).expect("sprints lock")
}

#[test]
fn sprint_normalize_write_waits_for_the_sprints_lock_and_keeps_the_change_saved_meanwhile() {
    let fixtures = common::TestFixtures::new();
    drop(fixtures.create_storage());
    let path = write_sprint_file(&fixtures, "1.yml", DIRTY_SPRINT);
    let lock = hold_sprints_lock(&fixtures);
    // Asking for the sprints lock puts back a missing runtime .gitignore just
    // before the first try, so the file says that normalize reached the lock.
    let reached_lock = fixtures.tasks_root.join(".gitignore");
    std::fs::remove_file(&reached_lock).expect("taking the lock wrote .gitignore");

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.env(lotar::storage::safety::STORAGE_LOCK_WAIT_ENV, "120000").args(["sprint", "normalize", "--write"]);
    let normalize = std::thread::spawn(move || cmd.output().expect("run normalize"));

    // Only catches a hang: a normalize that never asks for the lock ends instead.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while !reached_lock.exists() {
        assert!(!normalize.is_finished(), "normalize must ask for the sprints lock: {:?}", normalize.join());
        assert!(std::time::Instant::now() < deadline, "normalize never asked for the sprints lock");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), DIRTY_SPRINT);

    let changed = format!("{DIRTY_SPRINT}  goal: Saved while normalize waited\ntasks:\n- TEST-1\n");
    std::fs::write(&path, &changed).unwrap();
    drop(lock);

    let output = normalize.join().unwrap();
    assert!(output.status.success(), "{output:?}");
    let contents = std::fs::read_to_string(&path).unwrap();
    assert!(contents.contains("Saved while normalize waited") && contents.contains("TEST-1"), "{contents}");
    assert_eq!(contents, canonical_sprint(&changed));
}

#[test]
fn sprint_normalize_with_a_busy_lock_fails_write_unchanged_and_still_checks() {
    let fixtures = common::TestFixtures::new();
    let path = write_sprint_file(&fixtures, "1.yml", DIRTY_SPRINT);
    let _lock = hold_sprints_lock(&fixtures);

    for (mode, message) in [("--write", "is still busy"), ("--check", "Sprint normalization required for: #1")] {
        common::cargo_bin_in(&fixtures)
            .env(lotar::storage::safety::STORAGE_LOCK_WAIT_ENV, "50")
            .args(["sprint", "normalize", mode])
            .assert()
            .failure()
            .stderr(predicate::str::contains(message));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DIRTY_SPRINT, "{mode}");
    }
}

#[test]
fn sprint_normalize_json_reports_check_and_write() {
    let fixtures = common::TestFixtures::new();
    let dirty = write_sprint_file(&fixtures, "1.yml", DIRTY_SPRINT);
    let canonical = canonical_sprint("plan:\n  label: Clean\n");
    let clean = write_sprint_file(&fixtures, "2.yml", &canonical);
    // Listed as sprint 3, but sprints are stored as `<id>.yml`.
    write_sprint_file(&fixtures, "3.yaml", DIRTY_SPRINT);
    let run = |args: &[&str]| {
        let output = common::cargo_bin_in(&fixtures).args(["sprint", "normalize", "--format", "json"]).args(args).output().unwrap();
        let payload: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|err| panic!("{err}: {output:?}"));
        (output.status.success(), payload)
    };
    let warnings = serde_json::json!([{
        "sprint_id": 1,
        "code": "length_discarded_in_favor_of_ends_at",
        "message": "plan.length was ignored because plan.ends_at was provided.",
    }]);
    let skipped = |payload: &Value| {
        let skipped = payload["skipped"].as_array().expect("skipped").clone();
        assert_eq!(skipped.len(), 1, "{payload}");
        assert_eq!(skipped[0]["sprint_id"], 3);
        assert!(skipped[0]["reason"].as_str().unwrap().contains("3.yml is missing"), "{payload}");
    };

    let (ok, payload) = run(&["--check"]);
    assert!(!ok, "a check that finds work exits non-zero");
    assert_eq!((&payload["status"], &payload["mode"]), (&"needs_normalization".into(), &"check".into()));
    assert_eq!((&payload["processed"], &payload["updated"]), (&2.into(), &0.into()));
    assert_eq!(payload["changes_required"], serde_json::json!([1]));
    assert_eq!(payload.get("updated_ids"), None);
    assert_eq!(payload["warnings"], warnings);
    skipped(&payload);
    assert_eq!(std::fs::read_to_string(&dirty).unwrap(), DIRTY_SPRINT);

    let (ok, payload) = run(&["--write"]);
    assert!(ok);
    assert_eq!((&payload["status"], &payload["mode"]), (&"ok".into(), &"write".into()));
    assert_eq!((&payload["processed"], &payload["updated"]), (&2.into(), &1.into()));
    assert_eq!(payload["updated_ids"], serde_json::json!([1]));
    assert_eq!(payload.get("changes_required"), None);
    assert_eq!(payload["warnings"], warnings);
    skipped(&payload);
    assert_eq!(std::fs::read_to_string(&dirty).unwrap(), canonical_sprint(DIRTY_SPRINT));
    assert_eq!(std::fs::read_to_string(&clean).unwrap(), canonical);

    let (ok, payload) = run(&["1", "--check"]);
    assert!(ok);
    assert_eq!(payload, serde_json::json!({"status": "ok", "mode": "check", "processed": 1, "updated": 0}));
}

#[test]
fn sprint_normalize_rejects_an_unknown_sprint() {
    let fixtures = common::TestFixtures::new();
    let path = write_sprint_file(&fixtures, "1.yml", DIRTY_SPRINT);
    for mode in ["--check", "--write"] {
        common::cargo_bin_in(&fixtures).args(["sprint", "normalize", "9", mode]).assert().failure().stderr(predicate::str::contains("Sprint #9 not found."));
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), DIRTY_SPRINT);
}

#[test]
fn sprint_normalize_without_sprints_has_nothing_to_do() {
    let fixtures = common::TestFixtures::new();
    for mode in ["check", "write"] {
        let flag = format!("--{mode}");
        common::cargo_bin_in(&fixtures)
            .args(["sprint", "normalize", &flag])
            .assert()
            .success()
            .stdout(predicate::str::contains("No sprints found. Nothing to normalize."));
        let output = common::cargo_bin_in(&fixtures).args(["sprint", "normalize", &flag, "--format", "json"]).assert().success().get_output().stdout.clone();
        let payload: Value = serde_json::from_slice(&output).expect("json");
        assert_eq!(payload, serde_json::json!({"status": "ok", "mode": mode, "processed": 0, "updated": 0}));
    }
    assert!(!fixtures.tasks_root.join("@sprints").exists());
}
