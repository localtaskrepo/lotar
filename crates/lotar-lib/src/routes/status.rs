use super::*;

pub(super) fn register(api_server: &mut ApiServer) {
    // GET /api/status -> this instance's running jobs, queue and waiting tickets (DEV-881)
    api_server.register_handler("GET", "/api/status", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let host = req.headers.get("host").map(|host| host.trim()).filter(|host| !host.is_empty()).unwrap_or("localhost");
        let feed = crate::services::status_feed::build(&resolver.path, &format!("http://{host}"));
        ok_json(200, json!({ "data": feed }))
    });

    // GET /api/waiting-for-you -> the `waiting_for_you` SSE event's count and statuses, without the stream (DEV-1487)
    api_server.register_handler("GET", "/api/waiting-for-you", |_req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        ok_json(200, json!({ "data": crate::services::status_feed::waiting_for_you(&resolver.path) }))
    });
}
