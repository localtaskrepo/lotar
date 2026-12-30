//! DEV-2415: `agent cancel` and `agent logs` fail for a job that doesn't
//! exist, and a cancel of an ended job says how it ended, also over MCP and
//! REST.
#![cfg(unix)]

use crate::common::env_mutex::EnvVarGuard;
use crate::dev1171_relationships_agent_through_instance_test::{Workspace, lotar, serve, workspace};
use lotar::api_types::AgentJobCreateRequest;
use lotar::services::agent_active_jobs;
use lotar::services::agent_job_service::AgentJobService;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

const ENDS: [&str; 3] = ["completed", "failed", "cancelled"];

/// Exit code, stdout and stderr of `lotar <args>`.
fn run(ws: &Workspace, args: &[&str]) -> (Option<i32>, String, String) {
    let out = lotar(ws).args(args).output().unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

fn run_json(ws: &Workspace, args: &[&str]) -> Value {
    let (code, stdout, stderr) = run(ws, &[&["--format", "json"], args].concat());
    assert_eq!(code, Some(0), "{args:?}: {stdout}{stderr}");
    serde_json::from_str(&stdout).unwrap_or_else(|err| panic!("{args:?}: {err}: {stdout}"))
}

/// `agent <args>` fails as for a job nobody knows, in text and JSON.
fn assert_unknown(ws: &Workspace, args: &[&str]) {
    for format in ["text", "json"] {
        let (code, stdout, stderr) = run(ws, &[&["--format", format, "agent"], args].concat());
        assert_eq!(code, Some(1), "{format} {args:?}: {stdout}{stderr}");
        assert!(format!("{stdout}{stderr}").contains("Job 'nope' not found"), "{format} {args:?}: {stdout}{stderr}");
    }
}

/// The log of an ended job `job-<status>`, without events.
fn ended_log(ws: &Workspace, status: &str) -> PathBuf {
    let logs = ws.fixtures.tasks_root.join("@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    let path = logs.join(format!("job-{status}.jsonl"));
    let header = json!({"type": "header", "job_id": format!("job-{status}"), "ticket_id": "TEST-1", "runner": "command", "created_at": "2026-12-02T10:00:00Z"});
    let end = json!({"type": "status", "status": status, "at": "2026-12-02T10:01:00Z"});
    std::fs::write(&path, format!("{header}\n{end}\n")).unwrap();
    path
}

/// Agents `quick` and `slow`, with `agent` settings.
fn configure(ws: &Workspace, agent: &str) {
    let config = format!(
        "default:\n  project: TEST\nagent:\n  worktree:\n    enabled: false\n{agent}agents:\n  quick:\n    runner: command\n    command: echo\n  slow:\n    runner: command\n    command: sleep\n    args: ['60']\n"
    );
    std::fs::write(ws.fixtures.tasks_root.join("config.yml"), config).unwrap();
}

/// This process works on the workspace and its queue.
fn in_process(ws: &Workspace) -> [EnvVarGuard; 2] {
    [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.fixtures.tasks_root.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", ws.root.join("queue").to_string_lossy().as_ref()),
    ]
}

fn rest_cancel(id: &str) -> (u16, Value) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".into(),
        path: "/api/jobs/cancel".into(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(&json!({"id": id})).unwrap(),
    });
    (response.status, serde_json::from_slice(&response.body).unwrap())
}

fn assert_rest_refuses(id: &str, status: &str) {
    let (code, answer) = rest_cancel(id);
    let error = &answer["error"];
    assert_eq!((code, error["code"].as_str()), (404, Some("NOT_FOUND")), "{answer}");
    assert_eq!(error["message"], format!("Job '{id}' already ended: {status}"));
    assert_eq!(error["details"], json!({"reason": "job_ended", "id": id, "status": status}));
}

fn assert_cancel_and_logs(ws: &Workspace) {
    assert_unknown(ws, &["cancel", "nope"]);
    assert_unknown(ws, &["logs", "nope"]);
    for status in ENDS {
        let log = ended_log(ws, status);
        let before = std::fs::read(&log).unwrap();
        let id = format!("job-{status}");
        let (code, stdout, stderr) = run(ws, &["agent", "cancel", &id]);
        assert_eq!(code, Some(0), "{stdout}{stderr}");
        assert!(stdout.contains(&format!("Job '{id}' already ended: {status}")), "{stdout}{stderr}");
        let answer = run_json(ws, &["agent", "cancel", &id]);
        assert_eq!((&answer["job"]["id"], &answer["job"]["status"]), (&json!(id), &json!(status)), "{answer}");
        assert_eq!(answer["job"]["ticket_id"], "TEST-1", "the whole job: {answer}");
        assert_eq!(std::fs::read(&log).unwrap(), before, "the ended job stays as it is");

        let (code, stdout, _) = run(ws, &["agent", "logs", &id]);
        assert_eq!(code, Some(0));
        assert!(stdout.contains("No job events recorded."), "{stdout}");
        assert_eq!(run_json(ws, &["agent", "logs", &id])["events"], json!([]));
    }
}

#[test]
fn the_cli_tells_ended_jobs_from_unknown_ones() {
    assert_cancel_and_logs(&workspace());
}

#[test]
fn the_cli_tells_ended_jobs_from_unknown_ones_through_the_instance() {
    let ws = workspace();
    let _server = serve(&ws);
    assert_cancel_and_logs(&ws);
}

#[test]
fn logs_without_agent_logging_know_only_live_jobs() {
    let ws = workspace();
    configure(&ws, "  logs_dir: 'off'\n");
    assert_unknown(&ws, &["logs", "nope"]);
    assert_unknown(&ws, &["cancel", "nope"]);

    // This test process stands for a serve that holds the job queued.
    let _env = in_process(&ws);
    agent_active_jobs::register_queued(&ws.fixtures.tasks_root, "job-held", "TEST-1", None, "2026-12-23T00:00:00Z");
    let (code, stdout, stderr) = run(&ws, &["agent", "logs", "job-held"]);
    let events = run_json(&ws, &["agent", "logs", "job-held"]);
    let (cancel_code, _, cancel) = run(&ws, &["agent", "cancel", "job-held"]);
    agent_active_jobs::unregister_queued(&ws.fixtures.tasks_root, "job-held");
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.contains("No job events recorded (agent logging is off)."), "{stdout}");
    assert_eq!(events["events"], json!([]));
    assert_eq!(cancel_code, Some(1));
    assert!(cancel.contains(&format!("waits in the queue of process {}", std::process::id())), "{cancel}");
}

#[test]
fn rest_and_mcp_refuse_ended_jobs_and_say_so() {
    let ws = workspace();
    let _env = in_process(&ws);
    for status in ENDS {
        ended_log(&ws, status);
        let id = format!("job-{status}");
        assert_rest_refuses(&id, status);
        let answer = crate::common::mcp::tool_call(1, "agent_cancel", &json!({"id": id}));
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        assert!(answer.to_string().contains(&format!("Job '{id}' already ended: {status}")), "{answer}");
    }

    let (code, answer) = rest_cancel("nope");
    assert_eq!((code, &answer["error"]["message"]), (404, &json!("Job 'nope' not found")));
    assert_eq!(answer["error"]["details"]["reason"], "job_not_found");
    let answer = crate::common::mcp::tool_call(1, "agent_cancel", &json!({"id": "nope"}));
    assert_eq!(answer["result"]["isError"], true, "{answer}");
    assert!(answer.to_string().contains("Job not found"), "{answer}");
}

/// A server keeps its ended jobs in memory: a cancel answered 200 with
/// `cancelled: true` for them.
#[test]
fn rest_refuses_an_ended_job_the_server_still_holds() {
    let ws = workspace();
    configure(&ws, "  logs_dir: 'off'\n");
    let _env = in_process(&ws);
    let start = |ticket: &str, agent: &str| {
        let req = AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "go".into(), agent: Some(agent.into()), ..Default::default() };
        AgentJobService::start_job_with_tasks_dir(req, &ws.fixtures.tasks_root).unwrap().id
    };
    // `job_settled` alone is also true before the job's worker starts.
    let ended = |id: &str| AgentJobService::job_settled(id) && AgentJobService::get_job(id).is_some_and(|job| job.finished_at.is_some());
    let quick = start("TEST-1", "quick");
    wait_until("the job's end", || ended(&quick));
    assert_rest_refuses(&quick, "completed");

    let slow = start("TEST-2", "slow");
    let (code, answer) = rest_cancel(&slow);
    assert_eq!((code, &answer["data"]["cancelled"], &answer["data"]["job"]["status"]), (200, &json!(true), &json!("cancelled")), "{answer}");
    wait_until("the cancelled job's end", || ended(&slow));
    assert_rest_refuses(&slow, "cancelled");
}

#[test]
fn the_cli_cancels_a_queued_job_without_an_instance() {
    let ws = workspace();
    configure(&ws, "");
    let _env = in_process(&ws);
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let req = AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "go".into(), agent: Some("quick".into()), ..Default::default() };
    let id = AgentJobService::queue_job(req, &ws.fixtures.tasks_root).unwrap().id;
    let (code, stdout, stderr) = run(&ws, &["agent", "cancel", &id]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    assert!(stdout.contains(&format!("Job {id}: cancelled")), "{stdout}{stderr}");
    assert!(AgentJobService::queued_jobs_in(&ws.fixtures.tasks_root).is_empty());
}

#[test]
fn the_cli_cancels_a_job_another_process_runs_without_a_log() {
    let ws = workspace();
    configure(&ws, "  logs_dir: 'off'\n");
    let _env = in_process(&ws);
    let mut runner = lotar(&ws)
        .env("LOTAR_TRUST_ALL", "1")
        .args(["agent", "run", "TEST-1", "go", "--agent", "slow", "--wait"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut id = None;
    wait_until("the job's record", || {
        id = agent_active_jobs::for_ticket(&ws.fixtures.tasks_root, "TEST-1").map(|job| job.job_id);
        id.is_some()
    });
    let id = id.unwrap();
    let answer = run_json(&ws, &["agent", "cancel", &id]);
    assert_eq!((&answer["job"]["id"], &answer["job"]["status"]), (&json!(id), &json!("cancelled")), "{answer}");
    wait_until("the runner's exit", || runner.try_wait().unwrap().is_some());
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "no {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}
