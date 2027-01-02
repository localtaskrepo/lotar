//! Writes through the running instance (DEV-1030).
//!
//! When a `lotar serve` instance serves the tasks folder, the CLI and the
//! MCP server send their task writes to its REST API, so its automation
//! rules, live events and queue see each change once, in one process. The
//! instance's record beside the queue names its address
//! ([`crate::services::instance::instance_url`]). No running instance, or
//! one that refuses the connection, also between two requests: the change is
//! written to the files here, as before. A request the instance received and
//! failed is not written again here: that could apply it twice. When the
//! connection breaks before the answer, the error says the change may have
//! been saved (DEV-2208). Only a refusal over a busy storage
//! lock, which says nothing was written, is sent again by a command (DEV-1614).

use crate::api_types::{
    ApiErrorDetails, DroppedJob, JobOutcome, TaskCommentResponse, TaskCreate, TaskDTO, TaskDeleteResponse, TaskMoveRequest, TaskMoveResponse, TaskUpdate,
};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::finding_service::{AddOptions, Added, FindingService};
use crate::services::job_identity::Credentials;
use crate::services::task_edit::TaskEdit;
use crate::services::task_questions::{AddedComment, CommentRequest};
use crate::services::task_service::{TaskService, TaskUpdateContext, TaskUpdateReceipt};
use crate::storage::manager::Storage;
use crate::storage::safety;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long the instance may take to accept the connection before the
/// change is written to the files instead.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// A write runs the instance's automation rules before it answers.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
/// Pause before a request refused over a busy storage lock is sent again.
const BUSY_PAUSE: Duration = Duration::from_millis(100);
/// How often an edit is made again because the task changed
/// between reading and writing it.
const EDIT_ATTEMPTS: usize = 50;

/// The process said once where its writes go.
static NOTED: AtomicBool = AtomicBool::new(false);

/// What a running instance answers to an update, as [`TaskUpdateReceipt`].
struct UpdateAnswer {
    dto: TaskDTO,
    deferred: Option<JobOutcome>,
    dropped_job: Option<DroppedJob>,
}

/// The running instance a write goes to.
pub struct Instance {
    url: String,
    actor: Option<String>,
    /// The token of the agent job this process runs in (DEV-2516).
    identity: Option<String>,
    /// The key that shows a person typed the command.
    person: Option<String>,
    /// The key of the trusted service that ran the command (DEV-2528).
    service: Option<String>,
    /// Sent with [`crate::api_server::PROJECT_PREFIX_HEADER`].
    project_is_prefix: bool,
}

/// The running instance that serves `tasks_dir` and accepts a connection
/// now; `None` writes the files here. `note` hears once per process where
/// the writes go (the CLI shows it with `--verbose`).
pub fn instance_for(tasks_dir: &Path, project: Option<&str>, note: &dyn Fn(&str)) -> Option<Instance> {
    let identity = crate::services::job_identity::credentials(tasks_dir);
    let person = identity.is_none() && crate::utils::job_identity::is_person();
    let service = identity.is_none() && crate::utils::job_identity::is_service();
    let Some(url) = address(tasks_dir, identity.as_ref()) else {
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
    reachable.then(|| Instance {
        url,
        actor: crate::utils::identity::resolve_current_user_for_project(Some(tasks_dir), project),
        identity: identity.map(|identity| identity.token),
        person: person.then(crate::services::job_identity::person_key).flatten(),
        service: service.then(crate::services::trusted_services::own_key).flatten(),
        project_is_prefix: false,
    })
}

/// Where the running instance that serves `tasks_dir` listens. A sandboxed job
/// can't read the instance's record: its own file names the address.
fn address(tasks_dir: &Path, identity: Option<&Credentials>) -> Option<String> {
    let told = || identity.filter(|_| !crate::services::instance::had_server(tasks_dir)).and_then(|identity| identity.url.clone());
    crate::services::instance::instance_url(tasks_dir).or_else(told)
}

/// Whether a running instance serves `tasks_dir`. A paused job's retry may
/// wait in its memory, which this process can't see, so a change back to
/// the current value goes to it to drop what that job recorded (DEV-1296).
/// Nor does a sandboxed job see that it runs itself (DEV-2593).
pub fn served(tasks_dir: &Path) -> bool {
    address(tasks_dir, crate::services::job_identity::credentials(tasks_dir).as_ref()).is_some()
}

fn reachable(url: &str) -> bool {
    let authority = url.split_once("://").map_or(url, |(_, rest)| rest).split('/').next().unwrap_or_default();
    authority.to_socket_addrs().is_ok_and(|mut addresses| addresses.any(|address| TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).is_ok()))
}

impl Instance {
    /// POST `body` to `path`; the answer's JSON, or the error it names.
    /// `Ok(None)`: the instance refused the connection, as one that stopped
    /// since [`instance_for`] does, so nothing was sent. The instance waits
    /// only briefly for a busy storage lock, to keep its request threads free;
    /// a command sends the refused request again until its own wait is over
    /// (DEV-1614).
    pub(crate) fn post(&self, path: &str, body: &serde_json::Value) -> LoTaRResult<Option<serde_json::Value>> {
        let start = Instant::now();
        loop {
            let answer = self.post_once(path, body);
            let Some(wait) = safety::command_lock_wait() else { return answer };
            let error = match answer {
                Err(error) => error,
                answer => return answer,
            };
            let Some(lock) = refusing_lock(&error) else { return Err(error) };
            if start.elapsed() >= wait {
                safety::gave_up_on_lock();
                return Err(LoTaRError::IoError(std::io::Error::new(std::io::ErrorKind::WouldBlock, safety::busy_lock_message(&lock, start.elapsed()))));
            }
            std::thread::sleep(BUSY_PAUSE);
        }
    }

    fn post_once(&self, path: &str, body: &serde_json::Value) -> LoTaRResult<Option<serde_json::Value>> {
        // Straight to the instance, as `reachable` tested: an agent sandbox's
        // proxy refuses private addresses, and ureq doesn't read the ranges
        // in `NO_PROXY` (DEV-2526).
        let agent: ureq::Agent = ureq::Agent::config_builder().proxy(None).timeout_global(Some(REQUEST_TIMEOUT)).http_status_as_error(false).build().into();
        let mut request = agent.post(format!("{}{path}", self.url));
        if let Some(actor) = &self.actor {
            request = request.header(crate::api_server::CALLER_HEADER, actor);
        }
        if let Some(identity) = &self.identity {
            request = request.header(crate::api_server::JOB_IDENTITY_HEADER, identity);
        }
        if let Some(person) = &self.person {
            request = request.header(crate::api_server::PERSON_HEADER, person);
        }
        if let Some(service) = &self.service {
            request = request.header(crate::api_server::SERVICE_HEADER, service);
        }
        if self.project_is_prefix {
            request = request.header(crate::api_server::PROJECT_PREFIX_HEADER, "1");
        }
        // `--force-archived` and MCP `force_archived` hold in the instance too (DEV-1669).
        if crate::storage::operations::archived_writes_allowed() {
            request = request.query("force_archived", "true");
        }
        // The rules the write fires run in the instance, as part of this
        // process's agent job, if any (DEV-320, DEV-525).
        for var in crate::job_env::JOB_VARS {
            if let Some(value) = crate::job_env::job_var(var) {
                request = request.header(crate::api_server::job_header(var), value);
            }
        }
        let mut response = match request.send_json(body) {
            Ok(response) => response,
            Err(ureq::Error::ConnectionFailed) => return Ok(None),
            Err(ureq::Error::Io(err)) if err.kind() == std::io::ErrorKind::ConnectionRefused => return Ok(None),
            Err(err) => return Err(self.unanswered(&err)),
        };
        let status = response.status().as_u16();
        let mut json: serde_json::Value = response.body_mut().read_json().map_err(|err| match status {
            // Refused, so nothing was saved.
            400..500 => LoTaRError::SerializationError(format!("the instance at {} answered {status} without JSON: {err}", self.url)),
            _ => self.unanswered(&err),
        })?;
        // What the instance's rules changed, for this command to print (DEV-1779).
        if let Some(changes) = json.as_object_mut().and_then(|answer| answer.remove(crate::rule_changes::KEY)) {
            crate::rule_changes::record(serde_json::from_value::<Vec<crate::rule_changes::RuleChange>>(changes).unwrap_or_default());
        }
        if (200..300).contains(&status) {
            return Ok(Some(json));
        }
        Err(error_from(status, &json["error"]))
    }

    /// The request was sent and its answer didn't arrive whole.
    fn unanswered(&self, err: &ureq::Error) -> LoTaRError {
        LoTaRError::IoError(std::io::Error::other(format!(
            "the instance at {} didn't answer: {err}. The change may or may not have been saved: check the ticket before sending it again",
            self.url
        )))
    }

    fn update(&self, id: &str, patch: &TaskUpdate, expected_modified: Option<&str>, keep_assignee: bool) -> LoTaRResult<Option<UpdateAnswer>> {
        let mut body = serde_json::to_value(patch).map_err(json_error)?;
        if let Some(fields) = body.as_object_mut() {
            // A null clears a field over REST; a field the patch leaves alone is left out.
            fields.retain(|_, value| !value.is_null());
            fields.insert("id".into(), id.into());
            if let Some(modified) = expected_modified {
                fields.insert("expected_modified".into(), modified.into());
            }
            if keep_assignee {
                fields.insert("keep_assignee".into(), true.into());
            }
        }
        let Some(mut json) = self.post("/api/tasks/update", &body)? else {
            return Ok(None);
        };
        let dto = serde_json::from_value(json["data"].take()).map_err(json_error)?;
        let deferred = serde_json::from_value(json["deferred"].take()).map_err(json_error)?;
        let dropped_job = serde_json::from_value(json["dropped_job"].take()).map_err(json_error)?;
        Ok(Some(UpdateAnswer { dto, deferred, dropped_job }))
    }

    fn comment(&self, id: &str, request: &CommentRequest) -> LoTaRResult<Option<AddedComment>> {
        let mut body = request.to_json();
        body["id"] = id.into();
        let Some(answer) = self.post("/api/tasks/comment", &body)? else {
            return Ok(None);
        };
        let response: TaskCommentResponse = serde_json::from_value(answer).map_err(json_error)?;
        Ok(Some(AddedComment { dto: response.data, identical_open: response.open_question }))
    }
}

#[expect(clippy::needless_pass_by_value, reason = "used as a map_err function")]
fn json_error(err: serde_json::Error) -> LoTaRError {
    LoTaRError::SerializationError(err.to_string())
}

/// The busy storage lock that made the instance refuse the request before it
/// wrote anything.
fn refusing_lock(error: &LoTaRError) -> Option<String> {
    let message = match error {
        LoTaRError::IoError(err) if err.kind() == std::io::ErrorKind::WouldBlock => err.to_string(),
        // The attachment store's lock.
        LoTaRError::ValidationError(message) => message.clone(),
        _ => return None,
    };
    safety::refusing_lock(&message).map(str::to_string)
}

/// The error a REST answer names, as the service here would have returned it:
/// its `details` name the service error. An answer without them comes from
/// the route itself, so only its status and message tell what failed.
fn error_from(status: u16, error: &serde_json::Value) -> LoTaRError {
    if let Ok(details) = serde_json::from_value::<ApiErrorDetails>(error["details"].clone()) {
        return details.into();
    }
    let message = error["message"].as_str().unwrap_or("the instance refused the change").to_string();
    match status {
        400 => LoTaRError::ValidationError(message),
        409 => LoTaRError::Conflict(message),
        500.. => LoTaRError::SerializationError(message),
        _ => LoTaRError::Message(message),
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
        return instance.post(&with_folder(path, root), body).transpose();
    }
    instance.post(path, body).transpose()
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
    let project = project.map(str::to_string).or_else(|| project_of(&storage.root_path, id));
    let Some(instance) = instance_for(&storage.root_path, project.as_deref(), note) else {
        return local(storage);
    };
    // Archiving keeps `modified`: the whole task tells whether anything changed.
    let before = TaskService::get_including_deleted(storage, id, project.as_deref()).ok().and_then(|task| serde_json::to_value(task).ok());
    let Some(answer) = instance.post(path, body)? else {
        return local(storage);
    };
    let dto: TaskDTO = data(answer)?;
    let changed = before != serde_json::to_value(&dto).ok();
    Ok(TaskUpdateReceipt { dto, changed, deferred: None, dropped_job: None })
}

/// The project of the task `id` names today, for the identity the instance gets.
pub(crate) fn project_of(root: &Path, id: &str) -> Option<String> {
    crate::storage::TaskId::parse(&crate::storage::moves::current_id(root, id)).ok().map(|parsed| parsed.project)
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
/// its own (DEV-1425, DEV-1460), as it does a create that starts a project (DEV-1940).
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
/// `project` is the prefix the request's project has here.
fn create_body(root: &Path, request: &TaskCreate, project: &str) -> LoTaRResult<serde_json::Value> {
    use crate::utils::task_intel;
    let mut request = request.clone();
    let config = TaskService::resolve_config_for_mutation(root, project)?;
    if let Some(agent) = crate::utils::job_identity::agent_name().filter(|_| request.reporter.as_deref().is_none_or(|reporter| reporter.trim().is_empty())) {
        request.reporter = Some(agent);
    }
    if request.reporter.as_deref().is_none_or(|reporter| reporter.trim().is_empty()) && config.auto_set_reporter {
        request.reporter = config
            .default_reporter
            .as_deref()
            .map(str::trim)
            .filter(|reporter| !reporter.is_empty() && !crate::utils::member::names_nobody(reporter))
            .and_then(|reporter| crate::utils::identity::resolve_me_alias_for_project(reporter, Some(root), Some(project)))
            .or_else(|| crate::utils::identity::resolve_current_user_for_project(Some(root), Some(project)));
    }
    if request.priority.is_none() {
        request.priority = task_intel::infer_priority_from_branch(&config).map(|priority| priority.as_str().to_string());
    }
    if request.task_type.is_none() {
        request.task_type = task_intel::infer_task_type_from_branch(&config).map(|task_type| task_type.as_str().to_string());
    }
    if request.status.is_none() {
        request.status = task_intel::infer_status_from_branch(&config).map(|status| status.as_str().to_string());
    }
    // As the service does: with no tags given, the default tags and the
    // folder's tag.
    if request.tags.iter().all(|tag| tag.trim().is_empty())
        && let Some(label) = task_intel::auto_tag_from_path(&config)
    {
        let mut tags = config.default_tags.clone();
        if !tags.iter().any(|existing| crate::types::eq_letters(existing, &label)) {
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

/// [`FindingService::add`], through the running instance when one serves
/// the folder. An add that names its project starts it here: the REST API
/// takes no project name. A typed project this folder doesn't have goes to
/// the instance as typed, since a hub may hold it in another folder; one that
/// no folder has starts in this one if it is the first here (DEV-1940), and
/// is refused otherwise (DEV-2513).
pub fn add(storage: &mut Storage, mut request: TaskCreate, mut options: AddOptions, note: &dyn Fn(&str)) -> LoTaRResult<Added> {
    use crate::utils::project::{find_project, resolve_project_input};
    let root = storage.root_path.clone();
    if options.typed_project
        && let Some(prefix) = request.project.as_deref().and_then(|name| find_project(name.trim(), &root))
    {
        request.project = Some(prefix);
        options.typed_project = false;
    }
    let project = match request.project.as_deref() {
        Some(name) if options.typed_project => resolve_project_input(name.trim(), &root),
        _ => TaskService::resolve_create_project(&root, request.project.clone()),
    };
    let instance = options.project_name.is_none().then(|| instance_for(&root, Some(&project), note)).flatten();
    let Some(mut instance) = instance else {
        return FindingService::add(storage, request, options);
    };
    instance.project_is_prefix = !options.typed_project;
    let mut body = create_body(&root, &request, &project)?;
    if let Some(key) = &options.finding {
        body["finding"] = key.as_str().into();
    }
    if let Some(bundle) = &options.bundle {
        body["bundle"] = bundle.as_str().into();
    }
    let Some(mut answer) = instance.post(&with_folder("/api/tasks/add", &root), &body)? else {
        return FindingService::add(storage, request, options);
    };
    let finding = serde_json::from_value(answer["finding"].take()).map_err(json_error)?;
    let similar = serde_json::from_value::<Option<_>>(answer["similar"].take()).map_err(json_error)?.unwrap_or_default();
    Ok(Added { task: data(answer)?, finding, similar })
}

/// [`TaskService::delete_with_options`], through the running instance when one serves the folder.
pub fn delete(storage: &mut Storage, id: &str, project: Option<&str>, hard: bool, note: &dyn Fn(&str)) -> LoTaRResult<TaskDeleteResponse> {
    let root = storage.root_path.clone();
    let scope = project.map(str::to_string).or_else(|| project_of(&root, id));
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
    forward(&root, project_of(&root, &request.id).as_deref(), note, "/api/tasks/move", &body, || TaskService::move_task(storage, request))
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
        CommentChange::Edit(text) => TaskService::update_comment_with_receipt(storage, id, index, text, None),
        CommentChange::Delete => TaskService::delete_comment_with_receipt(storage, id, index),
        CommentChange::Restore => TaskService::restore_comment_with_receipt(storage, id, index),
    })
}

/// [`TaskService::update_with_receipt`] with the default context, through
/// the running instance when one serves the folder.
pub fn update(storage: &mut Storage, id: &str, patch: TaskUpdate, note: &dyn Fn(&str)) -> LoTaRResult<TaskUpdateReceipt> {
    update_as_named(storage, id, patch, false, note)
}

/// [`update`]; with `keep_assignee` the automation rules it fires don't set
/// another assignee than the patch's (DEV-1596).
pub fn update_as_named(storage: &mut Storage, id: &str, patch: TaskUpdate, keep_assignee: bool, note: &dyn Fn(&str)) -> LoTaRResult<TaskUpdateReceipt> {
    let project = project_of(&storage.root_path, id);
    if let Some(instance) = instance_for(&storage.root_path, project.as_deref(), note) {
        let before = TaskService::get(storage, id, project.as_deref()).ok().map(|task| task.modified);
        if let Some(UpdateAnswer { dto, deferred, dropped_job }) = instance.update(id, &patch, None, keep_assignee)? {
            let changed = before.as_deref() != Some(dto.modified.as_str());
            return Ok(TaskUpdateReceipt { dto, changed, deferred, dropped_job });
        }
    }
    TaskService::update_with_receipt(storage, id, patch, TaskUpdateContext { keep_assignee, ..TaskUpdateContext::default() })
}

/// [`update`] that also makes `edit` on the task as it is stored when the
/// change is written (DEV-1553, DEV-2255). REST takes only whole descriptions,
/// tag lists and custom fields, so through an instance the edited ones are
/// sent for the task as read, and made again when the task changed meanwhile.
pub fn update_with_edit(storage: &mut Storage, id: &str, patch: TaskUpdate, edit: TaskEdit, note: &dyn Fn(&str)) -> LoTaRResult<TaskUpdateReceipt> {
    if edit.is_empty() {
        return update(storage, id, patch, note);
    }
    let project = project_of(&storage.root_path, id);
    let Some(instance) = instance_for(&storage.root_path, project.as_deref(), note) else {
        return edit_here(storage, id, patch, edit);
    };
    let mut before = TaskService::get(storage, id, project.as_deref())?;
    let mut attempt = 1;
    loop {
        let mut edited = patch.clone();
        edit.compose(&(&before).into(), &mut edited)?;
        edit.compose_releases(&storage.root_path, &before.releases, &mut edited);
        match instance.update(id, &edited, Some(&before.modified), false) {
            Ok(None) => return edit_here(storage, id, patch, edit),
            Ok(Some(UpdateAnswer { dto, deferred, dropped_job })) => {
                return Ok(TaskUpdateReceipt { changed: before.modified != dto.modified, dto, deferred, dropped_job });
            }
            Err(LoTaRError::Conflict(message)) => {
                let now = TaskService::get(storage, id, project.as_deref())?;
                if attempt == EDIT_ATTEMPTS || now.modified == before.modified {
                    return Err(LoTaRError::Conflict(message));
                }
                before = now;
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Make `edit` in the files here.
fn edit_here(storage: &mut Storage, id: &str, patch: TaskUpdate, edit: TaskEdit) -> LoTaRResult<TaskUpdateReceipt> {
    TaskService::update_with_receipt(storage, id, patch, TaskUpdateContext { edit: Some(edit), ..TaskUpdateContext::default() })
}

/// [`TaskService::add_comment_request`], through the running instance when
/// one serves the folder.
pub fn comment(storage: &mut Storage, id: &str, request: CommentRequest, note: &dyn Fn(&str)) -> LoTaRResult<AddedComment> {
    let project = project_of(&storage.root_path, id);
    if let Some(instance) = instance_for(&storage.root_path, project.as_deref(), note)
        && let Some(added) = instance.comment(id, &request)?
    {
        return Ok(added);
    }
    TaskService::add_comment_request(storage, id, request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rest_error_reads_as_the_service_error() {
        let read = |status, error| error_from(status, &error);
        // The details decide, whatever the message says.
        let missing = read(404, serde_json::json!({"code": "NOT_FOUND", "message": "reworded", "details": {"reason": "sprint_not_found", "sprint": 3}}));
        assert!(matches!(missing, LoTaRError::SprintNotFound(3)), "{missing:?}");
        // A route's own refusal has no details.
        assert_eq!(read(400, serde_json::json!({"message": "Invalid body"})).to_string(), "Validation error: Invalid body");
        assert_eq!(read(404, serde_json::json!({"message": "Project 'x' not found"})).to_string(), "Project 'x' not found");
        assert_eq!(read(409, serde_json::json!({"message": "changed"})).to_string(), "Conflict: changed");
        assert_eq!(read(500, serde_json::json!({"message": "broken"})).to_string(), "Serialization error: broken");
    }

    /// The instance stopped after [`instance_for`] found it (DEV-2208).
    #[test]
    fn a_connection_refused_after_the_check_sent_nothing() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let instance = Instance { url, actor: None, identity: None, person: None, service: None, project_is_prefix: false };
        assert!(matches!(instance.post("/api/tasks/add", &serde_json::json!({"title": "x"})), Ok(None)));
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
