//! DEV-1168: an edit that doesn't set the assignee keeps it as stored. A job's
//! agent editing its own ticket (tags, type) under a config that doesn't list
//! the ticket's agent profile used to save '@triage' as 'triage', so the job's
//! end rules saw the ticket as reassigned and skipped it.

use crate::common;
use common::lotar_cmd;

#[test]
fn an_edit_without_assignee_keeps_the_agent_profile_spelling() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    let project_dir = tasks_dir.join("TEST");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::write(
        tasks_dir.join("config.yml"),
        "default.project: TEST\nissue.states: [Todo, InProgress, Done]\nissue.types: [Feature, Decision]\nissue.priorities: [Low, Medium, High]\n",
    )
    .unwrap();
    std::fs::write(project_dir.join("config.yml"), "project_name: TEST\n").unwrap();
    let ticket = project_dir.join("1.yml");
    std::fs::write(
        &ticket,
        "title: Seed\nstatus: InProgress\npriority: Low\ntype: Feature\nreporter: alice\nassignee: '@triage'\ncreated: 2026-01-01T00:00:00Z\n",
    )
    .unwrap();

    let output = lotar_cmd()
        .expect("binary 'lotar' not found")
        .env("LOTAR_TEST_SILENT", "1")
        .args(["task", "edit", "TEST-1", "-t", "Decision", "-P", "Medium", "--tag", "triaged"])
        .current_dir(tmp.path())
        .output()
        .expect("failed to run lotar");
    assert!(output.status.success(), "edit failed: {}", String::from_utf8_lossy(&output.stderr));

    let saved: serde_yaml_ng::Value = serde_yaml_ng::from_str(&std::fs::read_to_string(&ticket).unwrap()).unwrap();
    assert_eq!(saved["type"].as_str(), Some("Decision"), "the edit was saved");
    assert_eq!(saved["assignee"].as_str(), Some("@triage"), "the untouched assignee keeps its @");
}
