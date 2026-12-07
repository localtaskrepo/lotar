//! DEV-797: one merge runs its checks on the machine at a time, under the
//! machine's check lock (DEV-784). Merges in one process already run one
//! after the other; these tests hold the lock the way another process's
//! merge would, on a port of their own, and the merge waits for it, says
//! whose checks it waits for, and runs once the lock is free. A merge agent
//! takes it only while a check runs, through `lotar agent check-lock`, and
//! lotar's merge frees it when it hands off to the agent (DEV-1077).
//! A merge that would wait for the lock as it starts waits queued instead,
//! holding no slot (DEV-1076); one the queue already took (another merge
//! took the lock since) waits in the job.
#![cfg(unix)]

use crate::common::TestFixtures;
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_types::{AgentJobCreateRequest, TaskCreate};
use lotar::services::agent_job_service::{AgentJobService, AgentOrchestratorMode, JobStartMode};
use lotar::services::task_service::TaskService;
use std::fs;
use std::io::Write;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").args(args).current_dir(dir).env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").output().expect("git");
    assert!(output.status.success(), "git {args:?} in {}: {}", dir.display(), String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A repository whose ticket `<project>-1` has a fix on its branch. With
/// `checks`, lotar's merge runs them; the merge agent runs `agent`.
fn repo(project: &str, outside: &Path, checks: Option<&str>, agent: &str) -> TestFixtures {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    git(&root, &["init", "-q"]);
    for (key, value) in [("user.name", "Agent Tests"), ("user.email", "agent-tests@example.com"), ("commit.gpgsign", "false")] {
        git(&root, &["config", key, value]);
    }
    fs::write(root.join("README.md"), "test repo\n").expect("write");
    git(&root, &["add", "README.md"]);
    git(&root, &["commit", "-qm", "Initial commit"]);
    let merge = checks.map(|checks| format!("  merge:\n    checks: [{checks}]\n")).unwrap_or_default();
    fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: {project}\nissue:\n  states: [Todo, Merging, Done]\n  priorities: [Low]\n  types: [Feature]\nagent:\n  worktree:\n    enabled: true\n    dir: '{}'\n{merge}agents:\n  merge:\n    runner: command\n    command: '{agent}'\n",
            outside.join(format!("worktrees-{project}")).display(),
        ),
    )
    .expect("write config");
    let mut storage = fixtures.create_storage();
    let task = TaskService::create(
        &mut storage,
        TaskCreate { title: "Merge me".to_string(), project: Some(project.to_string()), reporter: Some("Agent Tests".to_string()), ..Default::default() },
    )
    .expect("create task");
    let branch = format!("agent/{}", task.id);
    let fix = outside.join(format!("fix-{project}"));
    git(&root, &["worktree", "add", "-q", "-b", &branch, &fix.to_string_lossy()]);
    fs::write(fix.join("feature.txt"), "feature\n").expect("write fix");
    git(&fix, &["add", "feature.txt"]);
    git(&fix, &["commit", "-qm", &format!("{} Merge me", task.id)]);
    fixtures
}

fn start_merge(fixtures: &TestFixtures, ticket: &str) -> String {
    start_merge_with(fixtures, ticket, JobStartMode::RespectLimits)
}

/// A merge the queue took before another merge took the lock: it starts
/// at once and waits for the lock in the job.
fn start_taken_merge(fixtures: &TestFixtures, ticket: &str) -> String {
    start_merge_with(fixtures, ticket, JobStartMode::Immediate)
}

fn start_merge_with(fixtures: &TestFixtures, ticket: &str, mode: JobStartMode) -> String {
    AgentJobService::start_job_with_tasks_dir_mode(
        AgentJobCreateRequest { ticket_id: ticket.to_string(), prompt: "Merge the ticket".to_string(), agent: Some("merge".to_string()), ..Default::default() },
        &fixtures.tasks_root,
        mode,
    )
    .expect("start merge job")
    .id
}

fn progress(job: &str) -> Vec<String> {
    AgentJobService::events_for(job).into_iter().filter(|event| event.kind == "agent_job_progress").filter_map(|event| event.message).collect()
}

/// The job's status once it ended and its worker settled, and its progress
/// lines. The worker still writes the ticket after the status ends (its end
/// automation); a fixture dropped before then gets its `.tasks` recreated in
/// the test's temp folder (DEV-982).
fn wait_for_end(job: &str) -> (String, Vec<String>) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let status = AgentJobService::get_job(job).map(|job| job.status).unwrap_or_default();
        if matches!(status.as_str(), "completed" | "failed" | "cancelled") && AgentJobService::job_settled(job) {
            return (status, progress(job));
        }
        assert!(Instant::now() < deadline, "the merge job {job} didn't end: {status}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The test's own check lock: a free port, set for lotar, and no lock held
/// by the run that started the tests. One core (DEV-1078): the lock takes
/// the port after it too, so both must be free. They come from below the
/// OSes' ephemeral ranges (Linux 32768+, macOS 49152+), where no outgoing
/// connection takes the second one while the test runs.
struct TestLock {
    port: u16,
    _env: (EnvVarGuard, EnvVarGuard, EnvVarGuard),
}

fn test_lock() -> TestLock {
    static PICKS: AtomicU32 = AtomicU32::new(0);
    let free = |port: u16| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok();
    let port = (0..200)
        .find_map(|_| {
            let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.subsec_nanos()).unwrap_or_default()
                ^ std::process::id().rotate_left(16)
                ^ PICKS.fetch_add(0x9E37_79B9, Ordering::Relaxed);
            let block = u16::try_from(seed.wrapping_mul(2_654_435_761) % 3_000).expect("a block");
            let port = 20_001 + block * 4;
            (free(port) && free(port + 1)).then_some(port)
        })
        .expect("a free port and the one after it");
    let env = (
        EnvVarGuard::set("LOTAR_CHECK_LOCK_PORT", &port.to_string()),
        EnvVarGuard::clear("LOTAR_CHECK_LOCK_HELD"),
        EnvVarGuard::set("LOTAR_CHECK_LOCK_CORES", "1"),
    );
    TestLock { port, _env: env }
}

/// Another merge's lock, as its process holds it: dropping it frees it.
struct OtherHolder {
    stop: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

impl Drop for OtherHolder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(server) = self.server.take() {
            server.join().expect("holder");
        }
    }
}

fn hold_lock(port: u16, holder: &'static str) -> OtherHolder {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).expect("the lock is free");
    listener.set_nonblocking(true).expect("nonblocking");
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let server = std::thread::spawn(move || {
        while !stopped.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = writeln!(stream, "{holder}");
                }
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    });
    OtherHolder { stop, server: Some(server) }
}

fn is_held(port: u16) -> bool {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err()
}

/// The job's line that it waits for the lock, once it says it.
fn wait_for_the_lock(job: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(line) = progress(job).into_iter().find(|line| line.starts_with("Waiting for the machine's check lock")) {
            return line;
        }
        let status = AgentJobService::get_job(job).map(|job| job.status).unwrap_or_default();
        assert!(Instant::now() < deadline && !matches!(status.as_str(), "completed" | "failed" | "cancelled"), "the merge didn't wait: {status}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_for_file(job: &str, path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !path.exists() {
        assert!(Instant::now() < deadline, "{} wasn't written: {:?}", path.display(), AgentJobService::events_for(job));
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(100));
    fs::read_to_string(path).expect("read")
}

fn comments(fixtures: &TestFixtures) -> Vec<String> {
    TaskService::get(&fixtures.create_storage(), "ONE-1", None).expect("ticket").comments.into_iter().map(|comment| comment.text).collect()
}

/// A merge agent that writes to `log` whether it is told the lock is held,
/// holds on a moment so the test sees the lock's state, and fails.
fn recording_agent(outside: &Path, log: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let agent = outside.join("merge-agent.sh");
    fs::write(&agent, format!("#!/bin/sh\necho held=$LOTAR_CHECK_LOCK_HELD >> '{}'\nsleep 1\nexit 9\n", log.display())).expect("write agent");
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).expect("chmod agent");
    agent.display().to_string()
}

/// Tests that set up a Git repository; the gitless nextest profile skips them (DEV-981).
mod git_required {
    use super::*;

    #[test]
    fn lotars_merge_waits_for_another_merges_checks() {
        crate::common::require_git();
        AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
        let lock = test_lock();
        let outside = tempfile::tempdir().expect("tempdir");
        let log = outside.path().join("ran.log");
        let fixtures = repo("ONE", outside.path(), Some(&format!("\"echo checks >> {}\"", log.display())), "exit 9");
        let other = hold_lock(lock.port, "OTHER-9's merge checks (pid 1), since 10:00 UTC");

        let job = start_taken_merge(&fixtures, "ONE-1");
        let waiting = wait_for_the_lock(&job);
        assert!(
            waiting.ends_with("held by OTHER-9's merge checks (pid 1), since 10:00 UTC; next in line"),
            "it names the merge it waits for and its place in line: {waiting}"
        );
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!log.exists(), "it ran its checks while the other merge held the lock");
        assert_eq!(AgentJobService::get_job(&job).map(|job| job.status).as_deref(), Some("running"), "a waiting merge runs");

        drop(other);
        let (status, progress) = wait_for_end(&job);
        assert_eq!(status, "completed", "{progress:?}");
        assert_eq!(fs::read_to_string(&log).expect("the checks ran"), "checks\n");
        assert!(
            comments(&fixtures).iter().any(|text| text.contains("for the machine's check lock, held by OTHER-9's merge checks")),
            "the merge's comment says whom it waited for"
        );
        assert!(!is_held(lock.port), "the merge freed the lock");
    }

    /// DEV-1077: a merge agent reads and edits without the lock, also while
    /// another merge's checks hold it, and its rerun of a check waits for the
    /// lock through `lotar agent check-lock`, runs in it and frees it.
    #[test]
    fn a_merge_agent_edits_without_the_lock_and_waits_for_it_before_its_rerun() {
        use std::os::unix::fs::PermissionsExt;
        crate::common::require_git();
        AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
        let lock = test_lock();
        let outside = tempfile::tempdir().expect("tempdir");
        let log = outside.path().join("agent.log");
        let agent = outside.path().join("merge-agent.sh");
        let fixtures = repo("ONE", outside.path(), None, &agent.display().to_string());
        fs::write(
            &agent,
            format!(
                "#!/bin/sh\necho edit held=$LOTAR_CHECK_LOCK_HELD >> '{log}'\n'{lotar}' agent check-lock -- sh -c 'echo check held=$LOTAR_CHECK_LOCK_HELD >> \"{log}\"; exit 4'\necho check exit=$? >> '{log}'\nexit 9\n",
                log = log.display(),
                lotar = crate::common::lotar_bin().display()
            ),
        )
        .expect("write agent");
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).expect("chmod agent");
        let other = hold_lock(lock.port, "OTHER-9's merge checks (pid 1), since 10:00 UTC");

        let job = start_taken_merge(&fixtures, "ONE-1");
        assert_eq!(wait_for_file(&job, &log), "edit held=\n", "the merge agent started and edits without the lock");
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(fs::read_to_string(&log).expect("read"), "edit held=\n", "its check ran while another merge held the lock");

        drop(other);
        let (status, progress) = wait_for_end(&job);
        assert_eq!(status, "failed", "the merge agent ran (`exit 9`): {progress:?}");
        assert_eq!(
            fs::read_to_string(&log).expect("read"),
            "edit held=\ncheck held=1\ncheck exit=4\n",
            "the check ran in the lock, told so, and `check-lock` exited with its exit code"
        );
        assert!(
            progress.iter().any(|line| line.ends_with("held by OTHER-9's merge checks (pid 1), since 10:00 UTC; next in line")),
            "`check-lock` says whom the check waits for, in the job's log: {progress:?}"
        );
        assert!(!is_held(lock.port), "the check freed the lock");
    }

    /// A `wait: true` rule on `event` that the test holds open: it touches
    /// `rule.started`, waits for `rule.release` (30 s at most, so a failed test
    /// doesn't leave it running), then touches `rule.done`.
    fn slow_end_rule(fixtures: &TestFixtures, outside: &Path, event: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let (started, release, done) = (outside.join("rule.started"), outside.join("rule.release"), outside.join("rule.done"));
        fs::write(
            fixtures.tasks_root.join("automation.yml"),
            format!(
                "automation:\n  rules:\n    - name: Slow wrap-up\n      on:\n        {event}:\n          run:\n            command: sh\n            args: ['-c', 'touch \"{}\"; i=0; while [ ! -e \"{}\" ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); done; touch \"{}\"']\n            wait: true\n",
                started.display(),
                release.display(),
                done.display()
            ),
        )
        .expect("write automation");
        (started, release, done)
    }

    /// While the job's end rule waits, the lock is free; then the rule ends.
    fn assert_free_while_the_end_rule_waits(
        job: &str,
        port: u16,
        status: &str,
        (started, release, done): (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf),
    ) {
        wait_for_file(job, &started);
        assert_eq!(AgentJobService::get_job(job).map(|job| job.status).as_deref(), Some(status), "{:?}", progress(job));
        // The rule waits for the test: a lock held through it stays held.
        let deadline = Instant::now() + Duration::from_secs(10);
        while is_held(port) {
            assert!(Instant::now() < deadline, "the lock stayed held while the job's end rule ran");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!done.exists(), "the end rule is still waiting");
        fs::write(&release, "").expect("release the rule");
        wait_for_file(job, &done);
    }

    /// DEV-967: a job that fails before its merge agent runs frees the lock
    /// before its end rules run: lotar's merge freed it at its hand-off (DEV-1077). The check fails,
    /// and its rerun also breaks the ticket's worktree and the worktree folder,
    /// so the merge agent's worktree setup fails.
    #[test]
    fn a_merge_that_fails_before_its_agent_runs_frees_the_lock_before_its_end_rules_run() {
        crate::common::require_git();
        AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
        let lock = test_lock();
        let outside = tempfile::tempdir().expect("tempdir");
        let (first, fix, worktrees) = (outside.path().join("first-run"), outside.path().join("fix-ONE"), outside.path().join("worktrees-ONE"));
        let checks = format!(
            "\"if [ -e '{first}' ]; then git worktree remove --force '{fix}'; rm -rf '{worktrees}'; touch '{worktrees}'; else touch '{first}'; fi; exit 1\"",
            first = first.display(),
            fix = fix.display(),
            worktrees = worktrees.display()
        );
        let fixtures = repo("ONE", outside.path(), Some(&checks), "exit 9");
        let rule = slow_end_rule(&fixtures, outside.path(), "job_failed");

        let job = start_merge(&fixtures, "ONE-1");
        assert_free_while_the_end_rule_waits(&job, lock.port, "failed", rule);
        assert!(
            comments(&fixtures).iter().any(|text| text.contains("failed, and again when rerun")),
            "lotar's merge handed off from its checks, with the lock"
        );
        let failure = AgentJobService::events_for(&job).into_iter().find(|event| event.kind == "agent_job_failed").and_then(|event| event.message);
        assert!(failure.as_deref().is_some_and(|why| why.starts_with("Worktree setup failed")), "the merge agent's worktree setup failed: {failure:?}");
    }

    /// DEV-1077: a check that fails twice hands off and frees the lock: the
    /// next merge's checks run while the merge agent reads and edits, and the
    /// agent isn't told the lock is held.
    #[test]
    fn a_hand_off_from_the_checks_frees_the_lock_for_the_next_merge() {
        crate::common::require_git();
        AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
        let lock = test_lock();
        let outside = tempfile::tempdir().expect("tempdir");
        let log = outside.path().join("agent.log");
        let fixtures = repo("ONE", outside.path(), Some("'exit 1'"), &recording_agent(outside.path(), &log));

        let job = start_merge(&fixtures, "ONE-1");
        assert_eq!(wait_for_file(&job, &log), "held=\n");
        assert!(!is_held(lock.port), "the lock is free while the merge agent runs");
        let (status, progress) = wait_for_end(&job);
        assert_eq!(status, "failed", "{progress:?}");
        assert!(comments(&fixtures).iter().any(|text| text.contains("failed, and again when rerun")), "lotar's merge handed off from its checks");
    }

    /// DEV-1076: a merge that would wait for the lock as it starts waits
    /// queued, holding no slot, and its wait names the lock and its holder.
    /// It starts once the lock is free, and takes it without waiting.
    #[test]
    fn a_merge_waits_queued_while_another_merge_holds_the_lock() {
        crate::common::require_git();
        AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
        let lock = test_lock();
        let outside = tempfile::tempdir().expect("tempdir");
        let log = outside.path().join("ran.log");
        let fixtures = repo("ONE", outside.path(), Some(&format!("\"echo checks >> {}\"", log.display())), "exit 9");
        let other = hold_lock(lock.port, "OTHER-7's merge checks (pid 1), since 10:00 UTC");

        let job = start_merge(&fixtures, "ONE-1");
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(AgentJobService::get_job(&job).map(|job| job.status).as_deref(), Some("queued"), "{:?}", progress(&job));
        assert_eq!(AgentJobService::queue_stats().running, 0, "the waiting merge holds no slot");
        let reason = AgentJobService::waiting_reason(&job).unwrap_or_default();
        assert_eq!(reason, "it is waiting for the machine's check lock, held by OTHER-7's merge checks (pid 1), since 10:00 UTC");
        assert!(!log.exists(), "it ran its checks while the other merge held the lock");

        drop(other);
        let (status, progress) = wait_for_end(&job);
        assert_eq!(status, "completed", "{progress:?}");
        assert_eq!(fs::read_to_string(&log).expect("the checks ran"), "checks\n");
        assert!(!progress.iter().any(|line| line.starts_with("Waiting for the machine's check lock")), "it took the free lock: {progress:?}");
        assert!(!is_held(lock.port), "the merge freed the lock");
    }

    /// `lotar agent cancel` from another process writes a cancel request; the
    /// waiting merge reads it, ends its wait and runs no checks.
    #[test]
    fn a_cancel_from_another_process_ends_the_wait() {
        crate::common::require_git();
        AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
        let lock = test_lock();
        let outside = tempfile::tempdir().expect("tempdir");
        let log = outside.path().join("ran.log");
        let fixtures = repo("ONE", outside.path(), Some(&format!("\"echo checks >> {}\"", log.display())), "exit 9");
        let other = hold_lock(lock.port, "OTHER-8's merge checks (pid 1), since 10:00 UTC");

        let job = start_taken_merge(&fixtures, "ONE-1");
        wait_for_the_lock(&job);
        assert!(lotar::services::agent_active_jobs::request_cancel(&fixtures.tasks_root, &job), "other processes see the waiting merge");
        let (status, progress) = wait_for_end(&job);
        assert_eq!(status, "cancelled", "{progress:?}");
        let deadline = Instant::now() + Duration::from_secs(10);
        while lotar::services::agent_active_jobs::find(&fixtures.tasks_root, &job).is_some() {
            assert!(Instant::now() < deadline, "the cancelled merge stays listed for other processes");
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(other);
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!log.exists(), "the cancelled merge ran its checks");
    }
}

/// Guards DEV-890's default: the tests' merges never wait for the machine's
/// real check lock, also in a plain `cargo nextest run` that the
/// repository's runner didn't start, because another worktree's full suite
/// holds it for many minutes (`reset_lotar_test_environment` sets it).
#[test]
fn the_tests_never_wait_for_the_machines_check_lock() {
    assert_eq!(std::env::var("LOTAR_CHECK_LOCK_HELD").as_deref(), Ok("1"), "the test process starts as if it held the lock");
}
