//! DEV-2551: `review.states` names the statuses only the reporter and
//! `review.reviewers` move a ticket out of, over CLI, REST and MCP.

use crate::common::cli::lotar_in;
use crate::common::env_mutex::EnvVarGuard;
use crate::common::mcp::tool_call;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::routes;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

const SURFACES: [&str; 3] = ["CLI", "REST", "MCP"];
const GLOBAL: &str = "default.project: RS\ndefault.reporter: mia\nissue.states: [Todo, Review, NeedsReview, Abnahme, Done]\nissue.types: [Feature]\nissue.priorities: [Medium]\nauto.populate_members: false\nauto.identity: false\n";

struct Workspace {
    tmp: TempDir,
    _env: Vec<EnvVarGuard>,
}

/// A workspace whose current user is `mia`, with `global` added to its config.
fn workspace(global: &str, project: &str) -> Workspace {
    let tmp = TempDir::new().unwrap();
    let tasks = tmp.path().join(".tasks");
    fs::create_dir_all(tasks.join("RS")).unwrap();
    fs::write(tasks.join("config.yml"), format!("{GLOBAL}{global}")).unwrap();
    fs::write(tasks.join("RS/config.yml"), format!("project.name: RS\n{project}")).unwrap();
    let env = vec![
        EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_DEFAULT_REPORTER"),
    ];
    Workspace { tmp, _env: env }
}

impl Workspace {
    fn task_file(&self) -> PathBuf {
        self.tmp.path().join(".tasks/RS/1.yml")
    }

    /// Changes one field of a fresh ticket in `status` reported by `reporter`;
    /// the error when it was refused, which must leave the file as it was.
    fn change(&self, surface: &str, (status, reporter): (&str, &str), (field, value): (&str, &str)) -> Result<(), String> {
        let raw =
            format!("title: T\nstatus: {status}\npriority: Medium\ntype: Feature\nreporter: {reporter}\nassignee: bob\ncreated: '2026-01-01T00:00:00Z'\n");
        fs::write(self.task_file(), &raw).unwrap();
        let result = match surface {
            "CLI" => {
                let out = lotar_in(self.tmp.path()).args([field, "RS-1", value]).output().unwrap();
                if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).into_owned()) }
            }
            "REST" => {
                let mut api = ApiServer::new();
                routes::initialize(&mut api);
                let response = api.handle_request(&HttpRequest {
                    method: "POST".into(),
                    path: "/api/tasks/update".into(),
                    query: HashMap::new(),
                    headers: HashMap::new(),
                    body: serde_json::to_vec(&json!({"id": "RS-1", field: value})).unwrap(),
                });
                if response.status == 200 { Ok(()) } else { Err(String::from_utf8_lossy(&response.body).into_owned()) }
            }
            _ => {
                let response = tool_call(1, "task_update", &json!({"id": "RS-1", "patch": {field: value}}));
                if response["error"].is_null() && response["result"]["isError"] != true { Ok(()) } else { Err(response.to_string()) }
            }
        };
        let saved = fs::read_to_string(self.task_file()).unwrap();
        match &result {
            Ok(()) => {
                let task: Value = serde_yaml_ng::from_str(&saved).unwrap();
                assert_eq!(task[field], value, "{surface}: {saved}");
            }
            Err(_) => assert_eq!(saved, raw, "{surface}: a refused change wrote the ticket"),
        }
        result
    }

    /// Whether `status` is guarded from `mia`, the same for both fields on every surface.
    fn guarded(&self, status: &str) -> bool {
        let mut answers = Vec::new();
        for surface in SURFACES {
            for change in [("status", "Done"), ("assignee", "carol")] {
                let result = self.change(surface, (status, "ann"), change);
                if let Err(error) = &result {
                    assert!(error.contains("awaiting review"), "{surface} {change:?}: {error}");
                }
                answers.push(result.is_err());
            }
        }
        assert!(answers.iter().all(|answer| *answer == answers[0]), "{status}: {answers:?}");
        answers[0]
    }
}

#[test]
fn a_renamed_review_status_is_guarded() {
    let ws = workspace("", "review.states: [Abnahme]\n");
    assert!(ws.guarded("Abnahme"));
    assert!(ws.guarded("abnahme"), "case is ignored");
    assert!(!ws.guarded("Review"), "the list replaces the built-in statuses");
    assert!(!ws.guarded("NeedsReview"));
    assert!(!ws.guarded("Todo"));
}

#[test]
fn the_reporter_and_a_reviewer_move_a_renamed_review_status() {
    for (project, reporter) in [("review.states: [Abnahme]\n", "mia"), ("review:\n  states: [Abnahme]\n  reviewers: [mia]\n", "ann")] {
        let ws = workspace("", project);
        for surface in SURFACES {
            for change in [("status", "Done"), ("assignee", "carol")] {
                ws.change(surface, ("Abnahme", reporter), change).unwrap_or_else(|error| panic!("{surface} {reporter} {change:?}: {error}"));
            }
        }
    }
}

/// Owner 2027-01-02: a project without the key keeps the guard on both names.
#[test]
fn without_the_key_the_built_in_statuses_are_guarded() {
    let ws = workspace("", "");
    assert!(ws.guarded("Review"));
    assert!(ws.guarded("NeedsReview"));
    assert!(!ws.guarded("Abnahme"));
}

#[test]
fn an_empty_list_guards_nothing() {
    let ws = workspace("", "review.states: []\n");
    for status in ["Review", "NeedsReview", "Abnahme"] {
        assert!(!ws.guarded(status), "{status}");
    }
}

#[test]
fn a_project_list_replaces_the_global_one() {
    let ws = workspace("review.states: [Review]\n", "");
    assert!(ws.guarded("Review"), "inherited");
    assert!(!ws.guarded("NeedsReview"));
    drop(ws);
    let ws = workspace("review.states: [Review]\n", "review.states: [Abnahme]\n");
    assert!(ws.guarded("Abnahme"));
    assert!(!ws.guarded("Review"));
    drop(ws);
    let ws = workspace("review.states: [Review]\n", "review.states: []\n");
    assert!(!ws.guarded("Review"));
}

#[test]
fn config_set_takes_only_the_projects_statuses() {
    let ws = workspace("", "");
    let set = |value: &str| lotar_in(ws.tmp.path()).args(["config", "set", "review.states", value, "--project=RS"]).output().unwrap();
    let file = ws.tmp.path().join(".tasks/RS/config.yml");
    let before = fs::read_to_string(&file).unwrap();
    let out = set("Abnhame");
    assert!(!out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("Abnhame"), "{out:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), before);

    assert!(set("Abnahme").status.success());
    assert!(ws.guarded("Abnahme"));
    let shown = lotar_in(ws.tmp.path()).args(["config", "show", "--project=RS"]).output().unwrap();
    let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
    assert!(shown.contains("review:\n  states:\n    - Abnahme\n"), "{shown}");
    // Cleared, the project has the built-in statuses again.
    assert!(set("").status.success());
    assert!(!ws.guarded("Abnahme"));
    assert!(ws.guarded("Review"));
}

#[test]
fn the_environment_variable_sets_the_list() {
    let ws = workspace("", "");
    let _env = EnvVarGuard::set("LOTAR_REVIEW_STATES", "Abnahme");
    assert!(ws.guarded("Abnahme"));
    assert!(!ws.guarded("Review"));
}
