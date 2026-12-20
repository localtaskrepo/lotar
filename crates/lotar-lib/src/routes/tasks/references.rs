//! Task reference endpoints: links, code and file references.

use super::*;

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
        match ReferenceService::attach_link_reference(&mut storage, &payload.id, &payload.url) {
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
        match ReferenceService::detach_link_reference(&mut storage, &payload.id, &payload.url) {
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
        let repo_root = match crate::utils::git::find_repo_root(&resolver.path) {
            Some(root) => root,
            None => return bad_request("Unable to locate git repository".into()),
        };

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::attach_code_reference(&mut storage, &repo_root, &payload.id, &payload.code) {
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
        match ReferenceService::detach_code_reference(&mut storage, &payload.id, &payload.code) {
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
        let repo_root = match crate::utils::git::find_repo_root(&resolver.path) {
            Some(root) => root,
            None => return bad_request("Unable to locate git repository".into()),
        };

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::attach_file_reference(&mut storage, &repo_root, &payload.id, &payload.path) {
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
        let repo_root = match crate::utils::git::find_repo_root(&resolver.path) {
            Some(root) => root,
            None => return bad_request("Unable to locate git repository".into()),
        };

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::detach_file_reference(&mut storage, &repo_root, &payload.id, &payload.path) {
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

        let kind = payload.kind.trim().to_ascii_lowercase();
        if kind != "jira" && kind != "github" {
            return bad_request("Reference kind must be jira or github".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::attach_platform_reference(&mut storage, &payload.id, &kind, &payload.value) {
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

        let kind = payload.kind.trim().to_ascii_lowercase();
        if kind != "jira" && kind != "github" {
            return bad_request("Reference kind must be jira or github".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match ReferenceService::detach_platform_reference(&mut storage, &payload.id, &kind, &payload.value) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::GenericReferenceRemoveResponse { task: outcome.task, removed: outcome.changed }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });
}
