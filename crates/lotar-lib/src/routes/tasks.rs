use super::*;
use jiff::Timestamp;

#[cfg(test)]
#[path = "../../tests/common/dev56_upload_coordination_cases.rs"]
mod dev56_upload_coordination_cases;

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
        let finding = match parse_string_field(&body, "finding") {
            Ok(v) => v,
            Err(msg) => return bad_request(msg),
        };
        // Report once (DEV-317): `finding` names the problem; an existing
        // ticket for it is returned instead of a new one.
        if let Some(key) = finding {
            return match crate::services::finding_service::FindingService::report(&mut storage, req_create, &key) {
                Ok((outcome, task)) => {
                    if outcome.created {
                        let actor = crate::utils::identity::resolve_current_user(Some(resolver.path.as_path()));
                        crate::api_events::emit_task_created(&task, actor.as_deref());
                    }
                    let status = if outcome.created { 201 } else { 200 };
                    ok_json(status, json!({"data": task, "finding": outcome}))
                }
                Err(e) => map_lotar_error(e),
            };
        }
        match TaskService::create(&mut storage, req_create) {
            Ok(task) => {
                let actor = crate::utils::identity::resolve_current_user(Some(resolver.path.as_path()));
                crate::api_events::emit_task_created(&task, actor.as_deref());
                ok_json(201, json!({"data": task}))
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
        let mut tasks = try_response!(query_tasks(&params, &resolver));
        if let Some(config) = hub::primary_config() {
            for (id, task) in &mut tasks {
                task.url = config.task_url(id);
            }
        }
        let total = tasks.len();

        // Rows leave out description, comments and history (DEV-692): they
        // were ~90 % of the list and no list view shows them.
        let payload = match ids {
            Some(ids) => {
                let mut positions = std::collections::BTreeMap::new();
                let mut rows = Vec::new();
                for (index, (_, task)) in tasks.into_iter().enumerate() {
                    if ids.iter().any(|id| id.eq_ignore_ascii_case(&task.id)) {
                        positions.insert(task.id.clone(), index);
                        rows.push(crate::api_types::TaskListRow::from_task(task, with_history));
                    }
                }
                crate::api_types::TaskListResponse { total, limit: rows.len(), offset: 0, tasks: rows, positions }
            }
            None => {
                let (start, end) = crate::utils::pagination::slice_bounds(total, page.offset, page.limit);
                let rows =
                    tasks.into_iter().skip(start).take(end - start).map(|(_, task)| crate::api_types::TaskListRow::from_task(task, with_history)).collect();
                crate::api_types::TaskListResponse { total, limit: page.limit, offset: page.offset, tasks: rows, positions: Default::default() }
            }
        };

        ok_json(200, json!({"data": payload}))
    });

    // GET /api/tasks/values[?project=PREFIX]

    api_server.register_handler("GET", "/api/tasks/values", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let project = match req.query.get("project").map(|v| v.trim()).filter(|v| !v.is_empty()) {
            Some(name) => {
                let prefix = crate::utils::project::resolve_project_input(name, &resolver.path);
                if !resolver.path.join(&prefix).is_dir() {
                    return not_found(format!("Project '{name}' not found"));
                }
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

    // GET /api/sprints/list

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
        let tasks = try_response!(query_tasks(&params, &resolver));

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
                esc(&t.title.replace('\n', " ")),
                esc(&t.status.to_string()),
                esc(&t.priority.to_string()),
                esc(&t.task_type.to_string()),
                esc(&t.assignee.unwrap_or_default()),
                esc(&t.due_date.unwrap_or_default()),
                esc(&t.tags.join(";")),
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

    api_server.register_handler("GET", "/api/tasks/get", |req: &HttpRequest| {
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

    // GET /api/references/snippet?code=<path#x>

    api_server.register_handler("POST", "/api/tasks/attachments/upload", |req: &HttpRequest| {
        use base64::Engine;

        let payload: crate::api_types::AttachmentUploadRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.filename.trim().is_empty() {
            return bad_request("Missing filename".into());
        }
        if payload.content_base64.trim().is_empty() {
            return bad_request("Missing attachment content".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let base_config = try_response!(load_merged_config(&resolver));

        // Apply per-project overrides using the canonical ID prefix (final
        // numeric suffix split, so hyphenated prefixes like ABC-OPS resolve fully)
        let config = match crate::storage::TaskId::parse(payload.id.trim()) {
            Ok(parsed) => resolution::get_project_config(&base_config, &parsed.project, resolver.path.as_path()).unwrap_or(base_config),
            Err(_) => base_config,
        };

        // Enforce configured upload limit before decoding base64.
        match config.attachments_max_upload_mb {
            0 => return bad_request("Attachment uploads are disabled by configuration".to_string()),
            -1 => {}
            n if n > 0 => {
                // keep going; enforce after decoding
            }
            _ => {}
        }

        let bytes = match base64::engine::general_purpose::STANDARD.decode(payload.content_base64.trim()) {
            Ok(b) => b,
            Err(_) => return bad_request("Invalid base64 content".into()),
        };

        // Identity and mutation access resolve BEFORE any file bytes are written:
        // the ID must be canonical, exist exactly once, and be mutable from this
        // workspace (uploads attach a reference, which is a mutation). Nested,
        // unknown, or ambiguous targets must not leave orphaned upload files.
        let task_id = payload.id.trim();
        if let Err(err) = crate::storage::TaskId::parse(task_id) {
            return bad_request(format!("Invalid task ID: {err}"));
        }
        {
            let storage = crate::storage::manager::Storage::new(&resolver.path);
            // Typed precheck classification (DEV-58): a missing target is a
            // 404; malformed or ambiguous identifiers and cross-root targets
            // stay client errors, without message-string matching.
            let refusal = match storage.resolve_task_location(task_id) {
                Ok(location) if !location.is_in_root(&resolver.path) => Some(bad_request(format!(
                    "Task '{}' is stored in workspace tasks root {} and cannot be modified from {}; run the command inside that workspace",
                    location.full_id(),
                    location.root.display(),
                    resolver.path.display()
                ))),
                Ok(_) => None,
                Err(crate::storage::identity::TaskLookupError::NotFound(_)) => Some(not_found(format!("Task '{}' not found", task_id))),
                Err(err) => Some(bad_request(err.to_string())),
            };
            drop(storage);
            if let Some(response) = refusal {
                return response;
            }
        }

        match AttachmentService::upload_and_attach(resolver.path.as_path(), &config, task_id, &payload.filename, bytes) {
            Ok(upload) => {
                // The store guard has dropped: post-commit hooks are safe to run.
                // A no-op attach (already referenced; attached=false) changed
                // only the blob store, not the task, so it emits no task event.
                let mut storage = crate::storage::manager::Storage::new(&resolver.path);
                publish_reference_change(&mut storage, resolver.path.as_path(), &upload.attach);
                ok_json(
                    200,
                    json!({"data": crate::api_types::AttachmentUploadResponse {
                        stored_path: upload.stored,
                        attached: upload.attach.changed,
                        task: upload.attach.task,
                        metadata_removed: upload.metadata_removed,
                        warnings: upload.warnings,
                    }}),
                )
            }
            Err(crate::services::attachment_service::UploadFailure::Rejected(msg)) => bad_request(msg),
            Err(crate::services::attachment_service::UploadFailure::Store(msg)) => internal_error(msg),
            Err(crate::services::attachment_service::UploadFailure::Failed(e)) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/attachments/reorder {id, attachments: [stored names]}
    // The first image becomes the card cover (DEV-216).
    api_server.register_handler("POST", "/api/tasks/attachments/reorder", |req: &HttpRequest| {
        let payload: crate::api_types::AttachmentReorderRequest = try_response!(parse_body_or_empty(req));
        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match AttachmentService::reorder_attachments(&mut storage, payload.id.trim(), &payload.attachments) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": outcome.task}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/attachments/remove

    api_server.register_handler("POST", "/api/tasks/attachments/remove", |req: &HttpRequest| {
        let payload: crate::api_types::AttachmentRemoveRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.stored_path.trim().is_empty() {
            return bad_request("Missing attachment path".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let base_config = try_response!(load_merged_config(&resolver));

        let config = match crate::storage::TaskId::parse(payload.id.trim()) {
            Ok(parsed) => resolution::get_project_config(&base_config, &parsed.project, resolver.path.as_path()).unwrap_or(base_config),
            Err(_) => base_config,
        };
        let root = match AttachmentService::resolve_attachments_root(resolver.path.as_path(), &config) {
            // Store-root resolution failures are server-side (DEV-58).
            Ok(p) => p,
            Err(e) => return map_lotar_error(e),
        };

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let removed = {
            // Hold the cross-process store lock across detach + reference
            // re-check + blob deletion (store-lock -> task-lock order,
            // matching the upload path) so a pending upload can never
            // attach a blob this request is about to delete, and this
            // delete can never race another remover's re-check. The guard
            // drops with this block, after the LAST blob operation and
            // before any post-commit hook runs.
            let _store_guard = match AttachmentService::lock_store(&root) {
                Ok(guard) => guard,
                Err(e) => return map_lotar_error(e),
            };

            match AttachmentService::detach_managed_reference(&mut storage, &payload.id, &payload.stored_path) {
                Ok(outcome) => {
                    // Typed-membership gate before any blob cleanup (DEV-61):
                    // only a task that actually carried the managed attachment
                    // reference may trigger reclamation. A missing managed
                    // reference — including a same-named repository `file`
                    // entry — fails closed with the store untouched.
                    if !outcome.changed {
                        return bad_request(format!("Task '{}' does not reference attachment '{}'", payload.id, payload.stored_path));
                    }
                    let hash_tag = AttachmentService::extract_hash_tag(&payload.stored_path);
                    let still_referenced = match hash_tag.as_deref() {
                        Some(hash) => AttachmentService::is_hash_referenced(&storage, &root, hash),
                        None => false,
                    };

                    let mut deleted = false;
                    if !still_referenced {
                        if let Some(hash) = hash_tag.as_deref() {
                            deleted = AttachmentService::delete_all_by_hash(&root, hash) > 0;
                        } else if let Ok(path) = AttachmentService::resolve_attachment_path(&root, &payload.stored_path) {
                            deleted = std::fs::remove_file(path).is_ok();
                        }
                    }
                    Ok((outcome, still_referenced, deleted))
                }
                Err(e) => Err(e),
            }
        };
        // The store guard has dropped: post-commit hooks and the task event
        // are safe to run (the success path always changed the task).
        match removed {
            Ok((outcome, still_referenced, deleted)) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::AttachmentRemoveResponse { task: outcome.task, deleted, still_referenced }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/link/add

    api_server.register_handler("POST", "/api/tasks/references/link/add", |req: &HttpRequest| {
        let payload: crate::api_types::LinkReferenceAddRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.url.trim().is_empty() {
            return bad_request("Missing url".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::attach_link_reference(&mut storage, &payload.id, &payload.url) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::LinkReferenceAddResponse { task: outcome.task, added: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/link/remove

    api_server.register_handler("POST", "/api/tasks/references/link/remove", |req: &HttpRequest| {
        let payload: crate::api_types::LinkReferenceRemoveRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.url.trim().is_empty() {
            return bad_request("Missing url".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::detach_link_reference(&mut storage, &payload.id, &payload.url) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::LinkReferenceRemoveResponse { task: outcome.task, removed: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/code/add

    api_server.register_handler("POST", "/api/tasks/references/code/add", |req: &HttpRequest| {
        let payload: crate::api_types::CodeReferenceAddRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.code.trim().is_empty() {
            return bad_request("Missing code reference".into());
        }

        let resolver = try_response!(resolve_tasks_dir());
        let repo_root = match crate::utils::git::find_repo_root(&resolver.path) {
            Some(root) => root,
            None => return bad_request("Unable to locate git repository".into()),
        };

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::attach_code_reference(&mut storage, &repo_root, &payload.id, &payload.code) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::CodeReferenceAddResponse { task: outcome.task, added: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/code/remove

    api_server.register_handler("POST", "/api/tasks/references/code/remove", |req: &HttpRequest| {
        let payload: crate::api_types::CodeReferenceRemoveRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.code.trim().is_empty() {
            return bad_request("Missing code reference".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::detach_code_reference(&mut storage, &payload.id, &payload.code) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::CodeReferenceRemoveResponse { task: outcome.task, removed: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/file/add

    api_server.register_handler("POST", "/api/tasks/references/file/add", |req: &HttpRequest| {
        let payload: crate::api_types::FileReferenceAddRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.path.trim().is_empty() {
            return bad_request("Missing file path".into());
        }

        let resolver = try_response!(resolve_tasks_dir());
        let repo_root = match crate::utils::git::find_repo_root(&resolver.path) {
            Some(root) => root,
            None => return bad_request("Unable to locate git repository".into()),
        };

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::attach_file_reference(&mut storage, &repo_root, &payload.id, &payload.path) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::FileReferenceAddResponse { task: outcome.task, added: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/file/remove

    api_server.register_handler("POST", "/api/tasks/references/file/remove", |req: &HttpRequest| {
        let payload: crate::api_types::FileReferenceRemoveRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.path.trim().is_empty() {
            return bad_request("Missing file path".into());
        }

        let resolver = try_response!(resolve_tasks_dir());
        let repo_root = match crate::utils::git::find_repo_root(&resolver.path) {
            Some(root) => root,
            None => return bad_request("Unable to locate git repository".into()),
        };

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::detach_file_reference(&mut storage, &repo_root, &payload.id, &payload.path) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::FileReferenceRemoveResponse { task: outcome.task, removed: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/add

    api_server.register_handler("POST", "/api/tasks/references/add", |req: &HttpRequest| {
        let payload: crate::api_types::GenericReferenceAddRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.kind.trim().is_empty() {
            return bad_request("Missing reference kind".into());
        }
        if payload.value.trim().is_empty() {
            return bad_request("Missing reference value".into());
        }

        let kind = payload.kind.trim().to_ascii_lowercase();
        if kind != "jira" && kind != "github" {
            return bad_request("Reference kind must be jira or github".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::attach_platform_reference(&mut storage, &payload.id, &kind, &payload.value) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::GenericReferenceAddResponse { task: outcome.task, added: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/remove

    api_server.register_handler("POST", "/api/tasks/references/remove", |req: &HttpRequest| {
        let payload: crate::api_types::GenericReferenceRemoveRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.kind.trim().is_empty() {
            return bad_request("Missing reference kind".into());
        }
        if payload.value.trim().is_empty() {
            return bad_request("Missing reference value".into());
        }

        let kind = payload.kind.trim().to_ascii_lowercase();
        if kind != "jira" && kind != "github" {
            return bad_request("Reference kind must be jira or github".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::detach_platform_reference(&mut storage, &payload.id, &kind, &payload.value) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::GenericReferenceRemoveResponse { task: outcome.task, removed: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // GET /api/tasks/suggest?q=TEXT[&project=PREFIX][&limit=N]

    api_server.register_handler("GET", "/api/tasks/suggest", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let storage = read_storage(&resolver);
        let q = req.query.get("q").cloned().unwrap_or_default();
        let project = req.query.get("project").cloned();
        let limit: usize = req.query.get("limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(20);
        let tasks = if let Some(hub) = hub::unscoped() {
            let hub = hub.as_ref();
            let tasks = hub.roots().flat_map(|root| {
                let storage = crate::storage::manager::Storage::open_read_only(root);
                TaskService::list(&storage, &crate::api_types::TaskListFilter::default()).into_iter().filter(move |(id, _)| hub.owns_task(root, id))
            });
            TaskService::rank_suggestions(tasks, &q, limit)
        } else {
            TaskService::suggest(&storage, &q, project, limit)
        };
        let list = tasks.into_iter().map(|(id, t)| json!({"id": id, "title": t.title})).collect::<Vec<_>>();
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
        let patch = match parse_task_update_body(&body) {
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
        match TaskService::update_with_receipt(
            &mut storage,
            &id,
            patch,
            crate::services::task_service::TaskUpdateContext { expected_modified, emit_api_event: true, ..Default::default() },
        ) {
            Ok(receipt) => task_change_response(receipt),
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/status { id, status }

    api_server.register_handler("POST", "/api/tasks/status", |req: &HttpRequest| {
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

    // POST /api/tasks/comment { id, text, report? }

    api_server.register_handler("POST", "/api/tasks/comment", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let body: serde_json::Value = match parse_body_or_empty(req) {
            Ok(body) => body,
            Err(response) => return response,
        };
        let id = match body.get("id").and_then(|v| v.as_str()) {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => return bad_request("Missing id".into()),
        };
        // Blank comments are refused, as comment/update does (DEV-276);
        // `question` asks and `answer` answers (DEV-488).
        let request = match crate::services::task_questions::CommentRequest::from_json(&body) {
            Ok(request) => request,
            Err(message) => return bad_request(message),
        };
        let added = match TaskService::add_comment_request(&mut storage, &id, request) {
            Ok(added) => added,
            // Typed classification (DEV-58): malformed IDs and tombstone
            // refusals stay 400s; storage/serialization faults are 500s.
            Err(err) => return map_lotar_error(err),
        };
        let skipped = added.identical_open.is_some();
        if !skipped {
            let actor = crate::utils::identity::resolve_current_user(Some(resolver.path.as_path()));
            crate::api_events::emit_task_updated(&added.dto, actor.as_deref());
        }
        let response = crate::api_types::TaskCommentResponse { data: added.dto, skipped, open_question: added.identical_open };
        json_response(200, &response).unwrap_or_else(json_serialize_error)
    });

    // POST /api/tasks/comment/update { id, index, text }

    api_server.register_handler("POST", "/api/tasks/comment/update", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let body: serde_json::Value = match parse_body_or_empty(req) {
            Ok(body) => body,
            Err(response) => return response,
        };
        let id = match body.get("id").and_then(|v| v.as_str()) {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => return bad_request("Missing id".into()),
        };
        let index = match body.get("index").and_then(|v| v.as_u64()) {
            Some(i) => i as usize,
            None => return bad_request("Missing index".into()),
        };
        let text_raw = match body.get("text").and_then(|v| v.as_str()) {
            Some(s) => s,
            None => return bad_request("Missing text".into()),
        };
        let trimmed = text_raw.trim();
        if trimmed.is_empty() {
            return bad_request("Missing text".into());
        }
        let receipt = match TaskService::update_comment_with_receipt(&mut storage, &id, index, trimmed) {
            Ok(receipt) => receipt,
            // Typed classification (DEV-58): malformed IDs, bad indices,
            // and tombstone refusals stay 400s; storage faults are 500s.
            Err(err) => return map_lotar_error(err),
        };
        if receipt.changed {
            let actor = crate::utils::identity::resolve_current_user(Some(resolver.path.as_path()));
            crate::api_events::emit_task_updated(&receipt.dto, actor.as_deref());
        }
        ok_json(200, json!({"data": receipt.dto}))
    });

    // POST /api/tasks/comment/delete { id, index } and
    // POST /api/tasks/comment/restore { id, index } (DEV-809): soft delete,
    // kept in the file and history; a deleted question is withdrawn.

    for (path, delete) in [("/api/tasks/comment/delete", true), ("/api/tasks/comment/restore", false)] {
        api_server.register_handler("POST", path, move |req: &HttpRequest| {
            let resolver = try_response!(resolve_tasks_dir());
            let mut storage = crate::storage::manager::Storage::new(&resolver.path);
            let body: serde_json::Value = match parse_body_or_empty(req) {
                Ok(body) => body,
                Err(response) => return response,
            };
            let id = match body.get("id").and_then(|v| v.as_str()) {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => return bad_request("Missing id".into()),
            };
            let Some(index) = body.get("index").and_then(|v| v.as_u64()).and_then(|i| usize::try_from(i).ok()) else {
                return bad_request("Missing index".into());
            };
            let result = if delete {
                TaskService::delete_comment_with_receipt(&mut storage, &id, index)
            } else {
                TaskService::restore_comment_with_receipt(&mut storage, &id, index)
            };
            let receipt = match result {
                Ok(receipt) => receipt,
                Err(err) => return map_lotar_error(err),
            };
            if receipt.changed {
                let actor = crate::utils::identity::resolve_current_user(Some(resolver.path.as_path()));
                crate::api_events::emit_task_updated(&receipt.dto, actor.as_deref());
            }
            ok_json(200, json!({"data": receipt.dto}))
        });
    }

    // POST /api/tasks/delete {id, hard?=false}

    api_server.register_handler("POST", "/api/tasks/delete", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let payload: crate::api_types::TaskDeleteRequest = try_response!(parse_body_or_empty(req));
        if payload.id.trim().is_empty() {
            return bad_request("Missing id".into());
        }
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
            // Emit the CANONICAL id: a padded request alias (TP-001) must not
            // leak into UI event streams as a stale identity. Soft and hard
            // deletion both surface as task_deleted; the tombstone state and
            // the physical file removal are distinguished by the response.
            let canonical_id = crate::storage::TaskId::parse(payload.id.trim()).map(|parsed| parsed.canonical()).unwrap_or_else(|_| payload.id.clone());
            let actor = crate::utils::identity::resolve_current_user(None);
            crate::api_events::emit_task_deleted(&canonical_id, actor.as_deref());
        }
        ok_json(200, json!({"data": outcome}))
    });

    // POST /api/tasks/restore {id}[?project=PREFIX]

    api_server.register_handler("POST", "/api/tasks/restore", |req: &HttpRequest| {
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
            let body: serde_json::Value = match parse_body_or_empty(req) {
                Ok(body) => body,
                Err(response) => return response,
            };
            let id = match body.get("id").and_then(|v| v.as_str()) {
                Some(s) if !s.trim().is_empty() => s.trim().to_string(),
                _ => return bad_request("Missing id".into()),
            };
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

    // GET /api/config/show

    api_server.register_handler("GET", "/api/tasks/history", |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.is_empty() => v.clone(),
            _ => return bad_request("Missing id".into()),
        };
        let (repo_root, tasks_rel) = try_response!(resolve_repo_tasks_paths());
        // An old ID of a moved task shows the task's whole history (DEV-183).
        let tasks_abs = repo_root.join(&tasks_rel);
        let id = crate::storage::moves::current_id(&tasks_abs, &id);
        // Derive project and numeric from the canonical ID parse
        let parsed = match crate::storage::TaskId::parse(&id) {
            Ok(parsed) => parsed,
            Err(_) => return bad_request("Invalid task id".into()),
        };
        let file_rel = task_file_rel(&repo_root, &tasks_rel, &parsed);
        let mut commits = match crate::services::audit_service::AuditService::list_commits_for_task(&repo_root, &tasks_abs, &file_rel) {
            Ok(v) => v,
            Err(e) => return internal_error(e),
        };
        // A task that neither exists nor ever had history is unknown
        // (DEV-276); a removed task keeps its git history.
        if commits.is_empty() && parsed.locate(&tasks_abs).is_empty() {
            return not_found(format!("Task '{id}' not found"));
        }
        if let Some(limit_s) = req.query.get("limit")
            && let Ok(limit) = limit_s.parse::<usize>()
            && commits.len() > limit
        {
            commits.truncate(limit);
        }
        ok_json(200, json!({"data": commits}))
    });

    // Activity endpoints
    // GET /api/activity/feed[?since=ISO][&until=ISO][&project=PREFIX][&limit=N]

    // GET /api/tasks/timeline?id=ID[&threads=true] -> changes, comments, commits and agent jobs (DEV-518)

    api_server.register_handler("GET", "/api/tasks/timeline", |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.is_empty() => v.clone(),
            _ => return bad_request("Missing id".into()),
        };
        let threads = match req.query.get("threads").map(|s| s.as_str()) {
            None | Some("false") => false,
            Some("true") => true,
            Some(other) => return bad_request(format!("Invalid threads value: '{other}' (expected true or false)")),
        };
        let resolver = try_response!(resolve_tasks_dir());
        let project = req.query.get("project").map(|s| s.as_str());
        match crate::services::task_timeline::TaskTimelineService::build(&resolver.path, &id, project, threads) {
            Ok(timeline) => ok_json(200, json!({"data": timeline})),
            Err(e) => map_lotar_error(e),
        }
    });

    api_server.register_handler("GET", "/api/tasks/commit_diff", |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.is_empty() => v.clone(),
            _ => return bad_request("Missing id".into()),
        };
        let commit = match req.query.get("commit") {
            Some(v) if !v.is_empty() => v.clone(),
            _ => return bad_request("Missing commit".into()),
        };
        let (repo_root, tasks_rel) = try_response!(resolve_repo_tasks_paths());
        let tasks_abs = repo_root.join(&tasks_rel);
        let id = crate::storage::moves::current_id(&tasks_abs, &id);
        let parsed = match crate::storage::TaskId::parse(&id) {
            Ok(parsed) => parsed,
            Err(_) => return bad_request("Invalid task id".into()),
        };
        let file_rel = task_file_rel(&repo_root, &tasks_rel, &parsed);
        let commits = crate::services::audit_service::AuditService::list_commits_for_task(&repo_root, &tasks_abs, &file_rel).unwrap_or_default();
        let at_commit = crate::services::audit_service::AuditService::path_at_commit(&commits, &commit, &file_rel);
        match crate::services::audit_service::AuditService::show_file_diff(&repo_root, &commit, at_commit) {
            Ok(diff) => ok_json(200, json!({"data": diff})),
            // A commit git does not know is the caller's mistake (DEV-276).
            Err(e) if e.contains("bad revision") || e.contains("unknown revision") || e.contains("Invalid commit reference") || e.contains("bad object") => {
                bad_request(e)
            }
            Err(e) => internal_error(e),
        }
    });
}

fn parse_string_field(body: &serde_json::Value, key: &str) -> Result<Option<String>, String> {
    match body.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("Invalid {} payload", key)),
    }
}

fn parse_clearable_string_field(body: &serde_json::Value, keys: &[&str]) -> Result<Option<String>, String> {
    for key in keys {
        match body.get(*key) {
            None => continue,
            Some(serde_json::Value::Null) => return Ok(Some(String::new())),
            Some(serde_json::Value::String(s)) => return Ok(Some(s.clone())),
            Some(_) => return Err(format!("Invalid {} payload", key)),
        }
    }
    Ok(None)
}

fn parse_string_list_field(body: &serde_json::Value, key: &str) -> Result<Option<Vec<String>>, String> {
    match body.get(key) {
        None => Ok(None),
        Some(serde_json::Value::Null) => Ok(Some(Vec::new())),
        Some(serde_json::Value::Array(items)) => {
            let mut collected = Vec::with_capacity(items.len());
            for item in items {
                match item.as_str() {
                    Some(s) => collected.push(s.to_string()),
                    None => return Err(format!("Invalid {} payload", key)),
                }
            }
            Ok(Some(collected))
        }
        Some(_) => Err(format!("Invalid {} payload", key)),
    }
}

fn parse_sprints_field(body: &serde_json::Value) -> Result<Option<Vec<u32>>, String> {
    parse_id_list_field(body, "sprints")
}

fn parse_releases_field(body: &serde_json::Value) -> Result<Option<Vec<u32>>, String> {
    parse_id_list_field(body, "releases")
}

/// A list of positive numeric ids (`sprints`, `releases`); null clears.
fn parse_id_list_field(body: &serde_json::Value, key: &str) -> Result<Option<Vec<u32>>, String> {
    let invalid = || format!("{key} must be an array of positive integers");
    match body.get(key) {
        None => Ok(None),
        Some(serde_json::Value::Null) => Ok(Some(Vec::new())),
        Some(serde_json::Value::Array(items)) => {
            let mut collected = Vec::with_capacity(items.len());
            for item in items {
                let id = item.as_u64().and_then(|v| u32::try_from(v).ok()).ok_or_else(invalid)?;
                if id == 0 {
                    return Err(invalid());
                }
                collected.push(id);
            }
            Ok(Some(collected))
        }
        Some(_) => Err(invalid()),
    }
}

fn parse_relationships_field(body: &serde_json::Value, key: &str) -> Result<Option<crate::types::TaskRelationships>, String> {
    match body.get(key) {
        None => Ok(None),
        Some(serde_json::Value::Null) => Ok(Some(crate::types::TaskRelationships::default())),
        Some(value) => match serde_json::from_value::<crate::types::TaskRelationships>(value.clone()) {
            Ok(rel) => Ok(Some(rel)),
            Err(e) => Err(format!("Invalid relationships payload: {}", e)),
        },
    }
}

fn parse_custom_fields_body(body: &serde_json::Value) -> Result<Option<crate::types::CustomFields>, String> {
    let mut merged: Option<crate::types::CustomFields> = None;

    if let Some(fields) = body.get("fields")
        && !fields.is_null()
    {
        let entries = parse_legacy_fields(fields)?;
        let mut map = crate::types::CustomFields::new();
        for (key, value) in entries {
            map.insert(key, crate::types::custom_value_string(value));
        }
        merged = Some(map);
    }

    match body.get("custom_fields") {
        None | Some(serde_json::Value::Null) => {}
        Some(serde_json::Value::Object(obj)) => {
            let map = merged.unwrap_or_default();
            let mut map = map;
            for (key, value) in obj {
                map.insert(key.clone(), crate::types::custom_value_from_json(value));
            }
            merged = Some(map);
        }
        Some(_) => return Err("custom_fields must be an object".into()),
    }

    Ok(merged)
}

fn parse_legacy_fields(fields: &serde_json::Value) -> Result<Vec<(String, String)>, String> {
    match fields {
        serde_json::Value::Null => Ok(Vec::new()),
        serde_json::Value::Object(map) => Ok(map.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or(&v.to_string()).to_string())).collect()),
        serde_json::Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item.as_str() {
                    Some(entry) => match entry.split_once('=') {
                        Some((k, v)) => out.push((k.trim().to_string(), v.trim().to_string())),
                        None => {
                            return Err(format!("Invalid key=value entry: {}", entry));
                        }
                    },
                    None => {
                        return Err("fields entries must be key=value strings".to_string());
                    }
                }
            }
            Ok(out)
        }
        _ => Err("fields must be an object or an array of key=value strings".to_string()),
    }
}

fn parse_task_create_body(body: &serde_json::Value, req: &HttpRequest) -> Result<crate::api_types::TaskCreate, String> {
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing required field: title".to_string())?;

    let project = body.get("project").and_then(|v| v.as_str()).map(|s| s.to_string()).or_else(|| req.query.get("project").cloned());

    Ok(crate::api_types::TaskCreate {
        title,
        project,
        status: parse_string_field(body, "status")?,
        priority: parse_string_field(body, "priority")?,
        task_type: parse_string_field(body, "task_type")?.or(parse_string_field(body, "type")?),
        reporter: parse_string_field(body, "reporter")?,
        assignee: parse_string_field(body, "assignee")?,
        due_date: parse_string_field(body, "due_date")?.or(parse_string_field(body, "due")?),
        effort: parse_string_field(body, "effort")?,
        description: parse_string_field(body, "description")?,
        tags: parse_string_list_field(body, "tags")?.unwrap_or_default(),
        acceptance_criteria: parse_string_list_field(body, "acceptance_criteria")?.unwrap_or_default(),
        relationships: match parse_relationships_field(body, "relationships")? {
            None => None,
            Some(rel) if rel.is_empty() => None,
            Some(rel) => Some(rel),
        },
        custom_fields: parse_custom_fields_body(body)?,
        sprints: parse_sprints_field(body)?.unwrap_or_default(),
        releases: parse_releases_field(body)?.unwrap_or_default(),
    })
}

/// Keys `/api/tasks/update` understands; anything else (a typo such as
/// `tittle`) is a 400 instead of a silent no-op (DEV-276).
const TASK_UPDATE_KEYS: &[&str] = &[
    "id",
    "title",
    "status",
    "priority",
    "task_type",
    "type",
    "reporter",
    "assignee",
    "due_date",
    "due",
    "effort",
    "description",
    "tags",
    "acceptance_criteria",
    "relationships",
    "custom_fields",
    "fields",
    "sprints",
    "releases",
    "expected_modified",
];

fn parse_task_update_body(body: &serde_json::Value) -> Result<crate::api_types::TaskUpdate, String> {
    if let Some(map) = body.as_object()
        && let Some(unknown) = map.keys().find(|key| !TASK_UPDATE_KEYS.contains(&key.as_str()))
    {
        return Err(format!("Unknown field '{unknown}'. Fields: {}", TASK_UPDATE_KEYS[1..].join(", ")));
    }
    Ok(crate::api_types::TaskUpdate {
        title: parse_string_field(body, "title")?,
        status: parse_string_field(body, "status")?,
        priority: parse_string_field(body, "priority")?,
        task_type: parse_string_field(body, "task_type")?.or(parse_string_field(body, "type")?),
        reporter: parse_clearable_string_field(body, &["reporter"])?,
        assignee: parse_clearable_string_field(body, &["assignee"])?,
        due_date: parse_clearable_string_field(body, &["due_date", "due"])?,
        effort: parse_clearable_string_field(body, &["effort"])?,
        description: parse_clearable_string_field(body, &["description"])?,
        tags: parse_string_list_field(body, "tags")?,
        acceptance_criteria: parse_string_list_field(body, "acceptance_criteria")?,
        relationships: parse_relationships_field(body, "relationships")?,
        custom_fields: match body.get("custom_fields") {
            None => parse_custom_fields_body(body)?,
            Some(serde_json::Value::Null) => Some(crate::types::CustomFields::new()),
            Some(serde_json::Value::Object(obj)) => {
                let mut map = crate::types::CustomFields::new();
                for (key, value) in obj {
                    map.insert(key.clone(), crate::types::custom_value_from_json(value));
                }
                Some(map)
            }
            Some(_) => return Err("custom_fields must be an object or null".into()),
        },
        sprints: parse_sprints_field(body)?,
        releases: parse_releases_field(body)?,
    })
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

/// Resolve each workspace's filters before sorting and paginating the combined result.
fn query_tasks(
    params: &std::collections::HashMap<String, String>,
    resolver: &TasksDirectoryResolver,
) -> Result<Vec<(String, crate::api_types::TaskDTO)>, HttpResponse> {
    use crate::services::task_list::{TaskQueryInput, run};
    let input = TaskQueryInput::from_params(params).map_err(|err| bad_request(err.to_string()))?;
    let now = Timestamp::now();
    let Some(hub) = hub::unscoped() else {
        let config = load_merged_config(resolver)?;
        let query = input.resolve(&config, &resolver.path).map_err(|err| bad_request(err.to_string()))?;
        return Ok(run(&read_storage(resolver), &query, now));
    };
    let mut tasks = Vec::new();
    let mut order = None;
    let mut first_error = None;
    for root in hub.roots() {
        let resolver = hub::resolver(root.to_path_buf());
        let config = load_merged_config(&resolver)?;
        match input.clone().resolve(&config, root) {
            Ok(query) => {
                tasks.extend(run(&read_storage(&resolver), &query, now).into_iter().filter(|(id, _)| hub.owns_task(root, id)));
                order.get_or_insert(query);
            }
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }
    if let Some(order) = order {
        order.order_results(&mut tasks);
        Ok(tasks)
    } else {
        Err(bad_request(first_error.map_or_else(|| "No served folders".into(), |err| err.to_string())))
    }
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
