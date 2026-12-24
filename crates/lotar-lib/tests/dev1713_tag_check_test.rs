//! DEV-1713: the task service checks the tags REST and MCP add against the
//! project's `issue.tags`, as the CLI does.
//!
//! A refused tag saves nothing. A tag the ticket already holds stays
//! accepted, so a ticket with a formerly allowed tag stays editable.

use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const REFUSAL: &str = "Tag 'bakend' is not allowed in this project. Valid tags: backend, ui. Did you mean 'backend'?";

fn workspace(config: &str) -> (TempDir, PathBuf, EnvVarGuard) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
    fs::write(tasks_dir.join("DEMO/config.yml"), format!("project:\n  name: Demo\n{config}")).unwrap();
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_str().unwrap());
    (tmp, tasks_dir, env)
}

fn rest(path: &str, body: &Value) -> (u16, Value) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    });
    (resp.status, serde_json::from_slice(&resp.body).unwrap())
}

fn mcp(tool: &str, arguments: &Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}).to_string();
    serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap()
}

fn seed(tasks_dir: &Path, tags: &str) -> PathBuf {
    let file = tasks_dir.join("DEMO/1.yml");
    fs::write(&file, format!("title: Seeded\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n{tags}")).unwrap();
    file
}

fn stored_tags(file: &Path) -> Vec<String> {
    let task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(file).unwrap()).unwrap();
    task["tags"].as_sequence().into_iter().flatten().map(|tag| tag.as_str().unwrap().to_string()).collect()
}

/// Every file of the workspace's project with its text.
fn snapshot(tasks_dir: &Path) -> Vec<(PathBuf, String)> {
    let mut files: Vec<_> = fs::read_dir(tasks_dir.join("DEMO"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "yml"))
        .map(|path| (path.clone(), fs::read_to_string(&path).unwrap()))
        .collect();
    files.sort();
    files
}

/// Update DEMO-1 over REST and over MCP, each from the same seeded ticket.
fn update_both(tasks_dir: &Path, seeded: &str, patch: &Value, expected: &[&str]) {
    let file = seed(tasks_dir, seeded);
    let mut body = patch.clone();
    body["id"] = json!("DEMO-1");
    let (status, body) = rest("/api/tasks/update", &body);
    assert_eq!(status, 200, "{patch}: {body}");
    assert_eq!(stored_tags(&file), expected, "REST {patch}");
    let file = seed(tasks_dir, seeded);
    let reply = mcp("task_update", &json!({"id": "DEMO-1", "patch": patch}));
    assert!(reply["error"].is_null(), "{patch}: {reply}");
    assert_eq!(stored_tags(&file), expected, "MCP {patch}");
}

#[test]
fn rest_and_mcp_refuse_a_tag_outside_the_list_and_save_nothing() {
    let (_tmp, tasks_dir, _env) = workspace("issue:\n  tags: [backend, ui]\n");
    seed(&tasks_dir, "tags: [ui]\n");
    let before = snapshot(&tasks_dir);
    for (path, body) in [
        ("/api/tasks/add", json!({"title": "New", "tags": ["ui", "bakend"]})),
        ("/api/tasks/update", json!({"id": "DEMO-1", "title": "Changed", "tags": ["ui", " bakend "]})),
    ] {
        let (status, body) = rest(path, &body);
        assert_eq!(status, 400, "{path}: {body}");
        assert_eq!(body["error"]["code"], "INVALID_ARGUMENT", "{body}");
        assert!(body.to_string().contains(REFUSAL), "{body}");
    }
    for (tool, arguments) in [
        ("task_create", json!({"title": "New", "project": "DEMO", "tags": ["ui", "bakend"]})),
        ("task_update", json!({"id": "DEMO-1", "patch": {"title": "Changed", "tags": ["ui", "bakend"]}})),
    ] {
        let reply = mcp(tool, &arguments);
        assert_eq!(reply["error"]["code"], -32602, "{tool}: {reply}");
        assert!(reply.to_string().contains(REFUSAL), "{reply}");
    }
    assert_eq!(snapshot(&tasks_dir), before);
}

#[test]
fn listed_tags_are_saved() {
    let (_tmp, tasks_dir, _env) = workspace("issue:\n  tags: [backend, ui]\n");
    let (status, body) = rest("/api/tasks/add", &json!({"title": "New", "tags": [" backend "]}));
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["data"]["tags"], json!(["backend"]));
    let reply = mcp("task_create", &json!({"title": "New", "project": "DEMO", "tags": ["ui"]}));
    assert!(reply["error"].is_null(), "{reply}");
    update_both(&tasks_dir, "tags: [ui]\n", &json!({"tags": ["ui", "backend"]}), &["ui", "backend"]);
}

#[test]
fn the_wildcard_accepts_every_tag() {
    for config in ["", "issue:\n  tags: [ui, \"*\"]\n"] {
        let (_tmp, tasks_dir, _env) = workspace(config);
        let (status, body) = rest("/api/tasks/add", &json!({"title": "New", "tags": ["anything"]}));
        assert_eq!(status, 201, "{body}");
        let reply = mcp("task_create", &json!({"title": "New", "project": "DEMO", "tags": ["anything"]}));
        assert!(reply["error"].is_null(), "{reply}");
        update_both(&tasks_dir, "", &json!({"tags": ["anything"]}), &["anything"]);
    }
}

#[test]
fn a_ticket_keeps_the_unlisted_tag_it_holds() {
    let (_tmp, tasks_dir, _env) = workspace("issue:\n  tags: [backend, ui]\n");
    let held = "tags: [legacy, ui]\n";
    update_both(&tasks_dir, held, &json!({"title": "Changed"}), &["legacy", "ui"]);
    update_both(&tasks_dir, held, &json!({"tags": ["legacy", "ui", "backend"]}), &["legacy", "ui", "backend"]);
    update_both(&tasks_dir, held, &json!({"tags": ["legacy"]}), &["legacy"]);
    update_both(&tasks_dir, held, &json!({"tags": []}), &[]);
}

/// A ticket stored without tags shows the project's default tags, so a
/// client sends them back when it adds one.
#[test]
fn unlisted_default_tags_are_kept() {
    let (_tmp, tasks_dir, _env) = workspace("default:\n  tags: [triage]\nissue:\n  tags: [backend, ui]\n");
    let (status, body) = rest("/api/tasks/add", &json!({"title": "New"}));
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["data"]["tags"], json!(["triage"]));
    update_both(&tasks_dir, "", &json!({"tags": ["triage", "ui"]}), &["triage", "ui"]);
}
