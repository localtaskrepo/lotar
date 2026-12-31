//! DEV-1692: a separate queue worker that drops a queued job before the
//! command that took the ticket from its agent can: the command's output
//! still names the job.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::queue_lotar;
use fs2::FileExt;
use serde_json::Value;
use std::fs::File;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn lotar(root: &Path) -> Command {
    let mut cmd = queue_lotar(root, root.join("queue"));
    for name in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT"] {
        cmd.env_remove(name);
    }
    cmd.env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1").env("LOTAR_TRUST_ALL", "1");
    cmd
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The worker takes HOLD-1's and TEST-1's entries in one pass, then waits for
/// project HOLD's lock to comment on HOLD-1. TEST-1 is cleared meanwhile, so
/// only the worker can drop its entry.
#[test]
fn the_command_names_the_job_a_separate_worker_dropped() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let tasks = fixtures.tasks_root.clone();
    std::fs::write(
        tasks.join("config.yml"),
        "default:\n  project: TEST\nagent:\n  worktree:\n    max_parallel_jobs: 2\nagents:\n  fix:\n    runner: command\n    command: 'true'\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        let out = lotar(&root).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    };
    for project in ["HOLD", "TEST"] {
        std::fs::create_dir_all(tasks.join(project)).unwrap();
    }
    run(&["add", "holds the worker", "--project", "HOLD"]);
    run(&["add", "cleared"]);
    run(&["assignee", "HOLD-1", "@fix"]);
    run(&["assignee", "TEST-1", "@fix"]);
    let hold = tasks.join("HOLD/1.yml");
    let text = std::fs::read_to_string(&hold).unwrap();
    std::fs::write(&hold, text.lines().filter(|line| !line.starts_with("assignee:")).map(|line| format!("{line}\n")).collect::<String>()).unwrap();

    let lock = File::options().write(true).create(true).truncate(false).open(tasks.join("HOLD/.task.lock")).unwrap();
    lock.lock_exclusive().unwrap();
    let worker = lotar(&root)
        .env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER")
        .env("LOTAR_STORAGE_LOCK_WAIT_MS", "30000")
        .args(["agent", "worker"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _worker = Worker(worker);
    let state = std::fs::read_dir(root.join("queue/agent-queue"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("queue-") && name.ends_with(".json") && !name.ends_with(".holds.json")
        })
        .expect("the queue file");
    let queue = || -> Value { serde_json::from_str(&std::fs::read_to_string(&state).unwrap_or_default()).unwrap_or_default() };
    wait_for("the worker took both entries", || queue()["taken"].as_array().is_some_and(|taken| taken.len() == 2));

    let clear = lotar(&root).args(["--format", "json", "assignee", "TEST-1", "--clear"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let ticket = || std::fs::read_to_string(tasks.join("TEST/1.yml")).unwrap();
    wait_for("the clear is saved", || !ticket().lines().any(|line| line.starts_with("assignee:")));
    FileExt::unlock(&lock).unwrap();
    let out = clear.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
    let message = "The queued @fix job left the queue without starting: TEST-1 was unassigned while it waited.";
    assert_eq!(answer["dropped_job"]["message"], message, "{answer}");
    wait_for("the worker comments on TEST-1", || ticket().contains(message));
    assert_eq!(ticket().matches(message).count(), 1, "one comment");
}
