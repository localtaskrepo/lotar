use crate::api_types::TaskUpdate;
use crate::cli::handlers::CommandHandler;
use crate::cli::handlers::assignee::{explain_assignee, is_current_assignee, validate_new_assignee};
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::errors::TaskStorageAction;
use crate::cli::handlers::task::mutation::{LoadedTask, load_task};
use crate::cli::handlers::task::render::{
    ExplainPlacement, PropertyCurrent, PropertyExplain, PropertyNoop, PropertyPreview, PropertySuccess, render_job_outcome, render_property_current,
    render_property_noop, render_property_preview, render_property_success,
};
use crate::cli::validation::CliValidator;
use crate::config::types::ResolvedConfig;
use crate::errors::LoTaRResult;
use crate::output::OutputRenderer;
use crate::services::running_jobs::running_job_for_ticket;
use crate::services::task_edit::{FirstOwner, TaskEdit};
use crate::services::task_service::{TaskService, TaskUpdateReceipt};
use crate::types::{TaskStatus, enum_token_eq};
use crate::workspace::TasksDirectoryResolver;
use serde_json::Value;

const AUTO_ASSIGN_EXPLANATION: &str = "auto-assign uses CODEOWNERS default when enabled, otherwise default_reporter→git user.name/email→system username";
const NAMED_ASSIGNEE_EXPLANATION: &str = "the named assignee wins over auto-assign and over one an automation rule sets for this change";

pub struct StatusHandler;

pub struct StatusArgs {
    pub task_id: String,
    pub new_status: Option<String>,
    /// Set with the status in the same write; an empty value clears it.
    pub assignee: Option<String>,
    pub explicit_project: Option<String>,
    pub dry_run: bool,
    pub explain: bool,
}

impl StatusArgs {
    pub fn new(task_id: String, new_status: Option<String>, explicit_project: Option<String>) -> Self {
        Self { task_id, new_status, assignee: None, explicit_project, dry_run: false, explain: false }
    }
}

impl CommandHandler for StatusHandler {
    type Args = StatusArgs;
    type Result = LoTaRResult<()>;

    fn execute(args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        let StatusArgs { task_id, new_status, assignee, explicit_project, dry_run, explain } = args;
        if new_status.is_none() && assignee.is_some() {
            return Err(format!(
                "--assignee needs a new status here; to change only the assignee, use `lotar assignee {task_id} <HANDLE>` (`--clear` clears it)"
            )
            .into());
        }

        let project_hint = explicit_project.as_deref().or(project);

        renderer.log_info(format_args!("status: begin task_id={} explicit_project={:?}", task_id, project_hint));

        let mut ctx = if new_status.is_some() {
            TaskCommandContext::new(resolver, project_hint, Some(task_id.as_str()))?
        } else {
            TaskCommandContext::new_read_only(resolver, project_hint, Some(task_id.as_str()))?
        };

        let loaded = load_task(&mut ctx, &task_id, project_hint)?;

        if let Some(candidate) = new_status {
            return handle_set_status(&candidate, assignee.as_deref(), dry_run, explain, &loaded, &mut ctx, renderer);
        }

        render_current_status(renderer, &loaded.full_id, &loaded.task.status);
        Ok(())
    }
}

/// The assignee `--assignee` names, next to the ticket's current one.
struct NamedAssignee {
    old: Option<String>,
    /// `None` clears it.
    new: Option<String>,
    unchanged: bool,
}

impl NamedAssignee {
    fn new(candidate: &str, task: &crate::storage::task::Task, ctx: &TaskCommandContext) -> LoTaRResult<Self> {
        let old = task.assignee.clone();
        if candidate.trim().is_empty() {
            return Ok(Self { unchanged: old.is_none(), old, new: None });
        }
        let new = validate_new_assignee(candidate, task, ctx)?;
        Ok(Self { unchanged: is_current_assignee(&new, old.as_deref(), ctx), old, new: Some(new) })
    }

    /// What a text line says about it after the status.
    fn describe(&self, dry_run: bool) -> String {
        let old = self.old.as_deref().unwrap_or("-");
        match (&self.new, self.unchanged) {
            (None, true) => "no assignee to clear".to_string(),
            (Some(_), true) => format!("assignee is already {old}"),
            (None, false) if dry_run => format!("would clear the assignee (now {old})"),
            (None, false) => format!("assignee cleared (was {old})"),
            (Some(new), false) if dry_run => format!("would change assignee from {old} to {new}"),
            (Some(new), false) => format!("assignee changed from {old} to {new}"),
        }
    }

    fn json(&self) -> [(&'static str, Value); 2] {
        let new = if self.unchanged { &self.old } else { &self.new };
        [("old_assignee", self.old.clone().into()), ("new_assignee", new.clone().into())]
    }
}

fn handle_set_status(
    candidate: &str,
    assignee: Option<&str>,
    dry_run: bool,
    explain: bool,
    LoadedTask { full_id, task, .. }: &LoadedTask,
    ctx: &mut TaskCommandContext,
    renderer: &OutputRenderer,
) -> LoTaRResult<()> {
    let validator = CliValidator::new(&ctx.config);
    renderer.log_debug(format_args!("status: validating new_status='{}'", candidate));
    let validated_status = validator.validate_status(candidate).map_err(|e| format!("Status validation failed: {}", e))?;
    let mut named = assignee.map(|value| NamedAssignee::new(value, task, ctx)).transpose()?;

    // A running agent job keeps the change for its end (DEV-320); what the
    // command names is its outcome, without an auto-assigned assignee. The
    // current status set back drops a recorded one (DEV-340), so it goes
    // to the job too, and to a serving instance, where a paused job's retry
    // may wait that this process can't see (DEV-1296).
    let running_job = running_job_for_ticket(&ctx.tasks_dir.path, full_id);
    let old_status = task.status.clone();
    let to_job = !dry_run
        && (running_job.as_ref().is_some_and(|job| job.takes_ticket_changes(&ctx.tasks_dir.path, full_id))
            || crate::services::instance_writes::served(&ctx.tasks_dir.path));
    let explain = explain
        .then(|| PropertyExplain::info(explain_status(candidate, assignee, &old_status, &validated_status, named.as_ref(), ctx), ExplainPlacement::After));
    // The status it has, spelled otherwise in the file (`todo` for `Todo`),
    // is no change, and the file keeps its spelling (DEV-2388).
    let new_status = if enum_token_eq(old_status.as_str(), validated_status.as_str()) { old_status.clone() } else { validated_status };
    let unchanged = old_status == new_status && named.as_ref().is_none_or(|named| named.unchanged);
    if unchanged && !to_job {
        renderer.log_info("status: no-op (old == new)");
        render_status_noop(renderer, full_id, &old_status, named.as_ref(), explain);
        return Ok(());
    }

    let was_unassigned = task.assignee.is_none();
    let should_assign = named.is_none() && running_job.is_none() && should_auto_assign(&ctx.config, &old_status, &new_status, was_unassigned);
    let resolved_assignee = if should_assign { resolve_auto_assign_candidate(task, ctx) } else { None };

    let new_assignee = named.as_ref().map(|named| named.new.clone().unwrap_or_default());
    let patch = TaskUpdate { status: Some(new_status.to_string()), assignee: new_assignee, ..TaskUpdate::default() };
    // Only while nobody has the ticket when the change is written (DEV-2260).
    let first_owner = resolved_assignee.clone().map(|assignee| FirstOwner { from: old_status.clone(), assignee });
    let edit = TaskEdit { first_owner, ..TaskEdit::default() };

    if dry_run {
        TaskService::preview_update(&ctx.storage, full_id, patch, &edit).map_err(TaskStorageAction::Update.map_err(full_id))?;
        render_status_preview(renderer, full_id, &old_status, &new_status, resolved_assignee.as_deref(), named.as_ref(), explain);
        return Ok(());
    }

    // A job run by a lotar-agent-wrapper process can't record an outcome
    // (no job record); refuse as before. Other running jobs get the change
    // as their outcome (DEV-320).
    if let Some(job) = running_job.as_ref()
        && !job.takes_ticket_changes(&ctx.tasks_dir.path, full_id)
    {
        return Err(format!("Ticket '{}' has an active agent job (pid {}). Cancel it before changing status.", full_id, job.pid).into());
    }

    renderer.log_debug("status: persisting change via TaskService");

    let note = |note: &str| renderer.log_info(note);
    let receipt = if named.is_some() {
        crate::services::instance_writes::update_as_named(&mut ctx.storage, full_id, patch, true, &note)
    } else {
        crate::services::instance_writes::update_with_edit(&mut ctx.storage, full_id, patch, edit, &note)
    }
    .map_err(TaskStorageAction::Update.map_err(full_id))?;
    if let Some(outcome) = receipt.deferred.as_ref() {
        render_job_outcome(renderer, full_id, outcome, explain);
        return Ok(());
    }
    if unchanged {
        render_status_noop(renderer, full_id, &old_status, named.as_ref(), explain);
        return Ok(());
    }
    // `@me` as it was resolved for the write.
    if let Some(named) = named.as_mut() {
        named.new.clone_from(&receipt.dto.assignee);
    }

    renderer.log_info("status: updated successfully");

    let now_assigned = receipt.dto.assignee.clone().filter(|now| named.is_none() && task.assignee.as_ref() != Some(now));
    render_status_success(renderer, full_id, (&old_status, &new_status), named.as_ref(), now_assigned.as_deref(), receipt, explain);
    Ok(())
}

/// What `--explain` says about the change, whether it is written, already in
/// place or only previewed.
fn explain_status(
    candidate: &str,
    assignee: Option<&str>,
    old_status: &TaskStatus,
    new_status: &TaskStatus,
    named: Option<&NamedAssignee>,
    ctx: &TaskCommandContext,
) -> String {
    let mut text = format!("Explanation: '{}' read as {}, a valid status for this project", candidate.trim(), new_status);
    let mut add = |part: &str| {
        text.push_str("; ");
        text.push_str(part);
    };
    if let Some(named) = named {
        match &named.new {
            Some(new) => add(&explain_assignee(assignee.unwrap_or(new), new, ctx)),
            None => add("an empty assignee clears it"),
        }
        add(NAMED_ASSIGNEE_EXPLANATION);
    } else if !enum_token_eq(old_status.as_str(), new_status.as_str()) {
        add(AUTO_ASSIGN_EXPLANATION);
    }
    text
}

fn render_current_status(renderer: &OutputRenderer, task_id: &str, status: &TaskStatus) {
    let message = format!("Task {} status: {}", task_id, status);
    let payload = PropertyCurrent::new(task_id, "status_value", Some(status.to_string()), message.clone());
    render_property_current(renderer, payload);
}

fn render_status_noop(renderer: &OutputRenderer, task_id: &str, status: &TaskStatus, named: Option<&NamedAssignee>, explain: Option<PropertyExplain>) {
    let fields = if named.is_some() { "status and assignee" } else { "status" };
    let message = format!("Task {} {} unchanged", task_id, fields);
    let mut text_message = format!("Task {} already has status '{}'", task_id, status);
    if let Some(named) = named {
        text_message = format!("{text_message}; {}", named.describe(false));
    }
    let mut payload = PropertyNoop::new(task_id, "status", Some(status.to_string()), message.clone(), text_message).with_notice(message).with_explain(explain);
    if let Some(named) = named {
        payload = payload.with_extra_json("assignee", named.old.clone().into());
    }
    render_property_noop(renderer, payload);
}

fn render_status_preview(
    renderer: &OutputRenderer,
    task_id: &str,
    old_status: &TaskStatus,
    new_status: &TaskStatus,
    assignee: Option<&str>,
    named: Option<&NamedAssignee>,
    explain: Option<PropertyExplain>,
) {
    let mut text_message = if old_status == new_status {
        format!("DRY RUN: {} already has status '{}'", task_id, old_status)
    } else {
        format!("DRY RUN: Would change {} status from {} to {}", task_id, old_status, new_status)
    };
    if let Some(candidate) = assignee {
        text_message.push_str("; would set assignee = ");
        text_message.push_str(candidate);
    }
    if let Some(named) = named {
        text_message = format!("{text_message}; {}", named.describe(true));
    }
    let mut payload = PropertyPreview::new(
        task_id,
        "status_change",
        "old_status",
        "new_status",
        Some(old_status.to_string()),
        Some(new_status.to_string()),
        text_message.clone(),
    )
    .with_json_message(text_message)
    .with_explain(explain);

    if let Some(candidate) = assignee {
        payload = payload.with_extra_json("would_set_assignee", Value::String(candidate.to_string()));
    }
    for (key, value) in named.map(NamedAssignee::json).into_iter().flatten() {
        payload = payload.with_extra_json(key, value);
    }

    render_property_preview(renderer, payload);
}

fn render_status_success(
    renderer: &OutputRenderer,
    task_id: &str,
    (old_status, new_status): (&TaskStatus, &TaskStatus),
    named: Option<&NamedAssignee>,
    now_assigned: Option<&str>,
    receipt: TaskUpdateReceipt,
    explain: Option<PropertyExplain>,
) {
    let mut message = if old_status == new_status {
        format!("Task {} already has status '{}'", task_id, old_status)
    } else {
        format!("Task {} status changed from {} to {}", task_id, old_status, new_status)
    };
    if let Some(named) = named {
        message = format!("{message}; {}", named.describe(false));
    }
    if let Some(assignee) = now_assigned {
        message = format!("{message}; assignee is now {assignee}");
    }
    let mut payload =
        PropertySuccess::new(task_id, "old_status", "new_status", Some(old_status.to_string()), Some(new_status.to_string()), message.clone(), message)
            .with_dropped_job(receipt.dropped_job)
            .with_explain(explain);

    if let Some(value) = receipt.dto.assignee {
        payload = payload.with_extra_json("assignee", Value::String(value));
    }
    for (key, value) in named.map(NamedAssignee::json).into_iter().flatten() {
        payload = payload.with_extra_json(key, value);
    }

    render_property_success(renderer, payload);
}

fn should_auto_assign(config: &ResolvedConfig, old_status: &TaskStatus, new_status: &TaskStatus, was_unassigned: bool) -> bool {
    if !config.auto_assign_on_status || !was_unassigned {
        return false;
    }
    if old_status == new_status {
        return false;
    }
    config.effective_default_status().is_some_and(|default| enum_token_eq(default.as_str(), old_status.as_str()))
}

/// The first `CODEOWNERS` default owner that `lotar assignee` would accept,
/// else the current user.
fn resolve_auto_assign_candidate(task: &crate::storage::task::Task, ctx: &TaskCommandContext) -> Option<String> {
    if ctx.config.auto_codeowners_assign
        && let Some(repo_root) = crate::utils::codeowners::repo_root_from_tasks_root(&ctx.tasks_dir.path)
        && let Some(codeowners) = crate::utils::codeowners::CodeOwners::load_from_repo(&repo_root)
        && let Some(owner) = codeowners.default_owner(|owner| validate_new_assignee(owner, task, ctx).is_ok())
    {
        return Some(owner);
    }

    crate::utils::identity::resolve_current_user_for_project(Some(ctx.tasks_dir.path.as_path()), ctx.resolved_project_name())
}
