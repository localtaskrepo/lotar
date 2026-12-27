//! DEV-1614: a command waits up to 30 s for a busy storage lock, on the
//! files and through a running instance, whose own wait stays 2 s: a
//! refused request is sent again. No write happens twice, and a set
//! `LOTAR_STORAGE_LOCK_WAIT_MS` wins.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, queue_lotar};
use fs2::FileExt;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const HELD: Duration = Duration::from_secs(3);

/// A `lotar` command in the workspace, without a set lock wait.
fn lotar(fixtures: &TestFixtures) -> Command {
    let root = fixtures.get_temp_path();
    let mut cmd = queue_lotar(root, root.join("queue"));
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT", "LOTAR_STORAGE_LOCK_WAIT_MS"] {
        cmd.env_remove(var);
    }
    cmd.env("LOTAR_TRUST_ALL", "1").stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd
}

/// TEST-1 and TEST-2, and a rule that logs each deletion.
fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    lotar(&fixtures).stdout_ok(&["add", "first"]);
    lotar(&fixtures).stdout_ok(&["add", "second"]);
    let log = fixtures.get_temp_path().join("events.log");
    let rule = format!("automation:\n  rules:\n    - name: log\n      on:\n        deleted:\n          run: 'echo deleted >> \"{}\"'\n", log.display());
    std::fs::write(fixtures.tasks_root.join("automation.yml"), rule).unwrap();
    fixtures
}

/// A running `lotar serve`, stopped on drop.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve(fixtures: &TestFixtures) -> Server {
    let mut child = lotar(fixtures).args(["serve", "--port", "0"]).stderr(Stdio::null()).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let server = Server(child);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.contains("URL:") {
                let _ = tx.send(());
            }
        }
    });
    assert!(rx.recv_timeout(Duration::from_secs(60)).is_ok(), "lotar serve did not start");
    server
}

/// Hold TEST's task lock, as another writer would.
fn hold_task_lock(fixtures: &TestFixtures) -> File {
    let lock = File::options().write(true).create(true).truncate(false).open(fixtures.tasks_root.join("TEST/.task.lock")).unwrap();
    lock.lock_exclusive().unwrap();
    lock
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn writes_wait_out_a_lock_held_for_3_seconds(through_instance: bool) {
    let fixtures = workspace();
    let _server = through_instance.then(|| serve(&fixtures));
    let lock = hold_task_lock(&fixtures);
    let commands: [&[&str]; 3] =
        [&["--verbose", "comment", "TEST-1", "waited"], &["--verbose", "add", "third"], &["--verbose", "task", "delete", "TEST-2", "--force"]];
    let children: Vec<Child> = commands.iter().map(|args| lotar(&fixtures).args(*args).spawn().unwrap()).collect();
    std::thread::sleep(HELD);
    drop(lock);
    for (args, child) in commands.iter().zip(children) {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        assert_eq!(text(&out).contains("Writing through the running instance at"), through_instance, "{args:?}");
    }

    let read = |path: &str| std::fs::read_to_string(fixtures.tasks_root.join(path)).unwrap();
    let first: serde_yaml_ng::Value = serde_yaml_ng::from_str(&read("TEST/1.yml")).unwrap();
    assert_eq!(first["comments"].as_sequence().map(Vec::len), Some(1), "exactly one comment");
    assert!(read("TEST/3.yml").contains("third"));
    assert!(!fixtures.tasks_root.join("TEST/4.yml").exists(), "exactly one ticket");
    assert!(read("TEST/2.yml").contains("deleted_at"));
    assert_eq!(std::fs::read_to_string(fixtures.get_temp_path().join("events.log")).unwrap(), "deleted\n", "the rule ran once");
}

#[test]
fn a_command_waits_out_a_busy_lock_on_the_files() {
    writes_wait_out_a_lock_held_for_3_seconds(false);
}

#[test]
fn a_command_waits_out_a_busy_lock_through_the_instance() {
    writes_wait_out_a_lock_held_for_3_seconds(true);
}

/// The lock stays busy: the set wait ends the command, which names the lock
/// and the time it waited.
#[test]
fn a_set_wait_ends_the_command_on_both_paths() {
    let fixtures = workspace();
    let lock = hold_task_lock(&fixtures);
    let refused = |wait: &str| {
        let start = Instant::now();
        let out = lotar(&fixtures).env("LOTAR_STORAGE_LOCK_WAIT_MS", wait).args(["comment", "TEST-1", "never"]).output().unwrap();
        let said = text(&out);
        assert!(!out.status.success(), "{said}");
        assert!(said.contains("TEST/.task.lock is still busy after"), "{said}");
        assert!(start.elapsed() < Duration::from_secs(20), "waited {:?}", start.elapsed());
        said
    };
    let said = refused("300");
    // Not the exact time: under load the last look comes later, at 409 ms (DEV-2071).
    assert!(said.contains(" ms;"), "the set wait, not the default 30 seconds: {said}");

    let server = serve(&fixtures);
    let said = refused("300");
    assert!(said.contains("busy after 2 seconds"), "the instance's own wait: {said}");
    let said = refused("3000");
    assert!(said.contains("busy after 4 seconds"), "two requests of 2 seconds: {said}");
    drop(server);
    drop(lock);
    let first = std::fs::read_to_string(fixtures.tasks_root.join("TEST/1.yml")).unwrap();
    assert!(!first.contains("never"), "{first}");
}
