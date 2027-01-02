//! Runs one job: the job thread, launch holds, merge settings, job end.

use super::*;
use crate::config::AgentConfigExt;

/// Initializes the job's persistent log file (if logging is enabled).
#[expect(clippy::too_many_arguments, reason = "the log header's independent fields from run_job")]
pub(super) fn init_job_log(
    job_id: &str,
    runner_kind: AgentRunnerKind,
    profile: &AgentProfileDetail,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    config: &ResolvedConfig,
    created_at: &str,
    worktree_path: Option<String>,
    worktree_branch: Option<String>,
) {
    let workspace_root = tasks_dir.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| tasks_dir.to_path_buf());
    let logs_dir = crate::services::agent_log_service::effective_logs_dir(tasks_dir, config.agent().agent_logs_dir.as_deref());
    let _ = AgentLogService::init_log(
        &workspace_root,
        logs_dir.as_deref(),
        crate::services::agent_log_service::JobLogHeader {
            job_id: job_id.to_string(),
            ticket_id: ticket_id.to_string(),
            runner: runner_kind.as_str().to_string(),
            created_at: created_at.to_string(),
            queued_at: JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).and_then(|state| state.record.queued_at.clone())),
            worktree_path,
            worktree_branch,
            model: profile.model.clone(),
            effort: profile.effort.clone(),
            agent_profile: JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).and_then(|state| state.record.agent_profile.clone())),
            host: job_host(job_id),
        },
    );
    if let Some(dir) = logs_dir.as_deref() {
        prune_job_logs(tasks_dir, &workspace_root, dir, &config.agent().agent_job_history, job_id);
    }
}

/// Drop job logs past `agent.job_history` (DEV-693); jobs of open tickets
/// and running jobs stay.
pub(super) fn prune_job_logs(
    tasks_dir: &std::path::Path,
    workspace_root: &std::path::Path,
    logs_dir: &str,
    history: &crate::config::types::AgentJobHistoryConfig,
    starting_job: &str,
) {
    let mut running: HashSet<String> = crate::services::agent_active_jobs::list(tasks_dir).into_iter().map(|job| job.job_id).collect();
    running.insert(starting_job.to_string());
    if let Ok(registry) = JOB_REGISTRY.lock() {
        running.extend(
            registry
                .jobs
                .iter()
                .filter(|(_, state)| state.runtime.is_some() || matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running))
                .map(|(id, _)| id.clone()),
        );
    }
    let mut open: HashMap<String, bool> = HashMap::new();
    let mut keep = |header: Option<&crate::services::agent_log_service::JobLogHeader>| {
        header.is_some_and(|header| {
            running.contains(&header.job_id) || *open.entry(header.ticket_id.clone()).or_insert_with(|| ticket_keeps_its_jobs(tasks_dir, &header.ticket_id))
        })
    };
    AgentLogService::prune_logs(workspace_root, logs_dir, history, &mut keep);
}

/// Whether a ticket's job logs are kept whatever their age: it is open, its
/// file can't be read to tell, or its ID is held by several tasks roots
/// (DEV-697). Done, archived (whatever their status), deleted and malformed
/// tickets' are not.
pub(super) fn ticket_keeps_its_jobs(tasks_dir: &std::path::Path, ticket_id: &str) -> bool {
    use crate::storage::identity::TaskLookupError;
    match crate::storage::manager::Storage::new(tasks_dir).resolve_task_location(ticket_id) {
        Ok(location) => !location.archived && ticket_done_state(tasks_dir, ticket_id).is_none_or(|done| !done),
        Err(TaskLookupError::Ambiguous { .. }) => true,
        Err(TaskLookupError::NotFound(_) | TaskLookupError::Invalid(_)) => false,
    }
}

/// A job that ends in its own process, however it ends, resets its
/// ticket's takeover reruns (DEV-1246); a process that exits mid-job never
/// drops it, so the takeover that reruns the job keeps counting.
struct EndsInOwnProcess<'a> {
    tasks_dir: &'a std::path::Path,
    ticket_id: &'a str,
}

impl Drop for EndsInOwnProcess<'_> {
    fn drop(&mut self) {
        crate::services::agent_active_jobs::clear_takeover_reruns(self.tasks_dir, self.ticket_id);
    }
}

/// What [`take_threads_provider`] did.
enum ThreadsProvider {
    /// The thread runs on the job's own provider, or the session doesn't say.
    Own,
    /// The job counts on the thread's provider now, this one.
    Taken(String),
    /// The thread's provider has no free slot, and why.
    Full(String),
}

/// A job that continues a thread on another provider than its own becomes a
/// job on the thread's (DEV-2425): its slot, usage limits, health and the
/// ticket's `fix_provider` are that provider's, and so are its retries. One
/// that retries after a usage limit takes a full provider as well: a new
/// thread would run beside the paused one (DEV-833).
#[expect(clippy::too_many_arguments, reason = "independent inputs from the single caller")]
fn take_threads_provider(
    job_id: &str,
    ticket_id: &str,
    tasks_dir: &std::path::Path,
    config: &ResolvedConfig,
    profile: &mut AgentProfileDetail,
    record: &harnessmux::SessionRecord,
    after_limit: bool,
    setup: Option<&mut crate::services::agent_active_jobs::ActiveJob>,
) -> ThreadsProvider {
    if record.profile.provider.is_none() {
        return ThreadsProvider::Own;
    }
    let threads = AgentProfileDetail { provider: record.profile.provider.clone(), model: record.profile.model.clone(), ..profile.clone() };
    let provider = job_provider(&crate::services::provider_registry::ProviderRegistry::of(config), &threads);
    let Ok(mut registry) = JOB_REGISTRY.lock() else {
        return ThreadsProvider::Own;
    };
    if registry.jobs.get(job_id).is_none_or(|state| state.scope.provider == provider) {
        return ThreadsProvider::Own;
    }
    // The ledger stays locked until the job's record names the provider:
    // the slot taken in it counts only for a job without a record.
    let mut slots = None;
    if job_host(job_id).is_none() {
        let slots = slots.insert(crate::services::provider_gate::ProviderSlots::admit(tasks_dir, &own_providers(&registry)));
        slots.set_rank(profile_rank(profile));
        if !after_limit && let Some(why) = slots.full(&provider) {
            return ThreadsProvider::Full(format!("its thread runs on {provider}, which has {why}"));
        }
        slots.reserve(tasks_dir, ticket_id, &provider);
    }
    if let Some(state) = registry.jobs.get_mut(job_id) {
        state.scope.provider.clone_from(&provider);
        if let Some(request) = state.request.as_mut() {
            request.provider.clone_from(&threads.provider);
            if threads.model.is_some() {
                request.model.clone_from(&threads.model);
            }
        }
    }
    if let Some(setup) = setup
        && let Some(record) = setup_record(&registry, job_id, ticket_id)
    {
        *setup = crate::services::agent_active_jobs::ActiveJob { assignee_at_start: setup.assignee_at_start.take(), ..record };
        crate::services::agent_active_jobs::register(tasks_dir, setup);
    }
    drop(slots);
    profile.provider = threads.provider;
    ThreadsProvider::Taken(provider)
}

#[expect(
    clippy::too_many_arguments,
    clippy::needless_pass_by_value,
    reason = "job state moved into the worker thread; independent inputs from the single caller; bundling them only for this lint would not clarify the call"
)]
pub(super) fn run_job(
    job_id: String,
    runner_kind: AgentRunnerKind,
    mut profile: AgentProfileDetail,
    tasks_dir: std::path::PathBuf,
    ticket_id: String,
    mut prompt: JobPrompt,
    mut user_prompt: String,
    config: ResolvedConfig,
) {
    // First, so that it outlives the end rules the guards below may run.
    // A cancelled job stops waiting, so it frees its slot (DEV-2493).
    let _patience = {
        let (job_id, tasks_dir) = (job_id.clone(), tasks_dir.clone());
        crate::utils::spawn::StartPatience::up_to_unless(PROCESS_WAIT, move || wait_cancelled(&job_id, &tasks_dir))
    };
    update_job(&job_id, |state| state.worker_running = true);
    let _ends_here = EndsInOwnProcess { tasks_dir: &tasks_dir, ticket_id: &ticket_id };
    let mut slot = RunningJobSlot { job_id: &job_id, ticket_id: &ticket_id, tasks_dir: &tasks_dir, started: jiff::Timestamp::now() };
    if should_stop_job(&job_id) {
        return;
    }
    // The job reads its ticket from here on. `identify` does it again and
    // fails the job when it can't.
    let _ = crate::services::job_identity::end_corrections(&tasks_dir, &ticket_id);
    // A process killed during the worktree setup leaves this record, so the
    // next worker or server ends the job (DEV-598).
    let mut setup = JOB_REGISTRY.lock().ok().and_then(|registry| setup_record(&registry, &job_id, &ticket_id));
    if let Some(record) = setup.as_mut() {
        // A takeover starts the job again only while the ticket is still its
        // assignee's (DEV-1835).
        record.assignee_at_start = recorded_assignee(ticket_state(&tasks_dir, &ticket_id).map(|(_, assignee)| assignee));
        crate::services::agent_active_jobs::register(&tasks_dir, record);
    }
    // A paused job's retry that makes only its commit, in the worktree that
    // holds the work; the agent doesn't run again (DEV-604). A worktree that
    // went away meanwhile runs the agent's task again.
    let commit_retry = JOB_REGISTRY
        .lock()
        .ok()
        .and_then(|mut registry| registry.jobs.get_mut(&job_id)?.commit_retry.take())
        .filter(|retry| std::path::Path::new(&retry.worktree_path).is_dir());
    // It counts check reports since the paused job's first run, and the
    // commits landed since then (DEV-793, DEV-411).
    if let Some(retry) = commit_retry.as_ref() {
        update_job(&job_id, |state| {
            state.checks_since = retry.checks_since.clone();
            state.main_head_at_start = retry.main_head_at_start.clone();
        });
    }
    if let Some(carried) = JOB_REGISTRY.lock().ok().and_then(|mut registry| registry.jobs.get_mut(&job_id)?.carried_outcome.take()) {
        carry_outcome(&job_id, &tasks_dir, &ticket_id, carried);
    }
    let mut followed_note = match follow_ticket_work(&tasks_dir, &ticket_id, &config) {
        Ok(note) => note,
        Err(err) => {
            update_job_failure(&job_id, &ticket_id, format!("Worktree setup failed: {err}"), &tasks_dir);
            return;
        }
    };
    // A merge job of a repository with `agent.merge` merges without an
    // agent first (DEV-605); the agent starts only on a hand-off, in a new
    // session that reads why, without the check lock (DEV-1077).
    let mut merge_started_at = None;
    if let Some(settings) = config.agent().agent_merge.as_ref().filter(|_| commit_retry.is_none() && merge::is_merge_job(&job_id)) {
        if crate::trust::TrustService::allows_commands(&tasks_dir) {
            let started_at = time::now_rfc3339();
            if !start_job(&job_id, runner_kind, &profile, &tasks_dir, &ticket_id, &config, &started_at, None) {
                return;
            }
            if let Some(note) = followed_note.take() {
                update_job(&job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(note.clone()));
                });
            }
            let summary = match merge::run(&job_id, &tasks_dir, &ticket_id, &config, settings) {
                merge::Outcome::Cancelled => return,
                merge::Outcome::Paused(why) => {
                    let full_disk = pause_cause_in([why.as_str()]).is_some_and(|(reason, _)| reason == PauseReason::Disk);
                    update_job_failure(&job_id, &ticket_id, why, &tasks_dir);
                    if full_disk {
                        remove_build_output(&job_id, &ticket_id, &tasks_dir, &config);
                    }
                    return;
                }
                merge::Outcome::Completed(summary) => {
                    let branch = build_worktree_branch(&config.agent().agent_worktree.branch_prefix, &sanitize_worktree_token(&ticket_id));
                    update_job(&job_id, |state| state.record.worktree_branch = Some(branch.clone()));
                    comment_merge(&job_id, &tasks_dir, &ticket_id, &summary);
                    finalize_job(&job_id, &ticket_id, Some(0), &[], &tasks_dir, &config);
                    return;
                }
                merge::Outcome::HandOff(summary) => summary,
            };
            comment_merge(&job_id, &tasks_dir, &ticket_id, &summary);
            let hand_off = merge::hand_off_prompt(&summary, settings, check_sandbox::of_job(&job_id, &config).as_ref());
            prompt.prepend("Merge hand-off", &hand_off);
            user_prompt.insert_str(0, &hand_off);
            profile.session = Some(AgentSession::Fresh);
            merge_started_at = Some(started_at);
        } else {
            let note = crate::trust::TrustService::untrusted_message(&tasks_dir, "lotar's own merge (agent.merge)");
            update_job(&job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
        }
    }
    let agent = harness_agent(runner_kind);
    let agent_profile = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(&job_id).and_then(|state| state.record.agent_profile.clone()));
    let project = crate::services::agent_runner::session_project(&tasks_dir);
    let own_name = session_name(&project, &ticket_id, agent_profile.as_deref());
    // The session a `session: continue` job takes its next turn in, or why
    // it starts a new one (for the job log).
    let (mut continued, mut session_reason) = match (profile.session == Some(AgentSession::Continue) && commit_retry.is_none(), agent) {
        (false, _) => (None, None),
        (true, None) => (None, Some("The command runner has no session to continue; this job starts the command as usual.".to_string())),
        (true, Some(agent)) => match crate::services::agent_runner::continuable_session(
            &crate::services::agent_runner::session_to_continue(&project, &ticket_id, agent_profile.as_deref()),
            agent,
            &tasks_dir,
        ) {
            Ok(record) => (Some(record), None),
            Err(reason) => (None, Some(reason.to_string())),
        },
    };
    // A session idle past the agent's prompt cache costs a full cache write
    // to resume; a new one with a handoff is cheaper (DEV-603).
    let mut handoff_from = None;
    let mut handoff_why = "it was idle too long";
    // A t3 job's retry after a usage limit continues the paused job's thread
    // however long it waited: T3 Code resumes that thread's paused turn at
    // the reset, so a new thread would run beside it (DEV-833).
    let backend = runner_backend(runner_kind);
    let after_limit = backend.runs_on() && JOB_REGISTRY.lock().is_ok_and(|registry| registry.jobs.get(&job_id).is_some_and(|state| state.after_limit));
    if backend.keeps_provider()
        && let Some(record) = continued.as_ref()
        && let Some(provider) = profile.provider.as_deref()
        && let previous = record.profile.provider.as_deref()
        && let providers = crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(&tasks_dir))
        && previous.map(|previous| providers.canonical(previous)) != Some(providers.canonical(provider))
        && (is_review_job(&tasks_dir, &ticket_id, agent_profile.as_deref())
            || (!after_limit
                && (profile.usage_fallback.is_some() || AgentQueueService::pauses(&tasks_dir).iter().any(|pause| pause.reason == PauseReason::Usage))))
    {
        let previous = previous.unwrap_or("an unknown provider");
        session_reason = Some(format!("The session {} uses {previous}; this job starts a new thread on {provider} with a handoff.", record.name));
        handoff_from = continued.take();
        handoff_why = "the job is routed to a different provider";
    }
    if after_limit && let Some(record) = continued.as_ref() {
        session_reason = Some(format!("Continuing the session {}: this job retries one paused on a usage limit, in the same T3 Code thread.", record.name));
    } else if let Some(record) = continued.as_ref()
        && let Some(idle) = idle_since(&record.last_used)
    {
        let limit = profile.continue_within_minutes.unwrap_or(DEFAULT_CONTINUE_WITHIN_MINUTES);
        let minutes = idle.as_mins();
        // A session whose last launch may have made a thread is looked up
        // first, however long T3 Code was away: a new one could start a
        // second thread beside it (DEV-1871).
        let looks = crate::services::agent_runner::t3_session_without_thread(record) && record.agent_session_asked.is_some();
        if !looks && idle >= SignedDuration::from_mins(i64::try_from(limit).unwrap_or(i64::MAX)) {
            session_reason = Some(format!(
                "The session {} was last used {minutes} minutes ago, not within continue_within_minutes ({limit}); this job starts a new one with a handoff.",
                record.name
            ));
            handoff_from = continued.take();
        } else if looks {
            session_reason = Some(format!("Continuing the session {}, last used {minutes} minutes ago.", record.name));
        } else {
            session_reason =
                Some(format!("Continuing the session {}, last used {minutes} minutes ago (within continue_within_minutes, {limit}).", record.name));
        }
    }
    // A session the runner itself won't continue (a t3 thread from before DEV-652).
    if let Some(record) = continued.as_ref()
        && let Some((reason, why)) = backend.refuse_continue(&tasks_dir, &config, record)
    {
        session_reason = Some(reason);
        handoff_from = continued.take();
        handoff_why = why;
    }
    // A job on an agent host continues only a thread that runs there, and
    // a job on the Mac only one here (DEV-901); else a new one, with a handoff.
    let placed = placed_host(&job_id, &tasks_dir, &ticket_id, &config);
    if let Some(record) = continued.as_ref() {
        let wanted = placed.as_ref().and_then(|(_, host)| host.as_ref()).map(|host| host.t3_environment.as_str());
        let had = record.profile.environment.as_deref();
        if had != wanted {
            let machine = |environment: Option<&str>| environment.map_or_else(|| "on this machine".to_string(), |environment| format!("on {environment}"));
            session_reason = Some(format!(
                "The session {}'s thread runs {}, this job {}; it starts a new thread with a handoff.",
                record.name,
                machine(had),
                machine(wanted)
            ));
            handoff_from = continued.take();
            handoff_why = "its thread runs on another machine";
        }
    }
    // A continued t3 session without a thread launches one on this job's
    // provider and model, unless harnessmux finds one its last launch made
    // (DEV-966).
    if let Some(record) = continued.as_ref()
        && crate::services::agent_runner::t3_session_without_thread(record)
    {
        let note = format!(
            "The session {} has no T3 Code thread: unless T3 Code made one for its last launch, it starts one on this job's provider and model.",
            record.name
        );
        session_reason = Some(session_reason.map_or(note.clone(), |reason| format!("{reason} {note}")));
    }
    // A thread runs on the provider it started with: the job counts for that one.
    if let Some(record) = continued.as_ref().filter(|record| backend.keeps_provider() && !crate::services::agent_runner::t3_session_without_thread(record)) {
        match take_threads_provider(&job_id, &ticket_id, &tasks_dir, &config, &mut profile, record, after_limit, setup.as_mut()) {
            ThreadsProvider::Own => {}
            ThreadsProvider::Taken(provider) => {
                // The job's end gives back the slot just taken too.
                slot.started = jiff::Timestamp::now();
                let note = format!("It counts as a job on {provider}, which the thread runs on.");
                session_reason = Some(session_reason.map_or(note.clone(), |reason| format!("{reason} {note}")));
            }
            ThreadsProvider::Full(why) => {
                session_reason = Some(format!("The session {} can't continue now: {why}; this job starts a new thread with a handoff.", record.name));
                handoff_from = continued.take();
                handoff_why = "the job is routed to a different provider";
            }
        }
    }
    // A resumed session runs on the model and effort it started with, also
    // a merge that continues the reviewer's (DEV-672): the job shows those.
    if let Some(record) = continued.as_ref().filter(|record| !crate::services::agent_runner::t3_session_without_thread(record)) {
        profile.model = record.profile.model.clone();
        profile.effort = record.profile.effort.map(|effort| effort.as_str().to_string()).or_else(|| backend.continued_effort(&tasks_dir, &job_id, record));
        update_job(&job_id, |state| {
            state.record.model = profile.model.clone();
            state.record.effort = profile.effort.clone();
        });
    }
    // A job that starts a new session starts its profile's own, never
    // replacing another profile's.
    let name = continued.as_ref().map_or(own_name, |record| record.name.clone());
    // A commit retry runs where the paused job's work waits (DEV-604). A
    // continued session stays where it ran. Every other job, a t3 job's too
    // (DEV-652), runs in the ticket's worktree.
    // A checkout runs the branch's hooks where the profile says (DEV-2517).
    let repo = resolve_repo_root(&tasks_dir).unwrap_or_else(|| tasks_dir.clone());
    let sandbox = check_sandbox::of_job(&job_id, &config);
    let hooks = check_sandbox::hooks(sandbox.as_ref(), &repo);
    let prepared = if let Err(err) = &hooks {
        Err(LoTaRError::ValidationError(err.to_string()))
    } else if let Some(retry) = commit_retry.as_ref() {
        let mut context = worktree_context_at(&tasks_dir, std::path::Path::new(&retry.worktree_path));
        context.worktree_branch = retry.worktree_branch.clone().or(context.worktree_branch);
        context.note = Some(format!(
            "Retries only the commit job {} couldn't make: its work waits in {}, and the agent doesn't run again.",
            retry.job_id, retry.worktree_path
        ));
        Ok(context)
    } else if let Some(record) = continued.as_ref() {
        continued_worktree_context(&tasks_dir, &record.cwd, &config)
    } else {
        prepare_worktree(&tasks_dir, &ticket_id, &config)
    };
    let ticket_branch = build_worktree_branch(&config.agent().agent_worktree.branch_prefix, &sanitize_worktree_token(&ticket_id));
    // Changes from before this job aren't its work (DEV-1854). A detached
    // worktree may be in the middle of a rebase: it stays as it is.
    let mut kept_changes = None;
    let prepared = prepared.and_then(|mut context| {
        if let Some(path) = context.worktree_path.as_ref().filter(|_| commit_retry.is_none() && context.worktree_branch.is_some()) {
            let continued = continued.as_ref().map(|record| record.name.as_str());
            let note = match settle_left_changes(&job_id, &tasks_dir, &ticket_id, path, &ticket_branch, continued)? {
                LeftChanges::None => None,
                LeftChanges::Moved(note) => Some(note),
                LeftChanges::Kept(note) => {
                    kept_changes = Some(note.clone());
                    Some(note)
                }
            };
            context.note = join_notes(context.note.take(), note);
        }
        Ok(context)
    });
    drop(hooks);
    let worktree_context = match prepared {
        Ok(context) => {
            update_job(&job_id, |state| {
                state.record.worktree_path = context.worktree_path.as_ref().map(|path| path.to_string_lossy().to_string());
                state.record.worktree_branch = context.worktree_branch.clone();
            });
            if let Some(path) = context.worktree_path.as_ref() {
                let msg = format!("Worktree: {}", path.to_string_lossy());
                update_job(&job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(msg.clone()));
                });
            }
            context
        }
        Err(err) => {
            if config.agent().agent_worktree.enabled {
                // The failure goes to the job's log, so `agent status` shows it.
                init_job_log(&job_id, runner_kind, &profile, &tasks_dir, &ticket_id, &config, &time::now_rfc3339(), None, None);
                update_job_failure(&job_id, &ticket_id, format!("Worktree setup failed: {err}"), &tasks_dir);
                return;
            }
            let msg = format!("Worktree setup skipped: {}", err);
            update_job(&job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(msg.clone()));
            });
            WorktreeContext {
                working_dir: resolve_repo_root(&tasks_dir).unwrap_or_else(|| tasks_dir.clone()),
                worktree_path: None,
                worktree_branch: None,
                note: None,
            }
        }
    };

    let started_at = match merge_started_at {
        Some(started_at) => started_at,
        None => {
            let started_at = time::now_rfc3339();
            let worktree = (worktree_context.worktree_path.as_ref().map(|p| p.to_string_lossy().to_string()), worktree_context.worktree_branch.clone());
            if !start_job(&job_id, runner_kind, &profile, &tasks_dir, &ticket_id, &config, &started_at, Some(worktree)) {
                return;
            }
            started_at
        }
    };
    let is_merge_job = merge::is_merge_job(&job_id);
    let fallback_note = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(&job_id)?.fallback_note.clone());
    for note in fallback_note.into_iter().chain(followed_note).chain(session_reason).chain(worktree_context.note.clone()) {
        update_job(&job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
    let ticket_ref = format!("refs/heads/{ticket_branch}");

    // Other processes see the job, and can ask to cancel it or send it a
    // message (DEV-279). The record names the session before the runner
    // starts it, and a wrapper without a record refuses ticket changes
    // (DEV-360).
    let active_record = JOB_REGISTRY
        .lock()
        .ok()
        .and_then(|registry| registry.jobs.get(&job_id).map(|state| active_record_of(state, &ticket_id, &started_at, agent.map(|_| name.clone()))));
    if let Some(record) = active_record.as_ref() {
        crate::services::agent_active_jobs::register(&tasks_dir, record);
    }

    let mut context_messages = vec![build_user_message(&user_prompt)];
    // The new session replaces a skipped one of its own name: keep that
    // round's log for the handoff and later jobs (DEV-611).
    let handoff_from = match handoff_from {
        Some(record) if record.name == name => match crate::services::agent_runner::keep_session(&name) {
            Ok(kept) => Some(kept),
            Err(err) => {
                let end = RunEnd::Failed(format!("Could not keep the session {name} before a new one replaces it: {err}"));
                end_job(&job_id, &ticket_id, end, &context_messages, &tasks_dir, &config);
                return;
            }
        },
        Some(record) => {
            let events = crate::services::agent_runner::registry().events_path(&record.name);
            Some((record, events))
        }
        None => None,
    };
    if let Some((record, events)) = handoff_from.as_ref() {
        prompt.append("Handoff", &handoff_text(&tasks_dir, &ticket_id, &ticket_ref, record, events, handoff_why));
    }
    if let Some(path) = worktree_context.worktree_path.as_ref() {
        prompt.append("Uncommitted changes from before this job", &left_changes_text(path, &ticket_branch, kept_changes.as_deref()));
    }
    let mut env = job_env(&job_id, &tasks_dir, &ticket_id, &config, &profile, runner_kind);
    if let Err(err) = identify(&job_id, &tasks_dir, &ticket_id, &mut env, worktree_context.worktree_path.as_deref()) {
        let end = RunEnd::Failed(format!("Could not give the job its identity: {err}"));
        end_job(&job_id, &ticket_id, end, &context_messages, &tasks_dir, &config);
        return;
    }
    #[cfg(feature = "machine")]
    collect_waiting_on_host(&job_id, &ticket_id, &tasks_dir);
    // A job on an agent host readies the host; one it can't take runs here
    // once the Mac has a slot (DEV-901).
    #[cfg(feature = "machine")]
    let mut on_host = None;
    #[cfg(feature = "machine")]
    if let Some((host_name, host)) = placed {
        let set_up = match (host.as_ref(), worktree_context.worktree_path.as_ref(), worktree_context.worktree_branch.as_ref(), resolve_repo_root(&tasks_dir)) {
            _ if commit_retry.is_some() => Err("the job only makes a commit".into()),
            (None, ..) => Err("the config no longer names the host".into()),
            (Some(host), Some(worktree), Some(branch), Some(root)) => hosted::Hosted::set_up(
                &job_id,
                &host_name,
                host,
                &hosted::Checkout { repo_root: &root, worktree, branch, check_sandbox: sandbox.as_ref() },
                &host_thread_settings(&profile),
                Some(host_mcp_server(
                    &tasks_dir,
                    &env,
                    lost_host_connection(&job_id, &name, crate::services::agent_hosts::Ssh::new(&host.ssh), runner_backend(runner_kind).runs_on()),
                )),
                host_check(&profile),
                &|| wait_cancelled(&job_id, &tasks_dir),
            ),
            _ => Err("the job has no worktree to push there".into()),
        };
        match set_up {
            Ok((hosted, notes)) => {
                for note in notes {
                    update_job(&job_id, |state| {
                        record_and_emit(state, "agent_job_progress", Some(note.clone()));
                    });
                }
                on_host = Some(hosted);
            }
            Err(why) => {
                release_host(&job_id);
                if let Some(host) = host.as_ref() {
                    crate::services::agent_hosts::forget_probe(&host_name, host);
                }
                let workspace_root = tasks_dir.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| tasks_dir.clone());
                let logs_dir = crate::services::agent_log_service::effective_logs_dir(&tasks_dir, config.agent().agent_logs_dir.as_deref());
                let _ = AgentLogService::update_header(&workspace_root, logs_dir.as_deref(), &job_id, |header| header.host = None);
                let note = format!("Runs on this machine, not on {host_name}: {why}");
                update_job(&job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(note.clone()));
                });
                // Until it claims a slot here, the job holds none: two
                // jobs that wait so don't count each other.
                crate::services::agent_active_jobs::mark_mac_waiting(&tasks_dir, &job_id, &ticket_id);
                if let Some(record) = JOB_REGISTRY
                    .lock()
                    .ok()
                    .and_then(|registry| registry.jobs.get(&job_id).map(|state| active_record_of(state, &ticket_id, &started_at, agent.map(|_| name.clone()))))
                {
                    crate::services::agent_active_jobs::register(&tasks_dir, &record);
                }
                // A job cancelled while the host was readied ends here, not on the Mac.
                if wait_cancelled(&job_id, &tasks_dir) {
                    crate::services::agent_active_jobs::clear_mac_waiting(&tasks_dir, &job_id);
                    return;
                }
                if !wait_for_mac_slot(&job_id, &tasks_dir, &ticket_id, is_merge_job) {
                    return;
                }
                // Its provider slot was taken as it claimed the Mac's: the
                // job's end gives that one back too (DEV-1108).
                slot.started = jiff::Timestamp::now();
            }
        }
    }
    // A merge agent runs the checks: it takes the check lock of the machine
    // it runs on for each check it runs and frees it in between, so the
    // next merge's checks run while it reads and edits (DEV-1077, DEV-1137).
    // A job that only commits runs no agent.
    if is_merge_job && commit_retry.is_none() {
        #[cfg(feature = "machine")]
        let host = on_host.as_ref().map(|hosted| hosted.name.as_str());
        #[cfg(not(feature = "machine"))]
        let host = None;
        if let Some(note) = crate::services::check_gate::gate().agent_note(config.agent().agent_merge.as_ref().and_then(|merge| merge.check_cores), host) {
            prompt.append("Check lock", &note);
        }
    }
    #[cfg(feature = "machine")]
    let watch = on_host.as_ref().and_then(|hosted| watch_host(&job_id, hosted));
    let end = match agent {
        _ if commit_retry.is_some() => launch_gate(&job_id, &tasks_dir).unwrap_or(RunEnd::Exited(Some(0))),
        None => match launch_gate(&job_id, &tasks_dir) {
            Some(held) => held,
            None => run_command(&job_id, &profile, &prompt, env, &worktree_context.working_dir, &tasks_dir, &ticket_id, active_record),
        },
        Some(agent) => {
            let launch = SessionLaunch {
                agent,
                runner_kind,
                name: &name,
                ticket_ref: &ticket_ref,
                resume: continued.is_some(),
                cwd: &worktree_context.working_dir,
                writable_dirs: extra_writable_dirs(&worktree_context.working_dir, &tasks_dir, is_merge_job),
                #[cfg(feature = "machine")]
                hosted: on_host.as_ref(),
            };
            run_session(&job_id, &launch, &profile, &prompt, env, &tasks_dir, &ticket_id, &mut context_messages)
        }
    };
    // The runner didn't launch: the job leaves its host and ends (DEV-964).
    if let RunEnd::Held { paused, note } = end {
        #[cfg(feature = "machine")]
        if let Some(hosted) = on_host.take() {
            drop(watch);
            crate::services::agent_hosts::clear_cut_off(&job_id);
            finish_on_host(&job_id, &ticket_id, &tasks_dir, hosted, RunEnd::Stopped, &name);
        }
        if paused {
            end_unfinished_job(&job_id, &ticket_id, &note, true, None, &tasks_dir);
        } else {
            update_job_failure(&job_id, &ticket_id, note, &tasks_dir);
        }
        return;
    }
    #[cfg(feature = "machine")]
    let end = match on_host {
        Some(hosted) => {
            let run =
                JobRun { job_id: &job_id, runner_kind, agent, name: &name, profile: &profile, tasks_dir: &tasks_dir, ticket_id: &ticket_id, config: &config };
            match end_on_host(&run, hosted, end, watch, &mut context_messages) {
                Some(end) => end,
                None => return,
            }
        }
        None => end,
    };
    end_job(&job_id, &ticket_id, end, &context_messages, &tasks_dir, &config);
}

#[cfg(feature = "machine")]
/// A job's run, as [`end_on_host`] goes on with it.
pub(super) struct JobRun<'a> {
    pub(super) job_id: &'a str,
    pub(super) runner_kind: AgentRunnerKind,
    pub(super) agent: Option<&'a str>,
    pub(super) name: &'a str,
    pub(super) profile: &'a AgentProfileDetail,
    pub(super) tasks_dir: &'a std::path::Path,
    pub(super) ticket_id: &'a str,
    pub(super) config: &'a ResolvedConfig,
}

/// Write the job's log header, mark it running and apply the `job_started`
/// rules; `false` when it was cancelled meanwhile. `worktree` is the log
/// header's (path, branch). A job records the ticket's assignee as it
/// starts, a merge job also the main checkout's commit.
#[expect(clippy::too_many_arguments, reason = "the job's independent inputs from run_job")]
pub fn start_job(
    job_id: &str,
    runner_kind: AgentRunnerKind,
    profile: &AgentProfileDetail,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    config: &ResolvedConfig,
    started_at: &str,
    worktree: Option<(Option<String>, Option<String>)>,
) -> bool {
    // Held before it has a log: the job leaves no record (DEV-964).
    let hold = launch_hold(job_id, tasks_dir, false);
    if matches!(hold, LaunchHold::PutBack(_)) {
        release_host(job_id);
        if let Ok(mut registry) = JOB_REGISTRY.lock() {
            registry.jobs.remove(job_id);
        }
        return false;
    }
    let (worktree_path, worktree_branch) = worktree.unwrap_or_default();
    init_job_log(job_id, runner_kind, profile, tasks_dir, ticket_id, config, started_at, worktree_path, worktree_branch);
    if let LaunchHold::NotSaved(why) = hold {
        update_job_failure(job_id, ticket_id, why, tasks_dir);
        return false;
    }

    let mut cancelled = false;
    update_job(job_id, |state| {
        if state.record.status == AgentJobStatus::Cancelled {
            cancelled = true;
            return;
        }
        mark_started(state, tasks_dir, ticket_id, started_at);
    });
    if cancelled {
        return false;
    }
    crate::services::agent_active_jobs::clear_setup_rerun(tasks_dir, ticket_id);

    // Like the end rules (DEV-726), each `run` leaves a note in the job's
    // log: the rule, its exit and how long it took (DEV-744).
    let (result, runs) = crate::services::automation_service::with_run_notes(|| {
        AutomationService::apply_job_event(tasks_dir, ticket_id, AutomationEvent::JobStarted, job_context_for(job_id))
    });
    update_job(job_id, |state| {
        for note in &runs {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        }
        if let Err(err) = &result {
            record_and_emit(state, "agent_job_progress", Some(format!("The start rules for {ticket_id} failed: {err}")));
        }
    });
    // This start may make the profile loop or the ticket run away (DEV-1478).
    let agent_profile = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).and_then(|state| state.record.agent_profile.clone()));
    crate::services::agent_anomaly::check_job_start(tasks_dir, ticket_id, agent_profile.as_deref());

    if merge::is_merge_job(job_id)
        && let Some(head) = resolve_repo_root(tasks_dir).and_then(|root| rev_parse(&root, "HEAD"))
    {
        update_job(job_id, |state| {
            state.main_head_at_start.get_or_insert_with(|| head.clone());
        });
    }
    if let Some((_, assignee)) = ticket_state(tasks_dir, ticket_id) {
        update_job(job_id, |state| state.assignee_at_start = Some(assignee.clone()));
    }
    true
}

/// A usage hold on the provider of a job the queue worker started, checked
/// as it starts and right before its runner launches: the T3 Code lookups,
/// worktree setup, `job_started` rules, the check lock, an agent host's
/// setup and a new thread's model lookup before that can take minutes
/// (STD-441, DEV-964).
pub(super) enum LaunchHold {
    /// No usage hold takes its provider, or the queue didn't start it.
    Free,
    /// One does: its queue entry went back in its place with its prompt,
    /// settings and tries. The job's note.
    PutBack(String),
    /// The runner doesn't launch, and the queue couldn't be written: the
    /// entry stays taken, and the queue worker queues it again. The job
    /// fails with this note.
    NotSaved(String),
}

/// Whether a usage hold keeps the job from launching. `launch`: its runner
/// launches next when none does, so its entry leaves the queue now; a held
/// entry goes back as a new job. Else the job leaves no record when held,
/// and its entry keeps the job ID its caller got.
pub(super) fn launch_hold(job_id: &str, tasks_dir: &std::path::Path, launch: bool) -> LaunchHold {
    let Some((mut entry, scope, ticket)) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let state = registry.jobs.get(job_id)?;
        Some((state.queue_entry.clone()?, state.scope.clone(), state.record.ticket_id.clone()))
    }) else {
        return LaunchHold::Free;
    };
    // The job lets go of the entry once the queue says where it is, so the
    // worker doesn't queue it again meanwhile.
    let release = || {
        if let Ok(mut registry) = JOB_REGISTRY.lock()
            && let Some(state) = registry.jobs.get_mut(job_id)
        {
            state.queue_entry = None;
        }
    };
    // A failing provider's probe launches through its hold (DEV-1382).
    let probe = |pause: &QueuePause| pause.start_failed && pause.trying.as_deref() == Some(ticket.as_str());
    let held = AgentQueueService::pauses(tasks_dir).iter().any(|pause| pause.reason == PauseReason::Usage && pause.holds(&scope) && !probe(pause));
    if !held && !launch {
        return LaunchHold::Free;
    }
    if !held {
        let saved = with_retries(|| AgentQueueService::launched(tasks_dir, &entry));
        release();
        return match saved {
            Ok(()) => LaunchHold::Free,
            Err(err) => LaunchHold::NotSaved(format!(
                "Not launched: the queue couldn't take its entry off as the runner was about to launch: {err}. The entry stays in the queue and runs again."
            )),
        };
    }
    if launch {
        entry.job_id = None;
    }
    let provider = &scope.provider;
    let saved = with_retries(|| AgentQueueService::put_back(tasks_dir, &entry));
    release();
    match saved {
        Ok(true) => LaunchHold::PutBack(format!(
            "Paused, not failed: a usage hold on {provider} took the job before its runner launched; its queue entry is back in its place, with its prompt, settings and tries."
        )),
        Ok(false) => LaunchHold::PutBack(format!(
            "Paused, not failed: a usage hold on {provider} took the job before its runner launched; its queue entry was removed meanwhile, so it doesn't run again."
        )),
        Err(err) => LaunchHold::NotSaved(format!(
            "Not launched: a usage hold on {provider} took the job before its runner launched, and its queue entry couldn't go back to its place yet: {err}. The entry stays in the queue, with its prompt, settings and tries, and the queue worker queues it again."
        )),
    }
}

/// A queue write, tried twice more when it fails.
pub(super) fn with_retries<T>(mut write: impl FnMut() -> LoTaRResult<T>) -> LoTaRResult<T> {
    let mut result = write();
    for _ in 0..2 {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
        result = write();
    }
    result
}

/// The last check before the runner launches (DEV-964): `Some` when a usage
/// hold set while the job started keeps it from launching, or the queue
/// couldn't record the launch.
pub(super) fn launch_gate(job_id: &str, tasks_dir: &std::path::Path) -> Option<RunEnd> {
    match launch_hold(job_id, tasks_dir, true) {
        LaunchHold::Free => None,
        LaunchHold::PutBack(note) => Some(RunEnd::Held { paused: true, note }),
        LaunchHold::NotSaved(note) => Some(RunEnd::Held { paused: false, note }),
    }
}

/// The `agent.merge` settings of `ticket_id`'s project.
pub(super) fn merge_settings(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<crate::config::types::AgentMergeConfig> {
    let project = crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project);
    crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?.agent().agent_merge.clone()
}

/// The share of the machine's check lock the repository in `dir` gives its
/// checks (DEV-1223): `agent.merge.check_cores` of its own
/// `.tasks/config.yml`; `None` without the file, the setting, or when the
/// file can't be read.
pub(super) fn repository_check_cores(dir: &std::path::Path) -> Option<usize> {
    let tasks_dir = dir.join(".tasks");
    if !tasks_dir.join("config.yml").is_file() {
        return None;
    }
    crate::config::persistence::load_global_config(Some(&tasks_dir)).ok()?.agent().agent_merge.clone()?.check_cores
}

/// Whether a merge job waits for the machine's check lock before it starts
/// (DEV-1076): not where `agent.merge.ci` runs the checks on GitHub Actions
/// (DEV-1079); its local full runs take the lock through the repository's
/// own scripts.
pub(super) fn merge_agent_takes_check_lock(merge: Option<&crate::config::types::AgentMergeConfig>) -> bool {
    merge.and_then(|merge| merge.ci.as_ref()).is_none()
}

/// Whether lotar's own merge (`agent.merge` with `checks`, no `ci`) runs
/// checks on this machine, under its check lock, before any agent starts: then
/// a merge job waits for the Mac's lock wherever its agent would run.
/// Else a merge placed on an agent host runs its checks there, under the
/// host's lock, and doesn't wait for the Mac's (DEV-1137).
pub(super) fn lotar_merge_checks_here(merge: Option<&crate::config::types::AgentMergeConfig>) -> bool {
    merge.is_some_and(|merge| merge.ci.is_none() && merge.checks.iter().any(|check| !check.trim().is_empty()))
}

/// Whether a job that waits before its agent starts is to stop: cancelled
/// in this process, or by `lotar agent cancel` from another, which leaves a
/// cancel request (DEV-797).
pub(super) fn wait_cancelled(job_id: &str, tasks_dir: &std::path::Path) -> bool {
    if crate::services::agent_active_jobs::cancel_requested(tasks_dir, job_id) {
        let _ = AgentJobService::cancel_job(job_id);
    }
    should_stop_job(job_id)
}

/// Comment lotar's merge outcome on the ticket, and keep it as the job's
/// last message. A hand-off stays a comment too, not an event (DEV-1027):
/// its report's failed checks keep the merge from landing until a later
/// report names them passed.
pub(super) fn comment_merge(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, summary: &merge::Summary) {
    let mut storage = Storage::new(tasks_dir);
    let context =
        crate::services::task_service::CommentContext { report: Some(summary.report.clone()), ..crate::services::task_service::CommentContext::automation() };
    if let Err(err) = TaskService::add_comment_with_context(&mut storage, ticket_id, &summary.text, context) {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(format!("Could not comment the merge on {ticket_id}: {err}")));
        });
    }
    let first = summary.text.lines().next().unwrap_or_default().to_string();
    update_job(job_id, |state| {
        state.record.last_message = Some(first.clone());
        record_and_emit(state, "agent_job_progress", Some(summary.text.clone()));
    });
}

/// How a job's runner ended.
pub(super) enum RunEnd {
    /// The runner finished with this exit code (a session: 0 when its last
    /// turn ended normally, 1 when it failed).
    Exited(Option<i32>),
    /// The job was cancelled.
    Stopped,
    /// The runner couldn't run or its output broke.
    Failed(String),
    /// The agent waits for an answer in its own app; the message names where.
    WaitingForAnswer(String),
    /// The run ended well, but its work isn't on the Mac (a host job's
    /// commits didn't come back, DEV-901): the ticket goes back with why.
    HandedBack(String),
    /// The runner didn't launch (DEV-964): a usage hold took its provider
    /// (`paused`), or the queue couldn't be written. The job's note.
    Held { paused: bool, note: String },
}

pub(super) fn end_job(
    job_id: &str,
    ticket_id: &str,
    end: RunEnd,
    context_messages: &[crate::services::agent_context_service::AgentContextMessage],
    tasks_dir: &std::path::Path,
    config: &ResolvedConfig,
) {
    match end {
        RunEnd::Exited(exit_code) if !should_stop_job(job_id) => finalize_job(job_id, ticket_id, exit_code, context_messages, tasks_dir, config),
        RunEnd::Failed(message) if !should_stop_job(job_id) => {
            let _ = AgentContextService::append_messages(tasks_dir, config, ticket_id, context_messages.to_vec(), None);
            update_job_failure(job_id, ticket_id, message, tasks_dir);
        }
        RunEnd::WaitingForAnswer(message) if !should_stop_job(job_id) => {
            hand_back_waiting_job(job_id, ticket_id, &message, tasks_dir, config);
            finalize_job(job_id, ticket_id, Some(WAITS_FOR_ANSWER), context_messages, tasks_dir, config);
            #[cfg(feature = "machine")]
            note_question_on_host(job_id, ticket_id, tasks_dir);
        }
        RunEnd::HandedBack(message) if !should_stop_job(job_id) => {
            update_job(job_id, |state| state.handed_back = true);
            hand_back_waiting_job(job_id, ticket_id, &message, tasks_dir, config);
            finalize_job(job_id, ticket_id, Some(1), context_messages, tasks_dir, config);
        }
        _ => {
            let _ = AgentContextService::append_messages(tasks_dir, config, ticket_id, context_messages.to_vec(), None);
        }
    }
}

/// A job's exit code when its agent waits for an answer.
pub const WAITS_FOR_ANSWER: i32 = 2;

/// The agent waits for an answer (a T3 Code thread's question): hand the
/// ticket back to its reporter (in the project's first `issue.waiting_states`
/// entry, DEV-1482, when it sets one) with where to answer, and let the job fail, so `job_completed` rules
/// don't treat it as done. A reporter that is an agent (`claude`,
/// `automation`, a profile) picks nothing up: the ticket goes to the person
/// whose lotar runs the job instead (DEV-1407). Either way the hand-back
/// ends with a question comment with options (DEV-1408).
pub(super) fn hand_back_waiting_job(job_id: &str, ticket_id: &str, message: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig) {
    let mut storage = Storage::new(tasks_dir);
    if let Ok(task) = TaskService::get(&storage, ticket_id, None) {
        let mut patch = crate::api_types::TaskUpdate { status: config.waiting_states().first().map(ToString::to_string), ..Default::default() };
        let reporter = task.reporter.clone().filter(|reporter| !reporter.trim().is_empty());
        let person = match reporter {
            Some(reporter) if is_agent_identity(&reporter, config) => waiting_ticket_person(tasks_dir, config).map(|user| (reporter, user)),
            _ => None,
        };
        patch.assignee = person.as_ref().map(|(_, user)| user.clone()).or_else(|| task.reporter.clone());
        let prompt = match &person {
            Some((reporter, _)) => format!("Its reporter {reporter} is an agent, so the ticket comes to you: will you answer the thread in T3 Code?"),
            None => "Will you answer the thread in T3 Code?".to_string(),
        };
        let _ = TaskService::update_with_context(&mut storage, ticket_id, patch, crate::services::task_service::TaskUpdateContext::automation_disabled());
        let _ = TaskService::add_comment_with_context(&mut storage, ticket_id, message, crate::services::task_service::CommentContext::automation());
        let _ = TaskService::ask_question_with_context(
            &mut storage,
            ticket_id,
            &prompt,
            waiting_thread_question(),
            crate::services::task_service::CommentContext::automation(),
        );
    }
    update_job(job_id, |state| {
        state.record.last_message = Some(message.to_string());
        record_and_emit(state, "agent_job_progress", Some(message.to_string()));
    });
}

/// The hand-back's options: the owner answers in a click, not in prose
/// (standards `repos.ts` check `ask`, DEV-1408).
fn waiting_thread_question() -> crate::types::CommentQuestion {
    let option = |key: &str, label: &str| crate::types::QuestionOption { key: key.to_string(), label: label.to_string(), set: None, extra: Default::default() };
    crate::types::CommentQuestion {
        options: vec![option("thread", "I answer in the T3 Code thread"), option("restart", "Restart the agent job instead")],
        recommended: Some("thread".to_string()),
        multiple: false,
        other: true,
        extra: Default::default(),
    }
}

/// Who answers a waiting thread on an agent-filed ticket: the person running
/// lotar, else the project's default assignee, else the person at this machine
/// (git, OS account). An agent's lotar runs as the agent
/// (`LOTAR_DEFAULT_REPORTER=claude`), so the current user alone handed the
/// ticket back to an agent (DEV-1526).
fn waiting_ticket_person(tasks_dir: &std::path::Path, config: &ResolvedConfig) -> Option<String> {
    let person = |name: &String| {
        let name = name.trim();
        !name.is_empty() && !crate::utils::member::is_builtin_directive(name) && !crate::utils::member::names_nobody(name) && !is_agent_identity(name, config)
    };
    crate::utils::identity::resolve_current_user(Some(tasks_dir))
        .filter(person)
        .or_else(|| config.default_assignee.clone().filter(person))
        .or_else(|| {
            let ctx = crate::utils::identity::DetectContext { tasks_root: Some(tasks_dir), project: None };
            crate::utils::identity_detectors::detect_local_person(&ctx).map(|found| found.user).filter(person)
        })
        .map(|name| name.trim().to_string())
}

/// An agent's name, not a person's: a runner (`claude`, `codex`), lotar's
/// own `automation`, or an agent profile (`@fix`, `triage`).
fn is_agent_identity(name: &str, config: &ResolvedConfig) -> bool {
    let name = name.trim();
    let bare = name.trim_start_matches('@');
    name.starts_with('@')
        || bare.eq_ignore_ascii_case("automation")
        || crate::config::types::AgentRunnerKind::NAMES.iter().any(|runner| runner.eq_ignore_ascii_case(bare))
        || config.agent().agent_profiles.keys().any(|profile| crate::types::eq_letters(profile, bare))
}

/// Link the agent's session (a T3 Code thread) on the ticket, so the owner
/// and other agents find it.
pub(super) fn link_session(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, link: &str) {
    let mut storage = Storage::new(tasks_dir);
    if let Err(err) = crate::services::reference_service::ReferenceService::attach_link_reference(&mut storage, ticket_id, link) {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(format!("Could not link the session {link} on {ticket_id}: {err}")));
        });
    }
}

/// The link of the latest `session.started` in a session's events.
pub(super) fn last_session_link(events: &[harnessmux::Event]) -> Option<&str> {
    events.iter().rev().find_map(|event| match &event.body {
        harnessmux::EventBody::SessionStarted { link, .. } => Some(link.as_deref()),
        _ => None,
    })?
}

/// The job's place in `dir`: a continued session's working directory, the
/// main checkout or one of its worktrees.
pub fn worktree_context_at(tasks_dir: &std::path::Path, dir: &std::path::Path) -> WorktreeContext {
    let canonical = |path: &std::path::Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let in_main = resolve_repo_root(tasks_dir).is_none_or(|root| canonical(&root) == canonical(dir));
    if in_main {
        return WorktreeContext { working_dir: dir.to_path_buf(), worktree_path: None, worktree_branch: None, note: None };
    }
    let head = git_command(dir).args(["symbolic-ref", "--quiet", "--short", "HEAD"]).current_dir(dir).output().ok();
    let branch = head.filter(|output| output.status.success()).map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string());
    WorktreeContext {
        working_dir: dir.to_path_buf(),
        worktree_path: Some(dir.to_path_buf()),
        worktree_branch: branch.filter(|branch| !branch.is_empty()),
        note: None,
    }
}

/// A continued session's place in `dir`. As in `prepare_worktree`, a checkout
/// a failed setup left half-made is completed (DEV-2496), and a worktree's
/// mass deletion (DEV-1048) is restored, or the job refuses to start when the
/// branch has commits beyond main.
pub(super) fn continued_worktree_context(tasks_dir: &std::path::Path, dir: &std::path::Path, config: &ResolvedConfig) -> LoTaRResult<WorktreeContext> {
    let mut context = worktree_context_at(tasks_dir, dir);
    if config.agent().agent_worktree.enabled
        && let Some(path) = context.worktree_path.as_ref()
        && let Some(repo_root) = resolve_repo_root(tasks_dir)
    {
        // A session's folder can be one that isn't a worktree's top.
        let finished = if path.join(".git").exists() { finish_checkout(&repo_root, path)? } else { None };
        context.note = join_notes(finished, restore_mass_deletion(&repo_root, path)?);
    }
    Ok(context)
}
