//! `/api/releases/*` (DEV-393), the REST side of `lotar release`.

use super::*;
use crate::api_types::{
    ReleaseActionRequest, ReleaseAssignmentRequest, ReleaseAssignmentResponse, ReleaseBacklogResponse, ReleaseCreateRequest, ReleaseDeleteResponse,
    ReleaseGetResponse, ReleaseListItem, ReleaseListResponse, ReleaseMutationResponse, ReleaseUpdateRequest, TaskListRow,
};
use crate::services::release_service::{ReleaseAssignmentAction, ReleasePatch, ReleaseRecord, ReleaseService};
use crate::storage::manager::Storage;
use crate::storage::release::Release;

/// `ids` on `/api/releases/backlog` names at most this many tickets, as on `/api/tasks/list`.
const MAX_BACKLOG_IDS: usize = 100;

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_read("/api/releases/list", &["project", "folder"], |req: &HttpRequest| {
        let mut releases = Vec::new();
        for (resolver, folder) in try_response!(hub::record_folders(req)) {
            match ReleaseService::list_items(&Storage { root_path: resolver.path }) {
                Ok(items) => releases.extend(items.into_iter().map(|item| ReleaseListItem { folder: folder.clone(), ..item })),
                Err(error) => return map_lotar_error(error),
            }
        }
        let payload = ReleaseListResponse { status: "ok".to_string(), total: releases.len(), releases, folders: hub::served_projects() };
        ok_json(200, json!({"data": payload}))
    });

    api_server.register_read("/api/releases/get", &["release", "id", "folder", "project"], |req: &HttpRequest| {
        let Some(reference) = req.query.get("release").or_else(|| req.query.get("id")) else {
            return bad_request("Missing release parameter".to_string());
        };
        let (resolver, folder) = try_response!(hub::record_folder(req, |root| ReleaseService::is_known(root, reference)));
        let storage = Storage { root_path: resolver.path };
        let record = match ReleaseService::resolve(&storage.root_path, reference) {
            Ok(record) => record,
            Err(error) => return map_lotar_error(error),
        };
        let (mut release, tasks) = ReleaseService::detail(&storage, &record);
        release.folder = folder;
        let payload = ReleaseGetResponse { status: "ok".to_string(), release, tasks, history: record.release.history.clone() };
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
        let ids = match params.remove("ids") {
            None => None,
            Some(raw) => {
                let ids: Vec<String> = raw.split(',').map(str::trim).filter(|id| !id.is_empty()).map(str::to_string).collect();
                if ids.len() > MAX_BACKLOG_IDS {
                    return bad_request(format!("ids lists {} tasks; at most {MAX_BACKLOG_IDS} at a time", ids.len()));
                }
                Some(ids)
            }
        };
        let input = match crate::services::task_list::TaskQueryInput::from_params(&params) {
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
        if let Some(ids) = ids {
            let mut positions = std::collections::BTreeMap::new();
            for (index, (_, task)) in tasks.iter().enumerate() {
                if ids.iter().any(|id| id.eq_ignore_ascii_case(&task.id)) {
                    positions.insert(task.id.clone(), index);
                }
            }
            let folders = try_response!(hub::record_folders(req));
            let get = |id: &str| {
                folders
                    .iter()
                    .filter(|(resolver, _)| hub::unscoped().is_none_or(|hub| hub.owns_task(&resolver.path, id)))
                    .find_map(|(resolver, _)| TaskService::get(&Storage { root_path: resolver.path.clone() }, id, None).ok())
            };
            let task_url = |id: &str| hub::primary_config().and_then(|config| config.task_url(id));
            let named = ids
                .iter()
                .filter_map(|id| get(&id.to_ascii_uppercase()))
                .map(|mut task| {
                    task.url = task_url(&task.id);
                    TaskListRow::from_task(task, false)
                })
                .collect();
            let payload = ReleaseBacklogResponse { status: "ok".to_string(), total, count: 0, limit: 0, offset: 0, tasks: Vec::new(), named, positions };
            return ok_json(200, json!({"data": payload}));
        }
        let (start, end) = crate::utils::pagination::slice_bounds(total, page.offset, page.limit);
        let mut tasks: Vec<_> = tasks[start..end].iter().map(|(_, task)| task.clone()).collect();
        // Each ticket's links are read in the folder that holds it.
        match hub::unscoped() {
            None => ReleaseService::show_current_links(&resolver.path, &mut tasks),
            Some(hub) => {
                for root in hub.roots() {
                    ReleaseService::show_current_links(root, tasks.iter_mut().filter(|task| hub.owns_task(root, &task.id)));
                }
            }
        }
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
