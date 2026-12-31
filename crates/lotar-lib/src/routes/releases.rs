//! `/api/releases/*` (DEV-393), the REST side of `lotar release`.

use super::*;
use crate::api_types::{
    ReleaseActionRequest, ReleaseAssignmentRequest, ReleaseAssignmentResponse, ReleaseBacklogResponse, ReleaseCreateRequest, ReleaseDeleteResponse,
    ReleaseGetResponse, ReleaseListItem, ReleaseListResponse, ReleaseMutationResponse, ReleaseUpdateRequest,
};
use crate::services::release_service::{ReleaseAssignmentAction, ReleasePatch, ReleaseRecord, ReleaseService};
use crate::services::task_list::{TaskQueryInput, run_shared_among};
use crate::storage::manager::Storage;
use crate::storage::release::Release;

/// The tickets that `text`, in the web search syntax, selects among all of them, archived ones too: a release keeps
/// those. `None` without text.
fn release_query(text: Option<&String>) -> Result<Option<TaskQueryInput>, HttpResponse> {
    let Some(text) = text.filter(|text| !text.trim().is_empty()) else { return Ok(None) };
    let params = [("query", text.as_str()), ("archived", "all")].map(|(key, value)| (key.to_string(), value.to_string()));
    TaskQueryInput::from_params(&params.into()).map(Some).map_err(|error| bad_request(error.to_string()))
}

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_read("/api/releases/list", &["project", "folder", "query"], |req: &HttpRequest| {
        // With `query`, the counts cover only the tickets it selects (DEV-2512).
        let counted = match try_response!(release_query(req.query.get("query"))) {
            None => None,
            Some(input) => {
                let resolver = try_response!(resolve_tasks_dir());
                let in_a_release = |storage: &Storage, query: &_, now| Ok(run_shared_among(storage, query, now, |listed| !listed.task.releases.is_empty()));
                Some(try_response!(tasks::query_folders(&input, &resolver, in_a_release)).0)
            }
        };
        let mut releases = Vec::new();
        for (resolver, folder) in try_response!(hub::record_folders(req)) {
            let storage = Storage { root_path: resolver.path };
            let items = match &counted {
                None => ReleaseService::list_items(&storage),
                Some(tasks) => {
                    let here: Vec<_> = tasks.iter().filter(|(_, task)| **task.storage_root() == storage.root_path).cloned().collect();
                    ReleaseService::list(&storage.root_path).map(|records| records.iter().map(|record| ReleaseService::list_item(record, &here)).collect())
                }
            };
            match items {
                Ok(items) => releases.extend(items.into_iter().map(|item| ReleaseListItem { folder: folder.clone(), ..item })),
                Err(error) => return map_lotar_error(error),
            }
        }
        let payload = ReleaseListResponse { status: "ok".to_string(), total: releases.len(), releases, folders: hub::served_projects() };
        ok_json(200, json!({"data": payload}))
    });

    let get_params = &["release", "id", "folder", "project", "query", "limit", "offset", "include"];
    api_server.register_read("/api/releases/get", get_params, |req: &HttpRequest| {
        let Some(reference) = req.query.get("release").or_else(|| req.query.get("id")) else {
            return bad_request("Missing release parameter".to_string());
        };
        let page = match crate::utils::pagination::parse_page(&req.query, usize::MAX, usize::MAX) {
            Ok(page) => page,
            Err(message) => return bad_request(message),
        };
        let shape = try_response!(rows::RowShape::take(&mut req.query.clone()));
        let query = try_response!(release_query(req.query.get("query")));
        let (resolver, folder) = try_response!(hub::record_folder(req, |root| ReleaseService::is_known(root, reference)));
        let config = try_response!(load_merged_config(&resolver));
        let storage = Storage { root_path: resolver.path };
        let record = match ReleaseService::resolve(&storage.root_path, reference) {
            Ok(record) => record,
            Err(error) => return map_lotar_error(error),
        };
        let (mut release, mut tasks) = ReleaseService::detail(&storage, &record);
        release.folder = folder;
        if let Some(input) = query {
            let query = match input.resolve(&config, &storage.root_path) {
                Ok(query) => query,
                Err(error) => return bad_request(error.to_string()),
            };
            let found = run_shared_among(&storage, &query, jiff::Timestamp::now(), |listed| listed.task.releases.contains(&record.id));
            let found: std::collections::HashSet<_> = found.into_iter().map(|(id, _)| id).collect();
            tasks.retain(|(id, _)| found.contains(id));
        }
        let total = tasks.len();
        let tasks = shape.rows(rows::page(tasks, page.offset, page.limit));
        let payload = ReleaseGetResponse { status: "ok".to_string(), release, total, tasks, history: record.release.history };
        ok_json(200, json!({"data": payload}))
    });

    api_server.register_handler("GET", "/api/releases/backlog", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let page = match crate::utils::pagination::parse_page(&req.query, 50, 500) {
            Ok(page) => page,
            Err(message) => return bad_request(message),
        };
        // The /api/tasks/list parameters (including `query`) narrow it.
        let mut params = req.query.clone();
        for transport in ["limit", "offset", "folder"] {
            params.remove(transport);
        }
        let shape = try_response!(rows::RowShape::take(&mut params));
        let input = match TaskQueryInput::from_params(&params) {
            Ok(input) => input,
            Err(error) => return bad_request(error.to_string()),
        };
        let (mut tasks, order) = try_response!(tasks::query_folders(&input, &resolver, |storage, query, _| Ok(ReleaseService::run_backlog(storage, query))));
        if let Some(order) = order {
            order.order_results(&mut tasks);
        }
        let total = tasks.len();
        // DEV-1365: where the named tickets stand, so a page showing part of
        // the backlog keeps it current after task events in one request.
        if let Some(ids) = &shape.ids {
            let (_, positions) = rows::named(tasks, ids);
            let folders = try_response!(hub::record_folders(req));
            let get = |id: &str| {
                folders
                    .iter()
                    .filter(|(resolver, _)| hub::unscoped().is_none_or(|hub| hub.owns_task(&resolver.path, id)))
                    .find_map(|(resolver, _)| TaskService::get(&Storage { root_path: resolver.path.clone() }, id, None).ok())
            };
            let named = ids.iter().filter_map(|id| get(&id.to_ascii_uppercase())).map(|task| shape.row(task)).collect();
            let payload = ReleaseBacklogResponse { status: "ok".to_string(), total, count: 0, limit: 0, offset: 0, tasks: Vec::new(), named, positions };
            return ok_json(200, json!({"data": payload}));
        }
        let tasks = shape.rows(rows::page(tasks, page.offset, page.limit));
        let payload = ReleaseBacklogResponse {
            status: "ok".to_string(),
            total,
            count: tasks.len(),
            limit: page.limit,
            offset: page.offset,
            tasks,
            named: Vec::new(),
            positions: Default::default(),
        };
        ok_json(200, json!({"data": payload}))
    });

    api_server.register_handler("POST", "/api/releases/create", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let body: ReleaseCreateRequest = try_response!(parse_body(req));
        let release = Release {
            version: body.version,
            label: body.label,
            notes: body.notes,
            planned_date: body.planned_date,
            released_at: body.released_at,
            ..Release::default()
        };
        match ReleaseService::create(&resolver.path, release) {
            Ok(record) => mutation_response(&resolver.path, &record, true),
            Err(error) => map_lotar_error(error),
        }
    });

    api_server.register_handler("POST", "/api/releases/update", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let body: ReleaseUpdateRequest = try_response!(parse_body(req));
        let patch = ReleasePatch::from_text(body.version, body.label, body.notes, body.planned_date, body.released_at);
        if patch.is_empty() {
            return bad_request("Nothing to update: give version, label, notes, planned_date or released_at".to_string());
        }
        let result =
            ReleaseService::resolve(&resolver.path, &body.release.as_reference()).and_then(|record| ReleaseService::update(&resolver.path, record.id, &patch));
        match result {
            Ok((record, changed)) => mutation_response(&resolver.path, &record, changed),
            Err(error) => map_lotar_error(error),
        }
    });

    api_server.register_handler("POST", "/api/releases/release", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let body: ReleaseActionRequest = try_response!(parse_body(req));
        let result = ReleaseService::resolve(&resolver.path, &body.release.as_reference())
            .and_then(|record| ReleaseService::mark_released(&resolver.path, record.id, body.at.clone()));
        match result {
            Ok((record, changed)) => mutation_response(&resolver.path, &record, changed),
            Err(error) => map_lotar_error(error),
        }
    });

    api_server.register_handler("POST", "/api/releases/reopen", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let body: ReleaseActionRequest = try_response!(parse_body(req));
        let result = ReleaseService::resolve(&resolver.path, &body.release.as_reference()).and_then(|record| ReleaseService::reopen(&resolver.path, record.id));
        match result {
            Ok((record, changed)) => mutation_response(&resolver.path, &record, changed),
            Err(error) => map_lotar_error(error),
        }
    });

    api_server.register_handler("POST", "/api/releases/delete", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let body: ReleaseActionRequest = try_response!(parse_body(req));
        let mut storage = Storage::new(&resolver.path);
        let result = ReleaseService::resolve(&resolver.path, &body.release.as_reference())
            .and_then(|record| ReleaseService::delete(&mut storage, record.id).map(|removed| (record.id, removed)));
        match result {
            Ok((release_id, removed_from)) => {
                ok_json(200, json!({"data": ReleaseDeleteResponse { status: "ok".to_string(), deleted: true, release_id, removed_from }}))
            }
            Err(error) => map_lotar_error(error),
        }
    });

    for (path, action) in [
        ("/api/releases/add", ReleaseAssignmentAction::Add),
        ("/api/releases/move", ReleaseAssignmentAction::Move),
        ("/api/releases/remove", ReleaseAssignmentAction::Remove),
    ] {
        api_server.register_handler("POST", path, move |req: &HttpRequest| assign(req, action));
    }
}

fn assign(req: &HttpRequest, action: ReleaseAssignmentAction) -> HttpResponse {
    let resolver = try_response!(resolve_tasks_dir());
    let body: ReleaseAssignmentRequest = try_response!(parse_body(req));
    let config = try_response!(load_merged_config(&resolver));
    let mut storage = Storage::new(&resolver.path);
    let tasks = match crate::services::filter_hints::selected_tasks(&storage, &config, &resolver, &body.tasks, body.query.as_deref()) {
        Ok(tasks) => tasks,
        Err(error) => return bad_request(error.to_string()),
    };
    let selecting = body.query.as_deref().is_some_and(|query| !query.trim().is_empty());
    if let Err(message) = crate::services::sprint_assignment::ensure_tasks_chosen(&tasks, selecting) {
        return map_lotar_error(LoTaRError::ValidationError(message));
    }
    let from = body.from.as_ref().map(|from| from.as_reference());
    match ReleaseService::assign(&mut storage, &body.release.as_reference(), from.as_deref(), &tasks, action) {
        Ok(outcome) => {
            let payload = ReleaseAssignmentResponse {
                status: "ok".to_string(),
                action: outcome.action.as_str().to_string(),
                release_id: outcome.record.id,
                release_version: outcome.record.release.version.clone(),
                modified: outcome.modified,
                unchanged: outcome.unchanged,
            };
            ok_json(200, json!({"data": payload}))
        }
        Err(error) => map_lotar_error(error),
    }
}

fn mutation_response(tasks_root: &std::path::Path, record: &ReleaseRecord, changed: bool) -> HttpResponse {
    let storage = Storage { root_path: tasks_root.to_path_buf() };
    let (mut release, _) = ReleaseService::detail(&storage, record);
    release.folder = hub::request_folder();
    ok_json(200, json!({"data": ReleaseMutationResponse { status: "ok".to_string(), release, changed }}))
}
