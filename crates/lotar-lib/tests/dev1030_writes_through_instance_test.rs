//! DEV-1030: with a `lotar serve` instance on the folder, CLI and MCP writes
//! go through its REST API: its rules fire once, in the instance, and the
//! change keeps its author. With no instance the CLI writes the files, as
//! before, and `--format json` prints the same either way.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, queue_lotar};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const NOTE: &str = "Writing through the running instance at";
const FIRED: &str = "rule fired";

pub(crate) struct Workspace {
    pub(crate) fixtures: TestFixtures,
    root: PathBuf,
}

/// One ticket, TEST-1, and a rule that comments on it when it goes Done.
pub(crate) fn workspace() -> Workspace {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    std::fs::write(
        fixtures.tasks_root.join("automation.yml"),
        format!("automation:\n  rules:\n    - name: done\n      when:\n        status: Done\n      on:\n        updated:\n          comment: \"{FIRED}\"\n"),
    )
    .unwrap();
    let ws = Workspace { fixtures, root };
    assert!(lotar(&ws).args(["add", "first"]).status().unwrap().success());
    ws
}

pub(crate) fn lotar(ws: &Workspace) -> Command {
    let mut cmd = queue_lotar(&ws.root, ws.root.join("queue"));
    cmd.env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .env_remove("LOTAR_AGENT_JOB_ID")
        .env_remove("LOTAR_TICKET_ID")
        .env_remove("LOTAR_AUTOMATION_EVENT");
    cmd
}

/// A running `lotar serve`, stopped on drop.
pub(crate) struct Server {
    child: Child,
    /// `host:port` it listens on.
    address: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn serve(ws: &Workspace) -> Server {
    // Another identity than the CLI's, so the kept author is the sender's.
    let mut child =
        lotar(ws).env("LOTAR_DEFAULT_REPORTER", "server").args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some((_, url)) = line.split_once("URL: http://") {
                let _ = tx.send(url.trim().to_string());
            }
        }
    });
    let mut server = Server { child, address: String::new() };
    server.address = rx.recv_timeout(Duration::from_secs(60)).expect("lotar serve did not start");
    server
}

/// POST `body` to the server's `path`: the response's status line and body.
fn post(server: &Server, path: &str, body: &str) -> String {
    let mut stream = std::net::TcpStream::connect(&server.address).unwrap();
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        server.address,
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    std::io::Read::read_to_string(&mut stream, &mut response).unwrap();
    response
}

/// `lotar status TEST-1 Done --verbose --format json`: its JSON and stderr.
fn set_done(ws: &Workspace) -> (serde_json::Value, String) {
    let out = lotar(ws).args(["--verbose", "--format", "json", "status", "TEST-1", "Done"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "{stderr}");
    (serde_json::from_slice(&out.stdout).unwrap_or_else(|err| panic!("{err}: {}", String::from_utf8_lossy(&out.stdout))), stderr)
}

/// The ticket's file: how often the rule commented, and the last change's author.
fn ticket(ws: &Workspace) -> (usize, String) {
    let text = std::fs::read_to_string(ws.fixtures.tasks_root.join("TEST/1.yml")).unwrap();
    let task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).unwrap();
    let fired = task["comments"].as_sequence().map_or(0, |comments| comments.iter().filter(|comment| comment["text"].as_str() == Some(FIRED)).count());
    let actor = task["history"].as_sequence().and_then(|history| history.last()).and_then(|entry| entry["actor"].as_str()).unwrap_or_default().to_string();
    (fired, actor)
}

/// The JSON fields that don't depend on when the command ran.
fn stable(json: &serde_json::Value) -> serde_json::Value {
    let mut json = json.clone();
    if let Some(fields) = json.as_object_mut() {
        fields.remove("modified");
        fields.remove("task");
    }
    json
}

#[test]
fn a_cli_write_goes_through_the_running_instance() {
    let alone = workspace();
    let (local_json, local_stderr) = set_done(&alone);
    assert!(!local_stderr.contains(NOTE), "no instance: {local_stderr}");
    assert!(local_stderr.contains("No instance serves this folder; writing the task files directly"), "no instance: {local_stderr}");
    assert_eq!(ticket(&alone), (1, "tester".to_string()), "no instance: the CLI wrote the file and fired the rule");

    let ws = workspace();
    let _server = serve(&ws);
    let (json, stderr) = set_done(&ws);
    assert!(stderr.contains(NOTE), "{stderr}");
    assert_eq!(ticket(&ws), (1, "tester".to_string()), "the instance fired the rule once and kept the sender's author, not its own");
    assert_eq!(stable(&json), stable(&local_json), "the same JSON either way");

    let out = lotar(&ws).args(["comment", "TEST-1", "through the instance"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = std::fs::read_to_string(ws.fixtures.tasks_root.join("TEST/1.yml")).unwrap();
    assert!(text.contains("through the instance"), "{text}");

    let out = lotar(&ws).args(["status", "TEST-1", "Nope"]).output().unwrap();
    assert!(!out.status.success(), "an error the instance names fails the command");
}

/// DEV-1596: the instance's rules leave the assignee named with the status,
/// or its clearing, and a REST client asks for that with `keep_assignee`.
/// An agent's sandbox sets a proxy that refuses private addresses (DEV-2526).
#[test]
fn a_write_reaches_the_instance_past_a_proxy_that_refuses_it() {
    let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in proxy.incoming().map_while(Result::ok) {
            let mut request = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
            while request.next().is_some_and(|line| !line.is_empty()) {}
            let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });

    let ws = workspace();
    let _server = serve(&ws);
    let mut comment = lotar(&ws);
    for name in ["ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY"] {
        comment.env(name, &proxy_url).env(name.to_lowercase(), &proxy_url);
    }
    let out = comment.env_remove("NO_PROXY").env_remove("no_proxy").args(["--verbose", "comment", "TEST-1", "past the proxy"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains(NOTE), "{stderr}");
    let text = std::fs::read_to_string(ws.fixtures.tasks_root.join("TEST/1.yml")).unwrap();
    assert_eq!(text.matches("past the proxy").count(), 1, "{text}");
}

#[test]
fn a_status_with_an_assignee_goes_through_the_running_instance() {
    let ws = workspace();
    std::fs::write(
        ws.fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: done\n      when:\n        status: Done\n      on:\n        updated:\n          set:\n            assignee: robot\n",
    )
    .unwrap();
    let server = serve(&ws);
    let run = |args: &[&str]| lotar(&ws).text_ok(args);
    let assignee = || lotar(&ws).json_ok(&["--format", "json", "show", "TEST-1"])["assignee"].clone();

    let named = run(&["--verbose", "status", "TEST-1", "Done", "--assignee", "owner"]);
    assert!(named.contains(NOTE) && named.contains("assignee changed from - to owner"), "{named}");
    assert_eq!(assignee(), "owner");
    run(&["status", "TEST-1", "Todo"]);
    run(&["status", "TEST-1", "Done", "--assignee", ""]);
    assert!(assignee().is_null(), "{}", assignee());
    run(&["status", "TEST-1", "Todo"]);
    run(&["status", "TEST-1", "Done"]);
    assert_eq!(assignee(), "robot", "without the flag the rule decides");

    for (body, reason) in [
        (r#"{"id":"TEST-1","status":"Todo","keep_assignee":true}"#, "keep_assignee needs an assignee"),
        (r#"{"id":"TEST-1","assignee":"owner","keep_assignee":"yes"}"#, "keep_assignee must be true or false"),
    ] {
        let response = post(&server, "/api/tasks/update", body);
        assert!(response.starts_with("HTTP/1.1 400") && response.contains(reason), "{response}");
    }
}

#[test]
fn an_mcp_write_goes_through_the_running_instance() {
    let ws = workspace();
    let _server = serve(&ws);
    let mut mcp = lotar(&ws).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let mut stdout = BufReader::new(mcp.stdout.take().unwrap());
    let mut line = String::new();
    let initialize = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}
    });
    writeln!(stdin, "{initialize}").unwrap();
    stdout.read_line(&mut line).unwrap();
    writeln!(stdin, "{}", serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
    line.clear();
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": "task_update", "arguments": {"id": "TEST-1", "patch": {"status": "Done"}}}
    });
    writeln!(stdin, "{request}").unwrap();
    stdout.read_line(&mut line).unwrap();
    drop(stdin);
    let _ = mcp.kill();
    let _ = mcp.wait();
    assert!(!line.contains("\"error\""), "{line}");
    assert_eq!(ticket(&ws), (1, "tester".to_string()), "the instance fired the rule once and kept the author");
}

/// REST takes whole descriptions, so an append sends the one it read with
/// `expected_modified` and starts over when another write came first (DEV-1553).
#[test]
fn appends_at_the_same_time_through_the_instance_all_stay() {
    let ws = workspace();
    let _server = serve(&ws);
    std::thread::scope(|scope| {
        for writer in 0..6 {
            let ws = &ws;
            scope.spawn(move || {
                let out = lotar(ws).args(["--verbose", "edit", "TEST-1", "--append", &format!("- [ ] writer {writer}")]).output().unwrap();
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert!(out.status.success(), "{stderr}");
                assert!(stderr.contains(NOTE), "{stderr}");
            });
        }
    });
    let out = lotar(&ws).args(["edit", "TEST-1", "--check", "writer 3"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = std::fs::read_to_string(ws.fixtures.tasks_root.join("TEST/1.yml")).unwrap();
    let task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).unwrap();
    let mut boxes: Vec<&str> = task["description"].as_str().unwrap().split("\n\n").collect();
    boxes.sort_by_key(|line| line.chars().last());
    let expected: Vec<String> = (0..6).map(|writer| format!("- [{}] writer {writer}", if writer == 3 { 'x' } else { ' ' })).collect();
    assert_eq!(boxes, expected);

    let out = lotar(&ws).args(["edit", "TEST-1", "--check", "writer"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("matches checkboxes 1, 2, 3, 4, 5, 6"), "{}", String::from_utf8_lossy(&out.stderr));
}

/// Lets the agent finish and reaps it, also when an assertion fails.
struct Finish {
    go: PathBuf,
    runner: Child,
}

impl Drop for Finish {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.go, b"");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while matches!(self.runner.try_wait(), Ok(None)) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.runner.kill();
        let _ = self.runner.wait();
    }
}

/// The instance treats a forwarded write as part of the sender's job
/// (DEV-320, DEV-531): the job's `run` command applies at once, while the
/// job's agent's own change waits for the job's end.
#[test]
fn a_jobs_run_command_applies_at_once_through_the_instance() {
    let ws = workspace();
    let go = ws.root.join("GO");
    let said = ws.root.join("said");
    let lotar_bin = common::lotar_bin();
    std::fs::write(
        ws.fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: TEST\nissue:\n  states: [Todo, InProgress, HelpNeeded, Done]\nagents:\n  fix:\n    runner: command\n    command: sh\n    args: ['-c', '\"$LOTAR_BIN\" --verbose status TEST-1 HelpNeeded > \"{said}\" 2>&1; touch \"{said}.done\"; while [ ! -f \"{go}\" ] && {alive}; do sleep 0.1; done']\n",
            said = said.display(),
            go = go.display(),
            alive = common::while_this_test_runs(),
        ),
    )
    .unwrap();
    let started = ws.root.join("started");
    std::fs::write(
        ws.fixtures.tasks_root.join("automation.yml"),
        format!(
            "automation:\n  rules:\n    - name: Start\n      on:\n        job_started:\n          run: '\"{}\" --verbose status TEST-1 InProgress > \"{}\" 2>&1'\n",
            lotar_bin.display(),
            started.display()
        ),
    )
    .unwrap();
    let _server = serve(&ws);
    let runner = lotar(&ws)
        .env("LOTAR_TRUST_ALL", "1")
        .args(["agent", "run", "TEST-1", "go", "--agent", "fix", "--wait"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut job = Finish { go: go.clone(), runner };

    let done = ws.root.join("said.done");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !done.exists() {
        assert!(std::time::Instant::now() < deadline, "the agent never ran");
        std::thread::sleep(Duration::from_millis(100));
    }
    let said = std::fs::read_to_string(&said).unwrap();
    assert!(said.contains(NOTE), "the agent wrote through the instance: {said}");
    assert!(said.contains("HelpNeeded will be set when job"), "{said}");
    let started = std::fs::read_to_string(&started).unwrap_or_default();
    assert!(started.contains(NOTE), "the run command wrote through the instance: {started}");
    let status = || {
        let out = lotar(&ws).args(["--format", "json", "list", "TEST-1"]).output().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        json["tasks"][0]["status"].clone()
    };
    assert_eq!(status(), "InProgress", "the job's run command applied at once");

    std::fs::write(&go, b"").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while job.runner.try_wait().unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline, "job never finished");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(status(), "HelpNeeded", "the agent's change applied when the job ended");
}

/// A rule an agent's comment fires runs its `run` command with the sender's
/// job id, also when the instance runs it (DEV-1172): that command's status
/// change applies at once, with an instance as without one.
#[test]
fn a_rule_the_agents_comment_fires_applies_at_once_through_the_instance() {
    for with_instance in [false, true] {
        let ws = workspace();
        let go = ws.root.join("GO");
        let said = ws.root.join("said");
        std::fs::write(
            ws.fixtures.tasks_root.join("config.yml"),
            format!(
                "default:\n  project: TEST\nissue:\n  states: [Todo, InProgress, HelpNeeded, Done]\nagents:\n  fix:\n    runner: command\n    command: sh\n    args: ['-c', '\"$LOTAR_BIN\" --verbose comment TEST-1 progress > \"{said}\" 2>&1; touch \"{said}.done\"; while [ ! -f \"{go}\" ] && {alive}; do sleep 0.1; done']\n",
                said = said.display(),
                go = go.display(),
                alive = common::while_this_test_runs(),
            ),
        )
        .unwrap();
        let ran = ws.root.join("ran");
        std::fs::write(
            ws.fixtures.tasks_root.join("automation.yml"),
            format!(
                "automation:\n  rules:\n    - name: Comment\n      on:\n        commented:\n          run: '\"{}\" --verbose status TEST-1 HelpNeeded > \"{}\" 2>&1'\n",
                common::lotar_bin().display(),
                ran.display()
            ),
        )
        .unwrap();
        let _server = with_instance.then(|| serve(&ws));
        let runner = lotar(&ws)
            .env("LOTAR_TRUST_ALL", "1")
            .args(["agent", "run", "TEST-1", "go", "--agent", "fix", "--wait"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _job = Finish { go: go.clone(), runner };

        let status = || {
            let out = lotar(&ws).args(["--format", "json", "list", "TEST-1"]).output().unwrap();
            let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            json["tasks"][0]["status"].clone()
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while status() != "HelpNeeded" {
            let ran = std::fs::read_to_string(&ran).unwrap_or_default();
            let said = std::fs::read_to_string(&said).unwrap_or_default();
            assert!(
                std::time::Instant::now() < deadline,
                "instance {with_instance}: the run command's status waits for the job's end\nagent: {said}\nrun: {ran}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        let said = std::fs::read_to_string(&said).unwrap();
        assert_eq!(said.contains(NOTE), with_instance, "the agent's comment went through the instance only with one: {said}");
    }
}

/// A job the instance holds queued in its memory, started by hand on an
/// unassigned ticket, doesn't hold a status change back (DEV-1648).
#[test]
fn a_job_queued_in_the_instance_holds_no_status() {
    let ws = workspace();
    assert!(lotar(&ws).args(["add", "second"]).status().unwrap().success());
    let go = ws.root.join("GO");
    std::fs::write(
        ws.fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: TEST\nissue:\n  states: [Todo, InProgress, HelpNeeded, Done]\nagent:\n  worktree:\n    max_parallel_jobs: 1\nagents:\n  fix:\n    runner: command\n    command: sh\n    args: ['-c', 'while [ ! -f \"{go}\" ] && {alive}; do sleep 0.1; done']\n",
            go = go.display(),
            alive = common::while_this_test_runs(),
        ),
    )
    .unwrap();
    std::fs::write(ws.fixtures.tasks_root.join("automation.yml"), "automation:\n  rules: []\n").unwrap();
    let server = serve(&ws);
    // Lets the jobs end, also when an assertion fails.
    struct Go(PathBuf);
    impl Drop for Go {
        fn drop(&mut self) {
            let _ = std::fs::write(&self.0, b"");
        }
    }
    let _go = Go(go);
    let running = post(&server, "/api/jobs", r#"{"ticket_id":"TEST-2","prompt":"go","agent":"fix"}"#);
    assert!(running.starts_with("HTTP/1.1 201"), "{running}");
    let queued = post(&server, "/api/jobs", r#"{"ticket_id":"TEST-1","prompt":"go","agent":"fix"}"#);
    assert!(queued.starts_with("HTTP/1.1 201"), "{queued}");

    let said = |status: &str| {
        let out = lotar(&ws).args(["status", "TEST-1", status]).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "{text}");
        text
    };
    assert!(said("HelpNeeded").contains("from Todo to HelpNeeded"), "it applies at once (DEV-1648)");
    assert!(said("Todo").contains("from HelpNeeded to Todo"));
}
