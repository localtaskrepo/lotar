//! `release_*` tools (DEV-393), the MCP side of `lotar release`.

use serde_json::{Value, json};

use super::super::{JsonRpcRequest, JsonRpcResponse, domain_service_error, err, parse_cursor_value, parse_limit_value, resolve_tasks_dir, text_result};
use crate::api_types::{
    ReleaseActionRequest, ReleaseAssignmentRequest, ReleaseAssignmentResponse, ReleaseBacklogResponse, ReleaseCreateRequest, ReleaseDeleteResponse,
    ReleaseGetResponse, ReleaseListResponse, ReleaseMutationResponse, ReleaseSelector, ReleaseUpdateRequest,
};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::release_service::{ReleaseAssignmentAction, ReleasePatch, ReleaseRecord, ReleaseService};
use crate::services::task_service::TaskService;
use crate::storage::manager::Storage;
use crate::storage::release::Release;

fn string_param(params: &Value, key: &str) -> Option<String> {
    params.get(key).and_then(Value::as_str).map(str::to_string)
}

/// The `release` parameter: an id or a `#id`, version or label.
fn release_param(params: &Value) -> Result<String, &'static str> {
    match params.get("release") {
        Some(Value::Number(num)) => num.as_u64().map(|id| id.to_string()).ok_or("release must be a positive integer or a reference"),
        Some(Value::String(text)) if !text.trim().is_empty() => Ok(text.clone()),
        _ => Err("release is required: an id, '#<id>', version or label"),
    }
}

fn domain_error(req_id: Option<Value>, error: &LoTaRError) -> JsonRpcResponse {
    domain_service_error(req_id, "Release request failed", error)
}

fn resolve(req_id: &Option<Value>, root: &std::path::Path, params: &Value) -> Result<ReleaseRecord, Box<JsonRpcResponse>> {
    let reference = release_param(params).map_err(|message| Box::new(err(req_id.clone(), -32602, message, None)))?;
    ReleaseService::resolve(root, &reference).map_err(|error| Box::new(domain_error(req_id.clone(), &error)))
}

/// What the REST route answers for a changed release.
fn mutation(root: &std::path::Path, record: &ReleaseRecord, changed: bool) -> ReleaseMutationResponse {
    let storage = Storage { root_path: root.to_path_buf() };
    let (release, _) = ReleaseService::detail(&storage, record);
    ReleaseMutationResponse { status: "ok".to_string(), release, changed }
}

/// Send a release write to the running instance when one serves the
/// folder, else run `local` (DEV-1171).
fn write<B: serde::Serialize, T: serde::de::DeserializeOwned>(
    root: &std::path::Path,
    path: &str,
    body: &B,
    local: impl FnOnce() -> LoTaRResult<T>,
) -> LoTaRResult<T> {
    let body = serde_json::to_value(body).map_err(|err| LoTaRError::SerializationError(err.to_string()))?;
    crate::services::instance_writes::forward(root, None, &|_| {}, path, &body, local)
}

fn mutation_result(req_id: Option<Value>, result: LoTaRResult<ReleaseMutationResponse>) -> JsonRpcResponse {
    match result {
        Ok(response) => text_result(req_id, &response),
        Err(error) => domain_error(req_id, &error),
    }
}

pub(crate) fn handle_release_list(req: JsonRpcRequest) -> JsonRpcResponse {
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let storage = Storage { root_path: resolver.path };
    match ReleaseService::list_items(&storage) {
        Ok(releases) => text_result(req.id, &ReleaseListResponse { status: "ok".to_string(), total: releases.len(), releases, folders: Vec::new() }),
        Err(error) => domain_error(req.id, &error),
    }
}

pub(crate) fn handle_release_get(req: JsonRpcRequest) -> JsonRpcResponse {
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let record = try_rpc!(resolve(&req.id, &resolver.path, &req.params));
    let storage = Storage { root_path: resolver.path };
    let (release, tasks) = ReleaseService::detail(&storage, &record);
    let tasks = TaskService::list_rows(tasks, false);
    text_result(req.id, &ReleaseGetResponse { status: "ok".to_string(), release, total: tasks.len(), tasks, history: record.release.history })
}

pub(crate) fn handle_release_create(req: JsonRpcRequest) -> JsonRpcResponse {
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let Some(version) = string_param(&req.params, "version") else {
        return err(req.id, -32602, "version is required", None);
    };
    let release = Release {
        version,
        label: string_param(&req.params, "label"),
        notes: string_param(&req.params, "notes"),
        planned_date: string_param(&req.params, "planned_date"),
        released_at: string_param(&req.params, "released_at"),
        ..Release::default()
    };
    let body = ReleaseCreateRequest {
        version: release.version.clone(),
        label: release.label.clone(),
        notes: release.notes.clone(),
        planned_date: release.planned_date.clone(),
        released_at: release.released_at.clone(),
    };
    let root = resolver.path.as_path();
    let result = write(root, "/api/releases/create", &body, || ReleaseService::create(root, release).map(|record| mutation(root, &record, true)));
    mutation_result(req.id, result)
}

pub(crate) fn handle_release_update(req: JsonRpcRequest) -> JsonRpcResponse {
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let record = try_rpc!(resolve(&req.id, &resolver.path, &req.params));
    let field = |key: &str| string_param(&req.params, key);
    let patch = ReleasePatch::from_text(field("version"), field("label"), field("notes"), field("planned_date"), field("released_at"));
    if patch.is_empty() {
        return err(req.id, -32602, "Nothing to update: give version, label, notes, planned_date or released_at", None);
    }
    let body = ReleaseUpdateRequest {
        release: ReleaseSelector::Id(record.id),
        version: field("version"),
        label: field("label"),
        notes: field("notes"),
        planned_date: field("planned_date"),
        released_at: field("released_at"),
    };
    let root = resolver.path.as_path();
    let result = write(root, "/api/releases/update", &body, || {
        ReleaseService::update(root, record.id, &patch).map(|(record, changed)| mutation(root, &record, changed))
    });
    mutation_result(req.id, result)
}

pub(crate) fn handle_release_release(req: JsonRpcRequest) -> JsonRpcResponse {
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let record = try_rpc!(resolve(&req.id, &resolver.path, &req.params));
    let at = string_param(&req.params, "at");
    let body = ReleaseActionRequest { release: ReleaseSelector::Id(record.id), at: at.clone() };
    let root = resolver.path.as_path();
    let result = write(root, "/api/releases/release", &body, || {
        ReleaseService::mark_released(root, record.id, at).map(|(record, changed)| mutation(root, &record, changed))
    });
    mutation_result(req.id, result)
}

pub(crate) fn handle_release_reopen(req: JsonRpcRequest) -> JsonRpcResponse {
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let record = try_rpc!(resolve(&req.id, &resolver.path, &req.params));
    let body = ReleaseActionRequest { release: ReleaseSelector::Id(record.id), at: None };
    let root = resolver.path.as_path();
    let result =
        write(root, "/api/releases/reopen", &body, || ReleaseService::reopen(root, record.id).map(|(record, changed)| mutation(root, &record, changed)));
    mutation_result(req.id, result)
}

pub(crate) fn handle_release_delete(req: JsonRpcRequest) -> JsonRpcResponse {
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let record = try_rpc!(resolve(&req.id, &resolver.path, &req.params));
    let mut storage = Storage::new(&resolver.path);
    let body = ReleaseActionRequest { release: ReleaseSelector::Id(record.id), at: None };
    let result: LoTaRResult<ReleaseDeleteResponse> = write(&resolver.path, "/api/releases/delete", &body, || {
        ReleaseService::delete(&mut storage, record.id).map(|removed_from| ReleaseDeleteResponse {
            status: "ok".to_string(),
            deleted: true,
            release_id: record.id,
            removed_from,
        })
    });
    match result {
        Ok(response) => text_result(req.id, &response),
        Err(error) => domain_error(req.id, &error),
    }
}

pub(crate) fn handle_release_add(req: JsonRpcRequest) -> JsonRpcResponse {
    assign(req, ReleaseAssignmentAction::Add)
}

pub(crate) fn handle_release_move(req: JsonRpcRequest) -> JsonRpcResponse {
    assign(req, ReleaseAssignmentAction::Move)
}

pub(crate) fn handle_release_remove(req: JsonRpcRequest) -> JsonRpcResponse {
    assign(req, ReleaseAssignmentAction::Remove)
}

fn assign(req: JsonRpcRequest, action: ReleaseAssignmentAction) -> JsonRpcResponse {
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let reference = match release_param(&req.params) {
        Ok(reference) => reference,
        Err(message) => return err(req.id, -32602, message, None),
    };
    let named: Vec<String> = match req.params.get("tasks") {
        Some(Value::String(id)) => vec![id.clone()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => Vec::new(),
    };
    let config = match crate::config::resolution::load_and_merge_configs(Some(&resolver.path)) {
        Ok(config) => config,
        Err(error) => return domain_error(req.id, &LoTaRError::ValidationError(error.to_string())),
    };
    let mut storage = Storage::new(&resolver.path);
    let query = string_param(&req.params, "query").filter(|query| !query.trim().is_empty());
    let tasks = match crate::services::filter_hints::selected_tasks(&storage, &config, &resolver, &named, query.as_deref()) {
        Ok(tasks) => tasks,
        Err(error) => return err(req.id, -32602, &error.to_string(), None),
    };
    if let Err(message) = crate::services::sprint_assignment::ensure_tasks_chosen(&tasks, query.is_some()) {
        return domain_error(req.id, &LoTaRError::ValidationError(message));
    }
    let body = ReleaseAssignmentRequest { release: ReleaseSelector::Reference(reference.clone()), from: None, tasks: tasks.clone(), query: None };
    let result: LoTaRResult<ReleaseAssignmentResponse> = write(&resolver.path, &format!("/api/releases/{}", action.as_str()), &body, || {
        ReleaseService::assign(&mut storage, &reference, None, &tasks, action).map(|outcome| ReleaseAssignmentResponse {
            status: "ok".to_string(),
            action: action.as_str().to_string(),
            release_id: outcome.record.id,
            release_version: outcome.record.release.version.clone(),
            modified: outcome.modified,
            unchanged: outcome.unchanged,
        })
    });
    match result {
        Ok(response) => text_result(req.id, &response),
        Err(error) => domain_error(req.id, &error),
    }
}

pub(crate) fn handle_release_backlog(req: JsonRpcRequest) -> JsonRpcResponse {
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let limit = match parse_limit_value(req.params.get("limit"), 50) {
        Ok(limit) if (1..=200).contains(&limit) => limit,
        Ok(_) => return err(req.id, -32602, "limit must be between 1 and 200", None),
        Err(message) => return err(req.id, -32602, message, None),
    };
    let offset = match parse_cursor_value(req.params.get("cursor")) {
        Ok(offset) => offset,
        Err(message) => return err(req.id, -32602, message, None),
    };
    let mut input = crate::services::task_list::TaskQueryInput { project: string_param(&req.params, "project"), ..Default::default() };
    if let Some(query) = string_param(&req.params, "query")
        && let Err(error) = input.add_search(&crate::utils::search_syntax::parse(&query))
    {
        return err(req.id, -32602, &error.to_string(), None);
    }
    let config = match crate::config::resolution::load_and_merge_configs(Some(&resolver.path)) {
        Ok(config) => config,
        Err(error) => return domain_error(req.id, &LoTaRError::ValidationError(error.to_string())),
    };
    let query = match input.resolve(&config, &resolver.path) {
        Ok(query) => query,
        Err(error) => return err(req.id, -32602, &error.to_string(), None),
    };
    let storage = Storage { root_path: resolver.path.clone() };
    let tasks = ReleaseService::run_backlog(&storage, &query);
    let total = tasks.len();
    let page = TaskService::list_rows(tasks.into_iter().skip(offset).take(limit).collect(), false);
    let payload = ReleaseBacklogResponse {
        status: "ok".to_string(),
        total,
        count: page.len(),
        limit,
        offset,
        tasks: page,
        named: Vec::new(),
        positions: Default::default(),
    };
    let mut value = serde_json::to_value(&payload).unwrap_or_else(|_| json!({}));
    if let Some(object) = value.as_object_mut() {
        if let Some(hint) = super::tasks::query_hint(&req.params, total == 0, &query, &resolver) {
            object.insert("message".to_string(), json!(hint));
        }
        let next = offset + payload.count;
        object.insert("hasMore".to_string(), json!(next < total));
        object.insert("nextCursor".to_string(), if next < total { json!(next) } else { Value::Null });
    }
    text_result(req.id, &value)
}
