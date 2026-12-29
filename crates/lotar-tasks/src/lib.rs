// Library-only lint (shared lint levels live in Cargo.toml [lints]), as in
// crates/lotar-lib/src/lib.rs.
#![warn(clippy::needless_pass_by_value)]
#![cfg_attr(test, allow(clippy::disallowed_methods, reason = "tests may start processes directly; what lotar starts goes through utils::spawn (DEV-2319)"))]

//! The task services of the lotar library (DEV-634): tasks, lists and
//! queries, relationships, sprints, releases, references and attachments, on
//! lotar-core. Automation and agent jobs (crates/lotar-agent) sit above it;
//! the task services reach them only through [`hooks`].

// Re-exported so `crate::config` and the like resolve here as in lotar-lib.
pub use lotar_core::{api_events, api_types, config, env, errors, output, own_writes, project, rule_changes, scanner, storage, types, utils, workspace};

pub use errors::{LoTaRError, LoTaRResult};
pub use storage::{TaskFilter, manager::Storage, task::Task};
pub use types::TaskStatus;
pub use workspace::TasksDirectoryResolver;

pub mod hooks;
pub mod services;

#[cfg(test)]
#[path = "../../lotar-core/tests/common/env_mutex.rs"]
pub(crate) mod test_env;

#[cfg(test)]
#[path = "../../lotar-core/tests/common/unit_test_environment.rs"]
mod test_environment;
