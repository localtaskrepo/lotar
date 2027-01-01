//! DEV-1648: a job that only waits in `lotar serve`'s queue holds no status
//! or assignee change. The change applies at once, and a job queued for the
//! ticket's assignee leaves the queue when that agent is no longer it.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::queue_lotar;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// TEST-2's job holds `lotar serve`'s only slot until [`Workspace::go`], and
/// TEST-1 is assigned to `@fix`, so its job waits in the server's queue.
struct Workspace {
    fixtures: TestFixtures,
    root: PathBuf,
    child: Child,
    address: String,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.go();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn lotar(root: &std::path::Path) -> Command {
    let mut cmd = queue_lotar(root, root.join("queue"));
    for name in
        ["LOTAR_AGENT_QUEUE_DISABLE_WORKER", "LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT"]
    {
        cmd.env_remove(name);
    }
    cmd
}

impl Workspace {
    fn new() -> Self {
        let fixtures = TestFixtures::new();
        let root = fixtures.get_temp_path().to_path_buf();
        let agent = |name: &str| {
            format!(
                "  {name}:\n    runner: command\n    command: sh\n    args: ['-c', 'echo {name} $LOTAR_TICKET_ID >> \"{ran}\"; while [ ! -f \"{go}\" ] && {alive}; do sleep 0.1; done']\n",
                ran = root.join("RAN").display(),
                go = root.join("GO").display(),
                alive = common::while_this_test_runs(),
            )
        };
        std::fs::write(
            fixtures.tasks_root.join("config.yml"),
            format!(
                "default:\n  project: TEST\nissue:\n  states: [Todo, InProgress, Review, HelpNeeded, Done]\nagent:\n  worktree:\n    max_parallel_jobs: 1\nagents:\n{}{}",
                agent("fix"),
                agent("review")
            ),
        )
        .unwrap();
        // The cancelled rule must not undo the change that dropped a job.
        std::fs::write(
            fixtures.tasks_root.join("automation.yml"),
            "automation:\n  rules:\n    - name: ended\n      on:\n        job_completed:\n          set: { status: Review, assignee: ravi }\n        job_cancelled:\n          set: { status: HelpNeeded, assignee: cancelled }\n    - name: again\n      when: { tags: { any: [again] } }\n      on:\n        updated:\n          set: { assignee: '@fix' }\n          remove: { tags: [again] }\n",
        )
        .unwrap();
        for title in ["first", "second"] {
            assert!(lotar(&root).args(["add", title]).status().unwrap().success());
        }
        let mut child = lotar(&root).args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some((_, url)) = line.split_once("URL: http://") {
                    let _ = tx.send(url.trim().to_string());
                }
            }
        });
        let mut ws = Self { fixtures, root, child, address: String::new() };
        ws.address = rx.recv_timeout(Duration::from_secs(60)).expect("lotar serve did not start");
        ws.post("/api/jobs", &json!({"ticket_id": "TEST-2", "prompt": "go", "agent": "fix"}));
        ws.wait_for("TEST-2's job runs", |ws| ws.ran() == ["fix TEST-2"]);
        ws.run(&["assignee", "TEST-1", "@fix"]);
        assert_eq!(ws.jobs("TEST-1"), ["fix queued"]);
        ws
    }

    /// Lets the running jobs end and the next ones start.
    fn go(&self) {
        let _ = std::fs::write(self.root.join("GO"), b"");
    }

    fn run(&self, args: &[&str]) -> String {
        let out = lotar(&self.root).args(args).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "{args:?}: {text}");
        text
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = lotar(&self.root).args(["--format", "json"]).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn request(&self, method: &str, path: &str, body: &str) -> Value {
        let mut stream = std::net::TcpStream::connect(&self.address).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.address,
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 2"), "{response}");
        serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap_or_else(|err| panic!("{err}: {response}"))
    }

    fn post(&self, path: &str, body: &Value) -> Value {
        self.request("POST", path, &body.to_string())
    }

    /// The agent and status of each of the ticket's jobs in the server, oldest
    /// first, then the one that waits in its queue.
    fn jobs(&self, ticket: &str) -> Vec<String> {
        let answer = self.request("GET", "/api/jobs", "");
        let mut jobs: Vec<_> =
            answer["data"]["jobs"].as_array().unwrap_or_else(|| panic!("{answer}")).iter().filter(|job| job["ticket_id"] == ticket).collect();
        jobs.sort_by_key(|job| job["created_at"].as_str().map(str::to_string));
        let jobs = jobs.iter().map(|job| format!("{} {}", job["agent"].as_str().unwrap_or("-"), job["status"].as_str().unwrap_or("-")));
        let pending = answer["data"]["queue"]["pending"].as_array().unwrap_or_else(|| panic!("{answer}"));
        let waiting = pending.iter().filter(|entry| entry["ticket_id"] == ticket).map(|entry| format!("{} queued", entry["agent"].as_str().unwrap_or("-")));
        jobs.chain(waiting).collect()
    }

    /// `<agent> <ticket>` per runner that started.
    fn ran(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.join("RAN")).unwrap_or_default().lines().map(str::to_string).collect()
    }

    /// TEST-1's status and assignee in its file.
    fn ticket(&self) -> (String, Option<String>) {
        let task = self.file();
        (task["status"].as_str().unwrap().to_string(), task["assignee"].as_str().map(str::to_string))
    }

    fn comments(&self) -> Vec<String> {
        self.file()["comments"].as_sequence().into_iter().flatten().filter_map(|comment| comment["text"].as_str().map(str::to_string)).collect()
    }

    fn file(&self) -> serde_yaml_ng::Value {
        serde_yaml_ng::from_str(&std::fs::read_to_string(self.fixtures.tasks_root.join("TEST/1.yml")).unwrap()).unwrap()
    }

    fn wait_for(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done(self) {
            assert!(Instant::now() < deadline, "{what}: ran {:?}, TEST-1 {:?} with jobs {:?}", self.ran(), self.ticket(), self.jobs("TEST-1"));
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Frees the slot: once TEST-2's job ended and the queue is empty, only
    /// it had run, and TEST-1 is as the change left it.
    fn never_runs(&self, left: &(String, Option<String>)) {
        self.go();
        self.wait_for("the queue drains", |ws| ws.jobs("TEST-2") == ["fix completed"] && ws.jobs("TEST-1").is_empty());
        assert_eq!(self.ran(), ["fix TEST-2"]);
        assert_eq!(&self.ticket(), left);
    }
}

fn state(status: &str, assignee: Option<&str>) -> (String, Option<String>) {
    (status.to_string(), assignee.map(str::to_string))
}

const UNASSIGNED: &str = "The queued @fix job left the queue without starting: TEST-1 was unassigned while it waited.";

#[test]
fn clearing_the_assignee_drops_its_queued_job_at_once() {
    let ws = Workspace::new();
    let said = ws.run(&["assignee", "TEST-1", "--clear"]);
    assert!(said.contains("assignee cleared"), "{said}");
    assert!(said.contains(UNASSIGNED), "{said}");
    assert_eq!(ws.ticket(), state("Todo", None));
    assert_eq!(ws.comments(), [UNASSIGNED]);
    ws.never_runs(&state("Todo", None));
}

#[test]
fn clearing_and_assigning_again_runs_one_job_with_its_end_rules() {
    let ws = Workspace::new();
    ws.run(&["assignee", "TEST-1", "--clear"]);
    ws.run(&["assignee", "TEST-1", "@fix"]);
    assert_eq!(ws.jobs("TEST-1"), ["fix queued"]);
    ws.go();
    ws.wait_for("the job's end rules ran", |ws| ws.ticket() == state("Review", Some("ravi")));
    assert_eq!(ws.ran(), ["fix TEST-2", "fix TEST-1"]);
}

#[test]
fn a_rule_that_assigns_again_after_a_clear_starts_one_job() {
    let ws = Workspace::new();
    ws.run(&["task", "edit", "TEST-1", "--assignee", "", "--tag", "again"]);
    assert_eq!(ws.ticket(), state("Todo", Some("@fix")));
    assert_eq!(ws.jobs("TEST-1"), ["fix queued"]);
    ws.go();
    ws.wait_for("the job's end rules ran", |ws| ws.ticket() == state("Review", Some("ravi")));
    assert_eq!(ws.ran(), ["fix TEST-2", "fix TEST-1"]);
}

#[test]
fn another_assignee_applies_at_once() {
    let ws = Workspace::new();
    let answer = ws.json(&["assignee", "TEST-1", "ravi"]);
    assert_eq!(answer["new_assignee"], "ravi", "{answer}");
    let message = "The queued @fix job left the queue without starting: TEST-1 was assigned to ravi while it waited.";
    assert_eq!(answer["dropped_job"]["message"], message, "{answer}");
    ws.never_runs(&state("Todo", Some("ravi")));
}

#[test]
fn another_agent_gets_its_own_job() {
    let ws = Workspace::new();
    let said = ws.run(&["assignee", "TEST-1", "@review"]);
    assert!(said.contains("The queued @fix job didn't start: TEST-1 is assigned to @review now."), "{said}");
    assert_eq!(ws.jobs("TEST-1"), ["review queued"]);
    ws.go();
    ws.wait_for("the job's end rules ran", |ws| ws.ticket() == state("Review", Some("ravi")));
    assert_eq!(ws.ran(), ["fix TEST-2", "review TEST-1"]);
}

#[test]
fn a_done_status_applies_at_once_through_rest() {
    let ws = Workspace::new();
    let answer = ws.post("/api/tasks/status", &json!({"id": "TEST-1", "status": "Done"}));
    assert_eq!(answer["data"]["status"], "Done", "{answer}");
    assert_eq!(answer["deferred"], Value::Null, "{answer}");
    let message = "The queued @fix job left the queue without starting: TEST-1 went Done while it waited.";
    assert_eq!(answer["dropped_job"]["message"], message, "{answer}");
    // The answer is the ticket as the drop left it: its next edit is no conflict.
    ws.post("/api/tasks/update", &json!({"id": "TEST-1", "title": "renamed", "expected_modified": answer["data"]["modified"]}));
    ws.never_runs(&state("Done", Some("@fix")));
}

#[test]
fn another_status_applies_at_once_and_keeps_the_job() {
    let ws = Workspace::new();
    let said = ws.run(&["status", "TEST-1", "HelpNeeded"]);
    assert!(said.contains("changed from Todo to HelpNeeded"), "{said}");
    assert_eq!(ws.ticket(), state("HelpNeeded", Some("@fix")));
    assert_eq!(ws.jobs("TEST-1"), ["fix queued"]);
}

#[test]
fn mcp_names_the_dropped_job() {
    let ws = Workspace::new();
    let mut child = lotar(&ws.root).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok);
    let mut call = |id: u32, method: &str, params: Value| -> Value {
        writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
        if method == "initialize" {
            writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
        }
        lines.by_ref().filter_map(|line| serde_json::from_str::<Value>(&line).ok()).find(|answer| answer["id"] == id).expect("an answer")
    };
    call(1, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}));
    let answer = call(2, "tools/call", json!({"name": "task_update", "arguments": {"id": "TEST-1", "patch": {"assignee": ""}}}));
    let task: Value = serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{answer}"))).unwrap();
    assert_eq!(task["dropped_job"]["message"], UNASSIGNED, "{task}");
    assert_eq!(task["message"], UNASSIGNED, "{task}");
    assert_eq!(ws.ticket(), state("Todo", None));
    ws.run(&["assignee", "TEST-1", "@fix"]);
    let answer = call(3, "tools/call", json!({"name": "task_bulk_update", "arguments": {"ids": ["TEST-1"], "patch": {"assignee": "ravi"}}}));
    let bulk: Value = serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{answer}"))).unwrap();
    assert_eq!(bulk["dropped_jobs"][0]["id"], "TEST-1", "{bulk}");
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
}
