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

use crate::api_types::{JobOutcome, TaskCommentResponse, TaskDTO, TaskUpdate};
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
