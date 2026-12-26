//! DEV-1887: an automation rule may name a custom field in any letter case,
//! as searches do. An exact lookup found no value, so `exists: false` acted
//! on tickets that have the field.
use lotar::services::automation_service::{AutomationEvent, AutomationService};
use serde_json::Value;
use std::path::Path;

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};

fn workspace(rules: &str) -> TestFixtures {
    let tf = TestFixtures::new();
    std::fs::write(tf.tasks_root.join("config.yml"), "default_project: AB\ncustom_fields: [rollback]\n").unwrap();
    std::fs::write(tf.tasks_root.join("automation.yml"), format!("automation:\n  rules:\n{rules}")).unwrap();
    tf
}

/// A rule that tags the ticket with `tag` when `when` matches an update.
fn tagging(tag: &str, when: &str) -> String {
    format!("    - name: {tag}\n      when: {when}\n      on: {{ updated: {{ add: {{ tags: [{tag}] }} }} }}\n")
}

fn add(dir: &Path, args: &[&str]) {
    lotar_in(dir).stdout_ok(&[&["add", "three", "-p", "AB"], args].concat());
}

fn show(dir: &Path) -> Value {
    let task: Value = serde_json::from_str(&lotar_in(dir).stdout_ok(&["--format", "json", "show", "AB-1"])).unwrap();
    task.get("task").cloned().unwrap_or(task)
}

fn tags(dir: &Path) -> Vec<String> {
    let mut tags: Vec<String> = show(dir)["tags"].as_array().into_iter().flatten().map(|tag| tag.as_str().unwrap().to_string()).collect();
    tags.sort();
    tags
}

#[test]
fn a_condition_on_the_ticket_as_it_is_finds_the_field_in_any_case() {
    let rules = [
        tagging("missing", "{ all: [{ current: { custom_fields: { Rollback: { exists: false } } } }, { status: Done }] }"),
        tagging("missing-top", "{ status: Done, current: { ROLLBACK: { exists: false } } }"),
        tagging("not-x", "{ status: Done, not: { current: { Rollback: x } } }"),
        tagging("nested", "{ status: Done, current: { custom_fields: { Rollback: x } } }"),
        tagging("top", "{ status: Done, current: { Rollback: x } }"),
    ];
    let tf = workspace(&rules.concat());
    let dir = tf.get_temp_path();
    add(dir, &["--field", "rollback=x"]);
    lotar_in(dir).stdout_ok(&["status", "AB-1", "Done"]);
    assert_eq!(tags(dir), ["nested", "top"]);
}

#[test]
fn a_ticket_without_the_field_still_matches_exists_false() {
    let tf = workspace(&tagging("missing", "{ status: Done, current: { Rollback: { exists: false } } }"));
    let dir = tf.get_temp_path();
    add(dir, &[]);
    lotar_in(dir).stdout_ok(&["status", "AB-1", "Done"]);
    assert_eq!(tags(dir), ["missing"]);
}

#[test]
fn a_condition_on_a_changed_value_finds_the_field_in_any_case() {
    let rules = [tagging("nested", "{ custom_fields: { Rollback: y } }"), tagging("top", "{ ROLLBACK: y }")];
    let tf = workspace(&rules.concat());
    let dir = tf.get_temp_path();
    add(dir, &["--field", "rollback=x"]);
    lotar_in(dir).stdout_ok(&["priority", "AB-1", "High"]);
    assert!(tags(dir).is_empty(), "the field did not change");
    lotar_in(dir).stdout_ok(&["task", "edit", "AB-1", "--field", "rollback=y"]);
    assert_eq!(tags(dir), ["nested", "top"]);

    // The preview asks which change would fire the rule.
    let preview = AutomationService::simulate(&tf.tasks_root, "AB-1", AutomationEvent::Updated).unwrap();
    assert!(preview.matched, "{:?}", preview.warnings);
}

#[test]
fn a_template_gives_the_value_in_any_case() {
    let tf = workspace(
        "    - name: copy\n      when: { priority: High }\n      on: { updated: { set: { title: \"${{ticket.field:Rollback}} ${{previous.field:ROLLBACK}} ${{ticket.field:rollback}}\" } } }\n",
    );
    let dir = tf.get_temp_path();
    add(dir, &["--field", "rollback=x"]);
    lotar_in(dir).stdout_ok(&["priority", "AB-1", "High"]);
    assert_eq!(show(dir)["title"], "x x x");
}

/// `set` added a second spelling, which the save then refused.
#[test]
fn set_replaces_the_value_in_any_case() {
    let tf = workspace("    - name: fill\n      when: { priority: High }\n      on: { updated: { set: { custom_fields: { Rollback: new } } } }\n");
    let dir = tf.get_temp_path();
    add(dir, &["--field", "rollback=x"]);
    lotar_in(dir).stdout_ok(&["priority", "AB-1", "High"]);
    assert_eq!(show(dir)["custom_fields"], serde_json::json!({ "rollback": "new" }));
}
