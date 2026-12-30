//! DEV-2390: a refused MCP comment edit, delete or restore is an `isError`
//! result with its reason, not `-32603 Internal error`, with and without a
//! running `lotar serve`.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, queue_lotar};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

struct Workspace {
    fixtures: TestFixtures,
    server: Option<Child>,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(server) = &mut self.server {
            let _ = server.kill();
            let _ = server.wait();
        }
    }
}

impl Workspace {
    /// TEST-1 has a deleted comment, TEST-2 is archived, TEST-3 is deleted,
    /// and the deleted answer #2 of TEST-4 has a successor, #3.
    fn new(served: bool) -> Self {
        let fixtures = TestFixtures::new();
        std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
        let mut ws = Self { fixtures, server: None };
        for id in ["TEST-1", "TEST-2", "TEST-3"] {
            ws.lotar().succeeds(&["add", id]);
            ws.lotar().succeeds(&["comment", id, "a note"]);
        }
        ws.lotar().succeeds(&["comment", "TEST-1", "--delete", "1"]);
        ws.lotar().succeeds(&["task", "archive", "TEST-2"]);
        ws.lotar().succeeds(&["task", "delete", "TEST-3", "--yes"]);
        ws.lotar().succeeds(&["add", "TEST-4"]);
        ws.lotar().succeeds(&["comment", "TEST-4", "--question", "Which?", "--option", "a: A", "--option", "b: B"]);
        ws.lotar().succeeds(&["comment", "TEST-4", "--answer", "b"]);
        ws.lotar().succeeds(&["comment", "TEST-4", "--delete", "2"]);
        ws.lotar().succeeds(&["comment", "TEST-4", "--answer", "a"]);
        if served {
            ws.serve();
        }
        ws
    }

    fn lotar(&self) -> Command {
        let mut cmd = queue_lotar(self.fixtures.get_temp_path(), self.fixtures.get_temp_path().join("queue"));
        for name in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT", "LOTAR_MCP_TOOLS"] {
            cmd.env_remove(name);
        }
        cmd
    }

    fn serve(&mut self) {
        let mut child = self.lotar().args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        self.server = Some(child);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if line.contains("URL:") {
                    let _ = tx.send(());
                }
            }
        });
        assert!(rx.recv_timeout(Duration::from_secs(60)).is_ok(), "lotar serve did not start");
        let out = self.lotar().arg("--verbose").succeeds(&["comment", "TEST-1", "served"]);
        assert!(String::from_utf8_lossy(&out.stderr).contains("Writing through the running instance at"), "{out:?}");
    }

    /// The answers of one `lotar mcp` session to `tool`, as a `tools/call`
    /// and as a direct method.
    fn call(&self, tool: &str, arguments: &Value) -> [Value; 2] {
        let frames = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}),
            json!({"jsonrpc": "2.0", "id": 3, "method": tool.replacen('_', "/", 1), "params": arguments}),
        ];
        let mut child = self.lotar().arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        for frame in frames {
            writeln!(stdin, "{frame}").unwrap();
        }
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        let answers: Vec<Value> = String::from_utf8_lossy(&out.stdout).lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        [2, 3].map(|id| answers.iter().find(|answer| answer["id"] == id).unwrap_or_else(|| panic!("no answer {id}: {answers:?}")).clone())
    }

    fn file(&self, id: &str) -> PathBuf {
        let number = id.trim_start_matches("TEST-");
        let project = self.fixtures.tasks_root.join("TEST");
        [project.join(format!("{number}.yml")), project.join(format!("@archive/{number}.yml"))]
            .into_iter()
            .find(|path| path.exists())
            .unwrap_or_else(|| panic!("no file for {id}"))
    }
}

fn arguments(tool: &str, id: &str, index: usize) -> Value {
    let mut arguments = json!({"id": id, "index": index});
    if tool == "task_comment_update" {
        arguments["text"] = "changed".into();
    }
    arguments
}

const TOOLS: [&str; 3] = ["task_comment_update", "task_comment_delete", "task_comment_restore"];

fn refusals_are_tool_results(served: bool) {
    let ws = Workspace::new(served);
    let mut cases = vec![
        ("task_comment_update", "TEST-1", 0, "Comment #1 is deleted; restore it first"),
        ("task_comment_restore", "TEST-4", 1, "comment #2 can't be restored: its question is answered by comment #3 already; delete #3 first"),
    ];
    for tool in TOOLS {
        cases.push((tool, "TEST-2", 0, "Task 'TEST-2' is archived and read-only; unarchive it first"));
        cases.push((tool, "TEST-3", 0, "Task 'TEST-3' is deleted; restore it before modifying it"));
    }
    for (tool, id, index, reason) in cases {
        let before = std::fs::read_to_string(ws.file(id)).unwrap();
        for answer in ws.call(tool, &arguments(tool, id, index)) {
            assert!(answer.get("error").is_none(), "{tool} {id}: {answer}");
            assert_eq!(answer["result"]["isError"], true, "{tool} {id}: {answer}");
            let text = answer["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains(reason), "{tool} {id}: {text}");
        }
        assert_eq!(std::fs::read_to_string(ws.file(id)).unwrap(), before, "{tool} {id} writes nothing");
    }
}

#[test]
fn refusals_are_tool_results_without_an_instance() {
    refusals_are_tool_results(false);
}

#[test]
fn refusals_are_tool_results_through_the_running_instance() {
    refusals_are_tool_results(true);
}

fn other_failures_keep_their_answer(served: bool) {
    let ws = Workspace::new(served);
    for tool in TOOLS {
        for answer in ws.call(tool, &arguments(tool, "TEST-99", 0)) {
            assert_eq!(answer["result"]["isError"], true, "{tool}: {answer}");
            assert!(answer["result"]["content"][0]["text"].as_str().unwrap().contains("Task 'TEST-99' not found"), "{tool}: {answer}");
        }
        for answer in ws.call(tool, &arguments(tool, "TEST-1", 9)) {
            assert_eq!(answer["error"]["code"], -32602, "{tool}: {answer}");
            assert_eq!(answer["error"]["message"], "Invalid comment index", "{tool}: {answer}");
        }
        for missing in ["id", "index", "text"] {
            let mut arguments = arguments(tool, "TEST-1", 0);
            if arguments.as_object_mut().unwrap().remove(missing).is_some() {
                for answer in ws.call(tool, &arguments) {
                    assert_eq!(answer["error"]["code"], -32602, "{tool} without {missing}: {answer}");
                }
            }
        }
    }
    let answer = json!({"id": "TEST-4", "answer": {"choice": "z"}});
    for answer in ws.call("task_comment_add", &answer) {
        assert_eq!(answer["error"]["code"], -32602, "{answer}");
    }

    // The folder can't be written, then the ticket can't be read.
    let project = ws.fixtures.tasks_root.join("TEST");
    let changes = [("task_comment_update", "TEST-4", 0), ("task_comment_delete", "TEST-4", 0), ("task_comment_restore", "TEST-1", 0)];
    let faults = |what: &str| {
        for (tool, id, index) in changes {
            for answer in ws.call(tool, &arguments(tool, id, index)) {
                assert_eq!(answer["error"]["code"], -32603, "{what}, {tool}: {answer}");
            }
        }
    };
    let chmod = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    chmod(&project, 0o555);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| faults("read-only folder")));
    chmod(&project, 0o755);
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    for id in ["TEST-1", "TEST-4"] {
        chmod(&ws.file(id), 0o000);
    }
    faults("unreadable file");
}

#[test]
fn other_failures_keep_their_answer_without_an_instance() {
    other_failures_keep_their_answer(false);
}

#[test]
fn other_failures_keep_their_answer_through_the_running_instance() {
    other_failures_keep_their_answer(true);
}
