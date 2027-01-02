//! `--clear` for quick property commands (DEV-283): `lotar due-date ID
//! --clear` and `lotar assignee ID --clear` remove the value instead of
//! requiring `edit` or hand-edited YAML.

use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::elsewhere::{or_in_main_checkout, refusal};
use crate::cli::handlers::task::render::{ExplainPlacement, PropertyExplain};
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::task_edit::TaskEdit;
use crate::services::task_service::TaskService;
use crate::workspace::TasksDirectoryResolver;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearableField {
    DueDate,
    Assignee,
}

impl ClearableField {
    fn label(self) -> &'static str {
        match self {
            Self::DueDate => "due date",
            Self::Assignee => "assignee",
        }
    }

    fn explanation(self) -> &'static str {
        match self {
            Self::DueDate => "--clear removes the due date",
            Self::Assignee => "--clear or an empty value removes the assignee",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::DueDate => "due_date",
            Self::Assignee => "assignee",
        }
    }
}

pub fn clear_task_field(
    resolver: &TasksDirectoryResolver,
    project: Option<&str>,
    id: &str,
    field: ClearableField,
    dry_run: bool,
    explain: bool,
    renderer: &OutputRenderer,
) -> LoTaRResult<()> {
    let mut ctx = TaskCommandContext::new(resolver, project, Some(id))?;
    let elsewhere = |error: String| refusal(id, &resolver.path).unwrap_or_else(|| or_in_main_checkout(error, id, project, resolver));
    let full_id = ctx.resolve_full_task_id(id, project).map_err(|e| elsewhere(e.to_string()))?;
    let task = TaskService::get(&ctx.storage, &full_id, None).map_err(|e| elsewhere(e.to_string()))?;
    let current = match field {
        ClearableField::DueDate => task.due_date.clone(),
        ClearableField::Assignee => task.assignee.clone(),
    }
    .filter(|value| !value.trim().is_empty());
    // A running job records a cleared assignee for its end (DEV-320), also
    // when the ticket has none now (DEV-340), as does a paused job's retry
    // waiting in a serving instance, which this process can't see (DEV-1296).
    let mut to_job = field == ClearableField::Assignee && !dry_run && crate::services::instance_writes::served(&ctx.tasks_dir.path);
    if field == ClearableField::Assignee
        && let Some(job) = crate::services::running_jobs::running_job_for_ticket(&ctx.tasks_dir.path, &full_id)
    {
        if !job.takes_ticket_changes(&ctx.tasks_dir.path, &full_id) {
            return Err(format!("Ticket '{full_id}' has an active agent job (pid {}). Cancel it before changing assignee.", job.pid).into());
        }
        to_job = !dry_run;
    }
    let label = field.label();
    let explain = explain.then(|| PropertyExplain::info(field.explanation(), ExplainPlacement::After));
    let mut dropped_job = None;
    let mut patch = crate::api_types::TaskUpdate::default();
    match field {
        ClearableField::DueDate => patch.due_date = Some(String::new()),
        ClearableField::Assignee => patch.assignee = Some(String::new()),
    }
    let (status, message, changed) = match (&current, dry_run) {
        (None, _) if !to_job => ("success", format!("Task {full_id} has no {label}; no changes"), false),
        (Some(old), true) => {
            TaskService::preview_update(&ctx.storage, &full_id, patch, &TaskEdit::default())?;
            ("preview", format!("DRY RUN: would clear the {label} of {full_id} (now {old})"), false)
        }
        _ => {
            let receipt = crate::services::instance_writes::update(&mut ctx.storage, &full_id, patch, &|note| renderer.log_info(note))?;
            if let Some(outcome) = receipt.deferred.as_ref() {
                crate::cli::handlers::task::render::render_job_outcome(renderer, &full_id, outcome, explain);
                return Ok(());
            }
            dropped_job = receipt.dropped_job;
            if current.is_none() {
                ("success", format!("Task {full_id} has no {label}; no changes"), false)
            } else {
                ("success", format!("Task {full_id} {label} cleared"), true)
            }
        }
    };
    if matches!(renderer.format, OutputFormat::Json) {
        let mut payload = serde_json::json!({
            "status": status,
            "message": message,
            "task_id": full_id,
            "changed": changed,
            format!("old_{}", field.key()): current,
        });
        if let Some(dropped) = dropped_job {
            payload["dropped_job"] = serde_json::json!(dropped);
        }
        if let Some(explain) = explain {
            payload["explain"] = explain.message.into();
        }
        renderer.emit_json(&payload);
        return Ok(());
    }
    if status == "preview" {
        renderer.emit_info(message);
    } else {
        renderer.emit_success(message);
        if let Some(dropped) = dropped_job {
            renderer.emit_info(dropped.message);
        }
    }
    if let Some(explain) = explain {
        renderer.emit_info(explain.message);
    }
    Ok(())
}
