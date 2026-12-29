//! Task comment endpoints: add, edit, delete and restore.

use super::*;

pub(super) fn register(api_server: &mut ApiServer) {
    // POST /api/tasks/comment { id, text, question?, background?, answer?, review?, report? }

    api_server.register_handler("POST", "/api/tasks/comment", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let body = try_response!(parse_object(req, &["id", "text", "question", "background", "answer", "review", "report"]));
        let id = match body.get("id").and_then(|v| v.as_str()) {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => return bad_request("Missing id".into()),
        };
        // Blank comments are refused, as comment/update does (DEV-276);
        // `question` asks and `answer` answers (DEV-488).
        let request = match crate::services::task_questions::CommentRequest::from_json(&body) {
            Ok(request) => request,
            Err(message) => return bad_request(message),
        };
        let _announcement = crate::own_writes::Announcement::of(&resolver.path, &id);
        let added = match TaskService::add_comment_request(&mut storage, &id, request) {
            Ok(added) => added,
            // Typed classification (DEV-58): malformed IDs and tombstone
            // refusals stay 400s; storage/serialization faults are 500s.
            Err(err) => return map_lotar_error(err),
        };
        let skipped = added.identical_open.is_some();
        if !skipped {
            let actor = crate::utils::identity::resolve_current_user(Some(resolver.path.as_path()));
            crate::api_events::emit_task_updated(&added.dto, actor.as_deref());
        }
        let response = crate::api_types::TaskCommentResponse { data: added.dto, skipped, open_question: added.identical_open };
        json_response(200, &response).unwrap_or_else(json_serialize_error)
    });

    // POST /api/tasks/comment/update { id, index, text, expected_text? }

    api_server.register_handler("POST", "/api/tasks/comment/update", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let body = try_response!(parse_object(req, &["id", "index", "text", "expected_text"]));
        let id = match body.get("id").and_then(|v| v.as_str()) {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => return bad_request("Missing id".into()),
        };
        let index = match body.get("index").and_then(|v| v.as_u64()) {
            Some(i) => i as usize,
            None => return bad_request("Missing index".into()),
        };
        let text_raw = match body.get("text").and_then(|v| v.as_str()) {
            Some(s) => s,
            None => return bad_request("Missing text".into()),
        };
        let trimmed = text_raw.trim();
        if trimmed.is_empty() {
            return bad_request("Missing text".into());
        }
        // Optional precondition (DEV-2310): the comment's text as the caller
        // loaded it. A comment edited since then answers 409, nothing written.
        let expected_text = match body.get("expected_text") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(text)) => Some(text.as_str()),
            Some(_) => return bad_request("expected_text must be the comment's text as a string".into()),
        };
        let _announcement = crate::own_writes::Announcement::of(&resolver.path, &id);
        let receipt = match TaskService::update_comment_with_receipt(&mut storage, &id, index, trimmed, expected_text) {
            Ok(receipt) => receipt,
            // Typed classification (DEV-58): malformed IDs, bad indices,
            // and tombstone refusals stay 400s; storage faults are 500s.
            Err(err) => return map_lotar_error(err),
        };
        if receipt.changed {
            let actor = crate::utils::identity::resolve_current_user(Some(resolver.path.as_path()));
            crate::api_events::emit_task_updated(&receipt.dto, actor.as_deref());
        }
        ok_json(200, json!({"data": receipt.dto}))
    });

    // POST /api/tasks/comment/delete { id, index } and
    // POST /api/tasks/comment/restore { id, index } (DEV-809): soft delete,
    // kept in the file and history; a deleted question is withdrawn.

    for (path, delete) in [("/api/tasks/comment/delete", true), ("/api/tasks/comment/restore", false)] {
        api_server.register_handler("POST", path, move |req: &HttpRequest| {
            let resolver = try_response!(resolve_tasks_dir());
            let mut storage = crate::storage::manager::Storage::new(&resolver.path);
            let body = try_response!(parse_object(req, &["id", "index"]));
            let id = match body.get("id").and_then(|v| v.as_str()) {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => return bad_request("Missing id".into()),
            };
            let Some(index) = body.get("index").and_then(|v| v.as_u64()).and_then(|i| usize::try_from(i).ok()) else {
                return bad_request("Missing index".into());
            };
            let _announcement = crate::own_writes::Announcement::of(&resolver.path, &id);
            let result = if delete {
                TaskService::delete_comment_with_receipt(&mut storage, &id, index)
            } else {
                TaskService::restore_comment_with_receipt(&mut storage, &id, index)
            };
            let receipt = match result {
                Ok(receipt) => receipt,
                Err(err) => return map_lotar_error(err),
            };
            if receipt.changed {
                let actor = crate::utils::identity::resolve_current_user(Some(resolver.path.as_path()));
                crate::api_events::emit_task_updated(&receipt.dto, actor.as_deref());
            }
            ok_json(200, json!({"data": receipt.dto}))
        });
    }
}
