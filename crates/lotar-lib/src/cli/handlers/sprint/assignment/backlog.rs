use crate::errors::LoTaRResult;
use std::path::Path;

use serde::Serialize;

use crate::cli::args::sprint::SprintBacklogArgs;
use crate::cli::handlers::selection::emit_hints;
use crate::cli::handlers::sprint::shared::{SprintAssignmentIntegrityPayload, build_assignment_integrity, truncate};
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::sprint_assignment::{self, SprintBacklogEntry};
use crate::workspace::{TasksDirectoryResolver, TasksDirectorySource};

use super::context::AssignmentContext;

pub(crate) fn handle_backlog(backlog_args: &SprintBacklogArgs, tasks_root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    if backlog_args.limit == 0 {
        return Err("--limit must be greater than zero".into());
    }

    let project = backlog_args.project.as_deref().map(|project| crate::utils::project::existing_project(project, tasks_root)).transpose()?;

    let mut context = match AssignmentContext::try_open(tasks_root)? {
        Some(context) => context,
        None => {
            match renderer.format {
                OutputFormat::Json => {
                    let payload =
                        SprintBacklogResponse { status: "ok", count: 0, truncated: false, tasks: Vec::new(), missing_sprints: Vec::new(), integrity: None };
                    renderer.emit_json(&payload);
                }
                _ => renderer.emit_success("No backlog tasks found."),
            }
            return Ok(());
        }
    };

    let cleanup_summary = context.reconcile_missing(backlog_args.cleanup_missing, renderer, "loading the sprint backlog")?;

    // The shared task query (DEV-236): the flags plus the search syntax.
    let mut input = crate::services::task_list::TaskQueryInput {
        project,
        status: backlog_args.status.clone(),
        tags: backlog_args.tag.clone(),
        assignee: backlog_args.assignee.clone(),
        ..Default::default()
    };
    let text = [backlog_args.query.join(" "), backlog_args.query_terms.join(" ")].join(" ");
    input.add_search(&crate::utils::search_syntax::parse(&text)).map_err(|e| e.cli_message())?;
    input.require_project(tasks_root)?;
    let manual_order = input.sort_by.is_none();
    let base = crate::config::resolution::load_and_merge_configs(Some(tasks_root)).map_err(|e| format!("Failed to load config: {e}"))?;
    let options = sprint_assignment::SprintBacklogOptions {
        query: input.resolve(&base, tasks_root).map_err(|e| e.cli_message())?,
        manual_order,
        limit: backlog_args.limit,
    };

    let resolver = TasksDirectoryResolver { path: tasks_root.to_path_buf(), source: TasksDirectorySource::CommandLineFlag };
    let result = sprint_assignment::fetch_backlog(&context.storage, &options)?;
    let entries = result.entries;
    let truncated = result.truncated;

    if entries.is_empty() {
        match renderer.format {
            OutputFormat::Json => {
                let payload = SprintBacklogResponse {
                    status: "ok",
                    count: 0,
                    truncated: false,
                    tasks: Vec::new(),
                    missing_sprints: context.integrity().missing_sprints.clone(),
                    integrity: build_assignment_integrity(context.baseline_integrity(), context.integrity(), cleanup_summary.as_ref()),
                };
                renderer.emit_json(&payload);
            }
            _ => renderer.emit_success("No backlog tasks matched the provided filters."),
        }
        emit_hints(&text, true, &options.query, &resolver, renderer);
        return Ok(());
    }

    match renderer.format {
        OutputFormat::Json => {
            let payload = SprintBacklogResponse {
                status: "ok",
                count: entries.len(),
                truncated,
                tasks: entries.clone(),
                missing_sprints: context.integrity().missing_sprints.clone(),
                integrity: build_assignment_integrity(context.baseline_integrity(), context.integrity(), cleanup_summary.as_ref()),
            };
            renderer.emit_json(&payload);
        }
        _ => {
            renderer.emit_raw_stdout("ID          Title                          Status      Assignee        Priority    Due");
            renderer.emit_raw_stdout("--------------------------------------------------------------------------------");
            for entry in &entries {
                let title = truncate(&entry.title, 30);
                let status = truncate(&entry.status, 12);
                let assignee = truncate(entry.assignee.as_deref().unwrap_or("-"), 14);
                let priority = truncate(&entry.priority, 10);
                let due = truncate(entry.due_date.as_deref().unwrap_or("-"), 16);
                renderer.emit_raw_stdout(format_args!(
                    "{:<10} {:<30} {:<12} {:<14} {:<10} {}",
                    truncate(&entry.id, 10),
                    title,
                    status,
                    assignee,
                    priority,
                    due
                ));
            }
            if truncated {
                renderer.emit_info("Results truncated; raise --limit to see more backlog tasks.");
            }
            emit_hints(&text, false, &options.query, &resolver, renderer);
        }
    }

    Ok(())
}

#[derive(Debug, Serialize)]
struct SprintBacklogResponse {
    status: &'static str,
    count: usize,
    truncated: bool,
    tasks: Vec<SprintBacklogEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    missing_sprints: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    integrity: Option<SprintAssignmentIntegrityPayload>,
}
