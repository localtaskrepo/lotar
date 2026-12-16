//! DEV-623: while the machine is short of memory the queue worker starts no
//! new job; the entry stays queued and `lotar agent queue` and
//! `lotar agent list-jobs` say why. The settle time and the way back to
//! normal are unit tests in `services::memory_gate`.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn lotar(root: &Path, reading: &str) -> Command {
    let mut cmd = Command::new(crate::common::lotar_bin());
    cmd.current_dir(root)
        .env_remove("RUST_TEST_THREADS")
        .env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_AGENT_QUEUE_DIR", root.join("queue"))
        .env("LOTAR_MEMORY_READING", reading)
        .env("LOTAR_DEFAULT_REPORTER", "tester")
        .env("LOTAR_TEST_SILENT", "1");
    cmd
}

fn json(root: &Path, args: &[&str]) -> serde_json::Value {
    let out = lotar(root, "normal").arg("--format").arg("json").args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn a_queued_job_waits_while_memory_is_short() {
    let (_fixtures, root) = gated_workspace();
    let marker = root.join("ran");

    // The worker this starts reads swap over the limit and pressure warn.
    run_quick(&root, "pressure=warn,swap=9.4/10");

    let deadline = Instant::now() + Duration::from_secs(15);
    let queue = loop {
        let queue = json(&root, &["agent", "queue"]);
        if !queue["memory_hold"].is_null() {
            break queue;
        }
        assert!(Instant::now() < deadline, "no memory hold: {queue}");
        std::thread::sleep(Duration::from_millis(100));
    };
    let reason = queue["memory_hold"]["reason"].as_str().unwrap();
    assert_eq!(reason, "macOS reports memory pressure warn; swap 9.4 of 10.0 GB used (94%, limit 85%)");
    assert!(queue["memory_hold"]["since"].as_str().is_some_and(|since| since.ends_with('Z')), "{queue}");
    assert_eq!(queue["worker_state"], "active", "{queue}");
    assert!(queue["reason"].as_str().unwrap().starts_with(&format!("waiting for memory: {reason} (held since ")), "{queue}");

    // Held, not tried: the entry keeps its attempts and the job never ran.
    std::thread::sleep(Duration::from_secs(1));
    let queue = json(&root, &["agent", "queue"]);
    assert_eq!(queue["pending"][0]["ticket_id"], "TEST-1", "{queue}");
    assert_eq!(queue["pending"][0]["attempts"], 0, "{queue}");
    assert!(!marker.exists());

    let jobs = json(&root, &["agent", "list-jobs"]);
    assert_eq!(jobs["memory_hold"]["reason"], reason, "{jobs}");
    let text = lotar(&root, "normal").args(["agent", "list-jobs"]).output().unwrap();
    assert!(
        String::from_utf8_lossy(&text.stdout).contains("new jobs wait for memory: macOS reports memory pressure warn"),
        "{}",
        String::from_utf8_lossy(&text.stdout)
    );

    // Flushed, the held worker has nothing left and exits.
    assert_eq!(json(&root, &["agent", "queue", "flush"])["flushed"], 1);
    wait_for_worker_exit(&root);
}

/// A workspace whose only agent touches `ran` in it, with the gate on.
fn gated_workspace() -> (TestFixtures, std::path::PathBuf) {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: TEST\nagent:\n  memory_gate:\n    enabled: true\nagents:\n  quick:\n    runner: command\n    command: sh\n    args: ['-c', 'touch \"{}\"']\n",
            root.join("ran").display()
        ),
    )
    .unwrap();
    assert!(lotar(&root, "normal").args(["add", "first"]).status().unwrap().success());
    (fixtures, root)
}

/// Wait until the fixture's queue worker has exited, with its jobs' ends written.
fn wait_for_worker_exit(root: &Path) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while json(root, &["agent", "queue"])["worker_state"] != "idle" {
        assert!(Instant::now() < deadline, "the worker did not exit");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn run_quick(root: &Path, reading: &str) {
    let run = lotar(root, reading).args(["agent", "run", "TEST-1", "go", "--agent", "quick"]).output().unwrap();
    assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
}

/// DEV-819: macOS keeps pages in swap after a shortage. Full, flat swap with
/// normal pressure and free memory holds nothing: the job starts.
#[test]
fn full_swap_with_free_memory_starts_the_job() {
    let (_fixtures, root) = gated_workspace();
    run_quick(&root, "pressure=normal,swap=3.6/4,free=63");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !root.join("ran").exists() {
        assert!(Instant::now() < deadline, "the job did not start: {}", json(&root, &["agent", "queue"]));
        std::thread::sleep(Duration::from_millis(100));
    }
    let queue = json(&root, &["agent", "queue"]);
    assert!(queue["memory_hold"].is_null(), "{queue}");
    // A reading that fails holds nothing either: the job must start on a good one.
    assert!(queue["memory_error"].is_null(), "{queue}");
    // DEV-882: the job records when its queue entry was queued.
    let deadline = Instant::now() + Duration::from_secs(15);
    let jobs = loop {
        let jobs = json(&root, &["agent", "list-jobs"]);
        if jobs["jobs"][0]["queued_at"].is_string() {
            break jobs;
        }
        assert!(Instant::now() < deadline, "no queued_at: {jobs}");
        std::thread::sleep(Duration::from_millis(100));
    };
    let (queued_at, created_at) = (jobs["jobs"][0]["queued_at"].as_str().unwrap(), jobs["jobs"][0]["created_at"].as_str().unwrap());
    assert!(queued_at <= created_at, "{jobs}");
    // The job still writes its end into the fixture after it ran: a test that
    // returns first has the removed fixture made again (DEV-1417).
    wait_for_worker_exit(&root);
}

/// DEV-819: the same full swap with little free memory still holds.
#[test]
fn full_swap_with_little_free_memory_holds_the_job() {
    let (_fixtures, root) = gated_workspace();
    run_quick(&root, "pressure=normal,swap=3.6/4,free=10");
    let deadline = Instant::now() + Duration::from_secs(15);
    let queue = loop {
        let queue = json(&root, &["agent", "queue"]);
        if !queue["memory_hold"].is_null() {
            break queue;
        }
        assert!(Instant::now() < deadline, "no memory hold: {queue}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(queue["memory_hold"]["reason"], "swap 3.6 of 4.0 GB used (90%, limit 85%, 10% of memory free)", "{queue}");
    assert!(queue["memory_error"].is_null(), "{queue}");
    assert!(!root.join("ran").exists());
    // DEV-882: the hold in effect is listed, without an end yet.
    let holds = json(&root, &["agent", "queue", "holds"]);
    assert_eq!(holds["holds"][0]["reason"], queue["memory_hold"]["reason"], "{holds}");
    assert!(holds["holds"][0]["until"].is_null(), "{holds}");

    assert_eq!(json(&root, &["agent", "queue", "flush"])["flushed"], 1);
    wait_for_worker_exit(&root);
}

/// DEV-1416: pressure warn with 30% or more of memory free starts the job;
/// warn under 30% free and critical at any free memory hold it.
#[test]
fn pressure_warn_holds_only_under_30_percent_free_memory() {
    let (_fixtures, root) = gated_workspace();
    run_quick(&root, "pressure=warn,free=47");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !root.join("ran").exists() {
        assert!(Instant::now() < deadline, "the job did not start: {}", json(&root, &["agent", "queue"]));
        std::thread::sleep(Duration::from_millis(100));
    }

    for (reading, reason) in [
        ("pressure=warn,free=24", "macOS reports memory pressure warn with 24% of memory free (holds under 30%)"),
        ("pressure=critical,free=47", "macOS reports memory pressure critical"),
    ] {
        let (_fixtures, root) = gated_workspace();
        run_quick(&root, reading);
        let deadline = Instant::now() + Duration::from_secs(15);
        let queue = loop {
            let queue = json(&root, &["agent", "queue"]);
            if !queue["memory_hold"].is_null() {
                break queue;
            }
            assert!(Instant::now() < deadline, "no memory hold for {reading}: {queue}");
            std::thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(queue["memory_hold"]["reason"], reason, "{queue}");
        assert!(!root.join("ran").exists(), "{reading}");
        assert_eq!(json(&root, &["agent", "queue", "flush"])["flushed"], 1);
        let deadline = Instant::now() + Duration::from_secs(15);
        while json(&root, &["agent", "queue"])["worker_state"] != "idle" {
            assert!(Instant::now() < deadline, "the worker did not exit");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// DEV-1266: a CPU load over the limit holds a fix job, but a `light`
/// profile's job (inbox triage: an agent editing one ticket) starts, and
/// `lotar agent queue` says the fix job waits for CPU.
#[test]
fn a_light_profile_starts_under_the_cpu_hold_and_a_fix_job_waits() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let agent = |marker: &str| format!("    runner: command\n    command: sh\n    args: ['-c', 'touch \"{}\"']\n", root.join(marker).display());
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: TEST\nagent:\n  memory_gate:\n    enabled: true\nagents:\n  fix:\n{}  triage:\n{}    light: true\n",
            agent("fixed"),
            agent("triaged")
        ),
    )
    .unwrap();
    for title in ["fix me", "triage me"] {
        assert!(lotar(&root, "normal").args(["add", title]).status().unwrap().success());
    }
    let load = "load=70.8/14";
    for (ticket, profile) in [("TEST-1", "fix"), ("TEST-2", "triage")] {
        let run = lotar(&root, load).args(["agent", "run", ticket, "go", "--agent", profile]).output().unwrap();
        assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    while !root.join("triaged").exists() {
        assert!(Instant::now() < deadline, "the triage job did not start: {}", json(&root, &["agent", "queue"]));
        std::thread::sleep(Duration::from_millis(100));
    }
    let queue = json(&root, &["agent", "queue"]);
    assert_eq!(queue["pending"].as_array().map(Vec::len), Some(1), "{queue}");
    assert_eq!(queue["pending"][0]["ticket_id"], "TEST-1", "{queue}");
    let waits_for = queue["pending"][0]["waits_for"].as_str().unwrap_or_default();
    assert!(waits_for.starts_with("waiting for CPU: load average 70.8 over 5 minutes on 14 cores (limit 4 per core: 56)"), "{queue}");
    assert!(!root.join("fixed").exists(), "the fix job stays held");

    assert_eq!(json(&root, &["agent", "queue", "flush"])["flushed"], 1);
    wait_for_worker_exit(&root);
}
