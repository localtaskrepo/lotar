use super::*;

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_handler("POST", "/api/jobs", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut payload: crate::api_types::AgentJobCreateRequest = try_response!(parse_body(req));
        // The profile classifies the job, not the caller (DEV-1010).
        payload.quota_function = None;

        match crate::services::agent_job_service::AgentJobService::start_api_job(payload, &resolver) {
            Ok(job) => ok_json(201, json!({"data": {"job": job}})),
            Err(err) => bad_request(err.to_string()),
        }
    });

    // GET /api/jobs -> list agent jobs, with the ones only the job logs hold (DEV-518),
    // and the agent queue of every process (DEV-771)

    api_server.register_handler("GET", "/api/jobs", |req: &HttpRequest| {
        let resolver = resolve_tasks_dir().ok();
        let mut jobs = match &resolver {
            Some(resolver) => crate::services::agent_job_service::AgentJobService::list_jobs_in(&resolver.path),
            None => crate::services::agent_job_service::AgentJobService::list_jobs(),
        };
        if let Some(ticket_id) = req.query.get("ticket_id") {
            // Jobs from before a move name the task's old ID (DEV-183).
            match &resolver {
                Some(resolver) => {
                    let moves = crate::storage::moves::MoveResolver::new(&resolver.path);
                    jobs.retain(|job| job.ticket_id == *ticket_id || moves.same(&job.ticket_id, ticket_id));
                }
                None => jobs.retain(|job| job.ticket_id == *ticket_id),
            }
        }
        if let Some(status) = req.query.get("status") {
            jobs.retain(|job| job.status.eq_ignore_ascii_case(status));
        }
        jobs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        // The counts and waiting tickets of every process, as `lotar agent queue` shows them (DEV-771).
        let overview = resolver.as_ref().and_then(|resolver| crate::services::agent_queue_service::AgentQueueService::overview(&resolver.path).ok());
        match overview {
            Some(overview) => ok_json(200, json!({"data": {"jobs": jobs, "queue_stats": overview.stats, "queue": overview.to_api()}})),
            None => {
                let queue_stats = crate::services::agent_job_service::AgentJobService::queue_stats();
                ok_json(200, json!({"data": {"jobs": jobs, "queue_stats": queue_stats}}))
            }
        }
    });

    // GET /api/jobs/get -> fetch agent job status

    api_server.register_handler("GET", "/api/jobs/get", |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => return bad_request("Missing job id".into()),
        };
        match job_with_events(&id) {
            Some((job, _)) => ok_json(200, json!({"data": {"job": job}})),
            None => not_found(format!("Job '{}' not found", id)),
        }
    });

    // GET /api/jobs/logs -> fetch agent job logs

    api_server.register_handler("GET", "/api/jobs/logs", |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => return bad_request("Missing job id".into()),
        };
        match job_with_events(&id) {
            Some((job, events)) => ok_json(200, json!({"data": {"job": job, "events": events}})),
            None => not_found(format!("Job '{}' not found", id)),
        }
    });

    // GET /api/jobs/inputs -> the prompt and settings a job's run started with (DEV-767)

    api_server.register_handler("GET", "/api/jobs/inputs", |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => return bad_request("Missing job id".into()),
        };
        let resolver = try_response!(resolve_tasks_dir());
        match crate::services::agent_job_service::AgentJobService::run_inputs_in(&resolver.path, &id) {
            Some(inputs) => ok_json(200, json!({"data": {"inputs": inputs}})),
            None => not_found(format!("Job '{}' not found", id)),
        }
    });

    // GET /api/jobs/transcript -> a job's conversation from its harnessmux event log, a page at a time (DEV-909).
    // It takes a job id only: the job's log names the session, never the caller.

    api_server.register_handler("GET", "/api/jobs/transcript", |req: &HttpRequest| {
        if let Some(other) = req.query.keys().find(|key| !matches!(key.as_str(), "id" | "after" | "limit")) {
            return bad_request(format!("Unknown parameter '{other}': the transcript takes id, after and limit"));
        }
        let id = match req.query.get("id") {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => return bad_request("Missing job id".into()),
        };
        let number = |name: &str| req.query.get(name).map(|value| value.trim().parse::<u64>().map_err(|_| format!("'{name}' must be a whole number")));
        let after = match number("after").transpose() {
            Ok(after) => after.unwrap_or(0),
            Err(err) => return bad_request(err),
        };
        let limit = match number("limit").transpose() {
            Ok(limit) => limit.map(|limit| usize::try_from(limit).unwrap_or(usize::MAX)),
            Err(err) => return bad_request(err),
        };
        let resolver = try_response!(resolve_tasks_dir());
        match crate::services::agent_job_service::AgentJobService::transcript_in(&resolver.path, &id, after, limit) {
            Some(Ok(transcript)) => ok_json(200, json!({"data": {"transcript": transcript}})),
            Some(Err(err)) => bad_request(err),
            None => not_found(format!("Job '{}' not found", id)),
        }
    });

    // GET /api/jobs/t3-thread -> a t3 job's T3 Code thread and its state now (DEV-849)

    api_server.register_handler("GET", "/api/jobs/t3-thread", |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => return bad_request("Missing job id".into()),
        };
        let resolver = try_response!(resolve_tasks_dir());
        match crate::services::agent_job_service::AgentJobService::t3_thread_in(&resolver.path, &id) {
            Some(Ok(thread)) => ok_json(200, json!({"data": {"thread": thread}})),
            Some(Err(err)) => bad_request(err),
            None => not_found(format!("Job '{}' not found", id)),
        }
    });

    // POST /api/jobs/cancel -> cancel agent job

    api_server.register_handler("POST", "/api/jobs/cancel", |req: &HttpRequest| {
        let payload: crate::api_types::AgentJobCancelRequest = try_response!(parse_body(req));
        use crate::services::agent_job_service::AgentJobService;
        let cancelled = match resolve_tasks_dir() {
            Ok(resolver) => AgentJobService::cancel_job_in(&resolver.path, &payload.id),
            Err(_) => AgentJobService::cancel_job(&payload.id),
        };
        match cancelled {
            Ok(Some(job)) => ok_json(200, json!({"data": {"cancelled": true, "job": job}})),
            Ok(None) => not_found(format!("Job '{}' not found", payload.id)),
            Err(err) => bad_request(err.to_string()),
        }
    });

    // POST /api/jobs/cancel-all -> cancel all queued/running agent jobs

    api_server.register_handler(
        "POST",
        "/api/jobs/cancel-all",
        |_req: &HttpRequest| match crate::services::agent_job_service::AgentJobService::cancel_all_jobs() {
            Ok(jobs) => ok_json(200, json!({"data": {"cancelled": jobs.len(), "jobs": jobs}})),
            Err(err) => bad_request(err.to_string()),
        },
    );

    api_server.register_handler("POST", "/api/agent-queue/hold", |req: &HttpRequest| {
        use crate::api_types::AgentProviderHoldsRequest;
        use crate::services::agent_queue_service::{AgentQueueService, HoldUpdate};
        let resolver = try_response!(resolve_tasks_dir());
        let updates = match try_response!(parse_body(req)) {
            AgentProviderHoldsRequest::Single { provider, until, function, reason } => vec![HoldUpdate { provider, until, function, reason }],
            AgentProviderHoldsRequest::Batch { holds } => {
                holds.into_iter().map(|hold| HoldUpdate { provider: hold.provider, until: hold.until, function: hold.function, reason: hold.reason }).collect()
            }
        };
        let result = AgentQueueService::set_holds(&resolver.path, updates);
        if let Err(err) = result {
            return bad_request(err.to_string());
        }
        match AgentQueueService::overview(&resolver.path) {
            Ok(overview) => ok_json(200, json!({"data": overview.to_api()})),
            Err(err) => internal_error(err),
        }
    });

    // POST /api/agent-queue/move -> move a queued entry (DEV-786)

    api_server.register_handler("POST", "/api/agent-queue/move", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let payload: crate::api_types::AgentQueueMoveRequest = try_response!(parse_body(req));
        let moved =
            match crate::services::agent_queue_service::AgentQueueService::move_entry(&resolver.path, &payload.ticket_id, payload.agent.as_deref(), payload.to)
            {
                Ok(moved) => moved,
                Err(err) => return bad_request(err.to_string()),
            };
        match crate::services::agent_queue_service::AgentQueueService::overview(&resolver.path) {
            Ok(overview) => ok_json(200, json!({"data": moved.to_api(&overview)})),
            Err(err) => internal_error(err),
        }
    });

    // POST /api/jobs/message -> send message to agent job

    api_server.register_handler("POST", "/api/jobs/message", |req: &HttpRequest| {
        let payload: crate::api_types::AgentJobMessageRequest = try_response!(parse_body(req));
        match crate::services::agent_job_service::AgentJobService::send_message(&payload.id, &payload.message) {
            Ok(job) => ok_json(200, json!({"data": {"accepted": true, "job": job}})),
            Err(err) => bad_request(err.to_string()),
        }
    });

    // POST /api/jobs/answer -> answer the agent's open question

    api_server.register_handler("POST", "/api/jobs/answer", |req: &HttpRequest| {
        let payload: crate::api_types::AgentJobAnswerRequest = try_response!(parse_body(req));
        match crate::services::agent_job_service::AgentJobService::answer_question(&payload.id, &payload.request, &payload.option) {
            Ok(job) => ok_json(200, json!({"data": {"accepted": true, "job": job}})),
            Err(err) => bad_request(err.to_string()),
        }
    });
}

/// The job from this process, else from its log (DEV-518).
fn job_with_events(id: &str) -> Option<(crate::api_types::AgentJob, Vec<crate::services::agent_job_service::AgentJobEvent>)> {
    match resolve_tasks_dir() {
        Ok(resolver) => crate::services::agent_job_service::AgentJobService::job_with_events_in(&resolver.path, id),
        Err(_) => crate::services::agent_job_service::AgentJobService::get_job(id)
            .map(|job| (job, crate::services::agent_job_service::AgentJobService::events_for(id))),
    }
}
