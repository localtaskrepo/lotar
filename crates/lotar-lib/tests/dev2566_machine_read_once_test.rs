//! DEV-2566: a hub's `GET /api/jobs` reads the queue of each served folder, and each of them counts the jobs of the
//! whole machine. That work is done once per request, not once per folder. And it builds the jobs of the page it shows,
//! not every job that ever ran.

use crate::common;
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::services::agent_active_jobs::{self, ActiveJob, MACHINE_LISTS, OWNER_LOOKS};
use lotar::services::agent_job_service::SAVED_JOB_BUILDS;
use lotar::services::agent_log_service::{AgentLogService, JobLogHeader, effective_logs_dir};
use lotar::services::agent_queue_service::AgentQueueService;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

fn record(tasks_dir: &Path, id: &str, ticket: &str, owner: u32) {
    let job: ActiveJob = serde_json::from_value(json!({
        "job_id": id, "ticket_id": ticket, "runner": "command", "agent": "fix", "owner_pid": owner,
        "child_pid": owner, "started_at": "2026-12-10T11:00:00Z", "session_id": null,
    }))
    .unwrap();
    agent_active_jobs::register(tasks_dir, &job);
}

/// What the queue of each folder says, read as the hub's route reads them.
fn overviews(folders: &[PathBuf]) -> Vec<Value> {
    let one = |folder: &PathBuf| {
        let overview = AgentQueueService::external_overview(folder).unwrap();
        json!([overview.stats, overview.to_api()])
    };
    folders.iter().map(one).collect()
}

#[test]
fn the_folders_of_one_request_share_one_look_at_the_machines_jobs() {
    let fixtures = common::TestFixtures::new();
    let root = fixtures.get_temp_path().canonicalize().unwrap();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &root.join("queue").to_string_lossy());
    let mut ended = std::process::Command::new("true").spawn().unwrap();
    let gone = ended.id();
    ended.wait().unwrap();
    let folders: Vec<PathBuf> = (0..4).map(|index| root.join(format!("repo-{index}/.tasks"))).collect();
    for folder in &folders {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("config.yml"), "default:\n  project: TEST\n").unwrap();
        for number in 1..4 {
            let request = serde_json::from_value(json!({"ticket_id": format!("TEST-{number}"), "prompt": "Go", "runner": "command"})).unwrap();
            AgentQueueService::enqueue(folder, request).unwrap();
        }
    }
    for (index, folder) in folders.iter().enumerate() {
        for number in 0..5 {
            record(folder, &format!("job-{index}-{number}"), &format!("TEST-{}", 10 + number), std::process::id());
        }
        record(folder, &format!("job-{index}-gone"), "TEST-20", gone);
    }

    let apart = overviews(&folders);
    let before = (OWNER_LOOKS.load(Ordering::Relaxed), MACHINE_LISTS.load(Ordering::Relaxed));
    let request = agent_active_jobs::read_once();
    let together = overviews(&folders);
    drop(request);
    let (looks, lists) = (OWNER_LOOKS.load(Ordering::Relaxed) - before.0, MACHINE_LISTS.load(Ordering::Relaxed) - before.1);

    assert_eq!(together, apart, "the same queues either way");
    assert!(together.iter().all(|queue| queue[0]["running"] == 5 && queue[0]["queued"] == 3), "{together:?}");
    // One for each of the two processes that own the 24 records.
    assert!(looks <= 2, "{looks} looks at the owners of the jobs");
    assert!(lists <= 1, "the machine's jobs were put together {lists} times");

    // The next request sees what changed since.
    agent_active_jobs::unregister(&folders[0], "job-0-0");
    record(&folders[1], "job-1-new", "TEST-30", std::process::id());
    let _request = agent_active_jobs::read_once();
    let running: Vec<Value> = overviews(&folders).iter().map(|queue| queue[0]["running"].clone()).collect();
    assert_eq!(running, [4, 6, 5, 5]);
}

#[test]
fn a_page_builds_only_the_jobs_it_shows() {
    let fixtures = common::TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let tasks_dir = fixtures.tasks_root.canonicalize().unwrap();
    std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &root.join("queue").to_string_lossy());
    let logs_dir = effective_logs_dir(&tasks_dir, None);
    // Job 8 ended without a word in its log, job 9 runs in a live process, the others ended.
    for number in 0..10 {
        let (id, at) = (format!("job-{number}"), format!("2026-12-10T10:0{number}:00Z"));
        let header: JobLogHeader = serde_json::from_value(json!({
            "job_id": id, "ticket_id": format!("TEST-{number}"), "runner": "command", "created_at": at,
            "agent_profile": if number % 2 == 0 { "fix" } else { "review" }, "model": "m1",
        }))
        .unwrap();
        AgentLogService::init_log(&root, logs_dir.as_deref(), header).unwrap();
        if number < 8 {
            AgentLogService::write_status(&root, logs_dir.as_deref(), &id, "completed", &at, Some(0), Some(format!("Did {number}"))).unwrap();
        }
    }
    record(&tasks_dir, "job-9", "TEST-9", std::process::id());

    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let list = |query: &[(&str, &str)]| {
        let query = query.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect();
        let before = SAVED_JOB_BUILDS.load(Ordering::Relaxed);
        let resp = api.handle_request(&HttpRequest {
            method: "GET".into(),
            path: "/api/jobs".into(),
            query,
            headers: std::collections::HashMap::new(),
            body: Vec::new(),
        });
        let body: Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(resp.status, 200, "{body}");
        (body["data"].clone(), SAVED_JOB_BUILDS.load(Ordering::Relaxed) - before)
    };
    let (all, _) = list(&[]);
    let (page, built) = list(&[("limit", "3")]);

    assert_eq!(page["jobs"].as_array().unwrap()[..], all["jobs"].as_array().unwrap()[..3], "the page's jobs are whole");
    let shown: Vec<&Value> = page["jobs"].as_array().unwrap().iter().map(|job| &job["status"]).collect();
    assert_eq!(shown, ["running", "failed", "completed"], "{page}");
    assert_eq!(page["jobs"][2]["summary"], "Did 7", "{page}");
    assert_eq!(page["status_counts"], json!({"completed": 8, "failed": 1, "running": 1}), "{page}");
    assert_eq!(
        [&page["agents"], &page["projects"], &page["providers"], &page["models"]],
        [&json!(["fix", "review"]), &json!(["TEST"]), &json!(["command"]), &json!(["m1"])]
    );
    assert!(built <= 3, "{built} jobs were built for a page of 3");

    // A new log and a deleted one show in the next request.
    let dir = AgentLogService::list_logs(&root, logs_dir.as_deref().unwrap()).unwrap();
    assert_eq!(dir.len(), 10);
    std::fs::remove_file(log_of(&root, "job-7")).unwrap();
    AgentLogService::write_status(&root, logs_dir.as_deref(), "job-8", "cancelled", "2026-12-10T10:08:30Z", None, None).unwrap();
    let (page, _) = list(&[("limit", "3")]);
    let shown: Vec<[&Value; 2]> = page["jobs"].as_array().unwrap().iter().map(|job| [&job["id"], &job["status"]]).collect();
    assert_eq!(shown, [["job-9", "running"], ["job-8", "cancelled"], ["job-6", "completed"]], "{page}");
    assert_eq!(page["status_counts"], json!({"completed": 7, "cancelled": 1, "running": 1}), "{page}");
}

/// The job's log file under `root`, whatever the log folder is called.
fn log_of(root: &Path, id: &str) -> PathBuf {
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(dir).unwrap().flatten().map(|entry| entry.path()) {
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "jsonl") && path.file_stem().is_some_and(|stem| stem == id) {
                return path;
            }
        }
    }
    panic!("no log of {id}");
}
