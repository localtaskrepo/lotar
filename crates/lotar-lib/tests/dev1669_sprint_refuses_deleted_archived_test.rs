//! DEV-1669: `sprint add` and `sprint move` refuse soft-deleted and archived
//! tickets in the CLI, REST and MCP, and write nothing when one of several
//! is refused. `sprint remove` still takes them out of a sprint.

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

const DELETED: &str = "Task 'RS-2' is soft-deleted; restore it before adding it to a sprint";
const ARCHIVED: &str = "Task 'RS-3' is archived and read-only";

struct Workspace {
    _tmp: tempfile::TempDir,
    tasks: PathBuf,
}

/// RS-1 active, RS-2 soft-deleted, RS-3 archived, RS-4 active and in sprint 2;
/// sprint 1 is empty.
fn workspace() -> Workspace {
    let ws = active_workspace();
    ok(&ws, &["sprint", "add", "--sprint", "2", "RS-4"]);
    ok(&ws, &["task", "delete", "RS-2", "--force"]);
    ok(&ws, &["task", "archive", "RS-3"]);
    ws
}

/// Four active tickets and two empty sprints.
fn active_workspace() -> Workspace {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: RS\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
    let ws = Workspace { _tmp: tmp, tasks };
    for title in ["one", "two", "three", "four"] {
        ok(&ws, &["add", title]);
    }
    for label in ["Alpha", "Beta"] {
        ok(&ws, &["sprint", "create", "--label", label]);
    }
    ws
}

fn run(ws: &Workspace, args: &[&str]) -> std::process::Output {
    let mut cmd = silent_in(ws.tasks.parent().unwrap());
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks);
    cmd.output_of(args)
}

fn ok(ws: &Workspace, args: &[&str]) -> String {
    let out = run(ws, args);
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The command exits 1 and prints `message`.
fn refused(ws: &Workspace, args: &[&str], message: &str) {
    let out = run(ws, args);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{args:?}: {}{stderr}", String::from_utf8_lossy(&out.stdout));
    assert!(stderr.contains(message), "{args:?}: {stderr}");
}

/// The sprint's file, byte for byte.
fn sprint_file(ws: &Workspace, sprint: u32) -> String {
    std::fs::read_to_string(ws.tasks.join(format!("@sprints/{sprint}.yml"))).unwrap()
}

fn members(ws: &Workspace, sprint: u32) -> Vec<String> {
    let sprint: Value = serde_yaml_ng::from_str(&sprint_file(ws, sprint)).unwrap();
    let ids = sprint["tasks"].as_array().cloned().unwrap_or_default();
    ids.iter().map(|entry| entry.as_str().or_else(|| entry["id"].as_str()).unwrap().to_string()).collect()
}

#[test]
fn cli_refuses_deleted_and_archived_tickets_and_writes_nothing() {
    let ws = workspace();
    let before = (sprint_file(&ws, 1), sprint_file(&ws, 2));
    for command in ["add", "move"] {
        for (id, message) in [("RS-2", DELETED), ("2", DELETED), ("RS-3", ARCHIVED), ("3", ARCHIVED)] {
            refused(&ws, &["sprint", command, "--sprint", "1", id], message);
            refused(&ws, &["sprint", command, "--sprint", "1", "RS-1", "RS-4", id], message);
        }
    }
    refused(&ws, &["--force-archived", "sprint", "add", "--sprint", "1", "RS-2"], DELETED);
    assert_eq!((sprint_file(&ws, 1), sprint_file(&ws, 2)), before, "a refused call writes nothing");

    ok(&ws, &["--force-archived", "sprint", "add", "--sprint", "1", "RS-3"]);
    assert_eq!(members(&ws, 1), ["RS-3"]);
    ok(&ws, &["--force-archived", "sprint", "move", "--sprint", "2", "RS-3"]);
    assert!(members(&ws, 1).is_empty());
    assert_eq!(members(&ws, 2), ["RS-4", "RS-3"]);
}

/// The cleanup of missing sprints runs before the change, so a refused call
/// must stop ahead of it too.
#[test]
fn a_refused_call_does_not_clean_up_missing_sprints() {
    let ws = workspace();
    let file = ws.tasks.join("RS/1.yml");
    let with_missing = format!("{}sprints: [99]\n", std::fs::read_to_string(&file).unwrap());
    std::fs::write(&file, &with_missing).unwrap();
    refused(&ws, &["sprint", "add", "--sprint", "1", "--cleanup-missing", "RS-1", "RS-2"], DELETED);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), with_missing);
    ok(&ws, &["sprint", "add", "--sprint", "1", "--cleanup-missing", "RS-1"]);
    assert_ne!(std::fs::read_to_string(&file).unwrap(), with_missing, "the fixture has a reference to clean up");
}

#[test]
fn memberships_survive_delete_archive_and_restore_and_can_be_removed() {
    let ws = active_workspace();
    ok(&ws, &["sprint", "add", "--sprint", "1", "RS-1", "RS-2", "RS-3"]);
    ok(&ws, &["task", "delete", "RS-2", "--force"]);
    ok(&ws, &["task", "archive", "RS-3"]);
    assert_eq!(members(&ws, 1), ["RS-1", "RS-2", "RS-3"]);

    ok(&ws, &["task", "restore", "RS-2"]);
    assert!(ok(&ws, &["list", "sprint:1"]).contains("RS-2"), "restored in its sprint");

    ok(&ws, &["task", "delete", "RS-2", "--force"]);
    ok(&ws, &["sprint", "remove", "--sprint", "1", "RS-2", "RS-3"]);
    assert_eq!(members(&ws, 1), ["RS-1"]);
}

#[test]
fn rest_and_mcp_refuse_deleted_and_archived_tickets() {
    let ws = workspace();
    let _env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let post = |path: &str, query: &[(&str, &str)], body: Value| -> (u16, String) {
        let response = api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: path.into(),
            query: query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            headers: HashMap::new(),
            body: serde_json::to_vec(&body).unwrap(),
        });
        (response.status, String::from_utf8(response.body).unwrap())
    };
    let call = |name: &str, arguments: Value| -> Value {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}).to_string();
        serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap()
    };
    let is_error = |resp: &Value| resp.get("error").is_some() || resp["result"]["isError"].as_bool() == Some(true);

    let before = (sprint_file(&ws, 1), sprint_file(&ws, 2));
    for force_single in [false, true] {
        for (id, message) in [("RS-2", DELETED), ("RS-3", ARCHIVED)] {
            let body = json!({"sprint": 1, "tasks": ["RS-1", "RS-4", id], "force_single": force_single, "cleanup_missing": true});
            let (status, answer) = post("/api/sprints/add", &[], body.clone());
            assert_eq!(status, 400, "{answer}");
            assert!(answer.contains(message), "{answer}");
            let resp = call("sprint_add", body);
            assert!(is_error(&resp), "{resp}");
            assert!(resp.to_string().contains(message), "{resp}");
        }
    }
    assert_eq!((sprint_file(&ws, 1), sprint_file(&ws, 2)), before, "a refused call writes nothing");

    let archived = json!({"sprint": 1, "tasks": ["RS-3"]});
    let (status, answer) = post("/api/sprints/add", &[("force_archived", "true")], archived.clone());
    assert_eq!(status, 200, "{answer}");
    assert_eq!(members(&ws, 1), ["RS-3"]);
    let (status, answer) = post("/api/sprints/remove", &[], archived.clone());
    assert_eq!(status, 200, "{answer}");
    assert!(members(&ws, 1).is_empty());

    let mut forced = archived.clone();
    forced["force_archived"] = json!(true);
    let resp = call("sprint_add", forced);
    assert!(!is_error(&resp), "{resp}");
    assert_eq!(members(&ws, 1), ["RS-3"]);
    let resp = call("sprint_remove", archived);
    assert!(!is_error(&resp), "{resp}");
    assert!(members(&ws, 1).is_empty());

    let tools: Value =
        serde_json::from_str(&lotar::mcp::server::handle_json_line(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string())).unwrap();
    let add = tools["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "sprint_add").unwrap();
    assert!(add["inputSchema"]["properties"]["force_archived"].is_object(), "{add}");
}
