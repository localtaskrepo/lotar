//! DEV-1995: `lotar task edit` says when it changed nothing, and `--select`
//! names the unchanged tickets apart from the updated ones.

use crate::common::TestFixtures;
use crate::common::cli::{Run, queue_lotar};
use serde_json::json;

struct Workspace {
    fixtures: TestFixtures,
}

impl Workspace {
    /// CD-1 is a Feature, CD-2 a Bug; both are Todo with Medium priority.
    fn new() -> Self {
        let fixtures = TestFixtures::new();
        std::fs::write(
            fixtures.tasks_root.join("config.yml"),
            "default:\n  project: CD\nissue:\n  states: [Todo, InProgress, Done]\n  types: [Feature, Bug]\n  priorities: [Low, Medium, High]\n",
        )
        .unwrap();
        let ws = Self { fixtures };
        ws.lotar().succeeds(&["add", "One", "--type", "Feature", "--priority", "Medium"]);
        ws.lotar().succeeds(&["add", "Two", "--type", "Bug", "--priority", "Medium"]);
        ws
    }

    fn queue(&self) -> std::path::PathBuf {
        self.fixtures.get_temp_path().join("queue")
    }

    fn lotar(&self) -> std::process::Command {
        let mut cmd = queue_lotar(self.fixtures.get_temp_path(), self.queue());
        cmd.env_remove("LOTAR_AGENT_JOB_ID").env_remove("LOTAR_TICKET_ID");
        cmd
    }

    fn json(&self, args: &[&str]) -> serde_json::Value {
        self.lotar().json_ok(&[&["--format", "json"], args].concat())
    }
}

#[test]
fn an_edit_that_changes_nothing_says_so() {
    let ws = Workspace::new();
    for edit in [&["task", "edit", "CD-1", "--priority", "Medium"][..], &["task", "edit", "CD-1"], &["task", "edit", "CD-1", "--untag", "absent"]] {
        let text = ws.lotar().text_ok(edit);
        assert!(text.contains("Nothing changed in 'CD-1'") && !text.contains("updated"), "{edit:?}: {text}");
        let json = ws.json(edit);
        assert_eq!(json["status"], "success", "{json}");
        assert_eq!(json["changed"], false, "{json}");
        assert_eq!(json["message"], "Nothing changed in 'CD-1'", "{json}");
        assert_eq!(json["task_id"], "CD-1", "{json}");
        assert_eq!(json["task"]["title"], "One", "{json}");
    }

    let text = ws.lotar().text_ok(&["task", "edit", "CD-1", "--priority", "High"]);
    assert!(text.contains("Task 'CD-1' updated successfully"), "{text}");
    let json = ws.json(&["task", "edit", "CD-1", "--priority", "Low"]);
    assert_eq!(json["changed"], true, "{json}");
    assert_eq!(json["message"], "Task 'CD-1' updated successfully", "{json}");
}

#[test]
fn select_names_the_unchanged_tickets_apart() {
    let ws = Workspace::new();
    let text = ws.lotar().text_ok(&["task", "edit", "--select", "project=CD", "--type", "Feature"]);
    assert!(text.contains("Updated 1 task(s): CD-2"), "{text}");
    assert!(text.contains("Nothing changed in 1 task(s): CD-1"), "{text}");

    let text = ws.lotar().text_ok(&["task", "edit", "--select", "project=CD", "--type", "Feature"]);
    assert!(text.contains("Nothing changed in 2 task(s): CD-2, CD-1") && !text.contains("Updated"), "{text}");
    let json = ws.json(&["task", "edit", "--select", "project=CD", "--type", "Feature"]);
    assert_eq!(json["status"], "ok", "{json}");
    assert_eq!(json["updated"], json!([]), "{json}");
    assert_eq!(json["unchanged"], json!(["CD-2", "CD-1"]), "{json}");
    assert_eq!(json["failed"], json!([]), "{json}");

    ws.lotar().succeeds(&["task", "edit", "CD-1", "--type", "Bug"]);
    let json = ws.json(&["task", "edit", "--select", "project=CD", "--type", "Feature"]);
    assert_eq!(json["updated"], json!(["CD-1"]), "{json}");
    assert_eq!(json["unchanged"], json!(["CD-2"]), "{json}");
}

/// An assignee a running job holds for its end is neither "nothing changed"
/// nor an update; other fields of the same edit are written at once.
#[cfg(unix)]
#[test]
fn an_edit_held_for_a_running_job_says_when_it_applies() {
    use lotar::services::agent_active_jobs::{self, ActiveJob};

    let ws = Workspace::new();
    let _queue_env = crate::common::env_mutex::EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", ws.queue().to_str().unwrap());
    // A job another (live) process runs for the ticket.
    agent_active_jobs::register(
        &ws.fixtures.tasks_root,
        &ActiveJob {
            job_id: "job-held".into(),
            ticket_id: "CD-1".into(),
            runner: "t3".into(),
            agent: Some("fix".into()),
            owner_pid: 1,
            owner_started: None,
            child_pid: 1,
            started_at: "2026-11-11T00:00:00Z".into(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: Default::default(),
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        },
    );
    let held = "ravi will be assigned when job job-held ends";

    let text = ws.lotar().text_ok(&["task", "edit", "CD-1", "--assignee", "ravi"]);
    assert!(text.contains(&format!("CD-1: {held}")), "{text}");
    assert!(!text.contains("Nothing changed") && !text.contains("updated"), "{text}");
    let json = ws.json(&["task", "edit", "CD-1", "--assignee", "ravi"]);
    assert_eq!(json["changed"], false, "{json}");
    assert_eq!(json["message"], held, "{json}");
    assert_eq!(json["deferred"], json!({"job_id": "job-held", "assignee": "ravi"}), "{json}");

    let text = ws.lotar().text_ok(&["task", "edit", "CD-1", "--assignee", "ravi", "--priority", "High"]);
    assert!(text.contains("Task 'CD-1' updated successfully") && text.contains(&format!("CD-1: {held}")), "{text}");
    let json = ws.json(&["task", "edit", "CD-1", "--assignee", "ravi", "--priority", "Low"]);
    assert_eq!(json["changed"], true, "{json}");
    assert_eq!(json["message"], format!("Task 'CD-1' updated successfully; {held}"), "{json}");
    assert_eq!(json["deferred"]["assignee"], "ravi", "{json}");

    let select = ["task", "edit", "--select", "project=CD", "--assignee", "ravi"];
    let text = ws.lotar().text_ok(&select);
    assert!(text.contains("Updated 1 task(s): CD-2") && text.contains(&format!("CD-1: {held}")) && !text.contains("Nothing changed"), "{text}");
    let json = ws.json(&select);
    assert_eq!(json["updated"], json!([]), "{json}");
    assert_eq!(json["unchanged"], json!(["CD-2"]), "{json}");
    assert_eq!(json["deferred"], json!([{"id": "CD-1", "message": held, "outcome": {"job_id": "job-held", "assignee": "ravi"}}]), "{json}");
}
