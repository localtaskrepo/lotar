//! Ends a job: cancelled jobs, leftover work, merges, job end rules.

use super::*;

pub(super) fn finalize_cancelled_job(job_id: &str) {
    let record = {
        let Ok(mut registry) = JOB_REGISTRY.lock() else {
            return;
        };
        let Some(state) = registry.jobs.get_mut(job_id) else {
            return;
        };
        if state.record.status != AgentJobStatus::Cancelled || state.cancellation_finalized {
            return;
        }
        state.cancellation_finalized = true;
        state.record.finished_at = Some(time::now_rfc3339());
        state.record.summary = state.record.last_message.clone();
        state.runtime = None;
        let record = state.record.clone();
        if registry.active_by_ticket.get(&record.ticket_id).is_some_and(|id| id == job_id) {
            registry.active_by_ticket.remove(&record.ticket_id);
        }
        record
    };
    // The thread is the cancelled job's: no later look takes it over as the
    // earlier job's (DEV-899).
    let agent_session =
        record.session_id.as_deref().and_then(|name| crate::services::agent_runner::registry().load(name).ok()).and_then(|session| session.agent_session);
    let _ = AgentLogService::write_status_with_usage(
        &record.workspace_root,
        record.agent_logs_dir.as_deref(),
        job_id,
        crate::services::agent_log_service::JobStatusLine { agent_session: agent_session.clone(), ..record.log_status() },
    );
    // harnessmux can't interrupt a T3 Code thread, so its run went on after the cancel (DEV-899).
    if record.runner == AgentRunnerKind::T3.as_str()
        && let Some(thread) = agent_session.as_deref()
    {
        stop_cancelled_thread(job_id, &record.tasks_dir, &record.ticket_id, record.agent_profile.as_deref(), thread);
    }
    apply_job_end_rules(job_id, &record.ticket_id, &record.tasks_dir, AutomationEvent::JobCancelled, job_context_for(job_id));
    let prefix = crate::storage::TaskId::parse(&record.ticket_id).ok().map(|parsed| parsed.project);
    if let Ok(config) = crate::config::resolution::config_for_project(&record.tasks_dir, prefix.as_deref()) {
        maybe_cleanup_worktree(job_id, &record.ticket_id, &record.tasks_dir, &config, JobOutcome::Cancelled);
        remove_build_output(job_id, &record.ticket_id, &record.tasks_dir, &config);
        run_waiting_command_for_job(job_id, &record.ticket_id, &record.tasks_dir, &config);
        cleanup_done_worktrees(&record.tasks_dir, &config);
    }
}

/// Stop the T3 Code run of a cancelled job's thread `thread` on the T3 Code
/// server its profile `agent` ran it on (DEV-1021), and log the outcome in the job.
pub(super) fn stop_cancelled_thread(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>, thread: &str) {
    let Some(cli) = job_t3_cli(tasks_dir, ticket_id, agent) else {
        return;
    };
    let note = match crate::services::t3_thread_api::stop_thread(&cli, thread, "lotar cancelled the thread's job") {
        Ok(()) => format!("Stopped the T3 Code thread {thread}: its job was cancelled."),
        Err(err) => format!("Could not stop the T3 Code thread {thread} of the cancelled job ({err}): stop it in T3 Code."),
    };
    update_job(job_id, |state| {
        record_and_emit(state, "agent_job_progress", Some(note.clone()));
    });
}

/// Commit whatever a successful worktree job left uncommitted on its
/// branch. `Ok(Some(note))` when LoTaR made a commit, `Ok(None)` when there
/// was nothing to commit or the job has no worktree.
pub(super) fn commit_leftover_work(job_id: &str) -> Result<Option<String>, String> {
    let Some((worktree, ticket_id, profile)) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let record = &registry.jobs.get(job_id)?.record;
        Some((record.worktree_path.clone()?, record.ticket_id.clone(), record.agent_profile.clone()))
    }) else {
        return Ok(None);
    };
    let worktree = std::path::PathBuf::from(worktree);
    if !worktree.is_dir() {
        return Ok(None);
    }
    let git = |args: &[&str]| git_command(&worktree).args(args).output().map_err(|err| format!("git {}: {err}", args.join(" ")));
    let status = git(&["status", "--porcelain"])?;
    if !status.status.success() || status.stdout.is_empty() {
        return Ok(None);
    }
    let failed = |output: std::process::Output| {
        format!("The agent left uncommitted changes and LoTaR could not commit them: {}", String::from_utf8_lossy(&output.stderr).trim())
    };
    // A mass deletion the agent didn't commit is a worktree that lost its
    // files, not work: committing it would wipe main at the merge (DEV-1037).
    let deleted = deleted_files(&worktree).map_err(|err| err.to_string())?;
    if deleted.len() > MASS_DELETION {
        return Err(format!(
            "The agent left {} tracked files deleted and uncommitted in {}; LoTaR doesn't commit a deletion that large. Commit it yourself if it is the agent's work, else restore the files (git restore --source=HEAD --staged --worktree .).",
            deleted.len(),
            worktree.display()
        ));
    }
    let added = git(&["add", "--all"])?;
    if !added.status.success() {
        return Err(failed(added));
    }
    let message = match profile.as_deref() {
        Some(profile) => format!("{ticket_id}: changes from the {profile} agent"),
        None => format!("{ticket_id}: changes from the agent"),
    };
    let committed = git(&["commit", "--quiet", "-m", &message])?;
    if !committed.status.success() {
        return Err(failed(committed));
    }
    Ok(Some(format!("Committed changes the agent left uncommitted: {message}")))
}

/// For a merge job on a worktree branch: make sure the branch is in the
/// main checkout's current branch, fast-forwarding it when the agent could
/// not (a sandbox may keep git metadata read-only). `Ok(Some(note))` when
/// LoTaR fast-forwarded or the agent landed the branch reworked; `Err`
/// explains why the branch is still unmerged. A branch whose work is on
/// main already (`branch_landed`) is merged. So is one the agent landed in
/// a form that conflicts with it: commits on main since the job started,
/// named after the ticket, that change every file the branch changes. A
/// merged branch's commit is recorded as landed, so cleanup at Done can
/// remove it (DEV-411). Jobs that are not merge jobs, and states git can't
/// judge, pass. A job whose agent handed the ticket back (it reassigned the
/// ticket) is not fast-forwarded: it passes with the branch unmerged. A
/// branch that had nothing beyond main when the job started fails while
/// another of the ticket's branches (`prefix` names them) holds work main
/// lacks (DEV-602): the merge missed the fix. A merge fails, and leaves the
/// branch unmerged, while another repository the ticket names still holds
/// its work (`merge::work_elsewhere`, DEV-677, DEV-679). So does one
/// whose branch brought nothing while no commit named after the ticket is
/// on main anywhere (`merge::built_anywhere`, DEV-680): nothing was built.
pub(super) fn ensure_branch_merged(
    job_id: &str,
    ticket_id: &str,
    tasks_dir: &std::path::Path,
    prefix: &str,
    required_checks: &[String],
    lotar_merge: Option<(&ResolvedConfig, &crate::config::types::AgentMergeConfig)>,
) -> Result<Option<String>, String> {
    let Some((branch, start, assignee_at_start, started_at)) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        registry.jobs.get(job_id).filter(|state| state.record.is_merge_job).and_then(|state| {
            state.record.worktree_branch.clone().map(|branch| (branch, state.main_head_at_start.clone(), state.assignee_at_start.clone(), checks_since(state)))
        })
    }) else {
        return Ok(None);
    };
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return Ok(None);
    };
    // An agent that handed the ticket back (for example because a check failed
    // on the work) left the branch unmerged on purpose (DEV-516). A handback
    // reassigns the ticket; finishing never does, with or without end rules,
    // though it may set a status. A T3 Code thread's change waits as the
    // job's outcome; an agent with the job's environment changes it directly.
    // A job taken over from an older lotar may have no starting assignee;
    // its recorded outcome still counts.
    let handed_back = || {
        let recorded = crate::services::agent_active_jobs::peek_outcome(tasks_dir, job_id).and_then(|outcome| outcome.assignee);
        let changed = || {
            let at_start = assignee_at_start.clone()?;
            ticket_state(tasks_dir, ticket_id).map(|(_, assignee)| assignee).filter(|now| *now != at_start).map(Option::unwrap_or_default)
        };
        recorded.or_else(changed).map(|assignee| {
            let to = if assignee.is_empty() { "unassigned".to_string() } else { format!("to {assignee}") };
            format!("The agent handed {ticket_id} back ({to}): LoTaR leaves {branch} unmerged")
        })
    };
    // A branch git can't judge passes, like a merged one.
    let Ok(landed) = merged_landed(&repo_root, tasks_dir, &branch) else {
        return Ok(None);
    };
    // The ticket's work is (also) in another repository (DEV-677, DEV-679):
    // lotar's branch says nothing about it, and stays unmerged until that
    // repository's main holds the work.
    if let Some(elsewhere) = merge::work_elsewhere(tasks_dir, ticket_id, &repo_root, &branch, &[]) {
        return match handed_back() {
            Some(handed_back) => Ok(Some(handed_back)),
            None => Err(format!("Merge job finished, but {ticket_id}'s work is in another repository: {elsewhere}")),
        };
    }
    if landed {
        let brought_nothing = start.as_deref().is_some_and(|start| {
            git_stdout(&repo_root, &["cherry", start, &format!("refs/heads/{branch}")]).is_ok_and(|out| !out.lines().any(|line| line.starts_with('+')))
        });
        if brought_nothing && let Some(holder) = unlanded_ticket_branch(tasks_dir, ticket_id, prefix, Some(&branch)) {
            return Err(format!(
                "Merge job finished, but {branch} has nothing beyond the main checkout's branch, while {holder} holds {ticket_id}'s work that isn't in it: the merge missed the fix"
            ));
        }
        // The branch brought nothing and no commit names the ticket on any
        // main it names: the fix job wrote nothing, so the ticket goes back
        // instead of Done (DEV-680).
        if brought_nothing && !merge::built_anywhere(tasks_dir, ticket_id, &repo_root) {
            return match handed_back() {
                Some(handed_back) => Ok(Some(handed_back)),
                None => Err(format!(
                    "Merge job finished, but no commit named after {ticket_id} is on the main checkout's branch, here or in a repository the ticket names: nothing was built, so {ticket_id} isn't done"
                )),
            };
        }
        record_landing(&repo_root, &branch);
        return Ok(None);
    }
    if let Some(handed_back) = handed_back() {
        return Ok(Some(handed_back));
    }
    // The agent landed the work on main itself, reworked to resolve a
    // conflict (DEV-411): merged, whatever its reports say.
    let landed_reworked = || {
        let reworked = start.as_deref().map(|start| reworked_landing(&repo_root, start, &branch, ticket_id)).unwrap_or_default();
        if reworked.is_empty() {
            return None;
        }
        let head = record_landing(&repo_root, &branch)?;
        let short = |commit: &str| commit.get(..12).unwrap_or(commit).to_string();
        Some(format!(
            "{branch} conflicts with the main checkout, but this job landed its work reworked as {}; recorded {branch} at {} as landed in {}",
            reworked.iter().map(|commit| short(commit)).collect::<Vec<_>>().join(", "),
            rev_parse(&repo_root, &format!("refs/heads/{branch}")).map_or_else(String::new, |tip| short(&tip)),
            short(&head)
        ))
    };
    // A check that failed in this job and never passed after, or one of
    // `agent.merge.checks` no report names passed, holds back lotar's
    // fast-forward: the agent's turn may have ended while it ran the check
    // (DEV-793).
    let head = rev_parse(&repo_root, &format!("refs/heads/{branch}"));
    let unpassed = started_at.as_deref().map(|since| merge::unpassed_checks(tasks_dir, ticket_id, since, required_checks, head.as_deref())).unwrap_or_default();
    if !unpassed.is_empty() {
        if let Some(note) = landed_reworked() {
            return Ok(Some(note));
        }
        let checks = unpassed.iter().map(|check| format!("`{check}`")).collect::<Vec<_>>().join(", ");
        return Err(format!(
            "Merge job finished, but no report since the job started names {checks} passed after its latest run (the agent's turn may have ended while a check still ran): LoTaR leaves {branch} unmerged"
        ));
    }
    let main_before = rev_parse(&repo_root, "HEAD");
    let trusted_before = crate::config::trust::TrustService::state(tasks_dir) == crate::config::trust::TrustState::Trusted;
    let output = git_command(&repo_root).args(["merge", "--ff-only", "--quiet", &branch]).output().map_err(|err| format!("git merge: {err}"))?;
    if output.status.success() {
        record_landing(&repo_root, &branch);
        // lotar's merge runs here: its steps after landing run too (DEV-1199).
        if let (Some((config, settings)), Some(main_before)) = (lotar_merge, main_before) {
            return merge::after_fast_forward(job_id, tasks_dir, ticket_id, config, settings, &main_before, trusted_before).map(Some);
        }
        return Ok(Some(format!("Fast-forwarded the main checkout to {branch}")));
    }
    if let Some(note) = landed_reworked() {
        return Ok(Some(note));
    }
    Err(format!(
        "Merge job finished, but {branch} is not merged into the main checkout's current branch and can't be fast-forwarded: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

/// Since when a merge job counts check reports: its start, or for a commit
/// retry the paused job's first run (DEV-793).
pub(super) fn checks_since(state: &AgentJobState) -> Option<String> {
    state.checks_since.clone().or_else(|| state.record.started_at.clone())
}

/// Whether a merge job's `branch` is in the checkout's current branch:
/// `branch_landed`, or landed apart from the tasks directory. The merge
/// amends ticket changes into the landed commit (QIS-180), so its copy on
/// main may differ from the branch, and conflict with it, there alone.
pub(super) fn merged_landed(repo_root: &std::path::Path, tasks_dir: &std::path::Path, branch: &str) -> LoTaRResult<bool> {
    if branch_landed(repo_root, branch)? {
        return Ok(true);
    }
    let tasks_dir = std::path::absolute(tasks_dir).map_err(LoTaRError::IoError)?;
    match tasks_dir.strip_prefix(repo_root) {
        Ok(tasks) => branch_landed_outside(repo_root, branch, tasks),
        Err(_) => Ok(false),
    }
}

/// For a merge job whose runner failed: the note that explains why it
/// completes anyway, when its branch is on main already (`merged_landed`)
/// and its worktree holds nothing uncommitted. `None` for other jobs, for
/// a ticket whose work is in another repository, and for states git can't
/// judge. The job then still passes `ensure_branch_merged`, which fails it
/// when nothing was built for the ticket (DEV-680, DEV-685).
pub(super) fn merged_despite_failure(job_id: &str, tasks_dir: &std::path::Path, exit_code: Option<i32>, runner_failed: bool) -> Option<String> {
    let (runner, ticket_id, branch, worktree) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        registry.jobs.get(job_id).filter(|state| state.record.is_merge_job).and_then(|state| {
            state
                .record
                .worktree_branch
                .clone()
                .map(|branch| (state.record.runner.clone(), state.record.ticket_id.clone(), branch, state.record.worktree_path.clone()))
        })
    })?;
    let repo_root = resolve_repo_root(tasks_dir)?;
    if let Some(worktree) = worktree.map(std::path::PathBuf::from).filter(|path| path.exists()) {
        let status = git_command(&worktree).args(["status", "--porcelain"]).output().ok()?;
        if !status.status.success() || !status.stdout.is_empty() {
            return None;
        }
    }
    if !merged_landed(&repo_root, tasks_dir, &branch).ok()? {
        return None;
    }
    // The ticket's work is in another repository (DEV-677): lotar's branch
    // on main says nothing about it.
    if merge::work_elsewhere(tasks_dir, &ticket_id, &repo_root, &branch, &[]).is_some() {
        return None;
    }
    let failure = if runner_failed { "reported a failure".to_string() } else { exit_description(exit_code) };
    Some(format!("The {runner} runner {failure}, but {branch} is in the main checkout's current branch already: the merge job completed"))
}

/// The commit a job's worktree `branch` ended on, when the ticket's branch
/// points at it too (for [`holds_logged_work`]).
pub(super) fn ended_on_ticket_branch(tasks_dir: &std::path::Path, ticket_id: &str, config: &ResolvedConfig, branch: Option<&str>) -> Option<String> {
    let repo_root = resolve_repo_root(tasks_dir)?;
    let tip = rev_parse(&repo_root, &format!("refs/heads/{}", branch?))?;
    let ticket_branch = build_worktree_branch(&config.agent_worktree.branch_prefix, &sanitize_worktree_token(ticket_id));
    (rev_parse(&repo_root, &format!("refs/heads/{ticket_branch}")).as_deref() == Some(tip.as_str())).then_some(tip)
}

pub(super) fn finalize_job(
    job_id: &str,
    ticket_id: &str,
    exit_code: Option<i32>,
    context_messages: &[crate::services::agent_context_service::AgentContextMessage],
    tasks_dir: &std::path::Path,
    config: &ResolvedConfig,
) {
    let now = time::now_rfc3339();
    // A runner that reported a failure fails the job even when it exits 0.
    let runner_failed = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.runner_failed)).unwrap_or(false);
    let mut success = exit_code.unwrap_or(1) == 0 && !runner_failed;
    // A merge job whose runner failed after its branch reached main did its
    // work (DEV-465): it completes, so automation doesn't retry a merged fix.
    if !success && let Some(message) = merged_despite_failure(job_id, tasks_dir, exit_code, runner_failed) {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(message.clone()));
        });
        success = true;
    }
    // Work an agent leaves uncommitted in its worktree (Codex's sandbox keeps
    // git metadata read-only, signing may be unreachable) is committed here,
    // so the next phase and the merge see it. Failing to commit fails the job.
    let mut commit_failure = None;
    if success {
        match commit_leftover_work(job_id) {
            Ok(Some(message)) => update_job(job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(message.clone()));
            }),
            Ok(None) => {}
            Err(message) => commit_failure = Some(message),
        }
    }
    // A retry of that commit only can't fail later than the commit (DEV-604).
    let commit_failed = commit_failure.is_some();
    if commit_failed {
        success = false;
    }
    // A merge job must end with its branch in the main checkout; LoTaR
    // fast-forwards when the agent couldn't, and fails the job otherwise so
    // automation doesn't treat the ticket as merged.
    let failure_note = if success {
        // lotar's own merge ran when the repository has `agent.merge` and
        // is trusted; its hand-off names these checks.
        let lotar_merge = config.agent_merge.as_ref().filter(|_| crate::config::trust::TrustService::allows_commands(tasks_dir));
        let required_checks = lotar_merge.map(|settings| settings.checks.as_slice()).unwrap_or_default();
        match ensure_branch_merged(
            job_id,
            ticket_id,
            tasks_dir,
            &config.agent_worktree.branch_prefix,
            required_checks,
            lotar_merge.map(|settings| (config, settings)),
        ) {
            Ok(Some(message)) => {
                update_job(job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(message.clone()));
                });
                None
            }
            Ok(None) => None,
            Err(message) => Some(message),
        }
    } else {
        commit_failure
    };
    if failure_note.is_some() {
        success = false;
    }
    // Every failure says why (DEV-401); the agent's own last words stay
    // the summary unless LoTaR's note explains the failure.
    let failure_reason = failure_note.clone().or_else(|| {
        let runner = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.record.runner.clone())).unwrap_or_default();
        (!success).then(|| {
            if runner_failed { format!("The {runner} runner reported a failure.") } else { format!("The {runner} runner {}.", exit_description(exit_code)) }
        })
    });
    // A provider's usage limit pauses the job until the reset; it wins over
    // any other failure in the same output (DEV-584).
    // A job that handed its ticket back runs again only when someone starts it.
    let handed_back = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.handed_back)).unwrap_or(false);
    let limit_pause = if success || handed_back { None } else { usage_limit_pause(job_id, tasks_dir, config) };
    let resumes_at = limit_pause.as_ref().map(|(_, at)| at.clone());
    // The paused job's session closes, so its retry or usage fallback can open it from another process (DEV-1451). A
    // t3 one stays: its retry continues the paused thread (DEV-832).
    if limit_pause.is_some()
        && let Some((runner, Some(name))) =
            JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| (state.record.runner.clone(), state.record.session_id.clone())))
        && runner != AgentRunnerKind::T3.as_str()
        && let Some(note) = crate::services::agent_runner::end_owned_session(&name)
    {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
    // A failure every job like this one would hit pauses the queue instead
    // of failing (DEV-604); a job that completes ends a pause it would have hit.
    // A login the runner reports failing pauses that provider's jobs
    // (DEV-835); a full disk or signing failure the others.
    // The pause this job opened, for `job: { pause: ... }` rules: the
    // owner's one notice of it (DEV-835).
    let mut opened_pause = None;
    let paused: Option<(Option<PauseReason>, String)> = match limit_pause {
        Some((note, _)) => Some((None, note)),
        None if success || handed_back => None,
        None => {
            auth_failure(job_id).map(|line| (PauseReason::Auth, line)).or_else(|| pause_cause(job_id, failure_reason.as_deref())).and_then(|(reason, line)| {
                let (note, opened) = pause_queue(job_id, tasks_dir, reason, &line, commit_failed && reason != PauseReason::Auth)?;
                opened_pause = opened.then_some(reason);
                Some((Some(reason), note))
            })
        }
    };
    let scope = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.scope.clone()));
    let scope = scope.unwrap_or(JobScope { commits: true, provider: String::new(), function: None });
    if success {
        for pause in AgentQueueService::end_pause(tasks_dir, &scope) {
            let note = format!("This job completed, so the queue's pause ({}, since {}) ended: the jobs it held start.", pause.describe(), pause.since);
            update_job(job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
        }
    }
    let pause_note = paused.as_ref().map(|(_, note)| note.clone());
    // Before the job ends: whoever waits for its end reads the ticket then.
    let worktree_branch = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).and_then(|state| state.record.worktree_branch.clone()));
    let ticket_commit = ended_on_ticket_branch(tasks_dir, ticket_id, config, worktree_branch.as_deref());
    let session_name = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).and_then(|state| state.record.session_id.clone()));
    let agent_session = session_name.and_then(|name| crate::services::agent_runner::registry().load(&name).ok()).and_then(|record| record.agent_session);
    let mut finalized = false;
    update_job(job_id, |state| {
        if state.record.status == AgentJobStatus::Cancelled {
            return;
        }
        state.record.price_usage(config);
        state.record.exit_code = exit_code;
        state.record.finished_at = Some(now.clone());
        state.record.status = match (success, paused.is_some()) {
            (true, _) => AgentJobStatus::Completed,
            (false, true) => AgentJobStatus::Paused,
            (false, false) => AgentJobStatus::Failed,
        };
        if let Some(message) = pause_note.as_ref().or(failure_note.as_ref()).or(failure_reason.as_ref().filter(|_| state.record.last_message.is_none())) {
            state.record.last_message = Some(message.clone());
        }
        state.record.summary = state.record.last_message.clone();
        finalized = true;
        let event_kind = if success {
            "agent_job_completed"
        } else if paused.is_some() {
            "agent_job_paused"
        } else {
            "agent_job_failed"
        };
        record_and_emit(state, event_kind, pause_note.clone().or_else(|| failure_reason.clone()));
    });
    if !finalized {
        let _ = AgentContextService::append_messages(tasks_dir, config, ticket_id, context_messages.to_vec(), None);
        return;
    }

    if let Some(record) = job_record(job_id) {
        let status = crate::services::agent_log_service::JobStatusLine { ticket_commit, agent_session, resumes_at, ..record.log_status() };
        let _ = AgentLogService::write_status_with_usage(&record.workspace_root, record.agent_logs_dir.as_deref(), job_id, status);
        record_fix_author(job_id, ticket_id, tasks_dir, &record, &scope.provider);
    }

    let job_context = job_context_for(job_id).map(|context| AutomationJobContext { pause: opened_pause.map(|reason| reason.as_str().to_string()), ..context });
    let mut registry = JOB_REGISTRY.lock().ok();
    if let Some(ref mut registry) = registry {
        if registry.active_by_ticket.get(ticket_id).is_some_and(|id| id == job_id) {
            registry.active_by_ticket.remove(ticket_id);
        }
        if let Some(state) = registry.jobs.get_mut(job_id) {
            state.runtime = None;
        }
    }
    drop(registry);

    // Each step is named in the job's log when it runs long (DEV-969).
    let mut end = end_work::EndWork::start(job_id);
    // The context goes first: the end rules may start the next phase's agent, whose prompt carries it.
    end.step("the context update", || AgentContextService::append_messages(tasks_dir, config, ticket_id, context_messages.to_vec(), None).ok());

    // A paused job runs only its `job_paused` rules: its retry ends it
    // (DEV-604, DEV-584).
    if !should_stop_job(job_id) && paused.is_some() {
        end.step("the end rules", || apply_job_end_rules(job_id, ticket_id, tasks_dir, AutomationEvent::JobPaused, job_context));
    } else if !should_stop_job(job_id) {
        let event = if success { AutomationEvent::JobCompleted } else { AutomationEvent::JobFailed };
        // A review that wrote its verdict but forgot the tag (DEV-1356); a
        // failed one only blocks, it never passes.
        end.step("the review's verdict", || tag_verdict_from_comment(job_id, ticket_id, tasks_dir, job_context.as_ref(), success));
        end.step("the end rules", || apply_job_end_rules(job_id, ticket_id, tasks_dir, event, job_context));
        if success {
            end.step("settling its T3 Code thread", || settle_t3_thread(job_id, ticket_id, tasks_dir, config));
        }
        // The threads earlier jobs kept active, now that this one may have
        // settled its own or moved its ticket to done (DEV-747).
        end.step("settling kept T3 Code threads", || kept::settle_now(tasks_dir));
    }

    // A paused job's worktree stays as it is for its retry; a full disk
    // still loses the build output, which frees space.
    if paused.is_none() {
        let outcome = if success { JobOutcome::Success } else { JobOutcome::Failure };
        end.step("its worktree cleanup", || maybe_cleanup_worktree(job_id, ticket_id, tasks_dir, config, outcome));
    }
    // A paused job's ticket waits for the reset, not for a person.
    let waits_for_reset = paused.is_some();
    if paused.is_none_or(|(reason, _)| reason == Some(PauseReason::Disk)) {
        end.step("removing build output", || remove_build_output(job_id, ticket_id, tasks_dir, config));
    }
    if !waits_for_reset {
        end.step("the waiting command", || run_waiting_command_for_job(job_id, ticket_id, tasks_dir, config));
    }
    end.step("the cleanup of done tickets' worktrees", || cleanup_done_worktrees(tasks_dir, config));
    // The slot this job held is free: the budget planner may start the next ticket (DEV-1457).
    end.step("the budget planner", || crate::services::budget_planner::on_job_end(tasks_dir, job_id));
    end.finish();
}

/// Record the paused job's status and assignee change for its retry, which
/// applies it when it ends like its own (DEV-604). A field the ticket
/// changed in during the pause (the owner set it meanwhile) is left out.
pub(super) fn carry_outcome(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, carried: CarriedOutcome) {
    let Some((status, assignee)) = ticket_state(tasks_dir, ticket_id) else {
        return;
    };
    let mut outcome = crate::api_types::JobOutcome { job_id: job_id.to_string(), ..carried.outcome };
    let mut dropped = Vec::new();
    if outcome.status.is_some() && status != carried.status_at_pause {
        outcome.status = None;
        dropped.push("status");
    }
    if outcome.assignee.is_some() && assignee != carried.assignee_at_pause {
        outcome.assignee = None;
        dropped.push("assignee");
    }
    outcome.cleared.clear();
    let mut notes = Vec::new();
    if !dropped.is_empty() {
        notes.push(format!("The paused job's {} change is dropped: the ticket's changed since the pause.", dropped.join(" and ")));
    }
    if !outcome.is_empty() {
        let fields: Vec<String> = [
            outcome.status.as_ref().map(|status| format!("status {status}")),
            outcome.assignee.as_ref().map(|assignee| if assignee.is_empty() { "no assignee".to_string() } else { format!("assignee {assignee}") }),
        ]
        .into_iter()
        .flatten()
        .collect();
        notes.push(match crate::services::agent_active_jobs::record_outcome(tasks_dir, &outcome) {
            Ok(Some(_)) => format!("Takes over the paused job's change ({}): it applies when this job ends.", fields.join(", ")),
            Ok(None) => format!("The paused job's change ({}) couldn't be taken over: this job ended already.", fields.join(", ")),
            Err(err) => format!("The paused job's change ({}) couldn't be taken over: {err}", fields.join(", ")),
        });
    }
    for note in notes {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
}

/// A completed t3 job settles its thread in T3 Code once the end rules moved
/// the ticket on (owner 2026-11-17), so the sidebar keeps only the threads
/// that still need someone. A ticket that waits for a person keeps its thread
/// active, and a settle that can't happen is a job note only (DEV-710).
pub(super) fn settle_t3_thread(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig) {
    let job = JOB_REGISTRY.lock().ok().and_then(|registry| {
        registry.jobs.get(job_id).map(|state| (state.record.runner.clone(), state.record.agent_profile.clone(), state.record.session_id.clone()))
    });
    // Only a t3 job has a thread, and a job the registry no longer holds has no log to note in.
    let Some((_, agent, session)) = job.filter(|(runner, ..)| runner == AgentRunnerKind::T3.as_str()) else { return };
    let note = |message: String| {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(message.clone()));
        });
    };
    let Some(session) = session else {
        note("The T3 Code thread was not settled: the job has no harnessmux session.".to_string());
        return;
    };
    if let Some(waits) = ticket_waits_for_a_person(tasks_dir, ticket_id) {
        note(format!("The T3 Code thread stays active: {ticket_id} {waits}."));
        return;
    }
    let record = match crate::services::agent_runner::registry().load(&session) {
        Ok(record) => record,
        Err(err) => {
            note(format!("The T3 Code thread was not settled: session {session} can't be read: {err}"));
            return;
        }
    };
    note(match settle_session(&record, agent.as_deref(), config, crate::services::t3_thread_api::t3_limit(SETTLE_TIMEOUT)) {
        Ok(link) => format!("Settled the T3 Code thread {link}"),
        Err(err) => format!("The T3 Code thread was not settled: {err}"),
    });
}

/// Settle the T3 Code thread of the harnessmux session `record`, run by the
/// agent profile `agent`: its link, or why T3 Code refused or did not answer
/// within `limit`.
pub(super) fn settle_session(record: &harnessmux::SessionRecord, agent: Option<&str>, config: &ResolvedConfig, limit: Duration) -> Result<String, String> {
    let table = match agent.and_then(|name| config.agent_profiles.get(name)) {
        Some(profile) => crate::services::agent_runner::job_agent_table(&record.agent, profile),
        None => crate::services::agent_runner::agent_table(),
    };
    let table = table.map_err(|err| err.to_string())?;
    let spec = table.get(&record.agent).map_err(|err| err.to_string())?;
    // harnessmux's `t3 thread show` and MCP calls have no time limit, and a job's end work waits on them: a candidate
    // for the wait DEV-969 found, though the unsymbolized sample doesn't prove it (DEV-984).
    let settled = crate::services::agent_runner::block_on_within(limit, harnessmux::backend::t3::settle(spec, record));
    settled
        .ok_or_else(|| format!("T3 Code did not answer within {}", crate::services::automation_service::format_duration(limit)))?
        .map_err(|err| err.to_string())
}

/// How long settling one T3 Code thread may take.
pub(in crate::services) const SETTLE_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// Why the ticket waits for a person, if it does: it is HelpNeeded, or open
/// and assigned to someone other than an agent profile. A done ticket that
/// keeps its owner as assignee waits for nobody.
pub(super) fn ticket_waits_for_a_person(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<String> {
    let (status, assignee) = ticket_state(tasks_dir, ticket_id)?;
    if status.eq_ignore_ascii_case("HelpNeeded") {
        return Some("is HelpNeeded".to_string());
    }
    let person = assignee.filter(|assignee| !assignee.trim().is_empty() && !assignee.starts_with('@'))?;
    (ticket_done_state(tasks_dir, ticket_id) != Some(true)).then(|| format!("is {status}, assigned to {person}"))
}

/// How a runner process ended, for a failure's reason.
pub(super) fn exit_description(exit_code: Option<i32>) -> String {
    match exit_code {
        Some(code) => format!("exited with code {code}"),
        None => "was ended by a signal".to_string(),
    }
}

pub(super) fn update_job_failure(job_id: &str, ticket_id: &str, message: String, tasks_dir: &std::path::Path) {
    let active = JOB_REGISTRY
        .lock()
        .ok()
        .is_some_and(|registry| registry.jobs.get(job_id).is_some_and(|state| matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running)));
    // A worktree that can't be made on a full disk pauses the queue (DEV-604).
    let pause = active
        .then(|| pause_cause_in([message.as_str()]))
        .flatten()
        .and_then(|(reason, line)| pause_queue(job_id, tasks_dir, reason, &line, false).map(|(note, opened)| (note, opened.then_some(reason))));
    let paused = pause.is_some();
    let (message, opened) = pause.unwrap_or((message, None));
    end_unfinished_job(job_id, ticket_id, &message, paused, opened, tasks_dir);
}

/// Queue a taken-over job whose session can't be resumed to run again
/// first, in a new session (DEV-734), with the status and assignee change it
/// recorded. The job's note; `None` when it can't (no request: a record of
/// an older build).
pub(super) fn run_again_in_new_session(job_id: &str, tasks_dir: &std::path::Path) -> Option<String> {
    let (mut request, ticket_id) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let state = registry.jobs.get(job_id)?;
        Some((state.request.clone()?, state.record.ticket_id.clone()))
    })?;
    request.ticket_id = ticket_id;
    // `continue` would try the same session again.
    request.session = Some(crate::config::types::AgentSession::Fresh);
    save_retry(tasks_dir, job_id, &request.ticket_id, |carried| {
        AgentQueueService::requeue_first(tasks_dir, &AgentQueueEntry::retry_of(&request, None, carried))
    })?;
    Some("Paused, not failed: the job runs again in a new session, first in the queue.".to_string())
}

/// End a job that didn't finish: failed, or paused when it runs again.
/// A paused job runs its `job_paused` rules, a failed one its `job_failed` rules;
/// `opened` is the queue pause it opened.
pub(super) fn end_unfinished_job(job_id: &str, ticket_id: &str, message: &str, paused: bool, opened: Option<PauseReason>, tasks_dir: &std::path::Path) {
    let now = time::now_rfc3339();
    let mut failed = false;
    update_job(job_id, |state| {
        if !matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running) {
            return;
        }
        failed = true;
        state.record.status = if paused { AgentJobStatus::Paused } else { AgentJobStatus::Failed };
        state.record.finished_at = Some(now.clone());
        state.record.last_message = Some(message.to_owned());
        state.record.summary = Some(message.to_owned());
        record_and_emit(state, if paused { "agent_job_paused" } else { "agent_job_failed" }, Some(message.to_owned()));
    });
    if !failed {
        return;
    }

    if let Some(record) = job_record(job_id) {
        let _ = AgentLogService::write_status_with_usage(&record.workspace_root, record.agent_logs_dir.as_deref(), job_id, record.log_status());
        let provider = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.scope.provider.clone()));
        record_fix_author(job_id, ticket_id, tasks_dir, &record, &provider.unwrap_or_default());
    }

    let mut registry = JOB_REGISTRY.lock().ok();
    if let Some(ref mut registry) = registry
        && registry.active_by_ticket.get(ticket_id).is_some_and(|id| id == job_id)
    {
        registry.active_by_ticket.remove(ticket_id);
    }
    drop(registry);
    let event = if paused { AutomationEvent::JobPaused } else { AutomationEvent::JobFailed };
    let job_context = job_context_for(job_id).map(|context| AutomationJobContext { pause: opened.map(|reason| reason.as_str().to_string()), ..context });
    // A review that stalled after its blocking comment still sends the work
    // back (DEV-1372); a failed one never passes from its comment.
    if !paused {
        tag_verdict_from_comment(job_id, ticket_id, tasks_dir, job_context.as_ref(), false);
    }
    apply_job_end_rules(job_id, ticket_id, tasks_dir, event, job_context);
}

/// A fix or research job that ended (not cancelled) records its provider on
/// the ticket, before its end rules start the review that reads it
/// (DEV-1368, DEV-1462).
fn record_fix_author(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, record: &AgentJobRecord, provider: &str) {
    if !record.records_author() {
        return;
    }
    if let Err(err) = record_fix_provider(tasks_dir, ticket_id, provider) {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(format!("The ticket's fix_provider wasn't written: {err}")));
        });
    }
}

/// Runs the rules for the job's end and logs where they moved the ticket,
/// so the agent's summary needn't say it (DEV-469).
pub(super) fn apply_job_end_rules(
    job_id: &str,
    ticket_id: &str,
    tasks_dir: &std::path::Path,
    event: AutomationEvent,
    job_context: Option<AutomationJobContext>,
) {
    let before = ticket_state(tasks_dir, ticket_id);
    if let (Some(job), Some((_, assignee))) = (job_context.as_ref(), before.as_ref())
        && crate::services::automation_service::reassigned_during_job(job, assignee.as_deref())
    {
        let to = assignee.as_deref().map_or_else(|| "unassigned".to_string(), |assignee| format!("to {assignee}"));
        update_job(job_id, |state| {
            record_and_emit(
                state,
                "agent_job_progress",
                Some(format!("{ticket_id} was reassigned ({to}) while the job ran: its end rules don't move it again")),
            );
        });
    }
    // The rules' `run` output would reach only this process's stderr: the
    // job's log keeps a note on each (DEV-726).
    let (result, runs) = crate::services::automation_service::with_run_notes(|| AutomationService::apply_job_event(tasks_dir, ticket_id, event, job_context));
    update_job(job_id, |state| {
        for note in &runs {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        }
    });
    if let Err(err) = result {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(format!("The end rules for {ticket_id} failed: {err}")));
        });
    }
    if let (Some(before), Some(after)) = (before, ticket_state(tasks_dir, ticket_id))
        && let Some(message) = ticket_move_note(ticket_id, &before, &after)
    {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(message.clone()));
        });
    }
}

/// A job's starting assignee as its active-job record keeps it: empty for
/// none, so it survives a takeover (DEV-516).
pub(super) fn recorded_assignee(assignee_at_start: Option<Option<String>>) -> Option<String> {
    assignee_at_start.map(Option::unwrap_or_default)
}

/// The job runs from now on. Its record is saved before the start is
/// logged, so a process killed from then on leaves the job to the next
/// worker or server, which ends it (DEV-593). The record names no session
/// yet: a takeover must not resume a continued session this job never reached.
pub(super) fn mark_started(state: &mut AgentJobState, tasks_dir: &std::path::Path, ticket_id: &str, started_at: &str) {
    state.record.status = AgentJobStatus::Running;
    state.record.started_at = Some(started_at.to_string());
    crate::services::agent_active_jobs::register(tasks_dir, &active_record_of(state, ticket_id, started_at, None));
    record_and_emit(state, "agent_job_started", None);
}

/// The record of a job in its setup (DEV-598). Also saved as the job takes
/// its slot on this Mac, so other processes count it from then on (DEV-978).
pub(super) fn setup_record(registry: &JobRegistry, job_id: &str, ticket_id: &str) -> Option<crate::services::agent_active_jobs::ActiveJob> {
    registry
        .jobs
        .get(job_id)
        .map(|state| crate::services::agent_active_jobs::ActiveJob { in_setup: true, ..active_record_of(state, ticket_id, &time::now_rfc3339(), None) })
}

/// The record other processes see of a job this process runs (DEV-279).
pub(super) fn active_record_of(
    state: &AgentJobState,
    ticket_id: &str,
    started_at: &str,
    session_id: Option<String>,
) -> crate::services::agent_active_jobs::ActiveJob {
    crate::services::agent_active_jobs::ActiveJob {
        job_id: state.record.id.clone(),
        ticket_id: ticket_id.to_string(),
        runner: state.record.runner.clone(),
        agent: state.record.agent_profile.clone(),
        owner_pid: std::process::id(),
        owner_started: crate::services::agent_active_jobs::own_started(),
        child_pid: 0,
        started_at: started_at.to_string(),
        session_id,
        merge: state.record.is_merge_job,
        assignee_at_start: recorded_assignee(state.assignee_at_start.clone()),
        in_setup: false,
        request: state.request.clone(),
        unrouted_request: state.unrouted_request.clone(),
        fallback_not_before: state.fallback_not_before.clone(),
        fallback_limited: state.fallback_limited.clone(),
        host: crate::services::agent_hosts::job_host(&state.record.id),
        provider: Some(state.scope.provider.clone()).filter(|provider| !provider.is_empty()),
        starting_since: None,
        child_started: None,
        check: None,
    }
}

/// The starting assignee a taken-over job's record kept; see [`recorded_assignee`].
pub(super) fn restored_assignee(recorded: Option<String>) -> Option<Option<String>> {
    recorded.map(|assignee| Some(assignee).filter(|assignee| !assignee.is_empty()))
}

/// The ticket's status and assignee.
pub(super) fn ticket_state(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<(String, Option<String>)> {
    TaskService::get(&Storage::new(tasks_dir), ticket_id, None).ok().map(|task| (task.status.to_string(), task.assignee))
}

/// "DEV-1 is now Review, assigned to mallox" when the job's end changed the
/// ticket's status or assignee.
pub(super) fn ticket_move_note(ticket_id: &str, before: &(String, Option<String>), after: &(String, Option<String>)) -> Option<String> {
    if before == after {
        return None;
    }
    let assignee = after.1.as_deref().map_or_else(|| "unassigned".to_string(), |assignee| format!("assigned to {assignee}"));
    Some(format!("{ticket_id} is now {}, {assignee}", after.0))
}

pub(super) fn update_job<F>(job_id: &str, mut updater: F)
where
    F: FnMut(&mut AgentJobState),
{
    if let Ok(mut registry) = JOB_REGISTRY.lock()
        && let Some(state) = registry.jobs.get_mut(job_id)
    {
        updater(state);
    }
    flush_event_log();
}
