use crate::errors::{LoTaRError, LoTaRResult};
use crate::storage::TaskFilter;
use crate::storage::identity::{self, TaskId, TaskLocation, TaskLookupError};
use crate::storage::operations::{StorageOperations, TaskMutationOutcome};
use crate::storage::search::StorageSearch;
use crate::storage::task::Task;
use std::fs;
use std::path::{Path, PathBuf};

/// What the tasks folder's `.gitignore` keeps out of commits: lock files,
/// the pending transaction and sync journals and interrupted atomic writes
/// (DEV-271, DEV-1532).
pub const RUNTIME_GITIGNORE: &str = "# Written by LoTaR: runtime files that are not task data.\n\
# Edit this file rather than deleting it; LoTaR recreates it when missing.\n\
.*.lock\n\
.txn-pending.json\n\
.sync-pending.json\n\
.*.tmp-*\n\
*.context\n";

/// Create `<tasks>/.gitignore` for runtime files when it is missing. A
/// workspace's own file is never changed. Called when a task or sprint lock
/// is taken, the first moment a runtime file appears, so read-only commands
/// and dry runs write nothing.
pub fn ensure_runtime_gitignore(root: &Path) {
    let path = root.join(".gitignore");
    if path.exists() || !root.is_dir() {
        return;
    }
    let _ = crate::storage::safety::atomic_write_file(&path, RUNTIME_GITIGNORE);
}

/// Main storage manager that orchestrates all storage operations
pub struct Storage {
    pub root_path: PathBuf,
}

impl Storage {
    /// Create storage rooted at the given path
    pub fn new(root_path: &Path) -> Self {
        let root_path = root_path.to_path_buf();
        let _ = fs::create_dir_all(&root_path);

        // Ensure global config exists
        let _ = crate::config::bootstrap::ensure_global_config(&root_path, None);
        Self { root_path }
    }

    /// Create Storage with intelligent global config creation
    pub fn new_with_context(root_path: &Path, project_context: Option<&str>) -> Self {
        let root_path = root_path.to_path_buf();
        let _ = fs::create_dir_all(&root_path);

        // Ensure global config exists with smart default_project detection
        let _ = crate::config::bootstrap::ensure_global_config(&root_path, project_context);
        Self { root_path }
    }

    /// Open storage for reading only: nothing is created, and a missing
    /// directory simply holds no tasks (DEV-267: `lotar list` in a stray
    /// folder used to create a workspace there).
    pub fn open_read_only(root_path: &Path) -> Self {
        Self { root_path: root_path.to_path_buf() }
    }

    /// Try to open existing storage without creating directories
    /// Returns None if the storage directory doesn't exist
    pub fn try_open(root_path: &Path) -> Option<Self> {
        if !root_path.exists() {
            return None;
        }

        Some(Self { root_path: root_path.to_path_buf() })
    }

    pub fn add(&mut self, task: &Task, project_prefix: &str, original_project_name: Option<&str>) -> LoTaRResult<String> {
        StorageOperations::add(&self.root_path, task, project_prefix, original_project_name).map_err(map_storage_error)
    }

    pub fn get(&self, id: &str, project: &str) -> Option<Task> {
        StorageOperations::get(&self.root_path, id, project)
    }

    /// [`Self::get`] without parsing, for readers under the storage locks:
    /// `Err` with the task's file when its content was not parsed before.
    pub fn get_parsed(&self, id: &str, project: &str) -> Result<Option<Task>, std::path::PathBuf> {
        StorageOperations::get_parsed(&self.root_path, id, project)
    }

    /// Resolve a full task ID to its single storage location across the
    /// primary and sibling workspace roots, failing closed (with diagnostics)
    /// on malformed, unknown, or ambiguous identifiers.
    pub fn resolve_task_location(&self, id: &str) -> Result<TaskLocation, TaskLookupError> {
        identity::resolve(&self.root_path, id)
    }

    /// Resolve a bare numeric identifier to its single storage location,
    /// failing closed when more than one project/root stores that number.
    pub fn resolve_numeric_id(&self, numeric_id: &str) -> Result<(String, Task), TaskLookupError> {
        let location = identity::resolve_numeric(&self.root_path, numeric_id)?;
        let task = StorageSearch::load_task_file(&location.file).ok_or_else(|| TaskLookupError::NotFound(location.full_id()))?;
        Ok((location.full_id(), task))
    }

    /// Backward-compatible numeric lookup: `None` for not-found AND for
    /// ambiguous numbers (never an arbitrary pick). Callers that can surface
    /// a clear error should prefer [`Self::resolve_numeric_id`].
    pub fn find_task_by_numeric_id(&self, numeric_id: &str) -> Option<(String, Task)> {
        if !numeric_id.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        self.resolve_numeric_id(numeric_id).ok()
    }

    /// Parsed canonical identity, when the string is well-formed.
    pub fn parse_task_id(&self, id: &str) -> Option<TaskId> {
        TaskId::parse(id).ok()
    }

    pub fn edit(&mut self, id: &str, new_task: &Task) -> LoTaRResult<()> {
        StorageOperations::edit(&self.root_path, id, new_task).map_err(map_storage_error)
    }

    /// Locked read-modify-write of a task file (see
    /// [`StorageOperations::mutate`]): the closure mutates the freshest
    /// on-disk state under the project task lock, and the file is rewritten
    /// only when the closure reports a change.
    pub fn mutate_task<F>(&mut self, id: &str, mutation: F) -> LoTaRResult<TaskMutationOutcome>
    where
        F: FnOnce(&mut Task) -> LoTaRResult<bool>,
    {
        StorageOperations::mutate(&self.root_path, id, mutation)
    }

    pub fn delete(&mut self, id: &str, project: &str) -> LoTaRResult<bool> {
        StorageOperations::delete(&self.root_path, id, project).map_err(map_storage_error)
    }

    pub fn search(&self, filter: &TaskFilter) -> Vec<(String, Task)> {
        StorageSearch::search(&self.root_path, filter)
    }

    /// [`Self::search`], sharing each cached [`Task`] by [`std::sync::Arc`]
    /// instead of deep-cloning it (DEV-1391).
    pub fn search_shared(&self, filter: &TaskFilter) -> Vec<(String, std::sync::Arc<Task>)> {
        StorageSearch::search_shared(&self.root_path, filter)
    }

    /// [`Self::search`] plus the tasks root each match was read from.
    pub fn search_located(&self, filter: &TaskFilter) -> Vec<(String, Task, std::path::PathBuf)> {
        StorageSearch::search_located(&self.root_path, filter)
    }

    /// [`Self::search_located`], sharing each cached [`Task`] by
    /// [`std::sync::Arc`] instead of deep-cloning it (DEV-1391).
    pub fn search_shared_located(&self, filter: &TaskFilter) -> Vec<crate::storage::search::LocatedSharedTask> {
        StorageSearch::search_shared_located(&self.root_path, filter)
    }

    /// The summary of every active task and its tasks root (DEV-1332).
    pub fn summaries_located(&self) -> Vec<(String, crate::storage::task_index::TaskSummary, std::path::PathBuf)> {
        StorageSearch::summaries_located(&self.root_path)
    }

    /// [`Self::summaries_located`] of one project (DEV-1336).
    pub fn project_summaries_located(&self, project: &str) -> Vec<(String, crate::storage::task_index::TaskSummary, std::path::PathBuf)> {
        StorageSearch::project_summaries_located(&self.root_path, project)
    }
}

pub fn map_storage_error(err: Box<dyn std::error::Error>) -> LoTaRError {
    match err.downcast::<std::io::Error>() {
        Ok(io_err) => LoTaRError::IoError(*io_err),
        Err(err) => match err.downcast::<serde_yaml_ng::Error>() {
            Ok(yaml_err) => LoTaRError::SerializationError(yaml_err.to_string()),
            Err(other) => LoTaRError::ValidationError(other.to_string()),
        },
    }
}
