//! DEV-1184: the MCP agent tools see every job of the tasks folder, not
//! only the ones of their own process: a job MCP queued from one `lotar mcp`
//! is found, listed and cancelled from another, and a job `lotar agent run
//! --wait` ran is found from its log.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Workspace {
    _fixtures: TestFixtures,
    root: PathBuf,
}

/// Two tickets and a `command` agent that logs its jobs.
fn workspace() -> Workspace {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        "default:\n  project: TEST\nagent:\n  logs_dir: .logs\n  worktree:\n    enabled: false\nagents:\n  echo:\n    runner: command\n    command: echo\n",
    )
    .unwrap();
    let ws = Workspace { _fixtures: fixtures, root };
    assert!(lotar(&ws).args(["add", "first"]).status().unwrap().success());
    assert!(lotar(&ws).args(["add", "second"]).status().unwrap().success());
    ws
}

fn lotar(ws: &Workspace) -> Command {
    let mut cmd = Command::new(common::lotar_bin());
    cmd.current_dir(&ws.root)
        .env_remove("RUST_TEST_THREADS")
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_AGENT_QUEUE_DIR", ws.root.join("queue"))
        // The queued job stays in the queue for the other MCP process to find.
        .env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1")
        .env_remove("LOTAR_AGENT_JOB_ID")
        .env_remove("LOTAR_TICKET_ID")
        .env_remove("LOTAR_AUTOMATION_EVENT")
        .env("LOTAR_DEFAULT_REPORTER", "tester")
        .env("LOTAR_TRUST_ALL", "1")
        .env("LOTAR_TEST_SILENT", "1");
    cmd
}

/// Call MCP tools in one `lotar mcp` process: each tool's JSON payload, or
/// its error message.
fn mcp(ws: &Workspace, calls: &[(&str, Value)]) -> Vec<Result<Value, String>> {
    let mut mcp = lotar(ws).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let mut stdout = BufReader::new(mcp.stdout.take().unwrap());
    let mut call = |id: usize, method: &str, params: Value| -> Value {
        writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        if id == 0 {
            writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
        }
        serde_json::from_str(&line).unwrap()
    };
    call(0, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}));
    let answers = calls
        .iter()
        .enumerate()
        .map(|(index, (name, arguments))| {
            let frame = call(index + 1, "tools/call", json!({"name": name, "arguments": arguments}));
            let text = frame["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string();
            if frame.get("error").is_some() || frame["result"]["isError"] == true {
                Err(format!("{frame}"))
            } else {
                Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
            }
        })
        .collect();
    drop(call);
    drop(stdin);
    let _ = mcp.kill();
    let _ = mcp.wait();
    answers
}

fn one(ws: &Workspace, name: &str, arguments: Value) -> Result<Value, String> {
    mcp(ws, &[(name, arguments)]).remove(0)
}

fn listed(ws: &Workspace, id: &str) -> Option<Value> {
    let jobs = one(ws, "agent_list_jobs", json!({})).unwrap();
    jobs["jobs"].as_array().unwrap().iter().find(|job| job["id"] == id).cloned()
}

#[test]
fn mcp_finds_lists_and_cancels_a_job_another_process_queued() {
    let ws = workspace();
    let job = one(&ws, "agent_run", json!({"ticket_id": "TEST-1", "prompt": "do it", "agent": "echo"})).unwrap();
    let id = job["id"].as_str().unwrap().to_string();
    assert_eq!(job["status"], "queued", "queued for the worker, not run in the MCP process: {job}");

    let status = one(&ws, "agent_status", json!({"id": id})).unwrap();
    assert_eq!(status["status"], "queued", "{status}");
    assert_eq!(status["ticket_id"], "TEST-1", "{status}");
    assert!(listed(&ws, &id).is_some(), "agent_list_jobs lists the queued job");

    let again = one(&ws, "agent_run", json!({"ticket_id": "TEST-1", "prompt": "do it", "agent": "echo"}));
    assert!(again.as_ref().is_err_and(|error| error.contains("already")), "{again:?}");

    let cancelled = one(&ws, "agent_cancel", json!({"id": id})).unwrap();
    assert_eq!(cancelled["cancelled"], true, "{cancelled}");
    assert_eq!(cancelled["job"]["status"], "cancelled", "{cancelled}");
    assert!(listed(&ws, &id).is_none(), "the cancelled entry left the queue");
    assert!(one(&ws, "agent_status", json!({"id": id})).is_err_and(|error| error.contains("Job not found")));
}

#[test]
fn mcp_finds_a_job_the_cli_ran_from_its_log() {
    let ws = workspace();
    let out = lotar(&ws).args(["--format", "json", "agent", "run", "TEST-2", "--agent", "echo", "--wait", "go"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let ran: Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = ran["job"]["id"].as_str().unwrap().to_string();

    let status = one(&ws, "agent_status", json!({"id": id})).unwrap();
    assert_eq!(status["status"], "completed", "{status}");
    assert_eq!(listed(&ws, &id).map(|job| job["status"].clone()), Some(json!("completed")));
}
