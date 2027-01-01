//! The `AgentJobService` facade: start, list, cancel, answer and recover jobs.

use super::*;
use crate::config::AgentConfigExt;
use crate::errors::{AgentResult, TicketBusy};
use crate::open_requests;
use crate::services::agent_runner::ask_session;
use harnessmux::ipc::Request;

/// The ticket a start names, followed to its current ID, and its project's config.
fn requested_ticket(req: &AgentJobCreateRequest, tasks_dir: &std::path::Path) -> LoTaRResult<(crate::storage::TaskId, ResolvedConfig)> {
    let ticket_id = req.ticket_id.trim();
    if ticket_id.is_empty() {
        return Err(LoTaRError::ValidationError("Ticket id is required".to_string()));
    }
    let ticket_id = crate::storage::moves::current_id(tasks_dir, ticket_id);
    let ticket = crate::storage::TaskId::parse(&ticket_id).map_err(|err| LoTaRError::ValidationError(format!("Invalid ticket id '{ticket_id}': {err}")))?;
    let config = crate::config::resolution::config_for_project(tasks_dir, Some(&ticket.project)).map_err(|e| LoTaRError::ValidationError(e.to_string()))?;
    Ok((ticket, config))
}

/// Ask the refusal rules about a job for the request's profile, or its runner without one.
fn refuse_start(storage: &Storage, task: crate::api_types::TaskDTO, req: &AgentJobCreateRequest, config: &ResolvedConfig) -> LoTaRResult<()> {
    let agent = req.agent.as_deref().or(req.runner.as_deref()).unwrap_or_default();
    crate::services::automation_service::AutomationService::check_job_start(storage, task, agent, config)
}

impl AgentJobService {
    pub fn set_orchestrator_mode(mode: AgentOrchestratorMode) {
        if let Ok(mut guard) = ORCHESTRATOR_MODE.lock() {
            *guard = mode;
        }
    }

    pub fn orchestrator_mode() -> AgentOrchestratorMode {
        ORCHESTRATOR_MODE.lock().map(|guard| *guard).unwrap_or(AgentOrchestratorMode::Standalone)
    }

    pub fn start_job(req: AgentJobCreateRequest, resolver: &TasksDirectoryResolver) -> LoTaRResult<AgentJob> {
        Self::check_refusal(&req, &resolver.path)?;
        Self::start_job_with_tasks_dir(req, &resolver.path)
    }

    pub fn start_api_job(req: AgentJobCreateRequest, resolver: &TasksDirectoryResolver) -> LoTaRResult<AgentJob> {
        Self::check_refusal(&req, &resolver.path)?;
        Self::start_job_with_tasks_dir_mode(req, &resolver.path, JobStartMode::QueueWithId)
    }

    /// Whether automation's refusal rules let the caller start this job
    /// (DEV-2298). For starts someone asks for: a job automation starts was
    /// checked as the assignee change it comes from.
    fn check_refusal(req: &AgentJobCreateRequest, tasks_dir: &std::path::Path) -> LoTaRResult<()> {
        let (ticket, config) = requested_ticket(req, tasks_dir)?;
        resolve_profile(&config, req)?;
        let storage = Storage::new(tasks_dir);
        let task = TaskService::get(&storage, &ticket.canonical(), None)?;
        refuse_start(&storage, task, req, &config)
    }

    pub fn start_job_with_tasks_dir(req: AgentJobCreateRequest, tasks_dir: &std::path::Path) -> LoTaRResult<AgentJob> {
        Self::start_job_with_tasks_dir_mode(req, tasks_dir, JobStartMode::RespectLimits)
    }

    /// Check what [`Self::start_job`] would reject (ticket id, profile or
    /// runner, existing task) without starting anything. Used before a job
    /// is handed to the detached queue worker, which cannot report errors
    /// back to the command that queued it (DEV-257).
    pub fn preflight(req: &AgentJobCreateRequest, tasks_dir: &std::path::Path) -> LoTaRResult<()> {
        let (parsed_ticket, config) = requested_ticket(req, tasks_dir)?;
        if req.prompt.trim().is_empty() {
            return Err(LoTaRError::ValidationError("Prompt cannot be empty".to_string()));
        }
        let mut profile = resolve_profile(&config, req)?;
        ensure_profile_trusted(tasks_dir, req)?;
        avoid_ticket_author(tasks_dir, &parsed_ticket.canonical(), &mut profile, req.agent.as_deref(), non_blank(req.provider.as_deref()).is_some())?;
        profile.runner.parse::<AgentRunnerKind>().map_err(|_| {
            LoTaRError::ValidationError(format!(
                "Unsupported runner '{}'. Expected {}",
                profile.runner,
                crate::config::types::AgentRunnerKind::NAMES.join(", ")
            ))
        })?;
        let storage = Storage::new(tasks_dir);
        let task = TaskService::get(&storage, &parsed_ticket.canonical(), None)?;
        if let Some(message) = epic_refuses_job(&task) {
            return Err(LoTaRError::ValidationError(message));
        }
        refuse_start(&storage, task, req, &config)
    }

    /// Check the job as [`Self::start_job`] would, then queue it with a job id
    /// for the queue worker (DEV-1184): the job outlives the caller, and its
    /// id finds it in the queue, the worker's job record and its log. A
    /// ticket already queued or running for that agent is refused.
    ///
    /// `lotar agent run` without `--wait` doesn't use this (DEV-1252): it
    /// queues through [`AgentQueueService::enqueue`], without a job id, like
    /// an entry automation queued, on purpose. A job id would change what
    /// that command does: the worker skips the stage and prerequisite checks
    /// for an entry with a job id (a run asked for now, as MCP's), so a CLI
    /// job could start after its ticket moved to another agent or while a
    /// prerequisite is open; the queue refuses it while any job-id entry or
    /// the same agent's entry for the ticket is queued or taken; and
    /// "already queued" would be an error, where the CLI prints a notice
    /// and exits 0.
    pub fn queue_job(req: AgentJobCreateRequest, tasks_dir: &std::path::Path) -> LoTaRResult<AgentJob> {
        Self::preflight(&req, tasks_dir)?;
        let ticket_id = crate::storage::moves::current_id(tasks_dir, req.ticket_id.trim());
        let req = AgentJobCreateRequest { ticket_id, ..req };
        let (job_id, queued_at) = (make_job_id(), time::now_rfc3339());
        if !AgentQueueService::enqueue_job(tasks_dir, &req, &job_id, &queued_at)? {
            return Err(LoTaRError::ValidationError(format!("Ticket '{}' is already queued or running for this agent", req.ticket_id)));
        }
        if let Some((job, _)) = Self::job_with_events_in(tasks_dir, &job_id) {
            return Ok(job);
        }
        // The worker took it already and has not recorded it yet.
        let project = crate::storage::TaskId::parse(&req.ticket_id).ok().map(|id| id.project);
        let config = crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).map_err(|e| LoTaRError::ValidationError(e.to_string()))?;
        let profile = resolve_profile(&config, &req)?;
        Ok(queued_job(job_id, req, profile, queued_at, None))
    }

    pub fn start_job_with_tasks_dir_mode(req: AgentJobCreateRequest, tasks_dir: &std::path::Path, mode: JobStartMode) -> LoTaRResult<AgentJob> {
        Self::start_job_inner(req, tasks_dir, mode, None).map(|(job, _)| job)
    }

    /// Start a job automation asks for, or put it in the queue file while it
    /// can't start (DEV-2542): why it waits there, `None` once it starts.
    pub(crate) fn start_or_queue(req: AgentJobCreateRequest, tasks_dir: &std::path::Path) -> LoTaRResult<Option<String>> {
        Self::start_job_inner(req, tasks_dir, JobStartMode::QueueWithoutId, None).map(|(job, waits)| job.last_message.filter(|_| waits))
    }

    /// Put a job that can't start now in the queue file, as `mode` says;
    /// `job` tells why it waits. Call it without the job registry's lock.
    fn wait_in_queue(tasks_dir: &std::path::Path, mode: JobStartMode, req: AgentJobCreateRequest, job: AgentJob) -> LoTaRResult<(AgentJob, bool)> {
        if mode == JobStartMode::QueueWithoutId {
            AgentQueueService::enqueue(tasks_dir, req)?;
        } else if !AgentQueueService::enqueue_job(tasks_dir, &req, &job.id, &job.created_at)? {
            return Err(LoTaRError::TicketBusy(TicketBusy { ticket: job.ticket_id, held_by: None }));
        }
        Ok((job, true))
    }

    /// Start a job the queue worker took from the queue: right away, and
    /// with `commit_retry` only the commit a paused job couldn't make
    /// (DEV-604).
    /// A paused job's retry also gets the status and assignee change that
    /// job recorded; `after_limit` when it retries a job paused on a usage
    /// limit. `queued_at` is when its queue entry was queued.
    pub(crate) fn start_queued_job(req: AgentJobCreateRequest, tasks_dir: &std::path::Path, entry: AgentQueueEntry) -> LoTaRResult<AgentJob> {
        Self::start_job_inner(req, tasks_dir, JobStartMode::Immediate, Some(entry)).map(|(job, _)| job)
    }

    /// The provider and signing scope at dispatch. A job whose profile
    /// can't be read commits, on the run's provider or runner.
    /// `not_before` is the usage-limit reset the queue entry waits for: a
    /// `t3` entry that continues its thread keeps its route then (T3 Code
    /// resumes the thread at the reset, DEV-833); one in a fresh thread
    /// (DEV-1839) or a headless one (DEV-986) may move to its fallback.
    /// `slots`: the provider slots a job whose own provider is full moves
    /// to a fallback with a free one by (DEV-1085). `kept_off`: the fallback
    /// providers whose usage limits the job hit (DEV-1092).
    pub(in crate::services) fn queue_route(
        tasks_dir: &std::path::Path,
        req: &AgentJobCreateRequest,
        pauses: &[QueuePause],
        allow_fallback: bool,
        kept_off: FallbackKeptOff<'_>,
        not_before: Option<&str>,
        slots: Option<&crate::services::provider_gate::ProviderSlots>,
    ) -> QueueRoute {
        let project = crate::storage::TaskId::parse(req.ticket_id.trim()).ok().map(|id| id.project);
        let config = crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok();
        let resolved = config.as_ref().and_then(|config| Some((config, resolve_profile(config, req).ok()?)));
        let Some((config, mut profile)) = resolved else {
            let provider = non_blank(req.provider.as_deref()).or_else(|| non_blank(req.runner.as_deref())).unwrap_or_default();
            let function = crate::services::agent_queue_service::quota_function_of(req.quota_function.as_deref());
            let providers = ProviderRegistry::for_tasks_dir(Some(tasks_dir));
            let runner = non_blank(req.runner.as_deref()).unwrap_or_default();
            return QueueRoute {
                scope: JobScope { commits: true, provider: providers.canonical(&provider).to_string(), runner, function },
                ..QueueRoute::default()
            };
        };
        let providers = ProviderRegistry::of(config);
        let ticket_id = crate::storage::TaskId::parse(req.ticket_id.trim()).map_or_else(|_| req.ticket_id.trim().to_string(), |id| id.canonical());
        let gate_limited = config.agent().agent_provider_gate.max_parallel_jobs > 0 || avoids_ticket_author(tasks_dir, &ticket_id, &profile);
        let t3_default = if ensure_profile_trusted(tasks_dir, req).is_ok() {
            runner_backend_named(&profile.runner).default_model(tasks_dir, &profile, pauses, gate_limited)
        } else {
            None
        };
        // Off the fix's provider before a hold or a full slot picks a usage
        // fallback (DEV-1368); with none left the job's start refuses it.
        let run_provider = non_blank(req.provider.as_deref()).is_some();
        if route_profile(tasks_dir, &ticket_id, &mut profile, t3_default.as_ref(), req.agent.as_deref(), run_provider).is_err() {
            profile.usage_fallback = None;
        }
        let commits = profile.runner.parse::<AgentRunnerKind>().is_err() || job_commits_with(config, &profile);
        let scope =
            JobScope { commits, provider: job_provider(&providers, &profile), runner: profile.runner.clone(), function: job_function(Some(req), &profile) };
        let resumes_thread = not_before.is_some() && req.session != Some(AgentSession::Fresh) && headless_runner(&profile.runner).is_none();
        let own_wait = not_before.and_then(|at| time::parse_rfc3339(at).ok()).filter(|at| *at > Timestamp::now());
        let choice = if allow_fallback && !resumes_thread {
            provider_fallback(&providers, req, &profile, &scope, pauses, FallbackWaits { own_wait, kept_off }, slots)
        } else {
            FallbackChoice::default()
        };
        let scope = match &choice.entry {
            Some(fallback) => JobScope { provider: fallback_provider(&providers, &profile, fallback), ..scope },
            None => scope,
        };
        QueueRoute { scope, fallback: choice.entry, fallback_why: choice.why, skipped: choice.skipped, t3_default }
    }

    pub(crate) fn apply_fallback_request(req: &mut AgentJobCreateRequest, fallback: &crate::config::types::AgentUsageFallback) {
        req.provider = Some(fallback.provider.clone());
        req.model = Some(fallback.model.clone());
        req.session = Some(crate::config::types::AgentSession::Fresh);
    }

    /// The job, and whether it waits in the queue file instead of in this process.
    pub(super) fn start_job_inner(
        req: AgentJobCreateRequest,
        tasks_dir: &std::path::Path,
        mode: JobStartMode,
        queued: Option<AgentQueueEntry>,
    ) -> LoTaRResult<(AgentJob, bool)> {
        let ticket_id = req.ticket_id.trim().to_string();
        if ticket_id.is_empty() {
            return Err(LoTaRError::ValidationError("Ticket id is required".to_string()));
        }
        // A job started on an old ID of a moved task works on the task it
        // became, under its current ID (DEV-183).
        let ticket_id = match crate::storage::moves::follow(tasks_dir, &ticket_id) {
            Ok(Some(current)) => current,
            _ => ticket_id,
        };

        let parsed_ticket =
            crate::storage::TaskId::parse(&ticket_id).map_err(|err| LoTaRError::ValidationError(format!("Invalid ticket id '{ticket_id}': {err}")))?;
        let project_prefix = parsed_ticket.project.clone();
        // Canonicalize ONCE at this creation boundary: the registry key, the
        // persisted record, the pending queue entry, the spawned runner env,
        // and every active-job lookup then share one identity, so a job
        // started through a padded alias (TP-001) locks the canonical ticket
        // (TP-1) and duplicate alias jobs cannot be registered.
        let ticket_id = parsed_ticket.canonical();
        let config = crate::config::resolution::config_for_project(tasks_dir, Some(&project_prefix)).map_err(|e| LoTaRError::ValidationError(e.to_string()))?;

        let mut profile = resolve_queued_profile(&config, &req, queued.as_ref())?;
        ensure_profile_trusted(tasks_dir, &req)?;
        // The job's quota function goes with its request to its retries
        // (DEV-1010): a queued entry's as it was classified, else the
        // profile's.
        let req = AgentJobCreateRequest { quota_function: job_function(Some(&req), &profile), ..req };
        let respect_limits = mode != JobStartMode::Immediate;
        let waits_in_file = matches!(mode, JobStartMode::QueueWithId | JobStartMode::QueueWithoutId);
        let pauses = if respect_limits { AgentQueueService::pauses(tasks_dir) } else { Vec::new() };
        let gate_limited =
            (respect_limits && config.agent().agent_provider_gate.max_parallel_jobs > 0) || avoids_ticket_author(tasks_dir, &ticket_id, &profile);
        let t3_default = queued
            .as_ref()
            .and_then(|entry| entry.t3_default.clone())
            .or_else(|| runner_backend_named(&profile.runner).default_model(tasks_dir, &profile, &pauses, gate_limited));
        // A profile that doesn't review its author's provider leaves it
        // (DEV-1368). A queued entry's own provider is the caller's; the
        // one its usage fallback set in `req` is the queue's.
        let run_provider = queued.as_ref().map_or(req.provider.as_deref(), |entry| entry.provider.as_deref());
        let author_note = route_profile(tasks_dir, &ticket_id, &mut profile, t3_default.as_ref(), req.agent.as_deref(), non_blank(run_provider).is_some())?;
        // A retry in the thread T3 Code resumes at the reset stays in it
        // (DEV-833), also on the entry `avoid_author` picked (DEV-1839).
        if queued.as_ref().is_some_and(|entry| entry.not_before.is_some())
            && req.session == Some(AgentSession::Continue)
            && runner_backend_named(&profile.runner).runs_on()
        {
            profile.session = Some(AgentSession::Continue);
        }
        let runner_kind = profile.runner.parse::<AgentRunnerKind>().map_err(|_| {
            LoTaRError::ValidationError(format!(
                "Unsupported runner '{}'. Expected {}",
                profile.runner,
                crate::config::types::AgentRunnerKind::NAMES.join(", ")
            ))
        })?;

        let storage = Storage::new(tasks_dir);
        let task = TaskService::get(&storage, &ticket_id, None)?;
        // Refuse root ambiguity and cross-root tickets BEFORE any spawn, log,
        // or registry side effect: a job runs with this tasks_dir and must
        // not mutate (or write logs about) a task stored in another root.
        match crate::storage::identity::resolve(tasks_dir, &ticket_id) {
            Ok(location) if !location.is_in_root(tasks_dir) => {
                return Err(LoTaRError::ValidationError(format!(
                    "Ticket '{}' is stored in workspace tasks root {} and cannot be managed from {}; run the command inside that workspace",
                    ticket_id,
                    location.root.display(),
                    tasks_dir.display()
                )));
            }
            Ok(_) => {}
            Err(err) => {
                return Err(LoTaRError::ValidationError(format!("Ticket '{ticket_id}' could not be uniquely resolved in this workspace: {err}")));
            }
        }
        let is_merge_job = is_merge_job_candidate(tasks_dir, &task, req.agent.as_deref());
        if let Some(message) = review_blocks_merge(tasks_dir, &task, req.agent.as_deref()) {
            return Err(LoTaRError::ValidationError(message));
        }
        // A commit-only retry still commits the work a job left (DEV-604).
        if queued.as_ref().is_none_or(|entry| entry.commit_retry.is_none())
            && let Some(message) = epic_refuses_job(&task)
        {
            return Err(LoTaRError::ValidationError(message));
        }

        if is_merge_job && !config.agent().agent_worktree.enabled {
            return Err(LoTaRError::ValidationError("Merge agent jobs require agent.worktree.enabled=true so merges run on isolated branches.".to_string()));
        }

        let request = req.prompt.trim();
        if ticket_prompt(&task, request).is_empty() {
            return Err(LoTaRError::ValidationError("Prompt cannot be empty".to_string()));
        }
        let job_id = queued.as_ref().and_then(|entry| entry.job_id.clone()).unwrap_or_else(make_job_id);
        let queued_from = queued.as_ref().map(|entry| entry.queued_at.clone());
        let created_at = queued.as_ref().filter(|entry| entry.job_id.is_some()).map_or_else(time::now_rfc3339, |entry| entry.queued_at.clone());
        let after_limit = queued.as_ref().is_some_and(|entry| entry.not_before.is_some());
        let unrouted_request = queued.as_ref().and_then(AgentQueueEntry::unrouted_request);
        let fallback_not_before = queued.as_ref().and_then(|entry| entry.fallback_not_before.clone());
        let fallback_limited = queued.as_ref().map(|entry| entry.fallback_limited.clone()).unwrap_or_default();
        let fallback_note = queued.as_ref().and_then(|entry| {
            let fallback = entry.fallback.as_ref()?;
            let why = match &entry.fallback_why {
                Some(why) => why.clone(),
                None => format!("{} is held", job_provider(&ProviderRegistry::of(&config), &resolve_profile(&config, &entry.request()).ok()?)),
            };
            Some(usage_fallback_note(req.agent.as_deref(), fallback, &why))
        });
        let fallback_note = match (author_note, fallback_note) {
            (Some(author), Some(fallback)) => Some(format!("{author} {fallback}")),
            (author, fallback) => author.or(fallback),
        };
        let queue_entry = queued.clone();
        let queued_as = crate::services::agent_queue_service::held_job_entry(
            tasks_dir,
            &AgentJobCreateRequest { ticket_id: ticket_id.clone(), ..req.clone() },
            queued.as_ref(),
        );
        let (commit_retry, carried_outcome) = queued.map(|entry| (entry.commit_retry, entry.carried_outcome)).unwrap_or_default();
        let inputs = PromptInputs { tasks_dir, config: &config, profile: &profile, runner_kind, agent: req.agent.as_deref(), job_id: &job_id, is_merge_job };
        let (prompt, user_prompt) = inputs.build(&task, request)?;

        let tasks_dir_buf = tasks_dir.to_path_buf();
        let (job_model, job_effort) = (profile.model.clone(), profile.effort.clone());
        let scope = JobScope {
            commits: job_commits_with(&config, &profile),
            provider: job_provider(&ProviderRegistry::of(&config), &profile),
            runner: profile.runner.clone(),
            function: req.quota_function.clone(),
        };
        // A paused queue holds the job back until it resumes or the job takes
        // its due try (DEV-604). A job the queue worker starts took it there.
        let held = pauses.iter().any(|pause| pause.holds(&scope));

        let has_active_job = |registry: &JobRegistry| {
            registry.active_by_ticket.contains_key(&ticket_id) || crate::services::agent_active_jobs::for_ticket_elsewhere(tasks_dir, &ticket_id).is_some()
        };
        let busy = |held_by| LoTaRError::TicketBusy(TicketBusy { ticket: ticket_id.clone(), held_by });
        // Before T3 Code is asked: a queue entry waiting for the ticket's
        // running job retries every few hundred milliseconds (DEV-599).
        if has_active_job(&*JOB_REGISTRY.lock().map_err(|_| LoTaRError::ValidationError("Job registry unavailable".to_string()))?) {
            return Err(busy(None));
        }
        if let Some(hold) = thread_hold(tasks_dir, &ticket_id) {
            return Err(busy(Some(hold.describe())));
        }

        if waits_in_file && let Some(pause) = pauses.iter().find(|pause| pause.holds(&scope)) {
            let req = AgentJobCreateRequest { ticket_id, ..req };
            let job = queued_job(job_id, req.clone(), profile, created_at, Some(pause.waits_for_scope(&scope)));
            return Self::wait_in_queue(tasks_dir, mode, req, job);
        }

        // From the slot check until the job's record is saved, no other
        // start takes this machine's slots, in any process (DEV-978). The queue
        // worker holds it already for the entries it took.
        let slots_lock = crate::services::agent_active_jobs::lock_mac_slots();
        // Short of memory or CPU (DEV-623, DEV-978) or of disk (DEV-837):
        // the job waits as queued. Short of memory or CPU only, its
        // profile's agent host may take it. Read under the slot lock, so a
        // hold another process records meanwhile counts.
        // A `light` profile's job passes the CPU load hold (DEV-1266).
        let light = profile.light && !is_merge_job;
        let mut memory_hold = respect_limits && mac_held(tasks_dir, is_merge_job, light);
        // A merge that would wait for the machine's check lock waits as
        // queued, holding no slot (DEV-1076). One placed on an agent host
        // below takes the host's lock instead, unless lotar's own merge
        // runs checks here first (DEV-1137).
        let merge_lock_gated = respect_limits && is_merge_job && Self::merge_takes_check_lock(tasks_dir, &ticket_id);
        let checks_here_first = merge_lock_gated && Self::merge_checks_here_first(tasks_dir, &ticket_id);
        let should_queue: bool;
        let queued_at: Option<String>;
        let mut setup = None;
        {
            let registry = JOB_REGISTRY.lock().map_err(|_| LoTaRError::ValidationError("Job registry unavailable".to_string()))?;
            let mut registry = wait_for_cleanup(registry, &ticket_id);

            if has_active_job(&registry) {
                return Err(busy(None));
            }
            // Nobody would hand over a job this process takes now (DEV-2296).
            if registry.exiting && queue_entry.is_none() {
                drop(registry);
                let req = AgentJobCreateRequest { ticket_id, ..req };
                let why = "waiting for the next lotar process, as this one exits".to_string();
                let job = queued_job(job_id, req.clone(), profile, created_at, Some(why));
                return Self::wait_in_queue(tasks_dir, mode, req, job);
            }

            // The limits are the queue worker's, counting every process's jobs (DEV-646).
            // The Mac first; when it is full, the profile's agent host (DEV-901).
            // The provider's slot under the machine's ledger, held to the
            // end of this block: the other tasks folders count it (DEV-987).
            let mut provider_slots = respect_limits.then(|| crate::services::provider_gate::ProviderSlots::admit(tasks_dir, &own_providers(&registry)));
            let slot_wait = match mode {
                JobStartMode::Immediate => {
                    #[cfg(feature = "machine")]
                    if let Some(placement) = crate::services::agent_hosts::take_reserved(&ticket_id) {
                        crate::services::agent_hosts::assign(&job_id, placement);
                    }
                    None
                }
                _ if !held
                    && memory_hold
                    && host_takes_held(tasks_dir, is_merge_job, light)
                    && host_while_held(tasks_dir, &ticket_id, req.agent.as_deref(), &job_id) =>
                {
                    memory_hold = false;
                    None
                }
                _ if !held => {
                    // A provider full on the Mac leaves the profile's agent
                    // host, whose jobs count against its `max_jobs` (DEV-1101).
                    match provider_slots.as_ref().and_then(|slots| slots.wait_reason(&scope.provider)) {
                        Some(reason) => host_or(tasks_dir, &ticket_id, req.agent.as_deref(), &job_id, reason),
                        None => host_or_wait(&registry, tasks_dir, &ticket_id, req.agent.as_deref(), &job_id, light, QueueRank::Normal)?,
                    }
                }
                _ => None,
            };
            let merge_slot_busy = is_merge_job && (has_active_merge_job(&registry, tasks_dir) || merge_elsewhere(tasks_dir).is_some());
            // Asked only when nothing else queues the job, as asking keeps
            // its place in the lock's line (DEV-1192). For a merge that waits
            // in the queue file the worker keeps it.
            let held_otherwise = slots_lock.is_none() || memory_hold || held || slot_wait.is_some() || merge_slot_busy;
            let merge_lock_wait = (!held_otherwise && merge_lock_gated && (checks_here_first || job_host(&job_id).is_none()))
                .then(|| Self::merge_waits_for_check_lock(tasks_dir, &ticket_id, waits_in_file, !waits_in_file))
                .flatten();

            should_queue = respect_limits && (held_otherwise || merge_lock_wait.is_some());
            if should_queue {
                release_host(&job_id);
            } else if let Some(slots) = provider_slots.as_mut().filter(|_| job_host(&job_id).is_none()) {
                slots.reserve(tasks_dir, &ticket_id, &scope.provider);
            }
            drop(provider_slots);
            queued_at = queued_from.or_else(|| should_queue.then(|| created_at.clone()));
            registry.max_parallel_jobs =
                crate::config::resolution::config_for_project(tasks_dir, None).ok().and_then(|global| global.agent().agent_worktree.max_parallel_jobs);

            if should_queue && waits_in_file {
                let job_kind = crate::services::launch_gate::JobKind { light, merge: is_merge_job };
                let why = memory_hold
                    .then(|| crate::services::launch_gate::first_status(tasks_dir, job_kind))
                    .flatten()
                    .map(|hold| format!("waiting for {}: {}", hold.waits_for, hold.description))
                    .or(slot_wait)
                    .or(merge_lock_wait)
                    .or_else(|| {
                        merge_slot_busy
                            .then(|| merge_slot_holder(&registry, tasks_dir))
                            .flatten()
                            .map(|ticket| format!("waiting for the merge of {ticket} to end"))
                    })
                    .unwrap_or_else(|| "waiting in the job queue".to_string());
                // The queue takes the registry's lock.
                drop(registry);
                drop(slots_lock);
                let req = AgentJobCreateRequest { ticket_id, ..req };
                let job = queued_job(job_id, req.clone(), profile, created_at, Some(why));
                return Self::wait_in_queue(tasks_dir, mode, req, job);
            }

            // Compute workspace root (parent of tasks_dir)
            let workspace_root = tasks_dir_buf.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| tasks_dir_buf.clone());

            registry.active_by_ticket.insert(ticket_id.clone(), job_id.clone());
            prune_finished_jobs(&mut registry);
            registry.jobs.insert(
                job_id.clone(),
                AgentJobState {
                    record: AgentJobRecord {
                        id: job_id.clone(),
                        ticket_id: ticket_id.clone(),
                        tasks_dir: tasks_dir_buf.clone(),
                        workspace_root,
                        agent_logs_dir: crate::services::agent_log_service::effective_logs_dir(tasks_dir, config.agent().agent_logs_dir.as_deref()),
                        runner: runner_kind.as_str().to_string(),
                        agent_profile: req.agent.clone(),
                        status: AgentJobStatus::Queued,
                        created_at: created_at.clone(),
                        queued_at: queued_at.clone(),
                        started_at: None,
                        finished_at: None,
                        exit_code: None,
                        last_message: None,
                        summary: None,
                        session_id: None,
                        worktree_path: None,
                        worktree_branch: None,
                        model: job_model.clone(),
                        effort: job_effort.clone(),
                        usage: None,
                        incomplete_token_usage: false,
                        question: None,
                        stalled_since: None,
                        last_message_at: None,
                        is_merge_job,
                    },
                    events: Vec::new(),
                    next_sequence: 0,
                    agent_signs: 0,
                    runtime: None,
                    cancellation_finalized: false,
                    runner_failed: false,
                    runner_errors: Vec::new(),
                    worker_running: false,
                    main_head_at_start: None,
                    checks_since: None,
                    assignee_at_start: None,
                    request: Some(req.clone()),
                    unrouted_request,
                    fallback_not_before,
                    fallback_limited,
                    fallback_note,
                    commit_retry,
                    carried_outcome,
                    after_limit,
                    scope: scope.clone(),
                    antigravity_usage: None,
                    handed_back: false,
                    queue_entry,
                    merge_slot_freed: false,
                    checks_begun: false,
                },
            );

            if should_queue {
                // Add to pending queue - will be started when a slot opens
                registry.pending_queue.push_back(PendingJob {
                    job_id: job_id.clone(),
                    runner_kind,
                    profile: profile.clone(),
                    tasks_dir: tasks_dir_buf.clone(),
                    ticket_id: ticket_id.clone(),
                    prompt: prompt.clone(),
                    user_prompt: user_prompt.clone(),
                    request: request.to_string(),
                    agent: req.agent.clone(),
                    config: config.clone(),
                    is_merge_job,
                    scope,
                    queued_as,
                    assignee_at_queue: task.assignee.clone(),
                });
                crate::services::agent_active_jobs::register_queued(
                    tasks_dir,
                    &job_id,
                    &ticket_id,
                    req.agent.as_deref(),
                    queued_at.as_deref().unwrap_or(&created_at),
                );
            } else {
                // Slot available - increment running count
                registry.running_count += 1;
                setup = setup_record(&registry, &job_id, &ticket_id);
            }
        }
        if let Some(record) = setup.as_ref() {
            crate::services::agent_active_jobs::register(tasks_dir, record);
            if record.merge {
                crate::services::agent_active_jobs::mark_merge_slot(tasks_dir, &record.job_id, &record.ticket_id);
            }
        }
        drop(slots_lock);

        if should_queue {
            watch_pending_queue();
        } else {
            // Start job immediately
            let job_id_clone = job_id.clone();
            let user_prompt_clone = user_prompt.clone();
            thread::spawn(move || {
                run_job(job_id_clone, runner_kind, profile, tasks_dir_buf, ticket_id, prompt, user_prompt_clone, config);
            });
        }

        let job = get_job_dto(&job_id).unwrap_or_else(|| AgentJob {
            id: job_id,
            project: job_project(&req.ticket_id),
            ticket_id: req.ticket_id,
            runner: runner_kind.as_str().to_string(),
            agent: req.agent,
            status: AgentJobStatus::Queued.as_str().to_string(),
            created_at: created_at.clone(),
            orphaned_since: None,
            stalled_since: None,
            last_message_at: None,
            queued_at,
            started_at: None,
            finished_at: None,
            exit_code: None,
            last_message: None,
            summary: None,
            session_id: None,
            worktree_path: None,
            worktree_branch: None,
            model: job_model,
            effort: job_effort,
            usage: None,
            question: None,
            host: None,
            texts_at: None,
        });
        Ok((job, false))
    }

    /// Finish the jobs whose process exited before they ended, as a worker
    /// or server starts (DEV-378). Each one runs here from now on; see
    /// [`adopt_orphaned_job`]. Outcomes their ends left pending apply too (DEV-467).
    pub fn recover_orphaned_jobs(tasks_dir: &std::path::Path) {
        for orphan in crate::services::agent_active_jobs::orphaned(tasks_dir) {
            adopt_orphaned_job(tasks_dir, &orphan);
        }
        AutomationService::apply_pending_outcomes(tasks_dir);
    }

    /// Take over the threads of ended `t3` jobs that T3 Code runs again,
    /// with no job, after a restart (DEV-626); see [`RunnerBackend::look`].
    pub fn adopt_resumed_t3_threads(tasks_dir: &std::path::Path) {
        for backend in thread_backends() {
            backend.look(tasks_dir);
        }
    }

    pub fn list_jobs() -> Vec<AgentJob> {
        let registry = JOB_REGISTRY.lock();
        if let Ok(registry) = registry {
            return registry.jobs.values().map(|state| state.record.to_dto()).collect();
        }
        Vec::new()
    }

    /// [`Self::list_jobs`], plus the jobs only the job logs hold (DEV-518): jobs of an earlier server run or of
    /// another process. A job this process holds wins over its log. Show their texts only after [`Self::read_texts`].
    pub fn list_jobs_in(tasks_dir: &std::path::Path) -> Vec<AgentJob> {
        Self::listed_jobs_in(tasks_dir).into_iter().map(ListedJob::into_job).collect()
    }

    /// [`Self::list_jobs_in`] for a reader that shows few of the jobs.
    pub fn listed_jobs_in(tasks_dir: &std::path::Path) -> Vec<ListedJob> {
        Self::add_logged_jobs(tasks_dir, Self::list_jobs())
    }

    /// The queue entries that carry a job id (queued by [`Self::queue_job`] or
    /// held by a usage limit), as queued jobs with what they wait for (DEV-1184).
    pub fn queued_jobs_in(tasks_dir: &std::path::Path) -> Vec<AgentJob> {
        let Ok(overview) = AgentQueueService::overview(tasks_dir) else {
            return Vec::new();
        };
        overview
            .pending
            .into_iter()
            .filter(|queued| queued.entry.job_id.is_some())
            .filter_map(|queued| queued_entry_job(tasks_dir, queued.entry, Some(queued.waits_for)))
            .collect()
    }

    /// Fill in the summary and last message of the listed jobs whose list left them in the log (DEV-2441).
    pub fn read_texts(jobs: &mut [AgentJob]) {
        let texts = crate::utils::cores::on_every_core(jobs, |job| job.texts_at.as_ref().map(|texts| texts.read()));
        for (job, texts) in jobs.iter_mut().zip(texts) {
            if let Some(texts) = texts {
                (job.summary, job.last_message) = texts;
                job.texts_at = None;
            }
        }
    }

    /// [`Self::list_jobs_in`] restricted to a single tasks folder, for the serve hub.
    pub fn folder_jobs(tasks_dir: &std::path::Path) -> Vec<AgentJob> {
        Self::listed_folder_jobs(tasks_dir).into_iter().map(ListedJob::into_job).collect()
    }

    /// [`Self::folder_jobs`] for a reader that shows few of the jobs.
    pub fn listed_folder_jobs(tasks_dir: &std::path::Path) -> Vec<ListedJob> {
        Self::add_logged_jobs(tasks_dir, Self::own_folder_jobs(tasks_dir))
    }

    fn own_folder_jobs(tasks_dir: &std::path::Path) -> Vec<AgentJob> {
        JOB_REGISTRY
            .lock()
            .map(|registry| registry.jobs.values().filter(|state| in_folder(&state.record.tasks_dir, tasks_dir)).map(|state| state.record.to_dto()).collect())
            .unwrap_or_default()
    }

    /// [`Self::list_jobs_in`] without the logs of ended jobs (DEV-1611): this
    /// process's jobs and those a live process records as running.
    pub fn active_jobs_in(tasks_dir: &std::path::Path) -> Vec<AgentJob> {
        Self::add_running_jobs(tasks_dir, Self::list_jobs())
    }

    /// [`Self::active_jobs_in`] restricted to a single tasks folder, for the serve hub.
    pub fn active_folder_jobs(tasks_dir: &std::path::Path) -> Vec<AgentJob> {
        Self::add_running_jobs(tasks_dir, Self::own_folder_jobs(tasks_dir))
    }

    /// A job writes its log's end before its record goes, so an unfinished log without a live record ended too.
    fn add_running_jobs(tasks_dir: &std::path::Path, mut jobs: Vec<AgentJob>) -> Vec<AgentJob> {
        let seen: HashSet<String> = jobs.iter().map(|job| job.id.clone()).collect();
        let records: Vec<_> = agent_active_jobs::list(tasks_dir).into_iter().filter(|record| !seen.contains(&record.job_id)).collect();
        for saved in saved_summaries_of(tasks_dir, records.iter().map(|record| record.job_id.as_str())) {
            let record = records.iter().find(|record| record.job_id == saved.header.job_id);
            jobs.push(logged_job_snapshot(&saved, record));
        }
        jobs
    }

    fn add_logged_jobs(tasks_dir: &std::path::Path, jobs: Vec<AgentJob>) -> Vec<ListedJob> {
        let mut active: HashMap<_, _> = agent_active_jobs::records(tasks_dir).into_iter().map(|job| (job.job_id.clone(), job)).collect();
        let logged = saved_job_summaries(tasks_dir);
        let mut seen: HashSet<&str> = jobs.iter().map(|job| job.id.as_str()).collect();
        let mut listed = Vec::with_capacity(logged.len());
        for saved in &logged {
            let id = saved.header.job_id.as_str();
            if seen.insert(id) {
                listed.push(match active.remove(id) {
                    Some(record) => logged_job_snapshot(saved, Some(&record)).into(),
                    None => ListedJob::Logged(saved.clone()),
                });
            }
        }
        active.retain(|id, _| !seen.contains(id.as_str()));
        listed.extend(active.into_values().filter_map(orphan_without_log).map(ListedJob::from));
        jobs.into_iter().map(ListedJob::from).chain(listed).collect()
    }

    /// The job and its whole thread (DEV-518): the job from this process while it holds it, else from its log;
    /// the events from the log joined with the ones this process holds.
    pub fn job_with_events_in(tasks_dir: &std::path::Path, id: &str) -> Option<(AgentJob, Vec<AgentJobEvent>)> {
        Self::job_with_events_at(tasks_dir, id, get_job_dto(id))
    }

    /// A job known to this specific folder, for hub lookups.
    pub fn folder_job_with_events(tasks_dir: &std::path::Path, id: &str) -> Option<(AgentJob, Vec<AgentJobEvent>)> {
        let own = JOB_REGISTRY.lock().ok().and_then(|registry| {
            let state = registry.jobs.get(id)?;
            in_folder(&state.record.tasks_dir, tasks_dir).then(|| state.record.to_dto())
        });
        Self::job_with_events_at(tasks_dir, id, own)
    }

    pub(super) fn job_with_events_at(tasks_dir: &std::path::Path, id: &str, own: Option<AgentJob>) -> Option<(AgentJob, Vec<AgentJobEvent>)> {
        let saved = saved_job(tasks_dir, id);
        if let Some(job) = own {
            return Some((job, merged_thread(saved.as_ref(), Self::events_for(id))));
        }
        let record = agent_active_jobs::find_record(tasks_dir, id);
        if let Some(saved) = saved {
            return Some((logged_job_snapshot(&saved, record.as_ref()), saved_events(&saved)));
        }
        if let Some(record) = record {
            return Some((job_without_log(record), Vec::new()));
        }
        let pending = AgentQueueService::list_pending(tasks_dir).ok()?;
        if !pending.iter().any(|entry| entry.job_id.as_deref() == Some(id)) {
            return None;
        }
        let queued = AgentQueueService::overview(tasks_dir).ok()?.pending.into_iter().find(|queued| queued.entry.job_id.as_deref() == Some(id))?;
        Some((queued_entry_job(tasks_dir, queued.entry, Some(queued.waits_for))?, Vec::new()))
    }

    /// The prompt and settings the job's run started with (DEV-767): `None` for a job neither this process nor a log
    /// knows, `Some(None)` when its log has no record of them.
    pub fn run_inputs_in(tasks_dir: &std::path::Path, id: &str) -> Option<Option<crate::api_types::AgentJobRunInputs>> {
        if get_job_dto(id).is_none() && saved_job(tasks_dir, id).is_none() {
            return None;
        }
        Some(run_inputs::load(tasks_dir, id))
    }

    /// The job's whole thread for readers (DEV-518).
    pub fn full_thread_in(tasks_dir: &std::path::Path, id: &str) -> Vec<AgentJobEvent> {
        merged_thread(saved_job(tasks_dir, id).as_ref(), Self::events_for(id))
    }

    /// Cancel a job wherever it runs or waits. `Ok(None)`: no such job; an
    /// ended one is refused with [`LoTaRError::JobEnded`] (DEV-2415).
    pub fn cancel_job_in(tasks_dir: &std::path::Path, id: &str) -> LoTaRResult<Option<AgentJob>> {
        if let Some((job, true)) = Self::cancel_held_job(id)? {
            return Ok(Some(job));
        }
        if let Some(job) = Self::cancel_queued_job(tasks_dir, id)? {
            return Ok(Some(job));
        }
        let Some((mut job, _)) = Self::job_with_events_in(tasks_dir, id) else {
            return match agent_active_jobs::queued_elsewhere(tasks_dir).into_iter().find(|job| job.job_id == id) {
                Some(queued) => Err(LoTaRError::Message(format!("Job '{id}' waits in the queue of process {}, which has to cancel it", queued.owner_pid))),
                None => Ok(None),
            };
        };
        // The queue worker owns jobs it dispatches. Ask it to stop the
        // runner and record the job's final status.
        if job.status == AgentJobStatus::Running.as_str() && agent_active_jobs::request_cancel(tasks_dir, id) {
            let deadline = Instant::now() + Duration::from_secs(15);
            while agent_active_jobs::find(tasks_dir, id).is_some() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(200));
            }
            let running = agent_active_jobs::find(tasks_dir, id).is_some();
            if let Some(saved) = saved_job(tasks_dir, id) {
                return Ok(Some(saved_job_dto(&saved, running)));
            }
            // Without a log, only its record told of it.
            if !running {
                job.status = AgentJobStatus::Cancelled.as_str().to_string();
            }
            return Ok(Some(job));
        }
        // It may have ended since the first look.
        let Some((job, _)) = Self::job_with_events_in(tasks_dir, id) else {
            return Ok(None);
        };
        if job.orphaned_since.is_some() {
            return Err(LoTaRError::Message(format!(
                "Job '{id}' can't be cancelled: the lotar process that ran it exited, and no other has taken it over yet"
            )));
        }
        Err(LoTaRError::JobEnded { id: job.id, status: job.status })
    }

    pub(super) fn cancel_queued_job(tasks_dir: &std::path::Path, id: &str) -> LoTaRResult<Option<AgentJob>> {
        let Some(entry) = AgentQueueService::remove_job(tasks_dir, id)? else {
            return Ok(None);
        };
        Ok(cancelled_entry_job(tasks_dir, entry))
    }

    /// Get queue statistics
    pub fn queue_stats() -> crate::api_types::AgentQueueStats {
        if let Ok(registry) = JOB_REGISTRY.lock() {
            crate::api_types::AgentQueueStats {
                running: registry.running_count,
                queued: registry.pending_queue.len(),
                max_parallel: registry.max_parallel_jobs,
            }
        } else {
            crate::api_types::AgentQueueStats { running: 0, queued: 0, max_parallel: None }
        }
    }

    /// This process's jobs of one tasks directory: those that hold a slot
    /// and those that wait in its queue. A hub's folders add up to its
    /// [`Self::queue_stats`] (DEV-1576).
    pub(in crate::services) fn folder_queue_stats(tasks_dir: &std::path::Path) -> crate::api_types::AgentQueueStats {
        let root = crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir);
        JOB_REGISTRY.lock().map_or(crate::api_types::AgentQueueStats { running: 0, queued: 0, max_parallel: None }, |registry| {
            let here = |job: &str| registry.jobs.get(job).is_some_and(|state| in_folder(&state.record.tasks_dir, &root));
            crate::api_types::AgentQueueStats {
                running: slot_jobs(&registry).iter().filter(|(_, job)| here(job)).count(),
                queued: registry.pending_queue.iter().filter(|pending| here(&pending.job_id)).count(),
                max_parallel: registry.max_parallel_jobs,
            }
        })
    }

    /// The jobs (ticket, job id) that hold a slot of this process, in every
    /// folder it serves: what a start counts, so a waiting entry's reason
    /// names the same number (DEV-1576).
    pub(in crate::services) fn jobs_in_slots() -> Vec<(String, String)> {
        JOB_REGISTRY.lock().map(|registry| slot_jobs(&registry)).unwrap_or_default()
    }

    /// The jobs waiting in this process's queue for the tasks directory, in
    /// start order.
    pub(in crate::services) fn folder_queued_jobs(tasks_dir: &std::path::Path) -> Vec<agent_active_jobs::QueuedJob> {
        let root = crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir);
        JOB_REGISTRY
            .lock()
            .map(|registry| {
                let waiting = registry.pending_queue.iter().filter_map(|pending| registry.jobs.get(&pending.job_id));
                waiting
                    .filter(|state| in_folder(&state.record.tasks_dir, &root))
                    .map(|state| agent_active_jobs::QueuedJob {
                        job_id: state.record.id.clone(),
                        ticket_id: state.record.ticket_id.clone(),
                        owner_pid: std::process::id(),
                        owner_started: agent_active_jobs::own_started(),
                        queued_at: Some(state.record.queued_at.clone().unwrap_or_else(|| state.record.created_at.clone())),
                        agent: state.record.agent_profile.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Why the job waits in this process's queue instead of running, or
    /// `None` once it runs (DEV-525). A waiting job has no log yet and
    /// `lotar agent queue` gives no such reason, so its ticket has to say so.
    pub fn waiting_reason(job_id: &str) -> Option<String> {
        let (tasks_dir, scope, is_merge_job, ticket_id, light) = {
            let registry = JOB_REGISTRY.lock().ok()?;
            let pending = registry.pending_queue.iter().find(|pending| pending.job_id == job_id)?;
            let light = pending.profile.light && !pending.is_merge_job;
            (pending.tasks_dir.clone(), pending.scope.clone(), pending.is_merge_job, pending.ticket_id.clone(), light)
        };
        let pauses = AgentQueueService::pauses(&tasks_dir);
        // Why its usage fallback entries don't take it either, as the shared
        // queue's `waits_for` says (DEV-1091).
        let with_skipped = |registry: &JobRegistry, reason: String| {
            let skipped = skipped_fallbacks(registry, job_id, &pauses);
            if skipped.is_empty() { reason } else { format!("{reason}; usage_fallback skipped {}", skipped.join(", ")) }
        };
        if let Some(pause) = pauses.iter().find(|pause| pause.reason == PauseReason::Usage && pause.holds(&scope)) {
            let registry = JOB_REGISTRY.lock().ok()?;
            return Some(with_skipped(&registry, pause.waits_for_scope(&scope)));
        }
        if let Some(hold) = crate::services::launch_gate::first_status(&tasks_dir, crate::services::launch_gate::JobKind { light, merge: is_merge_job }) {
            return Some(format!("it {}", hold.wait_text()));
        }
        if let Some(pause) = AgentQueueService::holding(&tasks_dir, &scope) {
            return Some(format!("it waits while the queue is {}", pause.summary()));
        }
        if let Some(reason) = (is_merge_job && Self::merge_takes_check_lock(&tasks_dir, &ticket_id))
            .then(|| Self::merge_waits_for_check_lock(&tasks_dir, &ticket_id, true, false))
            .flatten()
        {
            return Some(format!("it is {reason}"));
        }
        let registry = JOB_REGISTRY.lock().ok()?;
        if let Some(reason) = AgentQueueService::provider_slot_wait_reason(&tasks_dir, &scope.provider, &own_providers(&registry)) {
            return Some(with_skipped(&registry, format!("it is {reason}")));
        }
        let pending = registry.pending_queue.iter().find(|pending| pending.job_id == job_id)?;
        let merge_wait = pending.is_merge_job.then(|| merge_wait_reason(&registry, pending)).flatten();
        Some(match slot_wait_reason(&registry, &pending.tasks_dir, &pending.ticket_id, light, profile_rank(&pending.profile)) {
            Ok(Some(reason)) => format!("it is {reason}"),
            _ => merge_wait.unwrap_or_else(|| "it waits in the job queue".to_string()),
        })
    }

    /// The tickets of the jobs waiting in this process's queue for the tasks directory.
    pub fn queued_tickets(tasks_dir: &std::path::Path) -> Vec<String> {
        JOB_REGISTRY
            .lock()
            .map(|registry| registry.pending_queue.iter().filter(|pending| pending.tasks_dir == tasks_dir).map(|pending| pending.ticket_id.clone()).collect())
            .unwrap_or_default()
    }

    /// The jobs this process runs, each with its provider, for
    /// `agent.provider_gate` (DEV-987): its queued jobs don't count.
    pub fn active_job_providers() -> Vec<crate::services::provider_gate::OwnJob> {
        JOB_REGISTRY.lock().map(|registry| own_providers(&registry)).unwrap_or_default()
    }

    /// The tickets and jobs this process runs (or queues).
    pub fn active_jobs() -> Vec<(String, String)> {
        JOB_REGISTRY.lock().map(|registry| registry.active_by_ticket.iter().map(|(ticket, job)| (ticket.clone(), job.clone())).collect()).unwrap_or_default()
    }

    /// Whether a job of this process holds the taken queue entry of this
    /// ticket, profile and runner until its runner launches (DEV-964).
    pub fn starts_queue_entry(ticket_id: &str, agent: &str, runner: Option<&str>) -> bool {
        JOB_REGISTRY.lock().is_ok_and(|registry| {
            registry
                .jobs
                .values()
                .filter_map(|state| state.queue_entry.as_ref())
                .any(|entry| entry.ticket_id == ticket_id && entry.agent == agent && entry.runner.as_deref() == runner)
        })
    }

    /// The folder's tickets with a job this process runs or queues.
    pub(in crate::services) fn folder_active_jobs(tasks_dir: &std::path::Path) -> Vec<(String, String)> {
        let root = crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir);
        JOB_REGISTRY
            .lock()
            .map(|registry| {
                registry
                    .active_by_ticket
                    .iter()
                    .filter(|(_, job)| registry.jobs.get(*job).is_some_and(|state| in_folder(&state.record.tasks_dir, &root)))
                    .map(|(ticket, job)| (ticket.clone(), job.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The job this process runs (or queues) for the ticket.
    pub fn active_job_id(ticket_id: &str) -> Option<String> {
        JOB_REGISTRY.lock().ok().and_then(|registry| registry.active_by_ticket.get(ticket_id).cloned())
    }

    /// [`Self::active_job_id`], but not one that only waits in this process's
    /// queue (DEV-1648). A paused job's retry counts: it goes on with that
    /// job's work (DEV-604).
    pub(crate) fn started_job_id(ticket_id: &str) -> Option<String> {
        let registry = JOB_REGISTRY.lock().ok()?;
        let job_id = registry.active_by_ticket.get(ticket_id)?;
        let waits = registry.pending_queue.iter().any(|pending| &pending.job_id == job_id) && !registry.jobs.get(job_id).is_some_and(is_paused_retry);
        (!waits).then(|| job_id.clone())
    }

    /// The ticket's jobs waiting in this process's queue, each with the entry
    /// its start is checked by, without paused jobs' retries (DEV-1648).
    pub(in crate::services) fn waiting_jobs_on(tasks_dir: &std::path::Path, ticket_id: &str) -> Vec<(String, AgentQueueEntry)> {
        let root = crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir);
        let Ok(registry) = JOB_REGISTRY.lock() else {
            return Vec::new();
        };
        registry
            .pending_queue
            .iter()
            .filter(|pending| crate::storage::identity::aliases_match(&pending.ticket_id, ticket_id) && in_folder(&pending.tasks_dir, &root))
            .filter(|pending| !registry.jobs.get(&pending.job_id).is_some_and(is_paused_retry))
            .map(|pending| (pending.job_id.clone(), pending.queued_as.clone()))
            .collect()
    }

    /// Take a job that still waits in this process's queue off it, cancelled
    /// because of `text` (DEV-1648); `false` when it started or ended
    /// meanwhile. It never ran, so no `job_cancelled` rules run.
    pub(in crate::services) fn drop_waiting_job(id: &str, text: &str) -> bool {
        let (tasks_dir, entry) = {
            let Ok(mut registry) = JOB_REGISTRY.lock() else {
                return false;
            };
            let Some(pending) = registry.pending_queue.iter().position(|pending| pending.job_id == id).and_then(|index| registry.pending_queue.remove(index))
            else {
                return false;
            };
            let entry = registry.jobs.get_mut(id).and_then(|state| {
                state.record.status = AgentJobStatus::Cancelled;
                state.record.finished_at = Some(time::now_rfc3339());
                state.record.last_message = Some(text.to_string());
                record_and_emit(state, "agent_job_cancelled", None);
                state.queue_entry.take()
            });
            (pending.tasks_dir, entry)
        };
        crate::services::agent_active_jobs::unregister_queued(&tasks_dir, id);
        if let Some(entry) = entry {
            let _ = AgentQueueService::launched(&tasks_dir, &entry);
        }
        flush_event_log();
        // It never started, so it has no end rules to run.
        settle_cancelled_job(id);
        crate::services::automation_service::drop_held_job_end(&tasks_dir, id);
        true
    }

    /// Whether no worker of this process still works on the job: its end
    /// automation has run (DEV-322). A job that never got a worker (queued,
    /// then cancelled) is settled too.
    pub fn job_settled(job_id: &str) -> bool {
        JOB_REGISTRY.lock().map_or(true, |registry| registry.jobs.get(job_id).is_none_or(|state| !state.worker_running))
    }

    pub fn has_active_job(ticket_id: &str) -> bool {
        if let Ok(registry) = JOB_REGISTRY.lock() {
            return registry.active_by_ticket.contains_key(ticket_id);
        }
        false
    }

    /// [`Self::has_active_job`], plus jobs other processes run for this
    /// tasks directory (DEV-279).
    pub fn has_active_job_in(tasks_dir: &std::path::Path, ticket_id: &str) -> bool {
        Self::has_active_job(ticket_id) || crate::services::agent_active_jobs::for_ticket_elsewhere(tasks_dir, ticket_id).is_some()
    }

    /// The T3 Code thread of an earlier job on the ticket that still runs or
    /// waits for an answer, described, as a new job's start sees it: such a
    /// thread still works in the ticket's worktree (DEV-713).
    pub fn t3_thread_holding(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<String> {
        thread_hold(tasks_dir, ticket_id).map(|hold| hold.describe())
    }

    /// The T3 Code link the log of job `id` records, without asking T3 Code: for the ticket trace (DEV-1360).
    pub fn t3_thread_link_in(tasks_dir: &std::path::Path, id: &str) -> Option<String> {
        let (_, events) = Self::job_with_events_in(tasks_dir, id)?;
        super::transcript::recorded_thread(&events)?.1
    }

    pub fn get_job(id: &str) -> Option<AgentJob> {
        get_job_dto(id)
    }

    pub fn cancel_job(id: &str) -> LoTaRResult<Option<AgentJob>> {
        Ok(Self::cancel_held_job(id)?.map(|(job, _)| job))
    }

    /// Cancel a job this process holds: the job, and whether this cancelled
    /// it. An ended job stays as it is.
    fn cancel_held_job(id: &str) -> LoTaRResult<Option<(AgentJob, bool)>> {
        let mut registry = JOB_REGISTRY.lock().map_err(|_| LoTaRError::ValidationError("Job registry unavailable".to_string()))?;
        let (job, cancelled, was_pending, process) = {
            let was_pending = registry.pending_queue.iter().any(|p| p.job_id == id);
            let Some(state) = registry.jobs.get_mut(id) else {
                return Ok(None);
            };
            if !matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running) {
                return Ok(Some((state.record.to_dto(), false)));
            }
            // A session's turn is cancelled by its job's thread, which watches the status.
            let process = match state.runtime.as_ref() {
                Some(AgentJobRuntime::Process(child)) => Some(Arc::clone(child)),
                _ => None,
            };
            let mut cancelled = false;
            if state.record.status != AgentJobStatus::Cancelled {
                state.record.status = AgentJobStatus::Cancelled;
                state.record.finished_at = Some(time::now_rfc3339());
                record_and_emit(state, "agent_job_cancelled", None);
                cancelled = true;
            }
            let job = state.record.to_dto_with_cancelled(cancelled);
            (job, cancelled, was_pending, process)
        };
        let mut unlaunched = None;
        let mut unqueued = None;
        if cancelled {
            // Remove from pending queue if it was queued
            if let Some(index) = registry.pending_queue.iter().position(|p| p.job_id == id)
                && let Some(pending) = registry.pending_queue.remove(index)
            {
                let entry = registry.jobs.get_mut(id).and_then(|state| state.queue_entry.take());
                unqueued = Some(pending.tasks_dir.clone());
                unlaunched = entry.map(|entry| (pending.tasks_dir, entry));
            }
            // A dispatched job owns its slot until its thread (and child) has exited.
        }
        drop(registry);
        // File work outside the job registry's lock (DEV-1207).
        if let Some(tasks_dir) = unqueued {
            crate::services::agent_active_jobs::unregister_queued(&tasks_dir, id);
        }
        // Its queue entry leaves the queue with it (DEV-964).
        if let Some((tasks_dir, entry)) = unlaunched {
            let _ = AgentQueueService::launched(&tasks_dir, &entry);
        }
        // Stopped outside the lock: listing the processes is slow. A runner
        // its thread already reaped is left alone, its pid may be reused.
        if let Some(child) = process
            && let Ok(mut child) = child.lock()
            && matches!(child.try_wait(), Ok(None))
        {
            terminate_child(&mut child);
        }
        flush_event_log();

        if cancelled && was_pending {
            finalize_cancelled_job(id);
            process_pending_queue();
        }
        Ok(Some((job, cancelled)))
    }

    pub fn cancel_all_jobs() -> LoTaRResult<Vec<AgentJob>> {
        let ids = {
            let registry = JOB_REGISTRY.lock().map_err(|_| LoTaRError::ValidationError("Job registry unavailable".to_string()))?;
            registry
                .jobs
                .iter()
                .filter_map(|(id, state)| matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running).then_some(id.clone()))
                .collect::<Vec<_>>()
        };

        let mut cancelled = Vec::new();
        for id in ids {
            if let Some(job) = Self::cancel_job(&id)? {
                cancelled.push(job);
            }
        }

        Ok(cancelled)
    }

    /// Cancel the jobs of these tasks folders that wait in their queue files
    /// or run in any process, and every job of this process. Returns how many
    /// it cancelled and those with a job ID: an entry automation queued has none.
    pub fn cancel_all_jobs_in(tasks_dirs: &[std::path::PathBuf]) -> LoTaRResult<(usize, Vec<AgentJob>)> {
        // The queues first: a slot that frees starts their next job.
        let mut waiting = Vec::new();
        for tasks_dir in tasks_dirs {
            waiting.extend(AgentQueueService::take_waiting_jobs(tasks_dir)?.into_iter().map(|entry| (tasks_dir, entry)));
        }
        let mut jobs = Self::cancel_all_jobs()?;
        let mut count = jobs.len() + waiting.len();
        jobs.extend(waiting.into_iter().filter_map(|(tasks_dir, entry)| cancelled_entry_job(tasks_dir, entry)));
        let elsewhere: Vec<_> = tasks_dirs
            .iter()
            .flat_map(|tasks_dir| agent_active_jobs::list(tasks_dir).into_iter().map(move |job| (tasks_dir, job)))
            .filter(|(_, job)| job.owner_pid != std::process::id())
            .collect();
        // Ask all of them before waiting for each.
        for (tasks_dir, job) in &elsewhere {
            agent_active_jobs::request_cancel(tasks_dir, &job.job_id);
        }
        for (tasks_dir, job) in elsewhere {
            match Self::cancel_job_in(tasks_dir, &job.job_id) {
                Ok(Some(job)) => {
                    count += 1;
                    jobs.push(job);
                }
                // The request above ended it.
                Err(LoTaRError::JobEnded { status, .. }) if status == AgentJobStatus::Cancelled.as_str() => {
                    count += 1;
                    jobs.extend(saved_job(tasks_dir, &job.job_id).map(|saved| saved_job_dto(&saved, false)));
                }
                Ok(None) | Err(LoTaRError::JobEnded { .. }) => {}
                Err(err) => return Err(err),
            }
        }
        Ok((count, jobs))
    }

    /// Cancel every job of this process and wait (up to `timeout`) until
    /// they are finalized: cancelled status, job_cancelled automation,
    /// worktree handling. For processes that are about to exit.
    pub fn shutdown_jobs(timeout: Duration) {
        let had_jobs = Self::cancel_all_jobs().is_ok_and(|jobs| !jobs.is_empty());
        if !had_jobs {
            return;
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let stats = Self::queue_stats();
            if stats.running == 0 && stats.queued == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    /// The one upgrade reaction for long-running commands (`lotar mcp`, `lotar
    /// serve --exit-on-upgrade`): once the binary is replaced, let the merges
    /// whose checks run finish (DEV-2523), finish the open
    /// requests, hand the agent jobs to the next lotar process
    /// ([`Self::finish_for_exit`]) and exit with status 0, so whatever started
    /// this process runs the new version. The note goes to stderr; stdout may
    /// carry a protocol.
    /// Returns false when there is nothing to watch.
    pub fn exit_when_binary_replaced() -> bool {
        crate::utils::binary_watch::spawn_watcher(|| {
            eprintln!("The lotar binary changed; exiting so the new version can start");
            upgrade_wait::wait_for_merge_checks(upgrade_wait::limit());
            Self::finish_for_exit("exits for an upgrade");
            std::process::exit(0);
        })
    }

    /// `lotar serve`'s reaction to SIGTERM, SIGINT and SIGHUP (a service
    /// manager's stop, Ctrl-C, a closed terminal): finish the open requests and
    /// hand the agent jobs to the next lotar process as an upgrade exit does,
    /// then die of the signal as before. Without it, a job the server held for
    /// a free slot was lost with the process, with no log and no note
    /// (DEV-1454). The hand-back
    /// waits for the agent queue's lock, which took minutes under load
    /// (DEV-1316), so a second stop signal ends the process at once
    /// (DEV-1455).
    pub fn hand_jobs_back_on_termination() {
        #[cfg(unix)]
        {
            static SIGNALLED: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
            const SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];
            extern "C" fn on_signal(signal: libc::c_int) {
                SIGNALLED.store(signal, std::sync::atomic::Ordering::SeqCst);
                for signal in SIGNALS {
                    // SAFETY: signal() is async-signal-safe; the default action lets the next signal end the process.
                    unsafe { libc::signal(signal, libc::SIG_DFL) };
                }
            }
            for signal in SIGNALS {
                let handler: extern "C" fn(libc::c_int) = on_signal;
                // SAFETY: the handler only stores to an atomic and calls signal(), both async-signal-safe.
                unsafe { libc::signal(signal, handler as libc::sighandler_t) };
            }
            thread::spawn(|| {
                let signal = loop {
                    let signal = SIGNALLED.load(std::sync::atomic::Ordering::SeqCst);
                    if signal != 0 {
                        break signal;
                    }
                    thread::sleep(Duration::from_millis(100));
                };
                eprintln!(
                    "lotar got signal {signal}; finishing its open requests and handing its agent jobs to the next lotar process (send it again to stop at once)"
                );
                Self::finish_for_exit(&format!("stops on signal {signal}"));
                // SAFETY: the handler restored the default action; raising the
                // signal again ends the process as it did without the handler.
                unsafe { libc::raise(signal) };
            });
        }
    }

    /// Everything an exit leaves in order: the web server takes no more
    /// connections and answers the requests it has, within
    /// [`open_requests::FINISH_LIMIT`] (DEV-2208). The jobs go first, so
    /// a slow request doesn't cost them when a service manager runs out of
    /// patience, and once more for those the last requests' rules started.
    fn finish_for_exit(why: &str) {
        open_requests::stop_accepting();
        Self::leave_jobs_for_exit(why);
        let unfinished = open_requests::finish();
        if unfinished > 0 {
            eprintln!(
                "lotar {why} with {unfinished} unfinished request{} after {} seconds",
                if unfinished == 1 { "" } else { "s" },
                open_requests::FINISH_LIMIT.as_secs()
            );
        }
        Self::leave_jobs_for_exit(why);
    }

    /// Before this process exits (`why`, as in "lotar (pid 1) exits for an
    /// upgrade"): started jobs keep running for the next lotar process to
    /// take over as orphans (DEV-378), which follows a `t3` thread's run and
    /// resumes other sessions, instead of being cancelled: a release job runs
    /// the `brew upgrade` that triggers an upgrade exit (DEV-1318). A job
    /// waiting in this process's queue that came from the agent queue stays
    /// there (DEV-964); one that only this process held, such as an
    /// automation's start in `lotar serve`, goes to the agent queue, which
    /// the next worker or server runs (DEV-1454), as does one started from now
    /// on (DEV-2296). One the agent queue
    /// refuses is cancelled, so its `job_cancelled` rules still run. A second
    /// call adds no second note to a job.
    pub fn leave_jobs_for_exit(why: &str) {
        let (unqueued, started) = {
            let Ok(mut registry) = JOB_REGISTRY.lock() else {
                return;
            };
            registry.exiting = true;
            let waiting: Vec<(String, bool)> = registry.pending_queue.iter().map(|pending| (pending.job_id.clone(), pending.queued_as.for_assignee)).collect();
            // Out of this process's queue first, so no freed slot starts it meanwhile.
            let mut unqueued = Vec::new();
            for (id, for_assignee) in &waiting {
                let Some(entry) = registry.jobs.get(id).filter(|state| state.queue_entry.is_none()).and_then(|state| {
                    let request = state.unrouted_request.clone().or_else(|| state.request.clone())?;
                    let mut entry = AgentQueueEntry::retry_of(&request, state.commit_retry.clone(), state.carried_outcome.clone());
                    entry.ticket_id.clone_from(&state.record.ticket_id);
                    entry.for_assignee = *for_assignee;
                    entry.queued_at = state.record.queued_at.clone().unwrap_or_else(|| state.record.created_at.clone());
                    Some(entry)
                }) else {
                    continue;
                };
                if let Some(index) = registry.pending_queue.iter().position(|pending| &pending.job_id == id)
                    && let Some(job) = registry.pending_queue.remove(index)
                {
                    unqueued.push((job, entry));
                }
            }
            let started = registry
                .jobs
                .iter()
                .filter(|(id, state)| state.record.status == AgentJobStatus::Running && !waiting.iter().any(|(waiting, _)| waiting == *id))
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            (unqueued, started)
        };
        for (job, entry) in unqueued {
            crate::services::agent_active_jobs::unregister_queued(&job.tasks_dir, &job.job_id);
            match AgentQueueService::hand_back(&job.tasks_dir, entry) {
                Ok(_) => eprintln!("Agent job {} on {} went back to the agent queue", job.job_id, job.ticket_id),
                Err(err) => {
                    eprintln!("Cannot put agent job {} on {} back in the agent queue: {err}", job.job_id, job.ticket_id);
                    let id = job.job_id.clone();
                    if let Ok(mut registry) = JOB_REGISTRY.lock() {
                        registry.pending_queue.push_back(job);
                    }
                    let _ = Self::cancel_job(&id);
                }
            }
        }
        let note = format!("lotar (pid {}) {why}; the next lotar process takes this job over.", std::process::id());
        for id in &started {
            update_job(id, |state| {
                if !state.events.iter().any(|event| event.message.as_deref() == Some(note.as_str())) {
                    record_and_emit(state, "agent_job_progress", Some(note.clone()));
                }
            });
        }
        flush_event_log();
    }

    pub fn events_for(id: &str) -> Vec<AgentJobEvent> {
        if let Ok(registry) = JOB_REGISTRY.lock()
            && let Some(state) = registry.jobs.get(id)
        {
            return state.events.clone();
        }
        Vec::new()
    }

    /// Queue a message as the next turn of the job's session; the job ends after it.
    pub fn send_message(id: &str, message: &str) -> LoTaRResult<AgentJob> {
        let message = message_text(message)?;
        let session = Self::running_session(id)?;
        block_on(session.send(message.to_string())).map_err(|err| LoTaRError::ValidationError(format!("Could not send the message: {err}")))?;
        get_job_dto(id).ok_or_else(|| LoTaRError::ValidationError("Job not found".to_string()))
    }

    /// [`Self::send_message`] for a job of the tasks folder, whichever process runs it (DEV-2175).
    pub fn send_message_in(tasks_dir: &std::path::Path, id: &str, message: &str) -> LoTaRResult<AgentJob> {
        let Some(record) = running_elsewhere(tasks_dir, id) else {
            Self::refuse_ended_or_queued(tasks_dir, id)?;
            return Self::send_message(id, message);
        };
        let prompt = message_text(message)?.to_string();
        ask_session(session_of(&record)?, &Request::Send { prompt })
            .map_err(|err| LoTaRError::ValidationError(format!("Could not send the message: {err}")))?;
        Self::known_job(tasks_dir, id)
    }

    /// Answer the job's open question (a permission request) with one of its options.
    pub fn answer_question(id: &str, request: &str, option: &str) -> LoTaRResult<AgentJob> {
        let session = Self::running_session(id)?;
        check_answer(get_job_dto(id).and_then(|job| job.question), request, option)?;
        block_on(session.answer(request.to_string(), option.to_string())).map_err(|err| LoTaRError::ValidationError(format!("Could not answer: {err}")))?;
        get_job_dto(id).ok_or_else(|| LoTaRError::ValidationError("Job not found".to_string()))
    }

    /// [`Self::answer_question`] for a job of the tasks folder, whichever process runs it (DEV-2175).
    pub fn answer_question_in(tasks_dir: &std::path::Path, id: &str, request: &str, option: &str) -> LoTaRResult<AgentJob> {
        let Some(record) = running_elsewhere(tasks_dir, id) else {
            Self::refuse_ended_or_queued(tasks_dir, id)?;
            return Self::answer_question(id, request, option);
        };
        let session = session_of(&record)?;
        check_answer(Self::known_job(tasks_dir, id)?.question, request, option)?;
        ask_session(session, &Request::Answer { request: request.to_string(), option: option.to_string() })
            .map_err(|err| LoTaRError::ValidationError(format!("Could not answer: {err}")))?;
        Self::known_job(tasks_dir, id)
    }

    /// Whether this process, a job log, the queue or another process knows the job.
    pub fn knows_job_in(tasks_dir: &std::path::Path, id: &str) -> bool {
        Self::job_with_events_in(tasks_dir, id).is_some() || agent_active_jobs::queued_elsewhere(tasks_dir).iter().any(|job| job.job_id == id)
    }

    fn known_job(tasks_dir: &std::path::Path, id: &str) -> LoTaRResult<AgentJob> {
        Self::job_with_events_in(tasks_dir, id).map(|(job, _)| job).ok_or_else(|| LoTaRError::ValidationError("Job not found".to_string()))
    }

    /// An error for a job this process doesn't hold and no process runs, but the folder knows: it ended or is queued.
    fn refuse_ended_or_queued(tasks_dir: &std::path::Path, id: &str) -> LoTaRResult<()> {
        if get_job_dto(id).is_none() && Self::knows_job_in(tasks_dir, id) {
            return Err(LoTaRError::ValidationError("Job is not running".to_string()));
        }
        Ok(())
    }

    pub(super) fn running_session(id: &str) -> LoTaRResult<harnessmux::Session> {
        let registry = JOB_REGISTRY.lock().map_err(|_| LoTaRError::ValidationError("Job registry unavailable".to_string()))?;
        let state = registry.jobs.get(id).ok_or_else(|| LoTaRError::ValidationError("Job not found".to_string()))?;
        if state.record.status != AgentJobStatus::Running {
            return Err(LoTaRError::ValidationError("Job is not running".to_string()));
        }
        match state.runtime.as_ref() {
            Some(AgentJobRuntime::Session(session)) => Ok(session.clone()),
            Some(AgentJobRuntime::Process(_)) => Err(takes_no_messages()),
            None => Err(accepts_no_messages()),
        }
    }
}

fn takes_no_messages() -> LoTaRError {
    LoTaRError::ValidationError("The command runner does not take messages".to_string())
}

fn accepts_no_messages() -> LoTaRError {
    LoTaRError::ValidationError("Job is not accepting messages".to_string())
}

fn message_text(message: &str) -> LoTaRResult<&str> {
    let text = message.trim();
    if text.is_empty() { Err(LoTaRError::ValidationError("Message cannot be empty".to_string())) } else { Ok(text) }
}

/// Whether `option` answers the job's open question `request`.
fn check_answer(open: Option<crate::api_types::AgentJobQuestion>, request: &str, option: &str) -> LoTaRResult<()> {
    let Some(question) = open.filter(|question| question.request == request) else {
        return Err(LoTaRError::ValidationError("The job has no open question with this request id".to_string()));
    };
    if !question.options.iter().any(|choice| choice.id == option) {
        let ids = question.options.iter().map(|choice| choice.id.as_str()).collect::<Vec<_>>().join(", ");
        return Err(LoTaRError::ValidationError(format!("Unknown option '{option}'; use one of: {ids}")));
    }
    Ok(())
}

/// The record of a job another live process runs.
fn running_elsewhere(tasks_dir: &std::path::Path, id: &str) -> Option<ActiveJob> {
    agent_active_jobs::find(tasks_dir, id).filter(|job| job.owner_pid != std::process::id())
}

/// The session of a job another process runs, as [`AgentJobService::running_session`] for this process's jobs.
fn session_of(job: &ActiveJob) -> LoTaRResult<&str> {
    if job.runner == AgentRunnerKind::Command.as_str() {
        return Err(takes_no_messages());
    }
    job.session_id.as_deref().ok_or_else(accepts_no_messages)
}

impl AgentJobService {
    /// Whether a queued job for the ticket would start as a merge job: its
    /// profile is `merge` or its ticket is in a merging state.
    pub fn starts_as_merge_job(tasks_dir: &std::path::Path, ticket_id: &str, agent_profile: Option<&str>) -> bool {
        // Another profile's job is its own kind: no ticket to read (the queue worker asks each round).
        if agent_profile.is_some_and(|profile| !profile.trim().is_empty()) {
            return is_merge_profile(agent_profile);
        }
        Storage::try_open(tasks_dir)
            .and_then(|storage| TaskService::get(&storage, ticket_id, None).ok())
            .is_some_and(|task| is_merge_job_candidate(tasks_dir, &task, None))
    }

    /// Whether a merge job of `ticket_id` waits for the machine's check lock
    /// before it starts: not where its project's `agent.merge.ci` runs the
    /// checks on GitHub Actions (DEV-1079), so several merges check at once.
    /// A local check in its round still takes the lock inside the job. Nor
    /// does one an earlier merge's run checked with it (DEV-2243).
    pub fn merge_takes_check_lock(tasks_dir: &std::path::Path, ticket_id: &str) -> bool {
        crate::services::check_gate::gate().gates_merges()
            && merge_agent_takes_check_lock(merge_settings(tasks_dir, ticket_id).as_ref())
            && !Self::merge_checked_in_group(tasks_dir, ticket_id)
    }

    /// Whether a merge of `ticket_id` that started now would land on the run
    /// that checked it with an earlier merge (DEV-2243).
    pub fn merge_checked_in_group(tasks_dir: &std::path::Path, ticket_id: &str) -> bool {
        merge::checked_in_group(tasks_dir, ticket_id)
    }

    /// Whether a merge job of the ticket waits for this machine's check lock
    /// also when its agent runs on an agent host: lotar's own merge runs
    /// its checks here first (DEV-1137, see [`lotar_merge_checks_here`]).
    pub fn merge_checks_here_first(tasks_dir: &std::path::Path, ticket_id: &str) -> bool {
        lotar_merge_checks_here(merge_settings(tasks_dir, ticket_id).as_ref())
    }

    /// Run `command` under `cores` of the machine's check lock (`lotar agent
    /// check-lock`, DEV-1077, DEV-1078); unset: the share the current
    /// folder's `.tasks/config.yml` sets in `agent.merge.check_cores`
    /// (DEV-1223), else all of it. Wait in line for it, run the command
    /// with `LOTAR_CHECK_LOCK_HELD=1` and free the lock when it ends. The
    /// wait goes to stderr. The command's exit code, or why it couldn't
    /// start.
    pub fn run_in_check_lock(command: &[String], cores: Option<usize>) -> AgentResult<i32> {
        let cores = cores.or_else(|| std::env::current_dir().ok().and_then(|dir| repository_check_cores(&dir)));
        // No panic when stderr went with a closed terminal (SIGHUP, DEV-1188).
        crate::services::check_gate::gate().run_command(command, cores, &|line| {
            let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("{line}\n").as_bytes());
        })
    }

    /// Who holds the machine's check lock now, for the Agents page (DEV-1326).
    pub fn check_lock_holder() -> Option<crate::api_types::AgentCheckLock> {
        crate::services::check_gate::gate().held().map(|(held_by, next)| crate::api_types::AgentCheckLock { held_by, next })
    }

    /// Why a merge job of `tasks_dir` that started now would wait for the
    /// machine's check lock (DEV-1076), `None` when it would take it at
    /// once. Its entry waits in the queue meanwhile, holding no slot. A
    /// merge job of the tasks folder that runs on this machine goes first, as
    /// it takes the lock between its rebase and its checks; then the lock's
    /// holder and the runs ahead of it in its line (DEV-1053). `named` asks
    /// the holder its name. `join`: once only the lock holds it, the queue
    /// worker keeps the merge's place in that line, made the first time and
    /// touched while it waits, so runs that start waiting later go after it;
    /// its job takes it over (DEV-1192). A merge whose checks run on GitHub Actions doesn't ask:
    /// see [`Self::merge_takes_check_lock`].
    pub fn merge_waits_for_check_lock(tasks_dir: &std::path::Path, ticket_id: &str, named: bool, join: bool) -> Option<String> {
        // Before it joins the line: a queued merge's file kept fresh while
        // the running merge rebases and installs would go ahead of that
        // merge's own checks (DEV-1192).
        Self::waits_for_folders_merge(tasks_dir).or_else(|| Self::waits_in_check_lock_line(tasks_dir, ticket_id, named, join))
    }

    /// [`Self::merge_waits_for_check_lock`]'s wait for a merge job of the
    /// tasks folder that runs on this machine.
    pub(crate) fn waits_for_folders_merge(tasks_dir: &std::path::Path) -> Option<String> {
        if !crate::services::check_gate::gate().gates_merges() {
            return None;
        }
        let job = crate::services::agent_active_jobs::list(tasks_dir).into_iter().find(|job| takes_over_as_merge_job(job) && job.host.is_none())?;
        Some(format!("waiting for the merge job {} of {} to end: one merge at a time takes the machine's check lock", job.job_id, job.ticket_id))
    }

    /// [`Self::merge_waits_for_check_lock`]'s wait for the lock's holder and
    /// the runs ahead in its line, whatever their repository.
    pub(crate) fn waits_in_check_lock_line(tasks_dir: &std::path::Path, ticket_id: &str, named: bool, join: bool) -> Option<String> {
        if !crate::services::check_gate::gate().gates_merges() {
            return None;
        }
        let cores = merge_settings(tasks_dir, ticket_id).and_then(|merge| merge.check_cores);
        crate::services::check_gate::gate().waits(ticket_id, cores, named, join)
    }
}

/// Why lotar starts no agent job on `task`, whatever the automation rules
/// say (DEV-1060): an Epic groups child tickets; it is planned, not worked.
pub(crate) fn epic_refuses_job(task: &crate::api_types::TaskDTO) -> Option<String> {
    task.task_type.is_epic().then(|| format!("{} is an Epic: it groups child tickets, and lotar starts no agent job for it.", task.id))
}

/// The tag a blocking review sets; a rework removes it.
pub(super) const REVIEW_BLOCKED_TAG: &str = "review-blocked";

/// Why a merge job (profile `merge`, or no profile on a ticket in a merging state) can't start
/// (DEV-566): its ticket carries a blocking review that no rework has
/// answered yet.
pub(crate) fn review_blocks_merge(tasks_dir: &std::path::Path, task: &crate::api_types::TaskDTO, agent_profile: Option<&str>) -> Option<String> {
    let blocked = task.tags.iter().any(|tag| tag.trim().eq_ignore_ascii_case(REVIEW_BLOCKED_TAG)) && is_merge_job_candidate(tasks_dir, task, agent_profile);
    let job = agent_profile.map(|profile| format!("@{}", profile.trim().trim_start_matches('@'))).unwrap_or_else(|| "merge".to_string());
    blocked.then(|| format!("The {job} job didn't start: {} carries tag {REVIEW_BLOCKED_TAG}, and no rework has removed it.", task.id))
}

pub(crate) fn is_merge_profile(agent_profile: Option<&str>) -> bool {
    agent_profile.is_some_and(|profile| profile.trim().eq_ignore_ascii_case("merge"))
}

/// A taken-over job is a merge job when it started as one (DEV-544): the
/// ticket's status now may be the next phase's. A record of an older build
/// has only its profile to tell.
pub(super) fn takes_over_as_merge_job(job: &crate::services::agent_active_jobs::ActiveJob) -> bool {
    job.merge || is_merge_profile(job.agent.as_deref())
}

/// The branch a taken-over job works on: its log's, else for a merge job
/// the ticket's. lotar's own merge writes the log before the worktree is
/// known, and a merge job without a branch would end Done unmerged (DEV-793).
pub(super) fn takeover_branch(
    header: Option<&crate::services::agent_log_service::JobLogHeader>,
    is_merge_job: bool,
    ticket_id: &str,
    config: &ResolvedConfig,
) -> Option<String> {
    header
        .and_then(|header| header.worktree_branch.clone())
        .or_else(|| is_merge_job.then(|| build_worktree_branch(&config.agent().agent_worktree.branch_prefix, &sanitize_worktree_token(ticket_id))))
}

/// Whether the job goes on with one that was paused (DEV-604, DEV-833).
fn is_paused_retry(state: &AgentJobState) -> bool {
    state.commit_retry.is_some() || state.carried_outcome.is_some() || state.after_limit
}
