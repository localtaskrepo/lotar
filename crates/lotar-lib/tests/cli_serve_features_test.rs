//! Serve command lifecycle and option contracts.
//!
//! Every test owns the `lotar serve` child it spawns: readiness is the
//! bind-then-banner contract from DEV-76 (`--port 0` binds an OS-assigned
//! port and the startup banner reports the actual bound port), teardown goes
//! through the test stop endpoint plus one wake-up connection, and the child
//! is always reaped with a bounded wait and a kill fallback. No test touches
//! processes it did not spawn.

use crate::common;
use common::TestFixtures;
use common::git::{git, init_repo};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const READY_TIMEOUT: Duration = Duration::from_secs(15);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// Window for the stdout/stderr readers to drain once the child is reaped.
/// It starts after the reap, so a child that exits late still gets the full
/// window (DEV-632).
const OUTPUT_CAPTURE_TIMEOUT: Duration = Duration::from_secs(15);
// Per-read wait for a response. Generous so a loaded machine (full suite,
// other worktrees' runs) still gets its answer (DEV-624); a real hang still
// fails the test instead of stalling the run.
pub(super) const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) struct ServeChild {
    child: Option<Child>,
    host: String,
    port: u16,
    lines: mpsc::Receiver<String>,
    stdout_dump: Arc<Mutex<String>>,
    stderr_dump: Arc<Mutex<String>>,
    output_done: mpsc::Receiver<()>,
}

/// Outcome of starting a serve child that may legitimately fail to start.
pub(super) enum ServeStart {
    Ready(ServeChild),
    Failed { status: std::process::ExitStatus, stdout: String, stderr: String },
}

/// Spawn a serve child that is expected to reach readiness; panics with the
/// captured output otherwise.
pub(super) fn spawn_serve(cwd: &std::path::Path, extra_args: &[&str]) -> ServeChild {
    match try_spawn_serve(cwd, extra_args) {
        ServeStart::Ready(serve) => serve,
        ServeStart::Failed { status, stdout, stderr } => panic!("serve exited before a readiness banner ({status}); stdout:\n{stdout}\nstderr:\n{stderr}"),
    }
}

/// Spawn a serve child and report either readiness or the exact early-exit
/// output, so tests can assert real startup contracts without assuming any
/// foreign listener stays alive.
fn try_spawn_serve(cwd: &std::path::Path, extra_args: &[&str]) -> ServeStart {
    try_spawn_serve_with(cwd, extra_args, |_| {})
}

pub(super) fn try_spawn_serve_with(cwd: &std::path::Path, extra_args: &[&str], configure: impl FnOnce(&mut Command)) -> ServeStart {
    let mut cmd = Command::new(crate::common::lotar_bin());
    cmd.current_dir(cwd)
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_PORT")
        .env_remove("LOTAR_SERVER_PORT")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_TEST_SILENT", "1")
        .env("LOTAR_ALLOW_TEST_STOP", "1")
        .args(extra_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure(&mut cmd);
    let mut child = cmd.spawn().expect("spawn lotar serve");

    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let (tx, rx) = mpsc::channel::<String>();
    let (stdout_done, output_done) = mpsc::channel::<()>();
    let stderr_done = stdout_done.clone();
    let stdout_dump = Arc::new(Mutex::new(String::new()));
    let stdout_sink = Arc::clone(&stdout_dump);
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(line) => {
                    if let Ok(mut sink) = stdout_sink.lock() {
                        sink.push_str(&line);
                        sink.push('\n');
                    }
                    if tx.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        drop(stdout_done);
    });
    let stderr_dump = Arc::new(Mutex::new(String::new()));
    let stderr_sink = Arc::clone(&stderr_dump);
    thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut chunk = String::new();
        while let Ok(n) = reader.read_line(&mut chunk) {
            if n == 0 {
                break;
            }
            if let Ok(mut sink) = stderr_sink.lock() {
                sink.push_str(&chunk);
            }
            chunk.clear();
        }
        drop(stderr_done);
    });

    let mut serve = ServeChild { child: Some(child), host: String::new(), port: 0, lines: rx, stdout_dump, stderr_dump, output_done };
    let deadline = Instant::now() + READY_TIMEOUT;
    match serve.wait_for_banner(deadline) {
        Ok(()) => ServeStart::Ready(serve),
        Err(_) => match serve.child.take() {
            Some(mut child) => {
                let status = child.wait().expect("reap failed serve child");
                serve.finish_output_capture();
                ServeStart::Failed { status, stdout: serve.stdout_snapshot(), stderr: serve.stderr_snapshot() }
            }
            None => panic!("serve child ownership lost"),
        },
    }
}

impl ServeChild {
    fn wait_for_banner(&mut self, deadline: Instant) -> Result<(), ()> {
        let mut seen = String::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.fail_with_output(format!("serve did not advertise readiness within {READY_TIMEOUT:?}; stdout so far:\n{seen}"));
            }
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    seen.push_str(&line);
                    seen.push('\n');
                    if let Some(rest) = line.strip_prefix("   URL: http://") {
                        let (host, port) = rest.rsplit_once(':').unwrap_or_else(|| panic!("malformed readiness banner: {line}"));
                        let port: u16 = port.trim().parse().unwrap_or_else(|_| panic!("non-numeric port in readiness banner: {line}"));
                        self.host = host.to_string();
                        self.port = port;
                        return Ok(());
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.fail_with_output(format!("serve did not advertise readiness within {READY_TIMEOUT:?}; stdout so far:\n{seen}"));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(());
                }
            }
        }
    }

    fn stdout_snapshot(&self) -> String {
        self.stdout_dump.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub(super) fn stderr_snapshot(&self) -> String {
        self.stderr_dump.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn finish_output_capture(&self) {
        // Each reader holds a sender until all its output is captured. Child
        // exit or a stdout banner alone does not synchronize the stderr reader.
        match self.output_done.recv_timeout(OUTPUT_CAPTURE_TIMEOUT) {
            Err(mpsc::RecvTimeoutError::Disconnected) => {}
            result => self.fail_with_output(format!("output capture did not finish: {result:?}")),
        }
    }

    fn fail_with_output(&self, message: String) -> ! {
        panic!("{message}\nstderr:\n{}", self.stderr_snapshot());
    }

    pub(super) fn connect(&self) -> TcpStream {
        TcpStream::connect((self.host.as_str(), self.port)).unwrap_or_else(|e| panic!("connect to {}:{} failed: {e}", self.host, self.port))
    }

    pub(super) fn http_request(&self, method: &str, path: &str, body: Option<&str>) -> (u16, Vec<u8>) {
        let mut stream = self.connect();
        stream.set_read_timeout(Some(RESPONSE_TIMEOUT)).unwrap();
        let payload = body.unwrap_or("");
        let req =
            format!("{method} {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}", self.host, payload.len());
        stream.write_all(req.as_bytes()).unwrap();
        stream.flush().unwrap();

        let mut header_buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = stream.read(&mut tmp).unwrap_or(0);
            if n == 0 {
                break;
            }
            header_buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = header_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let body_leftover = header_buf.split_off(pos + 4);
                let headers_text = String::from_utf8_lossy(&header_buf);
                let status =
                    headers_text.lines().next().and_then(|line| line.split_whitespace().nth(1)).and_then(|value| value.parse::<u16>().ok()).unwrap_or(0);
                let content_length = headers_text
                    .lines()
                    .filter_map(|line| line.split_once(':').map(|(key, value)| (key.trim(), value.trim())))
                    .find(|(key, _)| key.eq_ignore_ascii_case("Content-Length"))
                    .and_then(|(_, value)| value.parse::<usize>().ok())
                    .unwrap_or(0);

                let mut body_bytes = body_leftover;
                while body_bytes.len() < content_length {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    body_bytes.extend_from_slice(&tmp[..n]);
                }
                body_bytes.truncate(content_length);
                return (status, body_bytes);
            }
        }
        (0, Vec::new())
    }

    fn get(&self, path: &str) -> (u16, Vec<u8>) {
        self.http_request("GET", path, None)
    }

    fn post_json(&self, path: &str, body: &str) -> (u16, Vec<u8>) {
        self.http_request("POST", path, Some(body))
    }

    /// Stop the owned child through the test stop endpoint, wake the accept
    /// loop once, and reap the process with a bounded wait (kill fallback).
    /// Returns the exit code the process had.
    pub(super) fn stop(&mut self) -> std::process::ExitStatus {
        let _ = self.get("/__test/stop");
        let _ = TcpStream::connect((self.host.as_str(), self.port));

        let child = self.child.as_mut().expect("serve child ownership");
        let deadline = Instant::now() + STOP_TIMEOUT;
        let status = loop {
            match child.try_wait().expect("poll serve child") {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    child.kill().expect("kill serve child after stop timeout");
                    break child.wait().expect("reap killed serve child");
                }
                None => thread::sleep(Duration::from_millis(25)),
            }
        };
        self.finish_output_capture();
        status
    }

    fn reap(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ServeChild {
    fn drop(&mut self) {
        self.reap();
    }
}

fn reserve_ephemeral_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

/// Spawn a serve child on an explicitly requested port. The reserved port is
/// free only until its listener drops, so another process can take it before
/// serve binds it; a bind failure on that port retries with a fresh one.
fn spawn_serve_on_requested_port(cwd: &std::path::Path, args: impl Fn(&str) -> Vec<String>) -> (ServeChild, u16) {
    spawn_serve_on_reserved_port(cwd, reserve_ephemeral_port, args)
}

fn spawn_serve_on_reserved_port(cwd: &std::path::Path, mut reserve: impl FnMut() -> u16, args: impl Fn(&str) -> Vec<String>) -> (ServeChild, u16) {
    const ATTEMPTS: usize = 5;
    for attempt in 1..=ATTEMPTS {
        let port = reserve();
        let args = args(&port.to_string());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match try_spawn_serve(cwd, &args) {
            ServeStart::Ready(serve) => return (serve, port),
            ServeStart::Failed { stderr, .. } if attempt < ATTEMPTS && stderr.contains("Failed to bind") && stderr.contains(&format!(":{port}")) => {}
            ServeStart::Failed { status, stdout, stderr } => {
                panic!("serve exited before a readiness banner ({status}, attempt {attempt}); stdout:\n{stdout}\nstderr:\n{stderr}")
            }
        }
    }
    unreachable!("the last attempt returns or panics")
}

fn sorted_titles(payload: &serde_json::Value) -> Vec<String> {
    let mut titles: Vec<String> =
        payload["data"]["tasks"].as_array().expect("data.tasks array").iter().map(|task| task["title"].as_str().expect("title").to_string()).collect();
    titles.sort();
    titles
}

#[test]
fn completed_output_waits_for_stderr_after_stdout_readiness() {
    let (stdout_done, output_done) = mpsc::channel();
    let stderr_done = stdout_done.clone();
    let (_lines_tx, lines) = mpsc::channel();
    let stderr_dump = Arc::new(Mutex::new(String::new()));
    let serve = ServeChild {
        child: None,
        host: String::new(),
        port: 0,
        lines,
        stdout_dump: Arc::new(Mutex::new("ready\n".into())),
        stderr_dump: Arc::clone(&stderr_dump),
        output_done,
    };
    let (release, gate) = mpsc::channel();
    let reader = thread::spawn(move || {
        gate.recv().unwrap();
        stderr_dump.lock().unwrap().push_str("late warning\n");
        drop(stderr_done);
    });
    drop(stdout_done);
    assert_eq!(serve.stdout_snapshot(), "ready\n");
    assert!(serve.stderr_snapshot().is_empty());
    assert_eq!(serve.output_done.try_recv(), Err(mpsc::TryRecvError::Empty));
    release.send(()).unwrap();
    serve.finish_output_capture();
    assert_eq!(serve.stderr_snapshot(), "late warning\n");
    reader.join().unwrap();
}

#[test]
fn serve_ephemeral_port_is_advertised_and_api_answers() {
    let fixtures = TestFixtures::new();
    let mut serve = spawn_serve(fixtures.temp_dir.path(), &["serve", "--host", "127.0.0.1", "--port", "0"]);

    assert!(serve.port != 0, "port 0 must be replaced by the bound port");
    assert_eq!(serve.host, "127.0.0.1");

    let (status, body) = serve.get("/api/tasks/list");
    assert_eq!(status, 200, "body: {}", String::from_utf8_lossy(&body));
    let payload: serde_json::Value = serde_json::from_slice(&body).expect("task list JSON payload");
    assert!(payload["data"].is_object(), "payload: {payload}");
    assert_eq!(payload["data"]["tasks"].as_array().map_or(0, Vec::len), 0, "empty workspace must serve an empty task list: {payload}");

    let exit = serve.stop();
    assert!(exit.success(), "serve must exit cleanly after the stop endpoint, got {exit}");
}

#[test]
fn serve_reports_requested_port_exactly() {
    let fixtures = TestFixtures::new();
    let (mut serve, port) =
        spawn_serve_on_requested_port(fixtures.temp_dir.path(), |port| ["serve", "--host", "127.0.0.1", "--port", port].map(String::from).to_vec());

    assert_eq!(serve.port, port, "banner must report the requested port");
    let (status, _) = serve.get("/api/tasks/list");
    assert_eq!(status, 200);

    assert!(serve.stop().success());
}

#[test]
fn requested_port_retries_when_the_reserved_port_is_taken_first() {
    let fixtures = TestFixtures::new();
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken_port = taken.local_addr().unwrap().port();
    let mut reservations = vec![reserve_ephemeral_port(), taken_port];
    let (mut serve, port) = spawn_serve_on_reserved_port(
        fixtures.temp_dir.path(),
        || reservations.pop().expect("one reservation per attempt"),
        |port| ["serve", "--host", "127.0.0.1", "--port", port].map(String::from).to_vec(),
    );

    assert_ne!(port, taken_port, "a taken reserved port must be replaced by a fresh one");
    assert_eq!(serve.port, port, "banner must report the retried requested port");
    assert!(serve.stop().success());
    drop(taken);
}

#[test]
fn serve_short_port_flag_sets_requested_port() {
    let fixtures = TestFixtures::new();
    let (mut serve, port) = spawn_serve_on_requested_port(fixtures.temp_dir.path(), |port| ["serve", "-p", port].map(String::from).to_vec());

    assert_eq!(serve.port, port, "-p must set the serve port");
    let (status, _) = serve.get("/api/tasks/list");
    assert_eq!(status, 200);

    assert!(serve.stop().success());
}

#[test]
fn serve_wildcard_host_accepts_loopback_connections() {
    let fixtures = TestFixtures::new();
    let mut serve = spawn_serve(fixtures.temp_dir.path(), &["serve", "--host", "0.0.0.0", "--port", "0"]);

    assert_eq!(serve.host, "0.0.0.0");
    let (status, _) = serve.get("/api/tasks/list");
    assert_eq!(status, 200, "wildcard bind must accept loopback traffic");

    assert!(serve.stop().success());
}

#[test]
fn serve_localhost_host_answers_on_advertised_host() {
    let fixtures = TestFixtures::new();
    let mut serve = spawn_serve(fixtures.temp_dir.path(), &["serve", "--host", "localhost", "--port", "0"]);

    assert_eq!(serve.host, "localhost");
    let (status, _) = serve.get("/api/tasks/list");
    assert_eq!(status, 200, "connections must work on the advertised host");

    assert!(serve.stop().success());
}

#[test]
fn serve_verbose_and_json_format_flags_keep_server_ready() {
    let fixtures = TestFixtures::new();
    let mut serve = spawn_serve(fixtures.temp_dir.path(), &["--format=json", "serve", "--host", "127.0.0.1", "--port", "0", "--verbose"]);

    let (status, _) = serve.get("/api/tasks/list");
    assert_eq!(status, 200);

    assert!(serve.stop().success());
}

#[test]
fn serve_creates_missing_tasks_dir_and_serves_empty_list() {
    let fixtures = TestFixtures::new();
    let missing_dir = fixtures.temp_dir.path().join("created-by-serve");
    assert!(!missing_dir.exists());

    let mut serve = spawn_serve(fixtures.temp_dir.path(), &["--tasks-dir", &missing_dir.to_string_lossy(), "serve", "--host", "127.0.0.1", "--port", "0"]);

    let (status, body) = serve.get("/api/tasks/list");
    assert_eq!(status, 200, "body: {}", String::from_utf8_lossy(&body));

    assert!(serve.stop().success());
    assert!(missing_dir.is_dir(), "serve must materialize the requested tasks directory");
}

#[test]
fn serve_invalid_port_value_fails_with_argument_error() {
    let fixtures = TestFixtures::new();
    let output = Command::new(crate::common::lotar_bin())
        .current_dir(fixtures.temp_dir.path())
        .env_remove("LOTAR_TASKS_DIR")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_TEST_SILENT", "1")
        .args(["serve", "--port=99999"])
        .output()
        .expect("run serve with invalid port");

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).to_lowercase().contains("error"),
        "stderr should report the argument error: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn serve_held_port_fails_before_readiness_banner() {
    let fixtures = TestFixtures::new();
    let holder = TcpListener::bind("127.0.0.1:0").unwrap();
    let held_port = holder.local_addr().unwrap().port();

    let output = Command::new(crate::common::lotar_bin())
        .current_dir(fixtures.temp_dir.path())
        .env_remove("LOTAR_TASKS_DIR")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_TEST_SILENT", "1")
        .args(["serve", "--host", "127.0.0.1", "--port", &held_port.to_string()])
        .output()
        .expect("run serve against a held port");

    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("URL: http"), "no readiness banner may precede a failed bind: {stdout}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Failed to bind"), "bind failure must be reported on stderr: {stderr}");
}

#[test]
fn serve_help_documents_bind_options() {
    let fixtures = TestFixtures::new();
    let output = Command::new(crate::common::lotar_bin())
        .current_dir(fixtures.temp_dir.path())
        .env_remove("LOTAR_TASKS_DIR")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_TEST_SILENT", "1")
        .args(["serve", "--help"])
        .output()
        .expect("run serve --help");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("--port"), "help must document --port");
    assert!(stdout.contains("--host"), "help must document --host");
    assert!(stdout.contains("8080"), "help must document the default port");
}

#[test]
fn serve_with_project_data_lists_exact_tasks() {
    let fixtures = TestFixtures::new();
    let temp_dir = fixtures.temp_dir.path();

    for args in [
        vec!["task", "add", "Web UI Test Task", "--project=test-project", "--type=feature", "--priority=high", "--assignee=test@example.com"],
        vec!["task", "add", "API Test Task", "--project=test-project", "--type=bug", "--priority=high"],
    ] {
        let out = Command::new(crate::common::lotar_bin())
            .current_dir(temp_dir)
            .env_remove("LOTAR_TASKS_DIR")
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .env("LOTAR_TEST_SILENT", "1")
            .args(&args)
            .output()
            .expect("seed task");
        assert!(out.status.success(), "seed failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    let out = Command::new(crate::common::lotar_bin())
        .current_dir(temp_dir)
        .env_remove("LOTAR_TASKS_DIR")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_TEST_SILENT", "1")
        .args(["status", "2", "in_progress", "--project=test-project"])
        .output()
        .expect("set status");
    assert!(out.status.success(), "status update failed: {}", String::from_utf8_lossy(&out.stderr));

    let mut serve = spawn_serve(temp_dir, &["serve", "--host", "127.0.0.1", "--port", "0"]);
    let (status, body) = serve.get("/api/tasks/list");
    assert_eq!(status, 200, "body: {}", String::from_utf8_lossy(&body));
    let payload: serde_json::Value = serde_json::from_slice(&body).expect("task list JSON payload");

    assert_eq!(sorted_titles(&payload), vec!["API Test Task", "Web UI Test Task"], "served task list must match the seeded data exactly");
    let statuses: Vec<(String, String)> = payload["data"]["tasks"]
        .as_array()
        .expect("data.tasks array")
        .iter()
        .map(|task| (task["title"].as_str().unwrap_or_default().to_string(), task["status"].as_str().unwrap_or_default().to_string()))
        .collect();
    assert_eq!(
        statuses,
        vec![("API Test Task".to_string(), "InProgress".to_string()), ("Web UI Test Task".to_string(), "Todo".to_string()),],
        "served statuses must match the seeded transitions exactly"
    );

    assert!(serve.stop().success());
}

#[test]
fn serve_honors_explicit_tasks_dir_for_api_requests() {
    let fixtures = TestFixtures::new();
    let temp_dir = fixtures.temp_dir.path();
    let custom_tasks_dir = temp_dir.join("sandbox-data").join(".tasks");
    std::fs::create_dir_all(&custom_tasks_dir).unwrap();
    std::fs::write(
        custom_tasks_dir.join("config.yml"),
        "default:\n  project: SAN\nissue:\n  states: [Todo, InProgress, Done]\n  priorities: [Low, Medium, High]\n  types: [Feature, Bug]\n",
    )
    .unwrap();

    let mut serve = spawn_serve(temp_dir, &["--tasks-dir", &custom_tasks_dir.to_string_lossy(), "serve", "--host", "127.0.0.1", "--port", "0"]);

    let (status, body) = serve.post_json("/api/tasks/add?project=SAN", r#"{"title":"Sandbox task"}"#);
    let exit = serve.stop();

    assert_eq!(status, 201, "unexpected response: {}", String::from_utf8_lossy(&body));
    assert!(custom_tasks_dir.join("SAN").join("1.yml").exists(), "task should be created in explicit tasks dir");
    assert!(!temp_dir.join(".tasks").join("SAN").join("1.yml").exists(), "task should not be created under cwd/.tasks when --tasks-dir is set");
    assert!(exit.success());
}

#[test]
fn serve_implicit_default_port_falls_back_when_busy_and_serves_workspace() {
    let fixtures = TestFixtures::new();
    let temp_dir = fixtures.temp_dir.path();

    // Seed one task so the fallback port provably serves this workspace.
    let out = Command::new(crate::common::lotar_bin())
        .current_dir(temp_dir)
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_PORT")
        .env_remove("LOTAR_SERVER_PORT")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_TEST_SILENT", "1")
        .args(["task", "add", "Fallback Serves This Workspace", "--project=fall"])
        .output()
        .expect("seed task");
    assert!(out.status.success(), "seed failed: {}", String::from_utf8_lossy(&out.stderr));

    // This case owns the default port when available. nextest runs every
    // test as its own process, so the two 8080-touching tests in this
    // binary may race each other for it; both use own-or-foreign tolerant
    // branches that assert the same real contract either way.
    let holder = TcpListener::bind(("127.0.0.1", 8080));
    let owned = holder.is_ok();

    let mut serve = spawn_serve(temp_dir, &["serve", "--host", "127.0.0.1"]);
    let (status, body) = serve.get("/api/tasks/list");
    let exit = serve.stop();
    let stderr = serve.stderr_snapshot();
    let stdout = serve.stdout_snapshot();

    if owned {
        // Deterministic contract: the untouched built-in default moves once
        // to an OS-assigned port and says so.
        assert_ne!(serve.port, 8080, "implicit default must fall back when 8080 is held");
        assert!(
            stderr.contains("8080") && stderr.contains(&serve.port.to_string()),
            "fallback warning must name preferred 8080 and actual {}: {stderr}",
            serve.port
        );
    } else {
        // Foreign holder on 8080: assert the consistent startup contract
        // without assuming that server stays alive — either we started on
        // the default itself (holder released; no move) or we moved away
        // with a warning naming both ports.
        if serve.port == 8080 {
            assert!(!stderr.contains("serving on port"), "no fallback warning when the default was free: {stderr}");
        } else {
            assert!(
                stderr.contains("8080") && stderr.contains(&serve.port.to_string()),
                "fallback warning must name preferred 8080 and actual {}: {stderr}",
                serve.port
            );
        }
    }

    // Banner integrity: the Port and URL lines agree, stay plain (piped
    // stdout must never carry ANSI), and the URL line keeps its exact
    // machine-parseable shape.
    assert!(stdout.contains(&format!("   Port: {}", serve.port)), "Port line must report the actual port plainly: {stdout}");
    assert!(stdout.contains(&format!("   URL: http://127.0.0.1:{}", serve.port)), "URL line must stay plain and match the actual port: {stdout}");
    assert!(!stdout.contains('\u{1b}'), "piped stdout must not contain ANSI escapes: {stdout}");

    assert_eq!(status, 200, "body: {}", String::from_utf8_lossy(&body));
    let payload: serde_json::Value = serde_json::from_slice(&body).expect("task list JSON payload");
    assert_eq!(sorted_titles(&payload), vec!["Fallback Serves This Workspace"], "server on the fallback port must serve this workspace's tasks: {payload}");

    assert!(exit.success());
    drop(holder);
}

#[test]
fn serve_explicit_default_port_is_strict_when_held() {
    let fixtures = TestFixtures::new();

    let holder = TcpListener::bind(("127.0.0.1", 8080));
    if let Ok(_holder) = holder {
        // Deterministic: an explicit --port 8080 is a configured port, not
        // the implicit default, so it must fail exactly like any other held
        // port instead of moving.
        let output = Command::new(crate::common::lotar_bin())
            .current_dir(fixtures.temp_dir.path())
            .env_remove("LOTAR_TASKS_DIR")
            .env_remove("LOTAR_PORT")
            .env_remove("LOTAR_SERVER_PORT")
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .env("LOTAR_TEST_SILENT", "1")
            .args(["serve", "--host", "127.0.0.1", "--port", "8080"])
            .output()
            .expect("run serve with explicit 8080 against a held port");

        assert!(!output.status.success(), "explicit --port 8080 must not fall back");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stdout.contains("URL: http"), "no readiness banner may precede a failed bind: {stdout}");
        assert!(stderr.contains("Failed to bind"), "bind failure must be reported: {stderr}");
        assert!(!stderr.contains("serving on port"), "no fallback notice for an explicit port: {stderr}");
    } else {
        // Foreign holder: keep the assertion honest — the explicit port must
        // either fail strictly or bind 8080 itself (holder released). It
        // must never silently move to another port.
        match try_spawn_serve(fixtures.temp_dir.path(), &["serve", "--host", "127.0.0.1", "--port", "8080"]) {
            ServeStart::Ready(mut serve) => {
                assert_eq!(serve.port, 8080, "explicit 8080 must bind exactly 8080, never move");
                assert!(!serve.stderr_snapshot().contains("serving on port"), "no fallback notice for an explicit port");
                assert!(serve.stop().success());
            }
            ServeStart::Failed { stderr, stdout, .. } => {
                assert!(stderr.contains("Failed to bind"), "strict failure must report the bind error: {stderr}");
                assert!(
                    !stdout.contains("URL: http") && !stderr.contains("serving on port"),
                    "no banner, no fallback notice for an explicit port: {stdout} / {stderr}"
                );
            }
        }
    }
}

pub(super) const HUB_ARGS: &[&str] = &["serve", "--host", "127.0.0.1", "--port", "0"];
pub(super) const HUB_CONFIG: &str = "repos:\n  second: ../second\n  alias: ../second/.tasks\nserver:\n  serve: [second, alias]\n  public_url: https://hub.example.test\nagents:\n  quick:\n    runner: command\n    command: 'true'\n";
const JOB_HEADER: &str = r#"{"type":"header","job_id":"job-hub-remote","ticket_id":"SECOND-1","runner":"command","created_at":"2026-12-02T10:00:00Z"}"#;
const AT: &str = "2026-12-02T10:00:00Z";

pub(super) fn hub_workspace() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let primary = temp.path().join("primary");
    let second = temp.path().join("second");
    let a = primary.join(".tasks/FIRST");
    let b = second.join(".tasks/SECOND");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(primary.join(".tasks/config.yml"), HUB_CONFIG).unwrap();
    std::fs::write(
        second.join(".tasks/config.yml"),
        "server:\n  public_url: https://repo.example.test\nagents:\n  quick:\n    runner: command\n    command: 'true'\n",
    )
    .unwrap();
    std::fs::write(b.join("config.yml"), "project:\n  name: Second repo\nissue:\n  states: [Todo, Shipped]\n  done_states: [Shipped]\n").unwrap();
    write_hub_task(&a.join("1.yml"), "Zulu local", "Todo");
    write_hub_task(&b.join("1.yml"), "Alpha external", "Shipped");
    (temp, primary, second)
}

fn write_hub_task(path: &std::path::Path, title: &str, status: &str) {
    std::fs::write(path, format!("title: {title}\nstatus: {status}\npriority: Medium\ntype: Feature\ntags: [{status}]\ncreated: {AT}\nmodified: {AT}\n"))
        .unwrap();
}

pub(super) fn hub_json(serve: &ServeChild, method: &str, path: &str, payload: Option<&str>, expected: u16) -> serde_json::Value {
    let (status, body) = serve.http_request(method, path, payload);
    assert_eq!(status, expected, "{method} {path}: {}", String::from_utf8_lossy(&body));
    serde_json::from_slice(&body).unwrap()
}

#[test]
fn hub_routes_reads_and_refuses_writes_across_folders() {
    let (_temp, primary, second) = hub_workspace();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let get = |path, status| hub_json(&serve, "GET", path, None, status);
    let first = get("/api/tasks/list?sort_by=title&order=asc&limit=1", 200);
    let next = get("/api/tasks/list?sort_by=title&order=asc&limit=1&offset=1", 200);
    assert_eq!(first["data"]["total"], 2);
    assert_eq!(first["data"]["tasks"][0]["id"], "SECOND-1");
    assert_eq!(first["data"]["tasks"][0]["url"], "https://hub.example.test/task/SECOND-1");
    assert_eq!(next["data"]["tasks"][0]["id"], "FIRST-1");
    assert_eq!(get("/api/tasks/suggest?q=SECOND-1&limit=1", 200)["data"][0]["id"], "SECOND-1");
    assert_eq!(get("/api/tasks/values", 200)["data"]["tags"], serde_json::json!(["Shipped", "Todo"]));
    let projects = get("/api/projects/list", 200);
    assert_eq!(projects["data"]["total"], 2);
    assert_eq!(projects["data"]["projects"][1]["name"], "Second repo");
    // The UI names the folder that requests without a project act on (DEV-1580).
    let branding = get("/api/branding", 200);
    assert_eq!((&branding["data"]["hub"], &branding["data"]["repository"]), (&serde_json::json!(true), &serde_json::json!("primary")));
    let task = get("/api/tasks/get?id=SECOND-1", 200);
    assert_eq!(task["data"]["status"], "Shipped");
    assert_eq!(task["data"]["url"], "https://hub.example.test/task/SECOND-1");
    assert_eq!(get("/api/projects/stats?project=SECOND", 200)["data"]["done_count"], 1);
    assert_eq!(get("/api/config/show?project=SECOND", 200)["data"]["effective_done_states"], serde_json::json!(["Shipped"]));
    let filtered = get("/api/tasks/list?project=SECOND&status=Shipped", 200);
    assert_eq!(filtered["data"]["tasks"][0]["id"], "SECOND-1");
    get("/api/tasks/get?id=1", 400);

    let file = second.join(".tasks/SECOND/1.yml");
    let original = std::fs::read(&file).unwrap();
    for (path, payload) in
        [("/api/tasks/move?project=FIRST", r#"{"id":"FIRST-1","project":"SECOND"}"#), ("/api/sprints/add", r#"{"sprint":"1","tasks":["SECOND-1"]}"#)]
    {
        let rejected = hub_json(&serve, "POST", path, Some(payload), 400);
        assert_eq!(rejected["error"]["code"], "CROSS_FOLDER", "{path}");
    }
    // `second` and `alias` both hold SECOND, so its plain ID names neither (DEV-1543).
    let link = |target: &str| format!(r#"{{"source":"FIRST-1","target":"{target}","kind":"related","operation":"add"}}"#);
    let ambiguous = hub_json(&serve, "POST", "/api/relationships/mutate", Some(&link("SECOND-1")), 400);
    assert!(ambiguous["error"]["message"].as_str().unwrap().contains("name a ticket in another repo as <repo>:<ID>"), "{ambiguous}");
    let linked = hub_json(&serve, "POST", "/api/relationships/mutate", Some(&link("second:SECOND-1")), 200);
    assert_eq!(linked["data"]["changed_tasks"], serde_json::json!(["FIRST-1"]));
    assert_eq!(std::fs::read(&file).unwrap(), original);
    assert!(serve.stop().success());
}

/// An exclusion one served folder doesn't know excludes nothing there: the board's open query
/// (`-status:Shipped`, a done status only SECOND has) keeps FIRST's tickets (DEV-1448).
#[test]
fn hub_exclusion_of_a_status_one_folder_lacks_keeps_that_folders_tickets() {
    let (_temp, primary, _second) = hub_workspace();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let open = hub_json(&serve, "GET", "/api/tasks/list?query=-status%3AShipped", None, 200);
    assert_eq!(open["data"]["total"], 1, "{open}");
    assert_eq!(open["data"]["tasks"][0]["id"], "FIRST-1");
    let not_todo = hub_json(&serve, "GET", "/api/tasks/list?query=-status%3ATodo", None, 200);
    assert_eq!(not_todo["data"]["tasks"][0]["id"], "SECOND-1");
    assert_eq!(not_todo["data"]["total"], 1, "{not_todo}");
    // One no folder knows excludes nothing either (DEV-1776).
    let all = hub_json(&serve, "GET", "/api/tasks/list?query=-status%3ABogus", None, 200);
    assert_eq!(all["data"]["total"], 2, "{all}");
    assert!(serve.stop().success());
}

/// A status only FIRST knows, excluding a done status only SECOND knows: SECOND's refusal of the status doesn't
/// hide that it knows the exclusion, so FIRST still answers instead of a 400 (DEV-1448 review).
#[test]
fn hub_exclusion_counts_for_a_folder_the_positive_filters_skip() {
    let (_temp, primary, _second) = hub_workspace();
    std::fs::write(primary.join(".tasks/FIRST/config.yml"), "issue:\n  states: [Todo, HelpNeeded, Done]\n  done_states: [Done]\n").unwrap();
    write_hub_task(&primary.join(".tasks/FIRST/2.yml"), "Help local", "HelpNeeded");
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let help = hub_json(&serve, "GET", "/api/tasks/list?status=HelpNeeded&query=-status%3ADone%20-status%3AShipped", None, 200);
    assert_eq!(help["data"]["total"], 1, "{help}");
    assert_eq!(help["data"]["tasks"][0]["id"], "FIRST-2");
    let unknown = hub_json(&serve, "GET", "/api/tasks/list?status=HelpNeeded&query=-status%3ABogus", None, 200);
    assert_eq!(unknown["data"]["total"], 1, "{unknown}");
    assert!(serve.stop().success());
}

/// Of `status=A,B`, a folder that knows only one value still lists its tickets with that one (DEV-1583).
#[test]
fn hub_status_list_counts_per_folder_for_the_values_it_knows() {
    let (_temp, primary, _second) = hub_workspace();
    std::fs::write(primary.join(".tasks/FIRST/config.yml"), "issue:\n  states: [Todo, HelpNeeded]\n").unwrap();
    write_hub_task(&primary.join(".tasks/FIRST/2.yml"), "Help local", "HelpNeeded");
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let both = hub_json(&serve, "GET", "/api/tasks/list?status=HelpNeeded,Shipped&sort_by=title&order=asc", None, 200);
    assert_eq!(both["data"]["total"], 2, "{both}");
    assert_eq!((&both["data"]["tasks"][0]["id"], &both["data"]["tasks"][1]["id"]), (&"SECOND-1".into(), &"FIRST-2".into()));
    hub_json(&serve, "GET", "/api/tasks/list?status=HelpNeeded,Bogus", None, 400);
    assert!(serve.stop().success());
}

/// `?folder=` sends sprint and release writes to that served folder's
/// records, as the CLI there does; tickets of another folder are refused
/// with or without it (DEV-1425, DEV-1460).
#[test]
fn hub_folder_selector_sends_sprint_and_release_writes_to_that_folder() {
    let (_temp, primary, second) = hub_workspace();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let folder = second.join(".tasks").canonicalize().unwrap();
    let selector = format!("?folder={}", folder.display());
    hub_json(&serve, "POST", &format!("/api/sprints/create{selector}"), Some(r#"{"label":"One"}"#), 200);
    hub_json(&serve, "POST", &format!("/api/releases/create{selector}"), Some(r#"{"version":"1.0.0"}"#), 200);
    for dir in ["@sprints", "@releases"] {
        assert!(second.join(".tasks").join(dir).read_dir().is_ok_and(|mut entries| entries.next().is_some()), "{dir} missing in the served folder");
        assert!(!primary.join(".tasks").join(dir).exists(), "{dir} written on the hub");
    }
    let added = hub_json(&serve, "POST", &format!("/api/releases/add{selector}"), Some(r#"{"release":"1.0.0","tasks":["SECOND-1"]}"#), 200);
    assert_eq!(added["data"]["modified"], serde_json::json!(["SECOND-1"]), "{added}");
    let before = std::fs::read(second.join(".tasks/SECOND/1.yml")).unwrap();
    for (route, payload) in [
        (format!("/api/releases/add{selector}"), r#"{"release":"1.0.0","tasks":["FIRST-1","SECOND-1"]}"#),
        (format!("/api/releases/add{selector}"), r#"{"release":"1.0.0","tasks":["FIRST-1"]}"#),
        ("/api/releases/add".to_string(), r#"{"release":"1.0.0","tasks":["SECOND-1"]}"#),
    ] {
        let rejected = hub_json(&serve, "POST", &route, Some(payload), 400);
        assert_eq!(rejected["error"]["code"], "CROSS_FOLDER", "{route} {payload}");
    }
    assert_eq!(std::fs::read(second.join(".tasks/SECOND/1.yml")).unwrap(), before);
    assert!(!std::fs::read_to_string(primary.join(".tasks/FIRST/1.yml")).unwrap().contains("releases:"));
    let sprints = hub_json(&serve, "GET", "/api/sprints/list", None, 200);
    assert_eq!(sprints["data"]["sprints"][0]["folder"], serde_json::json!(folder), "the hub lists the served folder's sprint: {sprints}");
    assert!(serve.stop().success());
}

/// A project-scoped relationship repair keeps its routing: an unrelated
/// `?folder=` doesn't make the hub refuse it (DEV-1426).
#[test]
fn hub_scoped_relationship_repair_ignores_an_unused_folder_selector() {
    let (_temp, primary, _second) = hub_workspace();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let preview = hub_json(&serve, "POST", "/api/relationships/repair?project=SECOND", Some(r#"{"project":"SECOND"}"#), 200);
    let revision = preview["data"]["revision"].as_str().expect("a revision");
    let apply = format!(r#"{{"project":"SECOND","apply":true,"revision":"{revision}"}}"#);
    let applied = hub_json(&serve, "POST", "/api/relationships/repair?project=SECOND&folder=unused", Some(&apply), 200);
    assert_eq!(applied["data"]["applied"], true, "{applied}");
    assert!(serve.stop().success());
}

/// A ticket's trace on a hub follows a child into another served folder, and a ticket it can't read is an
/// error the page can retry, not an empty trace (DEV-1360).
#[test]
fn hub_job_trace_follows_children_across_folders() {
    let (_temp, primary, second) = hub_workspace();
    let epic = primary.join(".tasks/FIRST/1.yml");
    let yaml = std::fs::read_to_string(&epic).unwrap();
    std::fs::write(&epic, format!("{yaml}relationships:\n  children:\n  - second:SECOND-1\n")).unwrap();
    std::fs::write(primary.join(".tasks/FIRST/2.yml"), "title: [unclosed\n").unwrap();
    let logs = second.join(".tasks/@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(logs.join("job-hub-remote.jsonl"), format!("{JOB_HEADER}\n")).unwrap();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let get = |path, status| hub_json(&serve, "GET", path, None, status);
    let trace = get("/api/jobs?ticket_id=FIRST-1&children=true", 200);
    assert_eq!(trace["data"]["jobs"].as_array().map(Vec::len), Some(1), "{trace}");
    assert_eq!(trace["data"]["jobs"][0]["id"], "job-hub-remote", "{trace}");
    let own = get("/api/jobs?ticket_id=FIRST-1", 200);
    assert_eq!(own["data"]["jobs"], serde_json::json!([]), "without children only the epic's own jobs: {own}");
    let broken = get("/api/jobs?ticket_id=FIRST-2&children=true", 500);
    assert!(broken["error"]["message"].as_str().is_some_and(|message| message.contains("FIRST-2")), "{broken}");
    assert!(serve.stop().success());
}

/// The add-reference dialog's file suggestions and snippet come from the ticket's repository (DEV-1148).
#[test]
fn hub_reference_files_and_snippets_come_from_the_projects_repository() {
    let (_temp, primary, second) = hub_workspace();
    for (root, name) in [(&primary, "first"), (&second, "second")] {
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), format!("fn {name}() {{}}\n")).unwrap();
        std::fs::write(root.join(format!("src/{name}_only.rs")), "").unwrap();
    }
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let get = |path: &str| hub_json(&serve, "GET", path, None, 200);
    for (project, name, other) in [("FIRST", "first", "second"), ("SECOND", "second", "first")] {
        let files = get(&format!("/api/references/files?q=src&project={project}"))["data"].to_string();
        assert!(files.contains(&format!("src/{name}_only.rs")) && !files.contains(other), "{project}: {files}");
        let snippet = get(&format!("/api/references/snippet?code=src/lib.rs%231&project={project}"));
        assert_eq!(snippet["data"]["lines"][0]["text"], format!("fn {name}() {{}}"), "{project}");
    }
    assert!(serve.stop().success());
}

/// Writes go to the folder that holds the ticket, with its config (DEV-1029).
#[test]
fn hub_writes_land_in_the_folder_that_holds_the_ticket() {
    let (_temp, primary, second) = hub_workspace();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let post = |path, payload: &str| hub_json(&serve, "POST", path, Some(payload), 200);
    let get = |path| hub_json(&serve, "GET", path, None, 200);

    post("/api/tasks/update", r#"{"id":"SECOND-1","title":"changed"}"#);
    assert!(std::fs::read_to_string(second.join(".tasks/SECOND/1.yml")).unwrap().contains("title: changed"));
    // The second folder's own states: Todo is valid there, Done is not.
    post("/api/tasks/status", r#"{"id":"SECOND-1","status":"Todo"}"#);
    let (status, body) = serve.http_request("POST", "/api/tasks/status", Some(r#"{"id":"SECOND-1","status":"Done"}"#));
    assert_eq!(status, 400, "{}", String::from_utf8_lossy(&body));
    // The page's ?project= filter does not move a new ticket out of the body's project.
    let added = hub_json(&serve, "POST", "/api/tasks/add?project=FIRST", Some(r#"{"project":"SECOND","title":"new in second"}"#), 201);
    assert_eq!(added["data"]["id"], "SECOND-2");
    assert!(second.join(".tasks/SECOND/2.yml").exists());
    assert!(!primary.join(".tasks/SECOND").exists());
    post("/api/tasks/comment", r#"{"id":"SECOND-2","text":"hello from the hub"}"#);
    post("/api/relationships/mutate", r#"{"source":"SECOND-2","target":"SECOND-1","kind":"depends_on","operation":"add"}"#);
    let uploaded = post("/api/tasks/attachments/upload", r#"{"id":"SECOND-2","filename":"note.txt","content_base64":"aGk="}"#);
    assert_eq!(uploaded["data"]["attached"], true);
    let task = get("/api/tasks/get?id=SECOND-2");
    assert_eq!(task["data"]["comments"][0]["text"], "hello from the hub");
    assert_eq!(task["data"]["relationships"]["depends_on"][0], "SECOND-1");
    assert_eq!(task["data"]["references"].as_array().unwrap().len(), 1, "{task}");
    assert!(std::fs::read_dir(second.join(".tasks/@attachments")).is_ok_and(|mut dir| dir.next().is_some()), "the blob lives in the ticket's folder");
    assert!(!primary.join(".tasks/@attachments").exists());
    post("/api/tasks/delete", r#"{"id":"SECOND-2"}"#);
    hub_json(&serve, "GET", "/api/tasks/get?id=SECOND-2", None, 404);
    // The server's own folder still takes its writes.
    post("/api/tasks/update", r#"{"id":"FIRST-1","title":"changed"}"#);
    assert_eq!(get("/api/tasks/get?id=FIRST-1")["data"]["title"], "changed");
    assert!(serve.stop().success());
}

/// A served folder's change runs the instance's shared rules and that
/// folder's own, under its own trust (DEV-1029, DEV-1031).
#[test]
fn hub_writes_run_the_folders_own_rules_and_trust() {
    let (temp, primary, second) = hub_workspace();
    let rule = |name: &str| {
        format!(
            "automation:\n  rules:\n    - name: {name}\n      when:\n        status: Todo\n      on:\n        updated:\n          add:\n            tags: [{name}]\n          run: \"touch {name}-ran\"\n"
        )
    };
    std::fs::write(primary.join(".tasks/automation.yml"), rule("primary-rule")).unwrap();
    std::fs::write(second.join(".tasks/automation.yml"), rule("second-rule")).unwrap();
    let trust_file = temp.path().join("trust.yml");
    let untrusted = |cmd: &mut Command| {
        cmd.env_remove("LOTAR_TRUST_ALL").env("LOTAR_TRUST_FILE", &trust_file);
    };
    let mut trust = Command::new(common::lotar_bin());
    trust.current_dir(&primary).env_remove("LOTAR_TASKS_DIR").env("LOTAR_IGNORE_HOME_CONFIG", "1").arg("trust");
    untrusted(&mut trust);
    let output = trust.output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&primary, HUB_ARGS, untrusted) else {
        panic!("hub did not start");
    };
    let post = |payload: &str| hub_json(&serve, "POST", "/api/tasks/status", Some(payload), 200);
    let get = |id: &str| hub_json(&serve, "GET", &format!("/api/tasks/get?id={id}"), None, 200)["data"].clone();

    post(r#"{"id":"SECOND-1","status":"Todo"}"#);
    let task = get("SECOND-1");
    assert_eq!(task["tags"], serde_json::json!(["Shipped", "primary-rule", "second-rule"]), "the shared rule, then the folder's own: {task}");
    let timeline = hub_json(&serve, "GET", "/api/tasks/timeline?id=SECOND-1", None, 200).to_string();
    assert!(timeline.contains("Automation rule 'second-rule' skipped on SECOND-1"), "{timeline}");
    assert!(timeline.contains("Automation rule 'primary-rule' skipped on SECOND-1"), "{timeline}");
    assert!(!second.join("second-rule-ran").exists(), "the untrusted folder's run must not start");
    assert!(!second.join("primary-rule-ran").exists(), "nor the shared rule's run in it");

    post(r#"{"id":"FIRST-1","status":"InProgress"}"#);
    post(r#"{"id":"FIRST-1","status":"Todo"}"#);
    assert_eq!(get("FIRST-1")["tags"], serde_json::json!(["Todo", "primary-rule"]));
    assert!(primary.join("primary-rule-ran").exists(), "the trusted folder's run starts in its own repository");
    assert!(serve.stop().success());
}

/// A ticket that depends on a served folder's ticket as `repo:ID` gets its
/// folder's `unblocked` rule once that one is done through the hub (DEV-1145).
#[test]
fn hub_fires_unblocked_for_a_prerequisite_in_another_served_folder() {
    let (_temp, primary, second) = hub_workspace();
    std::fs::write(
        primary.join(".tasks/FIRST/2.yml"),
        format!(
            "title: Waits\nstatus: Blocked\npriority: Medium\ntype: Feature\nrelationships:\n  depends_on: ['second:SECOND-1']\ncreated: {AT}\nmodified: {AT}\n"
        ),
    )
    .unwrap();
    std::fs::write(primary.join(".tasks/FIRST/config.yml"), "issue:\n  states: [Todo, Blocked, InProgress, Done]\n").unwrap();
    std::fs::write(
        primary.join(".tasks/automation.yml"),
        "automation:\n  rules:\n    - name: Prerequisites done\n      when:\n        status: Blocked\n      on:\n        unblocked:\n          set:\n            status: InProgress\n          comment: \"Waited for ${{unblocked.by}}\"\n",
    )
    .unwrap();
    std::fs::write(
        second.join(".tasks/SECOND/1.yml"),
        format!("title: Prerequisite\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: {AT}\nmodified: {AT}\n"),
    )
    .unwrap();
    let mut serve = spawn_serve(&primary, HUB_ARGS);

    hub_json(&serve, "POST", "/api/tasks/status", Some(r#"{"id":"SECOND-1","status":"Shipped"}"#), 200);
    let waiting = hub_json(&serve, "GET", "/api/tasks/get?id=FIRST-2", None, 200)["data"].clone();
    assert_eq!(waiting["status"], "InProgress", "{waiting}");
    assert_eq!(waiting["comments"][0]["text"], "Waited for second:SECOND-1 (Prerequisite)", "{waiting}");
    assert!(serve.stop().success());
}

/// The served repository's worktree settings and a `fix` agent that writes
/// where it ran into `seen`; both repositories are git repositories.
fn hub_job_workspace() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    common::require_git();
    let (temp, primary, second) = hub_workspace();
    let worktrees = temp.path().join("worktrees");
    let seen = temp.path().join("seen");
    std::fs::write(
        second.join(".tasks/config.yml"),
        format!(
            "agent:\n  worktree:\n    enabled: true\n    dir: '{}'\nagents:\n  fix:\n    runner: command\n    command: sh\n    args: [-c, 'git rev-parse --show-toplevel > \"{}\"; git branch --show-current >> \"{}\"']\n",
            worktrees.display(),
            seen.display(),
            seen.display()
        ),
    )
    .unwrap();
    for repo in [&primary, &second] {
        init_repo(repo);
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-qm", "Initial commit"]);
    }
    (temp, primary, second, worktrees)
}

fn await_job_end(serve: &ServeChild, id: &str) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let (status, body) = serve.get(&format!("/api/jobs/get?id={id}"));
        if status == 200 {
            let job = serde_json::from_slice::<serde_json::Value>(&body).unwrap()["data"]["job"].clone();
            if matches!(job["status"].as_str(), Some("completed" | "failed" | "cancelled")) {
                return job;
            }
        }
        assert!(Instant::now() < deadline, "job {id} did not end: {status} {}", String::from_utf8_lossy(&body));
        thread::sleep(Duration::from_millis(100));
    }
}

fn assert_ran_in_second_worktree(temp: &std::path::Path, primary: &std::path::Path, second: &std::path::Path, worktrees: &std::path::Path, id: &str) {
    let seen = std::fs::read_to_string(temp.join("seen")).unwrap();
    let mut lines = seen.lines();
    let top = std::path::PathBuf::from(lines.next().unwrap()).canonicalize().unwrap();
    assert!(top.starts_with(worktrees.canonicalize().unwrap()), "{seen}");
    assert_eq!(lines.next(), Some("agent/SECOND-1"), "{seen}");
    assert!(!git(second, &["branch", "--list", "agent/SECOND-1"]).is_empty(), "the branch is in the ticket's repository");
    assert!(git(primary, &["branch", "--list", "agent/SECOND-1"]).is_empty(), "the server's own repository gets no branch");
    assert!(second.join(".tasks/@agent-logs").join(format!("{id}.jsonl")).exists(), "the job log stays in the ticket's folder");
}

/// A job for a served folder's ticket runs in a worktree of that folder's repository (DEV-1029).
#[test]
#[cfg(unix)]
fn hub_job_runs_in_a_worktree_of_the_tickets_repository() {
    let (temp, primary, second, worktrees) = hub_job_workspace();
    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&primary, HUB_ARGS, |cmd| {
        cmd.env("LOTAR_AGENT_QUEUE_DIR", temp.path().join("queue"));
    }) else {
        panic!("hub did not start");
    };
    let started = hub_json(&serve, "POST", "/api/jobs", Some(r#"{"ticket_id":"SECOND-1","prompt":"go","agent":"fix"}"#), 201);
    let id = started["data"]["job"]["id"].as_str().unwrap().to_string();
    assert_eq!(await_job_end(&serve, &id)["status"], "completed");
    assert_ran_in_second_worktree(temp.path(), &primary, &second, &worktrees, &id);
    assert!(serve.stop().success());
}

/// A served folder's merge job merges in that folder's repository, with its
/// pending ticket changes amended into the merge commit (DEV-1145).
#[test]
#[cfg(unix)]
fn hub_merge_lands_in_the_served_folders_repository() {
    let (temp, primary, second, worktrees) = hub_job_workspace();
    let config = second.join(".tasks/config.yml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text = text
        .replace("agents:\n", "  merge:\n    checks: ['test -f feature.txt']\n    push: true\nagents:\n  merge:\n    runner: command\n    command: 'false'\n");
    std::fs::write(&config, text).unwrap();
    git(&second, &["add", "-A"]);
    git(&second, &["commit", "-qm", "Merge settings"]);
    let main = git(&second, &["symbolic-ref", "--short", "HEAD"]);
    let remote = temp.path().join("origin.git");
    git(temp.path(), &["init", "-q", "--bare", &remote.to_string_lossy()]);
    git(&second, &["remote", "add", "origin", &remote.to_string_lossy()]);
    git(&second, &["push", "-q", "-u", "origin", &main]);
    let fix = worktrees.join("fix");
    git(&second, &["worktree", "add", "-q", "-b", "agent/SECOND-1", &fix.to_string_lossy()]);
    std::fs::write(fix.join("feature.txt"), "feature\n").unwrap();
    git(&fix, &["add", "feature.txt"]);
    git(&fix, &["commit", "-qm", "SECOND-1 Alpha external"]);
    write_hub_task(&second.join(".tasks/SECOND/2.yml"), "Pending ticket", "Todo");
    let primary_head = git(&primary, &["rev-parse", "HEAD"]);

    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&primary, HUB_ARGS, |cmd| {
        cmd.env("LOTAR_AGENT_QUEUE_DIR", temp.path().join("queue"));
    }) else {
        panic!("hub did not start");
    };
    let started = hub_json(&serve, "POST", "/api/jobs", Some(r#"{"ticket_id":"SECOND-1","prompt":"merge","agent":"merge"}"#), 201);
    let id = started["data"]["job"]["id"].as_str().unwrap().to_string();
    let job = await_job_end(&serve, &id);
    assert!(serve.stop().success());

    assert_eq!(job["status"], "completed", "{job}");
    let files = git(&second, &["show", "--name-only", "--format=", "HEAD"]);
    assert!(files.lines().any(|file| file == "feature.txt"), "the fix landed on the served repository's main: {files}");
    assert!(files.lines().any(|file| file == ".tasks/SECOND/2.yml"), "the pending ticket change is amended into the merge commit: {files}");
    assert_eq!(git(&remote, &["rev-parse", &main]), git(&second, &["rev-parse", "HEAD"]), "the served repository's main is pushed");
    assert_eq!(git(&primary, &["rev-parse", "HEAD"]), primary_head, "the server's own repository is untouched");
}

/// The server starts what waits in a served folder's queue when it starts (DEV-1029).
#[test]
#[cfg(unix)]
fn hub_starts_a_served_folders_waiting_queue() {
    let (temp, primary, second, worktrees) = hub_job_workspace();
    let queue = temp.path().join("queue");
    let mut enqueue = Command::new(common::lotar_bin());
    enqueue
        .current_dir(&second)
        .env("LOTAR_TASKS_DIR", second.join(".tasks"))
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_AGENT_QUEUE_DIR", &queue)
        .env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1")
        .args(["agent", "run", "SECOND-1", "go", "--agent", "fix"]);
    let output = enqueue.output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    // The worker the server starts for the served folder runs the job.
    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&primary, HUB_ARGS, |cmd| {
        cmd.env("LOTAR_AGENT_QUEUE_DIR", &queue).env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER");
    }) else {
        panic!("hub did not start");
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    let id = loop {
        let jobs = hub_json(&serve, "GET", "/api/jobs?ticket_id=SECOND-1", None, 200);
        if let Some(id) = jobs["data"]["jobs"][0]["id"].as_str() {
            break id.to_string();
        }
        assert!(Instant::now() < deadline, "the queued job never started: {jobs}");
        thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(await_job_end(&serve, &id)["status"], "completed");
    assert_ran_in_second_worktree(temp.path(), &primary, &second, &worktrees, &id);
    assert!(serve.stop().success());
}

#[test]
fn hub_rejects_duplicate_prefixes_before_binding() {
    let (_temp, primary, second) = hub_workspace();
    std::fs::create_dir(second.join(".tasks/FIRST")).unwrap();
    std::fs::write(primary.join(".tasks/config.yml"), HUB_CONFIG.replace("[second, alias]", "all")).unwrap();
    let ServeStart::Failed { status, stdout, stderr } = try_spawn_serve(&primary, HUB_ARGS) else {
        panic!("hub accepted a duplicate project");
    };
    assert!(!status.success());
    assert!(!stdout.contains("URL:"), "{stdout}");
    assert!(stderr.contains("Project prefix FIRST is held by both"), "{stderr}");
    for root in [&primary, &second] {
        let tasks = root.join(".tasks").canonicalize().unwrap();
        assert!(stderr.contains(&tasks.to_string_lossy().to_string()), "{stderr}");
    }
}

/// Home config file name; `HOME` points at a temp folder in these tests.
const HOME_CONFIG: &str = ".lotar";

fn spawn_serve_with_home(cwd: &std::path::Path, home: &std::path::Path) -> ServeChild {
    match try_spawn_serve_with(cwd, HUB_ARGS, |cmd| {
        cmd.env("HOME", home).env("LOTAR_IGNORE_HOME_CONFIG", "0").env_remove("LOTAR_TEST_MODE").env_remove("RUST_TEST_THREADS");
    }) {
        ServeStart::Ready(child) => child,
        ServeStart::Failed { stdout, stderr, .. } => panic!("lotar serve failed to start\nstdout:\n{stdout}\nstderr:\n{stderr}"),
    }
}

/// DEV-1705: serve uses the `web_ui_path` `config show` prints, whichever source sets it.
#[test]
fn serve_uses_the_web_ui_path_of_every_config_source() {
    let temp = tempfile::tempdir().unwrap();
    let ui = |name: &str| {
        let dir = temp.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), format!("ui from {name}")).unwrap();
        dir.display().to_string()
    };
    let [flag, cli, env, file, home_ui] = ["flag", "cli", "env", "file", "home-ui"].map(ui);
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join(HOME_CONFIG), format!("web_ui_path: {home_ui}\n")).unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join(".tasks")).unwrap();
    let config = repo.join(".tasks/config.yml");
    std::fs::write(&config, "default:\n  project: DEMO\n").unwrap();

    let served = |env_path: Option<&str>, before: &[&str], after: &[&str]| {
        let args = [before, HUB_ARGS, after].concat();
        let start = try_spawn_serve_with(&repo, &args, |cmd| {
            cmd.env("HOME", &home).env("LOTAR_IGNORE_HOME_CONFIG", "0").env_remove("LOTAR_WEB_UI_EMBEDDED").env_remove("LOTAR_WEB_UI_PATH");
            cmd.envs(env_path.map(|path| ("LOTAR_WEB_UI_PATH", path)));
        });
        let ServeStart::Ready(mut serve) = start else { panic!("serve did not start with {args:?}") };
        let (status, body) = serve.get("/");
        serve.stop();
        assert_eq!(status, 200);
        String::from_utf8(body).unwrap()
    };
    let cli_value = format!("web_ui_path={cli}");
    let cli_args = ["--config", cli_value.as_str()];

    assert_eq!(served(None, &[], &[]), "ui from home-ui");
    std::fs::write(&config, format!("default:\n  project: DEMO\nweb_ui_path: {file}\n")).unwrap();
    assert_eq!(served(None, &[], &[]), "ui from file");
    assert_eq!(served(Some(&env), &[], &[]), "ui from env");
    assert_eq!(served(None, &cli_args, &[]), "ui from cli");
    assert_eq!(served(Some(&env), &cli_args, &[]), "ui from cli");
    assert_eq!(served(Some(&env), &cli_args, &["--web-ui-path", &flag]), "ui from flag");
}

#[test]
fn hub_server_folder_serve_wins_over_home_including_an_empty_list() {
    let (temp, primary, _second) = hub_workspace();
    let home = temp.path().join("home");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join(HOME_CONFIG), "server:\n  serve: [second]\n").unwrap();
    let total = |serve: &ServeChild| hub_json(serve, "GET", "/api/tasks/list", None, 200)["data"]["total"].clone();

    std::fs::write(primary.join(".tasks/config.yml"), "repos:\n  second: ../second\n").unwrap();
    let mut serve = spawn_serve_with_home(&primary, &home);
    assert_eq!(total(&serve), 2, "home server.serve applies when the server folder sets none");
    assert!(serve.stop().success());

    std::fs::write(primary.join(".tasks/config.yml"), "repos:\n  second: ../second\nserver:\n  serve: []\n").unwrap();
    let mut serve = spawn_serve_with_home(&primary, &home);
    assert_eq!(total(&serve), 1, "the server folder's empty list turns the home hub off");
    assert!(serve.stop().success());
}

/// DEV-1706: serve uses the `server.serve` and `repos` `config show` prints when
/// `--config` sets them, and a shell in a served folder finds the hub from its record.
#[test]
fn hub_serves_the_folders_config_overrides_select() {
    let (temp, primary, second) = hub_workspace();
    let config = primary.join(".tasks/config.yml");
    let queue = temp.path().join("queue");
    let shell = |cwd: &std::path::Path, args: &[&str]| {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(cwd).env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_INSTANCE_DIR").env("LOTAR_AGENT_QUEUE_DIR", &queue).args(args);
        String::from_utf8(cmd.assert().success().get_output().stdout.clone()).unwrap()
    };
    let total = |overrides: &[&str]| {
        let start = try_spawn_serve_with(&primary, &[overrides, HUB_ARGS].concat(), |cmd| {
            cmd.env("LOTAR_AGENT_QUEUE_DIR", &queue).env_remove("LOTAR_INSTANCE_DIR");
        });
        let ServeStart::Ready(mut serve) = start else { panic!("serve did not start with {overrides:?}") };
        let total = hub_json(&serve, "GET", "/api/tasks/list", None, 200)["data"]["total"].clone();
        assert!(serve.stop().success());
        total
    };
    let has_instance = || shell(&second, &["config", "show"]).contains("Instance config:");
    let serve_all = ["--config", "server_serve=all"];
    let registered = ["--config", "server_serve=all", "--config", "repos={second: ../second}"];

    std::fs::write(&config, "repos:\n  second: ../second\n").unwrap();
    assert_eq!(total(&[]), 1, "no selection");
    assert!(!has_instance());
    assert!(shell(&primary, &[&serve_all[..], &["config", "show", "--explain"]].concat()).contains("serve: all # (cli)"));
    assert_eq!(total(&serve_all), 2, "--config server.serve");
    assert!(has_instance(), "the record names what the hub served");
    assert_eq!(total(&[]), 1, "restarted without it");
    assert!(!has_instance(), "the hub's newer record wins over the served folder's");

    std::fs::write(&config, "").unwrap();
    assert!(shell(&primary, &[&registered[..], &["config", "show", "--explain"]].concat()).contains("repos: # (cli)\n  second: ../second"));
    assert_eq!(total(&registered), 2, "--config repos");
    assert!(has_instance());

    std::fs::write(&config, HUB_CONFIG).unwrap();
    assert_eq!(total(&["--config", "server_serve=[]"]), 1, "--config turns the folder's hub off");
    assert!(!has_instance());
}

/// DEV-1706: only the folder's own config names its instance, so `--config` can't.
#[test]
fn config_override_refuses_instance() {
    let (_temp, primary, _second) = hub_workspace();
    let mut cmd = crate::common::lotar_cmd().unwrap();
    let output = cmd.current_dir(&primary).env_remove("LOTAR_TASKS_DIR").args(["--config", "instance=../second", "config", "show"]).output().unwrap();
    assert!(!output.status.success());
    let text = [output.stdout, output.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    assert!(text.contains("'instance' counts only in the tasks folder's own config.yml"), "{text}");
}

#[test]
fn hub_unregistered_repo_name_fails_startup() {
    let (_temp, primary, _second) = hub_workspace();
    std::fs::write(primary.join(".tasks/config.yml"), "server:\n  serve: [missing]\n").unwrap();
    let ServeStart::Failed { status, stdout, stderr } = try_spawn_serve(&primary, HUB_ARGS) else {
        panic!("hub started with an unregistered repo name");
    };
    assert!(!status.success());
    assert!(!stdout.contains("URL:"), "{stdout}");
    assert!(stderr.contains("repo 'missing' is not registered"), "{stderr}");
}

#[test]
fn config_set_server_serve_is_global_only() {
    let (_temp, primary, _second) = hub_workspace();
    let config = primary.join(".tasks/config.yml");
    let set = |args: &[&str]| {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(&primary).env_remove("LOTAR_TASKS_DIR").args(["config", "set", "server.serve"]).args(args);
        cmd.output().unwrap()
    };
    let serve_value = || {
        let yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        yaml["server"]["serve"].clone()
    };
    for (value, expected) in [("all", "all"), ("second, alias", "[second, alias]"), ("[]", "[]")] {
        let out = set(&[value, "--global"]);
        assert!(out.status.success(), "{value}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(serve_value(), serde_yaml_ng::from_str::<serde_yaml_ng::Value>(expected).unwrap(), "{value}");
    }
    let refused = set(&["bad name", "--global"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("Invalid repo name 'bad name'"));

    // Like every global-only key, a project-scope set goes to the server folder's config.
    let project = set(&["all", "--project", "FIRST"]);
    assert!(project.status.success(), "{}", String::from_utf8_lossy(&project.stderr));
    assert!(String::from_utf8_lossy(&project.stdout).contains("as global configuration field"));
    assert_eq!(serve_value(), serde_yaml_ng::Value::String("all".into()));
    assert!(!primary.join(".tasks/FIRST/config.yml").exists());
}

#[track_caller]
pub(super) fn await_event(reader: &mut impl BufRead, kind: &str) -> serde_json::Value {
    next_event(reader, kind).unwrap_or_else(|problem| panic!("{problem}"))
}

/// The data of the next `kind` event, or what the stream sent instead within
/// `RESPONSE_TIMEOUT`: heartbeats keep the stream's reads from timing out.
fn next_event(reader: &mut impl BufRead, kind: &str) -> Result<serde_json::Value, String> {
    let expected = format!("event: {kind}");
    let deadline = Instant::now() + RESPONSE_TIMEOUT;
    let mut seen = String::new();
    while Instant::now() < deadline {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return Err(format!("SSE closed before {kind}; it sent:\n{seen}")),
            Ok(_) => {}
            Err(error) => return Err(format!("no {kind}: {error}; the stream sent:\n{seen}")),
        }
        if line.trim_end() == expected {
            line.clear();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            return Ok(serde_json::from_str(line.strip_prefix("data: ").unwrap()).unwrap());
        }
        seen.push_str(&line);
    }
    Err(format!("no {kind} within {RESPONSE_TIMEOUT:?}; the stream sent:\n{seen}"))
}

#[test]
fn hub_serves_external_jobs_queues_and_live_changes() {
    let (temp, primary, second) = hub_workspace();
    let configure = |cmd: &mut Command| {
        cmd.env("LOTAR_AGENT_QUEUE_DIR", temp.path().join("queue"))
            .env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1")
            .env("LOTAR_SSE_READY", "1")
            .env("LOTAR_TEST_FAST_IO", "1");
    };
    for (repo, ticket, provider) in [(&primary, "FIRST-1", "claude"), (&second, "SECOND-1", "codex")] {
        // Use a separate CLI process, as the workers do. No runner is launched.
        for args in [vec!["agent", "run", ticket, "go", "--agent", "quick"], vec!["agent", "queue", "hold", provider, "--until", "2099-12-02T10:00:00Z"]] {
            let mut cmd = Command::new(common::lotar_bin());
            cmd.current_dir(repo).env("LOTAR_TASKS_DIR", repo.join(".tasks")).env("LOTAR_IGNORE_HOME_CONFIG", "1").args(args);
            configure(&mut cmd);
            let output = cmd.output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        }
    }
    let logs = second.join(".tasks/@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    let log = logs.join("job-hub-remote.jsonl");
    std::fs::write(&log, format!("{JOB_HEADER}\n")).unwrap();
    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&primary, HUB_ARGS, configure) else {
        panic!("hub did not start");
    };
    let response = hub_json(&serve, "GET", "/api/jobs", None, 200);
    let data = &response["data"];
    assert_eq!(data["jobs"][0]["project"], "SECOND");
    assert_eq!(data["queue_stats"]["queued"], 2);
    assert_eq!(data["queue"]["pending"][0]["project"], "FIRST");
    assert_eq!(data["queue"]["pending"][1]["project"], "SECOND");
    assert_eq!(data["queues"]["alias"]["queue"]["provider_holds"][0]["provider"], "codex");
    assert_eq!(data["queues"]["."]["queue"]["provider_holds"][0]["provider"], "claude");
    let job = hub_json(&serve, "GET", "/api/jobs/get?id=job-hub-remote", None, 200);
    assert_eq!(job["data"]["job"]["ticket_id"], "SECOND-1");
    // The job's controls act in its own folder (DEV-1029); this log has no runner left to stop.
    let missing = hub_json(&serve, "POST", "/api/jobs/cancel", Some(r#"{"id":"job-hub-remote"}"#), 404);
    assert_eq!(missing["error"]["code"], "NOT_FOUND");

    let mut socket = serve.connect();
    socket.set_read_timeout(Some(RESPONSE_TIMEOUT)).unwrap();
    write!(socket, "GET /api/events?ready=1&project=SECOND&kinds=agent_job_progress,task_updated HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut reader = BufReader::new(socket);
    await_event(&mut reader, "ready");
    writeln!(
        std::fs::OpenOptions::new().append(true).open(&log).unwrap(),
        "{{\"type\":\"event\",\"kind\":\"agent_job_progress\",\"at\":\"{AT}\",\"sequence\":1,\"message\":\"external progress\"}}"
    )
    .unwrap();
    let event = await_event(&mut reader, "agent_job_progress");
    assert_eq!(event["project"], "SECOND");
    assert_eq!(event["message"], "external progress");

    write_hub_task(&second.join(".tasks/SECOND/1.yml"), "Changed externally", "Shipped");
    assert_eq!(await_event(&mut reader, "task_updated")["id"], "SECOND-1");
    let added = second.join(".tasks/NEW");
    std::fs::create_dir(&added).unwrap();
    write_hub_task(&added.join("1.yml"), "New project", "Todo");
    let await_status = |path, status| {
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        loop {
            let (actual, body) = serve.get(path);
            if actual == status {
                return String::from_utf8(body).unwrap();
            }
            assert!(Instant::now() < deadline, "{path} did not reach {status}: {actual}");
            thread::sleep(Duration::from_millis(20));
        }
    };
    await_status("/api/tasks/get?id=NEW-1", 200);
    // SPRINTS is a valid prefix; only the @sprints folder holds sprints.
    let sprints = second.join(".tasks/SPRINTS");
    std::fs::create_dir(&sprints).unwrap();
    write_hub_task(&sprints.join("1.yml"), "Sprint project", "Todo");
    await_status("/api/tasks/get?id=SPRINTS-1", 200);
    let conflicting = second.join(".tasks/FIRST");
    std::fs::create_dir(&conflicting).unwrap();
    assert!(await_status("/api/tasks/list", 409).contains("Project prefix FIRST"));
    let (status, body) = serve.get("/api/events?project=FIRST");
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&body));
    std::fs::remove_dir(&conflicting).unwrap();
    await_status("/api/tasks/list", 200);
    drop(reader);
    assert!(serve.stop().success());
}

#[test]
fn hub_drops_buffered_events_when_a_collision_appears() {
    let (_temp, primary, second) = hub_workspace();
    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&primary, HUB_ARGS, |cmd| {
        cmd.env("LOTAR_SSE_READY", "1");
    }) else {
        panic!("hub did not start");
    };
    let mut socket = serve.connect();
    socket.set_read_timeout(Some(RESPONSE_TIMEOUT)).unwrap();
    write!(socket, "GET /api/events?ready=1&project=FIRST&kinds=task_updated&debounce_ms=5000 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut reader = BufReader::new(socket);
    await_event(&mut reader, "ready");
    let flush_at = Instant::now() + Duration::from_secs(5);
    hub_json(&serve, "POST", "/api/tasks/update", Some(r#"{"id":"FIRST-1","title":"buffered"}"#), 200);
    // Let the stream buffer the event: one that arrives during the collision is dropped, not buffered.
    thread::sleep(Duration::from_millis(500));
    std::fs::create_dir(second.join(".tasks/FIRST")).unwrap();
    // Every write rescans the served folders, so the hub sees the collision without a file event,
    // which can come late or never under load (DEV-1559).
    hub_json(&serve, "POST", "/api/tasks/update", Some(r#"{"id":"FIRST-1","title":"refused"}"#), 409);
    assert!(Instant::now() < flush_at, "the collision arrived after the flush; the test proves nothing");
    // Past the debounce window, the stream must stay silent (the next heartbeat is 15 s away).
    reader.get_ref().set_read_timeout(Some(flush_at - Instant::now() + Duration::from_secs(2))).unwrap();
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Err(err) => {
                assert!(matches!(err.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut), "{err}");
                break;
            }
            Ok(0) => panic!("SSE closed"),
            // The blank line that ends the ready frame, and heartbeats.
            Ok(_) if line.trim().is_empty() || line.starts_with(':') => {}
            Ok(_) => panic!("buffered event flushed during a collision: {line}"),
        }
    }
    drop(reader);
    assert!(serve.stop().success());
}

fn tree(root: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut entries = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path.clone());
                entries.push((path, Vec::new()));
            } else {
                let bytes = std::fs::read(&path).unwrap();
                entries.push((path, bytes));
            }
        }
    }
    entries.sort();
    entries
}

#[test]
fn hub_reads_create_no_files_in_an_external_folder() {
    let (_temp, primary, second) = hub_workspace();
    std::fs::remove_file(second.join(".tasks/config.yml")).unwrap();
    let before = tree(&second);
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    for path in [
        "/api/tasks/get?id=SECOND-1",
        "/api/tasks/timeline?id=SECOND-1",
        "/api/config/show?project=SECOND",
        "/api/relationships/graph?project=SECOND",
        "/api/relationships/check?project=SECOND",
        "/api/relationships/graph",
        "/api/relationships/check",
        "/api/projects/stats?project=SECOND",
    ] {
        hub_json(&serve, "GET", path, None, 200);
        assert!(tree(&second) == before, "GET {path} wrote into the external folder");
    }
    assert!(serve.stop().success());
}

#[test]
fn hub_creates_no_locks_in_a_served_folder_nested_in_its_own() {
    let (_temp, primary, _) = hub_workspace();
    // The served repo sits inside the server's workspace, so its tasks folder is also a monorepo sibling root.
    let nested = primary.join("second");
    std::fs::create_dir_all(nested.join(".tasks/SECOND")).unwrap();
    write_hub_task(&nested.join(".tasks/SECOND/1.yml"), "Alpha external", "Todo");
    write_hub_task(&primary.join(".tasks/FIRST/2.yml"), "Yankee local", "Todo");
    std::fs::write(
        primary.join(".tasks/config.yml"),
        HUB_CONFIG.replace("  second: ../second\n  alias: ../second/.tasks\n", "  second: second\n").replace("[second, alias]", "[second]"),
    )
    .unwrap();
    let before = tree(&nested);
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    for path in ["/api/relationships/check?project=FIRST", "/api/relationships/check", "/api/relationships/graph?project=FIRST", "/api/relationships/graph"] {
        hub_json(&serve, "GET", path, None, 200);
        assert!(tree(&nested) == before, "GET {path} wrote into the served folder");
    }
    let link = r#"{"source":"FIRST-1","target":"FIRST-2","kind":"related","operation":"add"}"#;
    hub_json(&serve, "POST", "/api/relationships/mutate", Some(link), 200);
    assert!(tree(&nested) == before, "a relationship write in the server's own folder wrote into the served folder");
    assert!(primary.join(".tasks/FIRST/.task.lock").exists(), "the server's own folder still gets its locks");
    assert!(serve.stop().success());
}

#[test]
fn hub_sprint_query_skips_a_nested_served_folders_tickets() {
    let (_temp, primary, _) = hub_workspace();
    // The served repo sits inside the server's workspace, so its tasks folder is also a monorepo sibling root.
    let nested = primary.join("nested");
    std::fs::create_dir_all(nested.join(".tasks/NEST")).unwrap();
    write_hub_task(&nested.join(".tasks/NEST/1.yml"), "Nest one", "Todo");
    write_hub_task(&nested.join(".tasks/NEST/2.yml"), "Nest two", "Todo");
    std::fs::write(
        primary.join(".tasks/config.yml"),
        HUB_CONFIG.replace("  second: ../second\n  alias: ../second/.tasks\n", "  nest: nested\n").replace("[second, alias]", "[nest]"),
    )
    .unwrap();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    hub_json(&serve, "POST", "/api/sprints/create", Some(r#"{"label":"One"}"#), 200);
    let nested_before = tree(&nested);
    let sprints_before = tree(&primary.join(".tasks/@sprints"));

    let rejected = hub_json(&serve, "POST", "/api/sprints/add", Some(r#"{"sprint":1,"tasks":["NEST-1"]}"#), 400);
    assert_eq!(rejected["error"]["code"], "CROSS_FOLDER");
    hub_json(&serve, "POST", "/api/sprints/add", Some(r#"{"sprint":1,"query":"NEST"}"#), 400);
    assert!(tree(&primary.join(".tasks/@sprints")) == sprints_before, "a query for the nested folder's tickets changed the hub's sprint");

    let added = hub_json(&serve, "POST", "/api/sprints/add", Some(r#"{"sprint":1,"query":"status=Todo"}"#), 200);
    assert_eq!(added["data"]["modified"], serde_json::json!(["FIRST-1"]));
    let removed = hub_json(&serve, "POST", "/api/sprints/remove", Some(r#"{"sprint":1,"query":"status=Todo"}"#), 200);
    assert_eq!(removed["data"]["modified"], serde_json::json!(["FIRST-1"]));
    assert!(tree(&nested) == nested_before, "a sprint query wrote into the served folder");
    assert!(serve.stop().success());
}

/// `lotar serve` settings for queue tests: a private queue, no worker.
fn queue_env(queue: std::path::PathBuf) -> impl Fn(&mut Command) {
    move |cmd: &mut Command| {
        cmd.env("LOTAR_AGENT_QUEUE_DIR", &queue).env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1").env("LOTAR_SSE_READY", "1").env("LOTAR_TEST_FAST_IO", "1");
    }
}

/// Run a CLI command in `repo` as a separate process, as the workers do.
fn queue_cli(repo: &std::path::Path, configure: &impl Fn(&mut Command), args: &[&str]) {
    let mut cmd = Command::new(common::lotar_bin());
    cmd.current_dir(repo).env("LOTAR_TASKS_DIR", repo.join(".tasks")).env("LOTAR_IGNORE_HOME_CONFIG", "1").args(args);
    configure(&mut cmd);
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

fn queue_events(serve: &ServeChild) -> BufReader<TcpStream> {
    let mut socket = serve.connect();
    socket.set_read_timeout(Some(RESPONSE_TIMEOUT)).unwrap();
    write!(socket, "GET /api/events?ready=1&project=FIRST&kinds=agent_queue_changed HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut reader = BufReader::new(socket);
    await_event(&mut reader, "ready");
    reader
}

#[test]
fn serve_announces_queue_changes_of_other_processes_and_hold_expiry() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join(".tasks/FIRST")).unwrap();
    std::fs::write(repo.join(".tasks/config.yml"), "agents:\n  quick:\n    runner: command\n    command: 'true'\n").unwrap();
    write_hub_task(&repo.join(".tasks/FIRST/1.yml"), "One", "Todo");
    write_hub_task(&repo.join(".tasks/FIRST/2.yml"), "Two", "Todo");
    let configure = queue_env(temp.path().join("queue"));
    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&repo, HUB_ARGS, &configure) else {
        panic!("serve did not start");
    };
    let mut reader = queue_events(&serve);
    let changed = serde_json::json!({ "repo": "." });

    queue_cli(&repo, &configure, &["agent", "run", "FIRST-1", "go", "--agent", "quick"]);
    assert_eq!(await_event(&mut reader, "agent_queue_changed"), changed);
    queue_cli(&repo, &configure, &["agent", "run", "FIRST-2", "go", "--agent", "quick"]);
    assert_eq!(await_event(&mut reader, "agent_queue_changed"), changed);
    queue_cli(&repo, &configure, &["agent", "queue", "move", "FIRST-2", "--first"]);
    assert_eq!(await_event(&mut reader, "agent_queue_changed"), changed);
    let pending = hub_json(&serve, "GET", "/api/jobs", None, 200)["data"]["queue"]["pending"].clone();
    assert_eq!(pending[0]["ticket_id"], "FIRST-2");

    // A hold that runs out changes the queue with no process writing it.
    let until = (jiff::Timestamp::now() + jiff::SignedDuration::from_secs(4)).to_string();
    queue_cli(&repo, &configure, &["agent", "queue", "hold", "claude", "--until", &until]);
    assert_eq!(await_event(&mut reader, "agent_queue_changed"), changed);
    let held = Instant::now();
    assert_eq!(await_event(&mut reader, "agent_queue_changed"), changed);
    assert!(jiff::Timestamp::now() >= until.parse::<jiff::Timestamp>().unwrap(), "announced {:?} after the hold, before its deadline", held.elapsed());

    queue_cli(&repo, &configure, &["agent", "queue", "remove", "FIRST-1"]);
    assert_eq!(await_event(&mut reader, "agent_queue_changed"), changed);
    drop(reader);
    assert!(serve.stop().success());
}

/// Every served folder reports the hub's global `agent.worktree.max_parallel_jobs`:
/// `queue_stats` counts it once, not once per folder, and none without a limit (DEV-1508).
#[test]
fn hub_jobs_count_the_global_job_limit_once() {
    let (_temp, primary, _second) = hub_workspace();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let data = hub_json(&serve, "GET", "/api/jobs", None, 200)["data"].clone();
    assert_eq!(data["queue_stats"]["max_parallel"], serde_json::Value::Null);
    assert!(serve.stop().success());

    std::fs::write(primary.join(".tasks/config.yml"), format!("{HUB_CONFIG}agent:\n  worktree:\n    max_parallel_jobs: 3\n")).unwrap();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let data = hub_json(&serve, "GET", "/api/jobs", None, 200)["data"].clone();
    let queues = data["queues"].as_object().unwrap();
    assert_eq!(queues.len(), 2, "{queues:?}");
    for (repo, folder) in queues {
        assert_eq!(folder["queue_stats"]["max_parallel"], 3, "{repo}");
    }
    assert_eq!(data["queue_stats"]["max_parallel"], 3);
    assert!(serve.stop().success());
}

/// DEV-1576: `/api/status` covered only the hub's own folder and called the
/// queue held when one provider was, and `/api/jobs` listed that hold once
/// per folder.
#[cfg(unix)]
#[test]
fn hub_job_list_and_status_feed_agree_on_running_and_waiting_jobs() {
    let (temp, primary, second) = hub_workspace();
    let held = "  held:\n    runner: codex\n";
    for folder in [&primary, &second] {
        let config = folder.join(".tasks/config.yml");
        std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + held).unwrap();
    }
    let queue = temp.path().join("queue");
    let configure = queue_env(queue.clone());
    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&primary, HUB_ARGS, &configure) else {
        panic!("hub did not start");
    };
    for (folder, ticket, until) in [(&primary, "FIRST-1", "2098-12-02T10:00:00Z"), (&second, "SECOND-1", "2099-12-02T10:00:00Z")] {
        queue_cli(folder, &configure, &["agent", "queue", "hold", "codex", "--until", until]);
        queue_cli(folder, &configure, &["agent", "run", ticket, "go", "--agent", "held"]);
    }
    // One job runs in the served folder, in this test's process.
    // SAFETY: nextest runs each test in its own process.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", &queue) };
    let record = serde_json::from_value(serde_json::json!({
        "job_id": "job-second", "ticket_id": "SECOND-2", "runner": "command",
        "owner_pid": std::process::id(), "child_pid": 0, "started_at": AT,
    }))
    .unwrap();
    write_hub_task(&second.join(".tasks/SECOND/2.yml"), "Runs elsewhere", "Todo");
    lotar::services::agent_active_jobs::register(&second.join(".tasks"), &record);

    let jobs = hub_json(&serve, "GET", "/api/jobs", None, 200)["data"].clone();
    let status = hub_json(&serve, "GET", "/api/status", None, 200)["data"].clone();
    assert_eq!((&jobs["queue_stats"]["running"], &jobs["queue_stats"]["queued"]), (&1.into(), &2.into()), "{jobs}");
    let running: Vec<_> = status["running"].as_array().unwrap().iter().map(|job| (job["ticket_id"].as_str(), job["title"].as_str())).collect();
    assert_eq!(running, [(Some("SECOND-2"), Some("Runs elsewhere"))]);
    assert_eq!(status["queue"]["count"], 2);
    let waiting: Vec<_> = status["queue"]["entries"].as_array().unwrap().iter().map(|entry| entry["ticket_id"].as_str().unwrap()).collect();
    assert_eq!(waiting, ["FIRST-1", "SECOND-1"]);
    assert_eq!(status["queue"]["held"], false, "one provider is held, not the queue: {}", status["queue"]);

    // A message or an answer goes to the served folder that holds the job (DEV-2175).
    for (route, body) in [("message", r#"{"id":"job-second","message":"hi"}"#), ("answer", r#"{"id":"job-second","request":"p1","option":"allow"}"#)] {
        let refused = hub_json(&serve, "POST", &format!("/api/jobs/{route}"), Some(body), 400);
        assert!(refused.to_string().contains("The command runner does not take messages"), "{refused}");
    }

    let holds = jobs["queue"]["provider_holds"].as_array().unwrap();
    assert_eq!(holds.len(), 1, "{holds:?}");
    assert_eq!(holds[0]["until"], "2099-12-02T10:00:00+00:00", "the one that lasts longest");
    assert_eq!(jobs["queue"]["pauses"].as_array().unwrap().len(), 1);
    for repo in [".", "alias"] {
        assert_eq!(jobs["queues"][repo]["queue"]["provider_holds"].as_array().unwrap().len(), 1, "{repo} keeps its own");
    }
    assert!(serve.stop().success());
}

#[test]
fn hub_announces_a_queue_change_in_a_secondary_folder() {
    let (temp, primary, second) = hub_workspace();
    let configure = queue_env(temp.path().join("queue"));
    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&primary, HUB_ARGS, &configure) else {
        panic!("hub did not start");
    };
    // The project filter keeps queue events: a queue spans projects.
    let mut reader = queue_events(&serve);

    queue_cli(&second, &configure, &["agent", "queue", "hold", "codex", "--until", "2099-12-02T10:00:00Z"]);
    // Keyed as `GET /api/jobs` keys the folder's queue, without its path.
    assert_eq!(await_event(&mut reader, "agent_queue_changed"), serde_json::json!({ "repo": "alias" }));
    let queues = hub_json(&serve, "GET", "/api/jobs", None, 200)["data"]["queues"].clone();
    assert_eq!(queues["alias"]["queue"]["provider_holds"][0]["until"], "2099-12-02T10:00:00+00:00");
    queue_cli(&second, &configure, &["agent", "queue", "hold", "codex", "--until", "2098-12-02T10:00:00Z", "--reason", "moved up"]);
    assert_eq!(await_event(&mut reader, "agent_queue_changed"), serde_json::json!({ "repo": "alias" }));

    queue_cli(&primary, &configure, &["agent", "run", "FIRST-1", "go", "--agent", "quick"]);
    assert_eq!(await_event(&mut reader, "agent_queue_changed"), serde_json::json!({ "repo": "." }));
    drop(reader);
    assert!(serve.stop().success());
}

#[test]
fn serve_reads_provider_usage_and_announces_its_changes() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join(".tasks/FIRST")).unwrap();
    let queue = temp.path().join("queue");
    let configure = queue_env(queue.clone());
    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&repo, HUB_ARGS, |cmd| {
        configure(cmd);
        cmd.env_remove("CODEX_HOME");
    }) else {
        panic!("serve did not start");
    };
    // No reading yet is an empty list, not an error.
    assert_eq!(hub_json(&serve, "GET", "/api/usage", None, 200)["data"], serde_json::json!({ "readings": [] }));
    assert_eq!(hub_json(&serve, "GET", "/api/usage?provider=claude", None, 400)["error"]["code"], "INVALID_ARGUMENT");

    // The usage file is machine-wide, so the project filter keeps its event.
    let mut socket = serve.connect();
    socket.set_read_timeout(Some(RESPONSE_TIMEOUT)).unwrap();
    write!(socket, "GET /api/events?ready=1&project=FIRST&kinds=usage_changed HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut reader = BufReader::new(socket);
    await_event(&mut reader, "ready");
    let reading = serde_json::json!({
        "provider": "claude", "account": null, "window": "five_hour", "status": "allowed_warning",
        "used_percent": 81.0, "resets_at": "2099-12-02T15:00:00Z", "read_at": AT, "job_id": "job-1"
    });
    std::fs::create_dir_all(&queue).unwrap();
    std::fs::write(queue.join("usage.json"), serde_json::json!({ "readings": [reading.clone()] }).to_string()).unwrap();
    assert_eq!(await_event(&mut reader, "usage_changed"), serde_json::json!({}));
    assert_eq!(hub_json(&serve, "GET", "/api/usage", None, 200)["data"]["readings"], serde_json::json!([reading]));
    drop(reader);
    assert!(serve.stop().success());
}

pub(super) fn write_assigned_task(path: &std::path::Path, title: &str, status: &str, assignee: &str) {
    std::fs::write(path, format!("title: {title}\nstatus: {status}\nassignee: {assignee}\npriority: Medium\ntype: Feature\ncreated: {AT}\nmodified: {AT}\n"))
        .unwrap();
}

/// DEV-1480: the stream sends how many tickets in a configured waiting status
/// wait for the server's user when it opens, and again when another process
/// changes that. A project's `issue.waiting_states` replaces the global list;
/// the statuses are sample config, none is built in.
#[test]
fn serve_streams_the_count_of_tickets_waiting_for_you() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join(".tasks/FIRST")).unwrap();
    std::fs::create_dir_all(repo.join(".tasks/OTHER")).unwrap();
    std::fs::write(
        repo.join(".tasks/config.yml"),
        "default.reporter: mallox\nauto.identity: false\nissue:\n  states: [Todo, NeedsAnswer, Blocked, Done]\n  waiting_states: [NeedsAnswer]\n",
    )
    .unwrap();
    std::fs::write(repo.join(".tasks/OTHER/config.yml"), "issue:\n  waiting_states: [Blocked]\n").unwrap();
    write_assigned_task(&repo.join(".tasks/FIRST/1.yml"), "Mine", "NeedsAnswer", "mallox");
    write_assigned_task(&repo.join(".tasks/FIRST/2.yml"), "Theirs", "NeedsAnswer", "jun");
    write_assigned_task(&repo.join(".tasks/FIRST/3.yml"), "Blocked here", "Blocked", "mallox");
    write_assigned_task(&repo.join(".tasks/OTHER/1.yml"), "Asked over there", "NeedsAnswer", "mallox");
    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&repo, HUB_ARGS, |cmd| {
        cmd.env("LOTAR_SSE_READY", "1").env("LOTAR_TEST_FAST_IO", "1");
    }) else {
        panic!("serve did not start");
    };
    let mut socket = serve.connect();
    socket.set_read_timeout(Some(RESPONSE_TIMEOUT)).unwrap();
    write!(socket, "GET /api/events?ready=1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut reader = BufReader::new(socket);
    // A change written before the file watcher took its first snapshot is never announced.
    await_event(&mut reader, "ready");
    let event = |count: usize| serde_json::json!({ "assignee": "mallox", "count": count, "statuses": ["NeedsAnswer", "Blocked"] });
    let mut await_count = |step: &str, count: usize| {
        let sent = next_event(&mut reader, "waiting_for_you").unwrap_or_else(|problem| panic!("{step}: {problem}"));
        assert_eq!(sent, event(count), "{step}");
    };
    // FIRST counts NeedsAnswer, OTHER only Blocked.
    await_count("the stream opens", 1);

    // Another project, written by another process: the file watcher's event.
    write_assigned_task(&repo.join(".tasks/OTHER/1.yml"), "Asked over there", "Blocked", "mallox");
    await_count("another process sets OTHER-1 to Blocked", 2);
    write_assigned_task(&repo.join(".tasks/FIRST/1.yml"), "Mine", "Done", "mallox");
    await_count("another process sets FIRST-1 to Done", 1);
    let status = hub_json(&serve, "GET", "/api/status", None, 200);
    assert_eq!(status["data"]["waiting_count"], serde_json::json!({ "jun": 1, "mallox": 1 }), "{status}");
    // DEV-1487: the same count without the stream.
    assert_eq!(hub_json(&serve, "GET", "/api/waiting-for-you", None, 200)["data"], event(1));
    drop(reader);
    assert!(serve.stop().success());
}

/// DEV-1574: on a hub the count spans every served folder, as the board the
/// badge opens does, each folder with its own waiting statuses, and a change
/// in another folder updates it.
#[test]
fn hub_counts_the_tickets_waiting_for_you_in_every_served_folder() {
    let (_temp, primary, second) = hub_workspace();
    let config = "default.reporter: mallox\nauto.identity: false\n";
    std::fs::write(
        primary.join(".tasks/config.yml"),
        format!("{HUB_CONFIG}{config}issue:\n  states: [Todo, NeedsAnswer, Done]\n  waiting_states: [NeedsAnswer]\n"),
    )
    .unwrap();
    std::fs::write(second.join(".tasks/config.yml"), config).unwrap();
    std::fs::write(
        second.join(".tasks/SECOND/config.yml"),
        "issue:\n  states: [Todo, NeedsAnswer, AskOwner, Shipped]\n  done_states: [Shipped]\n  waiting_states: [AskOwner]\n",
    )
    .unwrap();
    write_assigned_task(&primary.join(".tasks/FIRST/1.yml"), "Mine", "NeedsAnswer", "mallox");
    write_assigned_task(&second.join(".tasks/SECOND/1.yml"), "Mine over there", "AskOwner", "'@Mallox'");
    write_assigned_task(&second.join(".tasks/SECOND/2.yml"), "Not waiting there", "NeedsAnswer", "mallox");
    write_assigned_task(&second.join(".tasks/SECOND/3.yml"), "Theirs", "AskOwner", "jun");
    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&primary, HUB_ARGS, |cmd| {
        cmd.env("LOTAR_SSE_READY", "1").env("LOTAR_TEST_FAST_IO", "1");
    }) else {
        panic!("hub did not start");
    };
    let event = |count: usize| serde_json::json!({ "assignee": "mallox", "count": count, "statuses": ["NeedsAnswer", "AskOwner"] });
    let agree = |count: usize| {
        assert_eq!(hub_json(&serve, "GET", "/api/waiting-for-you", None, 200)["data"], event(count));
        let board = hub_json(&serve, "GET", "/api/tasks/list?assignee=@me&has=waiting", None, 200);
        assert_eq!(board["data"]["total"], count, "{board}");
    };
    agree(2);

    let mut socket = serve.connect();
    socket.set_read_timeout(Some(RESPONSE_TIMEOUT)).unwrap();
    write!(socket, "GET /api/events?ready=1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut reader = BufReader::new(socket);
    await_event(&mut reader, "ready");
    assert_eq!(await_event(&mut reader, "waiting_for_you"), event(2));
    // Another process changes the other folder.
    write_assigned_task(&second.join(".tasks/SECOND/2.yml"), "Now waiting there", "AskOwner", "mallox");
    assert_eq!(await_event(&mut reader, "waiting_for_you"), event(3));
    agree(3);
    // The status feed stays this instance's own.
    let status = hub_json(&serve, "GET", "/api/status", None, 200);
    assert_eq!(status["data"]["waiting_count"], serde_json::json!({ "mallox": 1 }), "{status}");
    drop(reader);
    assert!(serve.stop().success());
}

/// DEV-1480: with `issue.waiting_states` set nowhere nothing counts as
/// waiting, whatever the statuses are called.
#[test]
fn serve_counts_no_waiting_tickets_without_configured_waiting_states() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join(".tasks/FIRST")).unwrap();
    std::fs::write(repo.join(".tasks/config.yml"), "default.reporter: mallox\nauto.identity: false\nissue:\n  states: [Todo, HelpNeeded, Done]\n").unwrap();
    write_assigned_task(&repo.join(".tasks/FIRST/1.yml"), "Mine", "HelpNeeded", "mallox");
    let ServeStart::Ready(mut serve) = try_spawn_serve_with(&repo, HUB_ARGS, |_| {}) else {
        panic!("serve did not start");
    };
    let mut socket = serve.connect();
    socket.set_read_timeout(Some(RESPONSE_TIMEOUT)).unwrap();
    write!(socket, "GET /api/events HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut reader = BufReader::new(socket);
    assert_eq!(await_event(&mut reader, "waiting_for_you"), serde_json::json!({ "assignee": "mallox", "count": 0, "statuses": [] }));
    let status = hub_json(&serve, "GET", "/api/status", None, 200);
    assert_eq!(status["data"]["waiting_count"], serde_json::json!({}), "{status}");
    assert_eq!(hub_json(&serve, "GET", "/api/waiting-for-you", None, 200)["data"], serde_json::json!({ "assignee": "mallox", "count": 0, "statuses": [] }));
    drop(reader);
    assert!(serve.stop().success());
}
