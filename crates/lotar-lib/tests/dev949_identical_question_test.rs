//! DEV-949: a question identical to one still open on the ticket (same text,
//! same option keys) writes nothing and reports the open one, on the CLI,
//! in a rule's `comment:` and through MCP and REST.
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::routes;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;

use crate::common;
use common::TestFixtures;
use common::env_mutex::EnvVarGuard;

fn run(dir: &Path, args: &[&str]) -> String {
    let out =
        common::lotar_cmd().unwrap().current_dir(dir).env("LOTAR_DEFAULT_REPORTER", "claude").env("LOTAR_IGNORE_HOME_CONFIG", "1").args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn comments(dir: &Path, id: &str) -> Vec<Value> {
    let shown: Value = serde_json::from_str(&run(dir, &["--format", "json", "show", id])).unwrap();
    let task = shown.get("task").unwrap_or(&shown);
    task["comments"].as_array().cloned().unwrap_or_default()
}

fn ask<'a>(id: &'a str, text: &'a str, options: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["--format", "json", "comment", id, "--question", text];
    for option in options {
        args.extend(["--option", *option]);
    }
    args
}

#[test]
fn cli_skips_only_an_identical_open_question() {
    let tf = TestFixtures::new();
    let dir = tf.get_temp_path();
    let created: Value = serde_json::from_str(&run(dir, &["--format", "json", "add", "Ask twice"])).unwrap();
    let id = created["task"]["id"].as_str().unwrap().to_string();

    let first: Value = serde_json::from_str(&run(dir, &ask(&id, "Retry or WontDo?", &["fix: Retry", "wontdo: WontDo"]))).unwrap();
    let date = first["added_comment"]["date"].as_str().unwrap().to_string();

    let again: Value = serde_json::from_str(&run(dir, &ask(&id, "Retry or WontDo?", &["wontdo: Close it", "fix: Retry with @fix"]))).unwrap();
    assert_eq!(again["status"], "skipped", "{again}");
    assert_eq!(again["open_question"], date.as_str());
    assert!(again.get("added_comment").is_none(), "{again}");
    let text = run(dir, &["comment", &id, "--question", "Retry or WontDo?", "--option", "fix: Retry", "--option", "wontdo: WontDo"]);
    assert!(text.contains(&format!("has this question open since {date}")), "{text}");
    assert_eq!(comments(dir, &id).len(), 1, "nothing was written");

    run(dir, &ask(&id, "Retry or close?", &["fix: Retry", "wontdo: WontDo"]));
    run(dir, &ask(&id, "Retry or WontDo?", &["fix: Retry", "wontdo: WontDo", "wait: Wait"]));
    assert_eq!(comments(dir, &id).len(), 3, "different text or keys are posted, open side by side");

    run(dir, &["comment", &id, "--answer", "fix", "--to", &date]);
    let reopened: Value = serde_json::from_str(&run(dir, &ask(&id, "Retry or WontDo?", &["fix: Retry", "wontdo: WontDo"]))).unwrap();
    assert_eq!(comments(dir, &id).len(), 5, "an answered question may be asked again");
    let reopened_date = reopened["added_comment"]["date"].as_str().unwrap();
    run(dir, &["comment", &id, "--delete", reopened_date]);
    let after_withdrawal: Value = serde_json::from_str(&run(dir, &ask(&id, "Retry or WontDo?", &["fix: Retry", "wontdo: WontDo"]))).unwrap();
    assert!(after_withdrawal["added_comment"].is_object(), "{after_withdrawal}");
}

#[test]
fn a_rule_asks_its_question_once_while_it_is_open() {
    let tf = TestFixtures::new();
    std::fs::write(tf.tasks_root.join("config.yml"), "default:\n  project: QA\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
    std::fs::write(
        tf.tasks_root.join("automation.yml"),
        r#"automation:
  rules:
    - name: Ask what next
      on:
        manual:
          comment:
            text: "What should happen with ${{ticket.id}}?"
            question:
              options:
                - { key: close, label: Close it, set: { status: Done } }
                - { key: keep, label: Keep it }
"#,
    )
    .unwrap();
    let dir = tf.get_temp_path();
    let created: Value = serde_json::from_str(&run(dir, &["--format", "json", "add", "Rule asks"])).unwrap();
    let id = created["task"]["id"].as_str().unwrap().to_string();
    let select = format!("id:{id}");
    run(dir, &["automation", "run", "Ask what next", "--select", &select]);
    let original = comments(dir, &id);
    let date = original[0]["date"].as_str().unwrap();
    let repeated = run(dir, &["automation", "run", "Ask what next", "--select", &select]);
    assert!(repeated.contains(&format!("Not posted: {id} has this question open since {date}")), "{repeated}");
    assert_eq!(comments(dir, &id), original, "the second run found the question open");

    run(dir, &["comment", &id, "--answer", "keep"]);
    run(dir, &["automation", "run", "Ask what next", "--select", &select]);
    assert_eq!(comments(dir, &id).len(), 3, "answered, so the rule asks again");
}

struct ServerFixture {
    _temp: tempfile::TempDir,
    _env: Vec<EnvVarGuard>,
}

impl ServerFixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".tasks");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("config.yml"),
            "default.project: QA\ndefault.reporter: mallox\nissue.states: [Todo, InProgress, Done]\nissue.priorities: [Low, Medium, High]\nissue.types: [Feature, Bug, Chore]\nauto.populate_members: false\nauto.identity: false\nauto.identity_git: false\n",
        )
        .unwrap();
        lotar::utils::identity::invalidate_identity_cache(None);
        let env = vec![
            EnvVarGuard::set("LOTAR_TASKS_DIR", root.to_str().unwrap()),
            EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
            EnvVarGuard::set("LOTAR_TEST_FAST_IO", "1"),
            EnvVarGuard::clear("LOTAR_PROJECT"),
            EnvVarGuard::clear("LOTAR_DEFAULT_REPORTER"),
        ];
        Self { _temp: temp, _env: env }
    }
}

fn question_body(id: &str) -> Value {
    json!({"id": id, "text": "Rework or close?", "question": {"options": [{"key": "rework", "label": "Rework it"}, {"key": "close", "label": "Close it"}]}})
}

fn mcp_call(id: u64, name: &str, arguments: &Value) -> Value {
    let line = serde_json::to_string(&json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}})).unwrap();
    let response: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap();
    let text = response["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{response}"));
    serde_json::from_str(text).unwrap()
}

#[test]
fn mcp_and_rest_skip_an_identical_open_question() {
    let _fixture = ServerFixture::new();
    let created = mcp_call(1, "task_create", &json!({"project": "QA", "title": "MCP twice"}));
    let id = created["task"]["id"].as_str().unwrap().to_string();

    let asked = mcp_call(2, "task_comment_add", &question_body(&id));
    assert_eq!(asked["status"], "ok", "{asked}");
    let date = asked["task"]["comments"][0]["date"].clone();
    let again = mcp_call(3, "task_comment_add", &question_body(&id));
    assert_eq!(again["status"], "skipped", "{again}");
    assert_eq!(again["open_question"], date);
    assert_eq!(again["task"]["comments"].as_array().unwrap().len(), 1);

    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let response = api.handle_request(&HttpRequest {
        method: "POST".into(),
        path: "/api/tasks/comment".into(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: serde_json::to_vec(&question_body(&id)).unwrap(),
    });
    let body: Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(response.status, 200, "{body}");
    assert_eq!(body["skipped"], true, "{body}");
    assert_eq!(body["open_question"], date);
    assert_eq!(body["data"]["comments"].as_array().unwrap().len(), 1);
}
