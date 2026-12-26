use lotar::api_types::{TaskCreate, TaskUpdate};
use lotar::services::sprint_service::SprintService;
use lotar::services::task_service::TaskService;
use lotar::storage::manager::Storage;
use lotar::storage::sprint::{Sprint, SprintActual, SprintCapacity, SprintPlan};
use lotar::utils::paths;
use predicates::prelude::*;
use serde_json::{Value, json};
use std::path::Path;

use crate::common;
use crate::common::env_mutex::EnvVarGuard;

#[test]
fn sprint_summary_surfaces_blocked_tasks_and_capacity() {
    let fixtures = common::TestFixtures::new();

    let config_path = paths::global_config_path(&fixtures.tasks_root);
    std::fs::write(
        &config_path,
        r#"
default.project: TEST
issue.states: [Todo, InProgress, Blocked, Done]
issue.blocked_states: [Blocked]
issue.types: [Feature, Bug]
issue.priorities: [Low, Medium, High]
"#,
    )
    .expect("write config");

    let mut storage = Storage::new(&fixtures.tasks_root.clone());

    let sprint = Sprint {
        plan: Some(SprintPlan {
            label: Some("Sprint A".to_string()),
            goal: Some("Deliver feature".to_string()),
            length: Some("1w".to_string()),
            capacity: Some(SprintCapacity { points: Some(20), hours: Some(40) }),
            ..SprintPlan::default()
        }),
        ..Sprint::default()
    };

    let created = SprintService::create(&mut storage, sprint, None).expect("create sprint");
    let sprint_id = created.record.id;
    let sprint_id_arg = sprint_id.to_string();

    let mut sprint_doc = created.record.sprint;
    sprint_doc.actual = Some(SprintActual { started_at: Some("2025-10-01T09:00:00Z".to_string()), ..SprintActual::default() });
    SprintService::update(&mut storage, sprint_id, sprint_doc).expect("set sprint actuals");

    let feature = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Complete onboarding flow".to_string(),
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
    .expect("create feature task");

    TaskService::update(
        &mut storage,
        &feature.id,
        TaskUpdate { status: Some("Done".to_string()), effort: Some("5pt".to_string()), sprints: Some(vec![sprint_id]), ..TaskUpdate::default() },
    )
    .expect("update feature task");

    let blocker = TaskService::create(
        &mut storage,
        TaskCreate {
            title: "Fix API regression".to_string(),
            project: Some("TEST".to_string()),
            status: None,
            priority: Some("High".to_string()),
            task_type: Some("Bug".to_string()),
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
    .expect("create blocked task");

    let blocker_id = blocker.id.clone();

    TaskService::update(
        &mut storage,
        &blocker.id,
        TaskUpdate {
            status: Some("Blocked".to_string()),
            assignee: Some("alice@example.com".to_string()),
            effort: Some("4h".to_string()),
            sprints: Some(vec![sprint_id]),
            ..TaskUpdate::default()
        },
    )
    .expect("update blocked task");

    let mut cmd = common::cargo_bin_in(&fixtures);
    cmd.args(["sprint", "summary", sprint_id_arg.as_str()])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!("Sprint summary for #{sprint_id} (Sprint A).")))
        .stdout(predicate::str::contains("Goal: Deliver feature"))
        .stdout(predicate::str::contains("Progress: 2 committed"))
        .stdout(predicate::str::contains("Status highlights:"))
        .stdout(predicate::str::contains(&blocker_id))
        .stdout(predicate::str::contains("Points: 5"))
        .stdout(predicate::str::contains("Hours: 4"))
        .stderr(predicate::str::contains("blocked task(s) require attention"))
        .stderr(predicate::str::contains("Overdue by"));

    let mut json_cmd = common::cargo_bin_in(&fixtures);
    let output = json_cmd.args(["--format", "json", "sprint", "summary", sprint_id_arg.as_str()]).assert().success().get_output().stdout.clone();

    let payload: Value = serde_json::from_slice(&output).expect("parse summary json");

    assert_eq!(payload["status"], "ok");
    assert_eq!(payload["metrics"]["blocked"].as_u64(), Some(1));
    let blocked = payload["blocked_tasks"].as_array().expect("blocked array");
    assert_eq!(blocked.len(), 1);
    assert_eq!(blocked[0]["id"].as_str(), Some(blocker_id.as_str()));
}

/// A workspace whose sprint 1 holds `tickets` (ID, status); `configs` are
/// written as the config of `""` (global) or a project.
fn sprint_workspace(configs: &[(&str, &str)], tickets: &[(&str, &str)]) -> common::TestFixtures {
    let fixtures = common::TestFixtures::new();
    let root = &fixtures.tasks_root;
    for (project, yaml) in configs {
        std::fs::create_dir_all(root.join(project)).unwrap();
        std::fs::write(root.join(project).join("config.yml"), yaml).unwrap();
    }
    let mut entries = String::new();
    for (id, status) in tickets {
        let (project, number) = id.split_once('-').unwrap();
        std::fs::create_dir_all(root.join(project)).unwrap();
        std::fs::write(
            root.join(project).join(format!("{number}.yml")),
            format!("title: {id}\nstatus: {status}\npriority: Medium\ntype: Feature\ncreated: 2026-05-01T00:00:00Z\nmodified: 2026-05-02T00:00:00Z\n"),
        )
        .unwrap();
        entries.push_str(&format!("  - id: {id}\n"));
    }
    std::fs::create_dir_all(root.join("@sprints")).unwrap();
    std::fs::write(root.join("@sprints/1.yml"), format!("plan:\n  label: Mixed\ntasks:\n{entries}")).unwrap();
    fixtures
}

fn cli_summary(fixtures: &common::TestFixtures) -> Value {
    let output = common::cargo_bin_in(fixtures).args(["--format", "json", "sprint", "summary", "1"]).assert().success().get_output().stdout.clone();
    serde_json::from_slice(&output).unwrap()
}

fn rest_summary(tasks_root: &Path) -> Value {
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_root.to_string_lossy().as_ref());
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&lotar::api_server::HttpRequest {
        method: "GET".into(),
        path: "/api/sprints/summary".into(),
        query: [("sprint".to_string(), "1".to_string())].into(),
        headers: Default::default(),
        body: Vec::new(),
    });
    assert_eq!(response.status, 200);
    serde_json::from_slice::<Value>(&response.body).unwrap()["data"].clone()
}

fn mcp_summary(tasks_root: &Path) -> Value {
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_root.to_string_lossy().as_ref());
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "sprint_summary", "arguments": {"sprint": 1}}}).to_string();
    let response: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap();
    serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{response}"))).unwrap()
}

fn assert_blocked(summary: &Value, expected: &[&str]) {
    let ids: Vec<&str> = summary["blocked_tasks"].as_array().into_iter().flatten().map(|task| task["id"].as_str().unwrap()).collect();
    assert_eq!(ids, expected, "{summary}");
    assert_eq!(summary["metrics"]["blocked"].as_u64().unwrap_or(0), expected.len() as u64);
}

/// DEV-1863: `issue.blocked_states` decides, not the status name.
#[test]
fn sprint_summary_reads_blocked_states_over_cli_rest_and_mcp() {
    let fixtures = sprint_workspace(
        &[("", "issue:\n  states: [Todo, InProgress, Unblocked, OnHold, Done]\n  blocked_states: [OnHold]\n")],
        &[("ABC-1", "Unblocked"), ("ABC-2", "OnHold")],
    );

    common::cargo_bin_in(&fixtures)
        .args(["sprint", "summary", "1"])
        .assert()
        .success()
        .stderr(predicate::str::contains("1 blocked task(s) require attention"))
        .stdout(predicate::str::contains("ABC-2: ABC-2 [OnHold]"))
        .stdout(predicate::str::contains("[Unblocked]").not());

    assert_blocked(&cli_summary(&fixtures), &["ABC-2"]);
    assert_blocked(&rest_summary(&fixtures.tasks_root), &["ABC-2"]);
    assert_blocked(&mcp_summary(&fixtures.tasks_root), &["ABC-2"]);
}

/// DEV-1863: unset or `[]` means none, also with a branch alias that says so.
#[test]
fn sprint_summary_without_blocked_states_has_no_blocked_tasks() {
    for key in ["", "  blocked_states: []\n"] {
        let config = format!("issue:\n  states: [Todo, Blocked, OnHold, Done]\n{key}branch:\n  status_aliases:\n    blocked: OnHold\n");
        let fixtures = sprint_workspace(&[("", &config)], &[("ABC-1", "Blocked"), ("ABC-2", "OnHold")]);
        assert_blocked(&cli_summary(&fixtures), &[]);
    }
}

/// DEV-1863: each ticket follows its own project's list; a done one is never
/// blocked.
#[test]
fn sprint_summary_judges_blocked_by_each_tickets_project() {
    let fixtures = sprint_workspace(
        &[
            ("", "issue:\n  states: [Todo, OnHold, Parked, Done]\n  blocked_states: [OnHold]\n"),
            ("BETA", "project:\n  name: Beta\nissue:\n  blocked_states: [Parked]\n"),
            ("GAMMA", "project:\n  name: Gamma\nissue:\n  done_states: [OnHold, Done]\n"),
        ],
        &[("ALPHA-1", "OnHold"), ("ALPHA-2", "Parked"), ("BETA-1", "OnHold"), ("BETA-2", "Parked"), ("GAMMA-1", "OnHold")],
    );
    assert_blocked(&cli_summary(&fixtures), &["ALPHA-1", "BETA-2"]);
}
