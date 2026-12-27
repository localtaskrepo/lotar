use super::*;
use crate::services::sync_report_service::SyncReportService;

pub(super) fn register(api_server: &mut ApiServer) {
    for (path, direction) in [("/api/sync/pull", SyncDirection::Pull), ("/api/sync/push", SyncDirection::Push)] {
        api_server.register_handler("POST", path, move |req: &HttpRequest| {
            let resolver = try_response!(resolve_tasks_dir());
            let payload: SyncRequest = try_response!(parse_body_or_empty(req));
            match SyncService::run(&resolver, direction, SyncOptions::from(&payload)) {
                Ok(mut result) => {
                    if let Some(report) = &mut result.report {
                        report.folder = hub::request_folder();
                    }
                    ok_json(200, json!({"data": result}))
                }
                Err(err) => map_lotar_error(err),
            }
        });
    }

    // POST /api/sync/validate

    api_server.register_handler("POST", "/api/sync/validate", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());

        let payload: SyncValidateRequest = try_response!(parse_body_or_empty(req));

        match SyncService::validate(&resolver, payload.project.as_deref(), payload.remote.as_deref(), payload.remote_config, payload.auth_profile.as_deref()) {
            Ok(result) => ok_json(200, json!({"data": result})),
            Err(err) => map_lotar_error(err),
        }
    });

    // GET /api/sync/reports/list?project=PREFIX&limit=N&offset=N

    api_server.register_read("/api/sync/reports/list", &["project", "folder", "limit", "offset"], |req: &HttpRequest| {
        let project = report_project(req);
        let limit = try_response!(query_limit(req, None)).unwrap_or(20).min(200);
        let offset: usize = req.query.get("offset").and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);

        let mut reports = Vec::new();
        // Folders can share one absolute `sync_reports_dir`: its reports count once.
        let mut read = std::collections::HashSet::new();
        for (resolver, folder) in try_response!(hub::record_folders(req)) {
            let resolved = try_response!(reports_config(&resolver, project));
            if SyncReportService::compute_reports_root(&resolver.path, &resolved).is_ok_and(|root| !read.insert(root)) {
                continue;
            }
            match SyncReportService::reports_in(&resolver.path, &resolved, project) {
                Ok(found) => reports.extend(found.into_iter().map(|report| crate::api_types::SyncReportMeta { folder: folder.clone(), ..report })),
                Err(err) => return bad_request(err.to_string()),
            }
        }
        ok_json(200, json!({"data": SyncReportService::page(reports, limit, offset)}))
    });

    // GET /api/sync/reports/get?path=<relative>[&project=PREFIX]

    api_server.register_read("/api/sync/reports/get", &["path", "project", "folder"], |req: &HttpRequest| {
        let rel = match req.query.get("path") {
            Some(v) if !v.trim().is_empty() => v.trim().to_string(),
            _ => return bad_request("Missing report path".into()),
        };
        let project = report_project(req);
        let read = |resolver: &TasksDirectoryResolver| {
            let resolved = reports_config(resolver, project)?;
            SyncReportService::read_report(&resolver.path, &resolved, &rel).map_err(|err| bad_request(err.to_string()))
        };
        let holds = |path: &std::path::Path| read(&hub::resolver(path.to_path_buf())).is_ok();
        let (resolver, _) = try_response!(hub::record_folder(req, holds));
        let report = try_response!(read(&resolver));
        ok_json(200, json!({"data": report}))
    });
}

fn report_project(req: &HttpRequest) -> Option<&str> {
    req.query.get("project").map(String::as_str).filter(|project| !project.trim().is_empty())
}

/// The configuration that says where a folder keeps its reports, or `project`'s in it.
fn reports_config(resolver: &TasksDirectoryResolver, project: Option<&str>) -> Result<crate::config::types::ResolvedConfig, HttpResponse> {
    let mgr = ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path).map_err(|err| internal_error(format!("Failed to load config: {err}")))?;
    match project {
        Some(prefix) => mgr.get_project_config(prefix).map_err(|err| bad_request(format!("Failed to load project config '{prefix}': {err}"))),
        None => Ok(mgr.get_resolved_config().clone()),
    }
}
