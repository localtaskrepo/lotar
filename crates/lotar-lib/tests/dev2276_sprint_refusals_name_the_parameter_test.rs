//! DEV-2276: a refused sprint change names the parameter that lets it
//! through on each surface: `--allow-closed` and `--sprint` on the command
//! line, `allow_closed` and `sprint` in REST and MCP. Also the other refusals
//! of the MCP sprint tools.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use crate::common::mcp::tool_call;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

const CLOSED: &str = "Sprint #1 (First) is closed. Pass --allow-closed (REST and MCP: allow_closed) to override.";
const NO_ACTIVE: &str = "No active sprint found. Pass the sprint with --sprint <id> (REST and MCP: sprint).";

struct Workspace {
    tmp: TempDir,
    tasks: PathBuf,
    _env: EnvVarGuard,
}

/// Sprint 1 is closed and holds GA-1 and GA-2, sprint 2 is pending; no sprint
/// is active.
fn workspace() -> Workspace {
    let tmp = TempDir::new().unwrap();
    let tasks = tmp.path().join(".tasks");
    fs::create_dir_all(tasks.join("@sprints")).unwrap();
    fs::create_dir_all(tasks.join("GA")).unwrap();
    fs::write(tasks.join("config.yml"), "default:\n  project: GA\n").unwrap();
    for id in 1..=3 {
        fs::write(tasks.join(format!("GA/{id}.yml")), format!("title: Ticket {id}\nstatus: Todo\n")).unwrap();
    }
    let closed = "plan:\n  label: First\nactual:\n  started_at: 2026-01-01T09:00:00Z\n  closed_at: 2026-01-10T09:00:00Z\ntasks:\n  - id: GA-1\n  - id: GA-2\n";
    fs::write(tasks.join("@sprints/1.yml"), closed).unwrap();
    fs::write(tasks.join("@sprints/2.yml"), "plan:\n  label: Second\n").unwrap();
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());
    Workspace { tmp, tasks, _env: env }
}

impl Workspace {
    fn sprint_files(&self) -> [Option<String>; 2] {
        [1, 2].map(|id| fs::read_to_string(self.tasks.join(format!("@sprints/{id}.yml"))).ok())
    }
}

/// The error text of a refused tool call, with its JSON-RPC code (none for an
/// `isError` result).
fn mcp_refusal(tool: &str, arguments: &Value) -> (Option<i64>, String) {
    let answer = tool_call(1, tool, arguments);
    if let Some(error) = answer.get("error") {
        return (error["code"].as_i64(), error["message"].as_str().unwrap().to_string());
    }
    assert_eq!(answer["result"]["isError"], true, "{tool} {arguments}: {answer}");
    (None, answer["result"]["content"][0]["text"].as_str().unwrap().to_string())
}

fn rest(path: &str, body: &Value) -> (u16, String) {
    let mut server = ApiServer::new();
    lotar::routes::initialize(&mut server);
    let response = server.handle_request(&HttpRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: HashMap::new(),
        headers: HashMap::from([("content-type".to_string(), "application/json".to_string())]),
        body: serde_json::to_vec(body).unwrap(),
    });
    let body: Value = serde_json::from_slice(&response.body).unwrap();
    (response.status, body["error"]["message"].as_str().unwrap_or_default().to_string())
}

#[test]
fn mcp_names_its_own_parameters() {
    let ws = workspace();
    let before = ws.sprint_files();
    for (tool, arguments, message) in [
        ("sprint_add", json!({"sprint": 1, "tasks": ["GA-3"]}), CLOSED),
        ("sprint_reorder", json!({"sprint": 1, "task": "GA-2", "before": "GA-1"}), CLOSED),
        ("sprint_add", json!({"tasks": ["GA-3"]}), NO_ACTIVE),
        ("sprint_remove", json!({"tasks": ["GA-1"]}), NO_ACTIVE),
    ] {
        let (_, text) = mcp_refusal(tool, &arguments);
        assert!(text.contains(message), "{tool} {arguments}: {text}");
    }
    assert_eq!(ws.sprint_files(), before, "a refused call writes nothing");

    // The advice works as written.
    for (tool, arguments) in [
        ("sprint_add", json!({"sprint": 1, "tasks": ["GA-3"], "allow_closed": true})),
        ("sprint_reorder", json!({"sprint": 1, "task": "GA-2", "before": "GA-1", "allow_closed": true})),
        ("sprint_remove", json!({"sprint": 1, "tasks": ["GA-1"]})),
    ] {
        let answer = tool_call(1, tool, &arguments);
        assert!(answer["error"].is_null() && answer["result"]["isError"] != true, "{tool} {arguments}: {answer}");
    }
}

#[test]
fn rest_names_its_own_fields() {
    let ws = workspace();
    let before = ws.sprint_files();
    for (path, body, message) in [
        ("/api/sprints/add", json!({"sprint": 1, "tasks": ["GA-3"]}), CLOSED),
        ("/api/sprints/order", json!({"sprint": 1, "task": "GA-2", "before": "GA-1"}), CLOSED),
        ("/api/sprints/add", json!({"tasks": ["GA-3"]}), NO_ACTIVE),
        ("/api/sprints/remove", json!({"tasks": ["GA-1"]}), NO_ACTIVE),
    ] {
        let (status, text) = rest(path, &body);
        assert_eq!(status, 400, "{path} {body}: {text}");
        assert!(text.contains(message), "{path} {body}: {text}");
    }
    assert_eq!(ws.sprint_files(), before, "a refused call writes nothing");

    let (status, text) = rest("/api/sprints/add", &json!({"sprint": 1, "tasks": ["GA-3"], "allow_closed": true}));
    assert_eq!(status, 200, "{text}");
}

#[test]
fn the_command_line_names_its_flags() {
    let ws = workspace();
    for (args, message) in [
        (vec!["sprint", "add", "--sprint", "1", "GA-3"], CLOSED),
        (vec!["sprint", "move", "--sprint", "1", "GA-3"], CLOSED),
        (vec!["sprint", "add", "GA-3"], NO_ACTIVE),
        (vec!["sprint", "remove", "GA-1"], NO_ACTIVE),
    ] {
        let out = silent_in(ws.tmp.path()).env("LOTAR_TASKS_DIR", &ws.tasks).output_of(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && stderr.contains(message), "{args:?}: {stderr}");
    }
}

#[test]
fn mcp_velocity_refuses_an_unknown_metric() {
    let _ws = workspace();
    let (code, text) = mcp_refusal("sprint_velocity", &json!({"metric": "days"}));
    assert_eq!((code, text.as_str()), (Some(-32602), "Unsupported metric 'days'. Use tasks, points, or hours."));
}

#[test]
fn mcp_refuses_a_blank_or_invalid_sprint() {
    let ws = workspace();
    let before = ws.sprint_files();
    for (arguments, message) in [
        (json!({"sprint": " "}), "sprint must be a sprint reference like '#1' or keyword when provided"),
        (json!({"sprint": "later"}), "a keyword (active, next, previous)"),
        (json!({"sprint": 9}), "Sprint #9 not found"),
    ] {
        for tool in ["sprint_add", "sprint_remove"] {
            let mut arguments = arguments.clone();
            arguments["tasks"] = json!(["GA-1"]);
            let (_, text) = mcp_refusal(tool, &arguments);
            assert!(text.contains(message), "{tool} {arguments}: {text}");
        }
    }
    for (arguments, message) in
        [(json!({"sprint": " "}), "Missing sprint id"), (json!({"sprint": "later"}), "sprint must be a positive number, '#N' or a keyword")]
    {
        for tool in ["sprint_get", "sprint_delete"] {
            let (code, text) = mcp_refusal(tool, &arguments);
            assert_eq!(code, Some(-32602), "{tool} {arguments}: {text}");
            assert!(text.contains(message), "{tool} {arguments}: {text}");
        }
    }
    assert_eq!(ws.sprint_files(), before, "a refused call writes nothing");
}

#[test]
fn mcp_delete_of_an_unknown_sprint_changes_nothing() {
    let ws = workspace();
    let ticket = ws.tasks.join("GA/3.yml");
    let dangling = "title: Ticket 3\nstatus: Todo\nsprints: [9]\n";
    fs::write(&ticket, dangling).unwrap();
    let before = ws.sprint_files();
    for cleanup in [false, true] {
        let (code, text) = mcp_refusal("sprint_delete", &json!({"sprint": 9, "cleanup_missing": cleanup}));
        assert_eq!((code, text.as_str()), (None, "Sprint #9 not found"));
    }
    assert_eq!(ws.sprint_files(), before);
    assert_eq!(fs::read_to_string(&ticket).unwrap(), dangling);
}

#[test]
fn mcp_delete_reports_dangling_references_and_cleans_them_up_when_asked() {
    for (cleanup, summary, removed) in [
        (false, "Deleted Second. Missing sprint references detected: #2. Re-run with cleanup_missing=true to remove them.", 0),
        (true, "Deleted Second. Removed 1 dangling sprint reference(s) across 1 task(s).", 1),
    ] {
        let ws = workspace();
        let ticket = ws.tasks.join("GA/3.yml");
        fs::write(&ticket, "title: Ticket 3\nstatus: Todo\nsprints: [2]\n").unwrap();
        let answer = tool_call(1, "sprint_delete", &json!({"sprint": 2, "cleanup_missing": cleanup}));
        assert_eq!(answer["result"]["content"][0]["text"], summary, "{answer}");
        let payload: Value = serde_json::from_str(answer["result"]["content"][1]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["removed_references"], removed, "{payload}");
        assert!(!ws.tasks.join("@sprints/2.yml").exists());
        assert_eq!(fs::read_to_string(&ticket).unwrap().contains("sprints"), !cleanup);
    }

    let _ws = workspace();
    let answer = tool_call(1, "sprint_delete", &json!({"sprint": 2, "cleanup_missing": true}));
    assert_eq!(answer["result"]["content"][0]["text"], "Deleted Second. No dangling sprint references required cleanup.", "{answer}");
}
