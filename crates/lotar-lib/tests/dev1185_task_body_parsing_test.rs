//! DEV-1185: REST and MCP read task create and update bodies with one parser
//! (`TaskCreate::from_json`, `TaskUpdate::from_json`), and delete sprints
//! through one service call.

use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;

struct Workspace {
    _tmp: tempfile::TempDir,
    _tasks: EnvVarGuard,
    _home: EnvVarGuard,
    server: ApiServer,
}

fn workspace() -> Workspace {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join(".tasks");
    std::fs::create_dir_all(&root).unwrap();
    let tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &root.to_string_lossy());
    let home = EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1");
    let mut server = ApiServer::new();
    lotar::routes::initialize(&mut server);
    Workspace { _tmp: tmp, _tasks: tasks, _home: home, server }
}

fn rest(server: &ApiServer, path: &str, body: &Value) -> (u16, Value) {
    let response = server.handle_request(&HttpRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: HashMap::new(),
        headers: HashMap::from([("content-type".to_string(), "application/json".to_string())]),
        body: serde_json::to_vec(body).unwrap(),
    });
    (response.status, serde_json::from_slice(&response.body).unwrap_or(Value::Null))
}

fn mcp(tool: &str, arguments: Value) -> Value {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}});
    serde_json::from_str(&lotar::mcp::server::handle_json_line(&request.to_string())).unwrap()
}

fn mcp_payload(response: &Value) -> Value {
    assert!(response.get("error").is_none(), "{response}");
    let content = response["result"]["content"].as_array().unwrap();
    serde_json::from_str(content.last().unwrap()["text"].as_str().unwrap()).unwrap()
}

#[test]
fn unknown_update_keys_are_rejected_by_rest_and_mcp() {
    let ws = workspace();
    let (status, created) = rest(&ws.server, "/api/tasks/add", &json!({"title": "Target", "project": "PB"}));
    assert_eq!(status, 201, "{created}");
    let id = created["data"]["id"].as_str().unwrap().to_string();

    let (status, body) = rest(&ws.server, "/api/tasks/update", &json!({"id": id, "tittle": "Typo"}));
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("Unknown field 'tittle'"), "{body}");

    // MCP checks the tool schema before the shared parser runs; both name
    // the key.
    let response = mcp("task_update", json!({"id": id, "patch": {"tittle": "Typo"}}));
    assert_eq!(response["error"]["code"], -32602, "{response}");
    assert!(response["error"].to_string().contains("'tittle'"), "{response}");

    // Unknown create keys too, on both.
    let (status, body) = rest(&ws.server, "/api/tasks/add", &json!({"title": "X", "project": "PB", "priorty": "High"}));
    assert_eq!(status, 400, "{body}");
    let response = mcp("task_create", json!({"title": "X", "project": "PB", "priorty": "High"}));
    assert!(response.get("error").is_some(), "{response}");
}

#[test]
fn type_wins_over_task_type_on_rest_and_mcp() {
    let ws = workspace();
    let (status, created) = rest(&ws.server, "/api/tasks/add", &json!({"title": "REST", "project": "PB", "type": "Bug", "task_type": "Feature"}));
    assert_eq!(status, 201, "{created}");
    assert_eq!(created["data"]["task_type"], "Bug", "{created}");

    let payload = mcp_payload(&mcp("task_create", json!({"title": "MCP", "project": "PB", "type": "Bug", "task_type": "Feature"})));
    assert_eq!(payload["task"]["task_type"], "Bug", "{payload}");

    // `type: null` lets the alias apply.
    let (status, created) = rest(&ws.server, "/api/tasks/add", &json!({"title": "Alias", "project": "PB", "type": null, "task_type": "Bug"}));
    assert_eq!(status, 201, "{created}");
    assert_eq!(created["data"]["task_type"], "Bug", "{created}");
}

#[test]
fn mcp_update_reads_due_and_fields_like_rest() {
    let ws = workspace();
    let (_, created) = rest(&ws.server, "/api/tasks/add", &json!({"title": "Target", "project": "PB"}));
    let id = created["data"]["id"].as_str().unwrap().to_string();

    let payload = mcp_payload(&mcp("task_update", json!({"id": id, "patch": {"due": "2030-01-02", "fields": {"team": "core"}}})));
    assert!(payload["due_date"].as_str().unwrap_or_default().starts_with("2030-01-02"), "{payload}");
    assert_eq!(payload["custom_fields"]["team"], "core", "{payload}");

    // A non-string tag is an error, not silently dropped.
    let response = mcp("task_update", json!({"id": id, "patch": {"tags": ["ok", 5]}}));
    assert!(response.get("error").is_some(), "{response}");
}

#[test]
fn invalid_status_keeps_mcp_suggestions_and_rest_lists_allowed_values() {
    let ws = workspace();
    let response = mcp("task_create", json!({"title": "Bad", "project": "PB", "status": "Nope"}));
    let error = &response["error"];
    assert_eq!(error["code"], -32602, "{response}");
    assert!(error["message"].as_str().unwrap().contains("Status validation failed"), "{response}");
    assert_eq!(error["data"]["field"], "status", "{response}");

    let (status, body) = rest(&ws.server, "/api/tasks/add", &json!({"title": "Bad", "project": "PB", "status": "Nope"}));
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("Valid statuses"), "{body}");
}

#[test]
fn sprint_delete_answers_the_same_on_rest_and_mcp() {
    let ws = workspace();
    for label in ["One", "Two"] {
        let (status, body) = rest(&ws.server, "/api/sprints/create", &json!({"label": label}));
        assert_eq!(status, 200, "{body}");
    }
    let (status, rest_answer) = rest(&ws.server, "/api/sprints/delete", &json!({"sprint": 1}));
    assert_eq!(status, 200, "{rest_answer}");
    let mcp_answer = mcp_payload(&mcp("sprint_delete", json!({"sprint_id": 2})));
    for key in ["status", "deleted", "removed_references", "updated_tasks"] {
        assert_eq!(rest_answer["data"][key], mcp_answer[key], "{key}: {rest_answer} vs {mcp_answer}");
    }
    assert_eq!(mcp_answer["sprint_label"], "Two");

    let response = mcp("sprint_delete", json!({"sprint_id": 2}));
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert!(response.to_string().contains("Sprint #2 not found"), "{response}");
    let (status, _) = rest(&ws.server, "/api/sprints/delete", &json!({"sprint": 1}));
    assert_eq!(status, 404);
}

/// DEV-1253: a sprint whose file is gone but whose task reference cleanup
/// failed. A task file still names the sprint and its project folder is
/// read-only, so the cleanup cannot lock or write it.
#[cfg(unix)]
fn workspace_with_stuck_reference() -> (Workspace, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let ws = workspace();
    let root = std::path::PathBuf::from(std::env::var("LOTAR_TASKS_DIR").unwrap());
    let (status, body) = rest(&ws.server, "/api/sprints/create", &json!({"label": "Stuck"}));
    assert_eq!(status, 200, "{body}");
    let project = root.join("PB");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("1.yml"), "title: Member\nstatus: Todo\nsprints: [1]\n").unwrap();
    std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o555)).unwrap();
    (ws, project)
}

#[cfg(unix)]
fn writable(project: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(project, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_failed_cleanup_after_sprint_delete_names_the_cleanup() {
    const CLEANUP: &str = "Sprint #1 deleted, but cleaning task references failed: ";

    let (ws, project) = workspace_with_stuck_reference();
    let (status, body) = rest(&ws.server, "/api/sprints/delete", &json!({"sprint": 1, "cleanup_missing": true}));
    writable(&project);
    assert_eq!(status, 500, "{body}");
    assert!(body["error"]["message"].as_str().unwrap().starts_with(CLEANUP), "{body}");
    assert!(!project.parent().unwrap().join("@sprints/1.yml").exists());
    drop(ws);

    let (ws, project) = workspace_with_stuck_reference();
    let response = mcp("sprint_delete", json!({"sprint_id": 1, "cleanup_missing": true}));
    writable(&project);
    let text = response.to_string();
    assert!(text.contains(CLEANUP.trim_end_matches(": ")), "{response}");
    assert!(text.contains(CLEANUP), "{response}");
    assert!(!text.contains("Failed to delete sprint"), "{response}");
    drop(ws);

    let (ws, project) = workspace_with_stuck_reference();
    let root = project.parent().unwrap().to_path_buf();
    let output = crate::common::cargo_bin_silent()
        .current_dir(root.parent().unwrap())
        .env("LOTAR_TASKS_DIR", &root)
        .args(["sprint", "delete", "1", "--force", "--cleanup-missing"])
        .output()
        .unwrap();
    writable(&project);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains(CLEANUP), "{stderr}");
    assert!(!stderr.contains("Failed to delete sprint"), "{stderr}");
    drop(ws);
}
