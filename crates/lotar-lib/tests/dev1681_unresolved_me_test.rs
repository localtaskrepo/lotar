//! DEV-1681: `@me` given for an assignee or reporter is refused when lotar
//! can't tell who the current user is; it must not clear or skip the field.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const MESSAGE: &str = "Could not resolve @me: no identity configured (default_reporter, git user.name, or USER env)";
const TICKET: &str = "title: Seeded\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nassignee: bob\nreporter: bob\n";

struct Workspace {
    tmp: TempDir,
    tasks_dir: PathBuf,
    _env: [EnvVarGuard; 4],
}

/// A workspace where no identity can be found, with DEMO-1 assigned to bob.
fn workspace(extra: &str) -> Workspace {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::write(tasks_dir.join("config.yml"), format!("default.project: DEMO\nauto.identity: false\n{extra}")).unwrap();
    fs::write(tasks_dir.join("DEMO/config.yml"), "project:\n  name: Demo\n").unwrap();
    fs::write(tasks_dir.join("DEMO/1.yml"), TICKET).unwrap();
    let env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_str().unwrap()),
        EnvVarGuard::clear("LOTAR_DEFAULT_REPORTER"),
        EnvVarGuard::clear("USER"),
        EnvVarGuard::clear("USERNAME"),
    ];
    Workspace { tmp, tasks_dir, _env: env }
}

/// The project's files with their text.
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

fn rest(path: &str, body: &Value) -> (u16, Value) {
    rest_as(None, path, body)
}

fn rest_as(actor: Option<&str>, path: &str, body: &Value) -> (u16, Value) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: Default::default(),
        headers: actor.map(|actor| ("x-lotar-actor".to_string(), actor.to_string())).into_iter().collect(),
        body: serde_json::to_vec(body).unwrap(),
    });
    (resp.status, serde_json::from_slice(&resp.body).unwrap())
}

fn mcp(tool: &str, arguments: &Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}).to_string();
    serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap()
}

#[test]
fn the_cli_refuses_me_and_saves_nothing() {
    let ws = workspace("");
    let before = snapshot(&ws.tasks_dir);
    let commands: [&[&str]; 6] = [
        &["assignee", "1", "@me"],
        &["status", "1", "InProgress", "--assignee", "@me"],
        &["task", "edit", "1", "--assignee", "@me"],
        &["task", "edit", "1", "--reporter", "@me"],
        &["add", "New", "--assignee", "@me"],
        &["add", "New", "--reporter", "@me"],
    ];
    for command in commands {
        for dry_run in [false, true] {
            let args: Vec<&str> = command.iter().copied().chain(dry_run.then_some("--dry-run")).collect();
            let out = silent_in(ws.tmp.path()).output_of(&args);
            assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains(MESSAGE), "{args:?}: {out:?}");
            assert_eq!(snapshot(&ws.tasks_dir), before, "{args:?}");
        }
    }
}

#[test]
fn rest_and_mcp_refuse_me_and_save_nothing() {
    let ws = workspace("");
    let before = snapshot(&ws.tasks_dir);
    for field in ["assignee", "reporter"] {
        for (path, body) in [
            ("/api/tasks/add", json!({"title": "New", field: "@me"})),
            ("/api/tasks/update", json!({"id": "DEMO-1", "title": "Changed", field: " @me "})),
            ("/api/tasks/move", json!({"id": "DEMO-1", "project": "NEXT", field: "@me"})),
        ] {
            fs::create_dir_all(ws.tasks_dir.join("NEXT")).unwrap();
            let (status, body) = rest(path, &body);
            assert_eq!(status, 400, "{path} {field}: {body}");
            assert_eq!(body["error"]["code"], "INVALID_ARGUMENT", "{body}");
            assert!(body.to_string().contains(MESSAGE), "{body}");
        }
        for (tool, arguments) in [
            ("task_create", json!({"title": "New", "project": "DEMO", field: "@me"})),
            ("task_update", json!({"id": "DEMO-1", "patch": {"title": "Changed", field: "@me"}})),
        ] {
            let reply = mcp(tool, &arguments);
            assert_eq!(reply["error"]["code"], -32602, "{tool} {field}: {reply}");
            assert!(reply.to_string().contains(MESSAGE), "{reply}");
        }
    }
    assert_eq!(snapshot(&ws.tasks_dir), before);
}

#[test]
fn clearing_still_works_without_an_identity() {
    let ws = workspace("");
    for args in [&["assignee", "1", "--clear"][..], &["assignee", "1", ""], &["task", "edit", "1", "--assignee", ""]] {
        fs::write(ws.tasks_dir.join("DEMO/1.yml"), TICKET).unwrap();
        silent_in(ws.tmp.path()).stdout_ok(args);
        assert!(!fs::read_to_string(ws.tasks_dir.join("DEMO/1.yml")).unwrap().contains("assignee: bob"), "{args:?}");
    }
}

#[test]
fn a_configured_me_leaves_the_field_empty() {
    let ws = workspace("default.assignee: \"@me\"\ndefault.reporter: \"@me\"\n");
    let added = silent_in(ws.tmp.path()).json_ok(&["-f", "json", "add", "From the CLI"]);
    assert!(added["task"]["assignee"].is_null() && added["task"]["reporter"].is_null(), "{added}");
    let (status, body) = rest("/api/tasks/add", &json!({"title": "From REST"}));
    assert_eq!(status, 201, "{body}");
    assert!(body["data"]["assignee"].is_null() && body["data"]["reporter"].is_null(), "{body}");
}

/// `add` without a default project picks the only one; its own
/// `default.reporter` is who `@me` is there.
#[test]
fn add_finds_me_in_the_project_it_picks() {
    let ws = workspace("");
    fs::write(ws.tasks_dir.join("config.yml"), "auto.identity: false\n").unwrap();
    fs::write(ws.tasks_dir.join("DEMO/config.yml"), "project:\n  name: Demo\ndefault.reporter: alice\n").unwrap();
    let added = silent_in(ws.tmp.path()).json_ok(&["-f", "json", "add", "New", "--assignee", "@me"]);
    assert_eq!(added["task"]["assignee"], "alice", "{added}");
}

/// An option's `@me` is whoever answers, so only the answer needs one.
#[test]
fn a_question_may_offer_me_but_the_answer_needs_an_identity() {
    let ws = workspace("");
    let ask = json!({"id": "DEMO-1", "text": "Who?", "question": {"options": [{"key": "me", "label": "Me", "set": {"assignee": "@me"}}]}});
    let (status, body) = rest("/api/tasks/comment", &ask);
    assert_eq!(status, 200, "{body}");
    let before = snapshot(&ws.tasks_dir);
    let answer = json!({"id": "DEMO-1", "text": "", "answer": {"choice": ["me"]}});
    let (status, body) = rest("/api/tasks/comment", &answer);
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains(MESSAGE), "{body}");
    assert_eq!(snapshot(&ws.tasks_dir), before, "the question stays open");

    let (status, body) = rest_as(Some("alice"), "/api/tasks/comment", &answer);
    assert_eq!(status, 200, "{body}");
    assert!(fs::read_to_string(ws.tasks_dir.join("DEMO/1.yml")).unwrap().contains("assignee: alice"));
}
