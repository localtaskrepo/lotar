// Library-only lint (shared lint levels live in Cargo.toml [lints]), as in
// crates/lotar-lib/src/lib.rs.
#![warn(clippy::needless_pass_by_value)]
#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests may start processes directly; what lotar starts goes through utils::spawn (DEV-2319)"))]

//! Agent jobs, their queue and runner, and automation (DEV-634), on the task
//! services of crates/lotar-tasks. [`install_hooks`] connects the task
//! services back to automation and agent jobs.

// Re-exported so `crate::config`, `crate::services::task_service` and the
// like resolve here as in lotar-lib.
pub use lotar_tasks::{LoTaRError, LoTaRResult, Storage, Task, TaskFilter, TaskStatus, TasksDirectoryResolver};
pub use lotar_tasks::{hooks, output, project, rule_changes, scanner, storage, types, utils, workspace};

/// Core's config with the agent section's types beside core's (DEV-1506),
/// so `crate::config::types::AgentProfileDetail` resolves as before.
pub mod config {
    pub use crate::agent_config::{AgentConfigExt, AgentGlobal, AgentProject, AgentResolved};
    pub use lotar_tasks::config::*;

    pub mod types {
        pub use crate::agent_config::types::*;
        pub use crate::agent_config::{AgentConfigExt, AgentGlobal, AgentProject, AgentResolved};
        pub use lotar_tasks::config::types::*;
    }
}

pub mod agent_config;

pub mod api_events;
pub mod api_types;
pub mod automation;
pub mod capabilities;
pub mod errors;
pub mod job_env;
pub mod open_requests;
pub mod services;
pub mod supervisor;
mod task_hooks;
pub mod trust;

pub use task_hooks::{AgentJobState, install_hooks};

#[cfg(test)]
#[path = "../../lotar-core/tests/common/env_mutex.rs"]
pub(crate) mod test_env;

#[cfg(test)]
#[path = "../../lotar-core/tests/common/unit_test_environment.rs"]
mod test_environment;

#[cfg(test)]
#[path = "../../lotar-core/tests/common/harnessmux_sockets.rs"]
pub(crate) mod test_harnessmux_sockets;

// The unit tests save tasks through the task services, which reach
// automation only once the hooks are installed.
#[cfg(test)]
#[ctor::ctor(unsafe)]
fn install_hooks_for_tests() {
    install_hooks();
}
