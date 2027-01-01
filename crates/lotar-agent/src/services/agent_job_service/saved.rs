//! Saved and queued jobs read back from the job logs, and ticket cost totals.

use super::*;
use crate::config::AgentConfigExt;

pub(super) fn queued_entry_job(tasks_dir: &std::path::Path, entry: AgentQueueEntry, waits_for: Option<String>) -> Option<AgentJob> {
    let req = entry.request();
    let project = crate::storage::TaskId::parse(&req.ticket_id).ok()?.project;
    let config = crate::config::resolution::config_for_project(tasks_dir, Some(&project)).ok()?;
    let profile = resolve_profile(&config, &req).ok()?;
    Some(queued_job(entry.job_id?, req, profile, entry.queued_at, waits_for))
}

/// The job of an entry that was cancelled in the queue.
pub(super) fn cancelled_entry_job(tasks_dir: &std::path::Path, entry: AgentQueueEntry) -> Option<AgentJob> {
    let mut job = queued_entry_job(tasks_dir, entry, None)?;
    job.status = AgentJobStatus::Cancelled.as_str().to_string();
    job.finished_at = Some(time::now_rfc3339());
    Some(job)
}

pub(super) fn job_project(ticket_id: &str) -> Option<String> {
    crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project)
}

pub(super) fn queued_job(id: String, req: AgentJobCreateRequest, profile: AgentProfileDetail, queued_at: String, waits_for: Option<String>) -> AgentJob {
    AgentJob {
        id,
        project: job_project(&req.ticket_id),
        ticket_id: req.ticket_id,
        runner: profile.runner,
        agent: req.agent,
        status: AgentJobStatus::Queued.as_str().to_string(),
        created_at: queued_at.clone(),
        orphaned_since: None,
        stalled_since: None,
        last_message_at: None,
        queued_at: Some(queued_at),
        started_at: None,
        finished_at: None,
        exit_code: None,
        last_message: waits_for,
        summary: None,
        session_id: None,
        worktree_path: None,
        worktree_branch: None,
        model: profile.model,
        effort: profile.effort,
        usage: None,
        question: None,
        host: None,
        texts_at: None,
    }
}

impl AgentJobRecord {
    pub(super) fn price_usage(&mut self, config: &ResolvedConfig) {
        if self.incomplete_token_usage {
            return;
        }
        if let Some(usage) = self.usage.as_mut() {
            usage.list_price_cost_usd = (|| {
                let price = config.agent().agent_model_prices.get(self.model.as_deref()?)?;
                let read = usage.cached_input_tokens?;
                let written = usage.cache_write_tokens?;
                let input = usage.input_tokens?.checked_sub(read)?.checked_sub(written)?;
                price.cost(input, read, written, usage.output_tokens?)
            })();
        }
    }

    pub(super) fn round_kind(&self) -> &'static str {
        if self.is_merge_job { "merge" } else { round_kind(self.agent_profile.as_deref()) }
    }

    /// A fix or research job (profile `research` or `research-<…>`) writes
    /// the work a review checks, so its provider is the ticket's author
    /// (DEV-1368, DEV-1462).
    pub(super) fn records_author(&self) -> bool {
        self.round_kind() == "fix" || (!self.is_merge_job && self.agent_profile.as_deref().unwrap_or_default().split('-').next() == Some("research"))
    }

    pub(super) fn log_status(&self) -> crate::services::agent_log_service::JobStatusLine {
        crate::services::agent_log_service::JobStatusLine {
            status: self.status.as_str().to_string(),
            at: self.finished_at.clone().unwrap_or_else(time::now_rfc3339),
            exit_code: self.exit_code,
            summary: self.summary.clone(),
            usage: self.usage.clone(),
            round_kind: Some(self.round_kind().to_string()),
            session_id: self.session_id.clone(),
            worktree_path: self.worktree_path.clone(),
            worktree_branch: self.worktree_branch.clone(),
            ticket_commit: None,
            agent_session: None,
            resumes_at: None,
        }
    }

    pub(super) fn to_dto(&self) -> AgentJob {
        AgentJob {
            id: self.id.clone(),
            project: job_project(&self.ticket_id),
            ticket_id: self.ticket_id.clone(),
            runner: self.runner.clone(),
            agent: self.agent_profile.clone(),
            status: self.status.as_str().to_string(),
            created_at: self.created_at.clone(),
            orphaned_since: None,
            stalled_since: self.stalled_since.clone().filter(|_| matches!(self.status, AgentJobStatus::Running | AgentJobStatus::Failed)),
            queued_at: self.queued_at.clone(),
            started_at: self.started_at.clone(),
            finished_at: self.finished_at.clone(),
            exit_code: self.exit_code,
            last_message: self.last_message.clone(),
            last_message_at: self.last_message_at.clone(),
            summary: self.summary.clone(),
            session_id: self.session_id.clone(),
            worktree_path: self.worktree_path.clone(),
            worktree_branch: self.worktree_branch.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            usage: self.usage.clone(),
            question: self.question.clone(),
            host: job_host(&self.id),
            texts_at: None,
        }
    }

    pub(super) fn to_dto_with_cancelled(&self, cancelled: bool) -> AgentJob {
        let mut dto = self.to_dto();
        if cancelled && dto.status != AgentJobStatus::Cancelled.as_str() {
            dto.status = AgentJobStatus::Cancelled.as_str().to_string();
            dto.stalled_since = None;
        }
        dto
    }
}

/// Automation's variant profiles (e.g. review-after-claude) count toward their round.
pub fn round_kind(profile: Option<&str>) -> &'static str {
    profile.and_then(crate::services::profile_kind::ProfileKind::of).map_or("other", crate::services::profile_kind::ProfileKind::as_str)
}

#[derive(Default, serde::Serialize)]
pub struct AgentCostTotal {
    pub(super) job_count: usize,
    pub(super) priced_job_count: usize,
    pub(super) list_price_cost_usd: Option<f64>,
    /// The tokens the jobs reported, `None` when none did; the input is the whole prompt.
    pub(super) input_tokens: Option<u64>,
    pub(super) cached_input_tokens: Option<u64>,
    pub(super) cache_write_tokens: Option<u64>,
    pub(super) output_tokens: Option<u64>,
}

impl AgentCostTotal {
    pub(super) fn add(&mut self, record: &crate::services::agent_usage_history::UsageRecord) {
        self.job_count += 1;
        if let Some(price) = record.list_price_cost_usd {
            self.priced_job_count += 1;
            self.list_price_cost_usd = Some(self.list_price_cost_usd.unwrap_or_default() + price);
        }
        for (sum, tokens) in [
            (&mut self.input_tokens, record.input_tokens),
            (&mut self.cached_input_tokens, record.cached_input_tokens),
            (&mut self.cache_write_tokens, record.cache_write_tokens),
            (&mut self.output_tokens, record.output_tokens),
        ] {
            if let Some(tokens) = tokens {
                *sum = Some(sum.unwrap_or(0) + tokens);
            }
        }
    }
}

#[derive(Default, serde::Serialize)]
pub struct TicketAgentCost {
    #[serde(flatten)]
    pub(super) total: AgentCostTotal,
    pub(super) by_kind: std::collections::BTreeMap<String, AgentCostTotal>,
}

/// Sum the ticket's ended jobs from the usage history (DEV-1293), so the total outlives the job logs, including
/// jobs under its earlier IDs after moves.
pub fn ticket_agent_cost(tasks_dir: &std::path::Path, task: &crate::api_types::TaskDTO) -> TicketAgentCost {
    let mut cost = TicketAgentCost::default();
    let ids: Vec<&str> = std::iter::once(task.id.as_str()).chain(task.moved_from.iter().map(String::as_str)).collect();
    for record in crate::services::agent_usage_history::records_in(tasks_dir) {
        if !ids.iter().any(|id| crate::storage::identity::aliases_match(&record.ticket_id, id)) {
            continue;
        }
        cost.total.add(&record);
        cost.by_kind.entry(record.round_kind.clone()).or_default().add(&record);
    }
    cost
}

pub(super) fn job_record(id: &str) -> Option<AgentJobRecord> {
    JOB_REGISTRY.lock().ok()?.jobs.get(id).map(|state| state.record.clone())
}

pub(super) fn get_job_dto(id: &str) -> Option<AgentJob> {
    let registry = JOB_REGISTRY.lock().ok()?;
    registry.jobs.get(id).map(|state| state.record.to_dto())
}

pub(super) fn in_folder(record_root: &std::path::Path, canonical_root: &std::path::Path) -> bool {
    record_root == canonical_root || record_root.canonicalize().is_ok_and(|root| root == canonical_root)
}

/// The log folders the tasks directory's projects write to (`agent_logs_dir` can differ per project).
pub fn job_log_dirs(tasks_dir: &std::path::Path) -> Vec<String> {
    let mut projects = vec![None];
    projects.extend(crate::utils::filesystem::list_visible_subdirs(tasks_dir).into_iter().map(|(prefix, _)| Some(prefix)));
    let mut dirs: Vec<String> = Vec::new();
    for project in projects {
        let configured =
            crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok().and_then(|config| config.agent().agent_logs_dir.clone());
        if let Some(dir) = crate::services::agent_log_service::effective_logs_dir(tasks_dir, configured.as_deref())
            && !dirs.contains(&dir)
        {
            dirs.push(dir);
        }
    }
    dirs
}

pub fn workspace_root_of(tasks_dir: &std::path::Path) -> std::path::PathBuf {
    tasks_dir.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| tasks_dir.to_path_buf())
}

/// Every saved job with all its events, read from disk on each call. Callers
/// that need only headers and status lines use [`saved_job_summaries`]: the
/// server's 30 s loop read every log in full this way, a third of a core and
/// gigabytes at peak on a host with 360 MB of logs (DEV-1340).
pub(super) fn saved_jobs(tasks_dir: &std::path::Path) -> Vec<Arc<crate::services::agent_log_service::SavedJob>> {
    let root = workspace_root_of(tasks_dir);
    let jobs: Vec<_> = job_log_dirs(tasks_dir).iter().flat_map(|dir| AgentLogService::load_jobs(&root, dir)).map(Arc::new).collect();
    for backend in thread_backends() {
        backend.route_saved(tasks_dir, &jobs);
    }
    jobs
}

/// [`saved_jobs`] with only the events a job list reads, cached per log (DEV-962).
pub fn saved_job_summaries(tasks_dir: &std::path::Path) -> Vec<Arc<crate::services::agent_log_service::SavedJob>> {
    let root = workspace_root_of(tasks_dir);
    let jobs: Vec<_> = job_log_dirs(tasks_dir).iter().flat_map(|dir| AgentLogService::load_job_summaries(&root, dir)).collect();
    for backend in thread_backends() {
        backend.route_saved(tasks_dir, &jobs);
    }
    jobs
}

/// [`saved_job_summaries`] of the jobs `ids` names, without a look at the other logs (DEV-1611).
pub(super) fn saved_summaries_of<'a>(
    tasks_dir: &std::path::Path,
    ids: impl Iterator<Item = &'a str>,
) -> Vec<Arc<crate::services::agent_log_service::SavedJob>> {
    let mut ids = ids.peekable();
    if ids.peek().is_none() {
        return Vec::new();
    }
    let root = workspace_root_of(tasks_dir);
    let dirs = job_log_dirs(tasks_dir);
    let jobs: Vec<_> = ids.filter_map(|id| dirs.iter().find_map(|dir| AgentLogService::load_job_summary(&root, dir, id))).collect();
    for backend in thread_backends() {
        backend.route_saved(tasks_dir, &jobs);
    }
    jobs
}

pub fn saved_job(tasks_dir: &std::path::Path, id: &str) -> Option<crate::services::agent_log_service::SavedJob> {
    let root = workspace_root_of(tasks_dir);
    job_log_dirs(tasks_dir).iter().find_map(|dir| AgentLogService::load_job(&root, dir, id).ok().flatten())
}

/// A log's events with the sequence the live stream gave them; events of logs from before DEV-518 count by line.
pub fn saved_events(saved: &crate::services::agent_log_service::SavedJob) -> Vec<AgentJobEvent> {
    saved
        .events
        .iter()
        .zip(1u64..)
        .map(|(entry, line)| AgentJobEvent {
            kind: entry.kind.clone(),
            sequence: entry.sequence.unwrap_or(line),
            at: entry.at.clone(),
            message: entry.message.clone(),
            tool: entry.tool.as_deref().cloned(),
            plan: entry.plan.clone(),
            transcript: entry.transcript.as_deref().cloned(),
        })
        .collect()
}

/// The job's log and the events this process holds, one per sequence (DEV-518): the log has every event since
/// it was opened, memory only the last [`EVENT_LOG_LIMIT`], including any from before the log was opened.
pub(super) fn merged_thread(saved: Option<&crate::services::agent_log_service::SavedJob>, held: Vec<AgentJobEvent>) -> Vec<AgentJobEvent> {
    let mut by_sequence: std::collections::BTreeMap<u64, AgentJobEvent> =
        saved.map(saved_events).unwrap_or_default().into_iter().map(|event| (event.sequence, event)).collect();
    by_sequence.extend(held.into_iter().map(|event| (event.sequence, event)));
    by_sequence.into_values().collect()
}

/// How often a logged job was built in full, for tests of what builds them (DEV-2566).
#[cfg(any(test, feature = "test-support"))]
pub static SAVED_JOB_BUILDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A job of a list. One whose log no record names any more stays the cached log: a list filters and counts every job
/// that ever ran and shows a page of them, so only the page is built in full (DEV-2566).
#[derive(Debug, Clone)]
pub enum ListedJob {
    Built(Box<AgentJob>),
    Logged(Arc<crate::services::agent_log_service::SavedJob>),
}

impl From<AgentJob> for ListedJob {
    fn from(job: AgentJob) -> Self {
        Self::Built(Box::new(job))
    }
}

impl ListedJob {
    /// The whole job, as [`AgentJobService::folder_jobs`] lists it.
    pub fn into_job(self) -> AgentJob {
        match self {
            Self::Built(job) => *job,
            Self::Logged(saved) => logged_job_snapshot(&saved, None),
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Built(job) => &job.id,
            Self::Logged(saved) => &saved.header.job_id,
        }
    }

    pub fn ticket_id(&self) -> &str {
        match self {
            Self::Built(job) => &job.ticket_id,
            Self::Logged(saved) => &saved.header.ticket_id,
        }
    }

    pub fn project(&self) -> Option<&str> {
        match self {
            Self::Built(job) => job.project.as_deref(),
            Self::Logged(saved) => crate::storage::TaskId::project_of(&saved.header.ticket_id),
        }
    }

    pub fn agent(&self) -> Option<&str> {
        match self {
            Self::Built(job) => job.agent.as_deref(),
            Self::Logged(saved) => saved.header.agent_profile.as_deref(),
        }
    }

    pub fn status(&self) -> &str {
        match self {
            Self::Built(job) => &job.status,
            Self::Logged(saved) => logged_status(saved, false),
        }
    }

    pub fn created_at(&self) -> &str {
        match self {
            Self::Built(job) => &job.created_at,
            Self::Logged(saved) => &saved.header.created_at,
        }
    }

    pub fn model(&self) -> Option<&str> {
        match self {
            Self::Built(job) => job.model.as_deref(),
            Self::Logged(saved) => saved.header.model.as_deref(),
        }
    }

    /// The provider its usage names, else its runner.
    pub fn provider(&self) -> &str {
        let (usage, runner) = match self {
            Self::Built(job) => (job.usage.as_ref(), &job.runner),
            Self::Logged(saved) => (saved.status.as_ref().and_then(|status| status.usage.as_ref()), &saved.header.runner),
        };
        usage.and_then(|usage| usage.provider.as_deref()).unwrap_or(runner)
    }
}

/// The status of a logged job: its end's, else running or, without a live process, failed.
fn logged_status(saved: &crate::services::agent_log_service::SavedJob, running: bool) -> &str {
    let fallback = if running { AgentJobStatus::Running } else { AgentJobStatus::Failed };
    saved.status.as_ref().map_or(fallback.as_str(), |status| &status.status)
}

/// A logged job. One without an end in its log is running when a live process holds it, else it ended with
/// the process that ran it.
pub(super) fn saved_job_dto(saved: &crate::services::agent_log_service::SavedJob, running: bool) -> AgentJob {
    #[cfg(any(test, feature = "test-support"))]
    SAVED_JOB_BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let header = &saved.header;
    let status = saved.status.as_ref();
    let stalled_since = if status.is_none_or(|status| status.status == AgentJobStatus::Failed.as_str()) {
        saved
            .events
            .iter()
            .rev()
            .find(|entry| matches!(entry.kind.as_str(), "agent_job_stalled" | "agent_job_orphaned"))
            .filter(|entry| entry.kind == "agent_job_stalled")
            .map(|entry| entry.at.clone())
    } else {
        None
    };
    AgentJob {
        id: header.job_id.clone(),
        project: job_project(&header.ticket_id),
        ticket_id: header.ticket_id.clone(),
        runner: header.runner.clone(),
        agent: header.agent_profile.clone(),
        status: logged_status(saved, running).to_string(),
        created_at: header.created_at.clone(),
        orphaned_since: None,
        stalled_since,
        queued_at: header.queued_at.clone(),
        started_at: saved.events.iter().find(|entry| entry.kind == "agent_job_started").map(|entry| entry.at.clone()),
        finished_at: status.map(|status| status.at.clone()),
        exit_code: status.and_then(|status| status.exit_code),
        // Takeover and stall notes stay in the log only, as on the in-memory job and the live card (DEV-1022).
        last_message: last_message_entry(&saved.events).filter(|_| saved.texts_at.is_none()).and_then(|entry| entry.message.clone()),
        last_message_at: last_message_entry(&saved.events).map(|entry| entry.at.clone()),
        summary: status.filter(|_| saved.texts_at.is_none()).and_then(|status| status.summary.clone()),
        session_id: status.and_then(|status| status.session_id.clone()),
        worktree_path: status.and_then(|status| status.worktree_path.clone()).or_else(|| header.worktree_path.clone()),
        worktree_branch: status.and_then(|status| status.worktree_branch.clone()).or_else(|| header.worktree_branch.clone()),
        model: header.model.clone(),
        effort: header.effort.clone(),
        usage: status.and_then(|status| status.usage.clone()),
        question: logged_question(saved, running),
        host: header.host.clone(),
        texts_at: saved.texts_at.clone(),
    }
}

/// A final log status wins over any leftover registry record. With an unfinished log, only a confirmed
/// dead owner establishes an orphan, and the last entry is the latest time we knew it was still active.
pub(super) fn logged_job_snapshot(saved: &crate::services::agent_log_service::SavedJob, record: Option<&ActiveJob>) -> AgentJob {
    let running = record.is_some_and(agent_active_jobs::job_owner_alive);
    let mut job = saved_job_dto(saved, running);
    if let Some(record) = record.filter(|_| !running && saved.status.is_none()) {
        job.orphaned_since = Some(saved.events.last().map_or_else(|| record.started_at.clone(), |entry| entry.at.clone()));
        job.stalled_since = None;
    }
    job
}

/// Setup can stop before creating the log, and logging can be disabled. The registry still names the orphan.
pub(super) fn orphan_without_log(record: ActiveJob) -> Option<AgentJob> {
    (!agent_active_jobs::job_owner_alive(&record)).then(|| job_without_log(record))
}

/// A job only its record names: running while its owner lives, else an orphan.
pub(super) fn job_without_log(record: ActiveJob) -> AgentJob {
    let running = agent_active_jobs::job_owner_alive(&record);
    let status = if running { AgentJobStatus::Running } else { AgentJobStatus::Failed };
    let started_at = record.started_at;
    AgentJob {
        id: record.job_id,
        project: job_project(&record.ticket_id),
        ticket_id: record.ticket_id,
        runner: record.runner,
        agent: record.agent,
        status: status.as_str().to_string(),
        created_at: started_at.clone(),
        orphaned_since: (!running).then(|| started_at.clone()),
        started_at: (!record.in_setup).then_some(started_at),
        session_id: record.session_id,
        host: record.host,
        ..AgentJob::default()
    }
}

/// The question a logged job waits on (DEV-782): the one its last event names as open, while it runs without an end.
/// Logs from before DEV-2175 name none: their question has the event's message as its title and no options.
pub(super) fn logged_question(saved: &crate::services::agent_log_service::SavedJob, running: bool) -> Option<crate::api_types::AgentJobQuestion> {
    let last = saved.events.last().filter(|_| running && saved.status.is_none())?;
    last.question.as_deref().cloned().or_else(|| {
        (last.kind == "agent_job_question").then(|| crate::api_types::AgentJobQuestion {
            request: String::new(),
            title: last.message.clone().unwrap_or_default(),
            options: Vec::new(),
        })
    })
}

pub(super) fn job_context_for(id: &str) -> Option<AutomationJobContext> {
    let registry = JOB_REGISTRY.lock().ok()?;
    let state = registry.jobs.get(id)?;
    Some(AutomationJobContext {
        job_id: state.record.id.clone(),
        runner: state.record.runner.clone(),
        agent: state.record.agent_profile.clone(),
        worktree_path: state.record.worktree_path.clone(),
        worktree_branch: state.record.worktree_branch.clone(),
        usage: state.record.usage.clone(),
        assignee_at_start: recorded_assignee(state.assignee_at_start.clone()),
        error: state.record.summary.clone().filter(|_| matches!(state.record.status, AgentJobStatus::Failed | AgentJobStatus::Paused)),
        provider: Some(state.scope.provider.clone()).filter(|provider| !provider.is_empty()),
        pause: None,
    })
}

/// The saved event whose message the job list shows, and whose time it shows with it.
fn last_message_entry(events: &[crate::services::agent_log_service::JobLogEntry]) -> Option<&crate::services::agent_log_service::JobLogEntry> {
    events.iter().rev().find(|entry| entry.shows_as_last_message())
}
