//! DEV-1171: with a `lotar serve` instance on the folder, relationship
//! edits and agent job cancels from the CLI go through its REST API and keep
//! their author. With no instance the CLI writes the files, as before.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::queue_lotar;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const NOTE: &str = "Writing through the running instance at";
const NO_INSTANCE: &str = "No instance serves this folder; writing the task files directly";

pub(super) struct Workspace {
    pub(super) fixtures: TestFixtures,
    pub(super) root: PathBuf,
}

/// Two tickets, TEST-1 and TEST-2.
pub(super) fn workspace() -> Workspace {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    let ws = Workspace { fixtures, root };
    assert!(lotar(&ws).args(["add", "first"]).status().unwrap().success());
    assert!(lotar(&ws).args(["add", "second"]).status().unwrap().success());
    ws
}

pub(super) fn lotar(ws: &Workspace) -> Command {
    let mut cmd = queue_lotar(&ws.root, ws.root.join("queue"));
    cmd.env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .env_remove("LOTAR_AGENT_JOB_ID")
        .env_remove("LOTAR_TICKET_ID")
        .env_remove("LOTAR_AUTOMATION_EVENT");
    cmd
}

/// A running `lotar serve`, stopped on drop.
pub(super) struct Server {
    child: Child,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn serve(ws: &Workspace) -> Server {
    serve_in(ws, &ws.root)
}

/// [`serve`] started in `dir`.
pub(super) fn serve_in(ws: &Workspace, dir: &Path) -> Server {
    let mut command = lotar(ws);
    // Another identity than the CLI's, so the kept author is the sender's.
    command.current_dir(dir).env("LOTAR_DEFAULT_REPORTER", "server").args(["serve", "--port", "0"]);
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.contains("URL:") {
                let _ = tx.send(());
            }
        }
    });
    let server = Server { child };
    assert!(rx.recv_timeout(Duration::from_secs(60)).is_ok(), "lotar serve did not start");
    server
}

fn task(ws: &Workspace, number: u32) -> serde_yaml_ng::Value {
    let text = std::fs::read_to_string(ws.fixtures.tasks_root.join(format!("TEST/{number}.yml"))).unwrap();
    serde_yaml_ng::from_str(&text).unwrap()
}

fn last_actor(task: &serde_yaml_ng::Value) -> String {
    task["history"].as_sequence().and_then(|history| history.last()).and_then(|entry| entry["actor"].as_str()).unwrap_or_default().to_string()
}

fn mentions(value: &serde_yaml_ng::Value, id: &str) -> bool {
    serde_yaml_ng::to_string(value).unwrap().contains(id)
}

/// `lotar task relationships add TEST-1 TEST-2 --kind depends-on`, then
/// both sides are in the files: stderr of the add.
fn depend(ws: &Workspace) -> String {
    let out = lotar(ws).args(["--verbose", "task", "relationships", "add", "TEST-1", "TEST-2", "--kind", "depends-on"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "{stderr}");
    let (first, second) = (task(ws, 1), task(ws, 2));
    assert!(mentions(&first["relationships"]["depends_on"], "TEST-2"), "{first:?}");
    assert!(mentions(&second["relationships"]["blocks"], "TEST-1"), "{second:?}");
    stderr
}

#[test]
fn a_cli_relationship_edit_goes_through_the_running_instance() {
    let alone = workspace();
    let stderr = depend(&alone);
    assert!(!stderr.contains(NOTE) && stderr.contains(NO_INSTANCE), "no instance: {stderr}");

    let ws = workspace();
    let _server = serve(&ws);
    let stderr = depend(&ws);
    assert!(stderr.contains(NOTE), "{stderr}");
    assert_eq!(last_actor(&task(&ws, 1)), "tester", "the instance kept the sender's author");

    let out = lotar(&ws).args(["task", "relationships", "remove", "TEST-1", "TEST-2", "--kind", "depends-on"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!mentions(&task(&ws, 1)["relationships"], "TEST-2"), "removed through the instance");

    let out = lotar(&ws).args(["task", "relationships", "add", "TEST-1", "TEST-99", "--kind", "depends-on"]).output().unwrap();
    assert!(!out.status.success(), "an error the instance names fails the command");
}

#[test]
fn a_cli_agent_cancel_goes_through_the_running_instance() {
    let ws = workspace();
    let _server = serve(&ws);
    let out = lotar(&ws).args(["--verbose", "agent", "cancel", "no-such-job"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains(NOTE), "{stderr}");
    assert!(stderr.contains("Job 'no-such-job' not found"), "{stderr}");
}
