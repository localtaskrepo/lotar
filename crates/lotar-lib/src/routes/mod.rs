use crate::LoTaRError;
use crate::api_server::{ApiServer, HttpRequest, HttpResponse};
use crate::api_types::{
    ScanRequest, SprintAssignmentRequest, SprintAssignmentResponse, SprintBacklogItem, SprintBacklogResponse, SprintCreateRequest, SprintCreateResponse,
    SprintDeleteRequest, SprintListItem, SprintListResponse, SprintUpdateRequest, SprintUpdateResponse, SyncRequest, SyncValidateRequest,
};
use crate::config::manager::ConfigManager;
use crate::config::resolution;
use crate::services::automation_service::AutomationEvent;
use crate::services::sprint_assignment;
use crate::services::sprint_integrity;
use crate::services::sprint_metrics::SprintBurndownMetric;
use crate::services::sprint_reports::{compute_sprint_burndown, compute_sprint_summary};
pub(super) use crate::services::sprint_service::{sprint_from_create_request, sprint_record_to_list_item};
use crate::services::sprint_velocity::{DEFAULT_VELOCITY_WINDOW, VelocityComputation, VelocityOptions, compute_velocity};
use crate::services::{
    attachment_service::AttachmentService,
    automation_service::AutomationService,
    config_service::{ConfigService, ConfigSetOutcome},
    project_service::ProjectService,
    reference_service::ReferenceService,
    scan_service::ScanService,
    sprint_service::SprintService,
    sync_service::{SyncDirection, SyncOptions, SyncService},
    task_service::TaskService,
};
use crate::workspace::TasksDirectoryResolver;
use serde_json::json;

/// Unwrap a `Result<T, HttpResponse>` inside a route handler, returning the
/// error response early (handlers return `HttpResponse`, so `?` is not
/// available).
macro_rules! try_response {
    ($result:expr) => {
        match $result {
            Ok(value) => value,
            Err(response) => return response,
        }
    };
}

mod activity;
mod agents;
mod attachments;
mod automation;
mod branding;
mod capabilities;
mod config;
mod files;
pub(crate) mod hub;
mod insights;
mod jobs;
mod projects;
mod push;
mod references;
mod relationships;
mod releases;
mod rows;
mod scan;
mod sprints;
mod status;
mod sync;
mod tasks;
mod whoami;

/// Run the shared sprint integrity check for a request (DEV-173).
pub(super) fn sprint_integrity_check(
    storage: &mut crate::storage::manager::Storage,
    records: &mut Vec<crate::services::sprint_service::SprintRecord>,
    cleanup: bool,
    target: Option<u32>,
) -> Result<sprint_integrity::IntegrityCheck, HttpResponse> {
    sprint_integrity::check_missing_sprints(storage, records, cleanup, target).map_err(|err| match err {
        err @ LoTaRError::ValidationError(_) => map_lotar_error(err),
        err => internal_error(format!("Failed to clean up sprint references: {err}")),
    })
}

pub(super) fn sprint_patch_from_request(payload: &SprintUpdateRequest) -> crate::services::sprint_service::SprintMetadataPatch {
    crate::services::sprint_service::SprintMetadataPatch::from_request(payload)
}

/// `{"data": <body>}` for a typed `api_types` response.
pub(super) fn data_json(status: u16, body: &impl serde::Serialize) -> HttpResponse {
    envelope_json(status, "data", body)
}

/// `{"error": ApiErrorPayload}`, the body of every error response.
fn error_json(status: u16, code: &str, message: String) -> HttpResponse {
    envelope_json(status, "error", &crate::api_types::ApiErrorPayload { code: code.to_string(), message, details: None })
}

/// Goes through a JSON value, so the keys come out sorted as with `json!`.
fn envelope_json(status: u16, key: &str, body: &impl serde::Serialize) -> HttpResponse {
    match serde_json::to_value(body) {
        Ok(value) => ok_json(status, json!({ key: value })),
        Err(e) => json_serialize_error(e),
    }
}

#[expect(clippy::needless_pass_by_value, reason = "callers pass owned JSON values")]
pub(super) fn ok_json(status: u16, v: serde_json::Value) -> HttpResponse {
    json_response(status, &v).unwrap_or_else(json_serialize_error)
}

/// Resolve the Git repository that holds the tasks directory and the tasks
/// directory relative to it, for endpoints that read task history from Git.
pub(super) fn resolve_repo_tasks_paths() -> Result<(std::path::PathBuf, std::path::PathBuf), HttpResponse> {
    crate::utils::git::tasks_repository(&resolve_tasks_dir()?.path).ok_or_else(|| bad_request("Not inside a git repository".into()))
}

/// 403 for a write the caller's agent job may not do (DEV-2516).
pub(crate) fn refused(message: String) -> HttpResponse {
    error_json(403, "FORBIDDEN", message)
}

/// The tasks folder the request is about.
pub(crate) fn request_tasks_dir() -> Option<std::path::PathBuf> {
    resolve_tasks_dir().ok().map(|resolver| resolver.path)
}

pub(super) fn bad_request(msg: String) -> HttpResponse {
    error_json(400, "INVALID_ARGUMENT", msg)
}

/// 400 for a query parameter outside `known`, so a misspelled filter doesn't
/// answer as if none was given (DEV-2058). Reads that take task filters don't
/// use it: an unknown name is a custom field there.
pub(crate) fn known_params(query: &std::collections::HashMap<String, String>, known: &[&str]) -> Result<(), HttpResponse> {
    let Some(other) = query.keys().filter(|key| !known.contains(&key.as_str())).min() else {
        return Ok(());
    };
    let usage = if known.is_empty() { "this endpoint takes none".to_string() } else { format!("use {}", known.join(", ")) };
    Err(bad_request(format!("Unknown parameter '{other}': {usage}")))
}

/// The request's `limit`: a count from 1 to `max` (no upper bound when
/// `None`). Absent or empty is `None`; anything else is a 400, not a silent
/// default or an empty answer (DEV-1819).
pub(super) fn query_limit(req: &HttpRequest, max: Option<usize>) -> Result<Option<usize>, HttpResponse> {
    let Some(raw) = req.query.get("limit").map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match raw.parse::<usize>() {
        Ok(limit) if limit >= 1 && max.is_none_or(|max| limit <= max) => Ok(Some(limit)),
        _ => {
            let allowed = max.map_or_else(|| "of 1 or more".to_string(), |max| format!("from 1 to {max}"));
            Err(bad_request(format!("Invalid limit '{raw}': use a number {allowed}")))
        }
    }
}

/// 500 response in the shared `{"error": {"code": "INTERNAL", ...}}` envelope.
pub(super) fn internal_error(message: impl std::fmt::Display) -> HttpResponse {
    error_json(500, "INTERNAL", message.to_string())
}

/// Resolve the tasks directory for a request, or the 500 response to return.
pub(super) fn resolve_tasks_dir() -> Result<TasksDirectoryResolver, HttpResponse> {
    hub::request_resolver().map_or_else(|| TasksDirectoryResolver::resolve(None, None).map_err(internal_error), Ok)
}

/// Hub reads can open a workspace that has never had a global config file.
fn read_storage(resolver: &TasksDirectoryResolver) -> crate::storage::manager::Storage {
    use crate::storage::manager::Storage;
    if hub::request_resolver().is_some() { Storage::open_read_only(&resolver.path) } else { Storage::new(&resolver.path) }
}

/// Deserialize a JSON request body, or the 400 response to return.
pub(super) fn parse_body<T: serde::de::DeserializeOwned>(req: &HttpRequest) -> Result<T, HttpResponse> {
    serde_json::from_slice(&req.body).map_err(|e| bad_request(format!("Invalid body: {e}")))
}

/// Like [`parse_body`], but an empty body counts as `{}` for requests whose
/// fields are all optional.
pub(super) fn parse_body_or_empty<T: serde::de::DeserializeOwned>(req: &HttpRequest) -> Result<T, HttpResponse> {
    if req.body.iter().all(u8::is_ascii_whitespace) {
        return serde_json::from_value(json!({})).map_err(|e| bad_request(format!("Invalid body: {e}")));
    }
    parse_body(req)
}

/// The JSON object of a request read key by key, or the 400 response to
/// return, also when it names a field outside `known`. An empty body is `{}`.
pub(super) fn parse_object(req: &HttpRequest, known: &[&str]) -> Result<serde_json::Value, HttpResponse> {
    let body = parse_body_or_empty(req)?;
    crate::api_types::reject_unknown_keys(&body, known, &[]).map_err(bad_request)?;
    Ok(body)
}

/// Outcome of a configuration or automation write: broadcasts
/// `config_updated` only for genuine writes (DEV-102; no-ops keep the stored
/// bytes) and reports the validation outcome.
pub(super) fn announce_write(
    resolver: &TasksDirectoryResolver,
    updated: bool,
    validation: &crate::config::validation::errors::ValidationResult,
) -> crate::api_types::AutomationSetResponse {
    if updated {
        let actor = crate::utils::identity::resolve_current_user(Some(resolver.path.as_path()));
        crate::api_events::emit_config_updated(actor.as_deref());
    }
    let strings = |items: &[crate::config::validation::errors::ValidationError]| items.iter().map(ToString::to_string).collect::<Vec<_>>();
    crate::api_types::AutomationSetResponse {
        updated,
        warnings: strings(&validation.warnings),
        info: strings(&validation.info),
        errors: strings(&validation.errors),
    }
}

/// Response for a configuration write.
pub(super) fn config_write_response(resolver: &TasksDirectoryResolver, saved: ConfigSetOutcome) -> HttpResponse {
    let outcome = announce_write(resolver, saved.updated, &saved.validation);
    data_json(200, &crate::api_types::ConfigSetResponse { outcome, version: saved.version })
}

/// Load the merged configuration for the tasks directory, or the 500
/// response to return (configuration failures are server-side, DEV-58).
pub(super) fn load_merged_config(resolver: &TasksDirectoryResolver) -> Result<crate::config::types::ResolvedConfig, HttpResponse> {
    resolution::load_and_merge_configs(Some(resolver.path.as_path())).map_err(|e| internal_error(format!("Failed to load config: {e}")))
}

/// 409: the resource changed since the caller read it (DEV-301).
pub(super) fn conflict(msg: &str) -> HttpResponse {
    error_json(409, "CONFLICT", msg.to_string())
}

pub(super) fn not_found(msg: String) -> HttpResponse {
    error_json(404, "NOT_FOUND", msg)
}

/// Map a typed service error onto the canonical REST error envelope
/// (DEV-58): status and `code` by [`error_class`], and the error itself in
/// `details`, so a client never reads the message text (DEV-1218).
#[expect(clippy::needless_pass_by_value, reason = "used as a map_err function")]
pub(super) fn map_lotar_error(err: LoTaRError) -> HttpResponse {
    let (status, code) = error_class(&err);
    let message = match &err {
        // These diagnostics read best without the enum prefix.
        LoTaRError::ValidationError(msg) | LoTaRError::Conflict(msg) => msg.clone(),
        LoTaRError::TicketBusy(busy) => busy.to_string(),
        other => other.to_string(),
    };
    envelope_json(status, "error", &crate::api_types::ApiErrorPayload { code: code.to_string(), message, details: Some((&err).into()) })
}

/// Classification is exhaustive over [`LoTaRError`] and never inspects
/// message text: validation and identifier-syntax faults are
/// 400 INVALID_ARGUMENT; missing task/sprint/project resources are
/// 404 NOT_FOUND; serialization, index, configuration and genuine IO faults
/// are 500 INTERNAL. Two IO-shaped conditions stay client errors because
/// they are coordination states the caller can resolve and retry: lock
/// contention (io `WouldBlock`) and a pending transaction journal
/// (typed marker, see [`crate::storage::safety`]).
fn error_class(err: &LoTaRError) -> (u16, &'static str) {
    match err {
        LoTaRError::ValidationError(_) | LoTaRError::TicketBusy(_) | LoTaRError::InvalidTaskId(_) | LoTaRError::Message(_) => (400, "INVALID_ARGUMENT"),
        LoTaRError::TaskNotFound(_)
        | LoTaRError::SprintNotFound(_)
        | LoTaRError::ReleaseNotFound(_)
        | LoTaRError::JobNotFound(_)
        | LoTaRError::JobEnded { .. }
        | LoTaRError::ProjectNotFound(_) => (404, "NOT_FOUND"),
        LoTaRError::SerializationError(_) | LoTaRError::IndexError(_) | LoTaRError::Config(_) => (500, "INTERNAL"),
        LoTaRError::Conflict(_) => (409, "CONFLICT"),
        // The whole message names the cleanup or the changed tickets; the
        // status is the cause's.
        LoTaRError::SprintCleanupFailed { source, .. } | LoTaRError::PartlyChanged { source, .. } => error_class(source),
        LoTaRError::IoError(io_err) => {
            let coordination_refusal = io_err.kind() == std::io::ErrorKind::WouldBlock
                || io_err.get_ref().is_some_and(|inner| inner.downcast_ref::<crate::storage::safety::PendingJournalRefusal>().is_some());
            if coordination_refusal { (400, "INVALID_ARGUMENT") } else { (500, "INTERNAL") }
        }
    }
}

pub(super) fn json_response(status: u16, v: &impl serde::Serialize) -> Result<HttpResponse, serde_json::Error> {
    let body = serde_json::to_vec(v)?;
    Ok(HttpResponse { status, headers: vec![("Content-Type".into(), "application/json".into())], body })
}

#[expect(clippy::needless_pass_by_value, reason = "callers pass owned temporaries (format!/json!/errors), so taking ownership keeps call sites simple")]
pub(super) fn json_serialize_error(e: serde_json::Error) -> HttpResponse {
    let fallback = json!({"error": {"code": "SERIALIZE", "message": e.to_string()}});
    HttpResponse {
        status: 500,
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: serde_json::to_vec(&fallback).unwrap_or_else(|_| b"{}".to_vec()),
    }
}

pub fn initialize(api_server: &mut ApiServer) {
    whoami::register(api_server);
    jobs::register(api_server);
    tasks::register(api_server);
    insights::register(api_server);
    sprints::register(api_server);
    releases::register(api_server);
    references::register(api_server);
    relationships::register(api_server);
    attachments::register(api_server);
    branding::register(api_server);
    config::register(api_server);
    files::register(api_server);
    automation::register(api_server);
    agents::register(api_server);
    scan::register(api_server);
    sync::register(api_server);
    projects::register(api_server);
    push::register(api_server);
    activity::register(api_server);
    status::register(api_server);
    capabilities::register(api_server);
}

#[cfg(test)]
mod dev58_error_mapping_cases {
    use super::*;

    fn assert_envelope(resp: &HttpResponse, status: u16, code: &str, message: &str) {
        assert_eq!(resp.status, status, "status for {message:?}");
        let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(body["error"]["code"].as_str(), Some(code), "{body}");
        let actual = body["error"]["message"].as_str().unwrap_or_default();
        assert!(actual.contains(message), "message {actual:?} must contain {message:?}");
    }

    /// Exhaustive mapper coverage: every `LoTaRError` variant plus the two
    /// IO-shaped coordination refusals pins its HTTP status, error code,
    /// and message contract.
    #[test]
    fn map_lotar_error_is_exhaustive_and_typed() {
        assert_envelope(&map_lotar_error(LoTaRError::ValidationError("bad enum".into())), 400, "INVALID_ARGUMENT", "bad enum");
        let busy = crate::errors::TicketBusy { ticket: "TP-1".into(), held_by: Some("the thread t1".into()) };
        assert_envelope(&map_lotar_error(LoTaRError::TicketBusy(busy)), 400, "INVALID_ARGUMENT", "Ticket 'TP-1' already has an active job: the thread t1");
        assert_envelope(&map_lotar_error(LoTaRError::InvalidTaskId("TP-x: nope".into())), 400, "INVALID_ARGUMENT", "Invalid task ID: TP-x: nope");
        assert_envelope(&map_lotar_error(LoTaRError::TaskNotFound("TP-9".into())), 404, "NOT_FOUND", "Task not found: TP-9");
        assert_envelope(&map_lotar_error(LoTaRError::SprintNotFound(42)), 404, "NOT_FOUND", "Sprint not found: 42");
        assert_envelope(&map_lotar_error(LoTaRError::ProjectNotFound("ORPH".into())), 404, "NOT_FOUND", "Project not found: ORPH");
        assert_envelope(&map_lotar_error(LoTaRError::SerializationError("bad yaml".into())), 500, "INTERNAL", "Serialization error: bad yaml");
        assert_envelope(&map_lotar_error(LoTaRError::IndexError("stale".into())), 500, "INTERNAL", "Index error: stale");
        let config = crate::config::types::ConfigError::ParseError("line 3".into());
        assert_envelope(&map_lotar_error(config.into()), 500, "INTERNAL", "Parse Error: line 3");
        assert_envelope(&map_lotar_error("No sprints found.".into()), 400, "INVALID_ARGUMENT", "No sprints found.");
        assert_envelope(&map_lotar_error(LoTaRError::IoError(std::io::Error::other("disk on fire"))), 500, "INTERNAL", "IO error: disk on fire");
        // A failed cleanup after a sprint delete keeps its cause's status (DEV-1253).
        let cleanup = |source| LoTaRError::SprintCleanupFailed { sprint: 7, source: Box::new(source) };
        assert_envelope(
            &map_lotar_error(cleanup(LoTaRError::IoError(std::io::Error::other("read-only")))),
            500,
            "INTERNAL",
            "Sprint #7 deleted, but cleaning task references failed: IO error: read-only",
        );
        assert_envelope(&map_lotar_error(cleanup(LoTaRError::ValidationError("bad".into()))), 400, "INVALID_ARGUMENT", "Sprint #7 deleted, but cleaning");
        // Lock contention (io WouldBlock) stays a client-side retryable
        // refusal with its production diagnostics preserved.
        assert_envelope(
            &map_lotar_error(LoTaRError::IoError(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "Storage lock /w/TP/.task.lock is still busy after 2 seconds; retry after the other writer finishes; mutation was not run",
            ))),
            400,
            "INVALID_ARGUMENT",
            "still busy after 2 seconds",
        );
        // Pending-journal refusal carries the typed marker and stays 400.
        assert_envelope(
            &map_lotar_error(LoTaRError::IoError(std::io::Error::other(crate::storage::safety::PendingJournalRefusal(
                "A pending task/sprint transaction journal exists at /w/.txn-pending.json".into(),
            )))),
            400,
            "INVALID_ARGUMENT",
            "pending task/sprint transaction journal",
        );
    }
}
