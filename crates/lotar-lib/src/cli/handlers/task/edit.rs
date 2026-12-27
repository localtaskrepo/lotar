use crate::api_types::describe_job_outcome;
use crate::cli::TaskEditArgs;
use crate::cli::handlers::CommandHandler;
use crate::cli::handlers::selection::select_ids;
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::mutation::{LoadedTask, ensure_membership, load_task, plan_auto_populate_members, render_edit_preview};
use crate::cli::validation::CliValidator;
use crate::errors::LoTaRResult;
use crate::services::description_edit::DescriptionEdit;
use crate::services::task_list::TaskQueryInput;
use crate::services::task_service::{TaskService, TaskUpdateReceipt};
use crate::types::custom_value_string;
use crate::utils::identity::resolve_me_alias_for_project;
use crate::workspace::TasksDirectoryResolver;

/// Handler for editing tasks
pub struct EditHandler;

impl CommandHandler for EditHandler {
    type Args = TaskEditArgs;
    type Result = LoTaRResult<()>;

    fn execute(mut args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &crate::output::OutputRenderer) -> Self::Result {
        renderer.log_info("edit: begin");
        // Once, so `--select` gives every task the same text.
        args.description = crate::cli::handlers::description_from_stdin(args.description)?;
        args.append = crate::cli::handlers::description_from_stdin(args.append)?;
        // A blank value is wrong for every task alike.
        description_edit(&args).validate()?;
        let Some(select) = args.select.as_deref() else {
            let id = args.id.clone().ok_or("Name the task to edit: a task ID, or --select '<query>'")?;
            let Some((full_id, receipt)) = edit_one(&args, &id, project, resolver, renderer)? else {
                return Ok(());
            };
            render_edited(renderer, &full_id, receipt);
            return Ok(());
        };

        // `--select` (DEV-394) edits every matching task the same way, as
        // `lotar sprint add --select` and `task archive --select` do.
        // A blank query would select every task (DEV-282).
        if select.trim().is_empty() {
            return Err("--select is empty: give a query, or name the task by ID".into());
        }
        let mut ctx = TaskCommandContext::new(resolver, project, args.id.as_deref())?;
        let mut ids: Vec<String> = Vec::new();
        if let Some(id) = args.id.as_deref() {
            ids.push(ctx.resolve_full_task_id(id, project)?);
        }
        let mut search = String::new();
        if let Some(prefix) = project {
            search.push_str(&format!("project={} ", ctx.project_prefix_for(Some(prefix))));
        }
        search.push_str(select);
        ids.extend(select_ids(TaskQueryInput::default(), &search, &ctx.storage, &ctx.config, resolver, renderer)?);
        drop(ctx);
        let mut seen = std::collections::HashSet::new();
        ids.retain(|id| seen.insert(id.clone()));

        let mut updated = Vec::new();
        let mut unchanged = Vec::new();
        let mut deferred = Vec::new();
        let mut failed: Vec<(String, String)> = Vec::new();
        let mut dropped_jobs = Vec::new();
        for id in &ids {
            match edit_one(&args, id, project, resolver, renderer) {
                Ok(Some((full_id, receipt))) => {
                    dropped_jobs.extend(receipt.dropped_job.map(|dropped| (full_id.clone(), dropped)));
                    if receipt.changed {
                        updated.push(full_id.clone());
                    } else if receipt.deferred.is_none() {
                        unchanged.push(full_id.clone());
                    }
                    deferred.extend(receipt.deferred.map(|outcome| (full_id, outcome)));
                }
                Ok(None) => {}
                Err(error) => failed.push((id.clone(), error.to_string())),
            }
        }
        match renderer.format {
            crate::output::OutputFormat::Json => {
                let mut payload = serde_json::json!({
                "status": if failed.is_empty() { "ok" } else { "error" },
                "action": "task.edit",
                "dry_run": args.dry_run,
                "updated": updated,
                "unchanged": unchanged,
                "failed": failed.iter().map(|(id, error)| serde_json::json!({"id": id, "error": error})).collect::<Vec<_>>(),
                });
                if !deferred.is_empty() {
                    payload["deferred"] = deferred
                        .iter()
                        .map(|(id, outcome)| serde_json::json!({"id": id, "message": describe_job_outcome(outcome).join("; "), "outcome": outcome}))
                        .collect();
                }
                if !dropped_jobs.is_empty() {
                    payload["dropped_jobs"] =
                        dropped_jobs.iter().map(|(id, dropped)| serde_json::json!({"id": id, "job_id": dropped.job_id, "message": dropped.message})).collect();
                }
                renderer.emit_json(&payload);
            }
            _ => {
                if ids.is_empty() {
                    renderer.emit_info("No tasks match the query");
                } else if !updated.is_empty() {
                    renderer.emit_success(format_args!("Updated {} task(s): {}", updated.len(), updated.join(", ")));
                }
                if !unchanged.is_empty() {
                    renderer.emit_info(format_args!("Nothing changed in {} task(s): {}", unchanged.len(), unchanged.join(", ")));
                }
                for (id, outcome) in &deferred {
                    for line in describe_job_outcome(outcome) {
                        renderer.emit_success(format_args!("{id}: {line}"));
                    }
                }
                for (_, dropped) in &dropped_jobs {
                    renderer.emit_info(&dropped.message);
                }
                for (id, error) in &failed {
                    renderer.emit_error(format_args!("{id}: {error}"));
                }
            }
        }
        if failed.is_empty() { Ok(()) } else { Err(format!("{} task(s) could not be edited", failed.len()).into()) }
    }
}

/// What the edit did to one task: updated it, changed nothing, or left a
/// status or assignee for the end of the ticket's running job.
fn render_edited(renderer: &crate::output::OutputRenderer, full_id: &str, receipt: TaskUpdateReceipt) {
    let held = receipt.deferred.as_ref().map(describe_job_outcome).unwrap_or_default();
    let updated = receipt.changed.then(|| format!("Task '{full_id}' updated successfully"));
    let unchanged = (!receipt.changed && receipt.deferred.is_none()).then(|| format!("Nothing changed in '{full_id}'"));
    if matches!(renderer.format, crate::output::OutputFormat::Json) {
        let message: Vec<String> = updated.into_iter().chain(unchanged).chain(held).collect();
        let mut payload = serde_json::json!({
            "status": "success",
            "message": message.join("; "),
            "task_id": full_id,
            "changed": receipt.changed,
            "task": receipt.dto,
        });
        if let Some(outcome) = receipt.deferred {
            payload["deferred"] = serde_json::json!(outcome);
        }
        if let Some(dropped) = receipt.dropped_job {
            payload["dropped_job"] = serde_json::json!(dropped);
        }
        renderer.emit_json(&payload);
        return;
    }
    if let Some(message) = updated {
        renderer.emit_success(message);
    }
    if let Some(message) = unchanged {
        renderer.emit_info(message);
    }
    for line in held {
        renderer.emit_success(format_args!("{full_id}: {line}"));
    }
    if let Some(dropped) = receipt.dropped_job {
        renderer.emit_info(dropped.message);
    }
}

fn description_edit(args: &TaskEditArgs) -> DescriptionEdit {
    DescriptionEdit { append: args.append.clone(), check: args.check.clone(), uncheck: args.uncheck.clone() }
}

/// Apply the edit to one task. Returns what the update did, or `None` after a
/// dry run, which renders its preview.
fn edit_one(
    args: &TaskEditArgs,
    id: &str,
    project: Option<&str>,
    resolver: &TasksDirectoryResolver,
    renderer: &crate::output::OutputRenderer,
) -> LoTaRResult<Option<(String, TaskUpdateReceipt)>> {
    let TaskEditArgs { title, task_type, priority, reporter, assignee, effort, due, description, tags, untag, fields, dry_run, .. } = args;
    let dry_run = *dry_run;
    let mut ctx = TaskCommandContext::new(resolver, project, Some(id))?;
    let LoadedTask { full_id, project_prefix, mut task } = load_task(&mut ctx, id, project)?;

    let autop_members_enabled = ctx.config.auto_populate_members;
    let stored = task.clone();
    let validator = CliValidator::new(&ctx.config).with_people(&ctx.tasks_dir.path, Some(&project_prefix), Some(&stored));

    // Build a TaskUpdate from validated args
    let mut patch = crate::api_types::TaskUpdate::default();

    if let Some(title) = title {
        task.title = title.clone();
        patch.title = Some(title.clone());
    }

    if let Some(task_type) = task_type {
        let validated = validator.validate_task_type(task_type).map_err(|e| format!("Task type validation failed: {}", e))?;
        task.task_type = validated.clone();
        patch.task_type = Some(validated.to_string());
    }

    if let Some(priority) = priority {
        let validated = validator.validate_priority(priority).map_err(|e| format!("Priority validation failed: {}", e))?;
        task.priority = validated.clone();
        patch.priority = Some(validated.to_string());
    }

    if let Some(reporter) = reporter {
        let trimmed = reporter.trim();
        if trimmed.is_empty() {
            task.reporter = None;
            patch.reporter = Some(String::new());
        } else {
            let validation = if autop_members_enabled { validator.validate_reporter_allow_unknown(trimmed) } else { validator.validate_reporter(trimmed) };
            let validated = validation.map_err(|e| format!("Reporter validation failed: {}", e))?;
            let resolved = resolve_me_alias_for_project(&validated, Some(ctx.tasks_dir.path.as_path()), Some(&project_prefix));
            task.reporter = resolved.clone();
            patch.reporter = resolved;
        }
    }

    if let Some(assignee) = assignee {
        let trimmed = assignee.trim();
        if trimmed.is_empty() {
            task.assignee = None;
            patch.assignee = Some(String::new());
        } else {
            let validation = if autop_members_enabled { validator.validate_assignee_allow_unknown(trimmed) } else { validator.validate_assignee(trimmed) };
            let validated = validation.map_err(|e| format!("Assignee validation failed: {}", e))?;
            let resolved = resolve_me_alias_for_project(&validated, Some(ctx.tasks_dir.path.as_path()), Some(&project_prefix));
            task.assignee = resolved.clone();
            patch.assignee = resolved;
        }
    }

    // Same validation as `add` and `effort` (DEV-282).
    if let Some(effort) = effort {
        let normalized = crate::utils::effort::parse_effort(effort).map(|parsed| parsed.canonical).map_err(|e| format!("Effort validation failed: {}", e))?;
        task.effort = Some(normalized.clone());
        patch.effort = Some(normalized);
    }

    if let Some(due) = due {
        let value = validator.parse_due_date(due).map_err(|e| format!("Due date validation failed: {}", e))?;
        task.due_date = Some(value.clone());
        patch.due_date = Some(value);
    }

    if let Some(description) = description {
        task.description = Some(description.clone());
        patch.description = Some(description.clone());
    }

    if !tags.is_empty() {
        for value in tags {
            for tag in validator.validate_tag_list(value).map_err(|e| format!("Tag validation failed: {}", e))? {
                if !task.tags.contains(&tag) {
                    task.tags.push(tag);
                }
            }
        }
        patch.tags = Some(task.tags.clone());
    }

    // `--untag` removes tags (DEV-283); matching ignores case. A comma list
    // removes the tag saved as typed, `a,b`, else each of its parts (DEV-1790).
    if !untag.is_empty() {
        let mut gone: Vec<&str> = Vec::new();
        for value in untag {
            let whole = value.trim();
            if task.tags.iter().any(|tag| tag.eq_ignore_ascii_case(whole)) {
                gone.push(whole);
            } else {
                gone.extend(crate::utils::tags::split_tag_list(whole));
            }
        }
        task.tags.retain(|tag| !gone.iter().any(|gone| gone.eq_ignore_ascii_case(tag)));
        patch.tags = Some(task.tags.clone());
    }

    if !fields.is_empty() {
        let mut merged = task.custom_fields.clone();
        for (key, value) in fields {
            // `=` drops a field stored without a name, which no new field may be.
            let validated_key = if key.is_empty() && value.trim().is_empty() {
                String::new()
            } else {
                validator.validate_custom_field_name(key).map_err(|e| format!("Custom field validation failed for '{}': {}", key, e))?
            };
            // `key=` drops the field, as in `task move` (DEV-394).
            merged.retain(|existing, _| !existing.trim().eq_ignore_ascii_case(&validated_key));
            if !value.trim().is_empty() {
                merged.insert(validated_key, custom_value_string(value.clone()));
            }
        }
        task.custom_fields = merged.clone();
        patch.custom_fields = Some(merged);
    }

    #[expect(clippy::drop_non_drop, reason = "marks where the validator's borrow ends before the configuration is used again")]
    drop(validator);

    plan_auto_populate_members(&mut ctx, &task);
    ensure_membership(&ctx, &task, &project_prefix)?;

    if dry_run {
        let edit = description_edit(args);
        let with_description = description.is_some() || !edit.is_empty();
        let (before, after) = TaskService::preview_update(&ctx.storage, &full_id, patch, &edit)?;
        if !edit.is_empty() {
            task.description = Some(edit.apply(task.description.as_deref())?);
        }
        render_edit_preview(renderer, id, &task, with_description, (&before, &after));
        return Ok(None);
    }

    renderer.log_debug("edit: persisting edits via TaskService");
    let receipt =
        crate::services::instance_writes::update_with_edit(&mut ctx.storage, &full_id, patch, description_edit(args), &|note| renderer.log_info(note))?;
    Ok(Some((full_id, receipt)))
}

#[cfg(test)]
#[path = "../../../../tests/common/dev99_cli_edit_cases.rs"]
mod dev99_cli_edit_cases;
