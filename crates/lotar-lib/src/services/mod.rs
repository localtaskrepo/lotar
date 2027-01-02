// Agent jobs, automation and the task services are crates of their own
// (DEV-634); re-exported so `crate::services::task_service` here and
// `lotar::services::agent_job_service` in tests and binaries keep working.
pub use lotar_agent::services::*;

pub mod branding_service;
pub mod config_service;
pub mod filter_hints;
pub mod finding_service;
pub mod git_history;
pub mod insights;
pub mod instance_writes;
pub mod job_actions;
pub mod project_service;
pub mod push;
pub mod reference_writes;
pub mod repo_file_service;
pub mod scan_anchor_service;
pub mod scan_service;
pub(crate) mod spellings;
pub mod sync_report_service;
pub mod sync_service;
pub mod task_field_diff;
pub mod task_timeline;
pub mod theme_file;
pub mod verify_service;
pub mod waiting_filter;
