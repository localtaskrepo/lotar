//! DEV-1188: a job's runner or a `check-lock` check doesn't run on when the
//! lotar process that owns it dies or stops waiting: the wrapper ends its
//! command when lotar dies, a takeover ends the runner a dead process left,
//! `agent run --wait --timeout-seconds` cancels its job, and `check-lock`
//! ends its check on SIGTERM. A takeover first continues what the load
//! supervisor stopped for the job (DEV-1249).
#![cfg(unix)]

use crate::common::{self, TestFixtures, process_runs};
use lotar::api_types::TaskCreate;
use lotar::services::agent_active_jobs::{self, ActiveJob};
use lotar::services::agent_job_service::AgentJobService;
use lotar::services::task_service::TaskService;
use std::io::Write;
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A SAFE project whose `safety` profile runs `body` as its command.
fn setup(body: &str) -> (TestFixtures, String) {
    let fixture = TestFixtures::new();
    let root = fixture.get_temp_path();
    let script = root.join("runner.sh");
    std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    fixture.create_config_in_dir(
        &fixture.tasks_root,
        &format!(
            "default:\n  project: SAFE\nissue:\n  states: [Todo, Done]\nagent:\n  worktree:\n    enabled: false\nagents:\n  safety:\n    runner: command\n    command: '{}'\n",
            script.display()
        ),
    );
    let task =
        TaskService::create(&mut fixture.create_storage(), TaskCreate { title: "Orphaned runner".into(), project: Some("SAFE".into()), ..Default::default() })
            .unwrap();
    (fixture, task.id)
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A takeover ends its jobs on threads of its own; one still running would
/// write into the fixture's folder after its removal (DEV-1616).
fn wait_until_settled(job_ids: &[&str]) {
    wait_until("the taken-over jobs to settle", || job_ids.iter().all(|id| AgentJobService::job_settled(id)));
}

fn pid_in(file: &Path) -> Option<u32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

fn lotar(fixture: &TestFixtures) -> Command {
    let mut cmd = Command::new(common::lotar_bin());
    cmd.env_remove("RUST_TEST_THREADS").env("LOTAR_IGNORE_HOME_CONFIG", "1").current_dir(fixture.get_temp_path());
    cmd
}

/// The runner writes its pid, then sleeps in place of the shell.
fn sleeping_runner(pid_file: &Path) -> String {
    format!("echo $$ > '{}'; exec sleep 600", pid_file.display())
}

#[test]
fn a_wait_that_times_out_cancels_its_job_and_stops_its_runner() {
    let pid_file = std::env::temp_dir().join(format!("dev1188-timeout-{}", std::process::id()));
    let (fixture, ticket) = setup(&sleeping_runner(&pid_file));
    let output = lotar(&fixture).args(["agent", "run", &ticket, "Work", "--agent", "safety", "--wait", "--timeout-seconds", "2"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("Timed out waiting for job") && stderr.contains("cancelled it"), "{stderr}");
    let runner = pid_in(&pid_file).expect("the runner started");
    let _ = std::fs::remove_file(&pid_file);
    assert!(!process_runs(runner), "the runner stopped with its cancelled job");
}

#[test]
fn the_wrapper_ends_the_command_when_lotar_dies() {
    let pid_file = std::env::temp_dir().join(format!("dev1188-wrapper-{}", std::process::id()));
    let (fixture, ticket) = setup(&sleeping_runner(&pid_file));
    let mut cli =
        lotar(&fixture).args(["agent", "run", &ticket, "Work", "--agent", "safety", "--wait"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    wait_until("the runner to start", || pid_in(&pid_file).is_some());
    let runner = pid_in(&pid_file).unwrap();
    let _ = std::fs::remove_file(&pid_file);
    cli.kill().unwrap();
    cli.wait().unwrap();
    wait_until("the wrapper to end the runner", || !process_runs(runner));
}

fn record(job_id: &str, ticket: &str, owner_pid: u32, child_pid: u32, child_started: Option<u64>) -> ActiveJob {
    ActiveJob {
        job_id: job_id.to_string(),
        ticket_id: ticket.to_string(),
        runner: "command".to_string(),
        agent: Some("safety".to_string()),
        owner_pid,
        owner_started: None,
        child_pid,
        started_at: "2026-12-08T10:00:00Z".to_string(),
        session_id: None,
        merge: false,
        assignee_at_start: None,
        in_setup: false,
        request: None,
        unrouted_request: None,
        fallback_not_before: None,
        fallback_limited: Vec::new(),
        host: None,
        provider: None,
        starting_since: None,
        child_started,
        check: None,
    }
}

/// A takeover ends the runner a dead process left, only while its pid still
/// names the process started then; a merge step recorded in `check` too.
#[test]
fn a_takeover_ends_the_runner_the_dead_process_left_and_not_a_reused_pid() {
    let (fixture, ticket) = setup("exit 0");
    let create = |title: &str| {
        TaskService::create(&mut fixture.create_storage(), TaskCreate { title: title.into(), project: Some("SAFE".into()), ..Default::default() }).unwrap().id
    };
    let (other, check_ticket) = (create("Reused pid"), create("Merge step"));
    let mut dead = Command::new("true").spawn().unwrap();
    dead.wait().unwrap();
    let dead = dead.id();
    let sleep = || Command::new("sleep").arg("600").process_group(0).spawn().unwrap();
    let (mut left, mut reused, mut step) = (sleep(), sleep(), sleep());
    let started = |pid: u32| agent_active_jobs::process_started(pid).expect("the sleep runs");
    let tasks_dir: PathBuf = fixture.tasks_root.clone();
    agent_active_jobs::register(&tasks_dir, &record("job-left", &ticket, dead, left.id(), Some(started(left.id()))));
    agent_active_jobs::register(&tasks_dir, &record("job-reused", &other, dead, reused.id(), Some(started(reused.id()) - 1)));
    let mut with_check = record("job-check", &check_ticket, dead, 0, None);
    with_check.check = agent_active_jobs::OwnedProcess::of(step.id());
    agent_active_jobs::register(&tasks_dir, &with_check);

    AgentJobService::recover_orphaned_jobs(&tasks_dir);

    wait_until("the left runner to end", || left.try_wait().unwrap().is_some());
    wait_until("the merge step to end", || step.try_wait().unwrap().is_some());
    assert!(reused.try_wait().unwrap().is_none(), "a process whose start time differs is left alone");
    reused.kill().unwrap();
    reused.wait().unwrap();
    wait_until_settled(&["job-left", "job-reused", "job-check"]);
}

/// A job in `worktree`, with its log, whose lotar process died.
fn leave_job(fixture: &TestFixtures, ticket: &str, job_id: &str, worktree: &Path) {
    let tasks_dir = &fixture.tasks_root;
    let mut dead = Command::new("true").spawn().unwrap();
    dead.wait().unwrap();
    lotar::services::agent_log_service::AgentLogService::init_log(
        fixture.get_temp_path(),
        lotar::services::agent_log_service::effective_logs_dir(tasks_dir, None).as_deref(),
        lotar::services::agent_log_service::JobLogHeader {
            job_id: job_id.to_string(),
            ticket_id: ticket.to_string(),
            runner: "command".to_string(),
            created_at: "2026-12-08T10:00:00Z".to_string(),
            queued_at: None,
            worktree_path: Some(worktree.to_string_lossy().into_owned()),
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: Some("safety".to_string()),
            host: None,
        },
    )
    .unwrap();
    agent_active_jobs::register(tasks_dir, &record(job_id, ticket, dead.id(), 0, None));
}

/// DEV-1249: a takeover continues what the load supervisor stopped
/// (SIGSTOP) for a job whose lotar process died, before it ends the job: a
/// process in the job's worktree outside the runner's tree runs on.
#[test]
fn a_takeover_continues_the_stopped_processes_of_the_jobs_worktree() {
    let (fixture, ticket) = setup("exit 0");
    let tasks_dir: PathBuf = fixture.tasks_root.clone();
    let worktree = fixture.get_temp_path().join("job-worktree");
    std::fs::create_dir_all(&worktree).unwrap();
    // A build the agent left in the worktree, stopped with the paused job. It
    // waits in the shell's own `read`: a shell stopped while it starts a
    // process waits for that one in state `D` on Linux, not `T` (DEV-1769).
    let mut build = Command::new("sh")
        .args(["-c", "echo > ready; read line; echo $line > built"])
        .current_dir(&worktree)
        .process_group(0)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    wait_until("the build to start", || worktree.join("ready").exists());
    // SAFETY: stops only the process this test started.
    unsafe { libc::kill(-(build.id() as i32), libc::SIGSTOP) };
    wait_until("the build to stop", || state(build.id()).starts_with('T'));
    // What it waits for is there: only its stop keeps it from its end.
    build.stdin.take().unwrap().write_all(b"done\n").unwrap();
    let job_id = "job-paused";
    leave_job(&fixture, &ticket, job_id, &worktree);
    assert!(!worktree.join("built").exists(), "the build is stopped until the takeover");

    AgentJobService::recover_orphaned_jobs(&tasks_dir);

    wait_until("the build to run to its end", || build.try_wait().unwrap().is_some());
    assert_eq!(std::fs::read_to_string(worktree.join("built")).unwrap().trim(), "done");
    wait_until_settled(&[job_id]);
}

/// DEV-1782: on Linux a shell stopped while it starts a process waits for
/// that one in state `D` with its own SIGSTOP pending; only the process it
/// starts is listed as stopped. A takeover continues the shell too, and its
/// note counts the one that was stopped.
#[test]
#[cfg(target_os = "linux")]
fn a_takeover_continues_a_shell_stopped_while_it_starts_a_process() {
    let (fixture, ticket) = setup("exit 0");
    let tasks_dir: PathBuf = fixture.tasks_root.clone();
    let worktree = fixture.get_temp_path().join("job-worktree");
    std::fs::create_dir_all(&worktree).unwrap();
    // Long arguments make each start take longer, so a stop often lands in one.
    let mut build = Command::new("sh")
        .args([
            "-c",
            "until [ -e finish ]; do /bin/true \"$0\" \"$0\" \"$0\" \"$0\" \"$0\" \"$0\" \"$0\" \"$0\"; done; echo done > built",
            &"x".repeat(100_000),
        ])
        .current_dir(&worktree)
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = build.id();
    // SAFETY: signals only the process group this test started.
    let signal = |signal: i32| unsafe { libc::kill(-(pid as i32), signal) };
    let mut tries = 0;
    wait_until("a stop while the shell starts a process", || {
        tries += 1;
        signal(libc::SIGSTOP);
        // The shell settles in `T`, or in `D` over a child in `T`.
        let settled = Instant::now() + Duration::from_secs(1);
        while Instant::now() < settled {
            let shell = state(pid);
            if shell.starts_with('T') {
                break;
            }
            // Still in `D` once its child is stopped: it was not just about to stop itself.
            if shell.starts_with('D') && child_states(pid).starts_with('T') && state(pid).starts_with('D') {
                return true;
            }
        }
        signal(libc::SIGCONT);
        false
    });
    eprintln!("the shell stopped while starting a process after {tries} tries");
    std::fs::write(worktree.join("finish"), "").unwrap();
    let job_id = "job-paused-starting";
    leave_job(&fixture, &ticket, job_id, &worktree);

    AgentJobService::recover_orphaned_jobs(&tasks_dir);

    let deadline = Instant::now() + Duration::from_secs(20);
    while build.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let left = state(pid);
    signal(libc::SIGKILL);
    build.wait().unwrap();
    assert!(worktree.join("built").exists(), "the build runs to its end, not left in state {left}");
    wait_until_settled(&[job_id]);
    let logs_dir = lotar::services::agent_log_service::effective_logs_dir(&tasks_dir, None).unwrap();
    let events = lotar::services::agent_log_service::AgentLogService::load_events(fixture.get_temp_path(), &logs_dir, job_id).unwrap();
    let notes: Vec<String> = events.into_iter().filter_map(|event| event.message).filter(|message| message.starts_with("Continued ")).collect();
    assert!(matches!(&notes[..], [note] if note.starts_with("Continued 1 of ")), "{notes:?}");
}

/// The `ps` states of the processes below `pid`.
#[cfg(target_os = "linux")]
fn child_states(pid: u32) -> String {
    let out = Command::new("ps").args(["-o", "stat=", "--ppid", &pid.to_string()]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The `ps` state of `pid` (`T`: stopped).
fn state(pid: u32) -> String {
    let out = Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A free lock port and the one after it, below the ephemeral ranges.
fn free_lock_port() -> u16 {
    let free = |port: u16| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok();
    let seed = std::process::id() % 2_900;
    (0..2_900u32)
        .map(|n| 21_001 + u16::try_from((seed + n * 7) % 2_900).unwrap() * 4)
        .find(|port| free(*port) && free(port + 1))
        .expect("a free port and the one after it")
}

#[test]
fn check_lock_ends_its_check_and_frees_the_lock_on_sigterm() {
    let fixture = TestFixtures::new();
    let pid_file = fixture.get_temp_path().join("check.pid");
    let port = free_lock_port();
    let log = fixture.get_temp_path().join("check-lock.err");
    let mut cli = lotar(&fixture)
        .env("LOTAR_CHECK_LOCK_PORT", port.to_string())
        .env("LOTAR_CHECK_LOCK_CORES", "1")
        .env_remove("LOTAR_CHECK_LOCK_HELD")
        .args(["agent", "check-lock", "--", "sh", "-c", &format!("sleep 600 & echo $! > '{}'; wait", pid_file.display())])
        .stdout(Stdio::null())
        // A file, not a pipe: a check left running would hold a pipe open.
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    wait_until("the check to start", || pid_in(&pid_file).is_some());
    let check = pid_in(&pid_file).unwrap();
    // SAFETY: signals only the lotar process this test started.
    unsafe { libc::kill(cli.id() as i32, libc::SIGTERM) };
    let status = cli.wait().unwrap();
    let stderr = std::fs::read_to_string(&log).unwrap();
    assert_eq!(status.code(), Some(128 + libc::SIGTERM), "{stderr}");
    assert!(stderr.contains("Ended the check"), "{stderr}");
    wait_until("the check's sleep to end", || !process_runs(check));
    assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port + 1)).is_ok(), "the lock is free");
}

/// DEV-1264: a `command` runner that exits by itself leaves nothing in its
/// process group once its job ended (`run_command` calls `sweep_leftovers`,
/// DEV-1226).
#[test]
fn a_command_runner_that_exits_leaves_no_background_process() {
    let pid_file = std::env::temp_dir().join(format!("dev1264-leftover-{}", std::process::id()));
    let (fixture, ticket) = setup(&format!("sleep 600 & echo $! > '{}'; exit 0", pid_file.display()));
    let output = lotar(&fixture).args(["agent", "run", &ticket, "Work", "--agent", "safety", "--wait"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let sleep = pid_in(&pid_file).expect("the runner started its sleep");
    let _ = std::fs::remove_file(&pid_file);
    // SIGTERM reaches the sleep as the job ends; give it a moment to go.
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_runs(sleep) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let left = process_runs(sleep);
    if left && let Ok(pid) = i32::try_from(sleep) {
        // SAFETY: ends the test's own leftover so a failure leaks nothing.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    assert!(!left, "the runner's background sleep outlived its job");
}
