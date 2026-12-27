use crate::api_types::TaskUpdate;
use crate::cli::handlers::CommandHandler;
use crate::cli::handlers::clear_field::{ClearableField, clear_task_field};
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::mutation::{LoadedTask, load_task};
use crate::cli::handlers::task::render::{
    ExplainPlacement, PropertyCurrent, PropertyExplain, PropertyNoop, PropertyPreview, PropertySuccess, render_property_current, render_property_noop,
    render_property_preview, render_property_success,
};
use crate::cli::validation::CliValidator;
use crate::errors::LoTaRResult;
use crate::output::OutputRenderer;
use crate::services::running_jobs::running_job_for_ticket;
use crate::workspace::TasksDirectoryResolver;

/// Handler for assignee get/set
pub struct AssigneeHandler;

pub struct AssigneeArgs {
    pub task_id: String,
    pub new_assignee: Option<String>, // None = get current
    pub explicit_project: Option<String>,
    pub dry_run: bool,
    pub explain: bool,
}

impl AssigneeArgs {
    pub fn new(task_id: String, new_assignee: Option<String>, explicit_project: Option<String>, dry_run: bool, explain: bool) -> Self {
        Self { task_id, new_assignee, explicit_project, dry_run, explain }
    }
}

impl CommandHandler for AssigneeHandler {
    type Args = AssigneeArgs;
    type Result = LoTaRResult<()>;

    fn execute(args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        let AssigneeArgs { task_id, new_assignee, explicit_project, dry_run, explain } = args;

        let project_hint = explicit_project.as_deref().or(project);
        renderer.log_info(format_args!("assignee: begin task_id={} explicit_project={:?}", task_id, project_hint));

        // An empty value clears, as `--clear` and `task edit -a ""` do (DEV-1544).
        if new_assignee.as_deref().is_some_and(|value| value.trim().is_empty()) {
            return clear_task_field(resolver, project_hint, &task_id, ClearableField::Assignee, dry_run, explain, renderer);
        }

        let mut ctx = if new_assignee.is_some() {
            TaskCommandContext::new(resolver, project_hint, Some(task_id.as_str()))?
        } else {
            TaskCommandContext::new_read_only(resolver, project_hint, Some(task_id.as_str()))?
        };

        let LoadedTask { full_id, task, .. } = load_task(&mut ctx, &task_id, project_hint)?;

        match new_assignee {
            None => {
                render_current_assignee(renderer, &full_id, task.assignee.as_deref(), explain);
                Ok(())
            }
            Some(candidate) => handle_set_assignee(&candidate, dry_run, explain, &full_id, task, &mut ctx, renderer),
        }
    }
}

/// The assignee `candidate` names for `task`, checked against the project's
/// members.
pub(super) fn validate_new_assignee(candidate: &str, task: &crate::storage::task::Task, ctx: &TaskCommandContext) -> LoTaRResult<String> {
    let trimmed = candidate.trim();
    // The ticket's own reporter is an identity LoTaR already stored, even
    // when it is not username-shaped (a git user.name such as "Sam Example"),
    // so handing a ticket back to its reporter always works.
    if task.reporter.as_deref().is_some_and(|reporter| reporter.trim() == trimmed) && !crate::utils::member::names_nobody(trimmed) {
        return Ok(trimmed.to_string());
    }
    let validator = CliValidator::new(&ctx.config).with_people(&ctx.tasks_dir.path, ctx.effective_project.as_deref(), Some(task));
    let validation = if ctx.config.auto_populate_members { validator.validate_assignee_allow_unknown(trimmed) } else { validator.validate_assignee(trimmed) };
    Ok(validation.map_err(|e| format!("Assignee validation failed: {}", e))?)
}

/// Whether the validated assignee `next` is the ticket's `current` one.
///
/// DEV-102: resolve only the `@me` directive (identity substitution), then
/// compare BOTH sides through the config-aware assignment comparison. That
/// keeps a registered agent directive (`@copilot`) distinct from a
/// same-named human (`copilot`) — a genuine transition — while legacy human
/// spellings (stored `@Alice` vs `alice`) and case variants still compare
/// equal. The resolution is used only for comparison; persistence still
/// receives the validated candidate and re-resolves it under the store
/// lock. [`validate_new_assignee`] has refused an unresolvable `@me` before.
pub(super) fn is_current_assignee(next: &str, current: Option<&str>, ctx: &TaskCommandContext) -> bool {
    let key = |value: &str| crate::utils::member::member_for_assignment_comparison(value, |name| ctx.config.is_agent(name));
    resolve_me(next, ctx).is_some_and(|next| current.is_some_and(|current| key(current) == key(&next)))
}

fn resolve_me(name: &str, ctx: &TaskCommandContext) -> Option<String> {
    crate::utils::identity::resolve_me_alias_for_project(name, Some(&ctx.storage.root_path), ctx.resolved_project_name())
}

/// What `--explain` says about a named assignee: the name it is saved as,
/// with `@me` resolved.
pub(super) fn explain_assignee(candidate: &str, validated: &str, ctx: &TaskCommandContext) -> String {
    let resolved = resolve_me(validated, ctx).unwrap_or_else(|| validated.to_string());
    let saved = crate::utils::member::normalize_member_value(&resolved, |name| ctx.config.is_agent(name));
    format!("'{}' read as {}, a valid assignee for this project", candidate.trim(), saved)
}

fn handle_set_assignee(
    candidate: &str,
    dry_run: bool,
    explain: bool,
    full_id: &str,
    mut task: crate::storage::task::Task,
    ctx: &mut TaskCommandContext,
    renderer: &OutputRenderer,
) -> LoTaRResult<()> {
    renderer.log_debug(format_args!("assignee: validating new_assignee='{}'", candidate));

    let validated = validate_new_assignee(candidate, &task, ctx)?;
    let previous = task.assignee.clone();
    let explain = explain.then(|| PropertyExplain::info(explain_assignee(candidate, &validated, ctx), ExplainPlacement::After));

    // A same-value assignment must report the property no-op here — BEFORE
    // the active-job refusal below blocks an effectively unchanged assignee.
    let unchanged = is_current_assignee(&validated, previous.as_deref(), ctx);
    // A job run by a lotar-agent-wrapper process can't record an outcome
    // (no job record); refuse as before. Other running jobs get the change
    // as their outcome (DEV-320), the current assignee set back included:
    // it drops a recorded one (DEV-340), also for a paused job's retry waiting
    // in a serving instance, which this process can't see (DEV-1296).
    let running_job = running_job_for_ticket(&ctx.tasks_dir.path, full_id);
    let to_job = !dry_run
        && (running_job.as_ref().is_some_and(|job| job.takes_ticket_changes(&ctx.tasks_dir.path, full_id))
            || crate::services::instance_writes::served(&ctx.tasks_dir.path));
    if unchanged && !to_job {
        render_assignee_noop(renderer, full_id, previous.as_deref(), explain);
        return Ok(());
    }
    if let Some(job) = running_job.as_ref()
        && !job.takes_ticket_changes(&ctx.tasks_dir.path, full_id)
    {
        return Err(format!("Ticket '{}' has an active agent job (pid {}). Cancel it before changing assignee.", full_id, job.pid).into());
    }

    if dry_run {
        render_assignee_dry_run(renderer, full_id, previous.as_deref(), Some(validated.as_str()), explain);
        return Ok(());
    }
    task.assignee = Some(validated.clone());

    let patch = TaskUpdate {
        title: None,
        status: None,
        priority: None,
        task_type: None,
        reporter: None,
        assignee: Some(validated),
        due_date: None,
        effort: None,
        description: None,
        tags: None,
        acceptance_criteria: None,
        relationships: None,
        custom_fields: None,
        sprints: None,
        releases: None,
    };
    let receipt = crate::services::instance_writes::update(&mut ctx.storage, full_id, patch, &|note| renderer.log_info(note))?;
    if let Some(outcome) = receipt.deferred.as_ref() {
        crate::cli::handlers::task::render::render_job_outcome(renderer, full_id, outcome, explain);
        return Ok(());
    }
    if unchanged {
        render_assignee_noop(renderer, full_id, previous.as_deref(), explain);
        return Ok(());
    }
    let updated = receipt.dto;

    render_assignee_success(renderer, full_id, previous.as_deref(), updated.assignee.as_deref(), receipt.dropped_job, explain);
    Ok(())
}

fn render_current_assignee(renderer: &OutputRenderer, task_id: &str, assignee: Option<&str>, explain: bool) {
    let display = assignee.unwrap_or("-");
    let mut current = PropertyCurrent::new(task_id, "assignee", assignee.map(|value| value.to_string()), format!("Task {} assignee: {}", task_id, display));
    if explain {
        current = current
            .with_explain(Some(PropertyExplain::info("When updating, @me resolves using git user.name/email or system username.", ExplainPlacement::After)));
    }
    render_property_current(renderer, current);
}

fn render_assignee_noop(renderer: &OutputRenderer, task_id: &str, assignee: Option<&str>, explain: Option<PropertyExplain>) {
    let display = assignee.unwrap_or("-");
    let noop = PropertyNoop::new(
        task_id,
        "assignee",
        assignee.map(|value| value.to_string()),
        format!("Task {} assignee unchanged", task_id),
        format!("Task {} assignee is already {}", task_id, display),
    )
    .with_explain(explain);
    render_property_noop(renderer, noop);
}

fn render_assignee_dry_run(renderer: &OutputRenderer, task_id: &str, old_assignee: Option<&str>, new_assignee: Option<&str>, explain: Option<PropertyExplain>) {
    let old_display = old_assignee.unwrap_or("-");
    let new_display = new_assignee.unwrap_or("-");
    let preview = PropertyPreview::new(
        task_id,
        "assignee_change",
        "old_assignee",
        "new_assignee",
        old_assignee.map(|value| value.to_string()),
        new_assignee.map(|value| value.to_string()),
        format!("DRY RUN: Would change {} assignee from {} to {}", task_id, old_display, new_display),
    )
    .with_explain(explain);
    render_property_preview(renderer, preview);
}

fn render_assignee_success(
    renderer: &OutputRenderer,
    task_id: &str,
    old_assignee: Option<&str>,
    new_assignee: Option<&str>,
    dropped_job: Option<crate::api_types::DroppedJob>,
    explain: Option<PropertyExplain>,
) {
    let old_display = old_assignee.unwrap_or("-");
    let new_display = new_assignee.unwrap_or("-");
    let success = PropertySuccess::new(
        task_id,
        "old_assignee",
        "new_assignee",
        old_assignee.map(|value| value.to_string()),
        new_assignee.map(|value| value.to_string()),
        format!("Task {} assignee changed from {} to {}", task_id, old_display, new_display),
        format!("Task {} assignee changed: {} -> {}", task_id, old_display, new_display),
    )
    .with_dropped_job(dropped_job)
    .with_explain(explain);
    render_property_success(renderer, success);
}
