//! DEV-296: fields a status requires are `updating` rules that refuse the
//! change (DEV-955), not a config key of their own. A Change ticket can't
//! go to Done while `rollback` or `validation` is empty; other types, other
//! edits, and an update that fills the fields as it closes go through.
use lotar::api_types::TaskUpdate;
use lotar::services::task_service::TaskService;
use lotar::types::{CustomFields, custom_value_string};
use serde_json::Value;
use std::path::Path;

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};

const RULES: &str = r#"automation:
  rules:
    - name: Change needs rollback
      when:
        all:
          - status: Done
          - current: { type: Change, custom_fields: { rollback: { exists: false } } }
      on:
        updating:
          refuse: "Fill rollback before closing ${{ticket.id}}"
    - name: Change needs validation
      when:
        all:
          - status: Done
          - current: { type: Change, custom_fields: { validation: { exists: false } } }
      on:
        updating:
          refuse: "Fill validation before closing ${{ticket.id}}"
    - name: Close on request
      when:
        comment: { answer: close }
      on:
        commented:
          set: { status: Done }
    - name: Record and close
      when:
        comment: { answer: record }
      on:
        commented:
          set:
            status: Done
            custom_fields: { rollback: "git revert", validation: "ping ok" }
"#;

fn workspace() -> TestFixtures {
    let tf = TestFixtures::new();
    std::fs::write(
        tf.tasks_root.join("config.yml"),
        "default:\n  project: QA\nissue:\n  states: [Todo, InProgress, Done]\n  types: [Feature, Change]\n  custom_fields: [rollback, validation]\n",
    )
    .unwrap();
    std::fs::write(tf.tasks_root.join("automation.yml"), RULES).unwrap();
    tf
}

fn lotar(dir: &Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(dir);
    cmd.env("LOTAR_DEFAULT_REPORTER", "mallox");
    cmd
}

fn add(dir: &Path, title: &str, task_type: &str) -> String {
    let created: Value = serde_json::from_str(&lotar(dir).stdout_ok(&["--format", "json", "add", title, "--type", task_type])).unwrap();
    created["task"]["id"].as_str().unwrap().to_string()
}

fn show(dir: &Path, id: &str) -> Value {
    let task: Value = serde_json::from_str(&lotar(dir).stdout_ok(&["--format", "json", "show", id])).unwrap();
    task.get("task").cloned().unwrap_or(task)
}

fn status(dir: &Path, id: &str) -> String {
    show(dir, id)["status"].as_str().unwrap().to_string()
}

/// `lotar status <id> Done` fails with `reason` and leaves the status.
fn refused(dir: &Path, id: &str, reason: &str) {
    let before = status(dir, id);
    let out = lotar(dir).output_of(&["status", id, "Done"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "Done should be refused: {}", String::from_utf8_lossy(&out.stdout));
    assert!(stderr.contains(reason), "{stderr}");
    assert_eq!(status(dir, id), before);
}

#[test]
fn a_change_closes_only_with_rollback_and_validation() {
    let tf = workspace();
    let dir = tf.get_temp_path();
    let id = add(dir, "Move DNS", "Change");
    refused(dir, &id, &format!("Fill rollback before closing {id} (automation rule 'Change needs rollback')"));

    // Other edits of the ticket go through.
    lotar(dir).stdout_ok(&["task", "edit", &id, "--title", "Move DNS to the new router"]);
    lotar(dir).stdout_ok(&["status", &id, "InProgress"]);

    lotar(dir).stdout_ok(&["task", "edit", &id, "--field", "rollback=git revert"]);
    refused(dir, &id, &format!("Fill validation before closing {id} (automation rule 'Change needs validation')"));
    // An empty value is no value.
    lotar(dir).stdout_ok(&["task", "edit", &id, "--field", "validation="]);
    refused(dir, &id, "Fill validation before closing");

    lotar(dir).stdout_ok(&["task", "edit", &id, "--field", "validation=ping ok"]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

#[test]
fn other_types_close_without_the_fields() {
    let tf = workspace();
    let dir = tf.get_temp_path();
    let id = add(dir, "Dark mode", "Feature");
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

#[test]
fn a_rule_is_refused_too_and_one_that_fills_the_fields_closes() {
    let tf = workspace();
    let dir = tf.get_temp_path();
    let id = add(dir, "Move DNS", "Change");
    lotar(dir).stdout_ok(&["comment", &id, "--question", "Close it?", "--option", "close: Close", "--option", "record: Record and close"]);
    let _ = lotar(dir).output_of(&["comment", &id, "--answer", "close"]);
    assert_eq!(status(dir, &id), "Todo");
    let task = show(dir, &id);
    let notes: Vec<&str> = task["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|comment| comment["author"] == "automation")
        .filter_map(|comment| comment["text"].as_str())
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].starts_with("Automation couldn't set status to Done"), "{notes:?}");
    assert!(notes[0].ends_with(&format!(": Fill rollback before closing {id} (automation rule 'Change needs rollback')")), "{notes:?}");

    // The rules see the ticket after the change: filling the fields in the
    // same update as Done closes it.
    lotar(dir).stdout_ok(&["comment", &id, "--question", "Close it now?", "--option", "close: Close", "--option", "record: Record and close"]);
    lotar(dir).stdout_ok(&["comment", &id, "--answer", "record"]);
    let task = show(dir, &id);
    assert_eq!(task["status"], "Done");
    assert_eq!(task["custom_fields"]["rollback"], "git revert");
    assert_eq!(task["custom_fields"]["validation"], "ping ok");
}

/// The CLI has no command that sets status and fields at once (`task edit`
/// takes no `--status`); REST, MCP and the web UI send one `TaskUpdate`
/// through `TaskService::update`, which the rules check as a whole.
#[test]
fn one_update_of_status_and_fields_is_checked_as_a_whole() {
    let tf = workspace();
    let dir = tf.get_temp_path();
    let id = add(dir, "Move DNS", "Change");
    let mut storage = tf.create_storage();
    let done_with = |fields: &[(&str, &str)]| TaskUpdate {
        status: Some("Done".to_string()),
        custom_fields: Some(fields.iter().map(|(key, value)| (key.to_string(), custom_value_string(*value))).collect::<CustomFields>()),
        ..TaskUpdate::default()
    };

    let err = TaskService::update(&mut storage, &id, done_with(&[("rollback", "git revert")])).expect_err("validation is missing");
    assert!(err.to_string().contains(&format!("Fill validation before closing {id} (automation rule 'Change needs validation')")), "{err}");
    let task = show(dir, &id);
    assert_eq!(task["status"], "Todo");
    assert!(task["custom_fields"].get("rollback").is_none(), "a refused update saves nothing: {task}");

    let task = TaskService::update(&mut storage, &id, done_with(&[("rollback", "git revert"), ("validation", "ping ok")])).expect("both fields filled");
    assert_eq!(task.status.as_str(), "Done");
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-1463: a ticket created Done is checked like one changed to Done.
#[test]
fn a_change_created_done_needs_the_fields_too() {
    let tf = workspace();
    let dir = tf.get_temp_path();
    let out = lotar(dir).output_of(&["add", "Move DNS", "--type", "Change", "--status", "Done", "--field", "rollback=git revert"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "the create should be refused: {}", String::from_utf8_lossy(&out.stdout));
    assert!(stderr.contains("Fill validation before closing QA-1 (automation rule 'Change needs validation')"), "{stderr}");
    assert!(!tf.tasks_root.join("QA").join("1.yml").exists(), "a refused create writes nothing");

    let created: Value = serde_json::from_str(&lotar(dir).stdout_ok(&[
        "--format",
        "json",
        "add",
        "Move DNS",
        "--type",
        "Change",
        "--status",
        "Done",
        "--field",
        "rollback=git revert",
        "--field",
        "validation=ping ok",
    ]))
    .unwrap();
    assert_eq!(created["task"]["id"], "QA-1");
    assert_eq!(status(dir, "QA-1"), "Done");
}
