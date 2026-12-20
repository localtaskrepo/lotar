//! This machine's `t3` CLI, which agent hosts' must match (DEV-901).

use std::path::PathBuf;
use std::time::Duration;

/// How long a `t3` CLI call, here or over ssh on an agent host, may take: a
/// job's end work waits on it (DEV-969).
pub(crate) const CLI_TIMEOUT: Duration = Duration::from_secs(60);

/// The `t3` CLI on this machine, to compare versions and list environments
/// (with feature `machine`) and to reach T3 Code's server.
#[derive(Debug, Clone)]
pub(crate) struct LocalT3 {
    pub program: PathBuf,
    /// What goes before each `t3` subcommand (`env t3`).
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}
