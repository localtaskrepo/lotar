//! DEV-771: `GET /api/jobs` (the Agents page) counts and lists the queue of
//! every process for the tasks directory, as `lotar agent queue` does: the
//! tickets another process queued and the jobs another process runs.

use crate::common;
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::services::agent_active_jobs::{self, ActiveJob};
use lotar::services::{agent_queue_service::AgentQueueService, memory_gate};
use serde_json::Value;
use std::collections::HashMap;

fn jobs(api: &ApiServer) -> Value {
    let resp =
        api.handle_request(&HttpRequest { method: "GET".into(), path: "/api/jobs".into(), query: HashMap::new(), headers: HashMap::new(), body: Vec::new() });
    assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
    serde_json::from_slice::<Value>(&resp.body).unwrap()["data"].clone()
}

#[test]
fn the_jobs_route_shows_an_open_memory_hold_alongside_provider_holds() {
    let fixtures = common::TestFixtures::new();
    let tasks_dir = fixtures.tasks_root.canonicalize().unwrap();
    let queue_dir = fixtures.get_temp_path().join("queue");
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &queue_dir.to_string_lossy());
    let config = tasks_dir.join("config.yml");
    std::fs::write(&config, "default:\n  project: TEST\nagent:\n  memory_gate:\n    enabled: true\n").unwrap();
    let _memory = EnvVarGuard::set("LOTAR_MEMORY_READING", "pressure=warn");

    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    assert!(jobs(&api)["queue"].get("memory_hold").is_none(), "no hold has been recorded");

    AgentQueueService::hold_provider(&tasks_dir, "claude", "2099-01-01T00:00:00Z").unwrap();
    let hold = memory_gate::check(&tasks_dir).expect("the reading holds the gate");
    assert_eq!(memory_gate::status(&tasks_dir).hold.as_ref(), Some(&hold));
    let data = jobs(&api);
    let queue = &data["queue"];
    assert_eq!(queue["worker_state"], "idle", "{queue}");
    assert_eq!(queue["pending"], serde_json::json!([]), "{queue}");
    assert_eq!(queue["memory_hold"], hold.to_json(), "{queue}");
    assert_eq!(queue["memory_hold"]["reason"], "macOS reports memory pressure warn", "{queue}");
    let since = queue["memory_hold"]["since"].as_str().unwrap().parse::<jiff::Timestamp>().unwrap();
    assert_eq!(since.as_second(), hold.since.as_second());
    assert_eq!(queue["provider_holds"][0]["provider"], "claude", "{queue}");

    std::fs::write(&config, "default:\n  project: TEST\nagent:\n  memory_gate:\n    enabled: false\n").unwrap();
    let data = jobs(&api);
    assert!(data["queue"].get("memory_hold").is_none(), "{data}");
    assert_eq!(data["queue"]["provider_holds"], queue["provider_holds"], "{data}");
}

#[test]
fn the_jobs_route_shows_what_another_process_queued_and_runs() {
    let fixtures = common::TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let queue_dir = root.join("queue");
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\nagents:\n  quick:\n    runner: command\n    command: 'true'\n").unwrap();
    let cmd = || {
        let mut cmd = common::cargo_bin_silent();
        cmd.current_dir(&root).env("LOTAR_AGENT_QUEUE_DIR", &queue_dir).env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        cmd
    };
    for title in ["first", "second", "third"] {
        assert!(cmd().args(["add", title]).output().unwrap().status.success());
    }
    // Another process queues two tickets; no worker starts them.
    for ticket in ["TEST-1", "TEST-2"] {
        let run = cmd().args(["agent", "run", ticket, "go", "--agent", "quick"]).output().unwrap();
        assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    }

    // The CLI found the tasks directory from its working directory, symlinks resolved.
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &fixtures.tasks_root.canonicalize().unwrap().to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &queue_dir.to_string_lossy());
    // And a live process (pid 1) runs a job on the third ticket.
    let elsewhere = ActiveJob {
        job_id: "job-elsewhere".into(),
        ticket_id: "TEST-3".into(),
        runner: "command".into(),
        agent: Some("quick".into()),
        owner_pid: 1,
        owner_started: None,
        child_pid: 1,
        started_at: "2026-11-21T00:00:00Z".into(),
        session_id: None,
        merge: false,
        assignee_at_start: None,
        in_setup: false,
        request: None,
        unrouted_request: None,
        fallback_not_before: None,
        fallback_limited: Vec::new(),
        host: Default::default(),
        provider: None,
        starting_since: None,
        child_started: None,
        check: None,
    };
    agent_active_jobs::register(&fixtures.tasks_root, &elsewhere);

    let cli = cmd().args(["--format", "json", "agent", "queue"]).output().unwrap();
    let cli: Value = serde_json::from_slice(&cli.stdout).unwrap();

    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let data = jobs(&api);
    agent_active_jobs::unregister(&fixtures.tasks_root, &elsewhere.job_id);

    assert_eq!(data["queue_stats"]["running"], 1, "{data}");
    assert_eq!(data["queue_stats"]["queued"], 2, "{data}");
    assert_eq!(data["queue_stats"]["running"], cli["running_jobs"], "{cli}");
    assert_eq!(data["queue_stats"]["queued"], cli["queued_jobs"], "{cli}");

    let queue = &data["queue"];
    assert_eq!(queue["worker_state"], "stopped", "{queue}");
    let pending = queue["pending"].as_array().unwrap();
    let tickets: Vec<_> = pending.iter().map(|entry| entry["ticket_id"].as_str().unwrap()).collect();
    assert_eq!(tickets, ["TEST-1", "TEST-2"], "queue order: {queue}");
    for entry in pending {
        assert_eq!(entry["agent"], "quick", "{entry}");
        assert!(entry["queued_at"].as_str().is_some_and(|at| !at.is_empty()), "{entry}");
        assert!(entry["waits_for"].as_str().is_some_and(|why| why.contains("lotar agent queue resume")), "{entry}");
    }
    assert_eq!(queue["pending"], cli["pending"], "the CLI lists the same entries");
    assert_eq!(queue["waiting_for_prerequisites"], serde_json::json!([]), "{queue}");
}

#[test]
fn jobs_api_exposes_orphans_and_stalls() {
    let fixtures = common::TestFixtures::new();
    let tasks = &fixtures.tasks_root;
    let queue = fixtures.get_temp_path().join("queue");
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &queue.to_string_lossy());
    let logs = tasks.join("@agent-logs");
    std::fs::create_dir_all(&logs).expect("log directory");
    let start = "2026-11-21T00:00:00Z";
    let activity = "2026-11-21T00:01:00Z";
    let stall = "2026-11-21T00:02:00Z";
    let ended = "2026-11-21T00:03:00Z";
    let record = |id: &str, owner_pid| {
        agent_active_jobs::register(
            tasks,
            &ActiveJob {
                job_id: id.into(),
                ticket_id: "TEST-1".into(),
                runner: "command".into(),
                agent: None,
                owner_pid,
                owner_started: None,
                child_pid: 0,
                started_at: start.into(),
                session_id: None,
                merge: false,
                assignee_at_start: None,
                in_setup: false,
                request: None,
                unrouted_request: None,
                fallback_not_before: None,
                fallback_limited: Vec::new(),
                host: None,
                provider: None,
                starting_since: None,
                child_started: None,
                check: None,
            },
        );
    };
    for (id, owner, stalled, status) in [
        ("job-live", std::process::id(), false, None),
        ("job-orphan", 0, true, None),
        ("job-finished", 0, false, Some("completed")),
        ("job-stall", 0, true, Some("failed")),
    ] {
        record(id, owner);
        let mut log = format!(
            "{{\"type\":\"header\",\"job_id\":\"{id}\",\"ticket_id\":\"TEST-1\",\"runner\":\"command\",\"created_at\":\"{start}\"}}\n\
             {{\"type\":\"event\",\"kind\":\"agent_job_started\",\"at\":\"{start}\"}}\n\
             {{\"type\":\"event\",\"kind\":\"agent_job_progress\",\"at\":\"{activity}\"}}\n"
        );
        if stalled {
            log.push_str(&format!("{{\"type\":\"event\",\"kind\":\"agent_job_stalled\",\"at\":\"{stall}\"}}\n"));
        }
        if status == Some("failed") {
            // A failure with a message after the stall: the list keeps the stall mark, as the detail does (DEV-962).
            log.push_str(&format!("{{\"type\":\"event\",\"kind\":\"agent_job_failed\",\"at\":\"{ended}\",\"message\":\"Stopped\"}}\n"));
        }
        if let Some(status) = status {
            log.push_str(&format!("{{\"type\":\"status\",\"status\":\"{status}\",\"at\":\"{ended}\"}}\n"));
        }
        std::fs::write(logs.join(format!("{id}.jsonl")), log).expect("job log");
    }
    record("job-without-log", 0);

    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let get = |path: &str, id: Option<&str>| {
        let query = id.map(|id| HashMap::from([("id".into(), id.into())])).unwrap_or_default();
        let response = api.handle_request(&HttpRequest { method: "GET".into(), path: path.into(), query, headers: HashMap::new(), body: Vec::new() });
        assert_eq!(response.status, 200, "{path} {id:?}");
        serde_json::from_slice::<Value>(&response.body).expect("jobs response")["data"].clone()
    };
    let list = get("/api/jobs", None);
    let job = |id: &str| list["jobs"].as_array().expect("job list").iter().find(|job| job["id"] == id).expect(id);
    assert_eq!(job("job-orphan")["orphaned_since"], stall);
    assert_eq!(job("job-without-log")["orphaned_since"], start);
    assert_eq!(job("job-stall")["stalled_since"], stall);
    for id in ["job-live", "job-finished", "job-stall"] {
        assert!(job(id).get("orphaned_since").is_none(), "{id}");
    }
    for id in ["job-live", "job-finished", "job-orphan"] {
        assert!(job(id).get("stalled_since").is_none(), "{id}");
    }
    for path in ["/api/jobs/get", "/api/jobs/logs"] {
        for id in ["job-orphan", "job-without-log", "job-stall"] {
            assert_eq!(&get(path, Some(id))["job"], job(id));
        }
    }

    record("job-orphan", std::process::id());
    assert!(get("/api/jobs/get", Some("job-orphan"))["job"].get("orphaned_since").is_none());
}
