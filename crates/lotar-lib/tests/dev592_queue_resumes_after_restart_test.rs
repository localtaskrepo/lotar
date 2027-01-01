//! DEV-592: a queue a killed worker left behind starts again without a new
//! enqueue: when `lotar serve` starts, or with `lotar agent queue resume`.
//! `lotar agent queue` tells a stopped worker from a running one.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::queue_lotar;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct Workspace {
    _fixtures: TestFixtures,
    root: PathBuf,
    marker: PathBuf,
    release: PathBuf,
}

impl Drop for Workspace {
    /// A worker outlives the command that started it: let it finish before
    /// the fixture goes, so it writes nothing into a removed folder.
    fn drop(&mut self) {
        let _ = std::fs::write(&self.release, "");
        let _ = std::fs::set_permissions(self.root.join("queue/agent-queue"), std::fs::Permissions::from_mode(0o755));
        if std::thread::panicking() {
            let _ = lotar(self).args(["agent", "queue", "flush"]).output();
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            // No asserts here: a panic while a failed test unwinds aborts.
            let out = lotar(self).args(["--format", "json", "agent", "queue"]).output().ok();
            let json: serde_json::Value = out.and_then(|out| serde_json::from_slice(&out.stdout).ok()).unwrap_or_default();
            if json["worker_state"] != "active" && json["running_jobs"] == 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// `quick` creates `marker`; `slow` does too and then runs until `release`
/// exists. `extra_config` is appended to the project config.
fn workspace(extra_config: &str) -> Workspace {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let marker = root.join("ran");
    let release = root.join("release");
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: TEST\nagents:\n  quick:\n    runner: command\n    command: sh\n    args: ['-c', 'touch \"{m}\"']\n  slow:\n    runner: command\n    command: sh\n    args: ['-c', 'touch \"{m}\"; while [ ! -f \"{r}\" ] && {alive}; do sleep 0.05; done']\n{extra_config}",
            m = marker.display(),
            r = release.display(),
            alive = crate::common::while_this_test_runs(),
        ),
    )
    .unwrap();
    let ws = Workspace { _fixtures: fixtures, root, marker, release };
    for title in ["first", "second"] {
        assert!(lotar(&ws).args(["add", title]).status().unwrap().success());
    }
    ws
}

/// Queue `ticket` for `agent` with no worker to start it.
fn queue_without_worker(ws: &Workspace, ticket: &str, agent: &str) {
    let run = lotar(ws).env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1").args(["agent", "run", ticket, "go", "--agent", agent]).output().unwrap();
    assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
}

/// One ticket queued for `quick`, with no worker.
fn queued_workspace() -> Workspace {
    let ws = workspace("");
    queue_without_worker(&ws, "TEST-1", "quick");
    ws
}

/// A process of the test, ended with it.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn lotar(ws: &Workspace) -> Command {
    let mut cmd = queue_lotar(&ws.root, ws.root.join("queue"));
    cmd.env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER");
    cmd
}

fn queue_json(ws: &Workspace, args: &[&str]) -> serde_json::Value {
    let out = lotar(ws).args(["--format", "json", "agent", "queue"]).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

fn wait_for(path: &Path, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn wait_for_queue(ws: &Workspace, what: &str, done: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let json = queue_json(ws, &[]);
        if done(&json) {
            return json;
        }
        assert!(Instant::now() < deadline, "{what}: {json}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A running `lotar serve`, stopped on drop.
struct Server {
    child: Child,
    origin: String,
    stderr: mpsc::Receiver<String>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Start `lotar serve` and wait until it listens. Warnings are not silenced.
fn serve(ws: &Workspace) -> Server {
    let mut child = lotar(ws).env_remove("LOTAR_TEST_SILENT").args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some((_, origin)) = line.split_once("URL:") {
                let _ = tx.send(origin.trim().to_string());
            }
        }
    });
    let (err_tx, err_rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = err_tx.send(line);
        }
    });
    let origin = rx.recv_timeout(Duration::from_secs(60)).unwrap_or_default();
    let server = Server { child, origin, stderr: err_rx };
    assert!(!server.origin.is_empty(), "lotar serve did not start");
    server
}

/// Make the worker's lock file impossible to create; the queue file stays
/// readable and writable.
fn block_worker_lock(ws: &Workspace) {
    std::fs::set_permissions(ws.root.join("queue/agent-queue"), std::fs::Permissions::from_mode(0o555)).unwrap();
}

#[test]
fn queue_reports_a_stopped_worker() {
    let ws = queued_workspace();
    let json = queue_json(&ws, &[]);
    assert_eq!(json["worker_state"], "stopped", "{json}");
    assert_eq!(json["worker_running"], false, "{json}");
    assert!(json["reason"].as_str().is_some_and(|reason| reason.contains("lotar agent queue resume")), "{json}");

    let out = lotar(&ws).args(["agent", "queue"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Worker: stopped"), "{text}");
}

const CLAUDE_UNTIL: &str = "2099-12-01T16:00:00+00:00";
const CODEX_UNTIL: &str = "2099-12-01T17:00:00+00:00";

fn provider_workspace() -> Workspace {
    let ws = workspace("agent:\n  memory_gate:\n    enabled: false\n");
    let config = ws._fixtures.tasks_root.join("config.yml");
    let text = std::fs::read_to_string(&config).unwrap().replace(
        "  quick:",
        &format!(
            "  claude:\n    runner: command\n    provider: claudeAgent\n    command: sh\n    args: ['-c', 'touch \"{}\"']\n  codex:\n    runner: command\n    provider: codex\n    command: sh\n    args: ['-c', 'touch \"{}\"']\n  quick:",
            ws.marker.display(),
            ws.root.join("ran-codex").display(),
        ),
    );
    std::fs::write(config, text).unwrap();
    ws
}

fn queue_two_providers(ws: &Workspace) {
    queue_without_worker(ws, "TEST-1", "claude");
    queue_without_worker(ws, "TEST-2", "codex");
    let queue = queue_json(ws, &[]);
    assert_eq!(queue["worker_state"], "stopped", "{queue}");
    assert_eq!(queue["pending"].as_array().unwrap().len(), 2, "{queue}");
}

fn assert_provider_holds(ws: &Workspace, queue: &serde_json::Value) {
    let holds = queue["provider_holds"].as_array().unwrap();
    assert_eq!(holds.len(), 2, "{queue}");
    for (provider, until) in [("claude", CLAUDE_UNTIL), ("codex", CODEX_UNTIL)] {
        assert!(holds.iter().any(|hold| hold["provider"] == provider && hold["until"] == until), "{queue}");
    }

    let active = wait_for_queue(ws, "the hold did not wake the worker", |queue| queue["worker_state"] == "active");
    let pending = active["pending"].as_array().unwrap();
    assert_eq!(pending.len(), 2, "{active}");
    for provider in ["claude", "codex"] {
        assert!(pending.iter().any(|entry| entry["waits_for"].as_str().is_some_and(|why| why.contains(&format!("{provider} usage hold")))), "{active}");
    }
    assert!(!wait_for(&ws.root.join("ran-codex"), Duration::from_secs(1)), "Codex started under its usage hold");
    assert!(!ws.marker.exists(), "Claude started under its usage hold");

    // Release only Codex and wait for real dispatch. Claude must stay queued.
    queue_json(ws, &["hold", "codex", "--until", "2000-01-01T00:00:00Z"]);
    assert!(wait_for(&ws.root.join("ran-codex"), Duration::from_secs(15)), "Codex did not start after release");
    let queue = wait_for_queue(ws, "Claude did not remain queued", |queue| queue["running_jobs"] == 0 && queue["pending"].as_array().unwrap().len() == 1);
    assert_eq!(queue["pending"][0]["ticket_id"], "TEST-1", "{queue}");
    assert!(!ws.marker.exists(), "Claude started under its usage hold");
    queue_json(ws, &["remove", "TEST-1"]);
}

#[test]
fn dev959_cli_holds_both_providers_before_dispatch() {
    let ws = provider_workspace();
    queue_two_providers(&ws);
    let queue = queue_json(&ws, &["hold", "--hold", "claude", CLAUDE_UNTIL, "--hold", "codex", CODEX_UNTIL]);
    assert_eq!(queue["pending"].as_array().unwrap().len(), 2, "{queue}");
    assert_provider_holds(&ws, &queue);
}

#[test]
fn dev959_api_holds_both_providers_before_dispatch() {
    let ws = provider_workspace();
    let server = serve(&ws);
    queue_two_providers(&ws);
    let url = format!("{}/api/agent-queue/hold", server.origin.trim_end_matches('/'));
    let result: serde_json::Value = ureq::post(&url)
        .send_json(serde_json::json!({"holds": [
            {"provider": "codex", "until": CODEX_UNTIL},
            {"provider": "claudeAgent", "until": CLAUDE_UNTIL}
        ]}))
        .unwrap()
        .body_mut()
        .read_json()
        .unwrap();
    let queue = &result["data"];
    assert_eq!(queue["pending"].as_array().unwrap().len(), 2, "{queue}");
    assert_provider_holds(&ws, queue);
}

#[test]
fn dev959_invalid_batch_leaves_existing_holds_unchanged() {
    let ws = provider_workspace();
    let server = serve(&ws);
    let url = format!("{}/api/agent-queue/hold", server.origin.trim_end_matches('/'));
    let before: serde_json::Value =
        ureq::post(&url).send_json(serde_json::json!({"provider": "claude", "until": CLAUDE_UNTIL})).unwrap().body_mut().read_json().unwrap();
    let release = serde_json::json!({"provider": "claude", "until": "2000-01-01T00:00:00Z"});
    for payload in [
        serde_json::json!({"holds": [release, {"provider": "codex", "until": "unparseable"}]}),
        serde_json::json!({"holds": [release, {"provider": "claudeAgent", "until": CODEX_UNTIL}]}),
        serde_json::json!({"holds": []}),
    ] {
        let result = ureq::post(&url).send_json(&payload);
        assert!(matches!(result, Err(ureq::Error::StatusCode(400))), "{payload}");
        assert_eq!(queue_json(&ws, &[])["provider_holds"], before["data"]["provider_holds"]);
    }
}

#[test]
fn dev959_failed_sidecar_write_leaves_existing_holds_unchanged() {
    let ws = provider_workspace();
    let before = queue_json(&ws, &["hold", "claude", "--until", CLAUDE_UNTIL]);
    queue_two_providers(&ws);
    block_worker_lock(&ws);

    let result = lotar(&ws).args(["agent", "queue", "hold", "--hold", "claude", "2000-01-01T00:00:00Z", "--hold", "codex", CODEX_UNTIL]).output().unwrap();
    assert!(!result.status.success(), "the sidecar was written in a read-only directory");
    let queue = queue_json(&ws, &[]);
    assert_eq!(queue["provider_holds"], before["provider_holds"]);
    assert_eq!(queue["worker_state"], "stopped", "{queue}");
}

#[test]
fn dev956_api_job_under_a_usage_hold_survives_serve_restart() {
    let ws = workspace("");
    assert!(lotar(&ws).args(["agent", "queue", "hold", "command", "--until", "2099-12-01T16:00:00Z"]).status().unwrap().success());
    let server = serve(&ws);
    let jobs = |server: &Server| format!("{}/api/jobs", server.origin.trim_end_matches('/'));
    let submitted: serde_json::Value = ureq::post(jobs(&server))
        .send_json(serde_json::json!({"ticket_id": "TEST-1", "agent": "quick", "prompt": "Run after restart"}))
        .unwrap()
        .body_mut()
        .read_json()
        .unwrap();
    let job = &submitted["data"]["job"];
    assert_eq!(job["status"], "queued", "{submitted}");
    let id = job["id"].as_str().unwrap();

    let before: serde_json::Value = ureq::get(jobs(&server)).call().unwrap().body_mut().read_json().unwrap();
    let wait = &before["data"]["queue"]["pending"][0]["waits_for"];
    assert!(wait.as_str().is_some_and(|why| why.contains("command usage hold")), "{before}");
    drop(server);
    let server = serve(&ws);
    let after: serde_json::Value = ureq::get(jobs(&server)).call().unwrap().body_mut().read_json().unwrap();
    assert_eq!(after["data"]["queue"]["pending"][0]["ticket_id"], "TEST-1", "{after}");
    assert_eq!(after["data"]["queue"]["pending"][0]["waits_for"], *wait);
    let detail = |server: &Server| -> serde_json::Value { ureq::get(format!("{}/get?id={id}", jobs(server))).call().unwrap().body_mut().read_json().unwrap() };
    assert_eq!(detail(&server)["data"]["job"]["last_message"], *wait);
    assert!(!ws.marker.exists());

    assert!(lotar(&ws).args(["agent", "queue", "hold", "command", "--until", "2000-01-01T00:00:00Z"]).status().unwrap().success());
    assert!(wait_for(&ws.marker, Duration::from_secs(15)), "the held API job was lost");
    wait_for_queue(&ws, "the worker did not finish", |queue| queue["worker_state"] == "idle");
    assert_eq!(detail(&server)["data"]["job"]["status"], "completed");
}

/// DEV-1010: `lotar agent queue hold <provider> --function` holds only that
/// quota function's jobs. An API job of the function waits in the shared
/// queue, across a server restart, with the function, reason and deadline;
/// the owner's job starts; an early release over the API starts it.
#[test]
fn dev1010_a_function_hold_holds_api_jobs_of_its_function_only() {
    let ws = workspace("");
    let research_ran = ws.root.join("research-ran");
    let config = ws._fixtures.tasks_root.join("config.yml");
    let profile =
        format!("  research:\n    runner: command\n    command: sh\n    args: ['-c', 'touch \"{}\"']\n    quota_function: research\n", research_ran.display());
    std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + &profile).unwrap();
    let held = lotar(&ws)
        .args([
            "--format",
            "json",
            "agent",
            "queue",
            "hold",
            "command",
            "--function",
            "Research",
            "--until",
            "2099-12-01T16:00:00Z",
            "--reason",
            "research share spent",
        ])
        .output()
        .unwrap();
    assert!(held.status.success(), "{}", String::from_utf8_lossy(&held.stderr));
    let held: serde_json::Value = serde_json::from_slice(&held.stdout).unwrap();
    assert_eq!(
        held["provider_holds"],
        serde_json::json!([{"provider": "command", "function": "research", "reason": "research share spent", "since": held["provider_holds"][0]["since"], "until": "2099-12-01T16:00:00+00:00"}])
    );
    let server = serve(&ws);
    let jobs = |server: &Server| format!("{}/api/jobs", server.origin.trim_end_matches('/'));
    // A caller can't move a job to another function: the profile classifies it (refused since DEV-2021).
    let own_function = serde_json::json!({"ticket_id": "TEST-1", "agent": "research", "prompt": "go", "quota_function": "ops"});
    assert!(matches!(ureq::post(jobs(&server)).send_json(own_function), Err(ureq::Error::StatusCode(400))));
    let submit = |server: &Server, ticket: &str, agent: &str| -> serde_json::Value {
        ureq::post(jobs(server)).send_json(serde_json::json!({"ticket_id": ticket, "agent": agent, "prompt": "go"})).unwrap().body_mut().read_json().unwrap()
    };
    let submitted = submit(&server, "TEST-1", "research");
    assert_eq!(submitted["data"]["job"]["status"], "queued", "{submitted}");
    submit(&server, "TEST-2", "quick");
    assert!(wait_for(&ws.marker, Duration::from_secs(15)), "the owner's job was held");

    drop(server);
    let server = serve(&ws);
    let queue: serde_json::Value = ureq::get(jobs(&server)).call().unwrap().body_mut().read_json().unwrap();
    let pending = &queue["data"]["queue"]["pending"][0];
    assert_eq!(pending["ticket_id"], "TEST-1", "{queue}");
    assert_eq!(pending["waits_for"], "waiting for the command research quota hold until 2099-12-01T16:00:00+00:00: research share spent");
    assert!(!research_ran.exists());

    let released: serde_json::Value = ureq::post(format!("{}/api/agent-queue/hold", server.origin.trim_end_matches('/')))
        .send_json(serde_json::json!({"provider": "command", "function": "research", "until": "2000-01-01T00:00:00Z"}))
        .unwrap()
        .body_mut()
        .read_json()
        .unwrap();
    assert!(released["data"].get("provider_holds").is_none(), "{released}");
    assert!(wait_for(&research_ran, Duration::from_secs(15)), "the released job did not start");
    wait_for_queue(&ws, "the worker did not finish", |queue| queue["worker_state"] == "idle");
}

#[test]
fn dev956_held_api_job_can_be_cancelled_after_dispatch() {
    let ws = workspace("agent:\n  memory_gate:\n    enabled: false\n");
    assert!(lotar(&ws).args(["agent", "queue", "hold", "command", "--until", "2099-12-01T16:00:00Z"]).status().unwrap().success());
    let server = serve(&ws);
    let jobs = format!("{}/api/jobs", server.origin.trim_end_matches('/'));
    let submitted: serde_json::Value = ureq::post(&jobs)
        .send_json(serde_json::json!({"ticket_id": "TEST-1", "agent": "slow", "prompt": "Wait for cancellation"}))
        .unwrap()
        .body_mut()
        .read_json()
        .unwrap();
    let job = &submitted["data"]["job"];
    assert_eq!(job["status"], "queued", "{submitted}");
    let id = job["id"].as_str().unwrap();
    let detail = || -> serde_json::Value { ureq::get(format!("{jobs}/get?id={id}")).call().unwrap().body_mut().read_json().unwrap() };

    assert!(lotar(&ws).args(["agent", "queue", "hold", "command", "--until", "2000-01-01T00:00:00Z"]).status().unwrap().success());
    assert!(wait_for(&ws.marker, Duration::from_secs(15)), "the held API job did not start");
    assert_eq!(detail()["data"]["job"]["status"], "running");

    let cancelled: serde_json::Value = ureq::post(format!("{jobs}/cancel")).send_json(serde_json::json!({"id": id})).unwrap().body_mut().read_json().unwrap();
    assert_eq!(cancelled["data"]["cancelled"], true, "{cancelled}");
    assert_eq!(cancelled["data"]["job"]["id"], id);
    assert_eq!(cancelled["data"]["job"]["status"], "cancelled");
    wait_for_queue(&ws, "the worker did not stop after cancellation", |queue| queue["worker_state"] == "idle");
    assert_eq!(detail()["data"]["job"]["status"], "cancelled");
}

#[test]
fn serve_starts_the_worker_for_a_queue_left_behind() {
    let ws = queued_workspace();
    let _server = serve(&ws);
    assert!(wait_for(&ws.marker, Duration::from_secs(15)), "the queued job did not run after the server started");
    wait_for_queue(&ws, "the worker did not finish the queue", |json| json["worker_state"] == "idle" && json["pending"].as_array().is_some_and(Vec::is_empty));
}

#[test]
fn serve_over_an_empty_queue_starts_no_worker() {
    let ws = workspace("");
    let _server = serve(&ws);
    std::thread::sleep(Duration::from_secs(1));
    let json = queue_json(&ws, &[]);
    assert_eq!(json["worker_state"], "idle", "{json}");
    assert_eq!(json["worker_running"], false, "{json}");
}

#[test]
fn serve_warns_and_serves_when_the_worker_cannot_start() {
    let ws = queued_workspace();
    block_worker_lock(&ws);
    let mut server = serve(&ws);
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut stderr = Vec::new();
    while !stderr.iter().any(|line: &String| line.contains("Cannot start the agent queue worker")) {
        assert!(Instant::now() < deadline, "no warning: {stderr:?}");
        if let Ok(line) = server.stderr.recv_timeout(Duration::from_millis(200)) {
            stderr.push(line);
        }
    }
    assert!(server.child.try_wait().unwrap().is_none(), "the server exited");
    assert!(!ws.marker.exists(), "a job ran without a worker");
}

#[test]
fn resume_starts_the_worker_without_a_new_job() {
    let ws = queued_workspace();
    let json = queue_json(&ws, &["resume"]);
    assert_eq!(json["pending"], 1, "{json}");
    assert_eq!(json["started"], true, "{json}");
    assert_eq!(json["worker_state"], "active", "{json}");
    assert!(wait_for(&ws.marker, Duration::from_secs(15)), "the queued job did not run after resume");

    // The worker exits once the queue is empty.
    wait_for_queue(&ws, "the worker did not finish", |json| json["worker_state"] == "idle");
    let json = queue_json(&ws, &["resume"]);
    assert_eq!(json["pending"], 0, "{json}");
    assert_eq!(json["started"], false, "{json}");
    assert_eq!(json["worker_state"], "idle", "{json}");
}

#[test]
fn resume_leaves_a_running_worker_alone_and_queue_says_what_entries_wait_for() {
    let ws = workspace("agent:\n  worktree:\n    max_parallel_jobs: 1\n");
    queue_without_worker(&ws, "TEST-1", "slow");
    assert_eq!(queue_json(&ws, &["resume"])["started"], true);
    assert!(wait_for(&ws.marker, Duration::from_secs(15)), "the slow job did not start");
    queue_without_worker(&ws, "TEST-2", "quick");

    let json = wait_for_queue(&ws, "the queue never showed the running job", |json| json["running_jobs"] == 1);
    assert_eq!(json["worker_state"], "active", "{json}");
    assert!(json["reason"].as_str().is_some_and(|reason| reason.contains("waiting for a free slot") && reason.contains("max_parallel_jobs 1")), "{json}");

    let json = queue_json(&ws, &["resume"]);
    assert_eq!(json["pending"], 1, "{json}");
    assert_eq!(json["started"], false, "{json}");
    assert_eq!(json["worker_state"], "active", "{json}");
    let out = lotar(&ws).args(["agent", "queue", "resume"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("already runs"), "{}", String::from_utf8_lossy(&out.stdout));
}

#[test]
fn resume_reports_a_worker_that_cannot_start_without_failing() {
    let ws = queued_workspace();
    block_worker_lock(&ws);
    let out = lotar(&ws).args(["--format", "json", "agent", "queue", "resume"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["pending"], 1, "{json}");
    assert_eq!(json["started"], false, "{json}");
    assert_eq!(json["worker_state"], "stopped", "{json}");
    assert!(json["error"].as_str().is_some_and(|err| !err.is_empty()), "{json}");
}

/// DEV-1649: the jobs `lotar agent run --wait` holds in its memory while the
/// slots are full are named, not only counted, also beside an entry in the
/// queue file.
#[test]
fn queue_names_the_jobs_another_process_holds_in_memory() {
    let ws = workspace("agent:\n  memory_gate:\n    enabled: false\n  worktree:\n    max_parallel_jobs: 1\n");
    for title in ["third", "fourth"] {
        assert!(lotar(&ws).args(["add", title]).status().unwrap().success());
    }
    let run = |ticket: &str, agent: &str| {
        let args = ["agent", "run", ticket, "go", "--agent", agent, "--wait"];
        KillOnDrop(lotar(&ws).args(args).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap())
    };
    let _slow = run("TEST-1", "slow");
    assert!(wait_for(&ws.marker, Duration::from_secs(15)), "the slow job did not start");
    let mut held = Vec::new();
    for (ticket, agent) in [("TEST-3", "quick"), ("TEST-2", "slow")] {
        held.push((ticket, agent, run(ticket, agent)));
        wait_for_queue(&ws, "the job is not held", |json| json["queued_in_memory"].as_array().map(Vec::len) == Some(held.len()));
    }
    let expected = queue_json(&ws, &[])["queued_in_memory"].as_array().unwrap().clone();
    for (job, (ticket, agent, process)) in expected.iter().zip(&held) {
        assert_eq!(job["ticket_id"], *ticket, "{job}");
        assert_eq!(job["agent"], *agent, "{job}");
        assert_eq!(job["owner_pid"], process.0.id(), "{job}");
        assert_eq!(job["waits_for"], format!("waiting in the memory of lotar process {}, which starts it", process.0.id()), "{job}");
    }
    let rows = || {
        let out = lotar(&ws).args(["agent", "queue"]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        for job in &expected {
            let row = ["ticket_id", "job_id", "agent", "queued_at", "waits_for"].map(|key| job[key].as_str().unwrap()).join("\t");
            assert!(text.lines().any(|line| line == row), "{row}\n{text}");
        }
        text
    };

    let json = queue_json(&ws, &[]);
    assert_eq!(json["pending"], serde_json::json!([]), "{json}");
    assert_eq!(json["queued_in_memory"], serde_json::json!(expected), "{json}");
    assert_eq!(json["queued_jobs"], 2, "{json}");
    rows();

    queue_without_worker(&ws, "TEST-4", "quick");
    let json = queue_json(&ws, &[]);
    assert_eq!(json["pending"].as_array().map(Vec::len), Some(1), "{json}");
    assert_eq!(json["pending"][0]["ticket_id"], "TEST-4", "{json}");
    assert_eq!(json["queued_in_memory"], serde_json::json!(expected), "{json}");
    assert_eq!(json["queued_jobs"], 3, "{json}");
    assert!(rows().contains("\tTEST-4\t"));
}
