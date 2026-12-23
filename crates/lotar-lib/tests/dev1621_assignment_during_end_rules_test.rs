//! DEV-1621: an agent assigned by a command of a job's end rules gets its
//! job once the ending job is finished.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Only catches a hang: the queue worker is a process of its own.
const LIMIT: Duration = Duration::from_secs(120);

fn lotar(root: &Path) -> std::process::Command {
    let mut cmd = common::cli::queue_lotar(root, root.join("queue"));
    cmd.env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER");
    cmd
}

/// Agent `fix` runs `fix` (`GO` is a file in the root); `triage` notes whether the end rules were done.
fn workspace(fix: &str) -> (TestFixtures, PathBuf) {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let at = |name: &str| root.join(name).display().to_string();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: TEST\nagents:\n  fix:\n    runner: command\n    command: sh\n    args: ['-c', '{fix}']\n  triage:\n    runner: command\n    command: sh\n    args: ['-c', 'if [ -e \"{end}\" ]; then echo after; else echo during; fi >> \"{triaged}\"']\n",
            fix = fix.replace("GO", &at("GO")),
            end = at("RULES_DONE"),
            triaged = at("TRIAGED"),
        ),
    )
    .unwrap();
    std::fs::write(
        fixtures.tasks_root.join("automation.yml"),
        format!(
            "automation:\n  rules:\n    - name: To triage\n      on:\n        manual:\n          set:\n            assignee: '@triage'\n    - name: After a failure\n      on:\n        job_failed:\n          run:\n            command: sh\n            args: ['-c', '\"{lotar}\" automation run \"To triage\" && sleep 1 && touch \"{end}\"']\n",
            lotar = common::lotar_bin().display(),
            end = at("RULES_DONE"),
        ),
    )
    .unwrap();
    assert!(lotar(&root).args(["add", "work"]).status().unwrap().success());
    (fixtures, root)
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn running_jobs(root: &Path) -> usize {
    let out = lotar(root).args(["--format", "json", "agent", "list-running"]).output().unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    json["jobs"].as_array().unwrap().len()
}

fn queued(root: &Path) -> usize {
    let tasks = root.join(".tasks");
    // SAFETY: nextest runs each test in a process of its own.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", root.join("queue")) };
    lotar::services::agent_queue_service::AgentQueueService::list_pending(&tasks).unwrap().len()
}

#[test]
fn an_agent_assigned_by_an_end_rules_command_gets_one_job_after_the_end() {
    let (_fixtures, root) = workspace("exit 1");
    let run = lotar(&root).args(["agent", "run", "TEST-1", "go", "--agent", "fix", "--wait"]).output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    assert!(root.join("RULES_DONE").exists(), "the end rule's command failed: {said}");
    let assigned = lotar(&root).args(["assignee", "TEST-1"]).output().unwrap();
    assert!(String::from_utf8_lossy(&assigned.stdout).contains("@triage"), "{said}");

    let triaged = || std::fs::read_to_string(root.join("TRIAGED")).unwrap_or_default();
    assert!(queued(&root) + running_jobs(&root) > 0 || !triaged().is_empty(), "@triage got no job: {said}");
    wait_until("the triage job", || !triaged().is_empty() && queued(&root) == 0 && running_jobs(&root) == 0);
    assert_eq!(triaged(), "after\n", "one job, started once the ending job was finished");
}

#[test]
fn an_agent_assigned_while_a_job_runs_gets_no_second_job() {
    let (_fixtures, root) = workspace("while [ ! -e GO ]; do sleep 0.1; done");
    let mut runner = lotar(&root)
        .args(["agent", "run", "TEST-1", "go", "--agent", "fix", "--wait"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the running job", || running_jobs(&root) == 1);

    let run = lotar(&root).args(["automation", "run", "To triage"]).output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    let pending = queued(&root);
    std::fs::write(root.join("GO"), "").unwrap();
    assert!(runner.wait().unwrap().success());
    assert!(said.contains("already has a job"), "{said}");
    assert_eq!(pending, 0, "no job queued behind the running one");
    assert!(!root.join("TRIAGED").exists());
}
