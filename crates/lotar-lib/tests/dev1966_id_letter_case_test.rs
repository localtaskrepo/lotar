//! DEV-1966: an ID typed in another letter case (`ab-1`) names the same
//! ticket in every command, REST route and MCP tool, and what is printed and
//! saved holds the real ID (`AB-1`).

use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;

struct Workspace {
    tmp: tempfile::TempDir,
    tasks: PathBuf,
}

/// AB-1 to AB-4 and ZED-1; AB has its own status `Parked`.
fn workspace() -> Workspace {
    let tmp = tempfile::tempdir().unwrap();
    let ws = Workspace { tasks: tmp.path().join(".tasks"), tmp };
    write(&ws, "config.yml", "default:\n  project: ZED\nissue:\n  states: [Todo, InProgress, Done]\n");
    write(&ws, "AB/config.yml", "issue:\n  states: [Todo, Parked, Done]\n");
    for id in ["AB/1", "AB/2", "AB/3", "AB/4", "ZED/1"] {
        write_task(&ws, id);
    }
    ws
}

fn write(ws: &Workspace, path: &str, content: &str) {
    let path = ws.tasks.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn write_task(ws: &Workspace, id: &str) {
    write(ws, &format!("{id}.yml"), &format!("title: Ticket {id}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-12-01T00:00:00Z\n"));
}

fn lotar(ws: &Workspace) -> assert_cmd::Command {
    let mut cmd = silent_in(ws.tmp.path());
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks);
    cmd
}

/// Run `lotar args`; nothing it prints may hold the ID as typed.
fn ok(ws: &Workspace, args: &[&str]) -> String {
    let out = lotar(ws).text_ok(args);
    assert!(!out.contains("ab-"), "{args:?}: {out}");
    out
}

fn text(ws: &Workspace, path: &str) -> String {
    std::fs::read_to_string(ws.tasks.join(path)).unwrap()
}

fn yaml(ws: &Workspace, path: &str) -> serde_yaml_ng::Value {
    serde_yaml_ng::from_str(&text(ws, path)).unwrap()
}

/// No file holds the ID as typed, and no folder has its spelling.
fn assert_real_ids_saved(ws: &Workspace) {
    let mut dirs = vec![ws.tasks.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            assert_ne!(entry.file_name(), "ab");
            if entry.path().is_dir() {
                dirs.push(entry.path());
            } else if let Ok(content) = std::fs::read_to_string(entry.path()) {
                assert!(!content.contains("ab-"), "{}: {content}", entry.path().display());
            }
        }
    }
}

#[test]
fn cli_reads_find_the_ticket() {
    let ws = workspace();
    for args in [
        &["show", "ab-1"][..],
        &["show", "Ab-001"],
        &["show", "ab-1", "-p", "AB"],
        &["show", "ab-1", "-p", "ab"],
        &["--format", "json", "show", "ab-1"],
        &["status", "ab-1"],
        &["comment", "ab-1"],
        &["assignee", "ab-1"],
        &["task", "relationships", "ab-1"],
    ] {
        let real: Vec<&str> = args.iter().map(|arg| if arg.to_lowercase().starts_with("ab-") { "AB-1" } else { arg }).collect();
        assert_eq!(ok(&ws, args), ok(&ws, &real), "{args:?}");
    }
    assert!(ok(&ws, &["show", "ab-1"]).contains("Ticket AB/1"));
}

#[test]
fn cli_writes_change_the_ticket() {
    let ws = workspace();
    // A status only AB has: the project's own config is used.
    ok(&ws, &["status", "ab-1", "Parked"]);
    ok(&ws, &["comment", "ab-1", "-m", "Noted"]);
    ok(&ws, &["assignee", "ab-1", "bob"]);
    ok(&ws, &["edit", "ab-1", "--title", "Renamed"]);
    let task = yaml(&ws, "AB/1.yml");
    assert_eq!((task["status"].as_str(), task["title"].as_str()), (Some("Parked"), Some("Renamed")));
    assert_eq!((task["assignee"].as_str(), task["comments"][0]["text"].as_str()), (Some("bob"), Some("Noted")));

    let out = ok(&ws, &["--format", "json", "task", "archive", "ab-2", "AB-2"]);
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["changed"], json!(["AB-2"]), "{out}");
    assert!(ws.tasks.join("AB/@archive/2.yml").exists());
    ok(&ws, &["task", "unarchive", "ab-2"]);
    ok(&ws, &["task", "delete", "ab-2", "--yes"]);
    assert!(text(&ws, "AB/2.yml").contains("deleted_at"));
    ok(&ws, &["task", "restore", "ab-2"]);
    ok(&ws, &["task", "delete", "ab-2", "--hard", "--yes"]);
    assert!(!ws.tasks.join("AB/2.yml").exists());
    assert_real_ids_saved(&ws);
}

#[test]
fn links_and_sprints_hold_the_real_id() {
    let ws = workspace();
    ok(&ws, &["task", "relationships", "add", "ab-1", "ab-2", "--kind", "depends-on"]);
    ok(&ws, &["task", "relationships", "add", "ab-1", "--blocks", "ab-3", "--related", "ab-4"]);
    let links = yaml(&ws, "AB/1.yml");
    let links = &links["relationships"];
    assert_eq!(links["depends_on"][0], "AB-2");
    assert_eq!(links["blocks"][0], "AB-3");
    assert_eq!(links["related"][0], "AB-4");
    assert_eq!(yaml(&ws, "AB/2.yml")["relationships"]["blocks"][0], "AB-1");

    let out = ok(&ws, &["add", "Child", "--parent", "ab-1", "--dry-run", "-p", "ZED"]);
    assert!(out.contains("AB-1"), "{out}");
    ok(&ws, &["add", "Child", "--parent", "ab-1", "-p", "ZED"]);
    assert_eq!(yaml(&ws, "ZED/2.yml")["relationships"]["parent"], "AB-1");

    ok(&ws, &["sprint", "create", "--label", "One"]);
    ok(&ws, &["sprint", "add", "1", "ab-1", "AB-1"]);
    let sprint = yaml(&ws, "@sprints/1.yml");
    let members = sprint["tasks"].as_sequence().unwrap();
    assert_eq!(members, &["AB-1"]);
    ok(&ws, &["task", "relationships", "remove", "ab-1", "ab-2", "--kind", "depends-on"]);
    assert!(yaml(&ws, "AB/1.yml")["relationships"]["depends_on"].is_null());
    assert_real_ids_saved(&ws);
}

#[test]
fn an_old_id_finds_the_moved_ticket() {
    let ws = workspace();
    ok(&ws, &["task", "move", "ab-1", "--to", "ZED"]);
    assert_eq!(yaml(&ws, "AB/1.yml")["moved_to"], "ZED-2");
    assert_eq!(yaml(&ws, "ZED/2.yml")["moved_from"][0], "AB-1");
    assert_eq!(ok(&ws, &["show", "ab-1"]), ok(&ws, &["show", "ZED-2"]));
    ok(&ws, &["comment", "ab-1", "-m", "Follows"]);
    assert!(text(&ws, "ZED/2.yml").contains("Follows"));
    assert_real_ids_saved(&ws);
}

#[test]
fn an_unknown_id_is_still_not_found() {
    let ws = workspace();
    for args in
        [&["show", "ab-99"][..], &["status", "ab-99", "Done"], &["show", "xy-1"], &["task", "relationships", "add", "AB-1", "ab-99", "--kind", "related"]]
    {
        lotar(&ws).args(args).assert().code(1);
    }
    assert!(!ws.tasks.join("xy").exists());
}

/// On a disk that keeps both folders, the one spelled as typed is meant.
#[test]
fn a_project_spelled_as_typed_wins() {
    let ws = workspace();
    write_task(&ws, "ab/1");
    if std::fs::read_dir(&ws.tasks).unwrap().flatten().filter(|entry| entry.file_name().eq_ignore_ascii_case("ab")).count() == 1 {
        return;
    }
    assert!(lotar(&ws).text_ok(&["show", "ab-1"]).contains("Ticket ab/1"));
    assert!(lotar(&ws).text_ok(&["show", "AB-1"]).contains("Ticket AB/1"));
    lotar(&ws).args(["show", "ab-2"]).assert().code(1);
}

/// `step-2` in a text is no link to STEP-2.
#[test]
fn only_an_exact_id_in_a_text_is_a_mention() {
    let ws = workspace();
    lotar(&ws).text_ok(&["comment", "AB-1", "-m", "As in ab-2 and AB-3"]);
    let task = yaml(&ws, "AB/1.yml");
    let related = task["relationships"]["related"].as_sequence().unwrap();
    assert_eq!(related, &["AB-3"]);
}

fn request(api: &ApiServer, path: &str, body: &Value) -> (u16, Value) {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let response = api.handle_request(&HttpRequest {
        method: if body.is_null() { "GET" } else { "POST" }.into(),
        path: path.into(),
        query: query.split('&').filter_map(|pair| pair.split_once('=')).map(|(k, v)| (k.into(), v.into())).collect(),
        headers: HashMap::new(),
        body: if body.is_null() { Vec::new() } else { serde_json::to_vec(body).unwrap() },
    });
    (response.status, serde_json::from_slice(&response.body).unwrap_or(Value::Null))
}

fn in_process(ws: &Workspace) -> [EnvVarGuard; 3] {
    [EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()), EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")]
}

#[test]
fn rest_finds_and_saves_the_real_id() {
    let ws = workspace();
    let _env = in_process(&ws);
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let post = |path: &str, body: Value| {
        let (status, answer) = request(&api, path, &body);
        assert!(matches!(status, 200 | 201), "{path}: {answer}");
        assert!(!answer.to_string().contains("ab-"), "{path}: {answer}");
        answer
    };

    let (status, body) = request(&api, "/api/tasks/get?id=ab-1", &Value::Null);
    assert_eq!((status, &body["data"]["id"]), (200, &json!("AB-1")), "{body}");
    assert_eq!(request(&api, "/api/tasks/get?id=ab-99", &Value::Null).0, 404);

    let body = post("/api/tasks/update", json!({"id": "ab-1", "status": "Parked", "relationships": {"depends_on": ["ab-2", "AB-2"], "parent": "ab-3"}}));
    assert_eq!(body["data"]["id"], "AB-1");
    let task = yaml(&ws, "AB/1.yml");
    assert_eq!((task["status"].as_str(), task["relationships"]["parent"].as_str()), (Some("Parked"), Some("AB-3")));
    assert_eq!(task["relationships"]["depends_on"].as_sequence().unwrap(), &["AB-2"]);
    assert_eq!(yaml(&ws, "AB/2.yml")["relationships"]["blocks"][0], "AB-1");

    post("/api/tasks/add", json!({"title": "New", "project": "ZED", "relationships": {"related": ["ab-4"]}}));
    assert_eq!(yaml(&ws, "ZED/2.yml")["relationships"]["related"][0], "AB-4");
    post("/api/relationships/add", json!({"source": "ab-2", "links": [{"kind": "related", "target": "ab-3"}]}));
    post("/api/tasks/comment", json!({"id": "ab-1", "text": "Noted"}));
    post("/api/tasks/delete", json!({"id": "ab-4", "hard": false}));
    assert!(text(&ws, "AB/4.yml").contains("deleted_at"));
    assert_real_ids_saved(&ws);
}

#[test]
fn mcp_finds_and_saves_the_real_id() {
    let ws = workspace();
    let _env = in_process(&ws);
    let call = |tool: &str, arguments: Value| {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}});
        lotar::mcp::server::handle_json_line(&line.to_string())
    };
    let done = |tool: &str, arguments: Value| {
        let answer = call(tool, arguments);
        let parsed: Value = serde_json::from_str(&answer).unwrap();
        assert!(parsed.get("error").is_none() && parsed["result"]["isError"] != true, "{tool}: {answer}");
        assert!(!answer.contains("ab-"), "{tool}: {answer}");
        answer
    };

    assert!(done("task_get", json!({"id": "ab-1"})).contains("AB-1"));
    assert!(call("task_get", json!({"id": "ab-99"})).contains("not found"));
    done("task_update", json!({"id": "ab-1", "patch": {"status": "Parked", "relationships": {"depends_on": ["ab-2"]}}}));
    done("task_comment_add", json!({"id": "ab-1", "text": "Noted"}));
    done("task_reference_add", json!({"id": "ab-1", "kind": "link", "value": "https://example.com/a"}));
    let task = yaml(&ws, "AB/1.yml");
    assert_eq!((task["status"].as_str(), task["comments"][0]["text"].as_str()), (Some("Parked"), Some("Noted")));
    assert_eq!(task["relationships"]["depends_on"][0], "AB-2");
    assert_eq!(task["references"][0]["link"], "https://example.com/a");
    done("task_delete", json!({"id": "ab-3"}));
    assert!(text(&ws, "AB/3.yml").contains("deleted_at"));
    assert_real_ids_saved(&ws);
}
