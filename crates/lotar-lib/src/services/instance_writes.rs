//! Writes through the running instance (DEV-1030).
//!
//! When a `lotar serve` instance serves the tasks folder, the CLI and the
//! MCP server send their task writes to its REST API, so its automation
//! rules, live events and queue see each change once, in one process. The
//! instance's record beside the queue names its address
//! ([`crate::services::instance::instance_url`]). No running instance, or
//! one that refuses the connection: the change is written to the files here,
//! as before. A request the instance received and failed is not written
//! again here: that could apply it twice.

use crate::api_types::{JobOutcome, TaskCommentResponse, TaskCreate, TaskDTO, TaskDeleteResponse, TaskMoveRequest, TaskMoveResponse, TaskUpdate};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::task_questions::{AddedComment, CommentRequest};
use crate::services::task_service::{TaskService, TaskUpdateContext, TaskUpdateReceipt};
use crate::storage::manager::Storage;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long the instance may take to accept the connection before the
/// change is written to the files instead.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// A write runs the instance's automation rules before it answers.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

/// The process said once where its writes go.
static NOTED: AtomicBool = AtomicBool::new(false);

/// The running instance a write goes to.
pub struct Instance {
    url: String,
    actor: Option<String>,
}

/// The running instance that serves `tasks_dir` and accepts a connection
/// now; `None` writes the files here. `note` hears once per process where
/// the writes go (the CLI shows it with `--verbose`).
pub fn instance_for(tasks_dir: &Path, project: Option<&str>, note: &dyn Fn(&str)) -> Option<Instance> {
    let Some(url) = crate::services::instance::instance_url(tasks_dir) else {
        if !NOTED.swap(true, Ordering::Relaxed) {
            note("No instance serves this folder; writing the task files directly");
        }
        return None;
    };
    let reachable = reachable(&url);
    if !NOTED.swap(true, Ordering::Relaxed) {
        if reachable {
            note(&format!("Writing through the running instance at {url}"));
        } else {
            note(&format!("The instance at {url} does not answer; writing the task files directly"));
        }
    }
    reachable.then(|| Instance { url, actor: crate::utils::identity::resolve_current_user_for_project(Some(tasks_dir), project) })
}

/// Whether a running instance serves `tasks_dir`. It may hold a job for a
/// ticket queued in its memory, which this process can't see, so a change
/// back to the current value goes to it to drop what that job recorded
/// (DEV-1296).
pub fn served(tasks_dir: &Path) -> bool {
    crate::services::instance::instance_url(tasks_dir).is_some()
}

fn reachable(url: &str) -> bool {
    let authority = url.split_once("://").map_or(url, |(_, rest)| rest).split('/').next().unwrap_or_default();
    authority.to_socket_addrs().is_ok_and(|mut addresses| addresses.any(|address| TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).is_ok()))
}

impl Instance {
    /// POST `body` to `path`; the answer's JSON, or the error it names.
    fn post(&self, path: &str, body: &serde_json::Value) -> LoTaRResult<serde_json::Value> {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(REQUEST_TIMEOUT)).http_status_as_error(false).build().into();
        let mut request = agent.post(format!("{}{path}", self.url));
        if let Some(actor) = &self.actor {
            request = request.header(crate::api_server::CALLER_HEADER, actor);
        }
        // The rules the write fires run in the instance, as part of this
        // process's agent job, if any (DEV-320, DEV-525).
        for var in crate::utils::identity::JOB_VARS {
            if let Some(value) = crate::utils::identity::job_var(var) {
                request = request.header(crate::api_server::job_header(var), value);
            }
        }
        let mut response = request.send_json(body).map_err(|err| LoTaRError::IoError(std::io::Error::other(format!("the instance at {}: {err}", self.url))))?;
        let status = response.status().as_u16();
        let json: serde_json::Value = response
            .body_mut()
            .read_json()
            .map_err(|err| LoTaRError::SerializationError(format!("the instance at {} answered {status} without JSON: {err}", self.url)))?;
        if (200..300).contains(&status) {
            return Ok(json);
        }
        let message = json["error"]["message"].as_str().unwrap_or("the instance refused the change").to_string();
        Err(error_from(status, message))
    }

    fn update(&self, id: &str, patch: &TaskUpdate) -> LoTaRResult<(TaskDTO, Option<JobOutcome>)> {
        let mut body = serde_json::to_value(patch).map_err(json_error)?;
        if let Some(fields) = body.as_object_mut() {
            // A null clears a field over REST; a field the patch leaves alone is left out.
            fields.retain(|_, value| !value.is_null());
            fields.insert("id".into(), id.into());
        }
        let mut json = self.post("/api/tasks/update", &body)?;
        let dto = serde_json::from_value(json["data"].take()).map_err(json_error)?;
        let deferred = serde_json::from_value(json["deferred"].take()).map_err(json_error)?;
        Ok((dto, deferred))
    }

    fn comment(&self, id: &str, request: &CommentRequest) -> LoTaRResult<AddedComment> {
        let mut body = request.to_json();
        body["id"] = id.into();
        let response: TaskCommentResponse = serde_json::from_value(self.post("/api/tasks/comment", &body)?).map_err(json_error)?;
        Ok(AddedComment { dto: response.data, identical_open: response.open_question })
    }
}

#[expect(clippy::needless_pass_by_value, reason = "used as a map_err function")]
fn json_error(err: serde_json::Error) -> LoTaRError {
    LoTaRError::SerializationError(err.to_string())
}

/// The error a REST answer names, as the service here would have returned it.
fn error_from(status: u16, message: String) -> LoTaRError {
    let cleanup = message.strip_prefix("Sprint #").and_then(|rest| rest.split_once(crate::errors::SPRINT_CLEANUP_FAILED));
    if let Some((sprint, cause)) = cleanup
        && let Ok(sprint) = sprint.parse()
    {
        return LoTaRError::SprintCleanupFailed { sprint, source: Box::new(error_from(status, cause.to_string())) };
    }
    let strip = |prefix: &str| message.strip_prefix(prefix).map(str::to_string);
    match status {
        404 => strip("Project not found: ")
            .map_or_else(|| LoTaRError::TaskNotFound(strip("Task not found: ").unwrap_or(message.clone())), LoTaRError::ProjectNotFound),
        409 => LoTaRError::Conflict(message),
        400 => strip("Invalid task ID: ").map_or_else(|| LoTaRError::ValidationError(message.clone()), LoTaRError::InvalidTaskId),
        _ => match strip("IO error: ") {
            Some(io) => LoTaRError::IoError(std::io::Error::other(io)),
            None => LoTaRError::SerializationError(strip("Serialization error: ").unwrap_or(message)),
        },
    }
}

/// Send `body` to the running instance's `path` when one serves the folder
/// at `root` and return its whole JSON answer; `None` when no instance
/// answers, so the caller writes the files itself (DEV-1171). A sprint or
/// release change names the folder, whose records it changes, also on a hub
/// (DEV-1460).
pub fn send(root: &Path, project: Option<&str>, note: &dyn Fn(&str), path: &str, body: &serde_json::Value) -> Option<LoTaRResult<serde_json::Value>> {
    let instance = instance_for(root, project, note)?;
    if path.starts_with("/api/sprints/") || path.starts_with("/api/releases/") {
        return Some(instance.post(&with_folder(path, root), body));
    }
    Some(instance.post(path, body))
}

/// The `data` of the instance's answer to `body` at `path`, or what `local`
/// returns when no instance serves the folder at `root` (DEV-1171).
pub fn forward<T: serde::de::DeserializeOwned>(
    root: &Path,
    project: Option<&str>,
    note: &dyn Fn(&str),
    path: &str,
    body: &serde_json::Value,
    local: impl FnOnce() -> LoTaRResult<T>,
) -> LoTaRResult<T> {
    match send(root, project, note, path, body) {
        Some(answer) => data(answer?),
        None => local(),
    }
}

/// The `data` field of an instance's answer.
pub fn data<T: serde::de::DeserializeOwned>(mut answer: serde_json::Value) -> LoTaRResult<T> {
    serde_json::from_value(answer["data"].take()).map_err(json_error)
}

/// A task change the instance answers with the task: `changed` compares the
/// task's `modified` before and after, as the update receipt does.
fn forward_receipt(
    storage: &mut Storage,
    id: &str,
    project: Option<&str>,
    note: &dyn Fn(&str),
    path: &str,
    body: &serde_json::Value,
    local: impl FnOnce(&mut Storage) -> LoTaRResult<TaskUpdateReceipt>,
) -> LoTaRResult<TaskUpdateReceipt> {
    let project = project.map(str::to_string).or_else(|| crate::storage::TaskId::parse(id).ok().map(|parsed| parsed.project));
    let Some(instance) = instance_for(&storage.root_path, project.as_deref(), note) else {
        return local(storage);
    };
    // Archiving keeps `modified`: the whole task tells whether anything changed.
    let before = TaskService::get_including_deleted(storage, id, project.as_deref()).ok().and_then(|task| serde_json::to_value(task).ok());
    let dto: TaskDTO = data(instance.post(path, body)?)?;
    let changed = before != serde_json::to_value(&dto).ok();
    Ok(TaskUpdateReceipt { dto, changed, deferred: None })
}

/// The project of a task id, for the identity the instance gets.
fn project_of(id: &str) -> Option<String> {
    crate::storage::TaskId::parse(id).ok().map(|parsed| parsed.project)
}

/// `?project=` for routes that scope an id to a project.
fn with_project(path: &str, project: Option<&str>) -> String {
    match project {
        Some(project) => format!("{path}?project={project}"),
        None => path.to_string(),
    }
}

/// `?folder=<tasks_dir>`: a hub sends an unscoped relationship repair and
/// sprint and release changes to the served folder at `tasks_dir`, not to
/// its own (DEV-1425, DEV-1460).
pub(crate) fn with_folder(path: &str, tasks_dir: &Path) -> String {
    let folder = tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf());
    let encoded: String = folder
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => char::from(*byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect();
    format!("{path}?folder={encoded}")
}

/// A creation as `/api/tasks/add` reads it: a field left unset is left out.
/// The reporter, and the type, priority, status and tags the branch and
/// folder suggest, are the ones the service here would pick, from this
/// process's configuration, identity and checkout, not the instance's: the
/// instance infers nothing for a forwarded write (DEV-1171).
fn create_body(root: &Path, request: &TaskCreate) -> LoTaRResult<serde_json::Value> {
    use crate::utils::task_intel;
    let mut request = request.clone();
    let project = TaskService::resolve_create_project(root, request.project.clone());
    let config = TaskService::resolve_config_for_mutation(root, &project)?;
    if request.reporter.as_deref().is_none_or(|reporter| reporter.trim().is_empty()) && config.auto_set_reporter {
        request.reporter = config
            .default_reporter
            .as_deref()
            .map(str::trim)
            .filter(|reporter| !reporter.is_empty())
            .and_then(|reporter| crate::utils::identity::resolve_me_alias_for_project(reporter, Some(root), Some(&project)))
            .or_else(|| crate::utils::identity::resolve_current_user_for_project(Some(root), Some(&project)));
    }
    if request.priority.is_none() {
        request.priority = task_intel::infer_priority_from_branch(&config).map(|priority| priority.as_str().to_string());
    }
    if request.task_type.is_none() {
        request.task_type = task_intel::infer_task_type_from_branch(&config).map(|task_type| task_type.as_str().to_string());
    }
    if request.status.is_none() {
        request.status = task_intel::infer_status_from_branch(&config)
            .filter(|status| crate::types::TaskStatus::parse_with_config(status.as_str(), &config).is_ok())
            .map(|status| status.as_str().to_string());
    }
    // As the service does: with no tags given, the default tags and the
    // folder's tag.
    if request.tags.iter().all(|tag| tag.trim().is_empty())
        && let Some(label) = task_intel::auto_tag_from_path(&config)
    {
        let mut tags = config.default_tags.clone();
        if !tags.iter().any(|existing| existing.eq_ignore_ascii_case(&label)) {
            tags.push(label);
        }
        request.tags = tags;
    }
    let mut body = serde_json::to_value(&request).map_err(json_error)?;
    if let Some(fields) = body.as_object_mut() {
        fields.retain(|_, value| !value.is_null());
    }
    Ok(body)
}

/// [`TaskService::create`], through the running instance when one serves the folder.
pub fn create(storage: &mut Storage, request: TaskCreate, note: &dyn Fn(&str)) -> LoTaRResult<TaskDTO> {
    let Some(instance) = instance_for(&storage.root_path, request.project.as_deref(), note) else {
        return TaskService::create(storage, request);
    };
    data(instance.post("/api/tasks/add", &create_body(&storage.root_path, &request)?)?)
}

/// [`FindingService::report`](crate::services::finding_service::FindingService::report),
/// through the running instance when one serves the folder.
pub fn report_finding(
    storage: &mut Storage,
    request: TaskCreate,
    key: &str,
    note: &dyn Fn(&str),
) -> LoTaRResult<(crate::services::finding_service::FindingReport, TaskDTO)> {
    let Some(instance) = instance_for(&storage.root_path, request.project.as_deref(), note) else {
        return crate::services::finding_service::FindingService::report(storage, request, key);
    };
    let mut body = create_body(&storage.root_path, &request)?;
    body["finding"] = key.into();
    let mut answer = instance.post("/api/tasks/add", &body)?;
    let outcome = serde_json::from_value(answer["finding"].take()).map_err(json_error)?;
    Ok((outcome, data(answer)?))
}

/// [`TaskService::delete_with_options`], through the running instance when one serves the folder.
pub fn delete(storage: &mut Storage, id: &str, project: Option<&str>, hard: bool, note: &dyn Fn(&str)) -> LoTaRResult<TaskDeleteResponse> {
    let root = storage.root_path.clone();
    let scope = project.map(str::to_string).or_else(|| project_of(id));
    let body = serde_json::json!({"id": id, "hard": hard});
    forward(&root, scope.as_deref(), note, &with_project("/api/tasks/delete", project), &body, || TaskService::delete_with_options(storage, id, project, hard))
}

/// [`TaskService::restore_with_receipt`], through the running instance when one serves the folder.
pub fn restore(storage: &mut Storage, id: &str, project: Option<&str>, note: &dyn Fn(&str)) -> LoTaRResult<TaskUpdateReceipt> {
    let body = serde_json::json!({"id": id});
    forward_receipt(storage, id, project, note, &with_project("/api/tasks/restore", project), &body, |storage| {
        TaskService::restore_with_receipt(storage, id, project)
    })
}

/// [`TaskService::archive_with_receipt`], through the running instance when one serves the folder.
pub fn archive(storage: &mut Storage, id: &str, project: Option<&str>, archive: bool, note: &dyn Fn(&str)) -> LoTaRResult<TaskUpdateReceipt> {
    let path = if archive { "/api/tasks/archive" } else { "/api/tasks/unarchive" };
    let body = serde_json::json!({"id": id});
    forward_receipt(storage, id, project, note, &with_project(path, project), &body, |storage| TaskService::archive_with_receipt(storage, id, project, archive))
}

/// [`TaskService::move_task`], through the running instance when one serves
/// the folder; a dry run reads the files here.
pub fn move_task(storage: &mut Storage, request: &TaskMoveRequest, note: &dyn Fn(&str)) -> LoTaRResult<TaskMoveResponse> {
    if request.dry_run {
        return TaskService::move_task(storage, request);
    }
    let body = serde_json::to_value(request).map_err(json_error)?;
    let root = storage.root_path.clone();
    forward(&root, project_of(&request.id).as_deref(), note, "/api/tasks/move", &body, || TaskService::move_task(storage, request))
}

/// What a comment edit, delete or restore does.
#[derive(Clone, Copy)]
pub enum CommentChange<'a> {
    Edit(&'a str),
    Delete,
    Restore,
}

/// Edit, delete or restore comment `index`, through the running instance when one serves the folder.
pub fn change_comment(storage: &mut Storage, id: &str, index: usize, change: CommentChange<'_>, note: &dyn Fn(&str)) -> LoTaRResult<TaskUpdateReceipt> {
    let (path, body) = match change {
        CommentChange::Edit(text) => ("/api/tasks/comment/update", serde_json::json!({"id": id, "index": index, "text": text})),
        CommentChange::Delete => ("/api/tasks/comment/delete", serde_json::json!({"id": id, "index": index})),
        CommentChange::Restore => ("/api/tasks/comment/restore", serde_json::json!({"id": id, "index": index})),
    };
    forward_receipt(storage, id, None, note, path, &body, |storage| match change {
        CommentChange::Edit(text) => TaskService::update_comment_with_receipt(storage, id, index, text),
        CommentChange::Delete => TaskService::delete_comment_with_receipt(storage, id, index),
        CommentChange::Restore => TaskService::restore_comment_with_receipt(storage, id, index),
    })
}

/// [`TaskService::update_with_receipt`] with the default context, through
/// the running instance when one serves the folder.
pub fn update(storage: &mut Storage, id: &str, patch: TaskUpdate, note: &dyn Fn(&str)) -> LoTaRResult<TaskUpdateReceipt> {
    let project = crate::storage::TaskId::parse(id).ok().map(|parsed| parsed.project);
    let Some(instance) = instance_for(&storage.root_path, project.as_deref(), note) else {
        return TaskService::update_with_receipt(storage, id, patch, TaskUpdateContext::default());
    };
    let before = TaskService::get(storage, id, project.as_deref()).ok().map(|task| task.modified);
    let (dto, deferred) = instance.update(id, &patch)?;
    let changed = before.as_deref() != Some(dto.modified.as_str());
    Ok(TaskUpdateReceipt { dto, changed, deferred })
}

/// [`TaskService::add_comment_request`], through the running instance when
/// one serves the folder.
pub fn comment(storage: &mut Storage, id: &str, request: CommentRequest, note: &dyn Fn(&str)) -> LoTaRResult<AddedComment> {
    let project = crate::storage::TaskId::parse(id).ok().map(|parsed| parsed.project);
    match instance_for(&storage.root_path, project.as_deref(), note) {
        Some(instance) => instance.comment(id, &request),
        None => TaskService::add_comment_request(storage, id, request),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rest_error_reads_as_the_service_error() {
        assert_eq!(error_from(400, "Unknown status 'Nope'".into()).to_string(), "Validation error: Unknown status 'Nope'");
        assert_eq!(error_from(400, "Invalid task ID: x".into()).to_string(), "Invalid task ID: x");
        assert_eq!(error_from(404, "Task not found: DEV-9".into()).to_string(), "Task not found: DEV-9");
        assert_eq!(error_from(404, "Project not found: NOPE".into()).to_string(), "Project not found: NOPE");
        assert_eq!(error_from(409, "changed".into()).to_string(), "Conflict: changed");
        assert_eq!(error_from(500, "IO error: disk full".into()).to_string(), "IO error: disk full");
        let cleanup = error_from(500, "Sprint #3 deleted, but cleaning task references failed: IO error: read-only".into());
        assert!(matches!(&cleanup, LoTaRError::SprintCleanupFailed { sprint: 3, source } if matches!(**source, LoTaRError::IoError(_))), "{cleanup:?}");
        assert_eq!(cleanup.to_string(), "Sprint #3 deleted, but cleaning task references failed: IO error: read-only");
    }

    #[test]
    fn a_closed_port_is_not_reachable() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(reachable(&format!("http://127.0.0.1:{port}")));
        drop(listener);
        assert!(!reachable(&format!("http://127.0.0.1:{port}")));
    }
}
