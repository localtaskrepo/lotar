//! DEV-1773: a custom field needs a name on every surface. A ticket that
//! already holds a nameless field stays editable, and `--field =` drops it.

use crate::common::{self, env_mutex::EnvVarGuard};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use tempfile::TempDir;

const REFUSAL: &str = "custom field name is missing";
const NAMELESS: &str = "custom_fields:\n  '': old\n  team: web\n";

fn workspace() -> (TempDir, PathBuf, EnvVarGuard) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    for project in ["DEMO", "OTHER"] {
        fs::create_dir_all(tasks_dir.join(project)).unwrap();
        fs::write(tasks_dir.join(project).join("config.yml"), format!("project:\n  name: {project}\n")).unwrap();
    }
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_str().unwrap());
    (tmp, tasks_dir, env)
}

fn seed(tasks_dir: &Path, extra: &str) -> PathBuf {
    let file = tasks_dir.join("DEMO/1.yml");
    fs::write(&file, format!("title: Seeded\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n{extra}")).unwrap();
    file
}

fn cli(tasks_dir: &Path, args: &[&str]) -> Output {
    common::lotar_cmd().unwrap().current_dir(tasks_dir.parent().unwrap()).args(args).output().unwrap()
}

fn cli_ok(tasks_dir: &Path, args: &[&str]) {
    let output = cli(tasks_dir, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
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

/// The custom fields stored in a ticket file.
fn fields(file: &Path) -> Value {
    let task: Value = serde_yaml_ng::from_str(&fs::read_to_string(file).unwrap()).unwrap();
    task.get("custom_fields").cloned().unwrap_or_else(|| json!({}))
}

/// Every ticket file of the project with its text.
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

#[test]
fn the_cli_refuses_a_nameless_field_and_saves_nothing() {
    let (_tmp, tasks_dir, _env) = workspace();
    seed(&tasks_dir, "");
    let before = snapshot(&tasks_dir);
    for args in [
        &["add", "New", "--field", "=y"][..],
        &["add", "New", "--field", "  =y"],
        &["edit", "DEMO-1", "--title", "Changed", "--field", "=y"],
        &["edit", "DEMO-1", "--field", "=y", "--dry-run"],
        &["edit", "--select", "status:todo", "--field", "=y"],
    ] {
        let output = cli(&tasks_dir, args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains(REFUSAL), "{args:?}: {output:?}");
        assert_eq!(snapshot(&tasks_dir), before, "{args:?}");
    }
}

#[test]
fn rest_and_mcp_refuse_a_nameless_field_and_save_nothing() {
    let (_tmp, tasks_dir, _env) = workspace();
    seed(&tasks_dir, "");
    let before = snapshot(&tasks_dir);
    for name in ["", "  "] {
        let named = json!({ name: "v" });
        for (path, body) in [
            ("/api/tasks/add", json!({"title": "New", "custom_fields": named})),
            ("/api/tasks/update", json!({"id": "DEMO-1", "title": "Changed", "custom_fields": named})),
        ] {
            let (status, body) = rest(path, &body);
            assert_eq!(status, 400, "{path}: {body}");
            assert!(body.to_string().contains(REFUSAL), "{body}");
        }
        for (tool, arguments) in [
            ("task_create", json!({"title": "New", "project": "DEMO", "custom_fields": named})),
            ("task_update", json!({"id": "DEMO-1", "patch": {"title": "Changed", "custom_fields": named}})),
        ] {
            let reply = mcp(tool, &arguments);
            assert_eq!(reply["error"]["code"], -32602, "{tool}: {reply}");
            assert!(reply.to_string().contains(REFUSAL), "{reply}");
        }
    }
    assert_eq!(snapshot(&tasks_dir), before);
}

#[test]
fn a_ticket_that_holds_a_nameless_field_stays_editable() {
    let (_tmp, tasks_dir, _env) = workspace();
    let file = seed(&tasks_dir, NAMELESS);
    cli_ok(&tasks_dir, &["show", "DEMO-1"]);
    cli_ok(&tasks_dir, &["edit", "DEMO-1", "--title", "Changed"]);
    cli_ok(&tasks_dir, &["edit", "DEMO-1", "--field", "team=api"]);
    assert_eq!(fields(&file), json!({"": "old", "team": "api"}));

    // REST and MCP replace all fields, so a client sends the stored one back.
    let echo = json!({"": "old", "team": "rest"});
    let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "custom_fields": echo}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(fields(&file), echo);
    let echo = json!({"": "old", "team": "mcp"});
    let reply = mcp("task_update", &json!({"id": "DEMO-1", "patch": {"custom_fields": echo}}));
    assert!(reply["error"].is_null(), "{reply}");
    assert_eq!(fields(&file), echo);

    let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "custom_fields": {"": "new"}}));
    assert_eq!(status, 400, "a new value is refused: {body}");
    assert_eq!(fields(&file), echo);
}

#[test]
fn an_empty_name_and_value_drops_the_nameless_field() {
    let (_tmp, tasks_dir, _env) = workspace();
    // Also in a project that limits its fields, and for a blank name.
    for (config, name) in [("", ""), ("", "  "), ("custom:\n  fields: [team]\n", "")] {
        fs::write(tasks_dir.join("DEMO/config.yml"), format!("project:\n  name: DEMO\n{config}")).unwrap();
        let file = seed(&tasks_dir, &format!("custom_fields:\n  '{name}': old\n  team: web\n"));
        cli_ok(&tasks_dir, &["edit", "DEMO-1", "--field", "="]);
        assert_eq!(fields(&file), json!({"team": "web"}), "{config:?} {name:?}");
    }
}

#[test]
fn a_nameless_field_moves_along_or_is_dropped() {
    let (_tmp, tasks_dir, _env) = workspace();
    seed(&tasks_dir, NAMELESS);
    cli_ok(&tasks_dir, &["task", "move", "DEMO-1", "--to", "OTHER"]);
    assert_eq!(fields(&tasks_dir.join("OTHER/1.yml")), json!({"": "old", "team": "web"}));

    fs::remove_file(tasks_dir.join("OTHER/1.yml")).unwrap();
    seed(&tasks_dir, NAMELESS);
    let output = cli(&tasks_dir, &["task", "move", "DEMO-1", "--to", "OTHER", "--field", "=new"]);
    assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains(REFUSAL), "{output:?}");
    cli_ok(&tasks_dir, &["task", "move", "DEMO-1", "--to", "OTHER", "--field", "="]);
    assert_eq!(fields(&tasks_dir.join("OTHER/1.yml")), json!({"team": "web"}));
}

#[test]
fn names_with_spaces_around_them_are_trimmed() {
    let (_tmp, tasks_dir, _env) = workspace();
    let file = seed(&tasks_dir, "");
    cli_ok(&tasks_dir, &["edit", "DEMO-1", "--field", " team = web"]);
    assert_eq!(fields(&file), json!({"team": "web"}));
    let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "custom_fields": {" team ": "api"}}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(fields(&file), json!({"team": "api"}));
}

/// `[=value]` is no attribute block: the comment keeps it as text.
#[test]
fn scan_reads_no_nameless_attribute() {
    let (tmp, tasks_dir, _env) = workspace();
    fs::create_dir_all(tmp.path().join("src")).unwrap();
    fs::write(tmp.path().join("src/a.rs"), "// TODO: tidy [=value]\n").unwrap();
    cli_ok(&tasks_dir, &["scan"]);
    assert_eq!(fields(&tasks_dir.join("DEMO/1.yml")), json!({}));
}
