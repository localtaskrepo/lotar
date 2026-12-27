use super::*;
use jiff::Timestamp;

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_read("/api/sprints/backlog/order", &["folder", "project"], |req: &HttpRequest| {
        let mut response = crate::api_types::TaskOrderResponse { status: "ok".to_string(), tasks: Vec::new(), changed: false, sprint_id: None };
        let hub = hub::unscoped();
        for (resolver, _) in try_response!(hub::record_folders(req)) {
            let root = resolver.path;
            match crate::services::task_order::get_order(&crate::storage::manager::Storage { root_path: root.clone() }, None) {
                Ok(order) => response.tasks.extend(order.tasks.into_iter().filter(|id| hub.as_ref().is_none_or(|hub| hub.owns_task(&root, id)))),
                Err(error) => return map_lotar_error(error),
            }
        }
        ok_json(200, json!({"data": response}))
    });
    api_server.register_handler("POST", "/api/sprints/order", |req: &HttpRequest| {
        let body: crate::api_types::TaskOrderRequest = try_response!(parse_body(req));
        let resolver = try_response!(resolve_tasks_dir());
        let storage = crate::storage::manager::Storage { root_path: resolver.path };
        match crate::services::task_order::reorder(&storage, &body) {
            Ok(response) => ok_json(200, json!({"data": response})),
            Err(error) => map_lotar_error(error),
        }
    });
    api_server.register_read("/api/sprints/list", &["project", "folder", "limit", "offset", "page_size", "per_page"], |req: &HttpRequest| {
        let page = match crate::utils::pagination::parse_page(&req.query, 200, 500) {
            Ok(v) => v,
            Err(msg) => return bad_request(msg),
        };

        let now = Timestamp::now();
        let mut sprints: Vec<SprintListItem> = Vec::new();
        let mut folders = hub::served_projects();
        let mut missing = sprint_integrity::MissingSprintReport::default();
        for (resolver, folder) in try_response!(hub::record_folders(req)) {
            let Some(storage) = crate::storage::manager::Storage::try_open(&resolver.path) else {
                continue;
            };
            let records = match SprintService::list(&storage) {
                Ok(records) => records,
                Err(err) => return internal_error(format!("Failed to load sprints: {}", err)),
            };
            let mut items: Vec<SprintListItem> =
                records.iter().map(|record| SprintListItem { folder: folder.clone(), ..sprint_record_to_list_item(record, now) }).collect();
            items.sort_by_key(|item| item.id);
            sprints.extend(items);

            let report = sprint_integrity::detect_missing_sprints(&storage, &records);
            if let Some(served) = folders.iter_mut().find(|served| Some(&served.folder) == folder.as_ref()) {
                served.missing_sprints.clone_from(&report.missing_sprints);
            }
            missing.add(report);
        }

        let total = sprints.len();
        let (start, end) = crate::utils::pagination::slice_bounds(total, page.offset, page.limit);
        let page_sprints = sprints[start..end].to_vec();

        let integrity = sprint_integrity::IntegrityCheck::unchanged(missing);
        let payload = SprintListResponse {
            status: "ok".to_string(),
            total,
            count: page_sprints.len(),
            limit: page.limit,
            offset: page.offset,
            sprints: page_sprints,
            missing_sprints: integrity.after.missing_sprints.clone(),
            integrity: integrity.diagnostics(),
            folders,
        };

        ok_json(200, json!({"data": payload}))
    });

    // POST /api/sprints/create

    api_server.register_handler("POST", "/api/sprints/create", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);

        let body: SprintCreateRequest = try_response!(parse_body(req));

        let resolved_config = try_response!(load_merged_config(&resolver));

        let sprint = sprint_from_create_request(&body);
        let defaults = if body.skip_defaults { None } else { Some(&resolved_config.sprint_defaults) };

        let outcome = match SprintService::create(&mut storage, sprint, defaults) {
            Ok(outcome) => outcome,
            // Typed classification (DEV-58): storage faults are 500s.
            Err(err) => return map_lotar_error(err),
        };

        let response = SprintCreateResponse {
            status: "ok".to_string(),
            sprint: SprintListItem { folder: hub::request_folder(), ..sprint_record_to_list_item(&outcome.record, Timestamp::now()) },
            warnings: outcome.warnings.iter().map(|warning| warning.message().to_string()).collect(),
            applied_defaults: outcome.applied_defaults.clone(),
        };

        ok_json(200, json!({"data": response}))
    });

    // POST /api/sprints/add

    api_server.register_handler("POST", "/api/sprints/add", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let mut records = match SprintService::list(&storage) {
            Ok(records) => records,
            Err(err) => {
                return internal_error(format!("Failed to load sprints: {}", err));
            }
        };

        let body: SprintAssignmentRequest = try_response!(parse_body(req));

        let tasks = try_response!(assignment_tasks(&body, &storage, &resolver));
        if body.cleanup_missing
            && let Err(error) = sprint_assignment::ensure_assignable(&storage, &tasks)
        {
            return map_lotar_error(error);
        }
        let integrity = try_response!(sprint_integrity_check(&mut storage, &mut records, body.cleanup_missing, None));

        let sprint_reference = body.sprint.as_ref().map(|selector| selector.as_reference());
        let outcome =
            match sprint_assignment::assign_tasks(&mut storage, &mut records, &tasks, sprint_reference.as_deref(), body.allow_closed, body.force_single) {
                Ok(outcome) => outcome,
                Err(error) => return map_lotar_error(error),
            };

        let messages: Vec<String> = outcome.replaced.iter().filter_map(|info| info.describe()).collect();
        let replaced_payload: Vec<crate::api_types::SprintReassignment> = outcome
            .replaced
            .iter()
            .map(|info| crate::api_types::SprintReassignment { task_id: info.task_id.clone(), previous: info.previous.clone() })
            .collect();

        let response = SprintAssignmentResponse {
            status: "ok".to_string(),
            action: outcome.action.as_str().to_string(),
            sprint_id: outcome.sprint_id,
            sprint_label: outcome.sprint_label,
            modified: outcome.modified,
            unchanged: outcome.unchanged,
            replaced: replaced_payload,
            messages,
            integrity: integrity.diagnostics(),
        };
        ok_json(200, json!({"data": response}))
    });

    // POST /api/sprints/remove

    api_server.register_handler("POST", "/api/sprints/remove", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let mut records = match SprintService::list(&storage) {
            Ok(records) => records,
            Err(err) => {
                return internal_error(format!("Failed to load sprints: {}", err));
            }
        };

        let body: SprintAssignmentRequest = try_response!(parse_body(req));

        // Before the cleanup writes: a refused query changes nothing.
        let tasks = try_response!(assignment_tasks(&body, &storage, &resolver));
        let integrity = try_response!(sprint_integrity_check(&mut storage, &mut records, body.cleanup_missing, None));

        let sprint_reference = body.sprint.as_ref().map(|selector| selector.as_reference());
        let outcome = match sprint_assignment::remove_tasks(&mut storage, &mut records, &tasks, sprint_reference.as_deref()) {
            Ok(outcome) => outcome,
            Err(error) => return map_lotar_error(error),
        };

        let messages: Vec<String> = outcome.replaced.iter().filter_map(|info| info.describe()).collect();
        let replaced_payload: Vec<crate::api_types::SprintReassignment> = outcome
            .replaced
            .iter()
            .map(|info| crate::api_types::SprintReassignment { task_id: info.task_id.clone(), previous: info.previous.clone() })
            .collect();

        let response = SprintAssignmentResponse {
            status: "ok".to_string(),
            action: outcome.action.as_str().to_string(),
            sprint_id: outcome.sprint_id,
            sprint_label: outcome.sprint_label,
            modified: outcome.modified,
            unchanged: outcome.unchanged,
            replaced: replaced_payload,
            messages,
            integrity: integrity.diagnostics(),
        };
        ok_json(200, json!({"data": response}))
    });

    // POST /api/sprints/delete

    api_server.register_handler("POST", "/api/sprints/delete", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);

        let body: SprintDeleteRequest = try_response!(parse_body(req));
        // Unknown sprints are 404s, storage faults 500s (DEV-58).
        match SprintService::delete_with_cleanup(&mut storage, body.sprint, body.cleanup_missing) {
            Ok(response) => ok_json(200, json!({"data": response})),
            Err(err) => map_lotar_error(err),
        }
    });

    // GET /api/sprints/backlog

    api_server.register_handler("GET", "/api/sprints/backlog", |req: &HttpRequest| {
        let limit = try_response!(query_limit(req, None)).unwrap_or(20);
        let resolver = try_response!(resolve_tasks_dir());

        let mut missing = sprint_integrity::MissingSprintReport::default();
        let mut opened = false;
        for (folder, _) in try_response!(hub::record_folders(req)) {
            // A GET never writes task files (DEV-254): any site can trigger a
            // cross-origin GET, so `cleanup_missing` is ignored here. Cleanup
            // stays available on the POST sprint endpoints and MCP.
            let Some(storage) = crate::storage::manager::Storage::try_open(&folder.path) else {
                continue;
            };
            opened = true;
            match SprintService::list(&storage) {
                Ok(records) => missing.add(sprint_integrity::detect_missing_sprints(&storage, &records)),
                Err(err) => return internal_error(format!("Failed to load sprints: {}", err)),
            }
        }
        if !opened {
            let payload =
                SprintBacklogResponse { status: "ok".to_string(), count: 0, truncated: false, tasks: Vec::new(), missing_sprints: Vec::new(), integrity: None };
            return ok_json(200, json!({"data": payload}));
        }
        let integrity = sprint_integrity::IntegrityCheck::unchanged(missing);

        // The shared task query (DEV-236): the /api/tasks/list parameters
        // (including query); `tag` is accepted for `tags`.
        let mut params = req.query.clone();
        for transport in ["limit", "cleanup_missing", "cursor", "offset", "folder"] {
            params.remove(transport);
        }
        if let Some(tag) = params.remove("tag") {
            params.entry("tags".to_string()).or_insert(tag);
        }
        let input = match crate::services::task_list::TaskQueryInput::from_params(&params) {
            Ok(input) => input,
            Err(e) => return bad_request(e.to_string()),
        };
        // The manual order is each folder's own: on a hub one folder follows the other.
        let manual_order = input.sort_by.is_none();
        let (mut tasks, order) = try_response!(tasks::query_folders(&input, &resolver, |storage, query, _| {
            sprint_assignment::backlog_tasks(storage, query, manual_order).map_err(|err| bad_request(err.to_string()))
        }));
        if let Some(order) = order.filter(|_| !manual_order) {
            order.order_results(&mut tasks);
        }
        let result = sprint_assignment::SprintBacklogResult::first(tasks, limit);

        let tasks: Vec<SprintBacklogItem> = result
            .entries
            .into_iter()
            .map(|entry| SprintBacklogItem {
                id: entry.id,
                title: entry.title,
                status: entry.status,
                priority: entry.priority,
                assignee: entry.assignee,
                due_date: entry.due_date,
                tags: entry.tags,
            })
            .collect();

        let payload = SprintBacklogResponse {
            status: "ok".to_string(),
            count: tasks.len(),
            truncated: result.truncated,
            tasks,
            missing_sprints: integrity.after.missing_sprints.clone(),
            integrity: integrity.diagnostics(),
        };

        ok_json(200, json!({"data": payload}))
    });

    // GET /api/sprints/summary

    api_server.register_read("/api/sprints/summary", &["sprint", "folder", "project"], |req: &HttpRequest| {
        let sprint_id = match req.query.get("sprint").and_then(|value| value.parse::<u32>().ok()) {
            Some(id) if id > 0 => id,
            _ => {
                return bad_request("Query parameter 'sprint' must be a positive integer".to_string());
            }
        };

        let holds = |root: &std::path::Path| SprintService::get(&crate::storage::manager::Storage { root_path: root.to_path_buf() }, sprint_id).is_ok();
        let (resolver, _) = try_response!(hub::record_folder(req, holds));

        let storage = crate::storage::manager::Storage::new(&resolver.path);

        let record = match SprintService::get(&storage, sprint_id) {
            Ok(record) => record,
            // Typed classification (DEV-58): unknown sprints are 404s;
            // storage faults are 500s.
            Err(err) => return map_lotar_error(err),
        };

        // The done lookup skips a config it cannot read, so report that here.
        try_response!(load_merged_config(&resolver));

        let summary = compute_sprint_summary(&storage, &record, Timestamp::now());
        ok_json(200, json!({"data": summary.payload}))
    });

    // GET /api/sprints/burndown

    api_server.register_read("/api/sprints/burndown", &["sprint", "folder", "project"], |req: &HttpRequest| {
        let sprint_id = match req.query.get("sprint").and_then(|value| value.parse::<u32>().ok()) {
            Some(id) if id > 0 => id,
            _ => {
                return bad_request("Query parameter 'sprint' must be a positive integer".to_string());
            }
        };

        let holds = |root: &std::path::Path| SprintService::get(&crate::storage::manager::Storage { root_path: root.to_path_buf() }, sprint_id).is_ok();
        let (resolver, _) = try_response!(hub::record_folder(req, holds));

        let storage = crate::storage::manager::Storage::new(&resolver.path);

        let record = match SprintService::get(&storage, sprint_id) {
            Ok(record) => record,
            // Typed classification (DEV-58): unknown sprints are 404s;
            // storage faults are 500s.
            Err(err) => return map_lotar_error(err),
        };

        // The done lookup skips a config it cannot read, so report that here.
        try_response!(load_merged_config(&resolver));

        let context = match compute_sprint_burndown(&storage, &record, Timestamp::now()) {
            Ok(ctx) => ctx,
            Err(msg) => return bad_request(msg),
        };

        ok_json(200, json!({"data": context.payload}))
    });

    // POST /api/sprints/update

    api_server.register_handler("POST", "/api/sprints/update", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);

        let body: SprintUpdateRequest = try_response!(parse_body(req));

        if body.sprint == 0 {
            return bad_request("Sprint identifier must be provided".to_string());
        }

        let patch = sprint_patch_from_request(&body);

        let outcome = match SprintService::update_with_patch(&mut storage, body.sprint, &patch) {
            Ok(outcome) => outcome,
            // Typed classification (DEV-58): unknown sprints are 404s;
            // storage faults are 500s.
            Err(err) => return map_lotar_error(err),
        };

        let payload = SprintUpdateResponse {
            status: "ok".to_string(),
            sprint: SprintListItem { folder: hub::request_folder(), ..sprint_record_to_list_item(&outcome.record, Timestamp::now()) },
            warnings: outcome.warnings.iter().map(|warning| warning.message().to_string()).collect(),
        };

        ok_json(200, json!({"data": payload}))
    });

    // GET /api/sprints/velocity

    api_server.register_read("/api/sprints/velocity", &["limit", "include_active", "metric", "folder", "project"], |req: &HttpRequest| {
        let limit = try_response!(query_limit(req, None)).unwrap_or(DEFAULT_VELOCITY_WINDOW);
        let resolver = try_response!(resolve_tasks_dir());

        let include_active = match req.query.get("include_active") {
            None => false,
            Some(value) => match value.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" => true,
                "0" | "false" | "no" => false,
                _ => return bad_request(format!("Invalid include_active value: '{value}' (expected true or false)")),
            },
        };

        let metric = match req.query.get("metric") {
            Some(value) => {
                let lowered = value.to_ascii_lowercase();
                match lowered.as_str() {
                    "tasks" => SprintBurndownMetric::Tasks,
                    "points" => SprintBurndownMetric::Points,
                    "hours" => SprintBurndownMetric::Hours,
                    _ => {
                        return bad_request(format!("Unsupported metric '{}'. Use tasks, points, or hours.", value));
                    }
                }
            }
            None => SprintBurndownMetric::Points,
        };

        let storage = match crate::storage::manager::Storage::try_open(&resolver.path.clone()) {
            Some(storage) => storage,
            None => {
                let empty = VelocityComputation {
                    metric,
                    entries: Vec::new(),
                    total_matching: 0,
                    truncated: false,
                    skipped_incomplete: false,
                    skipped_active: false,
                    average_velocity: None,
                    average_completion_ratio: None,
                };
                let payload = empty.to_payload(include_active);
                return ok_json(200, json!({"data": payload}));
            }
        };

        let records = match SprintService::list(&storage) {
            Ok(records) => records,
            Err(err) => {
                return internal_error(format!("Failed to load sprints: {}", err));
            }
        };

        if records.is_empty() {
            let empty = VelocityComputation {
                metric,
                entries: Vec::new(),
                total_matching: 0,
                truncated: false,
                skipped_incomplete: false,
                skipped_active: false,
                average_velocity: None,
                average_completion_ratio: None,
            };
            let payload = empty.to_payload(include_active);
            return ok_json(200, json!({"data": payload}));
        }

        // The done lookup skips a config it cannot read, so report that here.
        try_response!(load_merged_config(&resolver));

        let options = VelocityOptions { limit, include_active, metric };

        let computation = compute_velocity(&storage, &records, &options, Timestamp::now());
        let payload = computation.to_payload(include_active);

        ok_json(200, json!({"data": payload}))
    });

    // GET /api/tasks/export -> CSV of tasks using same filters as list
}

/// The tasks a sprint add/remove request names, plus those its `query`
/// selects with the shared task query (DEV-236). In a hub the query skips
/// tickets another served folder owns, as an explicit ID for one is refused.
fn assignment_tasks(
    body: &SprintAssignmentRequest,
    storage: &crate::storage::manager::Storage,
    resolver: &TasksDirectoryResolver,
) -> Result<Vec<String>, HttpResponse> {
    let mut tasks = body.tasks.clone();
    if let Some(search) = body.query.as_deref().filter(|q| !q.trim().is_empty()) {
        let cfg = load_merged_config(resolver)?;
        let selected = crate::services::filter_hints::select_ids(storage, &cfg, resolver, search).map_err(|e| bad_request(e.to_string()))?;
        tasks.extend(selected.into_iter().filter(|id| super::hub::request_owns_task(id)));
        tasks.sort();
        tasks.dedup();
        sprint_assignment::ensure_tasks_chosen(&tasks, true).map_err(|message| map_lotar_error(LoTaRError::ValidationError(message)))?;
    }
    Ok(tasks)
}
