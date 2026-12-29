//! The storage lock around a read and write of a config file (DEV-2258).

use crate::config::candidate::ConfigScope;
use crate::storage::safety::{
    CONFIG_LOCK_NAME, acquire_storage_lock, held_storage_locks, refuse_global_config_under_pending_transaction, validate_project_prefix, with_storage_lock,
};
use std::path::Path;

/// Run `f`, which reads a config file and writes it again, while no other
/// lotar process changes that file. A project's config has the task lock of
/// its project; the global config has a lock of its own. Ticket writes hold
/// the lock of the config they add a member to. Whoever needs both takes the
/// project's first.
///
/// Inside `f` the same scope may be locked again. A dry run or a rejected
/// change must not come here: taking the lock creates the folder and the lock
/// file.
pub fn with_config_lock<T, E: From<std::io::Error>>(tasks_dir: &Path, scope: &ConfigScope, f: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    let (dir, name) = match scope {
        ConfigScope::Global => (tasks_dir.to_path_buf(), CONFIG_LOCK_NAME),
        ConfigScope::Project(prefix) => {
            validate_project_prefix(prefix).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
            (crate::utils::paths::project_dir(tasks_dir, prefix), "task")
        }
    };
    if held_storage_locks().contains(&dir.join(format!(".{name}.lock"))) {
        return f();
    }
    std::fs::create_dir_all(&dir)?;
    match scope {
        ConfigScope::Global => {
            crate::storage::manager::ensure_runtime_gitignore(tasks_dir);
            let _lock = acquire_storage_lock(&dir, name)?;
            refuse_global_config_under_pending_transaction(tasks_dir)?;
            f()
        }
        ConfigScope::Project(_) => with_storage_lock(&dir, name, f),
    }
}

/// Write a new global config with `yaml`, unless another process made one first.
pub(crate) fn create_global_config(tasks_dir: &Path, yaml: &str) -> std::io::Result<()> {
    with_config_lock(tasks_dir, &ConfigScope::Global, || {
        let path = crate::utils::paths::global_config_path(tasks_dir);
        if path.exists() { Ok(()) } else { crate::storage::safety::atomic_write_file(&path, yaml) }
    })
}
