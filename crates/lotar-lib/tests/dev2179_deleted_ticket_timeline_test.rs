//! DEV-2179: the timeline of a soft-deleted ticket reads like that of any other, on the command line, over REST and
//! over MCP.

use crate::common;
use common::cli::{Run, lotar_in};
use common::env_mutex::EnvVarGuard;
use common::git::{git, init_repo};
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};

struct Workspace {
    tmp: tempfile::TempDir,
    api: ApiServer,
    _env: [EnvVarGuard; 3],
}

/// AL-1 to AL-3 in one commit; AL-3 moved to BE-1.
fn workspace() -> Workspace {
    let tmp = common::temp_dir();
    init_repo(tmp.path());
    let tasks = tmp.path().join(".tasks");
    let env =
        [EnvVarGuard::set("LOTAR_TASKS_DIR", tasks.to_str().unwrap()), EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")];
    for project in ["AL", "BE"] {
        std::fs::create_dir_all(tasks.join(project)).unwrap();
        std::fs::write(tasks.join(project).join("config.yml"), "{}\n").unwrap();
    }
    std::fs::write(tasks.join("config.yml"), "default:\n  project: AL\n").unwrap();
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let ws = Workspace { tmp, api, _env: env };
    for title in ["One", "Two", "Three"] {
        run(&ws, &["add", title]);
    }
    git(ws.tmp.path(), &["add", "."]);
    git(ws.tmp.path(), &["commit", "-q", "-m", "Add tickets"]);
    run(&ws, &["task", "move", "AL-3", "--to", "BE"]);
    ws
}

fn run(ws: &Workspace, args: &[&str]) {
    lotar_in(ws.tmp.path()).succeeds(args);
}

fn cli_json(ws: &Workspace, id: &str) -> Value {
    serde_json::from_str(&lotar_in(ws.tmp.path()).stdout_ok(&["--format", "json", "task", "timeline", id])).unwrap()
}

fn rest(ws: &Workspace, id: &str) -> (u16, Value) {
    let response = ws.api.handle_request(&HttpRequest {
        method: "GET".into(),
        path: "/api/tasks/timeline".into(),
        query: [("id".to_string(), id.to_string())].into(),
        headers: Default::default(),
        body: Vec::new(),
    });
    (response.status, serde_json::from_slice(&response.body).unwrap())
}

/// The tool's answer, or the text of its error.
fn mcp(id: &str) -> Result<Value, String> {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "task_timeline", "arguments": {"id": id}}});
    let answer = lotar::mcp::server::handle_json_line(&line.to_string());
    let parsed: Value = serde_json::from_str(&answer).unwrap();
    match parsed["result"]["content"][0]["text"].as_str() {
        Some(text) if parsed["result"]["isError"] != true => Ok(serde_json::from_str(text).unwrap()),
        _ => Err(answer),
    }
}

/// `id` shows the timeline of the deleted ticket `current` everywhere.
fn shows_the_deletion(ws: &Workspace, id: &str, current: &str) {
    let timeline = cli_json(ws, id);
    assert_eq!(timeline["task_id"], current);
    let entries = timeline["entries"].as_array().unwrap();
    assert!(entries.iter().any(|entry| entry["kind"] == "commit"), "{timeline}");
    assert_eq!(entries.last().unwrap()["changes"][0]["field"], "deleted", "{timeline}");
    let text = lotar_in(ws.tmp.path()).stdout_ok(&["task", "timeline", id]);
    assert!(text.trim_end().lines().last().unwrap().contains(": deleted "), "{text}");
    assert_eq!(rest(ws, id), (200, json!({"data": timeline})));
    assert_eq!(mcp(id), Ok(timeline));
}

fn is_not_found(ws: &Workspace, id: &str) {
    let output = lotar_in(ws.tmp.path()).args(["task", "timeline", id]).output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("Task not found"), "{stderr}");
    assert_eq!(rest(ws, id).0, 404);
    assert!(mcp(id).unwrap_err().contains("Task not found"));
}

#[test]
fn a_soft_deleted_ticket_shows_its_timeline() {
    let ws = workspace();
    run(&ws, &["task", "delete", "AL-1", "--force"]);
    shows_the_deletion(&ws, "AL-1", "AL-1");
    // A bare number too, where one is accepted: not over REST.
    let timeline = cli_json(&ws, "AL-1");
    assert_eq!(cli_json(&ws, "1"), timeline);
    assert_eq!(mcp("1"), Ok(timeline));
}

#[test]
fn the_old_id_of_a_moved_ticket_shows_what_it_became() {
    let ws = workspace();
    let timeline = cli_json(&ws, "AL-3");
    assert_eq!(timeline["task_id"], "BE-1");
    assert_eq!(rest(&ws, "AL-3"), (200, json!({"data": timeline})));
    assert_eq!(mcp("AL-3"), Ok(timeline));

    run(&ws, &["task", "delete", "BE-1", "--force"]);
    shows_the_deletion(&ws, "AL-3", "BE-1");
}

#[test]
fn a_ticket_without_a_file_is_not_found() {
    let ws = workspace();
    run(&ws, &["task", "delete", "AL-2", "--hard", "--force"]);
    for id in ["AL-2", "AL-99"] {
        is_not_found(&ws, id);
    }
}
