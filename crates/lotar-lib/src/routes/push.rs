use super::*;
use crate::api_types::{PushDevice, PushEndpointRequest, PushKey, PushSubscribeRequest, StatusWaitingTicket};
use crate::services::push;
use std::path::PathBuf;

/// The tasks folder that names this server: on a hub its own, whichever folder the request is for.
fn server_folder() -> Result<PathBuf, HttpResponse> {
    match hub::serving() {
        Some(hub) => Ok(hub.primary().to_path_buf()),
        None => Ok(resolve_tasks_dir()?.path),
    }
}

fn waiting_tickets(folder: &std::path::Path) -> Vec<StatusWaitingTicket> {
    match hub::serving() {
        Some(hub) => hub.tickets_waiting_for_you(),
        None => crate::services::status_feed::tickets_waiting_for_you([folder], |_, _| true),
    }
}

fn device(subscribed: bool) -> HttpResponse {
    data_json(200, &PushDevice { subscribed })
}

pub(super) fn register(api_server: &mut ApiServer) {
    // POST /api/push/key -> the key a browser subscribes with, made on first use (DEV-2515)
    api_server.register_handler("POST", "/api/push/key", |_req: &HttpRequest| match push::public_key() {
        Ok(public_key) => data_json(200, &PushKey { public_key }),
        Err(err) => map_lotar_error(err),
    });

    // GET /api/push/device -> whether this server notifies the browser with that endpoint
    api_server.register_read("/api/push/device", &["endpoint", "project"], |req: &HttpRequest| {
        let folder = try_response!(server_folder());
        let Some(endpoint) = req.query.get("endpoint").filter(|endpoint| !endpoint.is_empty()) else {
            return bad_request("Missing endpoint".into());
        };
        push::is_subscribed(&folder, endpoint).map_or_else(map_lotar_error, device)
    });

    // POST /api/push/subscribe
    api_server.register_handler("POST", "/api/push/subscribe", |req: &HttpRequest| {
        let folder = try_response!(server_folder());
        let subscription: PushSubscribeRequest = try_response!(parse_body(req));
        push::subscribe(&folder, subscription, || waiting_tickets(&folder)).map_or_else(map_lotar_error, |()| device(true))
    });

    // POST /api/push/unsubscribe
    api_server.register_handler("POST", "/api/push/unsubscribe", |req: &HttpRequest| {
        let folder = try_response!(server_folder());
        let request: PushEndpointRequest = try_response!(parse_body(req));
        push::unsubscribe(&folder, &request.endpoint).map_or_else(map_lotar_error, |_| device(false))
    });

    // POST /api/push/test -> sends the browser one message
    api_server.register_handler("POST", "/api/push/test", |req: &HttpRequest| {
        let folder = try_response!(server_folder());
        let request: PushEndpointRequest = try_response!(parse_body(req));
        match push::send_test(&folder, &request.endpoint) {
            Ok(Some(())) => device(true),
            Ok(None) => not_found("This browser gets no notifications from this server".into()),
            Err(err) => error_json(502, "PUSH_FAILED", err.to_string()),
        }
    });
}
