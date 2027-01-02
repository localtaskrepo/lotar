//! Task reference endpoints: links, code and file references.

use super::*;
use crate::services::reference_writes::mutate;
use crate::types::ReferenceKind;

pub(super) fn register(api_server: &mut ApiServer) {
    // POST /api/tasks/references/link/add

    api_server.register_handler("POST", "/api/tasks/references/link/add", |req: &HttpRequest| {
        let payload: crate::api_types::LinkReferenceAddRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.url.trim().is_empty() {
            return bad_request("Missing url".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match mutate(&mut storage, &payload.id, ReferenceKind::Link, &payload.url, true, None) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::LinkReferenceAddResponse { task: outcome.task, added: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/link/remove

    api_server.register_handler("POST", "/api/tasks/references/link/remove", |req: &HttpRequest| {
        let payload: crate::api_types::LinkReferenceRemoveRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.url.trim().is_empty() {
            return bad_request("Missing url".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match mutate(&mut storage, &payload.id, ReferenceKind::Link, &payload.url, false, None) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::LinkReferenceRemoveResponse { task: outcome.task, removed: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/code/add

    api_server.register_handler("POST", "/api/tasks/references/code/add", |req: &HttpRequest| {
        let payload: crate::api_types::CodeReferenceAddRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.code.trim().is_empty() {
            return bad_request("Missing code reference".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match mutate(&mut storage, &payload.id, ReferenceKind::Code, &payload.code, true, payload.worktree.as_deref()) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::CodeReferenceAddResponse { task: outcome.task, added: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/code/remove

    api_server.register_handler("POST", "/api/tasks/references/code/remove", |req: &HttpRequest| {
        let payload: crate::api_types::CodeReferenceRemoveRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.code.trim().is_empty() {
            return bad_request("Missing code reference".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match mutate(&mut storage, &payload.id, ReferenceKind::Code, &payload.code, false, None) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::CodeReferenceRemoveResponse { task: outcome.task, removed: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/file/add

    api_server.register_handler("POST", "/api/tasks/references/file/add", |req: &HttpRequest| {
        let payload: crate::api_types::FileReferenceAddRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.path.trim().is_empty() {
            return bad_request("Missing file path".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match mutate(&mut storage, &payload.id, ReferenceKind::File, &payload.path, true, payload.worktree.as_deref()) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::FileReferenceAddResponse { task: outcome.task, added: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/file/remove

    api_server.register_handler("POST", "/api/tasks/references/file/remove", |req: &HttpRequest| {
        let payload: crate::api_types::FileReferenceRemoveRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.path.trim().is_empty() {
            return bad_request("Missing file path".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match mutate(&mut storage, &payload.id, ReferenceKind::File, &payload.path, false, payload.worktree.as_deref()) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::FileReferenceRemoveResponse { task: outcome.task, removed: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/add

    api_server.register_handler("POST", "/api/tasks/references/add", |req: &HttpRequest| {
        let payload: crate::api_types::GenericReferenceAddRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.kind.trim().is_empty() {
            return bad_request("Missing reference kind".into());
        }
        if payload.value.trim().is_empty() {
            return bad_request("Missing reference value".into());
        }

        let kind = try_response!(generic_kind(&payload.kind));

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match mutate(&mut storage, &payload.id, kind, &payload.value, true, None) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::GenericReferenceAddResponse { task: outcome.task, added: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/references/remove

    api_server.register_handler("POST", "/api/tasks/references/remove", |req: &HttpRequest| {
        let payload: crate::api_types::GenericReferenceRemoveRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.kind.trim().is_empty() {
            return bad_request("Missing reference kind".into());
        }
        if payload.value.trim().is_empty() {
            return bad_request("Missing reference value".into());
        }

        let kind = try_response!(generic_kind(&payload.kind));

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match mutate(&mut storage, &payload.id, kind, &payload.value, false, None) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::GenericReferenceRemoveResponse { task: outcome.task, removed: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });
}

/// The kind of a generic reference request; links, code and files have
/// routes of their own.
fn generic_kind(name: &str) -> Result<ReferenceKind, HttpResponse> {
    ReferenceKind::from_name(name)
        .filter(|kind| matches!(kind, ReferenceKind::Jira | ReferenceKind::Github | ReferenceKind::Attachment))
        .ok_or_else(|| bad_request("Reference kind must be jira, github or attachment".into()))
}
