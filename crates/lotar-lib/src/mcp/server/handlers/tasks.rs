use jiff::Timestamp;
use serde_json::{Value, json};

use super::super::hints::{EnumHints, enum_hints_to_value, make_enum_error_data};
use super::super::{
    JsonRpcRequest, JsonRpcResponse, MCP_DEFAULT_TASK_LIST_LIMIT, MCP_MAX_TASK_LIST_LIMIT, domain_service_error, err, internal_error, parse_cursor_value,
    parse_limit_value, resolve_tasks_dir, text_result,
};
use crate::api_types::{TaskCreate, TaskDTO, TaskUpdate};
use crate::cli::project::ProjectResolver;
use crate::config::manager::ConfigManager;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::description_edit::DescriptionEdit;
use crate::services::filter_hints::{comment_matches_hint, workspace_hints};
use crate::services::reference_service::{ReferenceMutationOutcome, ReferenceService};
use crate::services::task_list::{TaskQuery, TaskQueryError};
use crate::services::task_service::TaskService;
use crate::storage::identity::is_bare_number;
use crate::storage::manager::Storage;
use crate::workspace::TasksDirectoryResolver;
use crate::workspace::code_repo_root;

/// Strict `sprints` parsing for task_list (DEV-57): accepts the flexible
/// MCP shapes (single number, '#<id>' string, or array) but every entry must
/// be a positive integer — invalid entries error instead of being dropped.
fn parse_sprint_ids_strict(value: Option<&Value>) -> Result<Vec<u32>, String> {
    fn parse_one(raw: &Value) -> Result<u32, String> {
        let parsed = match raw {
            Value::Number(num) => num.as_u64().and_then(|v| u32::try_from(v).ok()).ok_or_else(|| "sprints entries must be positive integers".to_string())?,
            Value::String(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return Err("sprints entries must be positive integers".to_string());
                }
                trimmed.strip_prefix('#').unwrap_or(trimmed).parse::<u32>().map_err(|_| "sprints entries must be positive integers".to_string())?
            }
            _ => return Err("sprints entries must be positive integers".to_string()),
        };
        if parsed == 0 {
            return Err("sprints entries must be positive integers".to_string());
        }
        Ok(parsed)
    }

    let Some(v) = value else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    match v {
        Value::Null => {}
        Value::Array(items) => {
            for item in items {
                out.push(parse_one(item)?);
            }
        }
        Value::Number(_) | Value::String(_) => {
            out.push(parse_one(v)?);
        }
        _ => {
            return Err("sprints must be a sprint id, '#<id>', or an array of them".to_string());
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

fn parse_tags_params(params: &Value) -> Vec<String> {
    fn parse_multi(value: Option<&Value>) -> Vec<String> {
        match value {
            Some(Value::String(s)) => s.split(',').map(|token| token.trim()).filter(|token| !token.is_empty()).map(|token| token.to_string()).collect(),
            Some(Value::Array(arr)) => arr.iter().filter_map(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| s.to_string()).collect(),
            _ => Vec::new(),
        }
    }

    let mut tags = Vec::new();

    if let Some(tag) = params.get("tag").and_then(|v| v.as_str()) {
        let trimmed = tag.trim();
        if !trimmed.is_empty() {
            tags.push(trimmed.to_string());
        }
    }

    tags.extend(parse_multi(params.get("tags")));
    tags.sort();
    tags.dedup();
    tags
}

/// The patch as REST reads it too (DEV-1185), and the changes to the stored
/// description only MCP takes (DEV-1553).
fn parse_task_update_patch(req_id: Option<Value>, patch_val: &Value) -> Result<(TaskUpdate, DescriptionEdit), Box<JsonRpcResponse>> {
    if !patch_val.is_object() {
        return Err(Box::new(err(req_id, -32602, "Invalid patch (expected object)", None)));
    }
    let parsed = TaskUpdate::from_json(patch_val, &["description_append", "description_check", "description_uncheck"])
        .and_then(|patch| parse_description_edit(patch_val).map(|edit| (patch, edit)));
    let (patch, edit) = parsed.map_err(|msg| Box::new(err(req_id.clone(), -32602, &msg, None)))?;
    edit.validate().map_err(|error| Box::new(task_mutation_error(req_id, error, -32005, "Task update failed", RequestedEnums::default(), None)))?;
    Ok((patch, edit))
}

fn parse_description_edit(patch: &Value) -> Result<DescriptionEdit, String> {
    let boxes = |key: &str| -> Result<Vec<String>, String> {
        let invalid = || format!("Invalid {key} payload (expected an array of checkbox numbers or texts)");
        match patch.get(key) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| match item {
                    Value::String(text) => Ok(text.clone()),
                    Value::Number(number) if number.is_u64() => Ok(number.to_string()),
                    _ => Err(invalid()),
                })
                .collect(),
            Some(_) => Err(invalid()),
        }
    };
    let append = match patch.get("description_append") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return Err("Invalid description_append payload".to_string()),
    };
    Ok(DescriptionEdit { append, check: boxes("description_check")?, uncheck: boxes("description_uncheck")? })
}

/// The status, priority and type a create or update asked for, to name the
/// field and suggest values when the service rejects one of them.
#[derive(Clone, Copy, Default)]
struct RequestedEnums<'a> {
    status: Option<&'a str>,
    priority: Option<&'a str>,
    task_type: Option<&'a str>,
}

impl<'a> RequestedEnums<'a> {
    fn of_create(dto: &'a TaskCreate) -> Self {
        Self { status: dto.status.as_deref(), priority: dto.priority.as_deref(), task_type: dto.task_type.as_deref() }
    }

    fn of_update(patch: &'a TaskUpdate) -> Self {
        Self { status: patch.status.as_deref(), priority: patch.priority.as_deref(), task_type: patch.task_type.as_deref() }
    }

    /// The service's validation message names the field first ("Status 'x'
    /// is not enabled ... Valid statuses: ..."): keep that message and add
    /// structured suggestions for MCP hosts.
    fn error(self, req_id: Option<Value>, msg: &str, hints: Option<&EnumHints>) -> Option<JsonRpcResponse> {
        let (field, label, raw) = if msg.starts_with("Status ") {
            ("status", "Status", self.status?)
        } else if msg.starts_with("Priority ") {
            ("priority", "Priority", self.priority?)
        } else if msg.starts_with("Type ") {
            ("type", "Type", self.task_type?)
        } else {
            return None;
        };
        let data = hints.and_then(|h| {
            let allowed = match field {
                "status" => &h.statuses,
                "priority" => &h.priorities,
                _ => &h.types,
            };
            make_enum_error_data(field, raw, allowed)
        });
        Some(err(req_id, -32602, &format!("{label} validation failed: {msg}"), data))
    }
}

/// Best-effort enum hints scoped to a project's resolved configuration so
/// validation errors can suggest the values that project actually allows.
fn enum_hints_for_project(tasks_root: &std::path::Path, project: Option<&str>) -> Option<EnumHints> {
    let scope: Vec<String> = project.iter().map(|p| p.to_string()).collect();
    let cfg = crate::config::resolution::config_for_project(tasks_root, project).ok()?;
    EnumHints::from_resolved_config(&cfg, &scope)
}

/// Map a service failure to a JSON-RPC error response. Validation errors
/// embed the project's allowed values in their message; a rejected status,
/// priority or type also carries structured suggestions for MCP hosts.
fn task_mutation_error(
    req_id: Option<Value>,
    error: LoTaRError,
    fallback_code: i64,
    fallback_message: &str,
    enums: RequestedEnums<'_>,
    hints: Option<&EnumHints>,
) -> JsonRpcResponse {
    match error {
        LoTaRError::TaskNotFound(id) => err(req_id, -32004, "Task not found", Some(json!({"message": format!("Task '{}' not found", id)}))),
        LoTaRError::ValidationError(msg) => {
            // Membership failures keep the operation envelope (`Task
            // create/update failed` + `data.message`) clients already parse;
            // other validation errors use the invalid-params code with
            // optional enum suggestions.
            if msg.contains("configured members") {
                err(req_id, fallback_code, fallback_message, Some(json!({"message": msg})))
            } else if let Some(response) = enums.error(req_id.clone(), &msg, hints) {
                response
            } else {
                err(req_id, -32602, &format!("Validation failed: {}", msg), None)
            }
        }
        other => err(req_id, fallback_code, fallback_message, Some(json!({"message": other.to_string()}))),
    }
}

pub(crate) fn handle_task_create(req: JsonRpcRequest) -> JsonRpcResponse {
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));

    // The body as REST reads it too (DEV-1185); the service validates the
    // enum values against the target project.
    let mut dto = match TaskCreate::from_json(&req.params, &["finding", "bundle"]) {
        Ok(dto) => dto,
        Err(msg) => return err(req.id, -32602, &msg, None),
    };
    let typed_project = dto.project.is_some();
    let project = match dto.project.as_deref() {
        Some(name) => crate::utils::project::resolve_project_input(name.trim(), &resolver.path),
        None => dto.project.insert(TaskService::resolve_create_project(&resolver.path, None)).clone(),
    };
    let enum_hints = enum_hints_for_project(&resolver.path, Some(&project));
    let text = |key: &str| req.params.get(key).and_then(|v| v.as_str()).map(str::to_string);
    let options = crate::services::finding_service::AddOptions { finding: text("finding"), bundle: text("bundle"), project_name: None, typed_project };
    let requested = dto.clone();
    let enums = RequestedEnums::of_create(&requested);

    let mut storage = Storage::new(&resolver.path.clone());
    // Report once (DEV-317): with a finding an existing ticket for it is
    // returned instead of a new one.
    match crate::services::instance_writes::add(&mut storage, dto, options, &|_| {}) {
        Ok(added) => {
            let mut response_body = make_task_create_payload(&added.task, &req.params, enum_hints.as_ref());
            if let Some(root) = response_body.as_object_mut() {
                if let Some(finding) = &added.finding {
                    root.insert("finding".into(), serde_json::to_value(finding).unwrap_or(Value::Null));
                }
                if !added.created() {
                    root.remove("metadata");
                }
                if !added.similar.is_empty() {
                    root.insert("similar".into(), serde_json::to_value(&added.similar).unwrap_or(Value::Null));
                }
            }
            text_result(req.id, &response_body)
        }
        Err(e) => task_mutation_error(req.id, e, -32000, "Task create failed", enums, enum_hints.as_ref()),
    }
}

fn make_task_create_payload(task: &TaskDTO, params: &Value, enum_hints: Option<&EnumHints>) -> Value {
    let mut root = serde_json::Map::new();
    root.insert("task".into(), serde_json::to_value(task).unwrap_or(Value::Null));

    let mut metadata = serde_json::Map::new();
    let applied_defaults = applied_defaults_for_task_create(params, task);
    if !applied_defaults.is_empty() {
        metadata.insert("appliedDefaults".into(), Value::Array(applied_defaults));
    }
    if let Some(hints) = enum_hints {
        metadata.insert("enumHints".into(), enum_hints_to_value(hints));
    }
    if !metadata.is_empty() {
        root.insert("metadata".into(), Value::Object(metadata));
    }

    Value::Object(root)
}

fn applied_defaults_for_task_create(params: &Value, task: &TaskDTO) -> Vec<Value> {
    fn provided(params: &Value, key: &str) -> bool {
        params.get(key).is_some_and(|value| if let Some(s) = value.as_str() { !s.trim().is_empty() } else { !value.is_null() })
    }

    #[expect(clippy::needless_pass_by_value, reason = "callers pass owned temporaries (format!/json!/errors), so taking ownership keeps call sites simple")]
    fn push_default(acc: &mut Vec<Value>, field: &str, value: Value) {
        acc.push(json!({ "field": field, "value": value }));
    }

    let mut defaults = Vec::new();
    if !provided(params, "priority") {
        push_default(&mut defaults, "priority", Value::String(task.priority.to_string()));
    }
    let provided_type = provided(params, "type") || provided(params, "task_type");
    if !provided_type {
        push_default(&mut defaults, "type", Value::String(task.task_type.to_string()));
    }
    if !provided(params, "status") {
        push_default(&mut defaults, "status", Value::String(task.status.to_string()));
    }
    if !provided(params, "reporter")
        && let Some(reporter) = task.reporter.as_ref()
    {
        push_default(&mut defaults, "reporter", Value::String(reporter.clone()));
    }
    if !provided(params, "assignee")
        && let Some(assignee) = task.assignee.as_ref()
    {
        push_default(&mut defaults, "assignee", Value::String(assignee.clone()));
    }
    if params.get("tags").is_none() && !task.tags.is_empty() {
        push_default(&mut defaults, "tags", serde_json::to_value(&task.tags).unwrap_or(Value::Array(Vec::new())));
    }

    defaults
}

/// The `id` and `project` of a tool call as the task services take them. A bare number becomes the full ID it names
/// (DEV-2082) and has used up `project`: a moved ticket is in another one by now. A full ID stays as typed, and an
/// existing `project` gets its folder's spelling.
fn typed_task(resolver: &TasksDirectoryResolver, id: &str, project: Option<&str>) -> LoTaRResult<(String, Option<String>)> {
    let id = id.trim();
    if is_bare_number(id) {
        return Ok((ProjectResolver::new(resolver)?.get_full_task_id(id, project)?, None));
    }
    let project = project.map(|typed| crate::utils::project::find_project(typed, &resolver.path).unwrap_or_else(|| typed.to_string()));
    Ok((id.to_string(), project))
}

pub(crate) fn handle_task_get(req: JsonRpcRequest) -> JsonRpcResponse {
    let Some(id) = req.params.get("id").and_then(|v| v.as_str()) else {
        return err(req.id, -32602, "Missing id", None);
    };
    let project = req.params.get("project").and_then(|v| v.as_str());
    let include_deleted = req.params.get("include_deleted").and_then(|v| v.as_bool()).unwrap_or(false);
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let storage = Storage::new(&resolver.path);
    let get = if include_deleted { TaskService::get_including_deleted } else { TaskService::get };
    let outcome = typed_task(&resolver, id, project).and_then(|(id, project)| get(&storage, &id, project.as_deref()));
    match outcome {
        Ok(task) => text_result(req.id, &task),
        Err(e) => err(req.id, -32004, "Task not found", Some(json!({"message": e.to_string()}))),
    }
}

/// The task's changes, comments, commits and agent jobs, oldest first (DEV-518); `threads` adds each job's thread,
/// `last` keeps only the newest entries (DEV-2472).
pub(crate) fn handle_task_timeline(req: JsonRpcRequest) -> JsonRpcResponse {
    let Some(id) = req.params.get("id").and_then(|v| v.as_str()) else {
        return err(req.id, -32602, "Missing id", None);
    };
    let project = req.params.get("project").and_then(|v| v.as_str());
    let threads = req.params.get("threads").and_then(|v| v.as_bool()).unwrap_or(false);
    // The tool's schema refused anything but a whole number >= 1.
    let last = req.params.get("last").and_then(|v| v.as_u64()).map(|n| usize::try_from(n).unwrap_or(usize::MAX));
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let outcome = typed_task(&resolver, id, project)
        .and_then(|(id, project)| crate::services::task_timeline::TaskTimelineService::build_newest(&resolver.path, &id, project.as_deref(), threads, last));
    match outcome {
        Ok((timeline, _)) => text_result(req.id, &timeline),
        Err(e) => err(req.id, -32004, "Task not found", Some(json!({"message": e.to_string()}))),
    }
}

pub(crate) fn handle_task_update(req: JsonRpcRequest) -> JsonRpcResponse {
    let Some(id) = req.params.get("id").and_then(|v| v.as_str()) else {
        return err(req.id, -32602, "Missing id", None);
    };
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let patch_val = req.params.get("patch").cloned().unwrap_or(json!({}));
    let (patch, edit) = match parse_task_update_patch(req.id.clone(), &patch_val) {
        Ok(parsed) => parsed,
        Err(resp) => return *resp,
    };

    // The service validates the enum values against the task's project; a
    // rejected one gets suggestions from the same project's hints.
    let current = crate::storage::moves::current_id(&resolver.path, id);
    let project_prefix = crate::storage::TaskId::parse(&current).map(|parsed| parsed.project).unwrap_or_default();
    let project_cfg = crate::config::resolution::config_for_project(resolver.path.as_path(), Some(project_prefix.as_str()))
        .unwrap_or_else(|_| crate::config::types::ResolvedConfig::from_global(crate::config::types::GlobalConfig::default()));
    let enum_hints = enum_hints_for_project(resolver.path.as_path(), Some(&project_prefix));
    let requested = patch.clone();
    let enums = RequestedEnums::of_update(&requested);

    // A restricted session (agent jobs) may not start agents, and assigning
    // a ticket to an agent profile starts one (DEV-277).
    if crate::mcp::server::tools_restricted()
        && let Some(assignee) = patch.assignee.as_deref()
        && let Some(profile) = assignee.trim().strip_prefix('@')
        && project_cfg.is_agent(profile)
    {
        return err(req.id, -32602, &format!("Assigning tickets to agent profile '@{profile}' is not available in this session"), None);
    }

    let mut storage = Storage::new(&resolver.path.clone());
    match crate::services::instance_writes::update_with_edit(&mut storage, id, patch, edit.into(), &|_| {}) {
        // A running agent job holds a status/assignee change for its end
        // (DEV-320), or the change took a queued job off the ticket
        // (DEV-1648): the task JSON gains `deferred` or `dropped_job`, and a
        // `message`.
        Ok(receipt) if receipt.deferred.is_some() || receipt.dropped_job.is_some() => {
            let mut value = serde_json::to_value(&receipt.dto).unwrap_or_default();
            if let Some(object) = value.as_object_mut() {
                let mut messages = Vec::new();
                if let Some(deferred) = receipt.deferred {
                    messages.extend(crate::api_types::describe_job_outcome(&deferred));
                    object.insert("deferred".into(), json!(deferred));
                }
                if let Some(dropped) = receipt.dropped_job {
                    messages.push(dropped.message.clone());
                    object.insert("dropped_job".into(), json!(dropped));
                }
                object.insert("message".into(), json!(messages.join("; ")));
            }
            text_result(req.id, &value)
        }
        Ok(receipt) => text_result(req.id, &receipt.dto),
        Err(e) => task_mutation_error(req.id, e, -32005, "Task update failed", enums, enum_hints.as_ref()),
    }
}

/// A failed comment change on task `id`; `envelope` names the change.
fn comment_error(req_id: Option<Value>, id: &str, envelope: &str, error: &LoTaRError) -> JsonRpcResponse {
    match error {
        LoTaRError::TaskNotFound(_) | LoTaRError::ProjectNotFound(_) => {
            err(req_id, -32004, "Task not found", Some(json!({"message": format!("Task '{id}' not found")})))
        }
        LoTaRError::ValidationError(message) if message.starts_with("Invalid comment index") => err(req_id, -32602, "Invalid comment index", None),
        error => domain_service_error(req_id, envelope, error),
    }
}

pub(crate) fn handle_task_comment_add(req: JsonRpcRequest) -> JsonRpcResponse {
    let id = match req.params.get("id").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return err(req.id, -32602, "Missing id", None),
    };
    // Plain text, or a question / answer comment (DEV-488).
    let request = match crate::services::task_questions::CommentRequest::from_json(&req.params) {
        Ok(request) => request,
        Err(message) => return err(req.id, -32602, &message, None),
    };

    let resolver = try_rpc!(resolve_tasks_dir(&req.id));

    let mut storage = Storage::new(&resolver.path.clone());

    let added = match crate::services::instance_writes::comment(&mut storage, &id, request, &|_| {}) {
        Ok(added) => added,
        Err(LoTaRError::ValidationError(message)) => return err(req.id, -32602, &message, None),
        Err(error) => return comment_error(req.id, &id, "Task comment add failed", &error),
    };

    // An identical open question writes nothing (DEV-949).
    let payload = match added.identical_open {
        Some(open) => json!({
            "status": "skipped",
            "action": "comment_add",
            "id": added.dto.id,
            "open_question": open,
            "message": format!("Not posted: {} has this question open since {open}", added.dto.id),
            "task": added.dto,
        }),
        None => json!({
            "status": "ok",
            "action": "comment_add",
            "id": added.dto.id,
            "task": added.dto,
        }),
    };

    text_result(req.id, &payload)
}

pub(crate) fn handle_task_comment_update(req: JsonRpcRequest) -> JsonRpcResponse {
    let id = match req.params.get("id").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return err(req.id, -32602, "Missing id", None),
    };
    let index = match req.params.get("index") {
        Some(Value::Number(num)) => num.as_u64().and_then(|v| usize::try_from(v).ok()),
        Some(Value::String(text)) => text.trim().parse::<usize>().ok(),
        _ => None,
    };
    let Some(index) = index else {
        return err(req.id, -32602, "Missing index", None);
    };
    let text = match req.params.get("text").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return err(req.id, -32602, "Missing text", None),
    };

    let resolver = try_rpc!(resolve_tasks_dir(&req.id));

    let mut storage = Storage::new(&resolver.path.clone());

    let dto =
        match crate::services::instance_writes::change_comment(&mut storage, &id, index, crate::services::instance_writes::CommentChange::Edit(&text), &|_| {})
        {
            Ok(receipt) => receipt.dto,
            Err(error) => return comment_error(req.id, &id, "Task comment update failed", &error),
        };

    let payload = json!({
        "status": "ok",
        "action": "comment_update",
        "id": dto.id,
        "index": index,
        "task": dto,
    });

    text_result(req.id, &payload)
}

pub(crate) fn handle_task_comment_delete(req: JsonRpcRequest) -> JsonRpcResponse {
    comment_deleted(req, true)
}

pub(crate) fn handle_task_comment_restore(req: JsonRpcRequest) -> JsonRpcResponse {
    comment_deleted(req, false)
}

/// `task_comment_delete` and `task_comment_restore` (DEV-809).
fn comment_deleted(req: JsonRpcRequest, delete: bool) -> JsonRpcResponse {
    let id = match req.params.get("id").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return err(req.id, -32602, "Missing id", None),
    };
    let index = match req.params.get("index") {
        Some(Value::Number(num)) => num.as_u64().and_then(|v| usize::try_from(v).ok()),
        Some(Value::String(text)) => text.trim().parse::<usize>().ok(),
        _ => None,
    };
    let Some(index) = index else {
        return err(req.id, -32602, "Missing index", None);
    };
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let mut storage = Storage::new(&resolver.path.clone());
    let change = if delete { crate::services::instance_writes::CommentChange::Delete } else { crate::services::instance_writes::CommentChange::Restore };
    let result = crate::services::instance_writes::change_comment(&mut storage, &id, index, change, &|_| {});
    let receipt = match result {
        Ok(receipt) => receipt,
        Err(error) => return comment_error(req.id, &id, if delete { "Task comment delete failed" } else { "Task comment restore failed" }, &error),
    };
    let payload = json!({
        "status": "ok",
        "action": if delete { "comment_delete" } else { "comment_restore" },
        "id": receipt.dto.id,
        "index": index,
        "changed": receipt.changed,
        "task": receipt.dto,
    });
    text_result(req.id, &payload)
}

/// `ids` with each ticket once, at its first place and as typed there
/// (DEV-2144). `full_id` turns an ID the tool accepts into a full one; an ID
/// it can't stays in the list, so the tool reports it. Spellings are compared
/// before the first change, as a rule may move a ticket during the call.
fn once_per_ticket(root: &std::path::Path, mut ids: Vec<String>, mut full_id: impl FnMut(&str) -> Option<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(crate::storage::moves::current_id(root, full_id(id).as_deref().unwrap_or(id))));
    ids
}

pub(crate) fn handle_task_bulk_update(req: JsonRpcRequest) -> JsonRpcResponse {
    let ids = match req.params.get("ids").and_then(|v| v.as_array()) {
        Some(arr) => arr.iter().filter_map(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| s.to_string()).collect::<Vec<_>>(),
        None => return err(req.id, -32602, "Missing ids", None),
    };
    if ids.is_empty() {
        return err(req.id, -32602, "ids must not be empty", None);
    }

    let patch_val = req.params.get("patch").cloned().unwrap_or(json!({}));

    let stop_on_error = req.params.get("stop_on_error").and_then(|v| v.as_bool()).unwrap_or(false);

    let resolver = try_rpc!(resolve_tasks_dir(&req.id));

    // Shape errors fail the whole call before any mutation; per-task enum
    // validation happens inside TaskService against each task's project.
    let (patch, edit) = match parse_task_update_patch(req.id.clone(), &patch_val) {
        Ok(parsed) => parsed,
        Err(resp) => return *resp,
    };

    let mut storage = Storage::new(&resolver.path.clone());
    let mut updated: Vec<TaskDTO> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();

    let mut deferred: Vec<Value> = Vec::new();
    let mut dropped_jobs: Vec<Value> = Vec::new();
    for id in once_per_ticket(&resolver.path, ids, |_| None) {
        match crate::services::instance_writes::update_with_edit(&mut storage, &id, patch.clone(), edit.clone().into(), &|_| {}) {
            Ok(receipt) => {
                if let Some(outcome) = receipt.deferred {
                    deferred.push(json!({"id": receipt.dto.id, "message": crate::api_types::describe_job_outcome(&outcome).join("; "), "outcome": outcome}));
                }
                if let Some(dropped) = receipt.dropped_job {
                    let mut value = json!(dropped);
                    value["id"] = json!(receipt.dto.id);
                    dropped_jobs.push(value);
                }
                updated.push(receipt.dto);
            }
            Err(e) => {
                failed.push(json!({"id": id, "error": e.to_string()}));
                if stop_on_error {
                    break;
                }
            }
        }
    }

    let mut payload = json!({
        "status": "ok",
        "updated": updated,
        "failed": failed,
    });
    if !dropped_jobs.is_empty() {
        payload["dropped_jobs"] = json!(dropped_jobs);
    }
    if !deferred.is_empty() {
        payload["deferred"] = json!(deferred);
    }

    text_result(req.id, &payload)
}

pub(crate) fn handle_task_bulk_comment_add(req: JsonRpcRequest) -> JsonRpcResponse {
    let ids = match req.params.get("ids").and_then(|v| v.as_array()) {
        Some(arr) => arr.iter().filter_map(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| s.to_string()).collect::<Vec<_>>(),
        None => return err(req.id, -32602, "Missing ids", None),
    };
    if ids.is_empty() {
        return err(req.id, -32602, "ids must not be empty", None);
    }
    let text = match req.params.get("text").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return err(req.id, -32602, "Missing text", None),
    };
    let stop_on_error = req.params.get("stop_on_error").and_then(|v| v.as_bool()).unwrap_or(false);

    let resolver = try_rpc!(resolve_tasks_dir(&req.id));

    let mut storage = Storage::new(&resolver.path.clone());
    let mut updated: Vec<TaskDTO> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();

    // Delegate per item to the shared comment pipeline so bulk comments
    // record identical history/timestamps and fire `on.commented`
    // automation exactly once per task, matching the single-task handler.
    // Malformed or unknown ids surface as per-item failures through the
    // service's own errors; stop_on_error aborts the batch.
    for id in once_per_ticket(&resolver.path, ids, |_| None) {
        let request = crate::services::task_questions::CommentRequest::Plain { text: text.clone(), report: None };
        match crate::services::instance_writes::comment(&mut storage, &id, request, &|_| {}) {
            Ok(added) => updated.push(added.dto),
            Err(error) => {
                failed.push(json!({"id": id, "error": error.to_string()}));
                if stop_on_error {
                    break;
                }
            }
        }
    }

    let payload = json!({
        "status": "ok",
        "updated": updated,
        "failed": failed,
    });

    text_result(req.id, &payload)
}

pub(crate) fn handle_task_bulk_reference_add(req: JsonRpcRequest) -> JsonRpcResponse {
    handle_task_bulk_reference_mutation(req, true)
}

pub(crate) fn handle_task_bulk_reference_remove(req: JsonRpcRequest) -> JsonRpcResponse {
    handle_task_bulk_reference_mutation(req, false)
}

fn handle_task_bulk_reference_mutation(req: JsonRpcRequest, is_add: bool) -> JsonRpcResponse {
    let ids = match req.params.get("ids").and_then(|v| v.as_array()) {
        Some(arr) => arr.iter().filter_map(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| s.to_string()).collect::<Vec<_>>(),
        None => return err(req.id, -32602, "Missing ids", None),
    };
    if ids.is_empty() {
        return err(req.id, -32602, "ids must not be empty", None);
    }
    let kind = match req.params.get("kind").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_ascii_lowercase(),
        _ => return err(req.id, -32602, "Missing kind", None),
    };
    let value = match req.params.get("value").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return err(req.id, -32602, "Missing value", None),
    };

    let stop_on_error = req.params.get("stop_on_error").and_then(|v| v.as_bool()).unwrap_or(false);

    let resolver = try_rpc!(resolve_tasks_dir(&req.id));

    let mut storage = Storage::new(&resolver.path.clone());
    // The repo root is resolved once but required only per arm: code ADD
    // and both `file` operations resolve repository-relative paths, while
    // code REMOVE matches stored values only and works outside Git (same
    // rule as the single-task handler). A missing root fails just the
    // items that need it instead of aborting the whole batch.
    let repo_root = if kind == "code" || kind == "file" { code_repo_root(storage.root_path.as_path()) } else { None };

    let mut updated: Vec<Value> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();

    // Managed attachment references are processed PER ITEM below: each
    // task resolves its own canonical storage location (DEV-56 fail-closed
    // rules) and its own project-configured store, then takes that store's
    // cross-process lock (store-lock -> task-lock) before any mutation. A
    // whole-batch lock would use the wrong store for mixed-project batches
    // where each project configures a different `attachments.dir`.
    // Repository `file` references can never resolve inside any store
    // (rejected by the service guard), so they stay unlocked.

    let project = req.params.get("project").and_then(|v| v.as_str());
    let ids = match ProjectResolver::new(&resolver) {
        Ok(mut projects) => once_per_ticket(&resolver.path, ids, |id| projects.get_full_task_id(id, project).ok()),
        // Each item reports the error below.
        Err(_) => ids,
    };
    for id in ids {
        let normalized_id = match ProjectResolver::new(&resolver).and_then(|mut projects| projects.get_full_task_id(&id, project)) {
            Ok(full) => full,
            Err(e) => {
                failed.push(json!({"id": id, "error": e.to_string()}));
                if stop_on_error {
                    break;
                }
                continue;
            }
        };

        if kind == "attachment" {
            // The per-item store lock is acquired and released inside
            // attachment_bulk_item, so post-commit hooks run after it here.
            match attachment_bulk_item(&mut storage, &normalized_id, &value, is_add) {
                Ok(outcome) => {
                    ReferenceService::dispatch_post_commit(&mut storage, &outcome);
                    updated.push(json!({"id": normalized_id, "changed": outcome.changed, "task": outcome.task}))
                }
                Err(error) => {
                    failed.push(json!({"id": normalized_id, "error": error}));
                    if stop_on_error {
                        break;
                    }
                }
            }
            continue;
        }

        let result: Result<ReferenceMutationOutcome, String> = match (kind.as_str(), is_add) {
            ("link", true) => ReferenceService::attach_link_reference(&mut storage, &normalized_id, &value),
            ("link", false) => ReferenceService::detach_link_reference(&mut storage, &normalized_id, &value),
            ("code", true) => match repo_root.as_deref() {
                Some(root) => ReferenceService::attach_code_reference(&mut storage, root, &normalized_id, &value),
                None => Err(LoTaRError::ValidationError("Unable to locate git repository".to_string())),
            },
            ("code", false) => ReferenceService::detach_code_reference(&mut storage, &normalized_id, &value),
            ("file", true) => match repo_root.as_deref() {
                Some(root) => ReferenceService::attach_file_reference(&mut storage, root, &normalized_id, &value),
                None => Err(LoTaRError::ValidationError("Unable to locate git repository".to_string())),
            },
            ("file", false) => match repo_root.as_deref() {
                Some(root) => ReferenceService::detach_file_reference(&mut storage, root, &normalized_id, &value),
                None => Err(LoTaRError::ValidationError("Unable to locate git repository".to_string())),
            },
            ("jira", true) => ReferenceService::attach_platform_reference(&mut storage, &normalized_id, "jira", &value),
            ("jira", false) => ReferenceService::detach_platform_reference(&mut storage, &normalized_id, "jira", &value),
            ("github", true) => ReferenceService::attach_platform_reference(&mut storage, &normalized_id, "github", &value),
            ("github", false) => ReferenceService::detach_platform_reference(&mut storage, &normalized_id, "github", &value),
            _ => {
                return err(req.id, -32602, "Invalid kind", Some(json!({"message": "kind must be one of: link, file, code, jira, github, attachment"})));
            }
        }
        .map_err(|e| e.to_string());

        match result {
            Ok(outcome) => {
                // link/code/file/platform items hold no store lock; hook
                // dispatch here is already after every relevant lock.
                ReferenceService::dispatch_post_commit(&mut storage, &outcome);
                updated.push(json!({"id": normalized_id, "changed": outcome.changed, "task": outcome.task}))
            }
            Err(error) => {
                failed.push(json!({"id": normalized_id, "error": error}));
                if stop_on_error {
                    break;
                }
            }
        }
    }

    let payload = json!({
        "status": "ok",
        "action": if is_add { "add" } else { "remove" },
        "kind": kind,
        "value": value,
        "updated": updated,
        "failed": failed,
    });

    text_result(req.id, &payload)
}

/// Process ONE managed attachment reference item in a bulk batch. The
/// task's canonical storage location is resolved first and fails closed
/// (malformed, unknown, or ambiguous identity aborts only this item);
/// the store and its cross-process lock come from the task's own
/// project config at its actual root, so mixed-project batches with
/// different `attachments.dir` stores never lock or precheck the wrong
/// root. Adds require the named blob in THAT store; removes are
/// reference-only and work with missing/stale blobs.
fn attachment_bulk_item(storage: &mut Storage, full_id: &str, value: &str, is_add: bool) -> Result<ReferenceMutationOutcome, String> {
    let location = storage.resolve_task_location(full_id).map_err(|e| e.to_string())?;
    let project = location.id.project.clone();
    let cfg = crate::config::resolution::config_for_project(&location.root, Some(&project)).map_err(|e| format!("Failed to load project config: {e}"))?;
    let root = crate::services::attachment_service::AttachmentService::resolve_attachments_root(&location.root, &cfg).map_err(|e| e.to_string())?;
    let _guard = crate::services::attachment_service::AttachmentService::lock_store(&root).map_err(|e| e.to_string())?;
    if is_add {
        crate::services::attachment_service::AttachmentService::resolve_attachment_path(&root, value)?;
    }
    if is_add {
        crate::services::attachment_service::AttachmentService::attach_managed_reference(storage, full_id, value)
    } else {
        crate::services::attachment_service::AttachmentService::detach_managed_reference(storage, full_id, value)
    }
    .map_err(|e| e.to_string())
}

pub(crate) fn handle_task_reference_add(req: JsonRpcRequest) -> JsonRpcResponse {
    handle_task_reference_mutation(req, true)
}

pub(crate) fn handle_task_reference_remove(req: JsonRpcRequest) -> JsonRpcResponse {
    handle_task_reference_mutation(req, false)
}

fn handle_task_reference_mutation(req: JsonRpcRequest, is_add: bool) -> JsonRpcResponse {
    let id = match req.params.get("id").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return err(req.id, -32602, "Missing id", None),
    };
    let project = req.params.get("project").and_then(|v| v.as_str());
    let kind = match req.params.get("kind").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_ascii_lowercase(),
        _ => return err(req.id, -32602, "Missing kind", None),
    };
    let value = match req.params.get("value").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return err(req.id, -32602, "Missing value", None),
    };

    let resolver = try_rpc!(resolve_tasks_dir(&req.id));

    let mut project_resolver = match ProjectResolver::new(&resolver) {
        Ok(r) => r,
        Err(e) => {
            return internal_error(req.id, format!("Failed to initialize project resolver: {}", e));
        }
    };

    let full_id = match project_resolver.get_full_task_id(&id, project) {
        Ok(v) => v,
        Err(e) => {
            return err(req.id, -32602, "Invalid task id", Some(json!({"message": e.to_string()})));
        }
    };

    let mut storage = Storage::new(&resolver.path);
    let result: Result<ReferenceMutationOutcome, String> = {
        // Managed attachment references participate in the blob lifecycle:
        // hold the cross-process store lock across the mutation (store-lock ->
        // task-lock order), exactly like the batch reference handler, REST
        // upload/remove, and the CLI. The guard is scoped so it drops before
        // post-commit hooks run. Repository `file` references can never
        // resolve inside the store (rejected by the service guard) and stay
        // unlocked.
        let _store_guard = if kind == "attachment" {
            let project = crate::storage::TaskId::parse(&full_id).ok().map(|parsed| parsed.project);
            let cfg = crate::config::resolution::config_for_project(&resolver.path, project.as_deref())
                .unwrap_or_else(|_| crate::config::types::ResolvedConfig::from_global(crate::config::types::GlobalConfig::default()));
            let root = match crate::services::attachment_service::AttachmentService::resolve_attachments_root(&resolver.path, &cfg) {
                Ok(root) => root,
                Err(e) => {
                    return err(
                        req.id,
                        -32000,
                        if is_add { "Task reference add failed" } else { "Task reference remove failed" },
                        Some(json!({"message": e.to_string()})),
                    );
                }
            };
            match crate::services::attachment_service::AttachmentService::lock_store(&root) {
                Ok(guard) => {
                    // Fail closed when the named blob is not present in the
                    // store — checked UNDER the store lock (matching the
                    // bulk handler and CLI) so a concurrent remove cannot
                    // delete the blob between the check and the attach.
                    if is_add && let Err(message) = crate::services::attachment_service::AttachmentService::resolve_attachment_path(&root, &value) {
                        return err(req.id, -32000, "Task reference add failed", Some(json!({"message": message})));
                    }
                    Some(guard)
                }
                Err(e) => {
                    return err(
                        req.id,
                        -32000,
                        if is_add { "Task reference add failed" } else { "Task reference remove failed" },
                        Some(json!({"message": e.to_string()})),
                    );
                }
            }
        } else {
            None
        };

        match (kind.as_str(), is_add) {
            ("link", true) => ReferenceService::attach_link_reference(&mut storage, &full_id, &value),
            ("link", false) => ReferenceService::detach_link_reference(&mut storage, &full_id, &value),
            ("code", true) => {
                let repo_root = match code_repo_root(storage.root_path.as_path()) {
                    Some(root) => root,
                    None => {
                        return err(req.id, -32000, "Task reference add failed", Some(json!({"message": "Unable to locate git repository"})));
                    }
                };
                ReferenceService::attach_code_reference(&mut storage, &repo_root, &full_id, &value)
            }
            ("code", false) => ReferenceService::detach_code_reference(&mut storage, &full_id, &value),
            ("file", true) => {
                let repo_root = match code_repo_root(storage.root_path.as_path()) {
                    Some(root) => root,
                    None => {
                        return err(req.id, -32000, "Task reference add failed", Some(json!({"message": "Unable to locate git repository"})));
                    }
                };
                ReferenceService::attach_file_reference(&mut storage, &repo_root, &full_id, &value)
            }
            ("file", false) => {
                let repo_root = match code_repo_root(storage.root_path.as_path()) {
                    Some(root) => root,
                    None => {
                        return err(req.id, -32000, "Task reference remove failed", Some(json!({"message": "Unable to locate git repository"})));
                    }
                };
                ReferenceService::detach_file_reference(&mut storage, &repo_root, &full_id, &value)
            }
            ("attachment", true) => crate::services::attachment_service::AttachmentService::attach_managed_reference(&mut storage, &full_id, &value),
            ("attachment", false) => crate::services::attachment_service::AttachmentService::detach_managed_reference(&mut storage, &full_id, &value),
            ("jira", true) => ReferenceService::attach_platform_reference(&mut storage, &full_id, "jira", &value),
            ("jira", false) => ReferenceService::detach_platform_reference(&mut storage, &full_id, "jira", &value),
            ("github", true) => ReferenceService::attach_platform_reference(&mut storage, &full_id, "github", &value),
            ("github", false) => ReferenceService::detach_platform_reference(&mut storage, &full_id, "github", &value),
            _ => {
                return err(req.id, -32602, "Invalid kind", Some(json!({"message": "kind must be one of: link, file, code, jira, github, attachment"})));
            }
        }
        .map_err(|e| e.to_string())
    }; // the store guard (if any) has dropped: hooks are safe to run

    if let Ok(outcome) = &result {
        ReferenceService::dispatch_post_commit(&mut storage, outcome);
    }

    match result {
        Ok(outcome) => {
            let payload = json!({
                "task": outcome.task,
                "changed": outcome.changed,
                "action": if is_add { "add" } else { "remove" },
                "kind": kind,
                "value": value,
                "id": full_id,
            });
            text_result(req.id, &payload)
        }
        Err(message) => {
            err(req.id, -32000, if is_add { "Task reference add failed" } else { "Task reference remove failed" }, Some(json!({"message": message})))
        }
    }
}

pub(crate) fn handle_task_delete(req: JsonRpcRequest) -> JsonRpcResponse {
    let Some(id) = req.params.get("id").and_then(|v| v.as_str()) else {
        return err(req.id, -32602, "Missing id", None);
    };
    let project = req.params.get("project").and_then(|v| v.as_str());
    let hard = req.params.get("hard").and_then(|v| v.as_bool()).unwrap_or(false);
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let mut storage = Storage::new(&resolver.path);
    let outcome = typed_task(&resolver, id, project)
        .and_then(|(id, project)| crate::services::instance_writes::delete(&mut storage, &id, project.as_deref(), hard, &|_| {}));
    match outcome {
        Ok(outcome) => {
            let payload = json!({
                "deleted": outcome.deleted,
                "hard": outcome.hard,
                "warnings": outcome.warnings,
            });
            text_result(req.id, &payload)
        }
        Err(e) => err(req.id, -32006, "Task delete failed", Some(json!({"message": e.to_string()}))),
    }
}

pub(crate) fn handle_task_restore(req: JsonRpcRequest) -> JsonRpcResponse {
    let Some(id) = req.params.get("id").and_then(|v| v.as_str()) else {
        return err(req.id, -32602, "Missing id", None);
    };
    let project = req.params.get("project").and_then(|v| v.as_str());
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let mut storage = Storage::new(&resolver.path);
    let outcome =
        typed_task(&resolver, id, project).and_then(|(id, project)| crate::services::instance_writes::restore(&mut storage, &id, project.as_deref(), &|_| {}));
    match outcome {
        Ok(receipt) => text_result(req.id, &receipt.dto),
        Err(e) => err(req.id, -32007, "Task restore failed", Some(json!({"message": e.to_string()}))),
    }
}

pub(crate) fn handle_task_archive(req: JsonRpcRequest) -> JsonRpcResponse {
    archive_tool(req, true)
}

pub(crate) fn handle_task_unarchive(req: JsonRpcRequest) -> JsonRpcResponse {
    archive_tool(req, false)
}

fn archive_tool(req: JsonRpcRequest, archive: bool) -> JsonRpcResponse {
    let Some(id) = req.params.get("id").and_then(|v| v.as_str()) else {
        return err(req.id, -32602, "Missing id", None);
    };
    let project = req.params.get("project").and_then(|v| v.as_str());
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let mut storage = Storage::new(&resolver.path);
    let outcome = typed_task(&resolver, id, project)
        .and_then(|(id, project)| crate::services::instance_writes::archive(&mut storage, &id, project.as_deref(), archive, &|_| {}));
    match outcome {
        Ok(receipt) => text_result(req.id, &receipt.dto),
        Err(e) => err(req.id, -32007, if archive { "Task archive failed" } else { "Task unarchive failed" }, Some(json!({"message": e.to_string()}))),
    }
}

pub(crate) fn handle_task_move(req: JsonRpcRequest) -> JsonRpcResponse {
    let request: crate::api_types::TaskMoveRequest = match serde_json::from_value(req.params.clone()) {
        Ok(request) => request,
        Err(e) => {
            return err(req.id, -32602, "Invalid task_move params", Some(json!({"message": e.to_string()})));
        }
    };
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let mut storage = Storage::new(&resolver.path);
    let _announcement = crate::own_writes::Announcement::of(&resolver.path, &request.id);
    match crate::services::instance_writes::move_task(&mut storage, &request, &|_| {}) {
        Ok(response) => {
            if !response.dry_run {
                let actor = crate::utils::identity::resolve_current_user(None);
                crate::api_events::emit_task_moved(&response.from, &response.task, actor.as_deref());
            }
            text_result(req.id, &response)
        }
        Err(e) => err(req.id, -32007, "Task move failed", Some(json!({"message": e.to_string()}))),
    }
}

/// Map `task_list` params onto the shared task query (DEV-230). Only JSON
/// shape errors are reported here; values are validated by the query.
pub(crate) fn task_list_input(params: &Value) -> Result<crate::services::task_list::TaskQueryInput, String> {
    /// A string, or for list params a CSV string or an array of strings.
    fn strings(params: &Value, key: &str) -> Result<Vec<String>, String> {
        match params.get(key) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::String(s)) => Ok(s.split(',').map(str::trim).filter(|part| !part.is_empty()).map(str::to_string).collect()),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| item.as_str().map(|text| text.trim().to_string()).ok_or_else(|| format!("{key} entries must be strings")))
                .filter(|item| !matches!(item, Ok(text) if text.is_empty()))
                .collect(),
            Some(_) => Err(format!("{key} must be a string or array of strings")),
        }
    }
    /// A string param, kept as sent (blank values are errors downstream).
    fn string(params: &Value, key: &str) -> Result<Option<String>, String> {
        match params.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(Value::Number(n)) if key == "due_within" => Ok(Some(n.to_string())),
            Some(_) => Err(format!("{key} must be a string")),
        }
    }
    /// A CSV string or an array joined into one (blank stays blank).
    fn csv(params: &Value, key: &str) -> Result<Option<String>, String> {
        match params.get(key) {
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| item.as_str().map(|text| text.trim().to_string()).ok_or_else(|| format!("{key} entries must be strings")))
                .collect::<Result<Vec<_>, _>>()
                .map(|parts| Some(parts.join(","))),
            Some(Value::String(_)) | None | Some(Value::Null) => string(params, key),
            Some(_) => Err(format!("{key} must be a string or array of strings")),
        }
    }

    let deletion = match params.get("deletion") {
        None | Some(Value::Null) => crate::storage::DeletionFilter::default(),
        Some(Value::String(raw)) => match raw.trim() {
            "active" => crate::storage::DeletionFilter::Active,
            "deleted" => crate::storage::DeletionFilter::Deleted,
            "all" => crate::storage::DeletionFilter::All,
            other => {
                return Err(format!("deletion must be one of: active, deleted, all (found '{other}')"));
            }
        },
        Some(_) => return Err("deletion must be a string (active|deleted|all)".to_string()),
    };

    // Custom fields go in as explicit `field:<name>` filters.
    let mut fields = Vec::new();
    if let Some(raw_fields) = params.get("custom_fields") {
        let Some(map) = raw_fields.as_object() else {
            return Err("custom_fields must be an object with string or array values".to_string());
        };
        for (name, value) in map {
            let values = match value {
                Value::String(s) => vec![s.as_str()],
                Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
                Value::Null => Vec::new(),
                _ => {
                    return Err("custom_fields entries must be strings or arrays of strings".to_string());
                }
            };
            for value in values.into_iter().map(str::trim).filter(|v| !v.is_empty()) {
                fields.push((format!("field:{name}"), value.to_string()));
            }
        }
    }

    let task_type = if params.get("type").is_some_and(|v| !v.is_null()) { strings(params, "type")? } else { strings(params, "task_type")? };

    let mut input = crate::services::task_list::TaskQueryInput {
        project: params.get("project").and_then(Value::as_str).map(str::to_string),
        status: strings(params, "status")?,
        priority: strings(params, "priority")?,
        task_type,
        tags: parse_tags_params(params),
        text: params.get("search").and_then(Value::as_str).map(str::to_string),
        sprints: parse_sprint_ids_strict(params.get("sprints"))?,
        releases: strings(params, "releases")?,
        assignee: params.get("assignee").and_then(Value::as_str).map(str::to_string),
        parent: strings(params, "parent")?,
        asked_from: Vec::new(),
        fields,
        deletion,
        archived: string(params, "archived")?.map(|raw| crate::storage::layout::ArchiveFilter::parse(&raw)).transpose()?.unwrap_or_default(),
        due: string(params, "due")?,
        due_within: string(params, "due_within")?,
        recent: string(params, "recent")?,
        needs: csv(params, "needs")?,
        has: csv(params, "has")?,
        agent: csv(params, "agent")?,
        effort_min: string(params, "effort_min")?,
        effort_max: string(params, "effort_max")?,
        sort_by: string(params, "sort_by")?,
        order: string(params, "order")?,
        exclude: Vec::new(),
    };
    // The web search syntax (DEV-235), added to the other params.
    if let Some(text) = string(params, "query")? {
        input.add_search(&crate::utils::search_syntax::parse(&text)).map_err(|e| e.to_string())?;
    }
    Ok(input)
}

/// What to say about misspelled filters in the `query` param (DEV-2057), in
/// the cases of `lotar list`; `None` when there is nothing to say.
pub(crate) fn query_hint(params: &Value, nothing_found: bool, query: &TaskQuery, resolver: &TasksDirectoryResolver) -> Option<String> {
    let text = params.get("query").and_then(Value::as_str)?;
    // A failure leaves the hint out: the list is the answer.
    let hints = workspace_hints(text, nothing_found, query, resolver, |_| {});
    (!hints.is_empty()).then(|| hints.join(" "))
}

/// The MCP error for a rejected task query: invalid status, priority or
/// type values carry enum hints from the configuration they were checked
/// against; an unresolvable `@me` is `-32002`; anything else `-32602`.
pub(crate) fn query_error(
    id: Option<Value>,
    error: TaskQueryError,
    project: Option<&str>,
    tasks_root: &std::path::Path,
    base_cfg: &crate::config::types::ResolvedConfig,
) -> JsonRpcResponse {
    match error {
        TaskQueryError::InvalidEnum { field, value, message } => {
            let prefix = project.map(str::trim).filter(|p| !p.is_empty());
            let cfg =
                prefix.and_then(|prefix| crate::config::resolution::config_for_project(tasks_root, Some(prefix)).ok()).unwrap_or_else(|| base_cfg.clone());
            let scope: Vec<String> = prefix.map(str::to_string).into_iter().collect();
            let data = EnumHints::from_resolved_config(&cfg, &scope).and_then(|h| {
                let allowed = match field {
                    "status" => h.statuses.as_slice(),
                    "priority" => h.priorities.as_slice(),
                    _ => h.types.as_slice(),
                };
                make_enum_error_data(field, &value, allowed)
            });
            err(id, -32602, &format!("{field} validation failed: {message}"), data)
        }
        // Fail closed: an unresolvable identity must never widen the query.
        TaskQueryError::UnresolvedMe => err(
            id,
            -32002,
            "Could not resolve @me: no identity configured",
            Some(json!({"message": "Set default_reporter in config, git user.name, or USER environment"})),
        ),
        other => err(id, -32602, &other.to_string(), None),
    }
}

pub(crate) fn handle_task_list(req: JsonRpcRequest) -> JsonRpcResponse {
    let resolver = try_rpc!(resolve_tasks_dir(&req.id));
    let cfg_mgr = match ConfigManager::new_manager_with_tasks_dir_readonly(&resolver.path) {
        Ok(m) => m,
        Err(e) => {
            return internal_error(req.id, format!("Failed to load config: {}", e));
        }
    };
    let base_cfg = cfg_mgr.get_resolved_config();

    // The shared task query (DEV-230): this handler only maps JSON params
    // onto it and reports errors with MCP codes and enum hints.
    let input = match task_list_input(&req.params) {
        Ok(input) => input,
        Err(message) => return err(req.id, -32602, &message, None),
    };
    let project = input.project.clone();
    let query = match input.resolve(base_cfg, resolver.path.as_path()) {
        Ok(query) => query,
        Err(error) => {
            return query_error(req.id, error, project.as_deref(), &resolver.path, base_cfg);
        }
    };
    let enum_hints = {
        let scope: Vec<String> = project.iter().cloned().collect();
        EnumHints::from_resolved_config(&query.config, &scope)
    };

    let storage = Storage::new(&resolver.path.clone());
    // Filtered and in global order BEFORE pagination, so pages are stable
    // and match the REST list/export order.
    let tasks = crate::services::task_list::run(&storage, &query, Timestamp::now()).into_iter().map(|(_, t)| t).collect::<Vec<_>>();
    let limit = match parse_limit_value(req.params.get("limit"), MCP_DEFAULT_TASK_LIST_LIMIT) {
        Ok(value) if (1..=MCP_MAX_TASK_LIST_LIMIT).contains(&value) => value,
        Ok(_) => {
            return err(req.id, -32602, &format!("limit must be between 1 and {}", MCP_MAX_TASK_LIST_LIMIT), None);
        }
        Err(msg) => return err(req.id, -32602, msg, None),
    };
    // `cursor` is canonical and `offset` its alias; an explicit null means
    // "first page", so it falls through to the alias instead of shadowing it.
    let cursor_value = req.params.get("cursor").filter(|v| !v.is_null()).or_else(|| req.params.get("offset"));
    let cursor = match parse_cursor_value(cursor_value) {
        Ok(value) => value,
        Err(msg) => return err(req.id, -32602, msg, None),
    };
    let total = tasks.len();
    let start = cursor.min(total);
    let end = (start + limit).min(total);
    let mut page = tasks[start..end].to_vec();
    // Links to moved tasks show their current IDs, as task_get does.
    crate::storage::moves::current_relationships_in_list(&storage.root_path, [], page.iter_mut().map(|task| &mut task.relationships));
    let next_cursor = if end < total { Some(end) } else { None };
    let page_number = start.checked_div(limit).map(|q| q + 1).unwrap_or(1);
    let total_pages = if limit == 0 { 1 } else { total.div_ceil(limit).max(1) };
    let shown_start = start + 1;
    let shown_end = end;
    let has_more = next_cursor.is_some();
    let mut message = if total == 0 {
        "No tasks match the filters.".to_string()
    } else if page.is_empty() {
        format!("No tasks at cursor {cursor} (total {total}). Call task_list again with cursor=0 for the first page.")
    } else if has_more {
        let remaining = total - end;
        format!(
            "Showing tasks {}–{} of {} (page {} of {}). {} more task(s) available — call task_list again with cursor={} to fetch the next page.",
            shown_start, shown_end, total, page_number, total_pages, remaining, end
        )
    } else if start > 0 {
        format!("Showing tasks {}–{} of {} (page {} of {}, last page).", shown_start, shown_end, total, page_number, total_pages)
    } else {
        format!("Showing all {} matching task(s).", total)
    };
    let by_comments = comment_matches_hint(tasks.iter(), limit, query.options.search.as_ref(), &query.options.sort, "sort_by=relevance");
    for hint in query_hint(&req.params, total == 0, &query, &resolver).into_iter().chain(by_comments) {
        message = format!("{message} {hint}");
    }

    let mut payload = serde_json::Map::new();
    payload.insert("status".into(), Value::String("ok".into()));
    payload.insert("message".into(), Value::String(message));
    payload.insert("count".into(), Value::from(page.len() as u64));
    payload.insert("total".into(), Value::from(total as u64));
    payload.insert("cursor".into(), Value::from(start as u64));
    payload.insert("limit".into(), Value::from(limit as u64));
    payload.insert("page".into(), Value::from(page_number as u64));
    payload.insert("totalPages".into(), Value::from(total_pages as u64));
    payload.insert("hasMore".into(), Value::Bool(has_more));
    payload.insert("nextCursor".into(), next_cursor.map(|pos| Value::from(pos as u64)).unwrap_or(Value::Null));
    payload.insert("tasks".into(), serde_json::to_value(&page).unwrap_or_else(|_| Value::Array(Vec::new())));
    if let Some(hints) = enum_hints {
        payload.insert("enumHints".into(), enum_hints_to_value(&hints));
    }

    text_result(req.id, &Value::Object(payload))
}
