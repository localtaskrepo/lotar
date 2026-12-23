use crate::api_types::TaskDTO;
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::elsewhere::refusal;
use crate::errors::LoTaRResult;
use crate::output::OutputRenderer;
use crate::services::task_service::TaskService;
use crate::storage::task::Task;

pub struct LoadedTask {
    pub full_id: String,
    pub project_prefix: String,
    pub task: Task,
}

/// A task loaded through the deletion-aware lookup: soft-deleted tasks
/// resolve too, and `task.deleted_at` distinguishes them.
pub struct LoadedDeletedAwareTask {
    pub full_id: String,
    pub project_prefix: String,
    pub task: TaskDTO,
}

/// Same resolution pipeline as [`load_task`] (prefix resolution,
/// effective-project update) but resolving through
/// `TaskService::get_including_deleted` so soft-deleted tasks remain
/// addressable for delete/restore flows.
pub fn load_task_including_deleted(ctx: &mut TaskCommandContext, raw_id: &str, project: Option<&str>) -> LoTaRResult<LoadedDeletedAwareTask> {
    ctx.project_resolver
        .validate_task_id_format(raw_id)
        .map_err(|e| refusal(raw_id, ctx.storage_root()).unwrap_or_else(|| format!("Invalid task ID: {}", e)))?;

    let full_id = ctx.resolve_full_task_id(raw_id, project)?;
    let project_prefix = crate::storage::TaskId::parse(&full_id).map(|parsed| parsed.project).unwrap_or_default();

    let task = TaskService::get_including_deleted(&ctx.storage, &full_id, Some(project_prefix.as_str()))
        .ok()
        .ok_or_else(|| missing_task_message(ctx, raw_id, &full_id))?;

    ctx.update_effective_project(Some(project_prefix.as_str()))?;

    Ok(LoadedDeletedAwareTask { full_id, project_prefix, task })
}

pub fn load_task(ctx: &mut TaskCommandContext, raw_id: &str, project: Option<&str>) -> LoTaRResult<LoadedTask> {
    ctx.project_resolver
        .validate_task_id_format(raw_id)
        .map_err(|e| refusal(raw_id, ctx.storage_root()).unwrap_or_else(|| format!("Invalid task ID: {}", e)))?;

    let full_id = ctx.resolve_full_task_id(raw_id, project)?;
    let project_prefix = crate::storage::TaskId::parse(&full_id).map(|parsed| parsed.project).unwrap_or_default();

    let task = ctx.storage.get(&full_id, &project_prefix).ok_or_else(|| missing_task_message(ctx, raw_id, &full_id))?;

    if task.deleted_at.is_some() {
        return Err(format!("Task '{}' is soft-deleted; restore it before reading or editing it", raw_id).into());
    }

    ctx.update_effective_project(Some(project_prefix.as_str()))?;

    Ok(LoadedTask { full_id, project_prefix, task })
}

/// Plan membership validation without writing; TaskService re-plans and stages
/// the project config under its coordinated update transaction.
pub fn plan_auto_populate_members(ctx: &mut TaskCommandContext, task: &Task) {
    let missing = TaskService::missing_members_for_task(task, &ctx.config);
    if missing.is_empty() {
        return;
    }

    let mut merged = ctx.config.members.clone();
    for candidate in missing.iter() {
        if !merged.iter().any(|existing| existing.eq_ignore_ascii_case(candidate)) {
            merged.push(candidate.clone());
        }
    }
    merged.sort_by_key(|value| value.to_ascii_lowercase());
    ctx.config.members = merged;
}

pub fn ensure_membership(ctx: &TaskCommandContext, task: &Task, project_prefix: &str) -> LoTaRResult<()> {
    TaskService::enforce_membership(task, &ctx.config, project_prefix).map_err(|e| format!("Member validation failed: {}", e).into())
}

/// What a dry run would save; the description only when the edit changes it.
pub fn render_edit_preview(renderer: &OutputRenderer, id: &str, task: &Task, with_description: bool) {
    match renderer.format {
        crate::output::OutputFormat::Json => {
            let mut obj = serde_json::json!({
                "status": "preview",
                "action": "edit",
                "task_id": id,
                "task_type": task.task_type.to_string(),
                "priority": task.priority.to_string(),
                "assignee": task.assignee,
                "due_date": task.due_date,
                "tags": task.tags,
            });
            if with_description {
                obj["description"] = serde_json::json!(task.description);
            }
            renderer.emit_json(&obj);
        }
        _ => {
            renderer.emit_info(format_args!(
                "DRY RUN: Would update '{}' with: type={:?}, priority={}, assignee={:?}, due={:?}, tags={}",
                id,
                task.task_type,
                task.priority,
                task.assignee,
                task.due_date,
                if task.tags.is_empty() { "-".to_string() } else { task.tags.join(",") }
            ));
            if with_description {
                renderer.emit_info(format_args!("Description:\n{}", task.description.as_deref().unwrap_or_default()));
            }
        }
    }
}

/// Why a task could not be loaded: a duplicated ID names every file that
/// stores it (DEV-4), one of another registered repo names its folder
/// (DEV-1542), anything else is "not found".
fn missing_task_message(ctx: &TaskCommandContext, raw_id: &str, full_id: &str) -> String {
    match ctx.storage.resolve_task_location(full_id) {
        Err(error @ crate::storage::identity::TaskLookupError::Ambiguous { .. }) => error.to_string(),
        _ => refusal(raw_id, ctx.storage_root()).unwrap_or_else(|| format!("Task '{}' not found", raw_id)),
    }
}
