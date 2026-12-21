//! The job service's items a [`RunnerBackend`] in a crate of its own builds
//! on (DEV-1516): crate lotar-agent-t3, the T3 Code runner, reaches the job
//! registry, saved jobs, worktrees and host waits through this module only.

pub use super::events::{prune_finished_jobs, record_and_emit};
pub use super::finalize::{active_record_of, carry_outcome, ticket_state, ticket_waits_for_a_person, update_job};
#[cfg(feature = "machine")]
pub use super::host_placement::{close_dropped_waits_on_host, hosts_waited_on};
pub use super::process::{REPORTER_VAR, RunningJobSlot, make_job_id};
pub use super::registry::{AgentJobRecord, AgentJobState, AgentJobStatus, JOB_REGISTRY, JobRegistry, Registry};
pub use super::run::{WAITS_FOR_ANSWER, start_job, worktree_context_at};
/// A job's recorded run inputs.
pub mod run_inputs {
    pub use super::super::run_inputs::{agent_profile_of, record, takeover_inputs};
}
pub use super::saved::{job_log_dirs, saved_events, saved_job, saved_job_summaries, workspace_root_of};
pub use super::session::{MILESTONE, SessionLaunch};
pub use super::transcript::recorded_thread;
pub use super::worktree::{agent_worktrees, build_worktree_branch, resolve_repo_root, sanitize_worktree_token, ticket_config, ticket_done_state};
pub use super::{
    AgentJobService, Launch, ModelSelection, RunnerBackend, ThreadHold,
    dispatch::is_merge_job_candidate,
    orphans::resume_session_to_end,
    profile::{job_commits_with, job_function, job_provider},
    register_runner_backend,
};
pub use crate::config::types::{AgentProfileDetail, AgentRunnerKind, ResolvedConfig};
pub use crate::services::agent_queue_service::{JobScope, PauseReason, QueuePause};
pub use crate::services::agent_runner::block_on;
pub use crate::services::task_service::TaskService;
pub use crate::storage::manager::Storage;
pub use crate::utils::git::git_command;
