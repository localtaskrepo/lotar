use crate::api_types::TaskUpdate;
use crate::cli::handlers::CommandHandler;
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::mutation::{LoadedTask, load_task};
use crate::cli::handlers::task::render::{
    ExplainPlacement, PropertyCurrent, PropertyExplain, PropertyNoop, PropertyPreview, PropertySuccess, render_property_current, render_property_noop,
    render_property_preview, render_property_success,
};
use crate::cli::validation::CliValidator;
use crate::errors::LoTaRResult;
use crate::output::OutputRenderer;
use crate::workspace::TasksDirectoryResolver;
use serde_json::Value;

/// Handler for due date get/set
pub struct DueDateHandler;

pub struct DueDateArgs {
    pub task_id: String,
    pub new_due_date: Option<String>, // None = get current
    pub explicit_project: Option<String>,
    pub dry_run: bool,
    pub explain: bool,
}

impl DueDateArgs {
    pub fn new(task_id: String, new_due_date: Option<String>, explicit_project: Option<String>, dry_run: bool, explain: bool) -> Self {
        Self { task_id, new_due_date, explicit_project, dry_run, explain }
    }
}

impl CommandHandler for DueDateHandler {
    type Args = DueDateArgs;
    type Result = LoTaRResult<()>;

    fn execute(args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        let DueDateArgs { task_id, new_due_date, explicit_project, dry_run, explain } = args;

        let project_hint = explicit_project.as_deref().or(project);
        renderer.log_info(format_args!("duedate: begin task_id={} explicit_project={:?}", task_id, project_hint));

        let mut ctx = if new_due_date.is_some() {
            TaskCommandContext::new(resolver, project_hint, Some(task_id.as_str()))?
        } else {
            TaskCommandContext::new_read_only(resolver, project_hint, Some(task_id.as_str()))?
        };

        let LoadedTask { full_id, task, .. } = load_task(&mut ctx, &task_id, project_hint)?;

        match new_due_date {
            None => {
                render_current_due_date(renderer, &full_id, task.due_date.as_deref(), explain);
                Ok(())
            }
            Some(candidate) => handle_set_due_date(&candidate, dry_run, explain, &full_id, task, &mut ctx, renderer),
        }
    }
}

fn handle_set_due_date(
    candidate: &str,
    dry_run: bool,
    explain: bool,
    full_id: &str,
    mut task: crate::storage::task::Task,
    ctx: &mut TaskCommandContext,
    renderer: &OutputRenderer,
) -> LoTaRResult<()> {
    let validator = CliValidator::new(&ctx.config);
    renderer.log_debug(format_args!("duedate: validating new_due_date='{}'", candidate));

    let normalized = validator.parse_due_date(candidate).map_err(|e| format!("Due date validation failed: {}", e))?;
    let explain = explain.then(|| PropertyExplain::info(format!("'{}' read as {}", candidate.trim(), normalized), ExplainPlacement::After));

    let previous = task.due_date.clone();

    if previous.as_deref() == Some(normalized.as_str()) {
        render_due_date_noop(renderer, full_id, previous.as_deref(), explain);
        return Ok(());
    }

    if dry_run {
        render_due_date_dry_run(renderer, full_id, previous.as_deref(), Some(normalized.as_str()), explain);
        return Ok(());
    }

    task.due_date = Some(normalized.clone());

    let patch = TaskUpdate {
        title: None,
        status: None,
        priority: None,
        task_type: None,
        reporter: None,
        assignee: None,
        due_date: Some(normalized),
        effort: None,
        description: None,
        tags: None,
        acceptance_criteria: None,
        relationships: None,
        custom_fields: None,
        sprints: None,
        releases: None,
    };
    let updated = crate::services::instance_writes::update(&mut ctx.storage, full_id, patch, &|note| renderer.log_info(note))?.dto;

    render_due_date_success(renderer, full_id, previous.as_deref(), updated.due_date.as_deref(), explain);
    Ok(())
}

fn render_current_due_date(renderer: &OutputRenderer, task_id: &str, due_date: Option<&str>, explain: bool) {
    let display = due_date.unwrap_or("-");
    let mut current = PropertyCurrent::new(task_id, "due_date", due_date.map(|value| value.to_string()), format!("Task {} due date: {}", task_id, display));
    if explain {
        current =
            current.with_explain(Some(PropertyExplain::info("Use --dry-run to preview parsing results before persisting a change.", ExplainPlacement::After)));
    }
    render_property_current(renderer, current);
}

fn render_due_date_noop(renderer: &OutputRenderer, task_id: &str, due_date: Option<&str>, explain: Option<PropertyExplain>) {
    let display = due_date.unwrap_or("-");
    let noop = PropertyNoop::new(
        task_id,
        "due_date",
        due_date.map(|value| value.to_string()),
        format!("Task {} due date unchanged", task_id),
        format!("Task {} due date is already {}", task_id, display),
    )
    .with_explain(explain);
    let new_value = match due_date {
        Some(value) => Value::String(value.to_string()),
        None => Value::Null,
    };
    render_property_noop(renderer, noop.with_extra_json("new_due_date", new_value));
}

fn render_due_date_dry_run(renderer: &OutputRenderer, task_id: &str, old_due_date: Option<&str>, new_due_date: Option<&str>, explain: Option<PropertyExplain>) {
    let old_display = old_due_date.unwrap_or("-");
    let new_display = new_due_date.unwrap_or("-");
    let preview = PropertyPreview::new(
        task_id,
        "due_date_change",
        "old_due_date",
        "new_due_date",
        old_due_date.map(|value| value.to_string()),
        new_due_date.map(|value| value.to_string()),
        format!("DRY RUN: Would change {} due date from {} to {}", task_id, old_display, new_display),
    )
    .with_explain(explain);
    render_property_preview(renderer, preview);
}

fn render_due_date_success(renderer: &OutputRenderer, task_id: &str, old_due_date: Option<&str>, new_due_date: Option<&str>, explain: Option<PropertyExplain>) {
    let old_display = old_due_date.unwrap_or("-");
    let new_display = new_due_date.unwrap_or("-");
    let success = PropertySuccess::new(
        task_id,
        "old_due_date",
        "new_due_date",
        old_due_date.map(|value| value.to_string()),
        new_due_date.map(|value| value.to_string()),
        format!("Task {} due date changed from {} to {}", task_id, old_display, new_display),
        format!("Task {} due date changed: {} -> {}", task_id, old_display, new_display),
    )
    .with_explain(explain);
    render_property_success(renderer, success);
}
