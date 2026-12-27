use super::*;

pub(super) fn register(api_server: &mut ApiServer) {
    // GET /api/status -> this instance's running jobs, queue and waiting tickets (DEV-881)
    api_server.register_read("/api/status", &["project"], |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let host = req.headers.get("host").map(|host| host.trim()).filter(|host| !host.is_empty()).unwrap_or("localhost");
        let feed = crate::services::status_feed::build(&resolver.path, &format!("http://{host}"));
        ok_json(200, json!({ "data": feed }))
    });

    // GET /api/waiting-for-you -> the `waiting_for_you` SSE event's count and statuses, without the stream (DEV-1487)
    api_server.register_read("/api/waiting-for-you", &["project"], |_req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let waiting = match hub::unscoped() {
            Some(hub) => hub.waiting_for_you(),
            None => crate::services::status_feed::waiting_for_you([resolver.path.as_path()], |_, id| hub::request_owns_task(id)),
        };
        ok_json(200, json!({ "data": waiting }))
    });
}
