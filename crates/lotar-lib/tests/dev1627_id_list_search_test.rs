//! DEV-1627: `id:A,B` finds each of those tasks in every interface, and
//! `lotar list` names the listed IDs that don't exist.

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

const RULE: &str = "automation:\n  rules:\n    - name: Flag\n      on:\n        manual:\n          add: { tags: [flagged] }\n";

fn write(tasks: &Path, id: &str, fields: &str) {
    let (project, file) = id.split_once('-').unwrap();
    let path = tasks.join(project).join(format!("{file}.yml"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("title: Ticket {id}\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n{fields}")).unwrap();
}

/// IDL-1 (Todo), IDL-2 (Done, mentions IDL-1), IDL-12 (Todo), IDL-4 (deleted),
/// IDL-5 (archived) and WEB-3, moved from IDL-3.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: IDL\nissue:\n  states: [Todo, Done]\n").unwrap();
    std::fs::write(tasks.join("automation.yml"), RULE).unwrap();
    write(&tasks, "IDL-1", "status: Todo\nassignee: alice\n");
    write(&tasks, "IDL-2", "status: Done\ndescription: Follows IDL-1\n");
    write(&tasks, "IDL-12", "status: Todo\n");
    write(&tasks, "IDL-4", "status: Todo\ndeleted_at: 2026-01-02T00:00:00Z\n");
    write(&tasks, "IDL-@archive/5", "status: Done\n");
    write(&tasks, "WEB-3", "status: Todo\nmoved_from: [IDL-3]\n");
    tmp
}

/// The listed IDs and what went to stderr.
fn list(ws: &Path, args: &[&str]) -> (Vec<String>, String) {
    let out = silent_in(ws).succeeds(&[&["--format", "json", "list", "--sort-by", "id", "--reverse"], args].concat());
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    (ids(&json["tasks"]), String::from_utf8_lossy(&out.stderr).into_owned())
}

fn ids(tasks: &Value) -> Vec<String> {
    tasks.as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap().to_string()).collect()
}

#[test]
fn list_finds_each_listed_id_once() {
    let ws = workspace();
    let found = |args: &[&str]| list(ws.path(), args).0;
    assert_eq!(found(&["id:IDL-1,IDL-2"]), ["IDL-1", "IDL-2"]);
    assert_eq!(found(&["id:idl-2,IDL-1,IDL-2"]), ["IDL-1", "IDL-2"]);
    assert_eq!(found(&["id:IDL-1,IDL-3"]), ["IDL-1", "WEB-3"]);
    assert_eq!(found(&["-id:IDL-1,IDL-3"]), ["IDL-2", "IDL-12"]);
    assert_eq!(found(&["id:IDL-1,IDL-2", "status:done"]), ["IDL-2"]);
    assert_eq!(found(&["id:IDL-1,IDL-2", "-status:done"]), ["IDL-1"]);
    assert_eq!(found(&["id:IDL-1,IDL-3", "--project", "WEB"]), ["WEB-3"]);

    let text = silent_in(ws.path()).stdout_ok(&["list", "id:IDL-1,IDL-2"]);
    assert!(text.contains("IDL-1 - Ticket IDL-1 [Todo] (Medium) | type: Feature | assignee: alice"), "{text}");
}

#[test]
fn list_names_the_listed_ids_that_do_not_exist() {
    let ws = workspace();
    for flags in [&[][..], &["--all-repos"]] {
        let run = |args: &[&str]| list(ws.path(), &[args, flags].concat());
        let (found, stderr) = run(&["id:IDL-98,IDL-1,NO-7,IDL-98"]);
        assert_eq!(found, ["IDL-1"]);
        assert!(stderr.contains("No task with this ID: IDL-98, NO-7"), "{stderr}");
        // Also when no listed ID exists.
        let (found, stderr) = run(&["id:IDL-98,IDL-99"]);
        assert!(found.is_empty(), "{found:?}");
        assert!(stderr.contains("No task with this ID: IDL-98, IDL-99"), "{stderr}");

        // Left out by another filter, deleted, archived, in another project,
        // moved, excluded, or a single ID as before: not called missing.
        for args in [
            &["id:IDL-1,IDL-2", "status:done"][..],
            &["id:IDL-1,IDL-4,IDL-5,IDL-3"],
            &["id:IDL-1,WEB-3", "--project", "IDL"],
            &["-id:IDL-1,IDL-98"],
            &["id:IDL-98"],
        ] {
            let (_, stderr) = run(args);
            assert!(!stderr.contains("No task with this ID"), "{args:?} {flags:?}: {stderr}");
        }
    }
}

#[test]
fn rest_and_mcp_find_the_same_tasks() {
    let ws = workspace();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", ws.path().join(".tasks").to_str().unwrap());
    let rest = |query: &str| {
        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        let params = [("q", query), ("sort_by", "id"), ("order", "asc")];
        let response = api.handle_request(&HttpRequest {
            method: "GET".into(),
            path: "/api/tasks/list".into(),
            query: params.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect::<HashMap<_, _>>(),
            headers: HashMap::new(),
            body: Vec::new(),
        });
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(response.status, 200, "{body}");
        ids(&body["data"]["tasks"])
    };
    let mcp = |query: &str| {
        let request = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "task/list",
            "params": {"search": query, "sort_by": "id", "order": "asc"}
        });
        let response: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&request.to_string())).unwrap();
        let text = response["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{response}"));
        ids(&serde_json::from_str::<Value>(text).unwrap()["tasks"])
    };
    for (query, expected) in [("id:IDL-1,IDL-3,IDL-98", ["IDL-1", "WEB-3"]), ("-id:IDL-1,IDL-3", ["IDL-2", "IDL-12"])] {
        assert_eq!(rest(query), expected, "REST {query}");
        assert_eq!(mcp(query), expected, "MCP {query}");
    }
}

#[test]
fn automation_run_selects_the_listed_ids() {
    let ws = workspace();
    let out = silent_in(ws.path()).stdout_ok(&["automation", "run", "Flag", "--select", "id:IDL-1,IDL-3,IDL-98", "--dry-run"]);
    assert!(out.contains("on IDL-1") && out.contains("on WEB-3"), "{out}");
    assert!(!out.contains("IDL-2") && !out.contains("IDL-12"), "{out}");
}
