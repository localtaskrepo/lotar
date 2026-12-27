//! Placing jobs on this machine's slots; on agent hosts with feature
//! `machine` ([`super::host_placement`]).

use super::*;
use crate::services::launch_gate::JobKind;

/// The waiting job takes a slot on this machine when its gates are open and
/// one is free: `None`, and it counts from now on; else why it waits. The
/// jobs of all processes that wait so hold no slot, and claim one at a
/// time under a shared lock (DEV-978). Its provider's slot is taken in the
/// machine's ledger, and it stops waiting under the ledger's lock, so a
/// worker in another tasks folder counts it (DEV-1108).
#[cfg(feature = "machine")]
pub(super) fn claim_mac_slot(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, is_merge_job: bool) -> Option<String> {
    // A `light` profile's job passes the CPU load hold and the load supervisor (DEV-1266).
    let agent = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).and_then(|state| state.record.agent_profile.clone()));
    let light = profile_light(tasks_dir, ticket_id, agent.as_deref(), is_merge_job);
    let Some(_lock) = crate::services::agent_active_jobs::lock_mac_slots() else {
        return Some("waits for a slot on this machine: another job claims one".to_string());
    };
    if let Some(hold) = crate::services::launch_gate::first_hold(tasks_dir, JobKind { light, merge: is_merge_job }) {
        return Some(format!("waits for {} on this machine: {}", hold.waits_for, hold.description));
    }
    let (own, providers, provider) = JOB_REGISTRY
        .lock()
        .map(|registry| {
            (slot_jobs(&registry), own_providers(&registry), registry.jobs.get(job_id).map(|state| state.scope.provider.clone()).unwrap_or_default())
        })
        .unwrap_or_default();
    // Back from its host, the job counts under the provider gate again
    // once it claims a slot here (DEV-1101); until then it counts nowhere.
    // The ledger is taken after the registry's lock is let go.
    let mut slots = crate::services::provider_gate::ProviderSlots::admit(tasks_dir, &providers);
    let why = slots.wait_reason(&provider).or_else(|| AgentQueueService::mac_slot_wait_reason(tasks_dir, ticket_id, job_id, &own, light).ok().flatten());
    if let Some(why) = why {
        return Some(format!("waits for a slot on this machine: {why}"));
    }
    slots.reserve(tasks_dir, ticket_id, &provider);
    crate::services::agent_active_jobs::clear_mac_waiting(tasks_dir, job_id);
    None
}

#[cfg(feature = "machine")]
/// Wait until this machine takes a job its agent host couldn't take (DEV-901,
/// DEV-978); `false` when it was cancelled meanwhile.
pub(super) fn wait_for_mac_slot(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, is_merge_job: bool) -> bool {
    // Each kind of wait is noted once, not each changed reading.
    let mut noted: Option<String> = None;
    loop {
        match claim_mac_slot(job_id, tasks_dir, ticket_id, is_merge_job) {
            None => return true,
            Some(why) if noted.as_deref() != why.split(':').next() => {
                update_job(job_id, |state| {
                    let mut text = why.clone();
                    if let Some(first) = text.get_mut(..1) {
                        first.make_ascii_uppercase();
                    }
                    record_and_emit(state, "agent_job_progress", Some(text));
                });
                noted = why.split(':').next().map(str::to_string);
            }
            Some(_) => {}
        }
        if wait_cancelled(job_id, tasks_dir) {
            crate::services::agent_active_jobs::clear_mac_waiting(tasks_dir, job_id);
            return false;
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// Why a job for the ticket waits under `agent.worktree.max_parallel_jobs`:
/// the queue worker's rule, with the jobs that hold this process's slots.
/// A `light` job passes the load supervisor (DEV-1266), any other waits
/// behind the claims ranked over `rank` (DEV-2143).
pub(super) fn slot_wait_reason(
    registry: &JobRegistry,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    light: bool,
    rank: QueueRank,
) -> LoTaRResult<Option<String>> {
    crate::services::agent_queue_service::AgentQueueService::slot_wait_reason(tasks_dir, ticket_id, &slot_jobs(registry), light, rank)
}

/// [`slot_wait_reason`], but a job this machine has no slot for runs on its
/// profile's agent host when that has room (DEV-901): `None`, and the job
/// holds a slot there. Else why it waits, with why not on the host.
pub(super) fn host_or_wait(
    registry: &JobRegistry,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    agent: Option<&str>,
    job_id: &str,
    light: bool,
    rank: QueueRank,
) -> LoTaRResult<Option<String>> {
    let Some(reason) = slot_wait_reason(registry, tasks_dir, ticket_id, light, rank)? else {
        return Ok(None);
    };
    Ok(host_or(tasks_dir, ticket_id, agent, job_id, reason))
}

/// Whether this machine takes no new job now: a launch gate holds a job
/// of this kind (DEV-1212), such as memory or CPU (DEV-623, DEV-978), which
/// a `light` job passes when only CPU is short (DEV-1266), or disk
/// (DEV-837), which a merge job passes: a merged ticket's worktree goes,
/// which frees disk.
pub(super) fn mac_held(tasks_dir: &std::path::Path, is_merge_job: bool, light: bool) -> bool {
    crate::services::launch_gate::first_hold(tasks_dir, JobKind { light, merge: is_merge_job }).is_some()
}

/// Whether a job this machine holds back may go to its agent host: only
/// gates whose holds an agent host takes hold it, such as memory or CPU,
/// not disk (DEV-978). A hosted job sets up its worktree here first, which
/// a full disk would fail; a merge job passes the disk gate.
pub(super) fn host_takes_held(tasks_dir: &std::path::Path, is_merge_job: bool, light: bool) -> bool {
    let job = JobKind { light, merge: is_merge_job };
    let holds: Vec<_> = crate::services::launch_gate::holds(tasks_dir).into_iter().filter(|hold| hold.holds(job)).collect();
    !holds.is_empty() && holds.iter().all(|hold| hold.host_takes)
}

/// The jobs (ticket, job id) that hold one of this process's slots: those
/// dispatched or still running, not those waiting in its queue.
pub(super) fn slot_jobs(registry: &JobRegistry) -> Vec<(String, String)> {
    let waiting: HashSet<&str> = registry.pending_queue.iter().map(|pending| pending.job_id.as_str()).collect();
    let mut jobs: HashSet<(String, String)> =
        registry.active_by_ticket.iter().filter(|(_, job)| !waiting.contains(job.as_str())).map(|(ticket, job)| (ticket.clone(), job.clone())).collect();
    jobs.extend(registry.jobs.iter().filter(|(_, state)| state.worker_running).map(|(job, state)| (state.record.ticket_id.clone(), job.clone())));
    jobs.into_iter().collect()
}

/// Without feature `machine` there are no agent hosts: a job this machine
/// can't take waits for `reason`.
#[cfg(not(feature = "machine"))]
pub(super) fn host_or(_tasks_dir: &std::path::Path, _ticket_id: &str, _agent: Option<&str>, _job_id: &str, reason: String) -> Option<String> {
    Some(reason)
}

/// Without feature `machine` there are no agent hosts to take a held job.
#[cfg(not(feature = "machine"))]
pub(super) fn host_while_held(_tasks_dir: &std::path::Path, _ticket_id: &str, _agent: Option<&str>, _job_id: &str) -> bool {
    false
}

/// The agent host the job runs on (DEV-901).
#[cfg(feature = "machine")]
pub(crate) fn job_host(job_id: &str) -> Option<String> {
    crate::services::agent_hosts::job_host(job_id)
}

/// Without feature `machine` every job runs on this machine.
#[cfg(not(feature = "machine"))]
pub(crate) fn job_host(_job_id: &str) -> Option<String> {
    None
}

/// Frees the slot the job holds on its agent host, if any.
#[cfg(feature = "machine")]
pub(super) fn release_host(job_id: &str) {
    crate::services::agent_hosts::release(job_id);
}

#[cfg(not(feature = "machine"))]
pub(super) fn release_host(_job_id: &str) {}

/// Without feature `machine` no job is placed on an agent host.
#[cfg(not(feature = "machine"))]
pub(super) fn placed_host(
    _job_id: &str,
    _tasks_dir: &std::path::Path,
    _ticket_id: &str,
    _config: &ResolvedConfig,
) -> Option<(String, Option<crate::config::types::AgentHostConfig>)> {
    None
}
