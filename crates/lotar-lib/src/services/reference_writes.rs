//! Reference changes and uploads as the CLI, the MCP server and the REST API
//! make them (DEV-2588): one way to change a reference of any kind, and the
//! commands' side, which goes through the running instance when one serves
//! the folder ([`crate::services::instance_writes`]).

use crate::api_types::{AttachmentUploadSetFile, AttachmentUploadSetRequest, AttachmentUploadSetResponse, TaskDTO, UploadSetFile};
use crate::config::types::ResolvedConfig;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::attachment_service::{AttachmentService, UploadFailure, UploadFile};
use crate::services::instance_writes::{data, project_of, send};
use crate::services::reference_service::{ReferenceMutationOutcome, ReferenceService};
use crate::services::task_service::TaskService;
use crate::storage::manager::Storage;
use crate::types::ReferenceKind;
use base64::Engine;
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};

/// The largest upload request the web server takes: the whole body is held
/// in memory.
pub const MAX_UPLOAD_BODY_BYTES: usize = 512 * 1024 * 1024;

/// A reference change as the commands report it.
#[derive(Deserialize)]
pub struct ReferenceChange {
    pub task: TaskDTO,
    /// False when the task was in the wanted state already.
    #[serde(alias = "added", alias = "removed")]
    pub changed: bool,
}

/// Add or remove one reference of `id` in the files. The caller runs the
/// post-commit hooks; no lock is held any more when this returns. `worktree`
/// is the checkout whose code a file or code reference names, for a command
/// that ran in another one than the instance may have.
pub fn mutate(storage: &mut Storage, id: &str, kind: ReferenceKind, value: &str, add: bool, worktree: Option<&str>) -> LoTaRResult<ReferenceMutationOutcome> {
    match (kind, add) {
        (ReferenceKind::Link, true) => ReferenceService::attach_link_reference(storage, id, value),
        (ReferenceKind::Link, false) => ReferenceService::detach_link_reference(storage, id, value),
        (ReferenceKind::Code, true) => ReferenceService::attach_code_reference(storage, &repo_root(storage, worktree)?, id, value),
        // Matches the stored text only, so it works outside a repository too.
        (ReferenceKind::Code, false) => ReferenceService::detach_code_reference(storage, id, value),
        (ReferenceKind::File, true) => ReferenceService::attach_file_reference(storage, &repo_root(storage, worktree)?, id, value),
        (ReferenceKind::File, false) => ReferenceService::detach_file_reference(storage, &repo_root(storage, worktree)?, id, value),
        (ReferenceKind::Jira | ReferenceKind::Github, true) => ReferenceService::attach_platform_reference(storage, id, kind.as_str(), value),
        (ReferenceKind::Jira | ReferenceKind::Github, false) => ReferenceService::detach_platform_reference(storage, id, kind.as_str(), value),
        (ReferenceKind::Attachment, _) => mutate_attachment(storage, id, value, add),
    }
}

/// The checkout whose files a reference names: without `worktree` the one
/// this process works on. A `worktree` a request names must be the checkout of
/// the tasks folder or one git lists for its repository, so no caller can
/// point the instance at another folder.
fn repo_root(storage: &Storage, worktree: Option<&str>) -> LoTaRResult<PathBuf> {
    let root = crate::workspace::code_repo_root(&storage.root_path).ok_or("Unable to locate git repository")?;
    let Some(worktree) = worktree else { return Ok(root) };
    // Git's list leaves out the main checkout of a submodule.
    let holds_tasks = crate::utils::git::find_repo_root(&storage.root_path).and_then(|top| top.canonicalize().ok());
    Path::new(worktree)
        .canonicalize()
        .ok()
        .filter(|dir| holds_tasks.as_ref() == Some(dir) || crate::utils::git::checkout_tops(&root).contains(dir))
        .ok_or_else(|| LoTaRError::ValidationError(format!("'{worktree}' is not a worktree of this repository")))
}

/// Whether the repository of `checkout` has a checkout besides it.
fn has_other_checkouts(checkout: &Path) -> bool {
    let own = checkout.canonicalize().ok();
    crate::utils::git::checkout_tops(checkout).iter().any(|top| Some(top) != own.as_ref())
}

/// Attach or detach a file of the store the task's project configures, under
/// that store's lock (store lock before task lock), so no upload or removal
/// changes the store in between. Attaching needs the file; detaching never
/// deletes it.
fn mutate_attachment(storage: &mut Storage, id: &str, name: &str, add: bool) -> LoTaRResult<ReferenceMutationOutcome> {
    let id = &crate::storage::moves::current_id(&storage.root_path, id);
    TaskService::ensure_local_task(storage, id)?;
    let root = AttachmentService::resolve_attachments_root(&storage.root_path, &project_config(&storage.root_path, id)?)?;
    let _store_guard = AttachmentService::lock_store(&root)?;
    if !add {
        return AttachmentService::detach_managed_reference(storage, id, name);
    }
    AttachmentService::resolve_attachment_path(&root, name)?;
    AttachmentService::attach_managed_reference(storage, id, name)
}

/// The configuration of the task's project, which names its attachments store.
pub fn project_config(root: &Path, id: &str) -> LoTaRResult<ResolvedConfig> {
    let parsed = crate::storage::TaskId::parse(id).map_err(|e| e.to_string())?;
    crate::config::resolution::config_for_project(root, Some(&parsed.project)).map_err(|e| format!("Failed to load project config: {e}").into())
}

/// Add or remove one reference of `id`: through the running instance, else in
/// the files with the post-commit hooks run here.
pub fn change(storage: &mut Storage, id: &str, kind: ReferenceKind, value: &str, add: bool, note: &dyn Fn(&str)) -> LoTaRResult<ReferenceChange> {
    let action = if add { "add" } else { "remove" };
    let (path, mut body) = match kind {
        ReferenceKind::Link => (format!("link/{action}"), json!({ "id": id, "url": value })),
        ReferenceKind::Code => (format!("code/{action}"), json!({ "id": id, "code": value })),
        ReferenceKind::File => (format!("file/{action}"), json!({ "id": id, "path": value })),
        ReferenceKind::Attachment | ReferenceKind::Jira | ReferenceKind::Github => {
            (action.to_string(), json!({ "id": id, "kind": kind.as_str(), "value": value }))
        }
    };
    let root = storage.root_path.clone();
    // The instance may run in another checkout of the repository than this
    // command: it can't tell whose code is meant (DEV-2592).
    if (kind == ReferenceKind::File || (kind == ReferenceKind::Code && add))
        && let Some(checkout) = crate::workspace::code_repo_root(&root)
        && has_other_checkouts(&checkout)
    {
        body["worktree"] = json!(checkout);
    }
    if let Some(answer) = send(&root, project_of(&root, id).as_deref(), note, &format!("/api/tasks/references/{path}"), &body) {
        return data(answer?);
    }
    let outcome = mutate(storage, id, kind, value, add, None)?;
    ReferenceService::dispatch_post_commit(storage, &outcome);
    Ok(ReferenceChange { task: outcome.task, changed: outcome.changed })
}

/// Store `files` and attach them to `id`, all or none, in the files.
/// `replace` retires attachments in favour of the one file uploaded.
/// `publish` hears each change of the task once the store's lock is free.
pub fn store_upload(
    storage: &mut Storage,
    id: &str,
    files: Vec<UploadFile>,
    replace: &[String],
    publish: &dyn Fn(&mut Storage, &ReferenceMutationOutcome),
) -> LoTaRResult<AttachmentUploadSetResponse> {
    let root = storage.root_path.clone();
    let id = &crate::storage::moves::current_id(&root, id);
    if files.is_empty() {
        return Err("No file to upload".into());
    }
    if !replace.is_empty() && files.len() > 1 {
        return Err("replace works with one file: replace one at a time".into());
    }
    // An unknown task, or a replaced name it doesn't carry (a typo), is
    // refused before anything is stored.
    TaskService::ensure_local_task(storage, id)?;
    if !replace.is_empty() {
        let task = TaskService::get(storage, id, project_of(&root, id).as_deref())?;
        let attached: Vec<&str> = task.references.iter().filter_map(|r| r.attachment.as_deref()).collect();
        if let Some(missing) = replace.iter().find(|name| !attached.contains(&name.trim())) {
            return Err(format!("{id} has no attachment '{}' to replace", missing.trim()).into());
        }
    }

    let config = project_config(&root, id)?;
    let upload = AttachmentService::upload_all_and_attach(&root, &config, id, files).map_err(upload_error)?;
    publish(storage, &upload.attach);
    let (mut task, mut changed) = (upload.attach.task, upload.attach.changed);
    if let ([file], false) = (upload.files.as_slice(), replace.is_empty()) {
        let replaced = {
            let _store_guard = AttachmentService::lock_store(&AttachmentService::resolve_attachments_root(&root, &config)?)?;
            AttachmentService::replace_managed_references(storage, id, &file.stored, replace)?
        };
        publish(storage, &replaced);
        changed |= replaced.changed;
        task = replaced.task;
    }
    let files = upload
        .files
        .into_iter()
        .map(|file| AttachmentUploadSetFile {
            stored_path: file.stored,
            attached: file.attached,
            metadata_removed: file.metadata_removed,
            warnings: file.warnings,
        })
        .collect();
    Ok(AttachmentUploadSetResponse { files, changed, task })
}

fn upload_error(failure: UploadFailure) -> LoTaRError {
    match failure {
        UploadFailure::Rejected(message) => LoTaRError::Message(message),
        UploadFailure::Store(err) | UploadFailure::Failed(err) => err,
    }
}

/// [`store_upload`] through the running instance, else in the files with the
/// post-commit hooks run here.
pub fn upload(storage: &mut Storage, id: &str, files: Vec<UploadFile>, replace: &[String], note: &dyn Fn(&str)) -> LoTaRResult<AttachmentUploadSetResponse> {
    let root = storage.root_path.clone();
    let config = project_config(&root, id)?;
    for file in &files {
        AttachmentService::check_upload_size(&config, file.bytes.len()).map_err(upload_error)?;
    }
    if let Some(instance) = crate::services::instance_writes::instance_for(&root, project_of(&root, id).as_deref(), note) {
        let encoded: usize = files.iter().map(|file| file.bytes.len().div_ceil(3) * 4).sum();
        // Leaves room for the names around the content.
        if encoded > MAX_UPLOAD_BODY_BYTES - 1024 * 1024 {
            return Err(format!(
                "These files are too large for one upload through the running instance: at most {} MiB together. Upload fewer at a time",
                (MAX_UPLOAD_BODY_BYTES / 4 * 3 - 1024 * 1024) / (1024 * 1024)
            )
            .into());
        }
        let encode = |file: &UploadFile| UploadSetFile {
            filename: file.filename.clone(),
            content_base64: base64::engine::general_purpose::STANDARD.encode(&file.bytes),
        };
        let request = AttachmentUploadSetRequest { id: id.to_string(), files: files.iter().map(encode).collect(), replace: replace.to_vec() };
        if let Some(answer) = instance.post("/api/tasks/attachments/upload-set", &json!(request))? {
            return data(answer);
        }
    }
    store_upload(storage, id, files, replace, &|storage, outcome| ReferenceService::dispatch_post_commit(storage, outcome))
}
