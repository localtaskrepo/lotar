use serde_json::json;

use super::super::{JsonRpcRequest, JsonRpcResponse, domain_service_error, err, text_result};
use crate::api_types::AgentJobCreateRequest;
use crate::services::agent_job_service::AgentJobService;
use crate::workspace::TasksDirectoryResolver;

pub(crate) fn handle_agent_run(req: JsonRpcRequest) -> JsonRpcResponse {
    let ticket_id = match req.params.get("ticket_id").and_then(|v| v.as_str()) {
        Some(id) => id.to_string(),
        None => {
            return err(req.id, -32602, "Missing required parameter: ticket_id", None);
        }
    };
    let prompt = match req.params.get("prompt").and_then(|v| v.as_str()) {
        Some(p) => p.to_string(),
        None => return err(req.id, -32602, "Missing required parameter: prompt", None),
    };

    let resolver = match TasksDirectoryResolver::resolve(None, None) {
        Ok(r) => r,
        Err(e) => {
            return err(req.id, -32603, &format!("Cannot resolve tasks directory: {e}"), None);
        }
    };

    let create_req = AgentJobCreateRequest {
        ticket_id,
        prompt,
        runner: req.params.get("runner").and_then(|v| v.as_str()).map(|s| s.to_string()),
        agent: req.params.get("agent").and_then(|v| v.as_str()).map(|s| s.to_string()),
        model: req.params.get("model").and_then(|v| v.as_str()).map(|s| s.to_string()),
        effort: req.params.get("effort").and_then(|v| v.as_str()).map(|s| s.to_string()),
        provider: req.params.get("provider").and_then(|v| v.as_str()).map(|s| s.to_string()),
        session: None,
        thread_name: None,
        quota_function: None,
    };

    // Through the running instance when one serves the folder (DEV-1171):
    // the job runs there, with its rules and live events.
    let body = match serde_json::to_value(&create_req) {
        Ok(body) => body,
        Err(e) => return err(req.id, -32603, &e.to_string(), None),
    };
    let project = crate::storage::TaskId::parse(create_req.ticket_id.trim()).ok().map(|id| id.project);
    let started = match crate::services::instance_writes::send(&resolver.path, project.as_deref(), &|_| {}, "/api/jobs", &body) {
        Some(answer) => answer.and_then(|mut answer| {
            serde_json::from_value(answer["data"]["job"].take()).map_err(|e| crate::errors::LoTaRError::SerializationError(e.to_string()))
        }),
        None => AgentJobService::start_job(create_req, &resolver),
    };
    match started {
        Ok(job) => {
            let payload = serde_json::to_value(&job).unwrap_or(json!({}));
            text_result(req.id, &payload)
        }
        // Bad ticket/runner/profile and job-registry rejections are expected
        // domain failures -> isError tool results; internal faults stay -32603.
        Err(e) => domain_service_error(req.id, "Agent job failed", &e),
    }
}

pub(crate) fn handle_agent_status(req: JsonRpcRequest) -> JsonRpcResponse {
    let id = match req.params.get("id").and_then(|v| v.as_str()) {
        Some(id) => id.to_string(),
        None => return err(req.id, -32602, "Missing required parameter: id", None),
    };

    match AgentJobService::get_job(&id) {
        Some(job) => {
            let payload = serde_json::to_value(&job).unwrap_or(json!({}));
            text_result(req.id, &payload)
        }
        None => err(req.id, -32000, "Job not found", None),
    }
}

pub(crate) fn handle_agent_list_jobs(req: JsonRpcRequest) -> JsonRpcResponse {
    let mut jobs = AgentJobService::list_jobs();
    jobs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let queue_stats = AgentJobService::queue_stats();

    let payload = json!({
        "jobs": jobs,
        "queue_stats": queue_stats,
    });
    text_result(req.id, &payload)
}

pub(crate) fn handle_agent_cancel(req: JsonRpcRequest) -> JsonRpcResponse {
    let id = match req.params.get("id").and_then(|v| v.as_str()) {
        Some(id) => id.to_string(),
        None => return err(req.id, -32602, "Missing required parameter: id", None),
    };

    let cancelled = match TasksDirectoryResolver::resolve(None, None)
        .ok()
        .and_then(|resolver| crate::cli::handlers::agent::cancel_through_instance(&resolver.path, &id, &|_| {}))
    {
        Some(cancelled) => cancelled,
        None => AgentJobService::cancel_job(&id),
    };
    match cancelled {
        Ok(Some(job)) => {
            let payload = json!({ "cancelled": true, "job": job });
            text_result(req.id, &payload)
        }
        Ok(None) => err(req.id, -32000, "Job not found", None),
        Err(e) => domain_service_error(req.id, "Agent cancel failed", &e),
    }
}

pub(crate) fn handle_agent_send_message(req: JsonRpcRequest) -> JsonRpcResponse {
    let id = match req.params.get("id").and_then(|v| v.as_str()) {
        Some(id) => id.to_string(),
        None => return err(req.id, -32602, "Missing required parameter: id", None),
    };
    let message = match req.params.get("message").and_then(|v| v.as_str()) {
        Some(m) => m.to_string(),
        None => return err(req.id, -32602, "Missing required parameter: message", None),
    };

    match AgentJobService::send_message(&id, &message) {
        Ok(job) => {
            let payload = serde_json::to_value(&job).unwrap_or(json!({}));
            text_result(req.id, &payload)
        }
        Err(e) => domain_service_error(req.id, "Agent send message failed", &e),
    }
}
