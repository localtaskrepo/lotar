// The task services, so `crate::services::task_service` and the like resolve
// here as in lotar-lib.
pub use lotar_tasks::services::*;

pub mod agent_active_jobs;
pub mod agent_anomaly;
pub mod agent_context_service;
pub mod agent_env;
#[cfg(feature = "machine")]
pub mod agent_hosts;
pub mod agent_job_service;
pub mod agent_log_service;
pub mod agent_queue_service;
pub mod agent_runner;
pub mod agent_usage_history;
mod automation_condition_names;
pub mod automation_matching;
pub mod automation_service;
pub mod automation_validation;
mod automation_variable_names;
#[cfg(feature = "machine")]
pub mod budget_planner;
pub mod check_gate;
pub mod claude_settings;
#[cfg(feature = "machine")]
pub mod disk_gate;
pub mod instance;
pub mod job_identity;
pub mod job_messages;
mod jsonl;
pub mod launch_gate;
#[cfg(feature = "machine")]
pub mod load_supervisor;
pub mod locked_file;
#[cfg(feature = "machine")]
pub mod memory_gate;
mod process_runner;
pub mod profile_kind;
pub mod provider_gate;
pub mod provider_registry;
#[cfg(feature = "machine")]
pub mod provider_usage;
pub mod queue_stall;
mod round_robin;
pub mod running_jobs;
pub mod state_dir;
#[cfg(feature = "machine")]
pub mod status_feed;
pub mod text;
pub mod ticket_event_log;
pub mod trusted_services;
pub mod usage_limit;
pub mod worker_priority;
