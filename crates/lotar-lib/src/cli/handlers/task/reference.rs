use crate::cli::args::{TaskReferenceAction, TaskReferenceArgs, TaskReferenceKind, TaskReferenceKindAdd, TaskReferenceKindRemove, TaskReferenceListArgs};
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::elsewhere::ReadTarget;
use crate::cli::handlers::task::errors::TaskStorageAction;
use crate::cli::handlers::task::mutation::{load_task, load_task_including_deleted};
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::attachment_service::{AttachmentService, StoredUpload, UploadFile};
use crate::services::reference_service::ReferenceService;
use crate::workspace::TasksDirectoryResolver;
use crate::workspace::code_repo_root;
use serde::Serialize;
use serde_json::json;
use std::path::{Path, PathBuf};

pub fn handle_reference(args: TaskReferenceArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    match args.action {
        TaskReferenceAction::List(list_args) => handle_list(&list_args, project, resolver, renderer),
        TaskReferenceAction::Add(add_args) => match add_args.kind {
            TaskReferenceKindAdd::Link { id, url } => handle_add_link(&id, &url, project, resolver, renderer),
            TaskReferenceKindAdd::File { id, path } => handle_add_file(&id, &path, project, resolver, renderer),
            TaskReferenceKindAdd::Attachment { id, name } => handle_add_attachment(&id, &name, project, resolver, renderer),
            TaskReferenceKindAdd::Upload { id, paths, replace } => handle_upload_attachment(&id, &paths, &replace, project, resolver, renderer),
            TaskReferenceKindAdd::Code { id, code } => handle_add_code(&id, &code, project, resolver, renderer),
        },
        TaskReferenceAction::Remove(remove_args) => match remove_args.kind {
            TaskReferenceKindRemove::Link { id, url } => handle_remove_link(&id, &url, project, resolver, renderer),
            TaskReferenceKindRemove::File { id, path } => handle_remove_file(&id, &path, project, resolver, renderer),
            TaskReferenceKindRemove::Attachment { id, name } => handle_remove_attachment(&id, &name, project, resolver, renderer),
            TaskReferenceKindRemove::Code { id, code } => handle_remove_code(&id, &code, project, resolver, renderer),
        },
    }
}

/// One reference of `lotar task reference list` (DEV-2477).
#[derive(Serialize)]
struct ListedReference {
    kind: &'static str,
    value: String,
    #[serde(flatten)]
    stored: Option<StoredFile>,
}

/// Where an attachment's file is, or would be when it is missing.
#[derive(Serialize)]
struct StoredFile {
    path: PathBuf,
    exists: bool,
}

impl StoredFile {
    fn find(root: &Path, name: &str) -> LoTaRResult<Self> {
        if let Some(path) = AttachmentService::resolve_attachment_path(root, name).ok().filter(|path| path.is_file()) {
            return Ok(Self { path, exists: true });
        }
        Ok(Self { path: std::path::absolute(root.join(name))?, exists: false })
    }
}

/// Finds the task as `lotar show` does: archived, soft-deleted and other
/// repos' tasks too. Only reads, so a store that isn't there stays so.
fn handle_list(args: &TaskReferenceListArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let target = ReadTarget::find(&args.id, resolver)?;
    let mut ctx = TaskCommandContext::for_reading(&target.resolver, project, Some(&target.id))?;
    let task = load_task_including_deleted(&mut ctx, &target.id, project).map_err(|e| target.explain(e.to_string()))?.task;

    let wanted: Vec<(TaskReferenceKind, &str)> = task
        .references
        .iter()
        .flat_map(|reference| reference.values())
        .map(|(kind, value)| (TaskReferenceKind::from(kind), value))
        .filter(|(kind, _)| args.kinds.is_empty() || args.kinds.contains(kind))
        .collect();
    let store = if wanted.iter().any(|(kind, _)| *kind == TaskReferenceKind::Attachment) {
        let config = task_project_config(ctx.storage_root(), &task.id)?;
        Some(AttachmentService::compute_attachments_root(ctx.storage_root(), &config)?)
    } else {
        None
    };
    let mut listed = Vec::with_capacity(wanted.len());
    for (kind, value) in wanted {
        let stored = match &store {
            Some(root) if kind == TaskReferenceKind::Attachment => Some(StoredFile::find(root, value)?),
            _ => None,
        };
        listed.push(ListedReference { kind: kind.as_str(), value: value.to_string(), stored });
    }

    if matches!(renderer.format, OutputFormat::Json) {
        renderer.emit_json(&json!({ "task_id": task.id, "references": listed }));
        return Ok(());
    }
    target.announce(renderer);
    if listed.is_empty() {
        let kinds: Vec<_> = args.kinds.iter().map(|kind| kind.as_str()).collect();
        let which = if kinds.is_empty() { String::new() } else { format!("{} ", kinds.join(" or ")) };
        renderer.emit_info(format_args!("No {which}references for {}.", task.id));
    }
    for ListedReference { kind, value, stored } in &listed {
        let file = match stored {
            Some(StoredFile { path, exists: true }) => format!("  {}", path.display()),
            Some(StoredFile { path, exists: false }) => format!("  missing: {}", path.display()),
            None => String::new(),
        };
        renderer.emit_raw_stdout(format_args!("{kind}: {value}{file}"));
    }
    Ok(())
}

fn handle_add_link(task_id: &str, url: &str, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let mut ctx = TaskCommandContext::new(resolver, project, Some(task_id))?;
    let loaded = load_task(&mut ctx, task_id, project)?;

    let outcome = ReferenceService::attach_link_reference(&mut ctx.storage, &loaded.full_id, url)?;
    ReferenceService::dispatch_post_commit(&mut ctx.storage, &outcome);

    emit_reference_result(renderer, "add", "link", &loaded.full_id, url, outcome.changed, &outcome.task)
}

fn handle_remove_link(task_id: &str, url: &str, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let mut ctx = TaskCommandContext::new(resolver, project, Some(task_id))?;
    let loaded = load_task(&mut ctx, task_id, project)?;

    let outcome = ReferenceService::detach_link_reference(&mut ctx.storage, &loaded.full_id, url)?;
    ReferenceService::dispatch_post_commit(&mut ctx.storage, &outcome);

    emit_reference_result(renderer, "remove", "link", &loaded.full_id, url, outcome.changed, &outcome.task)
}

fn handle_add_code(task_id: &str, code: &str, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let mut ctx = TaskCommandContext::new(resolver, project, Some(task_id))?;
    let loaded = load_task(&mut ctx, task_id, project)?;

    let repo_root = code_repo_root(ctx.storage_root()).ok_or_else(|| "Unable to locate git repository".to_string())?;

    let outcome = ReferenceService::attach_code_reference(&mut ctx.storage, &repo_root, &loaded.full_id, code)?;
    ReferenceService::dispatch_post_commit(&mut ctx.storage, &outcome);

    emit_reference_result(renderer, "add", "code", &loaded.full_id, code, outcome.changed, &outcome.task)
}

fn handle_remove_code(task_id: &str, code: &str, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let mut ctx = TaskCommandContext::new(resolver, project, Some(task_id))?;
    let loaded = load_task(&mut ctx, task_id, project)?;

    let outcome = ReferenceService::detach_code_reference(&mut ctx.storage, &loaded.full_id, code)?;
    ReferenceService::dispatch_post_commit(&mut ctx.storage, &outcome);

    emit_reference_result(renderer, "remove", "code", &loaded.full_id, code, outcome.changed, &outcome.task)
}

/// Resolve the attachments store root configured for the task's project.
fn attachments_root_for(storage_root: &std::path::Path, task_id: &str) -> std::path::PathBuf {
    let project = crate::storage::TaskId::parse(task_id).ok().map(|parsed| parsed.project);
    let config = crate::config::resolution::config_for_project(storage_root, project.as_deref())
        .unwrap_or_else(|_| crate::config::types::ResolvedConfig::from_global(crate::config::types::GlobalConfig::default()));
    AttachmentService::resolve_attachments_root(storage_root, &config).unwrap_or_else(|_| storage_root.join("@attachments"))
}

fn handle_add_file(task_id: &str, path: &str, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let mut ctx = TaskCommandContext::new(resolver, project, Some(task_id))?;
    let loaded = load_task(&mut ctx, task_id, project)?;

    let repo_root = code_repo_root(ctx.storage_root()).ok_or_else(|| "Unable to locate git repository".to_string())?;

    // Repository file references can never target the attachments store
    // (the service guard rejects store paths), so no store lock is taken.
    let outcome = ReferenceService::attach_file_reference(&mut ctx.storage, &repo_root, &loaded.full_id, path)?;
    ReferenceService::dispatch_post_commit(&mut ctx.storage, &outcome);

    emit_reference_result(renderer, "add", "file", &loaded.full_id, path, outcome.changed, &outcome.task)
}

fn handle_remove_file(task_id: &str, path: &str, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let mut ctx = TaskCommandContext::new(resolver, project, Some(task_id))?;
    let loaded = load_task(&mut ctx, task_id, project)?;

    let repo_root = code_repo_root(ctx.storage_root()).ok_or_else(|| "Unable to locate git repository".to_string())?;

    // Repository file references can never target the attachments store
    // (the service guard rejects store paths), so no store lock is taken.
    let outcome = ReferenceService::detach_file_reference(&mut ctx.storage, &repo_root, &loaded.full_id, path)?;
    ReferenceService::dispatch_post_commit(&mut ctx.storage, &outcome);

    emit_reference_result(renderer, "remove", "file", &loaded.full_id, path, outcome.changed, &outcome.task)
}

/// Read a local file to upload; the error names the path.
fn read_upload(path: &str) -> Result<UploadFile, String> {
    let source = std::path::Path::new(path);
    let filename = source
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .ok_or_else(|| format!("'{path}' is not a file name"))?
        .to_string();
    let bytes = std::fs::read(source).map_err(|e| format!("Cannot read '{path}': {e}"))?;
    Ok(UploadFile { filename, bytes })
}

/// Read every file of a set, or name each one that can't be uploaded and why
/// (DEV-1598).
fn read_upload_set(paths: &[String], config: &crate::config::types::ResolvedConfig) -> Result<Vec<UploadFile>, String> {
    // Uploads turned off refuse every size: say so once, not per file.
    AttachmentService::check_upload_size(config, 0).map_err(|e| e.to_string())?;
    let mut files = Vec::with_capacity(paths.len());
    let mut failures = Vec::new();
    for path in paths {
        let checked = if std::path::Path::new(path).is_dir() {
            Err(format!("'{path}' is a folder, not a file"))
        } else {
            read_upload(path).and_then(|file| match AttachmentService::check_upload_size(config, file.bytes.len()) {
                Ok(()) => Ok(file),
                Err(e) => Err(format!("'{path}': {e}")),
            })
        };
        match checked {
            Ok(file) => files.push(file),
            Err(reason) => failures.push(reason),
        }
    }
    if failures.is_empty() {
        return Ok(files);
    }
    Err(format!("Nothing attached, {} of {} files can't be uploaded:\n  {}", failures.len(), paths.len(), failures.join("\n  ")))
}

/// Upload local files as managed attachments (DEV-224, DEV-1598): the same
/// checks, metadata stripping and dedup as uploads from the web UI.
fn handle_upload_attachment(
    task_id: &str,
    paths: &[String],
    replace: &[String],
    project: Option<&str>,
    resolver: &TasksDirectoryResolver,
    renderer: &OutputRenderer,
) -> LoTaRResult<()> {
    let [path] = paths else {
        if !replace.is_empty() {
            return Err("--replace works with one file: replace one at a time".to_string().into());
        }
        return handle_upload_set(task_id, paths, project, resolver, renderer);
    };
    let UploadFile { filename, bytes } = read_upload(path)?;

    let mut ctx = TaskCommandContext::new(resolver, project, Some(task_id))?;
    // Resolves the task first, so an unknown ID never stores a blob.
    let loaded = load_task(&mut ctx, task_id, project)?;
    // A replaced name the task doesn't carry is a typo: refuse before storing.
    let attached: Vec<&str> = loaded.task.references.iter().filter_map(|r| r.attachment.as_deref()).collect();
    if let Some(missing) = replace.iter().find(|name| !attached.contains(&name.trim())) {
        return Err(format!("{} has no attachment '{}' to replace", loaded.full_id, missing.trim()).into());
    }
    let storage_root = ctx.storage_root().to_path_buf();
    let config = task_project_config(&storage_root, &loaded.full_id)?;

    let upload = AttachmentService::upload_and_attach(&storage_root, &config, &loaded.full_id, &filename, bytes).map_err(|e| e.to_string())?;
    // The store guard has dropped: post-commit hooks are safe to run.
    ReferenceService::dispatch_post_commit(&mut ctx.storage, &upload.attach);
    let mut attach = upload.attach;
    if !replace.is_empty() {
        let root = attachments_root_for(&storage_root, &loaded.full_id);
        let replaced = {
            let _store_guard = AttachmentService::lock_store(&root)?;
            AttachmentService::replace_managed_references(&mut ctx.storage, &loaded.full_id, &upload.stored, replace)?
        };
        ReferenceService::dispatch_post_commit(&mut ctx.storage, &replaced);
        attach = crate::services::reference_service::ReferenceMutationOutcome { changed: attach.changed || replaced.changed, ..replaced };
    }
    for warning in &upload.warnings {
        renderer.emit_warning(format_args!("{warning}"));
    }
    if !matches!(renderer.format, OutputFormat::Json) {
        // The stored name is what descriptions and comments link to (DEV-1442).
        renderer.emit_info(format_args!("Stored as {}", upload.stored));
        renderer.emit_info(format_args!("Link it in a comment or description: {}", attachment_markdown(&filename, &upload.stored)));
    }
    emit_reference_result(renderer, "add", "attachment", &loaded.full_id, &upload.stored, attach.changed, &attach.task)
}

/// The configuration of the task's project, which names its attachments store.
fn task_project_config(storage_root: &std::path::Path, task_id: &str) -> Result<crate::config::types::ResolvedConfig, String> {
    let parsed = crate::storage::TaskId::parse(task_id).map_err(|e| e.to_string())?;
    crate::config::resolution::config_for_project(storage_root, Some(&parsed.project)).map_err(|e| format!("Failed to load project config: {e}"))
}

/// Upload several files with one write of the task: all of them or none
/// (DEV-1598).
fn handle_upload_set(task_id: &str, paths: &[String], project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let mut ctx = TaskCommandContext::new(resolver, project, Some(task_id))?;
    let loaded = load_task(&mut ctx, task_id, project)?;
    let storage_root = ctx.storage_root().to_path_buf();
    let config = task_project_config(&storage_root, &loaded.full_id)?;
    let files = read_upload_set(paths, &config)?;
    let filenames: Vec<String> = files.iter().map(|file| file.filename.clone()).collect();

    let upload = AttachmentService::upload_all_and_attach(&storage_root, &config, &loaded.full_id, files).map_err(|e| e.to_string())?;
    // The store guard has dropped: post-commit hooks are safe to run.
    ReferenceService::dispatch_post_commit(&mut ctx.storage, &upload.attach);

    for warning in upload.files.iter().flat_map(|file| &file.warnings) {
        renderer.emit_warning(format_args!("{warning}"));
    }
    let attached = upload.files.iter().filter(|file| file.attached).count();
    if matches!(renderer.format, OutputFormat::Json) {
        let listed: Vec<_> =
            paths.iter().zip(&upload.files).map(|(path, file)| json!({ "path": path, "value": file.stored, "changed": file.attached })).collect();
        renderer.emit_json(&json!({
            "action": "add",
            "kind": "attachment",
            "task_id": loaded.full_id,
            "files": listed,
            "changed": upload.attach.changed,
            "task": upload.attach.task,
        }));
    } else {
        for (filename, StoredUpload { stored, attached, .. }) in filenames.iter().zip(&upload.files) {
            let note = if *attached { "" } else { " (already attached)" };
            renderer.emit_info(format_args!("Stored as {stored}{note}: {}", attachment_markdown(filename, stored)));
        }
        let plural = if attached == 1 { "" } else { "s" };
        let known = upload.files.len() - attached;
        let rest = if known == 0 { String::new() } else { format!(", {known} already attached") };
        renderer.emit_success(format_args!("Attached {attached} file{plural}{rest}"));
    }
    renderer.log_info(format_args!("task.reference: action=add kind=attachment task_id={} files={} attached={attached}", loaded.full_id, paths.len()));
    Ok(())
}

/// Markdown that shows a stored attachment in the web UI: a picture for
/// images, else a link, captioned with the uploaded file's name.
fn attachment_markdown(filename: &str, stored: &str) -> String {
    let stem = std::path::Path::new(filename).file_stem().and_then(|stem| stem.to_str()).unwrap_or(filename);
    let caption: String = stem.chars().filter(|c| !matches!(c, '[' | ']')).collect();
    let picture = if crate::services::task_query::is_image_name(stored) { "!" } else { "" };
    format!("{picture}[{caption}](attachment:{stored})")
}

/// Managed attachment references serialize with upload/remove reclamation
/// under the store coordination lock (store-lock -> task-lock order).
fn handle_add_attachment(task_id: &str, name: &str, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let mut ctx = TaskCommandContext::new(resolver, project, Some(task_id))?;
    let loaded = load_task(&mut ctx, task_id, project)?;

    let root = attachments_root_for(ctx.storage_root(), &loaded.full_id);
    let outcome = {
        let _store_guard = AttachmentService::lock_store(&root)?;
        // Fail closed when the named blob is not present in the store.
        AttachmentService::resolve_attachment_path(&root, name).map_err(|e| e.to_string())?;

        AttachmentService::attach_managed_reference(&mut ctx.storage, &loaded.full_id, name)?
    };
    // The store guard has dropped: post-commit hooks are safe to run.
    ReferenceService::dispatch_post_commit(&mut ctx.storage, &outcome);

    emit_reference_result(renderer, "add", "attachment", &loaded.full_id, name, outcome.changed, &outcome.task)
}

/// Managed attachment reference detach; store lock held for parity with
/// upload/remove reclamation, though detach itself never deletes blobs.
fn handle_remove_attachment(task_id: &str, name: &str, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let mut ctx = TaskCommandContext::new(resolver, project, Some(task_id))?;
    let loaded = load_task(&mut ctx, task_id, project)?;

    let root = attachments_root_for(ctx.storage_root(), &loaded.full_id);
    let outcome = {
        let _store_guard = AttachmentService::lock_store(&root)?;

        AttachmentService::detach_managed_reference(&mut ctx.storage, &loaded.full_id, name)?
    };
    // The store guard has dropped: post-commit hooks are safe to run.
    ReferenceService::dispatch_post_commit(&mut ctx.storage, &outcome);

    emit_reference_result(renderer, "remove", "attachment", &loaded.full_id, name, outcome.changed, &outcome.task)
}

fn emit_reference_result(
    renderer: &OutputRenderer,
    action: &str,
    kind: &str,
    task_id: &str,
    value: &str,
    changed: bool,
    task: &crate::api_types::TaskDTO,
) -> LoTaRResult<()> {
    match renderer.format {
        OutputFormat::Json => {
            let payload = json!({
                "action": action,
                "kind": kind,
                "task_id": task_id,
                "value": value,
                "changed": changed,
                "task": task,
            });
            renderer.emit_json(&payload);
        }
        _ => {
            if changed {
                renderer.emit_success(format_args!("{}: {} reference updated for {}", action, kind, task_id));
            } else {
                renderer.emit_info(format_args!("{}: {} reference already in desired state for {}", action, kind, task_id));
            }
        }
    }

    renderer.log_info(format_args!("task.reference: action={} kind={} task_id={} changed={}", action, kind, task_id, changed));

    // Ensure storage changes are flushed via drop; no explicit action required.
    // Keep a no-op reference to TaskStorageAction to satisfy consistency with other mutation handlers.
    let _ = TaskStorageAction::Update;

    Ok(())
}
