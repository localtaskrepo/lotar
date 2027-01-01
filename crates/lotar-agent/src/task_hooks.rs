//! The task services' calls into automation and agent jobs
//! (`lotar_tasks::hooks`, DEV-634).

use crate::api_types::{DroppedJob, JobOutcome, TaskDTO, TaskUpdate};
use crate::config::types::ResolvedConfig;
use crate::errors::LoTaRResult;
use crate::hooks::{TaskEvent, TaskHooks};
use crate::job_env;
use crate::services::agent_active_jobs;
use crate::services::agent_context_service::AgentContextService;
use crate::services::agent_job_service::{AgentJobService, cleanup_done_ticket_worktree, ended_in_memory, running_jobs_in_memory};
use crate::services::agent_queue_service::AgentQueueService;
use crate::services::automation_service::{AutomationEvent, AutomationService, option_set_patch};
use crate::storage::manager::Storage;
use crate::types::{OptionSet, TaskComment};
use crate::utils::job_identity::{actor_verified, own_work};
use std::collections::HashMap;
use std::path::Path;

/// What an agent job does on a ticket, for the `agent:` filter (DEV-1292).
/// One ticket can be in several: a job that asks a question or that the
/// load supervisor paused still runs, and a paused job's retry is still
/// queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AgentJobState {
    /// A job runs on the ticket.
    Running,
    /// A job waits in the agent queue, or for the ticket's prerequisites.
    Queued,
    /// A running job asks a question and waits for the answer.
    Waiting,
    /// The load supervisor stopped the running job for now (DEV-1241), or a
    /// paused job's retry waits in the queue (DEV-604, DEV-584).
    Paused,
}

impl AgentJobState {
    pub const ALL: [AgentJobState; 4] = [AgentJobState::Running, AgentJobState::Queued, AgentJobState::Waiting, AgentJobState::Paused];
    /// [`Self::ALL`]'s names, the values the `agent:` filter takes.
    pub const NAMES: [&'static str; 4] = [Self::ALL[0].name(), Self::ALL[1].name(), Self::ALL[2].name(), Self::ALL[3].name()];

    pub const fn name(self) -> &'static str {
        match self {
            AgentJobState::Running => "running",
            AgentJobState::Queued => "queued",
            AgentJobState::Waiting => "waiting",
            AgentJobState::Paused => "paused",
        }
    }
}

struct AgentHooks;

static AGENT_HOOKS: AgentHooks = AgentHooks;

/// Connect the task services to automation and agent jobs, and the config
/// to the instance records (DEV-1304) and workspace trust (DEV-1210). Every program
/// that saves tasks calls this once before it does; later calls do nothing.
pub fn install_hooks() {
    crate::agent_config::register();
    crate::hooks::install(&AGENT_HOOKS);
    crate::config::instance::install_finder(crate::services::instance::recorded_instance);
    crate::config::write_hook::install(|tasks_dir, write| crate::trust::TrustService::rewrite(tasks_dir, write));
}

/// What follows from a write, such as rules and queue changes, is lotar's own
/// work: the limits of the job that wrote don't hold for it (DEV-2516).
impl TaskHooks for AgentHooks {
    fn prepare_update_check(&self, storage: &Storage, task_id: &str, no_actor: bool) -> Option<Box<dyn crate::hooks::UpdateCheck>> {
        AutomationService::prepare_update_check(storage, task_id, no_actor)
    }

    fn prepare_create_check(&self, storage: &Storage, project: &str, no_actor: bool) -> Option<Box<dyn crate::hooks::UpdateCheck>> {
        AutomationService::prepare_create_check(storage, project, no_actor)
    }

    fn prepare_move_check(&self, storage: &Storage, task_id: &str, target: &str) -> Option<Box<dyn crate::hooks::UpdateCheck>> {
        AutomationService::prepare_move_check(storage, task_id, target)
    }

    fn task_saved(&self, storage: &mut Storage, previous: Option<&TaskDTO>, task: &TaskDTO, config: &ResolvedConfig, keep_assignee: bool) {
        let _own = own_work();
        let _ = AutomationService::apply_task_update(storage, previous, task, config, keep_assignee);
    }

    fn comment_added(&self, storage: &mut Storage, task: &TaskDTO, comment: &TaskComment, config: &ResolvedConfig) {
        let verified = actor_verified(comment.author.as_deref());
        let _own = own_work();
        let _ = AutomationService::apply_comment_event(storage, task, comment, config, verified);
    }

    fn task_event(&self, storage: &mut Storage, event: TaskEvent, task: &TaskDTO, previous: Option<&TaskDTO>, vars: &[(&str, String)]) {
        let _own = own_work();
        let event = match event {
            TaskEvent::Archived => AutomationEvent::Archived,
            TaskEvent::Unarchived => AutomationEvent::Unarchived,
            TaskEvent::Deleted => AutomationEvent::Deleted,
            TaskEvent::Restored => AutomationEvent::Restored,
            TaskEvent::Moved => AutomationEvent::Moved,
            TaskEvent::SprintStarted => AutomationEvent::SprintStarted,
            TaskEvent::SprintClosed => AutomationEvent::SprintClosed,
            TaskEvent::Released => AutomationEvent::Released,
        };
        // Each failed rule already reported itself (rule_failure).
        let _ = AutomationService::apply_task_event(storage, event, task, previous, vars);
    }

    fn dependents_unblocked(&self, storage: &mut Storage, previous: &TaskDTO, task: &TaskDTO) {
        let _own = own_work();
        AutomationService::fire_unblocked_dependents(storage, previous, task);
    }

    fn status_changed(&self, tasks_dir: &Path, ticket_id: &str) {
        let _own = own_work();
        cleanup_done_ticket_worktree(tasks_dir, ticket_id);
    }

    fn ticket_moved(&self, tasks_dir: &Path, from: &str, to: &str, source: &ResolvedConfig, target: &ResolvedConfig) {
        let _own = own_work();
        AgentContextService::carry_on_move(tasks_dir, from, to, source, target);
    }

    /// The agent job running on the ticket holds its lease (DEV-320): in this
    /// process, or another for the same tasks folder. One that only waits in
    /// a queue holds nothing (DEV-1648), but a paused job's retry does.
    fn work_lease(&self, tasks_dir: &Path, ticket_id: &str) -> Option<String> {
        running_job_id(tasks_dir, ticket_id)
    }

    fn caller_holds_lease(&self, holder: &str, ticket_id: &str) -> bool {
        job_env::is_job_lifecycle(holder, ticket_id)
    }

    /// Recorded as the job's outcome, applied when it ends.
    fn hold_changes(&self, tasks_dir: &Path, changes: &JobOutcome) -> std::io::Result<Option<JobOutcome>> {
        agent_active_jobs::record_outcome(tasks_dir, changes)
    }

    fn drop_waiting_work(&self, tasks_dir: &Path, ticket_id: &str, assignee_changed: bool) -> Option<DroppedJob> {
        let _own = own_work();
        AgentQueueService::drop_unwanted(tasks_dir, ticket_id, assignee_changed)
    }

    fn comment_lease(&self, tasks_dir: &Path, ticket_id: &str) -> Option<String> {
        job_env::posting_job(tasks_dir, ticket_id, || running_job_id(tasks_dir, ticket_id))
    }

    /// A job of this process on the ticket, or one waiting for it in the
    /// queue.
    fn work_pending(&self, tasks_dir: &Path, ticket_id: &str) -> Option<String> {
        let pending = AgentJobService::has_active_job(ticket_id)
            || AgentQueueService::list_pending(tasks_dir)
                .unwrap_or_default()
                .iter()
                .any(|entry| crate::storage::identity::aliases_match(&entry.ticket_id, ticket_id))
            || AgentQueueService::list_parked(tasks_dir)
                .unwrap_or_default()
                .iter()
                .any(|item| crate::storage::identity::aliases_match(&item.entry.ticket_id, ticket_id));
        pending.then(|| "an agent job running or queued".to_string())
    }

    fn option_set_patch(&self, storage: &Storage, task: &TaskDTO, config: &ResolvedConfig, set: &OptionSet) -> LoTaRResult<TaskUpdate> {
        option_set_patch(storage, task, config, set)
    }

    fn work_states(&self) -> &'static [&'static str] {
        &AgentJobState::NAMES
    }

    fn tickets_at_work(&self, tasks_dir: &Path) -> Vec<(String, &'static str)> {
        agent_job_states(tasks_dir).into_iter().map(|(ticket, state)| (ticket, state.name())).collect()
    }
}

fn running_job_id(tasks_dir: &Path, ticket_id: &str) -> Option<String> {
    AgentJobService::started_job_id(ticket_id).or_else(|| agent_active_jobs::for_ticket_elsewhere(tasks_dir, ticket_id).map(|job| job.job_id))
}

/// What each ticket's agent jobs do now (DEV-1292): the running jobs of
/// every process (with `t3` threads that run on without theirs), the ones
/// asking a question (this process holds the question) or stopped by the
/// load supervisor, and the queue's waiting and parked entries, a paused
/// job's retry or one held until a usage limit resets counting as paused,
/// and the jobs a process holds in its memory until a slot frees.
pub(crate) fn agent_job_states(tasks_dir: &Path) -> Vec<(String, AgentJobState)> {
    let mut states = Vec::new();
    let mut running: HashMap<String, String> = HashMap::new();
    for (job, _) in agent_active_jobs::list_still_running(tasks_dir) {
        // Lists reload on the event of a job's end, sent before its record goes.
        if !ended_in_memory(&job.job_id) {
            running.insert(job.job_id, job.ticket_id);
        }
    }
    for job in running_jobs_in_memory(tasks_dir) {
        if job.question.is_some() {
            states.push((job.ticket_id.clone(), AgentJobState::Waiting));
        }
        running.insert(job.id, job.ticket_id);
    }
    // Only the load supervisor of feature `machine` pauses running jobs.
    #[cfg(feature = "machine")]
    for paused in crate::services::load_supervisor::paused() {
        if let Some(ticket) = running.get(&paused.job_id) {
            states.push((ticket.clone(), AgentJobState::Paused));
        }
    }
    states.extend(running.into_values().map(|ticket| (ticket, AgentJobState::Running)));
    let now = jiff::Timestamp::now();
    for entry in AgentQueueService::list_pending(tasks_dir).unwrap_or_default() {
        let held = entry.not_before.as_deref().and_then(|at| at.parse::<jiff::Timestamp>().ok()).is_some_and(|at| at > now);
        if held || entry.commit_retry.is_some() {
            states.push((entry.ticket_id.clone(), AgentJobState::Paused));
        }
        states.push((entry.ticket_id, AgentJobState::Queued));
    }
    states.extend(AgentQueueService::list_parked(tasks_dir).unwrap_or_default().into_iter().map(|parked| (parked.entry.ticket_id, AgentJobState::Queued)));
    // Jobs a process (`lotar agent run --wait`, this one or another) holds in
    // its memory while the slots are full.
    states.extend(AgentJobService::queued_tickets(tasks_dir).into_iter().map(|ticket| (ticket, AgentJobState::Queued)));
    states.extend(agent_active_jobs::queued_elsewhere(tasks_dir).into_iter().map(|job| (job.ticket_id, AgentJobState::Queued)));
    states
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::agent_job_service::{AgentJobStatus, JOB_REGISTRY, test_support::unit_job_state};

    /// DEV-2210: a job's end is announced before its end rules and cleanup
    /// run, and its record stays until they are done. A list that reloads on
    /// that event must not find the job running.
    #[test]
    fn an_ended_job_does_not_run_while_its_end_work_does() {
        let workspace = tempfile::tempdir().unwrap();
        let tasks_dir = workspace.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let job_id = "job-dev2210";
        let record = serde_json::json!({
            "job_id": job_id, "ticket_id": "TEST-1", "runner": "command", "owner_pid": std::process::id(),
            "child_pid": 0, "started_at": crate::utils::time::now_rfc3339(),
        });
        agent_active_jobs::register(&tasks_dir, &serde_json::from_value(record).unwrap());
        let mut state = unit_job_state(job_id);
        state.record.tasks_dir = tasks_dir.clone();
        JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.to_string(), state);
        let running = [("TEST-1".to_string(), AgentJobState::Running)];
        assert_eq!(agent_job_states(&tasks_dir), running);

        for status in [AgentJobStatus::Completed, AgentJobStatus::Failed, AgentJobStatus::Cancelled, AgentJobStatus::Paused] {
            JOB_REGISTRY.lock().unwrap().jobs.get_mut(job_id).unwrap().record.status = status;
            assert_eq!(agent_job_states(&tasks_dir), [], "{status:?}");
        }

        // A job of another process: only its record tells.
        JOB_REGISTRY.lock().unwrap().jobs.remove(job_id);
        assert_eq!(agent_job_states(&tasks_dir), running);
        agent_active_jobs::unregister(&tasks_dir, job_id);
    }
}
