//! DEV-2047: a rule's `set` with a null value, through the CLI: event and
//! manual rules clear the field, and `config validate` and `verify` name a
//! rule that empties a field every ticket has.

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};
use serde_json::Value;
use std::path::Path;

fn workspace(rules: &str) -> TestFixtures {
    let tf = TestFixtures::new();
    std::fs::write(tf.tasks_root.join("config.yml"), "default_project: AB\n").unwrap();
    std::fs::write(tf.tasks_root.join("automation.yml"), format!("automation:\n  rules:\n{rules}")).unwrap();
    lotar_in(tf.get_temp_path()).stdout_ok(&["add", "one", "-p", "AB", "--assignee", "alice", "--due", "2030-01-02", "--tag", "seed"]);
    tf
}

fn show(dir: &Path) -> Value {
    let task = lotar_in(dir).json_ok(&["--format", "json", "show", "AB-1"]);
    task.get("task").cloned().unwrap_or(task)
}

fn assert_cleared(task: &Value) {
    assert!(task["assignee"].is_null() && task["due_date"].is_null(), "{task}");
    assert!(task["tags"].as_array().is_none_or(Vec::is_empty), "{task}");
    assert_eq!(task["priority"], "High", "{task}");
}

#[test]
fn event_and_manual_rules_clear_a_null_field() {
    let set = "{ set: { assignee: null, due_date: ~, tags: , priority: High } }";
    let tf = workspace(&format!("    - name: Reset\n      when: {{ status: Done }}\n      on: {{ updated: {set} }}\n"));
    lotar_in(tf.get_temp_path()).stdout_ok(&["status", "AB-1", "Done"]);
    assert_cleared(&show(tf.get_temp_path()));

    let tf = workspace(&format!("    - name: Reset\n      on: {{ manual: {set} }}\n"));
    lotar_in(tf.get_temp_path()).stdout_ok(&["automation", "run", "Reset"]);
    assert_cleared(&show(tf.get_temp_path()));
}

#[test]
fn validate_and_verify_name_a_rule_that_empties_a_required_field() {
    let tf = workspace("    - name: Reset\n      on: { manual: { set: { priority: null, title: ~, assignee: null } } }\n");
    for command in [&["config", "validate"][..], &["verify"][..]] {
        let out = lotar_in(tf.get_temp_path()).output_of(command);
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        for key in ["priority", "title"] {
            assert!(text.contains(&format!("Rule 'Reset' (manual): set.{key} is empty")), "{command:?}: {text}");
        }
        assert!(!text.contains("set.assignee"), "{command:?}: {text}");
    }
}
