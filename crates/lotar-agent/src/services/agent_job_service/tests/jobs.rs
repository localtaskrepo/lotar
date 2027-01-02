use super::*;
use crate::config::AgentConfigExt;

#[test]
fn worktree_helpers_sanitize_branch_names() {
    let suffix = sanitize_worktree_token("TEST-1 / scratch");
    assert_eq!(suffix, "TEST-1---scratch");
    let branch = build_worktree_branch("agent", &suffix);
    assert_eq!(branch, "agent/TEST-1---scratch");
}

#[test]
fn resolve_worktree_root_defaults_to_parent_dir() {
    let dir = tempdir().unwrap();
    let repo_root = dir.path().join("repo");
    fs::create_dir_all(&repo_root).unwrap();
    let resolved = resolve_worktree_root(&repo_root, None).unwrap();
    let display = resolved.to_string_lossy();
    assert!(display.contains(".lotar-worktrees"));
}

/// DEV-1260: `{repo}` in `agent.worktree.dir` is the repository's folder
/// name, so one home setting keeps each repository's worktrees apart.
#[test]
fn worktree_dir_puts_the_repo_name_for_its_placeholder() {
    let repo_root = std::path::Path::new("/work/lotar");
    assert_eq!(resolve_worktree_root(repo_root, Some("/Volumes/Builds/worktrees/{repo}")).unwrap(), std::path::Path::new("/Volumes/Builds/worktrees/lotar"));
    assert_eq!(resolve_worktree_root(repo_root, Some("trees/{repo}")).unwrap(), std::path::Path::new("/work/trees/lotar"));
    assert_eq!(resolve_worktree_root(repo_root, Some("/Volumes/Builds/worktrees")).unwrap(), std::path::Path::new("/Volumes/Builds/worktrees"));
}

#[test]
fn a_worktree_job_may_write_the_git_dir_of_a_checkout_whose_git_is_a_file() {
    let tmp = tempdir().unwrap();
    let main = tmp.path().join("main");
    let git_dir = tmp.path().join("git-data");
    let init = crate::utils::git::git_command(tmp.path())
        .args(["init", "--quiet", "--separate-git-dir", &git_dir.to_string_lossy(), &main.to_string_lossy()])
        .output()
        .unwrap();
    assert!(init.status.success(), "{}", String::from_utf8_lossy(&init.stderr));
    let tasks_dir = main.join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let worktree = tmp.path().join("worktree");
    std::fs::create_dir_all(&worktree).unwrap();

    let dirs = extra_writable_dirs(&worktree, &tasks_dir, false);
    assert!(dirs.contains(&git_dir.canonicalize().unwrap()), "{dirs:?}");
}

fn git_ok(dir: &std::path::Path, args: &[&str]) {
    let output = crate::utils::git::git_command(dir).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// A slow `git status` at a job's end is tried again, and the work the agent
/// left is still committed; when it stays slow, the failure says that the
/// agent had finished (DEV-1619). Git is slow here through its fsmonitor hook.
#[cfg(unix)]
#[test]
fn a_slow_git_at_the_jobs_end_is_tried_again_before_the_job_fails() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir().unwrap();
    let repo = tmp.path();
    git_ok(repo, &["init", "--quiet"]);
    for (key, value) in [("user.name", "Agent Tests"), ("user.email", "agent-tests@example.com"), ("commit.gpgsign", "false")] {
        git_ok(repo, &["config", key, value]);
    }
    fs::write(repo.join("file"), "a").unwrap();
    git_ok(repo, &["add", "file"]);
    git_ok(repo, &["commit", "--quiet", "-m", "init"]);
    let hook = repo.join(".git").join("slow-fsmonitor");
    fs::write(&hook, "#!/bin/sh\nsleep 1\nprintf 'token\\0/\\0'\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    git_ok(repo, &["config", "core.fsmonitor", &hook.to_string_lossy()]);
    fs::write(repo.join("file"), "b").unwrap();
    // Reads get a first limit shorter than the hook; add and commit keep theirs.
    let git = |retry: Duration| {
        move |root: &std::path::Path, args: &[&str]| {
            let mut git = git_command(root);
            git.args(args).retry(retry);
            if args[0] == "status" {
                git.timeout(Duration::from_millis(200));
            }
            git
        }
    };

    let error = commit_leftovers(repo, "TKO-1 The title", git(Duration::from_millis(200))).unwrap_err().to_string();
    assert!(error.starts_with("The agent finished, but LoTaR could not check "), "{error}");
    assert!(error.ends_with("git status --porcelain: git did not finish within 0s, nor within 0s when tried again"), "{error}");

    let note = commit_leftovers(repo, "TKO-1 The title", git(Duration::from_secs(120))).unwrap();
    assert_eq!(note.as_deref(), Some("Committed changes the agent left uncommitted: TKO-1 The title"));
}

/// DEV-2304: the title on one line; without a readable ticket the commit is
/// still made, named after its ID.
#[test]
fn the_leftover_commit_is_named_after_the_ticket() {
    let tmp = tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("TKO")).unwrap();
    let ticket = |number: u32, title: &str| {
        let yaml = format!("title: {title}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n");
        fs::write(tasks_dir.join("TKO").join(format!("{number}.yml")), yaml).unwrap();
    };
    ticket(1, "\"Fix `a` and\\n $(b)\"");
    ticket(2, "\" \"");
    assert_eq!(leftover_commit_message(&tasks_dir, "TKO-1"), "TKO-1 Fix `a` and $(b)");
    for id in ["TKO-2", "TKO-9"] {
        assert_eq!(leftover_commit_message(&tasks_dir, id), format!("{id} Changes the agent left uncommitted"));
    }
}

/// A `git status` that fails is no clean worktree (DEV-1619).
#[test]
fn a_worktree_git_cant_read_at_the_jobs_end_fails_the_job() {
    let tmp = tempdir().unwrap();
    fs::write(tmp.path().join(".git"), "gitdir: /nowhere\n").unwrap();
    let error = commit_leftovers(tmp.path(), "TKO-1 The title", job_git).unwrap_err().to_string();
    assert!(error.starts_with("The agent finished, but LoTaR could not check "), "{error}");
}

/// A repository with `files` tracked files under `files/` and a ticket
/// worktree on `agent/T-1` that lost all of them.
fn half_deleted_worktree(files: usize) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let tmp = tempdir().unwrap();
    let main = tmp.path().join("main");
    std::fs::create_dir_all(main.join("files")).unwrap();
    for index in 0..files {
        std::fs::write(main.join("files").join(format!("{index}.txt")), "kept\n").unwrap();
    }
    git_ok(&main, &["init", "--quiet"]);
    git_ok(&main, &["add", "."]);
    git_ok(&main, &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "init"]);
    let worktree = tmp.path().join("wt");
    git_ok(&main, &["worktree", "add", "--quiet", "-b", "agent/T-1", &worktree.to_string_lossy()]);
    std::fs::remove_dir_all(worktree.join("files")).unwrap();
    (tmp, main, worktree)
}

#[test]
fn a_reused_worktree_gets_its_mass_deleted_files_back() {
    let (_tmp, main, worktree) = half_deleted_worktree(MASS_DELETION + 1);
    let note = restore_mass_deletion(&main, &worktree).unwrap().unwrap();
    assert!(note.contains(&format!("Restored {} tracked files", MASS_DELETION + 1)), "{note}");
    assert!(deleted_files(&worktree).unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(worktree.join("files").join("7.txt")).unwrap(), "kept\n");
}

#[test]
fn a_few_deleted_files_are_left_to_the_agent() {
    let (_tmp, main, worktree) = half_deleted_worktree(MASS_DELETION);
    assert!(restore_mass_deletion(&main, &worktree).unwrap().is_none());
    assert_eq!(deleted_files(&worktree).unwrap().len(), MASS_DELETION);
}

#[test]
fn a_mass_deletion_on_a_branch_with_commits_stops_the_job() {
    let (_tmp, main, worktree) = half_deleted_worktree(MASS_DELETION + 1);
    git_ok(
        &worktree,
        &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "--allow-empty", "-m", "work"],
    );
    let err = restore_mass_deletion(&main, &worktree).unwrap_err().to_string();
    assert!(err.contains("has commits beyond main"), "{err}");
    assert_eq!(deleted_files(&worktree).unwrap().len(), MASS_DELETION + 1);
}

fn worktree_config() -> ResolvedConfig {
    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    config.agent_mut().agent_worktree.enabled = true;
    config
}

#[test]
fn a_continued_session_gets_its_worktrees_mass_deleted_files_back() {
    let (_tmp, main, worktree) = half_deleted_worktree(MASS_DELETION + 1);
    let context = continued_worktree_context(&main.join(".tasks"), &worktree, &worktree_config()).unwrap();
    assert!(context.note.unwrap_or_default().contains(&format!("Restored {} tracked files", MASS_DELETION + 1)));
    assert_eq!(context.worktree_branch.as_deref(), Some("agent/T-1"));
    assert!(deleted_files(&worktree).unwrap().is_empty());
}

#[test]
fn a_continued_session_on_a_branch_with_commits_and_a_mass_deletion_stops_the_job() {
    let (_tmp, main, worktree) = half_deleted_worktree(MASS_DELETION + 1);
    git_ok(
        &worktree,
        &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "--allow-empty", "-m", "work"],
    );
    let Err(err) = continued_worktree_context(&main.join(".tasks"), &worktree, &worktree_config()) else { panic!("the job started") };
    let err = err.to_string();
    assert!(err.contains("has commits beyond main"), "{err}");
    assert_eq!(deleted_files(&worktree).unwrap().len(), MASS_DELETION + 1);
}

/// DEV-2496: in a worktree a later job's failed setup left half-made, what
/// differs from the branch are clones: a continued session starts with the
/// branch's files, and the clones aren't kept as an earlier job's changes.
#[test]
fn a_continued_session_starts_clean_in_a_half_made_worktree() {
    let (_tmp, main, worktree) = half_deleted_worktree(2);
    let path = worktree.to_string_lossy();
    git_ok(&main, &["worktree", "remove", "--force", &path]);
    git_ok(&main, &["worktree", "add", "--quiet", "--no-checkout", &path, "agent/T-1"]);
    std::fs::create_dir(worktree.join("files")).unwrap();
    std::fs::write(worktree.join("files/0.txt"), "a clone of another version\n").unwrap();
    let (git_dir, _) = crate::utils::git::metadata_dirs(&worktree.join(".git")).unwrap();
    std::fs::write(git_dir.join("lotar-checkout-incomplete"), "").unwrap();
    let start = || {
        let context = continued_worktree_context(&main.join(".tasks"), &worktree, &worktree_config()).unwrap();
        settle_left_changes("job-continued", &main.join(".tasks"), "T-1", &worktree, "agent/T-1", Some("session")).unwrap();
        (context.note.unwrap_or_default(), git_stdout(&main, &["for-each-ref", "refs/lotar/left/"]).unwrap())
    };

    let (note, left) = start();
    assert_eq!(left, "", "no clones are kept as changes");
    assert!(note.contains("Completed the checkout"), "{note}");
    assert_eq!(git_stdout(&worktree, &["status", "--porcelain"]).unwrap(), "");
    assert_eq!(std::fs::read_to_string(worktree.join("files/0.txt")).unwrap(), "kept\n");

    std::fs::write(worktree.join("notes.txt"), "an agent's work").unwrap();
    let (note, left) = start();
    assert_eq!(note, "");
    assert_ne!(left, "", "changes made after the checkout was completed are kept");
}

#[test]
fn context_append_respects_limit() {
    let dir = tempdir().unwrap();
    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    config.agent_mut().agent_context_enabled = true;

    let mut messages = Vec::new();
    for idx in 0..30 {
        messages.push(build_user_message(&format!("msg-{idx}")));
    }
    AgentContextService::append_messages(dir.path(), &config, "TEST-1", messages, Some(5)).unwrap();

    let loaded = AgentContextService::load(dir.path(), &config, "TEST-1").unwrap().unwrap();
    assert_eq!(loaded.messages.len(), 5);
    assert!(loaded.messages.last().unwrap().content.contains("msg-29"));
}

#[test]
#[cfg(feature = "machine")]
fn a_held_job_waits_for_memory_even_with_a_free_slot() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        crate::utils::paths::global_config_path(&tasks_dir),
        "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: true\n  worktree:\n    enabled: false\n",
    )
    .unwrap();
    Storage::new(&tasks_dir)
        .add(&crate::storage::task::Task::new(tasks_dir.clone(), "Held job".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
        .unwrap();
    // SAFETY: test-local override of the queue directory (nextest runs
    // each test in its own process).
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
    crate::services::memory_gate::hold_for_test("macOS reports memory pressure warn");

    // No slot limit: only the hold keeps the job queued, also when the
    // queue is tried again (DEV-623).
    let request = AgentJobCreateRequest { prompt: "${{ticket.id}} ${{ticket.title}}: do the thing".to_string(), ..dev56_job_request("AJB-1") };
    let job = AgentJobService::start_job_with_tasks_dir(request, &tasks_dir).unwrap();
    assert_eq!(job.status, "queued");
    process_pending_queue();
    assert!(AgentJobService::waiting_reason(&job.id).unwrap().starts_with("it waits for memory: macOS reports memory pressure warn"));
}

/// Runs `body` on a thread that waits for a free process, as a job's own
/// does, while the user's process limit refuses every start.
#[cfg(target_os = "macos")]
fn at_the_process_limit<T>(body: impl FnOnce() -> T) -> T {
    let before = set_process_limit(1);
    let _patience = crate::utils::spawn::StartPatience::up_to(PATIENT);
    let result = body();
    set_process_limit(before);
    result
}

/// How long the starts in [`at_the_process_limit`] wait.
#[cfg(target_os = "macos")]
const PATIENT: Duration = Duration::from_secs(20);

/// DEV-2486 review: a job's thread waits for a free process, but not while
/// it holds a lock that web requests or other jobs' starts wait for.
#[test]
#[cfg(target_os = "macos")]
fn no_start_waits_for_a_free_process_under_a_shared_lock() {
    let tmp = tempfile::tempdir().unwrap();
    // SAFETY: test-local override (nextest runs each test in its own process).
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
    let refused_at_once = || {
        let started = Instant::now();
        let refused = crate::utils::spawn::output(&mut Command::new("true")).unwrap_err();
        assert_eq!(refused.raw_os_error(), Some(libc::EAGAIN));
        started.elapsed() < PATIENT / 2
    };
    let (slots, registry, cleanup) = at_the_process_limit(|| {
        let slots = {
            let _slots = crate::services::agent_active_jobs::lock_mac_slots().unwrap();
            refused_at_once()
        };
        let registry = {
            let _registry = JOB_REGISTRY.lock().unwrap();
            refused_at_once()
        };
        let (held, _claim) = CleanupClaim::take(JOB_REGISTRY.lock().unwrap(), "AJB-1");
        drop(held);
        (slots, registry, refused_at_once())
    });
    assert!(slots, "waited with this machine's slot lock held");
    assert!(registry, "waited with the job registry held");
    assert!(cleanup, "waited with the ticket's worktrees claimed");
}

/// DEV-2486 review: the end of a job starts the next queued one on the same
/// thread, which reads memory with `sysctl` under both locks.
#[test]
#[cfg(all(target_os = "macos", feature = "machine"))]
fn a_pass_over_the_queue_does_not_wait_for_a_free_process() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        crate::utils::paths::global_config_path(&tasks_dir),
        "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: true\n  worktree:\n    enabled: false\n",
    )
    .unwrap();
    Storage::new(&tasks_dir)
        .add(&crate::storage::task::Task::new(tasks_dir.clone(), "Held job".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
        .unwrap();
    // SAFETY: test-local overrides (nextest runs each test in its own
    // process): the queue directory, and memory read from the system.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
        std::env::remove_var("LOTAR_MEMORY_READING");
    }
    crate::services::memory_gate::hold_for_test("macOS reports memory pressure warn");
    let job = AgentJobService::start_job_with_tasks_dir(dev56_job_request("AJB-1"), &tasks_dir).unwrap();
    assert_eq!(job.status, "queued");

    let pass = at_the_process_limit(|| {
        crate::services::memory_gate::forget_reading_for_test();
        let started = Instant::now();
        process_pending_queue();
        started.elapsed()
    });
    assert!(pass < PATIENT / 2, "the pass held the job registry for {pass:?}");
}

/// A job that waits for a free process in its worktree setup, with the rules
/// `on` of its cancel. The limit refuses every start until the caller sets
/// the one returned.
#[cfg(target_os = "macos")]
fn job_waiting_for_a_free_process(tmp: &std::path::Path, on: &str) -> (std::path::PathBuf, String, libc::rlim_t) {
    let main = tmp.join("main");
    let tasks_dir = main.join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(
        crate::utils::paths::global_config_path(&tasks_dir),
        format!("default:\n  project: AJB\nagent:\n  worktree:\n    enabled: true\n    dir: {}\n", tmp.join("trees").display()),
    )
    .unwrap();
    fs::write(tasks_dir.join("automation.yml"), format!("automation:\n  rules:\n    - name: End\n      on:\n        job_cancelled:\n{on}")).unwrap();
    Storage::new(&tasks_dir)
        .add(&crate::storage::task::Task::new(tasks_dir.clone(), "Waits".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
        .unwrap();
    git_ok(&main, &["init", "--quiet"]);
    git_ok(&main, &["add", "."]);
    git_ok(&main, &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "init"]);
    // SAFETY: test-local overrides (nextest runs each test in its own process).
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.join("queue"));
        std::env::set_var(crate::trust::TRUST_ALL_ENV, "1");
    }
    let before = set_process_limit(1);
    let job = AgentJobService::start_job_with_tasks_dir(dev56_job_request("AJB-1"), &tasks_dir).unwrap();
    thread::sleep(Duration::from_secs(2));
    assert_eq!(AgentJobService::get_job(&job.id).unwrap().status, "queued", "it waits in its setup");
    assert_eq!(AgentJobService::queue_stats().running, 1, "it holds its slot");
    (tasks_dir, job.id, before)
}

/// Whether the one job of the test gives its slot back within `limit`.
#[cfg(target_os = "macos")]
fn slot_is_free_within(limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while AgentJobService::queue_stats().running > 0 {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
    true
}

/// DEV-2493: a cancelled job kept its slot for the rest of the 10 minutes it
/// waits for a free process.
#[test]
#[cfg(target_os = "macos")]
fn a_job_cancelled_while_it_waits_for_a_free_process_frees_its_slot() {
    let tmp = tempdir().unwrap();
    let (_, job, before) = job_waiting_for_a_free_process(tmp.path(), "          comment: cancelled\n");
    AgentJobService::cancel_job(&job).unwrap();
    let freed = slot_is_free_within(Duration::from_secs(20));
    set_process_limit(before);
    assert!(freed, "the cancelled job still holds its slot");
    assert_eq!(AgentJobService::get_job(&job).unwrap().status, "cancelled");
}

/// DEV-2493: `lotar agent cancel` in another process leaves a request.
#[test]
#[cfg(target_os = "macos")]
fn a_cancel_from_another_process_ends_the_wait_for_a_free_process() {
    let tmp = tempdir().unwrap();
    let (tasks_dir, job, before) = job_waiting_for_a_free_process(tmp.path(), "          comment: cancelled\n");
    assert!(crate::services::agent_active_jobs::request_cancel(&tasks_dir, &job));
    let freed = slot_is_free_within(Duration::from_secs(20));
    set_process_limit(before);
    assert!(freed, "the cancelled job still holds its slot");
    assert_eq!(AgentJobService::get_job(&job).unwrap().status, "cancelled", "not failed");
}

/// DEV-2493: the cancel ends the job's own wait, not its end rules'.
#[test]
#[cfg(target_os = "macos")]
fn a_cancelled_jobs_end_rules_still_wait_for_a_free_process() {
    let tmp = tempdir().unwrap();
    let ran = tmp.path().join("ran");
    let (_, job, before) = job_waiting_for_a_free_process(tmp.path(), &format!("          run: touch {}\n", ran.display()));
    AgentJobService::cancel_job(&job).unwrap();
    let freed_early = slot_is_free_within(Duration::from_secs(4));
    set_process_limit(before);
    assert!(!freed_early, "the rule's command didn't wait");
    assert!(slot_is_free_within(Duration::from_secs(60)));
    assert!(ran.exists(), "the rule's command ran once a process was free");
}

/// Runs a merge of a branch that needs a rebase onto main, refuses every
/// start after the git call that ends in `last(main's commit)`, and cancels
/// the merge while it waits. `lift`: processes are free again right then, not
/// once the job has ended. Returns the git calls after that one.
#[cfg(target_os = "macos")]
fn git_calls_of_a_merge_cancelled_after(last: impl Fn(&str) -> String, lift: bool) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir().unwrap();
    let main = tmp.path().join("main");
    let tasks_dir = main.join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(
        crate::utils::paths::global_config_path(&tasks_dir),
        format!(
            "default:\n  project: AJB\nagent:\n  worktree:\n    enabled: true\n    dir: {}\n  merge:\n    checks: ['true']\nagents:\n  merge:\n    runner: command\n    command: 'true'\n",
            tmp.path().join("trees").display()
        ),
    )
    .unwrap();
    Storage::new(&tasks_dir)
        .add(&crate::storage::task::Task::new(tasks_dir.clone(), "Merge me".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
        .unwrap();
    git_ok(&main, &["init", "--quiet"]);
    let commit = |message: &str| {
        git_ok(&main, &["add", "."]);
        git_ok(&main, &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", message]);
    };
    commit("init");
    git_ok(&main, &["checkout", "--quiet", "-b", "agent/AJB-1"]);
    fs::write(main.join("fix.txt"), "fix").unwrap();
    commit("AJB-1 Merge me");
    git_ok(&main, &["checkout", "--quiet", "-"]);
    fs::write(main.join("other.txt"), "other").unwrap();
    commit("other");

    let branch = rev_parse(&main, "refs/heads/agent/AJB-1").unwrap();

    // A git that stops in that call until `go` exists.
    let (bin, calls, go) = (tmp.path().join("bin"), tmp.path().join("calls"), tmp.path().join("go"));
    fs::create_dir(&bin).unwrap();
    let path = std::env::var("PATH").unwrap();
    let last = last(&rev_parse(&main, "HEAD").unwrap());
    fs::write(
        bin.join("git"),
        format!(
            "#!/bin/sh\necho \"$*\" >> '{calls}'\ncase \"$*\" in\n  *' {last}') while [ ! -e '{go}' ]; do sleep 0.05; done;;\nesac\nPATH='{path}' exec git \"$@\"\n",
            calls = calls.display(),
            go = go.display()
        ),
    )
    .unwrap();
    fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: test-local overrides (nextest runs each test in its own process).
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
        std::env::set_var(crate::trust::TRUST_ALL_ENV, "1");
        std::env::set_var("PATH", format!("{}:{path}", bin.display()));
        // Else the job waits for this machine's own check lock.
        std::env::set_var(crate::services::agent_env::CHECK_LOCK_HELD, "1");
    }
    let request = AgentJobCreateRequest { agent: Some("merge".to_string()), runner: None, ..dev56_job_request("AJB-1") };
    let job = AgentJobService::start_job_with_tasks_dir(request, &tasks_dir).unwrap();
    let last_call = || fs::read_to_string(&calls).unwrap_or_default().lines().last().unwrap_or_default().to_string();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !last_call().ends_with(&last) {
        assert!(
            Instant::now() < deadline,
            "{:?} {:?} {:?}",
            AgentJobService::get_job(&job.id).map(|job| (job.status, job.summary)),
            AgentJobService::waiting_reason(&job.id),
            fs::read_to_string(&calls)
        );
        thread::sleep(Duration::from_millis(20));
    }
    let before = set_process_limit(1);
    fs::write(&go, "").unwrap();
    thread::sleep(Duration::from_secs(2));
    assert_eq!(AgentJobService::queue_stats().running, 1, "the next git call waits for a free process");
    AgentJobService::cancel_job(&job.id).unwrap();
    if lift {
        set_process_limit(before);
    }
    let freed = slot_is_free_within(Duration::from_secs(20));
    set_process_limit(before);
    assert!(freed, "the cancelled merge still holds its slot");
    assert_eq!(AgentJobService::get_job(&job.id).unwrap().status, "cancelled");
    let calls = fs::read_to_string(&calls).unwrap();
    assert_eq!(rev_parse(&main, "refs/heads/agent/AJB-1").unwrap(), branch, "the branch moved: {calls}");
    calls.lines().skip_while(|call| !call.ends_with(&last)).skip(1).map(str::to_string).collect()
}

/// DEV-2493: a merge cancelled while its rebase waited to start began a new
/// 10-minute wait to abort the rebase that never ran.
#[test]
#[cfg(target_os = "macos")]
fn a_merge_cancelled_before_its_rebase_started_frees_its_slot() {
    // The last call before the rebase looks for old copies of main's commits
    // on the branch.
    let calls = git_calls_of_a_merge_cancelled_after(|main| format!("{main}..HEAD"), false);
    assert!(calls.is_empty(), "git ran after the cancel: {calls:?}");
}

/// DEV-2493: the cancel ended the wait of the look for old copies, which then
/// counted as none found, and the rebase ran as a process was free again.
#[test]
#[cfg(target_os = "macos")]
fn a_merge_cancelled_before_its_rebase_does_not_rebase_once_a_process_is_free() {
    let calls = git_calls_of_a_merge_cancelled_after(|main| format!("HEAD..{main}"), true);
    assert!(!calls.iter().any(|call| call.contains("rebase")), "the cancelled merge rebased: {calls:?}");
}

/// DEV-2493: the cancel ended the wait of the look at main's commit, and the
/// fast-forward after it ran as a process was free again.
#[test]
#[cfg(target_os = "macos")]
fn a_merge_cancelled_before_its_fast_forward_leaves_main_alone() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    git_ok(root, &["init", "--quiet"]);
    let commit = |message: &str| {
        let config = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
        git_ok(root, &[&config[..], &["commit", "--quiet", "--allow-empty", "-m", message]].concat());
    };
    commit("init");
    git_ok(root, &["checkout", "--quiet", "-b", "agent/AJB-1"]);
    commit("AJB-1 Merge me");
    git_ok(root, &["checkout", "--quiet", "-"]);
    let main = rev_parse(root, "HEAD");
    JOB_REGISTRY.lock().unwrap().jobs.insert("job-ff".to_string(), super::unit_job_state("job-ff"));

    let before = set_process_limit(1);
    let asked = std::cell::Cell::new(0);
    // Cancelled during the wait, as a process is free again.
    let cancelled = move || {
        asked.set(asked.get() + 1);
        if asked.get() == 2 {
            JOB_REGISTRY.lock().unwrap().jobs.get_mut("job-ff").unwrap().record.status = crate::services::agent_job_service::AgentJobStatus::Cancelled;
            set_process_limit(before);
        }
        asked.get() > 1
    };
    let patience = crate::utils::spawn::StartPatience::up_to_unless(PATIENT, cancelled);
    let merged = super::merge::fast_forward("job-ff", root, "agent/AJB-1");
    drop(patience);
    set_process_limit(before);
    assert_eq!(rev_parse(root, "HEAD"), main, "the cancelled merge moved main: {merged:?}");
    assert!(matches!(merged, Err(super::merge::Stop::Cancelled)), "{merged:?}");
}

/// DEV-1091: a job in this process's queue whose provider is full and
/// whose usage fallback entries are all full too says why each entry
/// doesn't take it, as the shared queue's `waits_for` does.
#[test]
fn a_full_providers_wait_reason_names_each_skipped_usage_fallback_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "default:\n  project: AJB\nagent:\n  worktree:\n    enabled: false\n  provider_gate:\n    max_parallel_jobs: 1\nagents:\n  fix:\n    runner: claude\n    model: opus\n    usage_fallback:\n      - provider: codex\n        model: gpt-6.2-sol\n      - provider: antigravity\n        model: pro\n",
        )
        .unwrap();
    Storage::new(&tasks_dir)
        .add(&crate::storage::task::Task::new(tasks_dir.clone(), "Full job".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
        .unwrap();
    // SAFETY: test-local overrides (nextest runs each test in its own
    // process): the queue directory, normal memory, trusted profiles.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
        std::env::set_var("LOTAR_MEMORY_READING", "normal");
        std::env::set_var(crate::trust::TRUST_ALL_ENV, "1");
    }
    // Another repository's jobs fill each provider's one slot.
    let other = tmp.path().join("other").join(".tasks");
    std::fs::create_dir_all(&other).unwrap();
    for (job, ticket, provider) in [("job-claude", "OTH-1", "claude"), ("job-codex", "OTH-2", "codex"), ("job-agy", "OTH-3", "antigravity")] {
        let record: crate::services::agent_active_jobs::ActiveJob = serde_json::from_value(serde_json::json!({
            "job_id": job, "ticket_id": ticket, "runner": provider, "provider": provider,
            "owner_pid": std::process::id(), "child_pid": 0, "started_at": time::now_rfc3339(),
        }))
        .unwrap();
        crate::services::agent_active_jobs::register(&other, &record);
    }

    let request = AgentJobCreateRequest { agent: Some("fix".to_string()), runner: None, ..dev56_job_request("AJB-1") };
    let job = AgentJobService::start_job_with_tasks_dir(request, &tasks_dir).unwrap();
    assert_eq!(job.status, "queued");
    process_pending_queue();
    let full = "has no free slot (1 of agent.provider_gate.max_parallel_jobs 1 running)";
    assert_eq!(
            AgentJobService::waiting_reason(&job.id).as_deref(),
            Some(format!(
                "it is waiting for a free claude slot (1 of agent.provider_gate.max_parallel_jobs 1 running); usage_fallback skipped codex (gpt-6.2-sol) {full}, antigravity (pro) {full}"
            ))
            .as_deref()
        );

    // Claude held by its usage limit: the same entries, skipped.
    AgentQueueService::hold_provider(&tasks_dir, "claude", "2099-12-01T17:00:00Z").unwrap();
    let held = AgentJobService::waiting_reason(&job.id).unwrap();
    assert!(held.contains("2099-12-01T17:00"), "{held}");
    assert!(held.ends_with(&format!("; usage_fallback skipped codex (gpt-6.2-sol) {full}, antigravity (pro) {full}")), "{held}");
}

/// DEV-1381: a job waiting in this process's queue starts on its profile
/// as the config says when it starts: a profile switched to another runner
/// after the job was queued starts it on the new runner, without its old
/// model.
#[test]
fn a_queued_job_starts_on_the_runner_its_profile_names_now() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let config = |fix: &str| {
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            format!("default:\n  project: AJB\nagent:\n  worktree:\n    enabled: false\n  provider_gate:\n    max_parallel_jobs: 1\nagents:\n  fix:\n{fix}"),
        )
        .unwrap();
    };
    config("    runner: claude\n    model: opus\n");
    Storage::new(&tasks_dir)
        .add(&crate::storage::task::Task::new(tasks_dir.clone(), "Queued job".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
        .unwrap();
    // SAFETY: test-local overrides (nextest runs each test in its own
    // process): the queue directory, normal memory, trusted profiles.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
        std::env::set_var("LOTAR_MEMORY_READING", "normal");
        std::env::set_var(crate::trust::TRUST_ALL_ENV, "1");
    }
    // Another repository's job fills claude's one slot.
    let other = tmp.path().join("other").join(".tasks");
    std::fs::create_dir_all(&other).unwrap();
    let record: crate::services::agent_active_jobs::ActiveJob = serde_json::from_value(serde_json::json!({
        "job_id": "job-claude", "ticket_id": "OTH-1", "runner": "claude", "provider": "claude",
        "owner_pid": std::process::id(), "child_pid": 0, "started_at": time::now_rfc3339(),
    }))
    .unwrap();
    crate::services::agent_active_jobs::register(&other, &record);

    let request = AgentJobCreateRequest { agent: Some("fix".to_string()), runner: None, ..dev56_job_request("AJB-1") };
    let job = AgentJobService::start_job_with_tasks_dir(request, &tasks_dir).unwrap();
    assert_eq!((job.status.as_str(), job.runner.as_str()), ("queued", "claude"));
    process_pending_queue();
    assert_eq!(AgentJobService::get_job(&job.id).unwrap().status, "queued", "claude is full");

    config("    runner: command\n    command: 'true'\n");
    process_pending_queue();
    let started = AgentJobService::get_job(&job.id).unwrap();
    assert_eq!((started.runner.as_str(), started.model.as_deref()), ("command", None), "{started:?}");
}

/// DEV-978 review: a start reads the gates under the slot lock, so a
/// hold another process records while the start waits for that lock
/// keeps the job queued.
#[test]
#[cfg(feature = "machine")]
fn a_hold_recorded_while_a_start_waits_for_the_slot_lock_keeps_it_queued() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        crate::utils::paths::global_config_path(&tasks_dir),
        "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: true\n  worktree:\n    enabled: false\n",
    )
    .unwrap();
    Storage::new(&tasks_dir)
        .add(&crate::storage::task::Task::new(tasks_dir.clone(), "Raced job".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
        .unwrap();
    // SAFETY: test-local overrides (nextest runs each test in its own
    // process): the queue directory, and memory reads as normal.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
        std::env::set_var("LOTAR_MEMORY_READING", "normal");
    }
    assert!(crate::services::memory_gate::check(&tasks_dir).is_none(), "open before the start");

    // Another start holds the slot lock and records a hold before it lets go.
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let holder = thread::spawn(move || {
        let lock = crate::services::agent_active_jobs::lock_mac_slots().unwrap();
        locked_tx.send(()).unwrap();
        thread::sleep(Duration::from_millis(300));
        crate::services::memory_gate::gate_hold_for_test("load 70.0 over 56 (4 per core on 14 cores)", crate::services::memory_gate::Gate::Cpu);
        drop(lock);
    });
    locked_rx.recv().unwrap();
    let job = AgentJobService::start_job_with_tasks_dir(dev56_job_request("AJB-1"), &tasks_dir).unwrap();
    holder.join().unwrap();
    assert!(job.queued_at.is_some(), "the hold recorded under the lock keeps it in the queue");
    assert!(AgentJobService::waiting_reason(&job.id).is_some_and(|why| why.starts_with("it waits for CPU")));
}

/// DEV-978: a job sent to its agent host because a gate held this machine
/// doesn't run here when the host's setup fails, slots free or not,
/// until the gate opens.
#[test]
#[cfg(feature = "machine")]
fn a_job_whose_host_setup_failed_waits_for_the_gate_not_only_a_slot() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let config = crate::utils::paths::global_config_path(&tasks_dir);
    std::fs::write(&config, "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: true\n  worktree:\n    enabled: false\n").unwrap();
    // SAFETY: test-local override of the queue directory (nextest runs
    // each test in its own process).
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
    crate::services::memory_gate::gate_hold_for_test("load 70.0 over 56 (4 per core on 14 cores)", crate::services::memory_gate::Gate::Cpu);

    let why = claim_mac_slot("job-1", &tasks_dir, "AJB-1", false).unwrap();
    assert!(why.starts_with("waits for CPU on this machine: load 70.0"), "{why}");
    assert!(claim_mac_slot("job-1", &tasks_dir, "AJB-1", true).is_some(), "a merge job waits for memory too");

    std::fs::write(&config, "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: false\n  worktree:\n    enabled: false\n").unwrap();
    assert_eq!(claim_mac_slot("job-1", &tasks_dir, "AJB-1", false), None, "the gate opened and a slot is free");
}

/// DEV-978: two jobs whose host setups failed during the same hold, at
/// a one-slot limit, one in this process and one in another (`lotar
/// serve` and its queue worker), don't count each other: once the gate
/// opens, the first claims the slot, and the second runs after it.
#[cfg(unix)]
#[test]
#[cfg(feature = "machine")]
fn two_jobs_back_from_their_host_take_the_one_slot_in_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let config = crate::utils::paths::global_config_path(&tasks_dir);
    let gate = |enabled: bool| {
        format!("default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: {enabled}\n  worktree:\n    enabled: false\n    max_parallel_jobs: 1\n")
    };
    std::fs::write(&config, gate(true)).unwrap();
    // SAFETY: test-local override of the queue directory (nextest runs
    // each test in its own process).
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
    crate::services::memory_gate::gate_hold_for_test("load 70.0 over 56 (4 per core on 14 cores)", crate::services::memory_gate::Gate::Cpu);
    // Both hold their record, as a job back from its host does; the
    // parent process (the test runner) stands for the other one.
    let other = std::os::unix::process::parent_id();
    for (job, ticket, owner) in [("job-1", "AJB-1", std::process::id()), ("job-2", "AJB-2", other)] {
        let record = crate::services::agent_active_jobs::ActiveJob {
            job_id: job.to_string(),
            ticket_id: ticket.to_string(),
            runner: "command".to_string(),
            agent: None,
            owner_pid: owner,
            owner_started: None,
            child_pid: 0,
            started_at: time::now_rfc3339(),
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
            child_started: None,
            check: None,
        };
        crate::services::agent_active_jobs::register(&tasks_dir, &record);
        crate::services::agent_active_jobs::mark_mac_waiting(&tasks_dir, job, ticket);
    }
    assert!(claim_mac_slot("job-1", &tasks_dir, "AJB-1", false).is_some_and(|why| why.starts_with("waits for CPU")));
    assert!(claim_mac_slot("job-2", &tasks_dir, "AJB-2", false).is_some_and(|why| why.starts_with("waits for CPU")));

    std::fs::write(&config, gate(false)).unwrap();
    assert_eq!(claim_mac_slot("job-1", &tasks_dir, "AJB-1", false), None, "the other process's waiting job holds no slot");
    let why = claim_mac_slot("job-2", &tasks_dir, "AJB-2", false).unwrap();
    assert!(why.starts_with("waits for a slot on this machine"), "{why}");

    crate::services::agent_active_jobs::unregister(&tasks_dir, "job-1");
    assert_eq!(claim_mac_slot("job-2", &tasks_dir, "AJB-2", false), None, "the first job ended");
    assert!(crate::services::agent_active_jobs::mac_waiting(&tasks_dir).is_empty());
}

/// DEV-1033: five jobs back from their host at a four-slot limit don't
/// hold each other's slots: four start, the fifth waits for one of them.
#[test]
#[cfg(feature = "machine")]
fn five_jobs_back_from_their_host_at_four_slots_start_four() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let config = crate::utils::paths::global_config_path(&tasks_dir);
    std::fs::write(&config, "default:\n  project: AJB\nagent:\n  worktree:\n    enabled: false\n    max_parallel_jobs: 4\n").unwrap();
    // SAFETY: test-local override of the queue directory (nextest runs
    // each test in its own process).
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
    for n in 1..=5 {
        let (job, ticket) = (format!("job-{n}"), format!("AJB-{n}"));
        let record = crate::services::agent_active_jobs::ActiveJob {
            job_id: job.clone(),
            ticket_id: ticket.clone(),
            runner: "t3".to_string(),
            agent: None,
            owner_pid: std::process::id(),
            owner_started: None,
            child_pid: 0,
            started_at: time::now_rfc3339(),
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
            child_started: None,
            check: None,
        };
        crate::services::agent_active_jobs::register(&tasks_dir, &record);
        crate::services::agent_active_jobs::mark_mac_waiting(&tasks_dir, &job, &ticket);
    }

    for n in 1..=4 {
        assert_eq!(claim_mac_slot(&format!("job-{n}"), &tasks_dir, &format!("AJB-{n}"), false), None, "job-{n} starts");
    }
    let why = claim_mac_slot("job-5", &tasks_dir, "AJB-5", false).unwrap();
    assert!(why.starts_with("waits for a slot on this machine") && why.contains("4 of"), "{why}");

    crate::services::agent_active_jobs::unregister(&tasks_dir, "job-1");
    assert_eq!(claim_mac_slot("job-5", &tasks_dir, "AJB-5", false), None, "a freed slot goes to the fifth");
    assert!(crate::services::agent_active_jobs::mac_waiting(&tasks_dir).is_empty());
}

/// DEV-1108: at a provider gate with one free slot, a job back from its
/// host and a worker in another tasks folder start one job. The claim
/// waits for the ledger the worker holds while it reserves the slot,
/// then sees it taken; once that job ends, the claim takes the slot in
/// the ledger, and the claimed job's end gives it back.
#[cfg(unix)]
#[test]
#[cfg(feature = "machine")]
fn dev1108_two_claimers_in_two_tasks_folders_at_one_provider_slot_start_one_job() {
    use crate::services::provider_gate::{ProviderSlots, release};
    let tmp = tempfile::tempdir().unwrap();
    let folder = |name: &str| {
        let tasks_dir = tmp.path().join(name).join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "default:\n  project: AJB\nagent:\n  provider_gate:\n    max_parallel_jobs: 1\n  worktree:\n    enabled: false\n",
        )
        .unwrap();
        tasks_dir
    };
    let (here, other) = (folder("here"), folder("other"));
    // SAFETY: test-local override of the queue directory (nextest runs
    // each test in its own process).
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
    let mut state = unit_job_state("job-1");
    state.record.ticket_id = "AJB-1".into();
    state.record.tasks_dir = here.clone();
    state.scope.provider = "codex".into();
    JOB_REGISTRY.lock().unwrap().jobs.insert("job-1".into(), state);
    let record = crate::services::agent_active_jobs::ActiveJob {
        job_id: "job-1".to_string(),
        ticket_id: "AJB-1".to_string(),
        runner: "t3".to_string(),
        agent: None,
        owner_pid: std::process::id(),
        owner_started: None,
        child_pid: 0,
        started_at: time::now_rfc3339(),
        session_id: None,
        merge: false,
        assignee_at_start: None,
        in_setup: false,
        request: None,
        unrouted_request: None,
        fallback_not_before: None,
        fallback_limited: Vec::new(),
        host: None,
        provider: Some("codex".to_string()),
        starting_since: None,
        child_started: None,
        check: None,
    };
    crate::services::agent_active_jobs::register(&here, &record);
    crate::services::agent_active_jobs::mark_mac_waiting(&here, "job-1", "AJB-1");

    // The other folder's worker read the gate and holds the ledger until
    // its reservation is saved.
    let (admitted, worker_admitted) = std::sync::mpsc::channel();
    let worker = {
        let other = other.clone();
        std::thread::spawn(move || {
            let mut slots = ProviderSlots::admit(&other, &[]);
            admitted.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            assert!(slots.reserve(&other, "AJB-2", "codex"), "the worker takes the free slot");
        })
    };
    worker_admitted.recv().unwrap();
    let why = claim_mac_slot("job-1", &here, "AJB-1", false).unwrap();
    assert!(why.starts_with("waits for a slot on this machine") && why.contains("codex"), "{why}");
    worker.join().unwrap();
    assert!(crate::services::agent_active_jobs::mac_waiting(&here).contains("job-1"), "it still waits");

    // The worker's job didn't start: its slot goes back, and the claim takes it.
    release(&other, "AJB-2", None);
    assert_eq!(claim_mac_slot("job-1", &here, "AJB-1", false), None, "the freed slot goes to the waiting job");
    // As run_job does once the claim returns.
    let claimed = jiff::Timestamp::now();
    let full = || ProviderSlots::read(&other, &[]).wait_reason("codex").is_some();
    assert!(full(), "the claimed job counts in the other tasks folder");
    crate::services::agent_active_jobs::unregister(&here, "job-1");
    assert!(full(), "its slot holds in the ledger until the job gives it back");
    release(&here, "AJB-1", Some(claimed));
    assert!(!full(), "the job's end gives its slot back");
}

/// DEV-978: memory or CPU send a held job to its agent host; a held disk
/// doesn't, as the hosted job sets up its worktree here first. A merge
/// job passes the disk gate.
#[test]
#[cfg(feature = "machine")]
fn only_memory_or_cpu_send_a_held_job_to_its_host() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let config = crate::utils::paths::global_config_path(&tasks_dir);
    let gates = |min_free_gb: u64| {
        format!(
            "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: true\n  disk_gate:\n    min_free_gb: {min_free_gb}\n  worktree:\n    enabled: true\n"
        )
    };
    std::fs::write(&config, gates(0)).unwrap();
    // SAFETY: test-local override of the queue directory (nextest runs
    // each test in its own process).
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
    assert!(!host_takes_held(&tasks_dir, false, false), "nothing holds the Mac");
    crate::services::memory_gate::gate_hold_for_test("load 70.0 over 56 (4 per core on 14 cores)", crate::services::memory_gate::Gate::Cpu);
    assert!(host_takes_held(&tasks_dir, false, false));

    std::fs::write(&config, gates(1_000_000)).unwrap();
    assert!(crate::services::disk_gate::check(&tasks_dir).is_some(), "the disk is held");
    assert!(!host_takes_held(&tasks_dir, false, false), "a held disk keeps the job queued");
    assert!(host_takes_held(&tasks_dir, true, false), "a merge job passes the disk gate");
}

/// DEV-978: at a one-slot limit, a normal start and a job back from its
/// host don't both take the slot. The waiting job holds none, so the
/// normal start finds it free; the waiting job's claim waits for the
/// slot lock the start holds until its record is saved, then sees the
/// slot taken.
#[cfg(unix)]
#[test]
#[cfg(feature = "machine")]
fn a_normal_start_and_a_job_back_from_its_host_take_the_one_slot_in_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let config = crate::utils::paths::global_config_path(&tasks_dir);
    std::fs::write(&config, "default:\n  project: AJB\nagent:\n  worktree:\n    enabled: false\n    max_parallel_jobs: 1\n").unwrap();
    // SAFETY: test-local override of the queue directory (nextest runs
    // each test in its own process).
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
    let record = |job: &str, ticket: &str| crate::services::agent_active_jobs::ActiveJob {
        job_id: job.to_string(),
        ticket_id: ticket.to_string(),
        runner: "command".to_string(),
        agent: None,
        owner_pid: std::process::id(),
        owner_started: None,
        child_pid: 0,
        started_at: time::now_rfc3339(),
        session_id: None,
        merge: false,
        assignee_at_start: None,
        in_setup: true,
        request: None,
        unrouted_request: None,
        fallback_not_before: None,
        fallback_limited: Vec::new(),
        host: None,
        provider: None,
        starting_since: None,
        child_started: None,
        check: None,
    };
    crate::services::agent_active_jobs::register(&tasks_dir, &record("job-1", "AJB-1"));
    crate::services::agent_active_jobs::mark_mac_waiting(&tasks_dir, "job-1", "AJB-1");
    assert_eq!(
        crate::services::agent_queue_service::AgentQueueService::slot_wait_reason(&tasks_dir, "AJB-2", &[], false, Default::default()).unwrap(),
        None,
        "the waiting job holds no slot"
    );

    // The normal start checked the slot and holds the lock until its record is saved.
    let (checked, start_checked) = std::sync::mpsc::channel();
    let start = {
        let tasks_dir = tasks_dir.clone();
        std::thread::spawn(move || {
            let _lock = crate::services::agent_active_jobs::lock_mac_slots().unwrap();
            checked.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            crate::services::agent_active_jobs::register(&tasks_dir, &record("job-2", "AJB-2"));
        })
    };
    start_checked.recv().unwrap();
    let why = claim_mac_slot("job-1", &tasks_dir, "AJB-1", false).unwrap();
    assert!(why.starts_with("waits for a slot on this machine"), "{why}");
    start.join().unwrap();
    assert!(crate::services::agent_active_jobs::mac_waiting(&tasks_dir).contains("job-1"), "it still waits");

    crate::services::agent_active_jobs::unregister(&tasks_dir, "job-2");
    assert_eq!(claim_mac_slot("job-1", &tasks_dir, "AJB-1", false), None, "the normal job ended");
    assert!(
        crate::services::agent_queue_service::AgentQueueService::slot_wait_reason(&tasks_dir, "AJB-3", &[], false, Default::default()).unwrap().is_some(),
        "the claimed slot counts"
    );
    crate::services::agent_active_jobs::unregister(&tasks_dir, "job-1");
}

/// DEV-978: a job launches on the host definition that admitted it, not
/// its saved config's, nor one a later placement read: a refused
/// placement of another job under the same host name, with an edited ssh
/// target, doesn't change it. A job resumed on a host takes the current
/// config's definition; a host gone from every definition sends the job
/// the gated way to this machine.
#[cfg(feature = "machine")]
#[test]
fn a_job_launches_with_the_host_definition_that_admitted_it() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let config = crate::utils::paths::global_config_path(&tasks_dir);
    std::fs::write(&config, "default:\n  project: AJB\nagent:\n  worktree:\n    enabled: false\n").unwrap();
    let saved = crate::config::resolution::config_for_project(&tasks_dir, Some("AJB")).unwrap();
    assert!(saved.agent().agent_hosts.is_empty());
    assert_eq!(placed_host("job-1", &tasks_dir, "AJB-1", &saved), None, "a job not placed on a host");
    let ssh = |placed: Option<(String, Option<crate::config::types::AgentHostConfig>)>| placed.and_then(|(_, host)| host).map(|host| host.ssh);

    // Placed with the definition the placement read.
    std::fs::write(&config, "default:\n  project: AJB\nagents:\n  fix:\n    runner: t3\n").unwrap();
    let dyson = |ssh: &str| crate::config::types::AgentHostConfig {
        ssh: ssh.into(),
        t3_environment: format!("{ssh}-env"),
        max_jobs: 1,
        hours: None,
        timezone: Some("UTC".into()),
        wake: None,
        repos: Vec::new(),
        note: None,
    };
    crate::services::agent_hosts::fake_host("fix", "dyson", dyson("dyson"));
    crate::services::agent_hosts::fake_probe("dyson", crate::services::agent_hosts::Probe::Ready);
    let placement = place_on_host(&tasks_dir, "AJB-1", Some("fix"), &HashMap::new(), false).unwrap().unwrap();
    assert_eq!(placement.name, "dyson");
    crate::services::agent_hosts::assign("job-1", placement);

    // The host's ssh target is edited, and another job's placement under
    // the same name reads it, refused: job-1 holds dyson's one slot.
    crate::services::agent_hosts::fake_host("fix", "dyson", dyson("dyson2"));
    let refused = place_on_host(&tasks_dir, "AJB-2", Some("fix"), &HashMap::new(), false).unwrap();
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(ssh(placed_host("job-1", &tasks_dir, "AJB-1", &saved)).as_deref(), Some("dyson"), "job-1 keeps the target that admitted it");

    // Its slot freed, the next job is admitted with the edited target;
    // job-1 still launches with its own.
    crate::services::agent_hosts::release("job-1");
    let placement = place_on_host(&tasks_dir, "AJB-2", Some("fix"), &HashMap::new(), false).unwrap().unwrap();
    crate::services::agent_hosts::assign("job-2", placement);
    assert_eq!(ssh(placed_host("job-2", &tasks_dir, "AJB-2", &saved)).as_deref(), Some("dyson2"));
    crate::services::agent_hosts::release("job-2");

    // Resumed on a host: the current config's definition, else none.
    // Hosts come from the home config only (DEV-901).
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join(".lotar"), "agent:\n  hosts:\n    dyson:\n      ssh: dyson3\n      t3_environment: dyson3-env\n").unwrap();
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "0");
        std::env::remove_var("LOTAR_TEST_MODE");
        std::env::remove_var("RUST_TEST_THREADS");
    }
    std::fs::write(&config, "default:\n  project: AJB\nagent:\n  worktree:\n    enabled: false\n").unwrap();
    crate::services::agent_hosts::assign_resumed("job-1", "dyson");
    assert_eq!(ssh(placed_host("job-1", &tasks_dir, "AJB-1", &saved)).as_deref(), Some("dyson3"));
    crate::services::agent_hosts::assign_resumed("job-1", "gone");
    assert_eq!(placed_host("job-1", &tasks_dir, "AJB-1", &saved), Some(("gone".to_string(), None)));
    crate::services::agent_hosts::release("job-1");
}

#[cfg(unix)]
#[cfg(feature = "machine")]
#[test]
fn a_paused_direct_job_only_wakes_its_host_when_it_can_take_the_retry() {
    use std::os::unix::fs::PermissionsExt;

    let (dir, tasks_dir) = dev56_workspace();
    let queue = dir.path().join("queue");
    let ssh = dir.path().join("ssh");
    fs::write(&ssh, "#!/bin/sh\nexit 255\n").unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
    let home_config = dir.path().join(".lotar");
    fs::write(
            &home_config,
            "agent:\n  hosts:\n    spare:\n      ssh: spare\n      t3_environment: spare\n      wake: 'true'\nagents:\n  fix:\n    runner: codex\n    host: spare\n",
        )
        .unwrap();
    fs::set_permissions(&home_config, fs::Permissions::from_mode(0o600)).unwrap();
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("HOME", dir.path());
        std::env::set_var("HARNESSMUX_HOME", dir.path().join("harnessmux"));
        std::env::remove_var("RUST_TEST_THREADS");
        std::env::remove_var("LOTAR_TEST_MODE");
        std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "0");
        std::env::set_var("LOTAR_SSH", &ssh);
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", &queue);
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        std::env::set_var("LOTAR_AGENT_PAUSE_RETRY_SECONDS", "0");
    }
    let request = AgentJobCreateRequest { agent: Some("fix".into()), runner: None, ..dev56_job_request("AJB-1") };
    let retry = AgentQueueEntry::retry_of(&request, None, None);
    AgentQueueService::pause(&tasks_dir, PauseReason::Auth, Some("codex"), "login failed", "earlier-job", &retry).unwrap();
    let (_, profile, name, host) = crate::services::agent_hosts::profile_host(&tasks_dir, "AJB-1", Some("fix")).unwrap();
    crate::services::agent_hosts::prime_probe_cache(&name, &host, &host_check(&profile).unwrap());

    // The stamp is written synchronously when LoTaR invokes the wake hook.
    let woke = crate::services::agent_queue_service::queue_dir().join("host-spare.woke");
    let job = AgentJobService::start_job_with_tasks_dir(request, &tasks_dir).unwrap();
    assert_eq!(job.status, "queued");
    let direct_woke = woke.exists();
    if direct_woke {
        fs::remove_file(&woke).unwrap();
    }
    process_pending_queue();
    let pending_woke = woke.exists();
    assert_eq!((direct_woke, pending_woke), (false, false), "the durable retry has priority over the direct and in-process attempts");

    assert!(AgentQueueService::remove(&tasks_dir, "AJB-1").unwrap());
    let due = AgentQueueService::pauses(&tasks_dir)[0].next_try_at.clone();
    process_pending_queue();
    assert!(woke.exists(), "the in-process retry can now wake the host");
    assert_eq!(AgentQueueService::pauses(&tasks_dir)[0].next_try_at, due, "a host that is still down does not consume the retry");
    assert_eq!(AgentJobService::cancel_job(&job.id).unwrap().unwrap().status, "cancelled");
}

/// DEV-870: a job that waited in the pending queue starts with the
/// ticket as it is then, not as it was when the job was queued.
#[test]
#[cfg(feature = "machine")]
fn a_job_from_the_pending_queue_builds_its_prompt_when_it_starts() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        crate::utils::paths::global_config_path(&tasks_dir),
        "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: true\n  worktree:\n    enabled: false\n",
    )
    .unwrap();
    Storage::new(&tasks_dir)
        .add(&crate::storage::task::Task::new(tasks_dir.clone(), "first".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
        .unwrap();
    // SAFETY: test-local override of the queue directory (nextest runs
    // each test in its own process).
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
    crate::services::memory_gate::hold_for_test("macOS reports memory pressure warn");
    let request = AgentJobCreateRequest { prompt: "${{ticket.id}} ${{ticket.title}}: do the thing".to_string(), ..dev56_job_request("AJB-1") };
    let job = AgentJobService::start_job_with_tasks_dir(request, &tasks_dir).unwrap();
    assert_eq!(job.status, "queued");

    let file = tasks_dir.join("AJB").join("1.yml");
    let yaml = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, yaml.replace("title: first", "title: The real title")).unwrap();

    let registry = JOB_REGISTRY.lock().unwrap();
    let pending = registry.pending_queue.iter().find(|pending| pending.job_id == job.id).unwrap();
    assert!(pending.prompt.text.contains("- Title: first\n"));
    assert_eq!(pending.user_prompt, "AJB-1 first: do the thing");
    let (started, user_prompt) = pending.current_prompt();
    assert!(started.text.contains("- Title: The real title\n"), "{}", started.text);
    assert!(started.text.contains("AJB-1 The real title: do the thing"), "{}", started.text);
    assert!(!started.text.contains("first"), "{}", started.text);
    assert_eq!(user_prompt, "AJB-1 The real title: do the thing");

    // The ticket can't be read at the start: the prompt built at create.
    std::fs::remove_file(&file).unwrap();
    let (fallback, user_prompt) = pending.current_prompt();
    assert_eq!(fallback.text, pending.prompt.text);
    assert_eq!(user_prompt, pending.user_prompt);
}

/// A taken-over merge job whose ticket the agent handed back (DEV-516):
/// a repository with branch `agent/TKO-1` one commit ahead of main, the
/// ticket assigned to sam, and the job in the registry as `adopt_orphaned_job`
/// leaves it. Returns the repository and the tasks directory.
fn taken_over_merge_job(job_id: &str, assignee_at_start: Option<Option<String>>) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempdir().unwrap();
    let repo = dir.path();
    // SAFETY: test-local override; outcomes and job records stay out of the user's cache.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", repo.join("queue")) };
    let git = |args: &[&str]| assert!(git_command(repo).args(args).output().unwrap().status.success(), "git {args:?}");
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.name", "Agent Tests"]);
    git(&["config", "user.email", "agent-tests@example.com"]);
    git(&["config", "commit.gpgsign", "false"]);
    fs::write(repo.join(".gitignore"), ".tasks/\nqueue/\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "init"]);
    git(&["checkout", "-q", "-b", "agent/TKO-1"]);
    fs::write(repo.join("feature.txt"), "feature\n").unwrap();
    git(&["add", "feature.txt"]);
    git(&["commit", "-qm", "TKO-1 feature"]);
    git(&["checkout", "-q", "main"]);
    let tasks_dir = repo.join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: TKO\n").unwrap();
    let mut storage = Storage::new(&tasks_dir);
    crate::services::task_service::TaskService::create(
        &mut storage,
        crate::api_types::TaskCreate {
            title: "Taken over".to_string(),
            project: Some("TKO".to_string()),
            assignee: Some("sam".to_string()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut state = unit_job_state(job_id);
    state.record.ticket_id = "TKO-1".to_string();
    state.record.tasks_dir = tasks_dir.clone();
    state.record.is_merge_job = true;
    state.record.worktree_branch = Some("agent/TKO-1".to_string());
    state.assignee_at_start = assignee_at_start;
    JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.to_string(), state);
    (dir, tasks_dir)
}

#[test]
fn a_taken_over_merge_job_keeps_its_starting_assignee() {
    let started_unassigned = recorded_assignee(Some(None));
    assert_eq!(started_unassigned.as_deref(), Some(""));
    assert_eq!(restored_assignee(started_unassigned), Some(None));
    assert_eq!(restored_assignee(recorded_assignee(Some(Some("@merge".to_string())))), Some(Some("@merge".to_string())));
    assert_eq!(restored_assignee(recorded_assignee(None)), None, "a job that is no merge job, or a record from an older lotar");
}

#[test]
fn a_taken_over_merge_job_handed_back_directly_stays_unmerged() {
    let (dir, tasks_dir) = taken_over_merge_job("job-tko-direct", restored_assignee(Some("sam".to_string())));
    let mut storage = Storage::new(&tasks_dir);
    crate::services::task_service::TaskService::update(
        &mut storage,
        "TKO-1",
        crate::api_types::TaskUpdate { assignee: Some("reviewer".to_string()), ..Default::default() },
    )
    .unwrap();
    let note = ensure_branch_merged("job-tko-direct", "TKO-1", &tasks_dir, "agent/", &[], None).unwrap();
    assert_eq!(note.as_deref(), Some("The agent handed TKO-1 back (to reviewer): LoTaR leaves agent/TKO-1 unmerged"));
    assert!(!dir.path().join("feature.txt").exists(), "main stays where it was");
}

#[test]
fn a_taken_over_merge_job_without_a_starting_assignee_still_sees_a_recorded_handback() {
    let (dir, tasks_dir) = taken_over_merge_job("job-tko-recorded", None);
    let outcome = crate::api_types::JobOutcome { holder: "job-tko-recorded".to_string(), assignee: Some("reviewer".to_string()), ..Default::default() };
    crate::services::agent_active_jobs::record_outcome(&tasks_dir, &outcome).unwrap();
    let note = ensure_branch_merged("job-tko-recorded", "TKO-1", &tasks_dir, "agent/", &[], None).unwrap();
    assert_eq!(note.as_deref(), Some("The agent handed TKO-1 back (to reviewer): LoTaR leaves agent/TKO-1 unmerged"));
    assert!(!dir.path().join("feature.txt").exists(), "main stays where it was");
}

#[test]
fn a_taken_over_merge_job_that_finished_is_fast_forwarded() {
    let (dir, tasks_dir) = taken_over_merge_job("job-tko-done", restored_assignee(Some("sam".to_string())));
    let note = ensure_branch_merged("job-tko-done", "TKO-1", &tasks_dir, "agent/", &[], None).unwrap();
    assert_eq!(note.as_deref(), Some("Fast-forwarded the main checkout to agent/TKO-1"));
    assert!(dir.path().join("feature.txt").exists());
}

/// Comment a report with `checks` (command, result) on TKO-1.
fn report_checks(tasks_dir: &std::path::Path, checks: &[(&str, &str)]) {
    let report = crate::types::CommentReport {
        checks: checks
            .iter()
            .map(|(command, result)| crate::types::ReportCheck { command: command.to_string(), result: result.to_string(), ..Default::default() })
            .collect(),
        ..Default::default()
    };
    let context = crate::services::task_service::CommentContext { report: Some(report), ..crate::services::task_service::CommentContext::automation() };
    crate::services::task_service::TaskService::add_comment_with_context(&mut Storage::new(tasks_dir), "TKO-1", "report", context).unwrap();
}

fn start_now(job_id: &str) {
    update_job(job_id, |state| state.record.started_at = Some("2000-01-01T00:00:00Z".to_string()));
}

/// DEV-793: lotar's merge found smoke failing, the agent's turn ended
/// while it reran it; lotar didn't land the branch for it.
#[test]
fn a_merge_job_whose_check_failed_and_never_passed_stays_unmerged() {
    let (dir, tasks_dir) = taken_over_merge_job("job-dev793-failed", restored_assignee(Some("sam".to_string())));
    start_now("job-dev793-failed");
    report_checks(&tasks_dir, &[("npm run -s lint", "passed"), ("npm run -s smoke", "failed")]);
    let err = ensure_branch_merged("job-dev793-failed", "TKO-1", &tasks_dir, "agent/", &[], None).unwrap_err().to_string();
    assert!(err.contains("no report since the job started names `npm run -s smoke` passed after its latest run"), "{err}");
    assert!(!dir.path().join("feature.txt").exists(), "main stays where it was");
}

#[test]
fn a_merge_job_whose_failed_check_passed_later_is_fast_forwarded() {
    let (dir, tasks_dir) = taken_over_merge_job("job-dev793-passed", restored_assignee(Some("sam".to_string())));
    start_now("job-dev793-passed");
    report_checks(&tasks_dir, &[("npm run -s smoke", "failed")]);
    report_checks(&tasks_dir, &[("npm run -s smoke", "passed")]);
    let note = ensure_branch_merged("job-dev793-passed", "TKO-1", &tasks_dir, "agent/", &[], None).unwrap();
    assert_eq!(note.as_deref(), Some("Fast-forwarded the main checkout to agent/TKO-1"));
    assert!(dir.path().join("feature.txt").exists());
}

#[test]
fn a_check_that_failed_before_the_job_started_does_not_hold_its_merge() {
    let (dir, tasks_dir) = taken_over_merge_job("job-dev793-earlier", restored_assignee(Some("sam".to_string())));
    report_checks(&tasks_dir, &[("npm run -s smoke", "failed")]);
    update_job("job-dev793-earlier", |state| state.record.started_at = Some("2999-01-01T00:00:00Z".to_string()));
    ensure_branch_merged("job-dev793-earlier", "TKO-1", &tasks_dir, "agent/", &[], None).unwrap();
    assert!(dir.path().join("feature.txt").exists());
}

/// DEV-793 review: lotar's merge handed off on a rebase conflict, so
/// no check ran; the agent's turn ended while it ran them itself.
#[test]
fn a_merge_job_whose_configured_checks_never_passed_stays_unmerged() {
    let (dir, tasks_dir) = taken_over_merge_job("job-dev793-conflict", restored_assignee(Some("sam".to_string())));
    start_now("job-dev793-conflict");
    report_checks(&tasks_dir, &[("npm run -s lint", "passed")]);
    let required = ["npm run -s lint".to_string(), "npm run -s smoke".to_string()];
    let err = ensure_branch_merged("job-dev793-conflict", "TKO-1", &tasks_dir, "agent/", &required, None).unwrap_err().to_string();
    assert!(err.contains("no report since the job started names `npm run -s smoke` passed"), "{err}");
    assert!(!dir.path().join("feature.txt").exists(), "main stays where it was");
}

#[test]
fn a_merge_job_whose_configured_checks_passed_is_fast_forwarded() {
    let (dir, tasks_dir) = taken_over_merge_job("job-dev793-all", restored_assignee(Some("sam".to_string())));
    start_now("job-dev793-all");
    report_checks(&tasks_dir, &[(" npm run -s lint ", "passed"), ("npm run -s smoke", "passed")]);
    let required = ["npm run -s lint".to_string(), "npm run -s smoke".to_string()];
    ensure_branch_merged("job-dev793-all", "TKO-1", &tasks_dir, "agent/", &required, None).unwrap();
    assert!(dir.path().join("feature.txt").exists());
}

/// A check lotar skipped because the fix comment's report on the
/// branch's commit names it passed counts as passed.
#[test]
fn a_configured_check_passed_on_the_branch_commit_counts() {
    let (dir, tasks_dir) = taken_over_merge_job("job-dev793-head", restored_assignee(Some("sam".to_string())));
    let head = rev_parse(dir.path(), "refs/heads/agent/TKO-1").unwrap();
    let report = crate::types::CommentReport {
        commits: vec![crate::types::ReportCommit { hash: head[..9].to_string(), ..Default::default() }],
        checks: vec![crate::types::ReportCheck { command: "npm run -s smoke".to_string(), result: "passed".to_string(), ..Default::default() }],
        ..Default::default()
    };
    let context = crate::services::task_service::CommentContext { report: Some(report), ..crate::services::task_service::CommentContext::automation() };
    crate::services::task_service::TaskService::add_comment_with_context(&mut Storage::new(&tasks_dir), "TKO-1", "fixed", context).unwrap();
    update_job("job-dev793-head", |state| state.record.started_at = Some("2999-01-01T00:00:00Z".to_string()));
    ensure_branch_merged("job-dev793-head", "TKO-1", &tasks_dir, "agent/", &["npm run -s smoke".to_string()], None).unwrap();
    assert!(dir.path().join("feature.txt").exists());
}

/// DEV-793 review: the gate holds back only lotar's fast-forward; an
/// agent that landed the work reworked on main itself (DEV-411) still
/// merged, whether or not it reported the checks.
#[test]
fn a_merge_job_that_landed_its_work_reworked_completes_without_check_reports() {
    let (dir, tasks_dir) = taken_over_merge_job("job-dev793-reworked", restored_assignee(Some("sam".to_string())));
    start_now("job-dev793-reworked");
    let repo = dir.path();
    let start = rev_parse(repo, "HEAD").unwrap();
    update_job("job-dev793-reworked", |state| state.main_head_at_start = Some(start.clone()));
    fs::write(repo.join("feature.txt"), "feature, reworked\n").unwrap();
    let git = |args: &[&str]| assert!(git_command(repo).args(args).status().unwrap().success(), "git {args:?}");
    git(&["add", "feature.txt"]);
    git(&["commit", "-qm", "TKO-1 feature, reworked"]);
    let note = ensure_branch_merged("job-dev793-reworked", "TKO-1", &tasks_dir, "agent/", &["npm run -s smoke".to_string()], None).unwrap();
    let note = note.unwrap_or_default();
    assert!(note.starts_with("agent/TKO-1 conflicts with the main checkout, but this job landed its work reworked as "), "{note}");
}

/// DEV-793 review: a commit retry (DEV-604) starts later than the run
/// that reported the checks; it counts reports since that run.
#[test]
fn a_commit_retry_counts_the_checks_its_paused_run_reported() {
    let (dir, tasks_dir) = taken_over_merge_job("job-dev793-retry", restored_assignee(Some("sam".to_string())));
    report_checks(&tasks_dir, &[("npm run -s smoke", "passed")]);
    update_job("job-dev793-retry", |state| {
        state.record.started_at = Some("2999-01-01T00:00:00Z".to_string());
        state.checks_since = Some("2000-01-01T00:00:00Z".to_string());
    });
    ensure_branch_merged("job-dev793-retry", "TKO-1", &tasks_dir, "agent/", &["npm run -s smoke".to_string()], None).unwrap();
    assert!(dir.path().join("feature.txt").exists());
}

#[test]
fn the_merge_hand_off_names_the_checks_lotar_waits_for() {
    let summary = merge::Summary { text: "lotar's merge needs the merge agent: rebasing conflicts.".to_string(), report: Default::default(), ci_note: None };
    let settings = crate::config::types::AgentMergeConfig { checks: vec!["npm run -s lint".to_string(), "npm run -s smoke".to_string()], ..Default::default() };
    let prompt = merge::hand_off_prompt(&summary, &settings, None);
    assert!(prompt.contains(r#"`--check "npm run -s lint=passed" --check "npm run -s smoke=passed"`"#), "{prompt}");
    assert!(prompt.contains("Don't end your turn while a check still runs"), "{prompt}");
    assert!(!merge::hand_off_prompt(&summary, &Default::default(), None).contains("--check"));
    assert!(!prompt.contains("GitHub Actions"), "{prompt}");
}

/// DEV-2527: with some commands in the sandbox and some outside it, the
/// merge agent is told which are which.
#[test]
fn the_merge_hand_off_names_the_commands_that_run_outside_the_sandbox() {
    let summary = merge::Summary { text: "lotar's merge needs the merge agent: a check failed.".to_string(), report: Default::default(), ci_note: None };
    let settings =
        crate::config::types::AgentMergeConfig { install: Some("npm ci".to_string()), checks: vec!["npm run -s check".to_string()], ..Default::default() };
    let sandbox = |outside: &[&str]| crate::config::types::AgentCheckSandbox {
        command: "/opt/box".to_string(),
        outside: outside.iter().map(ToString::to_string).collect(),
    };
    let prompt = |outside: &[&str]| merge::hand_off_prompt(&summary, &settings, Some(&sandbox(outside)));

    let mixed = prompt(&["npm run -s check"]);
    assert!(
        mixed.contains(
            "under their usual names:\n- `/opt/box /bin/sh -c 'npm ci'`\n\nIt runs these without the sandbox; run them as they are:\n- `npm run -s check`\n"
        ),
        "{mixed}"
    );
    let all_inside = prompt(&[]);
    assert!(all_inside.contains("- `/opt/box /bin/sh -c 'npm run -s check'`") && !all_inside.contains("without the sandbox"), "{all_inside}");
    assert!(!prompt(&["npm ci", "npm run -s check"]).contains("sandbox"));
}

/// DEV-1079: a merge agent the merge of a repository with
/// `agent.merge.ci` hands to reruns the checks on CI, and takes no
/// share of the machine's check lock for them.
#[test]
fn a_ci_merge_hand_off_reruns_the_checks_on_ci_without_the_lock() {
    let ci = crate::config::types::AgentMergeCiConfig { workflow: "ci.yml".to_string(), ..Default::default() };
    let summary = merge::Summary {
        text: "lotar's merge needs the merge agent: the CI run failed.".to_string(),
        report: Default::default(),
        ci_note: Some(merge::ci_rerun_note(&ci, "origin", "DEV-7")),
    };
    let settings = crate::config::types::AgentMergeConfig { checks: vec!["npm run -s lint".to_string()], ci: Some(ci), ..Default::default() };
    let prompt = merge::hand_off_prompt(&summary, &settings, None);
    for part in [
        "`git push --force origin HEAD:refs/heads/merge/DEV-7`",
        "`gh run list --workflow ci.yml --branch merge/DEV-7 --commit <sha>`",
        "`gh run view <id> --log-failed`",
        "`git push origin --delete merge/DEV-7`",
    ] {
        assert!(prompt.contains(part), "{part} in {prompt}");
    }
    // DEV-2205: a run that passed holds over a clean rebase, as in lotar's own merge.
    for part in [
        "When main moves after a run passed, rebase onto it again. Clean, with no conflict and no other change since the run: fast-forward main at once, without a new run",
        "also where the steps below say to run the checks again",
        "name the run's URL, the commit it passed on and the clean rebase (`on CI: <url>, on <sha> before a clean rebase`)",
        "A rebase that conflicted, or any other change to the work, needs a new run on the resulting commit",
        "Checks you ran on this machine you run again after every rebase",
        "The repository's other merges wait until this job ends",
    ] {
        assert!(prompt.contains(part), "{part} in {prompt}");
    }
    assert!(!prompt.contains("only when the run passed on the branch's current commit"), "{prompt}");
    assert!(!merge_agent_takes_check_lock(Some(&settings)));
    assert!(merge_agent_takes_check_lock(Some(&Default::default())));
    assert!(merge_agent_takes_check_lock(None));
}

/// DEV-1223: `lotar agent check-lock` without `--cores` takes the
/// share the current folder's `.tasks/config.yml` sets; none without
/// the file or the setting, or when the file can't be read.
#[test]
fn check_lock_takes_the_repository_share_from_its_config() {
    let dir = tempfile::tempdir().expect("temp dir");
    assert_eq!(repository_check_cores(dir.path()), None);
    let tasks = dir.path().join(".tasks");
    std::fs::create_dir_all(&tasks).expect("tasks dir");
    std::fs::write(tasks.join("config.yml"), "default:\n  project: DEV\n").expect("config");
    assert_eq!(repository_check_cores(dir.path()), None);
    std::fs::write(tasks.join("config.yml"), "agent:\n  merge:\n    check_cores: 10\n").expect("config");
    assert_eq!(repository_check_cores(dir.path()), Some(10));
    std::fs::write(tasks.join("config.yml"), "agent: [unclosed\n").expect("config");
    assert_eq!(repository_check_cores(dir.path()), None);
}

/// DEV-1077: the merge agent's Check lock note has it take the lock
/// for each check only, through `lotar agent check-lock`.
#[cfg(feature = "machine")]
#[test]
fn the_check_lock_note_takes_the_lock_only_while_a_check_runs() {
    let note = check_lock::agent_note(None, None);
    assert!(note.contains("lotar agent check-lock -- <check>"), "{note}");
    assert!(note.contains("all of its cores"), "{note}");
    assert!(note.contains("never while you read or edit"), "{note}");
    assert!(!note.contains("until it ends"), "{note}");
    // DEV-1078: a repository's share of the cores.
    let note = check_lock::agent_note(Some(4), None);
    assert!(note.contains("lotar agent check-lock --cores 4 -- <check>"), "{note}");
    assert!(note.contains(", 4 of its cores for this repository's checks"), "{note}");
}

/// DEV-1137: a merge agent on an agent host takes the host's lock,
/// through the lotar on the host's PATH, not this machine's port or binary.
#[cfg(feature = "machine")]
#[test]
fn a_hosted_merge_agents_check_lock_note_names_the_hosts_lock() {
    let note = check_lock::agent_note(Some(4), Some("dyson"));
    assert!(
        note.contains("Merge checks on dyson, the agent host this job runs on, run under dyson's own check lock, not this machine's (4 of its cores"),
        "{note}"
    );
    assert!(note.contains("`lotar agent check-lock --cores 4 -- <check>`, with the lotar on dyson's PATH"), "{note}");
    assert!(!note.contains("port"), "{note}");
    if let Some(mac_lotar) = current_lotar_binary() {
        assert!(!note.contains(&mac_lotar.display().to_string()), "{note}");
    }
}

/// DEV-1137: only lotar's own merge with local checks runs them on this
/// Mac before the agent, wherever the agent then runs.
#[test]
fn only_lotars_own_merge_with_local_checks_runs_them_here_first() {
    use crate::config::types::{AgentMergeCiConfig, AgentMergeConfig};
    assert!(!lotar_merge_checks_here(None));
    assert!(!lotar_merge_checks_here(Some(&AgentMergeConfig::default())));
    let checks = AgentMergeConfig { checks: vec!["npm test".into()], ..Default::default() };
    assert!(lotar_merge_checks_here(Some(&checks)));
    let ci = AgentMergeConfig { ci: Some(AgentMergeCiConfig { workflow: "ci.yml".into(), ..Default::default() }), ..checks };
    assert!(!lotar_merge_checks_here(Some(&ci)));
}

/// DEV-793 (DEV-780): lotar's own merge logs no branch; a taken-over
/// merge job falls back to the ticket's, so its end checks the merge.
#[test]
fn a_taken_over_merge_job_without_a_logged_branch_uses_the_tickets() {
    let config = ResolvedConfig::from_global(GlobalConfig::default());
    assert_eq!(takeover_branch(None, true, "DEV-780", &config).as_deref(), Some("agent/DEV-780"));
    assert_eq!(takeover_branch(None, false, "DEV-780", &config), None, "other jobs keep working without one");
}

#[test]
fn the_job_end_logs_where_the_rules_moved_the_ticket() {
    let todo = ("Todo".to_string(), Some("claude".to_string()));
    assert_eq!(ticket_move_note("DEV-1", &todo, &todo), None, "nothing moved, nothing logged");
    let review = ("Review".to_string(), Some("mallox".to_string()));
    assert_eq!(ticket_move_note("DEV-1", &todo, &review).as_deref(), Some("DEV-1 is now Review, assigned to mallox"));
    let unassigned = ("Done".to_string(), None);
    assert_eq!(ticket_move_note("DEV-1", &todo, &unassigned).as_deref(), Some("DEV-1 is now Done, unassigned"));
}

#[test]
fn built_in_instructions_let_the_request_name_who_gets_a_question() {
    assert!(DEFAULT_AGENT_INSTRUCTIONS.contains("the person your request below names for questions; if it names no one, to its reporter"));
    assert!(!DEFAULT_AGENT_INSTRUCTIONS.contains("Summarize changes and tests"));
}

/// DEV-516: a merge job handed back as soon as lint hit a sandbox-blocked sccache, since "a command you need is
/// refused" read as a blocker. The instructions now retry such a command first, and only a check that fails on
/// the work stops a merge.
#[test]
fn built_in_instructions_retry_a_sandbox_blocked_command_before_a_handback() {
    let text = DEFAULT_AGENT_INSTRUCTIONS;
    let sandbox = text.find("## Commands the sandbox blocks").expect("sandbox section");
    let blockers = text.find("## Clarifications, blockers and feedback").expect("blockers section");
    assert!(sandbox < blockers, "the retries come before the handback");
    for phrase in [
        "`Operation not permitted`",
        "Rerun the same command with your harness's approval to run it outside the sandbox.",
        "use the fallback the repository's guidance documents",
        "Hand the ticket back only when the retries are refused or fail too",
        "A merge job doesn't land a branch whose checks fail.",
        "keeps failing, also after the retries under \"Commands the sandbox blocks\"",
    ] {
        assert!(text.contains(phrase), "missing: {phrase}");
    }
}

/// DEV-620: the built-in instructions were 3.9k characters in every job; they say the same in two thirds.
/// DEV-1750 raised the limit from 2600 for the `lotar add` line, which saves agents the help page,
/// DEV-1802 from 2760 for the project's statuses (also the waiting ones), types and priorities, which saves them `config show`,
/// DEV-2601 from 2950 for uploads of several files and the tag options of `task edit`, which save a call per file and the help,
/// DEV-2603 from 3100 for the link to a ticket this one waits for, which a third of the agents looked up in the help.
#[test]
fn built_in_instructions_stay_short() {
    assert!(DEFAULT_AGENT_INSTRUCTIONS.chars().count() <= 3260, "{} characters", DEFAULT_AGENT_INSTRUCTIONS.chars().count());
}

#[test]
fn built_in_instructions_ask_for_short_markdown_comments_with_a_report() {
    assert!(DEFAULT_AGENT_INSTRUCTIONS.contains("short markdown"));
    assert!(DEFAULT_AGENT_INSTRUCTIONS.contains("-F - <<'EOF'"), "shows how to pass a multi-line comment");
    for field in ["--commit", "--check", "--next"] {
        assert!(DEFAULT_AGENT_INSTRUCTIONS.contains(field), "names the report field {field}");
    }
}

#[test]
fn push_event_sequences_start_positive_and_stay_strictly_monotonic() {
    let mut state = unit_job_state("job-dev108-mono");
    let started = push_event(&mut state, "agent_job_started", None);
    let first = push_event(&mut state, "agent_job_progress", Some("identical".into()));
    let second = push_event(&mut state, "agent_job_progress", Some("identical".into()));

    assert_eq!(started.sequence, 1, "sequences are positive and start at 1");
    assert!(first.sequence > started.sequence);
    assert!(second.sequence > first.sequence);
    // Identical payloads must still carry distinct identities.
    assert_eq!(first.kind, second.kind);
    assert_eq!(first.message, second.message);
    assert_ne!(first.sequence, second.sequence);
    assert_eq!(state.events.iter().map(|event| event.sequence).collect::<Vec<_>>(), vec![1, 2, 3]);
}

/// DEV-1318: an upgrade exit leaves a started job running for the next
/// lotar process to take over (DEV-378), noting why in its log, instead of
/// cancelling it: a release job runs the `brew upgrade` that triggers the
/// exit. DEV-1454: a job only this process queued, such as an automation's
/// start in `lotar serve` while the slots are full, goes to the agent queue
/// for the next worker or server; a SIGTERM takes the same path.
#[test]
fn an_exit_leaves_started_jobs_for_the_next_process_and_queues_held_ones() {
    let (tmp, tasks_dir) = dev56_workspace();
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    }
    let queued = AgentJobService::start_job_with_tasks_dir(dev56_job_request("AJB-1"), &tasks_dir).unwrap();
    assert_eq!(queued.status, "queued");
    JOB_REGISTRY.lock().unwrap().jobs.insert("job-release".to_string(), super::unit_job_state("job-release"));

    AgentJobService::leave_jobs_for_exit("stops on signal 15");

    assert_ne!(AgentJobService::get_job(&queued.id).unwrap().status, "cancelled");
    assert!(JOB_REGISTRY.lock().unwrap().pending_queue.is_empty(), "no freed slot starts it here meanwhile");
    let entries = AgentQueueService::list_pending(&tasks_dir).unwrap();
    assert_eq!(entries.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["AJB-1"]);
    assert_eq!(entries[0].prompt, "do the thing");
    assert_eq!(AgentJobService::get_job("job-release").unwrap().status, "running");
    let events = AgentJobService::events_for("job-release");
    assert!(
        events
            .iter()
            .any(|event| event.message.as_deref().is_some_and(|message| message.contains("stops on signal 15; the next lotar process takes this job over"))),
        "{events:?}"
    );

    // DEV-2208: a rule of the last open request starts a job after the first pass.
    let second = crate::storage::task::Task::new(tasks_dir.clone(), "Second".to_string(), crate::types::Priority::from("Medium"));
    Storage::new(&tasks_dir).add(&second, "AJB", None).unwrap();
    // DEV-2296: it goes to the agent queue at once, as nothing may collect it before the exit.
    AgentJobService::start_job_with_tasks_dir(dev56_job_request("AJB-2"), &tasks_dir).unwrap();
    assert_eq!(AgentQueueService::list_pending(&tasks_dir).unwrap().len(), 2, "queued before any second pass");
    AgentJobService::leave_jobs_for_exit("stops on signal 15");
    let entries = AgentQueueService::list_pending(&tasks_dir).unwrap();
    assert_eq!(entries.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), ["AJB-1", "AJB-2"]);
    assert_eq!(AgentJobService::events_for("job-release").len(), events.len(), "no second note");
}

/// DEV-2523: an upgrade exit waits for the merge whose checks began, up to its
/// limit, and no other merge begins its checks meanwhile.
#[test]
fn an_upgrade_exit_waits_for_begun_merge_checks_up_to_a_limit() {
    for id in ["job-checks", "job-late"] {
        let mut state = super::unit_job_state(id);
        state.worker_running = true;
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);
    }
    assert!(upgrade_wait::begin_checks("job-checks"));

    let started = Instant::now();
    upgrade_wait::wait_for_merge_checks(Duration::from_millis(300));
    assert!(started.elapsed() >= Duration::from_millis(300), "gave up before the limit");
    let notes = AgentJobService::events_for("job-checks");
    assert!(notes.iter().any(|event| event.message.as_deref().is_some_and(|message| message.contains("waits up to"))), "{notes:?}");
    assert!(AgentJobService::events_for("job-late").is_empty());

    assert!(upgrade_wait::begin_checks("job-checks"), "its next round still runs");
    assert!(!upgrade_wait::begin_checks("job-late"), "checks the exit would cut off don't begin");

    // The merge handed off and its agent's session runs: nothing to wait for.
    upgrade_wait::session_runs("job-checks");
    let started = Instant::now();
    upgrade_wait::wait_for_merge_checks(Duration::from_secs(60));
    assert!(started.elapsed() < Duration::from_secs(30));
}

/// DEV-1386: a queue that stays blocked was looked at every 500 ms, each pass
/// resolving every waiting job's config and rewriting the provider ledger.
#[test]
fn the_queue_watch_backs_off_while_nothing_starts_and_returns_once_the_queue_moves() {
    let mut interval = QUEUE_WATCH_INTERVAL;
    let mut seen = Vec::new();
    for _ in 0..6 {
        interval = next_queue_watch_interval(interval, false, Duration::ZERO);
        seen.push(interval.as_millis());
    }
    assert_eq!(seen, [1000, 2000, 4000, 5000, 5000, 5000]);
    assert_eq!(next_queue_watch_interval(interval, true, Duration::ZERO), QUEUE_WATCH_INTERVAL);
}

/// DEV-1867: on a busy machine a pass took longer than the 5 s between two,
/// and the watch was busy 54 to 89 % of the time.
#[test]
fn the_queue_watch_waits_longer_after_a_long_pass() {
    for (pass, moved) in [(2, false), (5, false), (5, true)] {
        let pass = Duration::from_secs(pass);
        let busy = pass.as_secs_f64() / (pass + next_queue_watch_interval(QUEUE_WATCH_MAX_INTERVAL, moved, pass)).as_secs_f64();
        assert!(busy < 0.2, "a pass of {pass:?} keeps the watch busy {busy}");
    }
    assert_eq!(
        next_queue_watch_interval(QUEUE_WATCH_MAX_INTERVAL, false, Duration::from_secs(60)),
        Duration::from_secs(30),
        "but a freed slot is seen in time"
    );
}

/// DEV-1867: a pass read the machine's job records several times for each
/// waiting job, and the summary of every ticket for each check of a job's.
#[test]
fn a_pass_over_the_pending_queue_reads_the_job_records_once_and_only_its_own_tickets() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("AJB")).unwrap();
    std::fs::write(
        crate::utils::paths::global_config_path(&tasks_dir),
        "default:\n  project: AJB\nagent:\n  worktree:\n    enabled: false\n  provider_gate:\n    max_parallel_jobs: 1\nagents:\n  fix:\n    runner: claude\n    model: opus\n",
    )
    .unwrap();
    let write = |id: usize, title: &str| {
        std::fs::write(
            tasks_dir.join(format!("AJB/{id}.yml")),
            format!("title: {title}\nstatus: InProgress\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"),
        )
        .unwrap();
    };
    (1..=40).for_each(|id| write(id, "t"));
    // SAFETY: test-local overrides (nextest runs each test in its own
    // process): the queue directory, normal memory, trusted profiles.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
        std::env::set_var("LOTAR_MEMORY_READING", "normal");
        std::env::set_var(crate::trust::TRUST_ALL_ENV, "1");
    }
    // Another repository's job fills claude's one slot.
    let other = tmp.path().join("other").join(".tasks");
    std::fs::create_dir_all(&other).unwrap();
    let record: crate::services::agent_active_jobs::ActiveJob = serde_json::from_value(serde_json::json!({
        "job_id": "job-claude", "ticket_id": "OTH-1", "runner": "claude", "provider": "claude",
        "owner_pid": std::process::id(), "child_pid": 0, "started_at": time::now_rfc3339(),
    }))
    .unwrap();
    crate::services::agent_active_jobs::register(&other, &record);
    // No watch starts, whose own passes would count too.
    QUEUE_WATCHED.store(true, Ordering::SeqCst);
    for id in 1..=5 {
        let request = AgentJobCreateRequest { agent: Some("fix".to_string()), runner: None, ..dev56_job_request(&format!("AJB-{id}")) };
        assert_eq!(AgentJobService::start_job_with_tasks_dir(request, &tasks_dir).unwrap().status, "queued");
    }
    // A summary of every ticket would read these changed files again.
    (11..=40).for_each(|id| write(id, "changed meanwhile"));

    let folders = || crate::services::agent_active_jobs::FOLDER_READS.load(Ordering::Relaxed);
    let (folders_before, files_before) = (folders(), crate::storage::search::task_file_read_count());
    process_pending_queue();
    let (folders_read, files_read) = (folders() - folders_before, crate::storage::search::task_file_read_count() - files_before);
    assert_eq!(AgentJobService::queue_stats().queued, 5, "claude is full");
    assert!(folders_read <= 4, "5 waiting jobs read the record folders {folders_read} times");
    assert!(files_read < 30, "a pass read {files_read} ticket files for 5 waiting jobs");
}

/// DEV-1438: a job waiting in this process's queue, held here by the
/// memory gate, on ticket AJB-1 written as `ticket(assignee, extra)` says.
struct HeldJobTicket {
    _tmp: tempfile::TempDir,
    tasks_dir: std::path::PathBuf,
}

impl HeldJobTicket {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("AJB")).unwrap();
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: true\n  worktree:\n    enabled: true\nagents:\n  fix:\n    runner: command\n    command: 'true'\n  review:\n    runner: command\n    command: 'true'\n  merge:\n    runner: command\n    command: 'true'\n",
        )
        .unwrap();
        // SAFETY: test-local overrides (nextest runs each test in its own
        // process): the queue directory, trusted profiles.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
            std::env::set_var(crate::trust::TRUST_ALL_ENV, "1");
        }
        // Without feature `machine` no gate holds it; the tests that need the hold need the feature.
        #[cfg(feature = "machine")]
        crate::services::memory_gate::hold_for_test("macOS reports memory pressure warn");
        Self { _tmp: tmp, tasks_dir }
    }

    fn ticket(&self, assignee: &str, extra: &str) {
        std::fs::write(
            self.tasks_dir.join("AJB/1.yml"),
            format!("title: t\nstatus: InProgress\npriority: Medium\ntype: Feature\nassignee: '{assignee}'\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n{extra}"),
        )
        .unwrap();
    }

    fn queue(&self, agent: &str) -> String {
        let request = AgentJobCreateRequest { agent: Some(agent.to_string()), runner: None, ..dev56_job_request("AJB-1") };
        let job = AgentJobService::start_job_with_tasks_dir(request, &self.tasks_dir).unwrap();
        assert_eq!(job.status, "queued");
        job.id
    }

    fn last_comment(&self) -> Option<String> {
        TaskService::get(&Storage::new(&self.tasks_dir), "AJB-1", None).ok()?.comments.last().map(|comment| comment.text.clone())
    }

    /// The job's status after the queue looked at it, and why it ended.
    fn after_a_look(job: &str) -> (String, Option<String>) {
        process_pending_queue();
        let job = AgentJobService::get_job(job).unwrap();
        (job.status, job.summary)
    }
}

#[test]
#[cfg(feature = "machine")]
fn a_held_job_does_not_start_once_its_ticket_went_to_another_agent() {
    let held = HeldJobTicket::new();
    held.ticket("@review", "");
    let job = held.queue("review");
    assert_eq!(HeldJobTicket::after_a_look(&job).0, "queued", "still its stage");
    held.ticket("@merge", "");
    let message = "The queued @review job didn't start: AJB-1 is assigned to @merge now.";
    assert_eq!(HeldJobTicket::after_a_look(&job), ("cancelled".to_string(), Some(message.to_string())));
    assert_eq!(held.last_comment().as_deref(), Some(message));
    assert!(!AgentJobService::has_active_job("AJB-1"), "it no longer counts as queued");
}

#[test]
fn a_held_job_someone_started_for_another_profile_waits_while_the_ticket_stays() {
    let held = HeldJobTicket::new();
    held.ticket("@fix", "");
    let job = held.queue("review");
    assert_eq!(HeldJobTicket::after_a_look(&job).0, "queued");
    assert_eq!(held.last_comment(), None);
}

#[test]
#[cfg(feature = "machine")]
fn a_held_merge_does_not_start_once_a_review_blocks_it() {
    let held = HeldJobTicket::new();
    held.ticket("@merge", "");
    let job = held.queue("merge");
    held.ticket("@merge", "tags: [review-blocked]\n");
    let message = "The @merge job didn't start: AJB-1 carries tag review-blocked, and no rework has removed it.";
    assert_eq!(HeldJobTicket::after_a_look(&job), ("cancelled".to_string(), Some(message.to_string())));
    assert_eq!(held.last_comment().as_deref(), Some(message));
}

#[test]
#[cfg(feature = "machine")]
fn a_held_job_does_not_start_once_its_ticket_is_gone() {
    let held = HeldJobTicket::new();
    held.ticket("@fix", "");
    let job = held.queue("fix");
    std::fs::remove_file(held.tasks_dir.join("AJB/1.yml")).unwrap();
    let (status, summary) = HeldJobTicket::after_a_look(&job);
    assert_eq!((status.as_str(), summary.as_deref()), ("cancelled", Some("The queued job left the queue without starting: AJB-1 no longer exists.")));
}

/// DEV-1648: the queue's own look may come between an update's save and its
/// hook. The update still reports the job, once; a later change doesn't.
#[test]
#[cfg(feature = "machine")]
fn an_update_reports_the_job_the_queue_dropped_for_it_first() {
    let changed = |at: &str| format!("history:\n  - at: '{at}'\n    changes:\n      - field: assignee\n        old: '@fix'\n");
    for (later, reported) in [(false, true), (true, false)] {
        let held = HeldJobTicket::new();
        held.ticket("@fix", "");
        let job = held.queue("fix");
        held.ticket("", &changed("2026-01-02T00:00:00Z"));
        let (status, summary) = HeldJobTicket::after_a_look(&job);
        assert_eq!(status, "cancelled");
        if later {
            held.ticket("", &changed("2026-01-03T00:00:00Z"));
        }
        let expected = crate::api_types::DroppedJob { job_id: Some(job), message: summary.unwrap() };
        assert_eq!(AgentQueueService::drop_unwanted(&held.tasks_dir, "AJB-1", true), reported.then_some(expected), "later change: {later}");
        assert_eq!(AgentQueueService::drop_unwanted(&held.tasks_dir, "AJB-1", true), None);
    }
}

/// DEV-1692: a worker's job, taken from the queue file, leaves its drop there
/// for the update, which mostly runs in another process.
#[test]
#[cfg(feature = "machine")]
fn a_workers_waiting_job_leaves_its_drop_in_the_queue_file() {
    let held = HeldJobTicket::new();
    held.ticket("@fix", "");
    let job = held.queue("fix");
    held.ticket("", "history:\n  - at: '2026-01-02T00:00:00Z'\n    changes:\n      - field: assignee\n        old: '@fix'\n");
    let (_, mut entry) = AgentJobService::waiting_jobs_on(&held.tasks_dir, "AJB-1").remove(0);
    entry.taken_by = Some(std::process::id());
    let in_file = || {
        std::fs::read_dir(crate::services::agent_queue_service::queue_dir())
            .unwrap()
            .filter_map(|file| std::fs::read_to_string(file.unwrap().path()).ok())
            .any(|text| text.contains("\"dropped\"") && text.contains(&job))
    };
    crate::services::agent_queue_service::drop_for_change(&held.tasks_dir, &entry, &job, "gone");
    assert!(in_file());
    let expected = crate::api_types::DroppedJob { job_id: Some(job.clone()), message: "gone".into() };
    assert_eq!(AgentQueueService::drop_unwanted(&held.tasks_dir, "AJB-1", true), Some(expected));
    // A second try finds no waiting job, and leaves no drop behind.
    crate::services::agent_queue_service::drop_for_change(&held.tasks_dir, &entry, &job, "gone");
    assert_eq!(AgentQueueService::drop_unwanted(&held.tasks_dir, "AJB-1", true), None);
}

#[test]
#[cfg(feature = "machine")]
fn a_held_job_does_not_start_once_its_ticket_is_done() {
    let held = HeldJobTicket::new();
    held.ticket("@fix", "");
    let job = held.queue("fix");
    std::fs::write(
        held.tasks_dir.join("AJB/1.yml"),
        "title: t\nstatus: Done\npriority: Medium\ntype: Feature\nassignee: '@fix'\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
    )
    .unwrap();
    let (status, summary) = HeldJobTicket::after_a_look(&job);
    assert_eq!(
        (status.as_str(), summary.as_deref()),
        ("cancelled", Some("The queued @fix job left the queue without starting: AJB-1 went Done while it waited."))
    );
    assert_eq!(held.last_comment().as_deref(), Some("The queued @fix job left the queue without starting: AJB-1 went Done while it waited."));
}

#[test]
#[cfg(feature = "machine")]
fn a_held_job_does_not_start_once_its_ticket_is_an_epic() {
    let held = HeldJobTicket::new();
    held.ticket("@fix", "");
    let job = held.queue("fix");
    std::fs::write(
        held.tasks_dir.join("AJB/1.yml"),
        "title: t\nstatus: InProgress\npriority: Medium\ntype: Epic\nassignee: '@fix'\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
    )
    .unwrap();
    let (status, summary) = HeldJobTicket::after_a_look(&job);
    assert_eq!(status, "cancelled");
    assert!(summary.unwrap().contains("AJB-1 is an Epic"));
}

/// DEV-1516: a lotar whose entry point registers no T3 Code runner (crate
/// lotar-agent-t3) fails a `t3` job at its start and takes no agent host
/// for one; other runners run on the harness.
#[test]
fn a_t3_job_fails_at_its_start_where_no_t3_runner_is_registered() {
    let dir = tempdir().unwrap();
    let profile = AgentProfileDetail { runner: "t3".to_string(), ..Default::default() };
    let mut session = crate::services::agent_runner::session_profile(&profile, HashMap::new()).unwrap();
    let launch = SessionLaunch {
        agent: "t3",
        runner_kind: AgentRunnerKind::T3,
        name: "lotar-dev1516-t3",
        ticket_ref: "agent/TEST-1",
        resume: false,
        cwd: dir.path(),
        writable_dirs: Vec::new(),
        #[cfg(feature = "machine")]
        hosted: None,
    };
    let unbuilt = "this lotar was built without cargo feature `t3`, so it runs no T3 Code threads".to_string();
    let backend = runner_backend(AgentRunnerKind::T3);
    assert_eq!(backend.prepare_launch(&launch, dir.path(), "TEST-1", &profile, &mut session).err().map(|err| err.to_string()), Some(unbuilt.clone()));
    #[cfg(feature = "machine")]
    assert!(matches!(backend.host_check(), Some(Err(err)) if err.to_string() == unbuilt));
    assert!(thread_backends().is_empty(), "no runner's threads to look after");
    assert!(runner_backend(AgentRunnerKind::Codex).prepare_launch(&launch, dir.path(), "TEST-1", &profile, &mut session).is_ok());
}
