//! Task create, read, update, delete, archive and move endpoints.

use super::*;

/// Most tasks one `GET /api/tasks/list?ids=` asks about (DEV-692).
const MAX_LIST_IDS: usize = 100;

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_handler("POST", "/api/tasks/add", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let body: serde_json::Value = match parse_body_or_empty(req) {
            Ok(body) => body,
            Err(response) => return response,
        };
        let req_create = match parse_task_create_body(&body, req) {
            Ok(v) => v,
            Err(msg) => return bad_request(msg),
        };
        let (finding, bundle) = match (parse_string_field(&body, "finding"), parse_string_field(&body, "bundle")) {
            (Ok(finding), Ok(bundle)) => (finding, bundle),
            (Err(msg), _) | (_, Err(msg)) => return bad_request(msg),
        };
        // Report once (DEV-317): with `finding` an existing ticket for the
        // problem is returned instead of a new one.
        let reported = finding.is_some();
        let typed_project = !req.headers.contains_key(crate::api_server::PROJECT_PREFIX_HEADER);
        let options = crate::services::finding_service::AddOptions { finding, bundle, project_name: None, typed_project };
        let _announcement = crate::own_writes::Announcement::of_new();
        match crate::services::finding_service::FindingService::add(&mut storage, req_create, options) {
            Ok(added) => {
                if added.created() {
                    let actor = crate::utils::identity::resolve_current_user(Some(resolver.path.as_path()));
                    crate::api_events::emit_task_created(&added.task, actor.as_deref());
                }
                let mut answer = json!({"data": added.task});
                if reported {
                    answer["finding"] = json!(added.finding);
                }
                if !added.similar.is_empty() {
                    answer["similar"] = json!(added.similar);
                }
                ok_json(if added.created() { 201 } else { 200 }, answer)
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // GET /api/tasks/list

    api_server.register_handler("GET", "/api/tasks/list", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());

        // Up to 1000 per page so full-list views (board, calendar, insights)
        // need few requests: each request scans every task file.
        let page = match crate::utils::pagination::parse_page_strict(&req.query, 50, 1000) {
            Ok(v) => v,
            Err(msg) => return bad_request(msg),
        };
        // `include` and `ids` shape the answer; they are not filters (DEV-692).
        let mut params = req.query.clone();
        let with_history = match params.remove("include") {
            None => false,
            Some(include) => {
                let mut with_history = false;
                for part in include.split(',').map(str::trim).filter(|part| !part.is_empty()) {
                    if part != "history" {
                        return bad_request(format!("Unknown include '{part}': only history can be included"));
                    }
                    with_history = true;
                }
                with_history
            }
        };
        let ids = match params.remove("ids") {
            None => None,
            Some(raw) => {
                let ids: Vec<String> = raw.split(',').map(str::trim).filter(|id| !id.is_empty()).map(str::to_string).collect();
                if ids.len() > MAX_LIST_IDS {
                    return bad_request(format!("ids lists {} tasks; at most {MAX_LIST_IDS} at a time", ids.len()));
                }
                Some(ids)
            }
        };
        // The shared task query (DEV-230): invalid explicit values are 400s,
        // never silently ignored; results come filtered and in global order.
        let tasks = try_response!(query_tasks_shared(&params, &resolver));
        let primary_config = hub::primary_config();
        let total = tasks.len();

        // Rows leave out description, comments and history (DEV-692): they
        // were ~90 % of the list and no list view shows them. Build rows only
        // for the selected page so unshown tasks are never cloned (DEV-1391).
        let (mut rows_with_roots, limit, offset, positions) = match ids {
            Some(ids) => {
                let mut positions = std::collections::BTreeMap::new();
                let mut selected = Vec::new();
                for (index, (_, task)) in tasks.into_iter().enumerate() {
                    if ids.iter().any(|id| id.eq_ignore_ascii_case(task.id())) {
                        positions.insert(task.id().to_string(), index);
                        let storage_root = std::sync::Arc::clone(task.storage_root());
                        let mut row = task.into_list_row(with_history);
                        if let Some(config) = &primary_config {
                            row.url = config.task_url(&row.id);
                        }
                        selected.push((storage_root, row));
                    }
                }
                let limit = selected.len();
                (selected, limit, 0, positions)
            }
            None => {
                let (start, end) = crate::utils::pagination::slice_bounds(total, page.offset, page.limit);
                let selected: Vec<_> = tasks
                    .into_iter()
                    .skip(start)
                    .take(end - start)
                    .map(|(_, task)| {
                        let storage_root = std::sync::Arc::clone(task.storage_root());
                        let mut row = task.into_list_row(with_history);
                        if let Some(config) = &primary_config {
                            row.url = config.task_url(&row.id);
                        }
                        (storage_root, row)
                    })
                    .collect();
                (selected, page.limit, page.offset, Default::default())
            }
        };

        // Links to moved tasks and epic child_progress only for the paginated
        // page, grouped by each row's storage root so hub-mode tasks resolve in their own root.
        let roots: std::collections::BTreeSet<std::path::PathBuf> = rows_with_roots.iter().map(|(root, _)| (**root).clone()).collect();
        for root in roots {
            let storage = crate::storage::manager::Storage::open_read_only(&root);
            crate::services::epic::complete_rows(&storage, rows_with_roots.iter_mut().filter(|(r, _)| **r == root).map(|(_, row)| row));
        }

        let rows = rows_with_roots.into_iter().map(|(_, row)| row).collect();
        let payload = crate::api_types::TaskListResponse { total, limit, offset, tasks: rows, positions };

        ok_json(200, json!({"data": payload}))
    });

    // GET /api/tasks/values[?project=PREFIX]

    api_server.register_read("/api/tasks/values", &["project"], |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let project = match req.query.get("project").map(|v| v.trim()).filter(|v| !v.is_empty()) {
            Some(name) => {
                let Some(prefix) = crate::utils::project::project_in(name, &resolver.path) else {
                    return not_found(format!("Project '{name}' not found"));
                };
                Some(prefix)
            }
            None => None,
        };
        let storage = read_storage(&resolver);
        let mut values = ProjectService::values(&storage, project.as_deref());
        if project.is_none()
            && let Some(hub) = hub::unscoped()
        {
            for root in hub.roots().skip(1) {
                let other = ProjectService::values(&crate::storage::manager::Storage::open_read_only(root), None);
                values.people.extend(other.people);
                values.tags.extend(other.tags);
                for (name, items) in other.custom_fields {
                    values.custom_fields.entry(name).or_default().extend(items);
                }
            }
            for items in std::iter::once(&mut values.people).chain([&mut values.tags]).chain(values.custom_fields.values_mut()) {
                items.sort_unstable();
                items.dedup();
            }
        }
        ok_json(200, json!({"data": values}))
    });

    // GET /api/tasks/export

    api_server.register_handler("GET", "/api/tasks/export", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        // `format` is this endpoint's own parameter, not a filter (DEV-275).
        let mut params = req.query.clone();
        if let Some(format) = params.remove("format")
            && !format.trim().eq_ignore_ascii_case("csv")
        {
            return bad_request(format!("Unsupported export format '{}': only csv is available", format.trim()));
        }
        // Export shares the full list query (DEV-57): every filter, the
        // requested global order, and no pagination.
        let tasks = try_response!(query_tasks_shared(&params, &resolver));

        // RFC 4180 quoting; cells a spreadsheet would read as a formula get
        // a leading apostrophe (DEV-275).
        fn esc(s: &str) -> String {
            let guarded = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s.to_string() };
            if guarded.contains(['"', ',', '\n', '\r']) { format!("\"{}\"", guarded.replace('"', "\"\"")) } else { guarded }
        }
        let mut wtr = String::from("id,title,status,priority,type,assignee,due_date,tags\n");
        for (id, t) in tasks {
            let vals = [
                esc(&id),
                esc(&t.title().replace('\n', " ")),
                esc(&t.status().to_string()),
                esc(&t.priority().to_string()),
                esc(&t.task_type().to_string()),
                esc(t.assignee().unwrap_or_default()),
                esc(t.due_date().unwrap_or_default()),
                esc(&t.tags().join(";")),
            ];
            wtr.push_str(&vals.join(","));
            wtr.push('\n');
        }
        let headers = vec![
            ("Content-Type".to_string(), "text/csv; charset=utf-8".to_string()),
            ("Content-Disposition".to_string(), "attachment; filename=tasks.csv".to_string()),
        ];
        HttpResponse { status: 200, headers, body: wtr.into_bytes() }
    });

    // GET /api/tasks/get?id=ID[&project=PREFIX][&include_deleted=true]

    api_server.register_read("/api/tasks/get", &["id", "project", "include_deleted"], |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.is_empty() => v.clone(),
            _ => return bad_request("Missing id".into()),
        };
        // Strict boolean (DEV-92): only the exact spellings are accepted so a
        // typo can never silently widen or narrow lifecycle visibility.
        let include_deleted = match req.query.get("include_deleted").map(|s| s.as_str()) {
            None => false,
            Some("true") => true,
            Some("false") => false,
            Some(other) => {
                return bad_request(format!("Invalid include_deleted value: '{other}' (expected true or false)"));
            }
        };
        let resolver = try_response!(resolve_tasks_dir());
        let storage = read_storage(&resolver);
        let outcome = if include_deleted {
            TaskService::get_including_deleted(&storage, &id, req.query.get("project").map(|s| s.as_str()))
        } else {
            TaskService::get(&storage, &id, req.query.get("project").map(|s| s.as_str()))
        };
        match outcome {
            Ok(mut task) => {
                if let Some(config) = hub::primary_config() {
                    task.url = config.task_url(&task.id);
                }
                ok_json(200, json!({"data": task}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // GET /api/tasks/suggest?q=TEXT[&project=PREFIX][&limit=N]

    api_server.register_read("/api/tasks/suggest", &["q", "project", "limit"], |req: &HttpRequest| {
        let limit = try_response!(query_limit(req, None)).unwrap_or(20);
        let resolver = try_response!(resolve_tasks_dir());
        let storage = read_storage(&resolver);
        let q = req.query.get("q").cloned().unwrap_or_default();
        let project = req.query.get("project").cloned();
        let tasks = if let Some(hub) = hub::unscoped() {
            let hub = hub.as_ref();
            let tasks = hub.roots().flat_map(|root| {
                let storage = crate::storage::manager::Storage::open_read_only(root);
                TaskService::list_shared(&storage, &crate::api_types::TaskListFilter::default()).into_iter().filter(move |(id, _)| hub.owns_task(root, id))
            });
            TaskService::rank_suggestions(tasks, &q, limit)
        } else {
            TaskService::suggest(&storage, &q, project, limit)
        };
        let list = tasks
            .into_iter()
            .map(|(id, t)| {
                let mut item = json!({"id": id, "title": t.title()});
                if !t.task.moved_from.is_empty() {
                    item["moved_from"] = json!(t.task.moved_from);
                }
                item
            })
            .collect::<Vec<_>>();
        ok_json(200, json!({"data": list}))
    });

    // POST /api/tasks/update

    api_server.register_handler("POST", "/api/tasks/update", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let body: serde_json::Value = match parse_body_or_empty(req) {
            Ok(body) => body,
            Err(response) => return response,
        };
        let id = match body.get("id").and_then(|v| v.as_str()) {
            Some(s) if !s.trim().is_empty() => s.trim().to_string(),
            _ => return bad_request("Missing id".into()),
        };
        // The patch as MCP reads it too (DEV-1185); a typo such as `tittle`
        // is a 400 instead of a silent no-op (DEV-276).
        let patch = match crate::api_types::TaskUpdate::from_json(&body, &["id", "expected_modified", "keep_assignee"]) {
            Ok(v) => v,
            Err(msg) => return bad_request(msg),
        };
        // Optional precondition (DEV-301): the `modified` value the caller
        // loaded. A task changed since then answers 409 and writes nothing.
        // It is the task's `modified` exactly as responses show it.
        let expected_modified = match body.get("expected_modified") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(raw)) if !raw.trim().is_empty() => Some(raw.clone()),
            Some(_) => {
                return bad_request("expected_modified must be the task's modified value as a string".into());
            }
        };
        // The named assignee wins over one an automation rule sets for this change (DEV-1596).
        let keep_assignee = match body.get("keep_assignee") {
            None | Some(serde_json::Value::Null) => false,
            Some(serde_json::Value::Bool(_)) if patch.assignee.is_none() => return bad_request("keep_assignee needs an assignee".into()),
            Some(serde_json::Value::Bool(keep)) => *keep,
            Some(_) => return bad_request("keep_assignee must be true or false".into()),
        };
        match TaskService::update_with_receipt(
            &mut storage,
            &id,
            patch,
            crate::services::task_service::TaskUpdateContext { expected_modified, emit_api_event: true, keep_assignee, ..Default::default() },
        ) {
            Ok(receipt) => task_change_response(receipt),
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/status { id, status }

    api_server.register_handler("POST", "/api/tasks/status", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let body = try_response!(parse_object(req, &["id", "status"]));
        let id = match body.get("id").and_then(|v| v.as_str()) {
            Some(s) if !s.trim().is_empty() => s.trim().to_string(),
            _ => return bad_request("Missing id".into()),
        };
        let new_status = match body.get("status").and_then(|v| v.as_str()) {
            Some(s) if !s.trim().is_empty() => s.trim().to_string(),
            _ => return bad_request("Missing status".into()),
        };
        // Validation happens in the service against the task's project config.
        let patch = crate::api_types::TaskUpdate { status: Some(new_status), ..Default::default() };
        match TaskService::update_with_receipt(
            &mut storage,
            &id,
            patch,
            crate::services::task_service::TaskUpdateContext { emit_api_event: true, ..Default::default() },
        ) {
            Ok(receipt) => task_change_response(receipt),
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/delete {id, hard?=false}

    api_server.register_handler("POST", "/api/tasks/delete", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let payload: crate::api_types::TaskDeleteRequest = try_response!(parse_body_or_empty(req));
        if payload.id.trim().is_empty() {
            return bad_request("Missing id".into());
        }
        // The ticket's own ID, looked up while its file is there.
        let id = crate::storage::moves::current_id(&resolver.path, &payload.id);
        let _announcement = crate::own_writes::Announcement::of(&resolver.path, &id);
        let (outcome, changed) =
            match TaskService::delete_with_receipt(&mut storage, payload.id.trim(), req.query.get("project").map(|s| s.as_str()), payload.hard) {
                Ok(value) => value,
                Err(err) => {
                    // Typed classification (DEV-58): invalid IDs, project
                    // mismatches, ambiguity, and cross-root refusals are
                    // client errors; storage faults are internal failures.
                    return map_lotar_error(err);
                }
            };
        if changed {
            // Emit the CANONICAL id: a padded or lowercase request alias must not
            // leak into UI event streams as a stale identity. Soft and hard
            // deletion both surface as task_deleted; the tombstone state and
            // the physical file removal are distinguished by the response.
            let actor = crate::utils::identity::resolve_current_user(None);
            crate::api_events::emit_task_deleted(&id, actor.as_deref());
        }
        ok_json(200, json!({"data": outcome}))
    });

    // POST /api/tasks/restore {id}[?project=PREFIX]

    api_server.register_handler("POST", "/api/tasks/restore", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let body = try_response!(parse_object(req, &["id"]));
        let id = match body.get("id").and_then(|v| v.as_str()) {
            Some(s) if !s.trim().is_empty() => s.trim().to_string(),
            _ => return bad_request("Missing id".into()),
        };
        let _announcement = crate::own_writes::Announcement::of(&resolver.path, &id);
        match TaskService::restore_with_receipt(&mut storage, &id, req.query.get("project").map(|s| s.as_str())) {
            Ok(receipt) => {
                if receipt.changed {
                    let actor = crate::utils::identity::resolve_current_user(None);
                    crate::api_events::emit_task_updated(&receipt.dto, actor.as_deref());
                }
                ok_json(200, json!({"data": receipt.dto}))
            }
            Err(err) => map_lotar_error(err),
        }
    });

    // POST /api/tasks/archive {id}[?project=PREFIX] and /api/tasks/unarchive (DEV-4)
    for (path, archive) in [("/api/tasks/archive", true), ("/api/tasks/unarchive", false)] {
        api_server.register_handler("POST", path, move |req: &HttpRequest| {
            let resolver = try_response!(resolve_tasks_dir());
            let mut storage = crate::storage::manager::Storage::new(&resolver.path);
            let body = try_response!(parse_object(req, &["id"]));
            let id = match body.get("id").and_then(|v| v.as_str()) {
                Some(s) if !s.trim().is_empty() => s.trim().to_string(),
                _ => return bad_request("Missing id".into()),
            };
            let _announcement = crate::own_writes::Announcement::of(&resolver.path, &id);
            match TaskService::archive_with_receipt(&mut storage, &id, req.query.get("project").map(|s| s.as_str()), archive) {
                Ok(receipt) => {
                    if receipt.changed {
                        let actor = crate::utils::identity::resolve_current_user(None);
                        crate::api_events::emit_task_updated(&receipt.dto, actor.as_deref());
                    }
                    ok_json(200, json!({"data": receipt.dto}))
                }
                Err(err) => map_lotar_error(err),
            }
        });
    }

    // POST /api/tasks/move {id, project, ...TaskMoveRequest} (DEV-183)
    api_server.register_handler("POST", "/api/tasks/move", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let request: crate::api_types::TaskMoveRequest = match serde_json::from_slice(&req.body) {
            Ok(request) => request,
            Err(err) => return bad_request(format!("Invalid move request: {err}")),
        };
        if request.id.trim().is_empty() {
            return bad_request("Missing id".into());
        }
        if request.project.trim().is_empty() {
            return bad_request("Missing project".into());
        }
        let _announcement = crate::own_writes::Announcement::of(&resolver.path, &request.id);
        match TaskService::move_task(&mut storage, &request) {
            Ok(response) => {
                if !response.dry_run {
                    let actor = crate::utils::identity::resolve_current_user(None);
                    crate::api_events::emit_task_moved(&response.from, &response.task, actor.as_deref());
                }
                ok_json(200, json!({"data": response}))
            }
            Err(err) => map_lotar_error(err),
        }
    });
}
