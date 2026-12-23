//! DEV-1611: `GET /api/jobs?active=true` reads only the running jobs' logs, and the queue overview lists each
//! folder of the machine's job records once, however many jobs wait.

use crate::common;
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::services::agent_active_jobs::{self, ActiveJob, FOLDER_READS};
use lotar::services::agent_log_service::{AgentLogService, JobLogHeader, SUMMARY_READS, effective_logs_dir};
use lotar::services::agent_queue_service::AgentQueueService;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

fn jobs(api: &ApiServer, query: &[(&str, &str)]) -> Value {
    let query = query.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect();
    let resp = api.handle_request(&HttpRequest { method: "GET".into(), path: "/api/jobs".into(), query, headers: HashMap::new(), body: Vec::new() });
    let body: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(resp.status, 200, "{body}");
    body["data"].clone()
}

fn count<T>(counter: &AtomicUsize, act: impl FnOnce() -> T) -> (T, usize) {
    let before = counter.load(Ordering::Relaxed);
    let result = act();
    (result, counter.load(Ordering::Relaxed) - before)
}

/// A job this live process runs, as its record in the queue folder names it.
fn record(tasks_dir: &Path, id: &str, ticket: &str) {
    let job: ActiveJob = serde_json::from_value(json!({
        "job_id": id, "ticket_id": ticket, "runner": "command", "agent": "fix", "owner_pid": std::process::id(),
        "child_pid": std::process::id(), "started_at": "2026-12-10T11:00:00Z", "session_id": null,
    }))
    .unwrap();
    agent_active_jobs::register(tasks_dir, &job);
}

#[test]
fn active_jobs_leave_ended_logs_unread() {
    let fixtures = common::TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let tasks_dir = fixtures.tasks_root.canonicalize().unwrap();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &root.join("queue").to_string_lossy());

    let logs_dir = effective_logs_dir(&tasks_dir, None);
    let log = |id: &str, agent: &str, ended: bool| {
        let at = "2026-12-10T10:00:00Z".to_string();
        let header = JobLogHeader {
            job_id: id.into(),
            ticket_id: "TEST-1".into(),
            runner: "command".into(),
            created_at: at.clone(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: Some(agent.into()),
            host: None,
        };
        AgentLogService::init_log(&root, logs_dir.as_deref(), header).unwrap();
        if ended {
            AgentLogService::write_status(&root, logs_dir.as_deref(), id, "completed", &at, Some(0), None).unwrap();
        }
    };
    for index in 0..5 {
        log(&format!("job-ended-{index}"), "review", true);
    }
    // Unfinished, and no process holds it: it ended with its process.
    log("job-lost", "review", false);
    log("job-live", "fix", false);
    record(&tasks_dir, "job-live", "TEST-1");
    // A job that ended while its record still stands is not running.
    log("job-ending", "fix", true);
    record(&tasks_dir, "job-ending", "TEST-1");

    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);

    let (active, read) = count(&SUMMARY_READS, || jobs(&api, &[("active", "true"), ("limit", "50")]));
    let ids: Vec<&str> = active["jobs"].as_array().unwrap().iter().map(|job| job["id"].as_str().unwrap()).collect();
    assert_eq!((ids, read), (vec!["job-live"], 2), "{active}");
    assert_eq!((&active["status_counts"], &active["agents"]), (&json!({"running": 1}), &json!(["fix"])), "counts and names cover the active jobs");

    let all = jobs(&api, &[("limit", "50")]);
    assert_eq!(all["status_counts"], json!({"completed": 6, "failed": 1, "running": 1}), "{all}");
    let listed = all["jobs"].as_array().unwrap().iter().find(|job| job["id"] == "job-live").unwrap();
    assert_eq!(&active["jobs"][0], listed, "the same job either way");
}

#[test]
fn the_queue_overview_lists_each_record_folder_once() {
    let fixtures = common::TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let tasks_dir = fixtures.tasks_root.canonicalize().unwrap();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &root.join("queue").to_string_lossy());
    record(&tasks_dir, "job-live", "TEST-1");
    for index in 0..4 {
        let other = root.join(format!("other-{index}/.tasks"));
        std::fs::create_dir_all(&other).unwrap();
        record(&other, &format!("job-{index}"), "OTHER-1");
    }

    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    for number in 2..5 {
        let request = serde_json::from_value(json!({"ticket_id": format!("TEST-{number}"), "prompt": "Go", "runner": "command"})).unwrap();
        AgentQueueService::enqueue(&tasks_dir, request).unwrap();
    }
    let (response, read) = count(&FOLDER_READS, || jobs(&api, &[("limit", "0")]));
    assert_eq!(response["queue_stats"]["queued"], 3, "{response}");
    // The five folders with records, and at most once more outside the overview.
    assert!((1..=6).contains(&read), "{read} folder reads");
}
