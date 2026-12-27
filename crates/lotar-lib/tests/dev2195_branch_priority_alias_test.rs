//! DEV-2195: a branch alias to a priority or status the project doesn't have
//! is ignored by the CLI, REST and MCP alike.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const GLOBAL: &str = "default.project: DEMO
issue.states: [Todo, InProgress, Verify, Done]
issue.priorities: [Low, Medium, High, Urgent]
branch:
  priority_aliases: { hotfix: Urgent, soon: high }
  status_aliases: { hotfix: Verify, soon: inprogress }
";

/// Project DEMO lacks the priority and the status `hotfix` stands for.
fn workspace() -> (TempDir, PathBuf, EnvVarGuard) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::write(tasks_dir.join("config.yml"), GLOBAL).unwrap();
    fs::write(tasks_dir.join("DEMO/config.yml"), "issue.states: [Todo, InProgress, Done]\nissue.priorities: [Low, High]\n").unwrap();
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_str().unwrap());
    (tmp, tasks_dir, env)
}

fn rest_create(body: &Value) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: "/api/tasks/add".to_string(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    });
    assert!((200..300).contains(&resp.status), "{}", String::from_utf8_lossy(&resp.body));
}

fn mcp_create(arguments: &Value) {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "task_create", "arguments": arguments}}).to_string();
    let resp: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap();
    assert!(resp.get("error").is_none(), "{resp}");
}

/// Priority and status of a ticket added by REST, MCP and the CLI, in that order.
fn created(root: &Path, tasks_dir: &Path, explicit: Option<&str>) -> [(String, String); 3] {
    let mut args = vec!["add", "From the CLI", "--project=DEMO"];
    let mut body = json!({"title": "From an API", "project": "DEMO"});
    if let Some(explicit) = explicit {
        args.extend(["--priority", explicit]);
        body["priority"] = json!(explicit);
    }
    rest_create(&body);
    mcp_create(&body);
    silent_in(root).stdout_ok(&args);
    [1, 2, 3].map(|number| {
        let file = fs::read_to_string(tasks_dir.join(format!("DEMO/{number}.yml"))).unwrap();
        let task: Value = serde_yaml_ng::from_str(&file).unwrap();
        let field = |name: &str| task[name].as_str().unwrap_or_else(|| panic!("no {name} in {file}")).to_string();
        (field("priority"), field("status"))
    })
}

fn everywhere(priority: &str, status: &str) -> [(String, String); 3] {
    std::array::from_fn(|_| (priority.to_string(), status.to_string()))
}

#[test]
fn config_validate_reports_an_alias_the_project_cannot_use() {
    let (tmp, _tasks_dir, _env) = workspace();
    let (_, out) = silent_in(tmp.path()).text(&["config", "validate", "--project", "DEMO"]);
    assert!(out.contains("Alias 'hotfix' maps to 'Urgent'"), "{out}");
}

/// Excluded by the gitless nextest profile, see `common::require_git`.
mod git_required {
    use super::*;

    fn on_branch(root: &Path, branch: &str) {
        crate::common::require_git();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/HEAD"), format!("ref: refs/heads/{branch}\n")).unwrap();
        // In-process REST and MCP read the branch of the current directory.
        std::env::set_current_dir(root).unwrap();
    }

    #[test]
    fn an_alias_to_a_value_the_project_lacks_is_ignored() {
        let (tmp, tasks_dir, _env) = workspace();
        on_branch(tmp.path(), "hotfix/crash");
        let preview = silent_in(tmp.path()).stdout_ok(&["add", "Preview", "--project=DEMO", "--dry-run", "--format=json"]);
        assert!(preview.contains("\"priority\":\"Low\""), "{preview}");
        assert_eq!(created(tmp.path(), &tasks_dir, None), everywhere("Low", "Todo"));
    }

    #[test]
    fn an_alias_to_a_value_the_project_has_is_used() {
        let (tmp, tasks_dir, _env) = workspace();
        on_branch(tmp.path(), "soon/crash");
        assert_eq!(created(tmp.path(), &tasks_dir, None), everywhere("High", "InProgress"));
    }

    #[test]
    fn an_explicit_priority_wins_and_is_still_checked() {
        let (tmp, tasks_dir, _env) = workspace();
        on_branch(tmp.path(), "soon/crash");
        assert_eq!(created(tmp.path(), &tasks_dir, Some("low")), everywhere("Low", "InProgress"));
        let (ok, out) = silent_in(tmp.path()).text(&["add", "Refused", "--project=DEMO", "--priority=Urgent"]);
        assert!(!ok && out.contains("Priority 'Urgent' is not enabled for this project"), "{out}");
    }
}
