//! DEV-1304: a shell in a folder a hub serves finds the instance's shared
//! automation rules without `LOTAR_INSTANCE_DIR`, from the record `lotar
//! serve` leaves beside the queue, while the hub runs and after it stopped.
#![cfg(unix)]

use crate::common;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const RULE: &str = "Shared ping";
const FIRED: &str = "shared rule fired";

/// `<temp>/hub/.tasks` serves `<temp>/app/.tasks`; only the hub has rules.
fn workspace() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let hub = temp.path().join("hub");
    let app = temp.path().join("app");
    std::fs::create_dir_all(hub.join(".tasks")).unwrap();
    std::fs::create_dir_all(app.join(".tasks")).unwrap();
    std::fs::write(hub.join(".tasks/config.yml"), "default:\n  project: HUB\nserver:\n  serve: [app]\nrepos:\n  app: ../app\n").unwrap();
    std::fs::write(
        hub.join(".tasks/automation.yml"),
        format!("automation:\n  rules:\n    - name: {RULE}\n      on:\n        manual:\n          comment: \"{FIRED}\"\n"),
    )
    .unwrap();
    std::fs::write(app.join(".tasks/config.yml"), "default:\n  project: APP\n").unwrap();
    let queue = temp.path().join("queue");
    for title in ["first", "second"] {
        assert!(lotar(&app, &queue).args(["add", title]).status().unwrap().success());
    }
    (temp, hub, app)
}

fn lotar(dir: &Path, queue: &Path) -> Command {
    let mut cmd = Command::new(common::lotar_bin());
    cmd.current_dir(dir)
        .env_remove("RUST_TEST_THREADS")
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .env_remove("LOTAR_INSTANCE_DIR")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_AGENT_QUEUE_DIR", queue)
        .env("LOTAR_AUTOMATION_STATE_DIR", queue.join("state"))
        .env_remove("LOTAR_AGENT_JOB_ID")
        .env_remove("LOTAR_TICKET_ID")
        .env_remove("LOTAR_AUTOMATION_EVENT")
        .env("LOTAR_DEFAULT_REPORTER", "tester")
        .env("LOTAR_TEST_SILENT", "1");
    cmd
}

/// A running `lotar serve` on the hub, stopped on drop.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve(hub: &Path, queue: &Path) -> Server {
    serve_with(lotar(hub, queue))
}

fn serve_with(mut cmd: Command) -> Server {
    let mut child = cmd.args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.contains("URL: http://") {
                let _ = tx.send(());
            }
        }
    });
    let server = Server(child);
    rx.recv_timeout(Duration::from_secs(60)).expect("lotar serve did not start");
    server
}

/// Whether `lotar automation simulate` in `app` lists the shared rule.
fn simulates(app: &Path, queue: &Path) -> bool {
    let out = lotar(app, queue).args(["automation", "simulate", "--ticket", "APP-1", "--event", "manual"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "{stdout}{}", String::from_utf8_lossy(&out.stderr));
    stdout.contains(RULE)
}

/// Run the shared rule on APP-`number` from `app`: whether it commented.
fn run(app: &Path, queue: &Path, number: u32) -> bool {
    let out = lotar(app, queue).args(["automation", "run", RULE, "--select", &format!("id:APP-{number}")]).output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    std::fs::read_to_string(app.join(format!(".tasks/APP/{number}.yml"))).unwrap().contains(FIRED)
}

#[test]
fn a_shell_in_a_served_folder_runs_the_shared_rules_with_the_hub_running_and_stopped() {
    let (temp, hub, app) = workspace();
    let queue = temp.path().join("queue");
    assert!(!simulates(&app, &queue), "no hub has served the folder yet");

    let server = serve(&hub, &queue);
    assert!(simulates(&app, &queue), "the running hub's shared rule");
    assert!(run(&app, &queue, 1), "run with the hub running");

    drop(server);
    assert!(simulates(&app, &queue), "the stopped hub's shared rule, from its record");
    assert!(run(&app, &queue, 2), "run with the hub stopped");

    // The record only names the hub: its `server.serve` decides.
    std::fs::write(hub.join(".tasks/config.yml"), "default:\n  project: HUB\n").unwrap();
    assert!(!simulates(&app, &queue), "a hub that no longer serves the folder");
}

/// Review of DEV-1304: `outer` registers `app` and serves `inner`; `inner`
/// serves `app` without registering it and holds the rule. `inner` starts with
/// `LOTAR_INSTANCE_DIR=<outer>` (as in 0.16.13), and a shell in `app` without
/// the variable finds `inner`'s rule with it running and stopped.
#[test]
fn a_hub_started_with_an_explicit_instance_shares_its_rules_with_a_shell() {
    let (temp, outer, app) = workspace();
    let queue = temp.path().join("queue");
    let inner = temp.path().join("inner");
    std::fs::create_dir_all(inner.join(".tasks")).unwrap();
    std::fs::rename(outer.join(".tasks/automation.yml"), inner.join(".tasks/automation.yml")).unwrap();
    std::fs::write(inner.join(".tasks/config.yml"), "default:\n  project: INN\nserver:\n  serve: [app]\n").unwrap();
    std::fs::write(outer.join(".tasks/config.yml"), "default:\n  project: HUB\nserver:\n  serve: [inner]\nrepos:\n  app: ../app\n  inner: ../inner\n").unwrap();

    let mut start = lotar(&inner, &queue);
    start.env("LOTAR_INSTANCE_DIR", outer.join(".tasks"));
    let server = serve_with(start);
    assert!(simulates(&app, &queue), "the running inner hub's rule");
    assert!(run(&app, &queue, 1), "run with the inner hub running");

    drop(server);
    assert!(simulates(&app, &queue), "the stopped inner hub's rule, from its record");
    assert!(run(&app, &queue, 2), "run with the inner hub stopped");
}

/// Whether `lotar config show --explain` in `app` labels the assignee the
/// instance's.
fn instance_assignee(app: &Path, queue: &Path) -> bool {
    let out = lotar(app, queue).args(["config", "show", "--explain"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "{stdout}{}", String::from_utf8_lossy(&out.stderr));
    stdout.lines().any(|line| line.contains("assignee: inner-person") && line.contains("(instance)"))
}

/// DEV-1314: as above, but the outer hub starts after the inner hub and
/// rewrites the inner hub's record. `app`'s own record still names the inner
/// hub and the layer it started with, and the shell keeps both.
#[test]
fn a_shell_keeps_the_inner_hubs_rules_after_the_outer_hub_starts() {
    let (temp, outer, app) = workspace();
    let queue = temp.path().join("queue");
    let inner = temp.path().join("inner");
    std::fs::create_dir_all(inner.join(".tasks")).unwrap();
    std::fs::rename(outer.join(".tasks/automation.yml"), inner.join(".tasks/automation.yml")).unwrap();
    std::fs::write(inner.join(".tasks/config.yml"), "default:\n  project: INN\n  assignee: inner-person\nserver:\n  serve: [app]\n").unwrap();
    std::fs::write(outer.join(".tasks/config.yml"), "default:\n  project: HUB\nserver:\n  serve: [inner]\nrepos:\n  app: ../app\n  inner: ../inner\n").unwrap();

    let mut start = lotar(&inner, &queue);
    start.env("LOTAR_INSTANCE_DIR", outer.join(".tasks"));
    let inner_server = serve_with(start);
    assert!(simulates(&app, &queue) && instance_assignee(&app, &queue), "the inner hub alone");

    let outer_server = serve(&outer, &queue);
    assert!(simulates(&app, &queue), "the inner hub's rule with the outer hub running");
    assert!(instance_assignee(&app, &queue), "the inner hub's config with the outer hub running");
    assert!(run(&app, &queue, 1), "run with both hubs running");

    drop(inner_server);
    drop(outer_server);
    assert!(simulates(&app, &queue), "the inner hub's rule with both hubs stopped");
    assert!(instance_assignee(&app, &queue), "the inner hub's config with both hubs stopped");
    assert!(run(&app, &queue, 2), "run with both hubs stopped");
}
