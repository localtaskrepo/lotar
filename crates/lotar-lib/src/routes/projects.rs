use super::*;

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_handler("POST", "/api/projects/create", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());

        let body: crate::api_types::ProjectCreateRequest = match parse_body_or_empty(req) {
            Ok(body) => body,
            Err(response) => return response,
        };
        let name = body.name.trim();
        if name.is_empty() {
            return bad_request("Project name is required".into());
        }
        let prefix = body.prefix.as_deref().map(str::trim).filter(|s| !s.is_empty());

        match ConfigService::create_project(&resolver, name, prefix, body.values.as_ref()) {
            Ok(project) => {
                let actor = crate::utils::identity::resolve_current_user(Some(resolver.path.as_path()));
                crate::api_events::emit_config_updated(actor.as_deref());
                ok_json(201, json!({"data": project}))
            }
            Err(e) => bad_request(e.to_string()),
        }
    });

    // GET /api/projects/list

    api_server.register_handler("GET", "/api/projects/list", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());

        let page = match crate::utils::pagination::parse_page(&req.query, 200, 500) {
            Ok(v) => v,
            Err(msg) => return bad_request(msg),
        };
        let mut projects = if let Some(hub) = hub::unscoped() {
            hub.roots()
                .flat_map(|root| {
                    let storage = crate::storage::manager::Storage::open_read_only(root);
                    ProjectService::list(&storage).into_iter().filter(|project| hub.owns(root, &project.prefix)).collect::<Vec<_>>()
                })
                .collect()
        } else {
            ProjectService::list(&read_storage(&resolver))
        };
        projects.sort_by(|a, b| a.prefix.cmp(&b.prefix));
        let total = projects.len();
        let (start, end) = crate::utils::pagination::slice_bounds(total, page.offset, page.limit);
        let page_projects = projects[start..end].to_vec();

        let payload = crate::api_types::ProjectListResponse { total, limit: page.limit, offset: page.offset, projects: page_projects };

        ok_json(200, json!({"data": payload}))
    });

    // GET /api/projects/stats?project=PREFIX

    api_server.register_handler("GET", "/api/projects/stats", |req: &HttpRequest| {
        let name = match req.query.get("project") {
            Some(v) if !v.is_empty() => v.clone(),
            _ => return bad_request("Missing project".into()),
        };
        let resolver = try_response!(resolve_tasks_dir());
        let prefix = crate::utils::project::resolve_project_input(&name, &resolver.path);
        if !resolver.path.join(&prefix).is_dir() {
            return not_found(format!("Project '{name}' not found"));
        }
        let storage = read_storage(&resolver);
        let stats = ProjectService::stats(&storage, &name);
        ok_json(200, json!({"data": stats}))
    });

    // GET /api/tasks/history?id=ID[&limit=N]
}
