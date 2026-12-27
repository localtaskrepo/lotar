//! DEV-1935: the sprint commands and routes print their list as `[]` when it
//! has no entries, and still leave out empty extras.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use tempfile::TempDir;

fn empty_workspace() -> TempDir {
    let tmp = crate::common::temp_dir();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
    tmp
}

fn assert_empty_list(payload: &Value, key: &str, context: &str) {
    assert_eq!(payload[key], json!([]), "{context}: {payload}");
    assert_eq!(payload["count"], 0, "{context}: {payload}");
    for extra in ["missing_sprints", "integrity", "warnings"] {
        assert!(payload.get(extra).is_none(), "{context} leaves out {extra}: {payload}");
    }
}

fn assert_command(command: &str, key: &str) {
    let tmp = empty_workspace();
    let mut cmd = silent_in(tmp.path());
    cmd.env_remove("LOTAR_TASKS_DIR");
    let payload = cmd.json_ok(&["--format", "json", "sprint", command]);
    assert_empty_list(&payload, key, command);
}

#[test]
fn sprint_list_prints_an_empty_list() {
    assert_command("list", "sprints");
}

#[test]
fn sprint_calendar_prints_an_empty_list() {
    assert_command("calendar", "sprints");
}

#[test]
fn sprint_velocity_prints_an_empty_list() {
    assert_command("velocity", "entries");
}

#[test]
fn sprint_backlog_prints_an_empty_list() {
    assert_command("backlog", "tasks");
}

#[test]
fn the_sprint_routes_send_an_empty_list() {
    let tmp = empty_workspace();
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tmp.path().join(".tasks").to_string_lossy());
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    for (path, key) in [("/api/sprints/list", "sprints"), ("/api/sprints/velocity", "entries"), ("/api/sprints/backlog", "tasks")] {
        let resp = api.handle_request(&lotar::api_server::HttpRequest {
            method: "GET".to_string(),
            path: path.to_string(),
            query: Default::default(),
            headers: Default::default(),
            body: Vec::new(),
        });
        let body: Value = serde_json::from_slice(&resp.body).unwrap();
        assert_empty_list(body.get("data").unwrap_or(&body), key, path);
    }
}
