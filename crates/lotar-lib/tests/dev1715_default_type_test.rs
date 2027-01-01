//! DEV-1715: a ticket created without a type gets the same one from the CLI,
//! REST and MCP: the branch's, else Feature when the project allows it, else
//! the first configured type.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// The types of `lotar config init --workflow=agile`.
const AGILE: &str = "[Epic, Feature, Bug, Spike, Chore]";

fn workspace(types: &str, extra: &str) -> (TempDir, PathBuf, EnvVarGuard) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::write(tasks_dir.join("config.yml"), format!("default.project: DEMO\nissue.types: {types}\n{extra}")).unwrap();
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_str().unwrap());
    (tmp, tasks_dir, env)
}

fn request(method: &str, path: &str, query: &[(&str, &str)], body: &Value) -> Value {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: method.to_string(),
        path: path.to_string(),
        query: query.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    });
    let text = String::from_utf8_lossy(&resp.body).into_owned();
    assert!((200..300).contains(&resp.status), "{path}: {text}");
    serde_json::from_str(&text).unwrap()
}

fn mcp_create(arguments: &Value) {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "task_create", "arguments": arguments}}).to_string();
    let resp: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap();
    assert!(resp.get("error").is_none(), "{resp}");
}

fn stored_type(tasks_dir: &Path, number: u32) -> String {
    let file = fs::read_to_string(tasks_dir.join(format!("DEMO/{number}.yml"))).unwrap();
    let task: Value = serde_yaml_ng::from_str(&file).unwrap();
    task["type"].as_str().unwrap_or_else(|| panic!("no type in {file}")).to_string()
}

/// The stored types of a ticket added by the CLI, REST and MCP, in that order.
fn created_types(root: &Path, tasks_dir: &Path, explicit: Option<&str>) -> [String; 3] {
    let mut args = vec!["add", "From the CLI", "--project=DEMO"];
    let mut body = json!({"title": "From an API", "project": "DEMO"});
    if let Some(explicit) = explicit {
        args.extend(["--type", explicit]);
        body["type"] = json!(explicit);
    }
    let (ok, out) = silent_in(root).text(&args);
    assert!(ok, "{out}");
    request("POST", "/api/tasks/add", &[], &body);
    mcp_create(&body);
    [1, 2, 3].map(|number| stored_type(tasks_dir, number))
}

#[test]
fn agile_types_default_to_feature_everywhere() {
    let (tmp, tasks_dir, _env) = workspace(AGILE, "");
    assert_eq!(created_types(tmp.path(), &tasks_dir, None), ["Feature"; 3]);
}

#[test]
fn a_project_without_feature_uses_its_first_type_as_configured() {
    let (tmp, tasks_dir, _env) = workspace("[task, Bug]", "");
    assert_eq!(created_types(tmp.path(), &tasks_dir, None), ["task"; 3]);
}

#[test]
fn an_explicit_type_wins_everywhere() {
    let (tmp, tasks_dir, _env) = workspace(AGILE, "");
    assert_eq!(created_types(tmp.path(), &tasks_dir, Some("epic")), ["Epic"; 3]);
}

#[test]
fn reading_a_file_without_a_type_shows_the_default_and_keeps_the_file() {
    let (_tmp, tasks_dir, _env) = workspace(AGILE, "");
    let file = tasks_dir.join("DEMO/1.yml");
    let content = "title: Old\nstatus: Todo\npriority: Medium\ncreated: 2026-01-01T00:00:00Z\n";
    fs::write(&file, content).unwrap();
    let task = request("GET", "/api/tasks/get", &[("id", "DEMO-1")], &Value::Null);
    assert_eq!(task["data"]["task_type"], "Feature", "{task}");
    assert_eq!(fs::read_to_string(&file).unwrap(), content);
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
    fn the_branch_wins_over_feature() {
        let (tmp, tasks_dir, _env) = workspace(AGILE, "");
        on_branch(tmp.path(), "fix/login");
        assert_eq!(created_types(tmp.path(), &tasks_dir, None), ["Bug"; 3]);
    }

    #[test]
    fn a_branch_alias_to_a_type_the_project_lacks_is_ignored() {
        let (tmp, tasks_dir, _env) = workspace(AGILE, "");
        fs::write(tasks_dir.join("config.yml"), "default.project: DEMO\nissue.types: [Epic, Feature, Research]\nbranch.type_aliases:\n  lab: Research\n")
            .unwrap();
        fs::write(tasks_dir.join("DEMO/config.yml"), format!("issue.types: {AGILE}\n")).unwrap();
        on_branch(tmp.path(), "lab/idea");
        assert_eq!(created_types(tmp.path(), &tasks_dir, None), ["Feature"; 3]);
    }

    const UMLAUT: &str = "[Feature, Bug, Übung]";

    /// The types created on `branch` with the types of [`UMLAUT`], where the
    /// global config ends in `extra` and the project's own is `project`.
    fn types_on(branch: &str, extra: &str, project: &str, explicit: Option<&str>) -> [String; 3] {
        let (tmp, tasks_dir, _env) = workspace(UMLAUT, extra);
        fs::write(tasks_dir.join("DEMO/config.yml"), project).unwrap();
        on_branch(tmp.path(), branch);
        created_types(tmp.path(), &tasks_dir, explicit)
    }

    /// DEV-2558: letter case is ignored, also of non-English letters.
    #[test]
    fn a_branch_names_a_type_in_any_letter_case() {
        for branch in ["übung/foo", "Übung/foo", "ÜBUNG/foo", "übung-12", "übung_12", "übung"] {
            assert_eq!(types_on(branch, "", "", None), ["Übung"; 3], "{branch}");
        }
        assert_eq!(types_on("bug/foo", "", "", None), ["Bug"; 3]);
        for branch in ["ubung/foo", "übungen/foo", "other/foo"] {
            assert_eq!(types_on(branch, "", "", None), ["Feature"; 3], "{branch}");
        }
    }

    #[test]
    fn an_alias_the_switch_and_an_explicit_type_win_over_a_type_name() {
        let alias = "branch.type_aliases:\n  Übung: Bug\n";
        for branch in ["übung/foo", "Übung-12"] {
            assert_eq!(types_on(branch, alias, "", None), ["Bug"; 3], "global alias, {branch}");
            assert_eq!(types_on(branch, "", alias, None), ["Bug"; 3], "project alias, {branch}");
        }
        assert_eq!(types_on("übung/foo", "auto.branch_infer_type: false\n", "", None), ["Feature"; 3]);
        assert_eq!(types_on("übung/foo", "", "", Some("Bug")), ["Bug"; 3]);
    }
}
