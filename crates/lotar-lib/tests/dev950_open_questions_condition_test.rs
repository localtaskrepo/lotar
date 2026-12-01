//! DEV-950: `current: { questions: { open: 0 } }` fires a `commented` rule
//! on the answer to the last open question, not on the earlier ones.
use serde_json::Value;
use std::path::Path;

use crate::common;
use common::TestFixtures;

fn lotar(dir: &Path, args: &[&str]) -> std::process::Output {
    common::lotar_cmd().unwrap().current_dir(dir).env("LOTAR_DEFAULT_REPORTER", "mallox").env("LOTAR_IGNORE_HOME_CONFIG", "1").args(args).output().unwrap()
}

fn run(dir: &Path, args: &[&str]) -> String {
    let out = lotar(dir, args);
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn workspace(rules: &str) -> TestFixtures {
    let tf = TestFixtures::new();
    std::fs::write(tf.tasks_root.join("config.yml"), "default:\n  project: QA\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
    std::fs::write(tf.tasks_root.join("automation.yml"), rules).unwrap();
    tf
}

const ALL_ANSWERED: &str = r#"automation:
  rules:
    - name: All answered
      when:
        all:
          - comment: { answer: { exists: true } }
          - current: { questions: { open: 0 } }
      on:
        commented:
          comment: "All answered (${{ticket.open_questions}} open)"
"#;

fn ask(dir: &Path, id: &str, question: &str) {
    run(dir, &["comment", id, "--question", question, "--option", "a: A", "--option", "b: B"]);
}

fn fired(dir: &Path, id: &str) -> usize {
    let task: Value = serde_json::from_str(&run(dir, &["--format", "json", "show", id])).unwrap();
    let task = task.get("task").unwrap_or(&task);
    task["comments"].as_array().unwrap().iter().filter(|comment| comment["text"].as_str().is_some_and(|text| text.starts_with("All answered"))).count()
}

#[test]
fn the_rule_fires_on_the_answer_to_the_last_open_question_only() {
    let tf = workspace(ALL_ANSWERED);
    let dir = tf.get_temp_path();
    let created: Value = serde_json::from_str(&run(dir, &["--format", "json", "add", "Several decisions"])).unwrap();
    let id = created["task"]["id"].as_str().unwrap().to_string();
    ask(dir, &id, "First?");
    ask(dir, &id, "Second?");
    ask(dir, &id, "Third?");
    // Comment 3 is the third question: withdrawn, it counts for nothing.
    run(dir, &["comment", &id, "--delete", "3"]);

    let simulated = run(dir, &["automation", "simulate", "--ticket", &id, "--event", "commented"]);
    assert!(!simulated.contains("All answered"), "two questions are open: {simulated}");

    run(dir, &["comment", &id, "--answer", "a"]);
    assert_eq!(fired(dir, &id), 0, "one question is still open");

    run(dir, &["comment", &id, "--answer", "b"]);
    assert_eq!(fired(dir, &id), 1, "the last open question is answered");
    assert!(!run(dir, &["list", "--has", "question"]).contains(&id));
}

#[test]
fn open_takes_bounds_and_config_validate_refuses_unknown_keys() {
    let tf = workspace(
        "automation:\n  rules:\n    - name: Still open\n      when:\n        current: { questions: { open: { gt: 0 } } }\n      on:\n        commented:\n          comment: \"${{ticket.open_questions}} open\"\n",
    );
    let dir = tf.get_temp_path();
    let out = lotar(dir, &["config", "validate"]);
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let created: Value = serde_json::from_str(&run(dir, &["--format", "json", "add", "One decision"])).unwrap();
    let id = created["task"]["id"].as_str().unwrap().to_string();
    ask(dir, &id, "Which?");
    let task: Value = serde_json::from_str(&run(dir, &["--format", "json", "show", &id])).unwrap();
    let task = task.get("task").unwrap_or(&task);
    assert!(task["comments"].as_array().unwrap().iter().any(|comment| comment["text"] == "1 open"), "{task}");
    let simulated = run(dir, &["automation", "simulate", "--ticket", &id, "--event", "commented"]);
    assert!(simulated.contains("Still open"), "{simulated}");

    std::fs::write(
        tf.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Typo\n      when:\n        current: { questions: { opne: 0 } }\n      on:\n        commented:\n          comment: x\n",
    )
    .unwrap();
    let out = lotar(dir, &["config", "validate"]);
    let shown = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!out.status.success(), "{shown}");
    assert!(shown.contains("could not read the rules"), "{shown}");
}
