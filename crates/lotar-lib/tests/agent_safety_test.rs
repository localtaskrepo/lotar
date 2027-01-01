#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::env_mutex::EnvVarGuard;
use common::git::{git, git_with};
use lotar::api_types::{AgentJobCreateRequest, TaskCreate, TaskUpdate};
use lotar::services::agent_job_service::AgentJobService;
use lotar::services::agent_queue_service::AgentQueueService;
use lotar::services::task_service::{TaskService, TaskUpdateContext};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

fn setup(body: &str, worktree: bool) -> (TestFixtures, String) {
    let fixture = TestFixtures::new();
    let root = fixture.get_temp_path();
    let script = root.join("runner.sh");
    fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    fixture.create_config_in_dir(&fixture.tasks_root, &format!(
        "default:\n  project: SAFE\nissue:\n  states: [Todo, Done]\nagent:\n  worktree:\n    enabled: {worktree}\n    dir: '{}'\n    max_parallel_jobs: 1\n    cleanup_on_done: true\n    cleanup_delete_branches: true\nagents:\n  safety:\n    runner: command\n    command: '{}'\n",
        root.join("worktrees").display(), script.display()
    ));
    let task = TaskService::create(
        &mut fixture.create_storage(),
        TaskCreate { title: "Safety regression".into(), project: Some("SAFE".into()), ..Default::default() },
    )
    .unwrap();
    if worktree {
        git(root, &["init", "-b", "main"]);
        git(root, &["config", "user.name", "Safety Tests"]);
        git(root, &["config", "user.email", "safety@example.invalid"]);
        git(root, &["config", "commit.gpgsign", "false"]);
        git(root, &["add", "."]);
        git(root, &["commit", "-m", "Test fixture"]);
    }
    (fixture, task.id)
}

fn request(ticket: &str) -> AgentJobCreateRequest {
    AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "Run safety regression".into(), agent: Some("safety".into()), runner: None, ..Default::default() }
}

/// Waits for something the test sets off. The deadline only stops a hang:
/// at a load average of 30 a single wait took over 15 s (DEV-753).
fn wait_until(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for agent");
        sleep(Duration::from_millis(25));
    }
}

fn wait_idle() {
    wait_until(|| {
        let stats = AgentJobService::queue_stats();
        stats.running == 0 && stats.queued == 0
    });
}

/// The queue's folder, for jobs that wait there until [`run_queue`].
fn hold_queue(fixture: &TestFixtures) -> [EnvVarGuard; 2] {
    let queue = fixture.get_temp_path().join("queue");
    [EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", queue.to_str().unwrap()), EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1")]
}

/// Ends the running jobs, then runs the one that waited for their slot.
fn run_queue(fixture: &TestFixtures) {
    wait_idle();
    AgentQueueService::run_worker(&fixture.tasks_root).unwrap();
    wait_idle();
}

fn worker_command(fixture: &TestFixtures, ticket: &str) -> Command {
    let queue_root = fixture.get_temp_path().join("queue");
    let queue_dir = queue_root.join("agent-queue");
    fs::create_dir_all(&queue_dir).unwrap();
    // The queue is keyed by the canonical tasks dir (DEV-887).
    let hash = blake3::hash(fixture.tasks_root.canonicalize().unwrap().to_string_lossy().as_bytes()).to_hex();
    fs::write(
        queue_dir.join(format!("queue-{hash}.json")),
        serde_json::to_vec(&serde_json::json!({
            "version": 1, "tasks_dir": fixture.tasks_root, "updated_at": "now",
            "pending": [{"ticket_id": ticket, "agent": "safety", "prompt": "run", "queued_at": "now", "attempts": 0}]
        }))
        .unwrap(),
    )
    .unwrap();
    let mut worker = Command::new(crate::common::lotar_bin());
    worker
        .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap(), "agent", "worker"])
        .env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_AGENT_QUEUE_DIR", &queue_root)
        .current_dir(fixture.get_temp_path())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    worker
}

fn wait_worker(mut worker: std::process::Child) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = worker.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        if Instant::now() >= deadline {
            worker.kill().unwrap();
            worker.wait().unwrap();
            panic!("worker did not exit after draining jobs");
        }
        sleep(Duration::from_millis(25));
    }
}

#[test]
fn worker_process_waits_for_runner_and_finalization() {
    let (fixture, ticket) = setup("sleep 1\nprintf finished > \"$LOTAR_TASKS_DIR/../completed-marker\"", false);
    wait_worker(worker_command(&fixture, &ticket).spawn().unwrap());
    assert_eq!(fs::read_to_string(fixture.get_temp_path().join("completed-marker")).unwrap(), "finished");
    let config = lotar::config::resolution::config_for_project(&fixture.tasks_root, Some("SAFE")).unwrap();
    let context = lotar::services::agent_context_service::AgentContextService::load(&fixture.tasks_root, &config, &ticket).unwrap().unwrap();
    assert!(context.messages.iter().any(|message| message.role == "user" && message.content == "run"), "worker must await context persistence");
}

/// A worker started from a shell with a short PATH (an agent's `lotar`
/// call) still runs its jobs with the login shell's PATH (DEV-731).
#[test]
fn worker_started_with_short_path_runs_jobs_with_login_path() {
    let (fixture, ticket) = setup("lotar-login-probe", false);
    let root = fixture.get_temp_path();
    let bin = root.join("login-bin");
    fs::create_dir_all(&bin).unwrap();
    let probe = bin.join("lotar-login-probe");
    fs::write(&probe, "#!/bin/sh\nprintf found > \"$LOTAR_TASKS_DIR/../probe-marker\"\n").unwrap();
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).unwrap();
    // A login shell whose profile prints a greeting and adds `login-bin`.
    let shell = root.join("login-shell");
    fs::write(&shell, format!("#!/bin/sh\necho 'Welcome'\nPATH=\"{}:$PATH\" exec /bin/sh \"$2\" \"$3\"\n", bin.display())).unwrap();
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
    let mut worker = worker_command(&fixture, &ticket);
    worker.env("PATH", "/usr/bin:/bin").env("SHELL", &shell);
    wait_worker(worker.spawn().unwrap());
    assert_eq!(fs::read_to_string(root.join("probe-marker")).unwrap(), "found");
}

/// A login shell whose profile leaves a background process holding its
/// stdout doesn't hang the worker: after 5 s it keeps its own PATH (DEV-745).
#[test]
fn worker_keeps_its_path_when_login_shell_output_stays_open() {
    let (fixture, ticket) = setup("printf '%s' \"$PATH\" > \"$LOTAR_TASKS_DIR/../path-marker\"", false);
    let root = fixture.get_temp_path();
    let shell = root.join("login-shell");
    fs::write(&shell, "#!/bin/sh\nsleep 30 &\nPATH=\"/login-only:$PATH\" exec /bin/sh \"$2\" \"$3\"\n").unwrap();
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o755)).unwrap();
    let mut worker = worker_command(&fixture, &ticket);
    worker.env("PATH", "/usr/bin:/bin").env("SHELL", &shell);
    let started = Instant::now();
    wait_worker(worker.spawn().unwrap());
    assert!(started.elapsed() < Duration::from_secs(12), "worker took {:?}", started.elapsed());
    let path = fs::read_to_string(root.join("path-marker")).unwrap();
    assert!(path.ends_with(":/usr/bin:/bin") && !path.contains("/login-only"), "job PATH {path}");
}

/// Sets the soft limit on the user's processes and returns the one before.
#[cfg(target_vendor = "apple")]
fn set_process_limit(soft: libc::rlim_t) -> libc::rlim_t {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: both calls only use the struct above, which outlives them.
    unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_NPROC, &raw mut limit), 0);
        let before = std::mem::replace(&mut limit.rlim_cur, soft);
        assert_eq!(libc::setrlimit(libc::RLIMIT_NPROC, &raw const limit), 0);
        before
    }
}

/// DEV-2486: at the user's process limit every git of the worktree setup
/// failed with os error 35, and so did the job. macOS only: Linux counts
/// threads too, so the job's own thread couldn't start.
#[cfg(target_vendor = "apple")]
#[test]
fn a_job_waits_for_a_free_process_to_set_up_its_worktree() {
    common::require_git();
    let (fixture, ticket) = setup("touch \"$LOTAR_TASKS_DIR/../executed\"", true);
    let before = set_process_limit(1);
    let refused = Command::new("true").spawn().map(|_| ()).unwrap_err();
    let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
    sleep(Duration::from_secs(2));
    let waiting = AgentJobService::get_job(&job.id).unwrap();
    set_process_limit(before);
    wait_idle();
    assert_eq!(refused.raw_os_error(), Some(libc::EAGAIN));
    assert_ne!(waiting.status, "failed", "{:?}", waiting.last_message);
    let job = AgentJobService::get_job(&job.id).unwrap();
    assert_eq!(job.status, "completed", "{:?}", job.last_message);
    assert!(fixture.get_temp_path().join("executed").exists());
}

#[test]
fn enabled_worktree_without_repository_fails_closed() {
    let (fixture, ticket) = setup("touch \"$LOTAR_TASKS_DIR/../executed-in-main\"", false);
    let path = fixture.tasks_root.join("config.yml");
    let mut config: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    config["agent"]["worktree"]["enabled"] = true.into();
    fs::write(path, serde_yaml_ng::to_string(&config).unwrap()).unwrap();
    let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
    wait_idle();
    let job = AgentJobService::get_job(&job.id).unwrap();
    assert_eq!(job.status, "failed");
    assert!(job.last_message.unwrap().contains("Worktree setup failed"));
    assert!(!fixture.get_temp_path().join("executed-in-main").exists());
}

#[test]
fn terminal_cancellation_preserves_history_and_other_running_slot() {
    let (fixture, ticket) = setup(
        &format!(
            "if [ -f \"$LOTAR_TASKS_DIR/../block\" ]; then while [ ! -f \"$LOTAR_TASKS_DIR/../release\" ] && {}; do sleep 0.05; done; fi",
            common::while_this_test_runs()
        ),
        false,
    );
    let terminal = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
    wait_idle();
    let terminal = AgentJobService::get_job(&terminal.id).unwrap();
    assert_eq!(terminal.status, "completed");
    fs::write(fixture.get_temp_path().join("block"), "").unwrap();
    let running = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
    wait_until(|| AgentJobService::get_job(&running.id).unwrap().status == "running");
    let events = AgentJobService::events_for(&terminal.id).len();
    let cancelled = AgentJobService::cancel_job(&terminal.id).unwrap().unwrap();
    assert_eq!(serde_json::to_value(cancelled).unwrap(), serde_json::to_value(terminal.clone()).unwrap());
    assert_eq!(AgentJobService::events_for(&terminal.id).len(), events);
    assert_eq!(AgentJobService::queue_stats().running, 1);
    assert!(AgentJobService::has_active_job(&ticket));
    let second = TaskService::create(
        &mut fixture.create_storage(),
        TaskCreate { title: "Queued cancellation".into(), project: Some("SAFE".into()), ..Default::default() },
    )
    .unwrap();
    let queued = AgentJobService::start_job_with_tasks_dir(request(&second.id), &fixture.tasks_root).unwrap();
    assert_eq!(AgentJobService::queue_stats().queued, 1);
    AgentJobService::cancel_job(&queued.id).unwrap();
    assert_eq!(AgentJobService::queue_stats().queued, 0);
    assert_eq!(AgentJobService::queue_stats().running, 1);
    assert!(!AgentJobService::has_active_job(&second.id));
    AgentJobService::cancel_job(&running.id).unwrap();
    AgentJobService::cancel_job(&running.id).unwrap();
    wait_idle();
    assert_eq!(AgentJobService::get_job(&running.id).unwrap().status, "cancelled");
}

#[test]
fn failed_terminal_cancellation_and_dispatch_races_preserve_slots() {
    let (fixture, ticket) = setup("exit 1", false);
    let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
    wait_idle();
    let failed = AgentJobService::get_job(&job.id).unwrap();
    assert_eq!(failed.status, "failed");
    assert_eq!(serde_json::to_value(AgentJobService::cancel_job(&job.id).unwrap().unwrap()).unwrap(), serde_json::to_value(failed).unwrap());
    fs::write(fixture.get_temp_path().join("runner.sh"), "#!/bin/sh\nsleep 10\n").unwrap();
    for _ in 0..20 {
        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        AgentJobService::cancel_job(&job.id).unwrap();
        wait_idle();
        assert_eq!(AgentJobService::get_job(&job.id).unwrap().status, "cancelled");
        assert!(!AgentJobService::has_active_job(&ticket));
    }
}

fn cleanup_command(fixture: &TestFixtures) -> Command {
    let mut command = Command::new(crate::common::lotar_bin());
    command
        .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap(), "agent", "worktree", "cleanup", "--delete-branches"])
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .current_dir(fixture.get_temp_path());
    command
}

fn cleanup(fixture: &TestFixtures) -> std::process::Output {
    cleanup_command(fixture).output().unwrap()
}

#[test]
fn repository_env_sanitizer_removes_inherited_and_explicit_overrides_only() {
    let fixture = TestFixtures::new();
    let _dir = common::env_mutex::EnvVarGuard::set("GIT_DIR", "inherited-repository");
    let _config = common::env_mutex::EnvVarGuard::set("GIT_CONFIG_PARAMETERS", "'core.worktree=other'");
    let mut command = Command::new("sh");
    command.current_dir(fixture.get_temp_path()).args(["-c", r#"
        test -z "${GIT_DIR+x}${GIT_WORK_TREE+x}${GIT_COMMON_DIR+x}${GIT_INDEX_FILE+x}${GIT_CONFIG_PARAMETERS+x}${GIT_CONFIG_COUNT+x}${GIT_CONFIG_KEY_0+x}${GIT_CONFIG_VALUE_0+x}" &&
        test "$GIT_AUTHOR_NAME" = "Safety Author" && test "$GIT_COMMITTER_EMAIL" = "safety@example.invalid" &&
        test "$GIT_SSH_COMMAND" = "test-ssh" && test "$GIT_ASKPASS" = "test-askpass"
    "#]).envs([
        ("GIT_WORK_TREE", "profile-worktree"), ("GIT_COMMON_DIR", "profile-common"),
        ("GIT_INDEX_FILE", "profile-index"), ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "core.worktree"), ("GIT_CONFIG_VALUE_0", "profile-worktree"),
        ("GIT_AUTHOR_NAME", "Safety Author"), ("GIT_COMMITTER_EMAIL", "safety@example.invalid"),
        ("GIT_SSH_COMMAND", "test-ssh"), ("GIT_ASKPASS", "test-askpass"),
    ]);
    lotar::utils::git::clear_repository_env(&mut command);
    assert!(command.status().unwrap().success());
}

#[test]
fn worker_persists_trailing_stderr_before_exit_and_summary() {
    // About 100 KiB, more than a pipe buffer holds, so output is still
    // unread when the runner exits. Each line is one log event: few long
    // lines keep the run short on a busy machine (DEV-358).
    let (fixture, ticket) = setup(
        "i=0; while [ $i -lt 100 ]; do printf 'stderr-burst-%04d-%0980d\\n' \"$i\" 0 >&2; i=$((i + 1)); done\nprintf 'unique-trailing-stderr-sentinel\\n' >&2",
        false,
    );
    let path = fixture.tasks_root.join("config.yml");
    let mut config: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    config["agent"]["logs_dir"] = "agent-logs".into();
    fs::write(&path, serde_yaml_ng::to_string(&config).unwrap()).unwrap();
    wait_worker(worker_command(&fixture, &ticket).spawn().unwrap());
    let logs = lotar::services::agent_log_service::AgentLogService::list_logs(fixture.get_temp_path(), "agent-logs").unwrap();
    assert_eq!(logs.len(), 1);
    let events = lotar::services::agent_log_service::AgentLogService::load_events(fixture.get_temp_path(), "agent-logs", &logs[0]).unwrap();
    let sentinel =
        events.iter().position(|event| event.message.as_deref() == Some("unique-trailing-stderr-sentinel")).expect("trailing stderr must be persisted");
    let completed = events.iter().position(|event| event.kind == "agent_job_completed").unwrap();
    assert!(sentinel < completed, "all output must precede completion");
    let status = lotar::services::agent_log_service::AgentLogService::load_status(fixture.get_temp_path(), "agent-logs", &logs[0]).unwrap().unwrap();
    assert_eq!(status.summary.as_deref(), Some("unique-trailing-stderr-sentinel"));
}

#[test]
fn inherited_output_streams_do_not_hold_job_open_after_parent_exit() {
    let (fixture, ticket) = setup("sleep 20 &\nprintf '%s' \"$!\" > \"$LOTAR_TASKS_DIR/../descendant-pid\"\nprintf 'parent-finished\\n' >&2", false);
    struct DescendantGuard(std::path::PathBuf);
    impl Drop for DescendantGuard {
        fn drop(&mut self) {
            if let Ok(raw) = fs::read_to_string(&self.0)
                && let Ok(pid) = raw.parse::<i32>()
            {
                // This PID is produced only by this test's isolated runner.
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
    }
    let _descendant = DescendantGuard(fixture.get_temp_path().join("descendant-pid"));
    let started = Instant::now();
    let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
    wait_idle();
    assert!(started.elapsed() < Duration::from_secs(10), "reader waited for surviving descendant EOF");
    let job = AgentJobService::get_job(&job.id).unwrap();
    assert_eq!(job.status, "completed");
    assert_eq!(job.summary.as_deref(), Some("parent-finished"));
}

#[test]
fn dispatched_cancellation_hands_off_once_after_teardown() {
    use lotar::services::agent_job_service::AgentOrchestratorMode;
    AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
    let (fixture, ticket) = setup(
        &format!(
            "printf '%s' \"$$\" > \"$LOTAR_TASKS_DIR/../old-pid\"\nprintf 'old-context\\n' >&2\nwhile {}; do sleep 1; done",
            common::while_this_test_runs()
        ),
        false,
    );
    let _queue = hold_queue(&fixture);
    let replacement = fixture.get_temp_path().join("replacement.sh");
    fs::write(&replacement, "#!/bin/sh\nif kill -0 \"$(cat \"$LOTAR_TASKS_DIR/../old-pid\")\" 2>/dev/null; then exit 9; fi\nprintf replacement >> \"$LOTAR_TASKS_DIR/../replacement-count\"\n").unwrap();
    fs::set_permissions(&replacement, fs::Permissions::from_mode(0o755)).unwrap();
    let path = fixture.tasks_root.join("config.yml");
    let mut config: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    config["agents"]["replacement"] = config["agents"]["safety"].clone();
    config["agents"]["replacement"]["command"] = replacement.to_str().unwrap().into();
    fs::write(path, serde_yaml_ng::to_string(&config).unwrap()).unwrap();
    lotar::services::automation_service::AutomationService::set(&fixture.tasks_root, None,
        "automation:\n  rules:\n    - name: Cancellation handoff\n      when:\n        assignee: '@safety'\n      on:\n        job_cancelled:\n          set:\n            assignee: '@replacement'\n          comment: cancellation-handoff-once\n").unwrap();
    let mut storage = fixture.create_storage();
    TaskService::update(&mut storage, &ticket, lotar::api_types::TaskUpdate { assignee: Some("@safety".into()), ..Default::default() }).unwrap();
    let old = AgentJobService::list_jobs().into_iter().find(|job| job.ticket_id == ticket).unwrap();
    wait_until(|| fixture.get_temp_path().join("old-pid").exists());
    AgentJobService::cancel_job(&old.id).unwrap();
    AgentJobService::cancel_job(&old.id).unwrap();
    run_queue(&fixture);
    let jobs = AgentJobService::list_jobs();
    let replacements: Vec<_> = jobs.iter().filter(|job| job.agent.as_deref() == Some("replacement")).collect();
    assert_eq!(replacements.len(), 1, "cancellation handoff must not be lost or duplicated");
    assert_eq!(replacements[0].status, "completed", "replacement started before old process teardown");
    assert_eq!(fs::read_to_string(fixture.get_temp_path().join("replacement-count")).unwrap(), "replacement");
    assert_eq!(AgentJobService::events_for(&old.id).iter().filter(|event| event.kind == "agent_job_cancelled").count(), 1);
    let task = TaskService::get(&storage, &ticket, None).unwrap();
    assert_eq!(task.comments.iter().filter(|comment| comment.text == "cancellation-handoff-once").count(), 1);
    let resolved = lotar::config::resolution::config_for_project(&fixture.tasks_root, Some("SAFE")).unwrap();
    let context = lotar::services::agent_context_service::AgentContextService::load(&fixture.tasks_root, &resolved, &ticket).unwrap().unwrap();
    assert_eq!(context.messages.iter().filter(|message| message.role == "user").count(), 2, "cancelled context must persist before replacement context");
}

#[test]
fn cancelled_dispatch_waits_for_inflight_start_before_handoff() {
    AgentJobService::set_orchestrator_mode(lotar::services::agent_job_service::AgentOrchestratorMode::Server);
    let (fixture, ticket) = setup("touch \"$LOTAR_TASKS_DIR/../old-executed\"", false);
    let _queue = hold_queue(&fixture);
    let replacement = fixture.get_temp_path().join("replacement.sh");
    fs::write(&replacement, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&replacement, fs::Permissions::from_mode(0o755)).unwrap();
    let path = fixture.tasks_root.join("config.yml");
    let mut config: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    config["agents"]["replacement"] = config["agents"]["safety"].clone();
    config["agents"]["replacement"]["command"] = replacement.to_str().unwrap().into();
    fs::write(path, serde_yaml_ng::to_string(&config).unwrap()).unwrap();
    lotar::services::automation_service::AutomationService::set(&fixture.tasks_root, None, r#"
automation:
  rules:
    - name: Delayed startup cancellation
      when:
        assignee: '@safety'
      on:
        job_started:
          run:
            command: sh
            args:
              - -c
              - 'touch "$LOTAR_TASKS_DIR/../hook-ready"; i=0; while [ ! -f "$LOTAR_TASKS_DIR/../release-hook" ] && [ "$i" -lt 100 ]; do sleep 0.05; i=$((i + 1)); done'
        job_cancelled:
          set:
            assignee: '@replacement'
          comment: deferred-handoff
"#).unwrap();
    let mut storage = fixture.create_storage();
    TaskService::update(&mut storage, &ticket, lotar::api_types::TaskUpdate { assignee: Some("@safety".into()), ..Default::default() }).unwrap();
    wait_until(|| fixture.get_temp_path().join("hook-ready").exists());
    let old = AgentJobService::list_jobs().into_iter().find(|job| job.ticket_id == ticket).unwrap();
    AgentJobService::cancel_job(&old.id).unwrap();
    AgentJobService::cancel_job(&old.id).unwrap();
    let while_blocked = AgentJobService::queue_stats();
    let before = TaskService::get(&storage, &ticket, None).unwrap();
    fs::write(fixture.get_temp_path().join("release-hook"), "").unwrap();
    run_queue(&fixture);
    assert_eq!(while_blocked.running, 1, "dispatched slot must stay owned during teardown");
    assert_eq!(before.assignee.as_deref(), Some("@safety"), "cancellation automation ran before teardown");
    assert!(before.comments.iter().all(|comment| comment.text != "deferred-handoff"));
    let jobs = AgentJobService::list_jobs();
    let replacements: Vec<_> = jobs.iter().filter(|job| job.agent.as_deref() == Some("replacement")).collect();
    assert_eq!(replacements.len(), 1);
    assert_eq!(replacements[0].status, "completed");
    assert!(!fixture.get_temp_path().join("old-executed").exists(), "cancelled dispatch must not spawn its runner");
    let after = TaskService::get(&storage, &ticket, None).unwrap();
    assert_eq!(after.comments.iter().filter(|comment| comment.text == "deferred-handoff").count(), 1);
}

/// Tests that need a real Git repository (see `common::require_git`).
/// The `git_required` module path is what the gitless nextest profile
/// excludes when the runtime Git capability probe fails (DEV-79).
mod git_required {
    use super::*;

    #[test]
    fn enabled_worktree_failure_never_executes_in_main() {
        common::require_git();
        let (fixture, ticket) = setup("touch executed-in-main", true);
        fs::write(fixture.get_temp_path().join("worktrees"), "not a directory").unwrap();
        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        let job = AgentJobService::get_job(&job.id).unwrap();
        assert_eq!(job.status, "failed");
        assert!(job.last_message.unwrap().contains("Worktree setup failed"));
        assert!(!fixture.get_temp_path().join("executed-in-main").exists());
    }

    #[test]
    fn cli_cleanup_preserves_indeterminate_dirty_and_unmerged_worktrees() {
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let root = fixture.get_temp_path();
        let wt = root.join("worktrees").join(&ticket);
        let branch = format!("agent/{ticket}");
        git(root, &["worktree", "add", "-b", &branch, wt.to_str().unwrap()]);
        let task_path = fixture.tasks_root.join("SAFE/1.yml");
        let original = fs::read_to_string(&task_path).unwrap();
        fs::remove_file(&task_path).unwrap();
        assert!(cleanup(&fixture).status.success());
        assert!(wt.exists(), "missing task must not authorize removal");
        let all = Command::new(crate::common::lotar_bin())
            .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap(), "agent", "worktree", "cleanup", "--all", "--delete-branches"])
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .current_dir(root)
            .output()
            .unwrap();
        assert!(all.status.success());
        assert!(wt.exists(), "--all must not authorize indeterminate cleanup");
        for raw in ["broken: [", "title: malformed\nstatus: Done\ncreated: []\n", "title: unknown\nstatus: Unconfigured\ncreated: now\n"] {
            fs::write(&task_path, raw).unwrap();
            assert!(cleanup(&fixture).status.success());
            assert!(wt.exists(), "indeterminate task must not authorize removal");
        }
        fs::remove_file(&task_path).unwrap();
        fs::create_dir(&task_path).unwrap();
        assert!(cleanup(&fixture).status.success());
        assert!(wt.exists(), "unreadable task must not authorize removal");
        fs::remove_dir(&task_path).unwrap();
        let mut task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&original).unwrap();
        task["status"] = "Done".into();
        fs::write(&task_path, serde_yaml_ng::to_string(&task).unwrap()).unwrap();
        fs::write(wt.join("uncommitted"), "keep me").unwrap();
        assert!(!cleanup(&fixture).status.success());
        assert!(wt.join("uncommitted").exists());
        git(&wt, &["add", "uncommitted"]);
        git(&wt, &["commit", "-m", "Unmerged work"]);
        assert!(!cleanup(&fixture).status.success());
        assert!(wt.exists(), "unmerged worktree must be preserved");
        git(root, &["show-ref", "--verify", &format!("refs/heads/{branch}")]);
        fs::write(root.join("other"), "main moved on").unwrap();
        git(root, &["add", "other"]);
        git(root, &["commit", "-m", "Other work"]);
        git(root, &["cherry-pick", &branch]);
        let output = cleanup(&fixture);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(!wt.exists(), "work landed rebased counts as merged");
        assert!(!branch_exists(root, &branch));
    }

    #[test]
    fn cli_worktree_list_accepts_a_relative_tasks_dir() {
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let root = fixture.get_temp_path();
        let wt = root.join("worktrees").join(&ticket);
        let branch = format!("agent/{ticket}");
        git(root, &["worktree", "add", "-b", &branch, wt.to_str().unwrap()]);
        let relative = fixture.tasks_root.strip_prefix(root).unwrap();
        let output = Command::new(crate::common::lotar_bin())
            .args(["--tasks-dir", relative.to_str().unwrap(), "agent", "worktree", "list"])
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .current_dir(root)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
        assert!(stdout.contains(&branch), "{stdout}");
    }

    /// `agent worktree run` (DEV-653): the command runs in the ticket's
    /// worktree, never in the main checkout, and not at all while a job runs
    /// for the ticket.
    #[test]
    fn cli_worktree_run_runs_in_the_ticket_worktree_only_while_no_job_runs() {
        use lotar::services::agent_active_jobs::{self, ActiveJob};
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let root = fixture.get_temp_path();
        let run = |ticket: &str| {
            Command::new(crate::common::lotar_bin())
                .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap(), "agent", "worktree", "run", ticket, "--", "sh", "-c", "touch ran-here"])
                .env("LOTAR_IGNORE_HOME_CONFIG", "1")
                .current_dir(root)
                .output()
                .unwrap()
        };
        let output = run(&ticket);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("has no agent worktree"), "{}", String::from_utf8_lossy(&output.stdout));
        assert!(!root.join("ran-here").exists(), "nothing runs in the main checkout");

        let wt = root.join("worktrees").join(&ticket);
        git(root, &["worktree", "add", "-b", &format!("agent/{ticket}"), wt.to_str().unwrap()]);
        let busy = ActiveJob {
            job_id: "job-busy".into(),
            ticket_id: ticket.clone(),
            runner: "claude".into(),
            agent: Some("safety".into()),
            owner_pid: 1,
            owner_started: None,
            child_pid: 1,
            started_at: "2026-11-18T00:00:00Z".into(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: Default::default(),
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        };
        agent_active_jobs::register(&fixture.tasks_root, &busy);
        let output = run(&ticket);
        agent_active_jobs::unregister(&fixture.tasks_root, &busy.job_id);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("a job runs for"), "{}", String::from_utf8_lossy(&output.stdout));
        assert!(!wt.join("ran-here").exists(), "a running job's worktree is left alone");

        let output = run(&ticket.to_lowercase());
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(wt.join("ran-here").exists());
        assert!(!root.join("ran-here").exists());

        // `--if-exists` skips a worktree without that file (DEV-1047).
        let only_with = |path: &str| {
            Command::new(crate::common::lotar_bin())
                .args([
                    "--tasks-dir",
                    fixture.tasks_root.to_str().unwrap(),
                    "agent",
                    "worktree",
                    "run",
                    &ticket,
                    "--if-exists",
                    path,
                    "--",
                    "sh",
                    "-c",
                    "exit 3",
                ])
                .env("LOTAR_IGNORE_HOME_CONFIG", "1")
                .current_dir(root)
                .output()
                .unwrap()
        };
        let skipped = only_with("Cargo.toml");
        assert!(skipped.status.success(), "{}", String::from_utf8_lossy(&skipped.stderr));
        assert!(String::from_utf8_lossy(&skipped.stdout).contains("has no Cargo.toml"), "{}", String::from_utf8_lossy(&skipped.stdout));
        assert!(!only_with("ran-here").status.success(), "a worktree with the file runs the command");

        let failing = Command::new(crate::common::lotar_bin())
            .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap(), "agent", "worktree", "run", &ticket, "--", "sh", "-c", "exit 3"])
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .current_dir(root)
            .output()
            .unwrap();
        assert!(!failing.status.success(), "a failing command fails the run");
    }

    /// DEV-653's waiting rule end to end: an `updated` rule that runs
    /// `agent worktree run` drops the build output when the agent hands the
    /// ticket back during its job (applied once the job ended) and when a
    /// person sets the status. A rule's own NeedsAnswer fires no rule, so the
    /// build output stays then. The job's log notes the rule's run (DEV-726).
    #[test]
    fn waiting_build_output_goes_on_hand_back_person_change_and_waits_lotar_sets() {
        common::require_git();
        let bin = crate::common::lotar_bin();
        let (fixture, ticket) = setup(
            &format!(
                "mkdir -p target/debug && touch target/debug/built\nif [ ! -f \"$LOTAR_TASKS_DIR/../no-hand-back\" ]; then LOTAR_IGNORE_HOME_CONFIG=1 '{}' --tasks-dir \"$LOTAR_TASKS_DIR\" status \"$LOTAR_TICKET_ID\" NeedsAnswer; fi",
                bin.display()
            ),
            true,
        );
        let root = fixture.get_temp_path();
        let path = fixture.tasks_root.join("config.yml");
        let mut config: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        config["issue"]["states"] = serde_yaml_ng::from_str("[Todo, NeedsAnswer, OnHold, Done]").unwrap();
        config["issue"]["waiting_states"] = serde_yaml_ng::from_str("[NeedsAnswer]").unwrap();
        config["issue"]["blocked_states"] = serde_yaml_ng::from_str("[OnHold]").unwrap();
        fs::write(&path, serde_yaml_ng::to_string(&config).unwrap()).unwrap();
        fs::write(root.join(".gitignore"), "target/\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "Ignore build output"]);
        let rule = |extra: &str| {
            format!(
                "automation:\n  rules:\n{extra}    - name: Waiting\n      when:\n        any:\n          - status: NeedsAnswer\n      on:\n        updated:\n          run:\n            command: '{}'\n            args: [agent, worktree, run, \"${{{{ticket.id}}}}\", --, sh, -c, 'rm -rf target/debug']\n",
                bin.display()
            )
        };
        fs::write(fixture.tasks_root.join("automation.yml"), rule("")).unwrap();
        let lotar = |args: &[&str], trusted: bool| {
            let mut command = Command::new(&bin);
            command
                .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap()])
                .args(args)
                .env("LOTAR_IGNORE_HOME_CONFIG", "1")
                .env_remove("LOTAR_AGENT_JOB_ID");
            if !trusted {
                command.env_remove("LOTAR_TRUST_ALL").env("LOTAR_TRUST_FILE", root.join("trust.yml"));
            }
            let output = command.current_dir(root).output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            String::from_utf8_lossy(&output.stderr).into_owned()
        };
        let status = |status: &str| {
            lotar(&["status", &ticket, status], true);
        };

        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        let job = AgentJobService::get_job(&job.id).unwrap();
        assert_eq!(job.status, "completed", "{:?}", job.last_message);
        assert_eq!(TaskService::get(&fixture.create_storage(), &ticket, None).unwrap().status.as_str(), "NeedsAnswer");
        let worktree = Path::new(job.worktree_path.as_deref().unwrap()).to_path_buf();
        assert!(worktree.join("target").exists() && !worktree.join("target/debug").exists(), "the agent's hand-back drops the build output");
        // DEV-726: the rule's run leaves a line in the job's log, not only on stderr.
        let log = AgentJobService::events_for(&job.id).into_iter().filter_map(|event| event.message).collect::<Vec<_>>().join("\n");
        let ran = format!("Automation rule 'Waiting' ran `{} agent worktree run {ticket} -- sh -c rm -rf target/debug` on {ticket}: exit 0 in ", bin.display());
        assert!(log.contains(&ran), "{log}");

        fs::create_dir_all(worktree.join("target/debug")).unwrap();
        status("Todo");
        assert!(worktree.join("target/debug").exists(), "a ticket that doesn't wait keeps it");
        status("NeedsAnswer");
        assert!(!worktree.join("target/debug").exists(), "a person's NeedsAnswer drops it");

        status("Todo");
        fs::write(root.join("no-hand-back"), "").unwrap();
        fs::write(
            fixture.tasks_root.join("automation.yml"),
            rule("    - name: Failed\n      on:\n        job_completed:\n          set:\n            status: NeedsAnswer\n"),
        )
        .unwrap();
        AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        assert_eq!(TaskService::get(&fixture.create_storage(), &ticket, None).unwrap().status.as_str(), "NeedsAnswer");
        assert!(worktree.join("target/debug/built").exists(), "a rule's own NeedsAnswer fires no rule");

        // DEV-712: lotar runs agent.worktree.waiting_run when a job ends with
        // the ticket waiting, also when a rule set the wait.
        status("Todo");
        config["agent"]["worktree"]["waiting_run"] = serde_yaml_ng::from_str("[sh, -c, 'rm -rf target/debug']").unwrap();
        fs::write(&path, serde_yaml_ng::to_string(&config).unwrap()).unwrap();
        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        assert_eq!(TaskService::get(&fixture.create_storage(), &ticket, None).unwrap().status.as_str(), "NeedsAnswer");
        assert!(!worktree.join("target/debug").exists(), "a rule's own NeedsAnswer drops it at the job's end");
        let log = AgentJobService::events_for(&job.id).into_iter().filter_map(|event| event.message).collect::<Vec<_>>().join("\n");
        assert!(log.contains("waits (NeedsAnswer): ran `sh -c rm -rf target/debug`"), "{log}");

        // Parked (OnHold) for open prerequisites when its job would start: no job ends.
        fs::write(fixture.tasks_root.join("automation.yml"), rule("")).unwrap();
        status("Todo");
        lotar(&["assignee", &ticket, "--clear"], true);
        let prerequisite =
            TaskService::create(&mut fixture.create_storage(), TaskCreate { title: "Prerequisite".into(), project: Some("SAFE".into()), ..Default::default() })
                .unwrap();
        let task_path = fixture.tasks_root.join(format!("SAFE/{}.yml", ticket.trim_start_matches("SAFE-")));
        let mut task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&task_path).unwrap()).unwrap();
        task["relationships"] = serde_yaml_ng::from_str(&format!("depends_on: [{}]", prerequisite.id)).unwrap();
        fs::write(&task_path, serde_yaml_ng::to_string(&task).unwrap()).unwrap();
        fs::create_dir_all(worktree.join("target/debug")).unwrap();
        let untrusted = lotar(&["assignee", &ticket, "@safety"], false);
        assert_eq!(TaskService::get(&fixture.create_storage(), &ticket, None).unwrap().status.as_str(), "OnHold");
        assert!(worktree.join("target/debug").exists(), "an untrusted repository's command doesn't run");
        assert!(untrusted.contains("Skipped agent.worktree.waiting_run"), "{untrusted}");
        // DEV-715: the user's own command (home config, which wins over the
        // repository's global one) runs in the same untrusted repository.
        status("Todo");
        lotar(&["assignee", &ticket, "--clear"], true);
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join(".lotar"), "agent:\n  worktree:\n    waiting_run: [sh, -c, 'rm -rf target/debug && touch target/home-ran']\n").unwrap();
        let output = Command::new(&bin)
            .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap(), "assignee", &ticket, "@safety"])
            .env("HOME", &home)
            .env_remove("RUST_TEST_THREADS")
            .env_remove("LOTAR_TEST_MODE")
            .env("LOTAR_IGNORE_HOME_CONFIG", "0")
            .env_remove("LOTAR_AGENT_JOB_ID")
            .env_remove("LOTAR_TRUST_ALL")
            .env("LOTAR_TRUST_FILE", root.join("trust.yml"))
            .current_dir(root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(TaskService::get(&fixture.create_storage(), &ticket, None).unwrap().status.as_str(), "OnHold");
        assert!(!worktree.join("target/debug").exists() && worktree.join("target/home-ran").exists(), "{}", String::from_utf8_lossy(&output.stderr));
        fs::create_dir_all(worktree.join("target/debug")).unwrap();
        status("Todo");
        lotar(&["assignee", &ticket, "--clear"], true);
        lotar(&["assignee", &ticket, "@safety"], true);
        assert_eq!(TaskService::get(&fixture.create_storage(), &ticket, None).unwrap().status.as_str(), "OnHold");
        assert!(!worktree.join("target/debug").exists(), "OnHold on prerequisites drops it");
    }

    #[test]
    fn automatic_cleanup_preserves_missing_malformed_dirty_and_unmerged_worktrees() {
        common::require_git();
        for body in [
            "rm \"$LOTAR_TASKS_DIR/SAFE/1.yml\"",
            "printf 'title: malformed\\nstatus: Done\\ncreated: []\\n' > \"$LOTAR_TASKS_DIR/SAFE/1.yml\"",
            "printf 'title: unknown\\nstatus: Unconfigured\\ncreated: now\\n' > \"$LOTAR_TASKS_DIR/SAFE/1.yml\"",
            "rm \"$LOTAR_TASKS_DIR/SAFE/1.yml\"; mkdir \"$LOTAR_TASKS_DIR/SAFE/1.yml\"",
            "touch uncommitted",
            "touch unmerged; git add unmerged; git commit -m 'Unmerged work'",
        ] {
            let (fixture, ticket) = setup(body, true);
            let path = fixture.tasks_root.join("SAFE/1.yml");
            let mut task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            task["status"] = "Done".into();
            fs::write(path, serde_yaml_ng::to_string(&task).unwrap()).unwrap();
            let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
            wait_idle();
            let job = AgentJobService::get_job(&job.id).unwrap();
            assert_eq!(job.status, "completed", "{body}: {:?}", job.last_message);
            assert!(Path::new(job.worktree_path.as_deref().unwrap()).exists(), "{body}");
            git(fixture.get_temp_path(), &["show-ref", "--verify", &format!("refs/heads/agent/{ticket}")]);
        }
    }

    #[test]
    fn cli_cleanup_accepts_clean_merged_worktree_with_project_done_status() {
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let root = fixture.get_temp_path();
        let wt = root.join("worktrees").join(&ticket);
        let branch = format!("agent/{ticket}");
        git(root, &["worktree", "add", "-b", &branch, wt.to_str().unwrap()]);
        fixture.create_config_in_dir(&fixture.tasks_root.join("SAFE"), "project:\n  name: SAFE\nissue:\n  states: [Todo, Shipped]\n");
        let path = fixture.tasks_root.join("SAFE/1.yml");
        let mut task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        task["status"] = "Shipped".into();
        fs::write(path, serde_yaml_ng::to_string(&task).unwrap()).unwrap();
        let output = cleanup(&fixture);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(
            !wt.exists(),
            "configured done state should allow clean merged cleanup: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!Command::new("git").args(["show-ref", "--verify", &format!("refs/heads/{branch}")]).current_dir(root).output().unwrap().status.success());
    }

    /// DEV-351: every fixture's ticket is SAFE-1, and other test runs on the
    /// machine start wrappers for it. Only a wrapper for this tasks
    /// directory keeps the worktree (DEV-349).
    #[test]
    fn cli_cleanup_ignores_a_wrapper_running_for_another_tasks_dir() {
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let root = fixture.get_temp_path();
        let wt = root.join("worktrees").join(&ticket);
        git(root, &["worktree", "add", "-b", &format!("agent/{ticket}"), wt.to_str().unwrap()]);
        let path = fixture.tasks_root.join("SAFE/1.yml");
        let mut task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        task["status"] = "Done".into();
        fs::write(path, serde_yaml_ng::to_string(&task).unwrap()).unwrap();
        let other = TestFixtures::new();
        let with_wrapper = |tasks_dir: &Path| {
            use std::os::unix::process::CommandExt;
            let mut wrapper = Command::new(common::workspace_bin("lotar-agent-wrapper"))
                .args(["--job-id", "foreign", "--ticket-id", &ticket, "--runner", "claude", "--tasks-dir", tasks_dir.to_str().unwrap(), "--", "sleep", "30"])
                .process_group(0)
                .spawn()
                .unwrap();
            let output = cleanup(&fixture);
            // SAFETY: signals only the process group this test started.
            unsafe {
                libc::kill(-(wrapper.id() as i32), libc::SIGKILL);
            }
            wrapper.wait().unwrap();
            output
        };
        assert!(with_wrapper(&fixture.tasks_root).status.success());
        assert!(wt.exists(), "a wrapper for this tasks directory keeps the worktree");
        let output = with_wrapper(&other.tasks_root);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(!wt.exists(), "a wrapper for another tasks directory must not keep the worktree");
    }

    /// DEV-1260: with `agent.worktree.dir` on another path and `{repo}` in
    /// it, the job's worktree is made, run in and removed there; a job of a
    /// ticket whose worktree is elsewhere already resumes in that one.
    #[test]
    fn a_worktree_root_on_another_path_creates_runs_and_removes_the_worktree_there() {
        common::require_git();
        let (fixture, ticket) = setup("pwd > \"$LOTAR_TASKS_DIR/../ran-in\" && echo run >> fix.txt && git add fix.txt && git commit -q -m Fix", true);
        let root = fixture.get_temp_path();
        let elsewhere = tempfile::tempdir().unwrap();
        let config = fs::read_to_string(fixture.tasks_root.join("config.yml")).unwrap();
        let moved = config.replace(&root.join("worktrees").display().to_string(), &format!("{}/{{repo}}", elsewhere.path().display()));
        assert_ne!(moved, config);
        fs::write(fixture.tasks_root.join("config.yml"), moved).unwrap();
        let expected = elsewhere.path().join(root.file_name().unwrap()).join(&ticket);

        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        let job = AgentJobService::get_job(&job.id).unwrap();
        assert_eq!(job.status, "completed", "{:?}", job.last_message);
        assert_eq!(Path::new(job.worktree_path.as_deref().unwrap()), expected);
        let ran_in = fs::read_to_string(root.join("ran-in")).unwrap();
        assert_eq!(Path::new(ran_in.trim()).canonicalize().unwrap(), expected.canonicalize().unwrap());

        // The setting moves back: the next job resumes in the worktree it has.
        fs::write(fixture.tasks_root.join("config.yml"), &config).unwrap();
        fs::remove_file(root.join("ran-in")).unwrap();
        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        let job = AgentJobService::get_job(&job.id).unwrap();
        assert_eq!(job.status, "completed", "{:?}", job.last_message);
        // Found by its branch, so git names it with its resolved path.
        assert_eq!(Path::new(job.worktree_path.as_deref().unwrap()).canonicalize().unwrap(), expected.canonicalize().unwrap());
        assert!(!root.join("worktrees").join(&ticket).exists(), "no second worktree");

        git(root, &["merge", "-q", "--ff-only", &format!("agent/{ticket}")]);
        set_status(&fixture, &ticket, "Done", TaskUpdateContext::default());
        assert!(!expected.exists(), "Done removes the worktree on the other path");
    }

    fn set_status(fixture: &TestFixtures, ticket: &str, status: &str, context: TaskUpdateContext) {
        let patch = TaskUpdate { status: Some(status.into()), ..Default::default() };
        TaskService::update_with_context(&mut fixture.create_storage(), ticket, patch, context).unwrap();
    }

    fn branch_exists(root: &Path, branch: &str) -> bool {
        Command::new("git").args(["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")]).current_dir(root).status().unwrap().success()
    }

    /// DEV-343: the fix job ends with the ticket handed on, not Done; the
    /// merge lands its commit rebased. Done, set afterwards by whoever,
    /// removes the fix job's worktree and branch.
    #[test]
    fn done_removes_the_worktree_an_earlier_job_left_once_its_work_landed_rebased() {
        common::require_git();
        let (fixture, ticket) = setup("echo fix > fix.txt && git add fix.txt && git commit -q -m Fix", true);
        let root = fixture.get_temp_path();
        let branch = format!("agent/{ticket}");
        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        let job = AgentJobService::get_job(&job.id).unwrap();
        assert_eq!(job.status, "completed", "{:?}", job.last_message);
        let worktree = Path::new(job.worktree_path.as_deref().unwrap()).to_path_buf();
        assert!(worktree.exists(), "the ticket is not Done yet");

        fs::write(root.join("other.txt"), "main moved on").unwrap();
        git(root, &["add", "other.txt"]);
        git(root, &["commit", "-q", "-m", "Other work"]);
        set_status(&fixture, &ticket, "Done", TaskUpdateContext::default());
        assert!(worktree.exists(), "unlanded work keeps the worktree");

        git(root, &["cherry-pick", &branch]);
        let ancestor = Command::new("git").args(["merge-base", "--is-ancestor", &branch, "HEAD"]).current_dir(root).status().unwrap();
        assert!(!ancestor.success(), "the fix landed as a new commit");
        set_status(&fixture, &ticket, "Todo", TaskUpdateContext::default());
        set_status(&fixture, &ticket, "Done", TaskUpdateContext::default());
        assert!(!worktree.exists(), "Done removes the landed worktree");
        assert!(!branch_exists(root, &branch), "cleanup_delete_branches deletes the rebased branch");
    }

    /// DEV-366: the merge lands the fix reworked (other changes in the same
    /// commit, so `git cherry` sees no equivalent), and main changes the
    /// fixed lines again later. Done keeps the worktree while part of the
    /// branch's work is missing from main and removes it once all of it
    /// landed.
    #[test]
    fn done_removes_the_worktree_once_its_work_landed_reworked_and_keeps_missing_work() {
        common::require_git();
        let (fixture, ticket) = setup("echo fix > fix.txt && echo more > more.txt && git add . && git commit -q -m Fix", true);
        let root = fixture.get_temp_path();
        let branch = format!("agent/{ticket}");
        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        let job = AgentJobService::get_job(&job.id).unwrap();
        assert_eq!(job.status, "completed", "{:?}", job.last_message);
        let worktree = Path::new(job.worktree_path.as_deref().unwrap()).to_path_buf();
        let commit = |message: &str, files: &[(&str, &str)]| {
            for (name, content) in files {
                fs::write(root.join(name), content).unwrap();
                git(root, &["add", name]);
            }
            git(root, &["commit", "-q", "-m", message]);
        };

        commit("Land part of the fix", &[("fix.txt", "fix\n"), ("notes.txt", "reworked\n")]);
        set_status(&fixture, &ticket, "Done", TaskUpdateContext::default());
        assert!(worktree.exists(), "more.txt is missing from main, so the worktree stays");
        assert!(branch_exists(root, &branch));

        commit("Land the rest", &[("more.txt", "more\n")]);
        commit("Change the fix again", &[("fix.txt", "fixed again\n")]);
        set_status(&fixture, &ticket, "Todo", TaskUpdateContext::default());
        set_status(&fixture, &ticket, "Done", TaskUpdateContext::default());
        assert!(!worktree.exists(), "Done removes the worktree whose work landed reworked");
        assert!(!branch_exists(root, &branch));
    }

    /// DEV-411: main changed the fixed lines, and the merge job lands the
    /// fix reworked in the main checkout, so the branch conflicts with main
    /// at every commit. The merge job succeeds and records the branch's
    /// commit as landed; Done removes the worktree and branch then, but
    /// keeps them while the branch holds a commit added after the record.
    #[test]
    fn done_removes_a_branch_the_merge_job_landed_in_a_conflicting_form() {
        common::require_git();
        let (fixture, ticket) = setup("echo fix > fix.txt && git add fix.txt && git commit -q -m Fix", true);
        let root = fixture.get_temp_path();
        let branch = format!("agent/{ticket}");
        add_merge_agent(&fixture, &format!("echo 'fix, reworked' > fix.txt && git add fix.txt && git commit -q -m '{ticket} Fix'"));
        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        let job = AgentJobService::get_job(&job.id).unwrap();
        assert_eq!(job.status, "completed", "{:?}", job.last_message);
        let worktree = Path::new(job.worktree_path.as_deref().unwrap()).to_path_buf();
        let fixed = String::from_utf8(Command::new("git").args(["rev-parse", &branch]).current_dir(root).output().unwrap().stdout).unwrap();
        conflicting_main_commit(root);
        let merge_job = run_merge_job(&fixture, &ticket);
        assert_eq!(merge_job.status, "completed", "{:?}", merge_job.last_message);
        let record = format!("refs/lotar/landed/{branch}/{}", fixed.trim());
        assert!(
            Command::new("git").args(["show-ref", "--verify", "--quiet", &record]).current_dir(root).status().unwrap().success(),
            "the merge job records the landing"
        );
        let conflicts = Command::new("git").args(["merge-tree", "--write-tree", "HEAD", &branch]).current_dir(root).output().unwrap();
        assert!(!conflicts.status.success(), "the branch conflicts with main's version of the fix");

        assert!(!worktree.exists(), "the merge job's end removes it (DEV-1712)");
        git(root, &["worktree", "add", "-q", worktree.to_str().unwrap(), &branch]);
        fs::write(worktree.join("later.txt"), "later\n").unwrap();
        git(&worktree, &["add", "later.txt"]);
        git(&worktree, &["commit", "-q", "-m", "Work after the merge"]);
        set_status(&fixture, &ticket, "Done", TaskUpdateContext::default());
        assert!(worktree.exists(), "a commit after the record keeps the worktree");
        assert!(branch_exists(root, &branch));

        git(&worktree, &["reset", "-q", "--hard", "HEAD~1"]);
        set_status(&fixture, &ticket, "Todo", TaskUpdateContext::default());
        set_status(&fixture, &ticket, "Done", TaskUpdateContext::default());
        assert!(!worktree.exists(), "Done removes the worktree the merge job landed reworked");
        assert!(!branch_exists(root, &branch));
        assert!(
            !Command::new("git").args(["show-ref", "--verify", "--quiet", &record]).current_dir(root).status().unwrap().success(),
            "cleanup deletes the record"
        );
    }

    /// DEV-411: a merge job whose commits for the ticket leave out a file the
    /// branch changes fails and records nothing, so the branch stays.
    #[test]
    fn merge_job_that_lands_part_of_a_conflicting_branch_fails() {
        common::require_git();
        let (fixture, ticket) = setup("echo fix > fix.txt && echo more > more.txt && git add . && git commit -q -m Fix", true);
        let root = fixture.get_temp_path();
        add_merge_agent(&fixture, &format!("echo 'fix, reworked' > fix.txt && git add fix.txt && git commit -q -m '{ticket} Fix'"));
        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        assert_eq!(AgentJobService::get_job(&job.id).unwrap().status, "completed");
        conflicting_main_commit(root);
        let merge_job = run_merge_job(&fixture, &ticket);
        assert_eq!(merge_job.status, "failed", "more.txt is missing from main");
        let records = Command::new("git").args(["for-each-ref", "refs/lotar/landed/"]).current_dir(root).output().unwrap();
        assert!(records.stdout.is_empty(), "nothing is recorded as landed");
    }

    /// A `merge` agent that runs `body` in the main checkout.
    fn add_merge_agent(fixture: &TestFixtures, body: &str) {
        let root = fixture.get_temp_path();
        let merge = root.join("merge.sh");
        fs::write(&merge, format!("#!/bin/sh\ncd '{}' && {body}\n", root.display())).unwrap();
        fs::set_permissions(&merge, fs::Permissions::from_mode(0o755)).unwrap();
        let config_path = fixture.tasks_root.join("config.yml");
        let mut config: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        config["agents"]["merge"] = serde_yaml_ng::from_str(&format!("runner: command\ncommand: '{}'", merge.display())).unwrap();
        fs::write(&config_path, serde_yaml_ng::to_string(&config).unwrap()).unwrap();
    }

    /// Main changes the lines the fix changes.
    fn conflicting_main_commit(root: &Path) {
        fs::write(root.join("fix.txt"), "main's own fix\n").unwrap();
        git(root, &["add", "fix.txt"]);
        git(root, &["commit", "-q", "-m", "Other work on the same lines"]);
    }

    fn run_merge_job(fixture: &TestFixtures, ticket: &str) -> lotar::api_types::AgentJob {
        let job =
            AgentJobService::start_job_with_tasks_dir(AgentJobCreateRequest { agent: Some("merge".into()), ..request(ticket) }, &fixture.tasks_root).unwrap();
        wait_idle();
        AgentJobService::get_job(&job.id).unwrap()
    }

    /// DEV-476: the fix thread commits on the ticket branch; the review
    /// thread on another model gets T3 Code's branch `t3/review` created
    /// from it, and LoTaR detaches the fix thread's worktree to free the
    /// branch; a third thread's branch `t3/review-1` holds a commit main
    /// lacks, and its worktree is detached too, as is the review worktree,
    /// which still holds notes. Once the fix and the review landed, Done
    /// (and `lotar agent worktree cleanup`) removes the clean detached
    /// worktree and both landed branches, and keeps the third thread's
    /// work, the notes and a T3 Code branch created from main. Once those
    /// are dealt with, the next cleanup removes them too, although the
    /// branch they were traced through is gone.
    #[test]
    fn done_removes_detached_worktrees_and_thread_branches_whose_work_landed() {
        common::require_git();
        for by_cli in [false, true] {
            let (fixture, ticket) = setup("exit 0", true);
            let root = fixture.get_temp_path();
            let worktree = |name: &str| root.join("worktrees").join(name);
            let commit = |dir: &Path, name: &str| {
                fs::write(dir.join(name), name).unwrap();
                git(dir, &["add", name]);
                git(dir, &["commit", "-q", "-m", &format!("{ticket} {name}")]);
            };
            let branch = format!("agent/{ticket}");
            let (fix, review, third, other) = (worktree("fix"), worktree("review"), worktree("third"), worktree("other"));
            git(root, &["worktree", "add", "-q", "-b", &branch, fix.to_str().unwrap()]);
            commit(&fix, "fix.txt");
            git(&fix, &["switch", "--quiet", "--detach"]);
            git(root, &["worktree", "add", "-q", "-b", "t3/review", review.to_str().unwrap(), &branch]);
            commit(&review, "review.txt");
            git(root, &["worktree", "add", "-q", "-b", "t3/review-1", third.to_str().unwrap(), "t3/review"]);
            commit(&third, "unlanded.txt");
            // Committed after the fix and review landed, so main doesn't supersede it (DEV-541).
            git_with(&third, &["commit", "--amend", "--no-edit", "-q"], &[("GIT_COMMITTER_DATE", "2095-01-01T00:00:00Z")]);
            git(&third, &["switch", "--quiet", "--detach"]);
            git(&review, &["switch", "--quiet", "--detach"]);
            fs::write(review.join("notes.txt"), "notes").unwrap();
            git(root, &["worktree", "add", "-q", "-b", "t3/other", other.to_str().unwrap(), "main"]);
            fs::write(root.join("main.txt"), "main moved on").unwrap();
            git(root, &["add", "main.txt"]);
            git(root, &["commit", "-q", "-m", "Other work"]);
            git(root, &["cherry-pick", &branch, "t3/review"]);

            if by_cli {
                let list = Command::new(crate::common::lotar_bin())
                    .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap(), "agent", "worktree", "list"])
                    .env("LOTAR_IGNORE_HOME_CONFIG", "1")
                    .current_dir(root)
                    .output()
                    .unwrap();
                let listed = String::from_utf8_lossy(&list.stdout);
                assert!(listed.contains(&format!("detached from {branch}")) && listed.contains("t3/review"), "{listed}");
                assert!(!listed.contains("t3/other"), "{listed}");
                let path = fixture.tasks_root.join("SAFE/1.yml");
                let mut task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
                task["status"] = "Done".into();
                fs::write(path, serde_yaml_ng::to_string(&task).unwrap()).unwrap();
                let output = cleanup(&fixture);
                assert!(!output.status.success(), "the kept worktrees are reported");
            } else {
                set_status(&fixture, &ticket, "Done", TaskUpdateContext::default());
            }
            assert!(!fix.exists(), "by_cli={by_cli}: the landed worktree is removed");
            assert!(!branch_exists(root, &branch) && !branch_exists(root, "t3/review"), "by_cli={by_cli}: the landed branches are deleted");
            assert!(third.join("unlanded.txt").exists() && branch_exists(root, "t3/review-1"), "by_cli={by_cli}: work missing from main stays");
            assert!(review.join("notes.txt").exists(), "by_cli={by_cli}: uncommitted work stays");
            assert!(other.exists() && branch_exists(root, "t3/other"), "by_cli={by_cli}: another ticket's or no ticket's branch stays");

            git(root, &["cherry-pick", "t3/review-1"]);
            fs::remove_file(review.join("notes.txt")).unwrap();
            let output = cleanup(&fixture);
            assert!(output.status.success(), "by_cli={by_cli}: {}", String::from_utf8_lossy(&output.stderr));
            assert!(!third.exists() && !review.exists() && !branch_exists(root, "t3/review-1"), "by_cli={by_cli}: the work that landed later is cleaned up");
            assert!(other.exists() && branch_exists(root, "t3/other"), "by_cli={by_cli}: another ticket's or no ticket's branch stays");
        }
    }

    /// DEV-541: the merge agent landed the ticket reworked, so the fix
    /// branch, a review thread's branch and a worktree detached from it hold
    /// earlier versions that differ from main. Done (and `lotar agent
    /// worktree cleanup`) archives and removes them, and keeps a worktree
    /// with uncommitted changes, those a process runs in (whose work landed
    /// too), and work committed after the landing.
    #[test]
    fn done_archives_and_removes_versions_main_supersedes() {
        common::require_git();
        for by_cli in [false, true] {
            let (fixture, ticket) = setup("exit 0", true);
            let root = fixture.get_temp_path();
            let worktree = |name: &str| root.join("worktrees").join(name);
            let commit = |dir: &Path, name: &str, date: &str| {
                fs::write(dir.join(name), format!("{name} {date}")).unwrap();
                git(dir, &["add", name]);
                git_with(dir, &["commit", "-q", "-m", &format!("{ticket} {name}")], &[("GIT_COMMITTER_DATE", date)]);
            };
            let branch = format!("agent/{ticket}");
            let (fix, review, dirty, busy, later) = (worktree("fix"), worktree("review"), worktree("dirty"), worktree("busy"), worktree("later"));
            git(root, &["worktree", "add", "-q", "-b", &branch, fix.to_str().unwrap()]);
            commit(&fix, "fix.txt", "2090-01-01T00:00:00Z");
            git(root, &["worktree", "add", "-q", "-b", "t3/review", review.to_str().unwrap(), &branch]);
            commit(&review, "fix.txt", "2090-01-02T00:00:00Z");
            git(&review, &["switch", "--quiet", "--detach"]);
            for (dir, name) in [(&dirty, "t3/dirty"), (&busy, "t3/busy"), (&later, "t3/later")] {
                git(root, &["worktree", "add", "-q", "-b", name, dir.to_str().unwrap(), &branch]);
                commit(dir, "fix.txt", "2090-01-03T00:00:00Z");
            }
            fs::write(dirty.join("notes.txt"), "notes").unwrap();
            commit(&later, "later.txt", "2095-01-01T00:00:00Z");
            commit(root, "fix.txt", "2090-02-01T00:00:00Z");
            // Thread worktrees whose work is in main, one detached.
            let (landed, landed_detached) = (worktree("landed"), worktree("landed-detached"));
            for (dir, name) in [(&landed, "t3/landed"), (&landed_detached, "t3/landed-detached")] {
                git(root, &["worktree", "add", "-q", "-b", name, dir.to_str().unwrap(), &branch]);
                git(dir, &["reset", "-q", "--hard", "main"]);
            }
            git(&landed_detached, &["switch", "--quiet", "--detach"]);
            let mut processes: Vec<_> =
                [&busy, &landed, &landed_detached].into_iter().map(|dir| Command::new("sleep").arg("60").current_dir(dir).spawn().unwrap()).collect();
            let review_commit = String::from_utf8(Command::new("git").args(["rev-parse", "t3/review"]).current_dir(root).output().unwrap().stdout).unwrap();

            if by_cli {
                let path = fixture.tasks_root.join("SAFE/1.yml");
                let mut task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
                task["status"] = "Done".into();
                fs::write(path, serde_yaml_ng::to_string(&task).unwrap()).unwrap();
                let output = cleanup(&fixture);
                assert!(!output.status.success(), "the kept worktrees are reported");
            } else {
                set_status(&fixture, &ticket, "Done", TaskUpdateContext::default());
            }
            for process in &mut processes {
                let _ = process.kill();
                let _ = process.wait();
            }
            assert!(!fix.exists() && !review.exists(), "by_cli={by_cli}: superseded worktrees are removed");
            assert!(!branch_exists(root, &branch) && !branch_exists(root, "t3/review"), "by_cli={by_cli}: superseded branches are deleted");
            let archived =
                Command::new("git").args(["for-each-ref", "--format=%(refname)", &format!("refs/archive/{ticket}/")]).current_dir(root).output().unwrap();
            let archived = String::from_utf8(archived.stdout).unwrap();
            assert!(archived.contains(&format!("refs/archive/{ticket}/{branch}/")), "by_cli={by_cli}: {archived}");
            assert!(archived.contains(&format!("refs/archive/{ticket}/detached/{}", review_commit.trim())), "by_cli={by_cli}: {archived}");
            assert!(dirty.join("notes.txt").exists() && branch_exists(root, "t3/dirty"), "by_cli={by_cli}: uncommitted work stays");
            assert!(busy.exists() && branch_exists(root, "t3/busy"), "by_cli={by_cli}: a worktree a process runs in stays");
            assert!(landed.exists() && landed_detached.exists() && branch_exists(root, "t3/landed"), "by_cli={by_cli}: also when its work landed");
            assert!(later.exists() && branch_exists(root, "t3/later"), "by_cli={by_cli}: work after the landing stays");

            fs::remove_file(dirty.join("notes.txt")).unwrap();
            let output = cleanup(&fixture);
            assert!(!output.status.success(), "by_cli={by_cli}: the later work is still reported");
            assert!(
                !dirty.exists()
                    && !busy.exists()
                    && !landed.exists()
                    && !landed_detached.exists()
                    && !branch_exists(root, "t3/dirty")
                    && !branch_exists(root, "t3/busy")
                    && !branch_exists(root, "t3/landed"),
                "by_cli={by_cli}: once idle they go"
            );
            assert!(later.exists(), "by_cli={by_cli}: work after the landing stays");
        }
    }

    /// DEV-2339 (foundera FND-523): the ticket's uploads, committed on main
    /// under its ID, are no landing of its fix: the next job still starts
    /// from the fix. Once main holds the fix reworked, the job after that
    /// starts from main (DEV-1437).
    #[test]
    fn a_job_after_a_commit_of_ticket_uploads_starts_from_the_fix() {
        common::require_git();
        let (fixture, ticket) = setup("git rev-parse HEAD > \"$(git rev-parse --git-common-dir)/started\"", true);
        let root = fixture.get_temp_path();
        let rev = |name: &str| String::from_utf8(Command::new("git").args(["rev-parse", name]).current_dir(root).output().unwrap().stdout).unwrap();
        let commit_later = |message: &str| git_with(root, &["commit", "-q", "-m", message], &[("GIT_COMMITTER_DATE", "2099-01-01T00:00:00Z")]);
        let started_at = || {
            let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
            wait_idle();
            let job = AgentJobService::get_job(&job.id).unwrap();
            assert_eq!(job.status, "completed", "{:?}", job.last_message);
            fs::read_to_string(root.join(".git/started")).unwrap()
        };
        let branch = format!("agent/{ticket}");
        git(root, &["checkout", "-q", "-b", &branch]);
        fs::write(root.join("fix.txt"), "fix").unwrap();
        git(root, &["add", "fix.txt"]);
        git(root, &["commit", "-q", "-m", &format!("{ticket} Fix")]);
        git(root, &["checkout", "-q", "main"]);
        let fix = rev(&branch);
        let uploads = fixture.tasks_root.join("@attachments");
        fs::create_dir_all(&uploads).unwrap();
        fs::write(uploads.join("board.png"), "board").unwrap();
        git(root, &["add", "-f", uploads.to_str().unwrap()]);
        commit_later(&format!("{ticket} Ticket uploads"));
        assert_eq!(started_at(), fix, "the job starts from the unmerged fix");
        assert_eq!(rev(&branch), fix, "the branch stays at the fix");

        fs::write(root.join("fix.txt"), "fix, reworked").unwrap();
        git(root, &["add", "fix.txt"]);
        commit_later(&format!("{ticket} Fix"));
        assert_eq!(started_at(), rev("main"), "the job starts from main, which holds the fix reworked");
    }

    /// DEV-2339: a later commit on main that holds only the ticket's uploads
    /// doesn't supersede its fix: Done (and `lotar agent worktree cleanup`)
    /// keeps the worktree, and a branch without one.
    #[test]
    fn done_keeps_a_fix_main_has_only_ticket_uploads_after() {
        common::require_git();
        for by_cli in [false, true] {
            let (fixture, ticket) = setup("exit 0", true);
            let root = fixture.get_temp_path();
            let branch = format!("agent/{ticket}");
            let fix = root.join("worktrees").join("fix");
            git(root, &["worktree", "add", "-q", "-b", &branch, fix.to_str().unwrap()]);
            fs::write(fix.join("fix.txt"), "fix").unwrap();
            git(&fix, &["add", "fix.txt"]);
            git(&fix, &["commit", "-q", "-m", &format!("{ticket} Fix")]);
            git(root, &["branch", "t3/idle", &branch]);
            let uploads = fixture.tasks_root.join("@attachments");
            fs::create_dir_all(&uploads).unwrap();
            fs::write(uploads.join("board.png"), "board").unwrap();
            git(root, &["add", "-f", uploads.to_str().unwrap()]);
            git_with(root, &["commit", "-q", "-m", &format!("{ticket} Ticket uploads")], &[("GIT_COMMITTER_DATE", "2099-01-01T00:00:00Z")]);

            if by_cli {
                set_status(&fixture, &ticket, "Done", TaskUpdateContext::automation_disabled());
                let output = cleanup(&fixture);
                assert!(!output.status.success(), "the kept worktree is reported");
            } else {
                set_status(&fixture, &ticket, "Done", TaskUpdateContext::default());
            }
            assert!(fix.join("fix.txt").exists() && branch_exists(root, &branch), "by_cli={by_cli}: the unmerged fix stays");
            assert!(branch_exists(root, "t3/idle"), "by_cli={by_cli}: so does a branch without a worktree");
        }
    }

    /// DEV-574: a T3 Code thread's process still ran in the worktree when
    /// the ticket went Done, so it stayed with its build output. The next
    /// job end, for any ticket, removes it once the process is gone.
    #[test]
    fn a_later_job_end_removes_a_done_worktree_a_process_kept() {
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let root = fixture.get_temp_path();
        let other = TaskService::create(
            &mut fixture.create_storage(),
            TaskCreate { title: "Another ticket".into(), project: Some("SAFE".into()), ..Default::default() },
        )
        .unwrap();
        let branch = format!("agent/{ticket}");
        let worktree = root.join("worktrees").join("thread");
        git(root, &["worktree", "add", "-q", "-b", &branch, worktree.to_str().unwrap()]);
        let mut process = Command::new("sleep").arg("60").current_dir(&worktree).spawn().unwrap();
        set_status(&fixture, &ticket, "Done", TaskUpdateContext::default());
        assert!(worktree.exists(), "a worktree a process runs in stays");
        process.kill().unwrap();
        process.wait().unwrap();

        AgentJobService::start_job_with_tasks_dir(request(&other.id), &fixture.tasks_root).unwrap();
        wait_idle();
        assert!(!worktree.exists(), "another ticket's job end removes it");
        assert!(!branch_exists(root, &branch));
        assert!(root.join("worktrees").join(&other.id).exists(), "the open ticket's worktree stays");
    }

    /// A worktree on the ticket's branch with a program at `target/sleep`, as an agent's build leaves one.
    fn worktree_with_build(fixture: &TestFixtures, ticket: &str) -> std::path::PathBuf {
        let root = fixture.get_temp_path();
        fs::write(root.join(".git/info/exclude"), "target\n").unwrap();
        let worktree = root.join("worktrees").join(ticket);
        git(root, &["worktree", "add", "-q", "-b", &format!("agent/{ticket}"), worktree.to_str().unwrap()]);
        fs::create_dir(worktree.join("target")).unwrap();
        common::copy_sleep(&worktree.join("target/sleep"));
        worktree
    }

    fn mark_done(fixture: &TestFixtures, ticket: &str) {
        set_status(fixture, ticket, "Done", TaskUpdateContext::default());
    }

    /// DEV-2229: a test server an agent left running from its build kept the done ticket's worktree for good,
    /// or ran on from a deleted build when its working directory was elsewhere.
    #[test]
    fn done_ends_an_orphan_that_runs_from_the_worktrees_build() {
        common::require_git();
        for inside in [true, false] {
            let (fixture, ticket) = setup("exit 0", true);
            let worktree = worktree_with_build(&fixture, &ticket);
            // An agent starts its server by a relative path.
            let orphan = if inside {
                common::Orphan::start(Path::new("target/sleep"), &worktree)
            } else {
                common::Orphan::start(&worktree.join("target/sleep"), fixture.get_temp_path())
            };
            mark_done(&fixture, &ticket);
            assert!(!orphan.runs(), "inside={inside}: the orphan is ended");
            assert!(!worktree.exists(), "inside={inside}: the worktree goes");
        }
    }

    /// The build may be in `agent.worktree.build_root`, outside the worktree's folder.
    #[test]
    fn done_ends_an_orphan_that_runs_from_the_build_root() {
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let worktree = worktree_with_build(&fixture, &ticket);
        let build = fixture.get_temp_path().parent().unwrap().join(format!("builds-{}", std::process::id()));
        let build_dir = build.join(fixture.get_temp_path().file_name().unwrap()).join(&ticket);
        fs::create_dir_all(build_dir.parent().unwrap()).unwrap();
        fs::rename(worktree.join("target"), &build_dir).unwrap();
        std::os::unix::fs::symlink(&build_dir, worktree.join("target")).unwrap();
        let orphan = common::Orphan::start(&worktree.join("target/sleep"), fixture.get_temp_path());
        mark_done(&fixture, &ticket);
        let (runs, left) = (orphan.runs(), worktree.exists());
        fs::remove_dir_all(&build).unwrap();
        assert!(!runs && !left, "runs={runs} worktree={left}");
    }

    #[test]
    fn done_ends_no_process_with_a_parent_or_a_program_elsewhere() {
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let worktree = worktree_with_build(&fixture, &ticket);
        let program = worktree.join("target/sleep");
        let orphan = common::Orphan::start(&program, &worktree);

        let mut child = Command::new(&program).arg("600").current_dir(fixture.get_temp_path()).spawn().unwrap();
        mark_done(&fixture, &ticket);
        let output = cleanup(&fixture);
        let alive = child.try_wait().unwrap().is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(alive && worktree.exists(), "a process that still has its parent keeps running, and the worktree");
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(stderr.contains(&format!("process {} (`{} 600`) runs in it", child.id(), program.display())), "{stderr}");

        let elsewhere = common::Orphan::start(Path::new("sleep"), &worktree);
        let output = cleanup(&fixture);
        assert!(elsewhere.runs() && worktree.exists(), "a program outside the worktree keeps running, and the worktree");
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(stderr.contains(&format!("process {} (`sleep 600`) runs in it", elsewhere.pid)), "{stderr}");
        assert!(orphan.runs(), "nothing is ended for a worktree that stays");
        drop(elsewhere);

        let output = cleanup_command(&fixture).arg("--dry-run").output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success(), "{text}");
        assert!(text.contains(&format!("Would end process {} (`{} 600`)", orphan.pid, program.display())), "{text}");
        assert!(text.contains("Would remove"), "{text}");
        assert!(orphan.runs() && worktree.exists(), "a dry run ends nothing");

        let output = cleanup(&fixture);
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success() && text.contains(&format!("Ended process {}", orphan.pid)), "{text}");
        assert!(!orphan.runs() && !worktree.exists());
    }

    #[test]
    fn a_running_job_keeps_the_orphans_of_its_done_ticket() {
        common::require_git();
        let (fixture, ticket) = setup("while [ ! -f \"$LOTAR_TASKS_DIR/../release\" ]; do sleep 0.05; done", true);
        let worktree = worktree_with_build(&fixture, &ticket);
        let orphan = common::Orphan::start(&worktree.join("target/sleep"), &worktree);
        AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_until(|| AgentJobService::queue_stats().running == 1);
        set_status(&fixture, &ticket, "Done", TaskUpdateContext::automation_disabled());
        cleanup(&fixture);
        let kept = orphan.runs() && worktree.exists();
        fs::write(fixture.get_temp_path().join("release"), "").unwrap();
        wait_idle();
        assert!(kept, "nothing is ended while the job runs");
        wait_until(|| !worktree.exists());
        assert!(!orphan.runs(), "the job's end ends it");
    }

    /// A ticket whose fix a merge job landed, still in `Todo`, and its
    /// worktree; `keep` runs before the merge job ends.
    fn landed_open_ticket(keep: impl FnOnce(&TestFixtures, &str, &Path)) -> (TestFixtures, String, std::path::PathBuf) {
        common::require_git();
        let (fixture, ticket) = setup("[ -f fix.txt ] || { echo fix > fix.txt && git add fix.txt && git commit -q -m Fix; }", true);
        let config = fixture.tasks_root.join("config.yml");
        let text = fs::read_to_string(&config).unwrap().replace("states: [Todo, Done]", "states: [Todo, Asked, Done]\n  waiting_states: [Asked]");
        fs::write(&config, text).unwrap();
        let worktree = fixture.get_temp_path().join("worktrees").join(&ticket);
        add_merge_agent(&fixture, &format!("git merge -q --ff-only agent/{ticket}"));
        AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        assert!(worktree.exists(), "the worktree stays until the work landed");
        keep(&fixture, &ticket, &worktree);
        let merge_job = run_merge_job(&fixture, &ticket);
        assert_eq!(merge_job.status, "completed", "{:?}", merge_job.last_message);
        (fixture, ticket, worktree)
    }

    /// The end of a job for another ticket, which retries the cleanup.
    fn end_another_job(fixture: &TestFixtures) {
        let other = TaskCreate { title: "Another ticket".into(), project: Some("SAFE".into()), ..Default::default() };
        let other = TaskService::create(&mut fixture.create_storage(), other).unwrap();
        AgentJobService::start_job_with_tasks_dir(request(&other.id), &fixture.tasks_root).unwrap();
        wait_idle();
        assert!(fixture.get_temp_path().join("worktrees").join(&other.id).exists(), "a ticket without a landing keeps its worktree");
    }

    /// DEV-1712: tickets that wait for a deploy after their merge kept their
    /// worktrees for as long as the deploy took.
    #[test]
    fn a_landed_ticket_loses_its_worktree_before_done_and_a_later_job_gets_a_new_one() {
        let (fixture, ticket, worktree) = landed_open_ticket(|_, _, _| ());
        let root = fixture.get_temp_path();
        let branch = format!("agent/{ticket}");
        assert!(!worktree.exists(), "the merge job's end removes it while the ticket is open");
        assert!(branch_exists(root, &branch), "the branch stays until the ticket is done");

        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        let job = AgentJobService::get_job(&job.id).unwrap();
        assert_eq!(job.status, "completed", "{:?}", job.last_message);
        assert_eq!(job.worktree_path.as_deref().map(Path::new), Some(worktree.as_path()));

        set_status(&fixture, &ticket, "Done", TaskUpdateContext::default());
        assert!(!branch_exists(root, &branch), "Done deletes the branch");
    }

    #[test]
    fn a_landed_open_tickets_worktree_stays_with_uncommitted_or_unlanded_work() {
        let (fixture, ticket, worktree) =
            landed_open_ticket(|fixture, ticket, _| set_status(fixture, ticket, "Asked", TaskUpdateContext::automation_disabled()));
        fs::write(worktree.join("notes.txt"), "notes\n").unwrap();
        set_status(&fixture, &ticket, "Todo", TaskUpdateContext::automation_disabled());
        end_another_job(&fixture);
        assert!(worktree.join("notes.txt").exists(), "uncommitted work keeps it");
        git(&worktree, &["add", "notes.txt"]);
        git(&worktree, &["commit", "-q", "-m", "Work after the merge"]);
        end_another_job(&fixture);
        assert!(worktree.exists(), "a commit after the landing keeps it");
        git(&worktree, &["reset", "-q", "--hard", "HEAD~1"]);
        end_another_job(&fixture);
        assert!(!worktree.exists());
    }

    #[test]
    fn a_landed_open_tickets_worktree_stays_while_a_process_runs_in_it() {
        let mut process = None;
        let (fixture, _, worktree) =
            landed_open_ticket(|_, _, worktree| process = Some(Command::new("sleep").arg("300").current_dir(worktree).spawn().unwrap()));
        assert!(worktree.exists());
        let mut process = process.unwrap();
        process.kill().unwrap();
        process.wait().unwrap();
        end_another_job(&fixture);
        assert!(!worktree.exists(), "a later job end removes it");
    }

    /// The person's answer may go on in the job's thread, which runs there.
    #[test]
    fn a_landed_ticket_that_waits_for_a_person_keeps_its_worktree() {
        let (fixture, ticket, worktree) =
            landed_open_ticket(|fixture, ticket, _| set_status(fixture, ticket, "Asked", TaskUpdateContext::automation_disabled()));
        assert!(worktree.exists());
        set_status(&fixture, &ticket, "Todo", TaskUpdateContext::automation_disabled());
        end_another_job(&fixture);
        assert!(!worktree.exists());
    }

    /// DEV-647: under load `git worktree remove` ran 38 s while Done's
    /// cleanup held the job registry, and every job thread waited for it.
    /// A job for the ticket still waits for the cleanup to end. The fake
    /// git holds the branch deletion that follows the worktree's removal.
    #[test]
    fn done_cleanup_leaves_the_job_registry_free_while_git_removes_the_worktree() {
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let root = fixture.get_temp_path().to_path_buf();
        let worktree = root.join("worktrees").join(&ticket);
        git(&root, &["worktree", "add", "-q", "-b", &format!("agent/{ticket}"), worktree.to_str().unwrap()]);
        let real_git = Command::new("sh").args(["-c", "command -v git"]).output().unwrap();
        let real_git = String::from_utf8(real_git.stdout).unwrap();
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(
            bin.join("git"),
            format!(
                "#!/bin/sh\nif [ \"$1 $2\" = 'branch -D' ]; then touch '{0}/removing'; while [ ! -f '{0}/release' ] && {2}; do sleep 0.05; done; fi\nexec '{1}' \"$@\"\n",
                root.display(),
                real_git.trim(),
                common::while_this_test_runs()
            ),
        )
        .unwrap();
        fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: nextest runs each test in a process of its own.
        unsafe { std::env::set_var("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap())) };

        let done = {
            let tasks_root = fixture.tasks_root.clone();
            let ticket = ticket.clone();
            std::thread::spawn(move || {
                let patch = TaskUpdate { status: Some("Done".into()), ..Default::default() };
                TaskService::update_with_context(
                    &mut lotar::storage::manager::Storage::new(&tasks_root),
                    &ticket,
                    patch,
                    TaskUpdateContext::automation_disabled(),
                )
                .unwrap();
            })
        };
        wait_until(|| root.join("removing").exists() || done.is_finished());
        assert!(root.join("removing").exists(), "Done deletes the agent branch");
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || sender.send(AgentJobService::queue_stats()).unwrap());
        // A held registry blocks until `release`, which comes after this.
        let stats = receiver.recv_timeout(Duration::from_secs(60));
        let start = {
            let tasks_root = fixture.tasks_root.clone();
            let ticket = ticket.clone();
            std::thread::spawn(move || AgentJobService::start_job_with_tasks_dir(request(&ticket), &tasks_root).map(|job| job.id))
        };
        sleep(Duration::from_millis(300));
        let started_early = start.is_finished();
        fs::write(root.join("release"), "").unwrap();
        done.join().unwrap();
        assert!(stats.is_ok(), "the registry is free while git removes the worktree");
        assert!(!started_early, "a job for the ticket waits for its cleanup");
        assert!(!worktree.exists(), "Done removes the worktree");
        start.join().unwrap().unwrap();
        wait_idle();
    }

    /// DEV-721: `git worktree remove`, killed with the agent's `lotar
    /// status Done`, deleted part of the files in place and left the
    /// worktree registered, which later cleanups refused as uncommitted.
    /// Removal now renames the worktree aside first: a deletion cut off
    /// leaves only a folder of trash, which the next removal deletes.
    #[test]
    fn done_cleanup_cut_off_while_deleting_leaves_no_half_removed_worktree() {
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let root = fixture.get_temp_path();
        let worktrees = root.join("worktrees");
        let branch = format!("agent/{ticket}");
        let worktree = worktrees.join(&ticket);
        git(root, &["worktree", "add", "-q", "-b", &branch, worktree.to_str().unwrap()]);
        exclude_target(root);
        // A path too long for the second try, which opens the closed folder,
        // stops the deletion part way.
        let mut deep = root.join("deep");
        fs::create_dir(&deep).unwrap();
        for level in 0..25 {
            let outer = root.join(format!("deep-{level}"));
            fs::create_dir(&outer).unwrap();
            fs::rename(&deep, outer.join("x".repeat(200))).unwrap();
            deep = outer;
        }
        let stuck = worktree.join("target/closed");
        fs::create_dir_all(&stuck).unwrap();
        fs::rename(&deep, stuck.join("deep")).unwrap();
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o000)).unwrap();
        set_status(&fixture, &ticket, "Done", TaskUpdateContext::automation_disabled());

        let trash = worktrees.join(format!(".{ticket}.lotar-removed"));
        assert!(!worktree.exists(), "nothing is left at the worktree's path");
        assert!(trash.exists(), "the cut-off deletion leaves its trash");
        let listed = Command::new("git").args(["worktree", "list", "--porcelain"]).current_dir(root).output().unwrap();
        let listed = String::from_utf8(listed.stdout).unwrap();
        assert!(!listed.contains(&ticket), "git no longer lists the worktree: {listed}");
        assert!(!branch_exists(root, &branch));

        let next = worktrees.join("next");
        git(root, &["worktree", "add", "-q", "-b", "agent/next", next.to_str().unwrap()]);
        lotar::services::agent_job_service::remove_worktree_dir(root, &next, &project_config(&fixture)).unwrap();
        assert!(!next.exists() && !trash.exists(), "the next removal deletes the trash beside it");
    }

    /// DEV-1647: a test killed half way leaves a folder without permissions
    /// in the worktree's own `target/`. The removal deletes it, also in the
    /// trash of an earlier removal and of a worktree git still lists.
    #[test]
    fn a_folder_without_permissions_in_target_goes_with_its_worktree() {
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let root = fixture.get_temp_path();
        let config = project_config(&fixture);
        exclude_target(root);
        // As git lists it.
        let worktrees = fs::canonicalize(root).unwrap().join("worktrees");
        let worktree = worktrees.join(&ticket);
        let trash = worktrees.join(format!(".{ticket}.lotar-removed"));
        let earlier = worktrees.join(".earlier.lotar-removed");
        let add = || git(root, &["worktree", "add", "-q", "--detach", worktree.to_str().unwrap()]);

        add();
        add_closed_folder(&worktree.join("target/tmp"));
        add_closed_folder(&earlier.join("target/tmp"));
        lotar::services::agent_job_service::remove_worktree_dir(root, &worktree, &config).unwrap();
        assert!(!worktree.exists() && !trash.exists(), "the worktree is deleted");
        assert!(!earlier.exists(), "and an earlier removal's trash beside it");

        add();
        add_closed_folder(&worktree.join("target/tmp"));
        fs::rename(&worktree, &trash).unwrap();
        assert!(lotar::services::agent_job_service::prune_missing_worktree(root, &worktree, &config).unwrap());
        assert!(!trash.exists(), "pruning deletes the renamed folder");
    }

    /// DEV-722: a removal cut off between its rename and the deletion of
    /// git's entry leaves a prunable worktree whose branch git refuses to
    /// delete. Done cleanup and `lotar agent worktree cleanup` prune the
    /// entry and delete the renamed folder beside it (DEV-723), then the
    /// branch.
    #[test]
    fn cleanup_prunes_a_worktree_whose_folder_is_gone_and_deletes_its_branch() {
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let root = fixture.get_temp_path();
        let branch = format!("agent/{ticket}");
        let worktree = root.join("worktrees").join(&ticket);
        let trash = root.join("worktrees").join(format!(".{ticket}.lotar-removed"));
        let listed = || String::from_utf8(Command::new("git").args(["worktree", "list", "--porcelain"]).current_dir(root).output().unwrap().stdout).unwrap();
        let cut_off = || {
            git(root, &["worktree", "add", "-q", "-b", &branch, worktree.to_str().unwrap()]);
            fs::rename(&worktree, &trash).unwrap();
            assert!(listed().contains("prunable"), "git lists the gone worktree: {}", listed());
        };

        cut_off();
        set_status(&fixture, &ticket, "Done", TaskUpdateContext::automation_disabled());
        assert!(!listed().contains(&ticket), "Done cleanup prunes the entry: {}", listed());
        assert!(!trash.exists(), "and deletes the renamed folder");
        assert!(!branch_exists(root, &branch), "and deletes the branch");

        cut_off();
        let output = Command::new(crate::common::lotar_bin())
            .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap(), "agent", "worktree", "cleanup", "--delete-branches"])
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .current_dir(root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(!listed().contains(&ticket), "the cleanup command prunes the entry: {}", listed());
        assert!(!trash.exists(), "and deletes the renamed folder");
        assert!(!branch_exists(root, &branch), "and deletes the branch");
    }

    /// DEV-343: Done set while a job still runs for the ticket waits for
    /// the job's end.
    #[test]
    fn done_during_a_job_leaves_the_worktree_to_the_jobs_end() {
        common::require_git();
        let (fixture, ticket) = setup(
            &format!(
                "touch \"$LOTAR_TASKS_DIR/../started\"; while [ ! -f \"$LOTAR_TASKS_DIR/../release\" ] && {}; do sleep 0.05; done",
                common::while_this_test_runs()
            ),
            true,
        );
        let root = fixture.get_temp_path();
        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_until(|| root.join("started").exists());
        let worktree = Path::new(AgentJobService::get_job(&job.id).unwrap().worktree_path.as_deref().unwrap()).to_path_buf();
        set_status(&fixture, &ticket, "Done", TaskUpdateContext::automation_disabled());
        assert!(worktree.exists(), "the running job keeps its worktree");
        fs::write(root.join("release"), "").unwrap();
        wait_idle();
        assert!(!worktree.exists(), "the job's end removes it");
        assert!(!branch_exists(root, &format!("agent/{ticket}")));
    }

    #[test]
    fn inherited_and_profile_git_overrides_cannot_redirect_setup_or_runner() {
        common::require_git();
        let (fixture, ticket) = setup(
            "git rev-parse --show-toplevel > \"$LOTAR_TASKS_DIR/../runner-top\"\ngit rev-parse --path-format=absolute --git-common-dir > \"$LOTAR_TASKS_DIR/../runner-common\"",
            true,
        );
        let (other, _) = setup("exit 0", true);
        let other_root = other.get_temp_path();
        let overrides = [
            ("GIT_DIR", other_root.join(".git").to_string_lossy().to_string()),
            ("GIT_WORK_TREE", other_root.to_string_lossy().to_string()),
            ("GIT_COMMON_DIR", other_root.join(".git").to_string_lossy().to_string()),
            ("GIT_INDEX_FILE", other_root.join(".git/index").to_string_lossy().to_string()),
            ("GIT_CONFIG_COUNT", "1".into()),
            ("GIT_CONFIG_KEY_0", "core.worktree".into()),
            ("GIT_CONFIG_VALUE_0", other_root.to_string_lossy().to_string()),
        ];
        let path = fixture.tasks_root.join("config.yml");
        let mut config: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        config["agents"]["safety"]["env"] = serde_yaml_ng::to_value(overrides.iter().cloned().collect::<std::collections::BTreeMap<_, _>>()).unwrap();
        fs::write(path, serde_yaml_ng::to_string(&config).unwrap()).unwrap();
        wait_worker(worker_command(&fixture, &ticket).envs(overrides).spawn().unwrap());
        let top = fs::read_to_string(fixture.get_temp_path().join("runner-top")).unwrap();
        let common = fs::read_to_string(fixture.get_temp_path().join("runner-common")).unwrap();
        assert_eq!(fs::canonicalize(top.trim()).unwrap(), fs::canonicalize(fixture.get_temp_path().join("worktrees").join(&ticket)).unwrap());
        assert_eq!(fs::canonicalize(common.trim()).unwrap(), fs::canonicalize(fixture.get_temp_path().join(".git")).unwrap());
        assert!(
            !Command::new("git")
                .args(["show-ref", "--verify", &format!("refs/heads/agent/{ticket}")])
                .current_dir(other_root)
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    #[test]
    fn inherited_git_dir_cannot_make_unmerged_cleanup_compare_branch_to_itself() {
        common::require_git();
        let (fixture, ticket) = setup("exit 0", true);
        let root = fixture.get_temp_path();
        let wt = root.join("worktrees").join(&ticket);
        let branch = format!("agent/{ticket}");
        git(root, &["worktree", "add", "-b", &branch, wt.to_str().unwrap()]);
        fs::write(wt.join("unmerged"), "must survive").unwrap();
        git(&wt, &["add", "unmerged"]);
        git(&wt, &["commit", "-m", "Unmerged test work"]);
        let path = fixture.tasks_root.join("SAFE/1.yml");
        let mut task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        task["status"] = "Done".into();
        fs::write(path, serde_yaml_ng::to_string(&task).unwrap()).unwrap();
        let gitdir = Command::new("git").args(["rev-parse", "--absolute-git-dir"]).current_dir(&wt).output().unwrap();
        assert!(gitdir.status.success());
        let gitdir = String::from_utf8(gitdir.stdout).unwrap();
        let result = cleanup_command(&fixture)
            .env("GIT_DIR", gitdir.trim())
            .env("GIT_WORK_TREE", &wt)
            .env("GIT_COMMON_DIR", root.join(".git"))
            .env("GIT_INDEX_FILE", Path::new(gitdir.trim()).join("index"))
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(wt.join("unmerged").exists());
        git(root, &["show-ref", "--verify", &format!("refs/heads/{branch}")]);
    }
}

/// DEV-207: build output that git ignores no longer keeps a finished
/// ticket's worktree (git worktree remove drops it too), unless
/// agent.worktree.cleanup_ignored_files is turned off. A kept worktree is
/// explained in the job log.
#[test]
fn automatic_cleanup_removes_worktrees_with_only_ignored_files_unless_disabled() {
    common::require_git();
    for strict in [false, true] {
        let (fixture, ticket) = setup("mkdir -p build && echo out > build/app.o", true);
        let root = fixture.get_temp_path();
        fs::write(root.join(".gitignore"), "build/\n").unwrap();
        git(root, &["add", ".gitignore"]);
        git(root, &["commit", "-m", "Ignore build output"]);
        if strict {
            let config_path = fixture.tasks_root.join("config.yml");
            let config = fs::read_to_string(&config_path)
                .unwrap()
                .replace("    cleanup_delete_branches: true\n", "    cleanup_delete_branches: true\n    cleanup_ignored_files: false\n");
            fs::write(&config_path, config).unwrap();
        }
        let path = fixture.tasks_root.join("SAFE/1.yml");
        let mut task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        task["status"] = "Done".into();
        fs::write(path, serde_yaml_ng::to_string(&task).unwrap()).unwrap();

        let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
        wait_idle();
        let job = AgentJobService::get_job(&job.id).unwrap();
        assert_eq!(job.status, "completed", "{:?}", job.last_message);
        let worktree = Path::new(job.worktree_path.as_deref().unwrap());
        let kept_note = AgentJobService::events_for(&job.id)
            .iter()
            .any(|event| event.message.as_deref().is_some_and(|m| m.contains("Kept the worktree") && m.contains("build/app.o")));
        if strict {
            assert!(worktree.exists(), "strict cleanup keeps ignored files");
            assert!(kept_note, "a kept worktree is explained in the log");
        } else {
            assert!(!worktree.exists(), "ignored build output must not block cleanup");
            assert!(!kept_note);
        }
    }
}

/// DEV-364: a job that writes build output, in a repository that ignores
/// `target/` and `keep/` and has `cleanup_paths: [target]` configured.
fn build_output_setup(body: &str) -> (TestFixtures, String) {
    let (fixture, ticket) = setup(&format!("mkdir -p target/debug keep && echo bin > target/debug/app && echo out > keep/log\n{body}"), true);
    let root = fixture.get_temp_path();
    fs::write(root.join(".gitignore"), "target/\nkeep/\n").unwrap();
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-m", "Ignore build output"]);
    let config_path = fixture.tasks_root.join("config.yml");
    let config = fs::read_to_string(&config_path)
        .unwrap()
        .replace("states: [Todo, Done]", "states: [Todo, HelpNeeded, Done]")
        .replace("    cleanup_delete_branches: true\n", "    cleanup_delete_branches: true\n    cleanup_paths: [target, ../escape, .git]\n");
    fs::write(&config_path, config).unwrap();
    fs::create_dir_all(root.join("escape")).unwrap();
    (fixture, ticket)
}

fn run_build_output_job(fixture: &TestFixtures, ticket: &str) -> lotar::api_types::AgentJob {
    let job = AgentJobService::start_job_with_tasks_dir(request(ticket), &fixture.tasks_root).unwrap();
    wait_idle();
    let job = AgentJobService::get_job(&job.id).unwrap();
    assert!(Path::new(job.worktree_path.as_deref().unwrap()).join(".git").exists(), "the worktree stays");
    job
}

fn deleted_note(job: &lotar::api_types::AgentJob) -> bool {
    AgentJobService::events_for(&job.id).iter().any(|event| event.message.as_deref().is_some_and(|m| m.contains("Deleted build output `target`")))
}

/// Ending a job with the ticket still open deletes the configured build
/// output and nothing else: unlisted ignored paths, paths outside the
/// worktree and git's metadata stay.
#[test]
fn ending_a_job_deletes_configured_build_output_and_keeps_the_worktree() {
    common::require_git();
    // A folder a killed test left without permissions goes too (DEV-1647).
    let (fixture, ticket) = build_output_setup("mkdir -p target/tmp/closed/inner && chmod 000 target/tmp/closed");
    let job = run_build_output_job(&fixture, &ticket);
    assert_eq!(job.status, "completed", "{:?}", job.last_message);
    let worktree = Path::new(job.worktree_path.as_deref().unwrap());
    assert!(!worktree.join("target").exists(), "configured build output is deleted");
    assert!(worktree.join("keep/log").exists(), "unlisted ignored files stay");
    assert!(fixture.get_temp_path().join("escape").exists(), "paths outside the worktree stay");
    assert!(deleted_note(&job), "the job log says what was deleted");
    let git_dir = Command::new("git").args(["rev-parse", "--absolute-git-dir"]).current_dir(worktree).output().unwrap();
    let git_dir = String::from_utf8(git_dir.stdout).unwrap();
    assert!(fs::read_dir(git_dir.trim()).unwrap().flatten().all(|entry| !entry.file_name().to_string_lossy().starts_with("lotar-cleanup-")));
}

/// A job that hands its ticket back (HelpNeeded) keeps its worktree, but
/// not its build output; a tracked file under a configured path keeps it.
#[test]
fn a_job_ending_with_help_needed_deletes_build_output() {
    common::require_git();
    let lotar_bin = crate::common::lotar_bin();
    let lotar_bin = lotar_bin.display();
    let (fixture, ticket) = build_output_setup("");
    let script = fixture.get_temp_path().join("runner.sh");
    let body = fs::read_to_string(&script).unwrap();
    fs::write(
        &script,
        format!(
            "{body}LOTAR_IGNORE_HOME_CONFIG=1 '{lotar_bin}' --tasks-dir '{}' status \"$LOTAR_TICKET_ID\" HelpNeeded >/dev/null\n",
            fixture.tasks_root.display()
        ),
    )
    .unwrap();
    let job = run_build_output_job(&fixture, &ticket);
    assert_eq!(job.status, "completed", "{:?}", job.last_message);
    let task = fs::read_to_string(fixture.tasks_root.join("SAFE/1.yml")).unwrap();
    assert!(task.contains("status: HelpNeeded"), "{task}");
    let worktree = Path::new(job.worktree_path.as_deref().unwrap());
    assert!(!worktree.join("target").exists());
    assert!(deleted_note(&job));
}

/// Build output stays while another job runs for the ticket: it shares the
/// worktree. So does a configured path that holds tracked files.
#[test]
fn build_output_stays_while_another_job_runs_in_the_worktree() {
    common::require_git();
    use lotar::services::agent_active_jobs::{self, ActiveJob};
    let (fixture, ticket) = build_output_setup("");
    let go = fixture.get_temp_path().join("GO");
    let script = fixture.get_temp_path().join("runner.sh");
    let body = fs::read_to_string(&script).unwrap();
    fs::write(&script, format!("{body}while [ ! -f '{}' ] && {}; do sleep 0.05; done\n", go.display(), common::while_this_test_runs())).unwrap();
    let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
    // A job another (live) process runs for the ticket.
    let elsewhere = ActiveJob {
        job_id: "job-elsewhere".into(),
        ticket_id: ticket.clone(),
        runner: "claude".into(),
        agent: Some("safety".into()),
        owner_pid: 1,
        owner_started: None,
        child_pid: 1,
        started_at: "2026-11-11T00:00:00Z".into(),
        session_id: None,
        merge: false,
        assignee_at_start: None,
        in_setup: false,
        request: None,
        unrouted_request: None,
        fallback_not_before: None,
        fallback_limited: Vec::new(),
        host: Default::default(),
        provider: None,
        starting_since: None,
        child_started: None,
        check: None,
    };
    agent_active_jobs::register(&fixture.tasks_root, &elsewhere);
    fs::write(&go, "").unwrap();
    wait_idle();
    agent_active_jobs::unregister(&fixture.tasks_root, &elsewhere.job_id);
    let job = AgentJobService::get_job(&job.id).unwrap();
    let worktree = Path::new(job.worktree_path.as_deref().unwrap());
    assert!(worktree.join("target/debug/app").exists(), "a running job's build output stays");
    assert!(!deleted_note(&job));

    // With no other job, tracked files under a configured path keep it.
    fs::write(&script, format!("{body}git add -f target/debug/app && git -c commit.gpgsign=false commit -qm 'Track a build file'\n")).unwrap();
    let job = run_build_output_job(&fixture, &ticket);
    assert_eq!(job.status, "completed", "{:?}", job.last_message);
    assert!(Path::new(job.worktree_path.as_deref().unwrap()).join("target/debug/app").exists(), "tracked files are never deleted");
    assert!(!deleted_note(&job));
}

/// DEV-635: a repository that ignores `target/`, with the main checkout's
/// build in `target/debug/app`.
fn cloned_build_setup() -> (TestFixtures, String) {
    let (fixture, ticket) = setup("exit 0", true);
    let root = fixture.get_temp_path();
    fs::write(root.join(".gitignore"), "target/\n").unwrap();
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-m", "Ignore build output"]);
    fs::create_dir_all(root.join("target/debug")).unwrap();
    fs::write(root.join("target/debug/app"), "main").unwrap();
    (fixture, ticket)
}

fn job_note(job: &lotar::api_types::AgentJob, text: &str) -> Option<String> {
    AgentJobService::events_for(&job.id).into_iter().filter_map(|event| event.message).find(|message| message.contains(text))
}

/// A new worktree's build: `Some(app)` with what the cloned `target/debug/app` holds.
fn cloned_app(job: &lotar::api_types::AgentJob) -> Option<String> {
    assert_eq!(job.status, "completed", "a clone never fails the job: {:?}", job.last_message);
    fs::read_to_string(Path::new(job.worktree_path.as_deref().unwrap()).join("target/debug/app")).ok()
}

#[test]
fn a_new_worktree_clones_the_main_checkouts_build() {
    common::require_git();
    let (fixture, ticket) = cloned_build_setup();
    let job = run_build_output_job(&fixture, &ticket);
    let root = fixture.get_temp_path();
    if cfg!(target_os = "macos") {
        assert_eq!(cloned_app(&job).as_deref(), Some("main"));
        assert!(job_note(&job, &format!("Cloned target/ from {} (copy-on-write).", root.display())).is_some(), "the job log names the source");
        assert!(!fs::symlink_metadata(Path::new(job.worktree_path.as_deref().unwrap()).join("target")).unwrap().is_symlink(), "no build root, no link");
    } else {
        assert_eq!(cloned_app(&job), None, "no full copy without clonefile");
        assert!(job_note(&job, "clonefile(2) isn't available on this system; this job builds cold.").is_some());
    }
    assert_eq!(fs::read_to_string(root.join("target/debug/app")).unwrap(), "main", "the source stays");
}

/// The ticket's earlier worktree (a T3 Code thread's, on a branch made from
/// the ticket branch) wins over the main checkout.
#[test]
fn a_new_worktree_clones_the_tickets_earlier_worktree_before_the_main_checkout() {
    common::require_git();
    let (fixture, ticket) = cloned_build_setup();
    let root = fixture.get_temp_path();
    let branch = format!("agent/{ticket}");
    git(root, &["branch", &branch]);
    git(root, &["branch", "t3/topic", &branch]);
    let outside = tempfile::tempdir().unwrap();
    let thread = outside.path().join("t3-tree");
    git(root, &["worktree", "add", "-q", thread.to_str().unwrap(), "t3/topic"]);
    fs::create_dir_all(thread.join("target/debug")).unwrap();
    fs::write(thread.join("target/debug/app"), "earlier").unwrap();
    let job = run_build_output_job(&fixture, &ticket);
    if cfg!(target_os = "macos") {
        assert_eq!(cloned_app(&job).as_deref(), Some("earlier"));
        let thread = fs::canonicalize(&thread).unwrap();
        assert!(job_note(&job, &format!("Cloned target/ from {} (copy-on-write).", thread.display())).is_some());
    } else {
        assert_eq!(cloned_app(&job), None);
    }
}

/// A clone that fails (here an unreadable directory in the build) leaves a
/// cold build and says why; so does a repository with no build at all.
#[test]
fn a_failed_or_missing_clone_leaves_a_cold_build() {
    common::require_git();
    let (fixture, ticket) = cloned_build_setup();
    let locked = fixture.get_temp_path().join("target/debug/locked");
    fs::create_dir_all(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let job = run_build_output_job(&fixture, &ticket);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(cloned_app(&job), None, "no partial target/ stays");
    assert!(job_note(&job, "Couldn't clone target/ from ").is_some_and(|note| note.ends_with("; this job builds cold.")));

    let (fixture, ticket) = setup("exit 0", true);
    let job = run_build_output_job(&fixture, &ticket);
    assert_eq!(cloned_app(&job), None);
    assert!(job_note(&job, "No target/ to clone in an earlier worktree of the ticket or in the main checkout; this job builds cold.").is_some());
}

/// DEV-1257: a new worktree clones the main checkout's `node_modules` where
/// the lockfile is the same (the root); where it differs (`app/`, changed in
/// the main checkout), from an earlier worktree whose lockfile is the same
/// (DEV-1331), and without one the install fills it (`web/`).
#[test]
fn a_new_worktree_clones_node_modules_where_the_lockfile_matches() {
    common::require_git();
    let (fixture, ticket) = setup("exit 0", true);
    let root = fixture.get_temp_path();
    fs::write(root.join(".gitignore"), "node_modules/\n").unwrap();
    for dir in [root.to_path_buf(), root.join("app"), root.join("web")] {
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("package-lock.json"), "{\"lockfileVersion\": 3}\n").unwrap();
    }
    git(root, &["add", ".gitignore", "package-lock.json", "app/package-lock.json", "web/package-lock.json"]);
    git(root, &["commit", "-m", "Add lockfiles"]);
    let elsewhere = tempfile::tempdir().unwrap();
    let earlier = elsewhere.path().join("earlier");
    git(root, &["worktree", "add", "-b", "earlier", earlier.to_str().unwrap()]);
    for (dir, from) in [(root.to_path_buf(), "main"), (root.join("app"), "main"), (root.join("web"), "main"), (earlier.join("app"), "earlier")] {
        fs::create_dir_all(dir.join("node_modules/dep")).unwrap();
        fs::write(dir.join("node_modules/dep/index.js"), from).unwrap();
    }
    for dir in [root.join("app"), root.join("web")] {
        fs::write(dir.join("package-lock.json"), "{\"lockfileVersion\": 3, \"changed\": true}\n").unwrap();
    }
    let job = run_build_output_job(&fixture, &ticket);
    assert_eq!(job.status, "completed", "{:?}", job.last_message);
    let worktree = Path::new(job.worktree_path.as_deref().unwrap());
    let left = "`web` (not from the main checkout: its package-lock.json differs; no earlier worktree on this volume has the same lockfiles and node_modules)";
    assert!(!worktree.join("web/node_modules").exists(), "a different lockfile gets no clone");
    if cfg!(target_os = "macos") {
        assert_eq!(fs::read_to_string(worktree.join("node_modules/dep/index.js")).unwrap(), "main");
        assert_eq!(fs::read_to_string(worktree.join("app/node_modules/dep/index.js")).unwrap(), "earlier");
        let note = job_note(&job, "Cloned node_modules").unwrap();
        let from_earlier = format!("`app` from {}", fs::canonicalize(&earlier).unwrap().display());
        assert!(note.contains("Cloned node_modules (copy-on-write) in `.` from the main checkout, "), "{note}");
        assert!(note.contains(&from_earlier), "{note}");
        assert!(note.contains(&format!("No node_modules cloned, the install fills them: {left}")), "{note}");
    } else {
        assert!(!worktree.join("node_modules").exists(), "no full copy without clonefile");
        assert!(!worktree.join("app/node_modules").exists(), "no full copy without clonefile");
        let note = job_note(&job, "No node_modules cloned").unwrap();
        assert!(note.contains("`.` (the clone from the main checkout failed: "), "{note}");
        assert!(note.contains(left), "{note}");
    }
    assert!(root.join("node_modules/dep/index.js").exists(), "the source stays");
}

/// A job in a repository with the workspace `infra`. The main checkout and the
/// newer of two earlier worktrees have an install without
/// `infra/node_modules`; the older one has it when `infra_has`. Returns the
/// new worktree and the job's note on its `node_modules`.
fn run_workspace_clone_job(name: &str, lockfile: &str, infra_has: bool) -> (TestFixtures, std::path::PathBuf, String) {
    common::require_git();
    let (fixture, ticket) = setup("exit 0", true);
    let root = fixture.get_temp_path();
    fs::write(root.join(".gitignore"), "node_modules/\n").unwrap();
    fs::create_dir_all(root.join("infra")).unwrap();
    fs::write(root.join("infra/package.json"), "{}\n").unwrap();
    fs::write(root.join(name), lockfile).unwrap();
    git(root, &["add", ".gitignore", "infra/package.json", name]);
    git(root, &["commit", "-m", "Add a workspace"]);
    for (tree, nested, age) in [("complete", infra_has, 100), ("gap", false, 0)] {
        let tree_dir = root.join("earlier").join(tree);
        git(root, &["worktree", "add", "-q", "-b", tree, tree_dir.to_str().unwrap()]);
        for dir in ["node_modules/typescript", "infra/node_modules/typescript"].into_iter().take(if nested { 2 } else { 1 }) {
            fs::create_dir_all(tree_dir.join(dir)).unwrap();
            fs::write(tree_dir.join(dir).join("index.js"), tree).unwrap();
        }
        let installed = std::time::SystemTime::now() - Duration::from_secs(age);
        fs::File::open(tree_dir.join("node_modules")).unwrap().set_modified(installed).unwrap();
    }
    fs::create_dir_all(root.join("node_modules/typescript")).unwrap();
    let job = run_build_output_job(&fixture, &ticket);
    assert_eq!(job.status, "completed", "{:?}", job.last_message);
    let note = job_note(&job, "ode_modules").unwrap();
    (fixture, job.worktree_path.unwrap().into(), note)
}

const NPM_WORKSPACE_LOCK: &str = r#"{"lockfileVersion": 3, "packages": {
  "": {"workspaces": ["infra"]}, "infra": {}, "node_modules/infra": {"link": true, "resolved": "infra"},
  "node_modules/typescript": {"version": "7.0.0"}, "infra/node_modules/typescript": {"version": "6.0.0"},
  "infra/node_modules/fsevents": {"version": "2.3.3", "optional": true},
  "../shared/node_modules/typescript": {"version": "5.0.0"}
}}
"#;

/// pnpm 12 writes its own version as a document before the lockfile's.
const PNPM_WORKSPACE_LOCK: &str = "---
lockfileVersion: '9.0'
importers:
  .:
    configDependencies: {}
---
lockfileVersion: '9.0'
importers:
  .:
    dependencies:
      typescript: {specifier: ^7.0.0, version: 7.0.0}
  infra:
    dependencies:
      typescript: {specifier: ^6.0.0, version: 6.0.0}
    optionalDependencies:
      fsevents: {specifier: 2.3.3, version: 2.3.3}
";

/// DEV-1711: a workspace folder's own `node_modules` come along from the
/// root's source, and a source without a package the lockfile puts there is
/// passed over, the main checkout and the newest install included.
#[test]
fn a_new_worktree_clones_the_node_modules_of_workspace_folders() {
    for (name, lockfile) in [("package-lock.json", NPM_WORKSPACE_LOCK), ("pnpm-lock.yaml", PNPM_WORKSPACE_LOCK)] {
        let (_fixture, worktree, note) = run_workspace_clone_job(name, lockfile, true);
        if cfg!(target_os = "macos") {
            for dir in ["node_modules", "infra/node_modules"] {
                let from = fs::read_to_string(worktree.join(dir).join("typescript/index.js")).unwrap_or_default();
                assert_eq!(from, "complete", "{name}: {dir}: {note}");
            }
            assert!(note.contains("`.` (and its workspaces `infra`) from "), "{name}: {note}");
        } else {
            assert!(!worktree.join("node_modules").exists(), "{name}: no full copy without clonefile");
        }
    }
}

/// DEV-1711: with no complete source nothing is cloned, so the gap isn't
/// passed on; the note names what is missing.
#[test]
fn a_source_without_a_workspace_folders_packages_is_not_cloned() {
    for (name, lockfile) in [("package-lock.json", NPM_WORKSPACE_LOCK), ("pnpm-lock.yaml", PNPM_WORKSPACE_LOCK)] {
        let (_fixture, worktree, note) = run_workspace_clone_job(name, lockfile, false);
        assert!(!worktree.join("node_modules").exists(), "{name}: {note}");
        assert!(note.contains("`.` (not from the main checkout: it lacks infra/node_modules/typescript; "), "{name}: {note}");
    }
}

/// DEV-1634: a new worktree's tracked ticket files are clones of an earlier
/// checkout's (a clone keeps the modification time), and the worktree is
/// still what git checks out: a file that differs there comes from the
/// branch, and nothing untracked comes along.
#[test]
fn a_new_worktree_clones_the_tracked_ticket_files() {
    common::require_git();
    let (fixture, ticket) = setup("exit 0", true);
    let root = fixture.get_temp_path();
    let tasks = fixture.tasks_root.strip_prefix(root).unwrap();
    let attachments = tasks.join("SAFE/@attachments");
    fs::create_dir_all(root.join(&attachments)).unwrap();
    for name in ["shot.png", "changed.md"] {
        fs::write(root.join(&attachments).join(name), "committed").unwrap();
    }
    fs::write(root.join("source.rs"), "source").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "Add attachments"]);
    let elsewhere = tempfile::tempdir().unwrap();
    let hook = elsewhere.path().join("post-checkout");
    let ran = elsewhere.path().join("hook.log");
    fs::write(&hook, format!("#!/bin/sh\necho \"$@\" >> '{}'\n", ran.display())).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    git(root, &["config", "core.hooksPath", elsewhere.path().to_str().unwrap()]);
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::write(root.join(&attachments).join("changed.md"), "edited, not committed").unwrap();
    fs::write(root.join(&attachments).join("untracked.md"), "untracked").unwrap();
    for file in [attachments.join("shot.png"), attachments.join("changed.md"), "source.rs".into()] {
        fs::File::options().write(true).open(root.join(file)).unwrap().set_modified(old).unwrap();
    }

    let job = run_build_output_job(&fixture, &ticket);
    assert_eq!(job.status, "completed", "{:?}", job.last_message);
    let worktree = Path::new(job.worktree_path.as_deref().unwrap());
    let modified = |file: &Path| fs::metadata(worktree.join(file)).unwrap().modified().unwrap();
    let cloned = cfg!(target_os = "macos");
    assert_eq!(modified(&attachments.join("shot.png")) == old, cloned, "an unchanged ticket file is a clone");
    assert_ne!(modified(Path::new("source.rs")), old, "a source file gets a new modification time, which builds go by");
    assert_eq!(fs::read_to_string(worktree.join(&attachments).join("changed.md")).unwrap(), "committed");
    assert!(!worktree.join(&attachments).join("untracked.md").exists());
    let status = Command::new("git").args(["status", "--porcelain"]).current_dir(worktree).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&status.stdout), "", "the new worktree is clean");
    assert_eq!(job_note(&job, "tracked files in the tasks folder (copy-on-write)").is_some(), cloned);
    let head = Command::new("git").args(["rev-parse", "HEAD"]).current_dir(worktree).output().unwrap();
    let head = String::from_utf8_lossy(&head.stdout).trim().to_string();
    assert_eq!(fs::read_to_string(&ran).unwrap(), format!("{} {head} 1\n", "0".repeat(head.len())), "the hook runs as after git worktree add");

    fs::write(worktree.join(&attachments).join("shot.png"), "changed by the job").unwrap();
    git(worktree, &["commit", "-am", "Change a ticket file"]);
    assert_eq!(fs::read_to_string(root.join(&attachments).join("shot.png")).unwrap(), "committed", "the source stays");
}

/// DEV-2488: a new worktree whose checkout over the clones failed, and its
/// removal too, isn't taken for one an agent left changes in: the next job
/// completes it.
#[test]
fn a_worktree_left_half_made_by_a_failed_setup_starts_the_next_job_clean() {
    common::require_git();
    let (fixture, ticket) = setup(r#"printf '%s' "$LOTAR_AGENT_PROMPT" > "$(dirname "$0")/prompt""#, true);
    let root = fixture.get_temp_path();
    let attachments = fixture.tasks_root.strip_prefix(root).unwrap().join("SAFE/@attachments");
    fs::create_dir_all(root.join(&attachments)).unwrap();
    fs::write(root.join(&attachments).join("changed.md"), "committed").unwrap();
    // Git writes this one before the ticket files.
    fs::write(root.join(".first"), "first").unwrap();
    fs::write(root.join(".gitattributes"), ".first filter=failing\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "Add attachments"]);
    fs::write(root.join(&attachments).join("changed.md"), "edited, not committed").unwrap();
    // The checkout fails in this filter, which also locks the worktree, so
    // `git worktree remove --force` refuses.
    git(root, &["config", "filter.failing.clean", "cat"]);
    git(root, &["config", "filter.failing.smudge", "touch \"$(git rev-parse --git-dir)/locked\"; exit 1"]);
    git(root, &["config", "filter.failing.required", "true"]);

    let failed = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
    wait_idle();
    let failed = AgentJobService::get_job(&failed.id).unwrap();
    assert_eq!(failed.status, "failed", "{:?}", failed.last_message);
    let message = failed.last_message.unwrap();
    assert!(message.contains("Worktree setup failed"), "{message}");
    let worktree = root.join("worktrees").join(&ticket);
    if cfg!(target_os = "macos") {
        assert_eq!(fs::read_to_string(worktree.join(&attachments).join("changed.md")).unwrap(), "edited, not committed", "a clone stayed");
        assert!(message.contains("removing the half-made worktree") && message.contains(&format!("worktrees/{ticket} failed too")), "{message}");
    }

    git(root, &["config", "--remove-section", "filter.failing"]);
    let next = run_build_output_job(&fixture, &ticket);
    assert_eq!(next.status, "completed", "{:?}", next.last_message);
    assert_eq!(Path::new(next.worktree_path.as_deref().unwrap()).canonicalize().unwrap(), worktree.canonicalize().unwrap());
    assert_eq!(git(&worktree, &["status", "--porcelain"]), "", "the worktree equals its branch");
    assert_eq!(fs::read_to_string(worktree.join(&attachments).join("changed.md")).unwrap(), "committed");
    assert_eq!(git(root, &["for-each-ref", "refs/lotar/left/"]), "", "no clones are kept as changes");
    let prompt = fs::read_to_string(root.join("prompt")).unwrap();
    assert!(!prompt.contains("Uncommitted changes from before this job"), "{prompt}");
    assert_eq!(job_note(&next, "failed setup left half-made").is_some(), cfg!(target_os = "macos"));

    fs::write(worktree.join("notes.txt"), "an agent's work").unwrap();
    run_build_output_job(&fixture, &ticket);
    assert_ne!(git(root, &["for-each-ref", "refs/lotar/left/"]), "", "changes made after the setup finished are kept");
}

/// Git ignores `target/` in the repository and its worktrees.
fn exclude_target(root: &Path) {
    fs::create_dir_all(root.join(".git/info")).unwrap();
    fs::write(root.join(".git/info/exclude"), "target/\n").unwrap();
}

/// A folder with a file in it that a killed test left without permissions.
fn add_closed_folder(parent: &Path) {
    let closed = parent.join("closed");
    fs::create_dir_all(closed.join("inner")).unwrap();
    fs::write(closed.join("inner/app"), "built").unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
}

/// DEV-780: the ticket's folder left with only `target/` (a test run's
/// report written after its worktree was removed) is cleared, so the job
/// gets its worktree; a folder holding anything else stays and fails setup.
#[test]
fn a_leftover_folder_with_only_build_output_gives_way_to_the_worktree() {
    common::require_git();
    let (fixture, ticket) = setup("exit 0", true);
    let leftover = fixture.get_temp_path().join("worktrees").join(&ticket);
    fs::create_dir_all(leftover.join("target/nextest/default")).unwrap();
    fs::write(leftover.join("target/nextest/default/junit.xml"), "<testsuites/>").unwrap();
    add_closed_folder(&leftover.join("target/tmp"));
    let job = run_build_output_job(&fixture, &ticket);
    assert_eq!(job.status, "completed", "{:?}", job.last_message);
    assert!(!leftover.join("target/nextest").exists(), "the leftover report is gone");
    assert!(job_note(&job, "Removed the leftover folder ").is_some_and(|note| note.contains("(only target/, no worktree).")));

    let (fixture, ticket) = setup("exit 0", true);
    let leftover = fixture.get_temp_path().join("worktrees").join(&ticket);
    fs::create_dir_all(leftover.join("target")).unwrap();
    fs::write(leftover.join("notes.md"), "not build output").unwrap();
    let job = AgentJobService::start_job_with_tasks_dir(request(&ticket), &fixture.tasks_root).unwrap();
    wait_idle();
    let job = AgentJobService::get_job(&job.id).unwrap();
    assert_eq!(job.status, "failed", "{:?}", job.last_message);
    assert_eq!(fs::read_to_string(leftover.join("notes.md")).unwrap(), "not build output", "other files stay");
}

fn project_config(fixture: &TestFixtures) -> lotar::config::types::ResolvedConfig {
    lotar::config::resolution::config_for_project(&fixture.tasks_root, Some("SAFE")).unwrap()
}

/// DEV-762: `agent.worktree.build_root` set to a folder outside the
/// repository, on the volume of the main checkout.
fn with_build_root(fixture: &TestFixtures) -> tempfile::TempDir {
    let builds = tempfile::tempdir().unwrap();
    let config_path = fixture.tasks_root.join("config.yml");
    let config = fs::read_to_string(&config_path)
        .unwrap()
        .replace("    cleanup_delete_branches: true\n", &format!("    cleanup_delete_branches: true\n    build_root: '{}'\n", builds.path().display()));
    fs::write(&config_path, config).unwrap();
    builds
}

/// The worktree's `target` links to `<build_root>/<repo>/<ticket>`, which
/// holds the clone of the main checkout's build; a command that deletes
/// the link (plain `cargo clean`) empties the folder and the link comes
/// back; removing the worktree removes the folder.
#[test]
fn a_build_root_holds_the_worktrees_build_until_the_worktree_goes() {
    common::require_git();
    let (fixture, ticket) = cloned_build_setup();
    let root = fixture.get_temp_path();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    git(root, &["commit", "-qam", "Ignore target links too"]);
    let builds = with_build_root(&fixture);
    let job = run_build_output_job(&fixture, &ticket);
    assert_eq!(job.status, "completed", "{:?}", job.last_message);
    let worktree = Path::new(job.worktree_path.as_deref().unwrap());
    let dir = builds.path().join(root.file_name().unwrap()).join(&ticket);
    assert_eq!(fs::read_link(worktree.join("target")).unwrap(), dir, "target/ links into the build root");
    if cfg!(target_os = "macos") {
        assert_eq!(fs::read_to_string(dir.join("debug/app")).unwrap(), "main", "cloned within one volume");
        let cloned = format!("Cloned target/ from {} into {} (copy-on-write).", root.display(), dir.display());
        assert!(job_note(&job, &cloned).is_some());
    } else {
        assert!(dir.is_dir() && !dir.join("debug/app").exists(), "no full copy without clonefile");
    }
    assert_eq!(fs::read_to_string(root.join("target/debug/app")).unwrap(), "main", "the source stays");

    add_closed_folder(&dir.join("tmp"));
    let output = Command::new(crate::common::lotar_bin())
        .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap(), "agent", "worktree", "run", &ticket, "--", "rm", "target"])
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .current_dir(root)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(fs::read_link(worktree.join("target")).unwrap(), dir, "the link comes back");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "the build is gone");

    fs::write(dir.join("app"), "built").unwrap();
    lotar::services::agent_job_service::remove_worktree_dir(root, worktree, &project_config(&fixture)).unwrap();
    assert!(!worktree.exists() && !dir.exists(), "the worktree's build goes with it");
    assert!(builds.path().join(root.file_name().unwrap()).exists(), "other tickets' builds stay");
}

/// DEV-1244: the build root folder of a live worktree went (deleted by
/// hand or by another tool) while its `target` link stayed: cargo then
/// fails with "File exists". The next job in the worktree makes the
/// folder again before its agent starts.
#[test]
fn a_job_recreates_the_deleted_build_root_folder_its_target_links_to() {
    common::require_git();
    let (fixture, ticket) = setup("test -d target", true);
    let root = fixture.get_temp_path();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-qm", "Ignore target links"]);
    let builds = with_build_root(&fixture);
    let first = run_build_output_job(&fixture, &ticket);
    assert_eq!(first.status, "completed", "{:?}", first.last_message);
    let worktree = Path::new(first.worktree_path.as_deref().unwrap()).to_path_buf();
    let dir = builds.path().join(root.file_name().unwrap()).join(&ticket);
    assert_eq!(fs::read_link(worktree.join("target")).unwrap(), dir);

    fs::remove_dir_all(&dir).unwrap();
    let second = run_build_output_job(&fixture, &ticket);
    assert_eq!(second.status, "completed", "the agent finds target/ a folder: {:?}", second.last_message);
    assert_eq!(fs::read_link(worktree.join("target")).unwrap(), dir, "the link stays");
    assert!(dir.is_dir(), "the folder is back");
    assert!(job_note(&second, "Made the missing build root folder").is_some(), "the job log says so");
}

/// Git ignores a link only by a pattern without the trailing slash: with
/// `target/`, the build stays in the worktree, as without a build root.
#[test]
fn a_build_root_needs_target_ignored_as_a_link() {
    common::require_git();
    let (fixture, ticket) = cloned_build_setup();
    let builds = with_build_root(&fixture);
    let job = run_build_output_job(&fixture, &ticket);
    assert_eq!(job.status, "completed", "{:?}", job.last_message);
    let target = Path::new(job.worktree_path.as_deref().unwrap()).join("target");
    assert!(!fs::symlink_metadata(&target).is_ok_and(|meta| meta.is_symlink()), "no link git would list as untracked");
    assert_eq!(fs::read_dir(builds.path()).unwrap().count(), 0);
    assert!(job_note(&job, "needs `target` git-ignored as a link").is_some());
}

/// DEV-778: a removal cut off before it deleted the worktree's build in the
/// build root (here a build it can't delete) leaves the folder with no link
/// to it, and a cleanup cut off leaves its parked folder. The next
/// `lotar agent worktree cleanup` and the next removal delete them; the
/// builds of a live worktree and of one being added stay.
#[test]
fn leftover_builds_in_the_build_root_go_with_the_next_removal_or_cleanup() {
    common::require_git();
    let (fixture, ticket) = cloned_build_setup();
    let root = fixture.get_temp_path();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    git(root, &["commit", "-qam", "Ignore target links too"]);
    let builds = with_build_root(&fixture);
    let config = project_config(&fixture);
    let job = run_build_output_job(&fixture, &ticket);
    assert_eq!(job.status, "completed", "{:?}", job.last_message);
    let worktree = Path::new(job.worktree_path.as_deref().unwrap()).to_path_buf();
    let repo_dir = builds.path().join(root.file_name().unwrap());
    let orphan = repo_dir.join(&ticket);
    // DEV-1633.
    let build_with_closed_folder = || add_closed_folder(&orphan.join("debug"));
    build_with_closed_folder();
    let parked = repo_dir.join(format!(".{ticket}.lotar-cleanup-job-1"));
    fs::create_dir_all(&parked).unwrap();
    fs::write(parked.join("app"), "built").unwrap();
    let next = root.join("worktrees").join("next");
    git(root, &["worktree", "add", "-q", "-b", "agent/next", next.to_str().unwrap()]);
    fs::create_dir_all(repo_dir.join("next")).unwrap();
    std::os::unix::fs::symlink(repo_dir.join("next"), next.join("target")).unwrap();
    // `git worktree add` made the folder, but doesn't list it yet.
    fs::create_dir_all(worktree.with_file_name("adding")).unwrap();
    fs::create_dir_all(repo_dir.join("adding")).unwrap();

    lotar::services::agent_job_service::remove_worktree_dir(root, &worktree, &config).unwrap();
    assert!(!worktree.exists() && !orphan.exists(), "the build goes with its worktree");

    build_with_closed_folder();
    fs::create_dir_all(&parked).unwrap();
    let output = Command::new(crate::common::lotar_bin())
        .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap(), "agent", "worktree", "cleanup"])
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .current_dir(root)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(!orphan.exists() && !parked.exists(), "cleanup deletes the leftover build and the parked one");
    assert!(repo_dir.join("next").exists() && repo_dir.join("adding").exists(), "live builds stay");

    let gone = repo_dir.join("gone");
    fs::create_dir_all(&gone).unwrap();
    lotar::services::agent_job_service::remove_worktree_dir(root, &next, &config).unwrap();
    assert!(!gone.exists() && !repo_dir.join("next").exists(), "the next removal sweeps too");
    assert!(repo_dir.join("adding").exists(), "a worktree being added keeps its build");
}

/// DEV-1633: the warning about a leftover build that can't be deleted names
/// the path inside it that failed.
#[cfg(target_os = "macos")]
#[test]
fn a_leftover_build_that_stays_is_a_warning_naming_the_path_that_failed() {
    common::require_git();
    let (fixture, _) = setup("exit 0", true);
    let root = fixture.get_temp_path();
    let builds = with_build_root(&fixture);
    let orphan = builds.path().join(root.file_name().unwrap()).join("gone");
    let locked = orphan.join("debug/deps/locked");
    fs::create_dir_all(locked.parent().unwrap()).unwrap();
    fs::write(&locked, "built").unwrap();
    // An immutable file: no permission change makes it deletable.
    let chflags = |flag: &str| assert!(Command::new("/usr/bin/chflags").arg(flag).arg(&locked).status().unwrap().success());
    chflags("uchg");
    let output = Command::new(crate::common::lotar_bin())
        .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap(), "agent", "worktree", "cleanup"])
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .current_dir(root)
        .output()
        .unwrap();
    chflags("nouchg");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Could not delete the leftover build") && stderr.contains("gone/debug/deps/locked: "), "{stderr}");
}

/// DEV-841: a build root set only in a project's config is swept too: the
/// orphan build of a ticket with no worktree goes, a listed worktree's
/// build stays, and `--dry-run` deletes nothing.
#[test]
fn cleanup_sweeps_a_build_root_set_only_for_a_project() {
    common::require_git();
    let (fixture, ticket) = setup("exit 0", true);
    let root = fixture.get_temp_path();
    let builds = tempfile::tempdir().unwrap();
    let lotar = |args: &[&str]| {
        let output = Command::new(crate::common::lotar_bin())
            .args(["--tasks-dir", fixture.tasks_root.to_str().unwrap()])
            .args(args)
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .current_dir(root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    };
    lotar(&["config", "set", "agent_worktree_build_root", builds.path().to_str().unwrap(), "-p", "SAFE"]);
    let repo_dir = builds.path().join(root.file_name().unwrap());
    let orphan = repo_dir.join(&ticket);
    fs::create_dir_all(&orphan).unwrap();
    fs::write(orphan.join("app"), "built").unwrap();
    let live = root.join("worktrees").join("live");
    git(root, &["worktree", "add", "-q", "-b", "agent/live", live.to_str().unwrap()]);
    fs::create_dir_all(repo_dir.join("live")).unwrap();

    lotar(&["agent", "worktree", "cleanup", "--dry-run"]);
    assert!(orphan.join("app").exists(), "--dry-run deletes nothing");
    lotar(&["agent", "worktree", "cleanup"]);
    assert!(!orphan.exists(), "the project's build root is swept");
    assert!(repo_dir.join("live").exists(), "a listed worktree's build stays");
}

/// DEV-778: a job's end parks the ticket's build in the build root to
/// delete it; parked folders a cut-off cleanup left go with the next one.
#[test]
fn ending_a_job_deletes_the_tickets_parked_builds_in_the_build_root() {
    common::require_git();
    let (fixture, ticket) = build_output_setup("exit 0");
    let root = fixture.get_temp_path();
    fs::write(root.join(".gitignore"), "/target\nkeep/\n").unwrap();
    git(root, &["commit", "-qam", "Ignore target links too"]);
    let builds = with_build_root(&fixture);
    let repo_dir = builds.path().join(root.file_name().unwrap());
    let parked = repo_dir.join(format!(".{ticket}.lotar-cleanup-job-1"));
    fs::create_dir_all(&parked).unwrap();
    let other = repo_dir.join(".OTHER-1.lotar-cleanup-job-1");
    fs::create_dir_all(&other).unwrap();
    let job = run_build_output_job(&fixture, &ticket);
    assert_eq!(job.status, "completed", "{:?}", job.last_message);
    assert!(deleted_note(&job), "the job log says what was deleted");
    assert_eq!(fs::read_dir(repo_dir.join(&ticket)).unwrap().count(), 0, "the build folder empties");
    assert!(!parked.exists(), "the leftover parked build goes");
    assert!(other.exists(), "another ticket's cleanup isn't this job's");
}

/// DEV-1854: the first job edits a tracked file, adds one and is killed; the
/// later ones change nothing and save their prompt.
const KILLED_THEN_IDLE: &str = r#"root=$(dirname "$0")
if [ ! -e "$root/first" ]; then
  touch "$root/first"
  echo reverted > notes.txt
  echo new > added.txt
  kill -KILL $$
fi
printf '%s' "$LOTAR_AGENT_PROMPT" > "$root/prompt""#;

/// DEV-1854: a killed job's uncommitted changes aren't the next job's work:
/// they move to a commit off the branch, which later jobs' prompts name.
#[test]
fn a_killed_jobs_changes_are_kept_and_told_but_not_committed_as_the_next_jobs_work() {
    common::require_git();
    let (fixture, ticket) = setup(KILLED_THEN_IDLE, true);
    let root = fixture.get_temp_path();
    fs::write(root.join("notes.txt"), "fixed\n").unwrap();
    git(root, &["add", "notes.txt"]);
    git(root, &["commit", "-qm", "The fix"]);

    let killed = run_build_output_job(&fixture, &ticket);
    assert_eq!(killed.status, "failed", "{:?}", killed.last_message);
    let worktree = Path::new(killed.worktree_path.as_deref().unwrap()).to_path_buf();
    assert_eq!(fs::read_to_string(worktree.join("notes.txt")).unwrap(), "reverted\n");

    let next = run_build_output_job(&fixture, &ticket);
    assert_eq!(next.status, "completed", "{:?}", next.last_message);
    let branch = format!("agent/{ticket}");
    assert_eq!(git(root, &["log", "--format=%s", &format!("main..{branch}")]).trim(), "", "nothing is committed as the next job's work");
    assert_eq!(fs::read_to_string(worktree.join("notes.txt")).unwrap(), "fixed\n");
    assert!(!worktree.join("added.txt").exists());

    let refs = git(root, &["for-each-ref", "--format=%(objectname)", &format!("refs/lotar/left/{branch}/")]);
    let commit = refs.trim();
    assert_eq!(commit.lines().count(), 1, "one commit holds the changes: {refs:?}");
    assert_eq!(git(root, &["show", &format!("{commit}:notes.txt")]).trim(), "reverted");
    assert_eq!(git(root, &["show", &format!("{commit}:added.txt")]).trim(), "new");
    assert!(job_note(&next, commit).is_some_and(|note| note.contains(&killed.id)), "the job log names the commit and the killed job");
    let told = |when: &str| {
        let prompt = fs::read_to_string(root.join("prompt")).unwrap();
        assert!(prompt.contains(&commit[..12]) && prompt.contains(&killed.id), "{when}: {prompt}");
    };
    told("the next job");
    run_build_output_job(&fixture, &ticket);
    told("a later job, as the next one may not have been the one to take the work over");
}
