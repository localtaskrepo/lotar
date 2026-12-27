//! DEV-2182: moving a ticket to another sprint takes it out of its open
//! sprints only. A closed sprint keeps it, and so its reports, unless
//! `allow_closed` is given; CLI, REST and MCP alike.

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;
use common::mcp::tool_call;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::services::task_service::TaskService;
use lotar::storage::manager::Storage;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

struct Workspace {
    _tmp: tempfile::TempDir,
    tasks: PathBuf,
    _env: [EnvVarGuard; 3],
}

impl Workspace {
    /// Sprint 1 is closed and holds SC-1 (Done), SC-2 and SC-3; the open
    /// sprint 2 holds SC-2 too; sprint 3 is open and empty.
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = tmp.path().join(".tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        std::fs::write(tasks.join("config.yml"), "default:\n  project: SC\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
        let env = [
            EnvVarGuard::set("LOTAR_TASKS_DIR", tasks.to_str().unwrap()),
            EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
            EnvVarGuard::clear("LOTAR_PROJECT"),
        ];
        let ws = Self { _tmp: tmp, tasks, _env: env };
        for title in ["one", "two", "three"] {
            ws.cli(&["add", title]);
        }
        for label in ["Alpha", "Beta", "Gamma"] {
            ws.cli(&["sprint", "create", "--label", label]);
        }
        ws.cli(&["sprint", "add", "--sprint", "1", "SC-1", "SC-2", "SC-3"]);
        ws.cli(&["sprint", "start", "1"]);
        ws.cli(&["status", "SC-1", "Done"]);
        ws.cli(&["sprint", "close", "1"]);
        ws.cli(&["sprint", "add", "--sprint", "2", "SC-2"]);
        ws
    }

    fn cli(&self, args: &[&str]) -> Value {
        let mut cmd = silent_in(self.tasks.parent().unwrap());
        cmd.env("LOTAR_TASKS_DIR", &self.tasks);
        serde_json::from_str(&cmd.stdout_ok(&[&["--format", "json"], args].concat())).unwrap()
    }

    fn sprints(&self, id: &str) -> Vec<u32> {
        TaskService::get(&Storage::new(&self.tasks), id, None).unwrap().sprints
    }

    fn closed_sprint_reports(&self) -> [Value; 3] {
        [&["sprint", "review", "1"][..], &["sprint", "stats", "1"], &["sprint", "velocity"]].map(|args| self.cli(args))
    }
}

/// `change(sprint, ticket, allow_closed)` moves the ticket and returns the
/// answer's `replaced`.
fn moves_keep_closed_sprints(ws: &Workspace, change: &dyn Fn(u32, &str, bool) -> Value) {
    let before = ws.closed_sprint_reports();
    assert_eq!(before[0]["metrics"]["total_tasks"], 3, "{}", before[0]);

    // In a closed and an open sprint: only the open one is left.
    assert_eq!(change(3, "SC-2", false), json!([{"task_id": "SC-2", "previous": [2]}]));
    assert_eq!(ws.sprints("SC-2"), [1, 3]);
    // In a closed sprint only: nothing is left, so nothing is named.
    assert_eq!(change(3, "SC-3", false), json!([]));
    assert_eq!(ws.sprints("SC-3"), [1, 3]);
    // Already in the target and a closed sprint: nothing to change.
    assert_eq!(change(3, "SC-3", false), json!([]));
    assert_eq!(ws.sprints("SC-3"), [1, 3]);
    assert_eq!(ws.closed_sprint_reports(), before);

    assert_eq!(change(2, "SC-2", true), json!([{"task_id": "SC-2", "previous": [1, 3]}]));
    assert_eq!(ws.sprints("SC-2"), [2]);
}

fn cli_moves(command: &[&str]) {
    let ws = Workspace::new();
    moves_keep_closed_sprints(&ws, &|sprint, ticket, allow_closed| {
        let sprint = sprint.to_string();
        let mut args = [&["sprint"], command, &["--sprint", &sprint, ticket]].concat();
        if allow_closed {
            args.push("--allow-closed");
        }
        ws.cli(&args).get("replaced").cloned().unwrap_or_else(|| json!([]))
    });
}

#[test]
fn cli_move_keeps_closed_sprints() {
    cli_moves(&["move"]);
}

#[test]
fn cli_add_with_force_keeps_closed_sprints() {
    cli_moves(&["add", "--force"]);
}

#[test]
fn rest_force_single_keeps_closed_sprints() {
    let ws = Workspace::new();
    moves_keep_closed_sprints(&ws, &|sprint, ticket, allow_closed| {
        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        let body = json!({"sprint": sprint, "tasks": [ticket], "force_single": true, "allow_closed": allow_closed});
        let response = api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: "/api/sprints/add".into(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: serde_json::to_vec(&body).unwrap(),
        });
        let answer: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(response.status, 200, "{answer}");
        answer["data"].get("replaced").cloned().unwrap_or_else(|| json!([]))
    });
}

#[test]
fn mcp_force_single_keeps_closed_sprints() {
    let ws = Workspace::new();
    moves_keep_closed_sprints(&ws, &|sprint, ticket, allow_closed| {
        let answer = tool_call(1, "sprint_add", &json!({"sprint": sprint, "tasks": [ticket], "force_single": true, "allow_closed": allow_closed}));
        assert!(answer.get("error").is_none() && answer["result"]["isError"] != true, "{answer}");
        // A move answers with a sentence before its JSON.
        let text = answer["result"]["content"].as_array().unwrap().last().unwrap()["text"].as_str().unwrap();
        serde_json::from_str::<Value>(text).unwrap().get("replaced").cloned().unwrap_or_else(|| json!([]))
    });
}
