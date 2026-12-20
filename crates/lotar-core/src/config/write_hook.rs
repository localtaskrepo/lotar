//! A hook around LoTaR's own config file writes (DEV-1210). lotar-agent
//! installs workspace trust here, so a write LoTaR makes keeps a trusted
//! workspace trusted (DEV-259); without a hook the write just runs.

use std::path::Path;
use std::sync::OnceLock;

/// Runs `write`, the write of a config file in the tasks folder.
pub type ConfigWriteHook = fn(tasks_dir: &Path, write: &mut dyn FnMut() -> std::io::Result<()>) -> std::io::Result<()>;

static HOOK: OnceLock<ConfigWriteHook> = OnceLock::new();

/// Install the hook; the first call wins.
pub fn install(hook: ConfigWriteHook) {
    let _ = HOOK.set(hook);
}

/// Write a config file of `tasks_dir` through the installed hook.
pub(crate) fn write(tasks_dir: &Path, mut write: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    match HOOK.get() {
        Some(hook) => hook(tasks_dir, &mut write),
        None => write(),
    }
}
