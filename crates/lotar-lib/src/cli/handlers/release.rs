//! `lotar release` (DEV-393): release records and the tickets in them.

use std::io::{self, IsTerminal, Write};
use std::path::Path;

use crate::api_types::{
    ReleaseActionRequest, ReleaseAssignmentRequest, ReleaseAssignmentResponse, ReleaseCreateRequest, ReleaseDeleteResponse, ReleaseGetResponse,
    ReleaseListItem, ReleaseListResponse, ReleaseMutationResponse, ReleaseSelector, ReleaseUpdateRequest,
};
use crate::cli::args::release::{ReleaseAction, ReleaseArgs, ReleaseAssignArgs, ReleaseBacklogArgs, ReleaseCreateArgs, ReleaseUpdateArgs};
use crate::cli::handlers::selection::emit_hints;
use crate::cli::handlers::{CommandHandler, emit_subcommand_overview};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::release_service::{ReleaseAssignmentAction, ReleasePatch, ReleaseRecord, ReleaseService};
use crate::services::task_service::TaskService;
use crate::storage::manager::Storage;
use crate::storage::release::Release;
use crate::utils::project::existing_project;
use crate::utils::time;
use crate::workspace::{TasksDirectoryResolver, TasksDirectorySource};

pub struct ReleaseHandler;

impl CommandHandler for ReleaseHandler {
    type Args = ReleaseArgs;
    type Result = LoTaRResult<()>;

    fn execute(args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        let root = resolver.path.as_path();
        let Some(action) = args.action else {
            emit_subcommand_overview(renderer, &["release"]);
            return Ok(());
        };
        match action {
            ReleaseAction::Create(args) => create(&args, root, renderer),
            ReleaseAction::List => list(root, renderer),
            ReleaseAction::Show(args) => show(&args.release, root, renderer),
            ReleaseAction::Update(args) => update(&args, root, renderer),
            ReleaseAction::Delete(args) => delete(&args.release, args.force, root, renderer),
            ReleaseAction::Add(args) => assign(&args, project, ReleaseAssignmentAction::Add, root, renderer),
            ReleaseAction::Move(args) => assign(&args, project, ReleaseAssignmentAction::Move, root, renderer),
            ReleaseAction::Remove(args) => assign(&args, project, ReleaseAssignmentAction::Remove, root, renderer),
            ReleaseAction::Backlog(args) => backlog(&args, root, renderer),
            ReleaseAction::Release(args) => {
                let record = ReleaseService::resolve(root, &args.release)?;
                let body = ReleaseActionRequest { release: ReleaseSelector::Id(record.id), at: args.at.clone() };
                let response = write(root, renderer, "/api/releases/release", &body, || {
                    ReleaseService::mark_released(root, record.id, args.at).map(|(record, changed)| mutation(root, &record, changed))
                })?;
                emit_mutation(&response, "Released", renderer);
                Ok(())
            }
            ReleaseAction::Reopen(args) => {
                let record = ReleaseService::resolve(root, &args.release)?;
                let body = ReleaseActionRequest { release: ReleaseSelector::Id(record.id), at: None };
                let response = write(root, renderer, "/api/releases/reopen", &body, || {
                    ReleaseService::reopen(root, record.id).map(|(record, changed)| mutation(root, &record, changed))
                })?;
                emit_mutation(&response, "Reopened", renderer);
                Ok(())
            }
        }
    }
}

fn create(args: &ReleaseCreateArgs, root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let release = Release {
        version: args.version.clone(),
        label: args.label.clone(),
        notes: args.notes.clone(),
        planned_date: args.planned_date.clone(),
        released_at: args.released_at.clone(),
        ..Release::default()
    };
    let body = ReleaseCreateRequest {
        version: release.version.clone(),
        label: release.label.clone(),
        notes: release.notes.clone(),
        planned_date: release.planned_date.clone(),
        released_at: release.released_at.clone(),
    };
    let response = write(root, renderer, "/api/releases/create", &body, || ReleaseService::create(root, release).map(|record| mutation(root, &record, true)))?;
    emit_mutation(&response, "Created", renderer);
    Ok(())
}

fn update(args: &ReleaseUpdateArgs, root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let patch = ReleasePatch::from_text(args.version.clone(), args.label.clone(), args.notes.clone(), args.planned_date.clone(), args.released_at.clone());
    if patch.is_empty() {
        return Err("Nothing to update: give --version, --label, --notes, --planned or --released-at".into());
    }
    let record = ReleaseService::resolve(root, &args.release)?;
    let body = ReleaseUpdateRequest {
        release: ReleaseSelector::Id(record.id),
        version: args.version.clone(),
        label: args.label.clone(),
        notes: args.notes.clone(),
        planned_date: args.planned_date.clone(),
        released_at: args.released_at.clone(),
    };
    let response = write(root, renderer, "/api/releases/update", &body, || {
        ReleaseService::update(root, record.id, &patch).map(|(record, changed)| mutation(root, &record, changed))
    })?;
    emit_mutation(&response, "Updated", renderer);
    Ok(())
}

fn list(root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let storage = Storage { root_path: root.to_path_buf() };
    let releases = ReleaseService::list_items(&storage)?;
    if matches!(renderer.format, OutputFormat::Json) {
        renderer.emit_json(&ReleaseListResponse { status: "ok".to_string(), total: releases.len(), releases, folders: Vec::new() });
        return Ok(());
    }
    if releases.is_empty() {
        renderer.emit_success("No releases yet. Create one with `lotar release create <version>`.");
        return Ok(());
    }
    for item in &releases {
        renderer.emit_raw_stdout(summary_line(item));
    }
    Ok(())
}

fn show(reference: &str, root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let storage = Storage { root_path: root.to_path_buf() };
    let record = ReleaseService::resolve(root, reference)?;
    let (item, tasks) = ReleaseService::detail(&storage, &record);
    let tasks = TaskService::list_rows(tasks, false);
    if matches!(renderer.format, OutputFormat::Json) {
        renderer.emit_json(&ReleaseGetResponse { status: "ok".to_string(), release: item, total: tasks.len(), tasks, history: record.release.history });
        return Ok(());
    }
    renderer.emit_raw_stdout(summary_line(&item));
    if let Some(notes) = item.notes.as_deref() {
        renderer.emit_raw_stdout(format_args!("  Notes: {notes}"));
    }
    if tasks.is_empty() {
        renderer.emit_raw_stdout("  No tickets yet: `lotar release add <release> <task-id>`.");
    }
    for task in &tasks {
        let archived = if task.archived { " | archived" } else { "" };
        renderer.emit_raw_stdout(format_args!("  {:<10} {:<12} {}{archived}", task.id, task.status, task.title));
    }
    Ok(())
}

fn delete(reference: &str, force: bool, root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let mut storage = Storage::new(root);
    let record = ReleaseService::resolve(root, reference)?;
    if !force {
        if matches!(renderer.format, OutputFormat::Json) || !io::stdin().is_terminal() {
            return Err("Release deletion requires --force with JSON output or non-interactive input.".into());
        }
        print!("Delete release #{} ({}) and take it off its tickets? [y/N]: ", record.id, record.release.display_name());
        let _ = io::stdout().flush();
        let mut input = String::new();
        io::stdin().read_line(&mut input).map_err(|err| format!("Failed to read confirmation. Aborting: {err}"))?;
        if !matches!(input.trim().to_lowercase().as_str(), "y" | "yes") {
            renderer.emit_warning("Aborted: the release was not deleted.");
            return Ok(());
        }
    }
    let body = ReleaseActionRequest { release: ReleaseSelector::Id(record.id), at: None };
    let response: ReleaseDeleteResponse = write(root, renderer, "/api/releases/delete", &body, || {
        ReleaseService::delete(&mut storage, record.id).map(|removed_from| ReleaseDeleteResponse {
            status: "ok".to_string(),
            deleted: true,
            release_id: record.id,
            removed_from,
        })
    })?;
    if matches!(renderer.format, OutputFormat::Json) {
        renderer.emit_json(&response);
    } else {
        renderer.emit_success(format_args!("Deleted release #{} ({}).", record.id, record.release.display_name()));
        if !response.removed_from.is_empty() {
            renderer.emit_info(format_args!("Taken off: {}", response.removed_from.join(", ")));
        }
    }
    Ok(())
}

fn assign(args: &ReleaseAssignArgs, project: Option<&str>, action: ReleaseAssignmentAction, root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let Some((reference, ids)) = args.items.split_first() else {
        return Err("Name a release: its ID, version or label.".into());
    };
    let mut storage = Storage::new(root);
    let resolver = TasksDirectoryResolver { path: root.to_path_buf(), source: TasksDirectorySource::CommandLineFlag };
    let config = crate::config::resolution::load_and_merge_configs(Some(root)).map_err(|e| format!("Failed to load config: {e}"))?;
    let mut tasks = ids.to_vec();
    crate::cli::project::ProjectResolver::new(&resolver)?.resolve_numbers(&mut tasks, project)?;
    tasks.extend(crate::cli::handlers::sprint::select_task_ids(&args.select, &storage, &resolver, &config, renderer)?);
    tasks.sort();
    tasks.dedup();
    crate::services::sprint_assignment::ensure_tasks_chosen(&tasks, args.select.is_active())?;
    let body = ReleaseAssignmentRequest { release: ReleaseSelector::Reference(reference.clone()), from: None, tasks: tasks.clone(), query: None };
    let path = format!("/api/releases/{}", action.as_str());
    let outcome: ReleaseAssignmentResponse = write(root, renderer, &path, &body, || {
        ReleaseService::assign(&mut storage, reference, None, &tasks, action).map(|outcome| ReleaseAssignmentResponse {
            status: "ok".to_string(),
            action: action.as_str().to_string(),
            release_id: outcome.record.id,
            release_version: outcome.record.release.version.clone(),
            modified: outcome.modified,
            unchanged: outcome.unchanged,
        })
    })
    .map_err(|error| match error {
        // An assignment problem reads in plain words.
        LoTaRError::ValidationError(message) => message,
        error => error.to_string(),
    })?;
    if matches!(renderer.format, OutputFormat::Json) {
        renderer.emit_json(&outcome);
        return Ok(());
    }
    let record = ReleaseService::resolve(root, &outcome.release_id.to_string())?;
    let name = format!("#{} ({})", record.id, record.release.display_name());
    match action {
        ReleaseAssignmentAction::Add => renderer.emit_success(format_args!("Added {} task(s) to release {name}.", outcome.modified.len())),
        ReleaseAssignmentAction::Move => renderer.emit_success(format_args!("Moved {} task(s) to release {name}.", outcome.modified.len())),
        ReleaseAssignmentAction::Remove => renderer.emit_success(format_args!("Removed {} task(s) from release {name}.", outcome.modified.len())),
    }
    if !outcome.unchanged.is_empty() {
        renderer.emit_info(format_args!("Unchanged: {}", outcome.unchanged.join(", ")));
    }
    Ok(())
}

fn backlog(args: &ReleaseBacklogArgs, root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    if args.limit == 0 {
        return Err("--limit must be greater than zero".into());
    }
    let storage = Storage { root_path: root.to_path_buf() };
    let mut input = crate::services::task_list::TaskQueryInput {
        project: args.project.as_deref().map(|project| existing_project(project, root)).transpose()?,
        ..Default::default()
    };
    let query = [args.query.join(" "), args.query_terms.join(" ")].join(" ");
    input.add_search(&crate::utils::search_syntax::parse(&query)).map_err(|e| e.cli_message())?;
    input.require_project(root)?;
    let config = crate::config::resolution::load_and_merge_configs(Some(root)).map_err(|e| format!("Failed to load config: {e}"))?;
    let resolver = TasksDirectoryResolver { path: root.to_path_buf(), source: TasksDirectorySource::CommandLineFlag };
    let resolved = input.resolve(&config, root).map_err(|e| e.cli_message())?;
    let tasks = ReleaseService::run_backlog(&storage, &resolved);
    let total = tasks.len();
    let shown = TaskService::list_rows(tasks.into_iter().take(args.limit).collect(), false);
    if matches!(renderer.format, OutputFormat::Json) {
        renderer.emit_json(&crate::api_types::ReleaseBacklogResponse {
            status: "ok".to_string(),
            total,
            count: shown.len(),
            limit: args.limit,
            offset: 0,
            tasks: shown,
            named: Vec::new(),
            positions: Default::default(),
        });
        return Ok(());
    }
    if shown.is_empty() {
        renderer.emit_success(if query.trim().is_empty() {
            "Every open ticket is in a release."
        } else {
            "No open ticket without a release matched the query."
        });
        emit_hints(&query, true, &resolved, &resolver, renderer);
        return Ok(());
    }
    for task in &shown {
        renderer.emit_raw_stdout(format_args!("{:<10} {:<12} {}", task.id, task.status, task.title));
    }
    if total > shown.len() {
        renderer.emit_info(format_args!("Showing {} of {total}; raise --limit to see more.", shown.len()));
    }
    emit_hints(&query, false, &resolved, &resolver, renderer);
    Ok(())
}

/// Send a release write to the running instance when one serves the
/// folder, else run `local` (DEV-1171).
fn write<B: serde::Serialize, T: serde::de::DeserializeOwned>(
    root: &Path,
    renderer: &OutputRenderer,
    path: &str,
    body: &B,
    local: impl FnOnce() -> LoTaRResult<T>,
) -> LoTaRResult<T> {
    let body = serde_json::to_value(body).map_err(|err| LoTaRError::SerializationError(err.to_string()))?;
    crate::services::instance_writes::forward(root, None, &|note| renderer.log_info(note), path, &body, local)
}

/// What the REST route answers for a changed release.
fn mutation(root: &Path, record: &ReleaseRecord, changed: bool) -> ReleaseMutationResponse {
    let storage = Storage { root_path: root.to_path_buf() };
    let (release, _) = ReleaseService::detail(&storage, record);
    ReleaseMutationResponse { status: "ok".to_string(), release, changed }
}

fn emit_mutation(response: &ReleaseMutationResponse, verb: &str, renderer: &OutputRenderer) {
    let item = &response.release;
    if matches!(renderer.format, OutputFormat::Json) {
        renderer.emit_json(response);
    } else if response.changed {
        renderer.emit_success(format_args!("{verb} release #{} ({}).", item.id, item.display_name));
    } else {
        let released = item.released_at.as_deref().map(|at| format!(": released {at}")).unwrap_or_default();
        renderer.emit_info(format_args!("Release #{} ({}) is unchanged{released}.", item.id, item.display_name));
    }
}

fn summary_line(item: &ReleaseListItem) -> String {
    let when = match (item.released_at.as_deref(), item.planned_date.as_deref()) {
        (Some(at), _) => format!("released {}", time::parse_stored_due(at).map_or_else(|| at.to_string(), |day| day.local_date().to_string())),
        (None, Some(date)) if item.overdue => format!("planned {date}, overdue"),
        (None, Some(date)) => format!("planned {date}"),
        (None, None) => "planned".to_string(),
    };
    format!("#{:<3} {:<24} {:<26} {}/{} done", item.id, item.display_name, when, item.done_count, item.task_count)
}
