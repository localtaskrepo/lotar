//! DEV-2147: adding, moving or removing a ticket in a sprint runs the
//! `sprint_changed` rules, with the `updated` and `start` rules a release
//! change runs too, whether the change came through the CLI, REST or MCP.

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;
use common::mcp::{tool_call, tool_result};
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::services::task_service::TaskService;
use lotar::storage::manager::Storage;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

/// Each event leaves a comment, so a test sees which rules ran, how often and
/// with which values.
const RULES: &str = "automation:
  rules:
    - name: Log
      on:
        created: { comment: created }
        updated: { comment: updated }
        sprint_changed: { comment: 'sprints [${{previous.sprints[*]}}] to [${{ticket.sprints[*]}}]' }
        start: { comment: start }
";

struct Workspace {
    _tmp: tempfile::TempDir,
    tasks: PathBuf,
    _env: [EnvVarGuard; 3],
}

/// SC-1 and SC-2, three empty sprints, and `rules`.
fn workspace(rules: &str) -> Workspace {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: SC\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
    let env =
        [EnvVarGuard::set("LOTAR_TASKS_DIR", tasks.to_str().unwrap()), EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")];
    let ws = Workspace { _tmp: tmp, tasks, _env: env };
    for title in ["one", "two"] {
        ws.cli(&["add", title]);
    }
    for label in ["Alpha", "Beta", "Gamma"] {
        ws.cli(&["sprint", "create", "--label", label]);
    }
    ws.rules(rules);
    ws
}

impl Workspace {
    fn rules(&self, rules: &str) {
        std::fs::write(self.tasks.join("automation.yml"), rules).unwrap();
    }

    fn cli(&self, args: &[&str]) -> Value {
        let mut cmd = silent_in(self.tasks.parent().unwrap());
        cmd.env("LOTAR_TASKS_DIR", &self.tasks);
        serde_json::from_str(&cmd.stdout_ok(&[&["--format", "json"], args].concat())).unwrap()
    }

    fn rest(&self, path: &str, body: &Value) -> Value {
        self.rest_with(path, HashMap::new(), body)
    }

    fn rest_with(&self, path: &str, query: HashMap<String, String>, body: &Value) -> Value {
        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        let response = api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: path.into(),
            query,
            headers: HashMap::new(),
            body: serde_json::to_vec(body).unwrap(),
        });
        let answer = String::from_utf8(response.body).unwrap();
        assert!(matches!(response.status, 200 | 201), "{path}: {answer}");
        serde_json::from_str(&answer).unwrap()
    }

    /// The comments the rules left on the ticket since the last call.
    fn fired(&self, id: &str) -> Vec<String> {
        // Read from the file: the service hides a deleted ticket.
        let mut file = self.tasks.join(id.replace('-', "/")).with_extension("yml");
        if !file.exists() {
            file = self.tasks.join(id.replace('-', "/@archive/")).with_extension("yml");
        }
        let mut task: serde_yaml_ng::Mapping = serde_yaml_ng::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let comments = task.remove("comments").and_then(|comments| comments.as_sequence().cloned()).unwrap_or_default();
        let texts = comments.iter().map(|comment| comment["text"].as_str().unwrap().to_string()).collect();
        std::fs::write(&file, serde_yaml_ng::to_string(&task).unwrap()).unwrap();
        texts
    }

    fn sprints(&self, id: &str) -> Vec<u32> {
        TaskService::get(&Storage::new(&self.tasks), id, None).unwrap().sprints
    }

    /// The `updated`, `sprint_changed` and `start` rules ran once each.
    fn assert_fired(&self, id: &str, from: &str, to: &str) {
        assert_eq!(self.fired(id), ["updated".to_string(), format!("sprints [{from}] to [{to}]"), "start".to_string()], "{id}: [{from}] to [{to}]");
    }

    fn assert_silent(&self) {
        for id in ["SC-1", "SC-2"] {
            assert_eq!(self.fired(id), Vec::<String>::new(), "{id}");
        }
    }
}

/// Adds, repeats, moves and removes through one surface: `change(action,
/// sprint, tickets)`.
fn membership_changes_fire_once(ws: &Workspace, change: &dyn Fn(&str, u32, &[&str])) {
    change("add", 1, &["SC-1", "SC-2"]);
    ws.assert_fired("SC-1", "", "1");
    ws.assert_fired("SC-2", "", "1");

    change("add", 1, &["SC-1"]);
    change("remove", 2, &["SC-1"]);
    ws.assert_silent();

    change("add", 2, &["SC-1", "SC-1"]);
    ws.assert_fired("SC-1", "1", "1, 2");
    change("move", 3, &["SC-1"]);
    ws.assert_fired("SC-1", "1, 2", "3");
    change("move", 3, &["SC-1"]);
    change("remove", 3, &["SC-2"]);
    ws.assert_silent();

    change("remove", 3, &["SC-1"]);
    ws.assert_fired("SC-1", "3", "");
    assert_eq!(ws.fired("SC-2"), Vec::<String>::new());
}

#[test]
fn cli_membership_changes_fire_once() {
    let ws = workspace(RULES);
    membership_changes_fire_once(&ws, &|action, sprint, tickets| {
        ws.cli(&[&["sprint", action, "--sprint", &sprint.to_string()], tickets].concat());
    });
}

#[test]
fn rest_membership_changes_fire_once() {
    let ws = workspace(RULES);
    membership_changes_fire_once(&ws, &|action, sprint, tickets| {
        let path = if action == "remove" { "/api/sprints/remove" } else { "/api/sprints/add" };
        ws.rest(path, &json!({"sprint": sprint, "tasks": tickets, "force_single": action == "move"}));
    });
}

#[test]
fn mcp_membership_changes_fire_once() {
    let ws = workspace(RULES);
    membership_changes_fire_once(&ws, &|action, sprint, tickets| {
        let tool = if action == "remove" { "sprint_remove" } else { "sprint_add" };
        let mut arguments = json!({"sprint": sprint, "tasks": tickets});
        if action == "move" {
            arguments["force_single"] = json!(true);
        }
        // A move answers with a sentence before its JSON.
        let answer = tool_call(1, tool, &arguments);
        assert!(answer.get("error").is_none() && answer["result"]["isError"] != true, "{tool}: {answer}");
    });
}

fn task_updates_fire_once(ws: &Workspace, set: &dyn Fn(&[u32])) {
    set(&[1]);
    ws.assert_fired("SC-1", "", "1");
    set(&[1]);
    ws.assert_silent();
    set(&[2, 3]);
    ws.assert_fired("SC-1", "1", "2, 3");
    set(&[]);
    ws.assert_fired("SC-1", "2, 3", "");
}

#[test]
fn a_rest_update_that_sets_sprints_fires_once() {
    let ws = workspace(RULES);
    task_updates_fire_once(&ws, &|sprints| {
        ws.rest("/api/tasks/update", &json!({"id": "SC-1", "sprints": sprints}));
    });
}

#[test]
fn an_mcp_update_that_sets_sprints_fires_once() {
    let ws = workspace(RULES);
    task_updates_fire_once(&ws, &|sprints| {
        tool_result(1, "task_update", &json!({"id": "SC-1", "patch": {"sprints": sprints}}));
    });
}

#[test]
fn reordering_creating_in_a_sprint_and_deleting_a_sprint_fire_no_sprint_changed() {
    let ws = workspace(RULES);
    ws.rest("/api/sprints/add", &json!({"sprint": 1, "tasks": ["SC-1", "SC-2"]}));
    ws.fired("SC-1");
    ws.fired("SC-2");

    ws.rest("/api/sprints/order", &json!({"sprint": 1, "task": "SC-2", "before": "SC-1"}));
    ws.assert_silent();

    ws.rest("/api/tasks/add", &json!({"title": "three", "sprints": [1]}));
    assert_eq!(ws.sprints("SC-3"), [1]);
    assert_eq!(ws.fired("SC-3"), ["created", "start"]);

    ws.rest("/api/sprints/delete", &json!({"sprint": 1}));
    assert!(ws.sprints("SC-1").is_empty());
    ws.assert_silent();
}

/// A rule can't change a deleted or archived ticket, so taking one out of a
/// sprint runs none, unless the archived one is changed with force.
#[test]
fn removing_deleted_and_archived_tickets_fires_nothing() {
    let ws = workspace(RULES);
    ws.rest("/api/sprints/add", &json!({"sprint": 1, "tasks": ["SC-1", "SC-2"]}));
    ws.fired("SC-1");
    ws.fired("SC-2");
    ws.cli(&["task", "delete", "SC-1", "--force"]);
    ws.cli(&["task", "archive", "SC-2"]);
    let answer = ws.rest("/api/sprints/remove", &json!({"sprint": 1, "tasks": ["SC-1", "SC-2"]}));
    assert_eq!(answer["data"]["modified"], json!(["SC-1", "SC-2"]));
    assert_eq!(answer.get("rule_changes"), None, "{answer}");
    ws.assert_silent();
}

/// Forced sprint changes of an archived ticket run its rules like those of an
/// active one (DEV-2157); a deleted ticket's never run.
#[test]
fn forced_changes_of_an_archived_ticket_fire_once() {
    let ws = workspace(RULES);
    ws.cli(&["sprint", "add", "--sprint", "1", "SC-1"]);
    ws.fired("SC-1");
    ws.cli(&["task", "delete", "SC-1", "--force"]);
    ws.cli(&["task", "archive", "SC-2"]);

    ws.cli(&["--force-archived", "sprint", "add", "--sprint", "1", "SC-2"]);
    ws.assert_fired("SC-2", "", "1");
    ws.cli(&["--force-archived", "sprint", "move", "--sprint", "2", "SC-2"]);
    ws.assert_fired("SC-2", "1", "2");
    ws.cli(&["--force-archived", "sprint", "remove", "--sprint", "2", "SC-2"]);
    ws.assert_fired("SC-2", "2", "");

    tool_result(1, "sprint_add", &json!({"sprint": 1, "tasks": ["SC-2"], "force_archived": true}));
    ws.assert_fired("SC-2", "", "1");

    let forced = HashMap::from([("force_archived".to_string(), "true".to_string())]);
    let answer = ws.rest_with("/api/sprints/remove", forced, &json!({"sprint": 1, "tasks": ["SC-1", "SC-2"]}));
    assert_eq!(answer["data"]["modified"], json!(["SC-1", "SC-2"]));
    ws.assert_fired("SC-2", "1", "");
    ws.assert_silent();
}

#[test]
fn a_rules_own_sprint_actions_fire_no_rules() {
    let ws = workspace(
        "automation:
  rules:
    - name: Plan
      on:
        assigned:
          add: { sprint: '2' }
          remove: { sprint: '1' }
    - name: Log
      on:
        sprint_changed: { comment: sprint changed }
",
    );
    ws.cli(&["sprint", "add", "--sprint", "1", "SC-1"]);
    assert_eq!(ws.fired("SC-1"), ["sprint changed"]);
    ws.cli(&["assignee", "SC-1", "ana"]);
    assert_eq!(ws.sprints("SC-1"), [2], "the rule moved it");
    assert_eq!(ws.fired("SC-1"), Vec::<String>::new());
}

const TIDY: &str = "automation:
  rules:
    - name: Broken
      on:
        sprint_changed: { run: { command: 'exit 3', wait: true } }
    - name: Tag
      on:
        sprint_changed: { add: { tags: [planned] } }
";

#[test]
fn a_failing_rule_keeps_the_change_and_the_answer_lists_what_rules_changed() {
    let ws = workspace(TIDY);
    let mut cmd = silent_in(ws.tasks.parent().unwrap());
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks);
    let out = cmd.output_of(&["--format", "json", "sprint", "add", "--sprint", "1", "SC-1"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("Automation rule 'Broken' failed on SC-1"), "{stderr}");
    let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(answer["rule_changes"], json!([{"id": "SC-1", "rule": "Tag", "field": "tags", "new": "planned"}]));
    assert_eq!(ws.sprints("SC-1"), [1]);

    let answer = ws.rest("/api/sprints/add", &json!({"sprint": 2, "tasks": ["SC-2"]}));
    assert_eq!(answer["rule_changes"], json!([{"id": "SC-2", "rule": "Tag", "field": "tags", "new": "planned"}]));
    assert_eq!(ws.sprints("SC-2"), [2]);
}
