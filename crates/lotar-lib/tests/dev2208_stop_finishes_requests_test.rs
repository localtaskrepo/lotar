//! DEV-2208: a stopping `lotar serve` finishes the requests it accepted
//! before it exits. A write it no longer accepts goes to the files, and one
//! whose connection breaks after it was sent fails with a message that says
//! it may have been saved.
#![cfg(unix)]

use crate::common::TestFixtures;
use crate::common::cli::{Run, queue_lotar};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const MAY_BE_SAVED: &str = "The change may or may not have been saved: check the ticket before sending it again";

struct Workspace {
    fixtures: TestFixtures,
    root: PathBuf,
}

/// One ticket, TEST-1. A ticket or comment whose text says `slow` keeps its
/// request open until `release` exists: `started` tells it is being handled.
fn workspace() -> Workspace {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    let ws = Workspace { fixtures, root };
    assert!(lotar(&ws).args(["add", "first"]).status().unwrap().success());
    let hold = format!(
        "\n          run:\n            command: sh\n            args: ['-c', 'touch started; while [ ! -f release ] && {}; do sleep 0.05; done']\n            wait: true\n",
        crate::common::while_this_test_runs()
    );
    std::fs::write(
        ws.fixtures.tasks_root.join("automation.yml"),
        format!("automation:\n  rules:\n    - name: slow\n      when:\n        tags: slow\n      on:\n        created:{hold}        commented:{hold}"),
    )
    .unwrap();
    ws
}

impl Workspace {
    fn wait_for_slow_request(&self) {
        wait_until("the slow request to start", || self.root.join("started").exists());
    }

    fn release(&self) {
        std::fs::write(self.root.join("release"), "").unwrap();
    }

    fn titled(&self, title: &str) -> usize {
        let list = lotar(self).json_ok(&["--format", "json", "list"]);
        list["tasks"].as_array().unwrap().iter().filter(|task| task["title"] == title).count()
    }
}

fn lotar(ws: &Workspace) -> Command {
    lotar_at(ws, &crate::common::lotar_bin())
}

/// The installed `binary` as this workspace's `lotar`.
fn lotar_at(ws: &Workspace, binary: &PathBuf) -> Command {
    let template = queue_lotar(&ws.root, ws.root.join("queue"));
    let mut cmd = Command::new(binary);
    cmd.current_dir(&ws.root);
    for (key, value) in template.get_envs() {
        match value {
            Some(value) => cmd.env(key, value),
            None => cmd.env_remove(key),
        };
    }
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT"] {
        cmd.env_remove(var);
    }
    cmd.env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    cmd
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A running `lotar serve`, killed on drop.
struct Server {
    child: Child,
    /// `host:port` it listens on.
    address: String,
    stderr: mpsc::Receiver<String>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start(command: &mut Command) -> Self {
        let mut child = command.env_remove("LOTAR_TEST_SILENT").args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let lines = |stream: Box<dyn Read + Send>| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    let _ = tx.send(line);
                }
            });
            rx
        };
        let stdout = lines(Box::new(child.stdout.take().unwrap()));
        let stderr = lines(Box::new(child.stderr.take().unwrap()));
        let mut server = Self { child, address: String::new(), stderr };
        let deadline = Instant::now() + Duration::from_secs(60);
        while server.address.is_empty() {
            let line = stdout.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("lotar serve did not start");
            if let Some((_, address)) = line.split_once("URL: http://") {
                server.address = address.trim().to_string();
            }
        }
        // The stop signals are caught once the supervisor started, after the banner.
        assert!(server.request("GET", "/api/openapi.json").starts_with("HTTP/1.1 200"));
        server
    }

    fn request(&self, method: &str, path: &str) -> String {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        write!(stream, "{method} {path} HTTP/1.1\r\nHost: {}\r\nContent-Length: 0\r\n\r\n", self.address).unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        String::from_utf8_lossy(&response).into_owned()
    }

    fn signal(&self, name: &str) {
        assert!(Command::new("kill").args([name, &self.child.id().to_string()]).status().unwrap().success());
    }

    fn wait_until_it_refuses(&self) {
        wait_until("the server to stop accepting", || TcpStream::connect(&self.address).is_err());
    }

    fn running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    /// How the server ended, which must happen within `limit`.
    fn ended_within(&mut self, limit: Duration) -> ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(start.elapsed() < limit, "lotar serve still runs after {limit:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn spawn(command: &mut Command) -> Child {
    command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

#[test]
fn a_stop_signal_finishes_a_slow_add() {
    for (signal, number) in [("-TERM", libc::SIGTERM), ("-INT", libc::SIGINT), ("-HUP", libc::SIGHUP)] {
        let ws = workspace();
        let mut server = Server::start(&mut lotar(&ws));
        let add = spawn(lotar(&ws).args(["add", "held", "--tag", "slow"]));
        ws.wait_for_slow_request();
        server.signal(signal);
        server.wait_until_it_refuses();
        ws.release();

        let out = add.wait_with_output().unwrap();
        assert!(out.status.success(), "{signal}: {}", text(&out));
        assert_eq!(server.ended_within(Duration::from_secs(10)).signal(), Some(number), "{signal}");
        assert_eq!(ws.titled("held"), 1, "{signal}");
    }
}

#[test]
fn sigterm_finishes_a_slow_comment() {
    let ws = workspace();
    lotar(&ws).text_ok(&["task", "edit", "TEST-1", "--tag", "slow"]);
    let mut server = Server::start(&mut lotar(&ws));
    let comment = spawn(lotar(&ws).args(["comment", "TEST-1", "held"]));
    ws.wait_for_slow_request();
    server.signal("-TERM");
    server.wait_until_it_refuses();
    ws.release();

    let out = comment.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(server.ended_within(Duration::from_secs(10)).signal(), Some(libc::SIGTERM));
    let ticket = lotar(&ws).json_ok(&["--format", "json", "show", "TEST-1"]);
    let comments = ticket["comments"].as_array().unwrap();
    assert_eq!(comments.iter().filter(|comment| comment["text"] == "held").count(), 1, "{ticket}");
}

#[test]
fn an_upgrade_exit_finishes_a_slow_add() {
    let ws = workspace();
    let link = ws.root.join("lotar");
    let install = |version: &str| {
        let binary = ws.root.join(version);
        std::fs::copy(crate::common::lotar_bin(), &binary).unwrap();
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&binary, &link).unwrap();
    };
    install("lotar-1");
    let mut server = Server::start(lotar_at(&ws, &link).env("LOTAR_BINARY_WATCH_INTERVAL_MS", "100").env("LOTAR_SERVE_EXIT_ON_UPGRADE", "1"));
    let add = spawn(lotar(&ws).args(["add", "held", "--tag", "slow"]));
    ws.wait_for_slow_request();
    install("lotar-2");
    server.wait_until_it_refuses();
    ws.release();

    let out = add.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(server.ended_within(Duration::from_secs(10)).code(), Some(0));
    assert_eq!(ws.titled("held"), 1);
}

/// The rule after the slow one starts a job, which the server holds for a
/// free slot: it goes to the agent queue although the server is stopping.
#[test]
fn a_job_started_by_the_last_request_goes_to_the_agent_queue() {
    let ws = workspace();
    std::fs::write(
        ws.fixtures.tasks_root.join("config.yml"),
        "default:\n  project: TEST\nagent:\n  worktree:\n    enabled: false\n    max_parallel_jobs: 0\nagents:\n  helper:\n    runner: command\n    command: 'true'\n",
    )
    .unwrap();
    let rules = ws.fixtures.tasks_root.join("automation.yml");
    let slow = std::fs::read_to_string(&rules).unwrap();
    std::fs::write(
        &rules,
        format!("{slow}    - name: help\n      when:\n        tags: slow\n      on:\n        created:\n          set:\n            assignee: \"@helper\"\n"),
    )
    .unwrap();
    let mut server = Server::start(&mut lotar(&ws));
    let add = spawn(lotar(&ws).args(["add", "held", "--tag", "slow"]));
    ws.wait_for_slow_request();
    server.signal("-TERM");
    server.wait_until_it_refuses();
    ws.release();

    let out = add.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    server.ended_within(Duration::from_secs(10));
    let stderr: Vec<String> = server.stderr.iter().collect();
    let queue = lotar(&ws).stdout_ok(&["agent", "queue"]);
    assert!(queue.contains("TEST-2"), "{queue}\n{stderr:?}");
}

/// Writes sent before, during and after a stop are each saved once.
#[test]
fn writes_during_a_stop_are_saved_once() {
    let ws = workspace();
    let mut server = Server::start(&mut lotar(&ws));
    let held = spawn(lotar(&ws).args(["add", "held", "--tag", "slow"]));
    ws.wait_for_slow_request();
    let adds: Vec<(String, Child)> = (0..12)
        .map(|n| {
            if n == 4 {
                server.signal("-TERM");
            }
            let title = format!("write {n}");
            let child = spawn(lotar(&ws).args(["add", &title]));
            std::thread::sleep(Duration::from_millis(40));
            (title, child)
        })
        .collect();
    let mut titles = Vec::new();
    for (title, child) in adds {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{title}: {}", text(&out));
        titles.push(title);
    }
    assert!(server.running(), "the held request keeps the server");
    ws.release();
    assert!(held.wait_with_output().unwrap().status.success());
    server.ended_within(Duration::from_secs(10));
    for title in titles {
        assert_eq!(ws.titled(&title), 1, "{title}");
    }
}

#[test]
fn event_streams_and_idle_connections_dont_hold_a_stop_up() {
    let ws = workspace();
    let mut server = Server::start(&mut lotar(&ws));
    let mut events = TcpStream::connect(&server.address).unwrap();
    write!(events, "GET /api/events HTTP/1.1\r\nHost: {}\r\n\r\n", server.address).unwrap();
    let mut first = [0u8; 12];
    events.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"HTTP/1.1 200");
    let _idle = TcpStream::connect(&server.address).unwrap();

    server.signal("-TERM");
    let status = server.ended_within(Duration::from_secs(5));
    assert_eq!(status.signal(), Some(libc::SIGTERM), "{status:?}");
}

#[test]
fn a_second_signal_ends_a_server_that_finishes_a_request() {
    let ws = workspace();
    let mut server = Server::start(&mut lotar(&ws));
    let add = spawn(lotar(&ws).args(["--format", "json", "add", "held", "--tag", "slow"]));
    ws.wait_for_slow_request();
    server.signal("-TERM");
    server.wait_until_it_refuses();
    assert!(server.running(), "the first signal waits for the request");

    server.signal("-TERM");
    let status = server.ended_within(Duration::from_secs(5));
    assert_eq!(status.signal(), Some(libc::SIGTERM), "{status:?}");
    let out = add.wait_with_output().unwrap();
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains(MAY_BE_SAVED), "{}", text(&out));
}

/// The limit is below the 20 seconds launchd gives a service to stop.
#[test]
fn a_stop_waits_for_a_request_only_to_its_limit() {
    let ws = workspace();
    let mut server = Server::start(&mut lotar(&ws));
    let add = spawn(lotar(&ws).args(["add", "held", "--tag", "slow"]));
    ws.wait_for_slow_request();
    server.signal("-TERM");
    let status = server.ended_within(Duration::from_secs(19));
    assert_eq!(status.signal(), Some(libc::SIGTERM), "{status:?}");
    let stderr: Vec<String> = server.stderr.iter().collect();
    assert!(stderr.iter().any(|line| line.contains("1 unfinished request")), "{stderr:?}");
    let out = add.wait_with_output().unwrap();
    assert!(!out.status.success() && text(&out).contains(MAY_BE_SAVED), "{}", text(&out));
}

/// An instance that takes each request and closes the connection unanswered.
fn dropping_instance(ws: &Workspace) {
    // SAFETY: nextest runs each test in its own process.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", ws.root.join("queue")) };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    lotar::services::instance::record_instance(std::slice::from_ref(&ws.fixtures.tasks_root), Some(&url)).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let mut stream = stream;
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = stream.read(&mut buf) {
                request.extend_from_slice(&buf[..n]);
                let head = String::from_utf8_lossy(&request).to_lowercase();
                let Some((head, body)) = head.split_once("\r\n\r\n") else { continue };
                let length = head.lines().find_map(|line| line.strip_prefix("content-length:")).map_or(0, |value| value.trim().parse().unwrap());
                if body.len() >= length {
                    break;
                }
            }
        }
    });
}

#[test]
fn a_connection_that_breaks_after_the_request_says_the_change_may_be_saved() {
    let ws = workspace();
    dropping_instance(&ws);
    for args in [&["add", "lost"][..], &["comment", "TEST-1", "lost"], &["status", "TEST-1", "Done"], &["sprint", "create", "--label", "lost"]] {
        let out = lotar(&ws).args(args).output().unwrap();
        assert!(!out.status.success(), "{args:?}: {}", text(&out));
        assert!(String::from_utf8_lossy(&out.stderr).contains(MAY_BE_SAVED), "{args:?}: {}", text(&out));

        let out = lotar(&ws).args(["--format", "json"]).args(args).output().unwrap();
        assert!(!out.status.success(), "{args:?}: {}", text(&out));
        let stderr = String::from_utf8_lossy(&out.stderr);
        let error: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap_or_else(|err| panic!("{args:?}: {err}: {stderr}"));
        assert!(error["message"].as_str().is_some_and(|message| message.contains(MAY_BE_SAVED)), "{args:?}: {error}");
    }
    assert_eq!(ws.titled("lost"), 0, "not written a second time here");

    let mut mcp = lotar(&ws).args(["mcp"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut answers = BufReader::new(mcp.stdout.take().unwrap()).lines();
    let mut stdin = mcp.stdin.take().unwrap();
    let mut ask = |request: serde_json::Value| -> serde_json::Value {
        writeln!(stdin, "{request}").unwrap();
        if request["method"] == "initialize" {
            writeln!(stdin, "{}", serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
        }
        serde_json::from_str(&answers.next().unwrap().unwrap()).unwrap()
    };
    let client = serde_json::json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}});
    ask(serde_json::json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": client}));
    let answer = ask(serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "task_create", "arguments": {"title": "lost"}}}));
    drop(stdin);
    let _ = mcp.wait();
    assert!(answer["error"].is_object() || answer["result"]["isError"] == true, "{answer}");
    assert!(answer.to_string().contains(MAY_BE_SAVED), "{answer}");
}
