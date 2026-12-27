//! DEV-2082: the MCP tools that take `project` next to `id` read a bare ticket number as the CLI does (DEV-1668):
//! with `project` that project's ticket only, else the default project's, else the only one with that number.

use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const TOOLS: [&str; 6] = ["task_get", "task_timeline", "task_delete", "task_restore", "task_archive", "task_unarchive"];

struct Workspace {
    tmp: tempfile::TempDir,
    _env: [EnvVarGuard; 3],
}

/// The default project ZED has only ZED-1. AB has 1 to 4: 3 only there, 4 in CD too. AB-5 moved to CD-9.
fn workspace() -> Workspace {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    for id in ["ZED/1", "AB/1", "AB/2", "AB/3", "AB/4", "CD/4"] {
        write(&tasks, id, "");
    }
    write(&tasks, "AB/5", "deleted_at: 2026-12-02T00:00:00Z\nmoved_to: CD-9\n");
    write(&tasks, "CD/9", "moved_from: [AB-5]\n");
    std::fs::write(tasks.join("config.yml"), "default:\n  project: ZED\n").unwrap();
    let env =
        [EnvVarGuard::set("LOTAR_TASKS_DIR", tasks.to_str().unwrap()), EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")];
    Workspace { tmp, _env: env }
}

fn write(tasks: &Path, id: &str, extra: &str) {
    let file = tasks.join(format!("{id}.yml"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, format!("title: Ticket {id}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-12-01T00:00:00Z\n{extra}")).unwrap();
}

/// Every task file with its text.
fn files(ws: &Workspace) -> BTreeMap<PathBuf, String> {
    fn collect(dir: &Path, found: &mut BTreeMap<PathBuf, String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect(&path, found);
            } else if path.extension().is_some_and(|ext| ext == "yml") {
                found.insert(path.clone(), std::fs::read_to_string(&path).unwrap());
            }
        }
    }
    let mut found = BTreeMap::new();
    collect(&ws.tmp.path().join(".tasks"), &mut found);
    found
}

/// The tool's answer, or the text of its error.
fn call(tool: &str, arguments: &Value) -> Result<Value, String> {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}});
    let answer = lotar::mcp::server::handle_json_line(&line.to_string());
    let parsed: Value = serde_json::from_str(&answer).unwrap();
    if parsed.get("error").is_some() || parsed["result"]["isError"] == true {
        return Err(answer);
    }
    Ok(serde_json::from_str(parsed["result"]["content"][0]["text"].as_str().unwrap()).unwrap())
}

fn done(tool: &str, arguments: &Value) -> Value {
    call(tool, arguments).unwrap_or_else(|error| panic!("{tool} {arguments}: {error}"))
}

/// Run all six tools on `arguments`, which name the ticket `id`.
fn all_tools_find(id: &str, arguments: &Value) {
    let ws = workspace();
    let file = id.replace('-', "/");
    let stored = |path: &str| std::fs::read_to_string(ws.tmp.path().join(format!(".tasks/{path}.yml"))).unwrap_or_default();
    let mut with_deleted = arguments.clone();
    with_deleted["include_deleted"] = json!(true);

    assert_eq!(done("task_get", arguments)["id"], id, "{arguments}");
    assert_eq!(done("task_timeline", arguments)["task_id"], id, "{arguments}");
    assert_eq!(done("task_delete", arguments)["deleted"], true, "{arguments}");
    assert!(stored(&file).contains("deleted_at"), "{arguments}");
    assert!(call("task_get", arguments).unwrap_err().contains(id), "{arguments}");
    assert_eq!(done("task_get", &with_deleted)["id"], id, "{arguments}");
    assert_eq!(done("task_restore", arguments)["id"], id, "{arguments}");
    assert!(!stored(&file).contains("deleted_at"), "{arguments}");
    let archived = done("task_archive", arguments);
    assert_eq!((&archived["id"], &archived["archived"]), (&json!(id), &json!(true)), "{arguments}");
    assert!(stored(&file).is_empty(), "{arguments}");
    assert_eq!(done("task_unarchive", arguments)["id"], id, "{arguments}");
    assert!(!stored(&file).is_empty(), "{arguments}");
}

/// Every tool refuses `arguments` with an error that names `expected`, and no file changes.
fn all_tools_refuse(arguments: &Value, expected: &[&str]) {
    let ws = workspace();
    let before = files(&ws);
    for tool in TOOLS {
        let error = call(tool, arguments).expect_err(tool);
        assert!(expected.iter().all(|text| error.contains(text)), "{tool} {arguments}: {error}");
    }
    assert_eq!(files(&ws), before, "{arguments}");
}

#[test]
fn with_project_a_number_names_that_projects_ticket() {
    all_tools_find("AB-1", &json!({"id": "1", "project": "AB"}));
    all_tools_find("AB-1", &json!({"id": " 1 ", "project": "ab"}));
}

#[test]
fn without_project_a_number_names_the_default_projects_ticket_else_the_only_one() {
    all_tools_find("ZED-1", &json!({"id": "1"}));
    all_tools_find("AB-3", &json!({"id": "3", "project": null}));
}

#[test]
fn a_number_without_one_ticket_is_refused_and_changes_nothing() {
    all_tools_refuse(&json!({"id": "3", "project": "ZED"}), &["ZED-3", "not found"]);
    all_tools_refuse(&json!({"id": "1", "project": "NONE"}), &["not found"]);
    all_tools_refuse(&json!({"id": "77"}), &["77", "not found"]);
    all_tools_refuse(&json!({"id": "4"}), &["AB-4", "CD-4"]);
}

#[test]
fn full_ids_resolve_with_the_project_in_any_letter_case() {
    all_tools_find("AB-1", &json!({"id": "AB-1"}));
    all_tools_find("AB-1", &json!({"id": "ab-1", "project": "AB"}));
    all_tools_find("AB-1", &json!({"id": "ab-1", "project": "ab"}));
    all_tools_find("AB-1", &json!({"id": "AB-1", "project": "ab"}));
}

#[test]
fn a_moved_ticket_is_found_by_its_old_id_and_number() {
    all_tools_find("CD-9", &json!({"id": "AB-5"}));
    all_tools_find("CD-9", &json!({"id": "ab-5", "project": "ab"}));
    all_tools_find("CD-9", &json!({"id": "5", "project": "AB"}));
}
