//! DEV-2335: a rule's `queue` moves the ticket's waiting job to the front
//! once the event's jobs are queued.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::queue_lotar;
use lotar::services::agent_queue_service::{AgentQueueEntry, AgentQueueService};
use std::path::{Path, PathBuf};

const START: &str = "    - name: Start
      on:
        EVENT:
          set: { assignee: '@fix' }
          agent: { model: '${{ticket.field:model}}' }
";
const PICK: &str = "    - name: Pick
      on:
        EVENT:
          set:
            custom_fields: { model: opus }
";
const FIRST: &str = "    - name: Owner first
      when:
        comment: { author: owner }
      on:
        commented:
          queue: machine
";

fn lotar(root: &Path, args: &[&str]) -> String {
    lotar_as(root, "someone", args)
}

fn lotar_as(root: &Path, user: &str, args: &[&str]) -> String {
    let mut cmd = queue_lotar(root, root.join("queue"));
    for name in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT"] {
        cmd.env_remove(name);
    }
    let out = cmd.env("LOTAR_DEFAULT_REPORTER", user).env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1").env("LOTAR_TRUST_ALL", "1").args(args).output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{args:?}: {said}");
    said
}

fn comment(root: &Path, id: &str, author: &str) -> String {
    lotar_as(root, author, &["comment", id, "go on"])
}

/// A workspace with the rules `rules` and the tickets TEST-1 and TEST-2, of
/// which TEST-2 has a job of high priority waiting; its agents run nothing.
fn workspace(rules: &str) -> (TestFixtures, PathBuf) {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        "default:\n  project: TEST\ncustom_fields: [model]\nagents:\n  fix:\n    runner: command\n    command: 'true'\n  review:\n    runner: command\n    command: 'true'\n",
    )
    .unwrap();
    lotar(&root, &["add", "asked", "--priority", "Low"]);
    lotar(&root, &["add", "waiting", "--priority", "High", "--assignee", "@fix"]);
    std::fs::write(fixtures.tasks_root.join("automation.yml"), format!("automation:\n  rules:\n{rules}")).unwrap();
    (fixtures, root)
}

fn queued(root: &Path) -> Vec<AgentQueueEntry> {
    // SAFETY: nextest runs each test in a process of its own.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", root.join("queue")) };
    AgentQueueService::list_pending(&root.join(".tasks")).unwrap()
}

/// Each queued ticket and whether it goes first on the machine.
fn order(root: &Path) -> Vec<(String, bool)> {
    queued(root).into_iter().map(|entry| (entry.ticket_id, entry.machine)).collect()
}

fn places(expected: &[(&str, bool)]) -> Vec<(String, bool)> {
    expected.iter().map(|(id, machine)| ((*id).to_string(), *machine)).collect()
}

#[test]
fn the_job_a_comment_starts_goes_first_with_its_final_settings() {
    // Wherever the rule stands: the move waits for the job.
    for rules in [format!("{START}{PICK}{FIRST}"), format!("{FIRST}{START}{PICK}")] {
        let (_fixtures, root) = workspace(&rules.replace("EVENT", "commented"));
        comment(&root, "TEST-1", "owner");
        assert_eq!(order(&root), places(&[("TEST-1", true), ("TEST-2", false)]), "{rules}");
        assert_eq!(queued(&root)[0].model.as_deref(), Some("opus"));
    }
}

#[test]
fn a_comment_the_rule_does_not_match_leaves_the_order_alone() {
    let (_fixtures, root) = workspace(&format!("{START}{FIRST}").replace("EVENT", "commented"));
    comment(&root, "TEST-1", "someone");
    assert_eq!(order(&root), places(&[("TEST-2", false), ("TEST-1", false)]));
}

#[test]
fn a_job_queued_before_the_comment_goes_first() {
    let (_fixtures, root) = workspace(FIRST);
    lotar(&root, &["assignee", "TEST-1", "@fix"]);
    assert_eq!(order(&root), places(&[("TEST-2", false), ("TEST-1", false)]));
    comment(&root, "TEST-1", "owner");
    assert_eq!(order(&root), places(&[("TEST-1", true), ("TEST-2", false)]));
}

#[test]
fn first_moves_it_in_its_own_folder_only() {
    let (_fixtures, root) = workspace(&format!("{START}{}", FIRST.replace("queue: machine", "queue: first")).replace("EVENT", "commented"));
    comment(&root, "TEST-1", "owner");
    assert_eq!(order(&root), places(&[("TEST-1", false), ("TEST-2", false)]));
    assert!(queued(&root)[0].pinned);
}

#[test]
fn without_a_waiting_job_nothing_moves_now_or_later() {
    let (_fixtures, root) = workspace(FIRST);
    let said = comment(&root, "TEST-1", "owner");
    assert!(!said.contains("Owner first"), "{said}");
    lotar(&root, &["assignee", "TEST-1", "@fix"]);
    assert_eq!(order(&root), places(&[("TEST-2", false), ("TEST-1", false)]));

    // A later rule took the ticket from the agent: no job, and none to move.
    let clear = "    - name: Clear\n      on:\n        commented:\n          set: { assignee: '' }\n";
    let (_fixtures, root) = workspace(&format!("{START}{FIRST}{clear}").replace("EVENT", "commented"));
    let said = comment(&root, "TEST-1", "owner");
    assert!(!said.contains("Owner first"), "{said}");
    assert_eq!(order(&root), places(&[("TEST-2", false)]));
}

#[test]
fn a_job_ends_and_a_manual_runs_next_job_goes_first() {
    for event in ["job_completed", "manual"] {
        let first = format!("    - name: First\n      when: {{ title: asked }}\n      on:\n        {event}:\n          queue: machine\n");
        let start = START.replace("@fix", "@review").replace("      on:", "      when: { title: asked }\n      on:");
        let (_fixtures, root) = workspace(&format!("{first}{start}").replace("EVENT", event));
        if event == "manual" {
            lotar(&root, &["automation", "run"]);
        } else {
            lotar(&root, &["agent", "run", "TEST-1", "go", "--agent", "fix", "--wait"]);
        }
        assert_eq!(order(&root), places(&[("TEST-1", true), ("TEST-2", false)]), "{event}");
    }
}

#[test]
fn simulate_shows_the_move() {
    let (_fixtures, root) = workspace(&FIRST.replace("      when:\n        comment: { author: owner }\n", ""));
    let shown = lotar(&root, &["automation", "simulate", "--ticket", "TEST-1", "--event", "commented"]);
    assert!(shown.contains("first in the queue"), "{shown}");
}
