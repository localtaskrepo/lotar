//! DEV-1629: the task service checks a due date when it is saved.
//!
//! REST, MCP and a comment answer's `set` read a due date as the CLI does: a
//! relative date is saved as the date it means, a value nobody can read is
//! refused with the CLI's message and changes nothing. A bad value already in
//! a ticket's file stays readable and doesn't block other edits.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use lotar::utils::time;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const BAD: [&str; 4] = ["garbage", "2026-02-30", "2026-13-45", "+99999999999999999w"];

fn workspace() -> (TempDir, PathBuf, EnvVarGuard) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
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

fn seed(tasks_dir: &Path, due_date: &str) -> PathBuf {
    let file = tasks_dir.join("DEMO/1.yml");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, format!("title: Seeded\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\ndue_date: {due_date}\n")).unwrap();
    file
}

fn stored_due(file: &Path) -> Option<String> {
    let task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(file).unwrap()).unwrap();
    task["due_date"].as_str().map(str::to_string)
}

fn tickets(tasks_dir: &Path) -> usize {
    let is_ticket = |path: PathBuf| path.extension().is_some_and(|ext| ext == "yml") && path.file_stem().unwrap().to_str().unwrap().parse::<u32>().is_ok();
    fs::read_dir(tasks_dir.join("DEMO")).unwrap().filter(|entry| is_ticket(entry.as_ref().unwrap().path())).count()
}

/// What a value is saved as.
fn good() -> Vec<(&'static str, String)> {
    let day = |days: i64| (time::local_today() + time::days(days)).to_string();
    vec![
        ("tomorrow", day(1)),
        ("+3d", day(3)),
        (" 2026-12-24 ", "2026-12-24".to_string()),
        ("2026-12-24T18:00:00+01:00", "2026-12-24T17:00:00+00:00".to_string()),
    ]
}

/// The CLI's own words for `value`, which REST and MCP repeat.
fn assert_cli_message(tmp: &TempDir, value: &str, message: &str) {
    let (ok, out) = silent_in(tmp.path()).text(&["add", "CLI", &format!("--due={value}")]);
    assert!(!ok, "{out}");
    let expected = format!("Due date validation failed: Invalid date format: '{value}'");
    assert!(out.contains(&expected), "CLI: {out}");
    assert!(message.contains(&expected), "{message}");
}

#[test]
fn rest_add_and_update_save_the_date_a_value_means() {
    let (_tmp, tasks_dir, _env) = workspace();
    let file = seed(&tasks_dir, "2026-01-01");
    for (value, expected) in good() {
        let (status, body) = rest("/api/tasks/add", &json!({"title": "New", "due_date": value}));
        assert_eq!(status, 201, "{body}");
        assert_eq!(body["data"]["due_date"], json!(expected), "add {value:?}");
        let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "due_date": value}));
        assert_eq!(status, 200, "{body}");
        assert_eq!(stored_due(&file).as_deref(), Some(expected.as_str()), "update {value:?}");
    }
    let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "due_date": ""}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(stored_due(&file), None, "an empty value clears");
    let (status, body) = rest("/api/tasks/add", &json!({"title": "None", "due_date": " "}));
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["data"]["due_date"], Value::Null);
}

#[test]
fn rest_refuses_an_unreadable_due_date_and_changes_nothing() {
    let (tmp, tasks_dir, _env) = workspace();
    let file = seed(&tasks_dir, "2026-01-01");
    let before = fs::read_to_string(&file).unwrap();
    for value in BAD {
        let (status, body) = rest("/api/tasks/add", &json!({"title": "New", "due_date": value}));
        assert_eq!(status, 400, "add {value}: {body}");
        assert_cli_message(&tmp, value, &body.to_string());
        let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "title": "Changed", "due_date": value}));
        assert_eq!(status, 400, "update {value}: {body}");
        assert_cli_message(&tmp, value, &body.to_string());
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
    assert_eq!(tickets(&tasks_dir), 1, "a refused add writes nothing");
}

#[test]
fn mcp_create_and_update_save_the_date_a_value_means() {
    let (_tmp, tasks_dir, _env) = workspace();
    let file = seed(&tasks_dir, "2026-01-01");
    for (index, (value, expected)) in good().into_iter().enumerate() {
        let reply = mcp("task_create", &json!({"title": "New", "project": "DEMO", "due_date": value}));
        assert!(reply["error"].is_null(), "{reply}");
        let created = tasks_dir.join(format!("DEMO/{}.yml", index + 2));
        assert_eq!(stored_due(&created).as_deref(), Some(expected.as_str()), "create {value:?}");
        let reply = mcp("task_update", &json!({"id": "DEMO-1", "patch": {"due_date": value}}));
        assert!(reply["error"].is_null(), "{reply}");
        assert_eq!(stored_due(&file).as_deref(), Some(expected.as_str()), "update {value:?}");
    }
    for clear in [json!(""), Value::Null] {
        seed(&tasks_dir, "2026-01-01");
        let reply = mcp("task_update", &json!({"id": "DEMO-1", "patch": {"due_date": clear}}));
        assert!(reply["error"].is_null(), "{reply}");
        assert_eq!(stored_due(&file), None, "{clear} clears");
    }
}

#[test]
fn mcp_refuses_an_unreadable_due_date_and_changes_nothing() {
    let (tmp, tasks_dir, _env) = workspace();
    let file = seed(&tasks_dir, "2026-01-01");
    let before = fs::read_to_string(&file).unwrap();
    for value in BAD {
        let reply = mcp("task_create", &json!({"title": "New", "project": "DEMO", "due_date": value}));
        assert_cli_message(&tmp, value, &reply["error"].to_string());
        let reply = mcp("task_update", &json!({"id": "DEMO-1", "patch": {"title": "Changed", "due_date": value}}));
        assert_cli_message(&tmp, value, &reply["error"].to_string());
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
    assert_eq!(tickets(&tasks_dir), 1, "a refused create writes nothing");
}

#[test]
fn a_ticket_with_an_unreadable_due_date_loads_and_stays_editable() {
    let (_tmp, tasks_dir, _env) = workspace();
    let file = seed(&tasks_dir, "whenever");
    let reply = mcp("task_get", &json!({"id": "DEMO-1"}));
    assert!(reply["error"].is_null() && reply.to_string().contains("whenever"), "{reply}");

    // Without the field, and with the stored value sent back unchanged.
    for patch in [json!({"id": "DEMO-1", "title": "One"}), json!({"id": "DEMO-1", "title": "Two", "due_date": "whenever"})] {
        let (status, body) = rest("/api/tasks/update", &patch);
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["data"]["title"], patch["title"]);
        assert_eq!(stored_due(&file).as_deref(), Some("whenever"));
    }
    // A relative date saved as text earlier becomes a date when it is set again.
    let file = seed(&tasks_dir, "tomorrow");
    let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "due_date": "tomorrow"}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(stored_due(&file), Some((time::local_today() + time::days(1)).to_string()));
}

#[test]
fn an_answer_sets_the_date_its_option_means() {
    let (_tmp, tasks_dir, _env) = workspace();
    let file = seed(&tasks_dir, "2026-01-01");
    let ask = |due_date: &str| json!({"id": "DEMO-1", "text": format!("When, {due_date}?"), "question": {"options": [{"key": "later", "label": "Later", "set": {"due_date": due_date}}]}});
    let before = fs::read_to_string(&file).unwrap();
    for value in BAD {
        let (status, body) = rest("/api/tasks/comment", &ask(value));
        assert_eq!(status, 400, "{body}");
        assert!(body.to_string().contains(&format!("option 'later': Due date validation failed: Invalid date format: '{value}'")), "{body}");
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), before, "nothing was asked");

    let answer = json!({"id": "DEMO-1", "text": "", "answer": {"choice": ["later"]}});
    let (status, body) = rest("/api/tasks/comment", &ask("+3d"));
    assert_eq!(status, 200, "{body}");
    let (status, body) = rest("/api/tasks/comment", &answer);
    assert_eq!(status, 200, "{body}");
    assert_eq!(stored_due(&file), Some((time::local_today() + time::days(3)).to_string()));

    // An option asked before the check existed: the answer is refused, the question stays open.
    let (status, body) = rest("/api/tasks/comment", &ask("+5d"));
    assert_eq!(status, 200, "{body}");
    let old = fs::read_to_string(&file).unwrap().replace("due_date: +5d", "due_date: garbage");
    assert!(old.contains("due_date: garbage"), "{old}");
    fs::write(&file, &old).unwrap();
    let (status, body) = rest("/api/tasks/comment", &answer);
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("Invalid date format: 'garbage'"), "{body}");
    assert_eq!(fs::read_to_string(&file).unwrap(), old);
}
