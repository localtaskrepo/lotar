//! DEV-1457: `lotar agent plan` shows the budget planner's plan of a provider
//! from its usage readings and the eligible tickets, and `--start` starts the
//! first by its start tag; without a planner it says how to set one up.

use crate::common;
use common::TestFixtures;
use common::cli::{Run, queue_lotar};
use std::path::Path;
use std::process::Command;

const PLANNER: &str =
    "default:\n  project: TEST\nagent:\n  planner:\n    claude:\n      eligible: \"tag:ready\"\n      start:\n        tag: go\n      first: [\"tag:urgent\"]\n";

fn lotar(root: &Path) -> Command {
    let mut cmd = queue_lotar(root, root.join("queue"));
    cmd.env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    cmd
}

fn plan(root: &Path, start: bool) -> serde_json::Value {
    let mut cmd = lotar(root);
    cmd.args(["--format", "json", "agent", "plan"]);
    if start {
        cmd.arg("--start");
    }
    serde_json::from_str(&cmd.stdout_ok(&[])).unwrap()
}

fn tags(root: &Path, id: &str) -> Vec<String> {
    let task: serde_json::Value = serde_json::from_str(&lotar(root).stdout_ok(&["--format", "json", "task", "show", id])).unwrap();
    let task = task.get("task").unwrap_or(&task);
    task["tags"].as_array().map(|tags| tags.iter().filter_map(|tag| tag.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

#[test]
fn without_a_planner_agent_plan_says_how_to_set_one_up() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    let text = lotar(root).stdout_ok(&["agent", "plan"]);
    assert!(text.contains("No budget planner is set up"), "{text}");
    assert_eq!(plan(root, false)["configured"], false);
}

#[test]
fn agent_plan_shows_the_waiting_tickets_and_start_tags_the_first() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    std::fs::write(fixtures.tasks_root.join("config.yml"), PLANNER).unwrap();
    let queue = root.join("queue");
    std::fs::create_dir_all(&queue).unwrap();
    let now = jiff::Timestamp::now();
    let reset = now.checked_add(jiff::SignedDuration::from_hours(72)).unwrap();
    std::fs::write(
        queue.join("usage.json"),
        format!(r#"{{"readings":[{{"provider":"claude","account":null,"window":"seven_day","status":"allowed","used_percent":40.0,"resets_at":"{reset}","read_at":"{now}","job_id":null}}]}}"#),
    )
    .unwrap();
    lotar(root).stdout_ok(&["add", "Ready later", "--tag", "ready"]);
    lotar(root).stdout_ok(&["add", "Not eligible"]);
    lotar(root).stdout_ok(&["add", "Ready first", "--tag", "ready", "--tag", "urgent"]);

    let before = plan(root, false);
    let claude = &before["providers"][0];
    assert_eq!(claude["provider"], "claude", "{before}");
    assert_eq!(claude["waiting"], 2, "{before}");
    assert_eq!(claude["next"], serde_json::json!(["TEST-3"]), "{before}");
    assert_eq!(claude["tickets"][0]["id"], "TEST-3", "{before}");
    assert!(claude["started"].as_array().is_none_or(Vec::is_empty), "a plan without --start starts nothing: {before}");
    assert!(!tags(root, "TEST-3").contains(&"go".to_string()));

    let started = plan(root, true);
    assert_eq!(started["providers"][0]["started"], serde_json::json!(["TEST-3"]), "{started}");
    assert!(tags(root, "TEST-3").contains(&"go".to_string()));
    assert!(queue.join("planner.json").exists());

    // A ticket the planner started is not started again.
    let after = plan(root, false);
    assert_eq!(after["providers"][0]["waiting"], 1, "{after}");
    assert_eq!(after["providers"][0]["tickets"][0]["id"], "TEST-1", "{after}");
}

/// DEV-1525: an eligible search that excludes a type the project doesn't
/// have plans instead of failing the provider.
#[test]
fn an_excluded_type_the_project_lacks_still_plans() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        PLANNER.replace("eligible: \"tag:ready\"", "eligible: \"tag:ready -type:research,epic\"") + "issue:\n  types: [Feature, Bug]\n",
    )
    .unwrap();
    let queue = root.join("queue");
    std::fs::create_dir_all(&queue).unwrap();
    let now = jiff::Timestamp::now();
    let reset = now.checked_add(jiff::SignedDuration::from_hours(72)).unwrap();
    std::fs::write(
        queue.join("usage.json"),
        format!(r#"{{"readings":[{{"provider":"claude","account":null,"window":"seven_day","status":"allowed","used_percent":40.0,"resets_at":"{reset}","read_at":"{now}","job_id":null}}]}}"#),
    )
    .unwrap();
    lotar(root).stdout_ok(&["add", "Ready", "--tag", "ready"]);
    let planned = plan(root, false);
    let claude = &planned["providers"][0];
    assert!(claude["why"].as_str().is_none_or(|why| !why.contains("eligible")), "{planned}");
    assert_eq!(claude["waiting"], 1, "{planned}");
}

/// A bad entry fails the command with the key named, instead of turning the
/// planner off unnoticed.
#[test]
fn a_bad_planner_entry_is_refused_with_its_key() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    for (entry, error) in [
        ("      eligible: \"tag:ready\"\n", "agent.planner.claude: start needs a tag or an assign"),
        ("      eligible: \"tag:ready\"\n      start: {tag: go}\n      reserv: 3\n", "agent.planner.claude.reserv: unknown key"),
        ("      eligible: \"tag:ready\"\n      start: {tag: go}\n      reserve: abc\n", "agent.planner.claude.reserve: wrong type"),
        ("      eligible: \"tag:ready\"\n      start: {tags: go}\n", "agent.planner.claude.start.tags: unknown key"),
    ] {
        std::fs::write(fixtures.tasks_root.join("config.yml"), format!("default:\n  project: TEST\nagent:\n  planner:\n    claude:\n{entry}")).unwrap();
        let out = lotar(root).args(["agent", "plan"]).output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && stderr.contains(error), "{entry}: {out:?}");
    }
}

/// A new usage reading re-plans only in the queue worker: the read-only
/// `lotar agent plan`, which reads Codex's session files, starts nothing.
#[test]
fn a_reading_found_by_a_read_only_plan_starts_nothing() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    std::fs::write(fixtures.tasks_root.join("config.yml"), PLANNER.replace("    claude:", "    codex:")).unwrap();
    let now = jiff::Timestamp::now();
    let reset = now.checked_add(jiff::SignedDuration::from_hours(72)).unwrap();
    let day = jiff::tz::TimeZone::UTC.to_datetime(now).date();
    let sessions = root.join("codex/sessions").join(format!("{:04}/{:02}/{:02}", day.year(), day.month(), day.day()));
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("rollout-1.jsonl"),
        format!(
            "{{\"timestamp\":\"{now}\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"rate_limits\":{{\"secondary\":{{\"used_percent\":20.0,\"window_minutes\":10080,\"resets_at\":{}}}}}}}}}\n",
            reset.as_second()
        ),
    )
    .unwrap();
    lotar(root).stdout_ok(&["add", "Ready", "--tag", "ready"]);

    let out =
        lotar(root).env("CODEX_HOME", root.join("codex")).env("LOTAR_INSTANCE_DIR", &fixtures.tasks_root).stdout_ok(&["--format", "json", "agent", "plan"]);
    let plan: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(plan["providers"][0]["used"], 20.0, "the plan read the new reading: {plan}");
    assert_eq!(plan["providers"][0]["next"], serde_json::json!(["TEST-1"]), "{plan}");
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(!tags(root, "TEST-1").contains(&"go".to_string()), "a read-only plan started TEST-1");
    assert!(!root.join("queue/planner.json").exists(), "a read-only plan saved the planner's state");
}

/// DEV-1844: a new window keeps near the last window's cost factor while few
/// tickets closed, and planning again doesn't blend from the blended factor.
#[test]
fn a_new_window_moves_the_cost_factor_in_step_with_its_closed_tickets() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    std::fs::write(fixtures.tasks_root.join("config.yml"), PLANNER).unwrap();
    let queue = root.join("queue");
    let logs = fixtures.tasks_root.join("@agent-logs");
    std::fs::create_dir_all(&queue).unwrap();
    std::fs::create_dir_all(&logs).unwrap();
    let now = jiff::Timestamp::now();
    let hours = |hours: i64| now.checked_add(jiff::SignedDuration::from_hours(hours)).unwrap().to_string();
    let (reset, last_reset, started, finished) = (hours(100), hours(-68), hours(-20), hours(-10));
    std::fs::write(
        queue.join("usage.json"),
        format!(r#"{{"readings":[{{"provider":"claude","account":null,"window":"seven_day","status":"allowed","used_percent":10.0,"resets_at":"{reset}","read_at":"{now}","job_id":null}}]}}"#),
    )
    .unwrap();
    let mut starts = Vec::new();
    let mut records = String::new();
    for n in 1..=5 {
        let id = format!("TEST-{n}");
        lotar(root).stdout_ok(&["add", &format!("Closed {n}"), "--effort", "1pt"]);
        lotar(root).stdout_ok(&["status", &id, "Done"]);
        let record = serde_json::json!({
            "job_id": format!("job-{n}"), "ticket_id": id, "round_kind": "fix", "runner": "claude", "provider": "claude",
            "started_at": started, "finished_at": finished, "outcome": "completed", "list_price_cost_usd": 2.0
        });
        records += &format!("{record}\n");
        starts.push(serde_json::json!({"id": id, "at": started}));
    }
    std::fs::write(logs.join("usage-history.jsonl"), records).unwrap();
    let state = serde_json::json!({"providers": {"claude": {
        "started": starts,
        "calibration": {"reset": last_reset, "per_percent": 3.0, "factor": 1.2}
    }}});
    std::fs::write(queue.join("planner.json"), state.to_string()).unwrap();

    // 5 of 100 closed tickets at $2 a point: 1.2 * 0.95 + 2 * 0.05.
    for run in 1..=3 {
        let planned = plan(root, true);
        let claude = &planned["providers"][0];
        let factor = claude["cost_factor"].as_f64().unwrap();
        assert!((factor - 1.24).abs() < 1e-9, "plan {run}: {planned}");
        assert_eq!(claude["cost_factor_from"], "blend", "{planned}");
    }
}
