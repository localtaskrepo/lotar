//! DEV-1695: over MCP and REST, as in the CLI, setting config for a project
//! that doesn't exist is refused and creates nothing, and a project's full
//! name changes the existing project.

use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// AUTH, and FRON whose full name is FRONTEND.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    for (prefix, name) in [("AUTH", "AUTH"), ("FRON", "FRONTEND")] {
        fs::create_dir_all(tmp.path().join(prefix)).unwrap();
        fs::write(tmp.path().join(prefix).join("config.yml"), format!("project:\n  name: {name}\n")).unwrap();
    }
    tmp
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

fn post(path: &str, body: Value) -> Result<(), String> {
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&HttpRequest {
        method: "POST".into(),
        path: path.into(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: serde_json::to_vec(&body).unwrap(),
    });
    let text = String::from_utf8(response.body).unwrap();
    match response.status {
        200 => Ok(()),
        400 => Err(text),
        status => panic!("unexpected status {status}: {text}"),
    }
}

fn rest(body: Value) -> Result<(), String> {
    post("/api/config/set", body)
}

fn mcp(arguments: Value) -> Result<(), String> {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "config_set", "arguments": arguments}});
    let response = lotar::mcp::server::handle_json_line(&request.to_string());
    let value: Value = serde_json::from_str(&response).unwrap();
    if value.get("error").is_some() || value["result"]["isError"] == true { Err(response) } else { Ok(()) }
}

type Set = fn(Value) -> Result<(), String>;
const SURFACES: [(&str, Set); 2] = [("REST", rest), ("MCP", mcp)];

#[test]
fn an_unknown_project_is_refused_and_not_created() {
    for (surface, set) in SURFACES {
        let tmp = workspace();
        let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().to_str().unwrap());
        let before = entries(tmp.path());
        for name in ["GHOST", "AUTHOR"] {
            let error = set(json!({"project": name, "values": {"default.priority": "High"}})).expect_err(surface);
            assert!(error.contains(&format!("Project '{name}' not found")), "{surface}: {error}");
            assert_eq!(entries(tmp.path()), before, "{surface} {name}");
        }
    }
}

#[test]
fn a_missing_default_project_is_refused_and_not_created() {
    for (surface, set) in SURFACES {
        let tmp = workspace();
        fs::write(tmp.path().join("config.yml"), "default:\n  project: QQQ\n").unwrap();
        let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().to_str().unwrap());
        let before = entries(tmp.path());
        let error = set(json!({"values": {"default.priority": "High"}})).expect_err(surface);
        assert!(error.contains("Default project 'QQQ' not found"), "{surface}: {error}");
        assert_eq!(entries(tmp.path()), before, "{surface}");
    }
}

#[test]
fn prefix_and_full_name_change_the_existing_project() {
    for (surface, set) in SURFACES {
        for name in ["FRON", "FRONTEND"] {
            let tmp = workspace();
            let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().to_str().unwrap());
            set(json!({"project": name, "values": {"default.priority": "High"}})).expect(surface);
            let config = fs::read_to_string(tmp.path().join("FRON/config.yml")).unwrap();
            assert!(config.contains("priority: High"), "{surface} {name}: {config}");
            assert!(!tmp.path().join("FRONTEND").exists(), "{surface} {name}");
        }
    }
}

/// Saving automation rules writes through the same check (DEV-1700); without
/// a project it saves the global rules.
#[test]
fn automation_rules_are_saved_only_for_an_existing_project() {
    let tmp = workspace();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().to_str().unwrap());
    let yaml = "automation:\n  rules: []\n";
    let before = entries(tmp.path());
    let error = post("/api/automation/set", json!({"project": "GHOST", "yaml": yaml})).unwrap_err();
    assert!(error.contains("Project 'GHOST' not found"), "{error}");
    assert_eq!(entries(tmp.path()), before);

    post("/api/automation/set", json!({"project": "FRONTEND", "yaml": yaml})).unwrap();
    assert!(tmp.path().join("FRON/automation.yml").exists());
    assert_eq!(entries(tmp.path()), before);
    // Reading by the full name finds the rules just saved.
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&HttpRequest {
        method: "GET".into(),
        path: "/api/automation/show".into(),
        query: HashMap::from([("project".to_string(), "FRONTEND".to_string())]),
        headers: HashMap::new(),
        body: Vec::new(),
    });
    let shown: Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(shown["data"]["scope_exists"], true, "{shown}");

    // A blank project means none, not the default project.
    fs::write(tmp.path().join("config.yml"), "default:\n  project: AUTH\n").unwrap();
    for body in [json!({"yaml": yaml}), json!({"project": " ", "yaml": yaml})] {
        post("/api/automation/set", body).unwrap();
        assert!(tmp.path().join("automation.yml").exists());
        assert!(!tmp.path().join("AUTH/automation.yml").exists());
        fs::remove_file(tmp.path().join("automation.yml")).unwrap();
    }
}

/// Adding an agent profile writes through the same check.
#[test]
fn an_agent_profile_for_an_unknown_project_is_refused() {
    let tmp = workspace();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().to_str().unwrap());
    let before = entries(tmp.path());
    let error = post("/api/agents/profiles", json!({"name": "dev", "runner": "claude", "project": "GHOST"})).unwrap_err();
    assert!(error.contains("Project 'GHOST' not found"), "{error}");
    assert_eq!(entries(tmp.path()), before);

    post("/api/agents/profiles", json!({"name": "dev", "runner": "claude", "project": "FRONTEND"})).unwrap();
    assert!(fs::read_to_string(tmp.path().join("FRON/config.yml")).unwrap().contains("dev"));
}

/// The Agents page adds the first agent to the project this names, so a
/// default project without a folder isn't named: the page then offers the
/// global config only.
#[test]
fn agent_profiles_name_only_an_existing_default_project() {
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    for (default_project, expected) in [("QQQ", Value::Null), ("FRON", json!("FRON"))] {
        let tmp = workspace();
        fs::write(tmp.path().join("config.yml"), format!("default:\n  project: {default_project}\n")).unwrap();
        let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().to_str().unwrap());
        let response = api.handle_request(&HttpRequest {
            method: "GET".into(),
            path: "/api/agents/profiles".into(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: Vec::new(),
        });
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(body["data"]["project"], expected, "{default_project}: {body}");
    }
}
