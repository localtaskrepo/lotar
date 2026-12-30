//! DEV-2068: over MCP and REST too, a `query` that excludes a misspelled
//! filter leaves nothing out, so the calls that change tickets refuse it, as
//! the CLI does with `--select` (DEV-2063). DEV-2404: the same for a filter
//! without a value.

use crate::common::env_mutex::EnvVarGuard;
use crate::common::mcp::tool_call;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

const HINT: &str = r#""asignee:" is no filter, so it was searched as text. Did you mean "assignee:"?"#;
const FIELD_HINT: &str = r#"No ticket here has a field "asignee". Did you mean "assignee:"?"#;
const EMPTY_HINT: &str = r#""tag:" has no value, so it can't filter. Write the value right after the colon."#;
const REFUSED: &str = r#"No ticket was changed. To leave out tickets with that text, quote it after the minus: -"key:value"."#;

/// MCP tools and REST paths that take a `query`, with the rest of their arguments.
fn calls() -> Vec<(&'static str, Value)> {
    vec![
        ("sprint_add", json!({"sprint_id": 1})),
        ("sprint_add", json!({"sprint_id": 1, "tasks": ["GA-2"], "cleanup_missing": true})),
        ("sprint_remove", json!({"sprint_id": 1, "cleanup_missing": true})),
        ("release_add", json!({"release": "1.0.0"})),
        ("release_add", json!({"release": "1.0.0", "tasks": ["GA-2"]})),
        ("release_move", json!({"release": "1.0.0"})),
        ("release_remove", json!({"release": "1.0.0"})),
        ("/api/sprints/add", json!({"sprint": 1})),
        ("/api/sprints/add", json!({"sprint": 1, "tasks": ["GA-2"], "cleanup_missing": true})),
        ("/api/sprints/remove", json!({"sprint": 1, "cleanup_missing": true})),
        ("/api/releases/add", json!({"release": "1.0.0"})),
        ("/api/releases/add", json!({"release": "1.0.0", "tasks": ["GA-2"]})),
        ("/api/releases/move", json!({"release": "1.0.0"})),
        ("/api/releases/remove", json!({"release": "1.0.0"})),
        ("/api/automation/run", json!({"rules": ["Mark"]})),
        ("/api/automation/run", json!({"dry_run": true})),
    ]
}

struct Workspace {
    tmp: tempfile::TempDir,
    _env: [EnvVarGuard; 3],
    api: ApiServer,
}

impl Workspace {
    /// GA-1 (bob, with the field `sttus`) in sprint 1, the missing sprint 9 and
    /// release 1.0.0; GA-2; the declared field `prioriti`; the rule `Mark`.
    fn new() -> Self {
        let tmp = crate::common::temp_dir();
        let tasks = tmp.path().join(".tasks");
        for dir in ["GA", "BEE", "@sprints", "@releases"] {
            std::fs::create_dir_all(tasks.join(dir)).unwrap();
        }
        let head = "status: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n";
        for (file, text) in [
            ("config.yml", "default:\n  project: GA\nissue:\n  states: [Todo, Done]\ncustom:\n  fields: [prioriti, \"*\"]\n".to_string()),
            ("automation.yml", "automation:\n  rules:\n    - name: Mark\n      on:\n        manual:\n          add:\n            tags: [marked]\n".to_string()),
            ("BEE/config.yml", "project:\n  name: Bee\n".to_string()),
            ("@sprints/1.yml", "plan:\n  label: One\n".to_string()),
            ("@releases/1.yml", "version: 1.0.0\n".to_string()),
            ("GA/1.yml", format!("title: One\n{head}assignee: bob\nsprints: [1, 9]\nreleases: [1]\ncustom_fields:\n  sttus: x\n")),
            ("GA/2.yml", format!("title: Two\n{head}")),
        ] {
            std::fs::write(tasks.join(file), text).unwrap();
        }
        let env = [
            EnvVarGuard::set("LOTAR_TASKS_DIR", tasks.to_str().unwrap()),
            EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
            EnvVarGuard::clear("LOTAR_PROJECT"),
        ];
        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        Self { tmp, _env: env, api }
    }

    /// The answer of an MCP tool or a REST path, or its error message.
    fn call(&self, name: &str, arguments: &Value, query: &str) -> Result<String, String> {
        let mut arguments = arguments.clone();
        arguments["query"] = json!(query);
        if !name.starts_with('/') {
            let answer = tool_call(1, name, &arguments);
            let Some(error) = answer.get("error") else {
                return if answer["result"]["isError"] == true { Err(answer.to_string()) } else { Ok(answer.to_string()) };
            };
            assert_eq!(error["code"], -32602, "{name} {query}: {error}");
            return Err(error["message"].as_str().unwrap().to_string());
        }
        let response = self.api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: name.into(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: serde_json::to_vec(&arguments).unwrap(),
        });
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        if response.status == 200 {
            return Ok(body.to_string());
        }
        assert_eq!(response.status, 400, "{name} {query}: {body}");
        Err(body["error"]["message"].as_str().unwrap().to_string())
    }

    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        fn read(dir: &Path, into: &mut BTreeMap<String, Vec<u8>>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    read(&path, into);
                } else {
                    into.insert(path.display().to_string(), std::fs::read(&path).unwrap());
                }
            }
        }
        let mut found = BTreeMap::new();
        read(&self.tmp.path().join(".tasks"), &mut found);
        found
    }
}

#[track_caller]
fn assert_refused(name: &str, arguments: &Value) {
    let ws = Workspace::new();
    let before = ws.files();
    for (query, hint) in
        [("-asignee:bob", HINT), ("-asignee=bob", FIELD_HINT), ("-tag:", EMPTY_HINT), ("status:Todo -tag:\"\"", EMPTY_HINT), ("status:Done -tag:", EMPTY_HINT)]
    {
        let message = ws.call(name, arguments, query).expect_err(name);
        assert!(message.contains(&format!("{hint} {REFUSED}")), "{name} {arguments} {query}: {message}");
        assert!(ws.files() == before, "{name} {arguments} {query} changed a file");
    }
}

#[test]
fn mcp_tools_refuse_a_misspelled_excluded_filter() {
    for (name, arguments) in calls().iter().filter(|(name, _)| !name.starts_with('/')) {
        assert_refused(name, arguments);
    }
}

#[test]
fn rest_sprints_refuse_a_misspelled_excluded_filter() {
    for (name, arguments) in calls().iter().filter(|(name, _)| name.starts_with("/api/sprints")) {
        assert_refused(name, arguments);
    }
}

#[test]
fn rest_releases_refuse_a_misspelled_excluded_filter() {
    for (name, arguments) in calls().iter().filter(|(name, _)| name.starts_with("/api/releases")) {
        assert_refused(name, arguments);
    }
}

#[test]
fn rest_automation_run_refuses_a_misspelled_excluded_filter() {
    for (name, arguments) in calls().iter().filter(|(name, _)| name.starts_with("/api/automation")) {
        assert_refused(name, arguments);
    }
}

#[test]
fn correct_exclusions_and_known_fields_are_accepted() {
    // Text on purpose, a filter, a field GA-1 has, a declared one, and one close to nothing.
    for query in ["-\"asignee:bob\"", "-assignee:carol", "-sttus=y", "-prioriti=high", "-zone=x", "-\"tag:\"", "-title:", "-note:"] {
        for (name, arguments) in calls() {
            let answer = Workspace::new().call(name, &arguments, query);
            assert!(answer.as_ref().is_ok_and(|text| text.contains("GA-1")), "{name} {arguments} {query}: {answer:?}");
        }
    }
}

/// As with `--select`: nothing found keeps its answer, also beside a named ticket.
#[test]
fn a_query_that_finds_nothing_is_not_refused() {
    for (name, arguments) in calls() {
        let answer = Workspace::new().call(name, &arguments, "status:Done -asignee:bob");
        let accepted = arguments.get("tasks").is_some() || name.starts_with("/api/automation");
        assert_eq!(answer.is_ok(), accepted, "{name} {arguments}: {answer:?}");
        assert!(!format!("{answer:?}").contains("Did you mean"), "{name} {arguments}: {answer:?}");
        assert_eq!(Workspace::new().call(name, &arguments, "tag:"), answer, "{name} {arguments}");
    }
}

/// A hint that can't be worked out changes nothing: the answer is the one a
/// correct query with the same tickets gets.
#[test]
fn the_call_runs_when_the_hint_cannot_be_worked_out() {
    let mut accepted = 0;
    for (name, arguments) in calls() {
        let answer = |query: &str| {
            let ws = Workspace::new();
            // A done state the project doesn't have: its configuration is refused.
            std::fs::write(ws.tmp.path().join(".tasks/GA/config.yml"), "issue:\n  done_states: [Nowhere]\n").unwrap();
            ws.call(name, &arguments, query)
        };
        let misspelled = answer("project:GA -asignee=bob");
        assert_eq!(misspelled, answer("project:GA -assignee:carol"), "{name} {arguments}");
        accepted += usize::from(misspelled.is_ok());
        // Finding a filter without a value needs only the query (DEV-2404).
        let refused = answer("project:GA -asignee=bob -tag:").expect_err(name);
        assert!(refused.contains(&format!("{EMPTY_HINT} {REFUSED}")), "{name} {arguments}: {refused}");
    }
    assert!(accepted > 0);
}
