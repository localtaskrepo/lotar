//! DEV-1721: `release add`, `move` and `remove` check every ticket before
//! the first write, over the CLI, REST and MCP. A write that fails after the
//! checks names the tickets already changed.

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::path::PathBuf;

const ACTIONS: [&str; 3] = ["add", "move", "remove"];
const ARCHIVED: &str = "Validation error: Task 'RL-3' is archived and read-only";

struct Workspace {
    _tmp: tempfile::TempDir,
    tasks: PathBuf,
}

/// Five tickets in release 2, so that adding or moving one to release 1 and
/// removing it from release 2 each change it. RL-2 is soft-deleted, RL-3
/// archived, and RL-4 also names a release that is gone.
fn workspace() -> Workspace {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: RL\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
    let ws = Workspace { _tmp: tmp, tasks };
    for title in ["one", "two", "three", "four", "five"] {
        ok(&ws, &["add", title]);
    }
    ok(&ws, &["release", "create", "1.0.0"]);
    ok(&ws, &["release", "create", "2.0.0"]);
    ok(&ws, &["release", "add", "2", "RL-1", "RL-2", "RL-3", "RL-4", "RL-5"]);
    ok(&ws, &["task", "delete", "RL-2", "--force"]);
    ok(&ws, &["task", "archive", "RL-3"]);
    let four = ws.tasks.join("RL/4.yml");
    let text = std::fs::read_to_string(&four).unwrap();
    let dangling = text.replacen("- 2\n", "- 2\n- 99\n", 1);
    assert_ne!(dangling, text);
    std::fs::write(&four, dangling).unwrap();
    ws
}

/// A release that `action` changes every ticket of the workspace for.
fn release_for(action: &str) -> u32 {
    if action == "remove" { 2 } else { 1 }
}

/// Tickets with a refused one, and its error. Every surface sorts the
/// tickets by ID, so the refused one runs last, first and in between.
fn refusals(action: &str) -> Vec<(Vec<&'static str>, &'static str)> {
    let mut cases = vec![
        (vec!["RL-1", "RL-5", "RL-99"], "Task RL-99 not found."),
        (vec!["AA-9", "RL-1", "RL-5"], "Task AA-9 not found."),
        (vec!["RL-1", "RL-2", "RL-5"], "Task not found: RL-2"),
        (vec!["RL-1", "RL-3", "RL-5"], ARCHIVED),
    ];
    // A move drops the release that is gone.
    if action != "move" {
        cases.push((vec!["RL-1", "RL-4", "RL-5"], "Release not found: #99"));
    }
    cases
}

/// A rule that refuses to save RL-5, which the checks don't see.
fn refuse_saving_five(ws: &Workspace) {
    let rules = "automation:\n  rules:\n    - name: Frozen\n      when: { current: { tags: { any: [frozen] } } }\n      on:\n        updating:\n          refuse: RL-5 is frozen\n";
    ok(ws, &["task", "edit", "RL-5", "--tag", "frozen"]);
    std::fs::write(ws.tasks.join("automation.yml"), rules).unwrap();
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

/// The command exits 1; what it prints on stderr.
fn fails(ws: &Workspace, args: &[&str]) -> String {
    let out = run(ws, args);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(1), "{args:?}: {}{stderr}", String::from_utf8_lossy(&out.stdout));
    stderr
}

/// Every ticket file's text, the archived one's too.
fn files(ws: &Workspace) -> Vec<(PathBuf, String)> {
    fn collect(dir: PathBuf, found: &mut Vec<(PathBuf, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect(path, found);
            } else if path.extension().is_some_and(|ext| ext == "yml") {
                let text = std::fs::read_to_string(&path).unwrap();
                found.push((path, text));
            }
        }
    }
    let mut found = Vec::new();
    collect(ws.tasks.join("RL"), &mut found);
    found.sort();
    assert!(found.iter().filter(|(path, _)| !path.ends_with("config.yml")).count() >= 5, "{found:?}");
    found
}

fn releases(ws: &Workspace, file: &str) -> Vec<u64> {
    let task: Value = serde_yaml_ng::from_str(&std::fs::read_to_string(ws.tasks.join("RL").join(file)).unwrap()).unwrap();
    task["releases"].as_array().map(|ids| ids.iter().filter_map(Value::as_u64).collect()).unwrap_or_default()
}

#[test]
fn cli_changes_no_ticket_when_one_is_refused() {
    let ws = workspace();
    let before = files(&ws);
    for action in ACTIONS {
        let release = release_for(action).to_string();
        for (tickets, message) in refusals(action) {
            for reversed in [false, true] {
                let mut args = vec!["release", action, &release];
                if reversed {
                    args.extend(tickets.iter().rev())
                } else {
                    args.extend(&tickets)
                }
                let stderr = fails(&ws, &args);
                assert!(stderr.contains(message), "{args:?}: {stderr}");
                assert_eq!(files(&ws), before, "{args:?} changed a ticket");
            }
        }
    }
}

#[test]
fn forced_archived_tickets_and_unchanged_ones_pass() {
    let ws = workspace();
    // RL-3 is in release 2 already, so there is nothing to refuse.
    let added: Value = serde_json::from_str(&ok(&ws, &["--format", "json", "release", "add", "2", "RL-1", "RL-3"])).unwrap();
    assert_eq!((&added["modified"], &added["unchanged"]), (&json!([]), &json!(["RL-1", "RL-3"])));

    ok(&ws, &["release", "add", "1", "RL-1"]);
    let added: Value = serde_json::from_str(&ok(&ws, &["--format", "json", "--force-archived", "release", "add", "1", "RL-1", "RL-3", "RL-5"])).unwrap();
    assert_eq!((&added["modified"], &added["unchanged"]), (&json!(["RL-3", "RL-5"]), &json!(["RL-1"])));
    let archived = files(&ws).into_iter().find(|(path, _)| path.ends_with("3.yml")).unwrap().0;
    assert_eq!(releases(&ws, archived.to_str().unwrap()), [1, 2]);
}

#[test]
fn a_write_that_fails_after_the_checks_names_the_changed_tickets() {
    let ws = workspace();
    ok(&ws, &["add", "six"]);
    refuse_saving_five(&ws);
    let stderr = fails(&ws, &["release", "add", "1", "RL-1", "RL-5", "RL-6"]);
    assert!(stderr.contains("Stopped at RL-5 after changing RL-1: Validation error: RL-5 is frozen"), "{stderr}");
    assert_eq!((releases(&ws, "1.yml"), releases(&ws, "6.yml")), (vec![1, 2], vec![]));

    // Nothing changed before it: the plain error.
    let stderr = fails(&ws, &["release", "add", "1", "RL-1", "RL-5", "RL-6"]);
    assert!(stderr.contains("Validation error: RL-5 is frozen") && !stderr.contains("Stopped at"), "{stderr}");
}

#[test]
fn rest_and_mcp_change_no_ticket_when_one_is_refused() {
    let ws = workspace();
    let _env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let post = |action: &str, query: &[(&str, &str)], body: &Value| -> (u16, Value) {
        let response = api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: format!("/api/releases/{action}"),
            query: query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            headers: Default::default(),
            body: serde_json::to_vec(body).unwrap(),
        });
        (response.status, serde_json::from_slice(&response.body).unwrap())
    };
    let call = |action: &str, arguments: &Value| -> Value {
        let params = json!({"name": format!("release_{action}"), "arguments": arguments});
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params}).to_string();
        serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap()
    };
    let is_error = |resp: &Value| resp.get("error").is_some() || resp["result"]["isError"].as_bool() == Some(true);

    let before = files(&ws);
    for action in ACTIONS {
        for (tickets, message) in refusals(action) {
            let reversed: Vec<&str> = tickets.iter().rev().copied().collect();
            for tasks in [tickets, reversed] {
                let body = json!({"release": release_for(action), "tasks": tasks});
                let (status, answer) = post(action, &[], &body);
                let expected = if message.contains("not found:") { 404 } else { 400 };
                assert_eq!(status, expected, "{action} {body}: {answer}");
                assert!(answer["error"]["message"].as_str().unwrap().contains(message), "{action} {body}: {answer}");
                assert_eq!(files(&ws), before, "REST {action} {body} changed a ticket");
                let resp = call(action, &body);
                assert!(is_error(&resp) && resp.to_string().contains(message), "{action} {body}: {resp}");
                assert_eq!(files(&ws), before, "MCP {action} {body} changed a ticket");
            }
        }
    }

    let archived = json!({"release": 1, "tasks": ["RL-3"]});
    let (status, answer) = post("add", &[("force_archived", "true")], &archived);
    assert_eq!((status, &answer["data"]["modified"]), (200, &json!(["RL-3"])), "{answer}");
    let resp = call("remove", &json!({"release": 1, "tasks": ["RL-3"], "force_archived": true}));
    assert!(!is_error(&resp), "{resp}");

    refuse_saving_five(&ws);
    let both = json!({"release": 1, "tasks": ["RL-1", "RL-5"]});
    let said = "Stopped at RL-5 after changing RL-1: Validation error: RL-5 is frozen (automation rule 'Frozen')";
    let (status, answer) = post("add", &[], &both);
    let details = json!({"reason": "partly_changed", "changed": ["RL-1"], "id": "RL-5", "source": {"reason": "validation", "message": "RL-5 is frozen (automation rule 'Frozen')"}});
    assert_eq!((status, &answer["error"]["message"], &answer["error"]["details"]), (400, &json!(said), &details), "{answer}");
    ok(&ws, &["release", "remove", "1", "RL-1"]);
    let resp = call("add", &both);
    assert!(is_error(&resp) && resp.to_string().contains(said), "{resp}");
}
