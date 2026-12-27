//! DEV-2156: agent profiles and attachments take `project=ab` for project
//! `AB`, also on a disk that keeps `ab` and `AB` apart. The event stream's
//! test is `web_api_integration_test::sse_project_filter_takes_any_letter_case`.

use crate::common;
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::services::attachment_service::AttachmentService;
use serde_json::{Value, json};
use std::path::PathBuf;

struct Workspace {
    _tmp: tempfile::TempDir,
    tasks: PathBuf,
    api: ApiServer,
    _env: [EnvVarGuard; 3],
}

/// `AB` has an agent and an attachment folder of its own.
fn workspace() -> Workspace {
    let tmp = common::temp_dir();
    let tasks = tmp.path().join(".tasks");
    let env =
        [EnvVarGuard::set("LOTAR_TASKS_DIR", tasks.to_str().unwrap()), EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let ws = Workspace { _tmp: tmp, tasks, api, _env: env };
    write_config(&ws, "", "default:\n  project: CD\nagents:\n  global-agent: claude\n");
    write_config(&ws, "AB", "agents:\n  upper-agent: claude\nattachments:\n  dir: upper-files\n");
    ws
}

fn write_config(ws: &Workspace, project: &str, content: &str) {
    let dir = ws.tasks.join(project);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.yml"), content).unwrap();
}

/// Adds project `ab` next to `AB`; false on a disk that can't keep both.
fn add_lowercase_project(ws: &Workspace) -> bool {
    if ws.tasks.join("ab").exists() {
        return false;
    }
    write_config(ws, "ab", "agents:\n  lower-agent: claude\nattachments:\n  dir: lower-files\n");
    true
}

fn store(ws: &Workspace, dir: &str) -> String {
    AttachmentService::store_bytes(&ws.tasks.join(dir), "note.txt", b"hello").unwrap().0
}

fn request(ws: &Workspace, path: &str, query: &[(&str, &str)], body: &Value) -> (u16, Vec<u8>) {
    let response = ws.api.handle_request(&HttpRequest {
        method: if body.is_null() { "GET" } else { "POST" }.into(),
        path: path.into(),
        query: query.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect(),
        headers: Default::default(),
        body: if body.is_null() { Vec::new() } else { serde_json::to_vec(body).unwrap() },
    });
    (response.status, response.body)
}

/// The project the answer names, and whether it lists the agent `name`.
fn profiles(ws: &Workspace, project: &str, name: &str) -> (Value, bool) {
    let (status, body) = request(ws, "/api/agents/profiles", &[("project", project)], &Value::Null);
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, 200, "{body}");
    let listed = body["data"]["profiles"].as_array().unwrap().iter().any(|profile| profile["name"] == name);
    (body["data"]["project"].clone(), listed)
}

/// The status of `attachments/get` and `attachments/h`, and how many files `attachments/info` finds.
fn attachment(ws: &Workspace, stored: &str, project: &str) -> (u16, u16, usize) {
    let hash = AttachmentService::extract_hash_tag(stored).unwrap();
    let get = request(ws, "/api/attachments/get", &[("path", stored), ("project", project)], &Value::Null);
    let by_hash = request(ws, &format!("/api/attachments/h/{hash}/note.txt"), &[("project", project)], &Value::Null);
    let (status, info) = request(ws, "/api/attachments/info", &[], &json!({"project": project, "attachments": [stored]}));
    assert_eq!(status, 200);
    let info: Value = serde_json::from_slice(&info).unwrap();
    (get.0, by_hash.0, info["data"]["items"].as_array().unwrap().len())
}

#[test]
fn agent_profiles_take_any_letter_case() {
    let ws = workspace();
    for project in ["AB", "ab", "aB"] {
        assert_eq!(profiles(&ws, project, "upper-agent"), (json!("AB"), true), "{project}");
    }
    assert_eq!(profiles(&ws, "zz", "global-agent"), (json!("zz"), true));
}

#[test]
fn attachments_take_any_letter_case() {
    let ws = workspace();
    let stored = store(&ws, "upper-files");
    for project in ["AB", "ab", "aB"] {
        assert_eq!(attachment(&ws, &stored, project), (200, 200, 1), "{project}");
    }
    assert_eq!(attachment(&ws, &stored, "zz"), (404, 404, 0));
}

/// On a disk that keeps both folders, the one spelled as typed is meant.
#[test]
fn a_project_spelled_as_typed_wins() {
    let ws = workspace();
    if !add_lowercase_project(&ws) {
        return;
    }
    assert_eq!(profiles(&ws, "ab", "lower-agent"), (json!("ab"), true));
    assert_eq!(profiles(&ws, "AB", "upper-agent"), (json!("AB"), true));
    let stored = store(&ws, "lower-files");
    assert_eq!(attachment(&ws, &stored, "ab"), (200, 200, 1));
    assert_eq!(attachment(&ws, &stored, "AB"), (404, 404, 0));
}
