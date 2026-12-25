//! DEV-1834: `config set default.project` (CLI, REST, MCP) takes the prefixes `verify` takes, and refuses the rest
//! with the same message.

use crate::common::cli::silent_in;
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::storage::safety::is_valid_project_prefix;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Output;
use tempfile::TempDir;

/// Prefixes at the edges of the rule; `is_valid_project_prefix` says which are valid.
fn prefixes() -> Vec<String> {
    let mut prefixes: Vec<String> = ["ABC", "dev-ops", "ÉÀÈÙÂÊÎÔÛÇËÏ", "_AB", "-AB", "A B", "A/B", "AB!", "@team"].iter().map(ToString::to_string).collect();
    prefixes.extend([20, 21, 64, 65].map(|length| "A".repeat(length)));
    // 64 and 66 bytes.
    prefixes.extend([32, 33].map(|length| "É".repeat(length)));
    prefixes
}

struct Workspace(TempDir);

impl Workspace {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join(".tasks")).unwrap();
        Self(temp)
    }

    fn tasks(&self) -> PathBuf {
        self.0.path().join(".tasks")
    }

    fn run(&self, args: &[&str], stdin: &str) -> Output {
        let mut command = silent_in(self.0.path());
        for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"] {
            command.env_remove(var);
        }
        command.args(args).write_stdin(stdin).output().unwrap()
    }

    /// Whether a default project was saved.
    fn saved(&self) -> bool {
        fs::read_to_string(self.tasks().join("config.yml")).is_ok_and(|config| config.contains("project:"))
    }
}

fn message(prefix: &str) -> String {
    format!("Invalid project prefix '{prefix}': use letters, digits, '-' and '_', starting with a letter or digit, up to 64 bytes")
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&[output.stdout.clone(), output.stderr.clone()].concat()).into_owned()
}

#[test]
fn the_rule_covers_both_sides() {
    let valid: Vec<bool> = prefixes().iter().map(|prefix| is_valid_project_prefix(prefix)).collect();
    assert_eq!(valid, [true, true, true, false, false, false, false, false, false, true, true, true, false, true, false]);
}

#[test]
fn cli_config_set_and_verify_agree() {
    for prefix in prefixes() {
        let valid = is_valid_project_prefix(&prefix);

        let ws = Workspace::new();
        let output = ws.run(&["config", "set", "--global", "--", "default.project", &prefix], "");
        assert_eq!(output.status.success(), valid, "{prefix}: {output:?}");
        assert_eq!(ws.saved(), valid, "{prefix}");
        assert!(valid || text(&output).contains(&message(&prefix)), "{prefix}: {output:?}");

        fs::write(ws.tasks().join("config.yml"), format!("default:\n  project: \"{prefix}\"\n")).unwrap();
        for command in ["verify", "config validate"] {
            let output = ws.run(&command.split(' ').collect::<Vec<_>>(), "");
            assert_eq!(output.status.success(), valid, "{prefix} {command}: {output:?}");
            assert!(valid || text(&output).contains(&message(&prefix)), "{prefix} {command}: {output:?}");
        }
    }
}

#[test]
fn an_existing_project_with_a_long_prefix_becomes_the_default() {
    let prefix = "A_PREFIX_LONGER_THAN_TWENTY";
    let ws = Workspace::new();
    fs::create_dir_all(ws.tasks().join(prefix)).unwrap();
    let output = ws.run(&["config", "set", "default.project", prefix, "--global"], "");
    assert!(output.status.success(), "{output:?}");
    assert!(fs::read_to_string(ws.tasks().join("config.yml")).unwrap().contains(&format!("project: {prefix}\n")));
}

#[test]
fn rest_config_set_agrees() {
    for prefix in prefixes() {
        let ws = Workspace::new();
        let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks().to_string_lossy());
        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        let response = api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: "/api/config/set".into(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: serde_json::to_vec(&serde_json::json!({"global": true, "values": {"default.project": prefix}})).unwrap(),
        });
        let body = String::from_utf8_lossy(&response.body);
        let valid = is_valid_project_prefix(&prefix);
        assert_eq!(response.status, if valid { 200 } else { 400 }, "{prefix}: {body}");
        assert_eq!(ws.saved(), valid, "{prefix}");
        assert!(valid || body.contains(&message(&prefix)), "{prefix}: {body}");
    }
}

#[test]
fn mcp_config_set_agrees() {
    for prefix in prefixes() {
        let ws = Workspace::new();
        let init = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}});
        let ready = serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let call = serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "config/set", "params": {"global": true, "values": {"default.project": prefix}}});
        let output = ws.run(&["mcp"], &format!("{init}\n{ready}\n{call}\n"));
        let valid = is_valid_project_prefix(&prefix);
        assert_eq!(ws.saved(), valid, "{prefix}: {output:?}");
        assert!(valid || text(&output).contains(&message(&prefix)), "{prefix}: {output:?}");
    }
}
