use crate::api_types::TaskDTO;
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::elsewhere::{or_in_main_checkout, refusal};
use crate::errors::LoTaRResult;
use crate::output::OutputRenderer;
use crate::services::task_field_diff::field_changes;
use crate::services::task_service::TaskService;
use crate::storage::task::Task;
use crate::types::custom_value_items;
use std::collections::BTreeSet;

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

    let full_id = ctx.resolve_full_task_id(raw_id, project).map_err(|e| or_in_main_checkout(e.to_string(), raw_id, project, &ctx.tasks_dir))?;
    let project_prefix = crate::storage::TaskId::parse(&full_id).map(|parsed| parsed.project).unwrap_or_default();

    let task = TaskService::get_including_deleted(&ctx.storage, &full_id, Some(project_prefix.as_str()))
        .ok()
        .ok_or_else(|| missing_task_message(ctx, raw_id, &full_id, project))?;

    ctx.update_effective_project(Some(project_prefix.as_str()))?;

    Ok(LoadedDeletedAwareTask { full_id, project_prefix, task })
}

pub fn load_task(ctx: &mut TaskCommandContext, raw_id: &str, project: Option<&str>) -> LoTaRResult<LoadedTask> {
    ctx.project_resolver
        .validate_task_id_format(raw_id)
        .map_err(|e| refusal(raw_id, ctx.storage_root()).unwrap_or_else(|| format!("Invalid task ID: {}", e)))?;

    let full_id = ctx.resolve_full_task_id(raw_id, project).map_err(|e| or_in_main_checkout(e.to_string(), raw_id, project, &ctx.tasks_dir))?;
    let project_prefix = crate::storage::TaskId::parse(&full_id).map(|parsed| parsed.project).unwrap_or_default();

    let task = ctx.storage.get(&full_id, &project_prefix).ok_or_else(|| missing_task_message(ctx, raw_id, &full_id, project))?;

    if task.deleted_at.is_some() {
        return Err(format!("Task '{}' is soft-deleted; restore it before reading or editing it", raw_id).into());
    }

    ctx.update_effective_project(Some(project_prefix.as_str()))?;

    Ok(LoadedTask { full_id, project_prefix, task })
}

/// Plan membership validation without writing; TaskService re-plans and stages
/// the config under its coordinated update transaction.
pub fn plan_auto_populate_members(ctx: &mut TaskCommandContext, task: &Task, project_prefix: &str) {
    if !crate::config::members::new_names_join(&ctx.config, &ctx.tasks_dir.path, Some(project_prefix)) {
        return;
    }
    let missing = TaskService::missing_members_for_task(task, &ctx.config);
    if missing.is_empty() {
        return;
    }

    let mut merged = ctx.config.members.clone();
    for candidate in missing.iter() {
        if !merged.iter().any(|existing| crate::types::eq_letters(existing, candidate)) {
            merged.push(candidate.clone());
        }
    }
    merged.sort_by_key(|value| value.to_lowercase());
    ctx.config.members = merged;
}

pub fn ensure_membership(ctx: &TaskCommandContext, task: &Task, project_prefix: &str) -> LoTaRResult<()> {
    TaskService::enforce_membership(&ctx.tasks_dir.path, task, &ctx.config, project_prefix).map_err(|e| format!("Member validation failed: {}", e).into())
}

/// What a dry run would change, from `before` to `after`. JSON also has the
/// main fields of `task`, the ticket with the values as the edit gives them;
/// the description only when the edit sets it.
pub fn render_edit_preview(renderer: &OutputRenderer, id: &str, task: &Task, with_description: bool, (before, after): (&Task, &Task)) {
    match renderer.format {
        crate::output::OutputFormat::Json => {
            // Of the custom fields, only the changed ones.
            let (mut old, mut new) = (before.clone(), after.clone());
            old.custom_fields.retain(|name, value| after.custom_fields.get(name) != Some(value));
            new.custom_fields.retain(|name, value| before.custom_fields.get(name) != Some(value));
            let changes: Vec<_> =
                field_changes(&old, &new).into_iter().map(|change| serde_json::json!({"field": change.field, "old": change.old, "new": change.new})).collect();
            let mut obj = serde_json::json!({
                "status": "preview",
                "action": "edit",
                "task_id": id,
                "task_type": task.task_type.to_string(),
                "priority": task.priority.to_string(),
                "assignee": task.assignee,
                "due_date": task.due_date,
                "tags": task.tags,
                "changes": changes,
            });
            if with_description {
                obj["description"] = serde_json::json!(task.description);
            }
            renderer.emit_json(&obj);
        }
        _ => {
            let lines = change_lines(before, after);
            if lines.is_empty() {
                renderer.emit_info(format_args!("DRY RUN: Would change nothing in '{id}'"));
            } else {
                renderer.emit_info(format_args!("DRY RUN: Would update '{id}':\n{}", lines.join("\n")));
            }
        }
    }
}

/// The changed fields with their old and new value, named and written as in
/// `lotar show`; the description comes last, in full.
fn change_lines(before: &Task, after: &Task) -> Vec<String> {
    let shown = |value: &str| if value.trim().is_empty() { "(empty)".to_string() } else { value.to_string() };
    let optional = |value: &Option<String>| value.clone().unwrap_or_default();
    let mut fields = vec![
        ("Title", before.title.clone(), after.title.clone()),
        ("Type", before.task_type.to_string(), after.task_type.to_string()),
        ("Priority", before.priority.to_string(), after.priority.to_string()),
        ("Assignee", optional(&before.assignee), optional(&after.assignee)),
        ("Reporter", optional(&before.reporter), optional(&after.reporter)),
        ("Due", optional(&before.due_date), optional(&after.due_date)),
        ("Effort", optional(&before.effort), optional(&after.effort)),
        ("Tags", before.tags.join(", "), after.tags.join(", ")),
    ];
    fields.retain(|(_, old, new)| old != new);
    let custom = |task: &Task, name: &String| task.custom_fields.get(name).map(|value| custom_value_items(value).join(", ")).unwrap_or_default();
    let names: BTreeSet<&String> = before.custom_fields.keys().chain(after.custom_fields.keys()).collect();
    let changed = names.into_iter().filter(|name| before.custom_fields.get(*name) != after.custom_fields.get(*name));
    fields.extend(changed.map(|name| (name.as_str(), custom(before, name), custom(after, name))));

    let mut lines: Vec<String> = fields.iter().map(|(label, old, new)| format!("  {label}: {} → {}", shown(old), shown(new))).collect();
    if before.description != after.description {
        for (label, text) in [("Old", &before.description), ("New", &after.description)] {
            let text = optional(text);
            let gap = if text.trim().is_empty() { ' ' } else { '\n' };
            lines.push(format!("  {label} description:{gap}{}", shown(&text)));
        }
    }
    lines
}

/// Why a task could not be loaded: a duplicated ID names every file that
/// stores it (DEV-4), one of another registered repo names its folder
/// (DEV-1542), anything else is "not found", with the main checkout's folder
/// when that has it (DEV-2599).
fn missing_task_message(ctx: &TaskCommandContext, raw_id: &str, full_id: &str, project: Option<&str>) -> String {
    match ctx.storage.resolve_task_location(full_id) {
        Err(error @ crate::storage::identity::TaskLookupError::Ambiguous { .. }) => error.to_string(),
        _ => refusal(raw_id, ctx.storage_root()).unwrap_or_else(|| or_in_main_checkout(format!("Task '{raw_id}' not found"), raw_id, project, &ctx.tasks_dir)),
    }
}
