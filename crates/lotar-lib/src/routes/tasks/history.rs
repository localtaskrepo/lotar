//! Task history and timeline endpoints.

use super::*;

pub(super) fn register(api_server: &mut ApiServer) {
    // GET /api/tasks/history?id=ID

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
        let mut commits = match crate::services::git_history::GitHistory::list_commits_for_task(&repo_root, &tasks_abs, &file_rel) {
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
}
