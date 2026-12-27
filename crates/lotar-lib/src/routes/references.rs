use super::*;

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_read("/api/references/snippet", &["code", "context", "before", "after", "project"], |req: &HttpRequest| {
        let code = match req.query.get("code") {
            Some(v) if !v.trim().is_empty() => v.trim().to_string(),
            _ => return bad_request("Missing code reference".into()),
        };
        let context = try_response!(context_lines(req, "context")).unwrap_or(6);
        let before = try_response!(context_lines(req, "before")).unwrap_or(context);
        let after = try_response!(context_lines(req, "after")).unwrap_or(context);
        let resolver = try_response!(resolve_tasks_dir());
        let repo_root = match crate::utils::git::find_repo_root(&resolver.path) {
            Some(root) => root,
            None => return bad_request("Unable to locate git repository".into()),
        };
        match ReferenceService::snippet_for_code_guarded(&resolver.path, &repo_root, &code, before, after) {
            Ok(snippet) => ok_json(200, json!({"data": snippet})),
            Err(msg) => bad_request(msg),
        }
    });

    // GET /api/references/files?q=TEXT[&limit=N]

    api_server.register_read("/api/references/files", &["q", "limit", "project"], |req: &HttpRequest| {
        let limit = try_response!(query_limit(req, None)).unwrap_or(20).min(200);
        let q = req.query.get("q").cloned().unwrap_or_default();
        let q = q.trim().to_string();
        if q.is_empty() {
            return ok_json(200, json!({"data": Vec::<String>::new()}));
        }

        let resolver = try_response!(resolve_tasks_dir());
        let repo_root = match crate::utils::git::find_repo_root(&resolver.path) {
            Some(root) => root,
            None => return bad_request("Unable to locate git repository".into()),
        };

        let files = ReferenceService::suggest_repo_files(&repo_root, &q, limit);
        ok_json(200, json!({"data": files}))
    });

    // GET /api/attachments/get?path=<relative>
}

/// Lines of context around a snippet, `None` when the parameter is absent: 0 counts as 1, more than 20 as 20.
fn context_lines(req: &HttpRequest, key: &str) -> Result<Option<usize>, HttpResponse> {
    let Some(raw) = req.query.get(key) else {
        return Ok(None);
    };
    match raw.parse::<usize>() {
        Ok(lines) => Ok(Some(lines.clamp(1, 20))),
        Err(error) if *error.kind() == std::num::IntErrorKind::PosOverflow => Ok(Some(20)),
        Err(_) => Err(bad_request(format!("Invalid {key} '{raw}': use a whole number of 0 or more"))),
    }
}
