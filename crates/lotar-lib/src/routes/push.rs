use super::*;
use crate::api_types::{PushDevice, PushEndpointRequest, PushFollowRequest, PushKey, PushOptions, PushOptionsRequest, PushSubscribeRequest};
use crate::services::push::{self, Served};
use crate::storage::TaskId;

/// This server: on a hub its own folder names it, whichever folder the request is for.
fn served() -> Result<Served, HttpResponse> {
    Ok(match hub::serving() {
        Some(hub) => Served::new(hub.primary().to_path_buf(), Some(hub)),
        None => Served::new(resolve_tasks_dir()?.path, None),
    })
}

fn server_folder() -> Result<std::path::PathBuf, HttpResponse> {
    Ok(match hub::serving() {
        Some(hub) => hub.primary().to_path_buf(),
        None => resolve_tasks_dir()?.path,
    })
}

fn device(subscribed: bool, options: PushOptions) -> HttpResponse {
    data_json(200, &PushDevice { subscribed, options })
}

fn not_subscribed() -> HttpResponse {
    not_found("This browser gets no notifications from this server".into())
}

/// A ticket ID as the storage writes it.
fn ticket_id(value: &str) -> Result<String, HttpResponse> {
    TaskId::parse(value.trim()).map(|_| value.trim().to_ascii_uppercase()).map_err(|_| bad_request("Invalid ticket ID".into()))
}

pub(super) fn register(api_server: &mut ApiServer) {
    // POST /api/push/key -> the key a browser subscribes with, made on first use (DEV-2515)
    api_server.register_handler("POST", "/api/push/key", |_req: &HttpRequest| match push::public_key() {
        Ok(public_key) => data_json(200, &PushKey { public_key }),
        Err(err) => map_lotar_error(err),
    });

    // GET /api/push/device -> whether this server notifies the browser with that endpoint, and of what
    api_server.register_read("/api/push/device", &["endpoint", "project"], |req: &HttpRequest| {
        let folder = try_response!(server_folder());
        let Some(endpoint) = req.query.get("endpoint").filter(|endpoint| !endpoint.is_empty()) else {
            return bad_request("Missing endpoint".into());
        };
        push::device_options(&folder, endpoint).map_or_else(map_lotar_error, |options| device(options.is_some(), options.unwrap_or_default()))
    });

    // POST /api/push/subscribe
    api_server.register_handler("POST", "/api/push/subscribe", |req: &HttpRequest| {
        let served = try_response!(served());
        let subscription: PushSubscribeRequest = try_response!(parse_body(req));
        push::subscribe(&served, subscription).map_or_else(map_lotar_error, |options| device(true, options))
    });

    // POST /api/push/options (DEV-2529)
    api_server.register_handler("POST", "/api/push/options", |req: &HttpRequest| {
        let served = try_response!(served());
        let request: PushOptionsRequest = try_response!(parse_body(req));
        match push::set_options(&served, &request.endpoint, request.options.clone()) {
            Ok(true) => device(true, request.options),
            Ok(false) => not_subscribed(),
            Err(err) => map_lotar_error(err),
        }
    });

    // GET /api/push/follow -> whether a ticket is followed (DEV-2529)
    api_server.register_read("/api/push/follow", &["id", "project"], |req: &HttpRequest| {
        let folder = try_response!(server_folder());
        let id = try_response!(ticket_id(req.query.get("id").map_or("", String::as_str)));
        push::following(&folder, &id).map_or_else(map_lotar_error, |follow| data_json(200, &follow))
    });

    // POST /api/push/follow
    api_server.register_handler("POST", "/api/push/follow", |req: &HttpRequest| {
        let served = try_response!(served());
        let request: PushFollowRequest = try_response!(parse_body(req));
        let id = try_response!(ticket_id(&request.id));
        push::follow(&served, &id, request.following).map_or_else(map_lotar_error, |follow| data_json(200, &follow))
    });

    // POST /api/push/unsubscribe
    api_server.register_handler("POST", "/api/push/unsubscribe", |req: &HttpRequest| {
        let folder = try_response!(server_folder());
        let request: PushEndpointRequest = try_response!(parse_body(req));
        push::unsubscribe(&folder, &request.endpoint).map_or_else(map_lotar_error, |_| device(false, PushOptions::default()))
    });

    // POST /api/push/test -> sends the browser one message
    api_server.register_handler("POST", "/api/push/test", |req: &HttpRequest| {
        let folder = try_response!(server_folder());
        let request: PushEndpointRequest = try_response!(parse_body(req));
        match push::send_test(&folder, &request.endpoint) {
            Ok(Some(options)) => device(true, options),
            Ok(None) => not_subscribed(),
            Err(err) => error_json(502, "PUSH_FAILED", err.to_string()),
        }
    });
}
