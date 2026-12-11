use super::*;
use crate::api_types::{AgentFolderQueue, AgentJob, AgentJobEvent, AgentJobListResponse, AgentQueueOverview, AgentQueueStats};
use crate::services::{agent_job_service::AgentJobService, agent_queue_service::AgentQueueService};
use std::path::Path;

pub(super) fn register(api_server: &mut ApiServer) {
    api_server.register_handler("POST", "/api/jobs", |req: &HttpRequest| {
        let resolver = try_response!(resolve_tasks_dir());
        let mut payload: crate::api_types::AgentJobCreateRequest = try_response!(parse_body(req));
        // The profile classifies the job, not the caller (DEV-1010).
        payload.quota_function = None;

        match crate::services::agent_job_service::AgentJobService::start_api_job(payload, &resolver) {
            Ok(job) => data_json(201, &crate::api_types::AgentJobCreateResponse { job }),
            Err(err) => bad_request(err.to_string()),
        }
    });

    // GET /api/jobs -> list agent jobs, with the ones only the job logs hold (DEV-518),
    // and the agent queue of every process (DEV-771)

    api_server.register_handler("GET", "/api/jobs", |req: &HttpRequest| {
        let query = match JobQuery::parse(req) {
            Ok(query) => query,
            Err(response) => return response,
        };
        if let Some(hub) = hub::unscoped() {
            return list_hub_jobs(&hub, req, &query);
        }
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
        let roots: Vec<&Path> = resolver.iter().map(|resolver| resolver.path.as_path()).collect();
        let mut response = query.page(jobs, &roots);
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

    api_server.register_handler("GET", "/api/agent-usage", |req: &HttpRequest| {
        const PARAMS: [&str; 6] = ["group", "split", "project", "ticket", "since", "until"];
        if let Some(other) = req.query.keys().find(|key| !PARAMS.contains(&key.as_str())) {
            return bad_request(format!("Unknown parameter '{other}': use {}", PARAMS.join(", ")));
        }
        let resolver = try_response!(resolve_tasks_dir());
        let param = |name: &str| req.query.get(name).map(String::as_str);
        let mut query =
            match crate::services::agent_usage_history::UsageQuery::parse(param("group"), param("split"), param("project"), param("since"), param("until")) {
                Ok(query) => query,
                Err(err) => return bad_request(err),
            };
        if let Some(ticket) = param("ticket").map(str::trim).filter(|ticket| !ticket.is_empty()) {
            query.tickets = crate::services::agent_usage_history::ticket_and_earlier_ids(&resolver.path, ticket);
        }
        data_json(200, &crate::services::agent_usage_history::usage_report(&resolver.path, &query))
    });

    // GET /api/jobs/get -> fetch agent job status

    api_server.register_handler("GET", "/api/jobs/get", |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => return bad_request("Missing job id".into()),
        };
        match try_response!(job_with_events(&id)) {
            Some((job, _)) => data_json(200, &crate::api_types::AgentJobStatusResponse { job }),
            None => not_found(format!("Job '{}' not found", id)),
        }
    });

    // GET /api/jobs/logs -> fetch agent job logs

    api_server.register_handler("GET", "/api/jobs/logs", |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => return bad_request("Missing job id".into()),
        };
        match try_response!(job_with_events(&id)) {
            Some((job, events)) => data_json(200, &crate::api_types::AgentJobLogsResponse { job, events }),
            None => not_found(format!("Job '{}' not found", id)),
        }
    });

    // GET /api/jobs/inputs -> the prompt and settings a job's run started with (DEV-767)

    api_server.register_handler("GET", "/api/jobs/inputs", |req: &HttpRequest| {
        let id = match req.query.get("id") {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => return bad_request("Missing job id".into()),
        };
        let resolver = try_response!(job_resolver(&id));
        match crate::services::agent_job_service::AgentJobService::run_inputs_in(&resolver.path, &id) {
            Some(inputs) => data_json(200, &crate::api_types::AgentJobInputsResponse { inputs }),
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
        let resolver = try_response!(job_resolver(&id));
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
        let resolver = try_response!(job_resolver(&id));
        match crate::services::agent_job_service::AgentJobService::t3_thread_in(&resolver.path, &id) {
            Some(Ok(thread)) => data_json(200, &crate::api_types::AgentJobT3ThreadResponse { thread }),
            Some(Err(err)) => bad_request(err),
            None => not_found(format!("Job '{}' not found", id)),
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
            Ok(None) => not_found(format!("Job '{}' not found", payload.id)),
            Err(err) => bad_request(err.to_string()),
        }
    });

    // POST /api/jobs/cancel-all -> cancel all queued/running agent jobs

    api_server.register_handler(
        "POST",
        "/api/jobs/cancel-all",
        |_req: &HttpRequest| match crate::services::agent_job_service::AgentJobService::cancel_all_jobs() {
            Ok(jobs) => data_json(200, &crate::api_types::AgentJobCancelAllResponse { cancelled: jobs.len(), jobs }),
            Err(err) => bad_request(err.to_string()),
        },
    );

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
        match crate::services::agent_job_service::AgentJobService::send_message(&payload.id, &payload.message) {
            Ok(job) => data_json(200, &crate::api_types::AgentJobMessageResponse { accepted: true, job }),
            Err(err) => bad_request(err.to_string()),
        }
    });

    // POST /api/jobs/answer -> answer the agent's open question

    api_server.register_handler("POST", "/api/jobs/answer", |req: &HttpRequest| {
        let payload: crate::api_types::AgentJobAnswerRequest = try_response!(parse_body(req));
        match crate::services::agent_job_service::AgentJobService::answer_question(&payload.id, &payload.request, &payload.option) {
            Ok(job) => data_json(200, &crate::api_types::AgentJobMessageResponse { accepted: true, job }),
            Err(err) => bad_request(err.to_string()),
        }
    });
}

fn list_hub_jobs(hub: &hub::Hub, req: &HttpRequest, query: &JobQuery) -> HttpResponse {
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
    let mut stats = AgentQueueStats { running: 0, queued: 0, max_parallel: Some(0) };
    let mut reasons = Vec::new();
    for (index, folder) in hub.folders().iter().enumerate() {
        let mut folder_jobs = AgentJobService::folder_jobs(&folder.path);
        folder_jobs.retain(|job| job.project.as_deref().and_then(|project| hub.project_owner(project)).is_none_or(|root| root == folder.path));
        if let Some(ticket_id) = req.query.get("ticket_id") {
            let moves = crate::storage::moves::MoveResolver::new(&folder.path);
            folder_jobs.retain(|job| job.ticket_id.eq_ignore_ascii_case(ticket_id) || moves.same(&job.ticket_id, ticket_id));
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
        stats.max_parallel = stats.max_parallel.zip(snapshot.queue_stats.max_parallel).map(|(a, b)| a.saturating_add(b));
        if snapshot.queue.worker_state == "active" || queue.worker_state == "idle" {
            queue.worker_state.clone_from(&snapshot.queue.worker_state);
        }
        if let Some(reason) = &snapshot.queue.reason {
            reasons.push(format!("{}: {reason}", folder.repo));
        }
        queue.pending.extend(snapshot.queue.pending.iter().cloned());
        queue.waiting_for_prerequisites.extend(snapshot.queue.waiting_for_prerequisites.iter().cloned());
        queue.provider_holds.extend(snapshot.queue.provider_holds.iter().cloned());
        if queue.memory_hold.is_none() {
            queue.memory_hold.clone_from(&snapshot.queue.memory_hold);
        }
        if queue.memory_error.is_none() {
            queue.memory_error.clone_from(&snapshot.queue.memory_error);
        }
        if queue.disk_hold.is_none() {
            queue.disk_hold.clone_from(&snapshot.queue.disk_hold);
        }
        queue.pauses.extend(snapshot.queue.pauses.iter().cloned());
        // The load supervisor and the check lock are this Mac's: only the server's own folder reads them (DEV-1326).
        if index == 0 {
            queue.load_paused.clone_from(&snapshot.queue.load_paused);
            queue.load_allowance.clone_from(&snapshot.queue.load_allowance);
            queue.check_lock.clone_from(&snapshot.queue.check_lock);
        }
        queues.insert(folder.repo.clone(), snapshot);
    }
    queue.reason = (!reasons.is_empty()).then(|| reasons.join("; "));
    let mut response = query.page(jobs, &hub.roots().collect::<Vec<_>>());
    response.queue_stats = Some(stats);
    response.queue = Some(queue);
    response.queues = queues;
    if query.tickets {
        response.tickets = job_tickets(&response, |id| {
            let project = crate::storage::TaskId::parse(id).ok()?.project;
            Some(hub.project_owner(&project).unwrap_or_else(|| hub.primary()).to_path_buf())
        });
    }
    ok_json(200, json!({"data": response}))
}

/// The filters and paging of `GET /api/jobs` besides `ticket_id` (DEV-1325). Without `limit` the list holds every
/// job, as before paging, for the scripts that read it whole.
struct JobQuery {
    /// `status`: one status or several, comma-separated
    statuses: Vec<String>,
    /// `active=true`: running and queued jobs only
    active: bool,
    /// `agent`: one profile's jobs
    agent: Option<String>,
    /// `q`: text in the ticket ID, the ticket's title or description, the profile, the runner or the job's messages
    text: Option<String>,
    limit: Option<usize>,
    /// `order=failed_first`: failed and cancelled jobs before the others, each newest first (DEV-1327)
    failed_first: bool,
    /// `before`: the `next_before` of the previous page, `<created_at>|<id>`; with `failed_first`
    /// `<rank>|<created_at>|<id>`, rank 0 for a failed or cancelled job, 1 for the others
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
        let failed_first = match param("order") {
            None | Some("newest") => false,
            Some("failed_first") => true,
            Some(other) => return Err(bad_request(format!("Invalid order: '{other}' (expected newest or failed_first)"))),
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
        Ok(Self {
            statuses: param("status")
                .map(|value| value.split(',').map(|status| status.trim().to_ascii_lowercase()).filter(|status| !status.is_empty()).collect())
                .unwrap_or_default(),
            active: flag("active")?,
            agent: param("agent").map(|agent| agent.trim_start_matches('@').to_string()),
            text: param("q").map(str::to_lowercase),
            limit,
            failed_first,
            before,
            tickets: flag("tickets")?,
        })
    }

    /// The job's group in the order: failed and cancelled jobs first with `failed_first`, else one group.
    fn rank(&self, job: &AgentJob) -> u8 {
        u8::from(self.failed_first && !["failed", "cancelled"].iter().any(|status| job.status.eq_ignore_ascii_case(status)))
    }

    /// Filter, count and page the jobs, newest first (failed first with `failed_first`); `roots` are the task
    /// folders the ticket text search reads.
    fn page(&self, mut jobs: Vec<AgentJob>, roots: &[&Path]) -> AgentJobListResponse {
        let paged = self.limit.is_some();
        let mut agents: Vec<String> = if paged { jobs.iter().filter_map(|job| job.agent.clone()).collect() } else { Vec::new() };
        agents.sort();
        agents.dedup();
        if let Some(agent) = &self.agent {
            jobs.retain(|job| job.agent.as_deref() == Some(agent.as_str()));
        }
        if let Some(text) = &self.text {
            let tickets = tickets_matching(roots, text);
            jobs.retain(|job| {
                tickets.contains(&job.ticket_id)
                    || [Some(&job.ticket_id), job.agent.as_ref(), Some(&job.runner), job.summary.as_ref(), job.last_message.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|value| value.to_lowercase().contains(text))
            });
        }
        let mut status_counts = std::collections::BTreeMap::new();
        if paged {
            for job in &jobs {
                *status_counts.entry(job.status.to_ascii_lowercase()).or_insert(0) += 1;
            }
        }
        if !self.statuses.is_empty() {
            jobs.retain(|job| self.statuses.iter().any(|status| job.status.eq_ignore_ascii_case(status)));
        }
        if self.active {
            jobs.retain(|job| ACTIVE_JOB_STATUSES.iter().any(|status| job.status.eq_ignore_ascii_case(status)));
        }
        jobs.sort_by(|a, b| self.rank(a).cmp(&self.rank(b)).then_with(|| b.created_at.cmp(&a.created_at)).then_with(|| b.id.cmp(&a.id)));
        if let Some((rank, created_at, id)) = &self.before {
            jobs.retain(|job| {
                let own = self.rank(job);
                own > *rank || (own == *rank && (job.created_at.as_str(), job.id.as_str()) < (created_at.as_str(), id.as_str()))
            });
        }
        let mut next_before = None;
        if let Some(limit) = self.limit
            && jobs.len() > limit
        {
            jobs.truncate(limit);
            next_before = jobs.last().map(|job| {
                if self.failed_first { format!("{}|{}|{}", self.rank(job), job.created_at, job.id) } else { format!("{}|{}", job.created_at, job.id) }
            });
        }
        AgentJobListResponse {
            jobs,
            queue_stats: None,
            queue: None,
            queues: Default::default(),
            status_counts,
            next_before,
            agents,
            tickets: Default::default(),
        }
    }
}

/// The IDs of the tickets whose title or description holds `text`, for the job search.
fn tickets_matching(roots: &[&Path], text: &str) -> std::collections::HashSet<String> {
    let filter = crate::storage::filter::TaskFilter { text_query: Some(text.to_string()), ..Default::default() };
    roots.iter().flat_map(|root| crate::storage::manager::Storage::open_read_only(root).search(&filter)).map(|(id, _)| id).collect()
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
        if let Some(task) = crate::storage::search::StorageSearch::load_task_file(file).filter(|task| task.deleted_at.is_none()) {
            tickets.insert(id.to_string(), crate::api_types::AgentJobTicket { title: task.title, status: task.status.to_string(), assignee: task.assignee });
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

fn job_resolver(id: &str) -> Result<TasksDirectoryResolver, HttpResponse> {
    if let Some(hub) = hub::unscoped() {
        return find_hub_job(&hub, id)?.map(|found| hub::resolver(found.root.to_path_buf())).ok_or_else(|| not_found(format!("Job '{id}' not found")));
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
