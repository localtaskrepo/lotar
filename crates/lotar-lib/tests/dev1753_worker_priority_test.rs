//! DEV-1753: a queue worker in macOS's background class leaves its queue to
//! the worker a `lotar serve` at normal priority starts, also when it hands
//! the queue on after an upgrade, as every process a worker starts keeps its
//! class. Without such a server it runs the queue itself.
//!
//! DEV-2244: the same for a worker whose login session has ended. macOS
//! refuses it and all it starts its services, so `xcodebuild test` fails at once.
//!
//! The test process stands in for the server: it is recorded as one, and
//! `lotar agent queue resume` at normal priority is the server's look for a
//! missing worker, which else comes every 30 s.
#![cfg(target_os = "macos")]

use crate::common;
use common::TestFixtures;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

struct Setup {
    fixtures: TestFixtures,
    root: PathBuf,
    lotar: PathBuf,
}

/// What a command is started from.
#[derive(Clone, Copy, PartialEq)]
enum From {
    /// The test's own class and login session.
    Terminal,
    /// macOS's background class.
    Background,
    /// A process that outlived its login session: its bootstrap port, the way
    /// to macOS's services, leads nowhere, and what it starts inherits that.
    EndedSession,
}

unsafe extern "C" {
    fn task_self_trap() -> u32;
    fn task_set_special_port(task: u32, which: i32, port: u32) -> i32;
}

/// Ends the jobs when dropped, also when the test fails.
impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::write(self.root.join("release"), "");
    }
}

/// Point `<root>/bin/lotar` at a new copy of the binary, as an upgrade does.
fn install(root: &Path, version: &str) -> PathBuf {
    let dir = root.join(version);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(common::lotar_bin(), dir.join("lotar")).unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    let link = root.join("bin/lotar");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(dir.join("lotar"), &link).unwrap();
    link
}

/// Each job writes `<ticket> <worker pid>`, and to `services` whether macOS's
/// services answer it (`<ticket> 0`), and runs until the test writes `release`.
fn setup() -> Setup {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let lotar = install(&root, "0.1.0");
    let script = format!(
        "{}; getconf DARWIN_USER_CACHE_DIR > /dev/null 2>&1; echo \"$LOTAR_TICKET_ID $?\" >> '{}'; echo \"$LOTAR_TICKET_ID $w\" >> '{}'; while [ ! -f '{}' ] && {}; do sleep 0.05; done",
        common::FIND_AGENT_WORKER_SH,
        root.join("services").display(),
        root.join("jobs").display(),
        root.join("release").display(),
        common::while_this_test_runs()
    );
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: TEST\nagents:\n  slow:\n    runner: command\n    command: sh\n    args: ['-c', {}]\n",
            serde_json::to_string(&script).unwrap()
        ),
    )
    .unwrap();
    let setup = Setup { fixtures, root, lotar };
    for title in ["first", "second"] {
        setup.run(From::Terminal, &["add", title]);
    }
    setup
}

impl Setup {
    fn run(&self, from: From, args: &[&str]) -> String {
        self.output(from, args).0
    }

    /// The command's stdout and stderr.
    fn output(&self, from: From, args: &[&str]) -> (String, String) {
        let mut cmd = Command::new("/usr/sbin/taskpolicy");
        // Without `-b` the command keeps the test's own class.
        if from == From::Background {
            cmd.arg("-b");
        } else {
            cmd = Command::new("/usr/bin/env");
        }
        if from == From::EndedSession {
            const TASK_BOOTSTRAP_PORT: i32 = 4;
            // SAFETY: both are plain kernel calls, safe between fork and exec.
            unsafe {
                std::os::unix::process::CommandExt::pre_exec(&mut cmd, || match task_set_special_port(task_self_trap(), TASK_BOOTSTRAP_PORT, 0) {
                    0 => Ok(()),
                    code => Err(std::io::Error::other(format!("task_set_special_port: {code}"))),
                });
            }
        }
        let out = cmd
            .arg(&self.lotar)
            .args(args)
            .current_dir(&self.root)
            .env_remove("RUST_TEST_THREADS")
            .env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER")
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .env("LOTAR_AGENT_QUEUE_DIR", self.root.join("queue"))
            .env("LOTAR_BINARY_WATCH_INTERVAL_MS", "100")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        (String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
    }

    fn queue(&self) -> serde_json::Value {
        serde_json::from_str(&self.run(From::Terminal, &["--format", "json", "agent", "queue"])).unwrap()
    }

    /// Record this test process as the server of the tasks folder.
    fn record_server(&self) {
        // SAFETY: nextest runs each test in its own process, and no other thread reads the environment here.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", self.root.join("queue")) };
        lotar::services::instance::record_instance(std::slice::from_ref(&self.fixtures.tasks_root), None).unwrap();
    }

    fn jobs(&self) -> Vec<(String, String)> {
        let text = std::fs::read_to_string(self.root.join("jobs")).unwrap_or_default();
        text.lines().map(|line| line.split_once(' ').unwrap()).map(|(ticket, worker)| (ticket.to_string(), worker.to_string())).collect()
    }

    /// Whether macOS's services answered each job, in start order.
    fn services(&self) -> Vec<bool> {
        std::fs::read_to_string(self.root.join("services")).unwrap().lines().map(|line| line.ends_with(" 0")).collect()
    }

    fn wait_for_jobs(&self, count: usize) -> Vec<(String, String)> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let jobs = self.jobs();
            if jobs.len() >= count {
                return jobs;
            }
            assert!(Instant::now() < deadline, "only {jobs:?} of {count} jobs ran; {}", self.queue());
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn finish(&self) {
        std::fs::write(self.root.join("release"), "").unwrap();
        for (_, worker) in self.jobs() {
            common::wait_for_worker_exit(&worker, Duration::from_secs(60));
        }
    }
}

/// Whether `pid` runs in the background class, by `ps`. It shows the priority
/// of the moment, which the kernel raises for an instant now and then (46 for a
/// background process), so the lowest of several looks counts.
fn in_background(pid: &str) -> bool {
    let look = || {
        std::thread::sleep(Duration::from_millis(20));
        let out = Command::new("ps").args(["-o", "pri=", "-p", pid]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse::<i32>().unwrap()
    };
    (0..20).any(|_| look() <= 4)
}

/// The class is inherited: when the tests themselves run in it, nothing here
/// runs at normal priority.
fn test_runs_in_background() -> bool {
    in_background(&std::process::id().to_string())
}

#[test]
fn a_background_command_leaves_the_worker_to_the_server() {
    assert!(!test_runs_in_background(), "run this test at normal priority, not from a process in macOS's background class");
    let setup = setup();
    setup.record_server();
    setup.run(From::Background, &["agent", "run", "TEST-1", "go", "--agent", "slow"]);
    let resumed: serde_json::Value = serde_json::from_str(&setup.run(From::Background, &["--format", "json", "agent", "queue", "resume"])).unwrap();
    assert_eq!(resumed["started_by_server"], std::process::id(), "{resumed}");
    assert_eq!(resumed["started"], false, "{resumed}");
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(setup.jobs(), [], "the background worker took the queue");
    assert_eq!(setup.queue()["pending"].as_array().unwrap().len(), 1, "the ticket still waits");

    setup.run(From::Terminal, &["agent", "queue", "resume"]);
    let jobs = setup.wait_for_jobs(1);
    assert!(!in_background(&jobs[0].1), "the worker runs at normal priority: {jobs:?}");
    assert!(setup.queue()["worker_background"].is_null());
    // The background workers that waited end without a job of their own.
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(setup.jobs().len(), 1, "the ticket started once");
    setup.finish();
}

#[test]
fn a_background_worker_hands_its_queue_to_the_servers_worker_after_an_upgrade() {
    assert!(!test_runs_in_background(), "run this test at normal priority, not from a process in macOS's background class");
    let setup = setup();
    // No server: the worker starts in the background class, and the queue says so.
    setup.run(From::Background, &["agent", "run", "TEST-1", "go", "--agent", "slow"]);
    let first = setup.wait_for_jobs(1);
    assert!(in_background(&first[0].1), "{first:?}");
    let queue = setup.queue();
    assert_eq!(queue["worker_background"]["pid"].to_string(), first[0].1, "{queue}");
    let (stdout, stderr) = setup.output(From::Terminal, &["agent", "queue"]);
    let named = format!("Priority: the queue worker (pid {}) runs in macOS's background class", first[0].1);
    assert!(format!("{stdout}{stderr}").contains(&named), "{stdout}{stderr}");

    setup.record_server();
    // TEST-1's running job holds its ticket's second job in the queue over the upgrade.
    setup.run(From::Terminal, &["agent", "run", "TEST-1", "again", "--agent", "slow"]);
    install(&setup.root, "0.2.0");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(setup.queue()["worker_state"], "stopped", "the next worker waits for the server's");

    setup.run(From::Terminal, &["agent", "queue", "resume"]);
    setup.run(From::Terminal, &["agent", "run", "TEST-2", "go", "--agent", "slow"]);
    let jobs = setup.wait_for_jobs(2);
    assert_eq!(jobs[1].0, "TEST-2");
    assert!(!in_background(&jobs[1].1), "the successor runs at normal priority: {jobs:?}");
    std::fs::write(setup.root.join("release"), "").unwrap();
    let jobs = setup.wait_for_jobs(3);
    assert_eq!(jobs[2].1, jobs[1].1, "the handed-on ticket ran once, on the server's worker: {jobs:?}");
    setup.finish();
    assert_eq!(setup.jobs().len(), 3);
}

#[test]
fn a_worker_whose_login_session_ended_hands_its_queue_to_the_next_servers_worker() {
    let setup = setup();
    // The server went with the session: the worker keeps the queue meanwhile.
    setup.run(From::EndedSession, &["agent", "run", "TEST-1", "go", "--agent", "slow"]);
    let first = setup.wait_for_jobs(1);
    assert_eq!(setup.services(), [false]);
    // TEST-1's running job holds its ticket's second job in the queue.
    setup.run(From::Terminal, &["agent", "run", "TEST-1", "again", "--agent", "slow"]);
    assert_eq!(setup.queue()["worker_state"], "active");

    // The server of the next login.
    setup.record_server();
    let deadline = Instant::now() + Duration::from_secs(30);
    while setup.queue()["worker_state"] != "stopped" {
        assert!(Instant::now() < deadline, "the worker kept the queue: {}", setup.queue());
        std::thread::sleep(Duration::from_millis(100));
    }
    setup.run(From::Terminal, &["agent", "queue", "resume"]);
    setup.run(From::Terminal, &["agent", "run", "TEST-2", "go", "--agent", "slow"]);
    let jobs = setup.wait_for_jobs(2);
    assert_eq!(jobs[1].0, "TEST-2");
    assert_ne!(jobs[1].1, first[0].1);
    std::fs::write(setup.root.join("release"), "").unwrap();
    let jobs = setup.wait_for_jobs(3);
    assert_eq!(jobs[2].1, jobs[1].1, "the handed-on ticket ran once, on the server's worker: {jobs:?}");
    assert_eq!(setup.services(), [false, true, true], "the server's worker reaches macOS's services");
    setup.finish();
    assert_eq!(setup.jobs().len(), 3);
}

#[test]
fn a_command_whose_login_session_ended_leaves_the_worker_to_the_server() {
    let setup = setup();
    setup.record_server();
    setup.run(From::EndedSession, &["agent", "run", "TEST-1", "go", "--agent", "slow"]);
    let resumed: serde_json::Value = serde_json::from_str(&setup.run(From::EndedSession, &["--format", "json", "agent", "queue", "resume"])).unwrap();
    assert_eq!(resumed["started_by_server"], std::process::id(), "{resumed}");
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(setup.jobs(), [], "the worker of the ended session took the queue");

    setup.run(From::Terminal, &["agent", "queue", "resume"]);
    setup.wait_for_jobs(1);
    assert_eq!(setup.services(), [true]);
    setup.finish();
}
