//! DEV-1074: a queue worker that can't load its configuration stops with the
//! error where `lotar agent queue` shows it, instead of exiting silently and
//! starting the next worker at once; the status feed shows it too, and
//! `lotar config validate` reports it.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const PROFILES: &str = "default:\n  project: TEST\nagents:\n  quick:\n    runner: command\n    command: sh\n";
/// A policy error the config load refuses: the profile's host isn't in `agent.hosts`.
const BAD_HOST: &str = "  bad:\n    runner: claude\n    host: nowhere\n";
const ERROR: &str = "agents.bad.host: 'nowhere' is not in agent.hosts";

fn lotar(root: &Path) -> Command {
    let mut cmd = Command::new(common::lotar_bin());
    cmd.current_dir(root)
        .env_remove("RUST_TEST_THREADS")
        .env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_AGENT_QUEUE_DIR", root.join("queue"))
        .env("LOTAR_DEFAULT_REPORTER", "tester")
        .env("LOTAR_TEST_SILENT", "1");
    cmd
}

fn write_config(fixtures: &TestFixtures, marker: &Path, extra: &str) {
    let config = format!("{PROFILES}    args: ['-c', 'touch \"{}\"']\n{extra}", marker.display());
    std::fs::write(fixtures.tasks_root.join("config.yml"), config).unwrap();
}

fn queue_json(root: &Path) -> serde_json::Value {
    let out = lotar(root).args(["--format", "json", "agent", "queue"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// The queue of `GET /api/status`.
fn status_queue(root: &Path, tasks_dir: &Path) -> serde_json::Value {
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &root.join("queue").to_string_lossy());
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let headers = HashMap::from([("host".to_string(), "127.0.0.1:4242".to_string())]);
    let resp = api.handle_request(&HttpRequest { method: "GET".into(), path: "/api/status".into(), query: HashMap::new(), headers, body: Vec::new() });
    assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
    serde_json::from_slice::<serde_json::Value>(&resp.body).unwrap()["data"]["queue"].clone()
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_worker_that_cannot_load_its_config_shows_why_and_stops() {
    let fixtures = TestFixtures::new();
    let root: PathBuf = fixtures.get_temp_path().to_path_buf();
    let marker = root.join("ran");
    write_config(&fixtures, &marker, "");
    assert!(lotar(&root).args(["add", "first"]).status().unwrap().success());
    let run = lotar(&root).env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1").args(["agent", "run", "TEST-1", "go", "--agent", "quick"]).output().unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));

    write_config(&fixtures, &marker, BAD_HOST);
    let validate = lotar(&root).args(["config", "validate"]).output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&validate.stdout), String::from_utf8_lossy(&validate.stderr));
    assert!(!validate.status.success() && said.contains(ERROR), "config validate reports the policy error: {said}");

    assert!(lotar(&root).args(["agent", "queue", "resume"]).status().unwrap().success());
    wait_until("the queue shows the worker's error", || {
        let json = queue_json(&root);
        json["worker_state"] == "stopped" && json["reason"].as_str().is_some_and(|reason| reason.contains(ERROR))
    });
    // It started no successor that fails alike: the queue stays stopped.
    std::thread::sleep(Duration::from_secs(2));
    let json = queue_json(&root);
    assert_eq!(json["worker_state"], "stopped", "{json}");
    assert!(json["pending"][0]["waits_for"].as_str().is_some_and(|why| why.contains(ERROR)), "{json}");
    assert!(!marker.exists(), "no job ran");
    let feed = status_queue(&root, &fixtures.tasks_root);
    assert_eq!(feed["held"], true, "{feed}");
    assert!(feed["held_reason"].as_str().is_some_and(|why| why.contains(ERROR)), "the status feed shows the error: {feed}");

    // Fixed, the next worker starts the job and clears the error.
    write_config(&fixtures, &marker, "");
    assert!(lotar(&root).args(["agent", "queue", "resume"]).status().unwrap().success());
    wait_until("the job runs once the config loads", || marker.exists());
    wait_until("the queue drops the error", || {
        let json = queue_json(&root);
        json["worker_state"] != "stopped" && !json.to_string().contains(ERROR)
    });
}
