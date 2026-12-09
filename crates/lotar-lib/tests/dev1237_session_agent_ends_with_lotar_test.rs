//! DEV-1237: an ACP agent a session job started ends when the lotar process
//! that runs the job dies: it runs under `lotar-agent-wrapper`, which watches
//! its parent, as a `command` runner does (DEV-1188).
#![cfg(unix)]

use crate::common::{self, TestFixtures};
use lotar::api_types::TaskCreate;
use lotar::services::task_service::TaskService;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn pid_in(file: &Path) -> Option<u32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

/// Whether `pid` runs, not counting a zombie that waits for its parent.
fn runs(pid: u32) -> bool {
    Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .is_ok_and(|out| out.status.success() && !String::from_utf8_lossy(&out.stdout).trim_start().starts_with('Z'))
}

#[test]
fn a_session_agent_ends_when_its_lotar_process_is_killed() {
    let fixture = TestFixtures::new();
    let root = fixture.get_temp_path();
    let pid_file = root.join("agent.pid");
    // A gemini (ACP) agent that never answers `initialize`: its start runs until lotar dies.
    let script = root.join("hung-agent.sh");
    std::fs::write(&script, format!("#!/bin/sh\necho $$ > '{}'\nexec sleep 600\n", pid_file.display())).unwrap();
    fixture.create_config_in_dir(
        &fixture.tasks_root,
        &format!(
            "default:\n  project: SAFE\nissue:\n  states: [Todo, Done]\nagent:\n  worktree:\n    enabled: false\nagents:\n  acp:\n    runner: gemini\n    command: /bin/sh\n    args: ['{}']\n",
            script.display()
        ),
    );
    let task =
        TaskService::create(&mut fixture.create_storage(), TaskCreate { title: "Orphaned agent".into(), project: Some("SAFE".into()), ..Default::default() })
            .unwrap();
    let mut cli = Command::new(common::lotar_bin())
        .args(["agent", "run", &task.id, "Work", "--agent", "acp", "--wait"])
        .env_remove("RUST_TEST_THREADS")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("HARNESSMUX_HOME", root.join("harnessmux"))
        .env("LOTAR_AGENT_SESSION_START_TIMEOUT_SECONDS", "600")
        .current_dir(root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the agent to start", || pid_in(&pid_file).is_some());
    let agent = pid_in(&pid_file).unwrap();
    assert!(runs(agent));
    cli.kill().unwrap();
    cli.wait().unwrap();
    wait_until("the wrapper to end the agent", || !runs(agent));
}
