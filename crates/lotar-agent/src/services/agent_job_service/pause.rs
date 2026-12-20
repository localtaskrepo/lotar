//! Pauses on usage limits, sign-in or signing failures, and the queue pause.

use super::*;

/// Output lines that show commit signing failing (DEV-604): the signer's
/// own words first (an unreachable signing agent), then git's.
pub(super) const SIGNING_FAILURES: [&str; 6] =
    ["couldn't find key in agent", "agent refused operation", "cannot run gpg", "signing failed", "gpg failed to sign", "failed to sign the data"];
/// Output lines that show a full disk.
pub(super) const DISK_FULL: [&str; 3] = ["no space left on device", "enospc", "os error 28"];

/// The pause `texts` call for and the line that shows it, by the first
/// pattern any line matches. A full disk wins over signing: it holds every
/// job.
pub(super) fn pause_cause_in<'a>(texts: impl IntoIterator<Item = &'a str>) -> Option<(PauseReason, String)> {
    let lines: Vec<(&str, String)> = texts.into_iter().flat_map(str::lines).map(|line| (line, line.to_lowercase())).collect();
    [(PauseReason::Disk, &DISK_FULL[..]), (PauseReason::Signing, &SIGNING_FAILURES[..])].into_iter().find_map(|(reason, patterns)| {
        let (line, _) = patterns.iter().find_map(|pattern| lines.iter().find(|(_, lower)| lower.contains(pattern)))?;
        Some((reason, line.trim().chars().take(300).collect()))
    })
}

/// The output a failed job's pause is read from: LoTaR's note on the
/// failure, the agent's last message and its last 10 events. Not the whole
/// log: an agent that only talked about a full disk doesn't pause the queue.
pub(super) fn failure_texts(job_id: &str, note: Option<&str>) -> Vec<String> {
    JOB_REGISTRY
        .lock()
        .ok()
        .and_then(|registry| {
            let state = registry.jobs.get(job_id)?;
            let events = state.events.iter().rev().take(10).filter_map(|event| event.message.clone());
            Some(note.map(str::to_string).into_iter().chain(state.record.last_message.clone()).chain(events).collect())
        })
        .unwrap_or_default()
}

/// Texts of a runner's failure that show its login failing, besides the
/// ones harnessmux types `auth_required`: T3 Code's and Claude Code's own
/// words for an expired login (DEV-835).
pub(super) const AUTH_FAILURES: [&str; 3] = ["could not authenticate", "authentication required", "login reached its time limit"];

/// The line of the runner's failure report that shows the provider's login
/// failing, trimmed. Only the runner's reports count (`runner_errors`), not
/// the agent's messages: an agent that talked about a login error fails.
pub(super) fn auth_failure(job_id: &str) -> Option<String> {
    let errors = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.runner_errors.clone()))?;
    auth_failure_in(&errors)
}

pub(super) fn auth_failure_in(errors: &[harnessmux::Failure]) -> Option<String> {
    errors.iter().find_map(|failure| {
        let lower = failure.error.to_lowercase();
        let auth = failure.kind == harnessmux::FailureKind::AuthRequired || AUTH_FAILURES.iter().any(|text| lower.contains(text));
        let line = failure.error.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("the provider's login failed");
        auth.then(|| line.chars().take(300).collect())
    })
}

/// The pause a failed job's output calls for ([`failure_texts`]).
pub(super) fn pause_cause(job_id: &str, note: Option<&str>) -> Option<(PauseReason, String)> {
    pause_cause_in(failure_texts(job_id, note).iter().map(String::as_str))
}

/// Pause a job that stopped on a provider's usage limit (DEV-584): its retry
/// is queued first, on the same profile, to start after the reset (or the
/// default wait when the provider names no time). The ticket keeps its
/// status and assignee; the status and assignee change the job recorded goes
/// with the retry. The job's note and when it runs again; `None` when the
/// runner reported no limit or the job can't be retried (taken over from
/// another process). Only the runner's failure reports count
/// (`runner_errors`, their kind first, DEV-711): the agent's messages and
/// tool calls are its words, and a failed job that only talked about a rate
/// limit fails.
pub(super) fn usage_limit_pause(job_id: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig) -> Option<(String, String)> {
    let (request, unrouted, fallback_kept_off, ticket_id, runner, errors, session, cached_agy_usage) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let state = registry.jobs.get(job_id)?;
        Some((
            state.request.clone()?,
            state.unrouted_request.clone(),
            (state.fallback_not_before.clone(), state.fallback_limited.clone()),
            state.record.ticket_id.clone(),
            state.record.runner.clone(),
            state.runner_errors.clone(),
            state.record.session_id.clone(),
            state.antigravity_usage.clone(),
        ))
    })?;
    let now = Timestamp::now();
    let mut limit = crate::services::usage_limit::of_failures(&errors, now)?;
    // T3 Code's error names no reset; the agent's reply in the thread does
    // ("resets 1pm (America/Los_Angeles)"), so the retry waits for it rather
    // than every hour (DEV-833).
    if limit.resets_at.is_none() {
        limit.resets_at = crate::services::usage_limit::reset_named_in(failure_texts(job_id, None).iter().map(String::as_str), now);
    }
    // The only reading Codex and T3 Code give (DEV-862); a reset too far
    // away to believe is left out, as the retry leaves it.
    let profile = resolve_profile(config, &request).unwrap_or_else(|_| AgentProfileDetail {
        runner: runner.clone(),
        provider: request.provider.clone(),
        model: request.model.clone(),
        ..AgentProfileDetail::default()
    });
    let providers = crate::services::provider_registry::ProviderRegistry::of(config);
    let mut source = crate::services::provider_usage::Source::of(&providers, &profile);
    // An `agy` provider's third-party quota counts under its usage group: the
    // job's model named it already, or the agent's reply says so.
    let agy = providers.of_usage(&source.provider).filter(|spec| spec.usage_reader == crate::config::types::AgentUsageReader::Agy);
    let third_party = agy.and_then(|spec| {
        if !spec.name.eq_ignore_ascii_case(&source.provider) {
            Some(source.provider.clone())
        } else if limit.line.to_ascii_lowercase().contains("third-party quota reached") {
            let group = crate::services::provider_usage::agy_group(spec);
            update_job(job_id, |state| {
                state.scope.provider = group.clone();
            });
            Some(group)
        } else {
            None
        }
    });
    if let Some(group) = &third_party {
        source.provider = group.clone();
    }
    let agy_readings = cached_agy_usage.unwrap_or_else(|| crate::services::provider_usage::record_agy_usage(&providers, &source, &profile, job_id));
    if limit.resets_at.is_none() {
        // When Antigravity's error omits a reset timestamp, take the latest reset of rejected buckets in the job's own model group.
        limit.resets_at = crate::services::provider_usage::antigravity_rejected_reset(&agy_readings, &source.provider);
    }
    let named_reset = limit.resets_at.filter(|_| limit.ignored_reset(now).is_none());
    crate::services::provider_usage::record(crate::services::provider_usage::UsageReading::rejected(&source, &limit.line, named_reset, job_id, now));
    let resumes_at = limit.resume_at(now).to_rfc3339();
    let provider = third_party.unwrap_or_else(|| profile.provider.clone().unwrap_or_else(|| runner.clone()));
    let record =
        (runner == AgentRunnerKind::T3.as_str()).then(|| session.and_then(|name| crate::services::agent_runner::registry().load(&name).ok())).flatten();
    let thread = record.as_ref().and_then(|record| record.agent_session.clone());
    // A job on its usage fallback retries on the profile's usual route, in
    // a fresh thread, without waiting for the reset; only this retry keeps
    // off the fallback's provider until then; the profile's other fallback
    // entries still take it (DEV-1092). T3 Code would resume the paused turn
    // at the reset beside the retry: the thread is settled first, which turns
    // that off, and the job waits for the reset as before when it can't be
    // (DEV-963).
    let rerouted =
        unrouted.is_some() && record.as_ref().zip(thread.as_deref()).is_none_or(|(record, thread)| settle_paused_thread(tasks_dir, record, &profile, thread));
    let (mut request, (fallback_not_before, fallback_limited)) = match unrouted.filter(|_| rerouted) {
        Some(mut unrouted) => {
            unrouted.session = Some(AgentSession::Fresh);
            let limits = FallbackLimit::add(&fallback_kept_off.1, job_provider(&providers, &profile), resumes_at.clone());
            let latest = limits.iter().map(|limit| limit.until.clone()).max_by_key(|at| time::parse_rfc3339(at).ok());
            (unrouted, (latest, limits))
        }
        None => (request, fallback_kept_off),
    };
    request.ticket_id = ticket_id;
    // T3 Code pauses the thread's turn and resumes it at the reset by
    // itself: the retry runs in that thread, so each retry while the limit
    // lasts doesn't leave one more thread that comes back then (DEV-833).
    let same_thread = !rerouted && thread.is_some();
    if same_thread {
        request.session = Some(AgentSession::Continue);
    }
    save_retry(tasks_dir, job_id, &request.ticket_id, |carried| {
        let mut retry = AgentQueueEntry::retry_of(&request, None, carried);
        retry.not_before = (!rerouted).then(|| resumes_at.clone());
        retry.fallback_not_before = fallback_not_before;
        retry.fallback_limited = fallback_limited;
        AgentQueueService::requeue_first(tasks_dir, &retry)
    })?;
    let profile = request.agent.as_deref().map_or_else(|| format!("the {runner} runner"), |agent| format!("@{agent}"));
    let when = match (limit.resets_at, limit.ignored_reset(now)) {
        (_, Some(ignored)) => format!("after the default wait (ignored the named reset {}, more than 7 days away)", ignored.to_rfc3339()),
        (Some(_), None) => "after the reset".to_string(),
        (None, None) => "after the default wait (the provider named no reset time)".to_string(),
    };
    let thread = if same_thread { ", in the same T3 Code thread" } else { "" };
    let note = if rerouted {
        format!(
            "Paused, not failed: {provider}, this job's usage fallback, hit its usage limit ({}). The job runs again in a fresh thread, on {profile}'s usual route once its provider's hold ends or on another usage fallback entry; it keeps off {provider} until {resumes_at}, {when}.",
            limit.line
        )
    } else {
        format!("Paused, not failed: {provider} hit its usage limit ({}). The job runs again on {profile}{thread} at {resumes_at}, {when}.", limit.line)
    };
    Some((note, resumes_at))
}

/// Settle the T3 Code thread whose turn T3 Code paused at a usage limit, so
/// it doesn't resume the turn at the reset. Whether it is settled. It goes
/// to the T3 Code the session ran on: a profile's own `T3CODE_HOME` or
/// command names another server than the global agent table.
pub(super) fn settle_paused_thread(
    tasks_dir: &std::path::Path,
    record: &harnessmux::registry::SessionRecord,
    profile: &AgentProfileDetail,
    thread: &str,
) -> bool {
    session_t3_cli(record, profile).or_else(|| t3_cli(tasks_dir)).is_some_and(|cli| crate::services::t3_thread_api::settle_thread(&cli, thread).is_ok())
}

/// T3's CLI as harnessmux's t3 backend ran it for the session: the job's
/// agent command with its arguments (a profile's `command` and `args` win),
/// the agent table's env with the session's on top, in the session's
/// directory.
pub(super) fn session_t3_cli(record: &harnessmux::registry::SessionRecord, profile: &AgentProfileDetail) -> Option<T3Cli> {
    let table = crate::services::agent_runner::job_agent_table(&record.agent, profile).ok()?;
    let spec = table.get(&record.agent).ok()?;
    let (program, args) = block_on(spec.launch_command()).ok()?;
    let env = spec.env.iter().chain(&record.profile.env).map(|(key, value)| (key.clone(), value.clone())).collect();
    Some(T3Cli { program, args, env, cwd: record.cwd.clone() })
}

/// Save the job's retry with the status and assignee change the agent
/// recorded during the job (a hand-back) and the ticket's state now. The
/// job records no change after this: one made while it still ends is the
/// ticket's, which the retry's carried change gives way to (DEV-752). When
/// `save` fails the job fails instead and its end applies the recorded
/// change, without a field the ticket changed in meanwhile (DEV-756).
pub(super) fn save_retry<T, E>(
    tasks_dir: &std::path::Path,
    job_id: &str,
    ticket_id: &str,
    save: impl FnOnce(Option<CarriedOutcome>) -> Result<T, E>,
) -> Option<T> {
    let at_close = ticket_state(tasks_dir, ticket_id);
    let carried = crate::services::agent_active_jobs::close_outcome(tasks_dir, job_id)
        .filter(|outcome| !outcome.is_empty())
        .zip(at_close.clone())
        .map(|(outcome, (status_at_pause, assignee_at_pause))| CarriedOutcome { outcome, status_at_pause, assignee_at_pause });
    let saved = save(carried).ok();
    if saved.is_none() {
        crate::services::agent_active_jobs::reopen_outcome(tasks_dir, job_id, |mut outcome| {
            if let (Some((status_at_close, assignee_at_close)), Some((status, assignee))) = (&at_close, ticket_state(tasks_dir, ticket_id)) {
                if status != *status_at_close {
                    outcome.status = None;
                }
                if assignee != *assignee_at_close {
                    outcome.assignee = None;
                }
            }
            Some(outcome)
        });
    }
    saved
}

/// Pause the queue for a job that failed on `reason` and queue its retry
/// first: with `retry_commit` only its commit, in its worktree. The note
/// for the job; `None` when it fails as before: it can't be retried (taken
/// over from another process), the queue can't be paused, or signing
/// failed a job that doesn't commit, which such a pause wouldn't hold. A
/// login pause holds the jobs on the job's provider. Also whether this job
/// opened the pause, rather than joined an open one.
pub(super) fn pause_queue(job_id: &str, tasks_dir: &std::path::Path, reason: PauseReason, line: &str, retry_commit: bool) -> Option<(String, bool)> {
    let (mut request, fallback_kept_off, ticket_id, worktree, branch, provider, since, main_head) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let state = registry.jobs.get(job_id).filter(|state| reason != PauseReason::Signing || state.scope.commits || state.commit_retry.is_some())?;
        let provider = (reason == PauseReason::Auth).then(|| state.scope.provider.clone());
        // A job on its usage fallback retries on the profile's usual route,
        // in a fresh thread rather than the fallback's (DEV-963).
        let unrouted = state.unrouted_request.clone().map(|request| AgentJobCreateRequest { session: Some(AgentSession::Fresh), ..request });
        Some((
            unrouted.or_else(|| state.request.clone())?,
            (state.fallback_not_before.clone(), state.fallback_limited.clone()),
            state.record.ticket_id.clone(),
            state.record.worktree_path.clone(),
            state.record.worktree_branch.clone(),
            provider,
            checks_since(state),
            state.main_head_at_start.clone(),
        ))
    })?;
    let commit_retry = worktree.filter(|_| retry_commit).map(|worktree_path| CommitRetry {
        job_id: job_id.to_string(),
        worktree_path,
        worktree_branch: branch,
        checks_since: since,
        main_head_at_start: main_head,
    });
    let retry = if commit_retry.is_some() { "retries only its commit (the work stays in its worktree)" } else { "runs again" };
    // A status or assignee the agent set during the job (a hand-back) goes
    // with the retry, which applies it when it ends.
    request.ticket_id = ticket_id;
    let (pause, opened) = save_retry(tasks_dir, job_id, &request.ticket_id, |carried| {
        let mut retry = AgentQueueEntry::retry_of(&request, commit_retry, carried);
        (retry.fallback_not_before, retry.fallback_limited) = fallback_kept_off.clone();
        AgentQueueService::pause(tasks_dir, reason, provider.as_deref(), line, job_id, &retry)
    })?;
    let note = format!(
        "Paused, not failed: {} ({line}). The queue holds {} and tries one again at {}; this job {retry} first. The first of them that completes ends the pause.",
        pause.describe(),
        pause.scope(),
        pause.next_try_at
    );
    Some((note, opened))
}
