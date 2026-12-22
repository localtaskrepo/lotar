//! `/api/tasks/*` endpoints, registered per area.

use super::*;
use jiff::Timestamp;

mod attachments;
mod comments;
mod crud;
mod history;
mod references;

pub(super) fn register(api_server: &mut ApiServer) {
    crud::register(api_server);
    attachments::register(api_server);
    references::register(api_server);
    comments::register(api_server);
    history::register(api_server);
}

fn parse_string_field(body: &serde_json::Value, key: &str) -> Result<Option<String>, String> {
    match body.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("Invalid {} payload", key)),
    }
}

/// The creation body as MCP reads it too (DEV-1185); `project` falls back to
/// the `?project=` query.
fn parse_task_create_body(body: &serde_json::Value, req: &HttpRequest) -> Result<crate::api_types::TaskCreate, String> {
    let mut create = crate::api_types::TaskCreate::from_json(body, &["finding", "bundle"])?;
    if create.project.is_none() {
        create.project = req.query.get("project").cloned();
    }
    Ok(create)
}

/// Post-commit hooks for a reference change, then the task event when the
/// task actually changed. Call after any attachment store guard has dropped.
fn publish_reference_change(
    storage: &mut crate::storage::manager::Storage,
    tasks_root: &std::path::Path,
    outcome: &crate::services::reference_service::ReferenceMutationOutcome,
) {
    ReferenceService::dispatch_post_commit(storage, outcome);
    if outcome.changed {
        let actor = crate::utils::identity::resolve_current_user(Some(tasks_root));
        crate::api_events::emit_task_updated(&outcome.task, actor.as_deref());
    }
}

/// Resolve each workspace's filters before sorting and paginating the combined
/// result, keeping each cached task behind its shared [`std::sync::Arc`]
/// instead of deep-cloning it into a [`crate::api_types::TaskDTO`] (DEV-1391).
fn query_tasks_shared(
    params: &std::collections::HashMap<String, String>,
    resolver: &TasksDirectoryResolver,
) -> Result<Vec<(String, crate::services::task_service::ListedTask)>, HttpResponse> {
    query_tasks_with(params, resolver, crate::services::task_list::run_shared)
}

/// Like [`query_tasks_shared`], answering full [`crate::api_types::TaskDTO`]s
/// with their history, for Insights (DEV-1364).
pub(super) fn query_tasks(
    params: &std::collections::HashMap<String, String>,
    resolver: &TasksDirectoryResolver,
) -> Result<Vec<(String, crate::api_types::TaskDTO)>, HttpResponse> {
    query_tasks_with(params, resolver, crate::services::task_list::run)
}

fn query_tasks_with<T: crate::services::task_query::TaskQueryView>(
    params: &std::collections::HashMap<String, String>,
    resolver: &TasksDirectoryResolver,
    run: fn(&crate::storage::manager::Storage, &crate::services::task_list::TaskQuery, Timestamp) -> Vec<(String, T)>,
) -> Result<Vec<(String, T)>, HttpResponse> {
    let input = crate::services::task_list::TaskQueryInput::from_params(params).map_err(|err| bad_request(err.to_string()))?;
    let (mut tasks, order) = query_folders(&input, resolver, |storage, query, now| Ok(run(storage, query, now)))?;
    if let Some(order) = order {
        order.order_results(&mut tasks);
    }
    Ok(tasks)
}

/// Tasks of several folders, with the query to order them by when they still need ordering.
type FolderTasks<T> = (Vec<(String, T)>, Option<crate::services::task_list::TaskQuery>);

/// What `run` finds in each folder an unscoped hub request covers, one folder after the other, with the query to
/// order them all by; outside a hub or in one folder, what it finds there, in its order.
pub(super) fn query_folders<T>(
    input: &crate::services::task_list::TaskQueryInput,
    resolver: &TasksDirectoryResolver,
    run: impl Fn(&crate::storage::manager::Storage, &crate::services::task_list::TaskQuery, Timestamp) -> Result<Vec<(String, T)>, HttpResponse>,
) -> Result<FolderTasks<T>, HttpResponse> {
    use crate::services::task_list::TaskQueryInput;
    let now = Timestamp::now();
    let Some(hub) = hub::unscoped() else {
        let config = load_merged_config(resolver)?;
        let query = input.clone().resolve(&config, &resolver.path).map_err(|err| bad_request(err.to_string()))?;
        return Ok((run(&read_storage(resolver), &query, now)?, None));
    };
    let mut tasks = Vec::new();
    let mut order = None;
    let mut first_error = None;
    // An exclusion a folder doesn't know excludes nothing there (DEV-1448); one no folder knows is an error.
    let exclusions = input.exclude.len();
    let mut excluded_somewhere = vec![false; exclusions];
    let mut exclusion_errors: Vec<Option<crate::services::task_list::TaskQueryError>> = vec![None; exclusions];
    for root in hub.roots() {
        let resolver = hub::resolver(root.to_path_buf());
        let config = load_merged_config(&resolver)?;
        let mut refused = vec![None; exclusions];
        let resolved = input.clone().resolve_in_folder(&config, root, &mut refused);
        // A folder the positive filters skip still knows the exclusions it knows.
        let checked = resolved.is_ok() || {
            let alone = TaskQueryInput { project: input.project.clone(), exclude: input.exclude.clone(), ..TaskQueryInput::default() };
            refused = vec![None; exclusions];
            alone.resolve_in_folder(&config, root, &mut refused).is_ok()
        };
        for (index, refusal) in refused.into_iter().enumerate().filter(|_| checked) {
            match refusal {
                None => excluded_somewhere[index] = true,
                Some(err) => {
                    exclusion_errors[index].get_or_insert(err);
                }
            }
        }
        match resolved {
            Ok(query) => {
                tasks.extend(run(&read_storage(&resolver), &query, now)?.into_iter().filter(|(id, _)| hub.owns_task(root, id)));
                order.get_or_insert(query);
            }
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }
    let unknown = excluded_somewhere.into_iter().zip(exclusion_errors).find_map(|(known, err)| if known { None } else { err });
    if let Some(err) = unknown {
        return Err(bad_request(err.to_string()));
    }
    if order.is_some() { Ok((tasks, order)) } else { Err(bad_request(first_error.map_or_else(|| "No served folders".into(), |err| err.to_string()))) }
}

/// Repo-relative path of a task's current file, in whatever subfolder or
/// archive it sits (DEV-4); the top-level spelling when the file is gone,
/// so git history of a removed task still resolves.
fn task_file_rel(repo_root: &std::path::Path, tasks_rel: &std::path::Path, parsed: &crate::storage::TaskId) -> std::path::PathBuf {
    let tasks_abs = repo_root.join(tasks_rel);
    crate::storage::operations::StorageOperations::get_file_path_for_id(&tasks_abs.join(&parsed.project), &parsed.canonical())
        .and_then(|file| file.strip_prefix(&tasks_abs).ok().map(|rel| tasks_rel.join(rel)))
        .unwrap_or_else(|| tasks_rel.join(&parsed.project).join(format!("{}.yml", parsed.number)))
}

/// `{ data }`, plus `deferred` when a running agent job holds the status or
/// assignee change for its end (DEV-320).
fn task_change_response(receipt: crate::services::task_service::TaskUpdateReceipt) -> crate::api_server::HttpResponse {
    match receipt.deferred {
        Some(deferred) => ok_json(200, json!({"data": receipt.dto, "deferred": deferred})),
        None => ok_json(200, json!({"data": receipt.dto})),
    }
}
