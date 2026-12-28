//! Pauses on usage limits, sign-in, network or signing failures, and the queue pause.

use super::*;

/// Output lines that show commit signing failing (DEV-604): the signer's
/// own words first (an unreachable signing agent), then git's. The last one
/// ends every commit git couldn't sign, whatever the signer printed
/// (DEV-2226).
pub(super) const SIGNING_FAILURES: [&str; 7] = [
    "couldn't find key in agent",
    "agent refused operation",
    "cannot run gpg",
    "signing failed",
    "gpg failed to sign",
    "failed to sign the data",
    "failed to write commit object",
];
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

/// Texts of a runner's failure that show the provider's API can't be
/// reached (DEV-1862), by the agents' own words: Claude Code's, then
/// Codex's and Copilot's. Not harnessmux's `transport`, which it also gives
/// an agent process that went away.
const NETWORK_FAILURES: [&str; 8] = [
    "can't reach the api server",
    "api error: connection refused",
    "api error: connection error",
    "api error: no internet route",
    "api error: request timed out",
    "error sending request for url",
    "failed native model http request",
    "capierror: connection error",
];
/// Connection error codes that count on a line that names the API: the
/// agent's own commands fail with them too.
const NETWORK_CODES: [&str; 8] = ["enotfound", "eai_again", "econnrefused", "etimedout", "enetunreach", "enetdown", "ehostunreach", "ehostdown"];

/// The line of the runner's failure report that shows the provider's API
/// can't be reached, trimmed. As for a login ([`auth_failure`]), only the
/// runner's reports count.
pub(super) fn network_failure(job_id: &str) -> Option<String> {
    let errors = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.runner_errors.clone()))?;
    network_failure_in(&errors)
}

pub(super) fn network_failure_in(errors: &[harnessmux::Failure]) -> Option<String> {
    errors.iter().flat_map(|failure| failure.error.lines()).find_map(|line| {
        let lower = line.to_lowercase().replace('\u{2019}', "'");
        let names_api = lower.contains("api error") || lower.contains("connect to api");
        let unreachable = NETWORK_FAILURES.iter().any(|text| lower.contains(text)) || (names_api && NETWORK_CODES.iter().any(|code| lower.contains(code)));
        unreachable.then(|| line.trim().chars().take(300).collect())
    })
}

/// The line of the runner's failure report that says its server on this
/// machine doesn't run (DEV-1871), trimmed. A job on an agent host starts and
/// is followed through this server too (DEV-1892).
pub(super) fn server_failure(job_id: &str) -> Option<String> {
    let (runner, errors) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let state = registry.jobs.get(job_id)?;
        Some((state.scope.runner.clone(), state.runner_errors.clone()))
    })?;
    let backend = runner_backend_named(&runner);
    let line = errors.iter().flat_map(|failure| failure.error.lines()).find(|line| backend.server_down(line))?;
    Some(line.trim().chars().take(300).collect())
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
    let (request, unrouted, fallback_kept_off, ticket_id, runner, errors, session) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let state = registry.jobs.get(job_id)?;
        Some((
            state.request.clone()?,
            state.unrouted_request.clone(),
            (state.fallback_not_before.clone(), state.fallback_limited.clone()),
            state.record.ticket_id.clone(),
            state.record.runner.clone(),
            state.runner_errors.clone(),
            state.record.session_id.clone(),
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
    // `avoid_author` moves a job to a usage fallback entry when it starts,
    // which its request doesn't say: the limit is that entry's (DEV-1839).
    let author_moved = author_routed(tasks_dir, config, &ticket_id, &request);
    let unrouted = unrouted.or_else(|| author_moved.is_some().then(|| request.clone()));
    let profile = author_moved.or_else(|| resolve_profile(config, &request).ok()).unwrap_or_else(|| AgentProfileDetail {
        runner: runner.clone(),
        provider: request.provider.clone(),
        model: request.model.clone(),
        ..AgentProfileDetail::default()
    });
    let third_party = record_limit_reading(job_id, config, &profile, &mut limit, now);
    let resumes_at = limit.resume_at(now).to_rfc3339();
    let providers = crate::services::provider_registry::ProviderRegistry::of(config);
    let provider = third_party.unwrap_or_else(|| profile.provider.clone().unwrap_or_else(|| runner.clone()));
    let backend = runner_backend_named(&runner);
    let paused = backend.paused_thread(session.as_deref());
    let thread = paused.as_ref().map(|(_, thread)| thread.clone());
    // A job on its usage fallback retries on the profile's usual route, in
    // a fresh thread, without waiting for the reset; only this retry keeps
    // off the fallback's provider until then; the profile's other fallback
    // entries still take it (DEV-1092). T3 Code would resume the paused turn
    // at the reset beside the retry: the thread is settled first, which turns
    // that off, and the job waits for the reset as before when it can't be
    // (DEV-963).
    let rerouted = unrouted.is_some() && paused.as_ref().is_none_or(|(record, thread)| backend.settle_paused(tasks_dir, record, &profile, thread));
    let (mut request, (fallback_not_before, fallback_limited)) = match unrouted.filter(|_| rerouted) {
        Some(mut unrouted) => {
            unrouted.session = Some(AgentSession::Fresh);
            let limits = FallbackLimit::add(&fallback_kept_off.1, job_provider(&providers, &profile), resumes_at.clone());
            let latest = limits.iter().map(|limit| limit.until.clone()).max_by_key(|at| time::parse_rfc3339(at).ok());
            (unrouted, (latest, limits))
        }
        None => (request, fallback_kept_off),
    };
    // `avoid_author` sends the retry to its entry again: when that one's
    // provider is limited, the retry waits for it unless another entry can
    // take it (DEV-1839).
    let author_limit = author_routed(tasks_dir, config, &ticket_id, &request).filter(|_| rerouted).and_then(|routed| {
        let provider = job_provider(&providers, &routed);
        fallback_limited.iter().find(|limit| limit.provider == provider && limit.waits()).cloned()
    });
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
        retry.not_before = if rerouted { author_limit.as_ref().map(|limit| limit.until.clone()) } else { Some(resumes_at.clone()) };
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
        let route = match &author_limit {
            Some(limit) => format!("on another usage fallback entry of {profile}, or on {} at {}", limit.provider, limit.until),
            None => format!("on {profile}'s usual route once its provider's hold ends or on another usage fallback entry"),
        };
        format!(
            "Paused, not failed: {provider}, this job's usage fallback, hit its usage limit ({}). The job runs again in a fresh thread, {route}; it keeps off {provider} until {resumes_at}, {when}.",
            limit.line
        )
    } else {
        format!("Paused, not failed: {provider} hit its usage limit ({}). The job runs again on {profile}{thread} at {resumes_at}, {when}.", limit.line)
    };
    Some((note, resumes_at))
}

/// Records the usage limit a paused job ran into (DEV-862): the only
/// reading Codex and T3 Code give; a reset too far away to believe is left
/// out, as the retry leaves it. An Antigravity reset the error omits comes
/// from its quota readings. The third-party quota group the job's limit
/// counts under, if any.
#[cfg(feature = "machine")]
fn record_limit_reading(
    job_id: &str,
    config: &ResolvedConfig,
    profile: &AgentProfileDetail,
    limit: &mut crate::services::usage_limit::UsageLimit,
    now: Timestamp,
) -> Option<String> {
    let cached = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id)?.antigravity_usage.clone());
    let providers = crate::services::provider_registry::ProviderRegistry::of(config);
    let mut source = crate::services::provider_registry::UsageSource::of(&providers, profile);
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
    let agy_readings = cached.unwrap_or_else(|| crate::services::provider_usage::record_agy_usage(&providers, &source, profile, job_id));
    if limit.resets_at.is_none() {
        // When Antigravity's error omits a reset timestamp, take the latest reset of rejected buckets in the job's own model group.
        limit.resets_at = crate::services::provider_usage::antigravity_rejected_reset(&agy_readings, &source.provider);
    }
    let named_reset = limit.resets_at.filter(|_| limit.ignored_reset(now).is_none());
    crate::services::provider_usage::record(crate::services::provider_usage::UsageReading::rejected(&source, &limit.line, named_reset, job_id, now));
    third_party
}

/// Without feature `machine` lotar keeps no usage readings.
#[cfg(not(feature = "machine"))]
fn record_limit_reading(
    _job_id: &str,
    _config: &ResolvedConfig,
    _profile: &AgentProfileDetail,
    _limit: &mut crate::services::usage_limit::UsageLimit,
    _now: Timestamp,
) -> Option<String> {
    None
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

/// End a job that followed a run a background task started, for whose ticket
/// a retry after a usage limit still waits: that run wasn't the paused work,
/// so the job pauses until the retry, whose time and request stay. The job's
/// note and that time. `None` when the job ends like any other: it is no such
/// job, or the run was the paused work after all, and the retry goes: it gave
/// the review's verdict, it handed the ticket back (`handed_back`), or a
/// person wrote in it (DEV-2222).
pub(super) fn keep_waiting_retry(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, completed: bool, handed_back: bool) -> Option<(String, String)> {
    let run = crate::services::agent_active_jobs::woken_run(tasks_dir, job_id)?;
    let at = AgentQueueService::limit_retry(tasks_dir, ticket_id)?.not_before?;
    let record = job_record(job_id).filter(|record| record.status != AgentJobStatus::Cancelled)?;
    let person_wrote = || {
        let thread = AgentJobService::job_thread(tasks_dir, job_id)?;
        let woken = runner_backend_named(&record.runner).woken_by_task(tasks_dir, ticket_id, record.agent_profile.as_deref(), &thread, &run)?;
        Some(!woken)
    };
    if handed_back || gave_verdict(job_id, ticket_id, tasks_dir, completed) || person_wrote() == Some(true) {
        let _ = AgentQueueService::drop_limit_retries(tasks_dir, ticket_id);
        return None;
    }
    save_retry(tasks_dir, job_id, ticket_id, |carried| AgentQueueService::keep_limit_retry(tasks_dir, ticket_id, carried.as_ref()))?;
    let note = format!("Paused, not completed: a background task woke the thread while the job waits for its usage limit. Its retry stays queued for {at}.");
    Some((note, at))
}

/// Whether a pause for `reason` can hold this job and run it again: not a
/// job taken over from another process, nor one that doesn't commit when
/// signing failed.
fn can_pause_for(state: &AgentJobState, reason: PauseReason) -> bool {
    (state.request.is_some() || state.unrouted_request.is_some()) && (reason != PauseReason::Signing || state.scope.commits || state.commit_retry.is_some())
}

/// Whether a step of `job_id` that failed with `err` pauses the queue.
pub(super) fn pauses_on(job_id: &str, err: &str) -> bool {
    pause_cause_in([err])
        .is_some_and(|(reason, _)| JOB_REGISTRY.lock().is_ok_and(|registry| registry.jobs.get(job_id).is_some_and(|state| can_pause_for(state, reason))))
}

/// Pause the queue for a job that failed on `reason` and queue its retry
/// first: with `retry_commit` only its commit, in its worktree. The note
/// for the job; `None` when it fails as before: it can't be retried (taken
/// over from another process), the queue can't be paused, or signing
/// failed a job that doesn't commit, which such a pause wouldn't hold. A
/// login or network pause holds the jobs on the job's provider, a runner
/// pause those on its runner. Also whether this job opened the pause, rather than joined an open one.
pub(super) fn pause_queue(job_id: &str, tasks_dir: &std::path::Path, reason: PauseReason, line: &str, retry_commit: bool) -> Option<(String, bool)> {
    let (mut request, fallback_kept_off, ticket_id, worktree, branch, of, since, main_head) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let state = registry.jobs.get(job_id).filter(|state| can_pause_for(state, reason))?;
        let of = match reason {
            PauseReason::Runner => Some(state.scope.runner.clone()),
            _ => reason.of_provider().then(|| state.scope.provider.clone()),
        };
        // A job on its usage fallback retries on the profile's usual route,
        // in a fresh thread rather than the fallback's (DEV-963).
        let unrouted = state.unrouted_request.clone().map(|request| AgentJobCreateRequest { session: Some(AgentSession::Fresh), ..request });
        Some((
            unrouted.or_else(|| state.request.clone())?,
            (state.fallback_not_before.clone(), state.fallback_limited.clone()),
            state.record.ticket_id.clone(),
            state.record.worktree_path.clone(),
            state.record.worktree_branch.clone(),
            of,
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
    if reason == PauseReason::Runner && of.as_deref().is_some_and(|runner| runner_backend_named(runner).thread_undecided(line)) {
        request.session = Some(AgentSession::Continue);
    }
    let (pause, opened) = save_retry(tasks_dir, job_id, &request.ticket_id, |carried| {
        let mut retry = AgentQueueEntry::retry_of(&request, commit_retry, carried);
        (retry.fallback_not_before, retry.fallback_limited) = fallback_kept_off.clone();
        AgentQueueService::pause(tasks_dir, reason, of.as_deref(), line, job_id, &retry)
    })?;
    let ends = if matches!(reason, PauseReason::Network | PauseReason::Runner) { "gets through" } else { "completes" };
    let note = format!(
        "Paused, not failed: {} ({line}). The queue holds {} and tries one again at {}; this job {retry} first. The first of them that {ends} ends the pause.",
        pause.describe(),
        pause.scope(),
        pause.next_try_at
    );
    Some((note, opened))
}
