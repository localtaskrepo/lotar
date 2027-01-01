use super::*;
use crate::api_types::{
    AgentFolderQueue, AgentJob, AgentJobEvent, AgentJobListResponse, AgentProviderHold, AgentQueueOverview, AgentQueuePause, AgentQueueStats,
};
use crate::services::{
    agent_job_service::{AgentJobService, ListedJob},
    agent_queue_service::AgentQueueService,
};
use lotar_agent::errors::AgentResult;
use std::path::Path;

/// The query parameters of `GET /api/jobs`, read by [`JobQuery::parse`].
const JOB_PARAMS: &[&str] =
    &["ticket_id", "children", "project", "provider", "model", "since", "threads", "status", "active", "agent", "q", "limit", "before", "order", "tickets"];

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_handler("POST", "/api/jobs", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        // Without `quota_function`: the profile classifies the job, not the caller (DEV-1010).
        let known = ["ticket_id", "prompt", "runner", "agent", "model", "effort", "provider", "session", "thread_name"];
        let payload: crate::api_types::AgentJobCreateRequest = match serde_json::from_value(try_response!(parse_object(req, &known))) {
            Ok(payload) => payload,
            Err(err) => return bad_request(format!("Invalid body: {err}")),
        };

        match crate::services::agent_job_service::AgentJobService::start_api_job(payload, &resolver) {
            Ok(job) => data_json(201, &crate::api_types::AgentJobCreateResponse { job }),
            Err(err) => bad_request(err.to_string()),
        }
    });

    // GET /api/jobs -> list agent jobs, with the ones only the job logs hold (DEV-518),
    // and the agent queue of every process (DEV-771)

    api_server.register_read("/api/jobs", JOB_PARAMS, |req: &HttpRequest| {
        let query = match JobQuery::parse(req) {
            Ok(query) => query,
            Err(response) => return response,
        };
        if let Some(hub) = hub::unscoped() {
            return list_hub_jobs(&hub, &query);
        }
        let resolver = resolve_tasks_dir().ok();
        let mut jobs = match &resolver {
            Some(resolver) if query.active => listed(AgentJobService::active_jobs_in(&resolver.path)),
            Some(resolver) => AgentJobService::listed_jobs_in(&resolver.path),
            None => listed(AgentJobService::list_jobs()),
        };
        if let Some(ticket_id) = &query.ticket {
            let root = resolver.as_ref().map(|resolver| resolver.path.as_path());
            let ids = match root {
                Some(root) => match trace_tickets(root, ticket_id, query.children, |_| None) {
                    Ok(trace) => trace_ids_in(&trace, root),
                    Err(err) => return internal_error(err),
                },
                None => vec![ticket_id.clone()],
            };
            retain_tickets(&mut jobs, root, &ids);
        }
        let roots: Vec<&Path> = resolver.iter().map(|resolver| resolver.path.as_path()).collect();
        let mut response = query.page(jobs, &roots);
        response.stall = resolver.as_ref().and_then(|resolver| crate::services::queue_stall::current(&resolver.path));
        if query.threads
            && let Some(resolver) = &resolver
        {
            response.thread_links = thread_links(&response.jobs, |_| Some(resolver.path.clone()));
        }
        // The counts and waiting tickets of every process, as `lotar agent queue` shows them (DEV-771).
        let overview = resolver.as_ref().and_then(|resolver| crate::services::agent_queue_service::AgentQueueService::overview(&resolver.path).ok());
        match overview {
            Some(overview) => {
                response.queue = Some(overview.to_api());
                response.queue_stats = Some(overview.stats);
            }
            None => response.queue_stats = Some(crate::services::agent_job_service::AgentJobService::queue_stats()),
        }
        if query.tickets
            && let Some(resolver) = &resolver
        {
            response.tickets = job_tickets(&response, |_| Some(resolver.path.clone()));
        }
        ok_json(200, json!({"data": response}))
    });

    // GET /api/agent-usage?group=&split=&project=&ticket=&since=&until= -> ended jobs' usage summed from the usage
    // history (DEV-1293)

    api_server.register_read("/api/agent-usage", &["group", "split", "project", "ticket", "since", "until"], |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let param = |name: &str| req.query.get(name).map(String::as_str);
        let mut query =
            match crate::services::agent_usage_history::UsageQuery::parse(param("group"), param("split"), param("project"), param("since"), param("until")) {
                Ok(query) => query,
                Err(err) => return bad_request(err.to_string()),
            };
        if let Some(ticket) = param("ticket").map(str::trim).filter(|ticket| !ticket.is_empty()) {
            query.tickets = crate::services::agent_usage_history::ticket_and_earlier_ids(&resolver.path, ticket);
        }
        data_json(200, &crate::services::agent_usage_history::usage_report(&resolver.path, &query))
    });

    // GET /api/usage -> each provider window's newest usage reading, as `lotar usage` lists it (DEV-1475)

    api_server.register_read("/api/usage", &[], |_req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        match crate::services::provider_usage::readings(&crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(&resolver.path))) {
            Ok(readings) => data_json(
                200,
                &crate::api_types::ProviderUsageResponse { readings: readings.iter().map(crate::services::provider_usage::UsageReading::to_api).collect() },
            ),
            Err(err) => internal_error(err),
        }
    });

    // GET /api/jobs/get -> fetch agent job status

    api_server.register_read("/api/jobs/get", &["id"], |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => return bad_request("Missing job id".into()),
        };
        match try_response!(job_with_events(&id)) {
            Some((job, _)) => data_json(200, &crate::api_types::AgentJobStatusResponse { job }),
            None => job_not_found(&id),
        }
    });

    // GET /api/jobs/logs -> fetch agent job logs

    api_server.register_read("/api/jobs/logs", &["id"], |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => return bad_request("Missing job id".into()),
        };
        match try_response!(job_with_events(&id)) {
            Some((job, events)) => data_json(200, &crate::api_types::AgentJobLogsResponse { job, events }),
            None => job_not_found(&id),
        }
    });

    // GET /api/jobs/inputs -> the prompt and settings a job's run started with (DEV-767)

    api_server.register_read("/api/jobs/inputs", &["id"], |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => return bad_request("Missing job id".into()),
        };
        let resolver = try_response!(job_resolver(&id));
        match crate::services::agent_job_service::AgentJobService::run_inputs_in(&resolver.path, &id) {
            Some(inputs) => data_json(200, &crate::api_types::AgentJobInputsResponse { inputs }),
            None => job_not_found(&id),
        }
    });

    // GET /api/jobs/transcript -> a job's conversation from its harnessmux event log, a page at a time (DEV-909).
    // It takes a job id only: the job's log names the session, never the caller.

    api_server.register_read("/api/jobs/transcript", &["id", "after", "limit"], |req: &HttpRequest| {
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
        let resolver = try_response!(job_resolver(&id));
        match crate::services::agent_job_service::AgentJobService::transcript_in(&resolver.path, &id, after, limit) {
            Some(Ok(transcript)) => ok_json(200, json!({"data": {"transcript": transcript}})),
            Some(Err(err)) => bad_request(err.to_string()),
            None => job_not_found(&id),
        }
    });

    // GET /api/jobs/t3-thread -> a t3 job's T3 Code thread and its state now (DEV-849)

    api_server.register_read("/api/jobs/t3-thread", &["id"], |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => return bad_request("Missing job id".into()),
        };
        let resolver = try_response!(job_resolver(&id));
        match t3_thread_in(&resolver.path, &id) {
            Some(Ok(thread)) => data_json(200, &crate::api_types::AgentJobT3ThreadResponse { thread }),
            Some(Err(err)) => bad_request(err.to_string()),
            None => job_not_found(&id),
        }
    });

    // POST /api/jobs/cancel -> cancel agent job

    api_server.register_handler("POST", "/api/jobs/cancel", |req: &HttpRequest| {
        let payload: crate::api_types::AgentJobCancelRequest = try_response!(parse_body(req));
        let cancelled = match resolve_tasks_dir() {
            Ok(resolver) => AgentJobService::cancel_job_in(&resolver.path, &payload.id),
            Err(_) => AgentJobService::cancel_job(&payload.id),
        };
        match cancelled {
            Ok(Some(job)) => data_json(200, &crate::api_types::AgentJobCancelResponse { cancelled: true, job: Some(job) }),
            Ok(None) => job_not_found(&payload.id),
            Err(err @ LoTaRError::JobEnded { .. }) => map_lotar_error(err),
            Err(err) => bad_request(err.to_string()),
        }
    });

    // POST /api/jobs/cancel-all -> cancel all queued/running agent jobs

    api_server.register_handler("POST", "/api/jobs/cancel-all", |_req: &HttpRequest| {
        let tasks_dirs = match hub::unscoped() {
            Some(hub) => hub.roots().map(Path::to_path_buf).collect(),
            None => vec![try_response!(resolve_tasks_dir()).path],
        };
        match AgentJobService::cancel_all_jobs_in(&tasks_dirs) {
            Ok((cancelled, jobs)) => data_json(200, &crate::api_types::AgentJobCancelAllResponse { cancelled, jobs }),
            Err(err) => bad_request(err.to_string()),
        }
    });

    api_server.register_handler("POST", "/api/agent-queue/hold", |req: &HttpRequest| {
        use crate::api_types::AgentProviderHoldsRequest;
        use crate::services::agent_queue_service::HoldUpdate;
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
        let resolver = try_response!(resolve_tasks_dir());
        match AgentJobService::send_message_in(&resolver.path, &payload.id, &payload.message) {
            Ok(job) => data_json(200, &crate::api_types::AgentJobMessageResponse { accepted: true, job }),
            Err(err) => bad_request(err.to_string()),
        }
    });

    // POST /api/jobs/answer -> answer the agent's open question

    api_server.register_handler("POST", "/api/jobs/answer", |req: &HttpRequest| {
        let payload: crate::api_types::AgentJobAnswerRequest = try_response!(parse_body(req));
        let resolver = try_response!(resolve_tasks_dir());
        match AgentJobService::answer_question_in(&resolver.path, &payload.id, &payload.request, &payload.option) {
            Ok(job) => data_json(200, &crate::api_types::AgentJobMessageResponse { accepted: true, job }),
            Err(err) => bad_request(err.to_string()),
        }
    });
}

fn list_hub_jobs(hub: &hub::Hub, query: &JobQuery) -> HttpResponse {
    let mut jobs = Vec::new();
    let mut queues = std::collections::BTreeMap::new();
    let mut queue = AgentQueueOverview {
        worker_state: "idle".into(),
        reason: None,
        pending: Vec::new(),
        waiting_for_prerequisites: Vec::new(),
        provider_holds: Vec::new(),
        memory_hold: None,
        memory_error: None,
        disk_hold: None,
        pauses: Vec::new(),
        load_paused: Vec::new(),
        load_allowance: None,
        check_lock: None,
    };
    let mut stats = AgentQueueStats { running: 0, queued: 0, max_parallel: None };
    let mut reasons = Vec::new();
    // A trace crosses the served folders: a child is read where its project lives (DEV-1360).
    let owner = |id: &str| crate::storage::TaskId::parse(id).ok().and_then(|id| hub.project_owner(&id.project).map(Path::to_path_buf));
    let trace = match &query.ticket {
        Some(ticket_id) => match trace_tickets(hub.primary(), ticket_id, query.children, owner) {
            Ok(trace) => Some(trace),
            Err(err) => return internal_error(err),
        },
        None => None,
    };
    let _read_once = crate::services::agent_active_jobs::read_once();
    for (index, folder) in hub.folders().iter().enumerate() {
        let mut folder_jobs =
            if query.active { listed(AgentJobService::active_folder_jobs(&folder.path)) } else { AgentJobService::listed_folder_jobs(&folder.path) };
        // Thousands of jobs of a few projects: each project's owner is looked up once.
        let mut ours = std::collections::HashMap::new();
        folder_jobs.retain(|job| {
            let Some(project) = job.project() else { return true };
            if let Some(ours) = ours.get(project) {
                return *ours;
            }
            let own = hub.project_owner(project).is_none_or(|root| root == folder.path);
            ours.insert(project.to_string(), own);
            own
        });
        if let Some(trace) = &trace {
            retain_tickets(&mut folder_jobs, Some(&folder.path), &trace_ids_in(trace, &folder.path));
        }
        jobs.extend(folder_jobs);

        let overview = if index == 0 { AgentQueueService::overview(&folder.path) } else { AgentQueueService::external_overview(&folder.path) };
        let overview = match overview {
            Ok(overview) => overview,
            Err(err) => return internal_error(format!("Cannot read queue for repo '{}': {err}", folder.repo)),
        };
        let snapshot = AgentFolderQueue { queue: overview.to_api(), queue_stats: overview.stats };
        stats.running += snapshot.queue_stats.running;
        stats.queued += snapshot.queue_stats.queued;
        // Every folder reports the hub's global agent.worktree.max_parallel_jobs: the primary's counts once (DEV-1508).
        if index == 0 {
            stats.max_parallel = snapshot.queue_stats.max_parallel;
        }
        if snapshot.queue.worker_state == "active" || queue.worker_state == "idle" {
            queue.worker_state.clone_from(&snapshot.queue.worker_state);
        }
        if let Some(reason) = &snapshot.queue.reason {
            reasons.push((folder.repo.as_str(), reason.clone()));
        }
        queue.pending.extend(snapshot.queue.pending.iter().cloned());
        queue.waiting_for_prerequisites.extend(snapshot.queue.waiting_for_prerequisites.iter().cloned());
        merge_holds(&mut queue.provider_holds, &snapshot.queue.provider_holds, |hold| (hold.provider.clone(), hold.function.clone()));
        if queue.memory_hold.is_none() {
            queue.memory_hold.clone_from(&snapshot.queue.memory_hold);
        }
        if queue.memory_error.is_none() {
            queue.memory_error.clone_from(&snapshot.queue.memory_error);
        }
        if queue.disk_hold.is_none() {
            queue.disk_hold.clone_from(&snapshot.queue.disk_hold);
        }
        let kind = |pause: &AgentQueuePause| (pause.reason.clone(), pause.provider.clone(), pause.function.clone());
        merge_holds(&mut queue.pauses, &snapshot.queue.pauses, kind);
        // The load supervisor and the check lock are this machine's: only the server's own folder reads them (DEV-1326).
        if index == 0 {
            queue.load_paused.clone_from(&snapshot.queue.load_paused);
            queue.load_allowance.clone_from(&snapshot.queue.load_allowance);
            queue.check_lock.clone_from(&snapshot.queue.check_lock);
        }
        queues.insert(folder.repo.clone(), snapshot);
    }
    queue.reason = hub_reason(&reasons);
    let mut response = query.page(jobs, &hub.roots().collect::<Vec<_>>());
    response.queue_stats = Some(stats);
    response.queue = Some(queue);
    response.queues = queues;
    response.stall = crate::services::queue_stall::current(hub.primary());
    let root_of = |id: &str| {
        let project = crate::storage::TaskId::parse(id).ok()?.project;
        Some(hub.project_owner(&project).unwrap_or_else(|| hub.primary()).to_path_buf())
    };
    if query.tickets {
        response.tickets = job_tickets(&response, root_of);
    }
    if query.threads {
        response.thread_links = thread_links(&response.jobs, root_of);
    }
    ok_json(200, json!({"data": response}))
}

/// Add a folder's holds to the hub's, each `kind` once: a provider's limit
/// holds every folder, so each reports it (DEV-1576). The one that lasts
/// longest stays; `queues` has every folder's own.
fn merge_holds<T: Clone + Until, K: PartialEq>(merged: &mut Vec<T>, folder: &[T], kind: impl Fn(&T) -> K) {
    for hold in folder {
        match merged.iter_mut().find(|seen| kind(seen) == kind(hold)) {
            Some(seen) if hold.until() > seen.until() => *seen = hold.clone(),
            Some(_) => {}
            None => merged.push(hold.clone()),
        }
    }
}

/// When a listed hold ends, or tries again.
trait Until {
    fn until(&self) -> Option<jiff::Timestamp>;
}

impl Until for AgentProviderHold {
    fn until(&self) -> Option<jiff::Timestamp> {
        self.until.parse().ok()
    }
}

impl Until for AgentQueuePause {
    fn until(&self) -> Option<jiff::Timestamp> {
        self.next_try_at.parse().ok()
    }
}

/// The hub's one reason from its folders' (folder, reason): the most common,
/// and how many folders have another. `queues` has each in full (DEV-1576).
fn hub_reason(reasons: &[(&str, String)]) -> Option<String> {
    let mut counts: Vec<(&str, &str, usize)> = Vec::new();
    for (repo, reason) in reasons {
        match counts.iter_mut().find(|(_, seen, _)| seen == reason) {
            Some((_, _, count)) => *count += 1,
            None => counts.push((repo, reason, 1)),
        }
    }
    let most = counts.iter().map(|(_, _, count)| *count).max()?;
    let (repo, reason, count) = counts.into_iter().find(|(_, _, count)| *count == most)?;
    let shown = if count == 1 { format!("{repo}: {reason}") } else { format!("{count} folders: {reason}") };
    Some(match reasons.len() - count {
        0 => shown,
        1 => format!("{shown}; 1 more folder has another reason"),
        others => format!("{shown}; {others} more folders have other reasons"),
    })
}

/// The filters and paging of `GET /api/jobs` (DEV-1325, DEV-1360). Without `limit` the list holds every job, as
/// before paging, for the scripts that read it whole.
struct JobQuery {
    /// `ticket_id`: one ticket's jobs, also under an old ID of a moved ticket; the handlers apply it
    ticket: Option<String>,
    /// `children=true` with `ticket_id`: also the jobs of its children and theirs, the ticket trace (DEV-1360)
    children: bool,
    /// `project`: the jobs of one project's tickets
    project: Option<String>,
    /// `provider`: the provider the job's usage names, else its runner
    provider: Option<String>,
    /// `model`: the model the job was asked to use
    model: Option<String>,
    /// `since`: jobs created at or after it
    since: Option<jiff::Timestamp>,
    /// `threads=true`: add the T3 Code link each listed t3 job's log records
    threads: bool,
    /// `status`: one status or several, comma-separated
    statuses: Vec<String>,
    /// `active=true`: running and queued jobs only, also in the counts and names; ended jobs' logs aren't read
    active: bool,
    /// `agent`: one profile's jobs
    agent: Option<String>,
    /// `q`: text in the ticket ID, the ticket's title or description, the profile, the runner or the job's messages
    text: Option<String>,
    limit: Option<usize>,
    /// `order=failed_first`: failed and cancelled jobs before the others, each newest first (DEV-1327)
    failed_first: bool,
    /// `order=oldest_first`: oldest first, the order of a ticket trace (DEV-1360)
    oldest_first: bool,
    /// `before`: the `next_before` of the previous page, `<created_at>|<id>`; with `failed_first`
    /// `<rank>|<created_at>|<id>`, rank 0 for a failed or cancelled job, 1 for the others. With `oldest_first`
    /// the page after it holds the newer jobs.
    before: Option<(u8, String, String)>,
    /// `tickets=true`: add the tickets' title, status and assignee
    tickets: bool,
}

const ACTIVE_JOB_STATUSES: [&str; 4] = ["running", "queued", "starting", "pending"];

impl JobQuery {
    fn parse(req: &HttpRequest) -> Result<Self, HttpResponse> {
        let param = |name: &str| req.query.get(name).map(|value| value.trim()).filter(|value| !value.is_empty());
        let flag = |name: &str| match param(name) {
            None | Some("false") => Ok(false),
            Some("true") => Ok(true),
            Some(other) => Err(bad_request(format!("Invalid {name} value: '{other}' (expected true or false)"))),
        };
        let limit = match param("limit") {
            None => None,
            Some(value) => Some(value.parse::<usize>().map_err(|_| bad_request(format!("Invalid limit: '{value}' (expected a number)")))?),
        };
        let (failed_first, oldest_first) = match param("order") {
            None | Some("newest") => (false, false),
            Some("failed_first") => (true, false),
            Some("oldest_first") => (false, true),
            Some(other) => return Err(bad_request(format!("Invalid order: '{other}' (expected newest, failed_first or oldest_first)"))),
        };
        let before = match param("before") {
            None => None,
            Some(value) => {
                let invalid = || bad_request(format!("Invalid before: '{value}' (use the next_before of the previous page)"));
                let (rest, id) = value.rsplit_once('|').ok_or_else(invalid)?;
                let (rank, created_at) = if failed_first {
                    match rest.split_once('|') {
                        Some(("0", created_at)) => (0, created_at),
                        Some(("1", created_at)) => (1, created_at),
                        _ => return Err(invalid()),
                    }
                } else {
                    (0, rest)
                };
                Some((rank, created_at.to_string(), id.to_string()))
            }
        };
        let since = match param("since") {
            None => None,
            Some(value) => Some(
                crate::utils::time::parse_rfc3339(value)
                    .map_err(|_| bad_request(format!("Invalid since: '{value}' (use an RFC 3339 timestamp such as 2026-01-31T00:00:00Z)")))?,
            ),
        };
        Ok(Self {
            ticket: param("ticket_id").map(str::to_string),
            children: flag("children")?,
            project: param("project").map(str::to_ascii_uppercase),
            provider: param("provider").map(str::to_ascii_lowercase),
            model: param("model").map(str::to_string),
            since,
            threads: flag("threads")?,
            statuses: param("status")
                .map(|value| value.split(',').map(|status| status.trim().to_ascii_lowercase()).filter(|status| !status.is_empty()).collect())
                .unwrap_or_default(),
            active: flag("active")?,
            agent: param("agent").map(|agent| agent.trim_start_matches('@').to_string()),
            text: param("q").map(str::to_lowercase),
            limit,
            failed_first,
            oldest_first,
            before,
            tickets: flag("tickets")?,
        })
    }

    /// The job's group in the order: failed and cancelled jobs first with `failed_first`, else one group.
    fn rank(&self, job: &ListedJob) -> u8 {
        u8::from(self.failed_first && !["failed", "cancelled"].iter().any(|status| job.status().eq_ignore_ascii_case(status)))
    }

    /// Filter, count and page the jobs, newest first (failed first with `failed_first`, oldest first with
    /// `oldest_first`); `roots` are the task
    /// folders the ticket text search reads.
    fn page(&self, mut jobs: Vec<ListedJob>, roots: &[&Path]) -> AgentJobListResponse {
        let paged = self.limit.is_some();
        // First, so the counts and names never depend on which ended jobs were read (DEV-1611).
        if self.active {
            jobs.retain(|job| ACTIVE_JOB_STATUSES.iter().any(|status| job.status().eq_ignore_ascii_case(status)));
        }
        let named = if paged { jobs.as_slice() } else { &[] };
        let agents = names(named.iter().filter_map(|job| job.agent()), str::to_string);
        let projects = names(named.iter().map(job_project), str::to_ascii_uppercase);
        let providers = names(named.iter().map(ListedJob::provider), str::to_ascii_lowercase);
        let models = names(named.iter().filter_map(|job| job.model()), str::to_string);
        if let Some(agent) = &self.agent {
            jobs.retain(|job| job.agent() == Some(agent.as_str()));
        }
        if let Some(project) = &self.project {
            jobs.retain(|job| job_project(job).eq_ignore_ascii_case(project));
        }
        if let Some(provider) = &self.provider {
            jobs.retain(|job| job.provider().eq_ignore_ascii_case(provider));
        }
        if let Some(model) = &self.model {
            jobs.retain(|job| job.model() == Some(model.as_str()));
        }
        if let Some(since) = self.since {
            jobs.retain(|job| crate::utils::time::parse_rfc3339(job.created_at()).is_ok_and(|created| created >= since));
        }
        if let Some(text) = &self.text {
            let tickets = tickets_matching(roots, text);
            let mut built: Vec<AgentJob> = jobs.into_iter().map(ListedJob::into_job).collect();
            AgentJobService::read_texts(&mut built);
            built.retain(|job| {
                tickets.contains(&job.ticket_id)
                    || [Some(&job.ticket_id), job.agent.as_ref(), Some(&job.runner), job.summary.as_ref(), job.last_message.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|value| value.to_lowercase().contains(text))
            });
            jobs = listed(built);
        }
        let mut status_counts = std::collections::BTreeMap::new();
        if paged {
            for job in &jobs {
                *status_counts.entry(job.status().to_ascii_lowercase()).or_insert(0) += 1;
            }
        }
        if !self.statuses.is_empty() {
            jobs.retain(|job| self.statuses.iter().any(|status| job.status().eq_ignore_ascii_case(status)));
        }
        if let Some((rank, created_at, id)) = &self.before {
            let cursor = (created_at.as_str(), id.as_str());
            jobs.retain(|job| {
                let own = self.rank(job);
                let key = (job.created_at(), job.id());
                if self.oldest_first { key > cursor } else { own > *rank || (own == *rank && key < cursor) }
            });
        }
        let order = |a: &ListedJob, b: &ListedJob| {
            if self.oldest_first {
                a.created_at().cmp(b.created_at()).then_with(|| a.id().cmp(b.id()))
            } else {
                self.rank(a).cmp(&self.rank(b)).then_with(|| b.created_at().cmp(a.created_at())).then_with(|| b.id().cmp(a.id()))
            }
        };
        let cut = self.limit.filter(|limit| jobs.len() > *limit);
        // Only the page is put in order and built in full, not every job that ever ran (DEV-2566).
        if let Some(limit) = cut {
            let mut page: Vec<usize> = (0..jobs.len()).collect();
            page.select_nth_unstable_by(limit, |&a, &b| order(&jobs[a], &jobs[b]));
            page.truncate(limit);
            jobs = page.into_iter().map(|index| jobs[index].clone()).collect();
        }
        jobs.sort_by(order);
        let mut next_before = None;
        if cut.is_some() {
            next_before = jobs.last().map(|job| {
                if self.failed_first { format!("{}|{}|{}", self.rank(job), job.created_at(), job.id()) } else { format!("{}|{}", job.created_at(), job.id()) }
            });
        }
        let mut jobs: Vec<AgentJob> = jobs.into_iter().map(ListedJob::into_job).collect();
        AgentJobService::read_texts(&mut jobs);
        AgentJobListResponse {
            jobs,
            queue_stats: None,
            queue: None,
            queues: Default::default(),
            status_counts,
            next_before,
            agents,
            projects,
            providers,
            models,
            tickets: Default::default(),
            thread_links: Default::default(),
            stall: None,
        }
    }
}

/// A `t3` job's T3 Code thread and its state now; `None` for an unknown job.
#[cfg(feature = "t3")]
fn t3_thread_in(tasks_dir: &Path, id: &str) -> Option<AgentResult<crate::api_types::AgentJobT3Thread>> {
    lotar_agent_t3::t3_thread_in(tasks_dir, id)
}

/// Without the T3 Code runner no job has a thread to show.
#[cfg(not(feature = "t3"))]
fn t3_thread_in(tasks_dir: &Path, id: &str) -> Option<AgentResult<crate::api_types::AgentJobT3Thread>> {
    AgentJobService::job_with_events_in(tasks_dir, id).map(|_| Err("this lotar was built without cargo feature `t3`, so it runs no T3 Code threads".into()))
}

fn listed(jobs: Vec<AgentJob>) -> Vec<ListedJob> {
    jobs.into_iter().map(ListedJob::from).collect()
}

/// Each name once, as `spell` writes it, sorted.
fn names<'a>(of_jobs: impl Iterator<Item = &'a str>, spell: fn(&str) -> String) -> Vec<String> {
    let distinct: std::collections::HashSet<&str> = of_jobs.collect();
    distinct.into_iter().map(spell).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
}

/// The project of a job: its own, else the prefix of its ticket ID.
fn job_project(job: &ListedJob) -> &str {
    job.project().unwrap_or_else(|| job.ticket_id().split_once('-').map_or(job.ticket_id(), |(project, _)| project))
}

/// `ticket` and, with `children`, its children and theirs, each with the tasks folder that holds it (DEV-1360).
/// The ticket is read from `root` unless `owner` names the folder of its project (a hub's served folders); a
/// child in another repository (`repo:ID`) from that repository's folder. A ticket that is there but can't be
/// read is an error: the trace would silently miss its children. Every unique descendant is walked, however
/// many: a ticket seen before isn't walked again, so a cycle ends.
fn trace_tickets(
    root: &Path,
    ticket: &str,
    children: bool,
    owner: impl Fn(&str) -> Option<std::path::PathBuf>,
) -> Result<Vec<(std::path::PathBuf, String)>, String> {
    let folder_of = |id: &str, fallback: &Path| canonical_dir(&owner(id).unwrap_or_else(|| fallback.to_path_buf()));
    let first = (folder_of(ticket, root), ticket.to_string());
    let mut seen = std::collections::HashSet::from([(first.0.clone(), first.1.to_ascii_uppercase())]);
    let mut tickets = vec![first];
    // Each folder's children are read once from its task index: a lookup per ticket rescans the folder.
    let mut indexes: std::collections::HashMap<std::path::PathBuf, ChildIndex> = std::collections::HashMap::new();
    let mut next = 0;
    while children && next < tickets.len() {
        let (folder, id) = tickets[next].clone();
        let index = indexes.entry(folder.clone()).or_insert_with(|| child_index(&folder));
        let key = id.to_ascii_uppercase();
        let mut found = index.children.get(&key).cloned().unwrap_or_default();
        // A ticket the index didn't load (archived, moved, or a file that doesn't load) is read on its own, even when
        // a readable child names it as the parent: an unreadable one fails the trace.
        if !index.loaded.contains(&key) {
            found.extend(ticket_children(&folder, &id)?);
        }
        for child in found {
            let entry = match crate::services::external_tasks::parse(&child) {
                // A repository that isn't registered or can't be found leaves its child out, as elsewhere.
                Some((repo, id)) => match crate::services::external_tasks::tasks_dir(&folder, &repo) {
                    Ok(dir) => (canonical_dir(&dir), id),
                    Err(_) => continue,
                },
                None => (folder_of(&child, &folder), child),
            };
            if seen.insert((entry.0.clone(), entry.1.to_ascii_uppercase())) {
                tickets.push(entry);
            }
        }
        next += 1;
    }
    Ok(tickets)
}

/// The IDs of a trace whose tickets `root` holds.
fn trace_ids_in(trace: &[(std::path::PathBuf, String)], root: &Path) -> Vec<String> {
    let root = canonical_dir(root);
    trace.iter().filter(|(dir, _)| *dir == root).map(|(_, id)| id.clone()).collect()
}

fn canonical_dir(path: &Path) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The children of each active ticket in a folder, by its ID in upper case: those it lists and those naming it as
/// their parent; and the IDs of the tickets the index read itself. A ticket only a child names as its parent isn't
/// loaded: its own file may not load.
#[derive(Default)]
struct ChildIndex {
    children: std::collections::HashMap<String, Vec<String>>,
    loaded: std::collections::HashSet<String>,
}

fn child_index(root: &Path) -> ChildIndex {
    let mut index = ChildIndex::default();
    let moves = crate::storage::moves::MoveResolver::new(root);
    for (id, task, _) in crate::storage::manager::Storage::open_read_only(root).summaries_located() {
        if task.deleted_at.is_some() || task.moved_to.is_some() {
            continue;
        }
        if let Some(parent) = &task.parent {
            index.children.entry(moves.current(parent).to_ascii_uppercase()).or_default().push(id.clone());
        }
        let own = task.children.into_iter().filter(|child| !crate::storage::identity::aliases_match(child, &id));
        index.children.entry(id.to_ascii_uppercase()).or_default().extend(own);
        index.loaded.insert(id.to_ascii_uppercase());
    }
    index
}

/// The children of ticket `id` in `root` that the folder's index doesn't hold (an archived or moved ticket), those it
/// lists and those naming it as their parent: none for a missing or deleted ticket, an error for one whose file
/// can't be read. The listed ones come from the ticket itself, as the progress leaves out a child it can't read,
/// which the trace then reports.
fn ticket_children(root: &Path, id: &str) -> Result<Vec<String>, String> {
    let storage = crate::storage::manager::Storage::open_read_only(root);
    // Job filters match IDs in any case; the task lookup wants the stored one.
    let get = |id: &str| crate::services::task_service::TaskService::get(&storage, id, None);
    match get(id).or_else(|_| get(&id.to_ascii_uppercase())) {
        Ok(task) => {
            let mut children = task.relationships.children;
            children.extend(task.child_progress.into_iter().flat_map(|progress| progress.children).map(|child| child.id));
            Ok(children)
        }
        Err(err) if unreadable_task(root, id) => Err(format!("Cannot read ticket {id} for its trace: {err}")),
        Err(_) => Ok(Vec::new()),
    }
}

/// Whether `root` has a file for ticket `id` that doesn't load.
fn unreadable_task(root: &Path, id: &str) -> bool {
    let Ok(parsed) = crate::storage::TaskId::parse(&id.to_ascii_uppercase()) else { return false };
    crate::storage::layout::task_files(&root.join(&parsed.project), crate::storage::layout::ArchiveFilter::All)
        .into_iter()
        .filter(|file| file.number == parsed.number)
        .any(|file| crate::storage::search::StorageSearch::load_task_file(&file.path).is_none())
}

/// Keeps the jobs of the tickets `ids`, also those from before a move that name an old ID (DEV-183).
fn retain_tickets(jobs: &mut Vec<ListedJob>, root: Option<&Path>, ids: &[String]) {
    let moves = root.map(crate::storage::moves::MoveResolver::new);
    jobs.retain(|job| ids.iter().any(|id| job.ticket_id().eq_ignore_ascii_case(id) || moves.as_ref().is_some_and(|moves| moves.same(job.ticket_id(), id))));
}

/// The T3 Code link of each listed t3 job whose log records one, read from the folder `root_of` names for its
/// ticket (DEV-1360).
fn thread_links(jobs: &[AgentJob], root_of: impl Fn(&str) -> Option<std::path::PathBuf>) -> std::collections::BTreeMap<String, String> {
    jobs.iter()
        .filter(|job| job.runner == "t3")
        .filter_map(|job| Some((job.id.clone(), AgentJobService::t3_thread_link_in(&root_of(&job.ticket_id)?, &job.id)?)))
        .collect()
}

/// The IDs of the tickets whose title or description holds `text`, for the job search.
fn tickets_matching(roots: &[&Path], text: &str) -> std::collections::HashSet<String> {
    use crate::utils::text_search::{SearchQuery, Searchable};
    let filter = crate::storage::filter::TaskFilter::default();
    let mut tickets: Vec<_> = roots.iter().flat_map(|root| crate::storage::search::StorageSearch::search_shared(root, &filter)).collect();
    SearchQuery::parse(text).retain_matching(&mut tickets, |(id, ticket)| ticket.search_document(id));
    tickets.into_iter().map(|(id, _)| id).collect()
}

/// Title, status and assignee of the tickets of the listed jobs and of the waiting entries, read from the folder
/// `root_of` names for each ID. A ticket that can't be read is left out.
fn job_tickets(
    response: &AgentJobListResponse,
    root_of: impl Fn(&str) -> Option<std::path::PathBuf>,
) -> std::collections::BTreeMap<String, crate::api_types::AgentJobTicket> {
    let mut ids: Vec<&str> = response.jobs.iter().map(|job| job.ticket_id.as_str()).collect();
    if let Some(queue) = &response.queue {
        ids.extend(queue.pending.iter().map(|entry| entry.ticket_id.as_str()));
        ids.extend(queue.waiting_for_prerequisites.iter().map(|entry| entry.ticket_id.as_str()));
    }
    // Each project folder is listed once: finding one task file walks the whole folder, 8 ms a ticket in a folder
    // of 4,000 tickets. Only the task's own file is read: the full task view also reads its sprints and links.
    let mut folders: std::collections::HashMap<std::path::PathBuf, std::collections::HashMap<u64, Vec<std::path::PathBuf>>> = std::collections::HashMap::new();
    let mut tickets = std::collections::BTreeMap::new();
    for id in ids {
        if tickets.contains_key(id) {
            continue;
        }
        let (Some(root), Ok(parsed)) = (root_of(id), crate::storage::TaskId::parse(id)) else { continue };
        let project_dir = root.join(&parsed.project);
        let files = folders.entry(project_dir.clone()).or_insert_with(|| {
            let mut files: std::collections::HashMap<u64, Vec<std::path::PathBuf>> = std::collections::HashMap::new();
            for file in crate::storage::layout::task_files(&project_dir, crate::storage::layout::ArchiveFilter::All) {
                files.entry(file.number).or_default().push(file.path);
            }
            files
        });
        // A number stored twice is ambiguous, as for any task read.
        let Some([file]) = files.get(&parsed.number).map(Vec::as_slice) else { continue };
        if let Some(task) = crate::storage::search::StorageSearch::row_of_file(file).filter(|task| task.deleted_at.is_none()) {
            let ticket = crate::api_types::AgentJobTicket { title: task.title.clone(), status: task.status.to_string(), assignee: task.assignee.clone() };
            tickets.insert(id.to_string(), ticket);
        }
    }
    tickets
}

pub(super) struct FolderJob<'a> {
    pub(super) root: &'a Path,
    job: AgentJob,
    events: Vec<AgentJobEvent>,
}

pub(super) fn find_hub_job<'a>(hub: &'a hub::Hub, id: &str) -> Result<Option<FolderJob<'a>>, HttpResponse> {
    let mut found = None;
    for root in hub.roots() {
        if let Some((job, events)) = AgentJobService::folder_job_with_events(root, id)
            && job.project.as_deref().and_then(|project| hub.project_owner(project)).is_none_or(|owner| owner == root)
        {
            if found.is_some() {
                return Err(conflict(&format!("Job '{id}' is stored in more than one served folder")));
            }
            found = Some(FolderJob { root, job, events });
        }
    }
    Ok(found)
}

fn job_not_found(id: &str) -> HttpResponse {
    map_lotar_error(LoTaRError::JobNotFound(id.to_string()))
}

fn job_resolver(id: &str) -> Result<TasksDirectoryResolver, HttpResponse> {
    if let Some(hub) = hub::unscoped() {
        return find_hub_job(&hub, id)?.map(|found| hub::resolver(found.root.to_path_buf())).ok_or_else(|| job_not_found(id));
    }
    resolve_tasks_dir()
}

/// The job from this process, else from its log (DEV-518).
fn job_with_events(id: &str) -> Result<Option<(AgentJob, Vec<AgentJobEvent>)>, HttpResponse> {
    if let Some(hub) = hub::unscoped() {
        return Ok(find_hub_job(&hub, id)?.map(|found| (found.job, found.events)));
    }
    Ok(match resolve_tasks_dir() {
        Ok(resolver) => AgentJobService::job_with_events_in(&resolver.path, id),
        Err(_) => AgentJobService::get_job(id).map(|job| (job, AgentJobService::events_for(id))),
    })
}
