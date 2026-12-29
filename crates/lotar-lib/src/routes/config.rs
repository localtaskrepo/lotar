use super::*;
use crate::config::candidate::ConfigScope;
use crate::errors::LoTaRResult;

/// The config of the scope a request names, as `read` gives it, with the
/// version of that scope's file (DEV-2271).
fn read_config(req: &HttpRequest, read: impl FnOnce(&TasksDirectoryResolver, Option<&str>) -> LoTaRResult<serde_json::Value>) -> HttpResponse {
    let resolver = try_response!(resolve_tasks_dir());
    let project = match ConfigService::read_scope(&resolver.path, req.query.get("project").map(String::as_str)) {
        Ok(project) => project,
        Err(message) => return not_found(message),
    };
    // Before the config: a change in between then makes the version old, not the config.
    let version = match project.clone().map_or(ConfigScope::Global, ConfigScope::Project).version(&resolver.path) {
        Ok(version) => version,
        Err(e) => return internal_error(format!("Failed to read the config: {e}")),
    };
    match read(&resolver, project.as_deref()) {
        Ok(mut config) => {
            config["version"] = version.into();
            ok_json(200, json!({"data": config}))
        }
        Err(e) => internal_error(e.to_string()),
    }
}

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_read("/api/config/show", &["project"], |req: &HttpRequest| read_config(req, ConfigService::show));

    // GET /api/config/inspect

    api_server.register_read("/api/config/inspect", &["project"], |req: &HttpRequest| read_config(req, ConfigService::inspect));

    api_server.register_handler("POST", "/api/config/set", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let body = try_response!(parse_object(req, &["values", "global", "project", "expected_version"]));
        let values = body.get("values").and_then(|v| v.as_object()).cloned().unwrap_or_default();
        let mut map = std::collections::BTreeMap::new();
        for (k, v) in values.iter() {
            map.insert(k.clone(), v.as_str().unwrap_or(&v.to_string()).to_string());
        }
        let global = body.get("global").and_then(|v| v.as_bool()).unwrap_or(false);
        let project = body.get("project").and_then(|v| v.as_str());
        let expected_version = match body.get("expected_version") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(version)) => Some(version.clone()),
            Some(_) => return bad_request("expected_version must be the version a config read answered".to_string()),
        };
        match ConfigService::set_expecting(&resolver, &map, global, project, expected_version) {
            Ok(outcome) => config_write_response(&resolver, outcome),
            Err(LoTaRError::Conflict(message)) => conflict(&message),
            Err(e) => bad_request(e.to_string()),
        }
    });

    // POST /api/scan/run
}
