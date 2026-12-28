pub(super) use super::test_support::{sample_task, unit_job_state};
use super::*;
use crate::config::AgentConfigExt;
use crate::config::types::{AgentUsageFallback, AgentUsageFallbacks};
#[cfg(unix)]
use crate::services::agent_active_jobs::{process_alive, stops_running};

/// DEV-1187: a stopped runner whose shell and children ignore SIGTERM
/// is killed with them after the grace, not left running.
#[cfg(unix)]
#[test]
fn terminate_child_kills_a_runner_that_ignores_sigterm_with_its_children() {
    use std::os::unix::process::CommandExt;
    let dir = tempfile::tempdir().unwrap();
    let pid = dir.path().join("pid");
    let script = format!("trap '' TERM; sleep 60 & echo $! > '{}'; wait", pid.display());
    let mut child = Command::new("/bin/sh").args(["-c", &script]).process_group(0).spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while fs::read_to_string(&pid).map_or(true, |text| text.trim().is_empty()) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let sleep = fs::read_to_string(&pid).unwrap();
    let started = Instant::now();
    terminate_child(&mut child);
    child.wait().unwrap();
    assert!(started.elapsed() < TERMINATE_GRACE + Duration::from_secs(5), "killed after the grace");
    assert!(stops_running(&sleep), "the runner's child that ignores SIGTERM was killed too");
}

/// DEV-1207: a runner is spawned outside the registry lock; a cancel that
/// came meanwhile keeps the process from being published, and the caller
/// stops it. A running job's process is published.
#[test]
fn a_process_is_published_only_to_a_job_that_was_not_cancelled() {
    let spawn = || Arc::new(Mutex::new(Command::new("/bin/sleep").arg("30").spawn().unwrap()));
    let mut state = unit_job_state("dev1207-cancelled");
    state.record.status = AgentJobStatus::Cancelled;
    JOB_REGISTRY.lock().unwrap().jobs.insert("dev1207-cancelled".to_string(), state);
    JOB_REGISTRY.lock().unwrap().jobs.insert("dev1207-running".to_string(), unit_job_state("dev1207-running"));

    let cancelled = spawn();
    let running = spawn();
    let published_cancelled = publish_process("dev1207-cancelled", &cancelled);
    let published_running = publish_process("dev1207-running", &running);
    let published_gone = publish_process("dev1207-gone", &running);
    let runtime_set = JOB_REGISTRY.lock().unwrap().jobs.get("dev1207-running").is_some_and(|state| matches!(state.runtime, Some(AgentJobRuntime::Process(_))));
    let cancelled_runtime = JOB_REGISTRY.lock().unwrap().jobs.get("dev1207-cancelled").is_some_and(|state| state.runtime.is_some());
    for id in ["dev1207-cancelled", "dev1207-running"] {
        JOB_REGISTRY.lock().unwrap().jobs.remove(id);
    }
    for child in [cancelled, running] {
        let _ = child.lock().unwrap().kill();
        let _ = child.lock().unwrap().wait();
    }

    assert!(!published_cancelled && !cancelled_runtime, "a cancelled job gets no process");
    assert!(!published_gone, "a job that is gone gets none");
    assert!(published_running && runtime_set, "a running job's process is published");
}

/// DEV-1226: what a runner that exited by itself left in its group
/// (`sleep 600 & exit 0`) is stopped, also when it ignores SIGTERM; an
/// sccache server in the group stays.
#[cfg(unix)]
#[test]
fn sweep_leftovers_stops_what_a_runner_left_but_spares_sccache() {
    use std::os::unix::process::CommandExt;
    let dir = tempfile::tempdir().unwrap();
    let sccache = dir.path().join("sccache");
    // A link: macOS kills a copied system binary.
    std::os::unix::fs::symlink("/bin/bash", &sccache).unwrap();
    let pids = dir.path().join("pids");
    let script = format!(
        "sleep 600 >/dev/null 2>&1 & echo $! >> '{pids}'; (trap '' TERM; sleep 600) >/dev/null 2>&1 & echo $! >> '{pids}'; \
         '{sccache}' -c 'while :; do sleep 1 || :; done' >/dev/null 2>&1 & echo $! >> '{pids}'; exit 0",
        pids = pids.display(),
        sccache = sccache.display()
    );
    let mut child = Command::new("/bin/sh").args(["-c", &script]).process_group(0).spawn().unwrap();
    child.wait().unwrap();
    let exited = Instant::now();
    let pids: Vec<u32> = fs::read_to_string(&pids).unwrap().lines().map(|line| line.trim().parse().unwrap()).collect();
    let [sleep, ignores_term, server] = pids[..] else { panic!("three leftovers: {pids:?}") };
    sweep_leftovers(child.id(), exited);
    assert!(exited.elapsed() >= OUTPUT_DRAIN_LIMIT, "the leftovers had their time first");
    assert!(stops_running(&sleep.to_string()), "the runner's leftover was stopped");
    assert!(stops_running(&ignores_term.to_string()), "the leftover that ignores SIGTERM was killed");
    assert!(process_alive(server), "the sccache server kept running");
    // SAFETY: ends the test's own stand-in server.
    unsafe { libc::kill(server as i32, libc::SIGKILL) };
}

/// DEV-1021: the worktree check reads only `t3` jobs' threads: another
/// runner's session is no T3 Code thread, and its profile's command,
/// run as `t3`, would run that agent with `thread show`.
#[cfg(unix)]
#[test]
fn the_worktree_check_runs_no_command_of_a_finished_non_t3_job() {
    let dir = tempfile::tempdir().unwrap();
    let tasks_dir = dir.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    let worktree = dir.path().join("worktree");
    fs::create_dir_all(&worktree).unwrap();
    let ran = dir.path().join("ran");
    let agent = dir.path().join("agent.sh");
    fs::write(&agent, format!("touch '{}'\n", ran.display())).unwrap();
    fs::create_dir_all(dir.path().join("harnessmux")).unwrap();
    fs::write(
        crate::utils::paths::global_config_path(&tasks_dir),
        format!("default:\n  project: AJB\nagents:\n  custom:\n    runner: codex\n    command: /bin/sh\n    args: ['{}']\n", agent.display()),
    )
    .unwrap();
    // SAFETY: nextest runs each test in its own process.
    unsafe { std::env::set_var("HARNESSMUX_HOME", dir.path().join("harnessmux")) };
    let logs_dir = tasks_dir.join(crate::services::agent_log_service::DEFAULT_LOGS_DIR).to_string_lossy().to_string();
    let header = crate::services::agent_log_service::JobLogHeader {
        job_id: "job-dev1021-codex".to_string(),
        ticket_id: "AJB-1".to_string(),
        runner: "codex".to_string(),
        created_at: time::now_rfc3339(),
        queued_at: None,
        worktree_path: Some(worktree.to_string_lossy().to_string()),
        worktree_branch: None,
        model: None,
        effort: None,
        agent_profile: Some("custom".to_string()),
        host: None,
    };
    AgentLogService::init_log(dir.path(), Some(&logs_dir), header).unwrap();
    let status = crate::services::agent_log_service::JobStatusLine {
        status: "completed".to_string(),
        at: time::now_rfc3339(),
        exit_code: Some(0),
        summary: None,
        usage: None,
        round_kind: None,
        session_id: None,
        worktree_path: None,
        worktree_branch: None,
        ticket_commit: None,
        agent_session: Some("codex-session-1".to_string()),
        resumes_at: None,
    };
    AgentLogService::write_status_with_usage(dir.path(), Some(&logs_dir), "job-dev1021-codex", status).unwrap();

    assert!(finished_job_worktree(&tasks_dir, &worktree, None), "the finished job's worktree is free");
    assert!(!ran.exists(), "the codex profile's command didn't run");
}

/// DEV-730: a waiting_run that can't start says whether its program or
/// its folder is missing; both fail with the same OS error.
#[test]
fn waiting_run_start_failure_names_the_missing_program_or_folder() {
    let dir = tempfile::tempdir().unwrap();
    let spawn = |program: &str, cwd: &std::path::Path| Command::new(program).current_dir(cwd).output().unwrap_err();

    let missing_program = start_failure("lotar-no-such-program", dir.path(), &spawn("lotar-no-such-program", dir.path()));
    assert!(missing_program.starts_with("`lotar-no-such-program` is not on this lotar's PATH ("), "{missing_program}");

    let gone = dir.path().join("gone");
    assert_eq!(start_failure("sh", &gone, &spawn("sh", &gone)), "the folder is gone");

    let script = dir.path().join("no-such-script");
    let program = script.to_str().unwrap();
    assert_eq!(start_failure(program, dir.path(), &spawn(program, dir.path())), format!("`{program}` doesn't exist"));
}

/// DEV-2025: a job whose working directory is gone names that directory, not
/// the program, though both fail with the same OS error.
#[test]
fn a_job_in_a_missing_directory_names_the_directory() {
    let dir = tempfile::tempdir().unwrap();
    let gone = dir.path().join("gone");
    let profile = AgentProfileDetail {
        runner: "command".into(),
        command: Some("lotar-no-such-program".into()),
        args: vec!["arg-secret".into()],
        env: [("API_KEY".to_string(), "env-secret".to_string())].into(),
        ..Default::default()
    };
    let job_id = "dev2025-gone";
    JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.to_string(), unit_job_state(job_id));
    let end = run_command(job_id, &profile, &JobPrompt::default(), HashMap::new(), &gone, dir.path(), "TEST-1", None);
    JOB_REGISTRY.lock().unwrap().jobs.remove(job_id);

    let RunEnd::Failed(message) = end else { panic!("the job did not fail") };
    assert!(message.starts_with(&format!("could not use the working directory '{}': ", gone.display())), "{message}");
    assert!(!message.contains("lotar-no-such-program") && !message.contains("secret"), "{message}");
}

/// DEV-835: T3 Code's Claude jobs and headless Claude jobs share one
/// login, so one pause.
#[test]
fn claude_jobs_on_t3_and_headless_share_a_provider() {
    let t3 = AgentProfileDetail { runner: "t3".into(), provider: Some("claudeAgent".into()), ..Default::default() };
    let headless = AgentProfileDetail { runner: "claude".into(), ..Default::default() };
    let codex = AgentProfileDetail { runner: "t3".into(), provider: Some("codex".into()), ..Default::default() };
    assert_eq!(
        (
            job_provider(&crate::services::provider_registry::ProviderRegistry::builtin(), &t3),
            job_provider(&crate::services::provider_registry::ProviderRegistry::builtin(), &headless),
            job_provider(&crate::services::provider_registry::ProviderRegistry::builtin(), &codex)
        ),
        ("claude".into(), "claude".into(), "codex".into())
    );
}

/// DEV-835: a runner failure typed `auth_required`, or one whose text
/// names a failed login (T3 Code's, typed `other`), pauses the queue;
/// other failures don't.
#[test]
fn a_runner_login_failure_names_its_pause() {
    use harnessmux::{Failure, FailureKind};
    let t3 =
        "the T3 Code thread's run ended with status 'failed': Provider error: Claude could not authenticate. For subscription login, run `claude auth login`";
    assert_eq!(auth_failure_in(&[Failure::new(t3, FailureKind::Other)]).as_deref(), Some(t3));
    assert_eq!(
        auth_failure_in(&[Failure::new("\nNot logged in · Please run /login\n", FailureKind::AuthRequired)]).as_deref(),
        Some("Not logged in · Please run /login")
    );
    assert_eq!(auth_failure_in(&[Failure::new("Your login reached its time limit", FailureKind::Other)]).as_deref(), Some("Your login reached its time limit"));
    assert!(auth_failure_in(&[Failure::new("stream disconnected before completion", FailureKind::Transport)]).is_none());
    assert!(auth_failure_in(&[]).is_none());
}

/// DEV-1862: a runner failure that says the provider's API can't be reached
/// pauses the queue, whatever its type; a certificate error, an overloaded
/// provider, a lost agent and a connection error of something else don't.
#[test]
fn a_runner_connection_failure_names_its_pause() {
    use harnessmux::{Failure, FailureKind};
    for unreachable in [
        "API Error: Can't reach the API server — check your internet or DNS (ENOTFOUND)",
        "Provider error: API Error: Can’t reach the API server — check your internet or DNS (ENOTFOUND)",
        "API Error: Connection refused — a firewall or proxy may be blocking it (ECONNREFUSED)",
        "API Error: No internet route — check your connection or VPN (ENETUNREACH)",
        "API Error: Request timed out. Check your internet connection and proxy settings",
        "API Error: Unable to connect to API (ETIMEDOUT)",
        "stream disconnected before completion: error sending request for url (https://api.example.com/responses)",
    ] {
        for kind in [FailureKind::Other, FailureKind::Transport] {
            assert_eq!(network_failure_in(&[Failure::new(unreachable, kind)]).as_deref(), Some(unreachable));
        }
    }
    for (other, kind) in [
        ("API Error: Unable to connect to API: SSL certificate has expired", FailureKind::Other),
        ("API Error: 529 Overloaded", FailureKind::Overloaded),
        ("the agent stopped before the turn ended", FailureKind::Transport),
        ("npm error: connect ECONNREFUSED 127.0.0.1:4873", FailureKind::Other),
    ] {
        assert!(network_failure_in(&[Failure::new(other, kind)]).is_none(), "{other}");
    }
    assert!(network_failure_in(&[]).is_none());
}

/// DEV-604: which failures pause the queue, and the line that says so.
#[test]
fn signing_and_disk_failures_name_their_pause() {
    let signing = "The agent left uncommitted changes and LoTaR could not commit them: error: gpg failed to sign the data:\nerror: Couldn't find key in agent";
    assert_eq!(pause_cause_in([signing]), Some((PauseReason::Signing, "error: Couldn't find key in agent".to_string())), "the signer's own line");
    assert_eq!(pause_cause_in(["fatal: ENOSPC: write failed"]).map(|(reason, _)| reason), Some(PauseReason::Disk));
    assert_eq!(pause_cause_in(["error: failed to write (os error 28)"]).map(|(reason, _)| reason), Some(PauseReason::Disk));
    assert_eq!(
        pause_cause_in(["gpg failed to sign the data", "Worktree setup failed: No space left on device"]).map(|(reason, _)| reason),
        Some(PauseReason::Disk),
        "a full disk wins"
    );
    // DEV-2226: git's own last line, whatever the signer prints.
    let unknown = "error: the vault is locked\nfatal: failed to write commit object";
    assert_eq!(pause_cause_in([unknown]), Some((PauseReason::Signing, "fatal: failed to write commit object".to_string())));
    let known = "fatal: failed to write commit object\nerror: Couldn't find key in agent";
    assert_eq!(pause_cause_in([known]).map(|(_, line)| line), Some("error: Couldn't find key in agent".to_string()), "the signer's own line first");
    let full = "error: unable to write file: No space left on device\nfatal: failed to write commit object";
    assert_eq!(pause_cause_in([full]).map(|(reason, _)| reason), Some(PauseReason::Disk), "a full disk wins");
    assert_eq!(pause_cause_in(["The command runner exited with code 1.", "test failed: expected 2"]), None);
}
use crate::config::types::{AgentInstructionsConfig, AgentProfileConfig, GlobalConfig};
use crate::services::agent_context_service::AgentContextService;
use std::fs;
#[cfg(unix)]
use std::io::Write;
use tempfile::tempdir;

const BRIEF: PromptHistory = PromptHistory { full: false, entries: DEFAULT_CONTEXT_ENTRIES };

fn comment(date: &str, author: &str, text: &str) -> crate::types::TaskComment {
    crate::types::TaskComment::new(date.to_string(), Some(author.to_string()), text.to_string())
}

fn assigned(at: &str, old: Option<&str>, new: &str) -> crate::types::TaskChangeLogEntry {
    crate::types::TaskChangeLogEntry {
        at: at.to_string(),
        actor: Some("claude".to_string()),
        changes: vec![crate::types::TaskChange { field: "assignee".to_string(), old: old.map(str::to_string), new: Some(new.to_string()) }],
        ..Default::default()
    }
}

/// DEV-620: a ticket that went fix, question, answer, fix, review, rework and review again. The prompt carries
/// the question and its answer and the newest fix and review comments, cut, and says how to read the rest.
fn churned_task() -> crate::api_types::TaskDTO {
    let mut task = sample_task();
    task.comments = vec![
        comment("2026-11-16T01:00:00Z", "claude", "Plan: old fix progress"),
        comment("2026-11-16T02:00:00Z", "claude", "Question: A or B?"),
        comment("2026-11-16T03:00:00Z", "mallox", "Answer: A"),
        comment("2026-11-16T04:00:00Z", "claude", "Done as decided: first fix"),
        comment("2026-11-16T05:00:00Z", "codex", "Review: blocked, first review"),
        comment("2026-11-16T06:00:00Z", "claude", &format!("Reworked: {}", "x".repeat(2000))),
        comment("2026-11-16T07:00:00Z", "codex", "Review: passed"),
    ];
    task.history = vec![
        assigned("2026-11-16T00:30:00Z", None, "@fix"),
        assigned("2026-11-16T02:00:10Z", Some("@fix"), "mallox"),
        assigned("2026-11-16T03:00:05Z", Some("mallox"), "@fix"),
        assigned("2026-11-16T04:00:10Z", Some("@fix"), "@review-codex"),
        assigned("2026-11-16T05:00:10Z", Some("@review-codex"), "@fix"),
        assigned("2026-11-16T06:00:10Z", Some("@fix"), "@review-codex"),
        assigned("2026-11-16T07:00:10Z", Some("@review-codex"), "@merge"),
    ];
    task
}

#[test]
fn the_prompt_carries_the_question_and_the_newest_fix_and_review_comments() {
    let task = churned_task();
    let picked: Vec<(&str, &str)> = prompt_comments(&task).into_iter().map(|(label, comment)| (label, comment.date.as_str())).collect();
    assert_eq!(
        picked,
        vec![
            ("Question", "2026-11-16T02:00:00Z"),
            ("Answer", "2026-11-16T03:00:00Z"),
            ("Newest fix comment", "2026-11-16T06:00:00Z"),
            ("Newest review comment", "2026-11-16T07:00:00Z"),
        ]
    );

    let prompt = build_prompt(&task, "merge it", None, BRIEF, PromptParts::default()).text;
    assert!(prompt.contains("Comments (7 on the ticket;"), "{prompt}");
    assert!(
        prompt.contains("`lotar show TEST-1 --brief`; in full: `lotar show TEST-1 --comment 3,5-7` or `--last <N>`")
            && prompt.contains("`lotar task timeline TEST-1`"),
        "{prompt}"
    );
    assert!(prompt.contains("- Question, by claude, 2026-11-16T02:00:00Z:\nQuestion: A or B?"), "{prompt}");
    assert!(!prompt.contains("old fix progress") && !prompt.contains("first review") && !prompt.contains("first fix"), "{prompt}");
    assert!(prompt.contains(&format!("Reworked: {} …", "x".repeat(PROMPT_EXCERPT_CHARS - "Reworked: ".len()))), "cut at the set length");
}

/// DEV-620, as on DEV-563: the fix agent works on while the owner holds the ticket after a hand-back, with
/// automation comments in between, and the hand-back is logged just before its question.
#[test]
fn work_after_a_hand_back_counts_for_the_phase_before_it() {
    let mut task = sample_task();
    let mut question = comment("2026-11-16T02:00:00.5Z", "automation", "Retry with which agent?");
    question.question = serde_json::from_value(serde_json::json!({"options": []})).ok();
    task.comments = vec![
        comment("2026-11-16T01:00:00Z", "claude", "first fix report"),
        question,
        comment("2026-11-16T02:30:00Z", "mallox", "Answer: retry"),
        comment("2026-11-16T03:00:00Z", "claude", "Rebased and checked"),
        comment("2026-11-16T03:30:00Z", "automation", "The fix agent's job failed"),
    ];
    task.history = vec![assigned("2026-11-16T00:30:00Z", None, "@fix"), assigned("2026-11-16T02:00:00.1Z", Some("@fix"), "mallox")];
    let picked: Vec<(&str, &str)> = prompt_comments(&task).into_iter().map(|(label, comment)| (label, comment.text.as_str())).collect();
    assert_eq!(picked, vec![("Question", "Retry with which agent?"), ("Answer", "Answer: retry"), ("Newest fix comment", "Rebased and checked")]);
}

#[test]
fn a_question_without_an_answer_is_the_open_question() {
    let mut task = churned_task();
    task.comments.truncate(2);
    task.history.truncate(2);
    let picked: Vec<&str> = prompt_comments(&task).into_iter().map(|(label, _)| label).collect();
    assert_eq!(picked, vec!["Newest fix comment", "Open question"]);
}

/// DEV-628: the owner's notes before the first fix job and automation's comments are not picked, and the
/// Comments section is then one line with the count and the commands.
#[test]
fn no_comment_picked_leaves_one_comments_line() {
    let mut task = sample_task();
    task.comments =
        vec![comment("2026-11-16T01:00:00Z", "mallox", "Note before any job"), comment("2026-11-16T03:00:00Z", "automation", "The fix agent's job failed")];
    task.history = vec![assigned("2026-11-16T02:00:00Z", None, "@fix")];
    assert!(prompt_comments(&task).is_empty());

    let prompt = build_prompt(&task, "go", None, BRIEF, PromptParts::default()).text;
    assert!(prompt.contains("\nComments (2 on the ticket. All of them, each cut to one line: `lotar show TEST-1 --brief`; in full: `lotar show TEST-1 --comment 3,5-7` or `--last <N>`; the history: `lotar task timeline TEST-1`)\n"), "{prompt}");
    assert!(!prompt.contains("below the") && !prompt.contains("Note before any job"), "{prompt}");

    // Automation's comment is never a fix comment, but before a hand-back it is the open question.
    task.history.push(assigned("2026-11-16T04:00:00Z", Some("@fix"), "mallox"));
    let picked: Vec<_> = prompt_comments(&task).into_iter().map(|(label, comment)| (label, comment.text.as_str())).collect();
    assert_eq!(picked, vec![("Open question", "The fix agent's job failed")]);
}

#[test]
fn recent_context_keeps_the_newest_entries_cut_and_full_history_brings_back_the_old_prompt() {
    use crate::services::agent_context_service::{AgentContextFile, build_assistant_message, build_user_message};
    let task = churned_task();
    let context = AgentContextFile {
        ticket_id: task.id.clone(),
        updated_at: "now".to_string(),
        messages: vec![
            build_user_message("oldest prompt"),
            build_assistant_message("old reply"),
            build_user_message("newest prompt"),
            build_assistant_message(&"r".repeat(3000)),
        ],
    };

    let brief = build_prompt(&task, "go", Some(&context), BRIEF, PromptParts::default()).text;
    assert!(brief.contains("Recent context (the newest 2 of 4 prompts and replies"), "{brief}");
    assert!(!brief.contains("oldest prompt") && brief.contains("- user: newest prompt"), "{brief}");
    assert!(brief.contains(&format!("- assistant: {} …\n", "r".repeat(PROMPT_EXCERPT_CHARS))), "{brief}");

    let none = build_prompt(&task, "go", Some(&context), PromptHistory { full: false, entries: 0 }, PromptParts::default()).text;
    assert!(!none.contains("Recent context"), "{none}");

    let full = build_prompt(&task, "go", Some(&context), PromptHistory { full: true, entries: 0 }, PromptParts::default()).text;
    assert!(full.contains("\nRecent context:\n- user: oldest prompt\n"), "{full}");
    assert!(full.contains(&format!("- assistant: {}\n", "r".repeat(3000))), "uncut");
    assert!(!full.contains("Comments ("), "no comment excerpts: {full}");
}

/// DEV-1062: a child's prompt carries its epic's title, status and description, cut at
/// [`EPIC_DESCRIPTION_CHARS`], and the other children with their titles and status.
#[test]
fn a_child_prompt_carries_the_epic_and_its_siblings() {
    let mut task = sample_task();
    task.relationships.parent = Some("TEST-9".to_string());
    let mut epic = sample_task();
    epic.id = "TEST-9".to_string();
    epic.title = "Redesign the board".to_string();
    epic.description = Some(format!("Goal: {}", "g".repeat(3000)));
    epic.relationships.children = vec!["TEST-1".to_string(), "TEST-2".to_string(), "TEST-3".to_string()];
    let mut sibling = sample_task();
    sibling.id = "TEST-2".to_string();
    sibling.title = "Board columns".to_string();
    sibling.status = crate::types::TaskStatus::from("Done");
    let lookup = |id: &str| match id {
        "TEST-9" => Some(epic.clone()),
        "TEST-2" => Some(sibling.clone()),
        _ => None,
    };

    let text = epic_text(&task, lookup).unwrap();
    assert!(text.starts_with("- ID: TEST-9\n- Title: Redesign the board\n- Status: Todo\n"), "{text}");
    assert!(text.contains("- Description (cut at 2000 characters; in full: `lotar show TEST-9`):\nGoal: "), "{text}");
    let description = text.split("):\n").nth(1).unwrap().split(" …\n").next().unwrap();
    assert_eq!(description.chars().count(), EPIC_DESCRIPTION_CHARS, "bounded");
    assert!(text.ends_with("- Other children:\n  - TEST-2: Board columns (Done)\n  - TEST-3: not found\n"), "{text}");
    assert!(!text.contains("- TEST-1:"), "not the ticket itself: {text}");

    let prompt = build_prompt(&task, "go", None, BRIEF, PromptParts { epic: Some(&text), ..PromptParts::default() }).text;
    assert!(prompt.contains("- Parent: TEST-9\n\nEpic (this ticket's parent"), "{prompt}");

    // A short description is whole; many siblings are capped.
    epic.description = Some("Short goal".to_string());
    epic.relationships.children = (1..=40).map(|n| format!("TEST-{}", n + 100)).collect();
    let text = epic_text(&task, |id| (id == "TEST-9").then(|| epic.clone())).unwrap();
    assert!(text.contains("- Description:\nShort goal\n"), "{text}");
    assert!(text.contains("  - TEST-130: not found\n  - and 10 more: `lotar show TEST-9`\n") && !text.contains("TEST-131"), "{text}");
}

/// DEV-1062: a parent that can't be read keeps its ID; a ticket without a parent gets no Epic section.
#[test]
fn a_missing_parent_keeps_only_its_id() {
    let mut task = sample_task();
    assert_eq!(epic_text(&task, |_| panic!("no lookup without a parent")), None);
    task.relationships.parent = Some("TEST-9".to_string());
    assert_eq!(epic_text(&task, |_| None).as_deref(), Some("- TEST-9: not found in this tasks root; only its ID is known.\n"));

    // A parent in a repo that isn't registered (DEV-1063's `repo:ID` parents) says why it can't be read.
    let dir = tempfile::tempdir().unwrap();
    task.relationships.parent = Some("nosuchrepo:TEST-9".to_string());
    let text = cross_repo_epic_text(dir.path(), &task).unwrap();
    assert!(text.starts_with("- nosuchrepo:TEST-9: can't be read (repo 'nosuchrepo' is not registered"), "{text}");
    task.relationships.parent = Some("TEST-9".to_string());
    assert_eq!(cross_repo_epic_text(dir.path(), &task), None, "a local parent is read by epic_text");
}

#[test]
fn build_prompt_includes_ticket_and_request() {
    let task = sample_task();
    let prompt = build_prompt(&task, "ship it", None, BRIEF, PromptParts::default()).text;
    assert!(prompt.contains("TEST-1"));
    assert!(prompt.contains("ship it"));
    assert!(!prompt.contains("- Link:"), "no public URL, no link: {prompt}");
}

/// DEV-849: with `server.public_url` set, the ticket context links the ticket, after its ID.
#[test]
fn build_prompt_links_the_ticket_when_a_public_url_is_set() {
    let task = crate::api_types::TaskDTO { url: Some("https://lotar.example.com/task/TEST-1".to_string()), ..sample_task() };
    let prompt = build_prompt(&task, "ship it", None, BRIEF, PromptParts::default()).text;
    assert!(prompt.contains("- ID: TEST-1\n- Link: https://lotar.example.com/task/TEST-1\n- Title: Test task\n"), "{prompt}");
}

#[test]
fn build_prompt_includes_instructions() {
    let task = sample_task();
    let prompt = build_prompt(
        &task,
        "ship it",
        None,
        BRIEF,
        PromptParts { instructions: Some("Use the tools"), job_notes: Some("- Commit to the branch."), ..PromptParts::default() },
    )
    .text;
    assert!(prompt.contains("Agent instructions:"));
    assert!(prompt.contains("Use the tools"));
    let notes_at = prompt.find("This job:\n- Commit to the branch.").unwrap();
    assert!(notes_at < prompt.find("Ticket context:").unwrap());
}

/// DEV-767: each part of the prompt starts at its heading, and together they are the whole prompt.
#[test]
fn build_prompt_splits_the_prompt_at_its_headings() {
    let mut task = churned_task();
    task.relationships.blocks = vec!["TEST-2".to_string()];
    let prompt = build_prompt(
        &task,
        "ship it",
        None,
        BRIEF,
        PromptParts {
            earlier_sessions: Some("- a session\n"),
            instructions: Some("Use the tools"),
            job_notes: Some("- Commit to the branch."),
            epic: Some("- ID: TEST-9\n"),
        },
    );
    let sections = prompt.sections();
    let headings: Vec<&str> = sections.iter().map(|section| section.heading.as_str()).collect();
    assert_eq!(
        headings,
        ["Agent instructions", "This job", "Ticket context", "Relationships", "Epic", "Comments", "Earlier agent sessions on this ticket", "User request"]
    );
    let chars: Vec<char> = prompt.text.chars().collect();
    let mut next = 0;
    for section in &sections {
        assert_eq!(section.start, next, "{} follows the part before it", section.heading);
        let text: String = chars[section.start..section.start + section.length].iter().collect();
        assert!(text.starts_with(&section.heading), "{text}");
        next = section.start + section.length;
    }
    assert_eq!(next, chars.len());
}

#[test]
fn resolve_agent_instructions_reads_file() {
    let dir = tempdir().unwrap();
    let file_path = dir.path().join("agent-instructions.txt");
    fs::write(&file_path, "Use the tools").unwrap();

    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    config.agent_mut().agent_instructions = Some(AgentInstructionsConfig::File { file: "agent-instructions.txt".to_string() });

    let profile = AgentProfileConfig::Runner("claude".to_string()).to_detail();
    let resolved = resolve_agent_instructions(dir.path(), &config, &profile).unwrap();
    assert_eq!(resolved.as_deref(), Some("Use the tools"));
}

#[test]
fn profile_instructions_follow_the_base_instructions() {
    let dir = tempdir().unwrap();
    let mut profile = AgentProfileConfig::Runner("claude".to_string()).to_detail();
    profile.instructions = Some(AgentInstructionsConfig::Inline("You are in the TESTING phase.".to_string()));

    let config = ResolvedConfig::from_global(GlobalConfig::default());
    let resolved = resolve_agent_instructions(dir.path(), &config, &profile).unwrap().unwrap();
    assert!(resolved.contains("## LoTaR CLI\n"), "built-in text kept");
    assert!(resolved.ends_with("You are in the TESTING phase."));

    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    config.agent_mut().agent_instructions = Some(AgentInstructionsConfig::Inline("Follow AGENTS.md.".to_string()));
    let resolved = resolve_agent_instructions(dir.path(), &config, &profile).unwrap().unwrap();
    assert!(resolved.starts_with("Follow AGENTS.md."));
    assert!(!resolved.contains("## LoTaR CLI\n"));
    assert!(resolved.ends_with("You are in the TESTING phase."));

    config.agent_mut().agent_instructions =
        crate::config::normalization::parse_global_from_yaml_str("agent:\n  instructions: \"\"\n").unwrap().agent().agent_instructions.clone();
    assert!(config.agent().agent_instructions.is_some(), "empty text is kept");
    let resolved = resolve_agent_instructions(dir.path(), &config, &profile).unwrap().unwrap();
    assert_eq!(resolved, "You are in the TESTING phase.");
}

/// DEV-1051: a taken entry whose job this process still starts, or that
/// another live process took, counts as running, not also as queued. One
/// no live job holds still counts as queued.
#[cfg(unix)]
#[test]
fn a_starting_job_does_not_count_as_queued() {
    let dir = tempdir().unwrap();
    let tasks_dir = dir.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    // SAFETY: test-local override, as in the tests around it.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1") };
    let entry =
        |ticket: &str| AgentQueueEntry::retry_of(&AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), ..Default::default() }, None, None);
    for ticket in ["STA-1", "STA-2", "STA-3", "STA-4"] {
        AgentQueueService::requeue_first(&tasks_dir, &entry(ticket)).unwrap();
    }
    let queued = || AgentQueueService::queue_stats(&tasks_dir, &AgentQueueService::list_pending(&tasks_dir).unwrap()).queued;
    assert_eq!(queued(), 4);

    let taken = AgentQueueService::take_all_for_tests(&tasks_dir);
    // STA-1's job starts in this process.
    let own = taken.iter().find(|entry| entry.ticket_id == "STA-1").unwrap().clone();
    let mut state = unit_job_state("dev1051-own");
    state.record.ticket_id = "STA-1".into();
    state.queue_entry = Some(own);
    JOB_REGISTRY.lock().unwrap().jobs.insert("dev1051-own".into(), state);
    // STA-2 another live process took: the test runner.
    AgentQueueService::set_taken_by_for_tests(&tasks_dir, "STA-2", std::os::unix::process::parent_id());
    // STA-3's worker is gone; STA-4's job here ended before its runner launched.
    AgentQueueService::set_taken_by_for_tests(&tasks_dir, "STA-3", 0);
    assert_eq!(AgentQueueService::list_pending(&tasks_dir).unwrap().len(), 4, "the list still shows every entry");
    assert_eq!(queued(), 2, "STA-3 and STA-4 wait to be queued again; STA-1 and STA-2 start");

    JOB_REGISTRY.lock().unwrap().jobs.remove("dev1051-own");
    assert_eq!(queued(), 3, "STA-1 no job holds any more");
    unsafe { std::env::remove_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER") };
}

/// DEV-964: a usage hold set after the queue let a job go (its T3 Code
/// lookups and worktree setup took minutes in STD-441) keeps the runner
/// from launching. Checked as the job starts, the entry goes back with
/// its prompt, tries and job ID and the job leaves no record; checked
/// right before the launch, the entry goes back as a new job. Until the
/// launch the entry stays taken in the queue: one that can't go back is
/// queued again from there, the same request. A job the queue didn't
/// start runs as asked.
#[cfg(unix)]
#[test]
fn a_hold_set_before_the_runner_launches_puts_the_entry_back() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let tasks_dir = dir.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    // SAFETY: test-local override, as in the tests around it.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1") };
    let request = AgentJobCreateRequest { ticket_id: "HLD-1".into(), prompt: "p".into(), runner: Some("codex".into()), ..Default::default() };
    let mut entry = AgentQueueEntry::retry_of(&request, None, None);
    entry.attempts = 1;
    // The worker takes the queued entry and starts its job.
    let job = |id: &str| {
        AgentQueueService::requeue_first(&tasks_dir, &entry).unwrap();
        let mut taken = AgentQueueService::take_all_for_tests(&tasks_dir);
        assert_eq!(taken.len(), 1);
        let mut queue_entry = taken.remove(0);
        queue_entry.job_id = Some(id.to_string());
        let mut state = unit_job_state(id);
        state.record.ticket_id = "HLD-1".into();
        state.record.status = AgentJobStatus::Queued;
        state.scope = JobScope { commits: true, provider: "codex".into(), ..JobScope::default() };
        state.queue_entry = Some(queue_entry);
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);
    };
    let profile = AgentProfileDetail { runner: "codex".into(), ..Default::default() };
    let config = ResolvedConfig::from_global(crate::config::types::GlobalConfig::default());
    let start = |id: &str| start_job(id, AgentRunnerKind::Codex, &profile, &tasks_dir, "HLD-1", &config, "2026-12-03T00:00:00Z", None);
    let pending = || {
        AgentQueueService::list_pending(&tasks_dir)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.ticket_id, entry.attempts, entry.prompt, entry.runner, entry.job_id))
            .collect::<Vec<_>>()
    };
    let back = |job_id: Option<&str>| vec![("HLD-1".to_string(), 1, "p".to_string(), Some("codex".to_string()), job_id.map(str::to_string))];
    let queued_after = |id: &str| JOB_REGISTRY.lock().unwrap().jobs.get(id).is_some_and(|state| state.queue_entry.is_some());

    // No hold: the entry stays taken until the runner launches, then leaves the queue.
    job("dev964-free");
    assert!(start("dev964-free"));
    assert_eq!(pending(), back(None), "still taken, listed as starting");
    assert!(launch_gate("dev964-free", &tasks_dir).is_none());
    assert!(pending().is_empty() && !queued_after("dev964-free"));

    // The hold comes after the job started, before its runner launches.
    job("dev964-late");
    assert!(start("dev964-late"), "no hold yet");
    AgentQueueService::hold_provider(&tasks_dir, "codex", "2099-12-01T17:00:00Z").unwrap();
    assert!(matches!(launch_gate("dev964-late", &tasks_dir), Some(RunEnd::Held { paused: true, .. })));
    assert_eq!(pending(), back(None), "the next try is a new job");
    AgentQueueService::remove(&tasks_dir, "HLD-1").unwrap();

    // The hold is there as the job starts.
    job("dev964-early");
    assert!(!start("dev964-early"));
    assert!(!JOB_REGISTRY.lock().unwrap().jobs.contains_key("dev964-early"), "the held job leaves no record");
    assert_eq!(pending(), back(Some("dev964-early")));
    AgentQueueService::remove(&tasks_dir, "HLD-1").unwrap();

    JOB_REGISTRY.lock().unwrap().jobs.insert("dev964-direct".into(), unit_job_state("dev964-direct"));
    assert!(launch_gate("dev964-direct", &tasks_dir).is_none(), "a job the queue didn't start runs as asked");

    // A queue that can't take the entry back still keeps the runner from
    // launching; the worker queues the taken entry again later.
    AgentQueueService::hold_provider(&tasks_dir, "codex", "2000-01-01T00:00:00Z").unwrap();
    job("dev964-unsaved");
    assert!(start("dev964-unsaved"));
    AgentQueueService::hold_provider(&tasks_dir, "codex", "2099-12-01T17:00:00Z").unwrap();
    let files: Vec<_> = fs::read_dir(dir.path().join("queue/agent-queue")).unwrap().map(|file| file.unwrap().path()).filter(|path| path.is_file()).collect();
    let mode = |mode| files.iter().for_each(|file| fs::set_permissions(file, fs::Permissions::from_mode(mode)).unwrap());
    mode(0o444);
    let held = launch_gate("dev964-unsaved", &tasks_dir);
    mode(0o644);
    let Some(RunEnd::Held { paused: false, note }) = held else { panic!("not launched, not paused") };
    assert!(note.contains("queue worker queues it again"), "{note}");
    assert!(!queued_after("dev964-unsaved"), "the job lets go of the entry");
    AgentQueueService::restore_taken_for_tests(&tasks_dir);
    assert_eq!(pending(), back(None), "the same request is queued again");

    for id in ["dev964-free", "dev964-late", "dev964-direct", "dev964-unsaved"] {
        JOB_REGISTRY.lock().unwrap().jobs.remove(id);
    }
    unsafe { std::env::remove_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER") };
}

/// Worktree cleanup holds the registry through slow git commands; an
/// update waiting for it must not hold the task and sprint locks
/// meanwhile, or CLI writes fail as busy (DEV-643).
#[test]
fn a_task_update_waits_for_the_registry_without_holding_the_storage_locks() {
    let dir = tempdir().unwrap();
    let tasks_dir = dir.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: LCK\n").unwrap();
    // SAFETY: test-local override, as in the tests around it.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
    let mut storage = Storage::new(&tasks_dir);
    let created = crate::services::task_service::TaskService::create(
        &mut storage,
        crate::api_types::TaskCreate { title: "Locks".to_string(), project: Some("LCK".to_string()), ..Default::default() },
    )
    .unwrap();

    let registry = JOB_REGISTRY.lock().unwrap();
    let update_dir = tasks_dir.clone();
    let update = std::thread::spawn(move || {
        let patch = crate::api_types::TaskUpdate { title: Some("Locks renamed".to_string()), ..Default::default() };
        crate::services::task_service::TaskService::update(&mut Storage::new(&update_dir), &created.id, patch)
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while std::time::Instant::now() < deadline {
        for (dir, name) in [(tasks_dir.join("LCK"), "task"), (tasks_dir.join("@sprints"), crate::storage::safety::sprint_lock_name())] {
            if dir.is_dir() {
                let lock = crate::storage::safety::acquire_storage_lock_within(&dir, name, std::time::Duration::ZERO);
                assert!(lock.is_ok(), "{name} lock held while the update waits for the registry: {lock:?}");
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(registry);
    assert_eq!(update.join().unwrap().unwrap().title, "Locks renamed");
}

/// A job whose pause wasn't saved fails, and its end applies what the
/// agent recorded; an assignee the owner set after the pause closed the
/// job's outcome applied directly and stays (DEV-756).
#[test]
fn an_owners_change_while_the_pause_fails_outlasts_the_failed_jobs_end() {
    let dir = tempdir().unwrap();
    let tasks_dir = dir.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: PSE\n").unwrap();
    // SAFETY: test-local override, as in the tests around it.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
    let mut storage = Storage::new(&tasks_dir);
    let task = crate::services::task_service::TaskService::create(
        &mut storage,
        crate::api_types::TaskCreate { title: "Pause".to_string(), project: Some("PSE".to_string()), ..Default::default() },
    )
    .unwrap();
    let recorded = crate::api_types::JobOutcome {
        holder: "job-1".to_string(),
        status: Some("HelpNeeded".to_string()),
        assignee: Some("claude".to_string()),
        ..Default::default()
    };
    crate::services::agent_active_jobs::record_outcome(&tasks_dir, &recorded).unwrap();

    let saved = save_retry(&tasks_dir, "job-1", &task.id, |carried| {
        assert_eq!(carried.map(|carried| carried.outcome), Some(recorded.clone()));
        let owners = crate::api_types::JobOutcome { holder: "job-1".to_string(), assignee: Some("mallox".to_string()), ..Default::default() };
        assert_eq!(crate::services::agent_active_jobs::record_outcome(&tasks_dir, &owners).unwrap(), None, "the pause closed the outcome");
        let patch = crate::api_types::TaskUpdate { assignee: Some("mallox".to_string()), ..Default::default() };
        crate::services::task_service::TaskService::update(&mut Storage::new(&tasks_dir), &task.id, patch).unwrap();
        Err::<(), _>("disk full")
    });

    assert_eq!(saved, None);
    let ended = crate::services::agent_active_jobs::end_and_take_outcome(&tasks_dir, "job-1", &task.id, Some);
    assert_eq!(ended, Some(crate::api_types::JobOutcome { assignee: None, ..recorded }), "the owner's assignee stays");
    crate::services::agent_active_jobs::settle_outcome(&tasks_dir, "job-1");
}

#[test]
fn instructions_expand_to_literal_ticket_values() {
    let dir = tempdir().unwrap();
    let tasks_dir = dir.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(
        tasks_dir.join("config.yml"),
        "default:\n  project: TPL\nmembers: [Sam Example]\nagent:\n  worktree:\n    enabled: true\nagents:\n  merge: claude\n",
    )
    .unwrap();
    let mut storage = Storage::new(&tasks_dir);
    let task = crate::services::task_service::TaskService::create(
        &mut storage,
        crate::api_types::TaskCreate {
            title: "Templates".to_string(),
            project: Some("TPL".to_string()),
            reporter: Some("Sam Example".to_string()),
            ..Default::default()
        },
    )
    .unwrap();
    let config = crate::config::resolution::config_for_project(&tasks_dir, Some("TPL")).unwrap();
    let template = instruction_template(&tasks_dir, &config, &task, "job-1", AgentRunnerKind::Claude, Some("merge"));

    let builtin = template.expand(DEFAULT_AGENT_INSTRUCTIONS);
    assert!(!builtin.contains("${{"), "{builtin}");
    assert!(builtin.contains("show TPL-1 --brief   # takes several IDs; comments in full: --comment 3,5-7, --last <N>;"), "{builtin}");
    assert!(builtin.contains("task edit TPL-1 --check <N|text> --append <text>   # tick a box, add text; no -D rewrite"), "{builtin}");
    let add = builtin.lines().find(|line| line.contains("\" add ")).expect("a lotar add line");
    for option in ["--type <TYPE>", "--priority <PRIORITY>", "--tag <TAG>", "--related <ID>", "-D -", "--format json"] {
        assert!(add.contains(option), "{option}: {add}");
    }
    assert!(builtin.contains("config show --project <PROJECT>   # another project's values, which can differ"), "{builtin}");
    assert!(builtin.contains("to its reporter (Sam Example)"), "{builtin}");

    let merge = template.expand("git -C \"${{workspace.root}}\" merge --ff-only ${{agent.worktree_branch}} (${{agent.profile}})");
    assert!(merge.ends_with("merge --ff-only agent/TPL-1 (merge)"), "{merge}");
    assert!(!merge.contains("\"\""), "workspace root is filled in: {merge}");
}

/// DEV-1802: agents looked the project's statuses, types and priorities up or guessed them wrong.
#[test]
fn instructions_name_the_values_of_the_tickets_project() {
    let dir = tempdir().unwrap();
    let tasks_dir = dir.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("OWN")).unwrap();
    fs::write(
        tasks_dir.join("config.yml"),
        "default:\n  project: INH\nissue:\n  states: [Open, On Hold, Closed]\n  waiting_states: [On Hold]\n  types: [Story, Defect]\n  priorities: [Minor, Major]\n",
    )
    .unwrap();
    fs::write(tasks_dir.join("OWN").join("config.yml"), "issue:\n  types: [Decision, Errand]\n  waiting_states: []\n").unwrap();
    let prompt = |project: &str, instructions: Option<&str>| {
        let task = crate::services::task_service::TaskService::create(
            &mut Storage::new(&tasks_dir),
            crate::api_types::TaskCreate { title: "Values".to_string(), project: Some(project.to_string()), ..Default::default() },
        )
        .unwrap();
        let mut config = crate::config::resolution::config_for_project(&tasks_dir, Some(project)).unwrap();
        config.agent_mut().agent_instructions = instructions.map(|text| AgentInstructionsConfig::Inline(text.to_string()));
        let profile = AgentProfileConfig::Runner("claude".to_string()).to_detail();
        let inputs = PromptInputs {
            tasks_dir: &tasks_dir,
            config: &config,
            profile: &profile,
            runner_kind: AgentRunnerKind::Claude,
            agent: None,
            job_id: "job-1",
            is_merge_job: false,
        };
        inputs.build(&task, "Go").unwrap().0.text
    };

    let own = prompt("OWN", None);
    assert!(own.contains("Values in OWN: statuses Open, On Hold, Closed; types Decision, Errand; priorities Minor, Major."), "{own}");
    let inherited = prompt("INH", None);
    assert!(inherited.contains("Values in INH: statuses Open, On Hold, Closed; types Story, Defect; priorities Minor, Major."), "{inherited}");
    let waiting = "else one of this project's waiting statuses";
    assert!(inherited.contains(&format!("{waiting}: \"On Hold\"; if that is empty, leave it.")), "{inherited}");
    assert!(own.contains(&format!("{waiting}: \"\"; if that is empty, leave it.")), "none configured, none guessed: {own}");

    let custom = prompt("OWN", Some("Types: ${{project.types}}. Statuses: ${{project.statuses}}. Priorities: ${{project.priorities}}."));
    assert!(custom.starts_with("Agent instructions:\nTypes: Decision, Errand. Statuses: Open, On Hold, Closed. Priorities: Minor, Major.\n\n"), "{custom}");
    let without = prompt("OWN", Some("Follow AGENTS.md."));
    assert!(without.starts_with("Agent instructions:\nFollow AGENTS.md.\n\nThis job:\n"), "{without}");
    assert!(!without.contains("Errand"), "nothing added to a text without the variables: {without}");
}

#[test]
fn worktree_path_names_the_branchs_worktree_after_dir_changed() {
    let dir = tempdir().unwrap();
    let main = dir.path().join("main");
    let tasks_dir = main.join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&main).status().unwrap().success(), "git {args:?}");
    git(&["init", "--quiet"]);
    git(&["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "--allow-empty", "-m", "init"]);
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: WT\nagent:\n  worktree:\n    enabled: true\n    dir: old\n").unwrap();
    let mut storage = Storage::new(&tasks_dir);
    let task = crate::services::task_service::TaskService::create(
        &mut storage,
        crate::api_types::TaskCreate { title: "Moved".to_string(), project: Some("WT".to_string()), ..Default::default() },
    )
    .unwrap();
    let config = crate::config::resolution::config_for_project(&tasks_dir, Some("WT")).unwrap();
    let path = |config: &ResolvedConfig| {
        let template = instruction_template(&tasks_dir, config, &task, "job-1", AgentRunnerKind::Claude, None);
        std::path::PathBuf::from(template.expand("${{agent.worktree_path}}"))
    };
    assert_eq!(path(&config), dir.path().join("old").join("WT-1"), "no worktree yet: where the job makes one");

    let context = prepare_worktree(&tasks_dir, &task.id, &config).unwrap();
    let mut moved = config.clone();
    moved.agent_mut().agent_worktree.dir = Some("new".to_string());
    let canonical = |path: std::path::PathBuf| path.canonicalize().unwrap();
    assert_eq!(canonical(path(&moved)), canonical(context.worktree_path.unwrap()), "the worktree the resumed job runs in");
    let resumed = prepare_worktree(&tasks_dir, &task.id, &moved).unwrap();
    assert_eq!(canonical(path(&moved)), canonical(resumed.working_dir));
}

#[test]
fn job_notes_describe_the_branch_and_who_moves_the_ticket() {
    let dir = tempdir().unwrap();
    let tasks_dir = dir.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: NOTE\nagents:\n  implement: claude\n").unwrap();
    // SAFETY: test-local override; creating the ticket queues an agent
    // job, which must not land in the user's cache (DEV-380).
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
    let mut storage = Storage::new(&tasks_dir);
    let task = crate::services::task_service::TaskService::create(
        &mut storage,
        crate::api_types::TaskCreate {
            title: "Notes".to_string(),
            project: Some("NOTE".to_string()),
            assignee: Some("@implement".to_string()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut config = crate::config::resolution::config_for_project(&tasks_dir, Some("NOTE")).unwrap();

    let notes = job_notes(&tasks_dir, &config, &task.id, false, false, false);
    assert!(notes.contains("main checkout"), "{notes}");
    assert!(notes.contains("No automation rule"), "{notes}");

    config.agent_mut().agent_worktree.enabled = true;
    fs::write(
        tasks_dir.join("automation.yml"),
        "automation:\n  rules:\n    - when:\n        assignee: \"@implement\"\n      on:\n        complete:\n          set:\n            status: Done\n",
    )
    .unwrap();
    let notes = job_notes(&tasks_dir, &config, &task.id, false, false, false);
    assert!(notes.contains("branch `agent/NOTE-1`"), "{notes}");
    assert!(notes.contains("Commit your work"), "{notes}");
    assert!(notes.contains("move this ticket to the next step"), "{notes}");
    assert!(!notes.contains("final summary"), "LoTaR logs the next step itself: {notes}");
    assert!(notes.contains("hand the ticket back"), "{notes}");

    let notes = job_notes(&tasks_dir, &config, &task.id, false, true, false);
    assert!(notes.contains("This job is read-only"), "{notes}");
    assert!(notes.contains("final answer"), "{notes}");
    assert!(!notes.contains("Commit your work"), "{notes}");
}

#[test]
fn resolve_agent_instructions_defaults_when_unset() {
    let dir = tempdir().unwrap();
    let config = ResolvedConfig::from_global(GlobalConfig::default());
    let profile = AgentProfileConfig::Runner("claude".to_string()).to_detail();
    let resolved = resolve_agent_instructions(dir.path(), &config, &profile).unwrap();
    let content = resolved.expect("default instructions");
    assert!(!content.trim().is_empty());
}

fn dev56_workspace() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("main").join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "default:\n  project: AJB\nissue:\n  states: [Todo, InProgress, Done]\n  priorities: [Low, Medium, High]\n  types: [Feature]\nagent:\n  worktree:\n    enabled: false\n    max_parallel_jobs: 0\n",
        )
        .unwrap();
    let mut storage = Storage::new(&tasks_dir);
    storage
        .add(&crate::storage::task::Task::new(tasks_dir.clone(), "Padded job target".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
        .unwrap();
    (tmp, tasks_dir)
}

fn dev56_job_request(ticket: &str) -> AgentJobCreateRequest {
    AgentJobCreateRequest {
        ticket_id: ticket.to_string(),
        prompt: "do the thing".to_string(),
        runner: Some("command".to_string()),
        agent: None,
        ..Default::default()
    }
}

mod dev1022_saved_last_message_tests;
mod dev1368_avoid_author_tests;
mod dev21_ticket_done_state_tests;
mod dev520_session_events_tests;
mod dev782_logged_question_tests;
mod dev853_job_reporter_tests;
mod jobs;
mod output;
mod turn_usage_tests;
