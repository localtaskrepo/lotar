//! Task attachment upload, reorder and removal endpoints.

use super::*;

#[cfg(test)]
#[path = "../../../tests/common/dev56_upload_coordination_cases.rs"]
mod dev56_upload_coordination_cases;

pub(super) fn register(api_server: &mut ApiServer) {
    // POST /api/tasks/attachments/upload

    api_server.register_handler("POST", "/api/tasks/attachments/upload", |req: &HttpRequest| {
        use base64::Engine;

        let payload: crate::api_types::AttachmentUploadRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.filename.trim().is_empty() {
            return bad_request("Missing filename".into());
        }
        if payload.content_base64.trim().is_empty() {
            return bad_request("Missing attachment content".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let base_config = try_response!(load_merged_config(&resolver));

        let task_id = &crate::storage::moves::current_id(&resolver.path, &payload.id);

        // Apply per-project overrides using the canonical ID prefix (final
        // numeric suffix split, so hyphenated prefixes like ABC-OPS resolve fully)
        let config = match crate::storage::TaskId::parse(task_id) {
            Ok(parsed) => resolution::get_project_config(&base_config, &parsed.project, resolver.path.as_path()).unwrap_or(base_config),
            Err(_) => base_config,
        };

        // Enforce configured upload limit before decoding base64.
        match config.attachments_max_upload_mb {
            0 => return bad_request("Attachment uploads are disabled by configuration".to_string()),
            -1 => {}
            n if n > 0 => {
                // keep going; enforce after decoding
            }
            _ => {}
        }

        let bytes = match base64::engine::general_purpose::STANDARD.decode(payload.content_base64.trim()) {
            Ok(b) => b,
            Err(_) => return bad_request("Invalid base64 content".into()),
        };

        // Identity and mutation access resolve BEFORE any file bytes are written:
        // the ID must be canonical, exist exactly once, and be mutable from this
        // workspace (uploads attach a reference, which is a mutation). Nested,
        // unknown, or ambiguous targets must not leave orphaned upload files.
        if let Err(err) = crate::storage::TaskId::parse(task_id) {
            return bad_request(format!("Invalid task ID: {err}"));
        }
        {
            let storage = crate::storage::manager::Storage::new(&resolver.path);
            // Typed precheck classification (DEV-58): a missing target is a
            // 404; malformed or ambiguous identifiers and cross-root targets
            // stay client errors, without message-string matching.
            let refusal = match storage.resolve_task_location(task_id) {
                Ok(location) if !location.is_in_root(&resolver.path) => Some(bad_request(format!(
                    "Task '{}' is stored in workspace tasks root {} and cannot be modified from {}; run the command inside that workspace",
                    location.full_id(),
                    location.root.display(),
                    resolver.path.display()
                ))),
                Ok(_) => None,
                Err(crate::storage::identity::TaskLookupError::NotFound(_)) => Some(not_found(format!("Task '{}' not found", task_id))),
                Err(err) => Some(bad_request(err.to_string())),
            };
            drop(storage);
            if let Some(response) = refusal {
                return response;
            }
        }

        match AttachmentService::upload_and_attach(resolver.path.as_path(), &config, task_id, &payload.filename, bytes) {
            Ok(upload) => {
                // The store guard has dropped: post-commit hooks are safe to run.
                // A no-op attach (already referenced; attached=false) changed
                // only the blob store, not the task, so it emits no task event.
                let mut storage = crate::storage::manager::Storage::new(&resolver.path);
                publish_reference_change(&mut storage, resolver.path.as_path(), &upload.attach);
                ok_json(
                    200,
                    json!({"data": crate::api_types::AttachmentUploadResponse {
                        stored_path: upload.stored,
                        attached: upload.attach.changed,
                        task: upload.attach.task,
                        metadata_removed: upload.metadata_removed,
                        warnings: upload.warnings,
                    }}),
                )
            }
            Err(crate::services::attachment_service::UploadFailure::Rejected(msg)) => bad_request(msg),
            Err(crate::services::attachment_service::UploadFailure::Store(e)) => internal_error(e.to_string()),
            Err(crate::services::attachment_service::UploadFailure::Failed(e)) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/attachments/upload-set {id, files: [{filename, content_base64}], replace?}
    // All files or none, with one write of the task (DEV-2588).
    api_server.register_handler("POST", "/api/tasks/attachments/upload-set", |req: &HttpRequest| {
        use base64::Engine;

        let payload: crate::api_types::AttachmentUploadSetRequest = try_response!(parse_body_or_empty(req));
        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.files.iter().any(|file| file.filename.trim().is_empty()) {
            return bad_request("Missing filename".into());
        }
        let mut files = Vec::with_capacity(payload.files.len());
        for file in payload.files {
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(file.content_base64.trim()) else {
                return bad_request(format!("Invalid base64 content for '{}'", file.filename));
            };
            files.push(crate::services::attachment_service::UploadFile { filename: file.filename, bytes });
        }

        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let publish = |storage: &mut crate::storage::manager::Storage, outcome: &_| publish_reference_change(storage, &resolver.path, outcome);
        match crate::services::reference_writes::store_upload(&mut storage, payload.id.trim(), files, &payload.replace, &publish) {
            Ok(response) => ok_json(200, json!({ "data": response })),
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/attachments/reorder {id, attachments: [stored names]}
    // The first image becomes the card cover (DEV-216).
    api_server.register_handler("POST", "/api/tasks/attachments/reorder", |req: &HttpRequest| {
        let payload: crate::api_types::AttachmentReorderRequest = try_response!(parse_body_or_empty(req));
        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        let resolver = try_response!(resolve_tasks_dir());
        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        match AttachmentService::reorder_attachments(&mut storage, payload.id.trim(), &payload.attachments) {
            Ok(outcome) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": outcome.task}))
            }
            Err(e) => map_lotar_error(e),
        }
    });

    // POST /api/tasks/attachments/remove

    api_server.register_handler("POST", "/api/tasks/attachments/remove", |req: &HttpRequest| {
        let payload: crate::api_types::AttachmentRemoveRequest = try_response!(parse_body_or_empty(req));

        if payload.id.trim().is_empty() {
            return bad_request("Missing task id".into());
        }
        if payload.stored_path.trim().is_empty() {
            return bad_request("Missing attachment path".into());
        }

        let resolver = try_response!(resolve_tasks_dir());

        let base_config = try_response!(load_merged_config(&resolver));
        let task_id = &crate::storage::moves::current_id(&resolver.path, &payload.id);

        let config = match crate::storage::TaskId::parse(task_id) {
            Ok(parsed) => resolution::get_project_config(&base_config, &parsed.project, resolver.path.as_path()).unwrap_or(base_config),
            Err(_) => base_config,
        };
        let root = match AttachmentService::resolve_attachments_root(resolver.path.as_path(), &config) {
            // Store-root resolution failures are server-side (DEV-58).
            Ok(p) => p,
            Err(e) => return map_lotar_error(e),
        };

        let mut storage = crate::storage::manager::Storage::new(&resolver.path);
        let removed = {
            // Hold the cross-process store lock across detach + reference
            // re-check + blob deletion (store-lock -> task-lock order,
            // matching the upload path) so a pending upload can never
            // attach a blob this request is about to delete, and this
            // delete can never race another remover's re-check. The guard
            // drops with this block, after the LAST blob operation and
            // before any post-commit hook runs.
            let _store_guard = match AttachmentService::lock_store(&root) {
                Ok(guard) => guard,
                Err(e) => return map_lotar_error(e),
            };

            match AttachmentService::detach_managed_reference(&mut storage, task_id, &payload.stored_path) {
                Ok(outcome) => {
                    // Typed-membership gate before any blob cleanup (DEV-61):
                    // only a task that actually carried the managed attachment
                    // reference may trigger reclamation. A missing managed
                    // reference — including a same-named repository `file`
                    // entry — fails closed with the store untouched.
                    if !outcome.changed {
                        return bad_request(format!("Task '{}' does not reference attachment '{}'", payload.id, payload.stored_path));
                    }
                    let hash_tag = AttachmentService::extract_hash_tag(&payload.stored_path);
                    let still_referenced = AttachmentService::is_attachment_referenced(&storage, &root, &payload.stored_path);

                    let mut deleted = false;
                    if !still_referenced {
                        if let Some(hash) = hash_tag.as_deref() {
                            deleted = AttachmentService::delete_all_by_hash(&root, hash) > 0;
                        } else if let Ok(path) = AttachmentService::resolve_attachment_path(&root, &payload.stored_path) {
                            deleted = std::fs::remove_file(path).is_ok();
                        }
                    }
                    Ok((outcome, still_referenced, deleted))
                }
                Err(e) => Err(e),
            }
        };
        // The store guard has dropped: post-commit hooks and the task event
        // are safe to run (the success path always changed the task).
        match removed {
            Ok((outcome, still_referenced, deleted)) => {
                publish_reference_change(&mut storage, resolver.path.as_path(), &outcome);
                ok_json(200, json!({"data": crate::api_types::AttachmentRemoveResponse { task: outcome.task, deleted, still_referenced }}))
            }
            Err(e) => map_lotar_error(e),
        }
    });
}
