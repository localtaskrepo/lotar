//! DEV-1653: the task service checks an assignee and a reporter when they are
//! saved.
//!
//! CLI, REST and MCP accept the same names and refuse the rest with the same
//! message; a refused name changes neither the ticket nor the project's
//! members. An unusual name a ticket already holds doesn't block other edits.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const BAD: [&str; 6] = ["not a person!!", "Bob Smith", "@Bob Smith", "@", "bob.", "Bob <bob@example.com>"];
const FIELDS: [(&str, &str); 2] = [("assignee", "Assignee"), ("reporter", "Reporter")];

/// A workspace whose project lists the member `Ann Lee` and extends agent `helper`.
fn workspace(extra: &str) -> (TempDir, PathBuf, EnvVarGuard) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\nagents:\n  helper:\n    runner: command\n    command: \"true\"\n").unwrap();
    fs::write(tasks_dir.join("DEMO/config.yml"), format!("project:\n  name: Demo\nmembers:\n  - Ann Lee\n{extra}")).unwrap();
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_str().unwrap());
    (tmp, tasks_dir, env)
}

fn rest_as(actor: Option<&str>, path: &str, body: &Value) -> (u16, Value) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let headers: HashMap<String, String> = actor.map(|actor| ("x-lotar-actor".to_string(), actor.to_string())).into_iter().collect();
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: Default::default(),
        headers,
        body: serde_json::to_vec(body).unwrap(),
    });
    (resp.status, serde_json::from_slice(&resp.body).unwrap())
}

fn rest(path: &str, body: &Value) -> (u16, Value) {
    rest_as(None, path, body)
}

fn mcp(tool: &str, arguments: &Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}).to_string();
    serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap()
}

fn seed(tasks_dir: &Path, people: &str) -> PathBuf {
    let file = tasks_dir.join("DEMO/1.yml");
    fs::write(&file, format!("title: Seeded\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n{people}")).unwrap();
    file
}

fn stored(file: &Path, field: &str) -> Option<String> {
    let task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(file).unwrap()).unwrap();
    task[field].as_str().map(str::to_string)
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

fn refusal(value: &str, label: &str) -> String {
    if value.starts_with('@') { "Invalid username format".to_string() } else { format!("{label} must be a username, email address, or @directive") }
}

/// What is saved for each accepted value.
const GOOD: [(&str, &str); 6] =
    [("alice", "alice"), ("@alice", "alice"), ("a.b@example.com", "a.b@example.com"), ("@helper", "@helper"), ("Ann Lee", "Ann Lee"), ("ann lee", "ann lee")];

#[test]
fn every_surface_saves_an_accepted_name() {
    let (tmp, tasks_dir, _env) = workspace("");
    for (field, _) in FIELDS {
        for (value, saved) in GOOD {
            let file = seed(&tasks_dir, "");
            let (status, body) = rest("/api/tasks/add", &json!({"title": "New", field: value}));
            assert_eq!(status, 201, "{field} {value}: {body}");
            assert_eq!(body["data"][field], saved);
            let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", field: value}));
            assert_eq!(status, 200, "{field} {value}: {body}");
            assert_eq!(stored(&file, field).as_deref(), Some(saved));

            let file = seed(&tasks_dir, "");
            let reply = mcp("task_create", &json!({"title": "New", "project": "DEMO", field: value}));
            assert!(reply["error"].is_null(), "{field} {value}: {reply}");
            let reply = mcp("task_update", &json!({"id": "DEMO-1", "patch": {field: value}}));
            assert!(reply["error"].is_null(), "{field} {value}: {reply}");
            assert_eq!(stored(&file, field).as_deref(), Some(saved));
        }
        let file = seed(&tasks_dir, "");
        let option = format!("--{field}=ann lee");
        silent_in(tmp.path()).stdout_ok(&["add", "New", &option]);
        silent_in(tmp.path()).stdout_ok(&["task", "edit", "DEMO-1", &option]);
        assert_eq!(stored(&file, field).as_deref(), Some("ann lee"));
    }
}

#[test]
fn every_surface_refuses_other_text_and_saves_nothing() {
    let (tmp, tasks_dir, _env) = workspace("");
    seed(&tasks_dir, "assignee: alice\nreporter: alice\n");
    let before = snapshot(&tasks_dir);
    for (field, label) in FIELDS {
        for value in BAD {
            let expected = refusal(value, label);
            for (path, body) in
                [("/api/tasks/add", json!({"title": "New", field: value})), ("/api/tasks/update", json!({"id": "DEMO-1", "title": "Changed", field: value}))]
            {
                let (status, body) = rest(path, &body);
                assert_eq!(status, 400, "{path} {field} {value}: {body}");
                assert_eq!(body["error"]["code"], "INVALID_ARGUMENT", "{body}");
                assert!(body.to_string().contains(&expected), "{body}");
            }
            for (tool, arguments) in [
                ("task_create", json!({"title": "New", "project": "DEMO", field: value})),
                ("task_update", json!({"id": "DEMO-1", "patch": {"title": "Changed", field: value}})),
            ] {
                let reply = mcp(tool, &arguments);
                assert_eq!(reply["error"]["code"], -32602, "{tool} {field} {value}: {reply}");
                assert!(reply.to_string().contains(&expected), "{reply}");
            }
            let option = format!("--{field}={value}");
            for args in [vec!["add", "New", &option], vec!["task", "edit", "DEMO-1", &option]] {
                let out = silent_in(tmp.path()).output_of(&args);
                assert_eq!(out.status.code(), Some(1), "{args:?}");
                assert!(String::from_utf8_lossy(&out.stderr).contains(&expected), "{args:?}: {out:?}");
            }
        }
    }
    assert_eq!(snapshot(&tasks_dir), before);
}

#[test]
fn a_caller_may_name_themselves() {
    let (_tmp, tasks_dir, _env) = workspace("");
    let file = seed(&tasks_dir, "");
    for (value, title) in [("Pat Caller", "One"), ("@me", "Two")] {
        let (status, body) = rest_as(Some("Pat Caller"), "/api/tasks/add", &json!({"title": title, "assignee": value, "reporter": value}));
        assert_eq!(status, 201, "{body}");
        assert_eq!((&body["data"]["assignee"], &body["data"]["reporter"]), (&json!("Pat Caller"), &json!("Pat Caller")));
    }
    let _me = EnvVarGuard::set("LOTAR_DEFAULT_REPORTER", "Sam Example");
    let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "assignee": "Sam Example"}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(stored(&file, "assignee").as_deref(), Some("Sam Example"));
}

#[test]
fn the_cli_accepts_your_own_name() {
    let (tmp, tasks_dir, _env) = workspace("");
    let file = seed(&tasks_dir, "");
    silent_in(tmp.path()).env("LOTAR_DEFAULT_REPORTER", "Sam Example").stdout_ok(&["assignee", "DEMO-1", "Sam Example"]);
    assert_eq!(stored(&file, "assignee").as_deref(), Some("Sam Example"));
    silent_in(tmp.path()).env("LOTAR_DEFAULT_REPORTER", "Sam Example").stdout_ok(&["add", "New", "--assignee", "Sam Example"]);
}

#[test]
fn strict_members_still_refuse_a_name_they_do_not_list() {
    let (_tmp, tasks_dir, _env) = workspace("strict_members: true\nauto:\n  populate_members: false\n");
    seed(&tasks_dir, "reporter: Ann Lee\n");
    let before = snapshot(&tasks_dir);
    for value in ["alice", "Pat Caller"] {
        for (path, body) in [
            ("/api/tasks/add", json!({"title": "New", "reporter": "Ann Lee", "assignee": value})),
            ("/api/tasks/update", json!({"id": "DEMO-1", "assignee": value})),
        ] {
            let (status, body) = rest_as(Some("Pat Caller"), path, &body);
            assert_eq!(status, 400, "{path} {value}: {body}");
            assert!(body.to_string().contains("not in configured members"), "{body}");
        }
    }
    assert_eq!(snapshot(&tasks_dir), before);
    let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "assignee": "Ann Lee"}));
    assert_eq!(status, 200, "{body}");
}

#[test]
fn a_ticket_with_an_unusual_name_loads_and_stays_editable() {
    let (tmp, tasks_dir, _env) = workspace("");
    for (field, _) in FIELDS {
        let file = seed(&tasks_dir, &format!("{field}: not a person!!\n"));
        let reply = mcp("task_get", &json!({"id": "DEMO-1"}));
        assert!(reply["error"].is_null() && reply.to_string().contains("not a person!!"), "{reply}");
        for patch in [json!({"title": "One"}), json!({"title": "Two", field: "not a person!!"})] {
            let mut body = patch.clone();
            body["id"] = json!("DEMO-1");
            let (status, body) = rest("/api/tasks/update", &body);
            assert_eq!(status, 200, "{body}");
            let reply = mcp("task_update", &json!({"id": "DEMO-1", "patch": patch}));
            assert!(reply["error"].is_null(), "{reply}");
            assert_eq!(stored(&file, field).as_deref(), Some("not a person!!"));
        }
        silent_in(tmp.path()).stdout_ok(&["task", "edit", "DEMO-1", "--title=Three", &format!("--{field}=not a person!!")]);
        assert_eq!(stored(&file, "title").as_deref(), Some("Three"));

        for clear in [json!(""), json!(" "), Value::Null] {
            let file = seed(&tasks_dir, &format!("{field}: not a person!!\n"));
            let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", field: clear}));
            assert_eq!(status, 200, "{body}");
            assert_eq!(stored(&file, field), None, "REST {clear:?} clears");
            let file = seed(&tasks_dir, &format!("{field}: not a person!!\n"));
            let reply = mcp("task_update", &json!({"id": "DEMO-1", "patch": {field: clear}}));
            assert!(reply["error"].is_null(), "{reply}");
            assert_eq!(stored(&file, field), None, "MCP {clear:?} clears");
        }
    }
}

#[test]
fn a_move_checks_the_names_it_sets() {
    let (_tmp, tasks_dir, _env) = workspace("");
    fs::create_dir_all(tasks_dir.join("NEXT")).unwrap();
    fs::write(tasks_dir.join("NEXT/config.yml"), "project:\n  name: Next\n").unwrap();
    seed(&tasks_dir, "reporter: Sam Example\n");
    let before = snapshot(&tasks_dir);
    for (field, label) in FIELDS {
        let (status, body) = rest("/api/tasks/move", &json!({"id": "DEMO-1", "project": "NEXT", field: "not a person!!"}));
        assert_eq!(status, 400, "{body}");
        assert!(body.to_string().contains(&refusal("", label)), "{body}");
    }
    assert_eq!(snapshot(&tasks_dir), before);
    let (status, body) = rest("/api/tasks/move", &json!({"id": "DEMO-1", "project": "NEXT", "assignee": "alice"}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["task"]["reporter"], "Sam Example", "a move keeps the name the ticket holds");
}

#[test]
fn a_question_and_its_answer_check_the_names_an_option_sets() {
    let (_tmp, tasks_dir, _env) = workspace("");
    let file = seed(&tasks_dir, "reporter: Sam Example\n");
    let ask = |field: &str, name: &str| json!({"id": "DEMO-1", "text": format!("Who, {name}?"), "question": {"options": [{"key": "them", "label": "Them", "set": {field: name}}]}});
    let before = snapshot(&tasks_dir);
    for (field, label) in FIELDS {
        let (status, body) = rest("/api/tasks/comment", &ask(field, "not a person!!"));
        assert_eq!(status, 400, "{body}");
        assert!(body.to_string().contains(&format!("option 'them': {label} validation failed: {}", refusal("", label))), "{body}");
    }
    assert_eq!(snapshot(&tasks_dir), before, "nothing was asked");

    // An option asked before the check existed: the question stays open.
    let answer = json!({"id": "DEMO-1", "text": "", "answer": {"choice": ["them"]}});
    let (status, body) = rest("/api/tasks/comment", &ask("assignee", "alice"));
    assert_eq!(status, 200, "{body}");
    let asked = fs::read_to_string(&file).unwrap();
    let old = asked.replace("assignee: alice", "assignee: not a person!!");
    assert_ne!(old, asked);
    fs::write(&file, &old).unwrap();
    let (status, body) = rest("/api/tasks/comment", &answer);
    assert_eq!(status, 400, "{body}");
    assert_eq!(fs::read_to_string(&file).unwrap(), old);

    // Handing the ticket back to its reporter works, by name and by token.
    for name in ["Sam Example", "@reporter"] {
        let file = seed(&tasks_dir, "reporter: Sam Example\n");
        let (status, body) = rest("/api/tasks/comment", &ask("assignee", name));
        assert_eq!(status, 200, "{body}");
        let (status, body) = rest("/api/tasks/comment", &answer);
        assert_eq!(status, 200, "{body}");
        assert_eq!(stored(&file, "assignee").as_deref(), Some("Sam Example"));
    }
}

/// DEV-1954: words that say "no one" are no names.
const NOBODY: [&str; 7] = ["none", "None", " none ", "unassigned", "UNASSIGNED", "__none__", "@none"];

#[test]
fn every_surface_refuses_a_word_for_no_one_and_says_how_to_clear() {
    let (tmp, tasks_dir, _env) = workspace("  - none\n  - unassigned\n");
    seed(&tasks_dir, "assignee: alice\nreporter: bob\n");
    let before = snapshot(&tasks_dir);
    for (field, cli_clear) in [("assignee", "lotar assignee <ID> --clear"), ("reporter", "lotar task edit <ID> --reporter")] {
        for value in NOBODY {
            for (path, body) in
                [("/api/tasks/add", json!({"title": "New", field: value})), ("/api/tasks/update", json!({"id": "DEMO-1", "title": "Changed", field: value}))]
            {
                let (status, body) = rest(path, &body);
                assert_eq!((status, &body["error"]["code"]), (400, &json!("INVALID_ARGUMENT")), "{path} {field} {value}: {body}");
                assert!(body.to_string().contains("an empty value or null"), "{body}");
            }
            for (tool, arguments) in [
                ("task_create", json!({"title": "New", "project": "DEMO", field: value})),
                ("task_update", json!({"id": "DEMO-1", "patch": {"title": "Changed", field: value}})),
            ] {
                let reply = mcp(tool, &arguments);
                assert_eq!(reply["error"]["code"], -32602, "{tool} {field} {value}: {reply}");
                assert!(reply.to_string().contains("an empty value or null"), "{reply}");
            }
            let option = format!("--{field}={value}");
            let mut commands = vec![vec!["add", "New", &option], vec!["task", "edit", "DEMO-1", &option]];
            if field == "assignee" {
                commands.extend([vec!["assignee", "DEMO-1", value], vec!["status", "DEMO-1", "InProgress", &option]]);
            }
            for args in commands {
                let out = silent_in(tmp.path()).output_of(&args);
                assert_eq!(out.status.code(), Some(1), "{args:?}");
                assert!(String::from_utf8_lossy(&out.stderr).contains(cli_clear), "{args:?}: {out:?}");
            }
        }
    }
    assert_eq!(snapshot(&tasks_dir), before);

    let file = tasks_dir.join("DEMO/1.yml");
    silent_in(tmp.path()).stdout_ok(&["assignee", "DEMO-1", "--clear"]);
    assert_eq!(stored(&file, "assignee"), None);
    silent_in(tmp.path()).stdout_ok(&["task", "edit", "DEMO-1", "--reporter", ""]);
    assert_eq!(stored(&file, "reporter"), None);
    assert!(silent_in(tmp.path()).stdout_ok(&["list", "assignee:__none__"]).contains("DEMO-1"));
}

#[test]
fn a_ticket_held_by_no_ones_name_stays_editable_but_does_not_spread_it() {
    let (tmp, tasks_dir, _env) = workspace("");
    for (field, other) in [("assignee", "reporter"), ("reporter", "assignee")] {
        let file = seed(&tasks_dir, &format!("{field}: none\n"));
        let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "title": "One", field: "none"}));
        assert_eq!(status, 200, "{body}");
        let reply = mcp("task_update", &json!({"id": "DEMO-1", "patch": {"title": "Two", field: "none"}}));
        assert!(reply["error"].is_null(), "{reply}");
        silent_in(tmp.path()).stdout_ok(&["task", "edit", "DEMO-1", "--title=Three", &format!("--{field}=none")]);
        assert_eq!((stored(&file, "title").as_deref(), stored(&file, field).as_deref()), (Some("Three"), Some("none")));

        let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", other: "none"}));
        assert_eq!(status, 400, "{body}");
    }
    let file = seed(&tasks_dir, "reporter: none\n");
    let out = silent_in(tmp.path()).output_of(&["assignee", "DEMO-1", "none"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("--clear"), "{out:?}");
    assert_eq!(stored(&file, "assignee"), None);
}

#[test]
fn a_configured_default_of_no_one_leaves_the_field_empty() {
    let (tmp, tasks_dir, _env) = workspace("default:\n  assignee: none\n  reporter: Unassigned\n");
    let _me = EnvVarGuard::set("LOTAR_DEFAULT_REPORTER", "none");
    let (status, body) = rest_as(Some("none"), "/api/tasks/add", &json!({"title": "New"}));
    assert_eq!(status, 201, "{body}");
    silent_in(tmp.path()).env("LOTAR_DEFAULT_REPORTER", "none").stdout_ok(&["add", "Next"]);
    for name in ["1.yml", "2.yml"] {
        let file = tasks_dir.join("DEMO").join(name);
        assert_eq!(stored(&file, "assignee"), None, "{name}");
        let reporter = stored(&file, "reporter").unwrap_or_default();
        assert!(!NOBODY.iter().any(|word| word.eq_ignore_ascii_case(&reporter)), "{name}: {reporter}");
    }
}
