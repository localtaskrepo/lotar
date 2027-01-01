//! An upgrade exit lets the merges whose checks run finish first (DEV-2523):
//! the next lotar process can't take a check's result, it ends the check and
//! runs the merge from the start.

use super::check_watch::{Limits, MAX};
use super::*;

const POLL: Duration = Duration::from_millis(200);

/// How long an upgrade exit waits at most: as long as one round of checks
/// may run (`LOTAR_CHECK_LOCK_MAX`), its default when that is no limit.
pub(super) fn limit() -> Duration {
    Limits::from_env().max.unwrap_or(MAX)
}

/// The merge job `job_id` is about to run checks. `false` when this process
/// is waiting to exit for an upgrade and the job's checks hadn't begun before.
pub(super) fn begin_checks(job_id: &str) -> bool {
    let Ok(mut registry) = JOB_REGISTRY.lock() else {
        return true;
    };
    let upgrading = registry.upgrading;
    let Some(state) = registry.jobs.get_mut(job_id) else {
        return true;
    };
    state.checks_begun |= !upgrading;
    state.checks_begun
}

/// The job's agent session runs and its record names it: the next lotar
/// process goes on with it, so an upgrade exit needn't wait for the job.
pub(super) fn session_runs(job_id: &str) {
    if let Ok(mut registry) = JOB_REGISTRY.lock()
        && let Some(state) = registry.jobs.get_mut(job_id)
    {
        state.checks_begun = false;
    }
}

/// Wait up to `limit` until the merges whose checks began have ended, their
/// end rules included, or handed off to an agent session that runs. From now
/// on no other merge begins its checks in this process, so the wait ends.
pub(super) fn wait_for_merge_checks(limit: Duration) {
    let deadline = Instant::now() + limit;
    let checking = |registry: &JobRegistry| -> Vec<(String, String)> {
        let begun = registry.jobs.iter().filter(|(_, state)| state.checks_begun && state.worker_running);
        begun.map(|(id, state)| (id.clone(), state.record.ticket_id.clone())).collect()
    };
    let merges = {
        let Ok(mut registry) = JOB_REGISTRY.lock() else {
            return;
        };
        registry.upgrading = true;
        checking(&registry)
    };
    if merges.is_empty() {
        return;
    }
    let limit = crate::services::text::duration_text(limit);
    let tickets = merges.iter().map(|(_, ticket)| ticket.as_str()).collect::<Vec<_>>().join(", ");
    eprintln!("Waiting up to {limit} for the merge of {tickets} to finish its checks before the exit");
    let note = format!("lotar was upgraded: lotar (pid {}) waits up to {limit} for this merge before it exits.", std::process::id());
    for (id, _) in &merges {
        update_job(id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
    while Instant::now() < deadline && JOB_REGISTRY.lock().is_ok_and(|registry| !checking(&registry).is_empty()) {
        thread::sleep(POLL);
    }
}
