//! Moving a task to another project (DEV-183).
//!
//! The task gets the next free number in the target project and its old file
//! becomes a move stub (see [`crate::storage::moves`]): a soft-deleted task
//! whose `moved_to` names the new ID. All files are written in one
//! coordinated transaction holding both projects' locks, so a failure leaves
//! neither half behind. Old references are never rewritten; they resolve
//! through the stub when they are used.

use crate::utils::time;
use std::fs;
use std::path::{Path, PathBuf};

use crate::api_types::{TaskMoveChange, TaskMoveRequest, TaskMoveResponse};
use crate::config::types::ResolvedConfig;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::attachment_service::AttachmentService;
use crate::services::task_service::TaskService;
use crate::services::task_validation as validation;
use crate::storage::TaskId;
use crate::storage::identity::TaskLookupError;
use crate::storage::layout;
use crate::storage::manager::Storage;
use crate::storage::task::Task;
use crate::storage::transaction::MultiFileTransaction;
use crate::types::{ReferenceEntry, TaskChange, TaskChangeLogEntry};
use crate::utils::identity::{resolve_current_user_for_project, resolve_me_alias_for_project};
use crate::utils::project::{find_project, project_folder};

/// What [`TaskService::record_move`] did, with both IDs as they are stored.
#[derive(Debug)]
pub struct RecordedMove {
    pub from: String,
    pub to: String,
    /// False when the redirect was there already.
    pub changed: bool,
}

impl TaskService {
    /// Move a task to another project; see the module documentation.
    pub fn move_task(storage: &mut Storage, request: &TaskMoveRequest) -> LoTaRResult<TaskMoveResponse> {
        Self::move_past(storage, request, 0)
    }

    /// What [`Self::move_task`] would do once the moves in `previewed`, to
    /// the same project, were made. Always a dry run.
    pub fn preview_move(storage: &mut Storage, request: &TaskMoveRequest, previewed: &[TaskMoveResponse]) -> LoTaRResult<TaskMoveResponse> {
        let promised = previewed.iter().filter_map(|m| TaskId::parse(&m.to).ok()).map(|id| id.number).max().unwrap_or(0);
        Self::move_past(storage, &TaskMoveRequest { dry_run: true, ..request.clone() }, promised)
    }

    /// [`Self::move_task`], where a new number is also above `promised`.
    fn move_past(storage: &mut Storage, request: &TaskMoveRequest, promised: u64) -> LoTaRResult<TaskMoveResponse> {
        if !request.dry_run {
            crate::utils::job_identity::check_action(Some(crate::utils::job_identity::JobPermission::Tickets), &format!("move {}", request.id.trim()))
                .map_err(LoTaRError::ValidationError)?;
        }
        let root = storage.root_path.clone();
        let named = request.project.trim();
        let target = match find_project(named, &root) {
            Some(target) => target,
            None => {
                crate::utils::store_folders::check_not_store_folder(named, &root).map_err(LoTaRError::ValidationError)?;
                return Err(LoTaRError::ValidationError(format!("Project '{named}' does not exist; create it first, or check the prefix")));
            }
        };

        // An old ID of an already moved task moves the task it became.
        let (current, _) = Self::follow_moves(storage, request.id.trim(), None)?;
        let source = TaskId::parse(&current).map_err(|err| LoTaRError::InvalidTaskId(format!("{current}: {err}")))?;
        let from = source.canonical();
        if source.project == target {
            return Err(LoTaRError::ValidationError(format!("Task '{from}' is already in project '{target}'")));
        }
        match storage.resolve_task_location(&from) {
            Ok(location) if !location.is_in_root(&root) => {
                return Err(LoTaRError::ValidationError(format!(
                    "Task '{from}' is stored in workspace tasks root {} and cannot be moved from {}; run the command inside that workspace",
                    location.root.display(),
                    root.display()
                )));
            }
            Ok(_) => {}
            Err(TaskLookupError::NotFound(_)) => return Err(LoTaRError::TaskNotFound(from)),
            Err(err) => return Err(LoTaRError::ValidationError(err.to_string())),
        }
        Self::ensure_no_work_pending(&root, &from)?;

        // Automation may refuse the change (DEV-1992). When a rule's answer
        // depends on git, the check asks it outside the locks, then the move
        // tries once more, as an update does (DEV-1112).
        let check = crate::hooks::get().prepare_move_check(storage, &from, &target);
        let check = check.as_deref();
        match Self::move_checked(storage, request, &source, &target, promised, check) {
            Err(_) if check.is_some_and(|check| check.ask_git(storage)) => Self::move_checked(storage, request, &source, &target, promised, check),
            result => result,
        }
    }

    /// [`Self::move_task`] once the task and its target project are known.
    fn move_checked(
        storage: &mut Storage,
        request: &TaskMoveRequest,
        source: &TaskId,
        target: &str,
        promised: u64,
        check: Option<&dyn crate::hooks::UpdateCheck>,
    ) -> LoTaRResult<TaskMoveResponse> {
        let root = storage.root_path.clone();
        let from = source.canonical();
        // Refuses a broken target before the transaction makes its folder.
        Self::restore_config(&root, target)?;

        let mut txn = MultiFileTransaction::begin(&root, &[source.project.clone(), target.to_string()])?;
        // Read after it: beginning may have rolled back a crashed write of
        // the config (DEV-2293).
        let target_config = Self::restore_config(&root, target)?;
        let source_config = Self::resolve_config_for_project(&root, &source.project);
        let source_dir = root.join(&source.project);
        let file = match layout::find(&source_dir, source.number).as_slice() {
            [file] => file.clone(),
            [] => return Err(LoTaRError::TaskNotFound(from)),
            _ => {
                return Err(LoTaRError::ValidationError(format!("Task '{from}' is stored in more than one file; keep one copy before moving it")));
            }
        };
        let content = fs::read_to_string(&file.path)?;
        let original = crate::storage::task::parse_task_yaml_tolerant(&content)
            .ok_or_else(|| LoTaRError::ValidationError("Cannot safely move malformed task YAML; repair the task file first".to_string()))?;
        if original.deleted_at.is_some() {
            return Err(LoTaRError::ValidationError(format!("Task '{from}' is deleted; restore it before moving it")));
        }
        crate::storage::operations::ensure_writable(&source_dir, &file.path, &from)?;

        let target_dir = root.join(target);
        let (number, target_path, old_stub) = match Self::reclaimable_number(&root, &original, &from, target) {
            // Moving back onto its own stub: take the original number again,
            // in or out of the archive as the task is, not as the stub was.
            Some((number, stub)) => match layout::archive_target(&target_dir, &stub, file.archived) {
                Some(path) => (number, path, Some(stub)),
                None => (number, stub, None),
            },
            None => {
                let number = crate::storage::operations::StorageOperations::get_current_id(&target_dir).max(promised) + 1;
                let folder = if file.archived { target_dir.join(layout::ARCHIVE_DIR) } else { target_dir.clone() };
                (number, folder.join(format!("{number}.yml")), None)
            }
        };
        let to = format!("{target}-{number}");

        let mut task = original.clone();
        let changes = Self::fit_to_project(&root, &mut task, request, &target_config, target)?;
        Self::enforce_membership(&root, &task, &target_config, target)?;
        // Under the old ID: the new one isn't given out when a rule refuses.
        Self::check_refusal(storage, check, &from, Some(&original), &task, &target_config)?;

        let now = time::now_rfc3339();
        let actor = resolve_current_user_for_project(Some(root.as_path()), Some(target));
        let moved = TaskChange { field: "moved".into(), old: Some(from.clone()), new: Some(to.clone()) };
        task.moved_to = None;
        if !task.moved_from.contains(&from) {
            task.moved_from.push(from.clone());
        }
        task.moved_from.retain(|id| id != &to);
        task.modified = now.clone();
        task.history.push(TaskChangeLogEntry {
            extra: Default::default(),
            at: now.clone(),
            actor: actor.clone(),
            changes: std::iter::once(moved.clone())
                .chain(changes.iter().map(|change| TaskChange { field: change.field.clone(), old: change.old.clone(), new: change.new.clone() }))
                .collect(),
        });

        // The stub keeps only what identifies it. Remote issue references stay
        // so a sync pull of the old project sees a deleted match and skips
        // it, instead of importing the issue again.
        let stub = Task {
            title: original.title.clone(),
            created: original.created.clone(),
            deleted_at: Some(now.clone()),
            moved_to: Some(to.clone()),
            references: original.references.iter().filter(|reference| reference.jira.is_some() || reference.github.is_some()).cloned().collect(),
            history: vec![TaskChangeLogEntry { extra: Default::default(), at: now, actor, changes: vec![moved] }],
            ..Task::default()
        };

        task.archived = file.archived;
        if request.dry_run {
            drop(txn);
            return Ok(TaskMoveResponse {
                from,
                to: to.clone(),
                changes,
                dry_run: true,
                task: Self::with_current_links(storage, Self::dto_from_task(storage, &to, task)),
            });
        }

        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let serialize = |task: &Task| serde_yaml_ng::to_string(task).map_err(|err| LoTaRError::SerializationError(err.to_string()));
        txn.stage(&target_path, serialize(&task)?)?;
        txn.stage(&file.path, serialize(&stub)?)?;
        if let Some(old_stub) = &old_stub {
            txn.stage_removal(old_stub)?;
        }
        crate::own_writes::moved(&from, &to);
        txn.commit()?;

        // Files kept beside the task follow it; failures here leave a usable
        // move behind, so they are reported as warnings by the copy helpers.
        Self::carry_attachments(&root, &task.references, &source_config, &target_config);
        crate::hooks::get().ticket_moved(&root, &from, &to, &source_config, &target_config);

        let previous = Self::dto_from_task(storage, &from, original);
        let mut dto = Self::dto_from_task(storage, &to, task);
        crate::hooks::fire_task_event(storage, crate::hooks::TaskEvent::Moved, &dto, Some(&previous), &[]);
        // The rules may have changed the ticket.
        dto = Self::get(storage, &to, None).unwrap_or(dto);
        Ok(TaskMoveResponse { from, to: to.clone(), changes, dry_run: false, task: Self::with_current_links(storage, dto) })
    }

    /// Record a move that was made by hand (DEV-183): the file of `old` was
    /// renamed or moved to `new` outside LoTaR. Writes the stub at the old
    /// ID and adds the old ID to the task's `moved_from`, exactly as a move
    /// would have. A stub that names an ID no task has is corrected.
    pub fn record_move(storage: &mut Storage, old: &str, new: &str) -> LoTaRResult<RecordedMove> {
        let root = storage.root_path.clone();
        let parse = |raw: &str| TaskId::parse(raw.trim()).map_err(|err| LoTaRError::InvalidTaskId(format!("{raw}: {err}")));
        let (mut old_id, mut new_id) = (parse(old)?, parse(new)?);
        // The old project may be gone; the new one holds the task.
        if let Some(folder) = project_folder(&old_id.project, &root) {
            old_id.project = folder;
        }
        new_id.project = project_folder(&new_id.project, &root).ok_or_else(|| LoTaRError::TaskNotFound(new_id.canonical()))?;
        let (from, to) = (old_id.canonical(), new_id.canonical());
        if from == to {
            return Err(LoTaRError::ValidationError("The old and new ID are the same".to_string()));
        }
        if crate::storage::moves::follow(&root, &to).map_err(|err| LoTaRError::ValidationError(err.to_string()))?.is_some() {
            return Err(LoTaRError::ValidationError(format!("'{to}' is itself a moved task; record the move to its current ID")));
        }

        let projects = if old_id.project == new_id.project { vec![old_id.project.clone()] } else { vec![old_id.project.clone(), new_id.project.clone()] };
        fs::create_dir_all(root.join(&old_id.project))?;
        let mut txn = MultiFileTransaction::begin(&root, &projects)?;
        let new_file = match layout::find(&root.join(&new_id.project), new_id.number).as_slice() {
            [file] => file.clone(),
            [] => return Err(LoTaRError::TaskNotFound(to)),
            _ => {
                return Err(LoTaRError::ValidationError(format!("Task '{to}' is stored in more than one file; keep one copy first")));
            }
        };
        let content = fs::read_to_string(&new_file.path)?;
        let mut task = crate::storage::task::parse_task_yaml_tolerant(&content)
            .ok_or_else(|| LoTaRError::ValidationError(format!("Task '{to}' has malformed YAML; repair it first")))?;

        let old_files = layout::find(&root.join(&old_id.project), old_id.number);
        let broken_stub = match old_files.as_slice() {
            [] => None,
            [file] => {
                let content = fs::read_to_string(&file.path)?;
                let stub = crate::storage::task::parse_task_yaml_tolerant(&content);
                let target = stub.as_ref().and_then(|stub| stub.moved_to.clone()).filter(|target| !target.trim().is_empty());
                let (Some(stub), Some(target)) = (stub, target) else {
                    return Err(LoTaRError::ValidationError(format!("'{from}' still exists; move it with `lotar task move {from} --to <PROJECT>` instead")));
                };
                let target_id = TaskId::parse(target.trim()).ok();
                if target_id.as_ref().is_some_and(|id| id.canonical() == to) {
                    return Ok(RecordedMove { from, to, changed: false });
                }
                if target_id.is_some_and(|id| !id.locate(&root).is_empty()) {
                    return Err(LoTaRError::ValidationError(format!("'{from}' already redirects to '{target}'")));
                }
                Some((file.path.clone(), stub))
            }
            _ => {
                return Err(LoTaRError::ValidationError(format!("'{from}' is stored in more than one file")));
            }
        };

        let now = time::now_rfc3339();
        let actor = resolve_current_user_for_project(Some(root.as_path()), Some(&new_id.project));
        let moved = TaskChange { field: "moved".into(), old: Some(from.clone()), new: Some(to.clone()) };
        if !task.moved_from.contains(&from) {
            task.moved_from.push(from.clone());
        }
        task.history.push(TaskChangeLogEntry { extra: Default::default(), at: now.clone(), actor: actor.clone(), changes: vec![moved.clone()] });
        let (stub_path, mut stub) = broken_stub.unwrap_or_else(|| {
            let stub = Task { title: task.title.clone(), created: task.created.clone(), deleted_at: Some(now.clone()), ..Task::default() };
            (root.join(&old_id.project).join(format!("{}.yml", old_id.number)), stub)
        });
        stub.moved_to = Some(to.clone());
        stub.history.push(TaskChangeLogEntry { extra: Default::default(), at: now, actor, changes: vec![moved] });
        let serialize = |task: &Task| serde_yaml_ng::to_string(task).map_err(|err| LoTaRError::SerializationError(err.to_string()));
        txn.stage(&new_file.path, serialize(&task)?)?;
        txn.stage(&stub_path, serialize(&stub)?)?;
        txn.commit()?;
        Ok(RecordedMove { from, to, changed: true })
    }

    /// Work running on the task, or waiting to, works on its old ID and
    /// files; moving underneath it would split the work.
    fn ensure_no_work_pending(root: &Path, id: &str) -> LoTaRResult<()> {
        if let Some(pending) = crate::hooks::get().work_pending(root, id) {
            return Err(LoTaRError::ValidationError(format!("Task '{id}' has {pending}; wait for it to finish or stop it before moving the task")));
        }
        Ok(())
    }

    /// The number of a stub in `target` that redirects to this task: moving a
    /// task back to a project it came from takes its old number again.
    fn reclaimable_number(root: &Path, task: &Task, current: &str, target: &str) -> Option<(u64, PathBuf)> {
        task.moved_from.iter().rev().find_map(|old| {
            let parsed = TaskId::parse(old).ok()?;
            if parsed.project != target {
                return None;
            }
            let [file]: [layout::TaskFile; 1] = layout::find(&root.join(target), parsed.number).try_into().ok()?;
            crate::storage::moves::stub_target(&file.path)?;
            let follows = crate::storage::moves::follow(root, &parsed.canonical()).ok()??;
            (follows == current).then_some((parsed.number, file.path))
        })
    }

    /// Bring status, type, priority, people and custom fields in line with
    /// the target project: explicit request values win, values the target
    /// accepts stay, anything else falls back to the target's default.
    fn fit_to_project(root: &Path, task: &mut Task, request: &TaskMoveRequest, config: &ResolvedConfig, target: &str) -> LoTaRResult<Vec<TaskMoveChange>> {
        let mut changes = Vec::new();
        let mut note = |field: &str, old: Option<String>, new: Option<String>| {
            if old != new {
                changes.push(TaskMoveChange { field: field.to_string(), old, new });
            }
        };
        let missing_default = |field: &str, value: &str| {
            LoTaRError::ValidationError(format!("The {field} '{value}' does not exist in project '{target}' and it has no default; choose one for the move"))
        };

        let status = match request.status.as_deref() {
            Some(raw) => Some(validation::parse_status(raw, config)?),
            None if task.status.is_empty() => None,
            None => Some(match validation::parse_status(task.status.as_str(), config) {
                Ok(status) => status,
                Err(_) => config.effective_default_status().ok_or_else(|| missing_default("status", task.status.as_str()))?,
            }),
        };
        if let Some(status) = status {
            note("status", Some(task.status.to_string()), Some(status.to_string()));
            task.status = status;
        }

        let task_type = match request.task_type.as_deref() {
            Some(raw) => Some(validation::parse_task_type(raw, config)?),
            None if task.task_type.is_empty() => None,
            None => Some(match validation::parse_task_type(task.task_type.as_str(), config) {
                Ok(task_type) => task_type,
                Err(_) => config.effective_default_task_type().ok_or_else(|| missing_default("type", task.task_type.as_str()))?,
            }),
        };
        if let Some(task_type) = task_type {
            note("type", Some(task.task_type.to_string()), Some(task_type.to_string()));
            task.task_type = task_type;
        }

        let priority = match request.priority.as_deref() {
            Some(raw) => Some(validation::parse_priority(raw, config)?),
            None if task.priority.is_empty() => None,
            None => Some(match validation::parse_priority(task.priority.as_str(), config) {
                Ok(priority) => priority,
                Err(_) => config.effective_default_priority().ok_or_else(|| missing_default("priority", task.priority.as_str()))?,
            }),
        };
        if let Some(priority) = priority {
            note("priority", Some(task.priority.to_string()), Some(priority.to_string()));
            task.priority = priority;
        }

        let is_agent = |name: &str| config.is_agent(name);
        validation::PersonCheck { config, tasks_dir: Some(root), project: Some(target), on_ticket: [task.assignee.as_deref(), task.reporter.as_deref()] }
            .check_both(request.assignee.as_deref(), request.reporter.as_deref())?;
        let person = |raw: &str| {
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| {
                let resolved = resolve_me_alias_for_project(trimmed, Some(root), Some(target)).unwrap_or_else(|| trimmed.to_string());
                crate::utils::member::normalize_member_value(&resolved, is_agent)
            })
        };
        if let Some(raw) = request.reporter.as_deref() {
            let value = person(raw);
            note("reporter", task.reporter.clone(), value.clone());
            task.reporter = value;
        }
        if let Some(raw) = request.assignee.as_deref() {
            let value = person(raw);
            note("assignee", task.assignee.clone(), value.clone());
            task.assignee = value;
        }

        let mut fields = task.custom_fields.clone();
        if let Some(overrides) = request.custom_fields.as_ref() {
            for (key, value) in overrides {
                let existing = fields.keys().find(|stored| stored.trim().eq_ignore_ascii_case(key.trim())).cloned();
                if let Some(existing) = existing {
                    fields.remove(&existing);
                }
                let clears = value.is_null() || value.as_str().is_some_and(|text| text.is_empty());
                if !clears {
                    fields.insert(key.trim().to_string(), value.clone());
                }
            }
        }
        // A field stored without a name moves along where any field is allowed.
        let nameless: Option<crate::types::CustomFields> = config
            .custom_fields
            .has_wildcard()
            .then(|| task.custom_fields.iter().filter(|(key, _)| key.trim().is_empty()).map(|(key, value)| (key.clone(), value.clone())).collect());
        let resolved = validation::resolve_custom_fields(&fields, config, nameless.as_ref())
            .map_err(|err| LoTaRError::ValidationError(format!("{err} Set or drop it for the move (CLI: --field name=value, or --field name= to drop it).")))?;
        for change in super::custom_field_history::changes(&task.custom_fields, &resolved) {
            note(&change.field, change.old, change.new);
        }
        task.custom_fields = resolved;
        Ok(changes)
    }

    /// Copy attachment files when the two projects keep them in different
    /// folders. Files are copied, never moved: other tasks may share them.
    fn carry_attachments(root: &Path, references: &[ReferenceEntry], source: &ResolvedConfig, target: &ResolvedConfig) {
        let (Ok(from), Ok(to)) = (AttachmentService::compute_attachments_root(root, source), AttachmentService::compute_attachments_root(root, target)) else {
            return;
        };
        if from == to {
            return;
        }
        for name in references.iter().filter_map(|reference| reference.attachment.as_deref()) {
            if name.contains('/') || name.contains('\\') || name.contains("..") {
                continue;
            }
            // A name sharing another upload's content has no file of its
            // own: copy that blob, under its name (DEV-1439).
            let Some(src) = AttachmentService::find_stored_file(&from, name) else {
                continue;
            };
            let Some(leaf) = src.file_name() else {
                continue;
            };
            let dst = to.join(leaf);
            if !dst.exists()
                && let Err(err) = fs::create_dir_all(&to).and_then(|_| fs::copy(&src, &dst))
            {
                eprintln!("Warning: could not copy attachment {} to {}: {err}", src.display(), dst.display());
            }
        }
    }
}
