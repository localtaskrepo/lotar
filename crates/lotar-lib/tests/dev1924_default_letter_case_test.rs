//! DEV-1924: a default priority or status written in another letter case than
//! the list's value gives a new ticket the list's value from the CLI, REST and
//! MCP, and tickets already saved in another case are found by filters.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const LISTS: &str = "issue.states: [Todo, InProgress, Done]\nissue.priorities: [Low, Medium, High]\n";
const DEFAULTS: &str = "default.priority: high\ndefault.status: inprogress\n";

fn workspace(global: &str, project: &str) -> (TempDir, PathBuf, EnvVarGuard) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::write(tasks_dir.join("config.yml"), format!("default.project: DEMO\n{LISTS}{global}")).unwrap();
    if !project.is_empty() {
        fs::write(tasks_dir.join("DEMO/config.yml"), project).unwrap();
    }
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_str().unwrap());
    (tmp, tasks_dir, env)
}

/// Runs `lotar` with its warnings on.
fn lotar(root: &Path, args: &[&str]) -> String {
    let output = crate::common::lotar_cmd().unwrap().current_dir(root).env_remove("LOTAR_TEST_SILENT").args(args).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{args:?}: {text}");
    text
}

fn rest_create() {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: "/api/tasks/add".to_string(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(&json!({"title": "From REST", "project": "DEMO"})).unwrap(),
    });
    assert!((200..300).contains(&resp.status), "{}", String::from_utf8_lossy(&resp.body));
}

fn mcp_create() {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "task_create", "arguments": {"title": "From MCP", "project": "DEMO"}}})
    .to_string();
    let resp: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap();
    assert!(resp.get("error").is_none(), "{resp}");
}

/// Priority and status as the ticket's file holds them.
fn stored(tasks_dir: &Path, number: u32) -> (String, String) {
    let file = fs::read_to_string(tasks_dir.join(format!("DEMO/{number}.yml"))).unwrap();
    let task: Value = serde_yaml_ng::from_str(&file).unwrap();
    let field = |name: &str| task[name].as_str().unwrap_or_else(|| panic!("no {name} in {file}")).to_string();
    (field("priority"), field("status"))
}

/// A ticket from the CLI, REST and MCP each gets `priority` and `status`; returns what `lotar add` printed.
fn assert_created(root: &Path, tasks_dir: &Path, priority: &str, status: &str) -> String {
    let out = lotar(root, &["add", "From the CLI", "--project=DEMO"]);
    rest_create();
    mcp_create();
    let created = [1, 2, 3].map(|number| stored(tasks_dir, number));
    assert_eq!(created, [(); 3].map(|()| (priority.to_string(), status.to_string())), "CLI, REST, MCP");
    out
}

#[test]
fn a_global_default_in_another_case_gives_the_listed_value() {
    let (tmp, tasks_dir, _env) = workspace(DEFAULTS, "");
    let out = assert_created(tmp.path(), &tasks_dir, "High", "InProgress");
    assert!(!out.contains("Warning"), "{out}");
}

#[test]
fn a_project_default_in_another_case_gives_the_listed_value() {
    let (tmp, tasks_dir, _env) = workspace("", DEFAULTS);
    let out = assert_created(tmp.path(), &tasks_dir, "High", "InProgress");
    assert!(!out.contains("Warning"), "{out}");
}

#[test]
fn an_environment_default_in_another_case_gives_the_listed_value() {
    let (tmp, tasks_dir, _env) = workspace("", "");
    let _priority = EnvVarGuard::set("LOTAR_DEFAULT_PRIORITY", "high");
    let _status = EnvVarGuard::set("LOTAR_DEFAULT_STATUS", "inprogress");
    let out = assert_created(tmp.path(), &tasks_dir, "High", "InProgress");
    assert!(!out.contains("Warning"), "{out}");
}

#[test]
fn a_config_flag_default_in_another_case_gives_the_listed_value() {
    let (tmp, tasks_dir, _env) = workspace("", "");
    let out = lotar(tmp.path(), &["--config", "default.priority=high", "--config", "default.status=inprogress", "add", "Flags", "--project=DEMO"]);
    assert_eq!(stored(&tasks_dir, 1), ("High".to_string(), "InProgress".to_string()));
    assert!(!out.contains("Warning"), "{out}");
}

#[test]
fn an_unlisted_default_falls_back_to_the_first_value_and_add_warns() {
    let (tmp, tasks_dir, _env) = workspace("default.priority: urgent\ndefault.status: parked\n", "");
    let out = assert_created(tmp.path(), &tasks_dir, "Low", "Todo");
    assert!(out.contains("Warning: default.priority 'urgent' is not in"), "{out}");
    assert!(out.contains("Warning: default.status 'parked' is not in"), "{out}");
}

#[test]
fn config_validate_accepts_a_default_in_another_case() {
    let (tmp, _tasks_dir, _env) = workspace(DEFAULTS, &format!("{LISTS}{DEFAULTS}"));
    for args in [&["config", "validate", "--global"][..], &["config", "validate", "--project=DEMO"]] {
        let out = lotar(tmp.path(), args);
        assert!(!out.contains("not found in"), "{args:?}: {out}");
    }
}

#[test]
fn filters_find_values_saved_in_another_case_and_keep_the_file() {
    let (tmp, tasks_dir, _env) = workspace("", "");
    let file = tasks_dir.join("DEMO/1.yml");
    let content = "title: Old\nstatus: inprogress\npriority: high\ntype: feature\ncreated: 2026-01-01T00:00:00Z\n";
    fs::write(&file, content).unwrap();
    for filter in [
        &["priority:high"][..],
        &["priority:High"],
        &["--priority", "High"],
        &["--priority", "high"],
        &["status:InProgress"],
        &["--status", "InProgress"],
        &["--type", "Feature"],
    ] {
        let (ok, out) = silent_in(tmp.path()).text(&[&["list", "--project=DEMO"], filter].concat());
        assert!(ok && out.contains("DEMO-1"), "{filter:?}: {out}");
    }
    let (_, out) = silent_in(tmp.path()).text(&["list", "--project=DEMO", "--priority", "Low"]);
    assert!(!out.contains("DEMO-1"), "{out}");
    assert_eq!(fs::read_to_string(&file).unwrap(), content);
}
