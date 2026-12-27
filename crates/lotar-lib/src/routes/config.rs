use super::*;

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_read("/api/config/show", &["project"], |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let scope = match ConfigService::read_scope(&resolver.path, req.query.get("project").map(String::as_str)) {
            Ok(scope) => scope,
            Err(message) => return not_found(message),
        };
        match ConfigService::show(&resolver, scope.as_deref()) {
            Ok(val) => ok_json(200, json!({"data": val})),
            Err(e) => internal_error(e.to_string()),
        }
    });

    // GET /api/config/inspect

    api_server.register_read("/api/config/inspect", &["project"], |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let scope = match ConfigService::read_scope(&resolver.path, req.query.get("project").map(String::as_str)) {
            Ok(scope) => scope,
            Err(message) => return not_found(message),
        };
        match ConfigService::inspect(&resolver, scope.as_deref()) {
            Ok(val) => ok_json(200, json!({"data": val})),
            Err(e) => internal_error(e.to_string()),
        }
    });

    api_server.register_handler("POST", "/api/config/set", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let body = try_response!(parse_object(req, &["values", "global", "project"]));
        let values = body.get("values").and_then(|v| v.as_object()).cloned().unwrap_or_default();
        let mut map = std::collections::BTreeMap::new();
        for (k, v) in values.iter() {
            map.insert(k.clone(), v.as_str().unwrap_or(&v.to_string()).to_string());
        }
        let global = body.get("global").and_then(|v| v.as_bool()).unwrap_or(false);
        let project = body.get("project").and_then(|v| v.as_str());
        match ConfigService::set(&resolver, &map, global, project) {
            Ok(outcome) => config_write_response(&resolver, outcome.updated, &outcome.validation),
            Err(e) => bad_request(e.to_string()),
        }
    });

    // POST /api/scan/run
}
