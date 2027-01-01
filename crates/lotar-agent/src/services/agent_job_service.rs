use crate::api_types::{AgentJob, AgentJobCreateRequest};
use crate::config::types::{AgentInstructionsConfig, AgentProfileDetail, AgentRunnerKind, AgentSession, ResolvedConfig};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::agent_active_jobs::{self, ActiveJob};
use crate::services::agent_context_service::{AgentContextService, build_assistant_message, build_user_message};
use crate::services::agent_log_service::AgentLogService;
use crate::services::agent_queue_service::{
    AgentQueueEntry, AgentQueueService, CarriedOutcome, CommitRetry, FallbackKeptOff, FallbackLimit, JobScope, PauseReason, QueuePause,
};
use crate::services::agent_runner::{block_on, build_command, harness_agent, session_name};
use crate::services::automation_service::{AutomationEvent, AutomationJobContext, AutomationService, build_lotar_env};
use crate::services::completion::effective_done_statuses;
use crate::services::provider_gate::QueueRank;
use crate::services::provider_registry::ProviderRegistry;
use crate::services::task_service::TaskService;
use crate::storage::manager::Storage;
use crate::utils::git::{GIT_RETRY_TIMEOUT, GitCommand, clear_repository_env, verified_common_dir};
use crate::utils::spawn::PROCESS_WAIT;
use crate::utils::time::{self, Rfc3339};
use crate::workspace::TasksDirectoryResolver;
use jiff::SignedDuration;
use jiff::Timestamp;
use run_inputs::JobPrompt;
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// Git for an agent job: a read-only call that runs out of time is tried
/// once more, for longer, so a busy machine fails no job (DEV-1619).
pub fn git_command(root: &std::path::Path) -> GitCommand {
    let mut git = crate::utils::git::git_command(root);
    git.retry(GIT_RETRY_TIMEOUT);
    git
}

mod activity;
#[cfg(feature = "machine")]
mod check_lock;
#[cfg(feature = "machine")]
pub(crate) use check_lock::MachineLock;
#[cfg(all(test, feature = "machine"))]
pub(crate) use check_lock::free_test_port;
mod check_sandbox;
pub(crate) mod check_watch;
pub(crate) use process::resolve_wrapper_program;
mod end_work;
mod follow;
mod guard_files;
#[cfg(feature = "machine")]
mod host_placement;
#[cfg(feature = "machine")]
mod hosted;
mod load_pause;
pub use load_pause::paused_time;
mod merge;
mod run_inputs;
mod tools;
mod transcript;
mod watch;

pub use activity::{ended_in_memory, job_activity, running_jobs_in_memory};
pub use follow::LogFollower;

pub use crate::api_types::AgentJobEvent;

mod api;
mod build_root;
mod dispatch;
mod events;
mod finalize;
mod landing;
mod left_changes;
mod leftovers;
mod orphans;
mod pause;
mod placement;
mod process;
mod profile;
mod prompt;
mod registry;
mod run;
mod runner_backend;
mod saved;
mod session;
mod upgrade_wait;
mod verdict;
mod worktree;
pub(crate) use api::*;
pub use build_root::*;
pub(in crate::services) use dispatch::recorded_merge;
use dispatch::*;
use events::*;
use finalize::*;
#[cfg(feature = "machine")]
pub(crate) use host_placement::*;
pub(crate) use landing::*;
use left_changes::*;
pub use leftovers::*;
pub use orphans::*;
use pause::*;
pub(crate) use placement::*;
use process::*;
pub use profile::profile_model;
pub(crate) use profile::*;
use prompt::*;
pub use registry::*;
use run::*;
pub(crate) use runner_backend::recent_thread_hold;
use runner_backend::*;
pub use runner_backend::{Launch, ModelSelection, RunnerBackend, ThreadHold, register_runner_backend, runner_is_built};
pub mod backend;
pub use saved::*;
use session::*;
pub(crate) use verdict::tag_kept_review_verdict;
use verdict::*;
pub use worktree::*;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
mod tests;
