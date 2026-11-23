use crate::config::{ConfigManager, types::ProjectConfig};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::output::{LogLevel, OutputFormat, OutputRenderer};
use crate::storage::identity::{TaskId, TaskLocation};
use crate::storage::safety::{atomic_write_file, validate_project_prefix, with_storage_lock};
use crate::storage::task::Task;
#[cfg(test)]
use crate::utils::project::generate_project_prefix;
use std::fs;
use std::path::{Path, PathBuf};

/// Outcome of a locked read-modify-write on a single task file.
///
/// `before` is the task exactly as parsed from disk before the mutation
/// closure ran; `after` carries the closure's changes (and equals `before`
/// when the closure reported no change).
pub struct TaskMutationOutcome {
    pub before: Task,
    pub after: Task,
    pub changed: bool,
}

impl TaskMutationOutcome {
    /// The pre-mutation state, provided only when the mutation changed the
    /// task, so post-commit hooks can diff previous vs current.
    pub fn previous(&self) -> Option<&Task> {
        self.changed.then_some(&self.before)
    }
}

thread_local! {
    static ARCHIVED_WRITES_ALLOWED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Lets writes to archived tasks through while alive (DEV-4). Archived tasks
/// are read-only everywhere; CLI `--force-archived`, REST `?force_archived=true`
/// and MCP `force_archived: true` open this guard around the forced operation.
/// Restores the previous state on drop.
pub struct ArchivedWriteGuard {
    previous: bool,
}

impl Drop for ArchivedWriteGuard {
    fn drop(&mut self) {
        ARCHIVED_WRITES_ALLOWED.with(|cell| cell.set(self.previous));
    }
}

/// Allow writes to archived tasks on this thread until the guard drops.
/// `force == false` returns a guard that changes nothing.
pub fn allow_archived_writes(force: bool) -> ArchivedWriteGuard {
    let previous = ARCHIVED_WRITES_ALLOWED.with(|cell| {
        let previous = cell.get();
        cell.set(previous || force);
        previous
    });
    ArchivedWriteGuard { previous }
}

/// Fail closed when `file` is an archived task and no force guard is open.
pub fn ensure_writable(project_path: &Path, file: &Path, id: &str) -> LoTaRResult<()> {
    archived_refusal(project_path, file, id).map_or(Ok(()), |message| Err(LoTaRError::ValidationError(message)))
}

/// The refusal message for writing an archived task, if it applies.
fn archived_refusal(project_path: &Path, file: &Path, id: &str) -> Option<String> {
    (crate::storage::layout::is_archived(project_path, file) && !ARCHIVED_WRITES_ALLOWED.with(|cell| cell.get())).then(|| {
        format!("Task '{id}' is archived and read-only; unarchive it first, or force the change (--force-archived, or force_archived: true over REST/MCP)")
    })
}

/// The refusal for writing a move stub (DEV-183): its task lives on under
/// the new ID, which callers resolve before writing.
fn stub_refusal(task: &Task, id: &str) -> Option<String> {
    task.moved_to.as_ref().map(|target| format!("Task '{id}' was moved to '{target}'; change '{target}' instead"))
}

/// Core CRUD operations for task storage
pub struct StorageOperations;

impl StorageOperations {
    /// Add a new task to storage
    pub fn add(root_path: &Path, task: &Task, project_prefix: &str, original_project_name: Option<&str>) -> Result<String, Box<dyn std::error::Error>> {
        if let Err(e) = validate_project_prefix(project_prefix) {
            return Err(e.into());
        }

        let project_path = root_path.join(project_prefix);
        fs::create_dir_all(&project_path)?;

        with_storage_lock(&project_path, "task", || {
            // Create project config.yml if it doesn't exist and we have a project name
            let config_file_path = crate::utils::paths::project_config_path(root_path, project_prefix);
            if let Some(original_name) = original_project_name {
                let normalized_name = original_name.trim();
                if config_file_path.exists() {
                    match crate::config::persistence::load_project_config_from_dir(project_prefix, root_path) {
                        Ok(mut existing) => {
                            let current_name = existing.project_name.trim();
                            if current_name.is_empty() || current_name.eq_ignore_ascii_case(project_prefix) {
                                existing.project_name = normalized_name.to_string();
                                if let Err(e) = ConfigManager::save_project_config(root_path, project_prefix, &existing) {
                                    OutputRenderer::new(OutputFormat::Text, LogLevel::Warn)
                                        .log_warn(format_args!("Failed to update project config with detected name: {}", e));
                                }
                            }
                        }
                        Err(e) => {
                            OutputRenderer::new(OutputFormat::Text, LogLevel::Warn).log_warn(format_args!("Failed to load existing project config: {}", e));
                        }
                    }
                } else {
                    let project_config = ProjectConfig::new(normalized_name.to_string());
                    if let Err(e) = ConfigManager::save_project_config(root_path, project_prefix, &project_config) {
                        OutputRenderer::new(OutputFormat::Text, LogLevel::Warn).log_warn(format_args!("Failed to create project config: {}", e));
                    }
                }
            }

            // Get the next numeric ID by finding the highest existing ID
            let next_numeric_id = Self::get_current_id(&project_path) + 1;

            // Create the formatted ID for external use
            let formatted_id = format!("{}-{}", project_prefix, next_numeric_id);

            // Get file path using the numeric ID
            let file_path = Self::get_file_path(project_prefix, next_numeric_id, root_path);
            if std::env::var("LOTAR_DEBUG_STATUS").is_ok() {
                eprintln!("[lotar][debug] writing task file {}", file_path.display());
            }
            let file_string = serde_yaml_ng::to_string(task)?;
            if let Some(parent) = file_path.parent() {
                fs::create_dir_all(parent)?;
            } else {
                return Err("Invalid target file path".into());
            }
            atomic_write_file(&file_path, &file_string)?;

            // No longer need to update index - simplified architecture

            Ok(formatted_id)
        })
    }

    /// Get a task by ID, searching the primary root and sibling workspace
    /// roots. Returns `None` when the ID is malformed, the explicit project
    /// does not match the ID's prefix (project isolation), the task exists in
    /// more than one root (ambiguous identity fails closed), or no root holds
    /// it. Use [`Self::resolve`] for diagnostics on the failure cases.
    pub fn get(root_path: &Path, id: &str, project: &str) -> Option<Task> {
        Self::get_with(root_path, id, project, crate::storage::search::StorageSearch::load_task_file)
    }

    /// [`Self::get`] without parsing: `Err` with the task's file when its
    /// current content was not parsed before ([`StorageSearch::cached_task_file`]).
    /// For readers under the storage locks (DEV-815).
    ///
    /// [`StorageSearch::cached_task_file`]: crate::storage::search::StorageSearch::cached_task_file
    pub fn get_parsed(root_path: &Path, id: &str, project: &str) -> Result<Option<Task>, PathBuf> {
        let mut unparsed = None;
        let task = Self::get_with(root_path, id, project, |file| {
            let task = crate::storage::search::StorageSearch::cached_task_file(file);
            if task.is_none() && file.is_file() {
                unparsed = Some(file.to_path_buf());
            }
            task
        });
        unparsed.map_or(Ok(task), Err)
    }

    fn get_with(root_path: &Path, id: &str, project: &str, load: impl FnOnce(&Path) -> Option<Task>) -> Option<Task> {
        let parsed = match TaskId::parse(id) {
            Ok(parsed) => parsed,
            Err(_) => return None,
        };

        // SECURITY: Enforce project isolation - verify the project prefix from
        // the canonical ID parse matches the provided project
        let project_name: &str = if project.trim().is_empty() { "default" } else { project };
        if !Self::is_safe_folder_name(project_name) {
            return None;
        }
        if parsed.project != project_name {
            return None;
        }

        let locations = parsed.locate(root_path);
        match locations.len() {
            0 => None,
            // Route through the content-validated parse cache shared with search
            1 => load(&locations[0].file).map(|mut task| {
                task.archived = locations[0].archived;
                task
            }),
            // Duplicate ID across roots: identity is ambiguous, never guess.
            _ => None,
        }
    }

    /// Get a task restricted to a single tasks root, without sibling-root
    /// discovery. Used where a caller must stay locked to one workspace
    /// (sync canonicalization, project-scoped reads).
    pub fn get_in_root(root_path: &Path, id: &str, project: &str) -> Option<Task> {
        let parsed = match TaskId::parse(id) {
            Ok(parsed) => parsed,
            Err(_) => return None,
        };
        let project_name: &str = if project.trim().is_empty() { "default" } else { project };
        if !Self::is_safe_folder_name(project_name) {
            return None;
        }
        if parsed.project != project_name {
            return None;
        }
        let project_path = root_path.join(&parsed.project);
        match crate::storage::layout::find(&project_path, parsed.number).as_slice() {
            [file] => crate::storage::search::StorageSearch::load_task_file(&file.path).map(|mut task| {
                task.archived = file.archived;
                task
            }),
            _ => None,
        }
    }

    /// Resolve a task ID to its single storage location across candidate
    /// roots, with fail-closed ambiguity diagnostics.
    pub fn resolve(root_path: &Path, id: &str) -> Result<TaskLocation, crate::storage::identity::TaskLookupError> {
        crate::storage::identity::resolve(root_path, id)
    }

    /// Edit an existing task
    ///
    /// Mutations are locked to the tasks root they are issued from: a task
    /// stored in a sibling workspace root is refused before any side effect
    /// (edit it from inside that workspace), and an ID duplicated across
    /// roots is refused rather than guessed.
    pub fn edit(root_path: &Path, id: &str, new_task: &Task) -> Result<(), Box<dyn std::error::Error>> {
        // Extract the project folder from the canonical task ID parse
        let project_folder = match Self::get_project_for_task(id) {
            Some(folder) => folder,
            None => return Err("Invalid task ID format".into()),
        };

        Self::refuse_cross_root(root_path, id)?;

        let project_path = root_path.join(&project_folder);

        before_task_write::run(root_path, id);
        with_storage_lock(&project_path, "task", || {
            let file_path = match Self::get_file_path_for_id(&project_path, id) {
                Some(path) => path,
                None => return Err("Task file not found".into()),
            };
            if let Some(message) = archived_refusal(&project_path, &file_path, id) {
                return Err(message.into());
            }
            let content = fs::read_to_string(&file_path)?;
            let old_task = crate::storage::task::parse_task_file_tolerant(&file_path, &content)
                .ok_or("Cannot safely edit malformed task YAML; repair the task file first")?;
            if let Some(message) = stub_refusal(&old_task, id) {
                return Err(message.into());
            }
            let merged = Self::merge_task_extensions(&old_task, new_task);
            // DEV-102 semantic no-op guard: when the stored task and the
            // merged replacement are structurally equal, keep the original
            // bytes — comments, key order, quoting, and mtime included —
            // instead of publishing a formatting-only reserialization.
            // Real data differences (typed fields, custom fields,
            // references, user extensions) still rewrite the file.
            if old_task == merged {
                return Ok(());
            }
            let file_string = serde_yaml_ng::to_string(&merged)?;
            atomic_write_file(&file_path, &file_string)?;
            crate::storage::write_log::record(id);

            // No longer need to update index - simplified architecture

            Ok(())
        })
    }

    /// Read-modify-write a task file under the project task lock.
    ///
    /// Unlike [`Self::edit`], which publishes a caller snapshot that may
    /// already be stale, the file is parsed fresh INSIDE the lock and the
    /// closure mutates that fresh state, so concurrent writers touching
    /// other fields (comments, references, ...) can never be silently
    /// overwritten. The closure returns whether anything changed; unchanged
    /// mutations skip the write entirely so the file bytes stay identical.
    /// Cross-root and pending DEV-55 transaction-journal refusals, lock
    /// scope, and YAML serialization all match [`Self::edit`] exactly.
    pub fn mutate<F>(root_path: &Path, id: &str, mutation: F) -> LoTaRResult<TaskMutationOutcome>
    where
        F: FnOnce(&mut Task) -> LoTaRResult<bool>,
    {
        let project_folder = match Self::get_project_for_task(id) {
            Some(folder) => folder,
            None => {
                return Err(LoTaRError::ValidationError("Invalid task ID format".to_string()));
            }
        };

        Self::refuse_cross_root(root_path, id).map_err(|err| LoTaRError::ValidationError(err.to_string()))?;

        let project_path = root_path.join(&project_folder);

        before_task_write::run(root_path, id);
        with_storage_lock(&project_path, "task", || {
            let file_path = match Self::get_file_path_for_id(&project_path, id) {
                Some(path) => path,
                None => {
                    return Err(LoTaRError::ValidationError("Task file not found".to_string()));
                }
            };
            ensure_writable(&project_path, &file_path, id)?;
            let content = fs::read_to_string(&file_path)?;
            let before = crate::storage::task::parse_task_file_tolerant(&file_path, &content)
                .ok_or_else(|| LoTaRError::ValidationError("Cannot safely edit malformed task YAML; repair the task file first".to_string()))?;
            if let Some(message) = stub_refusal(&before, id) {
                return Err(LoTaRError::ValidationError(message));
            }
            let mut after = before.clone();
            let changed = mutation(&mut after)?;
            if changed {
                let file_string = serde_yaml_ng::to_string(&after).map_err(|err| LoTaRError::SerializationError(err.to_string()))?;
                atomic_write_file(&file_path, &file_string)?;
                crate::storage::write_log::record(id);
            }
            Ok(TaskMutationOutcome { before, after, changed })
        })
    }

    /// Compute the exact replacement bytes for a task edit without writing.
    /// Re-reads the current file (merging user-owned YAML extensions) so the
    /// result is safe to stage inside a coordinated transaction that already
    /// holds the project task lock (DEV-55).
    pub fn prepare_task_edit(project_path: &Path, id: &str, new_task: &Task) -> Result<(PathBuf, String), Box<dyn std::error::Error>> {
        // Use filesystem-based file path resolution
        let file_path = match Self::get_file_path_for_id(project_path, id) {
            Some(path) => path,
            None => return Err("Task file not found".into()),
        };
        if let Some(message) = archived_refusal(project_path, &file_path, id) {
            return Err(message.into());
        }

        // Read fresh rather than using a potentially stale caller snapshot.
        // DTO-based replacements do not carry YAML extensions.
        let content = fs::read_to_string(&file_path)?;
        let old_task =
            crate::storage::task::parse_task_file_tolerant(&file_path, &content).ok_or("Cannot safely edit malformed task YAML; repair the task file first")?;
        Self::stage_task_edit(file_path, id, &old_task, new_task)
    }

    /// [`Self::prepare_task_edit`] from `stored`, the task as its file holds
    /// it now, read by the caller under the same project lock. Parses
    /// nothing, so a write under the sprints and task locks can stage it
    /// from a parse made before them (DEV-815).
    pub fn prepare_task_edit_from(project_path: &Path, id: &str, stored: &Task, new_task: &Task) -> Result<(PathBuf, String), Box<dyn std::error::Error>> {
        let file_path = match Self::get_file_path_for_id(project_path, id) {
            Some(path) => path,
            None => return Err("Task file not found".into()),
        };
        if let Some(message) = archived_refusal(project_path, &file_path, id) {
            return Err(message.into());
        }
        Self::stage_task_edit(file_path, id, stored, new_task)
    }

    fn stage_task_edit(file_path: PathBuf, id: &str, stored: &Task, new_task: &Task) -> Result<(PathBuf, String), Box<dyn std::error::Error>> {
        if let Some(message) = stub_refusal(stored, id) {
            return Err(message.into());
        }
        let merged = Self::merge_task_extensions(stored, new_task);
        let file_string = serde_yaml_ng::to_string(&merged)?;
        Ok((file_path, file_string))
    }

    /// Merge the stored task's user-owned YAML extensions into a replacement
    /// candidate (DTO-based replacements do not carry them). Candidate
    /// extensions win per key, mirroring the historical edit behavior.
    fn merge_task_extensions(stored: &Task, replacement: &Task) -> Task {
        let mut merged = replacement.clone();
        // Location, not content: never let a caller snapshot change it.
        merged.archived = stored.archived;
        let mut extras = stored.extra_fields.clone();
        extras.extend(merged.extra_fields.clone());
        merged.extra_fields = extras;
        merged
    }

    /// Delete a task
    ///
    /// Like [`Self::edit`], deletion is locked to the issuing tasks root and
    /// refuses cross-root or ambiguous targets before any side effect.
    pub fn delete(root_path: &Path, id: &str, project: &str) -> Result<bool, Box<dyn std::error::Error>> {
        if let Err(e) = validate_project_prefix(project) {
            return Err(e.into());
        }

        // SECURITY: central project-isolation guard. The explicit project
        // context must equal the ID's canonical prefix; the numeric suffix
        // alone must never be re-targeted at a different project's folder
        // (delete of DEV-5 with project=TP must not touch TP/5.yml).
        let parsed = match TaskId::parse(id) {
            Ok(parsed) => parsed,
            Err(err) => return Err(format!("Invalid task ID '{id}': {err}").into()),
        };
        if parsed.project != project {
            return Err(format!("Task ID '{id}' belongs to project '{}', not '{project}'; refusing to cross projects", parsed.project).into());
        }

        Self::refuse_cross_root(root_path, id)?;

        let project_path = root_path.join(project);

        with_storage_lock(&project_path, "task", || {
            // Use filesystem-based file path resolution
            let file_path = match Self::get_file_path_for_id(&project_path, id) {
                Some(path) => path,
                None => return Ok(false), // Task file not found
            };
            if let Some(message) = archived_refusal(&project_path, &file_path, id) {
                return Err(message.into());
            }

            match fs::remove_file(file_path) {
                Ok(_) => {
                    crate::storage::write_log::record(id);
                    // No longer need to update index - simplified architecture
                    Ok(true)
                }
                Err(err) => {
                    if err.kind() == std::io::ErrorKind::NotFound {
                        Ok(false)
                    } else {
                        Err(err.into())
                    }
                }
            }
        })
    }

    /// Move a task file into its project's `@archive` folder (`archive ==
    /// true`) or back to where it came from (DEV-4). Returns the old and new
    /// path, or `None` when the task already is where it should be. Locked
    /// to the issuing root like [`Self::edit`]; refuses duplicates and an
    /// occupied target instead of overwriting anything.
    pub fn move_archive(root_path: &Path, id: &str, archive: bool) -> LoTaRResult<Option<(PathBuf, PathBuf)>> {
        let parsed = TaskId::parse(id).map_err(|err| LoTaRError::InvalidTaskId(format!("{id}: {err}")))?;
        Self::refuse_cross_root(root_path, id).map_err(|err| LoTaRError::ValidationError(err.to_string()))?;
        let project_path = root_path.join(&parsed.project);
        with_storage_lock(&project_path, "task", || {
            let file = match crate::storage::layout::find(&project_path, parsed.number).as_slice() {
                [file] => file.path.clone(),
                [] => return Err(LoTaRError::TaskNotFound(parsed.canonical())),
                _ => {
                    return Err(LoTaRError::ValidationError(format!(
                        "Task '{}' is stored in more than one file; keep one copy before archiving",
                        parsed.canonical()
                    )));
                }
            };
            let Some(target) = crate::storage::layout::archive_target(&project_path, &file, archive) else {
                return Ok(None);
            };
            if fs::symlink_metadata(&target).is_ok() {
                return Err(LoTaRError::ValidationError(format!("Cannot move '{}': {} already exists", parsed.canonical(), target.display())));
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::rename(&file, &target)?;
            crate::storage::write_log::record(id);
            Ok(Some((file, target)))
        })
    }

    /// Get file path for a task
    pub fn get_file_path(project_folder: &str, numeric_id: u64, root_path: &Path) -> PathBuf {
        let mut file_path = root_path.to_path_buf();
        file_path.push(project_folder);
        file_path.push(format!("{}.yml", numeric_id));
        file_path
    }

    /// The single file storing a task ID inside `project_path`, in any
    /// subfolder or the archive (DEV-4). Uses the canonical parse: the FINAL
    /// dash-separated segment is the numeric suffix, so hyphenated prefixes
    /// (`ABC-OPS-12`) resolve inside `ABC-OPS/`, and padded aliases (`TP-001`)
    /// resolve to `1.yml`. `None` when missing or stored more than once;
    /// [`TaskId::locate`] reports the duplicates.
    pub fn get_file_path_for_id(project_path: &Path, task_id: &str) -> Option<PathBuf> {
        let id = TaskId::parse(task_id).ok()?;
        match crate::storage::layout::find(project_path, id.number).as_slice() {
            [file] => Some(file.path.clone()),
            _ => None,
        }
    }

    /// Highest task number stored in the project, nested folders and the
    /// archive included, so new tasks never reuse a number. Every workspace
    /// root that can read the project counts: this root, its sibling roots,
    /// and the parent workspace that lists this root as a sibling, so nested
    /// workspaces sharing a prefix never create one ID twice (DEV-270). In a
    /// git repository the same tasks folder in every other checkout counts
    /// too, so a ticket filed in a worktree never takes an ID the main
    /// checkout or another worktree already has (DEV-802).
    pub fn get_current_id(project_path: &Path) -> u64 {
        let local = crate::storage::layout::max_number(project_path);
        let (Some(root), Some(project)) = (project_path.parent(), project_path.file_name()) else {
            return local;
        };
        Self::related_task_roots(root).into_iter().map(|other| crate::storage::layout::max_number(&other.join(project))).fold(local, u64::max)
    }

    /// Every tasks root whose reads can include `root`'s tasks, or whose
    /// tasks `root`'s reads include.
    fn related_task_roots(root: &Path) -> Vec<std::path::PathBuf> {
        let mut roots = crate::storage::locator::StorageLocator::candidate_task_roots(root);
        // `<parent>/<workspace>/.tasks` is a sibling root of `<parent>/.tasks`.
        let absolute = root.canonicalize().or_else(|_| std::path::absolute(root)).unwrap_or_else(|_| root.to_path_buf());
        if let Some(parent_root) = absolute.parent().and_then(Path::parent).map(|dir| dir.join(".tasks")).filter(|dir| dir.is_dir()) {
            for other in crate::storage::locator::StorageLocator::candidate_task_roots(&parent_root) {
                if !roots.contains(&other) {
                    roots.push(other);
                }
            }
        }
        if let Some(repo_root) = crate::utils::git::find_repo_root(&absolute)
            && let Some(rel) = crate::utils::git::repo_relative_path(&repo_root, &absolute)
        {
            for top in crate::utils::git::checkout_tops(&repo_root) {
                let other = top.join(&rel);
                if other.is_dir() && !roots.contains(&other) {
                    roots.push(other);
                }
            }
        }
        roots
    }

    /// Get the actual project folder name for a given task ID, from the
    /// canonical parse (e.g., "ABC-OPS-12" -> "ABC-OPS", "STAT-001" -> "STAT").
    pub fn get_project_for_task(task_id: &str) -> Option<String> {
        TaskId::parse(task_id).ok().map(|id| id.project)
    }

    /// SECURITY: every id-bearing read/write helper that accepts an explicit
    /// project context enforces that it equals the canonical ID prefix
    /// (see [`Self::get`], [`Self::get_in_root`], [`Self::delete`]). Helpers
    /// never silently substitute the provided project for the ID's own.
    ///
    /// Fail closed when `id` resolves to a task stored outside `root_path`,
    /// or to more than one storage location. Mutations must not write through
    /// a root whose locks and transaction journal they do not hold.
    fn refuse_cross_root(root_path: &Path, id: &str) -> Result<(), Box<dyn std::error::Error>> {
        let parsed = match TaskId::parse(id) {
            Ok(parsed) => parsed,
            Err(_) => return Ok(()), // callers report invalid IDs themselves
        };
        let locations = parsed.locate(root_path);
        match locations.as_slice() {
            [] => Ok(()), // missing files surface as not-found downstream
            [single] if single.is_in_root(root_path) => Ok(()),
            [single] => Err(format!(
                "Task '{}' is stored in workspace tasks root {} and cannot be modified from {}; run the command inside that workspace",
                single.full_id(),
                single.root.display(),
                root_path.display()
            )
            .into()),
            many => Err(format!(
                "Task ID '{}' matches multiple storage locations ({}); refusing to modify an arbitrary task",
                id,
                many.iter().map(|location| location.file.display().to_string()).collect::<Vec<_>>().join("; ")
            )
            .into()),
        }
    }

    fn is_safe_folder_name(name: &str) -> bool {
        crate::storage::safety::is_valid_project_prefix(name) || name.eq_ignore_ascii_case("default")
    }

    /// Get or create a project prefix, ensuring it's unique and consistent
    #[cfg(test)]
    pub fn get_or_create_project_prefix(root_path: &Path, project_name: &str) -> Result<String, String> {
        // Check if we already have a folder for this exact project name
        let direct_path = root_path.join(project_name);
        if direct_path.exists() && direct_path.is_dir() {
            return Ok(project_name.to_string());
        }

        // Generate the expected prefix for this project name
        let expected_prefix = generate_project_prefix(project_name);

        // Check if a folder with this prefix already exists
        let prefix_path = root_path.join(&expected_prefix);
        if prefix_path.exists() && prefix_path.is_dir() {
            // Verify this is for the same project by checking config
            let config_path = crate::utils::paths::project_config_path(root_path, &expected_prefix);
            if config_path.exists()
                && let Ok(content) = fs::read_to_string(&config_path)
                && let Ok(config) = serde_yaml_ng::from_str::<crate::config::types::ProjectConfig>(&content)
            {
                // Check if the project name in config matches (either exact or prefix)
                if config.project_name == project_name || config.project_name == expected_prefix {
                    return Ok(expected_prefix);
                }
            }
        }

        // If no existing folder found, generate a new unique prefix
        Self::generate_unique_folder_prefix(root_path, project_name)
    }

    /// Generate a unique folder name (prefix) for a project
    #[cfg(test)]
    pub fn generate_unique_folder_prefix(root_path: &Path, project_name: &str) -> Result<String, String> {
        // Generate candidate prefix using the shared utility
        let candidate = generate_project_prefix(project_name);

        // Check if this folder name is available
        if !root_path.join(&candidate).exists() {
            return Ok(candidate);
        }

        // If collision, try variations with numbers
        for i in 1..=99 {
            let candidate_with_number = if candidate.len() >= 4 { format!("{}{:02}", &candidate[..2], i) } else { format!("{}{}", candidate, i) };

            if !root_path.join(&candidate_with_number).exists() {
                return Ok(candidate_with_number);
            }
        }

        Err(format!("Could not generate unique prefix for project '{}'", project_name))
    }
}

/// Simulate an editor committing after a caller's lookup, before its write lock.
/// Public only for tests/utils_scan_test.rs.
#[doc(hidden)]
pub mod before_task_write {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    struct Hook {
        root: PathBuf,
        id: String,
        callback: Box<dyn FnOnce()>,
    }

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    pub struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            HOOK.with(|slot| slot.borrow_mut().take());
        }
    }

    pub fn install(root: &Path, id: &str, callback: impl FnOnce() + 'static) -> Guard {
        HOOK.with(|slot| {
            let mut slot = slot.borrow_mut();
            assert!(slot.is_none(), "task-write hook already installed");
            *slot = Some(Hook { root: root.to_path_buf(), id: id.to_string(), callback: Box::new(callback) });
        });
        Guard
    }

    pub(super) fn run(root: &Path, id: &str) {
        let hook = HOOK.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_ref().is_some_and(|hook| hook.root == root && hook.id == id) { slot.take() } else { None }
        });
        // Consume the hook and release its borrow before the editor uses storage.
        if let Some(hook) = hook {
            (hook.callback)();
        }
    }
}
