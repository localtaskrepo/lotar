use crate::cli::args::{TaskReferenceAction, TaskReferenceArgs, TaskReferenceKind, TaskReferenceKindAdd, TaskReferenceKindRemove, TaskReferenceListArgs};
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::elsewhere::ReadTarget;
use crate::cli::handlers::task::errors::TaskStorageAction;
use crate::cli::handlers::task::mutation::{load_task, load_task_including_deleted};
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::attachment_service::{AttachmentService, UploadFile};
use crate::services::reference_writes;
use crate::types::ReferenceKind;
use crate::workspace::TasksDirectoryResolver;
use serde::Serialize;
use serde_json::json;
use std::path::{Path, PathBuf};

pub fn handle_reference(args: TaskReferenceArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let (add, kind, id, value) = match args.action {
        TaskReferenceAction::List(list_args) => return handle_list(&list_args, project, resolver, renderer),
        TaskReferenceAction::Add(add_args) => match add_args.kind {
            TaskReferenceKindAdd::Upload { id, paths, replace } => return handle_upload(&id, &paths, &replace, project, resolver, renderer),
            TaskReferenceKindAdd::Link { id, url } => (true, ReferenceKind::Link, id, url),
            TaskReferenceKindAdd::File { id, path } => (true, ReferenceKind::File, id, path),
            TaskReferenceKindAdd::Attachment { id, name } => (true, ReferenceKind::Attachment, id, name),
            TaskReferenceKindAdd::Code { id, code } => (true, ReferenceKind::Code, id, code),
        },
        TaskReferenceAction::Remove(remove_args) => match remove_args.kind {
            TaskReferenceKindRemove::Link { id, url } => (false, ReferenceKind::Link, id, url),
            TaskReferenceKindRemove::File { id, path } => (false, ReferenceKind::File, id, path),
            TaskReferenceKindRemove::Attachment { id, name } => (false, ReferenceKind::Attachment, id, name),
            TaskReferenceKindRemove::Code { id, code } => (false, ReferenceKind::Code, id, code),
        },
    };
    let mut ctx = TaskCommandContext::new(resolver, project, Some(&id))?;
    let loaded = load_task(&mut ctx, &id, project)?;
    let change = reference_writes::change(&mut ctx.storage, &loaded.full_id, kind, &value, add, &|note| renderer.log_info(note))?;
    let action = if add { "add" } else { "remove" };
    emit_reference_result(renderer, action, kind.as_str(), &loaded.full_id, &value, change.changed, &change.task)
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
        let config = reference_writes::project_config(ctx.storage_root(), &task.id)?;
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
/// checks, metadata stripping and dedup as uploads from the web UI. Several
/// files are attached with one write of the task, all of them or none.
fn handle_upload(
    task_id: &str,
    paths: &[String],
    replace: &[String],
    project: Option<&str>,
    resolver: &TasksDirectoryResolver,
    renderer: &OutputRenderer,
) -> LoTaRResult<()> {
    if paths.len() > 1 && !replace.is_empty() {
        return Err("--replace works with one file: replace one at a time".to_string().into());
    }
    let single = match paths {
        [path] => Some(read_upload(path)?),
        _ => None,
    };
    let mut ctx = TaskCommandContext::new(resolver, project, Some(task_id))?;
    let loaded = load_task(&mut ctx, task_id, project)?;
    let files = match single {
        Some(file) => vec![file],
        None => read_upload_set(paths, &reference_writes::project_config(ctx.storage_root(), &loaded.full_id)?)?,
    };
    let filenames: Vec<String> = files.iter().map(|file| file.filename.clone()).collect();

    let upload = reference_writes::upload(&mut ctx.storage, &loaded.full_id, files, replace, &|note| renderer.log_info(note))?;
    for warning in upload.files.iter().flat_map(|file| &file.warnings) {
        renderer.emit_warning(format_args!("{warning}"));
    }
    if let ([filename], [file]) = (filenames.as_slice(), upload.files.as_slice()) {
        let stored = &file.stored_path;
        if !matches!(renderer.format, OutputFormat::Json) {
            // The stored name is what descriptions and comments link to (DEV-1442).
            renderer.emit_info(format_args!("Stored as {stored}"));
            renderer.emit_info(format_args!("Link it in a comment or description: {}", attachment_markdown(filename, stored)));
        }
        return emit_reference_result(renderer, "add", "attachment", &loaded.full_id, stored, upload.changed, &upload.task);
    }
    let attached = upload.files.iter().filter(|file| file.attached).count();
    if matches!(renderer.format, OutputFormat::Json) {
        let listed: Vec<_> =
            paths.iter().zip(&upload.files).map(|(path, file)| json!({ "path": path, "value": file.stored_path, "changed": file.attached })).collect();
        renderer.emit_json(&json!({
            "action": "add",
            "kind": "attachment",
            "task_id": loaded.full_id,
            "files": listed,
            "changed": upload.changed,
            "task": upload.task,
        }));
    } else {
        for (filename, file) in filenames.iter().zip(&upload.files) {
            let stored = &file.stored_path;
            let note = if file.attached { "" } else { " (already attached)" };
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
