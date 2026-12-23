use crate::errors::LoTaRResult;
use jiff::Timestamp;
use std::path::Path;

use serde::Serialize;

use crate::api_types::{SprintAssignmentRequest, SprintSelector};
use crate::cli::args::sprint::{SprintAddArgs, SprintMoveArgs, SprintRemoveArgs, TaskSelectionArgs};
use crate::cli::handlers::sprint::shared::{
    SprintAssignmentIntegrityPayload, build_assignment_integrity, emit_cleanup_summary, emit_missing_report, reports_from_diagnostics,
};
use crate::cli::project::ProjectResolver;
use crate::config::manager::ConfigManager;
use crate::config::types::ResolvedConfig;
use crate::errors::LoTaRError;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::sprint_assignment;
use crate::services::sprint_service::SprintRecord;
use crate::services::task_list::TaskQueryInput;
use crate::storage::manager::Storage;
use crate::utils::resolve_project_input;
use crate::workspace::{TasksDirectoryResolver, TasksDirectorySource};

use super::context::AssignmentContext;

pub(crate) fn handle_add(add_args: &SprintAddArgs, project: Option<&str>, tasks_root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let change = Change {
        project,
        sprint: &add_args.sprint,
        items: &add_args.items,
        select: &add_args.select,
        cleanup_missing: add_args.cleanup_missing,
        allow_closed: add_args.allow_closed,
        force_single: add_args.force,
        remove: false,
        context_label: "assigning sprint memberships",
    };
    let outcome = change.apply(tasks_root, renderer)?;
    let reassignment_messages = outcome.messages.clone();

    match renderer.format {
        OutputFormat::Json => {
            let payload = SprintAssignmentResponse {
                status: "ok",
                action: outcome.action,
                sprint_id: outcome.sprint_id,
                sprint_label: outcome.sprint_label,
                modified: outcome.modified,
                unchanged: outcome.unchanged,
                replaced: outcome.replaced,
                messages: reassignment_messages,
                integrity: outcome.integrity,
            };
            renderer.emit_json(&payload);
        }
        _ => {
            renderer.emit_success(format_args!(
                "Attached sprint #{} ({}) to {} task(s).",
                outcome.sprint_id,
                outcome.sprint_display_name,
                outcome.modified.len()
            ));
            if !outcome.unchanged.is_empty() {
                renderer.emit_info(format_args!("Already assigned (skipped): {}", outcome.unchanged.join(", ")));
            }
            if outcome.modified.is_empty() {
                renderer.emit_warning("No tasks gained the sprint membership; all provided tasks were already assigned.");
            }
            if add_args.force {
                for message in &reassignment_messages {
                    renderer.emit_info(message);
                }
            }
        }
    }

    Ok(())
}

pub(crate) fn handle_move(move_args: &SprintMoveArgs, project: Option<&str>, tasks_root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let change = Change {
        project,
        sprint: &move_args.sprint,
        items: &move_args.items,
        select: &move_args.select,
        cleanup_missing: move_args.cleanup_missing,
        allow_closed: move_args.allow_closed,
        force_single: true,
        remove: false,
        context_label: "moving sprint memberships",
    };
    let outcome = change.apply(tasks_root, renderer)?;
    let reassignment_messages = outcome.messages.clone();

    match renderer.format {
        OutputFormat::Json => {
            let payload = SprintAssignmentResponse {
                status: "ok",
                action: outcome.action,
                sprint_id: outcome.sprint_id,
                sprint_label: outcome.sprint_label,
                modified: outcome.modified,
                unchanged: outcome.unchanged,
                replaced: outcome.replaced,
                messages: reassignment_messages,
                integrity: outcome.integrity,
            };
            renderer.emit_json(&payload);
        }
        _ => {
            renderer.emit_success(format_args!("Moved {} task(s) to sprint #{} ({}).", outcome.modified.len(), outcome.sprint_id, outcome.sprint_display_name));
            if !outcome.replaced.is_empty() {
                for message in &reassignment_messages {
                    renderer.emit_info(message);
                }
            }
            if !outcome.unchanged.is_empty() {
                renderer.emit_info(format_args!("Already assigned to target sprint (skipped): {}", outcome.unchanged.join(", ")));
            }
            if outcome.modified.is_empty() {
                renderer.emit_warning("No tasks changed sprint membership; all provided tasks already belonged to the target sprint.");
            }
        }
    }

    Ok(())
}

pub(crate) fn handle_remove(remove_args: &SprintRemoveArgs, project: Option<&str>, tasks_root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let change = Change {
        project,
        sprint: &remove_args.sprint,
        items: &remove_args.items,
        select: &remove_args.select,
        cleanup_missing: remove_args.cleanup_missing,
        allow_closed: false,
        force_single: false,
        remove: true,
        context_label: "removing sprint memberships",
    };
    let outcome = change.apply(tasks_root, renderer)?;

    match renderer.format {
        OutputFormat::Json => {
            let payload = SprintAssignmentResponse {
                status: "ok",
                action: outcome.action,
                sprint_id: outcome.sprint_id,
                sprint_label: outcome.sprint_label,
                modified: outcome.modified,
                unchanged: outcome.unchanged,
                replaced: Vec::new(),
                messages: Vec::new(),
                integrity: outcome.integrity,
            };
            renderer.emit_json(&payload);
        }
        _ => {
            renderer.emit_success(format_args!(
                "Removed sprint #{} ({}) from {} task(s).",
                outcome.sprint_id,
                outcome.sprint_display_name,
                outcome.modified.len()
            ));
            if !outcome.unchanged.is_empty() {
                renderer.emit_info(format_args!("Tasks without that sprint membership: {}", outcome.unchanged.join(", ")));
            }
            if outcome.modified.is_empty() {
                renderer.emit_warning("No sprint memberships were removed because none of the provided tasks were linked to the sprint.");
            }
        }
    }

    Ok(())
}

/// A sprint membership change, as `sprint add`, `move` and `remove` ask for it.
struct Change<'a> {
    /// `--project`: whose tickets bare numbers name.
    project: Option<&'a str>,
    sprint: &'a Option<String>,
    items: &'a [String],
    select: &'a TaskSelectionArgs,
    cleanup_missing: bool,
    allow_closed: bool,
    force_single: bool,
    remove: bool,
    context_label: &'a str,
}

/// What a membership change did, from the service here or the instance.
struct Changed {
    action: String,
    sprint_id: u32,
    sprint_label: Option<String>,
    sprint_display_name: String,
    modified: Vec<String>,
    unchanged: Vec<String>,
    replaced: Vec<SprintReassignment>,
    messages: Vec<String>,
    integrity: Option<SprintAssignmentIntegrityPayload>,
}

impl Change<'_> {
    /// Apply the change through the running instance when one serves the
    /// folder, else to the files here (DEV-1171). The tasks are chosen here
    /// either way; the instance cleans up missing sprint references itself.
    fn apply(&self, tasks_root: &Path, renderer: &OutputRenderer) -> LoTaRResult<Changed> {
        let resolver = local_resolver(tasks_root);
        let resolved_config = load_resolved_config(&resolver)?;
        let mut context = AssignmentContext::for_mutation(tasks_root)?;

        let (explicit, mut tasks) = split_assignment_inputs(&context.records, self.sprint, self.items)?;
        ProjectResolver::new(&resolver)?.resolve_numbers(&mut tasks, self.project)?;
        tasks.extend(select_task_ids(self.select, &context.storage, &resolver, &resolved_config)?);
        tasks.sort();
        tasks.dedup();
        if tasks.is_empty() {
            return Err("Provide at least one task identifier via arguments or --select filters.".into());
        }

        let request = SprintAssignmentRequest {
            sprint: explicit.clone().map(SprintSelector::Keyword),
            tasks: tasks.clone(),
            allow_closed: self.allow_closed,
            cleanup_missing: self.cleanup_missing,
            force_single: self.force_single,
            query: None,
        };
        let path = if self.remove { "/api/sprints/remove" } else { "/api/sprints/add" };
        let body = serde_json::to_value(&request).map_err(|err| err.to_string())?;
        if let Some(answer) = crate::services::instance_writes::send(tasks_root, None, &|note| renderer.log_info(note), path, &body) {
            let response: crate::api_types::SprintAssignmentResponse = answer.and_then(crate::services::instance_writes::data).map_err(|err| match err {
                // The service names an assignment problem in plain words.
                LoTaRError::ValidationError(message) => message,
                err => err.to_string(),
            })?;
            let (report, cleanup) = reports_from_diagnostics(response.integrity.as_ref());
            match cleanup.as_ref() {
                Some(outcome) => emit_cleanup_summary(renderer, outcome, self.context_label),
                None => emit_missing_report(renderer, &report, self.context_label),
            }
            return Ok(Changed {
                action: response.action,
                sprint_id: response.sprint_id,
                sprint_display_name: response.sprint_label.clone().unwrap_or_else(|| format!("Sprint {}", response.sprint_id)),
                sprint_label: response.sprint_label,
                modified: response.modified,
                unchanged: response.unchanged,
                replaced: response.replaced.into_iter().map(|info| SprintReassignment { task_id: info.task_id, previous: info.previous }).collect(),
                messages: response.messages,
                integrity: build_assignment_integrity(&report, &report, cleanup.as_ref()),
            });
        }

        if self.cleanup_missing && !self.remove {
            sprint_assignment::ensure_assignable(&context.storage, &tasks)?;
        }
        let cleanup_summary = context.reconcile_missing(self.cleanup_missing, renderer, self.context_label)?;
        let outcome = if self.remove {
            sprint_assignment::remove_tasks(&mut context.storage, &mut context.records, &tasks, explicit.as_deref())?
        } else {
            sprint_assignment::assign_tasks(&mut context.storage, &mut context.records, &tasks, explicit.as_deref(), self.allow_closed, self.force_single)?
        };
        Ok(Changed {
            action: outcome.action.as_str().to_string(),
            sprint_id: outcome.sprint_id,
            sprint_label: outcome.sprint_label,
            sprint_display_name: outcome.sprint_display_name,
            modified: outcome.modified,
            unchanged: outcome.unchanged,
            replaced: outcome.replaced.iter().map(|info| SprintReassignment { task_id: info.task_id.clone(), previous: info.previous.clone() }).collect(),
            messages: outcome.replaced.iter().filter_map(|info| info.describe()).collect(),
            integrity: build_assignment_integrity(context.baseline_integrity(), context.integrity(), cleanup_summary.as_ref()),
        })
    }
}

fn split_assignment_inputs(records: &[SprintRecord], explicit: &Option<String>, items: &[String]) -> LoTaRResult<(Option<String>, Vec<String>)> {
    if items.is_empty() {
        return Ok((explicit.clone(), Vec::new()));
    }

    if let Some(sprint_ref) = explicit.as_ref() {
        return Ok((Some(sprint_ref.clone()), items.to_vec()));
    }

    if items.len() == 1 {
        return Ok((None, items.to_vec()));
    }

    let first = items[0].trim();
    if sprint_assignment::likely_sprint_reference(records, first) {
        let remaining = items[1..].to_vec();
        if remaining.is_empty() {
            Err("Provide at least one task identifier after the sprint reference.".into())
        } else {
            Ok((Some(items[0].clone()), remaining))
        }
    } else {
        Ok((None, items.to_vec()))
    }
}

fn local_resolver(tasks_root: &Path) -> TasksDirectoryResolver {
    TasksDirectoryResolver { path: tasks_root.to_path_buf(), source: TasksDirectorySource::CommandLineFlag }
}

fn load_resolved_config(resolver: &TasksDirectoryResolver) -> LoTaRResult<ResolvedConfig> {
    let manager = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path).map_err(|e| format!("Failed to load config: {}", e))?;
    Ok(manager.get_resolved_config().clone())
}

/// Task IDs chosen by the `--select*` flags: the value flags plus a
/// `--select` query in the web search syntax, run as the shared task query
/// (DEV-231). Empty when no selection flag is given.
pub(crate) fn select_task_ids(
    args: &TaskSelectionArgs,
    storage: &Storage,
    resolver: &TasksDirectoryResolver,
    config: &ResolvedConfig,
) -> LoTaRResult<Vec<String>> {
    if !args.is_active() {
        return Ok(Vec::new());
    }
    let mut input = TaskQueryInput {
        project: args.project.as_deref().map(|project| resolve_project_input(project, resolver.path.as_path())),
        status: args.status.clone(),
        priority: args.priority.clone(),
        task_type: args.task_type.clone(),
        tags: args.tag.clone(),
        ..TaskQueryInput::default()
    };
    input.add_search(&crate::utils::search_syntax::parse(&args.select.join(" "))).map_err(|e| e.cli_message())?;
    let query = input.resolve(config, resolver.path.as_path()).map_err(|e| e.cli_message())?;
    Ok(crate::services::task_list::run(storage, &query, Timestamp::now()).into_iter().map(|(id, _)| id).collect())
}

#[derive(Debug, Serialize)]
struct SprintAssignmentResponse {
    status: &'static str,
    action: String,
    sprint_id: u32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    sprint_label: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    modified: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    unchanged: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    replaced: Vec<SprintReassignment>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    messages: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    integrity: Option<SprintAssignmentIntegrityPayload>,
}

#[derive(Debug, Serialize)]
struct SprintReassignment {
    task_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    previous: Vec<u32>,
}
