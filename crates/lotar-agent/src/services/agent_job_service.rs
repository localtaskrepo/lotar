use crate::api_types::{AgentJob, AgentJobCreateRequest};
use crate::config::types::{AgentInstructionsConfig, AgentProfileDetail, AgentRunnerKind, AgentSession, ResolvedConfig};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::agent_active_jobs::{self, ActiveJob};
use crate::services::agent_context_service::{AgentContextService, build_assistant_message, build_user_message};
use crate::services::agent_log_service::AgentLogService;
use crate::services::agent_queue_service::{
    AgentQueueEntry, AgentQueueService, CarriedOutcome, CommitRetry, FallbackKeptOff, FallbackLimit, JobScope, PauseReason, QueuePause,
};
use crate::services::agent_runner::{block_on, build_command, harness_agent, session_name};
use crate::services::automation_service::{AutomationEvent, AutomationJobContext, AutomationService, build_lotar_env};
use crate::services::sprint_metrics::determine_done_statuses_from_config;
use crate::services::t3_thread_api::T3Cli;
use crate::services::task_service::TaskService;
use crate::storage::manager::Storage;
use crate::utils::git::{clear_repository_env, git_command, verified_common_dir};
use crate::utils::time::{self, Rfc3339};
use crate::workspace::TasksDirectoryResolver;
use jiff::SignedDuration;
use jiff::Timestamp;
use run_inputs::JobPrompt;
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

mod activity;
mod check_lock;
#[cfg(test)]
pub(crate) use check_lock::free_test_port;
mod end_work;
mod follow;
mod hosted;
mod kept;
mod merge;
mod resumed;
mod run_inputs;
mod t3_state;
mod tools;
mod transcript;
mod watch;

pub use activity::{job_activity, running_jobs_in_memory};
pub use follow::LogFollower;

const EVENT_LOG_LIMIT: usize = 200;
/// How long a runner's descendants may keep its output streams busy after it exits.
const OUTPUT_DRAIN_LIMIT: Duration = Duration::from_secs(5);
const DEFAULT_AGENT_INSTRUCTIONS: &str = include_str!(concat!(env!("LOTAR_DOCS_DIR"), "/help/agent-instructions.md"));

static JOB_COUNTER: AtomicU64 = AtomicU64::new(1);
static ORCHESTRATOR_MODE: LazyLock<Mutex<AgentOrchestratorMode>> = LazyLock::new(|| Mutex::new(AgentOrchestratorMode::Standalone));
static JOB_REGISTRY: LazyLock<Registry> = LazyLock::new(|| {
    Registry(Mutex::new(JobRegistry {
        jobs: HashMap::new(),
        active_by_ticket: HashMap::new(),
        cleaning: HashSet::new(),
        pending_queue: VecDeque::new(),
        running_count: 0,
        max_parallel_jobs: None,
    }))
});

/// The job registry. Worktree cleanup holds it through git, so a thread that
/// holds a task or sprint lock must not wait for it (DEV-643, DEV-815).
struct Registry(Mutex<JobRegistry>);

impl Registry {
    fn lock(&self) -> std::sync::LockResult<std::sync::MutexGuard<'_, JobRegistry>> {
        crate::storage::safety::check_no_storage_lock("waiting for the job registry");
        self.0.lock()
    }
}

/// Signalled when a `CleanupClaim` ends.
static CLEANUP_FINISHED: Condvar = Condvar::new();
/// Event log lines queued under `JOB_REGISTRY` in sequence order and written
/// once it is released, so file I/O never holds up other jobs (DEV-521).
static EVENT_LOG_QUEUE: Mutex<VecDeque<QueuedLogEvent>> = Mutex::new(VecDeque::new());
/// Held while queued lines are written, so they reach the files in order.
static EVENT_LOG_WRITER: Mutex<()> = Mutex::new(());

struct QueuedLogEvent {
    workspace_root: std::path::PathBuf,
    logs_dir: Option<String>,
    job_id: String,
    entry: crate::services::agent_log_service::JobLogEntry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgentJobStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    /// Ended on what every job like it would fail on (commit signing, a full
    /// disk): the queue pauses and retries it (DEV-604).
    Paused,
}

impl AgentJobStatus {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Paused => "paused",
        }
    }
}

#[derive(Debug, Clone)]
struct AgentJobRecord {
    id: String,
    ticket_id: String,
    tasks_dir: std::path::PathBuf,
    /// Workspace root directory (parent of tasks_dir)
    workspace_root: std::path::PathBuf,
    /// Optional logs directory from config (agent_logs_dir)
    agent_logs_dir: Option<String>,
    runner: String,
    agent_profile: Option<String>,
    status: AgentJobStatus,
    created_at: String,
    queued_at: Option<String>,
    started_at: Option<String>,
    finished_at: Option<String>,
    exit_code: Option<i32>,
    last_message: Option<String>,
    summary: Option<String>,
    session_id: Option<String>,
    worktree_path: Option<String>,
    worktree_branch: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    usage: Option<crate::api_types::AgentJobUsage>,
    incomplete_token_usage: bool,
    question: Option<crate::api_types::AgentJobQuestion>,
    stalled_since: Option<String>,
    is_merge_job: bool,
}

pub use crate::api_types::AgentJobEvent;

/// What a running job's agent runs as.
enum AgentJobRuntime {
    /// A `command` runner's process.
    Process(Arc<Mutex<Child>>),
    /// The harnessmux session of every other runner (DEV-503).
    Session(harnessmux::Session),
}

struct AgentJobState {
    record: AgentJobRecord,
    events: Vec<AgentJobEvent>,
    /// Per-job lifetime event counter; survives in-memory event truncation so
    /// sequences are never reused even after EVENT_LOG_LIMIT trimming.
    next_sequence: u64,
    runtime: Option<AgentJobRuntime>,
    cancellation_finalized: bool,
    /// The runner reported a failure in its output (an error result, a
    /// failed turn), so the job fails even if the process exits 0.
    runner_failed: bool,
    /// The runner's own reports of a failed turn (harnessmux `TurnFailed`,
    /// with its kind and reset time), apart from the agent's words: a usage
    /// limit is read only from these, so an agent that talked about a rate
    /// limit doesn't pause (DEV-584, DEV-711).
    runner_errors: Vec<harnessmux::Failure>,
    /// A worker thread runs the job; it clears this only after the job's
    /// end automation, context and worktree cleanup (DEV-322).
    worker_running: bool,
    /// The main checkout's commit when a merge job started, so its end
    /// knows which of main's commits the job landed (DEV-411).
    main_head_at_start: Option<String>,
    /// For a commit retry, when the paused job's first run started: a merge
    /// job counts check reports since then, not since the retry (DEV-793).
    checks_since: Option<String>,
    /// The ticket's assignee once the job's start rules ran, so its end
    /// sees whether the agent handed the ticket back (DEV-516) or something
    /// moved it on while it ran (DEV-566).
    assignee_at_start: Option<Option<String>>,
    /// The request that started the job, for its retry after a pause.
    request: Option<AgentJobCreateRequest>,
    /// The request before a usage fallback moved the job to another
    /// provider: its retry after a pause takes the profile's usual route
    /// again, not the fallback's provider (DEV-963).
    unrouted_request: Option<AgentJobCreateRequest>,
    /// The job goes to its usage fallback no earlier than this: an earlier
    /// run hit the fallback provider's usage limit (DEV-963).
    fallback_not_before: Option<String>,
    /// The fallback providers whose limits the job hit, each kept off until
    /// its reset (DEV-1092).
    fallback_limited: Vec<FallbackLimit>,
    /// The job log's note when the queue moved the job to its profile's
    /// usage fallback (DEV-986): set where that is decided, never inferred
    /// from the provider a request names.
    fallback_note: Option<String>,
    /// The job only retries a paused job's commit (DEV-604).
    commit_retry: Option<CommitRetry>,
    /// The status and assignee change of the paused job this one retries.
    carried_outcome: Option<CarriedOutcome>,
    /// The job retries one paused on a usage limit (DEV-833): a t3 job
    /// continues that job's thread, however long it was idle.
    after_limit: bool,
    /// Whether it commits and its provider, which say the pauses that hold
    /// it ([`job_commits_with`], [`job_provider`]).
    scope: JobScope,
    /// Quota readings already probed from `agy usage --json` when the session ended,
    /// reused by `usage_limit_pause` so a paused job probes Antigravity at most once.
    antigravity_usage: Option<Vec<crate::services::provider_usage::UsageReading>>,
    /// The job handed its ticket back because its work isn't on the Mac
    /// (DEV-901, DEV-998): it fails, and neither a usage limit nor a queue
    /// pause runs it again.
    handed_back: bool,
    /// The queue entry the queue worker started the job from, until the
    /// runner launches: the entry stays taken in the queue till then, and
    /// goes back in its place when a usage hold takes the job's provider
    /// before that (DEV-964).
    queue_entry: Option<AgentQueueEntry>,
    /// A merge job waits for its CI run (DEV-1079): meanwhile it doesn't
    /// hold the merge slot, so other merges start and check at once. It
    /// takes the slot back before it lands or hands off.
    waits_on_ci: bool,
}

/// Data needed to start a queued job when a slot becomes available
struct PendingJob {
    job_id: String,
    runner_kind: AgentRunnerKind,
    profile: AgentProfileDetail,
    tasks_dir: std::path::PathBuf,
    ticket_id: String,
    /// Built at create; the start builds them again from the ticket and
    /// `request` ([`PendingJob::current_prompt`]).
    prompt: JobPrompt,
    user_prompt: String,
    /// The request text as asked, `${{ticket.title}}` not yet filled.
    request: String,
    agent: Option<String>,
    config: ResolvedConfig,
    is_merge_job: bool,
    scope: JobScope,
}

impl PendingJob {
    /// The prompt from the ticket as it is now: a job can wait in the queue
    /// for hours, and its title, ticket context and comments change meanwhile
    /// (DEV-870). The job keeps the settings it was queued with. When the
    /// ticket or instructions can't be read, the prompt built at create.
    /// Returns the prompt and the request text with the current title.
    fn current_prompt(&self) -> (JobPrompt, String) {
        let storage = Storage::new(&self.tasks_dir);
        let inputs = PromptInputs {
            tasks_dir: &self.tasks_dir,
            config: &self.config,
            profile: &self.profile,
            runner_kind: self.runner_kind,
            agent: self.agent.as_deref(),
            job_id: &self.job_id,
            is_merge_job: self.is_merge_job,
        };
        TaskService::get(&storage, &self.ticket_id, None)
            .and_then(|task| inputs.build(&task, &self.request))
            .unwrap_or_else(|_| (self.prompt.clone(), self.user_prompt.clone()))
    }
}

/// The request with its `${{ticket.*}}` filled in from the ticket: a rule's
/// prompt keeps them until the job starts, so they show the ticket as it is
/// then, not as it was when the job was queued (DEV-843).
fn ticket_prompt(task: &crate::api_types::TaskDTO, request: &str) -> String {
    crate::automation::template::TemplateContext::from_task(task).expand_ticket_only(request).trim().to_string()
}

/// What a job's prompt is built from besides the ticket and the request.
struct PromptInputs<'a> {
    tasks_dir: &'a std::path::Path,
    config: &'a ResolvedConfig,
    profile: &'a AgentProfileDetail,
    runner_kind: AgentRunnerKind,
    agent: Option<&'a str>,
    job_id: &'a str,
    is_merge_job: bool,
}

impl PromptInputs<'_> {
    /// The prompt and the request text with its `${{ticket.*}}` filled from
    /// the ticket as it is now (DEV-843).
    fn build(&self, task: &crate::api_types::TaskDTO, request: &str) -> LoTaRResult<(JobPrompt, String)> {
        let Self { tasks_dir, config, profile, runner_kind, agent, job_id, is_merge_job } = *self;
        let ticket_id = task.id.as_str();
        let user_prompt = ticket_prompt(task, request);
        let context = AgentContextService::load(tasks_dir, config, ticket_id)?;
        let template = instruction_template(tasks_dir, config, task, job_id, runner_kind, agent);
        let instructions = resolve_agent_instructions(tasks_dir, config, profile)?.map(|text| template.expand(&text));
        let read_only = profile.permissions == Some(crate::config::types::AgentPermissions::ReadOnly);
        let lotar_mcp = profile.mcp.as_ref().is_some_and(|mcp| mcp.lotar) && crate::services::agent_runner::takes_mcp_servers(runner_kind);
        let mut notes = job_notes(tasks_dir, config, ticket_id, is_merge_job, read_only, lotar_mcp);
        if runner_kind == AgentRunnerKind::T3 {
            let reporter = job_reporter(profile, runner_kind);
            notes.push_str(&t3_thread_notes(tasks_dir, config, ticket_id, is_merge_job, reporter.as_deref()));
        }
        let earlier = harness_agent(runner_kind).and_then(|_| earlier_sessions_text(tasks_dir, ticket_id, agent));
        let history = PromptHistory { full: profile.full_history.unwrap_or(false), entries: profile.context_entries.unwrap_or(DEFAULT_CONTEXT_ENTRIES) };
        let storage = Storage::new(tasks_dir);
        let epic = cross_repo_epic_text(tasks_dir, task).or_else(|| epic_text(task, |id| TaskService::get(&storage, id, None).ok()));
        let parts = PromptParts { earlier_sessions: earlier.as_deref(), instructions: instructions.as_deref(), job_notes: Some(&notes), epic: epic.as_deref() };
        let mut prompt = build_prompt(task, &user_prompt, context.as_ref(), history, parts);
        prompt.instructions_source = run_inputs::instructions_source(tasks_dir, config, profile);
        Ok((prompt, user_prompt))
    }
}

struct JobRegistry {
    jobs: HashMap<String, AgentJobState>,
    active_by_ticket: HashMap<String, String>,
    /// Tickets whose worktrees a `CleanupClaim` holds.
    cleaning: HashSet<String>,
    pending_queue: VecDeque<PendingJob>,
    running_count: usize,
    max_parallel_jobs: Option<usize>,
}

pub struct AgentJobService;

/// Worktree cleanup runs git for tens of seconds under load, so it holds
/// a ticket's worktrees with this claim instead of `JOB_REGISTRY`
/// (DEV-647): a job for the ticket waits in `start` until it drops, other
/// jobs go on.
struct CleanupClaim(String);

impl CleanupClaim {
    /// Waits for another cleanup of the ticket to end, then claims it while
    /// `registry` is held.
    fn take(registry: MutexGuard<'static, JobRegistry>, ticket_id: &str) -> (MutexGuard<'static, JobRegistry>, Self) {
        let mut registry = wait_for_cleanup(registry, ticket_id);
        registry.cleaning.insert(ticket_id.to_string());
        (registry, Self(ticket_id.to_string()))
    }
}

impl Drop for CleanupClaim {
    fn drop(&mut self) {
        JOB_REGISTRY.lock().unwrap_or_else(PoisonError::into_inner).cleaning.remove(&self.0);
        CLEANUP_FINISHED.notify_all();
    }
}

fn wait_for_cleanup(registry: MutexGuard<'static, JobRegistry>, ticket_id: &str) -> MutexGuard<'static, JobRegistry> {
    CLEANUP_FINISHED.wait_while(registry, |registry| registry.cleaning.contains(ticket_id)).unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentOrchestratorMode {
    Standalone,
    Server,
    Worker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStartMode {
    RespectLimits,
    PersistWhenUsageHeld,
    Immediate,
}

#[derive(Default)]
pub(super) struct QueueRoute {
    pub scope: JobScope,
    pub fallback: Option<crate::config::types::AgentUsageFallback>,
    /// Why the job runs on `fallback`, for its job log (DEV-1085).
    pub fallback_why: Option<String>,
    /// The usage fallback entries that can't take the job while its own
    /// provider is held or full, each with why (DEV-1085).
    pub skipped: Vec<String>,
    pub t3_default: Option<super::t3_thread_api::ModelSelection>,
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
        Self::start_job_with_tasks_dir(req, &resolver.path)
    }

    pub fn start_api_job(req: AgentJobCreateRequest, resolver: &TasksDirectoryResolver) -> LoTaRResult<AgentJob> {
        Self::start_job_with_tasks_dir_mode(req, &resolver.path, JobStartMode::PersistWhenUsageHeld)
    }

    pub fn start_job_with_tasks_dir(req: AgentJobCreateRequest, tasks_dir: &std::path::Path) -> LoTaRResult<AgentJob> {
        Self::start_job_with_tasks_dir_mode(req, tasks_dir, JobStartMode::RespectLimits)
    }

    /// Check what [`Self::start_job`] would reject (ticket id, profile or
    /// runner, existing task) without starting anything. Used before a job
    /// is handed to the detached queue worker, which cannot report errors
    /// back to the command that queued it (DEV-257).
    pub fn preflight(req: &AgentJobCreateRequest, tasks_dir: &std::path::Path) -> LoTaRResult<()> {
        let ticket_id = req.ticket_id.trim().to_string();
        if ticket_id.is_empty() {
            return Err(LoTaRError::ValidationError("Ticket id is required".to_string()));
        }
        if req.prompt.trim().is_empty() {
            return Err(LoTaRError::ValidationError("Prompt cannot be empty".to_string()));
        }
        let ticket_id = match crate::storage::moves::follow(tasks_dir, &ticket_id) {
            Ok(Some(current)) => current,
            _ => ticket_id,
        };
        let parsed_ticket =
            crate::storage::TaskId::parse(&ticket_id).map_err(|err| LoTaRError::ValidationError(format!("Invalid ticket id '{ticket_id}': {err}")))?;
        let config =
            crate::config::resolution::config_for_project(tasks_dir, Some(&parsed_ticket.project)).map_err(|e| LoTaRError::ValidationError(e.to_string()))?;
        let profile = resolve_profile(&config, req)?;
        ensure_profile_trusted(tasks_dir, req)?;
        profile.runner.parse::<AgentRunnerKind>().map_err(|_| {
            LoTaRError::ValidationError(format!("Unsupported runner '{}'. Expected {}", profile.runner, crate::config::operations::AGENT_RUNNERS.join(", ")))
        })?;
        let storage = Storage::new(tasks_dir);
        let task = TaskService::get(&storage, &parsed_ticket.canonical(), None)?;
        if let Some(message) = epic_refuses_job(&task) {
            return Err(LoTaRError::ValidationError(message));
        }
        Ok(())
    }

    pub fn start_job_with_tasks_dir_mode(req: AgentJobCreateRequest, tasks_dir: &std::path::Path, mode: JobStartMode) -> LoTaRResult<AgentJob> {
        Self::start_job_inner(req, tasks_dir, mode, None)
    }

    /// Start a job the queue worker took from the queue: right away, and
    /// with `commit_retry` only the commit a paused job couldn't make
    /// (DEV-604).
    /// A paused job's retry also gets the status and assignee change that
    /// job recorded; `after_limit` when it retries a job paused on a usage
    /// limit. `queued_at` is when its queue entry was queued.
    pub(crate) fn start_queued_job(req: AgentJobCreateRequest, tasks_dir: &std::path::Path, entry: AgentQueueEntry) -> LoTaRResult<AgentJob> {
        Self::start_job_inner(req, tasks_dir, JobStartMode::Immediate, Some(entry))
    }

    /// The provider and signing scope at dispatch. A job whose profile
    /// can't be read commits, on the run's provider or runner.
    /// `not_before` is the usage-limit reset the queue entry waits for: a
    /// `t3` entry keeps its route then (T3 Code resumes its thread at the
    /// reset, DEV-833); a headless one may move to its fallback (DEV-986).
    /// `slots`: the provider slots a job whose own provider is full moves
    /// to a fallback with a free one by (DEV-1085). `kept_off`: the fallback
    /// providers whose usage limits the job hit (DEV-1092).
    pub(super) fn queue_route(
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
            return QueueRoute { scope: JobScope { commits: true, provider: canonical_provider(&provider).to_string(), function }, ..QueueRoute::default() };
        };
        let gate_limited = config.agent_provider_gate.max_parallel_jobs > 0;
        let t3_default = if ensure_profile_trusted(tasks_dir, req).is_ok() { t3_default_for_holds(tasks_dir, &profile, pauses, gate_limited) } else { None };
        if let Some(selection) = &t3_default {
            selection.apply(&mut profile);
        }
        let commits = profile.runner.parse::<AgentRunnerKind>().is_err() || job_commits_with(config, &profile);
        let scope = JobScope { commits, provider: job_provider(&profile), function: job_function(Some(req), &profile) };
        let resumes_thread = not_before.is_some() && headless_runner(&profile.runner).is_none();
        let own_wait = not_before.and_then(|at| time::parse_rfc3339(at).ok()).filter(|at| *at > Timestamp::now());
        let choice = if allow_fallback && !resumes_thread {
            provider_fallback(tasks_dir, req, &profile, &scope, pauses, FallbackWaits { own_wait, kept_off }, slots)
        } else {
            FallbackChoice::default()
        };
        let scope = match &choice.entry {
            Some(fallback) => JobScope { provider: fallback_provider(&profile, fallback), ..scope },
            None => scope,
        };
        QueueRoute { scope, fallback: choice.entry, fallback_why: choice.why, skipped: choice.skipped, t3_default }
    }

    pub(crate) fn apply_fallback_request(req: &mut AgentJobCreateRequest, fallback: &crate::config::types::AgentUsageFallback) {
        req.provider = Some(fallback.provider.clone());
        req.model = Some(fallback.model.clone());
        req.session = Some(crate::config::types::AgentSession::Fresh);
    }

    fn start_job_inner(req: AgentJobCreateRequest, tasks_dir: &std::path::Path, mode: JobStartMode, queued: Option<AgentQueueEntry>) -> LoTaRResult<AgentJob> {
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

        let mut profile = resolve_profile(&config, &req)?;
        ensure_profile_trusted(tasks_dir, &req)?;
        // The job's quota function goes with its request to its retries
        // (DEV-1010): a queued entry's as it was classified, else the
        // profile's.
        let req = AgentJobCreateRequest { quota_function: job_function(Some(&req), &profile), ..req };
        let respect_limits = mode != JobStartMode::Immediate;
        let pauses = if respect_limits { AgentQueueService::pauses(tasks_dir) } else { Vec::new() };
        let gate_limited = respect_limits && config.agent_provider_gate.max_parallel_jobs > 0;
        let t3_default =
            queued.as_ref().and_then(|entry| entry.t3_default.clone()).or_else(|| t3_default_for_holds(tasks_dir, &profile, &pauses, gate_limited));
        if let Some(selection) = &t3_default {
            selection.apply(&mut profile);
        }
        let runner_kind = profile.runner.parse::<AgentRunnerKind>().map_err(|_| {
            LoTaRError::ValidationError(format!("Unsupported runner '{}'. Expected {}", profile.runner, crate::config::operations::AGENT_RUNNERS.join(", ")))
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
        let is_merge_job = is_merge_job_candidate(&task, req.agent.as_deref());
        if let Some(message) = review_blocks_merge(&task, req.agent.as_deref()) {
            return Err(LoTaRError::ValidationError(message));
        }
        // A commit-only retry still commits the work a job left (DEV-604).
        if queued.as_ref().is_none_or(|entry| entry.commit_retry.is_none())
            && let Some(message) = epic_refuses_job(&task)
        {
            return Err(LoTaRError::ValidationError(message));
        }

        if is_merge_job && !config.agent_worktree.enabled {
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
                None => format!("{} is held", job_provider(&resolve_profile(&config, &entry.request()).ok()?)),
            };
            Some(usage_fallback_note(req.agent.as_deref(), fallback, &why))
        });
        let queue_entry = queued.clone();
        let (commit_retry, carried_outcome) = queued.map(|entry| (entry.commit_retry, entry.carried_outcome)).unwrap_or_default();
        let inputs = PromptInputs { tasks_dir, config: &config, profile: &profile, runner_kind, agent: req.agent.as_deref(), job_id: &job_id, is_merge_job };
        let (prompt, user_prompt) = inputs.build(&task, request)?;

        let tasks_dir_buf = tasks_dir.to_path_buf();
        let (job_model, job_effort) = (profile.model.clone(), profile.effort.clone());
        let scope = JobScope { commits: job_commits_with(&config, &profile), provider: job_provider(&profile), function: req.quota_function.clone() };
        // A paused queue holds the job back until it resumes or the job takes
        // its due try (DEV-604). A job the queue worker starts took it there.
        let held = pauses.iter().any(|pause| pause.holds(&scope));

        let has_active_job = |registry: &JobRegistry| {
            registry.active_by_ticket.contains_key(&ticket_id) || crate::services::agent_active_jobs::for_ticket_elsewhere(tasks_dir, &ticket_id).is_some()
        };
        let active_job_error = || LoTaRError::ValidationError(format!("Ticket '{}' already has an active job", ticket_id));
        // Before T3 Code is asked: a queue entry waiting for the ticket's
        // running job retries every few hundred milliseconds (DEV-599).
        if has_active_job(&*JOB_REGISTRY.lock().map_err(|_| LoTaRError::ValidationError("Job registry unavailable".to_string()))?) {
            return Err(active_job_error());
        }
        if let Some(hold) = running_t3_thread(tasks_dir, &ticket_id) {
            return Err(LoTaRError::ValidationError(format!("Ticket '{ticket_id}' already has an active job: {}", hold.describe())));
        }

        if mode == JobStartMode::PersistWhenUsageHeld
            && let Some(pause) = pauses.iter().find(|pause| pause.reason == PauseReason::Usage && pause.holds(&scope))
        {
            let req = AgentJobCreateRequest { ticket_id: ticket_id.clone(), ..req };
            if !AgentQueueService::enqueue_job(tasks_dir, &req, &job_id, &created_at)? {
                return Err(active_job_error());
            }
            return Ok(queued_job(job_id, req, profile, created_at, Some(pause.waits_for_scope(&scope))));
        }

        // From the slot check until the job's record is saved, no other
        // start takes this Mac's slots, in any process (DEV-978). The queue
        // worker holds it already for the entries it took.
        let slots_lock = crate::services::agent_active_jobs::lock_mac_slots(tasks_dir);
        // Short of memory or CPU (DEV-623, DEV-978) or of disk (DEV-837):
        // the job waits as queued. Short of memory or CPU only, its
        // profile's agent host may take it. Read under the slot lock, so a
        // hold another process records meanwhile counts.
        let mut memory_hold = respect_limits && mac_held(tasks_dir, is_merge_job);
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
                return Err(active_job_error());
            }

            // The limits are the queue worker's, counting every process's jobs (DEV-646).
            // The Mac first; when it is full, the profile's agent host (DEV-901).
            // The provider's slot under the machine's ledger, held to the
            // end of this block: the other tasks folders count it (DEV-987).
            let mut provider_slots = respect_limits.then(|| crate::services::provider_gate::ProviderSlots::admit(tasks_dir, &own_providers(&registry)));
            let slot_wait = match mode {
                JobStartMode::RespectLimits | JobStartMode::PersistWhenUsageHeld
                    if !held
                        && memory_hold
                        && host_takes_held(tasks_dir, is_merge_job)
                        && host_while_held(tasks_dir, &ticket_id, req.agent.as_deref(), &job_id) =>
                {
                    memory_hold = false;
                    None
                }
                JobStartMode::RespectLimits | JobStartMode::PersistWhenUsageHeld if !held => {
                    // A provider full on the Mac leaves the profile's agent
                    // host, whose jobs count against its `max_jobs` (DEV-1101).
                    match provider_slots.as_ref().and_then(|slots| slots.wait_reason(&scope.provider)) {
                        Some(reason) => host_or(tasks_dir, &ticket_id, req.agent.as_deref(), &job_id, reason),
                        None => host_or_wait(&registry, tasks_dir, &ticket_id, req.agent.as_deref(), &job_id)?,
                    }
                }
                JobStartMode::RespectLimits | JobStartMode::PersistWhenUsageHeld => None,
                JobStartMode::Immediate => {
                    if let Some(placement) = crate::services::agent_hosts::take_reserved(&ticket_id) {
                        crate::services::agent_hosts::assign(&job_id, placement);
                    }
                    None
                }
            };
            let merge_slot_busy = is_merge_job && has_active_merge_job(&registry);
            let merge_lock_wait = merge_lock_gated
                && (checks_here_first || crate::services::agent_hosts::job_host(&job_id).is_none())
                && Self::merge_waits_for_check_lock(tasks_dir, &ticket_id, false).is_some();

            should_queue = respect_limits && (slots_lock.is_none() || memory_hold || held || slot_wait.is_some() || merge_slot_busy || merge_lock_wait);
            if should_queue {
                crate::services::agent_hosts::release(&job_id);
            } else if let Some(slots) = provider_slots.as_mut().filter(|_| crate::services::agent_hosts::job_host(&job_id).is_none()) {
                slots.reserve(tasks_dir, &ticket_id, &scope.provider);
            }
            drop(provider_slots);
            queued_at = queued_from.or_else(|| should_queue.then(|| created_at.clone()));
            registry.max_parallel_jobs =
                crate::config::resolution::config_for_project(tasks_dir, None).ok().and_then(|global| global.agent_worktree.max_parallel_jobs);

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
                        agent_logs_dir: crate::services::agent_log_service::effective_logs_dir(tasks_dir, config.agent_logs_dir.as_deref()),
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
                        is_merge_job,
                    },
                    events: Vec::new(),
                    next_sequence: 0,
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
                    waits_on_ci: false,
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
                });
                crate::services::agent_active_jobs::register_queued(tasks_dir, &job_id, &ticket_id);
            } else {
                // Slot available - increment running count
                registry.running_count += 1;
                setup = setup_record(&registry, &job_id, &ticket_id);
            }
        }
        if let Some(record) = setup.as_ref() {
            crate::services::agent_active_jobs::register(tasks_dir, record);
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

        Ok(get_job_dto(&job_id).unwrap_or_else(|| AgentJob {
            id: job_id,
            project: job_project(&req.ticket_id),
            ticket_id: req.ticket_id,
            runner: runner_kind.as_str().to_string(),
            agent: req.agent,
            status: AgentJobStatus::Queued.as_str().to_string(),
            created_at: created_at.clone(),
            orphaned_since: None,
            stalled_since: None,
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
        }))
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
    /// with no job, after a restart (DEV-626); see [`resumed::look`].
    pub fn adopt_resumed_t3_threads(tasks_dir: &std::path::Path) {
        resumed::look(tasks_dir);
    }

    pub fn list_jobs() -> Vec<AgentJob> {
        let registry = JOB_REGISTRY.lock();
        if let Ok(registry) = registry {
            return registry.jobs.values().map(|state| state.record.to_dto()).collect();
        }
        Vec::new()
    }

    /// [`Self::list_jobs`], plus the jobs only the job logs hold (DEV-518): jobs of an earlier server run or of
    /// another process. A job this process holds wins over its log.
    pub fn list_jobs_in(tasks_dir: &std::path::Path) -> Vec<AgentJob> {
        Self::add_logged_jobs(tasks_dir, Self::list_jobs())
    }

    /// Job snapshot restricted to a single tasks folder, for the serve hub.
    pub fn folder_jobs(tasks_dir: &std::path::Path) -> Vec<AgentJob> {
        let own = JOB_REGISTRY
            .lock()
            .map(|registry| registry.jobs.values().filter(|state| in_folder(&state.record.tasks_dir, tasks_dir)).map(|state| state.record.to_dto()).collect())
            .unwrap_or_default();
        Self::add_logged_jobs(tasks_dir, own)
    }

    fn add_logged_jobs(tasks_dir: &std::path::Path, mut jobs: Vec<AgentJob>) -> Vec<AgentJob> {
        let mut seen: HashSet<String> = jobs.iter().map(|job| job.id.clone()).collect();
        let mut active: HashMap<_, _> = agent_active_jobs::records(tasks_dir).into_iter().map(|job| (job.job_id.clone(), job)).collect();
        for saved in saved_job_summaries(tasks_dir) {
            if seen.insert(saved.header.job_id.clone()) {
                let record = active.remove(&saved.header.job_id);
                jobs.push(logged_job_snapshot(&saved, record.as_ref()));
            }
        }
        jobs.extend(active.into_values().filter(|record| !seen.contains(&record.job_id)).filter_map(orphan_without_log));
        jobs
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

    fn job_with_events_at(tasks_dir: &std::path::Path, id: &str, own: Option<AgentJob>) -> Option<(AgentJob, Vec<AgentJobEvent>)> {
        let saved = saved_job(tasks_dir, id);
        if let Some(job) = own {
            return Some((job, merged_thread(saved.as_ref(), Self::events_for(id))));
        }
        let record = agent_active_jobs::find_record(tasks_dir, id);
        if let Some(saved) = saved {
            return Some((logged_job_snapshot(&saved, record.as_ref()), saved_events(&saved)));
        }
        if let Some(orphan) = record.and_then(orphan_without_log) {
            return Some((orphan, Vec::new()));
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

    pub fn cancel_job_in(tasks_dir: &std::path::Path, id: &str) -> LoTaRResult<Option<AgentJob>> {
        if let Some(job) = Self::cancel_job(id)? {
            return Ok(Some(job));
        }
        if let Some(job) = Self::cancel_queued_job(tasks_dir, id)? {
            return Ok(Some(job));
        }
        let Some(saved) = saved_job(tasks_dir, id) else {
            return Ok(None);
        };
        // The queue worker owns jobs it dispatches. Ask it to stop the
        // runner and record the job's final status.
        if !agent_active_jobs::request_cancel(tasks_dir, id) {
            return Ok(None);
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        while agent_active_jobs::find(tasks_dir, id).is_some() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(200));
        }
        let running = agent_active_jobs::find(tasks_dir, id).is_some();
        let saved = saved_job(tasks_dir, id).unwrap_or(saved);
        Ok(Some(saved_job_dto(&saved, running)))
    }

    fn cancel_queued_job(tasks_dir: &std::path::Path, id: &str) -> LoTaRResult<Option<AgentJob>> {
        let Some(entry) = AgentQueueService::remove_job(tasks_dir, id)? else {
            return Ok(None);
        };
        Ok(queued_entry_job(tasks_dir, entry, None).map(|mut job| {
            job.status = AgentJobStatus::Cancelled.as_str().to_string();
            job.finished_at = Some(time::now_rfc3339());
            job
        }))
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

    /// Why the job waits in this process's queue instead of running, or
    /// `None` once it runs (DEV-525). A waiting job has no log yet and
    /// `lotar agent queue` doesn't list it, so its ticket has to say so.
    pub fn waiting_reason(job_id: &str) -> Option<String> {
        let (tasks_dir, scope, is_merge_job, ticket_id) = {
            let registry = JOB_REGISTRY.lock().ok()?;
            let pending = registry.pending_queue.iter().find(|pending| pending.job_id == job_id)?;
            (pending.tasks_dir.clone(), pending.scope.clone(), pending.is_merge_job, pending.ticket_id.clone())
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
        if let Some(hold) = crate::services::memory_gate::status(&tasks_dir).hold {
            return Some(format!("it waits for memory or CPU: {}", hold.describe()));
        }
        if let Some(hold) = crate::services::disk_gate::status(&tasks_dir).filter(|_| !is_merge_job) {
            return Some(format!("it waits for disk space: {}", hold.describe()));
        }
        if let Some(pause) = AgentQueueService::holding(&tasks_dir, &scope) {
            return Some(format!("it waits while the queue is {}", pause.summary()));
        }
        if let Some(reason) = (is_merge_job && Self::merge_takes_check_lock(&tasks_dir, &ticket_id))
            .then(|| Self::merge_waits_for_check_lock(&tasks_dir, &ticket_id, true))
            .flatten()
        {
            return Some(format!("it is {reason}"));
        }
        let registry = JOB_REGISTRY.lock().ok()?;
        if let Some(reason) = AgentQueueService::provider_slot_wait_reason(&tasks_dir, &scope.provider, &own_providers(&registry)) {
            return Some(with_skipped(&registry, format!("it is {reason}")));
        }
        let pending = registry.pending_queue.iter().find(|pending| pending.job_id == job_id)?;
        let merge_busy = registry.jobs.iter().any(|(id, state)| id != job_id && holds_merge_slot(state));
        Some(match slot_wait_reason(&registry, &pending.tasks_dir, &pending.ticket_id) {
            Ok(Some(reason)) => format!("it is {reason}"),
            _ if pending.is_merge_job && merge_busy => "it waits for the other merge job to end".to_string(),
            _ => "it waits in the job queue".to_string(),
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

    pub(super) fn folder_active_jobs(tasks_dir: &std::path::Path) -> Vec<(String, String)> {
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
        running_t3_thread(tasks_dir, ticket_id).map(|hold| hold.describe())
    }

    pub fn get_job(id: &str) -> Option<AgentJob> {
        get_job_dto(id)
    }

    pub fn cancel_job(id: &str) -> LoTaRResult<Option<AgentJob>> {
        let mut registry = JOB_REGISTRY.lock().map_err(|_| LoTaRError::ValidationError("Job registry unavailable".to_string()))?;
        let (job, cancelled, was_pending, process) = {
            let was_pending = registry.pending_queue.iter().any(|p| p.job_id == id);
            let Some(state) = registry.jobs.get_mut(id) else {
                return Ok(None);
            };
            if !matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running) {
                return Ok(Some(state.record.to_dto()));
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
        if cancelled {
            // Remove from pending queue if it was queued
            if let Some(index) = registry.pending_queue.iter().position(|p| p.job_id == id)
                && let Some(pending) = registry.pending_queue.remove(index)
            {
                crate::services::agent_active_jobs::unregister_queued(&pending.tasks_dir, id);
                let entry = registry.jobs.get_mut(id).and_then(|state| state.queue_entry.take());
                unlaunched = entry.map(|entry| (pending.tasks_dir, entry));
            }
            // A dispatched job owns its slot until its thread (and child) has exited.
        }
        drop(registry);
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
        Ok(Some(job))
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
    /// serve --exit-on-upgrade`): once the binary is replaced, stop running
    /// agent jobs and exit with status 0, so whatever started this process runs
    /// the new version. The note goes to stderr; stdout may carry a protocol.
    /// Returns false when there is nothing to watch.
    pub fn exit_when_binary_replaced() -> bool {
        crate::utils::binary_watch::spawn_watcher(|| {
            eprintln!("The lotar binary changed; exiting so the new version can start");
            Self::shutdown_jobs(Duration::from_secs(10));
            std::process::exit(0);
        })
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
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return Err(LoTaRError::ValidationError("Message cannot be empty".to_string()));
        }
        let session = Self::running_session(id)?;
        block_on(session.send(trimmed.to_string())).map_err(|err| LoTaRError::ValidationError(format!("Could not send the message: {err}")))?;
        get_job_dto(id).ok_or_else(|| LoTaRError::ValidationError("Job not found".to_string()))
    }

    /// Answer the job's open question (a permission request) with one of its options.
    pub fn answer_question(id: &str, request: &str, option: &str) -> LoTaRResult<AgentJob> {
        let session = Self::running_session(id)?;
        let question = get_job_dto(id).and_then(|job| job.question);
        let Some(question) = question.filter(|question| question.request == request) else {
            return Err(LoTaRError::ValidationError("The job has no open question with this request id".to_string()));
        };
        if !question.options.iter().any(|choice| choice.id == option) {
            let ids = question.options.iter().map(|choice| choice.id.as_str()).collect::<Vec<_>>().join(", ");
            return Err(LoTaRError::ValidationError(format!("Unknown option '{option}'; use one of: {ids}")));
        }
        block_on(session.answer(request.to_string(), option.to_string())).map_err(|err| LoTaRError::ValidationError(format!("Could not answer: {err}")))?;
        get_job_dto(id).ok_or_else(|| LoTaRError::ValidationError("Job not found".to_string()))
    }

    fn running_session(id: &str) -> LoTaRResult<harnessmux::Session> {
        let registry = JOB_REGISTRY.lock().map_err(|_| LoTaRError::ValidationError("Job registry unavailable".to_string()))?;
        let state = registry.jobs.get(id).ok_or_else(|| LoTaRError::ValidationError("Job not found".to_string()))?;
        if state.record.status != AgentJobStatus::Running {
            return Err(LoTaRError::ValidationError("Job is not running".to_string()));
        }
        match state.runtime.as_ref() {
            Some(AgentJobRuntime::Session(session)) => Ok(session.clone()),
            Some(AgentJobRuntime::Process(_)) => Err(LoTaRError::ValidationError("The command runner does not take messages".to_string())),
            None => Err(LoTaRError::ValidationError("Job is not accepting messages".to_string())),
        }
    }

    #[cfg(test)]
    pub fn reset_for_tests() {
        if let Ok(mut registry) = JOB_REGISTRY.lock() {
            registry.jobs.clear();
            registry.active_by_ticket.clear();
            for pending in registry.pending_queue.drain(..) {
                crate::services::agent_active_jobs::unregister_queued(&pending.tasks_dir, &pending.job_id);
            }
            registry.running_count = 0;
            registry.max_parallel_jobs = None;
        }
    }
}

fn queued_entry_job(tasks_dir: &std::path::Path, entry: AgentQueueEntry, waits_for: Option<String>) -> Option<AgentJob> {
    let req = entry.request();
    let project = crate::storage::TaskId::parse(&req.ticket_id).ok()?.project;
    let config = crate::config::resolution::config_for_project(tasks_dir, Some(&project)).ok()?;
    let profile = resolve_profile(&config, &req).ok()?;
    Some(queued_job(entry.job_id?, req, profile, entry.queued_at, waits_for))
}

fn job_project(ticket_id: &str) -> Option<String> {
    crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project)
}

fn queued_job(id: String, req: AgentJobCreateRequest, profile: AgentProfileDetail, queued_at: String, waits_for: Option<String>) -> AgentJob {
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
    }
}

impl AgentJobRecord {
    fn price_usage(&mut self, config: &ResolvedConfig) {
        if self.incomplete_token_usage {
            return;
        }
        if let Some(usage) = self.usage.as_mut() {
            usage.list_price_cost_usd = (|| {
                let price = config.agent_model_prices.get(self.model.as_deref()?)?;
                let read = usage.cached_input_tokens?;
                let written = usage.cache_write_tokens?;
                let input = usage.input_tokens?.checked_sub(read)?.checked_sub(written)?;
                price.cost(input, read, written, usage.output_tokens?)
            })();
        }
    }

    fn round_kind(&self) -> &'static str {
        if self.is_merge_job { "merge" } else { round_kind(self.agent_profile.as_deref()) }
    }

    fn log_status(&self) -> crate::services::agent_log_service::JobStatusLine {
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

    fn to_dto(&self) -> AgentJob {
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
            summary: self.summary.clone(),
            session_id: self.session_id.clone(),
            worktree_path: self.worktree_path.clone(),
            worktree_branch: self.worktree_branch.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            usage: self.usage.clone(),
            question: self.question.clone(),
            host: crate::services::agent_hosts::job_host(&self.id),
        }
    }

    fn to_dto_with_cancelled(&self, cancelled: bool) -> AgentJob {
        let mut dto = self.to_dto();
        if cancelled && dto.status != AgentJobStatus::Cancelled.as_str() {
            dto.status = AgentJobStatus::Cancelled.as_str().to_string();
            dto.stalled_since = None;
        }
        dto
    }
}

/// Automation's variant profiles (e.g. review-after-claude) count toward their round.
fn round_kind(profile: Option<&str>) -> &'static str {
    match profile.unwrap_or_default().split('-').next() {
        Some("fix") => "fix",
        Some("review") => "review",
        Some("merge") => "merge",
        Some("triage") => "triage",
        _ => "other",
    }
}

#[derive(Default, serde::Serialize)]
pub struct AgentCostTotal {
    job_count: usize,
    priced_job_count: usize,
    list_price_cost_usd: Option<f64>,
}

impl AgentCostTotal {
    fn add(&mut self, price: Option<f64>) {
        self.job_count += 1;
        if let Some(price) = price {
            self.priced_job_count += 1;
            self.list_price_cost_usd = Some(self.list_price_cost_usd.unwrap_or_default() + price);
        }
    }
}

#[derive(Default, serde::Serialize)]
pub struct TicketAgentCost {
    #[serde(flatten)]
    total: AgentCostTotal,
    by_kind: std::collections::BTreeMap<String, AgentCostTotal>,
}

/// Sum terminal records for this ticket, including its earlier IDs after moves.
pub fn ticket_agent_cost(tasks_dir: &std::path::Path, task: &crate::api_types::TaskDTO) -> TicketAgentCost {
    let root = workspace_root_of(tasks_dir);
    let mut cost = TicketAgentCost::default();
    let mut seen = std::collections::HashSet::new();
    for dir in job_log_dirs(tasks_dir) {
        let Ok(ids) = AgentLogService::list_logs(&root, &dir) else { continue };
        for id in ids {
            let Ok(Some(header)) = AgentLogService::load_header(&root, &dir, &id) else { continue };
            let matches = |id| crate::storage::identity::aliases_match(&header.ticket_id, id);
            if !matches(&task.id) && !task.moved_from.iter().any(|id| matches(id)) {
                continue;
            }
            let Ok(Some(status)) = AgentLogService::load_status(&root, &dir, &id) else { continue };
            if matches!(status.status.as_str(), "completed" | "failed" | "cancelled" | "paused") && seen.insert(id) {
                let kind = status.round_kind.as_deref().unwrap_or_else(|| round_kind(header.agent_profile.as_deref()));
                let price = status.usage.and_then(|usage| usage.list_price_cost_usd);
                cost.total.add(price);
                cost.by_kind.entry(kind.to_string()).or_default().add(price);
            }
        }
    }
    cost
}

fn job_record(id: &str) -> Option<AgentJobRecord> {
    JOB_REGISTRY.lock().ok()?.jobs.get(id).map(|state| state.record.clone())
}

fn get_job_dto(id: &str) -> Option<AgentJob> {
    let registry = JOB_REGISTRY.lock().ok()?;
    registry.jobs.get(id).map(|state| state.record.to_dto())
}

fn in_folder(record_root: &std::path::Path, canonical_root: &std::path::Path) -> bool {
    record_root == canonical_root || record_root.canonicalize().is_ok_and(|root| root == canonical_root)
}

/// The log folders the tasks directory's projects write to (`agent_logs_dir` can differ per project).
pub fn job_log_dirs(tasks_dir: &std::path::Path) -> Vec<String> {
    let mut projects = vec![None];
    projects.extend(crate::utils::filesystem::list_visible_subdirs(tasks_dir).into_iter().map(|(prefix, _)| Some(prefix)));
    let mut dirs: Vec<String> = Vec::new();
    for project in projects {
        let configured = crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok().and_then(|config| config.agent_logs_dir);
        if let Some(dir) = crate::services::agent_log_service::effective_logs_dir(tasks_dir, configured.as_deref())
            && !dirs.contains(&dir)
        {
            dirs.push(dir);
        }
    }
    dirs
}

fn workspace_root_of(tasks_dir: &std::path::Path) -> std::path::PathBuf {
    tasks_dir.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| tasks_dir.to_path_buf())
}

fn saved_jobs(tasks_dir: &std::path::Path) -> Vec<crate::services::agent_log_service::SavedJob> {
    let root = workspace_root_of(tasks_dir);
    let jobs: Vec<_> = job_log_dirs(tasks_dir).iter().flat_map(|dir| AgentLogService::load_jobs(&root, dir)).collect();
    crate::services::agent_hosts::route_saved(tasks_dir, &jobs);
    jobs
}

/// [`saved_jobs`] with only the events a job list reads, cached per log (DEV-962).
fn saved_job_summaries(tasks_dir: &std::path::Path) -> Vec<crate::services::agent_log_service::SavedJob> {
    let root = workspace_root_of(tasks_dir);
    let jobs: Vec<_> = job_log_dirs(tasks_dir).iter().flat_map(|dir| AgentLogService::load_job_summaries(&root, dir)).collect();
    crate::services::agent_hosts::route_saved(tasks_dir, &jobs);
    jobs
}

fn saved_job(tasks_dir: &std::path::Path, id: &str) -> Option<crate::services::agent_log_service::SavedJob> {
    let root = workspace_root_of(tasks_dir);
    job_log_dirs(tasks_dir).iter().find_map(|dir| AgentLogService::load_job(&root, dir, id).ok().flatten())
}

/// A log's events with the sequence the live stream gave them; events of logs from before DEV-518 count by line.
fn saved_events(saved: &crate::services::agent_log_service::SavedJob) -> Vec<AgentJobEvent> {
    saved
        .events
        .iter()
        .zip(1u64..)
        .map(|(entry, line)| AgentJobEvent {
            kind: entry.kind.clone(),
            sequence: entry.sequence.unwrap_or(line),
            at: entry.at.clone(),
            message: entry.message.clone(),
            tool: entry.tool.clone(),
            plan: entry.plan.clone(),
            transcript: entry.transcript.clone(),
        })
        .collect()
}

/// The job's log and the events this process holds, one per sequence (DEV-518): the log has every event since
/// it was opened, memory only the last [`EVENT_LOG_LIMIT`], including any from before the log was opened.
fn merged_thread(saved: Option<&crate::services::agent_log_service::SavedJob>, held: Vec<AgentJobEvent>) -> Vec<AgentJobEvent> {
    let mut by_sequence: std::collections::BTreeMap<u64, AgentJobEvent> =
        saved.map(saved_events).unwrap_or_default().into_iter().map(|event| (event.sequence, event)).collect();
    by_sequence.extend(held.into_iter().map(|event| (event.sequence, event)));
    by_sequence.into_values().collect()
}

/// A logged job. One without an end in its log is running when a live process holds it, else it ended with
/// the process that ran it.
fn saved_job_dto(saved: &crate::services::agent_log_service::SavedJob, running: bool) -> AgentJob {
    let header = &saved.header;
    let status = saved.status.as_ref();
    let fallback = if running { AgentJobStatus::Running } else { AgentJobStatus::Failed };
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
        status: status.map_or_else(|| fallback.as_str().to_string(), |status| status.status.clone()),
        created_at: header.created_at.clone(),
        orphaned_since: None,
        stalled_since,
        queued_at: header.queued_at.clone(),
        started_at: saved.events.iter().find(|entry| entry.kind == "agent_job_started").map(|entry| entry.at.clone()),
        finished_at: status.map(|status| status.at.clone()),
        exit_code: status.and_then(|status| status.exit_code),
        // Takeover and stall notes stay in the log only, as on the in-memory job and the live card (DEV-1022).
        last_message: saved
            .events
            .iter()
            .rev()
            .filter(|entry| !matches!(entry.kind.as_str(), "agent_job_orphaned" | "agent_job_stalled"))
            .find_map(|entry| entry.message.clone()),
        summary: status.and_then(|status| status.summary.clone()),
        session_id: status.and_then(|status| status.session_id.clone()),
        worktree_path: status.and_then(|status| status.worktree_path.clone()).or_else(|| header.worktree_path.clone()),
        worktree_branch: status.and_then(|status| status.worktree_branch.clone()).or_else(|| header.worktree_branch.clone()),
        model: header.model.clone(),
        effort: header.effort.clone(),
        usage: status.and_then(|status| status.usage.clone()),
        question: logged_question(saved, running),
        host: header.host.clone(),
    }
}

/// A final log status wins over any leftover registry record. With an unfinished log, only a confirmed
/// dead owner establishes an orphan, and the last entry is the latest time we knew it was still active.
fn logged_job_snapshot(saved: &crate::services::agent_log_service::SavedJob, record: Option<&ActiveJob>) -> AgentJob {
    let running = record.is_some_and(agent_active_jobs::job_owner_alive);
    let mut job = saved_job_dto(saved, running);
    if let Some(record) = record.filter(|_| !running && saved.status.is_none()) {
        job.orphaned_since = Some(saved.events.last().map_or_else(|| record.started_at.clone(), |entry| entry.at.clone()));
        job.stalled_since = None;
    }
    job
}

/// Setup can stop before creating the log, and logging can be disabled. The registry still names the orphan.
fn orphan_without_log(record: ActiveJob) -> Option<AgentJob> {
    if agent_active_jobs::job_owner_alive(&record) {
        return None;
    }
    let started_at = record.started_at;
    Some(AgentJob {
        id: record.job_id,
        project: job_project(&record.ticket_id),
        ticket_id: record.ticket_id,
        runner: record.runner,
        agent: record.agent,
        status: AgentJobStatus::Failed.as_str().to_string(),
        created_at: started_at.clone(),
        orphaned_since: Some(started_at.clone()),
        started_at: (!record.in_setup).then_some(started_at),
        session_id: record.session_id,
        host: record.host,
        ..AgentJob::default()
    })
}

/// The question a logged job waits on (DEV-782): its last event asks, and it still runs without an end. Only
/// the job's own process can answer, so the question has the event's message as its title and no options.
fn logged_question(saved: &crate::services::agent_log_service::SavedJob, running: bool) -> Option<crate::api_types::AgentJobQuestion> {
    let last = saved.events.last().filter(|entry| entry.kind == "agent_job_question" && running && saved.status.is_none())?;
    Some(crate::api_types::AgentJobQuestion { request: String::new(), title: last.message.clone().unwrap_or_default(), options: Vec::new() })
}

fn job_context_for(id: &str) -> Option<AutomationJobContext> {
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

fn make_job_id() -> String {
    let stamp = Timestamp::now().strftime("%Y%m%dT%H%M%S%.3fZ").to_string();
    let counter = JOB_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("job-{stamp}-{counter}")
}

fn wrap_runner_command(
    command: crate::services::agent_runner::RunnerCommand,
    job_id: &str,
    ticket_id: &str,
    runner: &str,
    tasks_dir: &std::path::Path,
) -> crate::services::agent_runner::RunnerCommand {
    let Some(wrapper_program) = resolve_wrapper_program() else {
        return command;
    };

    let mut args = vec![
        "--job-id".to_string(),
        job_id.to_string(),
        "--ticket-id".to_string(),
        ticket_id.to_string(),
        "--runner".to_string(),
        runner.to_string(),
        "--tasks-dir".to_string(),
        tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf()).to_string_lossy().to_string(),
        "--".to_string(),
        command.program.clone(),
    ];
    args.extend(command.args.iter().cloned());

    crate::services::agent_runner::RunnerCommand { program: wrapper_program, args, env: command.env }
}

fn is_executable_file(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0)).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn resolve_wrapper_program() -> Option<String> {
    if let Ok(raw) = std::env::var("LOTAR_AGENT_WRAPPER") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidate = dir.join(wrapper_executable_name());
        if is_executable_file(&candidate) {
            return Some(candidate.to_string_lossy().to_string());
        }
    }

    let path = std::env::var_os("PATH")?;
    for entry in std::env::split_paths(&path) {
        let candidate = entry.join(wrapper_executable_name());
        if is_executable_file(&candidate) {
            return Some(candidate.to_string_lossy().to_string());
        }
    }

    None
}

fn wrapper_executable_name() -> &'static str {
    if cfg!(windows) { "lotar-agent-wrapper.exe" } else { "lotar-agent-wrapper" }
}

/// Seconds a stopped runner and what it started have after SIGTERM before
/// SIGKILL.
const TERMINATE_GRACE: Duration = Duration::from_secs(5);

/// Stop a runner and everything it started: SIGTERM, then SIGKILL after
/// [`TERMINATE_GRACE`] to what is left (DEV-1187), so a process that ignores
/// SIGTERM doesn't outlive the job or a merge check's lock. Some CLIs (Codex,
/// Copilot) run shell commands in their own process group, which signalling
/// the runner's group misses, so every descendant and its group are
/// signalled too. The caller reaps the root.
fn terminate_child(child: &mut Child) {
    #[cfg(unix)]
    {
        let root = child.id();
        let mut tree = descendant_pids(&[root]);
        signal_tree(root, &tree, libc::SIGTERM);
        let deadline = Instant::now() + TERMINATE_GRACE;
        while Instant::now() < deadline {
            let root_running = matches!(child.try_wait(), Ok(None));
            if !root_running && !group_alive(root) && tree.iter().all(|pid| !pid_alive(*pid)) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        // What the survivors started during the grace dies with them.
        let mut roots = tree.clone();
        roots.push(root);
        for pid in descendant_pids(&roots) {
            if !tree.contains(&pid) {
                tree.push(pid);
            }
        }
        signal_tree(root, &tree, libc::SIGKILL);
    }
    // Windows has no process groups here: end the wrapper's whole process
    // tree, or the agent CLI it started keeps running (DEV-279).
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    let _ = child.kill();
}

/// Send `signal` to `root`'s process group, each of `tree` and the group
/// each of `tree` leads.
#[cfg(unix)]
fn signal_tree(root: u32, tree: &[u32], signal: i32) {
    let Ok(root) = i32::try_from(root) else { return };
    // SAFETY: plain signal delivery to processes LoTaR started.
    unsafe {
        let _ = libc::kill(-root, signal);
        for pid in tree {
            let Ok(pid) = i32::try_from(*pid) else { continue };
            if libc::getpgid(pid) == pid {
                let _ = libc::kill(-pid, signal);
            }
            let _ = libc::kill(pid, signal);
        }
    }
}

/// Whether a process of `root`'s group still runs.
#[cfg(unix)]
fn group_alive(root: u32) -> bool {
    // SAFETY: signal 0 only checks that the group exists.
    i32::try_from(root).is_ok_and(|root| unsafe { libc::kill(-root, 0) } == 0)
}

/// Whether `pid` still exists.
#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    i32::try_from(pid).is_ok_and(|pid| unsafe { libc::kill(pid, 0) } == 0)
}

/// All processes below `roots`, found through their parent links.
#[cfg(unix)]
fn descendant_pids(roots: &[u32]) -> Vec<u32> {
    // Without a process list only the root itself is stopped.
    let Ok(mut system) = sysinfo::System::new() else {
        return Vec::new();
    };
    system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (pid, process) in system.processes() {
        if let Some(parent) = process.parent() {
            children.entry(parent.as_u32()).or_default().push(pid.as_u32());
        }
    }
    let mut found = Vec::new();
    let mut queue = roots.to_vec();
    while let Some(pid) = queue.pop() {
        for child in children.get(&pid).into_iter().flatten() {
            if !found.contains(child) && !roots.contains(child) {
                found.push(*child);
                queue.push(*child);
            }
        }
    }
    found
}

/// Agent profiles defined in repository config run programs the
/// repository chose; they need a trusted workspace (DEV-259). Bare
/// `--runner` jobs and home-config profiles are the user's own choice.
fn ensure_profile_trusted(tasks_dir: &std::path::Path, req: &AgentJobCreateRequest) -> LoTaRResult<()> {
    use crate::config::trust::TrustService;
    let Some(name) = req.agent.as_deref() else {
        return Ok(());
    };
    if TrustService::profile_from_repository(tasks_dir, name) && !TrustService::allows_commands(tasks_dir) {
        return Err(LoTaRError::ValidationError(TrustService::untrusted_message(tasks_dir, &format!("agent profile '{name}'"))));
    }
    Ok(())
}

fn resolve_profile(config: &ResolvedConfig, req: &AgentJobCreateRequest) -> LoTaRResult<AgentProfileDetail> {
    let mut profile = if let Some(name) = req.agent.as_deref() {
        config.agent_profiles.get(name).ok_or_else(|| LoTaRError::ValidationError(format!("Unknown agent profile '{}'.", name)))?.clone()
    } else if let Some(runner) = req.runner.as_deref() {
        AgentProfileDetail { runner: runner.to_string(), ..Default::default() }
    } else {
        return Err(LoTaRError::ValidationError("Either agent or runner must be provided".to_string()));
    };

    // A run's own model and effort win over the profile's (DEV-213).
    let run_model = non_blank(req.model.as_deref());
    let run_effort = non_blank(req.effort.as_deref());
    if let Some(model) = run_model {
        profile.model = Some(model);
    }
    if let Some(effort) = run_effort {
        profile.effort = Some(effort);
    }
    if let Some(provider) = non_blank(req.provider.as_deref()) {
        profile.provider = Some(provider);
    }
    switch_headless_runner(&mut profile);
    if let Some(session) = req.session {
        profile.session = Some(session);
    }
    if let Some(thread_name) = non_blank(req.thread_name.as_deref()) {
        profile.thread_name = Some(thread_name);
    }
    profile.model = non_blank(profile.model.as_deref());
    profile.effort = non_blank(profile.effort.as_deref());
    profile.provider = non_blank(profile.provider.as_deref());
    if profile.runner.parse::<AgentRunnerKind>() == Ok(AgentRunnerKind::T3) {
        profile.provider = profile.provider.map(t3_provider_instance);
        for fallback in profile.usage_fallback.iter_mut().flat_map(|fallbacks| fallbacks.entries_mut()) {
            fallback.provider = t3_provider_instance(std::mem::take(&mut fallback.provider));
        }
    }
    if let Some(provider) = profile.provider.as_deref() {
        crate::services::agent_runner::validate_run_setting("provider", provider)?;
    }
    if let Some(model) = profile.model.as_deref() {
        crate::services::agent_runner::validate_run_setting("model", model)?;
    }
    if let Some(effort) = profile.effort.as_deref() {
        crate::services::agent_runner::validate_run_setting("effort", effort)?;
    }
    if let Ok(kind) = profile.runner.parse::<AgentRunnerKind>() {
        crate::services::agent_runner::check_agent_profile(kind, &profile)?;
    }
    if let Some(fallbacks) = &profile.usage_fallback {
        let headless = headless_runner(&profile.runner);
        if profile.runner.parse::<AgentRunnerKind>() != Ok(AgentRunnerKind::T3) && headless.is_none() {
            return Err(LoTaRError::ValidationError("usage_fallback requires the t3 runner or a headless agent runner, not command".to_string()));
        }
        if fallbacks.entries().is_empty() {
            return Err(LoTaRError::ValidationError("usage_fallback lists no provider".to_string()));
        }
        for fallback in fallbacks.entries() {
            if headless.is_some() && headless_runner(canonical_provider(&fallback.provider)).is_none() {
                return Err(LoTaRError::ValidationError(format!(
                    "usage_fallback on a headless profile names a headless runner such as claude, codex or antigravity, not '{}'",
                    fallback.provider
                )));
            }
            crate::services::agent_runner::validate_run_setting("provider", &fallback.provider)?;
            crate::services::agent_runner::validate_run_setting("model", &fallback.model)?;
        }
    }
    Ok(profile)
}

/// The T3 Code provider instance a t3 job's provider names: `claude` is
/// T3 Code's `claudeAgent`, which T3 Code refuses under the other name
/// (DEV-966); another name as it is.
fn t3_provider_instance(provider: String) -> String {
    if provider.eq_ignore_ascii_case("claude") { "claudeAgent".to_string() } else { provider }
}

/// A headless runner (a harnessmux agent such as `claude`, `codex` or
/// `antigravity`), which a usage fallback can replace with another one
/// (DEV-986, DEV-1085).
fn headless_runner(runner: &str) -> Option<AgentRunnerKind> {
    runner.parse::<AgentRunnerKind>().ok().filter(|kind| !matches!(kind, AgentRunnerKind::T3 | AgentRunnerKind::Command))
}

/// A headless profile's runner is its provider. A provider that names
/// another headless runner, as a usage fallback sets it, runs the job on
/// that runner (DEV-986); another provider (opencode's `anthropic`) stays. The profile's
/// `command`, `args` and `options` belong to its own runner's agent: the
/// other runner starts its own harnessmux agent without them.
fn switch_headless_runner(profile: &mut AgentProfileDetail) {
    let Some(own) = headless_runner(&profile.runner) else {
        return;
    };
    let Some(runner) = profile.provider.as_deref().map(canonical_provider).and_then(headless_runner) else {
        return;
    };
    profile.provider = None;
    if runner != own {
        profile.runner = runner.as_str().to_string();
        profile.command = None;
        profile.args.clear();
        profile.options.clear();
    }
}

fn non_blank(value: Option<&str>) -> Option<String> {
    value.map(str::trim).filter(|value| !value.is_empty()).map(str::to_string)
}

/// The instructions for a job: the base text (`agent.instructions`, or the
/// built-in default when unset) followed by the profile's own instructions.
fn resolve_agent_instructions(tasks_dir: &std::path::Path, config: &ResolvedConfig, profile: &AgentProfileDetail) -> LoTaRResult<Option<String>> {
    let base = match config.agent_instructions.as_ref() {
        Some(configured) => read_instructions(tasks_dir, configured)?,
        None => Some(DEFAULT_AGENT_INSTRUCTIONS.trim().to_string()),
    };
    let role = match profile.instructions.as_ref() {
        Some(configured) => read_instructions(tasks_dir, configured)?,
        None => None,
    };
    Ok(match (base, role) {
        (Some(base), Some(role)) => Some(format!("{base}\n\n## Instructions for this agent\n\n{role}")),
        (base, role) => base.or(role),
    })
}

fn read_instructions(tasks_dir: &std::path::Path, configured: &AgentInstructionsConfig) -> LoTaRResult<Option<String>> {
    let text = match configured {
        AgentInstructionsConfig::Inline(raw) => raw.clone(),
        AgentInstructionsConfig::File { file } => {
            let path = resolve_agent_instructions_path(tasks_dir, file)?;
            fs::read_to_string(&path)
                .map_err(|err| LoTaRError::ValidationError(format!("Failed to read agent.instructions file '{}': {}", path.display(), err)))?
        }
    };
    Ok(non_blank(Some(&text)))
}

/// Variables for `${{...}}` templates in agent instructions: the automation
/// ones (`ticket.*`, `agent.*`) plus `ticket.project`, `lotar.bin` (the CLI
/// to call) and `workspace.root` (the main checkout). Instructions carry
/// literal values because some agent CLIs refuse commands with `$VARIABLES`.
fn instruction_template(
    tasks_dir: &std::path::Path,
    config: &ResolvedConfig,
    task: &crate::api_types::TaskDTO,
    job_id: &str,
    runner_kind: AgentRunnerKind,
    agent: Option<&str>,
) -> crate::automation::template::TemplateContext {
    let repo_root = resolve_repo_root(tasks_dir);
    let branch = config.agent_worktree.enabled.then(|| build_worktree_branch(&config.agent_worktree.branch_prefix, &sanitize_worktree_token(&task.id)));
    let worktree_path = branch.as_ref().and_then(|_| {
        let root = repo_root.as_ref()?;
        resolve_worktree_root(root, config.agent_worktree.dir.as_deref()).ok().map(|dir| dir.join(sanitize_worktree_token(&task.id)))
    });
    let job = AutomationJobContext {
        job_id: job_id.to_string(),
        runner: runner_kind.as_str().to_string(),
        agent: agent.map(str::to_string),
        worktree_path: worktree_path.map(|path| path.to_string_lossy().to_string()),
        worktree_branch: branch,
        usage: None,
        assignee_at_start: None,
        error: None,
        provider: None,
        pause: None,
    };
    let workspace_root = repo_root.unwrap_or_else(|| tasks_dir.parent().unwrap_or(tasks_dir).to_path_buf());
    let lotar_bin = current_lotar_binary().map(|bin| bin.to_string_lossy().to_string()).unwrap_or_else(|| "lotar".to_string());
    let project = task.id.rsplit_once('-').map(|(project, _)| project).unwrap_or_default();
    crate::automation::template::TemplateContext::from_task(task)
        .with_job(Some(&job))
        .with_var("ticket.project", project)
        .with_var("lotar.bin", &lotar_bin)
        .with_var("workspace.root", &workspace_root.to_string_lossy())
}

/// What LoTaR knows about how this job runs and ends, so the agent neither
/// leaves work uncommitted in a worktree nor fights automation over the
/// ticket's status.
fn job_notes(tasks_dir: &std::path::Path, config: &ResolvedConfig, ticket_id: &str, is_merge_job: bool, read_only: bool, lotar_mcp: bool) -> String {
    if read_only {
        return "- This job is read-only: you can read files and search, but not edit files or run commands \
that change anything, including lotar. Don't try to update the ticket. Put your complete result in your \
final answer; LoTaR saves it as the job summary.\n"
            .to_string();
    }
    let mut notes = String::new();
    if lotar_mcp {
        notes.push_str(&format!(
            "- LoTaR's MCP server `lotar` is connected for this ticket. Prefer its tools ({}) to read and update the ticket.\n",
            crate::services::agent_runner::LOTAR_MCP_JOB_TOOLS.join(", ")
        ));
    }
    if let Some(bin) = current_lotar_binary() {
        notes.push_str(&format!("- Run the LoTaR CLI as `{}` (the build that started this job).\n", bin.display()));
    }
    if config.agent_worktree.enabled {
        let branch = build_worktree_branch(&config.agent_worktree.branch_prefix, &sanitize_worktree_token(ticket_id));
        notes.push_str(&format!(
            "- You work in a git worktree on branch `{branch}`, separate from the main checkout. Commit your work to it \
before you finish; if git refuses (a sandbox), leave the changes: LoTaR commits them when the job ends. Don't switch branches.\n"
        ));
        if is_merge_job {
            notes.push_str(&format!(
                "- This is a merge job: it succeeds only if the branch ends up in the main checkout's current branch. \
If git refuses to fast-forward the main checkout (a sandbox), leave it: LoTaR fast-forwards it when the job ends, if the branch \
is rebased onto it. If you land the work another way (for example conflicts resolved in the main checkout), start each of those \
commits' messages with `{ticket_id}`, so LoTaR counts the branch as landed. Not landed (for example a check fails on the work): \
hand the ticket back as under \"Clarifications, blockers and feedback\"; LoTaR leaves the branch unmerged.\n"
            ));
        }
    } else {
        notes.push_str("- You work in the main checkout. Leave your changes uncommitted unless the ticket or your instructions ask for a commit.\n");
    }
    if AutomationService::handles_job_end(tasks_dir, ticket_id) {
        notes.push_str(
            "- When this job ends, LoTaR's automation rules move this ticket to the next step as if you finished. \
Finished: leave status and assignee, and comment what you did. Not finished (blocked, a failure you can't fix, a decision needed): \
hand the ticket back as under \"Clarifications, blockers and feedback\", so it doesn't move on.\n",
        );
    } else {
        notes.push_str(
            "- No automation rule updates this ticket when the job ends. When you finish, set a configured status that fits \
(for example a review status) and comment what you did.\n",
        );
    }
    notes
}

fn resolve_agent_instructions_path(tasks_dir: &std::path::Path, raw: &str) -> LoTaRResult<std::path::PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LoTaRError::ValidationError("agent.instructions file path cannot be empty".to_string()));
    }

    let configured = std::path::Path::new(trimmed);
    if configured.is_absolute() {
        return Ok(configured.to_path_buf());
    }

    if configured.components().any(|component| matches!(component, std::path::Component::ParentDir)) {
        return Err(LoTaRError::ValidationError("agent.instructions file path cannot contain '..'".to_string()));
    }

    Ok(tasks_dir.join(configured))
}

/// The ticket's other agent sessions in this repository, for a job's prompt (DEV-503): the agent of another phase
/// (another profile, often another CLI) can read what they did, which the recent context only sums up.
fn earlier_sessions_text(tasks_dir: &std::path::Path, ticket_id: &str, agent_profile: Option<&str>) -> Option<String> {
    let project = crate::services::agent_runner::session_project(tasks_dir);
    let current = session_name(&project, ticket_id, agent_profile);
    let sessions = crate::services::agent_runner::earlier_sessions(&project, ticket_id, &current);
    if sessions.is_empty() {
        return None;
    }
    let mut text = String::from(
        "Each file is a harnessmux event log, one JSON object per line: `message` events are that agent's replies, \
`tool.started` its tool calls, `turn.started` the prompts it got. Read one when the recent context leaves out \
something you need.\n",
    );
    for (record, events) in sessions {
        text.push_str(&format!("- {} ({} agent, last used {}): {}\n", record.name, record.agent, record.last_used, events.display()));
    }
    Some(text)
}

/// How much of the ticket's history a job's prompt carries (DEV-620).
#[derive(Clone, Copy)]
struct PromptHistory {
    /// As before DEV-620: every stored recent-context entry, uncut, and no comments.
    full: bool,
    /// The newest recent-context entries the prompt carries.
    entries: usize,
}

/// The previous job's prompt and reply: its comments carry the rest.
const DEFAULT_CONTEXT_ENTRIES: usize = 2;
/// Where a comment or recent-context entry in the prompt is cut.
const PROMPT_EXCERPT_CHARS: usize = 1500;

fn excerpt(text: &str) -> String {
    let text = text.trim();
    let mut out: String = text.chars().take(PROMPT_EXCERPT_CHARS).collect();
    if text.chars().count() > PROMPT_EXCERPT_CHARS {
        out.push_str(" …");
    }
    out
}

/// The comments a job's prompt carries (DEV-620), oldest first: the open
/// question (the newest comment before the ticket was last handed to a
/// person, not by that person, or the newest with a question), the answer
/// to it, and the newest fix and review comments. A comment's phase is the
/// profile the ticket was last assigned to when it was written (a person
/// working on it continues that profile's phase): `@review…` is a review,
/// `@merge…` neither, any other profile a fix. Automation's comments are
/// never the newest fix or review comment, but can be the open question.
fn prompt_comments(task: &crate::api_types::TaskDTO) -> Vec<(&'static str, &crate::types::TaskComment)> {
    // Deleted comments are left out (DEV-809): a withdrawn question asks nothing.
    let comments: Vec<&crate::types::TaskComment> = crate::types::live_comments(&task.comments).map(|(_, comment)| comment).collect();
    let assignments: Vec<(&str, &str)> = task
        .history
        .iter()
        .flat_map(|entry| {
            entry.changes.iter().filter(|change| change.field == "assignee").map(|change| (entry.at.as_str(), change.new.as_deref().unwrap_or("").trim()))
        })
        .collect();
    let is_person = |name: &str| !name.is_empty() && !name.starts_with('@');
    let phase_at = |date: &str| {
        let profile = assignments.iter().take_while(|(at, _)| *at <= date).filter(|(_, name)| name.starts_with('@')).last();
        profile.map(|(_, name)| name.to_ascii_lowercase()).unwrap_or_default()
    };

    let handed_back = assignments.iter().rev().find(|(_, name)| is_person(name));
    let before_hand_back = handed_back
        .and_then(|(at, name)| comments.iter().rposition(|comment| comment.date.as_str() <= *at && comment.author.as_deref().map(str::trim) != Some(*name)));
    let with_question = comments.iter().rposition(|comment| comment.question.is_some());
    let question = before_hand_back.max(with_question);
    let answer = question.and_then(|index| {
        // The person the question's phase handed the ticket to: the hand-back can be logged just before the comment.
        let date = comments[index].date.as_str();
        let phase_start = assignments.iter().rposition(|(at, name)| *at <= date && name.starts_with('@')).unwrap_or(0);
        let asked = assignments.iter().skip(phase_start).find(|(_, name)| is_person(name)).map(|(_, name)| *name);
        comments
            .iter()
            .enumerate()
            .skip(index + 1)
            .find_map(|(i, comment)| (comment.answer.is_some() || (asked.is_some() && comment.author.as_deref().map(str::trim) == asked)).then_some(i))
    });
    let newest_in = |review: bool| {
        let in_phase = |comment: &crate::types::TaskComment| {
            let phase = phase_at(&comment.date);
            let is_review = comment.review.is_some() || phase.starts_with("@review");
            !phase.is_empty() && !phase.starts_with("@merge") && is_review == review && comment.author.as_deref() != Some("automation")
        };
        comments.iter().enumerate().rev().find(|(i, comment)| Some(*i) != question && in_phase(comment)).map(|(i, _)| i)
    };

    let mut picked: Vec<(usize, &'static str)> = Vec::new();
    let question_label = if answer.is_some() { "Question" } else { "Open question" };
    for (index, label) in [(question, question_label), (answer, "Answer"), (newest_in(false), "Newest fix comment"), (newest_in(true), "Newest review comment")]
    {
        if let Some(index) = index
            && !picked.iter().any(|(i, _)| *i == index)
        {
            picked.push((index, label));
        }
    }
    picked.sort_by_key(|(index, _)| *index);
    picked.into_iter().map(|(index, label)| (label, comments[index])).collect()
}

/// Where the epic's description in a child's prompt is cut (DEV-1062).
const EPIC_DESCRIPTION_CHARS: usize = 2000;
/// The most siblings a child's prompt lists (DEV-1062); `lotar show` lists the rest.
const EPIC_SIBLINGS: usize = 30;

/// The epic a child ticket belongs to, for its job's prompt (DEV-1062): the
/// parent's title, status and description (cut at
/// [`EPIC_DESCRIPTION_CHARS`]) and the other children's IDs, titles and
/// status, so the agent sees the whole goal and what the others do. `lookup`
/// reads a ticket; a parent or sibling it can't read keeps only its ID.
/// `None` for a ticket without a parent.
fn epic_text(task: &crate::api_types::TaskDTO, lookup: impl Fn(&str) -> Option<crate::api_types::TaskDTO>) -> Option<String> {
    let parent_id = task.relationships.parent.as_deref().map(str::trim).filter(|id| !id.is_empty())?;
    let Some(parent) = lookup(parent_id) else {
        return Some(format!("- {parent_id}: not found in this tasks root; only its ID is known.\n"));
    };
    let mut out = format!("- ID: {}\n- Title: {}\n- Status: {}\n", parent.id, parent.title, parent.status);
    if let Some(desc) = parent.description.as_deref().map(str::trim).filter(|desc| !desc.is_empty()) {
        let cut = desc.chars().count() > EPIC_DESCRIPTION_CHARS;
        out.push_str("- Description");
        if cut {
            out.push_str(&format!(" (cut at {EPIC_DESCRIPTION_CHARS} characters; in full: `lotar show {}`)", parent.id));
        }
        out.push_str(":\n");
        out.push_str(&desc.chars().take(EPIC_DESCRIPTION_CHARS).collect::<String>());
        if cut {
            out.push_str(" …");
        }
        out.push('\n');
    }
    let siblings: Vec<&String> = parent.relationships.children.iter().filter(|id| id.trim() != task.id).collect();
    if !siblings.is_empty() {
        out.push_str("- Other children:\n");
        for id in siblings.iter().take(EPIC_SIBLINGS) {
            match lookup(id) {
                Some(sibling) => out.push_str(&format!("  - {}: {} ({})\n", sibling.id, sibling.title, sibling.status)),
                None => out.push_str(&format!("  - {id}: not found\n")),
            }
        }
        if siblings.len() > EPIC_SIBLINGS {
            out.push_str(&format!("  - and {} more: `lotar show {}`\n", siblings.len() - EPIC_SIBLINGS, parent.id));
        }
    }
    Some(out)
}

/// [`epic_text`] for a parent in another repository (`repo:ID`, DEV-1063):
/// its title and status, read with [`crate::services::external_tasks::resolve`],
/// or why it can't be read. `None` when the parent is local or unset.
fn cross_repo_epic_text(tasks_dir: &std::path::Path, task: &crate::api_types::TaskDTO) -> Option<String> {
    use crate::services::external_tasks;
    let parent = task.relationships.parent.as_deref().filter(|parent| external_tasks::parse(parent).is_some())?;
    Some(match external_tasks::resolve(tasks_dir, parent) {
        Ok(epic) => format!(
            "- ID: {}\n- Title: {}\n- Status: {}\n- In another repository; its description and children: `lotar show {}` there\n",
            epic.reference, epic.title, epic.status, epic.reference
        ),
        Err(reason) => format!("- {}: can't be read ({reason}); only its ID is known.\n", parent.trim()),
    })
}

/// The parts of a job's prompt that don't come from the ticket itself.
#[derive(Default, Clone, Copy)]
struct PromptParts<'a> {
    earlier_sessions: Option<&'a str>,
    instructions: Option<&'a str>,
    job_notes: Option<&'a str>,
    /// [`epic_text`]: the ticket's parent and siblings.
    epic: Option<&'a str>,
}

fn build_prompt(
    task: &crate::api_types::TaskDTO,
    user_prompt: &str,
    context: Option<&crate::services::agent_context_service::AgentContextFile>,
    history: PromptHistory,
    parts: PromptParts<'_>,
) -> JobPrompt {
    let PromptParts { earlier_sessions, instructions, job_notes, epic } = parts;
    let mut out = JobPrompt::default();
    if let Some(instructions) = instructions {
        let trimmed = instructions.trim();
        if !trimmed.is_empty() {
            out.section("Agent instructions");
            out.push_str("Agent instructions:\n");
            out.push_str(trimmed);
            out.push_str("\n\n");
        }
    }
    if let Some(notes) = job_notes.map(str::trim).filter(|notes| !notes.is_empty()) {
        out.section("This job");
        out.push_str("This job:\n");
        out.push_str(notes);
        out.push_str("\n\n");
    }
    out.section("Ticket context");
    out.push_str("Ticket context:\n");
    out.push_str(&format!("- ID: {}\n", task.id));
    // Every turn's prompt carries it, so a T3 Code thread links back to the ticket (DEV-849).
    if let Some(url) = task.url.as_deref() {
        out.push_str(&format!("- Link: {url}\n"));
    }
    out.push_str(&format!("- Title: {}\n", task.title));
    out.push_str(&format!("- Status: {}\n", task.status));
    out.push_str(&format!("- Priority: {}\n", task.priority));
    out.push_str(&format!("- Type: {}\n", task.task_type));
    if !task.tags.is_empty() {
        out.push_str(&format!("- Tags: {}\n", task.tags.join(", ")));
    }
    if let Some(desc) = task.description.as_deref()
        && !desc.trim().is_empty()
    {
        out.push_str("- Description:\n");
        out.push_str(desc);
        out.push('\n');
    }

    if !task.relationships.is_empty() {
        out.push('\n');
        out.section("Relationships");
        out.push_str("Relationships:\n");
        if !task.relationships.depends_on.is_empty() {
            out.push_str(&format!("- Depends on: {}\n", task.relationships.depends_on.join(", ")));
        }
        if !task.relationships.blocks.is_empty() {
            out.push_str(&format!("- Blocks: {}\n", task.relationships.blocks.join(", ")));
        }
        if !task.relationships.related.is_empty() {
            out.push_str(&format!("- Related: {}\n", task.relationships.related.join(", ")));
        }
        if let Some(parent) = task.relationships.parent.as_ref() {
            out.push_str(&format!("- Parent: {}\n", parent));
        }
        if !task.relationships.children.is_empty() {
            out.push_str(&format!("- Children: {}\n", task.relationships.children.join(", ")));
        }
        if !task.relationships.fixes.is_empty() {
            out.push_str(&format!("- Fixes: {}\n", task.relationships.fixes.join(", ")));
        }
        if let Some(duplicate_of) = task.relationships.duplicate_of.as_ref() {
            out.push_str(&format!("- Duplicate of: {}\n", duplicate_of));
        }
    }

    if let Some(epic) = epic {
        out.push('\n');
        out.section("Epic");
        out.push_str("Epic (this ticket's parent; its goal is the whole work, the other children do the rest of it):\n");
        out.push_str(epic);
    }

    let live_count = crate::types::live_comments(&task.comments).count();
    if !history.full && live_count > 0 {
        let picked = prompt_comments(task);
        let shown = if picked.is_empty() {
            ". ".to_string()
        } else {
            format!("; below the open question and the newest fix and review comments, each cut at {PROMPT_EXCERPT_CHARS} characters. ")
        };
        out.push('\n');
        out.section("Comments");
        out.push_str(&format!(
            "Comments ({} on the ticket{shown}All of them, each cut to one line: `lotar show {id} --brief`; one in full: `lotar show {id} --comment <N>`; the history: `lotar task timeline {id}`){}\n",
            live_count,
            if picked.is_empty() { "" } else { ":" },
            id = task.id
        ));
        for (label, comment) in picked {
            let author = comment.author.as_deref().unwrap_or("unknown");
            out.push_str(&format!("- {label}, by {author}, {}:\n{}\n", comment.date, excerpt(&comment.text)));
        }
    }

    if let Some(ctx) = context
        && !ctx.messages.is_empty()
    {
        if history.full {
            out.push('\n');
            out.section("Recent context");
            out.push_str("Recent context:\n");
            for msg in &ctx.messages {
                out.push_str(&format!("- {}: {}\n", msg.role, msg.content));
            }
        } else if history.entries > 0 {
            let start = ctx.messages.len().saturating_sub(history.entries);
            out.push('\n');
            out.section("Recent context");
            out.push_str(&format!(
                "Recent context (the newest {} of {} prompts and replies, each cut at {PROMPT_EXCERPT_CHARS} characters):\n",
                ctx.messages.len() - start,
                ctx.messages.len()
            ));
            for msg in &ctx.messages[start..] {
                out.push_str(&format!("- {}: {}\n", msg.role, excerpt(&msg.content)));
            }
        }
    }
    if let Some(sessions) = earlier_sessions {
        out.push('\n');
        out.section("Earlier agent sessions on this ticket");
        out.push_str("Earlier agent sessions on this ticket:\n");
        out.push_str(sessions);
    }

    out.push('\n');
    out.section("User request");
    out.push_str("User request:\n");
    out.push_str(user_prompt.trim());
    out.push('\n');

    out
}

/// The running `lotar` executable, when this process is one (not a test
/// harness or another host embedding the library).
fn current_lotar_binary() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let stem = exe.file_stem()?.to_str()?;
    (stem == "lotar").then_some(exe)
}

/// Directories outside the working directory that a workspace-permission
/// job may write: the tasks directory and the repository's git data (also
/// when `.git` is a file, as in a submodule). A merge job gets the main
/// checkout instead, since merging updates it.
fn extra_writable_dirs(working_dir: &std::path::Path, tasks_dir: &std::path::Path, is_merge_job: bool) -> Vec<std::path::PathBuf> {
    let canonical = |path: &std::path::Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let work = canonical(working_dir);
    let mut dirs = vec![canonical(tasks_dir)];
    if let Some(repo_root) = resolve_repo_root(tasks_dir) {
        if is_merge_job {
            dirs.push(canonical(&repo_root));
        } else if let Ok(git_dir) = verified_common_dir(&repo_root) {
            dirs.push(canonical(&git_dir));
        }
    }
    dirs.retain(|dir| !dir.starts_with(&work));
    dirs.dedup();
    dirs
}

struct WorktreeContext {
    working_dir: std::path::PathBuf,
    worktree_path: Option<std::path::PathBuf>,
    worktree_branch: Option<String>,
    /// Why the job runs in this worktree, for the job log.
    note: Option<String>,
}

fn prepare_worktree(tasks_dir: &std::path::Path, ticket_id: &str, config: &ResolvedConfig) -> LoTaRResult<WorktreeContext> {
    let repo_root = resolve_repo_root(tasks_dir).ok_or_else(|| LoTaRError::ValidationError("Git repository not found".to_string()))?;

    let mut context = WorktreeContext { working_dir: repo_root.clone(), worktree_path: None, worktree_branch: None, note: None };

    if !config.agent_worktree.enabled {
        return Ok(context);
    }
    let repo_common = verified_common_dir(&repo_root).map_err(LoTaRError::IoError)?;

    let worktree_root = resolve_worktree_root(&repo_root, config.agent_worktree.dir.as_deref())?;
    let build_root = resolve_build_root(&repo_root, config.agent_worktree.build_root.as_deref())?;
    let ticket_token = sanitize_worktree_token(ticket_id);
    let branch = build_worktree_branch(&config.agent_worktree.branch_prefix, &ticket_token);
    // Worktree is per-ticket, not per-job. All phases for a ticket share the same worktree.
    let worktree_path = worktree_root.join(&ticket_token);

    if !branch_exists(&repo_root, &branch) {
        run_git_command(&repo_root, &["branch", &branch])?;
    }

    // Check if worktree already exists (reuse from previous phase)
    if worktree_path.exists() && worktree_path.join(".git").exists() {
        let actual = fs::canonicalize(&worktree_path).map_err(LoTaRError::IoError)?;
        let root = fs::canonicalize(&repo_root).map_err(LoTaRError::IoError)?;
        let head = git_command(&actual).args(["symbolic-ref", "--quiet", "HEAD"]).current_dir(&actual).output().map_err(LoTaRError::IoError)?;
        if actual == root
            || verified_common_dir(&actual).map_err(LoTaRError::IoError)? != repo_common
            || !head.status.success()
            || String::from_utf8_lossy(&head.stdout).trim() != format!("refs/heads/{branch}")
        {
            return Err(LoTaRError::ValidationError("Existing worktree is not the isolated ticket branch".into()));
        }
        // Worktree already set up for this ticket, reuse it
        context.note = restore_mass_deletion(&repo_root, &worktree_path)?;
        context.working_dir = worktree_path.clone();
        context.worktree_path = Some(worktree_path);
        context.worktree_branch = Some(branch);
        return Ok(context);
    }

    // The ticket's branch checked out in another worktree, one made by hand
    // or a T3 Code thread's from before DEV-652 (DEV-581): git checks a
    // branch out in one worktree only, so the job runs there.
    if let Some(path) =
        linked_worktrees(&repo_root)?.into_iter().find_map(|(path, on)| (on.as_deref() == Some(branch.as_str()) && path.is_dir()).then_some(path))
    {
        if verified_common_dir(&path).map_err(LoTaRError::IoError)? != repo_common {
            return Err(LoTaRError::ValidationError("Worktree belongs to a different repository".into()));
        }
        let note = format!("{branch} is checked out in the worktree {}, so this job runs there.", path.display());
        context.note = Some(match restore_mass_deletion(&repo_root, &path)? {
            Some(restored) => format!("{note} {restored}"),
            None => note,
        });
        context.working_dir = path.clone();
        context.worktree_path = Some(path);
        context.worktree_branch = Some(branch);
        return Ok(context);
    }

    let cleared = clear_leftover_build_output(&worktree_path)?;
    std::fs::create_dir_all(&worktree_root).map_err(LoTaRError::IoError)?;
    let worktree_arg = worktree_path.to_string_lossy().to_string();
    run_git_command(&repo_root, &["worktree", "add", &worktree_arg, &branch])?;
    if verified_common_dir(&worktree_path).map_err(LoTaRError::IoError)? != repo_common {
        return Err(LoTaRError::ValidationError("Worktree belongs to a different repository".into()));
    }
    let build_dir = build_root.map(|root| root.join(repo_root.file_name().unwrap_or_default()).join(&ticket_token));
    let cloned = clone_build_output(&repo_root, &config.agent_worktree.branch_prefix, &branch, &worktree_path, build_dir.as_deref());
    context.note = Some(match cleared {
        Some(cleared) => format!("{cleared} {cloned}"),
        None => cloned,
    });

    context.working_dir = worktree_path.clone();
    context.worktree_path = Some(worktree_path);
    context.worktree_branch = Some(branch);
    Ok(context)
}

/// More tracked files than this missing from a worktree is a mass deletion
/// no agent job makes uncommitted: a `git worktree remove` cut off half way
/// (DEV-1037).
const MASS_DELETION: usize = 100;

/// The tracked files missing from `worktree`'s checkout, deleted or `git
/// rm`'d but not committed.
fn deleted_files(worktree: &std::path::Path) -> LoTaRResult<Vec<String>> {
    let listed = git_stdout(worktree, &["diff", "HEAD", "--name-only", "--diff-filter=D", "--no-renames", "-z"])?;
    Ok(listed.split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect())
}

/// A reused worktree missing more than `MASS_DELETION` tracked files lost
/// them to an interrupted removal, not to an agent (DEV-1037). Without
/// commits of its own beyond the main checkout's branch, the files come back
/// from the branch; with commits, the job refuses to start, as restoring
/// could hide a deletion that belongs to them. Returns the note for the job
/// log.
fn restore_mass_deletion(repo_root: &std::path::Path, worktree: &std::path::Path) -> LoTaRResult<Option<String>> {
    let deleted = deleted_files(worktree)?;
    if deleted.len() <= MASS_DELETION {
        return Ok(None);
    }
    let main = git_stdout(repo_root, &["rev-parse", "HEAD"])?;
    let ahead = git_stdout(worktree, &["rev-list", "--count", &format!("{}..HEAD", main.trim())])?;
    if ahead.trim() != "0" {
        return Err(LoTaRError::ValidationError(format!(
            "{} tracked files are missing from the worktree {}, and its branch has commits beyond main: restore them (git restore --source=HEAD --staged --worktree .) or remove the worktree, then start the job again.",
            deleted.len(),
            worktree.display()
        )));
    }
    for chunk in deleted.chunks(MASS_DELETION) {
        let mut args = vec!["--literal-pathspecs", "restore", "--source=HEAD", "--staged", "--worktree", "--"];
        args.extend(chunk.iter().map(String::as_str));
        git_stdout(worktree, &args).map_err(|err| {
            LoTaRError::ValidationError(format!(
                "{} tracked files are missing from the worktree {} and LoTaR could not restore them: {err}",
                deleted.len(),
                worktree.display()
            ))
        })?;
    }
    Ok(Some(format!("Restored {} tracked files missing from the worktree {} (an interrupted removal, DEV-1037).", deleted.len(), worktree.display())))
}

/// The ticket's folder without a worktree in it, left by a removed one,
/// fails `git worktree add` ("already exists") on every job of the ticket
/// (DEV-780). One holding nothing but `target/` is build output written
/// after the removal (a test run's `junit.xml`), so it goes; anything else
/// in it stays for git to refuse. Returns the note for the job log.
fn clear_leftover_build_output(worktree: &std::path::Path) -> LoTaRResult<Option<String>> {
    let Ok(entries) = fs::read_dir(worktree) else { return Ok(None) };
    let names: Vec<_> = entries.flatten().map(|entry| entry.file_name()).collect();
    if names.len() != 1 || names[0] != "target" || !fs::symlink_metadata(worktree.join("target")).is_ok_and(|meta| meta.is_dir()) {
        return Ok(None);
    }
    fs::remove_dir_all(worktree).map_err(LoTaRError::IoError)?;
    Ok(Some(format!("Removed the leftover folder {} (only target/, no worktree).", worktree.display())))
}

/// A new worktree starts from a copy-on-write clone of the ticket's newest
/// build (DEV-635): `target/` of an earlier worktree of the ticket (its T3
/// Code threads'), the one built last, else of the main checkout. Only
/// `clonefile(2)` clones; a full copy would cost the disk the clone saves,
/// so on failure the job builds cold. With `build_dir`, the build goes there
/// and `target` links to it (DEV-762): a link, not `CARGO_TARGET_DIR`, as
/// T3 Code threads don't get the job's environment and scripts name
/// `target/`. Returns the note for the job log.
fn clone_build_output(repo_root: &std::path::Path, prefix: &str, branch: &str, worktree: &std::path::Path, build_dir: Option<&std::path::Path>) -> String {
    let build = |dir: &std::path::Path| dir.join("target");
    let has_build = |dir: &std::path::Path| fs::metadata(build(dir)).is_ok_and(|meta| meta.is_dir());
    // `target/` itself changes only when an entry is added; cargo rewrites
    // `.rustc_info.json` and the profile directories on every build.
    let built_at = |dir: &std::path::Path| {
        fs::read_dir(build(dir)).into_iter().flatten().flatten().filter_map(|entry| entry.metadata().and_then(|meta| meta.modified()).ok()).max()
    };
    let link = build(worktree);
    if fs::symlink_metadata(&link).is_ok() {
        return "The new worktree has a target/ already; nothing cloned.".to_string();
    }
    let mut note = String::new();
    // Git ignores a link only by a pattern without the trailing slash.
    let build_dir = build_dir.filter(|_| {
        let ignored = git_command(worktree).args(["check-ignore", "--quiet", "target"]).current_dir(worktree).status().is_ok_and(|status| status.success());
        if !ignored {
            note = "agent.worktree.build_root needs `target` git-ignored as a link (`/target`, not `target/`); the build stays in the worktree. ".into();
        }
        ignored
    });
    let to = match build_dir {
        Some(dir) => {
            if let Err(err) = link_build_dir(&link, dir) {
                return format!("Couldn't link target/ to {}: {err}; this job builds cold.", dir.display());
            }
            if fs::symlink_metadata(dir).is_ok() {
                return format!("target/ links to {}, which holds a build already.", dir.display());
            }
            dir.to_path_buf()
        }
        None => link,
    };
    let into = build_dir.map(|dir| format!(" into {}", dir.display())).unwrap_or_default();
    // A link to the build root always gets its folder, if only an empty one.
    let cold = |message: String| {
        if build_dir.is_some() {
            let _ = fs::create_dir_all(&to);
        }
        format!("{note}{message}")
    };
    let new = fs::canonicalize(worktree).unwrap_or_else(|_| worktree.to_path_buf());
    let earlier = agent_worktrees(repo_root, prefix)
        .unwrap_or_default()
        .into_iter()
        .filter(|tree| tree.ticket_branch == branch && fs::canonicalize(&tree.path).is_ok_and(|path| path != new) && has_build(&tree.path))
        .max_by_key(|tree| built_at(&tree.path))
        .map(|tree| tree.path);
    let Some(source) = earlier.or_else(|| has_build(repo_root).then(|| repo_root.to_path_buf())) else {
        return cold("No target/ to clone in an earlier worktree of the ticket or in the main checkout; this job builds cold.".to_string());
    };
    // The source's own build root, if it links to one.
    let from = fs::canonicalize(build(&source)).unwrap_or_else(|_| build(&source));
    if build_dir.is_some() && !same_volume(&from, to.parent().unwrap_or(&to)) {
        return cold(format!("{} and the build root are on different volumes, so nothing is cloned; this job builds cold{into}.", from.display()));
    }
    match clonefile(&from, &to) {
        Ok(()) => format!("{note}Cloned target/ from {}{into} (copy-on-write).", source.display()),
        Err(err) => {
            let _ = fs::remove_dir_all(&to);
            cold(format!("Couldn't clone target/ from {}: {err}; this job builds cold.", source.display()))
        }
    }
}

/// `link` (a worktree's `target`) to `dir`, whose parent it makes.
fn link_build_dir(link: &std::path::Path, dir: &std::path::Path) -> std::io::Result<()> {
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    symlink_dir(dir, link)
}

#[cfg(unix)]
fn symlink_dir(dir: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(dir, link)
}

#[cfg(windows)]
fn symlink_dir(dir: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(dir, link)
}

/// Whether both paths are on one file system, as a clone needs.
#[cfg(unix)]
fn same_volume(a: &std::path::Path, b: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!((fs::metadata(a), fs::metadata(b)), (Ok(a), Ok(b)) if a.dev() == b.dev())
}

#[cfg(not(unix))]
fn same_volume(_a: &std::path::Path, _b: &std::path::Path) -> bool {
    false
}

/// `agent.worktree.build_root` (DEV-762) resolved as `agent.worktree.dir`:
/// absolute, or relative to the main checkout's parent folder.
pub(crate) fn resolve_build_root(repo_root: &std::path::Path, configured: Option<&str>) -> LoTaRResult<Option<std::path::PathBuf>> {
    let Some(raw) = configured.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    let path = std::path::Path::new(raw);
    if path.components().any(|component| matches!(component, std::path::Component::ParentDir)) {
        return Err(LoTaRError::ValidationError("agent.worktree.build_root cannot contain '..'".to_string()));
    }
    Ok(Some(if path.is_absolute() { path.to_path_buf() } else { repo_root.parent().unwrap_or(repo_root).join(path) }))
}

/// The folder in the build root a worktree's `target` links to (DEV-762):
/// `<build_root>/<repo>/<worktree folder>`, as `clone_build_output` makes
/// it. Found from the link, so it holds when the setting changed since.
pub fn build_root_dir(repo_root: &std::path::Path, worktree: &std::path::Path) -> Option<std::path::PathBuf> {
    let link = worktree.join("target");
    if !fs::symlink_metadata(&link).ok()?.file_type().is_symlink() {
        return None;
    }
    let dir = fs::read_link(&link).ok()?;
    let folder = fs::symlink_metadata(&dir).ok()?;
    (dir.is_absolute()
        && folder.is_dir()
        && dir.file_name() == worktree.file_name()
        && dir.parent().and_then(std::path::Path::file_name) == repo_root.file_name()
        && !dir.starts_with(repo_root)
        && !dir.starts_with(worktree))
    .then_some(dir)
}

/// The suffix part of a build root folder `remove_build_output` parked to
/// delete: `.<worktree folder>.lotar-cleanup-<job>`.
const PARKED_BUILD_MARKER: &str = ".lotar-cleanup-";

/// Delete what a cut-off removal or cleanup left in the repository's build
/// root folder (DEV-778): parked `.<name>.lotar-cleanup-<job>` folders and
/// `<name>` folders of worktrees that are gone. It sweeps the folder of
/// `agent.worktree.build_root` and the one a removed worktree's `target`
/// linked to (`linked`), when they differ. A folder stays while a worktree
/// of the repository (the main checkout included) is named after it, links
/// `target` to it, or is being added (its folder exists in
/// `agent.worktree.dir` or beside a listed worktree); when git can't list
/// the worktrees, nothing goes. A failed delete is a warning.
pub fn sweep_build_root(repo_root: &std::path::Path, config: &ResolvedConfig, linked: Option<&std::path::Path>) {
    sweep_build_roots(repo_root, std::slice::from_ref(config), linked);
}

/// [`sweep_build_root`] over several configs (DEV-841: the global one and
/// each project's): every resolved build root once, and a folder in any
/// of their `agent.worktree.dir` counts as a worktree being added.
pub fn sweep_build_roots(repo_root: &std::path::Path, configs: &[ResolvedConfig], linked: Option<&std::path::Path>) {
    let Some(repo_name) = repo_root.file_name() else {
        return;
    };
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    for config in configs {
        if let Ok(Some(root)) = resolve_build_root(repo_root, config.agent_worktree.build_root.as_deref()) {
            dirs.push(root.join(repo_name));
        }
    }
    if let Some(dir) = linked.and_then(std::path::Path::parent).filter(|dir| dir.file_name() == Some(repo_name)) {
        dirs.push(dir.to_path_buf());
    }
    let dirs: Vec<_> = dirs.into_iter().filter_map(|dir| fs::canonicalize(dir).ok()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    if dirs.is_empty() {
        return;
    }
    let Ok(worktrees) = worktree_paths(repo_root) else {
        return;
    };
    let names: std::collections::HashSet<_> = worktrees.iter().filter_map(|path| path.file_name()).collect();
    let builds: std::collections::HashSet<_> = worktrees.iter().filter_map(|path| fs::canonicalize(path.join("target")).ok()).collect();
    let worktree_roots: Vec<_> = configs.iter().filter_map(|config| resolve_worktree_root(repo_root, config.agent_worktree.dir.as_deref()).ok()).collect();
    let places: std::collections::HashSet<_> =
        worktrees.iter().filter_map(|path| path.parent()).chain(worktree_roots.iter().map(std::path::PathBuf::as_path)).collect();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
                continue;
            }
            let leftover = match name.to_string_lossy().strip_prefix('.') {
                Some(hidden) => hidden.contains(PARKED_BUILD_MARKER),
                None => {
                    !names.contains(name.as_os_str()) && !builds.contains(&path) && !places.iter().any(|place| fs::symlink_metadata(place.join(&name)).is_ok())
                }
            };
            if leftover
                && let Err(err) = fs::remove_dir_all(&path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!("[lotar][warn] Could not delete the leftover build {}: {err}", path.display());
            }
        }
    }
}

/// A command (`cargo clean`) deleted the worktree's `target` link instead
/// of what it points to: empty the build root folder and link it again.
pub fn relink_build_root_dir(worktree: &std::path::Path, dir: &std::path::Path) -> std::io::Result<()> {
    let link = worktree.join("target");
    if fs::symlink_metadata(&link).is_ok() {
        return Ok(());
    }
    fs::remove_dir_all(dir)?;
    fs::create_dir(dir)?;
    symlink_dir(dir, &link)
}

/// Clone a directory tree copy-on-write (APFS); other filesystems fail.
#[cfg(target_os = "macos")]
fn clonefile(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both are NUL-terminated paths that outlive the call.
    if unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), 0) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(not(target_os = "macos"))]
fn clonefile(_from: &std::path::Path, _to: &std::path::Path) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "clonefile(2) isn't available on this system"))
}

/// A T3 Code thread runs on the T3 server and doesn't get the job's
/// environment (`LOTAR_TASKS_DIR`), so its lotar commands name the tasks
/// folder; in a worktree they would otherwise change the worktree's copy.
/// Threads of jobs before DEV-652 ran in worktrees T3 Code made, on
/// branches of their own (DEV-583), so the notes name those of the ticket
/// that hold uncommitted work. They stay there after a job carried them
/// over or dropped them, so the note leaves them to a job that takes the
/// work over; a merge job doesn't get it (DEV-608).
fn t3_thread_notes(tasks_dir: &std::path::Path, config: &ResolvedConfig, ticket_id: &str, is_merge_job: bool, reporter: Option<&str>) -> String {
    let dir = fs::canonicalize(tasks_dir).unwrap_or_else(|_| tasks_dir.to_path_buf());
    let mut notes = format!(
        "- A T3 Code thread doesn't get LoTaR's environment: add `--tasks-dir \"{}\"` to every lotar command, \
so it changes the ticket in the main checkout, not a worktree copy.\n",
        dir.display()
    );
    // Nor the job's reporter (DEV-853): the agent sets it per command.
    match reporter {
        Some("") => {}
        Some(name) => notes.push_str(&format!(
            "- Put `{REPORTER_VAR}={}` in front of every lotar command, so your comments and tickets carry the agent's name, not the person's.\n",
            shell_word(name)
        )),
        None => notes.push_str(&format!(
            "- Put `{REPORTER_VAR}=<your agent name>` (`claude`, `codex`) in front of every lotar command, so your comments and tickets carry the agent's name, not the person's.\n"
        )),
    }
    if is_merge_job {
        return notes;
    }
    for (path, branch) in uncommitted_ticket_worktrees(tasks_dir, config, ticket_id) {
        let shown = path.display();
        notes.push_str(&format!(
            "- An earlier job on this ticket left uncommitted changes in `{shown}` (branch `{branch}`), outside your worktree. \
A job that takes the work over (a fix or rework) reads them there (`git -C \"{shown}\" status`, `git -C \"{shown}\" diff`) \
and carries over what it still needs; a later job may have carried them over or dropped them already, so check the ticket's \
commits and comments first. A review job leaves them alone. Leave that worktree as it is.\n"
        ));
    }
    notes
}

/// The worktrees of the T3 Code thread branches made from the ticket's
/// branch, or detached from it, that have uncommitted changes, with their
/// branches. The worktree that has the ticket's branch checked out is the
/// job's own.
fn uncommitted_ticket_worktrees(tasks_dir: &std::path::Path, config: &ResolvedConfig, ticket_id: &str) -> Vec<(std::path::PathBuf, String)> {
    if !config.agent_worktree.enabled {
        return Vec::new();
    }
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return Vec::new();
    };
    let ticket_branch = build_worktree_branch(&config.agent_worktree.branch_prefix, &sanitize_worktree_token(ticket_id));
    let worktrees = agent_worktrees(&repo_root, &config.agent_worktree.branch_prefix).unwrap_or_default();
    worktrees
        .into_iter()
        .filter(|worktree| worktree.ticket_branch == ticket_branch && (worktree.detached || worktree.branch != ticket_branch))
        .filter(|worktree| {
            let status = git_command(&worktree.path).args(["status", "--porcelain"]).output();
            status.is_ok_and(|status| status.status.success() && !status.stdout.is_empty())
        })
        .map(|worktree| (fs::canonicalize(&worktree.path).unwrap_or(worktree.path), worktree.branch))
        .collect()
}

/// The branch of a ticket, other than `except`, whose work missing from the
/// main checkout's branch is newest: `ticket_branch`, a branch traced to it
/// (`BranchOwners`) or one a job of the ticket logged (T3 Code may rename
/// the branch it was given), newest tip first, the ticket's branch on a
/// tie. A branch whose work landed, also rebased, doesn't count, nor does
/// one main supersedes (`superseded_removal`): a merge that rebased and
/// amended the fix leaves earlier copies whose content differs. A branch
/// counted only for its logged name must still hold the ticket's work
/// (`holds_logged_work`): cleanup frees the name, and T3 Code may give it to
/// another ticket's thread (DEV-612).
fn unlanded_ticket_branch(tasks_dir: &std::path::Path, ticket_id: &str, prefix: &str, except: Option<&str>) -> Option<String> {
    let repo_root = resolve_repo_root(tasks_dir)?;
    let ticket_branch = build_worktree_branch(prefix, &sanitize_worktree_token(ticket_id));
    let refs = git_stdout(&repo_root, &["for-each-ref", "--format=%(committerdate:unix) %(refname:short)", "refs/heads/"]).ok()?;
    let main = git_stdout(&repo_root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).ok().map(|branch| branch.trim().to_string());
    let owners = BranchOwners::load(&repo_root, prefix);
    let jobs: Vec<_> = saved_jobs(tasks_dir).into_iter().filter(|job| job.header.ticket_id == ticket_id).collect();
    let commits: Vec<&str> = jobs.iter().filter_map(|job| job.status.as_ref()?.ticket_commit.as_deref()).collect();
    let logged = logged_branches(&jobs);
    refs.lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, branch)| main.as_deref() != Some(*branch) && except != Some(*branch))
        .filter(|(_, branch)| {
            *branch == ticket_branch
                || owners.ticket_branch_of(branch).as_deref() == Some(ticket_branch.as_str())
                || (logged.contains(branch) && holds_logged_work(&repo_root, branch, ticket_id, &commits))
        })
        .filter(|(_, branch)| !branch_landed(&repo_root, branch).unwrap_or(true))
        .filter(|(_, branch)| {
            rev_parse(&repo_root, &format!("refs/heads/{branch}")).is_some_and(|tip| superseded_removal(&repo_root, &tip, ticket_id, branch).is_none())
        })
        .max_by_key(|(date, branch)| (date.parse::<i64>().unwrap_or(0), *branch == ticket_branch))
        .map(|(_, branch)| branch.to_string())
}

/// Whether `branch`, a name a job of `ticket_id` logged, still holds the
/// ticket's work: its tip descends from a `commits` entry the jobs logged
/// that main lacks, or a commit main lacks names the ticket first in its
/// subject (`TEST-1 fix`, `TEST-1: fix`, `TEST-1-fix`). A state git can't
/// judge doesn't count.
fn holds_logged_work(repo_root: &std::path::Path, branch: &str, ticket_id: &str, commits: &[&str]) -> bool {
    let tip = format!("refs/heads/{branch}");
    let ancestor =
        |commit: &str, of: &str| git_command(repo_root).args(["merge-base", "--is-ancestor", commit, of]).status().is_ok_and(|status| status.success());
    if commits.iter().any(|commit| ancestor(commit, &tip) && !ancestor(commit, "HEAD")) {
        return true;
    }
    let names_ticket = |subject: &str| {
        subject.get(..ticket_id.len()).is_some_and(|start| start.eq_ignore_ascii_case(ticket_id))
            && !subject.get(ticket_id.len()..).and_then(|rest| rest.chars().next()).is_some_and(char::is_alphanumeric)
    };
    git_stdout(repo_root, &["log", "--format=%s", &format!("HEAD..{tip}")]).is_ok_and(|subjects| subjects.lines().any(names_ticket))
}

/// Point the ticket's branch at the ticket's branch with the newest work
/// missing from the main checkout (DEV-602), before a job plans its
/// worktree: a thread before DEV-652 could commit on an earlier thread's branch (`t3/<topic>`)
/// while the ticket's branch stays behind, and the review and merge then
/// start from nothing. The ticket's branch stays when it has work of its
/// own that the newer branch doesn't build on and no branch outside the
/// ticket's thread branches keeps (DEV-687: a thread rebased it and kept
/// the old commit on a backup branch; DEV-689). `Ok(Some(note))` when it
/// moved; `Err` when git refused to move it.
fn follow_ticket_work(tasks_dir: &std::path::Path, ticket_id: &str, config: &ResolvedConfig) -> Result<Option<String>, String> {
    if !config.agent_worktree.enabled {
        return Ok(None);
    }
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return Ok(None);
    };
    let prefix = &config.agent_worktree.branch_prefix;
    let ticket_branch = build_worktree_branch(prefix, &sanitize_worktree_token(ticket_id));
    let Some(holder) = unlanded_ticket_branch(tasks_dir, ticket_id, prefix, None).filter(|holder| *holder != ticket_branch) else {
        return Ok(None);
    };
    if let Some(ticket_tip) = rev_parse(&repo_root, &format!("refs/heads/{ticket_branch}")) {
        let builds_on = git_command(&repo_root).args(["merge-base", "--is-ancestor", &ticket_tip, &format!("refs/heads/{holder}")]).status();
        if !builds_on.is_ok_and(|status| status.success())
            && !branch_landed(&repo_root, &ticket_branch).unwrap_or(false)
            && branch_keeping(tasks_dir, &repo_root, &ticket_tip, ticket_id, &ticket_branch).is_none()
        {
            return Ok(None);
        }
    }
    let moved = move_ticket_branch(tasks_dir, &repo_root, ticket_id, &ticket_branch, &holder, None, None)
        .map_err(|err| format!("{ticket_branch} can't move to {holder}, which holds {ticket_id}'s newest work that isn't in the main checkout: {err}"))?;
    let tip = rev_parse(&repo_root, &format!("refs/heads/{holder}")).unwrap_or_default();
    Ok(match moved {
        BranchMove::Already => None,
        BranchMove::Moved(kept) => Some(format!(
            "Pointed {ticket_branch} at {holder} ({}), which holds {ticket_id}'s newest work that isn't in the main checkout's branch, so this job starts from it.{}",
            tip.get(..12).unwrap_or(&tip),
            kept_note(kept.as_deref(), &holder)
        )),
        BranchMove::Stayed(why) => Some(why),
    })
}

/// What `move_ticket_branch` did with the ticket's branch.
enum BranchMove {
    /// It was at the commit already.
    Already,
    /// It moved; the branch named keeps the commits it held that the new
    /// tip lacks.
    Moved(Option<String>),
    /// It stays where it is, for the reason given: the job's work is in the
    /// main checkout.
    Stayed(String),
}

/// Move `ticket_branch` to the tip of `thread_branch`, or create it there.
/// `Already` when it is there already; an error when it holds a commit
/// the thread's branch lacks and the main checkout doesn't have, which
/// moving it would drop. Unless it is still at `started_from`, the commit
/// the thread started from: then the thread rewrote that commit (an amend),
/// or another local branch keeps its tip (a backup the thread kept when it
/// rebased the commit, DEV-687; not a thread branch of `ticket_id`'s
/// jobs, DEV-689): moving drops nothing then.
/// A worktree of a finished job that still has `ticket_branch` checked out
/// (an earlier thread's, which T3 Code leaves when a later thread takes
/// over the branch, DEV-573) moves with it when clean, else is detached at
/// its commit first; `ending`, the job that moves it, doesn't count as one at
/// work there (DEV-673). Any other worktree on it may be an agent's at work and
/// stays as it is (owner 2026-11-15, DEV-577): the branch then stays too,
/// when the thread's work is in the main checkout, as no job needs it then,
/// and it is an error otherwise.
fn move_ticket_branch(
    tasks_dir: &std::path::Path,
    repo_root: &std::path::Path,
    ticket_id: &str,
    ticket_branch: &str,
    thread_branch: &str,
    started_from: Option<&str>,
    ending: Option<&str>,
) -> Result<BranchMove, String> {
    let git_output = |args: &[&str]| -> Result<String, String> {
        let output = git_command(repo_root).args(args).output().map_err(|err| format!("git {}: {err}", args.join(" ")))?;
        if !output.status.success() {
            return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim()));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    let tip = git_output(&["rev-parse", "--verify", &format!("refs/heads/{thread_branch}^{{commit}}")])?;
    let mut kept = None;
    if branch_exists(repo_root, ticket_branch) {
        let ticket_ref = format!("refs/heads/{ticket_branch}");
        let ticket_tip = git_output(&["rev-parse", &ticket_ref])?;
        if ticket_tip == tip {
            return Ok(BranchMove::Already);
        }
        let lacks = started_from != Some(ticket_tip.as_str()) && git_output(&["cherry", &tip, &ticket_ref])?.lines().any(|line| line.starts_with('+'));
        if lacks && !branch_landed(repo_root, ticket_branch).unwrap_or(false) {
            kept = branch_keeping(tasks_dir, repo_root, &ticket_tip, ticket_id, ticket_branch);
            if kept.is_none() {
                return Err(format!("it has commits that {thread_branch} lacks"));
            }
        }
        let worktrees = linked_worktrees(repo_root).map_err(|err| err.to_string())?;
        if let Some((path, _)) = worktrees.iter().find(|(path, on)| on.as_deref() == Some(ticket_branch) && finished_job_worktree(tasks_dir, path, ending)) {
            let in_worktree = |args: &[&str]| -> Result<String, String> {
                let output = git_command(path).args(args).output().map_err(|err| format!("git {} in {}: {err}", args.join(" "), path.display()))?;
                if !output.status.success() {
                    return Err(format!("git {} in {} failed: {}", args.join(" "), path.display(), String::from_utf8_lossy(&output.stderr).trim()));
                }
                Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
            };
            // A clean worktree moves with the branch and keeps it checked
            // out, so a later thread on the branch finds it there (DEV-595).
            if in_worktree(&["status", "--porcelain"])?.is_empty() {
                in_worktree(&["reset", "--quiet", "--keep", &tip])?;
                return Ok(BranchMove::Moved(kept));
            }
            in_worktree(&["checkout", "--quiet", "--detach"])?;
        }
    }
    if let Err(err) = git_output(&["branch", "--force", ticket_branch, &tip]) {
        if !commit_landed(repo_root, &tip, ticket_branch).unwrap_or(false) {
            return Err(err);
        }
        return Ok(BranchMove::Stayed(format!(
            "{ticket_branch} stays where it is, not at {thread_branch}: the T3 Code thread's work is in the main checkout, and {err}"
        )));
    }
    Ok(BranchMove::Moved(kept))
}

/// A local branch whose history has `commit`, so moving `ticket_branch`
/// away from it loses nothing (DEV-687). Neither `ticket_branch` nor a
/// thread branch a job of `ticket_id` logged counts: the ticket's work on
/// an earlier thread's branch would then drop out of the review and merge
/// (owner 2026-11-18, DEV-689: only branches outside the ticket's own
/// thread branches count).
fn branch_keeping(tasks_dir: &std::path::Path, repo_root: &std::path::Path, commit: &str, ticket_id: &str, ticket_branch: &str) -> Option<String> {
    let branches = git_stdout(repo_root, &["for-each-ref", "--contains", commit, "--format=%(refname:short)", "refs/heads/"]).ok()?;
    let jobs: Vec<_> = saved_jobs(tasks_dir).into_iter().filter(|job| job.header.ticket_id == ticket_id).collect();
    let logged = logged_branches(&jobs);
    branches.lines().map(str::trim).find(|branch| !branch.is_empty() && *branch != ticket_branch && !logged.contains(branch)).map(str::to_string)
}

/// The branches `jobs` logged as their worktree's.
fn logged_branches(jobs: &[crate::services::agent_log_service::SavedJob]) -> Vec<&str> {
    jobs.iter()
        .flat_map(|job| [job.header.worktree_branch.as_deref(), job.status.as_ref().and_then(|status| status.worktree_branch.as_deref())])
        .flatten()
        .collect()
}

/// The note's ending that names `kept`, the branch keeping the commits the
/// ticket's branch held that `tip_branch` lacks.
fn kept_note(kept: Option<&str>, tip_branch: &str) -> String {
    kept.map(|kept| format!(" Its commits that {tip_branch} lacks stay on {kept}.")).unwrap_or_default()
}

/// Whether `path` is the worktree of a finished job: an ended job's log
/// names it, and no job still works there. A job works there while its log
/// has no end, a running job continues its session, or T3 Code still runs
/// its thread or waits for an answer in it (DEV-594). The job `ending` is
/// left out: it may continue the session of the job that left the worktree
/// while its own thread works elsewhere (DEV-673).
fn finished_job_worktree(tasks_dir: &std::path::Path, path: &std::path::Path, ending: Option<&str>) -> bool {
    let Ok(path) = fs::canonicalize(path) else {
        return false;
    };
    let names_it = |worktree: Option<&String>| worktree.and_then(|worktree| fs::canonicalize(worktree).ok()).is_some_and(|worktree| worktree == path);
    let jobs: Vec<_> = saved_jobs(tasks_dir)
        .into_iter()
        .filter(|job| Some(job.header.job_id.as_str()) != ending)
        .filter(|job| names_it(job.header.worktree_path.as_ref()) || names_it(job.status.as_ref().and_then(|status| status.worktree_path.as_ref())))
        .collect();
    let active: Vec<_> = crate::services::agent_active_jobs::list(tasks_dir).into_iter().filter(|job| Some(job.job_id.as_str()) != ending).collect();
    // A log with an end event but no status ended too, when its job no longer
    // runs: its end rules failed before they wrote the status (DEV-675).
    let ended = |job: &crate::services::agent_log_service::SavedJob| {
        job.status.is_some()
            || (job.events.iter().any(|event| ["agent_job_completed", "agent_job_failed", "agent_job_cancelled"].contains(&event.kind.as_str()))
                && !active.iter().any(|running| running.job_id == job.header.job_id))
    };
    if jobs.is_empty() || !jobs.iter().all(ended) {
        return false;
    }
    let running: Vec<&String> = active.iter().filter_map(|job| job.session_id.as_ref()).collect();
    let statuses: Vec<_> = jobs.iter().filter_map(|job| job.status.as_ref()).collect();
    if statuses.iter().any(|status| status.session_id.as_ref().is_some_and(|session| running.contains(&session))) {
        return false;
    }
    // Each `t3` job's thread on the T3 Code server its job's profile ran it
    // on; another runner's session is no T3 Code thread, and its profile's
    // command no `t3`.
    !jobs.iter().filter(|job| job.header.runner == AgentRunnerKind::T3.as_str()).any(|job| {
        job.status.as_ref().and_then(|status| status.agent_session.as_deref()).is_some_and(|thread| {
            job_t3_cli(tasks_dir, &job.header.ticket_id, job.header.agent_profile.as_deref())
                .and_then(|cli| t3_thread_show(&cli, thread))
                .is_some_and(|shown| t3_thread_busy(&shown))
        })
    })
}

/// Take over a job whose process exited before it ended (DEV-378): it runs
/// in this process from now on, so its record, status and end rules work
/// as if it had started here.
fn adopt_orphaned_job(tasks_dir: &std::path::Path, orphan: &crate::services::agent_active_jobs::ActiveJob) {
    let Ok(parsed) = crate::storage::TaskId::parse(&orphan.ticket_id) else {
        crate::services::agent_active_jobs::unregister(tasks_dir, &orphan.job_id);
        return;
    };
    let Ok(config) = crate::config::resolution::config_for_project(tasks_dir, Some(&parsed.project)) else {
        return;
    };
    let Some(job) = crate::services::agent_active_jobs::claim(tasks_dir, &orphan.job_id) else {
        return;
    };
    let ticket_id = parsed.canonical();
    let runner_kind = job.runner.parse::<AgentRunnerKind>().unwrap_or(AgentRunnerKind::Command);
    let workspace_root = tasks_dir.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| tasks_dir.to_path_buf());
    let agent_logs_dir = crate::services::agent_log_service::effective_logs_dir(tasks_dir, config.agent_logs_dir.as_deref());
    // A job whose log has its final status ended; its process exited after
    // that, before it dropped the record (DEV-544).
    let ended = agent_logs_dir.as_deref().is_some_and(|dir| AgentLogService::load_status(&workspace_root, dir, &job.job_id).ok().flatten().is_some());
    if ended {
        crate::services::agent_active_jobs::unregister(tasks_dir, &job.job_id);
        return;
    }
    let profile = job
        .agent
        .as_deref()
        .and_then(|name| config.agent_profiles.get(name).cloned())
        .unwrap_or_else(|| AgentProfileDetail { runner: job.runner.clone(), ..Default::default() });
    let mut header = agent_logs_dir.as_deref().and_then(|dir| AgentLogService::load_header(&workspace_root, dir, &job.job_id).ok().flatten());
    // Killed during its worktree setup, it has no log yet; the takeover
    // writes one with what the record knows (DEV-598).
    if job.in_setup && header.is_none() {
        let setup_header = crate::services::agent_log_service::JobLogHeader {
            job_id: job.job_id.clone(),
            ticket_id: ticket_id.clone(),
            runner: runner_kind.as_str().to_string(),
            created_at: job.started_at.clone(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: profile.model.clone(),
            effort: profile.effort.clone(),
            agent_profile: job.agent.clone(),
            host: job.host.clone(),
        };
        if AgentLogService::init_log(&workspace_root, agent_logs_dir.as_deref(), setup_header.clone()).is_ok() {
            header = Some(setup_header);
        }
    }
    // Its events go on after the logged ones, so the log keeps one event per sequence (DEV-518).
    let logged_sequence = agent_logs_dir
        .as_deref()
        .and_then(|dir| AgentLogService::load_job(&workspace_root, dir, &job.job_id).ok().flatten())
        .and_then(|saved| saved_events(&saved).iter().map(|event| event.sequence).max())
        .unwrap_or(0);
    let is_merge_job = takes_over_as_merge_job(&job);
    {
        let Ok(mut registry) = JOB_REGISTRY.lock() else {
            return;
        };
        if registry.jobs.contains_key(&job.job_id) {
            return;
        }
        registry.active_by_ticket.insert(ticket_id.clone(), job.job_id.clone());
        prune_finished_jobs(&mut registry);
        registry.jobs.insert(
            job.job_id.clone(),
            AgentJobState {
                record: AgentJobRecord {
                    id: job.job_id.clone(),
                    ticket_id: ticket_id.clone(),
                    tasks_dir: tasks_dir.to_path_buf(),
                    workspace_root,
                    agent_logs_dir,
                    runner: runner_kind.as_str().to_string(),
                    agent_profile: job.agent.clone(),
                    status: AgentJobStatus::Running,
                    created_at: header.as_ref().map(|header| header.created_at.clone()).unwrap_or_else(|| job.started_at.clone()),
                    queued_at: header.as_ref().and_then(|header| header.queued_at.clone()),
                    started_at: Some(job.started_at.clone()),
                    finished_at: None,
                    exit_code: None,
                    last_message: None,
                    summary: None,
                    session_id: job.session_id.clone(),
                    worktree_path: header.as_ref().and_then(|header| header.worktree_path.clone()),
                    worktree_branch: takeover_branch(header.as_ref(), is_merge_job, &ticket_id, &config),
                    model: header.as_ref().and_then(|header| header.model.clone()),
                    effort: header.as_ref().and_then(|header| header.effort.clone()),
                    usage: None,
                    // The exited process held the earlier turns' counts: pricing only the
                    // continuation would pass a part for the whole (DEV-1006).
                    incomplete_token_usage: true,
                    question: None,
                    stalled_since: None,
                    is_merge_job,
                },
                events: Vec::new(),
                next_sequence: logged_sequence,
                runtime: None,
                cancellation_finalized: false,
                runner_failed: false,
                runner_errors: Vec::new(),
                worker_running: true,
                main_head_at_start: None,
                checks_since: None,
                assignee_at_start: restored_assignee(job.assignee_at_start.clone()),
                request: job.request.clone(),
                unrouted_request: job.unrouted_request.clone(),
                fallback_not_before: job.fallback_not_before.clone(),
                fallback_limited: job.fallback_limited.clone(),
                fallback_note: None,
                commit_retry: None,
                carried_outcome: None,
                after_limit: false,
                scope: JobScope { commits: true, provider: job_provider(&profile), function: job_function(job.request.as_ref(), &profile) },
                antigravity_usage: None,
                handed_back: false,
                queue_entry: None,
                waits_on_ci: false,
            },
        );
        registry.running_count += 1;
    }
    update_job(&job.job_id, |state| {
        let note =
            format!("The lotar process that ran this job (pid {}) exited before it ended; process {} took it over.", orphan.owner_pid, std::process::id());
        record_and_emit(state, "agent_job_orphaned", Some(note));
    });
    let tasks_dir = tasks_dir.to_path_buf();
    thread::spawn(move || finish_orphaned_job(&job, runner_kind, &profile, &tasks_dir, &ticket_id, &config));
}

/// End a taken-over job (DEV-378). A session job resumes its session in this
/// process and asks the agent to go on, as its turn ended with the process
/// that owned it, and runs again when that session can't be resumed
/// (DEV-734); a `command` job fails, as its result went with its process.
fn finish_orphaned_job(
    job: &crate::services::agent_active_jobs::ActiveJob,
    runner_kind: AgentRunnerKind,
    profile: &AgentProfileDetail,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    config: &ResolvedConfig,
) {
    let job_id = job.job_id.as_str();
    let _slot = RunningJobSlot { job_id, ticket_id, tasks_dir, started: jiff::Timestamp::now() };
    // Its process exited during the worktree setup, before any runner (DEV-598).
    if job.in_setup {
        let message = "The lotar process running the job exited while it set up the job's worktree, before the job started.".to_string();
        update_job_failure(job_id, ticket_id, message, tasks_dir);
        return;
    }
    let Some(agent) = harness_agent(runner_kind) else {
        let message = format!("The lotar process running the job exited before the {} runner finished, so its result is unknown.", job.runner);
        update_job_failure(job_id, ticket_id, message, tasks_dir);
        return;
    };
    // Its process exited before it started the session (DEV-593).
    let Some(name) = job.session_id.as_deref() else {
        let message = format!("The lotar process running the job exited before the job ended, before it started the {} session.", job.runner);
        update_job_failure(job_id, ticket_id, message, tasks_dir);
        return;
    };
    let why = "The lotar process running the job exited before its turn ended";
    resume_session_to_end(job_id, runner_kind, agent, name, profile, tasks_dir, ticket_id, config, why, job.host.as_deref());
}

/// Resume the session `name` in this process and end the job with its turn:
/// a `t3` session follows its thread's run without sending a turn, others
/// ask the agent to go on. `why` starts the note when it can't be resumed:
/// the job then runs again in a new session, else fails (always for `t3`).
#[expect(clippy::too_many_arguments, reason = "the job's independent inputs from both of its takeovers")]
fn resume_session_to_end(
    job_id: &str,
    runner_kind: AgentRunnerKind,
    agent: &str,
    name: &str,
    profile: &AgentProfileDetail,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    config: &ResolvedConfig,
    why: &str,
    host: Option<&str>,
) {
    // Whatever way the resume ends, the job's slot on its host frees.
    let _host_slot = HostSlot(job_id);
    // Its host cut it off at the end of its hours (DEV-998), also before a restart of lotar.
    let after_cut_off = crate::services::agent_hosts::was_cut_off(job_id);
    // A host with hours (one that cut the job off, DEV-998) is waited for:
    // until its hours, then until it answers, waking it.
    if let Some((host_name, host_config)) = host.and_then(|host_name| Some((host_name, config.agent_hosts.get(host_name)?)))
        && crate::services::agent_hosts::scheduled(host_config)
        && !wait_for_host_hours(job_id, tasks_dir, host_name, host_config)
    {
        return;
    }
    // A headless agent on a host goes on there over ssh, in its worktree
    // (DEV-931): its session file is there, not here. A t3 thread runs in
    // the host's T3 Code; the job attaches its worktree first, so its
    // commits come back also when the thread can't be resumed (DEV-998).
    let headless = runner_kind != AgentRunnerKind::T3;
    let mut on_host = resumed_on_host(job_id, ticket_id, host, tasks_dir, config, !headless);
    // A job whose work is on a host goes on only with that work attached,
    // so its commits come back at its end: never here without it (DEV-998).
    if let (Some(host_name), None) = (host, on_host.as_ref()) {
        let message = format!(
            "{why}, and its worktree on {host_name} can't be attached here, so its session doesn't go on. Its worktree and commits stay there. It doesn't run again by itself."
        );
        end_job(job_id, ticket_id, RunEnd::HandedBack(message), &[], tasks_dir, config);
        return;
    }
    let session = (|| {
        let mut table = crate::services::agent_runner::job_agent_table(agent, profile)?;
        if let Some(hosted) = on_host.as_ref().filter(|_| headless) {
            table = host_agent_table(hosted, table, agent, profile).map_err(LoTaRError::ValidationError)?;
        }
        // The turn it finishes keeps the environment the job gave it.
        let env = crate::services::agent_runner::registry().load(name).map(|record| record.profile.env.into_iter().collect()).unwrap_or_default();
        let profile = crate::services::agent_runner::session_profile(profile, env)?;
        let cwd = resolve_repo_root(tasks_dir).unwrap_or_else(|| tasks_dir.to_path_buf());
        crate::services::agent_runner::open_session(name, agent, &cwd, &table, profile, true, &|| should_stop_job(job_id))
            .map_err(|err| LoTaRError::ValidationError(err.to_string()))
    })();
    let session = match session {
        Ok(session) => session,
        // Cancelled while it resumed (DEV-1146): as when cancelled once it
        // resumed, below; what it left uncommitted stays on its host.
        Err(_) if should_stop_job(job_id) => {
            if let Some(hosted) = on_host {
                finish_on_host(job_id, ticket_id, hosted, RunEnd::Stopped, name);
            }
            return;
        }
        Err(err) => {
            let mut message = format!("{why}, and its session {name} could not be resumed: {err}");
            // A t3 thread may still run in T3 Code, unless its host cut it
            // off (DEV-998) and it stopped there: a new session would start a
            // second thread beside it (DEV-738), and its worktree stays.
            let mut thread_may_run = runner_kind == AgentRunnerKind::T3;
            // What it did there comes back first, so the next run starts from it.
            let mut recovered = host.is_none();
            if let Some(mut hosted) = on_host.take() {
                if thread_may_run && after_cut_off {
                    match stop_host_thread(job_id, tasks_dir, name, &hosted) {
                        Ok(()) => thread_may_run = false,
                        Err(err) => message.push_str(&format!(". {err}")),
                    }
                }
                crate::services::agent_hosts::release(job_id);
                if thread_may_run {
                    message.push_str(&format!(". Its worktree and commits stay on {}", hosted.name));
                } else {
                    match hosted.bring_back(ticket_id, true) {
                        Ok(notes) => {
                            recovered = true;
                            notes.iter().for_each(|note| {
                                update_job(job_id, |state| {
                                    record_and_emit(state, "agent_job_progress", Some(note.clone()));
                                });
                            });
                        }
                        Err(err) => message.push_str(&format!(". Its commits on {} didn't come back: {err}; its worktree stays there", hosted.name)),
                    }
                }
            }
            // Its commits stay on the host, or its thread cut off there may
            // still run (DEV-998): the ticket goes back, so no run starts
            // without them or beside it, also not a failure's retry.
            if (!thread_may_run && !recovered) || (thread_may_run && after_cut_off) {
                end_job(job_id, ticket_id, RunEnd::HandedBack(format!("{message}. It doesn't run again by itself.")), &[], tasks_dir, config);
                return;
            }
            if thread_may_run {
                let note = "It doesn't run again: its T3 Code thread may still run, and a new session would start a second thread.";
                update_job_failure(job_id, ticket_id, format!("{message}. {note}"), tasks_dir);
                return;
            }
            match run_again_in_new_session(job_id, tasks_dir) {
                Some(note) => end_unfinished_job(job_id, ticket_id, &format!("{message}. {note}"), true, None, tasks_dir),
                None => update_job_failure(job_id, ticket_id, message, tasks_dir),
            }
            return;
        }
    };
    if !publish_session(job_id, &session) {
        end_session(job_id, &session);
        // Cancelled meanwhile: its host slot frees and its commits come back.
        if let Some(hosted) = on_host {
            finish_on_host(job_id, ticket_id, hosted, RunEnd::Stopped, name);
        }
        return;
    }
    let prompt = "The process that ran this job stopped before your turn ended. Continue the work from where you stopped, and finish it.";
    // harnessmux's t3 agent follows the thread's run instead of sending the prompt, as that run may still go on (DEV-510).
    let note = if runner_kind == AgentRunnerKind::T3 {
        format!("Resumed the session {name}; the job ends with its T3 Code thread's run.")
    } else {
        format!("Resumed the session {name}; asked the agent to continue.")
    };
    update_job(job_id, |state| {
        record_and_emit(state, "agent_job_progress", Some(note.clone()));
    });
    let mut context_messages = Vec::new();
    let watch = on_host.as_ref().and_then(|hosted| watch_host(job_id, hosted));
    let end = drive_session(job_id, tasks_dir, &session, prompt, &[], profile, &mut context_messages);
    let end = match on_host {
        Some(hosted) => match cut_off_by_hours(job_id, &hosted, &end, watch.as_ref()) {
            Some(host_name) => {
                drop((hosted, session, watch));
                let _ = AgentContextService::append_messages(tasks_dir, config, ticket_id, context_messages, None);
                let why = format!("{host_name} went away after its hours ended");
                resume_session_to_end(job_id, runner_kind, agent, name, profile, tasks_dir, ticket_id, config, &why, Some(&host_name));
                return;
            }
            // A t3 thread whose run didn't go on after its host cut it off
            // (DEV-998) stops there, so it can run again beside no other (DEV-738).
            None if !headless
                && after_cut_off
                && !should_stop_job(job_id)
                && !matches!(end, RunEnd::Stopped | RunEnd::WaitingForAnswer(_) | RunEnd::Exited(Some(0))) =>
            {
                let message = format!("{why}, and its thread's run there didn't go on once the hours started");
                let stopped = stop_host_thread(job_id, tasks_dir, name, &hosted);
                crate::services::agent_hosts::release(job_id);
                let mut hosted = hosted;
                // It runs again only with its commits back and no thread
                // that may still run there; else the ticket goes back.
                let held = match stopped {
                    Ok(()) => match hosted.bring_back(ticket_id, true) {
                        Ok(notes) => {
                            notes.iter().for_each(|note| {
                                update_job(job_id, |state| {
                                    record_and_emit(state, "agent_job_progress", Some(note.clone()));
                                });
                            });
                            None
                        }
                        Err(err) => Some(format!("Its commits on {} didn't come back: {err}; its worktree stays there", hosted.name)),
                    },
                    Err(err) => Some(format!("{err}. Its worktree and commits stay on {}", hosted.name)),
                };
                match held {
                    None => match run_again_in_new_session(job_id, tasks_dir) {
                        Some(note) => end_unfinished_job(job_id, ticket_id, &format!("{message}. {note}"), true, None, tasks_dir),
                        None => update_job_failure(job_id, ticket_id, message, tasks_dir),
                    },
                    Some(held) => {
                        let message = format!("{message}. {held}. It doesn't run again by itself.");
                        end_job(job_id, ticket_id, RunEnd::HandedBack(message), &context_messages, tasks_dir, config);
                    }
                }
                return;
            }
            None => finish_on_host(job_id, ticket_id, hosted, end, name),
        },
        None => end,
    };
    end_job(job_id, ticket_id, end, &context_messages, tasks_dir, config);
}

/// How long a job its host cut off (DEV-998) tries to stop its thread
/// there: the host's T3 Code may come up after its ssh does.
const THREAD_STOP_FOR: Duration = if cfg!(test) { Duration::from_secs(1) } else { Duration::from_secs(60 * 60) };

/// Stop the job's T3 Code thread on its host, with a note, trying again
/// for [`THREAD_STOP_FOR`]; why not. The job keeps its slot there meanwhile.
fn stop_host_thread(job_id: &str, tasks_dir: &std::path::Path, session: &str, hosted: &hosted::Hosted) -> Result<(), String> {
    let thread = host_thread(session, &hosted.ssh).ok_or_else(|| format!("Its thread on {} isn't known, so it may still run there", hosted.name))?;
    let started = std::time::Instant::now();
    loop {
        match crate::services::t3_thread_api::stop_thread(&T3Cli::routed(), &thread, "lotar's job runs again") {
            Ok(_) => break,
            Err(err) if started.elapsed() >= THREAD_STOP_FOR || wait_cancelled(job_id, tasks_dir) => {
                return Err(format!("Its thread {thread} on {} didn't stop, so it may still run there: {err}", hosted.name));
            }
            Err(_) => std::thread::sleep(HOST_WAIT_STEP * 12),
        }
    }
    update_job(job_id, |state| {
        record_and_emit(state, "agent_job_progress", Some(format!("Stopped its thread {thread} on {}.", hosted.name)));
    });
    Ok(())
}

/// Hand a running job a message (DEV-384) as its session's next turn, from
/// whichever process sent it. `false` when the job can't take it (a
/// `command` runner, or no process owns its session).
pub fn tell_running_job(job: &crate::services::agent_active_jobs::ActiveJob, message: &str) -> bool {
    if job.owner_pid == std::process::id() {
        return AgentJobService::send_message(&job.job_id, message).is_ok();
    }
    job.session_id.as_deref().is_some_and(|name| crate::services::agent_runner::send_to_session(name, message))
}

pub(crate) fn resolve_repo_root(tasks_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    crate::utils::git::find_repo_root(tasks_dir)
}

pub(crate) fn resolve_worktree_root(repo_root: &std::path::Path, configured: Option<&str>) -> LoTaRResult<std::path::PathBuf> {
    let base = repo_root.parent().unwrap_or(repo_root);
    if let Some(raw) = configured {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(LoTaRError::ValidationError("agent.worktree.dir cannot be empty".to_string()));
        }
        let path = std::path::Path::new(trimmed);
        if path.is_absolute() {
            return Ok(path.to_path_buf());
        }
        if path.components().any(|component| matches!(component, std::path::Component::ParentDir)) {
            return Err(LoTaRError::ValidationError("agent.worktree.dir cannot contain '..'".to_string()));
        }
        return Ok(base.join(path));
    }

    let repo_name = repo_root.file_name().and_then(|name| name.to_str()).unwrap_or("repo");
    Ok(base.join(".lotar-worktrees").join(repo_name))
}

pub(crate) fn sanitize_worktree_token(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch.is_whitespace() || ch == '/' || ch == '\\' {
            out.push('-');
        }
    }
    if out.is_empty() { "ticket".to_string() } else { out }
}

pub(crate) fn build_worktree_branch(prefix: &str, suffix: &str) -> String {
    let trimmed = prefix.trim();
    let mut normalized = if trimmed.is_empty() { "agent/".to_string() } else { trimmed.to_string() };
    if !normalized.ends_with('/') {
        normalized.push('/');
    }
    normalized.push_str(suffix);
    normalized
}

fn branch_exists(repo_root: &std::path::Path, branch: &str) -> bool {
    let reference = format!("refs/heads/{}", branch);
    git_command(repo_root)
        .arg("show-ref")
        .arg("--verify")
        .arg("--quiet")
        .arg(reference)
        .current_dir(repo_root)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn run_git_command(repo_root: &std::path::Path, args: &[&str]) -> LoTaRResult<()> {
    git_stdout(repo_root, args).map(drop)
}

/// What a git command prints, or why it failed.
fn git_stdout(repo_root: &std::path::Path, args: &[&str]) -> LoTaRResult<String> {
    let output = git_command(repo_root).args(args).current_dir(repo_root).output().map_err(LoTaRError::IoError)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(LoTaRError::ValidationError(format!("git {} failed: {}", args.join(" "), stderr.trim())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[derive(Debug, Clone)]
struct WorktreeCleanupTarget {
    path: std::path::PathBuf,
    branch: Option<String>,
}

fn resolve_job_worktree(job_id: &str) -> Option<WorktreeCleanupTarget> {
    let registry = JOB_REGISTRY.lock().ok()?;
    let state = registry.jobs.get(job_id)?;
    let path = state.record.worktree_path.as_deref()?.trim();
    if path.is_empty() {
        return None;
    }
    Some(WorktreeCleanupTarget { path: std::path::PathBuf::from(path), branch: state.record.worktree_branch.clone() })
}

pub fn ticket_done_state(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<bool> {
    let (prefix, number) = ticket_id.rsplit_once('-')?;
    if crate::storage::safety::validate_project_prefix(prefix).is_err() || number.parse::<u64>().is_err() {
        return None;
    }
    // DEV-21 review F1: classify against the policy of the tasks root that
    // ACTUALLY holds the ticket, not the issuing workspace — homonymous
    // prefixes across sibling roots carry different completion policies.
    // A missing or ambiguous identity stays indeterminate (None), which
    // conservatively skips cleanup; every destructive guard is unchanged.
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    let root = match storage.resolve_task_location(ticket_id) {
        Ok(location) => location.root,
        Err(_) => return None,
    };
    let config = crate::config::resolution::config_for_project(root.as_path(), Some(prefix)).ok()?;
    // Cleanup must not use the tolerant task parser: damaged files are indeterminate.
    let path = crate::storage::operations::StorageOperations::get_file_path_for_id(&root.join(prefix), ticket_id)?;
    let raw = fs::read_to_string(path).ok()?;
    let task = serde_yaml_ng::from_str::<crate::storage::task::Task>(&raw).ok()?;
    if !config.issue_states.values.iter().any(|status| status.eq_ignore_case(task.status.as_str())) {
        return None;
    }
    Some(determine_done_statuses_from_config(&config).contains(&task.status.as_str().to_ascii_lowercase()))
}

/// Whether a finished ticket's worktree can be removed safely: it must be a
/// worktree of this repository, on its own branch, merged into the main
/// checkout, and hold no untracked or modified files. Git-ignored files
/// (build output) only keep it when `allow_ignored` is false.
pub(crate) fn check_worktree_cleanup(repo_root: &std::path::Path, path: &std::path::Path, branch: Option<&str>, allow_ignored: bool) -> LoTaRResult<()> {
    let (root, target) = check_worktree_clean(repo_root, path, allow_ignored)?;
    let branch = branch.ok_or_else(|| LoTaRError::ValidationError("Worktree branch is unknown".into()))?;
    let head = git_command(&target).args(["symbolic-ref", "--quiet", "HEAD"]).current_dir(&target).output().map_err(LoTaRError::IoError)?;
    if !head.status.success() || String::from_utf8_lossy(&head.stdout).trim() != format!("refs/heads/{branch}") {
        return Err(LoTaRError::ValidationError("Worktree branch changed or is unknown".into()));
    }
    if branch_landed(&root, branch)? {
        Ok(())
    } else {
        Err(LoTaRError::ValidationError(format!("{branch} has commits that are not in the main checkout's current branch")))
    }
}

/// Whether an agent worktree can be removed safely: on its branch as
/// `check_worktree_cleanup` says, or detached from it (DEV-476) with its
/// commit's work in the main checkout.
pub fn check_agent_worktree_cleanup(repo_root: &std::path::Path, worktree: &AgentWorktree, allow_ignored: bool) -> LoTaRResult<()> {
    if !worktree.detached {
        return check_worktree_cleanup(repo_root, &worktree.path, Some(&worktree.branch), allow_ignored);
    }
    let (root, target) = check_worktree_clean(repo_root, &worktree.path, allow_ignored)?;
    let head = git_command(&target).args(["symbolic-ref", "--quiet", "HEAD"]).current_dir(&target).output().map_err(LoTaRError::IoError)?;
    let commit = rev_parse(&target, "HEAD").filter(|_| !head.status.success());
    let commit = commit.ok_or_else(|| LoTaRError::ValidationError("Worktree is no longer detached".into()))?;
    if commit_landed(&root, &commit, &worktree.branch)? {
        Ok(())
    } else {
        Err(LoTaRError::ValidationError(format!("its commit {commit} has work that is not in the main checkout's current branch")))
    }
}

/// Why cleanup may remove a Done ticket's agent worktree or branch: its
/// work is in the main checkout, or main supersedes it (DEV-541).
pub enum Removal {
    Landed,
    /// A version of the ticket's work that differs from what landed, kept
    /// under `reference` before it goes.
    Superseded {
        reference: String,
        commit: String,
    },
}

impl Removal {
    /// Keep a superseded version's commit under `refs/archive/`.
    pub fn archive(&self, repo_root: &std::path::Path) -> LoTaRResult<()> {
        match self {
            Self::Landed => Ok(()),
            Self::Superseded { reference, commit } => run_git_command(repo_root, &["update-ref", reference, commit]),
        }
    }
}

/// How cleanup may remove an agent worktree of the Done ticket `ticket_id`
/// that no process runs in: as `check_agent_worktree_cleanup` allows, or as
/// a superseded version (`superseded_removal`) when it is clean and still on
/// its branch or detached commit.
pub fn check_done_worktree_cleanup(repo_root: &std::path::Path, worktree: &AgentWorktree, ticket_id: &str, allow_ignored: bool) -> LoTaRResult<Removal> {
    let removal = done_worktree_removal(repo_root, worktree, ticket_id, allow_ignored)?;
    if fs::canonicalize(&worktree.path).map_or(true, |target| process_runs_in(&target)) {
        return Err(LoTaRError::ValidationError("a process runs in it".into()));
    }
    Ok(removal)
}

fn done_worktree_removal(repo_root: &std::path::Path, worktree: &AgentWorktree, ticket_id: &str, allow_ignored: bool) -> LoTaRResult<Removal> {
    let unlanded = match check_agent_worktree_cleanup(repo_root, worktree, allow_ignored) {
        Ok(()) => return Ok(Removal::Landed),
        Err(err) => err,
    };
    let (root, target) = check_worktree_clean(repo_root, &worktree.path, allow_ignored)?;
    let head = git_command(&target).args(["symbolic-ref", "--quiet", "HEAD"]).current_dir(&target).output().map_err(LoTaRError::IoError)?;
    let unchanged = if worktree.detached {
        !head.status.success()
    } else {
        head.status.success() && String::from_utf8_lossy(&head.stdout).trim() == format!("refs/heads/{}", worktree.branch)
    };
    let commit = rev_parse(&target, "HEAD").filter(|_| unchanged);
    let label = if worktree.detached { "detached" } else { worktree.branch.as_str() };
    commit.and_then(|commit| superseded_removal(&root, &commit, ticket_id, label)).ok_or(unlanded)
}

/// How cleanup may delete `branch`, an agent branch no worktree has
/// checked out, with `done_ticket` naming its ticket when that is Done;
/// `None` keeps it.
pub fn branch_removal(repo_root: &std::path::Path, branch: &str, done_ticket: Option<&str>) -> Option<Removal> {
    if branch_landed(repo_root, branch).unwrap_or(false) {
        return Some(Removal::Landed);
    }
    superseded_removal(repo_root, &rev_parse(repo_root, &format!("refs/heads/{branch}"))?, done_ticket?, branch)
}

/// Whether main supersedes `commit`, an earlier version of the Done
/// ticket's work that never landed as it is (the merge agent rebased or
/// reworked it): a commit of the checkout's current branch since they
/// forked names the ticket first in its subject, as the merge agent's
/// commits do, and was committed later. Work committed since stays. It is
/// archived as `refs/archive/<ticket>/<label>/<commit>`.
fn superseded_removal(repo_root: &std::path::Path, commit: &str, ticket_id: &str, label: &str) -> Option<Removal> {
    let committed: u64 = git_stdout(repo_root, &["log", "-1", "--format=%ct", commit]).ok()?.trim().parse().ok()?;
    let base = git_stdout(repo_root, &["merge-base", "HEAD", commit]).ok()?;
    let log = git_stdout(repo_root, &["log", "--format=%ct %s", &format!("{}..HEAD", base.trim())]).ok()?;
    let landed = log.lines().filter_map(|line| line.split_once(' ')).any(|(time, subject)| {
        time.parse::<u64>().is_ok_and(|time| time > committed) && subject.split_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case(ticket_id))
    });
    landed.then(|| Removal::Superseded { reference: format!("refs/archive/{ticket_id}/{label}/{commit}"), commit: commit.to_string() })
}

/// Whether a process has its working directory in `dir` (canonical). Without
/// a process list, one is assumed to.
fn process_runs_in(dir: &std::path::Path) -> bool {
    let Ok(mut system) = sysinfo::System::new() else {
        return true;
    };
    let kind = sysinfo::ProcessRefreshKind::nothing().with_cwd(sysinfo::UpdateKind::Always);
    system.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, kind);
    system.processes().values().any(|process| process.cwd().is_some_and(|cwd| cwd.starts_with(dir)))
}

/// The repository root and the worktree, canonical, when the worktree is
/// another worktree of this repository without untracked or modified files.
fn check_worktree_clean(repo_root: &std::path::Path, path: &std::path::Path, allow_ignored: bool) -> LoTaRResult<(std::path::PathBuf, std::path::PathBuf)> {
    let root = fs::canonicalize(repo_root).map_err(LoTaRError::IoError)?;
    let target = fs::canonicalize(path).map_err(LoTaRError::IoError)?;
    if target == root {
        return Err(LoTaRError::ValidationError("Refusing to remove the repository checkout".into()));
    }
    if verified_common_dir(&root).map_err(LoTaRError::IoError)? != verified_common_dir(&target).map_err(LoTaRError::IoError)? {
        return Err(LoTaRError::ValidationError("Worktree belongs to a different repository".into()));
    }
    let mut status_args = vec!["status", "--porcelain", "--untracked-files=all"];
    if !allow_ignored {
        status_args.push("--ignored");
    }
    let status = git_command(&target).args(&status_args).current_dir(&target).output().map_err(LoTaRError::IoError)?;
    if !status.status.success() {
        return Err(LoTaRError::ValidationError("git status failed in the worktree".into()));
    }
    if !status.stdout.is_empty() {
        let first = String::from_utf8_lossy(&status.stdout).lines().next().unwrap_or_default().to_string();
        return Err(LoTaRError::ValidationError(format!(
            "it has uncommitted or {} files (for example `{}`)",
            if allow_ignored { "untracked" } else { "untracked or ignored" },
            first.get(3..).unwrap_or(&first)
        )));
    }
    Ok((root, target))
}

/// Whether the work on `branch` is in the checkout's current branch: merged,
/// landed rebased or cherry-picked (DEV-343), or landed reworked (DEV-366).
/// `git cherry` marks a commit HEAD has no equivalent of with `+`. Failing
/// that, the branch landed when a merge job recorded its current commit as
/// landed in a commit of HEAD (DEV-411), or when merging it into HEAD, or
/// into a commit since the fork that touched the branch's files, adds
/// nothing: that commit
/// already holds every change the branch makes. Main may have changed those
/// lines again since, which a merge into HEAD alone would see as a conflict.
fn branch_landed(repo_root: &std::path::Path, branch: &str) -> LoTaRResult<bool> {
    commit_landed(repo_root, &format!("refs/heads/{branch}"), branch)
}

/// Whether the work of `rev`, the branch or a commit a worktree detached
/// from `branch` holds, is in the checkout's current branch, as
/// `branch_landed` says. `branch`'s landing records count for the commit
/// they name.
fn commit_landed(repo_root: &std::path::Path, rev: &str, branch: &str) -> LoTaRResult<bool> {
    let git_output = |args: &[&str]| git_stdout(repo_root, args);
    if !git_output(&["cherry", "HEAD", rev])?.lines().any(|line| line.starts_with('+')) {
        return Ok(true);
    }
    if landing_recorded(repo_root, branch, rev) {
        return Ok(true);
    }
    let base = git_output(&["merge-base", "HEAD", rev])?;
    let base = base.trim();
    let changed = git_output(&["diff", "--name-only", "--no-renames", "-z", base, rev])?;
    let excluded = format!("^{base}");
    let mut args = vec!["rev-list", "HEAD", excluded.as_str(), "--"];
    args.extend(changed.split('\0').filter(|path| !path.is_empty()));
    let candidates = git_output(&args)?;
    Ok(std::iter::once("HEAD").chain(candidates.lines()).any(|commit| merge_adds_nothing(repo_root, commit, rev)))
}

/// Whether the ticket's work is on the main checkout's branch (DEV-955):
/// its agent branch and the commits its newest hand-off comment names
/// (`--commit`), each landed as `commit_landed` says or superseded by a
/// later commit of the ticket there. A commit the repository doesn't have
/// (another repository's, or amended and gone) doesn't count, and a ticket
/// with neither has nothing off main. Landed here, its agent branch with
/// commits beyond main in another repository it names, as the merge looks
/// (`merge::work_elsewhere`, DEV-1138), hasn't landed. `None`: no
/// repository, or git failed here.
pub(crate) fn ticket_work_landed(
    tasks_dir: &std::path::Path,
    config: &ResolvedConfig,
    ticket_id: &str,
    comments: &[crate::types::TaskComment],
) -> Option<bool> {
    let repo_root = resolve_repo_root(tasks_dir)?;
    let branch = build_worktree_branch(&config.agent_worktree.branch_prefix, &sanitize_worktree_token(ticket_id));
    let mut revs = Vec::new();
    if branch_exists(&repo_root, &branch) {
        revs.push(format!("refs/heads/{branch}"));
    }
    let handoff =
        comments.iter().rev().filter(|comment| !comment.is_deleted()).find_map(|comment| comment.report.as_ref().filter(|report| !report.commits.is_empty()));
    for commit in handoff.map(|report| report.commits.as_slice()).unwrap_or_default() {
        let hash = commit.hash.trim();
        if !hash.is_empty()
            && hash.chars().all(|ch| ch.is_ascii_hexdigit())
            && let Some(full) = rev_parse(&repo_root, &format!("{hash}^{{commit}}"))
        {
            revs.push(full);
        }
    }
    for rev in revs {
        if !commit_landed(&repo_root, &rev, &branch).ok()? && superseded_removal(&repo_root, &rev, ticket_id, &branch).is_none() {
            return Some(false);
        }
    }
    Some(merge::work_elsewhere(tasks_dir, ticket_id, &repo_root, &branch).is_none())
}

/// Whether the changes `branch` makes outside `excluded` (a path relative to
/// the repository root) are in the checkout's current branch: merging the
/// branch into HEAD, or into a commit since the fork that touched those
/// files, changes nothing outside `excluded`. Conflicts inside it don't
/// count; a branch that changes nothing outside it hasn't landed.
fn branch_landed_outside(repo_root: &std::path::Path, branch: &str, excluded: &std::path::Path) -> LoTaRResult<bool> {
    let git_output = |args: &[&str]| git_stdout(repo_root, args);
    let branch_ref = format!("refs/heads/{branch}");
    let outside = format!(":(exclude){}", excluded.display());
    let base = git_output(&["merge-base", "HEAD", &branch_ref])?;
    let base = base.trim();
    let changed = git_output(&["diff", "--name-only", "--no-renames", "-z", base, &branch_ref, "--", ".", &outside])?;
    let changed: Vec<&str> = changed.split('\0').filter(|path| !path.is_empty()).collect();
    if changed.is_empty() {
        return Ok(false);
    }
    let excluded_base = format!("^{base}");
    let mut args = vec!["rev-list", "HEAD", excluded_base.as_str(), "--"];
    args.extend(&changed);
    let candidates = git_output(&args)?;
    Ok(std::iter::once("HEAD").chain(candidates.lines()).any(|commit| {
        // `merge-tree` exits 1 on a conflict and still writes the tree, with
        // conflict markers in the conflicted files.
        let merged = git_command(repo_root)
            .args(["merge-tree", "--write-tree", "--no-messages", commit, &branch_ref])
            .current_dir(repo_root)
            .output()
            .ok()
            .filter(|output| matches!(output.status.code(), Some(0 | 1)))
            .and_then(|output| String::from_utf8_lossy(&output.stdout).lines().next().map(str::to_string));
        merged.is_some_and(|tree| {
            git_command(repo_root)
                .args(["diff", "--quiet", commit, &tree, "--", ".", &outside])
                .current_dir(repo_root)
                .status()
                .is_ok_and(|status| status.success())
        })
    }))
}

/// Whether merging `branch` into `commit` yields `commit`'s own tree. A
/// conflict, or a git without `merge-tree --write-tree`, counts as no.
fn merge_adds_nothing(repo_root: &std::path::Path, commit: &str, branch: &str) -> bool {
    let tree = |args: &[&str]| {
        git_command(repo_root)
            .args(args)
            .current_dir(repo_root)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8_lossy(&output.stdout).lines().next().map(str::to_string))
    };
    let merged = tree(&["merge-tree", "--write-tree", "--no-messages", commit, branch]);
    merged.is_some() && merged == tree(&["rev-parse", &format!("{commit}^{{tree}}")])
}

/// The commit `rev` names, if git knows it.
fn rev_parse(repo_root: &std::path::Path, rev: &str) -> Option<String> {
    let output = git_command(repo_root).args(["rev-parse", "--verify", "--quiet", rev]).current_dir(repo_root).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string()).filter(|commit| !commit.is_empty())
}

/// Where a merge job records that `branch` landed (DEV-411):
/// `refs/lotar/landed/<branch>/<branch commit>` points at main's commit
/// once the job ended. Named after the commit, so a branch that moved
/// since has no record.
fn landing_ref(branch: &str, commit: &str) -> String {
    format!("refs/lotar/landed/{branch}/{commit}")
}

/// Whether a merge job recorded `rev`'s commit as a landed commit of
/// `branch`, and the main commit it landed as is in the checkout's current
/// branch. Work a merge job reworked so it conflicts with the branch
/// (DEV-343's branch) counts as landed this way only.
fn landing_recorded(repo_root: &std::path::Path, branch: &str, rev: &str) -> bool {
    let Some(tip) = rev_parse(repo_root, rev) else {
        return false;
    };
    let Some(landed) = rev_parse(repo_root, &landing_ref(branch, &tip)) else {
        return false;
    };
    git_command(repo_root).args(["merge-base", "--is-ancestor", &landed, "HEAD"]).current_dir(repo_root).status().is_ok_and(|status| status.success())
}

/// Record that the branch's current commit landed as main's `HEAD`.
fn record_landing(repo_root: &std::path::Path, branch: &str) -> Option<String> {
    let tip = rev_parse(repo_root, &format!("refs/heads/{branch}"))?;
    let head = rev_parse(repo_root, "HEAD")?;
    run_git_command(repo_root, &["update-ref", &landing_ref(branch, &tip), &head]).ok()?;
    Some(head)
}

/// Drop the landing records of a deleted branch.
pub(crate) fn forget_landings(repo_root: &std::path::Path, branch: &str) {
    let Ok(output) =
        git_command(repo_root).args(["for-each-ref", "--format=%(refname)", &format!("refs/lotar/landed/{branch}/")]).current_dir(repo_root).output()
    else {
        return;
    };
    for reference in String::from_utf8_lossy(&output.stdout).lines() {
        let _ = run_git_command(repo_root, &["update-ref", "-d", reference]);
    }
}

/// The commits a merge job added to main since `start` that land the
/// ticket's branch reworked: their subject starts with the ticket ID, and
/// together they change every file the branch changes. Empty when any
/// file is left out, or when git can't tell.
fn reworked_landing(repo_root: &std::path::Path, start: &str, branch: &str, ticket_id: &str) -> Vec<String> {
    let git_output = |args: &[&str]| git_stdout(repo_root, args).ok();
    let branch_ref = format!("refs/heads/{branch}");
    let Some(base) = git_output(&["merge-base", "HEAD", &branch_ref]) else {
        return Vec::new();
    };
    let Some(changed) = git_output(&["diff", "--name-only", "--no-renames", "-z", base.trim(), &branch_ref]) else {
        return Vec::new();
    };
    let range = format!("{start}..HEAD");
    let Some(log) = git_output(&["log", "--format=%H %s", &range]) else {
        return Vec::new();
    };
    let commits: Vec<String> = log
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, subject)| subject.split_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case(ticket_id)))
        .map(|(commit, _)| commit.to_string())
        .collect();
    let mut touched = std::collections::HashSet::new();
    for commit in &commits {
        let Some(files) = git_output(&["diff-tree", "--no-commit-id", "--name-only", "--no-renames", "-r", "-z", commit]) else {
            return Vec::new();
        };
        touched.extend(files.split('\0').filter(|path| !path.is_empty()).map(str::to_string));
    }
    let mut changed = changed.split('\0').filter(|path| !path.is_empty()).peekable();
    if changed.peek().is_none() || !changed.all(|path| touched.contains(path)) {
        return Vec::new();
    }
    commits
}

/// Remove a worktree `check_worktree_cleanup` passed, and its branch when
/// `delete_branch` is set. The branch's commits are in the main checkout,
/// possibly rebased, which `git branch -d` would refuse. A failure is
/// logged: the worktree stays for a later cleanup.
fn remove_worktree(repo_root: &std::path::Path, path: &std::path::Path, branch: Option<&str>, delete_branch: bool, config: &ResolvedConfig) {
    if let Err(err) = remove_worktree_dir(repo_root, path, config) {
        eprintln!("[lotar][warn] Could not remove the worktree {}: {err}", path.display());
        return;
    }
    if delete_branch
        && let Some(branch) = branch
        && let Err(err) = delete_landed_branch(repo_root, &config.agent_worktree.branch_prefix, branch)
    {
        eprintln!("[lotar][warn] Could not delete the branch {branch}: {err}");
    }
}

/// The suffix of a worktree folder `remove_worktree_dir` renamed aside.
const REMOVED_WORKTREE_SUFFIX: &str = ".lotar-removed";

/// Remove a linked worktree of the repository so that an interruption
/// can't leave it half removed (DEV-721). `git worktree remove` deletes the
/// files in place and git's entry last: a git killed with the agent's
/// command left a registered worktree with tracked files missing, which
/// every later cleanup refused as uncommitted. Here one rename moves the
/// folder aside, then git's entry goes, then the renamed folder; cut off,
/// that leaves a folder of trash, which the next removal next to it
/// deletes. A locked worktree stays, as with git.
/// Then it sweeps the build root as `config` sets it, whatever the removal
/// did (DEV-778).
pub fn remove_worktree_dir(repo_root: &std::path::Path, path: &std::path::Path, config: &ResolvedConfig) -> LoTaRResult<()> {
    let linked = fs::canonicalize(path).ok().and_then(|target| build_root_dir(repo_root, &target));
    let removed = remove_linked_worktree(repo_root, path, linked.as_deref());
    sweep_build_root(repo_root, config, linked.as_deref());
    removed
}

fn remove_linked_worktree(repo_root: &std::path::Path, path: &std::path::Path, build: Option<&std::path::Path>) -> LoTaRResult<()> {
    let target = fs::canonicalize(path).map_err(LoTaRError::IoError)?;
    let common = verified_common_dir(repo_root).map_err(LoTaRError::IoError)?;
    let git_dir = git_stdout(&target, &["rev-parse", "--absolute-git-dir"])?;
    let git_dir = fs::canonicalize(git_dir.trim()).map_err(LoTaRError::IoError)?;
    if git_dir.parent() != Some(common.join("worktrees").as_path()) {
        return Err(LoTaRError::ValidationError("it is not a linked worktree of this repository".into()));
    }
    if git_dir.join("locked").exists() {
        return Err(LoTaRError::ValidationError("it is locked (`git worktree unlock`)".into()));
    }
    let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(LoTaRError::ValidationError("it has no parent folder".into()));
    };
    for entry in fs::read_dir(parent).map_err(LoTaRError::IoError)?.flatten() {
        let leftover = entry.file_name().to_string_lossy().into_owned();
        if leftover.starts_with('.') && leftover.ends_with(REMOVED_WORKTREE_SUFFIX) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let trash = parent.join(format!(".{}{REMOVED_WORKTREE_SUFFIX}", name.to_string_lossy()));
    fs::rename(&target, &trash).map_err(LoTaRError::IoError)?;
    if let Err(err) = fs::remove_dir_all(&git_dir) {
        let _ = fs::rename(&trash, &target);
        return Err(LoTaRError::IoError(err));
    }
    fs::remove_dir_all(&trash).map_err(|err| LoTaRError::ValidationError(format!("git no longer lists it; deleting {} failed: {err}", trash.display())))?;
    // Its build in agent.worktree.build_root (DEV-762).
    match build.map(fs::remove_dir_all) {
        Some(Err(err)) => Err(LoTaRError::ValidationError(format!("the worktree is gone; deleting its build in the build root failed: {err}"))),
        _ => Ok(()),
    }
}

/// The git entry (`.git/worktrees/<id>`) of a linked worktree whose folder
/// is gone, as `remove_worktree_dir` cut off between its rename and the
/// entry's deletion leaves it (DEV-722). Git lists it as prunable and
/// refuses to delete its branch. `None` while the folder exists, the entry
/// is locked or not found.
pub fn missing_worktree_entry(repo_root: &std::path::Path, path: &std::path::Path) -> Option<std::path::PathBuf> {
    if fs::symlink_metadata(path).map_or_else(|err| err.kind() != std::io::ErrorKind::NotFound, |_| true) {
        return None;
    }
    let gitdir = path.join(".git");
    let common = verified_common_dir(repo_root).ok()?;
    fs::read_dir(common.join("worktrees"))
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|entry| fs::read_to_string(entry.join("gitdir")).is_ok_and(|listed| std::path::Path::new(listed.trim()) == gitdir))
        .filter(|entry| !entry.join("locked").exists())
}

/// Delete the git entry `missing_worktree_entry` finds for `path`, as
/// `git worktree prune` would, and the folder `remove_worktree_dir`
/// renamed it to (DEV-723); whether there was an entry. Then the build
/// root is swept, as after `remove_worktree_dir` (DEV-778).
pub fn prune_missing_worktree(repo_root: &std::path::Path, path: &std::path::Path, config: &ResolvedConfig) -> LoTaRResult<bool> {
    let Some(entry) = missing_worktree_entry(repo_root, path) else {
        return Ok(false);
    };
    fs::remove_dir_all(entry).map_err(LoTaRError::IoError)?;
    sweep_build_root(repo_root, config, None);
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        let trash = parent.join(format!(".{}{REMOVED_WORKTREE_SUFFIX}", name.to_string_lossy()));
        if let Err(err) = fs::remove_dir_all(&trash)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(LoTaRError::ValidationError(format!("git no longer lists it; deleting {} failed: {err}", trash.display())));
        }
    }
    Ok(true)
}

/// A worktree of an agent ticket branch (DEV-476): it has the ticket
/// branch or a T3 Code thread branch created from it checked out, or was
/// detached from one when a later thread took over the branch.
#[derive(Debug, Clone)]
pub struct AgentWorktree {
    pub path: std::path::PathBuf,
    /// The branch it has checked out, or the one it was detached from.
    pub branch: String,
    pub detached: bool,
    /// The ticket branch (`agent/DEV-1`) `branch` belongs to.
    pub ticket_branch: String,
}

/// Which ticket branch each local branch belongs to (DEV-476). T3 Code
/// creates a thread's branch (`t3/<topic>`) from the ticket branch or from
/// an earlier thread's branch, which the branch reflogs record (`branch:
/// Created from agent/DEV-1`); renaming a branch keeps its reflog. Deleting
/// a branch deletes its reflog, so before cleanup deletes one, the ticket
/// of each branch traced through it is recorded in the branch's config
/// (`branch.<name>.lotarticket`), which git drops with the branch.
struct BranchOwners {
    prefix: String,
    /// The branch each branch was created from.
    parents: HashMap<String, String>,
    /// The recorded ticket branches.
    recorded: HashMap<String, String>,
}

impl BranchOwners {
    fn load(repo_root: &std::path::Path, prefix: &str) -> Self {
        let git_lines = |args: &[&str]| {
            let output = git_command(repo_root).args(args).current_dir(repo_root).output();
            output.map(|output| String::from_utf8_lossy(&output.stdout).into_owned()).unwrap_or_default()
        };
        let mut parents = HashMap::new();
        for line in git_lines(&["log", "--walk-reflogs", "--format=%gD%x09%gs", "--branches"]).lines() {
            let Some((selector, subject)) = line.split_once('\t') else {
                continue;
            };
            if let (Some((branch, _)), Some(parent)) = (selector.rsplit_once("@{"), subject.strip_prefix("branch: Created from ")) {
                parents.insert(branch.to_string(), parent.trim().to_string());
            }
        }
        let recorded = git_lines(&["config", "--get-regexp", r"^branch\..*\.lotarticket$"])
            .lines()
            .filter_map(|line| {
                let (key, ticket) = line.split_once(' ')?;
                let branch = key.strip_prefix("branch.")?.strip_suffix(".lotarticket")?;
                Some((branch.to_string(), ticket.trim().to_string()))
            })
            .collect();
        Self { prefix: build_worktree_branch(prefix, ""), parents, recorded }
    }

    /// The ticket branch `branch` belongs to: itself when it has the agent
    /// branch prefix, the recorded one, or the first ticket branch it was
    /// created from; with the branches traced to get there, `branch` first.
    fn trace(&self, branch: &str) -> Option<(String, Vec<String>)> {
        let mut current = branch;
        let mut traced = Vec::new();
        for _ in 0..=self.parents.len() {
            if current.starts_with(&self.prefix) {
                return Some((current.to_string(), traced));
            }
            traced.push(current.to_string());
            if let Some(ticket) = self.recorded.get(current) {
                return Some((ticket.clone(), traced));
            }
            current = self.parents.get(current)?;
        }
        None
    }

    fn ticket_branch_of(&self, branch: &str) -> Option<String> {
        self.trace(branch).map(|(ticket, _)| ticket)
    }
}

/// The branch a detached worktree was on: the newest `checkout: moving
/// from <branch> to` entry of its HEAD reflog.
fn detached_from(worktree: &std::path::Path) -> Option<String> {
    let output = git_command(worktree).args(["log", "--walk-reflogs", "--format=%gs", "HEAD"]).current_dir(worktree).output().ok()?;
    let log = String::from_utf8_lossy(&output.stdout);
    let (branch, _) = log.lines().find_map(|line| line.strip_prefix("checkout: moving from "))?.split_once(" to ")?;
    Some(branch.to_string())
}

/// Where the ticket branch of a detached worktree is recorded once the
/// branch it was detached from is deleted: a file in the worktree's own
/// git directory, which git removes with the worktree.
fn detached_ticket_record(worktree: &std::path::Path) -> Option<std::path::PathBuf> {
    let output = git_command(worktree).args(["rev-parse", "--absolute-git-dir"]).current_dir(worktree).output().ok()?;
    output.status.success().then(|| std::path::PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()).join("lotar-ticket-branch"))
}

/// Every worktree git lists for the repository, the main checkout and
/// prunable ones included.
fn worktree_paths(repo_root: &std::path::Path) -> LoTaRResult<Vec<std::path::PathBuf>> {
    let output = git_command(repo_root).args(["worktree", "list", "--porcelain"]).current_dir(repo_root).output().map_err(LoTaRError::IoError)?;
    if !output.status.success() {
        return Err(LoTaRError::ValidationError(format!("git worktree list failed: {}", String::from_utf8_lossy(&output.stderr).trim())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).lines().filter_map(|line| line.strip_prefix("worktree ")).map(std::path::PathBuf::from).collect())
}

/// The repository's worktrees other than the main checkout, each with the
/// branch it has checked out, or `None` when detached.
fn linked_worktrees(repo_root: &std::path::Path) -> LoTaRResult<Vec<(std::path::PathBuf, Option<String>)>> {
    let output = git_command(repo_root).args(["worktree", "list", "--porcelain"]).current_dir(repo_root).output().map_err(LoTaRError::IoError)?;
    if !output.status.success() {
        return Err(LoTaRError::ValidationError(format!("git worktree list failed: {}", String::from_utf8_lossy(&output.stderr).trim())));
    }
    let mut worktrees = Vec::new();
    for block in String::from_utf8_lossy(&output.stdout).split("\n\n").skip(1) {
        let mut lines = block.lines();
        let Some(path) = lines.next().and_then(|line| line.strip_prefix("worktree ")) else {
            continue;
        };
        let mut branch = None;
        let mut detached = false;
        for line in lines {
            branch = branch.or_else(|| line.strip_prefix("branch refs/heads/").map(str::to_string));
            detached |= line == "detached";
        }
        if branch.is_some() || detached {
            worktrees.push((std::path::PathBuf::from(path), branch));
        }
    }
    Ok(worktrees)
}

/// The worktrees of agent ticket branches (`prefix` names them), detached
/// ones included.
pub fn agent_worktrees(repo_root: &std::path::Path, prefix: &str) -> LoTaRResult<Vec<AgentWorktree>> {
    let owners = BranchOwners::load(repo_root, prefix);
    Ok(linked_worktrees(repo_root)?
        .into_iter()
        .filter_map(|(path, branch)| {
            let detached = branch.is_none();
            let branch = branch.or_else(|| detached_from(&path))?;
            let recorded = detached.then(|| detached_ticket_record(&path)).flatten().and_then(|record| fs::read_to_string(record).ok());
            let ticket_branch = recorded.map(|ticket| ticket.trim().to_string()).or_else(|| owners.ticket_branch_of(&branch))?;
            Some(AgentWorktree { path, branch, detached, ticket_branch })
        })
        .collect())
}

/// The agent branches no worktree has checked out, as (ticket branch,
/// branch): ticket branches and the T3 Code thread branches created from
/// them (DEV-476). With `ticket_branch`, only that ticket's.
pub fn idle_agent_branches(repo_root: &std::path::Path, prefix: &str, ticket_branch: Option<&str>) -> Vec<(String, String)> {
    let Ok(worktrees) = linked_worktrees(repo_root) else {
        return Vec::new();
    };
    let Ok(output) = git_command(repo_root).args(["for-each-ref", "--format=%(refname:short)", "refs/heads/"]).current_dir(repo_root).output() else {
        return Vec::new();
    };
    let main = git_command(repo_root).args(["symbolic-ref", "--quiet", "--short", "HEAD"]).current_dir(repo_root).output().ok();
    let main = main.map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string());
    let owners = BranchOwners::load(repo_root, prefix);
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|branch| main.as_deref() != Some(*branch) && !worktrees.iter().any(|(_, checked_out)| checked_out.as_deref() == Some(*branch)))
        .filter_map(|branch| Some((owners.ticket_branch_of(branch)?, branch.to_string())))
        .filter(|(ticket, _)| ticket_branch.is_none_or(|wanted| wanted == ticket))
        .collect()
}

/// Delete a branch whose work is in the main checkout, possibly rebased,
/// which `git branch -d` would refuse, and its landing records. The
/// branches and detached worktrees traced to their ticket through it get
/// their ticket branch recorded first, so a later cleanup still finds them
/// (`BranchOwners`).
pub fn delete_landed_branch(repo_root: &std::path::Path, prefix: &str, branch: &str) -> LoTaRResult<()> {
    let owners = BranchOwners::load(repo_root, prefix);
    let through = |traced: &str| owners.trace(traced).filter(|(_, path)| path.iter().any(|step| step == branch)).map(|(ticket, _)| ticket);
    for (other, ticket) in owners.parents.keys().filter(|other| *other != branch).filter_map(|other| Some((other, through(other)?))) {
        run_git_command(repo_root, &["config", &format!("branch.{other}.lotarticket"), &ticket])?;
    }
    for (path, _) in linked_worktrees(repo_root)?.into_iter().filter(|(_, checked_out)| checked_out.is_none()) {
        if let (Some(record), Some(ticket)) = (detached_ticket_record(&path), detached_from(&path).and_then(|from| through(&from)))
            && !record.exists()
        {
            fs::write(record, ticket).map_err(LoTaRError::IoError)?;
        }
    }
    run_git_command(repo_root, &["branch", "-D", branch])?;
    forget_landings(repo_root, branch);
    Ok(())
}

/// A ticket that reached Done loses its agent worktrees (DEV-343), whoever
/// set Done: an earlier phase ends with the ticket handed on, and the
/// merge job runs in a worktree of its own, so cleanup at the end of a job
/// alone leaves the ticket branch's worktree behind. That includes the
/// worktrees of its T3 Code thread branches and those detached when a
/// later thread took over the branch, and the branches themselves
/// (DEV-476). Versions main supersedes go too, archived (DEV-541); any
/// other work missing from main, uncommitted changes or a process running
/// in a worktree keep it. Waits while a job runs for the ticket; its end
/// calls this again.
pub(crate) fn cleanup_done_ticket_worktree(tasks_dir: &std::path::Path, ticket_id: &str) {
    if ticket_done_state(tasks_dir, ticket_id) != Some(true) {
        return;
    }
    let Some((prefix, _)) = ticket_id.rsplit_once('-') else {
        return;
    };
    let Ok(config) = crate::config::resolution::config_for_project(tasks_dir, Some(prefix)) else {
        return;
    };
    if !config.agent_worktree.cleanup_on_done {
        return;
    }
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return;
    };
    let branch_prefix = &config.agent_worktree.branch_prefix;
    let branch = build_worktree_branch(branch_prefix, &sanitize_worktree_token(ticket_id));
    let Ok(worktrees) = agent_worktrees(&repo_root, branch_prefix) else {
        return;
    };
    // The claim keeps a job from starting in the worktree meanwhile.
    let Ok(registry) = JOB_REGISTRY.lock() else {
        return;
    };
    let (registry, _claim) = CleanupClaim::take(registry, ticket_id);
    let busy = registry.active_by_ticket.contains_key(ticket_id) || crate::services::agent_active_jobs::for_ticket_elsewhere(tasks_dir, ticket_id).is_some();
    drop(registry);
    if busy {
        return;
    }
    let delete_branches = config.agent_worktree.cleanup_delete_branches;
    for worktree in worktrees.iter().filter(|worktree| worktree.ticket_branch == branch) {
        // Its branch then goes with the idle branches below.
        if prune_missing_worktree(&repo_root, &worktree.path, &config).unwrap_or(false) {
            continue;
        }
        let Ok(removal) = check_done_worktree_cleanup(&repo_root, worktree, ticket_id, config.agent_worktree.cleanup_ignored_files) else {
            continue;
        };
        // A superseded branch kept without its worktree still holds its commit.
        let keeps_commit = !worktree.detached && !delete_branches;
        if keeps_commit || removal.archive(&repo_root).is_ok() {
            remove_worktree(&repo_root, &worktree.path, (!worktree.detached).then_some(worktree.branch.as_str()), delete_branches, &config);
        }
    }
    if delete_branches {
        for (_, idle) in idle_agent_branches(&repo_root, branch_prefix, Some(&branch)) {
            if branch_removal(&repo_root, &idle, Some(ticket_id)).is_some_and(|removal| removal.archive(&repo_root).is_ok()) {
                let _ = delete_landed_branch(&repo_root, branch_prefix, &idle);
            }
        }
    }
}

/// A job ended: retry `cleanup_done_ticket_worktree` for every Done ticket
/// that still has an agent worktree (DEV-574). A T3 Code thread's process
/// often still runs in a worktree when its ticket goes Done, which keeps
/// the worktree and its build output; nothing else would retry it.
fn cleanup_done_worktrees(tasks_dir: &std::path::Path, config: &ResolvedConfig) {
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return;
    };
    let prefix = &config.agent_worktree.branch_prefix;
    let Ok(worktrees) = agent_worktrees(&repo_root, prefix) else {
        return;
    };
    let tickets: std::collections::BTreeSet<_> = worktrees
        .iter()
        .map(|worktree| worktree.ticket_branch.strip_prefix(prefix.as_str()).unwrap_or(&worktree.ticket_branch).trim_start_matches('/').to_string())
        .collect();
    for ticket_id in tickets {
        cleanup_done_ticket_worktree(tasks_dir, &ticket_id);
    }
}

enum JobOutcome {
    Success,
    Failure,
    Cancelled,
}

#[expect(clippy::needless_pass_by_value, reason = "the caller hands this value over and does not use it afterwards")]
fn maybe_cleanup_worktree(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig, outcome: JobOutcome) {
    let should_cleanup = match outcome {
        JobOutcome::Success => config.agent_worktree.cleanup_on_done,
        JobOutcome::Failure => config.agent_worktree.cleanup_on_failure,
        JobOutcome::Cancelled => config.agent_worktree.cleanup_on_cancel,
    };
    if !should_cleanup || ticket_done_state(tasks_dir, ticket_id) != Some(true) {
        return;
    }
    let Some(target) = resolve_job_worktree(job_id).filter(|target| target.path.exists()) else {
        cleanup_done_ticket_worktree(tasks_dir, ticket_id);
        return;
    };
    let repo_root = match resolve_repo_root(tasks_dir) {
        Some(root) => root,
        None => return,
    };
    // Do not race a follow-up phase that now owns this ticket's worktree.
    let Ok(registry) = JOB_REGISTRY.lock() else {
        return;
    };
    let (registry, claim) = CleanupClaim::take(registry, ticket_id);
    let taken_over = registry.active_by_ticket.get(ticket_id).is_some_and(|id| id != job_id);
    drop(registry);
    if taken_over {
        return;
    }
    if let Err(err) = check_worktree_cleanup(&repo_root, &target.path, target.branch.as_deref(), config.agent_worktree.cleanup_ignored_files) {
        let reason = match err {
            LoTaRError::ValidationError(reason) => reason,
            other => other.to_string(),
        };
        let note = format!("Kept the worktree {}: {reason}. Remove it with `lotar agent worktree cleanup` once it is safe.", target.path.display());
        if let Ok(mut registry) = JOB_REGISTRY.lock()
            && let Some(state) = registry.jobs.get_mut(job_id)
        {
            record_and_emit(state, "agent_job_progress", Some(note));
        }
    } else {
        remove_worktree(&repo_root, &target.path, target.branch.as_deref(), config.agent_worktree.cleanup_delete_branches, config);
    }
    drop(claim);
    flush_event_log();
    cleanup_done_ticket_worktree(tasks_dir, ticket_id);
}

/// A job ended: delete `agent.worktree.cleanup_paths` (build output such as
/// `target`) from its worktree, which stays (DEV-364). Finished worktrees
/// otherwise keep gigabytes each until cleanup removes them, and a job that
/// ends with its ticket open keeps its worktree on purpose. Skipped while
/// another job runs for the ticket, as it shares the worktree. Only paths
/// git ignores and tracks nothing under are deleted.
fn remove_build_output(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig) {
    let paths = &config.agent_worktree.cleanup_paths;
    if paths.is_empty() {
        return;
    }
    let Some(target) = resolve_job_worktree(job_id).filter(|target| target.path.exists()) else {
        return;
    };
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return;
    };
    let (Ok(root), Ok(worktree)) = (fs::canonicalize(&repo_root), fs::canonicalize(&target.path)) else {
        return;
    };
    if worktree == root || verified_common_dir(&root).ok().is_none_or(|common| verified_common_dir(&worktree).ok() != Some(common)) {
        return;
    }
    let Some(git_dir) = git_command(&worktree)
        .args(["rev-parse", "--absolute-git-dir"])
        .current_dir(&worktree)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| std::path::PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()))
    else {
        return;
    };
    // The claim keeps a job from starting in the worktree while its build
    // output moves out; the slow delete runs after the release.
    let Ok(registry) = JOB_REGISTRY.lock() else {
        return;
    };
    let (registry, claim) = CleanupClaim::take(registry, ticket_id);
    let busy = registry.active_by_ticket.get(ticket_id).is_some_and(|id| id != job_id)
        || crate::services::agent_active_jobs::for_ticket_elsewhere(tasks_dir, ticket_id).is_some();
    drop(registry);
    if busy {
        return;
    }
    let mut moved = Vec::new();
    let mut removed = Vec::new();
    let build_dir = build_root_dir(&root, &worktree);
    for (index, path) in paths.iter().enumerate() {
        // `target` linked to the build root (DEV-762): its folder empties, the link stays.
        if let Some(dir) = build_dir.as_ref().filter(|_| std::path::Path::new(path) == std::path::Path::new("target")) {
            let parked_prefix = format!(".{}{PARKED_BUILD_MARKER}", dir.file_name().unwrap_or_default().to_string_lossy());
            // Parked by an earlier cleanup cut off before its delete (DEV-778).
            let leftovers = dir.parent().and_then(|parent| fs::read_dir(parent).ok()).into_iter().flatten().flatten();
            moved.extend(leftovers.filter(|entry| entry.file_name().to_string_lossy().starts_with(&parked_prefix)).map(|entry| entry.path()));
            let parked = dir.with_file_name(format!("{parked_prefix}{job_id}"));
            if fs::rename(dir, &parked).is_ok() {
                moved.push(parked);
                removed.push(path.as_str());
            }
            let _ = fs::create_dir_all(dir);
            continue;
        }
        if crate::config::types::validate_cleanup_path(path).is_err() || !build_output_removable(&worktree, path) {
            continue;
        }
        let full = worktree.join(path);
        // Moved into the worktree's git dir: same file system, invisible to
        // git and to a job that starts next.
        let parked = git_dir.join(format!("lotar-cleanup-{job_id}-{index}"));
        if fs::rename(&full, &parked).is_ok() {
            moved.push(parked);
            removed.push(path.as_str());
        } else if remove_path(&full).is_ok() {
            removed.push(path.as_str());
        }
    }
    drop(claim);
    if !removed.is_empty()
        && let Ok(mut registry) = JOB_REGISTRY.lock()
        && let Some(state) = registry.jobs.get_mut(job_id)
    {
        let list = removed.iter().map(|path| format!("`{path}`")).collect::<Vec<_>>().join(", ");
        record_and_emit(state, "agent_job_progress", Some(format!("Deleted build output {list} from the worktree {}.", target.path.display())));
    }
    flush_event_log();
    for parked in moved {
        let _ = remove_path(&parked);
    }
}

/// What [`run_waiting_command`] did in one worktree, or why it ran nothing.
pub(crate) struct WaitingRunNote {
    pub failed: bool,
    pub message: String,
}

/// A ticket left waiting (HelpNeeded or Blocked) by a job's end or by its
/// held-back start loses its build output: LoTaR runs
/// `agent.worktree.waiting_run` in each of the ticket's worktrees (DEV-712).
/// Waits that a rule or LoTaR sets fire no `updated` rule, and a rule's own
/// `worktree run` skips while the job is still registered. `job_id` is the
/// job that ends, which doesn't count as running. Runs nothing while another
/// job works for the ticket or a T3 Code thread on it runs a turn; a thread
/// that waits for an answer is idle. A repository's command runs only in a
/// trusted workspace. Nothing else changes when the command fails.
pub(crate) fn run_waiting_command(ticket_id: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig, job_id: Option<&str>) -> Vec<WaitingRunNote> {
    let Some((program, args)) = config.agent_worktree.waiting_run.split_first() else {
        return Vec::new();
    };
    let Ok(task) = TaskService::get(&Storage::new(tasks_dir), ticket_id, None) else {
        return Vec::new();
    };
    let waiting =
        ["HelpNeeded", "Blocked"].iter().find(|name| crate::types::TaskStatus::parse_with_config(name, config).is_ok_and(|status| status == task.status));
    let Some(waiting) = waiting else {
        return Vec::new();
    };
    let command_line = config.agent_worktree.waiting_run.join(" ");
    let note = |failed: bool, message: String| vec![WaitingRunNote { failed, message }];
    // Only a command from the repository needs trust: one the user's own
    // layers (home, env, CLI) set always runs (DEV-715). A project's command
    // wins over the home one, so it needs trust again.
    let own = crate::config::resolution::own_layers_config().agent_worktree.waiting_run == config.agent_worktree.waiting_run;
    if !own && !crate::config::trust::TrustService::allows_commands(tasks_dir) {
        return note(true, crate::config::trust::TrustService::untrusted_message(tasks_dir, &format!("agent.worktree.waiting_run (`{command_line}`)")));
    }
    let prefix = &config.agent_worktree.branch_prefix;
    let worktrees: Vec<_> = resolve_repo_root(tasks_dir)
        .and_then(|root| agent_worktrees(&root, prefix).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|wt| {
            let ticket = wt.ticket_branch.strip_prefix(prefix.as_str()).unwrap_or(&wt.ticket_branch).trim_start_matches('/');
            crate::storage::identity::aliases_match(ticket, ticket_id)
        })
        .collect();
    if worktrees.is_empty() {
        return Vec::new();
    }
    // The claim keeps a job for the ticket from starting while the command runs.
    let Ok(registry) = JOB_REGISTRY.lock() else {
        return Vec::new();
    };
    let (registry, claim) = CleanupClaim::take(registry, ticket_id);
    let busy = registry.active_by_ticket.get(ticket_id).is_some_and(|id| Some(id.as_str()) != job_id)
        || crate::services::agent_active_jobs::for_ticket_elsewhere(tasks_dir, ticket_id).is_some();
    drop(registry);
    let skipped = if busy {
        Some(format!("a job runs for {ticket_id}"))
    } else {
        running_t3_thread(tasks_dir, ticket_id).filter(|hold| !hold.waiting).map(|hold| hold.describe())
    };
    if let Some(reason) = skipped {
        return note(false, format!("{ticket_id} waits ({waiting}), but agent.worktree.waiting_run (`{command_line}`) ran nothing: {reason}."));
    }
    crate::storage::safety::check_no_storage_lock("agent.worktree.waiting_run");
    let notes = worktrees
        .iter()
        .map(|wt| {
            let mut command = Command::new(program);
            command.args(args).current_dir(&wt.path).stdin(Stdio::null());
            clear_repository_env(&mut command);
            let place = wt.path.display();
            let build_dir = resolve_repo_root(tasks_dir).and_then(|root| build_root_dir(&root, &wt.path));
            let output = command.output();
            if let Some(dir) = build_dir {
                let _ = relink_build_root_dir(&wt.path, &dir);
            }
            match output {
                Ok(output) if output.status.success() => {
                    WaitingRunNote { failed: false, message: format!("{ticket_id} waits ({waiting}): ran `{command_line}` in {place}.") }
                }
                Ok(output) => {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let last = stderr.lines().rev().find(|line| !line.trim().is_empty()).map(|line| format!(": {}", line.trim())).unwrap_or_default();
                    WaitingRunNote {
                        failed: true,
                        message: format!("agent.worktree.waiting_run (`{command_line}`) failed in {place} ({}){last}", output.status),
                    }
                }
                Err(err) => WaitingRunNote {
                    failed: true,
                    message: format!("agent.worktree.waiting_run (`{command_line}`) could not start in {place}: {}", start_failure(program, &wt.path, &err)),
                },
            }
        })
        .collect();
    drop(claim);
    notes
}

/// Why `program` could not start in `dir`. A missing folder and a program
/// that isn't on PATH fail alike, with "No such file or directory" (DEV-730).
fn start_failure(program: &str, dir: &std::path::Path, err: &std::io::Error) -> String {
    if err.kind() != std::io::ErrorKind::NotFound {
        return err.to_string();
    }
    if !dir.is_dir() {
        return "the folder is gone".to_string();
    }
    if program.contains('/') {
        return format!("`{program}` doesn't exist");
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    format!("`{program}` is not on this lotar's PATH ({})", path.to_string_lossy())
}

/// The job's [`run_waiting_command`] notes go to its log.
fn run_waiting_command_for_job(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig) {
    let notes = run_waiting_command(ticket_id, tasks_dir, config, Some(job_id));
    if notes.is_empty() {
        return;
    }
    update_job(job_id, |state| {
        for note in &notes {
            record_and_emit(state, "agent_job_progress", Some(note.message.clone()));
        }
    });
    flush_event_log();
}

/// Whether `path` in the worktree exists, is not a symlink, is ignored by
/// git and holds no tracked files.
fn build_output_removable(worktree: &std::path::Path, path: &str) -> bool {
    let Ok(metadata) = fs::symlink_metadata(worktree.join(path)) else {
        return false;
    };
    if metadata.file_type().is_symlink() {
        return false;
    }
    let git = |args: &[&str]| git_command(worktree).args(args).current_dir(worktree).output().ok();
    let ignored = git(&["check-ignore", "--quiet", "--", path]).is_some_and(|output| output.status.success());
    ignored && git(&["ls-files", "--", path]).is_some_and(|output| output.status.success() && output.stdout.is_empty())
}

fn remove_path(path: &std::path::Path) -> std::io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }
}

/// Initializes the job's persistent log file (if logging is enabled).
#[expect(clippy::too_many_arguments, reason = "the log header's independent fields from run_job")]
fn init_job_log(
    job_id: &str,
    runner_kind: AgentRunnerKind,
    profile: &AgentProfileDetail,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    config: &ResolvedConfig,
    created_at: &str,
    worktree_path: Option<String>,
    worktree_branch: Option<String>,
) {
    let workspace_root = tasks_dir.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| tasks_dir.to_path_buf());
    let logs_dir = crate::services::agent_log_service::effective_logs_dir(tasks_dir, config.agent_logs_dir.as_deref());
    let _ = AgentLogService::init_log(
        &workspace_root,
        logs_dir.as_deref(),
        crate::services::agent_log_service::JobLogHeader {
            job_id: job_id.to_string(),
            ticket_id: ticket_id.to_string(),
            runner: runner_kind.as_str().to_string(),
            created_at: created_at.to_string(),
            queued_at: JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).and_then(|state| state.record.queued_at.clone())),
            worktree_path,
            worktree_branch,
            model: profile.model.clone(),
            effort: profile.effort.clone(),
            agent_profile: JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).and_then(|state| state.record.agent_profile.clone())),
            host: crate::services::agent_hosts::job_host(job_id),
        },
    );
    if let Some(dir) = logs_dir.as_deref() {
        prune_job_logs(tasks_dir, &workspace_root, dir, &config.agent_job_history, job_id);
    }
}

/// Drop job logs past `agent.job_history` (DEV-693); jobs of open tickets
/// and running jobs stay.
fn prune_job_logs(
    tasks_dir: &std::path::Path,
    workspace_root: &std::path::Path,
    logs_dir: &str,
    history: &crate::config::types::AgentJobHistoryConfig,
    starting_job: &str,
) {
    let mut running: HashSet<String> = crate::services::agent_active_jobs::list(tasks_dir).into_iter().map(|job| job.job_id).collect();
    running.insert(starting_job.to_string());
    if let Ok(registry) = JOB_REGISTRY.lock() {
        running.extend(
            registry
                .jobs
                .iter()
                .filter(|(_, state)| state.runtime.is_some() || matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running))
                .map(|(id, _)| id.clone()),
        );
    }
    let mut open: HashMap<String, bool> = HashMap::new();
    let mut keep = |header: Option<&crate::services::agent_log_service::JobLogHeader>| {
        header.is_some_and(|header| {
            running.contains(&header.job_id) || *open.entry(header.ticket_id.clone()).or_insert_with(|| ticket_keeps_its_jobs(tasks_dir, &header.ticket_id))
        })
    };
    AgentLogService::prune_logs(workspace_root, logs_dir, history, &mut keep);
}

/// Whether a ticket's job logs are kept whatever their age: it is open, its
/// file can't be read to tell, or its ID is held by several tasks roots
/// (DEV-697). Done, archived (whatever their status), deleted and malformed
/// tickets' are not.
fn ticket_keeps_its_jobs(tasks_dir: &std::path::Path, ticket_id: &str) -> bool {
    use crate::storage::identity::TaskLookupError;
    match crate::storage::manager::Storage::new(tasks_dir).resolve_task_location(ticket_id) {
        Ok(location) => !location.archived && ticket_done_state(tasks_dir, ticket_id).is_none_or(|done| !done),
        Err(TaskLookupError::Ambiguous { .. }) => true,
        Err(TaskLookupError::NotFound(_) | TaskLookupError::Invalid(_)) => false,
    }
}

#[expect(
    clippy::too_many_arguments,
    clippy::needless_pass_by_value,
    reason = "job state moved into the worker thread; independent inputs from the single caller; bundling them only for this lint would not clarify the call"
)]
fn run_job(
    job_id: String,
    runner_kind: AgentRunnerKind,
    mut profile: AgentProfileDetail,
    tasks_dir: std::path::PathBuf,
    ticket_id: String,
    mut prompt: JobPrompt,
    mut user_prompt: String,
    config: ResolvedConfig,
) {
    update_job(&job_id, |state| state.worker_running = true);
    let mut slot = RunningJobSlot { job_id: &job_id, ticket_id: &ticket_id, tasks_dir: &tasks_dir, started: jiff::Timestamp::now() };
    if should_stop_job(&job_id) {
        return;
    }
    // A process killed during the worktree setup leaves this record, so the
    // next worker or server ends the job (DEV-598).
    let setup = JOB_REGISTRY.lock().ok().and_then(|registry| setup_record(&registry, &job_id, &ticket_id));
    if let Some(record) = setup.as_ref() {
        crate::services::agent_active_jobs::register(&tasks_dir, record);
    }
    // A paused job's retry that makes only its commit, in the worktree that
    // holds the work; the agent doesn't run again (DEV-604). A worktree that
    // went away meanwhile runs the agent's task again.
    let commit_retry = JOB_REGISTRY
        .lock()
        .ok()
        .and_then(|mut registry| registry.jobs.get_mut(&job_id)?.commit_retry.take())
        .filter(|retry| std::path::Path::new(&retry.worktree_path).is_dir());
    // It counts check reports since the paused job's first run, and the
    // commits landed since then (DEV-793, DEV-411).
    if let Some(retry) = commit_retry.as_ref() {
        update_job(&job_id, |state| {
            state.checks_since = retry.checks_since.clone();
            state.main_head_at_start = retry.main_head_at_start.clone();
        });
    }
    if let Some(carried) = JOB_REGISTRY.lock().ok().and_then(|mut registry| registry.jobs.get_mut(&job_id)?.carried_outcome.take()) {
        carry_outcome(&job_id, &tasks_dir, &ticket_id, carried);
    }
    let mut followed_note = match follow_ticket_work(&tasks_dir, &ticket_id, &config) {
        Ok(note) => note,
        Err(err) => {
            update_job_failure(&job_id, &ticket_id, format!("Worktree setup failed: {err}"), &tasks_dir);
            return;
        }
    };
    // A merge job of a repository with `agent.merge` merges without an
    // agent first (DEV-605); the agent starts only on a hand-off, in a new
    // session that reads why, without the check lock (DEV-1077).
    let mut merge_started_at = None;
    if let Some(settings) = config.agent_merge.as_ref().filter(|_| commit_retry.is_none() && merge::is_merge_job(&job_id)) {
        if crate::config::trust::TrustService::allows_commands(&tasks_dir) {
            let started_at = time::now_rfc3339();
            if !start_job(&job_id, runner_kind, &profile, &tasks_dir, &ticket_id, &config, &started_at, None) {
                return;
            }
            if let Some(note) = followed_note.take() {
                update_job(&job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(note.clone()));
                });
            }
            let summary = match merge::run(&job_id, &tasks_dir, &ticket_id, &config, settings) {
                merge::Outcome::Cancelled => return,
                merge::Outcome::Completed(summary) => {
                    let branch = build_worktree_branch(&config.agent_worktree.branch_prefix, &sanitize_worktree_token(&ticket_id));
                    update_job(&job_id, |state| state.record.worktree_branch = Some(branch.clone()));
                    comment_merge(&job_id, &tasks_dir, &ticket_id, &summary);
                    finalize_job(&job_id, &ticket_id, Some(0), &[], &tasks_dir, &config);
                    return;
                }
                merge::Outcome::HandOff(summary) => summary,
            };
            comment_merge(&job_id, &tasks_dir, &ticket_id, &summary);
            let hand_off = merge::hand_off_prompt(&summary, settings);
            prompt.prepend("Merge hand-off", &hand_off);
            user_prompt.insert_str(0, &hand_off);
            profile.session = Some(AgentSession::Fresh);
            merge_started_at = Some(started_at);
        } else {
            let note = crate::config::trust::TrustService::untrusted_message(&tasks_dir, "lotar's own merge (agent.merge)");
            update_job(&job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
        }
    }
    let agent = harness_agent(runner_kind);
    let agent_profile = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(&job_id).and_then(|state| state.record.agent_profile.clone()));
    let project = crate::services::agent_runner::session_project(&tasks_dir);
    let own_name = session_name(&project, &ticket_id, agent_profile.as_deref());
    // The session a `session: continue` job takes its next turn in, or why
    // it starts a new one (for the job log).
    let (mut continued, mut session_reason) = match (profile.session == Some(AgentSession::Continue) && commit_retry.is_none(), agent) {
        (false, _) => (None, None),
        (true, None) => (None, Some("The command runner has no session to continue; this job starts the command as usual.".to_string())),
        (true, Some(agent)) => match crate::services::agent_runner::continuable_session(
            &crate::services::agent_runner::session_to_continue(&project, &ticket_id, agent_profile.as_deref()),
            agent,
            &tasks_dir,
        ) {
            Ok(record) => (Some(record), None),
            Err(reason) => (None, Some(reason)),
        },
    };
    // A session idle past the agent's prompt cache costs a full cache write
    // to resume; a new one with a handoff is cheaper (DEV-603).
    let mut handoff_from = None;
    let mut handoff_why = "it was idle too long";
    // A t3 job's retry after a usage limit continues the paused job's thread
    // however long it waited: T3 Code resumes that thread's paused turn at
    // the reset, so a new thread would run beside it (DEV-833).
    let after_limit =
        runner_kind == AgentRunnerKind::T3 && JOB_REGISTRY.lock().is_ok_and(|registry| registry.jobs.get(&job_id).is_some_and(|state| state.after_limit));
    if runner_kind == AgentRunnerKind::T3
        && let Some(record) = continued.as_ref()
        && let Some(provider) = profile.provider.as_deref()
        && let previous = record.profile.provider.as_deref()
        && previous.map(canonical_provider) != Some(canonical_provider(provider))
        && (is_review_job(&tasks_dir, &ticket_id, agent_profile.as_deref())
            || (!after_limit
                && (profile.usage_fallback.is_some() || AgentQueueService::pauses(&tasks_dir).iter().any(|pause| pause.reason == PauseReason::Usage))))
    {
        let previous = previous.unwrap_or("an unknown provider");
        session_reason = Some(format!("The session {} uses {previous}; this job starts a new thread on {provider} with a handoff.", record.name));
        handoff_from = continued.take();
        handoff_why = "the job is routed to a different provider";
    }
    if after_limit && let Some(record) = continued.as_ref() {
        session_reason = Some(format!("Continuing the session {}: this job retries one paused on a usage limit, in the same T3 Code thread.", record.name));
    } else if let Some(record) = continued.as_ref()
        && let Some(idle) = idle_since(&record.last_used)
    {
        let limit = profile.continue_within_minutes.unwrap_or(DEFAULT_CONTINUE_WITHIN_MINUTES);
        let minutes = idle.as_mins();
        if idle >= SignedDuration::from_mins(i64::try_from(limit).unwrap_or(i64::MAX)) {
            session_reason = Some(format!(
                "The session {} was last used {minutes} minutes ago, not within continue_within_minutes ({limit}); this job starts a new one with a handoff.",
                record.name
            ));
            handoff_from = continued.take();
        } else {
            session_reason =
                Some(format!("Continuing the session {}, last used {minutes} minutes ago (within continue_within_minutes, {limit}).", record.name));
        }
    }
    // A t3 session of a job before DEV-652 ran in the main checkout, its
    // thread in a worktree T3 Code made; the job then starts a new thread in
    // lotar's worktree, with a handoff from that one.
    if runner_kind == AgentRunnerKind::T3
        && config.agent_worktree.enabled
        && let Some(record) = continued.as_ref()
        && worktree_context_at(&tasks_dir, &record.cwd).worktree_path.is_none()
    {
        session_reason = Some(format!(
            "The session {}'s T3 Code thread runs in a worktree T3 Code made; this job starts a new thread in the ticket's worktree, with a handoff.",
            record.name
        ));
        handoff_from = continued.take();
        handoff_why = "its T3 Code thread runs in a worktree T3 Code made";
    }
    // A job on an agent host continues only a thread that runs there, and
    // a job on the Mac only one here (DEV-901); else a new one, with a handoff.
    let placed = placed_host(&job_id, &tasks_dir, &ticket_id, &config);
    if let Some(record) = continued.as_ref() {
        let wanted = placed.as_ref().and_then(|(_, host)| host.as_ref()).map(|host| host.t3_environment.as_str());
        let had = record.profile.environment.as_deref();
        if had != wanted {
            let machine = |environment: Option<&str>| environment.map_or_else(|| "on this Mac".to_string(), |environment| format!("on {environment}"));
            session_reason = Some(format!(
                "The session {}'s thread runs {}, this job {}; it starts a new thread with a handoff.",
                record.name,
                machine(had),
                machine(wanted)
            ));
            handoff_from = continued.take();
            handoff_why = "its thread runs on another machine";
        }
    }
    // A continued t3 session without a thread launches one on this job's
    // provider and model, unless harnessmux finds one its last launch made
    // (DEV-966).
    if let Some(record) = continued.as_ref()
        && crate::services::agent_runner::t3_session_without_thread(record)
    {
        let note = format!(
            "The session {} has no T3 Code thread: unless T3 Code made one for its last launch, it starts one on this job's provider and model.",
            record.name
        );
        session_reason = Some(session_reason.map_or(note.clone(), |reason| format!("{reason} {note}")));
    }
    // A resumed session runs on the model and effort it started with, also
    // a merge that continues the reviewer's (DEV-672): the job shows those.
    if let Some(record) = continued.as_ref().filter(|record| !crate::services::agent_runner::t3_session_without_thread(record)) {
        profile.model = record.profile.model.clone();
        profile.effort = record.profile.effort.map(|effort| effort.as_str().to_string()).or_else(|| {
            // T3 launches store the resolved option in harnessmux and the requested effort in the job log.
            let thread = record.agent_session.as_deref().filter(|_| runner_kind == AgentRunnerKind::T3)?;
            saved_jobs(&tasks_dir)
                .into_iter()
                .filter(|job| job.header.job_id != job_id && job.status.as_ref().and_then(|status| status.agent_session.as_deref()) == Some(thread))
                .min_by(|a, b| a.header.created_at.cmp(&b.header.created_at))
                .and_then(|job| job.header.effort)
        });
        update_job(&job_id, |state| {
            state.record.model = profile.model.clone();
            state.record.effort = profile.effort.clone();
        });
    }
    // A job that starts a new session starts its profile's own, never
    // replacing another profile's.
    let name = continued.as_ref().map_or(own_name, |record| record.name.clone());
    // A commit retry runs where the paused job's work waits (DEV-604). A
    // continued session stays where it ran. Every other job, a t3 job's too
    // (DEV-652), runs in the ticket's worktree.
    let prepared = if let Some(retry) = commit_retry.as_ref() {
        let mut context = worktree_context_at(&tasks_dir, std::path::Path::new(&retry.worktree_path));
        context.worktree_branch = retry.worktree_branch.clone().or(context.worktree_branch);
        context.note = Some(format!(
            "Retries only the commit job {} couldn't make: its work waits in {}, and the agent doesn't run again.",
            retry.job_id, retry.worktree_path
        ));
        Ok(context)
    } else if let Some(record) = continued.as_ref() {
        continued_worktree_context(&tasks_dir, &record.cwd, &config)
    } else {
        prepare_worktree(&tasks_dir, &ticket_id, &config)
    };
    let worktree_context = match prepared {
        Ok(context) => {
            update_job(&job_id, |state| {
                state.record.worktree_path = context.worktree_path.as_ref().map(|path| path.to_string_lossy().to_string());
                state.record.worktree_branch = context.worktree_branch.clone();
            });
            if let Some(path) = context.worktree_path.as_ref() {
                let msg = format!("Worktree: {}", path.to_string_lossy());
                update_job(&job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(msg.clone()));
                });
            }
            context
        }
        Err(err) => {
            if config.agent_worktree.enabled {
                // The failure goes to the job's log, so `agent status` shows it.
                init_job_log(&job_id, runner_kind, &profile, &tasks_dir, &ticket_id, &config, &time::now_rfc3339(), None, None);
                update_job_failure(&job_id, &ticket_id, format!("Worktree setup failed: {err}"), &tasks_dir);
                return;
            }
            let msg = format!("Worktree setup skipped: {}", err);
            update_job(&job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(msg.clone()));
            });
            WorktreeContext {
                working_dir: resolve_repo_root(&tasks_dir).unwrap_or_else(|| tasks_dir.clone()),
                worktree_path: None,
                worktree_branch: None,
                note: None,
            }
        }
    };

    let started_at = match merge_started_at {
        Some(started_at) => started_at,
        None => {
            let started_at = time::now_rfc3339();
            let worktree = (worktree_context.worktree_path.as_ref().map(|p| p.to_string_lossy().to_string()), worktree_context.worktree_branch.clone());
            if !start_job(&job_id, runner_kind, &profile, &tasks_dir, &ticket_id, &config, &started_at, Some(worktree)) {
                return;
            }
            started_at
        }
    };
    let is_merge_job = merge::is_merge_job(&job_id);
    let fallback_note = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(&job_id)?.fallback_note.clone());
    for note in fallback_note.into_iter().chain(followed_note).chain(session_reason).chain(worktree_context.note.clone()) {
        update_job(&job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
    let ticket_ref = format!("refs/heads/{}", build_worktree_branch(&config.agent_worktree.branch_prefix, &sanitize_worktree_token(&ticket_id)));

    // Other processes see the job, and can ask to cancel it or send it a
    // message (DEV-279). The record names the session before the runner
    // starts it, and a wrapper without a record refuses ticket changes
    // (DEV-360).
    let active_record = JOB_REGISTRY
        .lock()
        .ok()
        .and_then(|registry| registry.jobs.get(&job_id).map(|state| active_record_of(state, &ticket_id, &started_at, agent.map(|_| name.clone()))));
    if let Some(record) = active_record.as_ref() {
        crate::services::agent_active_jobs::register(&tasks_dir, record);
    }

    let mut context_messages = vec![build_user_message(&user_prompt)];
    // The new session replaces a skipped one of its own name: keep that
    // round's log for the handoff and later jobs (DEV-611).
    let handoff_from = match handoff_from {
        Some(record) if record.name == name => match crate::services::agent_runner::keep_session(&name) {
            Ok(kept) => Some(kept),
            Err(err) => {
                let end = RunEnd::Failed(format!("Could not keep the session {name} before a new one replaces it: {err}"));
                end_job(&job_id, &ticket_id, end, &context_messages, &tasks_dir, &config);
                return;
            }
        },
        Some(record) => {
            let events = crate::services::agent_runner::registry().events_path(&record.name);
            Some((record, events))
        }
        None => None,
    };
    if let Some((record, events)) = handoff_from.as_ref() {
        prompt.append("Handoff", &handoff_text(&tasks_dir, &ticket_id, &ticket_ref, record, events, handoff_why));
    }
    let env = job_env(&job_id, &tasks_dir, &ticket_id, &config, &profile, runner_kind);
    collect_waiting_on_host(&job_id, &ticket_id, &tasks_dir);
    // A job on an agent host readies the host; one it can't take runs here
    // once the Mac has a slot (DEV-901).
    let mut on_host = None;
    if let Some((host_name, host)) = placed {
        let set_up = match (host.as_ref(), worktree_context.worktree_path.as_ref(), worktree_context.worktree_branch.as_ref(), resolve_repo_root(&tasks_dir)) {
            _ if commit_retry.is_some() => Err("the job only makes a commit".to_string()),
            (None, ..) => Err("the config no longer names the host".to_string()),
            (Some(host), Some(worktree), Some(branch), Some(root)) => hosted::Hosted::set_up(
                &job_id,
                &host_name,
                host,
                &hosted::Checkout { repo_root: &root, worktree, branch },
                &host_thread_settings(&profile),
                Some(host_mcp_server(
                    &tasks_dir,
                    &env,
                    lost_host_connection(&job_id, &name, crate::services::agent_hosts::Ssh::new(&host.ssh), runner_kind == AgentRunnerKind::T3),
                )),
                host_check(&profile),
            ),
            _ => Err("the job has no worktree to push there".to_string()),
        };
        match set_up {
            Ok((hosted, notes)) => {
                for note in notes {
                    update_job(&job_id, |state| {
                        record_and_emit(state, "agent_job_progress", Some(note.clone()));
                    });
                }
                on_host = Some(hosted);
            }
            Err(why) => {
                crate::services::agent_hosts::release(&job_id);
                if let Some(host) = host.as_ref() {
                    crate::services::agent_hosts::forget_probe(&host_name, host);
                }
                let workspace_root = tasks_dir.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| tasks_dir.clone());
                let logs_dir = crate::services::agent_log_service::effective_logs_dir(&tasks_dir, config.agent_logs_dir.as_deref());
                let _ = AgentLogService::update_header(&workspace_root, logs_dir.as_deref(), &job_id, |header| header.host = None);
                let note = format!("Runs on this Mac, not on {host_name}: {why}");
                update_job(&job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(note.clone()));
                });
                // Until it claims a slot here, the job holds none: two
                // jobs that wait so don't count each other.
                crate::services::agent_active_jobs::mark_mac_waiting(&tasks_dir, &job_id, &ticket_id);
                if let Some(record) = JOB_REGISTRY
                    .lock()
                    .ok()
                    .and_then(|registry| registry.jobs.get(&job_id).map(|state| active_record_of(state, &ticket_id, &started_at, agent.map(|_| name.clone()))))
                {
                    crate::services::agent_active_jobs::register(&tasks_dir, &record);
                }
                if !wait_for_mac_slot(&job_id, &tasks_dir, &ticket_id, is_merge_job) {
                    return;
                }
                // Its provider slot was taken as it claimed the Mac's: the
                // job's end gives that one back too (DEV-1108).
                slot.started = jiff::Timestamp::now();
            }
        }
    }
    // A merge agent runs the checks: it takes the check lock of the machine
    // it runs on for each check it runs and frees it in between, so the
    // next merge's checks run while it reads and edits (DEV-1077, DEV-1137).
    // A job that only commits runs no agent.
    if is_merge_job && commit_retry.is_none() {
        let host = on_host.as_ref().map(|hosted| hosted.name.as_str());
        prompt.append("Check lock", &check_lock_note(config.agent_merge.as_ref().and_then(|merge| merge.check_cores), host));
    }
    let watch = on_host.as_ref().and_then(|hosted| watch_host(&job_id, hosted));
    let end = match agent {
        _ if commit_retry.is_some() => launch_gate(&job_id, &tasks_dir).unwrap_or(RunEnd::Exited(Some(0))),
        None => match launch_gate(&job_id, &tasks_dir) {
            Some(held) => held,
            None => run_command(&job_id, &profile, &prompt, env, &worktree_context.working_dir, &tasks_dir, &ticket_id, active_record),
        },
        Some(agent) => {
            let launch = SessionLaunch {
                agent,
                runner_kind,
                name: &name,
                ticket_ref: &ticket_ref,
                resume: continued.is_some(),
                cwd: &worktree_context.working_dir,
                writable_dirs: extra_writable_dirs(&worktree_context.working_dir, &tasks_dir, is_merge_job),
                hosted: on_host.as_ref(),
            };
            run_session(&job_id, &launch, &profile, &prompt, env, &tasks_dir, &ticket_id, &mut context_messages)
        }
    };
    // The runner didn't launch: the job leaves its host and ends (DEV-964).
    if let RunEnd::Held { paused, note } = end {
        if let Some(hosted) = on_host.take() {
            drop(watch);
            crate::services::agent_hosts::clear_cut_off(&job_id);
            finish_on_host(&job_id, &ticket_id, hosted, RunEnd::Stopped, &name);
        }
        if paused {
            end_unfinished_job(&job_id, &ticket_id, &note, true, None, &tasks_dir);
        } else {
            update_job_failure(&job_id, &ticket_id, note, &tasks_dir);
        }
        return;
    }
    let end = match on_host {
        Some(hosted) => {
            let run =
                JobRun { job_id: &job_id, runner_kind, agent, name: &name, profile: &profile, tasks_dir: &tasks_dir, ticket_id: &ticket_id, config: &config };
            match end_on_host(&run, hosted, end, watch, &mut context_messages) {
                Some(end) => end,
                None => return,
            }
        }
        None => end,
    };
    end_job(&job_id, &ticket_id, end, &context_messages, &tasks_dir, &config);
}

/// A job's run, as [`end_on_host`] goes on with it.
struct JobRun<'a> {
    job_id: &'a str,
    runner_kind: AgentRunnerKind,
    agent: Option<&'a str>,
    name: &'a str,
    profile: &'a AgentProfileDetail,
    tasks_dir: &'a std::path::Path,
    ticket_id: &'a str,
    config: &'a ResolvedConfig,
}

/// The end of a session run on a host: cut off by its hours (DEV-998), the
/// job waits for them and resumes its session there to its end (`None`);
/// else its end once its commits came back.
fn end_on_host(
    run: &JobRun,
    hosted: hosted::Hosted,
    end: RunEnd,
    watch: Option<crate::services::agent_hosts::HostWatch>,
    context_messages: &mut Vec<crate::services::agent_context_service::AgentContextMessage>,
) -> Option<RunEnd> {
    let Some((agent, host_name)) = run.agent.zip(cut_off_by_hours(run.job_id, &hosted, &end, watch.as_ref())) else {
        // Not cut off: a loss the watch marked doesn't outlive the job.
        crate::services::agent_hosts::clear_cut_off(run.job_id);
        return Some(finish_on_host(run.job_id, run.ticket_id, hosted, end, run.name));
    };
    drop((hosted, watch));
    let _ = AgentContextService::append_messages(run.tasks_dir, run.config, run.ticket_id, std::mem::take(context_messages), None);
    let why = format!("{host_name} went away after its hours ended");
    resume_session_to_end(run.job_id, run.runner_kind, agent, run.name, run.profile, run.tasks_dir, run.ticket_id, run.config, &why, Some(&host_name));
    None
}

/// Frees the job's slot on its host, and drops its cut-off mark, when dropped.
struct HostSlot<'a>(&'a str);

impl Drop for HostSlot<'_> {
    fn drop(&mut self) {
        crate::services::agent_hosts::release(self.0);
        crate::services::agent_hosts::clear_cut_off(self.0);
    }
}

/// Watch the job's host for a loss in the hour after its hours (DEV-998),
/// with a note in the job when it sees one. The loss marks the job cut off
/// at once: a restart of lotar before its runner reports it (T3 Code waits
/// up to an hour) still takes it over as one.
fn watch_host(job_id: &str, hosted: &hosted::Hosted) -> Option<crate::services::agent_hosts::HostWatch> {
    let (job_id, name, host) = (job_id.to_string(), hosted.name.clone(), hosted.host.clone());
    crate::services::agent_hosts::HostWatch::start(&hosted.host, move |at| {
        if let Some(opens) = crate::services::agent_hosts::hours_just_ended(&host, at) {
            crate::services::agent_hosts::mark_cut_off(&job_id, opens);
        }
        let note = format!("{name} doesn't answer since {}, after its hours ended.", crate::services::agent_hosts::host_clock(&host, at));
        update_job(&job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    })
}

/// A host job cut off at the end of its host's hours (DEV-998): the run
/// didn't end well and the host went away within an hour after its hours
/// ended, as one that powers off then: the `watch` saw it go, also when it
/// answers again by now, or it doesn't answer now. The job doesn't fail:
/// its worktree stays there and it resumes when the hours start again
/// ([`wait_for_host_hours`]), not before. The host's name, after a note
/// in the job.
fn cut_off_by_hours(job_id: &str, hosted: &hosted::Hosted, end: &RunEnd, watch: Option<&crate::services::agent_hosts::HostWatch>) -> Option<String> {
    if should_stop_job(job_id) || matches!(end, RunEnd::Stopped | RunEnd::WaitingForAnswer(_) | RunEnd::Exited(Some(0))) {
        return None;
    }
    let watched = watch.and_then(crate::services::agent_hosts::HostWatch::lost_at);
    let opens = crate::services::agent_hosts::hours_just_ended(&hosted.host, watched.unwrap_or_else(crate::services::agent_hosts::now))?;
    if watched.is_none() && hosted.ssh.run("true").is_ok() {
        return None;
    }
    let note = format!(
        "Paused, not failed: {} went away after its hours ended. Its worktree stays there; the job resumes there after {}.",
        hosted.name,
        crate::services::agent_hosts::host_clock(&hosted.host, opens)
    );
    update_job(job_id, |state| {
        record_and_emit(state, "agent_job_progress", Some(note.clone()));
    });
    crate::services::agent_hosts::mark_cut_off(job_id, opens);
    Some(hosted.name.clone())
}

/// How often a job that waits for its host's hours looks again.
const HOST_WAIT_STEP: Duration = if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(5) };

/// Wait until the job's host answers (DEV-998): outside its hours until
/// they start, then wake it until it answers, at most an hour. A job the
/// host cut off waits for those hours also when it answers before. The
/// job keeps its slot there meanwhile. `false` when it was cancelled.
fn wait_for_host_hours(job_id: &str, tasks_dir: &std::path::Path, name: &str, host: &crate::config::types::AgentHostConfig) -> bool {
    use crate::services::agent_hosts::{HostWait, host_clock, host_wait, wake};
    crate::services::agent_hosts::assign_resumed(job_id, name);
    let ssh = crate::services::agent_hosts::Ssh::new(&host.ssh);
    let progress = |note: String| {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    };
    let (mut until, mut opened, cut_off) = (None, None, crate::services::agent_hosts::cut_off_until(job_id));
    loop {
        let now = crate::services::agent_hosts::now();
        // Asleep until the hours start: no ssh meanwhile.
        let step = match until {
            Some(until) if now < until => None,
            _ => Some(host_wait(host, now, ssh.run("true").is_ok(), opened, cut_off)),
        };
        // A host that answers takes the job, also a cancelled one: its commits come back.
        if step == Some(HostWait::Resume) {
            return true;
        }
        if wait_cancelled(job_id, tasks_dir) {
            crate::services::agent_hosts::release(job_id);
            return false;
        }
        if let Some(HostWait::Until(opens)) = step {
            progress(format!("Waits for {name}'s hours: resumes there after {}.", host_clock(host, opens)));
            until = Some(opens);
        }
        if step == Some(HostWait::Wake) {
            if opened.is_none() {
                opened = Some(now);
                progress(format!("{name}'s hours started; waits for it to answer."));
            }
            if wake(name, host, now) {
                progress(format!("Woke {name} at {}.", host_clock(host, now)));
            }
            std::thread::sleep(HOST_WAIT_STEP * 6);
        } else {
            std::thread::sleep(HOST_WAIT_STEP);
        }
    }
}

/// The job's agent table with `agent` run over ssh on its host (DEV-911),
/// with the profile's env but not the Mac's PATH and lotar paths.
fn host_agent_table(
    hosted: &hosted::Hosted,
    table: harnessmux::AgentTable,
    agent: &str,
    profile: &AgentProfileDetail,
) -> Result<harnessmux::AgentTable, String> {
    let env = crate::services::agent_runner::expand_env_map(&profile.env).into_iter().collect();
    hosted.agent_table(table, agent, &env)
}

/// What a host's thread gets of the profile (DEV-901): its deny rules and env.
fn host_thread_settings(profile: &AgentProfileDetail) -> hosted::ThreadSettings {
    hosted::ThreadSettings {
        deny: profile.tools.as_ref().map(|tools| tools.disallowed.clone()).unwrap_or_default(),
        env: crate::services::agent_runner::expand_env_map(&profile.env).into_iter().collect(),
    }
}

/// The lotar MCP server a host's thread reaches on this Mac: the job's env,
/// so it knows the job, and the job server's tools.
fn host_mcp_server(tasks_dir: &std::path::Path, env: &HashMap<String, String>, on_lost: Box<dyn Fn(&str) + Send>) -> hosted::McpServer {
    let program = current_lotar_binary().unwrap_or_else(|| std::path::PathBuf::from("lotar"));
    let mut server_env: std::collections::BTreeMap<String, String> = env.iter().map(|(key, value)| (key.clone(), value.clone())).collect();
    if let harnessmux::McpServer::Stdio { env, .. } = crate::services::agent_runner::lotar_mcp_server(&program.to_string_lossy(), tasks_dir) {
        server_env.extend(env);
    }
    hosted::McpServer { program, env: server_env, on_lost }
}

/// What a broken connection to the host does: the job notes it and its
/// thread stops (DEV-901). A headless agent there (DEV-911) runs over an
/// ssh connection of its own, which goes on without lotar's MCP server
/// (DEV-931); its guard stops it only when that one breaks too.
fn lost_host_connection(job_id: &str, session: &str, ssh: crate::services::agent_hosts::Ssh, thread: bool) -> Box<dyn Fn(&str) + Send> {
    let (job_id, session) = (job_id.to_string(), session.to_string());
    Box::new(move |why: &str| {
        let mut note = if thread {
            format!("{why}; the thread stops.")
        } else {
            format!("{why}; the agent there goes on without lotar's MCP tools, and the job fails when its turn ends.")
        };
        if thread
            && let Some(thread) = host_thread(&session, &ssh)
            && let Err(err) = crate::services::t3_thread_api::stop_thread(&T3Cli::routed(), &thread, why)
        {
            note = format!("{why}; stopping its thread on {} failed: {err}", ssh.target);
        }
        update_job(&job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    })
}

/// The thread of the job's session on its host, routed there.
fn host_thread(session: &str, ssh: &crate::services::agent_hosts::Ssh) -> Option<String> {
    let thread = crate::services::agent_runner::registry().load(session).ok()?.agent_session?;
    crate::services::agent_hosts::route_thread(&thread, ssh);
    Some(thread)
}

/// The end of a job on a host (DEV-901): a stopped job's thread stops there,
/// and the commits come back to the Mac. A thread that waits for an answer
/// keeps its worktree there; a headless agent's (DEV-931) comes back whole.
/// Commits that can't come back hand the ticket back with why.
fn finish_on_host(job_id: &str, ticket_id: &str, mut hosted: hosted::Hosted, end: RunEnd, session: &str) -> RunEnd {
    let progress = |note: &str| {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.to_string()));
        });
    };
    let thread = if hosted.thread { host_thread(session, &hosted.ssh) } else { None };
    crate::services::agent_hosts::release(job_id);
    // A cancelled job's thread stops like any other's, below.
    let end = match end {
        RunEnd::WaitingForAnswer(_) if should_stop_job(job_id) => RunEnd::Stopped,
        end => end,
    };
    // A headless agent's turn is over (DEV-931): what it left there is
    // committed and all comes back, so the answered job runs on either
    // machine.
    if !hosted.thread
        && let RunEnd::WaitingForAnswer(message) = end
    {
        let note = match hosted.bring_back(ticket_id, true) {
            Ok(notes) => {
                for note in notes {
                    progress(&note);
                }
                format!("It ran on {}; its commits, with what it left uncommitted there, are on this Mac.", hosted.name)
            }
            Err(err) => format!("It ran on {}; its commits didn't come back to the Mac: {err}. Its worktree stays there.", hosted.name),
        };
        return RunEnd::WaitingForAnswer(format!("{message}\n\n{note}"));
    }
    if let RunEnd::WaitingForAnswer(message) = end {
        let name = hosted.name.clone();
        let note = match hosted.bring_back_so_far(ticket_id) {
            Ok(notes) => {
                for note in notes {
                    progress(&note);
                }
                format!("Its commits so far are on this Mac; its worktree and lotar's MCP connection stay on {name} for the answer.")
            }
            Err(err) => format!("Its commits didn't come back to the Mac: {err}. Its worktree stays on {name}."),
        };
        wait_on_host(ticket_id, job_id, thread, hosted);
        return RunEnd::WaitingForAnswer(format!("{message}\n\nThe thread runs on {name}. {note}"));
    }
    let lost = hosted.lost();
    if (lost.is_some() || should_stop_job(job_id) || matches!(end, RunEnd::Stopped))
        && let Some(thread) = thread.as_ref()
        && let Err(err) = crate::services::t3_thread_api::stop_thread(&T3Cli::routed(), thread, "lotar's job stopped")
    {
        progress(&format!("Could not stop the thread {thread} on {}: {err}", hosted.name));
    }
    let good = matches!(end, RunEnd::Exited(Some(0))) && lost.is_none() && !should_stop_job(job_id);
    // A headless agent that ended its turn after its MCP connection broke may
    // have lost its ticket changes, a review's verdict among them: its job
    // fails rather than send the ticket on (DEV-983).
    let end = match (end, lost) {
        (RunEnd::Exited(Some(0)), Some(why)) if !should_stop_job(job_id) => {
            RunEnd::Failed(format!("{why} during the job: its changes to the ticket after that may be missing, so the job doesn't count as done."))
        }
        (end, _) => end,
    };
    // A headless agent or thread taken over after lotar restarted ran
    // without lotar's MCP connection (a thread's socket went with the old ssh
    // connection), and the lotar CLI there sees no tickets: its ticket
    // changes may be missing, so its job fails too (DEV-983, DEV-1115). What
    // it did there still comes back.
    let end = match end {
        RunEnd::Exited(Some(0)) if !hosted.has_mcp() && !should_stop_job(job_id) => RunEnd::Failed(format!(
            "It went on on {} without lotar's MCP connection after lotar restarted, and the lotar CLI there sees no tickets: its changes to the ticket may be missing, so the job doesn't count as done.",
            hosted.name
        )),
        end => end,
    };
    match hosted.bring_back(ticket_id, good) {
        Ok(notes) => {
            for note in notes {
                progress(&note);
            }
            end
        }
        Err(err) => {
            let message = format!("The commits of {ticket_id} on {} didn't come back to the Mac: {err}. Its worktree stays there.", hosted.name);
            if good {
                RunEnd::HandedBack(message)
            } else {
                progress(&message);
                end
            }
        }
    }
}

/// Host jobs whose thread waits for an answer, by ticket (DEV-901): the job
/// that takes the answered thread over gets its worktree and MCP connection
/// on the host and brings its commits back at its end.
static WAITING_ON_HOST: LazyLock<Mutex<HashMap<String, WaitingOnHost>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// A host job whose thread waits for an answer.
struct WaitingOnHost {
    job_id: String,
    /// The waiting T3 Code thread, routed to the host.
    thread: Option<String>,
    /// The tasks directory and the ticket's status and assignee as the
    /// job's end left them with the question (DEV-929); unset until then.
    question: Option<(std::path::PathBuf, (String, Option<String>))>,
    hosted: hosted::Hosted,
}

/// The hosts, by name, where a host job's thread waits for an answer (DEV-990).
fn hosts_waited_on() -> Vec<String> {
    WAITING_ON_HOST.lock().map(|waiting| waiting.values().map(|entry| entry.hosted.name.clone()).collect()).unwrap_or_default()
}

fn wait_on_host(ticket_id: &str, job_id: &str, thread: Option<String>, hosted: hosted::Hosted) {
    if let Ok(mut waiting) = WAITING_ON_HOST.lock() {
        waiting.insert(ticket_id.to_string(), WaitingOnHost { job_id: job_id.to_string(), thread, question: None, hosted });
    }
}

/// Record the ticket's state the job's end left with its question, so a
/// later look sees when the question is dropped (DEV-929).
fn note_question_on_host(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path) {
    let Some(state) = ticket_state(tasks_dir, ticket_id) else {
        return;
    };
    if let Ok(mut waiting) = WAITING_ON_HOST.lock()
        && let Some(entry) = waiting.values_mut().find(|entry| entry.job_id == job_id)
    {
        entry.question = Some((tasks_dir.to_path_buf(), state));
    }
}

fn take_waiting_on_host(ticket_id: &str) -> Option<WaitingOnHost> {
    let mut waiting = WAITING_ON_HOST.lock().ok()?;
    let key = waiting.keys().find(|key| crate::storage::identity::aliases_match(key, ticket_id))?.clone();
    waiting.remove(&key)
}

/// A new job of a ticket whose thread waited for an answer on a host and
/// wasn't taken over (DEV-901): the waiting job ends there
/// ([`end_wait_on_host`]) before this one starts.
fn collect_waiting_on_host(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path) {
    let Some(entry) = take_waiting_on_host(ticket_id) else {
        return;
    };
    for note in end_wait_on_host(entry, ticket_id, tasks_dir, &format!("lotar's job {job_id} took {ticket_id} over")) {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
}

/// End the tasks directory's host jobs whose question is gone (DEV-929):
/// the ticket is done, or no longer has the status or assignee the question
/// left. A new job or takeover that took the entry first wins, also one
/// that runs but hasn't taken it yet: a takeover moves the ticket to its
/// agent before its job reaches [`resumed_on_host`].
fn close_dropped_waits_on_host(tasks_dir: &std::path::Path) {
    let canonical = |path: &std::path::Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let here = canonical(tasks_dir);
    let questions: Vec<(String, String, (String, Option<String>))> = match WAITING_ON_HOST.lock() {
        Ok(waiting) => waiting
            .iter()
            .filter_map(|(ticket, entry)| {
                let (dir, state) = entry.question.as_ref()?;
                (canonical(dir) == here).then(|| (ticket.clone(), entry.job_id.clone(), state.clone()))
            })
            .collect(),
        Err(_) => return,
    };
    for (ticket_id, job_id, asked) in questions {
        if AgentJobService::has_active_job_in(tasks_dir, &ticket_id) {
            continue;
        }
        let why = if ticket_done_state(tasks_dir, &ticket_id) == Some(true) {
            format!("{ticket_id} is done")
        } else {
            match ticket_state(tasks_dir, &ticket_id) {
                Some(now) if now != asked => format!("{ticket_id} no longer waits for the answer"),
                Some(_) => continue,
                None => format!("{ticket_id} is gone"),
            }
        };
        let entry = WAITING_ON_HOST.lock().ok().and_then(|mut waiting| {
            let same = waiting.get(&ticket_id).is_some_and(|entry| entry.job_id == job_id);
            same.then(|| waiting.remove(&ticket_id)).flatten()
        });
        let Some(entry) = entry else { continue };
        for note in end_wait_on_host(entry, &ticket_id, tasks_dir, &why) {
            update_job(&job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
        }
    }
}

/// End a host job's wait for an answer `why`: what its thread committed
/// there since comes back first and its MCP connection closes; then the
/// thread stops there (DEV-929), so an answer in it no longer runs it
/// without its worktree. A stop that fails is also commented on the
/// ticket. The notes for the job log.
fn end_wait_on_host(entry: WaitingOnHost, ticket_id: &str, tasks_dir: &std::path::Path, why: &str) -> Vec<String> {
    let WaitingOnHost { mut hosted, thread, job_id: waited, .. } = entry;
    let mut notes = hosted.bring_back(ticket_id, false).unwrap_or_else(|err| {
        vec![format!(
            "What the earlier thread of {ticket_id} committed on {} after its question didn't come back: {err}. Its commits up to the question are here.",
            hosted.name
        )]
    });
    let Some(thread) = thread else {
        return notes;
    };
    match crate::services::t3_thread_api::stop_thread(&T3Cli::routed(), &thread, why) {
        Ok(()) => notes.push(format!("Stopped the thread {thread} of the job {waited} that waited for an answer on {}: {why}.", hosted.name)),
        Err(err) => {
            let note = format!(
                "Could not stop the thread {thread} of the job {waited} that waits for an answer on {} ({why}): {err}. Stop it there: an answer in it runs it without its worktree.",
                hosted.name
            );
            let _ = TaskService::add_comment_with_context(
                &mut Storage::new(tasks_dir),
                ticket_id,
                &note,
                crate::services::task_service::CommentContext::automation(),
            );
            notes.push(note);
        }
    }
    notes
}

/// The host a taken-over job runs on (DEV-901): the waiting job's worktree
/// and MCP connection there, else (lotar restarted meanwhile) its worktree
/// alone, for a `t3` thread (`thread`) or a headless agent (DEV-931). The
/// job holds a slot there and brings the commits back.
fn resumed_on_host(
    job_id: &str,
    ticket_id: &str,
    host: Option<&str>,
    tasks_dir: &std::path::Path,
    config: &ResolvedConfig,
    thread: bool,
) -> Option<hosted::Hosted> {
    let hosted = take_waiting_on_host(ticket_id).map(|entry| entry.hosted).or_else(|| {
        let name = host?;
        let host = config.agent_hosts.get(name)?;
        let (worktree, branch) =
            JOB_REGISTRY.lock().ok()?.jobs.get(job_id).and_then(|state| Some((state.record.worktree_path.clone()?, state.record.worktree_branch.clone()?)))?;
        let root = resolve_repo_root(tasks_dir)?;
        let checkout = hosted::Checkout { repo_root: &root, worktree: std::path::Path::new(&worktree), branch: &branch };
        hosted::Hosted::attach(name, host, &checkout, thread)
            .map_err(|err| {
                update_job(job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(format!("Its commits on {name} can't come back: {err}")));
                });
            })
            .ok()
    })?;
    crate::services::agent_hosts::assign_resumed(job_id, &hosted.name);
    let workspace_root = tasks_dir.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| tasks_dir.to_path_buf());
    let logs_dir = crate::services::agent_log_service::effective_logs_dir(tasks_dir, config.agent_logs_dir.as_deref());
    let _ = AgentLogService::update_header(&workspace_root, logs_dir.as_deref(), job_id, |header| header.host = Some(hosted.name.clone()));
    Some(hosted)
}

/// The agent host the job was placed on, with the definition that admitted
/// this job (DEV-978): a queued job is placed with the config as it is when
/// it starts, not its saved one, and a later placement doesn't change it. A
/// job resumed there: the current config's, else the saved one's. No
/// definition: the host is gone, and the job takes the gated way to this Mac.
fn placed_host(
    job_id: &str,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    config: &ResolvedConfig,
) -> Option<(String, Option<crate::config::types::AgentHostConfig>)> {
    let (name, admitted) = crate::services::agent_hosts::job_placement(job_id)?;
    let host = admitted
        .or_else(|| {
            let project = crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project);
            crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?.agent_hosts.get(&name).cloned()
        })
        .or_else(|| config.agent_hosts.get(&name).cloned());
    Some((name, host))
}

/// The waiting job takes a slot on this Mac when its gates are open and
/// one is free: `None`, and it counts from now on; else why it waits. The
/// jobs of all processes that wait so hold no slot, and claim one at a
/// time under a shared lock (DEV-978). Its provider's slot is taken in the
/// machine's ledger, and it stops waiting under the ledger's lock, so a
/// worker in another tasks folder counts it (DEV-1108).
fn claim_mac_slot(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, is_merge_job: bool) -> Option<String> {
    let Some(_lock) = crate::services::agent_active_jobs::lock_mac_slots(tasks_dir) else {
        return Some("waits for a slot on this Mac: another job claims one".to_string());
    };
    if let Some(hold) = crate::services::memory_gate::check(tasks_dir) {
        return Some(format!("waits for memory or CPU on this Mac: {}", hold.describe()));
    }
    if let Some(hold) = crate::services::disk_gate::check(tasks_dir).filter(|_| !is_merge_job) {
        return Some(format!("waits for disk space on this Mac: {}", hold.describe()));
    }
    let (own, providers, provider) = JOB_REGISTRY
        .lock()
        .map(|registry| {
            (slot_jobs(&registry), own_providers(&registry), registry.jobs.get(job_id).map(|state| state.scope.provider.clone()).unwrap_or_default())
        })
        .unwrap_or_default();
    // Back from its host, the job counts under the provider gate again
    // once it claims a slot here (DEV-1101); until then it counts nowhere.
    // The ledger is taken after the registry's lock is let go.
    let mut slots = crate::services::provider_gate::ProviderSlots::admit(tasks_dir, &providers);
    let why = slots.wait_reason(&provider).or_else(|| AgentQueueService::mac_slot_wait_reason(tasks_dir, ticket_id, job_id, own).ok().flatten());
    if let Some(why) = why {
        return Some(format!("waits for a slot on this Mac: {why}"));
    }
    slots.reserve(tasks_dir, ticket_id, &provider);
    crate::services::agent_active_jobs::clear_mac_waiting(tasks_dir, job_id);
    None
}

/// Wait until this Mac takes a job its agent host couldn't take (DEV-901,
/// DEV-978); `false` when it was cancelled meanwhile.
fn wait_for_mac_slot(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, is_merge_job: bool) -> bool {
    // Each kind of wait is noted once, not each changed reading.
    let mut noted: Option<String> = None;
    loop {
        match claim_mac_slot(job_id, tasks_dir, ticket_id, is_merge_job) {
            None => return true,
            Some(why) if noted.as_deref() != why.split(':').next() => {
                update_job(job_id, |state| {
                    let mut text = why.clone();
                    if let Some(first) = text.get_mut(..1) {
                        first.make_ascii_uppercase();
                    }
                    record_and_emit(state, "agent_job_progress", Some(text));
                });
                noted = why.split(':').next().map(str::to_string);
            }
            Some(_) => {}
        }
        if wait_cancelled(job_id, tasks_dir) {
            crate::services::agent_active_jobs::clear_mac_waiting(tasks_dir, job_id);
            return false;
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// How long a `session: continue` job resumes its session after the
/// session's last turn ended, unless its profile says otherwise: under the
/// agent's one-hour prompt cache (DEV-603).
const DEFAULT_CONTINUE_WITHIN_MINUTES: u64 = 55;

/// How long ago a session's `last_used` was; `None` when it doesn't parse.
fn idle_since(last_used: &str) -> Option<SignedDuration> {
    let at = time::parse_rfc3339(last_used).ok()?;
    Some(Timestamp::now().duration_since(at).max(SignedDuration::ZERO))
}

/// What a job that starts a new session instead of resuming an idle one
/// (DEV-603) or one that can't be resumed (DEV-757) tells its agent: the
/// session it didn't continue and `why`, the ticket's branch and newest
/// commit, and the ticket's newest comments, where the earlier rounds'
/// handoffs and reviews are. `events` is that session's event log, kept
/// when the new session takes its name (DEV-611).
fn handoff_text(
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    ticket_ref: &str,
    record: &harnessmux::SessionRecord,
    events: &std::path::Path,
    why: &str,
) -> String {
    const COMMENTS: usize = 3;
    const COMMENT_CHARS: usize = 1500;
    let mut out = format!(
        "\nHandoff:\nThis job would have continued the session {} ({} agent, last used {}), but {why}, so it starts a new one. Pick up from the earlier rounds below.\n",
        record.name, record.agent, record.last_used
    );
    if events.is_file() {
        out.push_str(&format!(
            "- Its event log, one JSON object per line (`message` events are the agent's replies, `tool.started` its tool calls): {}\n",
            events.display()
        ));
    }
    if record.agent == AgentRunnerKind::T3.as_str()
        && let Some(thread) = record.agent_session.as_deref()
    {
        out.push_str(&format!("- Its T3 Code thread: {thread}\n"));
    }
    let branch = ticket_ref.trim_start_matches("refs/heads/");
    let newest = resolve_repo_root(tasks_dir).and_then(|root| {
        let output = git_command(&root).args(["log", "-1", "--format=%h %s", ticket_ref, "--"]).current_dir(&root).output().ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string()).filter(|line| !line.is_empty())
    });
    if let Some(newest) = newest {
        out.push_str(&format!("- Branch {branch}, newest commit {newest}\n"));
    }
    let comments =
        Storage::try_open(tasks_dir).and_then(|storage| TaskService::get(&storage, ticket_id, None).ok()).map(|task| task.comments).unwrap_or_default();
    let comments: Vec<_> = comments.into_iter().filter(|comment| !comment.is_deleted()).collect();
    let start = comments.len().saturating_sub(COMMENTS);
    for comment in comments.iter().skip(start) {
        let mut text: String = comment.text.trim().chars().take(COMMENT_CHARS).collect();
        if comment.text.trim().chars().count() > COMMENT_CHARS {
            text.push_str(" …");
        }
        let author = comment.author.as_deref().unwrap_or("unknown");
        out.push_str(&format!("- Comment by {author}, {}:\n{}\n", comment.date, text));
    }
    out
}

/// Write the job's log header, mark it running and apply the `job_started`
/// rules; `false` when it was cancelled meanwhile. `worktree` is the log
/// header's (path, branch). A job records the ticket's assignee as it
/// starts, a merge job also the main checkout's commit.
#[expect(clippy::too_many_arguments, reason = "the job's independent inputs from run_job")]
fn start_job(
    job_id: &str,
    runner_kind: AgentRunnerKind,
    profile: &AgentProfileDetail,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    config: &ResolvedConfig,
    started_at: &str,
    worktree: Option<(Option<String>, Option<String>)>,
) -> bool {
    // Held before it has a log: the job leaves no record (DEV-964).
    let hold = launch_hold(job_id, tasks_dir, false);
    if matches!(hold, LaunchHold::PutBack(_)) {
        crate::services::agent_hosts::release(job_id);
        if let Ok(mut registry) = JOB_REGISTRY.lock() {
            registry.jobs.remove(job_id);
        }
        return false;
    }
    let (worktree_path, worktree_branch) = worktree.unwrap_or_default();
    init_job_log(job_id, runner_kind, profile, tasks_dir, ticket_id, config, started_at, worktree_path, worktree_branch);
    if let LaunchHold::NotSaved(why) = hold {
        update_job_failure(job_id, ticket_id, why, tasks_dir);
        return false;
    }

    let mut cancelled = false;
    update_job(job_id, |state| {
        if state.record.status == AgentJobStatus::Cancelled {
            cancelled = true;
            return;
        }
        mark_started(state, tasks_dir, ticket_id, started_at);
    });
    if cancelled {
        return false;
    }

    // Like the end rules (DEV-726), each `run` leaves a note in the job's
    // log: the rule, its exit and how long it took (DEV-744).
    let (result, runs) = crate::services::automation_service::with_run_notes(|| {
        AutomationService::apply_job_event(tasks_dir, ticket_id, AutomationEvent::JobStarted, job_context_for(job_id))
    });
    update_job(job_id, |state| {
        for note in &runs {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        }
        if let Err(err) = &result {
            record_and_emit(state, "agent_job_progress", Some(format!("The start rules for {ticket_id} failed: {err}")));
        }
    });

    if merge::is_merge_job(job_id)
        && let Some(head) = resolve_repo_root(tasks_dir).and_then(|root| rev_parse(&root, "HEAD"))
    {
        update_job(job_id, |state| {
            state.main_head_at_start.get_or_insert_with(|| head.clone());
        });
    }
    if let Some((_, assignee)) = ticket_state(tasks_dir, ticket_id) {
        update_job(job_id, |state| state.assignee_at_start = Some(assignee.clone()));
    }
    true
}

/// A usage hold on the provider of a job the queue worker started, checked
/// as it starts and right before its runner launches: the T3 Code lookups,
/// worktree setup, `job_started` rules, the check lock, an agent host's
/// setup and a new thread's model lookup before that can take minutes
/// (STD-441, DEV-964).
enum LaunchHold {
    /// No usage hold takes its provider, or the queue didn't start it.
    Free,
    /// One does: its queue entry went back in its place with its prompt,
    /// settings and tries. The job's note.
    PutBack(String),
    /// The runner doesn't launch, and the queue couldn't be written: the
    /// entry stays taken, and the queue worker queues it again. The job
    /// fails with this note.
    NotSaved(String),
}

/// Whether a usage hold keeps the job from launching. `launch`: its runner
/// launches next when none does, so its entry leaves the queue now; a held
/// entry goes back as a new job. Else the job leaves no record when held,
/// and its entry keeps the job ID its caller got.
fn launch_hold(job_id: &str, tasks_dir: &std::path::Path, launch: bool) -> LaunchHold {
    let Some((mut entry, scope)) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let state = registry.jobs.get(job_id)?;
        Some((state.queue_entry.clone()?, state.scope.clone()))
    }) else {
        return LaunchHold::Free;
    };
    // The job lets go of the entry once the queue says where it is, so the
    // worker doesn't queue it again meanwhile.
    let release = || {
        if let Ok(mut registry) = JOB_REGISTRY.lock()
            && let Some(state) = registry.jobs.get_mut(job_id)
        {
            state.queue_entry = None;
        }
    };
    let held = AgentQueueService::pauses(tasks_dir).iter().any(|pause| pause.reason == PauseReason::Usage && pause.holds(&scope));
    if !held && !launch {
        return LaunchHold::Free;
    }
    if !held {
        let saved = with_retries(|| AgentQueueService::launched(tasks_dir, &entry));
        release();
        return match saved {
            Ok(()) => LaunchHold::Free,
            Err(err) => LaunchHold::NotSaved(format!(
                "Not launched: the queue couldn't take its entry off as the runner was about to launch: {err}. The entry stays in the queue and runs again."
            )),
        };
    }
    if launch {
        entry.job_id = None;
    }
    let provider = &scope.provider;
    let saved = with_retries(|| AgentQueueService::put_back(tasks_dir, &entry));
    release();
    match saved {
        Ok(true) => LaunchHold::PutBack(format!(
            "Paused, not failed: a usage hold on {provider} took the job before its runner launched; its queue entry is back in its place, with its prompt, settings and tries."
        )),
        Ok(false) => LaunchHold::PutBack(format!(
            "Paused, not failed: a usage hold on {provider} took the job before its runner launched; its queue entry was removed meanwhile, so it doesn't run again."
        )),
        Err(err) => LaunchHold::NotSaved(format!(
            "Not launched: a usage hold on {provider} took the job before its runner launched, and its queue entry couldn't go back to its place yet: {err}. The entry stays in the queue, with its prompt, settings and tries, and the queue worker queues it again."
        )),
    }
}

/// A queue write, tried twice more when it fails.
fn with_retries<T>(mut write: impl FnMut() -> LoTaRResult<T>) -> LoTaRResult<T> {
    let mut result = write();
    for _ in 0..2 {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
        result = write();
    }
    result
}

/// The last check before the runner launches (DEV-964): `Some` when a usage
/// hold set while the job started keeps it from launching, or the queue
/// couldn't record the launch.
fn launch_gate(job_id: &str, tasks_dir: &std::path::Path) -> Option<RunEnd> {
    match launch_hold(job_id, tasks_dir, true) {
        LaunchHold::Free => None,
        LaunchHold::PutBack(note) => Some(RunEnd::Held { paused: true, note }),
        LaunchHold::NotSaved(note) => Some(RunEnd::Held { paused: false, note }),
    }
}

/// The `agent.merge` settings of `ticket_id`'s project.
fn merge_settings(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<crate::config::types::AgentMergeConfig> {
    let project = crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project);
    crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?.agent_merge
}

/// Whether a merge job waits for the machine's check lock before it starts
/// (DEV-1076): not where `agent.merge.ci` runs the checks on GitHub Actions
/// (DEV-1079); its local full runs take the lock through the repository's
/// own scripts.
fn merge_agent_takes_check_lock(merge: Option<&crate::config::types::AgentMergeConfig>) -> bool {
    merge.and_then(|merge| merge.ci.as_ref()).is_none()
}

/// Whether lotar's own merge (`agent.merge` with `checks`, no `ci`) runs
/// checks on this Mac, under its check lock, before any agent starts: then
/// a merge job waits for the Mac's lock wherever its agent would run.
/// Else a merge placed on an agent host runs its checks there, under the
/// host's lock, and doesn't wait for the Mac's (DEV-1137).
fn lotar_merge_checks_here(merge: Option<&crate::config::types::AgentMergeConfig>) -> bool {
    merge.is_some_and(|merge| merge.ci.is_none() && merge.checks.iter().any(|check| !check.trim().is_empty()))
}

/// What a merge agent reads about the check lock: it holds it only while a
/// check runs (DEV-1077), through `lotar agent check-lock`, which waits in
/// line for it, runs the check with `LOTAR_CHECK_LOCK_HELD=1` and frees it;
/// with the repository's `agent.merge.check_cores`, that share of it
/// (DEV-1078). On an agent host, the host's lock, through the lotar on
/// its PATH (DEV-1137).
fn check_lock_note(cores: Option<usize>, host: Option<&str>) -> String {
    let (lotar, machine) = match host {
        Some(host) => ("lotar".to_string(), format!("{host}, the agent host this job runs on, run under {host}'s own check lock, not the Mac's (")),
        None => (
            current_lotar_binary().map_or_else(|| "lotar".to_string(), |bin| bin.display().to_string()),
            format!("this machine run under its check lock (port {}, ", check_lock::port()),
        ),
    };
    let (share, cores) = match cores {
        Some(cores) => (format!("{cores} of its cores for this repository's checks"), format!(" --cores {cores}")),
        None => ("all of its cores for this repository's checks".to_string(), String::new()),
    };
    let path = host.map(|host| format!(", with the lotar on {host}'s PATH")).unwrap_or_default();
    format!(
        "\nCheck lock:\nMerge checks on {machine}{share}, lotar DEV-797, DEV-1078). Take it only \
while a check runs, never while you read or edit: run each check through `{lotar} agent check-lock{cores} -- <check>`{path} \
(`{lotar} agent check-lock{cores} -- npm run test:agent`; a shell line: `{lotar} agent check-lock{cores} -- sh -c '<line>'`). It waits in line \
for the lock, runs the check with LOTAR_CHECK_LOCK_HELD=1, so the repository's scripts that take the same lock don't wait again, \
and frees it when the check ends. Never set LOTAR_CHECK_LOCK_HELD=1 yourself.\n"
    )
}

/// Whether a job that waits before its agent starts is to stop: cancelled
/// in this process, or by `lotar agent cancel` from another, which leaves a
/// cancel request (DEV-797).
fn wait_cancelled(job_id: &str, tasks_dir: &std::path::Path) -> bool {
    if crate::services::agent_active_jobs::cancel_requested(tasks_dir, job_id) {
        let _ = AgentJobService::cancel_job(job_id);
    }
    should_stop_job(job_id)
}

/// Comment lotar's merge outcome on the ticket, and keep it as the job's
/// last message. A hand-off stays a comment too, not an event (DEV-1027):
/// its report's failed checks keep the merge from landing until a later
/// report names them passed.
fn comment_merge(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, summary: &merge::Summary) {
    let mut storage = Storage::new(tasks_dir);
    let context =
        crate::services::task_service::CommentContext { report: Some(summary.report.clone()), ..crate::services::task_service::CommentContext::automation() };
    if let Err(err) = TaskService::add_comment_with_context(&mut storage, ticket_id, &summary.text, context) {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(format!("Could not comment the merge on {ticket_id}: {err}")));
        });
    }
    let first = summary.text.lines().next().unwrap_or_default().to_string();
    update_job(job_id, |state| {
        state.record.last_message = Some(first.clone());
        record_and_emit(state, "agent_job_progress", Some(summary.text.clone()));
    });
}

/// How a job's runner ended.
enum RunEnd {
    /// The runner finished with this exit code (a session: 0 when its last
    /// turn ended normally, 1 when it failed).
    Exited(Option<i32>),
    /// The job was cancelled.
    Stopped,
    /// The runner couldn't run or its output broke.
    Failed(String),
    /// The agent waits for an answer in its own app; the message names where.
    WaitingForAnswer(String),
    /// The run ended well, but its work isn't on the Mac (a host job's
    /// commits didn't come back, DEV-901): the ticket goes back with why.
    HandedBack(String),
    /// The runner didn't launch (DEV-964): a usage hold took its provider
    /// (`paused`), or the queue couldn't be written. The job's note.
    Held { paused: bool, note: String },
}

fn end_job(
    job_id: &str,
    ticket_id: &str,
    end: RunEnd,
    context_messages: &[crate::services::agent_context_service::AgentContextMessage],
    tasks_dir: &std::path::Path,
    config: &ResolvedConfig,
) {
    match end {
        RunEnd::Exited(exit_code) if !should_stop_job(job_id) => finalize_job(job_id, ticket_id, exit_code, context_messages, tasks_dir, config),
        RunEnd::Failed(message) if !should_stop_job(job_id) => {
            let _ = AgentContextService::append_messages(tasks_dir, config, ticket_id, context_messages.to_vec(), None);
            update_job_failure(job_id, ticket_id, message, tasks_dir);
        }
        RunEnd::WaitingForAnswer(message) if !should_stop_job(job_id) => {
            hand_back_waiting_job(job_id, ticket_id, &message, tasks_dir, config);
            finalize_job(job_id, ticket_id, Some(WAITS_FOR_ANSWER), context_messages, tasks_dir, config);
            note_question_on_host(job_id, ticket_id, tasks_dir);
        }
        RunEnd::HandedBack(message) if !should_stop_job(job_id) => {
            update_job(job_id, |state| state.handed_back = true);
            hand_back_waiting_job(job_id, ticket_id, &message, tasks_dir, config);
            finalize_job(job_id, ticket_id, Some(1), context_messages, tasks_dir, config);
        }
        _ => {
            let _ = AgentContextService::append_messages(tasks_dir, config, ticket_id, context_messages.to_vec(), None);
        }
    }
}

/// A job's exit code when its agent waits for an answer.
const WAITS_FOR_ANSWER: i32 = 2;

/// The agent waits for an answer (a T3 Code thread's question): hand the
/// ticket back to its reporter (status HelpNeeded where the project has it)
/// with where to answer, and let the job fail, so `job_completed` rules
/// don't treat it as done.
fn hand_back_waiting_job(job_id: &str, ticket_id: &str, message: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig) {
    let mut storage = Storage::new(tasks_dir);
    if let Ok(task) = TaskService::get(&storage, ticket_id, None) {
        let mut patch = crate::api_types::TaskUpdate::default();
        if let Ok(status) = crate::types::TaskStatus::parse_with_config("HelpNeeded", config) {
            patch.status = Some(status.to_string());
        }
        patch.assignee = task.reporter.clone();
        let _ = TaskService::update_with_context(&mut storage, ticket_id, patch, crate::services::task_service::TaskUpdateContext::automation_disabled());
        let _ = TaskService::add_comment_with_context(&mut storage, ticket_id, message, crate::services::task_service::CommentContext::automation());
    }
    update_job(job_id, |state| {
        state.record.last_message = Some(message.to_string());
        record_and_emit(state, "agent_job_progress", Some(message.to_string()));
    });
}

/// Link the agent's session (a T3 Code thread) on the ticket, so the owner
/// and other agents find it.
fn link_session(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, link: &str) {
    let mut storage = Storage::new(tasks_dir);
    if let Err(err) = crate::services::reference_service::ReferenceService::attach_link_reference(&mut storage, ticket_id, link) {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(format!("Could not link the session {link} on {ticket_id}: {err}")));
        });
    }
}

/// The link of the latest `session.started` in a session's events.
fn last_session_link(events: &[harnessmux::Event]) -> Option<&str> {
    events.iter().rev().find_map(|event| match &event.body {
        harnessmux::EventBody::SessionStarted { link, .. } => Some(link.as_deref()),
        _ => None,
    })?
}

/// The job's place in `dir`: a continued session's working directory, the
/// main checkout or one of its worktrees.
fn worktree_context_at(tasks_dir: &std::path::Path, dir: &std::path::Path) -> WorktreeContext {
    let canonical = |path: &std::path::Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let in_main = resolve_repo_root(tasks_dir).is_none_or(|root| canonical(&root) == canonical(dir));
    if in_main {
        return WorktreeContext { working_dir: dir.to_path_buf(), worktree_path: None, worktree_branch: None, note: None };
    }
    let head = git_command(dir).args(["symbolic-ref", "--quiet", "--short", "HEAD"]).current_dir(dir).output().ok();
    let branch = head.filter(|output| output.status.success()).map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string());
    WorktreeContext {
        working_dir: dir.to_path_buf(),
        worktree_path: Some(dir.to_path_buf()),
        worktree_branch: branch.filter(|branch| !branch.is_empty()),
        note: None,
    }
}

/// A continued session's place in `dir`, with a worktree's mass deletion
/// handled as in `prepare_worktree` (DEV-1048): restored, or the job refuses
/// to start when the branch has commits beyond main.
fn continued_worktree_context(tasks_dir: &std::path::Path, dir: &std::path::Path, config: &ResolvedConfig) -> LoTaRResult<WorktreeContext> {
    let mut context = worktree_context_at(tasks_dir, dir);
    if config.agent_worktree.enabled
        && let Some(path) = context.worktree_path.as_ref()
        && let Some(repo_root) = resolve_repo_root(tasks_dir)
    {
        context.note = restore_mass_deletion(&repo_root, path)?;
    }
    Ok(context)
}

/// The identity variable a job's agent records comments and tickets under.
const REPORTER_VAR: &str = "LOTAR_DEFAULT_REPORTER";

/// The name a job's lotar commands record as author and reporter (DEV-853):
/// the profile's own `env` value, else the agent's name, the runner's or, for
/// t3, its provider's (`claudeAgent` is `claude`), so `comment.author`
/// conditions on `claude` or `codex` match. `None` for a `command` runner,
/// which can be any program, and a t3 profile without a provider.
fn job_reporter(profile: &AgentProfileDetail, runner_kind: AgentRunnerKind) -> Option<String> {
    if let Some(value) = crate::services::agent_runner::expand_env_map(&profile.env).remove(REPORTER_VAR) {
        return Some(value);
    }
    match runner_kind {
        AgentRunnerKind::Command => None,
        AgentRunnerKind::T3 => profile.provider.as_deref().map(t3_provider_agent).filter(|name| !name.is_empty()),
        kind => Some(kind.as_str().to_string()),
    }
}

/// The agent a T3 Code provider instance id names: `claude` for Claude's
/// (`claudeAgent`), `codex` for Codex's, another id lowercased.
fn t3_provider_agent(provider: &str) -> String {
    let provider = provider.trim().to_ascii_lowercase();
    if provider.contains("claude") {
        "claude".to_string()
    } else if provider.contains("codex") {
        "codex".to_string()
    } else {
        provider
    }
}

/// `value` as one shell word: as it is when it needs no quotes, else in
/// single quotes.
fn shell_word(value: &str) -> String {
    if value.chars().all(|c| c.is_ascii_alphanumeric() || "._@+-".contains(c)) { value.to_string() } else { format!("'{}'", value.replace('\'', "'\\''")) }
}

/// The environment of a job's agent: LOTAR_* variables with the task it
/// works on, and this lotar build first on PATH.
fn job_env(
    job_id: &str,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    config: &ResolvedConfig,
    profile: &AgentProfileDetail,
    runner_kind: AgentRunnerKind,
) -> HashMap<String, String> {
    let mut env = HashMap::new();
    if let Some(storage) = Storage::try_open(tasks_dir)
        && let Ok(task) = TaskService::get(&storage, ticket_id, None)
    {
        env.extend(build_lotar_env(&task, config, tasks_dir, None, job_context_for(job_id).as_ref()));
    }
    // The agent's lotar commands record it as author and reporter, not the
    // person whose lotar runs the job (DEV-853).
    if let Some(reporter) = job_reporter(profile, runner_kind) {
        env.insert(REPORTER_VAR.to_string(), reporter);
    }
    // Not an automation `run` command, also when this lotar was started by
    // one: the agent's status and assignee changes are the job's outcome
    // (DEV-531).
    env.insert("LOTAR_AUTOMATION_EVENT".to_string(), String::new());
    // The agent calls the CLI itself; point it at this build, not whatever
    // `lotar` is first on its PATH (login shells and some CLIs reorder PATH).
    // The prompt names this binary by its absolute path (Claude Code refuses
    // a variable as the command), and its directory goes first on PATH.
    if let Some(bin) = current_lotar_binary() {
        if let Some(dir) = bin.parent() {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let mut dirs = vec![dir.to_path_buf()];
            dirs.extend(std::env::split_paths(&path));
            if let Ok(joined) = std::env::join_paths(dirs) {
                env.insert("PATH".to_string(), joined.to_string_lossy().to_string());
            }
        }
        env.insert("LOTAR_BIN".to_string(), bin.to_string_lossy().to_string());
    }
    env
}

/// Run a `command` runner's program through the wrapper and log its output
/// lines.
#[expect(clippy::too_many_arguments, reason = "the job's independent inputs from run_job")]
fn run_command(
    job_id: &str,
    profile: &AgentProfileDetail,
    job_prompt: &JobPrompt,
    env: HashMap<String, String>,
    working_dir: &std::path::Path,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    mut active_record: Option<crate::services::agent_active_jobs::ActiveJob>,
) -> RunEnd {
    let prompt = job_prompt.text.as_str();
    let prompt_file = match crate::services::agent_active_jobs::write_prompt(tasks_dir, job_id, prompt) {
        Ok(path) => path,
        Err(err) => return RunEnd::Failed(format!("Failed to write the prompt file: {err}")),
    };
    let mut command = match build_command(profile, prompt, &prompt_file) {
        Ok(command) => wrap_runner_command(command, job_id, ticket_id, AgentRunnerKind::Command.as_str(), tasks_dir),
        Err(err) => return RunEnd::Failed(err.to_string()),
    };
    command.env.extend(env);
    run_inputs::record(job_id, run_inputs::command_inputs(job_prompt, run_inputs::agent_profile_of(job_id), profile, working_dir, command.env.keys().cloned()));
    crate::storage::safety::check_no_storage_lock("the agent command");
    let mut cmd = Command::new(&command.program);
    cmd.args(&command.args).envs(command.env).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.current_dir(working_dir);
    clear_repository_env(&mut cmd);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    // Serialize cancellation with spawn and runtime publication.
    let Ok(mut registry) = JOB_REGISTRY.lock() else {
        return RunEnd::Stopped;
    };
    if registry.jobs.get(job_id).is_none_or(|state| state.record.status == AgentJobStatus::Cancelled) {
        return RunEnd::Stopped;
    }
    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            drop(registry);
            return RunEnd::Failed(format!("Failed to spawn runner: {}", err));
        }
    };

    let child = Arc::new(Mutex::new(child));
    let stdout = child.lock().ok().and_then(|mut c| c.stdout.take());
    let stderr = child.lock().ok().and_then(|mut c| c.stderr.take());
    if let Some(state) = registry.jobs.get_mut(job_id) {
        state.runtime = Some(AgentJobRuntime::Process(Arc::clone(&child)));
    }
    drop(registry);
    if let Some(record) = active_record.as_mut() {
        record.child_pid = child.lock().map(|c| c.id()).unwrap_or_default();
        crate::services::agent_active_jobs::register(tasks_dir, record);
    }

    let exited = Arc::new(AtomicBool::new(false));
    let prefixes = working_dir_prefixes(working_dir);
    let readers: Vec<_> =
        [stdout.map(|pipe| spawn_line_reader(pipe, job_id, &exited, &prefixes)), stderr.map(|pipe| spawn_line_reader(pipe, job_id, &exited, &prefixes))]
            .into_iter()
            .flatten()
            .collect();

    let mut watch = watch::JobWatch::new(job_id, tasks_dir, ticket_id, profile.stall_timeout_seconds);
    let mut stalled = None;
    let status = loop {
        // A cancel asked for by another process (`lotar agent cancel`).
        if crate::services::agent_active_jobs::cancel_requested(tasks_dir, job_id) {
            let _ = AgentJobService::cancel_job(job_id);
        }
        match watch.check() {
            Some(watch::WatchEnd::MovedOn) => {
                let _ = AgentJobService::cancel_job(job_id);
            }
            Some(watch::WatchEnd::Stalled(why)) => {
                if let Ok(mut c) = child.lock() {
                    terminate_child(&mut c);
                    let _ = c.wait();
                }
                stalled = Some(why);
                break Err(std::io::Error::other("stalled"));
            }
            None => {}
        }
        if should_stop_job(job_id)
            && let Ok(mut c) = child.lock()
        {
            terminate_child(&mut c);
            break c.wait();
        }
        let status = child.lock().map_err(|_| std::io::Error::other("Job process unavailable")).and_then(|mut c| c.try_wait());
        match status {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {}
            Err(err) => {
                if let Ok(mut c) = child.lock() {
                    terminate_child(&mut c);
                    let _ = c.wait();
                }
                break Err(err);
            }
        }
        thread::sleep(Duration::from_millis(200));
    };
    exited.store(true, Ordering::Release);
    // Never join while holding the registry or child lock: readers publish events.
    let mut output_error = None;
    for reader in readers {
        let result = reader.join().unwrap_or_else(|_| Err(std::io::Error::other("Output reader panicked")));
        output_error = output_error.or(result.err());
    }
    if should_stop_job(job_id) {
        return RunEnd::Stopped;
    }
    if let Some(why) = stalled {
        return RunEnd::Failed(why);
    }
    match (status, output_error) {
        (Ok(status), None) => RunEnd::Exited(status.code()),
        (Err(error), _) | (Ok(_), Some(error)) => RunEnd::Failed(format!("Runner output/process failed: {error}")),
    }
}

/// Log each output line of a `command` runner as progress.
fn spawn_line_reader(
    pipe: impl JobOutputPipe + Send + 'static,
    job_id: &str,
    exited: &Arc<AtomicBool>,
    prefixes: &[String],
) -> thread::JoinHandle<std::io::Result<()>> {
    let job_id = job_id.to_string();
    let exited = Arc::clone(exited);
    let prefixes = prefixes.to_vec();
    thread::spawn(move || {
        read_job_output(pipe, &exited, OUTPUT_DRAIN_LIMIT, |line| {
            let msg = strip_prefixes(line.trim(), &prefixes);
            if !msg.is_empty() {
                update_job(&job_id, |state| {
                    state.record.last_message = Some(msg.clone());
                    record_and_emit(state, "agent_job_progress", Some(msg.clone()));
                });
            }
        })
    })
}

/// Tool lines name files relative to the job's working directory. Agents
/// may report either spelling of it (macOS /var vs /private/var).
fn working_dir_prefixes(working_dir: &std::path::Path) -> Vec<String> {
    let mut prefixes = vec![format!("{}/", working_dir.display())];
    if let Ok(canonical) = working_dir.canonicalize() {
        prefixes.push(format!("{}/", canonical.display()));
    }
    prefixes.sort_by_key(|prefix| std::cmp::Reverse(prefix.len()));
    prefixes.dedup();
    prefixes
}

fn strip_prefixes(text: &str, prefixes: &[String]) -> String {
    prefixes.iter().fold(text.to_string(), |text, prefix| text.replace(prefix.as_str(), ""))
}

/// How a job's harnessmux session starts.
struct SessionLaunch<'a> {
    agent: &'a str,
    runner_kind: AgentRunnerKind,
    name: &'a str,
    /// The ticket's branch, for a handoff.
    ticket_ref: &'a str,
    /// Continue the ticket's session instead of starting a new one.
    resume: bool,
    cwd: &'a std::path::Path,
    writable_dirs: Vec<std::path::PathBuf>,
    /// The agent host the thread runs on (DEV-901).
    hosted: Option<&'a hosted::Hosted>,
}

/// Run the job as a turn of its harnessmux session (DEV-503).
#[expect(clippy::too_many_arguments, reason = "the job's independent inputs from run_job")]
fn run_session(
    job_id: &str,
    launch: &SessionLaunch<'_>,
    profile: &AgentProfileDetail,
    prompt: &JobPrompt,
    env: HashMap<String, String>,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    context_messages: &mut Vec<crate::services::agent_context_service::AgentContextMessage>,
) -> RunEnd {
    crate::storage::safety::check_no_storage_lock("the agent session");
    let mut session_profile = match crate::services::agent_runner::session_profile(profile, env) {
        Ok(converted) => converted,
        Err(err) => return RunEnd::Failed(err.to_string()),
    };
    let mut notes = Vec::new();
    if session_profile.permissions == harnessmux::Permissions::Workspace {
        session_profile.add_dirs = launch.writable_dirs.clone();
    }
    let mut host_prompt = None;
    if let Some(hosted) = launch.hosted {
        session_profile.environment = Some(hosted.host.t3_environment.clone());
        host_prompt = Some(host_note(&hosted.name, hosted.lotar_mcp_server().is_some()));
    }
    if profile.mcp.as_ref().is_some_and(|mcp| mcp.lotar) && launch.hosted.is_none() {
        if crate::services::agent_runner::takes_mcp_servers(launch.runner_kind) {
            let bin = current_lotar_binary().map(|bin| bin.to_string_lossy().to_string()).unwrap_or_else(|| "lotar".to_string());
            session_profile.mcp_servers.insert("lotar".to_string(), crate::services::agent_runner::lotar_mcp_server(&bin, tasks_dir));
        } else {
            notes.push(format!("The {} runner can't be given LoTaR's MCP server; the agent uses the lotar CLI instead.", launch.agent));
        }
    }
    // harnessmux starts the thread of a t3 session in a worktree there
    // (`t3_thread_launch`, DEV-657); T3 Code makes no worktree of its own.
    let mut t3_rename_to = None;
    // A continued t3 session without a thread launches one (DEV-966).
    let t3_launches = launch.runner_kind == AgentRunnerKind::T3
        && (!launch.resume
            || crate::services::agent_runner::registry()
                .load(launch.name)
                .is_ok_and(|record| crate::services::agent_runner::t3_session_without_thread(&record)));
    if launch.runner_kind == AgentRunnerKind::T3 {
        let task = Storage::try_open(tasks_dir).and_then(|storage| TaskService::get(&storage, ticket_id, None).ok());
        let title = t3_thread_title(ticket_id, task.as_ref(), profile.thread_name.as_deref());
        if !t3_launches && profile.thread_name.is_some() {
            t3_rename_to = Some(title.clone());
        }
        session_profile.title = Some(title);
        // A new thread's Claude settings (DEV-618), in the worktree lotar made.
        if t3_launches && launch.hosted.is_none() && worktree_context_at(tasks_dir, launch.cwd).worktree_path.is_some() {
            notes.extend(write_t3_claude_settings(launch.cwd, profile, session_profile.provider.as_deref()));
        }
    }
    let mut table = match crate::services::agent_runner::job_agent_table(launch.agent, profile) {
        Ok(table) => table,
        Err(err) => return RunEnd::Failed(err.to_string()),
    };
    // A headless agent on a host runs over ssh there (DEV-911), with the
    // profile's env but not the Mac's PATH and lotar paths.
    if let Some(hosted) = launch.hosted.filter(|hosted| !hosted.thread) {
        table = match host_agent_table(hosted, table, launch.agent, profile) {
            Ok(table) => table,
            Err(err) => return RunEnd::Failed(format!("Could not run {} on {}: {err}", launch.agent, hosted.name)),
        };
        // The lotar CLI there sees no tickets: lotar's MCP server, with or
        // without `mcp.lotar` (DEV-983).
        if let Some(server) = hosted.lotar_mcp_server() {
            session_profile.mcp_servers.insert("lotar".to_string(), server);
        }
    }
    if t3_launches {
        notes.extend(resolve_t3_effort(launch, &table, &mut session_profile));
    }
    for note in notes {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
    let t3_profile_env = session_profile.env.clone();
    // A session the agent can't resume gets a new one with a handoff (DEV-757);
    // not a t3 one, whose thread may still run in T3 Code (DEV-738).
    let fallback_profile = (launch.resume && launch.runner_kind != AgentRunnerKind::T3).then(|| session_profile.clone());
    let mut resumed = launch.resume;
    let mut prompt = std::borrow::Cow::Borrowed(prompt);
    if let Some(note) = host_prompt {
        prompt.to_mut().append("Agent host", &note);
    }
    let failed = |err: &dyn std::fmt::Display| RunEnd::Failed(format!("Could not start the {} session {}: {err}", launch.agent, launch.name));
    // The run's inputs are recorded once the session is open, with the prompt
    // and session mode it really got (DEV-767).
    let recorded_profile = session_profile.clone();
    // A hold set during the lookups above (a new T3 Code thread's model
    // catalog) keeps the session from opening (DEV-964).
    if let Some(held) = launch_gate(job_id, tasks_dir) {
        return held;
    }
    // Until its session runs, the job shows as starting (DEV-1046).
    mark_starting(tasks_dir, job_id, true);
    let stop = || {
        if crate::services::agent_active_jobs::cancel_requested(tasks_dir, job_id) {
            let _ = AgentJobService::cancel_job(job_id);
        }
        should_stop_job(job_id)
    };
    let opened = crate::services::agent_runner::open_session(launch.name, launch.agent, launch.cwd, &table, session_profile, launch.resume, &stop);
    let session = match opened {
        Ok(session) => session,
        Err(crate::services::agent_runner::OpenSessionError::Stopped) => return RunEnd::Stopped,
        Err(crate::services::agent_runner::OpenSessionError::NotResumable(err)) if fallback_profile.is_some() => {
            let (record, events) = match crate::services::agent_runner::keep_session(launch.name) {
                Ok(kept) => kept,
                Err(keep_err) => return failed(&format!("{err}; keeping it for a new one failed: {keep_err}")),
            };
            let note = format!(
                "This job would have continued the session {}, but it could not be resumed ({err}), so it starts a new one with a handoff.",
                launch.name
            );
            update_job(job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
            let why = format!("it could not be resumed ({err})");
            prompt.to_mut().append("Handoff", &handoff_text(tasks_dir, ticket_id, launch.ticket_ref, &record, &events, &why));
            resumed = false;
            let profile = fallback_profile.unwrap_or_default();
            match crate::services::agent_runner::open_session(launch.name, launch.agent, launch.cwd, &table, profile, false, &stop) {
                Ok(session) => session,
                Err(crate::services::agent_runner::OpenSessionError::Stopped) => return RunEnd::Stopped,
                Err(err) => return failed(&err),
            }
        }
        Err(err) => return failed(&err),
    };
    // A thread the last launch of a session without one made after all keeps its provider, model and effort: the job
    // shows and records those (DEV-966).
    let mut recorded_profile = recorded_profile;
    if t3_launches
        && launch.resume
        && let Ok(record) = crate::services::agent_runner::registry().load(launch.name)
        && let Some(thread) = record.agent_session.as_deref()
    {
        let note = format!(
            "The session {} found the T3 Code thread {thread} its last launch made; it continues there on {}.",
            launch.name,
            record.profile.model.as_deref().unwrap_or("its model")
        );
        update_job(job_id, |state| {
            state.record.model = record.profile.model.clone();
            state.record.effort = record.profile.effort.map(|effort| effort.as_str().to_string());
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
        recorded_profile = harnessmux::Profile { env: recorded_profile.env, mcp_servers: recorded_profile.mcp_servers, ..record.profile };
    }
    let start = run_inputs::SessionStart {
        agent: launch.agent,
        name: launch.name,
        resume: resumed,
        cwd: launch.cwd,
        agent_env: table.get(launch.agent).map(|spec| spec.env.keys().cloned().collect()).unwrap_or_default(),
    };
    run_inputs::record(
        job_id,
        run_inputs::session_inputs(&prompt, launch.runner_kind, run_inputs::agent_profile_of(job_id), profile, &recorded_profile, &start),
    );
    if !publish_session(job_id, &session) {
        end_session(job_id, &session);
        return RunEnd::Stopped;
    }
    mark_starting(tasks_dir, job_id, false);
    // Settling the earlier jobs' threads runs beside the first prompt: the
    // open session stops after its idle TTL without one, and a slow T3 Code
    // server took longer than that (DEV-1128).
    std::thread::scope(|scope| {
        if launch.runner_kind == AgentRunnerKind::T3 {
            let own = crate::services::agent_runner::registry().load(launch.name).ok().and_then(|record| record.agent_session);
            scope.spawn(move || {
                for note in kept::settle_superseded(tasks_dir, ticket_id, own.as_deref()) {
                    update_job(job_id, |state| {
                        record_and_emit(state, "agent_job_progress", Some(note.clone()));
                    });
                }
            });
        }
        if let Some(title) = t3_rename_to {
            let t3_env: Vec<(String, String)> =
                table.get(launch.agent).map(|spec| spec.env.clone()).unwrap_or_default().into_iter().chain(t3_profile_env).collect();
            let note = rename_continued_t3_thread(launch, &table, &t3_env, resolve_repo_root(tasks_dir).as_deref(), &title);
            update_job(job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
        }
        let how = if resumed { "Continuing the session" } else { "Session" };
        update_job(job_id, |state| {
            let note = format!("{how} {} (`harnessmux attach {}` follows it).", launch.name, launch.name);
            record_and_emit(state, "agent_job_progress", Some(note));
        });
        drive_session(job_id, tasks_dir, &session, &prompt.text, &working_dir_prefixes(launch.cwd), profile, context_messages)
    })
}

/// Pass the resolved option through harnessmux's native options because its generic T3 effort always uses `effort`.
fn resolve_t3_effort(launch: &SessionLaunch<'_>, table: &harnessmux::AgentTable, profile: &mut harnessmux::Profile) -> Option<String> {
    let effort = profile.effort.take()?;
    let (Some(provider), Some(model)) = (&profile.provider, &profile.model) else {
        return Some(format!("T3 Code will use the project's default model and effort; skipping requested effort {effort} without a provider and model."));
    };
    let option = (|| {
        let spec = table.get(launch.agent).map_err(|err| err.to_string())?;
        let (program, args) = block_on(spec.launch_command()).map_err(|err| err.to_string())?;
        let env = spec.env.iter().chain(&profile.env).map(|(key, value)| (key.clone(), value.clone())).collect();
        let ssh = launch.hosted.map(|hosted| &hosted.ssh);
        let cli = T3Cli { program, args, env, cwd: launch.cwd.to_path_buf() };
        crate::services::t3_thread_api::effort_option(&cli, ssh, provider, model)
    })();
    match option {
        Ok(Some(id)) => {
            profile.options.insert(id, effort.to_string());
            None
        }
        Ok(None) => Some(format!("T3 Code's {provider} model {model} has no reasoning effort option; skipping requested effort {effort}.")),
        Err(err) => {
            // Without the catalog, keep harnessmux's generic `effort`: it is right for Claude, the default provider.
            let note = format!("Could not look up T3 Code's reasoning effort option for {provider}/{model}; passing effort {effort} as `effort`: {err}");
            profile.effort = Some(effort);
            Some(note)
        }
    }
}

/// What a thread on an agent host reads (DEV-901): the tickets stay on the
/// Mac, so it changes them through lotar's MCP tools; the host has no
/// secrets.
fn host_note(host: &str, lotar_mcp: bool) -> String {
    let tickets = if lotar_mcp {
        "Read and change tickets only through the lotar MCP tools: the tickets live on the Mac, and the lotar CLI there sees none."
    } else {
        "The tickets live on the Mac, and the lotar CLI there sees none: report what you would change on the ticket in your last message."
    };
    format!(
        "\nAgent host:\nThis thread runs on {host}, a second machine, in a worktree at the same path as on the Mac; lotar brings your commits back. {tickets} \
{host} holds no secrets, credentials or opgate: when the work needs one, stop and say so in your last message. \
Checks you run there take {host}'s own check lock, not the Mac's: through the repository's scripts that take it, or `lotar agent check-lock -- <check>` \
with the lotar on {host}'s PATH.\n"
    )
}

/// Write the profile's `tools.disallowed` and `env` into the Claude settings
/// of a new thread's worktree (DEV-618) before the thread starts: T3's CLI
/// takes no Claude settings, and T3's Claude sessions read the worktree's
/// `.claude/settings.local.json`. Only Claude threads read them: provider
/// `claudeAgent`, or none (the project's default model). The note for the
/// job log; a failure leaves the thread without them.
fn write_t3_claude_settings(worktree: &std::path::Path, profile: &AgentProfileDetail, provider: Option<&str>) -> Option<String> {
    if provider.is_some_and(|provider| !provider.to_ascii_lowercase().contains("claude")) {
        return None;
    }
    let deny = profile.tools.as_ref().map(|tools| tools.disallowed.clone()).unwrap_or_default();
    let env = crate::services::agent_runner::expand_env_map(&profile.env).into_iter().collect();
    crate::services::t3_claude_settings::write(worktree, &deny, &env)
}

/// Rename the thread a continued T3 job runs in to `title` before its turn
/// is sent (DEV-619); the job log's note says how it went. A rename that
/// fails leaves the thread's name and the job runs on.
fn rename_continued_t3_thread(
    launch: &SessionLaunch<'_>,
    table: &harnessmux::AgentTable,
    env: &[(String, String)],
    repo_root: Option<&std::path::Path>,
    title: &str,
) -> String {
    let thread = crate::services::agent_runner::registry().load(launch.name).ok().and_then(|record| record.agent_session);
    let program = table.get(launch.agent).map_err(|err| err.to_string()).and_then(|spec| block_on(spec.launch_command()).map_err(|err| err.to_string()));
    let renamed = match (thread, program) {
        (Some(thread), Ok((program, args))) => {
            let cli = T3Cli { program, args, env: env.to_vec(), cwd: repo_root.unwrap_or(launch.cwd).to_path_buf() };
            crate::services::t3_thread_api::rename_thread(&cli, &thread, title).map(|()| thread)
        }
        (None, _) => Err(format!("the session {} names no T3 Code thread", launch.name)),
        (_, Err(err)) => Err(err),
    };
    match renamed {
        Ok(thread) => format!("Renamed the T3 Code thread {thread} to \"{title}\"."),
        Err(err) => format!("Could not rename the continued T3 Code thread to \"{title}\", so it keeps its name: {err}"),
    }
}

/// A T3 Code thread's title: the profile's or run's `thread_name` with the
/// ticket's templates filled in, else `<ID> <title>` (DEV-619). A name that
/// comes out empty falls back to the default too.
fn t3_thread_title(ticket_id: &str, task: Option<&crate::api_types::TaskDTO>, thread_name: Option<&str>) -> String {
    let named = thread_name.zip(task).map(|(template, task)| crate::automation::template::TemplateContext::from_task(task).expand(template).trim().to_string());
    match named.filter(|name| !name.is_empty()) {
        Some(name) => name,
        None => format!("{ticket_id} {}", task.map(|task| task.title.as_str()).unwrap_or_default()).trim().to_string(),
    }
}

/// The `thread` object of `t3 thread show <thread> --json`.
fn t3_thread_show(cli: &T3Cli, thread: &str) -> Option<serde_json::Value> {
    crate::storage::safety::check_no_storage_lock("t3 thread show");
    if let Some(ssh) = crate::services::agent_hosts::thread_route(thread) {
        let shown = ssh.run(&format!("t3 thread show {} --json --messages 0", crate::services::agent_hosts::quote(thread))).ok()?;
        let mut shown: serde_json::Value = serde_json::from_str(shown.trim()).ok()?;
        return shown.get_mut("thread").map(serde_json::Value::take);
    }
    let output = cli.command().args(["thread", "show", thread, "--json", "--messages", "0"]).output().ok().filter(|output| output.status.success())?;
    let mut shown: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    shown.get_mut("thread").map(serde_json::Value::take)
}

/// T3's CLI as harnessmux's t3 agent runs it, with its arguments and
/// environment, in the tasks directory's repository.
fn t3_cli(tasks_dir: &std::path::Path) -> Option<T3Cli> {
    let crate::services::agent_hosts::LocalT3 { program, args, env } = local_t3()?;
    let cwd = resolve_repo_root(tasks_dir).unwrap_or_else(|| tasks_dir.to_path_buf());
    Some(T3Cli { program, args, env, cwd })
}

/// T3's CLI as a `t3` job on the agent profile `agent` ran it: the profile's
/// `command`, `args` and `env` on top of the agent table's, as its session got
/// them, so a profile with its own T3 command or `T3CODE_HOME` reaches its own
/// T3 Code server (DEV-1021). The agent table's ([`t3_cli`]) for a job with no
/// profile, or one the ticket's project no longer configures.
fn job_t3_cli(tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>) -> Option<T3Cli> {
    let profile = agent.and_then(|name| {
        let project = crate::storage::TaskId::parse(ticket_id).ok().map(|id| id.project);
        crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?.agent_profiles.get(name).cloned()
    });
    let Some(profile) = profile else {
        return t3_cli(tasks_dir);
    };
    let agent = AgentRunnerKind::T3.as_str();
    let table = crate::services::agent_runner::job_agent_table(agent, &profile).ok()?;
    let spec = table.get(agent).ok()?;
    let (program, args) = block_on(spec.launch_command()).ok()?;
    let session = crate::services::agent_runner::session_profile(&profile, HashMap::new()).ok()?;
    let env = spec.env.iter().chain(&session.env).map(|(key, value)| (key.clone(), value.clone())).collect();
    let cwd = resolve_repo_root(tasks_dir).unwrap_or_else(|| tasks_dir.to_path_buf());
    Some(T3Cli { program, args, env, cwd })
}

/// The T3 CLIs that reach the T3 Code servers of the `(ticket, agent profile)`
/// jobs, each once, the agent table's first: profiles may name other servers.
fn t3_clis<'a>(tasks_dir: &std::path::Path, jobs: impl IntoIterator<Item = (&'a str, Option<&'a str>)>) -> Vec<T3Cli> {
    let mut clis: Vec<T3Cli> = t3_cli(tasks_dir).into_iter().collect();
    for (ticket_id, agent) in jobs {
        if let Some(cli) = agent.and_then(|agent| job_t3_cli(tasks_dir, ticket_id, Some(agent)))
            && !clis.contains(&cli)
        {
            clis.push(cli);
        }
    }
    clis
}

/// How long the answer for a ticket counts before T3 Code is asked again,
/// while the ticket's earlier threads stay the same: the queue tries a waiting
/// ticket every few hundred milliseconds, and each `t3` call takes about half
/// a second (DEV-599).
const T3_THREAD_RECHECK: std::time::Duration = std::time::Duration::from_secs(30);

/// A T3 Code thread of an earlier job that holds later jobs on its ticket.
#[derive(Debug, Clone)]
pub(crate) struct T3ThreadHold {
    pub thread: String,
    pub job: String,
    /// The thread's link in T3 Code, when `t3 thread show` names one.
    pub link: Option<String>,
    /// The thread waits for an answer rather than runs a turn (DEV-600).
    pub waiting: bool,
}

impl T3ThreadHold {
    fn describe(&self) -> String {
        let what = if self.waiting { "waits for an answer" } else { "still runs" };
        format!("the T3 Code thread {} of the job {} {what}", self.thread, self.job)
    }
}

/// Per ticket: when T3 Code was asked, about which earlier threads, and the
/// thread that holds the ticket, if any.
type T3ThreadAnswers = HashMap<String, (std::time::Instant, Vec<String>, Option<T3ThreadHold>)>;

static T3_THREAD_ANSWERS: LazyLock<Mutex<T3ThreadAnswers>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// A T3 Code thread of an earlier job on the ticket that T3 Code still runs,
/// with that job's id (DEV-594). A thread can run on after its job ended:
/// T3 Code resumes a turn it paused for a usage limit, which the job counted
/// as failed, and the owner can answer in a thread. A second job would work
/// beside it, its own thread on a branch of its own, as T3 Code checks the
/// ticket's branch out in one worktree only.
///
/// A thread runs while its status is `running` or it has an `activeRunId`, as
/// harnessmux counts it. A thread that waits for an answer holds the ticket
/// too, so an answer given later can't start a turn beside the new job: the
/// owner decided so (DEV-600).
fn running_t3_thread(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<T3ThreadHold> {
    let mut threads: Vec<_> = saved_jobs(tasks_dir)
        .into_iter()
        .filter(|job| job.header.runner == AgentRunnerKind::T3.as_str() && crate::storage::identity::aliases_match(&job.header.ticket_id, ticket_id))
        .filter_map(|job| job.status.and_then(|status| Some((status.at, status.agent_session?, job.header.job_id, job.header.agent_profile))))
        .collect();
    if threads.is_empty() {
        return None;
    }
    threads.sort_by(|a, b| b.0.cmp(&a.0));
    let mut asked: Vec<String> = Vec::new();
    for (_, thread, _, _) in &threads {
        if !asked.contains(thread) {
            asked.push(thread.clone());
        }
    }
    if let Some((at, known, answer)) = T3_THREAD_ANSWERS.lock().ok()?.get(ticket_id)
        && at.elapsed() < T3_THREAD_RECHECK
        && *known == asked
    {
        return answer.clone();
    }
    // Unlocked while `t3` runs, so other tickets' starts don't wait for it.
    // Each thread on the T3 Code server its job's profile ran it on.
    let mut clis: HashMap<Option<String>, Option<T3Cli>> = HashMap::new();
    let answer = asked.iter().find_map(|thread| {
        let (_, _, job, agent) = threads.iter().find(|(_, known, _, _)| known == thread)?;
        let cli = clis.entry(agent.clone()).or_insert_with(|| job_t3_cli(tasks_dir, ticket_id, agent.as_deref())).as_ref()?;
        let shown = t3_thread_show(cli, thread)?;
        let job = job.clone();
        let waiting = t3_thread_waits(&shown);
        let link = shown.get("link").and_then(|link| link.as_str()).filter(|link| !link.is_empty()).map(str::to_string);
        t3_thread_busy(&shown).then(|| T3ThreadHold { thread: thread.clone(), job, link, waiting })
    });
    T3_THREAD_ANSWERS.lock().ok()?.insert(ticket_id.to_string(), (std::time::Instant::now(), asked, answer.clone()));
    answer
}

/// This Mac's `t3` CLI as harnessmux runs it: the agent table's program,
/// the arguments before its subcommand, and its env.
fn local_t3() -> Option<crate::services::agent_hosts::LocalT3> {
    let table = crate::services::agent_runner::agent_table().ok()?;
    let spec = table.get("t3").ok()?;
    let (program, args) = block_on(spec.launch_command()).ok()?;
    Some(crate::services::agent_hosts::LocalT3 { program, args, env: spec.env.clone().into_iter().collect() })
}

/// Whether a thread `t3 thread show` describes runs or waits for an answer.
fn t3_thread_busy(shown: &serde_json::Value) -> bool {
    shown.get("status").and_then(|status| status.as_str()) == Some("running")
        || shown.get("activeRunId").is_some_and(|run| !run.is_null())
        || t3_thread_waits(shown)
}

fn t3_thread_waits(shown: &serde_json::Value) -> bool {
    shown.get("pendingRequestCount").and_then(serde_json::Value::as_u64).is_some_and(|count| count > 0)
}

/// The thread that held the ticket at its last start, as T3 Code answered
/// within [`T3_THREAD_RECHECK`]; asks T3 Code nothing.
pub(crate) fn recent_t3_thread_hold(ticket_id: &str) -> Option<T3ThreadHold> {
    let answers = T3_THREAD_ANSWERS.lock().ok()?;
    let (at, _, hold) = answers.get(ticket_id)?;
    hold.clone().filter(|_| at.elapsed() < T3_THREAD_RECHECK)
}

/// Note in the job's record that other processes read whether its session is still starting (DEV-1046), so
/// `agent list-running` and `/api/status` show a start that hangs before [`agent_runner::session_start_limit`]
/// fails it.
fn mark_starting(tasks_dir: &std::path::Path, job_id: &str, starting: bool) {
    let Some(mut record) = crate::services::agent_active_jobs::find(tasks_dir, job_id) else { return };
    record.starting_since = starting.then(time::now_rfc3339);
    crate::services::agent_active_jobs::register(tasks_dir, &record);
}

/// Make the session the job's runtime, unless the job was cancelled meanwhile.
fn publish_session(job_id: &str, session: &harnessmux::Session) -> bool {
    let Ok(mut registry) = JOB_REGISTRY.lock() else {
        return false;
    };
    let Some(state) = registry.jobs.get_mut(job_id).filter(|state| state.record.status != AgentJobStatus::Cancelled) else {
        return false;
    };
    state.record.session_id = Some(session.name().to_string());
    state.runtime = Some(AgentJobRuntime::Session(session.clone()));
    true
}

/// Turns one job runs at most: a rule that tells the agent about its own
/// comments would otherwise keep it going.
const MAX_TURNS: u64 = 10;

/// The agent's reply in the running turn as it streams in (DEV-511): whole
/// paragraphs outside code blocks go to the job log as they arrive, the rest
/// when a tool starts, the agent asks or the turn ends.
#[derive(Default)]
struct ReplyStream {
    pending: String,
    /// Part of this turn's reply is in the job log already.
    streamed: bool,
}

impl ReplyStream {
    fn push(&mut self, delta: &str) -> Option<String> {
        self.pending.push_str(delta);
        let pending = &self.pending;
        let cut = pending.match_indices("\n\n").map(|(at, _)| at + 2).filter(|&end| pending[..end].matches("```").count().is_multiple_of(2)).last()?;
        let part: String = self.pending.drain(..cut).collect();
        self.part(&part)
    }

    fn flush(&mut self) -> Option<String> {
        let part = std::mem::take(&mut self.pending);
        self.part(&part)
    }

    fn part(&mut self, part: &str) -> Option<String> {
        let part = part.trim();
        if part.is_empty() {
            return None;
        }
        self.streamed = true;
        Some(part.to_string())
    }
}

/// What a job's agent costs (DEV-511). Agents report the session's total so
/// far (ACP `usage_update`), which starts over when the agent process starts
/// again (`session.started`).
#[derive(Default)]
struct CostMeter {
    /// The session's total the agent reported last.
    total: f64,
    job: f64,
    turn: Option<f64>,
}

impl CostMeter {
    /// Starts after what the session cost before the job: the last total in its event log since its agent started.
    fn after(earlier: &[harnessmux::Event]) -> Self {
        let mut meter = Self::default();
        for event in earlier {
            match &event.body {
                harnessmux::EventBody::SessionStarted { .. } => meter.total = 0.0,
                harnessmux::EventBody::Usage(usage) => meter.total = usage.cost_usd.unwrap_or(meter.total),
                _ => {}
            }
        }
        meter
    }

    fn report(&mut self, total: f64) {
        // A total below the last one is a new agent process whose start the job didn't see.
        let spent = if total >= self.total { total - self.total } else { total };
        self.total = total;
        self.job += spent;
        *self.turn.get_or_insert(0.0) += spent;
    }
}

/// Run `prompt` as the next turn of `session`, then the turns that messages
/// queue meanwhile (the message box, `harnessmux send`, DEV-384), and record
/// their events on the job. The job ends with the last of them, when its
/// cost passes the profile's budget, or when [`watch::JobWatch`] ends it.
fn drive_session(
    job_id: &str,
    tasks_dir: &std::path::Path,
    session: &harnessmux::Session,
    prompt: &str,
    prefixes: &[String],
    profile: &AgentProfileDetail,
    context_messages: &mut Vec<crate::services::agent_context_service::AgentContextMessage>,
) -> RunEnd {
    let status = block_on(session.status()).map_err(|err| err.to_string());
    let agent = status.as_ref().map(|status| status.agent.clone()).unwrap_or_default();
    let agent_session = status.as_ref().ok().and_then(|status| status.agent_session.clone());
    let (mut events, earlier) = SessionEvents::open(status.map(|status| status.events), || session.events());
    // A resumed session starts before the job listens: its start is only in the log.
    let link = last_session_link(&earlier);
    let mut meter = CostMeter::after(&earlier);
    // A job taken over from a stopped process has cost something already.
    meter.job = AgentJobService::get_job(job_id).and_then(|job| job.usage).and_then(|usage| usage.cost_usd).unwrap_or(0.0);
    let first = match block_on(session.send(prompt.to_string())) {
        Ok(turn) => turn,
        Err(err) => return RunEnd::Failed(format!("Could not send the prompt to the session {}: {err}", session.name())),
    };
    record_transcript(job_id, &transcript_ref(session.name(), &agent, agent_session.as_deref(), first, link));
    let usage_source = crate::services::provider_usage::Source::of(profile);
    let settings = TurnSettings {
        first,
        prefixes,
        budget: profile.max_budget_usd,
        stall_timeout_seconds: profile.stall_timeout_seconds,
        agent: &agent,
        agent_session: agent_session.as_deref(),
        link,
        usage_source: &usage_source,
        asks_result: matches!(profile.runner.parse(), Ok(AgentRunnerKind::T3)),
    };
    let end = drive_turns(job_id, tasks_dir, session, &mut events, settings, meter, context_messages);
    let agy_readings = crate::services::provider_usage::record_antigravity(&usage_source, profile, job_id);
    if matches!(usage_source.provider.as_str(), "antigravity" | "antigravity-3p") {
        update_job(job_id, |state| {
            state.antigravity_usage = Some(agy_readings.clone());
        });
    }
    if matches!(end, RunEnd::Failed(_) | RunEnd::Stopped) {
        update_job(job_id, |state| state.record.incomplete_token_usage = true);
        end_session(job_id, session);
    }
    end
}

/// Ends the session of a job that failed or stopped, so its agent doesn't run on beside the next job (DEV-1195).
fn end_session(job_id: &str, session: &harnessmux::Session) {
    if let Some(note) = crate::services::agent_runner::end_session(session) {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
}

/// What a job's turns run with.
#[derive(Clone, Copy)]
struct TurnSettings<'a> {
    /// The job's first turn.
    first: u64,
    prefixes: &'a [String],
    budget: Option<f64>,
    /// The profile's `stall_timeout_seconds`.
    stall_timeout_seconds: Option<u64>,
    /// The session's agent, the agent's own session and the link when the job started.
    agent: &'a str,
    agent_session: Option<&'a str>,
    link: Option<&'a str>,
    /// Whom the agent's usage-limit readings are for (DEV-862).
    usage_source: &'a crate::services::provider_usage::Source,
    /// The turns submit a `{summary}` result (t3, DEV-877) that becomes the job's last message.
    asks_result: bool,
}

/// What the job loop asks of a session besides its events.
trait TurnControl {
    fn name(&self) -> &str;
    fn cancel(&self);
    /// No turn runs and none is queued.
    fn idle(&self) -> bool;
}

impl TurnControl for harnessmux::Session {
    fn name(&self) -> &str {
        harnessmux::Session::name(self)
    }

    fn cancel(&self) {
        let _ = block_on(harnessmux::Session::cancel(self));
    }

    fn idle(&self) -> bool {
        block_on(self.status()).is_ok_and(|status| status.turn.is_none() && status.queued == 0)
    }
}

/// A finished turn's token counts, with `input_tokens` the whole prompt, cache reads and writes included.
/// Claude and Codex report uncached input apart from the cache buckets; other agents, such as Copilot,
/// report the whole prompt as input already (DEV-1006).
fn turn_usage(agent: &str, usage: &harnessmux::Usage, cache_write_tokens: Option<u64>) -> crate::api_types::AgentJobUsage {
    let disjoint = matches!(agent, "claude" | "codex");
    crate::api_types::AgentJobUsage {
        input_tokens: match (usage.input_tokens, usage.cached_input_tokens, cache_write_tokens) {
            (None, None, None) => None,
            (input, read, written) if disjoint => Some(input.unwrap_or(0).saturating_add(read.unwrap_or(0)).saturating_add(written.unwrap_or(0))),
            (input, _, _) => input,
        },
        cached_input_tokens: usage.cached_input_tokens,
        cache_write_tokens,
        output_tokens: usage.output_tokens,
        turns: Some(1),
        ..Default::default()
    }
}

/// Record the events of turn `first` and the turns after it until the session is idle.
fn drive_turns(
    job_id: &str,
    tasks_dir: &std::path::Path,
    session: &impl TurnControl,
    events: &mut SessionEvents,
    settings: TurnSettings<'_>,
    mut meter: CostMeter,
    context_messages: &mut Vec<crate::services::agent_context_service::AgentContextMessage>,
) -> RunEnd {
    use harnessmux::EventBody;
    let TurnSettings { first, prefixes, budget, stall_timeout_seconds, agent, agent_session, link, usage_source, asks_result } = settings;
    // The turn's final reply and the summary its result holds (DEV-877).
    let mut final_reply: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut completed = false;
    let mut reply = ReplyStream::default();
    // The agent's thinking, by paragraph like its reply (DEV-766).
    let mut thought = ReplyStream::default();
    let mut tools = tools::ToolCalls::default();
    let thought_part = |part: String| {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_thought", Some(part.clone()));
        });
    };
    let tool_entry = |tool: crate::api_types::AgentJobTool| {
        update_job(job_id, |state| {
            let event = record_tool(state, tool.clone());
            // What the agent does now, as before DEV-766: a tool's start, or its failure.
            if tool.status != "completed" {
                state.record.last_message = event.message;
            }
        });
    };
    let progress = |message: String| {
        update_job(job_id, |state| {
            state.record.last_message = Some(message.clone());
            record_and_emit(state, "agent_job_progress", Some(message.clone()));
        });
    };
    let reply_part = |part: String| {
        update_job(job_id, |state| {
            state.record.last_message = Some(part.clone());
            record_and_emit(state, "agent_job_message", Some(part.clone()));
        });
    };
    let finish = |exit_code: i32, reported_cost: bool| {
        // In the log only: the job's last message, its summary, stays the agent's reply or the turn's error (DEV-704).
        if budget.is_some() && !reported_cost {
            update_job(job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some("The agent reported no cost, so the profile's max_budget_usd was not checked.".to_string()));
            });
        }
        RunEnd::Exited(Some(exit_code))
    };
    let mut turns = 0;
    let mut exit_code = 0;
    let mut reported_cost = false;
    let ticket_id = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.record.ticket_id.clone())).unwrap_or_default();
    let ticket_id = ticket_id.as_str();
    let mut agent_name = agent.to_string();
    let mut agent_session = agent_session.map(str::to_string);
    let mut link = link.map(str::to_string);
    if let Some(link) = link.as_deref() {
        link_session(job_id, tasks_dir, ticket_id, link);
    }
    let mut waiting = false;
    // A turn runs or was prompted: the job's first from the start.
    let mut in_turn = true;
    let mut watch = watch::JobWatch::new(job_id, tasks_dir, ticket_id, stall_timeout_seconds);
    loop {
        if crate::services::agent_active_jobs::cancel_requested(tasks_dir, job_id) {
            let _ = AgentJobService::cancel_job(job_id);
        }
        match watch.check() {
            Some(watch::WatchEnd::MovedOn) => {
                let _ = AgentJobService::cancel_job(job_id);
            }
            Some(watch::WatchEnd::Stalled(why)) => {
                session.cancel();
                return RunEnd::Failed(why);
            }
            None => {}
        }
        if should_stop_job(job_id) {
            session.cancel();
            return RunEnd::Stopped;
        }
        let event = match events.next(Duration::from_millis(200)) {
            Ok(None) => continue,
            Err(why) => return RunEnd::Failed(format!("The session {} {why}", session.name())),
            Ok(Some(event)) => event,
        };
        watch.activity();
        if event.turn.is_some_and(|turn| turn < first) {
            continue;
        }
        let ended = event.body.ends_turn();
        if matches!(event.body, EventBody::TurnStarted { .. }) {
            in_turn = true;
        }
        // Thinking ends where the agent acts or replies.
        if !matches!(event.body, EventBody::ThoughtDelta { .. } | EventBody::Usage(_) | EventBody::ConfigChanged { .. })
            && let Some(part) = thought.flush()
        {
            thought_part(part);
        }
        if matches!(event.body, EventBody::ToolStarted { .. } | EventBody::Plan { .. } | EventBody::PermissionRequested { .. } | EventBody::ThoughtDelta { .. })
            && let Some(part) = reply.flush()
        {
            reply_part(part);
        }
        let at = event.ts.clone();
        match event.body {
            EventBody::SessionStarted { agent, how, agent_session: started_session, link: session_link, .. } => {
                meter.total = 0.0;
                let id = started_session.as_deref().map(|id| format!(", {id}")).unwrap_or_default();
                if started_session.is_some() {
                    agent_session = started_session;
                }
                let at = session_link.as_deref().map(|link| format!(": {link}")).unwrap_or_default();
                update_job(job_id, |state| {
                    record_and_emit(state, "agent_job_init", Some(format!("{agent} session {how}{id}{at}")));
                });
                if let Some(new) = session_link.filter(|new| link.as_ref() != Some(new)) {
                    link_session(job_id, tasks_dir, ticket_id, &new);
                    link = Some(new);
                }
                agent_name = agent;
            }
            EventBody::TurnStarted { prompt } if event.turn != Some(first) => {
                context_messages.push(build_user_message(&prompt));
                update_job(job_id, |state| {
                    record_and_emit(state, "agent_job_input", Some(prompt.clone()));
                });
                if let Some(turn) = event.turn {
                    record_transcript(job_id, &transcript_ref(session.name(), &agent_name, agent_session.as_deref(), turn, link.as_deref()));
                }
            }
            EventBody::MessageDelta { text } => {
                if let Some(part) = reply.push(&text) {
                    reply_part(part);
                }
            }
            EventBody::Message { text } if !text.trim().is_empty() => {
                let text = text.trim().to_string();
                context_messages.push(build_assistant_message(&text));
                // What streamed is in the log already; the whole reply is the job's last message.
                let rest = if reply.streamed { reply.flush() } else { Some(text.clone()) };
                reply = ReplyStream::default();
                update_job(job_id, |state| {
                    if let Some(rest) = rest.clone() {
                        record_and_emit(state, "agent_job_message", Some(rest));
                    }
                    state.record.last_message = Some(text.clone());
                });
                final_reply = Some(text);
            }
            EventBody::Output { output } => {
                summary = output.get("summary").and_then(serde_json::Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_string);
            }
            EventBody::Milestone { name, run, outcome, request, kind } => {
                let message = t3_state::milestone_message(&name, run.as_deref(), outcome.as_deref(), request.as_deref(), kind.as_deref());
                update_job(job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(message.clone()));
                });
            }
            EventBody::ThoughtDelta { text } => {
                if let Some(part) = thought.push(&text) {
                    thought_part(part);
                }
            }
            EventBody::ToolStarted { id, title, kind, input, locations } => {
                tool_entry(tools.started(id, tools::ToolFields { title: Some(title), kind, input, locations }, at, prefixes));
            }
            EventBody::ToolUpdated { id, title, kind, input, locations } => {
                if let Some(tool) = tools.updated(id, tools::ToolFields { title, kind, input, locations }, prefixes) {
                    tool_entry(tool);
                }
            }
            EventBody::ToolFinished { id, status, title, output } => tool_entry(tools.finished(id, &status, title, output.as_deref(), at, prefixes)),
            EventBody::Plan { entries } => {
                let plan: Vec<_> = entries
                    .into_iter()
                    .map(|entry| crate::api_types::AgentJobPlanEntry { content: entry.content, status: entry.status, priority: entry.priority })
                    .collect();
                update_job(job_id, |state| {
                    record_plan(state, plan.clone());
                });
            }
            EventBody::PermissionRequested { request, title, options } => {
                let question = crate::api_types::AgentJobQuestion {
                    request,
                    title,
                    options: options
                        .into_iter()
                        .map(|option| crate::api_types::AgentJobQuestionOption { id: option.id, name: option.name, kind: option.kind })
                        .collect(),
                };
                let names = question.options.iter().map(|option| option.name.as_str()).collect::<Vec<_>>().join(", ");
                let message = format!("{} ({names})", question.title);
                update_job(job_id, |state| {
                    state.record.question = Some(question.clone());
                    record_and_emit(state, "agent_job_question", Some(message.clone()));
                });
            }
            EventBody::PermissionAnswered { request, option, by } => update_job(job_id, |state| {
                let title = state.record.question.as_ref().filter(|question| question.request == request).map(|question| question.title.clone());
                if title.is_some() {
                    state.record.question = None;
                }
                let answer = option.clone().unwrap_or_else(|| "cancelled".to_string());
                let message = format!("{}: {answer} ({by})", title.unwrap_or_else(|| format!("Permission request {request}")));
                record_and_emit(state, "agent_job_progress", Some(message));
            }),
            EventBody::Usage(usage) => {
                if let Some(limit) = &usage.rate_limit {
                    crate::services::provider_usage::record(crate::services::provider_usage::UsageReading::from_rate_limit(
                        usage_source,
                        limit,
                        job_id,
                        jiff::Timestamp::now(),
                    ));
                }
                if usage.context_used.is_some() || usage.context_size.is_some() {
                    let context = crate::api_types::AgentJobUsage { context_used: usage.context_used, context_size: usage.context_size, ..Default::default() };
                    update_job(job_id, |state| state.record.usage.get_or_insert_with(Default::default).add(&context));
                }
                if let Some(total) = usage.cost_usd {
                    reported_cost = true;
                    meter.report(total);
                }
                if let Some(budget) = budget.filter(|budget| meter.job > *budget) {
                    session.cancel();
                    let usage = crate::api_types::AgentJobUsage { cost_usd: meter.turn.take(), ..Default::default() };
                    update_job(job_id, |state| state.record.usage.get_or_insert_with(Default::default).add(&usage));
                    return RunEnd::Failed(format!(
                        "The job cost ${:.2}, more than the profile's max_budget_usd of ${budget:.2}; LoTaR cancelled the agent's turn.",
                        meter.job
                    ));
                }
            }
            EventBody::Notice { text } => progress(text),
            EventBody::TurnFinished { stop_reason, usage } => {
                // harnessmux 0.5 exposes cache writes only on the raw ACP response.
                let cache_write_tokens = event.raw.as_ref().and_then(|raw| raw.pointer("/usage/cachedWriteTokens")).and_then(serde_json::Value::as_u64);
                let complete =
                    usage.input_tokens.is_some() && usage.cached_input_tokens.is_some() && cache_write_tokens.is_some() && usage.output_tokens.is_some();
                let usage = crate::api_types::AgentJobUsage { cost_usd: usage.cost_usd.or(meter.turn.take()), ..turn_usage(agent, &usage, cache_write_tokens) };
                update_job(job_id, |state| {
                    state.record.incomplete_token_usage |= !complete;
                    let recorded = state.record.usage.get_or_insert_with(Default::default);
                    recorded.provider = Some(usage_source.provider.clone());
                    recorded.add(&usage);
                });
                waiting = stop_reason == harnessmux::StopReason::WaitingForAnswer;
                completed = stop_reason == harnessmux::StopReason::EndTurn;
                exit_code = match stop_reason {
                    harnessmux::StopReason::EndTurn => 0,
                    harnessmux::StopReason::WaitingForAnswer => WAITS_FOR_ANSWER,
                    harnessmux::StopReason::Cancelled => {
                        progress("The turn was cancelled outside LoTaR.".to_string());
                        1
                    }
                    other => {
                        progress(format!(
                            "The turn stopped: {}",
                            serde_json::to_value(other).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
                        ));
                        1
                    }
                };
            }
            EventBody::TurnFailed { error, kind, resets_at, retryable } => {
                let failure = harnessmux::Failure { error: error.clone(), kind, resets_at, retryable };
                update_job(job_id, |state| {
                    state.runner_errors.push(failure.clone());
                    state.record.incomplete_token_usage = true;
                });
                progress(error);
                exit_code = 1;
            }
            // A session idle after its last turn ended stops the agent (DEV-644): the turn's outcome stands.
            EventBody::SessionEnded { reason } if reason == "idle" && !in_turn => return finish(exit_code, reported_cost),
            EventBody::SessionEnded { reason } => {
                return RunEnd::Failed(format!("The session {} ended: {reason}", session.name()));
            }
            _ => {}
        }
        if !ended {
            continue;
        }
        if let Some(part) = reply.flush() {
            reply_part(part);
        }
        reply = ReplyStream::default();
        thought = ReplyStream::default();
        if asks_result && std::mem::take(&mut completed) {
            let reply = final_reply.take();
            update_job(job_id, |state| match summary.take() {
                Some(summary) => {
                    record_and_emit(state, "agent_job_progress", Some(format!("The agent's summary: {summary}")));
                    state.record.last_message = Some(summary);
                }
                None => {
                    record_and_emit(
                        state,
                        "agent_job_progress",
                        Some("The agent submitted no result with a summary (t3_submit_output); the job's last message is its final reply.".to_string()),
                    );
                    if reply.is_some() {
                        state.record.last_message.clone_from(&reply);
                    }
                }
            });
        }
        final_reply = None;
        summary = None;
        in_turn = false;
        turns += 1;
        update_job(job_id, |state| state.record.question = None);
        if waiting {
            let at = link.as_deref().map(|link| format!(": {link}")).unwrap_or_default();
            return RunEnd::WaitingForAnswer(format!("The {agent_name} session waits for an answer{at}"));
        }
        if session.idle() {
            return finish(exit_code, reported_cost);
        }
        if turns >= MAX_TURNS {
            session.cancel();
            progress(format!("The job ran {MAX_TURNS} turns; the messages still queued stay on the ticket."));
            return finish(exit_code, reported_cost);
        }
    }
}

/// A session's events in order. When the broadcast channel lags (a chatty turn
/// sends more than it holds), the missed ones come from the session's event log
/// (DEV-520), so the turn's end is never lost. harnessmux numbers events one
/// after another; a gap the log can't fill (missing, unreadable or malformed)
/// fails the job. An owner that took the session over counts on from the count
/// its predecessor last saved, so its first event can repeat a seq in the log.
struct SessionEvents {
    live: tokio::sync::broadcast::Receiver<harnessmux::Event>,
    /// The log, or why lotar doesn't know where it is.
    log: Result<harnessmux::follow::Follower, String>,
    /// Events read but not handed out yet, by seq.
    pending: std::collections::BTreeMap<u64, harnessmux::Event>,
    /// The last event handed out, or the log's last when it opened; none while the log is unknown.
    last_seq: Option<u64>,
    /// Before the first event, nothing read is a duplicate: everything came after the log's end.
    handed_out: bool,
}

impl SessionEvents {
    /// Reads the log to its end for the last seq, then subscribes: every later
    /// event is in the log, the channel or both.
    /// Also returns the log's events so far.
    fn open(
        log: Result<std::path::PathBuf, String>,
        subscribe: impl FnOnce() -> tokio::sync::broadcast::Receiver<harnessmux::Event>,
    ) -> (Self, Vec<harnessmux::Event>) {
        let mut earlier = Vec::new();
        let log = log.and_then(|path| {
            let mut log = harnessmux::follow::Follower::from_start(&path);
            earlier = log.read_new().map_err(|err| err.to_string())?;
            Ok(log)
        });
        let last_seq = log.is_ok().then(|| earlier.last().map_or(0, |event| event.seq));
        (Self { live: subscribe(), log, pending: Default::default(), last_seq, handed_out: false }, earlier)
    }

    /// The next event, none when nothing came within `wait`. The error ends
    /// "The session <name> …": it ended, or lotar missed events it can't read back.
    fn next(&mut self, wait: Duration) -> Result<Option<harnessmux::Event>, String> {
        use tokio::sync::broadcast::error::RecvError;
        let mut read_log = false;
        loop {
            if let Some(entry) = self.pending.first_entry() {
                let seq = *entry.key();
                match self.last_seq {
                    Some(last) if seq <= last && self.handed_out => {
                        entry.remove();
                        continue;
                    }
                    Some(last) if seq > last + 1 => {
                        if read_log {
                            return Err(format!("sent events {} to {} lotar missed and can't read back: its event log doesn't have them", last + 1, seq - 1));
                        }
                        self.read_log(seq - last - 1)?;
                        read_log = true;
                        continue;
                    }
                    _ => {
                        self.last_seq = Some(seq);
                        self.handed_out = true;
                        return Ok(Some(entry.remove()));
                    }
                }
            }
            match block_on(async { tokio::time::timeout(wait, self.live.recv()).await }) {
                Err(_) => return Ok(None),
                Ok(Err(RecvError::Closed)) => return Err("ended before the job's turn did.".to_string()),
                // The owner appends each event to the log before it sends it.
                Ok(Err(RecvError::Lagged(missed))) => self.read_log(missed)?,
                Ok(Ok(event)) => {
                    self.pending.insert(event.seq, event);
                }
            }
        }
    }

    /// Adds the log's new events to the pending ones.
    fn read_log(&mut self, missed: u64) -> Result<(), String> {
        let read = match &mut self.log {
            Ok(log) => log.read_new().map_err(|err| err.to_string()),
            Err(why) => Err(format!("its event log is unknown: {why}")),
        };
        let read = read.map_err(|why| format!("sent {missed} events lotar missed and can't read back: {why}"))?;
        self.pending.extend(read.into_iter().map(|event| (event.seq, event)));
        Ok(())
    }
}

trait JobOutputPipe: Read {
    fn output_ready(&self) -> std::io::Result<bool>;
    /// Bytes waiting to be read.
    fn output_available(&self) -> std::io::Result<usize>;
}

#[cfg(unix)]
impl<T: Read + std::os::fd::AsRawFd> JobOutputPipe for T {
    fn output_ready(&self) -> std::io::Result<bool> {
        let mut poll = libc::pollfd { fd: self.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // One reader owns this pipe; readiness permits a nonblocking-sized read.
        let result = unsafe { libc::poll(&mut poll, 1, 0) };
        if result < 0 { Err(std::io::Error::last_os_error()) } else { Ok(result > 0) }
    }

    fn output_available(&self) -> std::io::Result<usize> {
        let mut available: libc::c_int = 0;
        let result = unsafe { libc::ioctl(self.as_raw_fd(), libc::FIONREAD, &mut available) };
        if result < 0 { Err(std::io::Error::last_os_error()) } else { Ok(usize::try_from(available).unwrap_or(0)) }
    }
}

/// Bytes waiting in a pipe; `None` once the writer closed it (broken pipe).
#[cfg(windows)]
fn peek_named_pipe_available(handle: std::os::windows::io::RawHandle) -> std::io::Result<Option<u32>> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        #[link_name = "PeekNamedPipe"]
        fn peek_named_pipe(
            handle: *mut std::ffi::c_void,
            buffer: *mut std::ffi::c_void,
            size: u32,
            read: *mut u32,
            available: *mut u32,
            remaining: *mut u32,
        ) -> i32;
    }
    let mut available = 0;
    let result = unsafe { peek_named_pipe(handle, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut available, std::ptr::null_mut()) };
    if result != 0 {
        return Ok(Some(available));
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(109) { Ok(None) } else { Err(error) }
}

#[cfg(windows)]
impl<T: Read + std::os::windows::io::AsRawHandle> JobOutputPipe for T {
    fn output_ready(&self) -> std::io::Result<bool> {
        // A closed pipe is ready: the read returns its end.
        Ok(peek_named_pipe_available(self.as_raw_handle())?.is_none_or(|available| available > 0))
    }

    fn output_available(&self) -> std::io::Result<usize> {
        Ok(peek_named_pipe_available(self.as_raw_handle())?.map_or(0, |available| usize::try_from(available).unwrap_or(0)))
    }
}

fn read_job_output(mut pipe: impl JobOutputPipe, exited: &AtomicBool, drain_limit: Duration, mut on_line: impl FnMut(&str)) -> std::io::Result<()> {
    let mut pending = Vec::new();
    let mut buffer = [0; 8192];
    let mut drain_started = None;
    let mut unread_at_exit = None;
    loop {
        let process_exited = exited.load(Ordering::Acquire);
        if process_exited {
            // What the runner wrote before it exited is read however long its
            // lines take; only output after that (from descendants holding the
            // streams) is limited (DEV-358).
            let unread = *unread_at_exit.get_or_insert_with(|| pipe.output_available().unwrap_or(0));
            if unread == 0 && drain_started.get_or_insert_with(Instant::now).elapsed() > drain_limit {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("Runner output drain exceeded {drain_limit:?} after exit")));
            }
        }
        match pipe.output_ready() {
            Ok(true) => {}
            Ok(false) => {
                if process_exited {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
                continue;
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
        match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                pending.extend_from_slice(&buffer[..count]);
                if let Some(unread) = unread_at_exit.as_mut() {
                    *unread = unread.saturating_sub(count);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
        let mut consumed = 0;
        for (index, byte) in pending.iter().enumerate() {
            if *byte == b'\n' {
                on_line(&String::from_utf8_lossy(&pending[consumed..=index]));
                consumed = index + 1;
            }
        }
        pending.drain(..consumed);
    }
    if !pending.is_empty() {
        on_line(&String::from_utf8_lossy(&pending));
    }
    Ok(())
}

struct RunningJobSlot<'a> {
    job_id: &'a str,
    ticket_id: &'a str,
    tasks_dir: &'a std::path::Path,
    /// When the job began to run: its provider slot was taken before, the
    /// slot of the ticket's next job after (DEV-987).
    started: jiff::Timestamp,
}

impl Drop for RunningJobSlot<'_> {
    fn drop(&mut self) {
        // All process/output teardown and context writes precede ownership transfer.
        // Keep this slot counted while cancellation automation schedules a successor.
        finalize_cancelled_job(self.job_id);
        // A job that ended before its runner launched leaves the queue (DEV-964).
        let unlaunched = JOB_REGISTRY.lock().ok().and_then(|mut registry| registry.jobs.get_mut(self.job_id)?.queue_entry.take());
        if let Some(entry) = unlaunched {
            let _ = AgentQueueService::launched(self.tasks_dir, &entry);
        }
        crate::services::agent_active_jobs::unregister(self.tasks_dir, self.job_id);
        if let Ok(mut registry) = JOB_REGISTRY.lock() {
            if registry.active_by_ticket.get(self.ticket_id).is_some_and(|id| id == self.job_id) {
                registry.active_by_ticket.remove(self.ticket_id);
            }
            if let Some(state) = registry.jobs.get_mut(self.job_id) {
                state.runtime = None;
                state.worker_running = false;
            }
            registry.running_count = registry.running_count.saturating_sub(1);
        }
        // A job that ended before its record was seen still holds the slot
        // its start took (DEV-987).
        crate::services::provider_gate::release(self.tasks_dir, self.ticket_id, Some(self.started));
        process_pending_queue();
    }
}

fn finalize_cancelled_job(job_id: &str) {
    let record = {
        let Ok(mut registry) = JOB_REGISTRY.lock() else {
            return;
        };
        let Some(state) = registry.jobs.get_mut(job_id) else {
            return;
        };
        if state.record.status != AgentJobStatus::Cancelled || state.cancellation_finalized {
            return;
        }
        state.cancellation_finalized = true;
        state.record.finished_at = Some(time::now_rfc3339());
        state.record.summary = state.record.last_message.clone();
        state.runtime = None;
        let record = state.record.clone();
        if registry.active_by_ticket.get(&record.ticket_id).is_some_and(|id| id == job_id) {
            registry.active_by_ticket.remove(&record.ticket_id);
        }
        record
    };
    // The thread is the cancelled job's: no later look takes it over as the
    // earlier job's (DEV-899).
    let agent_session =
        record.session_id.as_deref().and_then(|name| crate::services::agent_runner::registry().load(name).ok()).and_then(|session| session.agent_session);
    let _ = AgentLogService::write_status_with_usage(
        &record.workspace_root,
        record.agent_logs_dir.as_deref(),
        job_id,
        crate::services::agent_log_service::JobStatusLine { agent_session: agent_session.clone(), ..record.log_status() },
    );
    // harnessmux can't interrupt a T3 Code thread, so its run went on after the cancel (DEV-899).
    if record.runner == AgentRunnerKind::T3.as_str()
        && let Some(thread) = agent_session.as_deref()
    {
        stop_cancelled_thread(job_id, &record.tasks_dir, &record.ticket_id, record.agent_profile.as_deref(), thread);
    }
    apply_job_end_rules(job_id, &record.ticket_id, &record.tasks_dir, AutomationEvent::JobCancelled, job_context_for(job_id));
    let prefix = crate::storage::TaskId::parse(&record.ticket_id).ok().map(|parsed| parsed.project);
    if let Ok(config) = crate::config::resolution::config_for_project(&record.tasks_dir, prefix.as_deref()) {
        maybe_cleanup_worktree(job_id, &record.ticket_id, &record.tasks_dir, &config, JobOutcome::Cancelled);
        remove_build_output(job_id, &record.ticket_id, &record.tasks_dir, &config);
        run_waiting_command_for_job(job_id, &record.ticket_id, &record.tasks_dir, &config);
        cleanup_done_worktrees(&record.tasks_dir, &config);
    }
}

/// Stop the T3 Code run of a cancelled job's thread `thread` on the T3 Code
/// server its profile `agent` ran it on (DEV-1021), and log the outcome in the job.
fn stop_cancelled_thread(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>, thread: &str) {
    let Some(cli) = job_t3_cli(tasks_dir, ticket_id, agent) else {
        return;
    };
    let note = match crate::services::t3_thread_api::stop_thread(&cli, thread, "lotar cancelled the thread's job") {
        Ok(()) => format!("Stopped the T3 Code thread {thread}: its job was cancelled."),
        Err(err) => format!("Could not stop the T3 Code thread {thread} of the cancelled job ({err}): stop it in T3 Code."),
    };
    update_job(job_id, |state| {
        record_and_emit(state, "agent_job_progress", Some(note.clone()));
    });
}

/// Commit whatever a successful worktree job left uncommitted on its
/// branch. `Ok(Some(note))` when LoTaR made a commit, `Ok(None)` when there
/// was nothing to commit or the job has no worktree.
fn commit_leftover_work(job_id: &str) -> Result<Option<String>, String> {
    let Some((worktree, ticket_id, profile)) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let record = &registry.jobs.get(job_id)?.record;
        Some((record.worktree_path.clone()?, record.ticket_id.clone(), record.agent_profile.clone()))
    }) else {
        return Ok(None);
    };
    let worktree = std::path::PathBuf::from(worktree);
    if !worktree.is_dir() {
        return Ok(None);
    }
    let git = |args: &[&str]| git_command(&worktree).args(args).output().map_err(|err| format!("git {}: {err}", args.join(" ")));
    let status = git(&["status", "--porcelain"])?;
    if !status.status.success() || status.stdout.is_empty() {
        return Ok(None);
    }
    let failed = |output: std::process::Output| {
        format!("The agent left uncommitted changes and LoTaR could not commit them: {}", String::from_utf8_lossy(&output.stderr).trim())
    };
    // A mass deletion the agent didn't commit is a worktree that lost its
    // files, not work: committing it would wipe main at the merge (DEV-1037).
    let deleted = deleted_files(&worktree).map_err(|err| err.to_string())?;
    if deleted.len() > MASS_DELETION {
        return Err(format!(
            "The agent left {} tracked files deleted and uncommitted in {}; LoTaR doesn't commit a deletion that large. Commit it yourself if it is the agent's work, else restore the files (git restore --source=HEAD --staged --worktree .).",
            deleted.len(),
            worktree.display()
        ));
    }
    let added = git(&["add", "--all"])?;
    if !added.status.success() {
        return Err(failed(added));
    }
    let message = match profile.as_deref() {
        Some(profile) => format!("{ticket_id}: changes from the {profile} agent"),
        None => format!("{ticket_id}: changes from the agent"),
    };
    let committed = git(&["commit", "--quiet", "-m", &message])?;
    if !committed.status.success() {
        return Err(failed(committed));
    }
    Ok(Some(format!("Committed changes the agent left uncommitted: {message}")))
}

/// For a merge job on a worktree branch: make sure the branch is in the
/// main checkout's current branch, fast-forwarding it when the agent could
/// not (a sandbox may keep git metadata read-only). `Ok(Some(note))` when
/// LoTaR fast-forwarded or the agent landed the branch reworked; `Err`
/// explains why the branch is still unmerged. A branch whose work is on
/// main already (`branch_landed`) is merged. So is one the agent landed in
/// a form that conflicts with it: commits on main since the job started,
/// named after the ticket, that change every file the branch changes. A
/// merged branch's commit is recorded as landed, so cleanup at Done can
/// remove it (DEV-411). Jobs that are not merge jobs, and states git can't
/// judge, pass. A job whose agent handed the ticket back (it reassigned the
/// ticket) is not fast-forwarded: it passes with the branch unmerged. A
/// branch that had nothing beyond main when the job started fails while
/// another of the ticket's branches (`prefix` names them) holds work main
/// lacks (DEV-602): the merge missed the fix. A merge fails, and leaves the
/// branch unmerged, while another repository the ticket names still holds
/// its work (`merge::work_elsewhere`, DEV-677, DEV-679). So does one
/// whose branch brought nothing while no commit named after the ticket is
/// on main anywhere (`merge::built_anywhere`, DEV-680): nothing was built.
fn ensure_branch_merged(
    job_id: &str,
    ticket_id: &str,
    tasks_dir: &std::path::Path,
    prefix: &str,
    required_checks: &[String],
) -> Result<Option<String>, String> {
    let Some((branch, start, assignee_at_start, started_at)) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        registry.jobs.get(job_id).filter(|state| state.record.is_merge_job).and_then(|state| {
            state.record.worktree_branch.clone().map(|branch| (branch, state.main_head_at_start.clone(), state.assignee_at_start.clone(), checks_since(state)))
        })
    }) else {
        return Ok(None);
    };
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return Ok(None);
    };
    // An agent that handed the ticket back (for example because a check failed
    // on the work) left the branch unmerged on purpose (DEV-516). A handback
    // reassigns the ticket; finishing never does, with or without end rules,
    // though it may set a status. A T3 Code thread's change waits as the
    // job's outcome; an agent with the job's environment changes it directly.
    // A job taken over from an older lotar may have no starting assignee;
    // its recorded outcome still counts.
    let handed_back = || {
        let recorded = crate::services::agent_active_jobs::peek_outcome(tasks_dir, job_id).and_then(|outcome| outcome.assignee);
        let changed = || {
            let at_start = assignee_at_start.clone()?;
            ticket_state(tasks_dir, ticket_id).map(|(_, assignee)| assignee).filter(|now| *now != at_start).map(Option::unwrap_or_default)
        };
        recorded.or_else(changed).map(|assignee| {
            let to = if assignee.is_empty() { "unassigned".to_string() } else { format!("to {assignee}") };
            format!("The agent handed {ticket_id} back ({to}): LoTaR leaves {branch} unmerged")
        })
    };
    // A branch git can't judge passes, like a merged one.
    let Ok(landed) = merged_landed(&repo_root, tasks_dir, &branch) else {
        return Ok(None);
    };
    // The ticket's work is (also) in another repository (DEV-677, DEV-679):
    // lotar's branch says nothing about it, and stays unmerged until that
    // repository's main holds the work.
    if let Some(elsewhere) = merge::work_elsewhere(tasks_dir, ticket_id, &repo_root, &branch) {
        return match handed_back() {
            Some(handed_back) => Ok(Some(handed_back)),
            None => Err(format!("Merge job finished, but {ticket_id}'s work is in another repository: {elsewhere}")),
        };
    }
    if landed {
        let brought_nothing = start.as_deref().is_some_and(|start| {
            git_stdout(&repo_root, &["cherry", start, &format!("refs/heads/{branch}")]).is_ok_and(|out| !out.lines().any(|line| line.starts_with('+')))
        });
        if brought_nothing && let Some(holder) = unlanded_ticket_branch(tasks_dir, ticket_id, prefix, Some(&branch)) {
            return Err(format!(
                "Merge job finished, but {branch} has nothing beyond the main checkout's branch, while {holder} holds {ticket_id}'s work that isn't in it: the merge missed the fix"
            ));
        }
        // The branch brought nothing and no commit names the ticket on any
        // main it names: the fix job wrote nothing, so the ticket goes back
        // instead of Done (DEV-680).
        if brought_nothing && !merge::built_anywhere(tasks_dir, ticket_id, &repo_root) {
            return match handed_back() {
                Some(handed_back) => Ok(Some(handed_back)),
                None => Err(format!(
                    "Merge job finished, but no commit named after {ticket_id} is on the main checkout's branch, here or in a repository the ticket names: nothing was built, so {ticket_id} isn't done"
                )),
            };
        }
        record_landing(&repo_root, &branch);
        return Ok(None);
    }
    if let Some(handed_back) = handed_back() {
        return Ok(Some(handed_back));
    }
    // The agent landed the work on main itself, reworked to resolve a
    // conflict (DEV-411): merged, whatever its reports say.
    let landed_reworked = || {
        let reworked = start.as_deref().map(|start| reworked_landing(&repo_root, start, &branch, ticket_id)).unwrap_or_default();
        if reworked.is_empty() {
            return None;
        }
        let head = record_landing(&repo_root, &branch)?;
        let short = |commit: &str| commit.get(..12).unwrap_or(commit).to_string();
        Some(format!(
            "{branch} conflicts with the main checkout, but this job landed its work reworked as {}; recorded {branch} at {} as landed in {}",
            reworked.iter().map(|commit| short(commit)).collect::<Vec<_>>().join(", "),
            rev_parse(&repo_root, &format!("refs/heads/{branch}")).map_or_else(String::new, |tip| short(&tip)),
            short(&head)
        ))
    };
    // A check that failed in this job and never passed after, or one of
    // `agent.merge.checks` no report names passed, holds back lotar's
    // fast-forward: the agent's turn may have ended while it ran the check
    // (DEV-793).
    let head = rev_parse(&repo_root, &format!("refs/heads/{branch}"));
    let unpassed = started_at.as_deref().map(|since| merge::unpassed_checks(tasks_dir, ticket_id, since, required_checks, head.as_deref())).unwrap_or_default();
    if !unpassed.is_empty() {
        if let Some(note) = landed_reworked() {
            return Ok(Some(note));
        }
        let checks = unpassed.iter().map(|check| format!("`{check}`")).collect::<Vec<_>>().join(", ");
        return Err(format!(
            "Merge job finished, but no report since the job started names {checks} passed after its latest run (the agent's turn may have ended while a check still ran): LoTaR leaves {branch} unmerged"
        ));
    }
    let output = git_command(&repo_root).args(["merge", "--ff-only", "--quiet", &branch]).output().map_err(|err| format!("git merge: {err}"))?;
    if output.status.success() {
        record_landing(&repo_root, &branch);
        return Ok(Some(format!("Fast-forwarded the main checkout to {branch}")));
    }
    if let Some(note) = landed_reworked() {
        return Ok(Some(note));
    }
    Err(format!(
        "Merge job finished, but {branch} is not merged into the main checkout's current branch and can't be fast-forwarded: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

/// Since when a merge job counts check reports: its start, or for a commit
/// retry the paused job's first run (DEV-793).
fn checks_since(state: &AgentJobState) -> Option<String> {
    state.checks_since.clone().or_else(|| state.record.started_at.clone())
}

/// Whether a merge job's `branch` is in the checkout's current branch:
/// `branch_landed`, or landed apart from the tasks directory. The merge
/// amends ticket changes into the landed commit (QIS-180), so its copy on
/// main may differ from the branch, and conflict with it, there alone.
fn merged_landed(repo_root: &std::path::Path, tasks_dir: &std::path::Path, branch: &str) -> LoTaRResult<bool> {
    if branch_landed(repo_root, branch)? {
        return Ok(true);
    }
    let tasks_dir = std::path::absolute(tasks_dir).map_err(LoTaRError::IoError)?;
    match tasks_dir.strip_prefix(repo_root) {
        Ok(tasks) => branch_landed_outside(repo_root, branch, tasks),
        Err(_) => Ok(false),
    }
}

/// For a merge job whose runner failed: the note that explains why it
/// completes anyway, when its branch is on main already (`merged_landed`)
/// and its worktree holds nothing uncommitted. `None` for other jobs, for
/// a ticket whose work is in another repository, and for states git can't
/// judge. The job then still passes `ensure_branch_merged`, which fails it
/// when nothing was built for the ticket (DEV-680, DEV-685).
fn merged_despite_failure(job_id: &str, tasks_dir: &std::path::Path, exit_code: Option<i32>, runner_failed: bool) -> Option<String> {
    let (runner, ticket_id, branch, worktree) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        registry.jobs.get(job_id).filter(|state| state.record.is_merge_job).and_then(|state| {
            state
                .record
                .worktree_branch
                .clone()
                .map(|branch| (state.record.runner.clone(), state.record.ticket_id.clone(), branch, state.record.worktree_path.clone()))
        })
    })?;
    let repo_root = resolve_repo_root(tasks_dir)?;
    if let Some(worktree) = worktree.map(std::path::PathBuf::from).filter(|path| path.exists()) {
        let status = git_command(&worktree).args(["status", "--porcelain"]).output().ok()?;
        if !status.status.success() || !status.stdout.is_empty() {
            return None;
        }
    }
    if !merged_landed(&repo_root, tasks_dir, &branch).ok()? {
        return None;
    }
    // The ticket's work is in another repository (DEV-677): lotar's branch
    // on main says nothing about it.
    if merge::work_elsewhere(tasks_dir, &ticket_id, &repo_root, &branch).is_some() {
        return None;
    }
    let failure = if runner_failed { "reported a failure".to_string() } else { exit_description(exit_code) };
    Some(format!("The {runner} runner {failure}, but {branch} is in the main checkout's current branch already: the merge job completed"))
}

/// The commit a job's worktree `branch` ended on, when the ticket's branch
/// points at it too (for [`holds_logged_work`]).
fn ended_on_ticket_branch(tasks_dir: &std::path::Path, ticket_id: &str, config: &ResolvedConfig, branch: Option<&str>) -> Option<String> {
    let repo_root = resolve_repo_root(tasks_dir)?;
    let tip = rev_parse(&repo_root, &format!("refs/heads/{}", branch?))?;
    let ticket_branch = build_worktree_branch(&config.agent_worktree.branch_prefix, &sanitize_worktree_token(ticket_id));
    (rev_parse(&repo_root, &format!("refs/heads/{ticket_branch}")).as_deref() == Some(tip.as_str())).then_some(tip)
}

fn finalize_job(
    job_id: &str,
    ticket_id: &str,
    exit_code: Option<i32>,
    context_messages: &[crate::services::agent_context_service::AgentContextMessage],
    tasks_dir: &std::path::Path,
    config: &ResolvedConfig,
) {
    let now = time::now_rfc3339();
    // A runner that reported a failure fails the job even when it exits 0.
    let runner_failed = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.runner_failed)).unwrap_or(false);
    let mut success = exit_code.unwrap_or(1) == 0 && !runner_failed;
    // A merge job whose runner failed after its branch reached main did its
    // work (DEV-465): it completes, so automation doesn't retry a merged fix.
    if !success && let Some(message) = merged_despite_failure(job_id, tasks_dir, exit_code, runner_failed) {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(message.clone()));
        });
        success = true;
    }
    // Work an agent leaves uncommitted in its worktree (Codex's sandbox keeps
    // git metadata read-only, signing may be unreachable) is committed here,
    // so the next phase and the merge see it. Failing to commit fails the job.
    let mut commit_failure = None;
    if success {
        match commit_leftover_work(job_id) {
            Ok(Some(message)) => update_job(job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(message.clone()));
            }),
            Ok(None) => {}
            Err(message) => commit_failure = Some(message),
        }
    }
    // A retry of that commit only can't fail later than the commit (DEV-604).
    let commit_failed = commit_failure.is_some();
    if commit_failed {
        success = false;
    }
    // A merge job must end with its branch in the main checkout; LoTaR
    // fast-forwards when the agent couldn't, and fails the job otherwise so
    // automation doesn't treat the ticket as merged.
    let failure_note = if success {
        // lotar's own merge ran when the repository has `agent.merge` and
        // is trusted; its hand-off names these checks.
        let required_checks = config
            .agent_merge
            .as_ref()
            .filter(|_| crate::config::trust::TrustService::allows_commands(tasks_dir))
            .map(|settings| settings.checks.as_slice())
            .unwrap_or_default();
        match ensure_branch_merged(job_id, ticket_id, tasks_dir, &config.agent_worktree.branch_prefix, required_checks) {
            Ok(Some(message)) => {
                update_job(job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(message.clone()));
                });
                None
            }
            Ok(None) => None,
            Err(message) => Some(message),
        }
    } else {
        commit_failure
    };
    if failure_note.is_some() {
        success = false;
    }
    // Every failure says why (DEV-401); the agent's own last words stay
    // the summary unless LoTaR's note explains the failure.
    let failure_reason = failure_note.clone().or_else(|| {
        let runner = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.record.runner.clone())).unwrap_or_default();
        (!success).then(|| {
            if runner_failed { format!("The {runner} runner reported a failure.") } else { format!("The {runner} runner {}.", exit_description(exit_code)) }
        })
    });
    // A provider's usage limit pauses the job until the reset; it wins over
    // any other failure in the same output (DEV-584).
    // A job that handed its ticket back runs again only when someone starts it.
    let handed_back = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.handed_back)).unwrap_or(false);
    let limit_pause = if success || handed_back { None } else { usage_limit_pause(job_id, tasks_dir, config) };
    let resumes_at = limit_pause.as_ref().map(|(_, at)| at.clone());
    // A failure every job like this one would hit pauses the queue instead
    // of failing (DEV-604); a job that completes ends a pause it would have hit.
    // A login the runner reports failing pauses that provider's jobs
    // (DEV-835); a full disk or signing failure the others.
    // The pause this job opened, for `job: { pause: ... }` rules: the
    // owner's one notice of it (DEV-835).
    let mut opened_pause = None;
    let paused: Option<(Option<PauseReason>, String)> = match limit_pause {
        Some((note, _)) => Some((None, note)),
        None if success || handed_back => None,
        None => {
            auth_failure(job_id).map(|line| (PauseReason::Auth, line)).or_else(|| pause_cause(job_id, failure_reason.as_deref())).and_then(|(reason, line)| {
                let (note, opened) = pause_queue(job_id, tasks_dir, reason, &line, commit_failed && reason != PauseReason::Auth)?;
                opened_pause = opened.then_some(reason);
                Some((Some(reason), note))
            })
        }
    };
    let scope = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.scope.clone()));
    let scope = scope.unwrap_or(JobScope { commits: true, provider: String::new(), function: None });
    if success {
        for pause in AgentQueueService::end_pause(tasks_dir, &scope) {
            let note = format!("This job completed, so the queue's pause ({}, since {}) ended: the jobs it held start.", pause.describe(), pause.since);
            update_job(job_id, |state| {
                record_and_emit(state, "agent_job_progress", Some(note.clone()));
            });
        }
    }
    let pause_note = paused.as_ref().map(|(_, note)| note.clone());
    // Before the job ends: whoever waits for its end reads the ticket then.
    let worktree_branch = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).and_then(|state| state.record.worktree_branch.clone()));
    let ticket_commit = ended_on_ticket_branch(tasks_dir, ticket_id, config, worktree_branch.as_deref());
    let session_name = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).and_then(|state| state.record.session_id.clone()));
    let agent_session = session_name.and_then(|name| crate::services::agent_runner::registry().load(&name).ok()).and_then(|record| record.agent_session);
    let mut finalized = false;
    update_job(job_id, |state| {
        if state.record.status == AgentJobStatus::Cancelled {
            return;
        }
        state.record.price_usage(config);
        state.record.exit_code = exit_code;
        state.record.finished_at = Some(now.clone());
        state.record.status = match (success, paused.is_some()) {
            (true, _) => AgentJobStatus::Completed,
            (false, true) => AgentJobStatus::Paused,
            (false, false) => AgentJobStatus::Failed,
        };
        if let Some(message) = pause_note.as_ref().or(failure_note.as_ref()).or(failure_reason.as_ref().filter(|_| state.record.last_message.is_none())) {
            state.record.last_message = Some(message.clone());
        }
        state.record.summary = state.record.last_message.clone();
        finalized = true;
        let event_kind = if success {
            "agent_job_completed"
        } else if paused.is_some() {
            "agent_job_paused"
        } else {
            "agent_job_failed"
        };
        record_and_emit(state, event_kind, pause_note.clone().or_else(|| failure_reason.clone()));
    });
    if !finalized {
        let _ = AgentContextService::append_messages(tasks_dir, config, ticket_id, context_messages.to_vec(), None);
        return;
    }

    if let Some(record) = job_record(job_id) {
        let status = crate::services::agent_log_service::JobStatusLine { ticket_commit, agent_session, resumes_at, ..record.log_status() };
        let _ = AgentLogService::write_status_with_usage(&record.workspace_root, record.agent_logs_dir.as_deref(), job_id, status);
    }

    let job_context = job_context_for(job_id).map(|context| AutomationJobContext { pause: opened_pause.map(|reason| reason.as_str().to_string()), ..context });
    let mut registry = JOB_REGISTRY.lock().ok();
    if let Some(ref mut registry) = registry {
        if registry.active_by_ticket.get(ticket_id).is_some_and(|id| id == job_id) {
            registry.active_by_ticket.remove(ticket_id);
        }
        if let Some(state) = registry.jobs.get_mut(job_id) {
            state.runtime = None;
        }
    }
    drop(registry);

    // Each step is named in the job's log when it runs long (DEV-969).
    let mut end = end_work::EndWork::start(job_id);
    // The context goes first: the end rules may start the next phase's agent, whose prompt carries it.
    end.step("the context update", || AgentContextService::append_messages(tasks_dir, config, ticket_id, context_messages.to_vec(), None).ok());

    // A paused job runs only its `job_paused` rules: its retry ends it
    // (DEV-604, DEV-584).
    if !should_stop_job(job_id) && paused.is_some() {
        end.step("the end rules", || apply_job_end_rules(job_id, ticket_id, tasks_dir, AutomationEvent::JobPaused, job_context));
    } else if !should_stop_job(job_id) {
        let event = if success { AutomationEvent::JobCompleted } else { AutomationEvent::JobFailed };
        end.step("the end rules", || apply_job_end_rules(job_id, ticket_id, tasks_dir, event, job_context));
        if success {
            end.step("settling its T3 Code thread", || settle_t3_thread(job_id, ticket_id, tasks_dir, config));
        }
        // The threads earlier jobs kept active, now that this one may have
        // settled its own or moved its ticket to done (DEV-747).
        end.step("settling kept T3 Code threads", || kept::settle_now(tasks_dir));
    }

    // A paused job's worktree stays as it is for its retry; a full disk
    // still loses the build output, which frees space.
    if paused.is_none() {
        let outcome = if success { JobOutcome::Success } else { JobOutcome::Failure };
        end.step("its worktree cleanup", || maybe_cleanup_worktree(job_id, ticket_id, tasks_dir, config, outcome));
    }
    // A paused job's ticket waits for the reset, not for a person.
    let waits_for_reset = paused.is_some();
    if paused.is_none_or(|(reason, _)| reason == Some(PauseReason::Disk)) {
        end.step("removing build output", || remove_build_output(job_id, ticket_id, tasks_dir, config));
    }
    if !waits_for_reset {
        end.step("the waiting command", || run_waiting_command_for_job(job_id, ticket_id, tasks_dir, config));
    }
    end.step("the cleanup of done tickets' worktrees", || cleanup_done_worktrees(tasks_dir, config));
    end.finish();
}

/// Output lines that show commit signing failing (DEV-604): the signer's
/// own words first (an unreachable signing agent), then git's.
const SIGNING_FAILURES: [&str; 6] =
    ["couldn't find key in agent", "agent refused operation", "cannot run gpg", "signing failed", "gpg failed to sign", "failed to sign the data"];
/// Output lines that show a full disk.
const DISK_FULL: [&str; 3] = ["no space left on device", "enospc", "os error 28"];

/// The pause `texts` call for and the line that shows it, by the first
/// pattern any line matches. A full disk wins over signing: it holds every
/// job.
fn pause_cause_in<'a>(texts: impl IntoIterator<Item = &'a str>) -> Option<(PauseReason, String)> {
    let lines: Vec<(&str, String)> = texts.into_iter().flat_map(str::lines).map(|line| (line, line.to_lowercase())).collect();
    [(PauseReason::Disk, &DISK_FULL[..]), (PauseReason::Signing, &SIGNING_FAILURES[..])].into_iter().find_map(|(reason, patterns)| {
        let (line, _) = patterns.iter().find_map(|pattern| lines.iter().find(|(_, lower)| lower.contains(pattern)))?;
        Some((reason, line.trim().chars().take(300).collect()))
    })
}

/// The output a failed job's pause is read from: LoTaR's note on the
/// failure, the agent's last message and its last 10 events. Not the whole
/// log: an agent that only talked about a full disk doesn't pause the queue.
fn failure_texts(job_id: &str, note: Option<&str>) -> Vec<String> {
    JOB_REGISTRY
        .lock()
        .ok()
        .and_then(|registry| {
            let state = registry.jobs.get(job_id)?;
            let events = state.events.iter().rev().take(10).filter_map(|event| event.message.clone());
            Some(note.map(str::to_string).into_iter().chain(state.record.last_message.clone()).chain(events).collect())
        })
        .unwrap_or_default()
}

/// Texts of a runner's failure that show its login failing, besides the
/// ones harnessmux types `auth_required`: T3 Code's and Claude Code's own
/// words for an expired login (DEV-835).
const AUTH_FAILURES: [&str; 3] = ["could not authenticate", "authentication required", "login reached its time limit"];

/// The line of the runner's failure report that shows the provider's login
/// failing, trimmed. Only the runner's reports count (`runner_errors`), not
/// the agent's messages: an agent that talked about a login error fails.
fn auth_failure(job_id: &str) -> Option<String> {
    let errors = JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(job_id).map(|state| state.runner_errors.clone()))?;
    auth_failure_in(&errors)
}

fn auth_failure_in(errors: &[harnessmux::Failure]) -> Option<String> {
    errors.iter().find_map(|failure| {
        let lower = failure.error.to_lowercase();
        let auth = failure.kind == harnessmux::FailureKind::AuthRequired || AUTH_FAILURES.iter().any(|text| lower.contains(text));
        let line = failure.error.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("the provider's login failed");
        auth.then(|| line.chars().take(300).collect())
    })
}

/// The pause a failed job's output calls for ([`failure_texts`]).
fn pause_cause(job_id: &str, note: Option<&str>) -> Option<(PauseReason, String)> {
    pause_cause_in(failure_texts(job_id, note).iter().map(String::as_str))
}

/// Pause a job that stopped on a provider's usage limit (DEV-584): its retry
/// is queued first, on the same profile, to start after the reset (or the
/// default wait when the provider names no time). The ticket keeps its
/// status and assignee; the status and assignee change the job recorded goes
/// with the retry. The job's note and when it runs again; `None` when the
/// runner reported no limit or the job can't be retried (taken over from
/// another process). Only the runner's failure reports count
/// (`runner_errors`, their kind first, DEV-711): the agent's messages and
/// tool calls are its words, and a failed job that only talked about a rate
/// limit fails.
fn usage_limit_pause(job_id: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig) -> Option<(String, String)> {
    let (request, unrouted, fallback_kept_off, ticket_id, runner, errors, session, cached_agy_usage) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let state = registry.jobs.get(job_id)?;
        Some((
            state.request.clone()?,
            state.unrouted_request.clone(),
            (state.fallback_not_before.clone(), state.fallback_limited.clone()),
            state.record.ticket_id.clone(),
            state.record.runner.clone(),
            state.runner_errors.clone(),
            state.record.session_id.clone(),
            state.antigravity_usage.clone(),
        ))
    })?;
    let now = Timestamp::now();
    let mut limit = crate::services::usage_limit::of_failures(&errors, now)?;
    // T3 Code's error names no reset; the agent's reply in the thread does
    // ("resets 1pm (America/Los_Angeles)"), so the retry waits for it rather
    // than every hour (DEV-833).
    if limit.resets_at.is_none() {
        limit.resets_at = crate::services::usage_limit::reset_named_in(failure_texts(job_id, None).iter().map(String::as_str), now);
    }
    // The only reading Codex and T3 Code give (DEV-862); a reset too far
    // away to believe is left out, as the retry leaves it.
    let profile = resolve_profile(config, &request).unwrap_or_else(|_| AgentProfileDetail {
        runner: runner.clone(),
        provider: request.provider.clone(),
        model: request.model.clone(),
        ..AgentProfileDetail::default()
    });
    let mut source = crate::services::provider_usage::Source::of(&profile);
    if source.provider == "antigravity" && limit.line.to_ascii_lowercase().contains("third-party quota reached") {
        source.provider = "antigravity-3p".to_string();
        update_job(job_id, |state| {
            state.scope.provider = "antigravity-3p".to_string();
        });
    }
    let agy_readings = cached_agy_usage.unwrap_or_else(|| crate::services::provider_usage::record_antigravity(&source, &profile, job_id));
    if limit.resets_at.is_none() {
        // When Antigravity's error omits a reset timestamp, take the latest reset of rejected buckets in the job's own model group.
        limit.resets_at = crate::services::provider_usage::antigravity_rejected_reset(&agy_readings, &source.provider);
    }
    let named_reset = limit.resets_at.filter(|_| limit.ignored_reset(now).is_none());
    crate::services::provider_usage::record(crate::services::provider_usage::UsageReading::rejected(&source, &limit.line, named_reset, job_id, now));
    let resumes_at = limit.resume_at(now).to_rfc3339();
    let provider = if source.provider == "antigravity-3p" { source.provider.clone() } else { profile.provider.clone().unwrap_or_else(|| runner.clone()) };
    let record =
        (runner == AgentRunnerKind::T3.as_str()).then(|| session.and_then(|name| crate::services::agent_runner::registry().load(&name).ok())).flatten();
    let thread = record.as_ref().and_then(|record| record.agent_session.clone());
    // A job on its usage fallback retries on the profile's usual route, in
    // a fresh thread, without waiting for the reset; only this retry keeps
    // off the fallback's provider until then; the profile's other fallback
    // entries still take it (DEV-1092). T3 Code would resume the paused turn
    // at the reset beside the retry: the thread is settled first, which turns
    // that off, and the job waits for the reset as before when it can't be
    // (DEV-963).
    let rerouted =
        unrouted.is_some() && record.as_ref().zip(thread.as_deref()).is_none_or(|(record, thread)| settle_paused_thread(tasks_dir, record, &profile, thread));
    let (mut request, (fallback_not_before, fallback_limited)) = match unrouted.filter(|_| rerouted) {
        Some(mut unrouted) => {
            unrouted.session = Some(AgentSession::Fresh);
            let limits = FallbackLimit::add(&fallback_kept_off.1, job_provider(&profile), resumes_at.clone());
            let latest = limits.iter().map(|limit| limit.until.clone()).max_by_key(|at| time::parse_rfc3339(at).ok());
            (unrouted, (latest, limits))
        }
        None => (request, fallback_kept_off),
    };
    request.ticket_id = ticket_id;
    // T3 Code pauses the thread's turn and resumes it at the reset by
    // itself: the retry runs in that thread, so each retry while the limit
    // lasts doesn't leave one more thread that comes back then (DEV-833).
    let same_thread = !rerouted && thread.is_some();
    if same_thread {
        request.session = Some(AgentSession::Continue);
    }
    save_retry(tasks_dir, job_id, &request.ticket_id, |carried| {
        let mut retry = AgentQueueEntry::retry_of(&request, None, carried);
        retry.not_before = (!rerouted).then(|| resumes_at.clone());
        retry.fallback_not_before = fallback_not_before;
        retry.fallback_limited = fallback_limited;
        AgentQueueService::requeue_first(tasks_dir, &retry)
    })?;
    let profile = request.agent.as_deref().map_or_else(|| format!("the {runner} runner"), |agent| format!("@{agent}"));
    let when = match (limit.resets_at, limit.ignored_reset(now)) {
        (_, Some(ignored)) => format!("after the default wait (ignored the named reset {}, more than 7 days away)", ignored.to_rfc3339()),
        (Some(_), None) => "after the reset".to_string(),
        (None, None) => "after the default wait (the provider named no reset time)".to_string(),
    };
    let thread = if same_thread { ", in the same T3 Code thread" } else { "" };
    let note = if rerouted {
        format!(
            "Paused, not failed: {provider}, this job's usage fallback, hit its usage limit ({}). The job runs again in a fresh thread, on {profile}'s usual route once its provider's hold ends or on another usage fallback entry; it keeps off {provider} until {resumes_at}, {when}.",
            limit.line
        )
    } else {
        format!("Paused, not failed: {provider} hit its usage limit ({}). The job runs again on {profile}{thread} at {resumes_at}, {when}.", limit.line)
    };
    Some((note, resumes_at))
}

/// Settle the T3 Code thread whose turn T3 Code paused at a usage limit, so
/// it doesn't resume the turn at the reset. Whether it is settled. It goes
/// to the T3 Code the session ran on: a profile's own `T3CODE_HOME` or
/// command names another server than the global agent table.
fn settle_paused_thread(tasks_dir: &std::path::Path, record: &harnessmux::registry::SessionRecord, profile: &AgentProfileDetail, thread: &str) -> bool {
    session_t3_cli(record, profile).or_else(|| t3_cli(tasks_dir)).is_some_and(|cli| crate::services::t3_thread_api::settle_thread(&cli, thread).is_ok())
}

/// T3's CLI as harnessmux's t3 backend ran it for the session: the job's
/// agent command with its arguments (a profile's `command` and `args` win),
/// the agent table's env with the session's on top, in the session's
/// directory.
fn session_t3_cli(record: &harnessmux::registry::SessionRecord, profile: &AgentProfileDetail) -> Option<T3Cli> {
    let table = crate::services::agent_runner::job_agent_table(&record.agent, profile).ok()?;
    let spec = table.get(&record.agent).ok()?;
    let (program, args) = block_on(spec.launch_command()).ok()?;
    let env = spec.env.iter().chain(&record.profile.env).map(|(key, value)| (key.clone(), value.clone())).collect();
    Some(T3Cli { program, args, env, cwd: record.cwd.clone() })
}

/// Save the job's retry with the status and assignee change the agent
/// recorded during the job (a hand-back) and the ticket's state now. The
/// job records no change after this: one made while it still ends is the
/// ticket's, which the retry's carried change gives way to (DEV-752). When
/// `save` fails the job fails instead and its end applies the recorded
/// change, without a field the ticket changed in meanwhile (DEV-756).
fn save_retry<T, E>(tasks_dir: &std::path::Path, job_id: &str, ticket_id: &str, save: impl FnOnce(Option<CarriedOutcome>) -> Result<T, E>) -> Option<T> {
    let at_close = ticket_state(tasks_dir, ticket_id);
    let carried = crate::services::agent_active_jobs::close_outcome(tasks_dir, job_id)
        .filter(|outcome| !outcome.is_empty())
        .zip(at_close.clone())
        .map(|(outcome, (status_at_pause, assignee_at_pause))| CarriedOutcome { outcome, status_at_pause, assignee_at_pause });
    let saved = save(carried).ok();
    if saved.is_none() {
        crate::services::agent_active_jobs::reopen_outcome(tasks_dir, job_id, |mut outcome| {
            if let (Some((status_at_close, assignee_at_close)), Some((status, assignee))) = (&at_close, ticket_state(tasks_dir, ticket_id)) {
                if status != *status_at_close {
                    outcome.status = None;
                }
                if assignee != *assignee_at_close {
                    outcome.assignee = None;
                }
            }
            Some(outcome)
        });
    }
    saved
}

/// Pause the queue for a job that failed on `reason` and queue its retry
/// first: with `retry_commit` only its commit, in its worktree. The note
/// for the job; `None` when it fails as before: it can't be retried (taken
/// over from another process), the queue can't be paused, or signing
/// failed a job that doesn't commit, which such a pause wouldn't hold. A
/// login pause holds the jobs on the job's provider. Also whether this job
/// opened the pause, rather than joined an open one.
fn pause_queue(job_id: &str, tasks_dir: &std::path::Path, reason: PauseReason, line: &str, retry_commit: bool) -> Option<(String, bool)> {
    let (mut request, fallback_kept_off, ticket_id, worktree, branch, provider, since, main_head) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let state = registry.jobs.get(job_id).filter(|state| reason != PauseReason::Signing || state.scope.commits || state.commit_retry.is_some())?;
        let provider = (reason == PauseReason::Auth).then(|| state.scope.provider.clone());
        // A job on its usage fallback retries on the profile's usual route,
        // in a fresh thread rather than the fallback's (DEV-963).
        let unrouted = state.unrouted_request.clone().map(|request| AgentJobCreateRequest { session: Some(AgentSession::Fresh), ..request });
        Some((
            unrouted.or_else(|| state.request.clone())?,
            (state.fallback_not_before.clone(), state.fallback_limited.clone()),
            state.record.ticket_id.clone(),
            state.record.worktree_path.clone(),
            state.record.worktree_branch.clone(),
            provider,
            checks_since(state),
            state.main_head_at_start.clone(),
        ))
    })?;
    let commit_retry = worktree.filter(|_| retry_commit).map(|worktree_path| CommitRetry {
        job_id: job_id.to_string(),
        worktree_path,
        worktree_branch: branch,
        checks_since: since,
        main_head_at_start: main_head,
    });
    let retry = if commit_retry.is_some() { "retries only its commit (the work stays in its worktree)" } else { "runs again" };
    // A status or assignee the agent set during the job (a hand-back) goes
    // with the retry, which applies it when it ends.
    request.ticket_id = ticket_id;
    let (pause, opened) = save_retry(tasks_dir, job_id, &request.ticket_id, |carried| {
        let mut retry = AgentQueueEntry::retry_of(&request, commit_retry, carried);
        (retry.fallback_not_before, retry.fallback_limited) = fallback_kept_off.clone();
        AgentQueueService::pause(tasks_dir, reason, provider.as_deref(), line, job_id, &retry)
    })?;
    let note = format!(
        "Paused, not failed: {} ({line}). The queue holds {} and tries one again at {}; this job {retry} first. The first of them that completes ends the pause.",
        pause.describe(),
        pause.scope(),
        pause.next_try_at
    );
    Some((note, opened))
}

/// Record the paused job's status and assignee change for its retry, which
/// applies it when it ends like its own (DEV-604). A field the ticket
/// changed in during the pause (the owner set it meanwhile) is left out.
fn carry_outcome(job_id: &str, tasks_dir: &std::path::Path, ticket_id: &str, carried: CarriedOutcome) {
    let Some((status, assignee)) = ticket_state(tasks_dir, ticket_id) else {
        return;
    };
    let mut outcome = crate::api_types::JobOutcome { job_id: job_id.to_string(), ..carried.outcome };
    let mut dropped = Vec::new();
    if outcome.status.is_some() && status != carried.status_at_pause {
        outcome.status = None;
        dropped.push("status");
    }
    if outcome.assignee.is_some() && assignee != carried.assignee_at_pause {
        outcome.assignee = None;
        dropped.push("assignee");
    }
    outcome.cleared.clear();
    let mut notes = Vec::new();
    if !dropped.is_empty() {
        notes.push(format!("The paused job's {} change is dropped: the ticket's changed since the pause.", dropped.join(" and ")));
    }
    if !outcome.is_empty() {
        let fields: Vec<String> = [
            outcome.status.as_ref().map(|status| format!("status {status}")),
            outcome.assignee.as_ref().map(|assignee| if assignee.is_empty() { "no assignee".to_string() } else { format!("assignee {assignee}") }),
        ]
        .into_iter()
        .flatten()
        .collect();
        notes.push(match crate::services::agent_active_jobs::record_outcome(tasks_dir, &outcome) {
            Ok(Some(_)) => format!("Takes over the paused job's change ({}): it applies when this job ends.", fields.join(", ")),
            Ok(None) => format!("The paused job's change ({}) couldn't be taken over: this job ended already.", fields.join(", ")),
            Err(err) => format!("The paused job's change ({}) couldn't be taken over: {err}", fields.join(", ")),
        });
    }
    for note in notes {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        });
    }
}

/// A completed t3 job settles its thread in T3 Code once the end rules moved
/// the ticket on (owner 2026-11-17), so the sidebar keeps only the threads
/// that still need someone. A ticket that waits for a person keeps its thread
/// active, and a settle that can't happen is a job note only (DEV-710).
fn settle_t3_thread(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig) {
    let job = JOB_REGISTRY.lock().ok().and_then(|registry| {
        registry.jobs.get(job_id).map(|state| (state.record.runner.clone(), state.record.agent_profile.clone(), state.record.session_id.clone()))
    });
    // Only a t3 job has a thread, and a job the registry no longer holds has no log to note in.
    let Some((_, agent, session)) = job.filter(|(runner, ..)| runner == AgentRunnerKind::T3.as_str()) else { return };
    let note = |message: String| {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(message.clone()));
        });
    };
    let Some(session) = session else {
        note("The T3 Code thread was not settled: the job has no harnessmux session.".to_string());
        return;
    };
    if let Some(waits) = ticket_waits_for_a_person(tasks_dir, ticket_id) {
        note(format!("The T3 Code thread stays active: {ticket_id} {waits}."));
        return;
    }
    let record = match crate::services::agent_runner::registry().load(&session) {
        Ok(record) => record,
        Err(err) => {
            note(format!("The T3 Code thread was not settled: session {session} can't be read: {err}"));
            return;
        }
    };
    note(match settle_session(&record, agent.as_deref(), config, crate::services::t3_thread_api::t3_limit(SETTLE_TIMEOUT)) {
        Ok(link) => format!("Settled the T3 Code thread {link}"),
        Err(err) => format!("The T3 Code thread was not settled: {err}"),
    });
}

/// Settle the T3 Code thread of the harnessmux session `record`, run by the
/// agent profile `agent`: its link, or why T3 Code refused or did not answer
/// within `limit`.
fn settle_session(record: &harnessmux::SessionRecord, agent: Option<&str>, config: &ResolvedConfig, limit: Duration) -> Result<String, String> {
    let table = match agent.and_then(|name| config.agent_profiles.get(name)) {
        Some(profile) => crate::services::agent_runner::job_agent_table(&record.agent, profile),
        None => crate::services::agent_runner::agent_table(),
    };
    let table = table.map_err(|err| err.to_string())?;
    let spec = table.get(&record.agent).map_err(|err| err.to_string())?;
    // harnessmux's `t3 thread show` and MCP calls have no time limit, and a job's end work waits on them: a candidate
    // for the wait DEV-969 found, though the unsymbolized sample doesn't prove it (DEV-984).
    let settled = crate::services::agent_runner::block_on_within(limit, harnessmux::backend::t3::settle(spec, record));
    settled
        .ok_or_else(|| format!("T3 Code did not answer within {}", crate::services::automation_service::format_duration(limit)))?
        .map_err(|err| err.to_string())
}

/// How long settling one T3 Code thread may take.
pub(super) const SETTLE_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// Why the ticket waits for a person, if it does: it is HelpNeeded, or open
/// and assigned to someone other than an agent profile. A done ticket that
/// keeps its owner as assignee waits for nobody.
fn ticket_waits_for_a_person(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<String> {
    let (status, assignee) = ticket_state(tasks_dir, ticket_id)?;
    if status.eq_ignore_ascii_case("HelpNeeded") {
        return Some("is HelpNeeded".to_string());
    }
    let person = assignee.filter(|assignee| !assignee.trim().is_empty() && !assignee.starts_with('@'))?;
    (ticket_done_state(tasks_dir, ticket_id) != Some(true)).then(|| format!("is {status}, assigned to {person}"))
}

/// How a runner process ended, for a failure's reason.
fn exit_description(exit_code: Option<i32>) -> String {
    match exit_code {
        Some(code) => format!("exited with code {code}"),
        None => "was ended by a signal".to_string(),
    }
}

fn update_job_failure(job_id: &str, ticket_id: &str, message: String, tasks_dir: &std::path::Path) {
    let active = JOB_REGISTRY
        .lock()
        .ok()
        .is_some_and(|registry| registry.jobs.get(job_id).is_some_and(|state| matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running)));
    // A worktree that can't be made on a full disk pauses the queue (DEV-604).
    let pause = active
        .then(|| pause_cause_in([message.as_str()]))
        .flatten()
        .and_then(|(reason, line)| pause_queue(job_id, tasks_dir, reason, &line, false).map(|(note, opened)| (note, opened.then_some(reason))));
    let paused = pause.is_some();
    let (message, opened) = pause.unwrap_or((message, None));
    end_unfinished_job(job_id, ticket_id, &message, paused, opened, tasks_dir);
}

/// Queue a taken-over job whose session can't be resumed to run again
/// first, in a new session (DEV-734), with the status and assignee change it
/// recorded. The job's note; `None` when it can't (no request: a record of
/// an older build).
fn run_again_in_new_session(job_id: &str, tasks_dir: &std::path::Path) -> Option<String> {
    let (mut request, ticket_id) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let state = registry.jobs.get(job_id)?;
        Some((state.request.clone()?, state.record.ticket_id.clone()))
    })?;
    request.ticket_id = ticket_id;
    // `continue` would try the same session again.
    request.session = Some(crate::config::types::AgentSession::Fresh);
    save_retry(tasks_dir, job_id, &request.ticket_id, |carried| {
        AgentQueueService::requeue_first(tasks_dir, &AgentQueueEntry::retry_of(&request, None, carried))
    })?;
    Some("Paused, not failed: the job runs again in a new session, first in the queue.".to_string())
}

/// End a job that didn't finish: failed, or paused when it runs again.
/// A paused job runs its `job_paused` rules, a failed one its `job_failed` rules;
/// `opened` is the queue pause it opened.
fn end_unfinished_job(job_id: &str, ticket_id: &str, message: &str, paused: bool, opened: Option<PauseReason>, tasks_dir: &std::path::Path) {
    let now = time::now_rfc3339();
    let mut failed = false;
    update_job(job_id, |state| {
        if !matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running) {
            return;
        }
        failed = true;
        state.record.status = if paused { AgentJobStatus::Paused } else { AgentJobStatus::Failed };
        state.record.finished_at = Some(now.clone());
        state.record.last_message = Some(message.to_owned());
        state.record.summary = Some(message.to_owned());
        record_and_emit(state, if paused { "agent_job_paused" } else { "agent_job_failed" }, Some(message.to_owned()));
    });
    if !failed {
        return;
    }

    if let Some(record) = job_record(job_id) {
        let _ = AgentLogService::write_status_with_usage(&record.workspace_root, record.agent_logs_dir.as_deref(), job_id, record.log_status());
    }

    let mut registry = JOB_REGISTRY.lock().ok();
    if let Some(ref mut registry) = registry
        && registry.active_by_ticket.get(ticket_id).is_some_and(|id| id == job_id)
    {
        registry.active_by_ticket.remove(ticket_id);
    }
    drop(registry);
    let event = if paused { AutomationEvent::JobPaused } else { AutomationEvent::JobFailed };
    let job_context = job_context_for(job_id).map(|context| AutomationJobContext { pause: opened.map(|reason| reason.as_str().to_string()), ..context });
    apply_job_end_rules(job_id, ticket_id, tasks_dir, event, job_context);
}

/// Runs the rules for the job's end and logs where they moved the ticket,
/// so the agent's summary needn't say it (DEV-469).
fn apply_job_end_rules(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, event: AutomationEvent, job_context: Option<AutomationJobContext>) {
    let before = ticket_state(tasks_dir, ticket_id);
    if let (Some(job), Some((_, assignee))) = (job_context.as_ref(), before.as_ref())
        && crate::services::automation_service::reassigned_during_job(job, assignee.as_deref())
    {
        let to = assignee.as_deref().map_or_else(|| "unassigned".to_string(), |assignee| format!("to {assignee}"));
        update_job(job_id, |state| {
            record_and_emit(
                state,
                "agent_job_progress",
                Some(format!("{ticket_id} was reassigned ({to}) while the job ran: its end rules don't move it again")),
            );
        });
    }
    // The rules' `run` output would reach only this process's stderr: the
    // job's log keeps a note on each (DEV-726).
    let (result, runs) = crate::services::automation_service::with_run_notes(|| AutomationService::apply_job_event(tasks_dir, ticket_id, event, job_context));
    update_job(job_id, |state| {
        for note in &runs {
            record_and_emit(state, "agent_job_progress", Some(note.clone()));
        }
    });
    if let Err(err) = result {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(format!("The end rules for {ticket_id} failed: {err}")));
        });
    }
    if let (Some(before), Some(after)) = (before, ticket_state(tasks_dir, ticket_id))
        && let Some(message) = ticket_move_note(ticket_id, &before, &after)
    {
        update_job(job_id, |state| {
            record_and_emit(state, "agent_job_progress", Some(message.clone()));
        });
    }
}

/// A job's starting assignee as its active-job record keeps it: empty for
/// none, so it survives a takeover (DEV-516).
fn recorded_assignee(assignee_at_start: Option<Option<String>>) -> Option<String> {
    assignee_at_start.map(Option::unwrap_or_default)
}

/// The job runs from now on. Its record is saved before the start is
/// logged, so a process killed from then on leaves the job to the next
/// worker or server, which ends it (DEV-593). The record names no session
/// yet: a takeover must not resume a continued session this job never reached.
fn mark_started(state: &mut AgentJobState, tasks_dir: &std::path::Path, ticket_id: &str, started_at: &str) {
    state.record.status = AgentJobStatus::Running;
    state.record.started_at = Some(started_at.to_string());
    crate::services::agent_active_jobs::register(tasks_dir, &active_record_of(state, ticket_id, started_at, None));
    record_and_emit(state, "agent_job_started", None);
}

/// The record of a job in its setup (DEV-598). Also saved as the job takes
/// its slot on this Mac, so other processes count it from then on (DEV-978).
fn setup_record(registry: &JobRegistry, job_id: &str, ticket_id: &str) -> Option<crate::services::agent_active_jobs::ActiveJob> {
    registry
        .jobs
        .get(job_id)
        .map(|state| crate::services::agent_active_jobs::ActiveJob { in_setup: true, ..active_record_of(state, ticket_id, &time::now_rfc3339(), None) })
}

/// The record other processes see of a job this process runs (DEV-279).
fn active_record_of(state: &AgentJobState, ticket_id: &str, started_at: &str, session_id: Option<String>) -> crate::services::agent_active_jobs::ActiveJob {
    crate::services::agent_active_jobs::ActiveJob {
        job_id: state.record.id.clone(),
        ticket_id: ticket_id.to_string(),
        runner: state.record.runner.clone(),
        agent: state.record.agent_profile.clone(),
        owner_pid: std::process::id(),
        owner_started: crate::services::agent_active_jobs::own_started(),
        child_pid: 0,
        started_at: started_at.to_string(),
        session_id,
        merge: state.record.is_merge_job,
        assignee_at_start: recorded_assignee(state.assignee_at_start.clone()),
        in_setup: false,
        request: state.request.clone(),
        unrouted_request: state.unrouted_request.clone(),
        fallback_not_before: state.fallback_not_before.clone(),
        fallback_limited: state.fallback_limited.clone(),
        host: crate::services::agent_hosts::job_host(&state.record.id),
        provider: Some(state.scope.provider.clone()).filter(|provider| !provider.is_empty()),
        starting_since: None,
    }
}

/// The starting assignee a taken-over job's record kept; see [`recorded_assignee`].
fn restored_assignee(recorded: Option<String>) -> Option<Option<String>> {
    recorded.map(|assignee| Some(assignee).filter(|assignee| !assignee.is_empty()))
}

/// The ticket's status and assignee.
fn ticket_state(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<(String, Option<String>)> {
    TaskService::get(&Storage::new(tasks_dir), ticket_id, None).ok().map(|task| (task.status.to_string(), task.assignee))
}

/// "DEV-1 is now Review, assigned to mallox" when the job's end changed the
/// ticket's status or assignee.
fn ticket_move_note(ticket_id: &str, before: &(String, Option<String>), after: &(String, Option<String>)) -> Option<String> {
    if before == after {
        return None;
    }
    let assignee = after.1.as_deref().map_or_else(|| "unassigned".to_string(), |assignee| format!("assigned to {assignee}"));
    Some(format!("{ticket_id} is now {}, {assignee}", after.0))
}

fn update_job<F>(job_id: &str, mut updater: F)
where
    F: FnMut(&mut AgentJobState),
{
    if let Ok(mut registry) = JOB_REGISTRY.lock()
        && let Some(state) = registry.jobs.get_mut(job_id)
    {
        updater(state);
    }
    flush_event_log();
}

/// Start the waiting jobs that have a free slot, in queue order.
fn process_pending_queue() {
    // From the slot checks until the started jobs' records are saved, no
    // other start takes this Mac's slots, in any process (DEV-978). A queue
    // folder whose lock is busy waits for the next round.
    let dirs: HashSet<std::path::PathBuf> =
        JOB_REGISTRY.lock().map(|registry| registry.pending_queue.iter().map(|pending| pending.tasks_dir.clone()).collect()).unwrap_or_default();
    let locks: Vec<_> = dirs.iter().filter_map(|dir| crate::services::agent_active_jobs::lock_mac_slots(dir).map(|lock| (dir.clone(), lock))).collect();
    let locked: HashSet<&std::path::Path> = locks.iter().map(|(dir, _)| dir.as_path()).collect();
    let mut setups = Vec::new();
    let started: Vec<PendingJob> = {
        let Ok(mut registry) = JOB_REGISTRY.lock() else {
            return;
        };
        let mut started = Vec::new();
        loop {
            let merge_busy = has_dispatched_merge_job(&registry);
            // A config that can't be read keeps the job waiting.
            // Short of memory or disk, the job waits too (a merge job passes
            // the disk gate); the queue watch reads them again every 30 s
            // (DEV-623, DEV-837). The disk gate only reads here: the watch
            // removes idle builds outside this lock. A paused queue holds the
            // jobs in its scope until it ends, but one of them takes its due
            // try when no queue entry waits for it (DEV-604).
            let next =
                registry.pending_queue.iter().enumerate().filter(|(_, pending)| locked.contains(pending.tasks_dir.as_path())).find_map(|(index, pending)| {
                    let pauses = AgentQueueService::pauses(&pending.tasks_dir);
                    let mut profile = pending.profile.clone();
                    if let Some(selection) =
                        t3_default_for_holds(&pending.tasks_dir, &profile, &pauses, pending.config.agent_provider_gate.max_parallel_jobs > 0)
                    {
                        selection.apply(&mut profile);
                    }
                    let scope = JobScope { provider: job_provider(&profile), ..pending.scope.clone() };
                    // A merge that would wait for the machine's check lock
                    // waits; one placed on an agent host below takes the
                    // host's lock instead, unless lotar's own merge runs
                    // checks here first (DEV-1137).
                    let lock_gated = pending.is_merge_job && AgentJobService::merge_takes_check_lock(&pending.tasks_dir, &pending.ticket_id);
                    let lock_waits = || AgentJobService::merge_waits_for_check_lock(&pending.tasks_dir, &pending.ticket_id, false).is_some();
                    if pending.is_merge_job
                        && (merge_busy || (lock_gated && AgentJobService::merge_checks_here_first(&pending.tasks_dir, &pending.ticket_id) && lock_waits()))
                    {
                        return None;
                    }
                    // The provider's slot under the machine's ledger, so another
                    // tasks folder's worker counts it (DEV-987). Taken before the
                    // held try, which holds the ledger while it places the job.
                    // A full provider sends the job to a fallback with a free
                    // slot (DEV-1085).
                    let mut slots = crate::services::provider_gate::ProviderSlots::admit(&pending.tasks_dir, &own_providers(&registry));
                    let choice = registry
                        .jobs
                        .get(&pending.job_id)
                        .and_then(|state| {
                            let kept_off = FallbackKeptOff::of(state.fallback_not_before.as_deref(), &state.fallback_limited);
                            let req = state.request.as_ref().filter(|_| kept_off != FallbackKeptOff::All)?;
                            Some(provider_fallback(
                                &pending.tasks_dir,
                                req,
                                &profile,
                                &scope,
                                &pauses,
                                FallbackWaits { own_wait: None, kept_off },
                                Some(&slots),
                            ))
                        })
                        .unwrap_or_default();
                    let fallback = choice.entry.map(|entry| (choice.why.unwrap_or_default(), entry));
                    let scope = fallback
                        .as_ref()
                        .map_or_else(|| scope.clone(), |(_, fallback)| JobScope { provider: fallback_provider(&profile, fallback), ..scope.clone() });
                    // A provider full on the Mac leaves the profile's agent
                    // host, whose jobs count against its `max_jobs` (DEV-1101).
                    let provider_free = slots.reserve(&pending.tasks_dir, &pending.ticket_id, &scope.provider);
                    drop(slots);
                    // A Mac held by memory or CPU starts the job only on its
                    // profile's agent host; a held disk keeps it waiting (DEV-978).
                    let place = || {
                        let placed = if mac_held(&pending.tasks_dir, pending.is_merge_job) {
                            host_takes_held(&pending.tasks_dir, pending.is_merge_job)
                                && host_while_held(&pending.tasks_dir, &pending.ticket_id, pending.agent.as_deref(), &pending.job_id)
                        } else if !provider_free {
                            host_while_held(&pending.tasks_dir, &pending.ticket_id, pending.agent.as_deref(), &pending.job_id)
                        } else {
                            matches!(host_or_wait(&registry, &pending.tasks_dir, &pending.ticket_id, pending.agent.as_deref(), &pending.job_id), Ok(None))
                        };
                        // On this Mac, a merge waits for its check lock.
                        placed && !(lock_gated && crate::services::agent_hosts::job_host(&pending.job_id).is_none() && lock_waits())
                    };
                    let starts = if pauses.iter().any(|pause| pause.holds(&scope)) {
                        AgentQueueService::take_held_try(
                            &pending.tasks_dir,
                            &pending.ticket_id,
                            &scope,
                            |ticket| registry.active_by_ticket.contains_key(ticket) && !registry.pending_queue.iter().any(|queued| queued.ticket_id == ticket),
                            place,
                        )
                    } else {
                        place()
                    };
                    if !starts || crate::services::agent_hosts::job_host(&pending.job_id).is_some() {
                        crate::services::provider_gate::release(&pending.tasks_dir, &pending.ticket_id, None);
                    }
                    starts.then_some((index, fallback, scope, profile))
                });
            let Some((mut pending, fallback, scope, profile)) =
                next.and_then(|(index, fallback, scope, profile)| Some((registry.pending_queue.remove(index)?, fallback, scope, profile)))
            else {
                break;
            };
            pending.profile = profile;
            if let Some((why, fallback)) = fallback {
                if let Some(state) = registry.jobs.get_mut(&pending.job_id) {
                    if state.unrouted_request.is_none() {
                        state.unrouted_request = state.request.clone();
                    }
                    state.fallback_note = Some(usage_fallback_note(pending.agent.as_deref(), &fallback, &why));
                    if let Some(req) = state.request.as_mut() {
                        AgentJobService::apply_fallback_request(req, &fallback);
                    }
                }
                pending.profile.provider = Some(fallback.provider);
                pending.profile.model = Some(fallback.model);
                pending.profile.session = Some(crate::config::types::AgentSession::Fresh);
                switch_headless_runner(&mut pending.profile);
                if let Ok(kind) = pending.profile.runner.parse::<AgentRunnerKind>() {
                    pending.runner_kind = kind;
                }
            }
            if let Some(state) = registry.jobs.get_mut(&pending.job_id) {
                state.record.runner = pending.runner_kind.as_str().to_string();
                state.record.model = pending.profile.model.clone();
                state.scope = scope;
            }
            crate::services::agent_active_jobs::unregister_queued(&pending.tasks_dir, &pending.job_id);
            registry.running_count += 1;
            setups.extend(setup_record(&registry, &pending.job_id, &pending.ticket_id).map(|record| (pending.tasks_dir.clone(), record)));
            started.push(pending);
        }
        started
    };
    for (tasks_dir, record) in &setups {
        crate::services::agent_active_jobs::register(tasks_dir, record);
    }
    drop(locks);

    // Start the jobs outside the lock
    for pending in started {
        thread::spawn(move || {
            let (prompt, user_prompt) = pending.current_prompt();
            run_job(pending.job_id, pending.runner_kind, pending.profile, pending.tasks_dir, pending.ticket_id, prompt, user_prompt, pending.config);
        });
    }
}

/// Whether a job commits, so a signing pause holds it: it runs in an agent
/// worktree, and its agent may write there.
fn job_commits_with(config: &ResolvedConfig, profile: &AgentProfileDetail) -> bool {
    let read_only = profile.permissions == Some(crate::config::types::AgentPermissions::ReadOnly);
    config.agent_worktree.enabled && !read_only
}

/// The provider a login pause names for a job: its profile's, else its
/// runner, the one that signs in (DEV-835). T3 Code's `claudeAgent` signs
/// in with Claude Code's login, so it is `claude`, as the runner is.
fn job_provider(profile: &AgentProfileDetail) -> String {
    let provider = canonical_provider(profile.provider.as_deref().unwrap_or(&profile.runner));
    if (provider == "antigravity" || provider == "agy") && crate::services::provider_usage::is_antigravity_3p_model(profile.model.as_deref()) {
        "antigravity-3p".to_string()
    } else if provider == "agy" {
        "antigravity".to_string()
    } else {
        provider.to_string()
    }
}

/// The quota function a job is classified under (DEV-1010): its request's,
/// kept from when it was queued or started, else its profile's.
fn job_function(req: Option<&AgentJobCreateRequest>, profile: &AgentProfileDetail) -> Option<String> {
    use crate::services::agent_queue_service::quota_function_of;
    quota_function_of(req.and_then(|req| req.quota_function.as_deref())).or_else(|| quota_function_of(profile.quota_function.as_deref()))
}

/// The quota function of the profile `req` runs on, read when its entry is
/// queued (DEV-1010); `None` when the profile names none or can't be read.
pub(crate) fn profile_quota_function(tasks_dir: &std::path::Path, req: &AgentJobCreateRequest) -> Option<String> {
    let project = crate::storage::TaskId::parse(req.ticket_id.trim()).ok().map(|id| id.project);
    let config = crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?;
    job_function(Some(req), &resolve_profile(&config, req).ok()?)
}

pub(super) fn canonical_provider(provider: &str) -> &str {
    if provider == "claudeAgent" { "claude" } else { provider }
}

/// How long a review waits for its own provider's usage hold before it
/// runs on its profile's usage fallback: a shorter hold keeps the review on
/// the model it was meant for (DEV-986).
const REVIEW_FALLBACK_AFTER: SignedDuration = SignedDuration::from_hours(24);

/// The usage fallback entry a job moves to, and why (DEV-1085).
#[derive(Debug, Default)]
pub(super) struct FallbackChoice {
    pub entry: Option<crate::config::types::AgentUsageFallback>,
    /// Why the job leaves its provider, and the entries skipped before
    /// `entry`.
    pub why: Option<String>,
    /// The entries that can't take the job, each with why.
    pub skipped: Vec<String>,
}

/// What keeps a job off its provider or a usage fallback entry besides
/// holds and slots.
#[derive(Debug, Default, Clone, Copy)]
struct FallbackWaits<'a> {
    /// The usage-limit reset the job's queue entry waits for.
    own_wait: Option<Timestamp>,
    /// The fallback providers whose usage limits the job hit (DEV-1092).
    kept_off: FallbackKeptOff<'a>,
}

/// The provider a job on the usage fallback `entry` runs on, as the gate
/// counts it.
fn fallback_provider(profile: &AgentProfileDetail, entry: &crate::config::types::AgentUsageFallback) -> String {
    job_provider(&AgentProfileDetail {
        runner: profile.runner.clone(),
        provider: Some(entry.provider.clone()),
        model: Some(entry.model.clone()),
        ..AgentProfileDetail::default()
    })
}

/// The first of the profile's usage fallback entries that can take the job
/// when its provider can't (DEV-986, DEV-1085): that provider is held, by a
/// usage hold or `waits.own_wait` (the usage-limit reset its queue entry waits
/// for), or has no free `slots` slot. An entry is skipped when it is the
/// job's own provider, `waits.kept_off` (the job's run on it hit its usage limit,
/// DEV-1092), a usage or login hold holds its provider (its hold of the
/// job's quota function too, DEV-1010), or that provider has no free slot.
/// A review moves off a hold only when it ends more than a day from
/// now; off a full provider at once.
fn provider_fallback(
    tasks_dir: &std::path::Path,
    req: &AgentJobCreateRequest,
    profile: &AgentProfileDetail,
    scope: &JobScope,
    pauses: &[QueuePause],
    waits: FallbackWaits<'_>,
    slots: Option<&crate::services::provider_gate::ProviderSlots>,
) -> FallbackChoice {
    let FallbackWaits { own_wait, kept_off } = waits;
    let Some(fallbacks) = profile.usage_fallback.as_ref() else {
        return FallbackChoice::default();
    };
    if scope.provider == "t3" || non_blank(req.provider.as_deref()).is_some() {
        return FallbackChoice::default();
    }
    let held_until = pauses
        .iter()
        .filter(|pause| pause.reason == PauseReason::Usage && pause.holds(scope))
        .map(|pause| time::parse_rfc3339(&pause.next_try_at).unwrap_or(Timestamp::MAX))
        .chain(own_wait)
        .max();
    let full = slots.and_then(|slots| slots.full(&scope.provider));
    let why = match (held_until, &full) {
        (Some(until), _) => {
            // If the ticket cannot be read, its stage cannot authorize fallback.
            let Ok(task) = TaskService::get(&Storage::new(tasks_dir), &req.ticket_id, None) else {
                return FallbackChoice::default();
            };
            let review = review_stage_or_profile(task.status.as_str(), req.agent.as_deref());
            if review && until.duration_since(Timestamp::now()) <= REVIEW_FALLBACK_AFTER {
                return FallbackChoice::default();
            }
            if until == Timestamp::MAX { format!("{} is held", scope.provider) } else { format!("{} is held until {}", scope.provider, until.to_rfc3339()) }
        }
        (None, Some(full)) => format!("{} has {full}", scope.provider),
        (None, None) => return FallbackChoice::default(),
    };
    let mut skipped = Vec::new();
    for entry in fallbacks.entries() {
        // The fallback must pass the gate for its destination.
        let target = JobScope { provider: fallback_provider(profile, entry), ..scope.clone() };
        let name = format!("{} ({})", entry.provider, entry.model);
        let blocked = if target.provider == scope.provider {
            Some("the profile's own provider".to_string())
        } else if let Some(until) = kept_off.until(&target.provider) {
            Some(format!("hit its usage limit, kept off until {until}"))
        } else if let Some(pause) = pauses.iter().find(|pause| matches!(pause.reason, PauseReason::Usage | PauseReason::Auth) && pause.holds(&target)) {
            Some(if pause.reason == PauseReason::Auth { "held for a login".to_string() } else { format!("held until {}", pause.next_try_at) })
        } else {
            slots.and_then(|slots| slots.full(&target.provider)).map(|full| format!("has {full}"))
        };
        match blocked {
            Some(blocked) => skipped.push(format!("{name} {blocked}")),
            None => {
                let why = if skipped.is_empty() { why } else { format!("{why}; skipped {}", skipped.join(", ")) };
                return FallbackChoice { entry: Some(entry.clone()), why: Some(why), skipped };
            }
        }
    }
    FallbackChoice { entry: None, why: None, skipped }
}

/// The usage fallback entries that can't take the job waiting in this
/// process's queue, each with why, as its dispatch reads them (DEV-1091).
fn skipped_fallbacks(registry: &JobRegistry, job_id: &str, pauses: &[QueuePause]) -> Vec<String> {
    let Some((pending, state)) = registry.pending_queue.iter().find(|pending| pending.job_id == job_id).zip(registry.jobs.get(job_id)) else {
        return Vec::new();
    };
    let kept_off = FallbackKeptOff::of(state.fallback_not_before.as_deref(), &state.fallback_limited);
    let Some(req) = state.request.as_ref().filter(|_| kept_off != FallbackKeptOff::All) else {
        return Vec::new();
    };
    let mut profile = pending.profile.clone();
    if let Some(selection) = t3_default_for_holds(&pending.tasks_dir, &profile, pauses, pending.config.agent_provider_gate.max_parallel_jobs > 0) {
        selection.apply(&mut profile);
    }
    let scope = JobScope { provider: job_provider(&profile), ..pending.scope.clone() };
    let slots = crate::services::provider_gate::ProviderSlots::read(&pending.tasks_dir, &own_providers(registry));
    provider_fallback(&pending.tasks_dir, req, &profile, &scope, pauses, FallbackWaits { own_wait: None, kept_off }, Some(&slots)).skipped
}

/// The job log's note when the queue moved the job to its profile's usage
/// fallback, and `why`.
fn usage_fallback_note(agent: Option<&str>, fallback: &crate::config::types::AgentUsageFallback, why: &str) -> String {
    let profile = agent.map_or_else(|| "its profile".to_string(), |agent| format!("@{agent}"));
    format!("Runs on {profile}'s usage fallback, {} with {}, in a fresh session with the ticket's handoff: {why}.", fallback.provider, fallback.model)
}

fn is_review_job(tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>) -> bool {
    let task = TaskService::get(&Storage::new(tasks_dir), ticket_id, None).ok();
    review_stage_or_profile(task.as_ref().map_or("", |task| task.status.as_str()), agent)
}

fn review_stage_or_profile(stage: &str, agent: Option<&str>) -> bool {
    stage.eq_ignore_ascii_case("review") || stage.eq_ignore_ascii_case("reviewing") || agent.is_some_and(|name| name.to_ascii_lowercase().contains("review"))
}

/// T3 Code's default provider and model for a T3 job that names none,
/// while a usage hold or `agent.provider_gate.max_parallel_jobs`
/// (`gate_limited`, DEV-987) needs the provider it would run on.
fn t3_default_for_holds(
    tasks_dir: &std::path::Path,
    profile: &AgentProfileDetail,
    pauses: &[QueuePause],
    gate_limited: bool,
) -> Option<super::t3_thread_api::ModelSelection> {
    if profile.runner.parse::<AgentRunnerKind>() != Ok(AgentRunnerKind::T3)
        || profile.provider.is_some()
        || !(gate_limited || pauses.iter().any(|pause| pause.reason == PauseReason::Usage))
    {
        return None;
    }
    let table = crate::services::agent_runner::job_agent_table("t3", profile).ok()?;
    let spec = table.get("t3").ok()?;
    let (program, args) = block_on(spec.launch_command()).ok()?;
    let env = spec.env.iter().chain(&profile.env).map(|(key, value)| (key.clone(), value.clone())).collect();
    let project = crate::services::agent_runner::session_project(tasks_dir);
    let cli = T3Cli { program, args, env, cwd: project.clone() };
    super::t3_thread_api::project_default(&cli, &project).ok()
}

/// The registry's running jobs (slot key, provider) on this Mac: not those
/// it queues or runs on an agent host.
fn own_providers(registry: &JobRegistry) -> Vec<crate::services::provider_gate::OwnJob> {
    registry
        .active_by_ticket
        .values()
        .filter(|job| !registry.pending_queue.iter().any(|pending| &pending.job_id == *job))
        .filter(|job| crate::services::agent_hosts::job_host(job).is_none())
        .filter_map(|job| {
            let state = registry.jobs.get(job)?;
            Some((crate::services::provider_gate::slot_key(&state.record.tasks_dir, &state.record.ticket_id), state.scope.provider.clone()))
        })
        .collect()
}

/// The provider an older job record ran on, which it didn't save (DEV-987):
/// its request's, else its profile's in its tasks folder, else its model's
/// maker, else its runner.
pub(crate) fn recorded_provider(tasks_dir: Option<&std::path::Path>, job: &crate::services::agent_active_jobs::ActiveJob) -> String {
    let req = job.request.as_ref();
    if let Some(provider) = req.and_then(|req| non_blank(req.provider.as_deref())) {
        return canonical_provider(&provider).to_string();
    }
    let profile = tasks_dir.zip(req).and_then(|(tasks_dir, req)| {
        let project = crate::storage::TaskId::parse(req.ticket_id.trim()).ok().map(|id| id.project);
        let config = crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?;
        let req = AgentJobCreateRequest { agent: req.agent.clone().or_else(|| job.agent.clone()), ..req.clone() };
        resolve_profile(&config, &req).ok()
    });
    if let Some(provider) = profile.as_ref().and_then(|profile| non_blank(profile.provider.as_deref())) {
        return canonical_provider(&provider).to_string();
    }
    let model = req.and_then(|req| non_blank(req.model.as_deref())).or_else(|| profile.as_ref().and_then(|profile| non_blank(profile.model.as_deref())));
    if let Some(maker) = model.as_deref().and_then(model_maker) {
        return maker.to_string();
    }
    canonical_provider(&job.runner).to_string()
}

/// The provider whose model this is, by its name.
fn model_maker(model: &str) -> Option<&'static str> {
    let model = model.to_ascii_lowercase();
    if model.starts_with("gpt") || model.contains("codex") {
        Some("codex")
    } else if ["claude", "opus", "sonnet", "haiku", "fable"].iter().any(|name| model.contains(name)) {
        Some("claude")
    } else {
        None
    }
}

/// Why a job for the ticket waits under `agent.worktree.max_parallel_jobs`:
/// the queue worker's rule, with the jobs that hold this process's slots.
fn slot_wait_reason(registry: &JobRegistry, tasks_dir: &std::path::Path, ticket_id: &str) -> LoTaRResult<Option<String>> {
    crate::services::agent_queue_service::AgentQueueService::slot_wait_reason(tasks_dir, ticket_id, slot_jobs(registry))
}

/// [`slot_wait_reason`], but a job the Mac has no slot for runs on its
/// profile's agent host when that has room (DEV-901): `None`, and the job
/// holds a slot there. Else why it waits, with why not on the host.
fn host_or_wait(registry: &JobRegistry, tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>, job_id: &str) -> LoTaRResult<Option<String>> {
    let Some(reason) = slot_wait_reason(registry, tasks_dir, ticket_id)? else {
        return Ok(None);
    };
    Ok(host_or(tasks_dir, ticket_id, agent, job_id, reason))
}

/// The Mac can't take the job for `reason`: it runs on its profile's agent
/// host when that has room, `None`, and holds a slot there; else `reason`,
/// with why not on the host.
fn host_or(tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>, job_id: &str, reason: String) -> Option<String> {
    match place_on_host(tasks_dir, ticket_id, agent, &HashMap::new(), true) {
        Some(Ok(placement)) => {
            crate::services::agent_hosts::assign(job_id, placement);
            None
        }
        Some(Err(why)) => Some(format!("{reason}; {why}")),
        None => Some(reason),
    }
}

/// Whether this Mac takes no new job now: short of memory or CPU (DEV-623,
/// DEV-978), or of disk (DEV-837), which a merge job passes: a merged
/// ticket's worktree goes, which frees disk.
fn mac_held(tasks_dir: &std::path::Path, is_merge_job: bool) -> bool {
    crate::services::memory_gate::check(tasks_dir).is_some() || (!is_merge_job && crate::services::disk_gate::check(tasks_dir).is_some())
}

/// Whether a job this Mac holds back may go to its agent host: memory or
/// CPU hold it, not disk (DEV-978). A hosted job sets up its worktree here
/// first, which a full disk would fail; a merge job passes the disk gate.
fn host_takes_held(tasks_dir: &std::path::Path, is_merge_job: bool) -> bool {
    crate::services::memory_gate::check(tasks_dir).is_some() && (is_merge_job || crate::services::disk_gate::check(tasks_dir).is_none())
}

/// While the Mac is held (DEV-978) or the job's provider is full on it
/// (DEV-1101), the job runs on its profile's agent host when that has room:
/// `true`, and the job holds a slot there.
fn host_while_held(tasks_dir: &std::path::Path, ticket_id: &str, agent: Option<&str>, job_id: &str) -> bool {
    match place_on_host(tasks_dir, ticket_id, agent, &HashMap::new(), true) {
        Some(Ok(placement)) => {
            crate::services::agent_hosts::assign(job_id, placement);
            true
        }
        _ => false,
    }
}

/// Where a job of `agent` on the ticket may run now the Mac is full or
/// held (see [`crate::services::agent_hosts::place`]); `taken` holds the
/// placements a queue pass made so far.
pub(crate) fn place_on_host(
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    agent: Option<&str>,
    taken: &HashMap<String, usize>,
    may_wake: bool,
) -> Option<Result<crate::services::agent_hosts::Placement, String>> {
    crate::services::agent_hosts::place(tasks_dir, ticket_id, agent, taken, || saved_jobs(tasks_dir), host_check, may_wake)
}

/// What a host needs to take a job of the profile: this Mac's T3 Code for a
/// `t3` thread (DEV-901), the programs of a `claude`/`codex` agent run there
/// over ssh (DEV-911). Else what is missing for it (DEV-931).
fn host_check(profile: &AgentProfileDetail) -> Result<crate::services::agent_hosts::Check, String> {
    let kind: AgentRunnerKind = profile.runner.parse().map_err(|_| format!("lotar has no runner {}", profile.runner))?;
    if kind == AgentRunnerKind::T3 {
        return local_t3().map(crate::services::agent_hosts::Check::T3).ok_or_else(|| "no t3 CLI on this Mac to compare versions with".to_string());
    }
    let agent = harness_agent(kind).ok_or_else(|| format!("a {} job doesn't run on an agent host", profile.runner))?;
    let table = crate::services::agent_runner::job_agent_table(agent, profile).map_err(|err| format!("no {agent} agent command to run there: {err}"))?;
    let spec = table.get(agent).map_err(|err| format!("no {agent} agent command to run there: {err}"))?;
    Ok(crate::services::agent_hosts::Check::Programs(hosted::remote_programs(spec)))
}

/// The jobs (ticket, job id) that hold one of this process's slots: those
/// dispatched or still running, not those waiting in its queue.
fn slot_jobs(registry: &JobRegistry) -> Vec<(String, String)> {
    let waiting: HashSet<&str> = registry.pending_queue.iter().map(|pending| pending.job_id.as_str()).collect();
    let mut jobs: HashSet<(String, String)> =
        registry.active_by_ticket.iter().filter(|(_, job)| !waiting.contains(job.as_str())).map(|(ticket, job)| (ticket.clone(), job.clone())).collect();
    jobs.extend(registry.jobs.iter().filter(|(_, state)| state.worker_running).map(|(job, state)| (state.record.ticket_id.clone(), job.clone())));
    jobs.into_iter().collect()
}

static QUEUE_WATCHED: AtomicBool = AtomicBool::new(false);
const QUEUE_WATCH_INTERVAL: Duration = Duration::from_millis(500);

/// A job of another process frees a slot without telling this one: while
/// jobs wait in this process's queue, look for a free slot (DEV-646).
fn watch_pending_queue() {
    if QUEUE_WATCHED.swap(true, Ordering::SeqCst) {
        return;
    }
    let waiting = || JOB_REGISTRY.lock().is_ok_and(|registry| !registry.pending_queue.is_empty());
    thread::spawn(move || {
        loop {
            thread::sleep(QUEUE_WATCH_INTERVAL);
            // Idle builds go before the disk gate holds, outside the lock (DEV-837).
            let disk_gated: HashSet<std::path::PathBuf> = JOB_REGISTRY
                .lock()
                .map(|registry| registry.pending_queue.iter().filter(|pending| !pending.is_merge_job).map(|pending| pending.tasks_dir.clone()).collect())
                .unwrap_or_default();
            for tasks_dir in disk_gated {
                crate::services::disk_gate::clean(&tasks_dir);
            }
            process_pending_queue();
            if waiting() {
                continue;
            }
            QUEUE_WATCHED.store(false, Ordering::SeqCst);
            // A job queued meanwhile found the watch still running.
            if !waiting() || QUEUE_WATCHED.swap(true, Ordering::SeqCst) {
                return;
            }
        }
    });
}

/// A merge job holds the merge slot from its dispatch on, also while it
/// still sets up its worktree (status queued), except while it waits for
/// its CI run (DEV-1079).
fn has_dispatched_merge_job(registry: &JobRegistry) -> bool {
    registry.jobs.iter().any(|(id, state)| holds_merge_slot(state) && !registry.pending_queue.iter().any(|pending| &pending.job_id == id))
}

fn has_active_merge_job(registry: &JobRegistry) -> bool {
    registry.jobs.values().any(holds_merge_slot)
}

/// A queued or running merge job, unless it waits for its CI run.
fn holds_merge_slot(state: &AgentJobState) -> bool {
    state.record.is_merge_job && !state.waits_on_ci && matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running)
}

/// The merge job `job_id` waits for its CI run: it frees the merge slot for
/// the next merge (DEV-1079).
pub(super) fn free_merge_slot(job_id: &str) {
    update_job(job_id, |state| state.waits_on_ci = true);
    process_pending_queue();
}

/// The merge job `job_id` takes the merge slot back after its CI run, so
/// merges land one at a time: `false` while another merge job holds it.
pub(super) fn take_merge_slot_back(job_id: &str) -> bool {
    let Ok(mut registry) = JOB_REGISTRY.lock() else {
        return true;
    };
    // Its own job doesn't count: it waits on CI.
    if has_dispatched_merge_job(&registry) {
        return false;
    }
    if let Some(state) = registry.jobs.get_mut(job_id) {
        state.waits_on_ci = false;
    }
    true
}

/// A job of profile `merge`, or one without a profile on a ticket in
/// `Merging`. Another profile's job stays its own kind on a Merging ticket:
/// a merge's `job_failed` retry assigns `@fix` and leaves the status
/// (DEV-886), and a review can run after the ticket moved on (DEV-566).
fn is_merge_job_candidate(task: &crate::api_types::TaskDTO, agent_profile: Option<&str>) -> bool {
    match agent_profile.map(str::trim).filter(|profile| !profile.is_empty()) {
        Some(profile) => is_merge_profile(Some(profile)),
        None => task.status.as_str().eq_ignore_ascii_case("Merging"),
    }
}

impl AgentJobService {
    /// Whether a queued job for the ticket would start as a merge job: its
    /// profile is `merge` or its ticket is in Merging.
    pub fn starts_as_merge_job(tasks_dir: &std::path::Path, ticket_id: &str, agent_profile: Option<&str>) -> bool {
        // Another profile's job is its own kind: no ticket to read (the queue worker asks each round).
        if agent_profile.is_some_and(|profile| !profile.trim().is_empty()) {
            return is_merge_profile(agent_profile);
        }
        Storage::try_open(tasks_dir)
            .and_then(|storage| TaskService::get(&storage, ticket_id, None).ok())
            .is_some_and(|task| is_merge_job_candidate(&task, None))
    }

    /// Whether a merge job of `ticket_id` waits for the machine's check lock
    /// before it starts: not where its project's `agent.merge.ci` runs the
    /// checks on GitHub Actions (DEV-1079), so several merges check at once.
    /// A local check in its round still takes the lock inside the job.
    pub fn merge_takes_check_lock(tasks_dir: &std::path::Path, ticket_id: &str) -> bool {
        merge_agent_takes_check_lock(merge_settings(tasks_dir, ticket_id).as_ref())
    }

    /// Whether a merge job of the ticket waits for this Mac's check lock
    /// also when its agent runs on an agent host: lotar's own merge runs
    /// its checks here first (DEV-1137, see [`lotar_merge_checks_here`]).
    pub fn merge_checks_here_first(tasks_dir: &std::path::Path, ticket_id: &str) -> bool {
        lotar_merge_checks_here(merge_settings(tasks_dir, ticket_id).as_ref())
    }

    /// Run `command` under `cores` of the machine's check lock (unset: all
    /// of it; `lotar agent check-lock`, DEV-1077, DEV-1078): wait in line
    /// for it, run the command with `LOTAR_CHECK_LOCK_HELD=1` and free the
    /// lock when it ends. The wait goes to stderr. The command's exit code,
    /// or why it couldn't start.
    pub fn run_in_check_lock(command: &[String], cores: Option<usize>) -> Result<i32, String> {
        check_lock::run_command(command, cores, |line| eprintln!("{line}"))
    }

    /// Why a merge job of `tasks_dir` that started now would wait for the
    /// machine's check lock (DEV-1076), `None` when it would take it at
    /// once. Its entry waits in the queue meanwhile, holding no slot. A
    /// merge job of the tasks folder that runs on this Mac goes first, as
    /// it takes the lock between its rebase and its checks; then the lock's
    /// holder and its line (DEV-1053). `named` asks the holder its name.
    /// A merge whose checks run on GitHub Actions doesn't ask: see
    /// [`Self::merge_takes_check_lock`].
    pub fn merge_waits_for_check_lock(tasks_dir: &std::path::Path, ticket_id: &str, named: bool) -> Option<String> {
        if let Some(job) = crate::services::agent_active_jobs::list(tasks_dir).into_iter().find(|job| takes_over_as_merge_job(job) && job.host.is_none()) {
            return Some(format!("waiting for the merge job {} of {} to end: one merge at a time takes the machine's check lock", job.job_id, job.ticket_id));
        }
        let cores = merge_settings(tasks_dir, ticket_id).and_then(|merge| merge.check_cores);
        check_lock::taken_by(cores, named).map(|taken| format!("waiting for the machine's check lock, {taken}"))
    }
}

/// Why lotar starts no agent job on `task`, whatever the automation rules
/// say (DEV-1060): an Epic groups child tickets; it is planned, not worked.
pub(crate) fn epic_refuses_job(task: &crate::api_types::TaskDTO) -> Option<String> {
    task.task_type.is_epic().then(|| format!("{} is an Epic: it groups child tickets, and lotar starts no agent job for it.", task.id))
}

/// The tag a blocking review sets; a rework removes it.
const REVIEW_BLOCKED_TAG: &str = "review-blocked";

/// Why a merge job (profile `merge`, or no profile on a ticket in `Merging`) can't start
/// (DEV-566): its ticket carries a blocking review that no rework has
/// answered yet.
pub(crate) fn review_blocks_merge(task: &crate::api_types::TaskDTO, agent_profile: Option<&str>) -> Option<String> {
    let blocked = is_merge_job_candidate(task, agent_profile) && task.tags.iter().any(|tag| tag.trim().eq_ignore_ascii_case(REVIEW_BLOCKED_TAG));
    let job = agent_profile.map(|profile| format!("@{}", profile.trim().trim_start_matches('@'))).unwrap_or_else(|| "merge".to_string());
    blocked.then(|| format!("The {job} job didn't start: {} carries tag {REVIEW_BLOCKED_TAG}, and no rework has removed it.", task.id))
}

fn is_merge_profile(agent_profile: Option<&str>) -> bool {
    agent_profile.is_some_and(|profile| profile.trim().eq_ignore_ascii_case("merge"))
}

/// A taken-over job is a merge job when it started as one (DEV-544): the
/// ticket's status now may be the next phase's. A record of an older build
/// has only its profile to tell.
fn takes_over_as_merge_job(job: &crate::services::agent_active_jobs::ActiveJob) -> bool {
    job.merge || is_merge_profile(job.agent.as_deref())
}

/// The branch a taken-over job works on: its log's, else for a merge job
/// the ticket's. lotar's own merge writes the log before the worktree is
/// known, and a merge job without a branch would end Done unmerged (DEV-793).
fn takeover_branch(
    header: Option<&crate::services::agent_log_service::JobLogHeader>,
    is_merge_job: bool,
    ticket_id: &str,
    config: &ResolvedConfig,
) -> Option<String> {
    header
        .and_then(|header| header.worktree_branch.clone())
        .or_else(|| is_merge_job.then(|| build_worktree_branch(&config.agent_worktree.branch_prefix, &sanitize_worktree_token(ticket_id))))
}

fn should_stop_job(job_id: &str) -> bool {
    if let Ok(registry) = JOB_REGISTRY.lock()
        && let Some(state) = registry.jobs.get(job_id)
    {
        return state.record.status == AgentJobStatus::Cancelled;
    }
    false
}

fn push_event(state: &mut AgentJobState, kind: &str, message: Option<String>) -> AgentJobEvent {
    push_entry(state, AgentJobEvent { kind: kind.to_string(), message, ..AgentJobEvent::default() })
}

/// [`push_event`] with an entry's tool call (DEV-766) or plan (DEV-774); its sequence and time are set here.
fn push_entry(state: &mut AgentJobState, event: AgentJobEvent) -> AgentJobEvent {
    let at = time::now_rfc3339();
    state.next_sequence = state.next_sequence.saturating_add(1);
    let event = AgentJobEvent { sequence: state.next_sequence, at: at.clone(), ..event };
    state.events.push(event.clone());
    if state.events.len() > EVENT_LOG_LIMIT {
        let start = state.events.len().saturating_sub(EVENT_LOG_LIMIT);
        state.events = state.events[start..].to_vec();
    }

    // Also append to persistent log file (if logging is enabled), once the
    // caller has released the registry: see `flush_event_log`.
    if let Ok(mut queue) = EVENT_LOG_QUEUE.lock() {
        queue.push_back(QueuedLogEvent {
            workspace_root: state.record.workspace_root.clone(),
            logs_dir: state.record.agent_logs_dir.clone(),
            job_id: state.record.id.clone(),
            entry: crate::services::agent_log_service::JobLogEntry {
                kind: event.kind.clone(),
                at: event.at.clone(),
                message: event.message.clone(),
                sequence: Some(event.sequence),
                tool: event.tool.clone(),
                plan: event.plan.clone(),
                transcript: event.transcript.clone(),
            },
        });
    }
    event
}

/// Write the event log lines `push_event` queued. Call it after releasing
/// `JOB_REGISTRY`; the lines are written by the time it returns.
fn flush_event_log() {
    let Ok(_writer) = EVENT_LOG_WRITER.lock() else {
        return;
    };
    loop {
        let Some(entry) = EVENT_LOG_QUEUE.lock().ok().and_then(|mut queue| queue.pop_front()) else {
            return;
        };
        let _ = AgentLogService::append_event(&entry.workspace_root, entry.logs_dir.as_deref(), &entry.job_id, entry.entry);
    }
}

fn emit_job_event(event: &AgentJobEvent, record: &AgentJobRecord) {
    crate::api_events::emit(&crate::api_events::ApiEvent { kind: event.kind.clone(), data: job_event_payload(&record.to_dto(), event) });
}

/// What an `agent_job_*` event carries: the job as it is now and the event.
fn job_event_payload(job: &AgentJob, event: &AgentJobEvent) -> serde_json::Value {
    json!({
        "id": job.id,
        "ticket_id": job.ticket_id,
        "project": job.project,
        "runner": job.runner,
        "agent": job.agent,
        "status": job.status,
        "created_at": job.created_at,
        "started_at": job.started_at,
        "finished_at": job.finished_at,
        "exit_code": job.exit_code,
        "sequence": event.sequence,
        "at": event.at,
        "message": event.message,
        "tool": event.tool,
        "plan": event.plan,
        "transcript": event.transcript,
        "worktree_path": job.worktree_path,
        "worktree_branch": job.worktree_branch,
        "model": job.model,
        "effort": job.effort,
        "usage": job.usage,
        "question": job.question,
    })
}

/// Finished jobs stay in memory for a day (status, events for the UI) and
/// at most `MAX_FINISHED_JOBS` of them, so a long-running server doesn't
/// grow without bound (DEV-279). Their logs stay on disk.
const MAX_FINISHED_JOBS: usize = 500;

fn prune_finished_jobs(registry: &mut JobRegistry) {
    let cutoff = Timestamp::now() - SignedDuration::from_hours(24);
    let finished_at = |state: &AgentJobState| state.record.finished_at.as_deref().and_then(|at| time::parse_rfc3339(at).ok());
    let mut finished: Vec<(Timestamp, String)> = registry
        .jobs
        .iter()
        .filter(|(_, state)| {
            matches!(state.record.status, AgentJobStatus::Completed | AgentJobStatus::Failed | AgentJobStatus::Cancelled | AgentJobStatus::Paused)
                && state.runtime.is_none()
        })
        .filter_map(|(id, state)| finished_at(state).map(|at| (at, id.clone())))
        .collect();
    finished.sort();
    let over = finished.len().saturating_sub(MAX_FINISHED_JOBS);
    for (index, (at, id)) in finished.into_iter().enumerate() {
        if index < over || at < cutoff {
            registry.jobs.remove(&id);
        }
    }
}

/// Record an event and stream it to the UI (SSE), as a reload of the job's
/// log would show it.
fn record_and_emit(state: &mut AgentJobState, kind: &str, message: Option<String>) -> AgentJobEvent {
    let event = push_event(state, kind, message);
    emit_job_event(&event, &state.record);
    event
}

/// Record a tool call's entry and stream it (DEV-766).
fn record_tool(state: &mut AgentJobState, tool: crate::api_types::AgentJobTool) -> AgentJobEvent {
    let message = Some(tools::tool_line(&tool));
    let event = push_entry(state, AgentJobEvent { kind: "agent_job_tool".to_string(), message, tool: Some(tool), ..AgentJobEvent::default() });
    emit_job_event(&event, &state.record);
    event
}

/// The reference to a turn the job sent to its harnessmux session (DEV-909).
fn transcript_ref(session: &str, agent: &str, agent_session: Option<&str>, turn: u64, link: Option<&str>) -> crate::api_types::AgentJobTranscriptRef {
    crate::api_types::AgentJobTranscriptRef {
        source: "harnessmux".to_string(),
        session: session.to_string(),
        agent: agent.to_string(),
        agent_session: agent_session.map(str::to_string),
        turn,
        format: transcript::REFERENCE_FORMAT,
        link: link.map(str::to_string),
    }
}

/// Record where a turn's conversation is (DEV-909): an `agent_job_transcript` entry in the job's log.
fn record_transcript(job_id: &str, transcript: &crate::api_types::AgentJobTranscriptRef) {
    update_job(job_id, |state| {
        let message = Some(format!("Turn {} of the harnessmux session {}.", transcript.turn, transcript.session));
        let event = push_entry(
            state,
            AgentJobEvent { kind: "agent_job_transcript".to_string(), message, transcript: Some(transcript.clone()), ..AgentJobEvent::default() },
        );
        emit_job_event(&event, &state.record);
    });
}

/// Record the agent's plan and stream it (DEV-774).
fn record_plan(state: &mut AgentJobState, plan: Vec<crate::api_types::AgentJobPlanEntry>) -> AgentJobEvent {
    let message = Some(tools::plan_text(&plan));
    let event = push_entry(state, AgentJobEvent { kind: "agent_job_plan".to_string(), message, plan: Some(plan), ..AgentJobEvent::default() });
    emit_job_event(&event, &state.record);
    event
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::{AgentUsageFallback, AgentUsageFallbacks};

    /// DEV-1187: a stopped runner whose shell and children ignore SIGTERM
    /// is killed with them after the grace, not left running.
    #[cfg(unix)]
    #[test]
    fn terminate_child_kills_a_runner_that_ignores_sigterm_with_its_children() {
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let script = format!("trap '' TERM; sleep 60 & echo $! > '{}'; wait", pid.display());
        let mut child = Command::new("/bin/sh").args(["-c", &script]).process_group(0).spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while fs::read_to_string(&pid).map_or(true, |text| text.trim().is_empty()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        let sleep: u32 = fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
        let started = Instant::now();
        terminate_child(&mut child);
        child.wait().unwrap();
        assert!(started.elapsed() < TERMINATE_GRACE + Duration::from_secs(5), "killed after the grace");
        let deadline = Instant::now() + Duration::from_secs(2);
        while pid_alive(sleep) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(!pid_alive(sleep), "the runner's child that ignores SIGTERM was killed too");
    }

    /// DEV-1021: an agent command with arguments (`env t3`) keeps them
    /// before the subcommand when lotar reads a thread.
    #[cfg(unix)]
    #[test]
    fn thread_show_runs_the_t3_command_with_its_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let t3 = dir.path().join("t3.sh");
        fs::write(&t3, "[ \"$1 $2 $3\" = 'thread show mcp:abc' ] || exit 1\necho '{\"thread\":{\"status\":\"running\"}}'\n").unwrap();
        let cli = T3Cli { program: "/bin/sh".into(), args: vec![t3.to_string_lossy().to_string()], env: Vec::new(), cwd: dir.path().to_path_buf() };
        assert_eq!(t3_thread_show(&cli, "mcp:abc"), Some(json!({"status": "running"})));
    }

    /// DEV-1021: the worktree check reads only `t3` jobs' threads: another
    /// runner's session is no T3 Code thread, and its profile's command,
    /// run as `t3`, would run that agent with `thread show`.
    #[cfg(unix)]
    #[test]
    fn the_worktree_check_runs_no_command_of_a_finished_non_t3_job() {
        let dir = tempfile::tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).unwrap();
        let worktree = dir.path().join("worktree");
        fs::create_dir_all(&worktree).unwrap();
        let ran = dir.path().join("ran");
        let agent = dir.path().join("agent.sh");
        fs::write(&agent, format!("touch '{}'\n", ran.display())).unwrap();
        fs::create_dir_all(dir.path().join("harnessmux")).unwrap();
        fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            format!("default:\n  project: AJB\nagents:\n  custom:\n    runner: codex\n    command: /bin/sh\n    args: ['{}']\n", agent.display()),
        )
        .unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("HARNESSMUX_HOME", dir.path().join("harnessmux")) };
        let logs_dir = tasks_dir.join(crate::services::agent_log_service::DEFAULT_LOGS_DIR).to_string_lossy().to_string();
        let header = crate::services::agent_log_service::JobLogHeader {
            job_id: "job-dev1021-codex".to_string(),
            ticket_id: "AJB-1".to_string(),
            runner: "codex".to_string(),
            created_at: time::now_rfc3339(),
            queued_at: None,
            worktree_path: Some(worktree.to_string_lossy().to_string()),
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: Some("custom".to_string()),
            host: None,
        };
        AgentLogService::init_log(dir.path(), Some(&logs_dir), header).unwrap();
        let status = crate::services::agent_log_service::JobStatusLine {
            status: "completed".to_string(),
            at: time::now_rfc3339(),
            exit_code: Some(0),
            summary: None,
            usage: None,
            round_kind: None,
            session_id: None,
            worktree_path: None,
            worktree_branch: None,
            ticket_commit: None,
            agent_session: Some("codex-session-1".to_string()),
            resumes_at: None,
        };
        AgentLogService::write_status_with_usage(dir.path(), Some(&logs_dir), "job-dev1021-codex", status).unwrap();

        assert!(finished_job_worktree(&tasks_dir, &worktree, None), "the finished job's worktree is free");
        assert!(!ran.exists(), "the codex profile's command didn't run");
    }

    /// DEV-730: a waiting_run that can't start says whether its program or
    /// its folder is missing; both fail with the same OS error.
    #[test]
    fn waiting_run_start_failure_names_the_missing_program_or_folder() {
        let dir = tempfile::tempdir().unwrap();
        let spawn = |program: &str, cwd: &std::path::Path| Command::new(program).current_dir(cwd).output().unwrap_err();

        let missing_program = start_failure("lotar-no-such-program", dir.path(), &spawn("lotar-no-such-program", dir.path()));
        assert!(missing_program.starts_with("`lotar-no-such-program` is not on this lotar's PATH ("), "{missing_program}");

        let gone = dir.path().join("gone");
        assert_eq!(start_failure("sh", &gone, &spawn("sh", &gone)), "the folder is gone");

        let script = dir.path().join("no-such-script");
        let program = script.to_str().unwrap();
        assert_eq!(start_failure(program, dir.path(), &spawn(program, dir.path())), format!("`{program}` doesn't exist"));
    }

    /// DEV-835: T3 Code's Claude jobs and headless Claude jobs share one
    /// login, so one pause.
    #[test]
    fn claude_jobs_on_t3_and_headless_share_a_provider() {
        let t3 = AgentProfileDetail { runner: "t3".into(), provider: Some("claudeAgent".into()), ..Default::default() };
        let headless = AgentProfileDetail { runner: "claude".into(), ..Default::default() };
        let codex = AgentProfileDetail { runner: "t3".into(), provider: Some("codex".into()), ..Default::default() };
        assert_eq!((job_provider(&t3), job_provider(&headless), job_provider(&codex)), ("claude".into(), "claude".into(), "codex".into()));
    }

    /// DEV-835: a runner failure typed `auth_required`, or one whose text
    /// names a failed login (T3 Code's, typed `other`), pauses the queue;
    /// other failures don't.
    #[test]
    fn a_runner_login_failure_names_its_pause() {
        use harnessmux::{Failure, FailureKind};
        let t3 = "the T3 Code thread's run ended with status 'failed': Provider error: Claude could not authenticate. For subscription login, run `claude auth login`";
        assert_eq!(auth_failure_in(&[Failure::new(t3, FailureKind::Other)]).as_deref(), Some(t3));
        assert_eq!(
            auth_failure_in(&[Failure::new("\nNot logged in · Please run /login\n", FailureKind::AuthRequired)]).as_deref(),
            Some("Not logged in · Please run /login")
        );
        assert_eq!(
            auth_failure_in(&[Failure::new("Your login reached its time limit", FailureKind::Other)]).as_deref(),
            Some("Your login reached its time limit")
        );
        assert!(auth_failure_in(&[Failure::new("stream disconnected before completion", FailureKind::Transport)]).is_none());
        assert!(auth_failure_in(&[]).is_none());
    }

    /// DEV-604: which failures pause the queue, and the line that says so.
    #[test]
    fn signing_and_disk_failures_name_their_pause() {
        let signing =
            "The agent left uncommitted changes and LoTaR could not commit them: error: gpg failed to sign the data:\nerror: Couldn't find key in agent";
        assert_eq!(pause_cause_in([signing]), Some((PauseReason::Signing, "error: Couldn't find key in agent".to_string())), "the signer's own line");
        assert_eq!(pause_cause_in(["fatal: ENOSPC: write failed"]).map(|(reason, _)| reason), Some(PauseReason::Disk));
        assert_eq!(pause_cause_in(["error: failed to write (os error 28)"]).map(|(reason, _)| reason), Some(PauseReason::Disk));
        assert_eq!(
            pause_cause_in(["gpg failed to sign the data", "Worktree setup failed: No space left on device"]).map(|(reason, _)| reason),
            Some(PauseReason::Disk),
            "a full disk wins"
        );
        assert_eq!(pause_cause_in(["The command runner exited with code 1.", "test failed: expected 2"]), None);
    }
    use crate::config::types::{AgentInstructionsConfig, AgentProfileConfig, GlobalConfig};
    use crate::services::agent_context_service::AgentContextService;
    use std::fs;
    #[cfg(unix)]
    use std::io::Write;
    use tempfile::tempdir;

    fn sample_task() -> crate::api_types::TaskDTO {
        crate::api_types::TaskDTO {
            url: None,
            task_state: None,
            deleted_at: None,
            archived: false,
            moved_from: Vec::new(),
            id: "TEST-1".to_string(),
            title: "Test task".to_string(),
            status: crate::types::TaskStatus::from("Todo"),
            priority: crate::types::Priority::from("High"),
            task_type: crate::types::TaskType::from("Feature"),
            reporter: None,
            assignee: None,
            created: "now".to_string(),
            modified: "now".to_string(),
            due_date: None,
            effort: None,
            subtitle: None,
            description: Some("Do the thing".to_string()),
            tags: vec!["infra".to_string()],
            relationships: Default::default(),
            comments: vec![],
            references: vec![],
            acceptance_criteria: vec![],
            sprints: vec![],
            sprint_order: Default::default(),
            releases: Vec::new(),
            history: vec![],
            custom_fields: Default::default(),
            child_progress: None,
        }
    }

    const BRIEF: PromptHistory = PromptHistory { full: false, entries: DEFAULT_CONTEXT_ENTRIES };

    fn comment(date: &str, author: &str, text: &str) -> crate::types::TaskComment {
        crate::types::TaskComment::new(date.to_string(), Some(author.to_string()), text.to_string())
    }

    fn assigned(at: &str, old: Option<&str>, new: &str) -> crate::types::TaskChangeLogEntry {
        crate::types::TaskChangeLogEntry {
            at: at.to_string(),
            actor: Some("claude".to_string()),
            changes: vec![crate::types::TaskChange { field: "assignee".to_string(), old: old.map(str::to_string), new: Some(new.to_string()) }],
            ..Default::default()
        }
    }

    /// DEV-620: a ticket that went fix, question, answer, fix, review, rework and review again. The prompt carries
    /// the question and its answer and the newest fix and review comments, cut, and says how to read the rest.
    fn churned_task() -> crate::api_types::TaskDTO {
        let mut task = sample_task();
        task.comments = vec![
            comment("2026-11-16T01:00:00Z", "claude", "Plan: old fix progress"),
            comment("2026-11-16T02:00:00Z", "claude", "Question: A or B?"),
            comment("2026-11-16T03:00:00Z", "mallox", "Answer: A"),
            comment("2026-11-16T04:00:00Z", "claude", "Done as decided: first fix"),
            comment("2026-11-16T05:00:00Z", "codex", "Review: blocked, first review"),
            comment("2026-11-16T06:00:00Z", "claude", &format!("Reworked: {}", "x".repeat(2000))),
            comment("2026-11-16T07:00:00Z", "codex", "Review: passed"),
        ];
        task.history = vec![
            assigned("2026-11-16T00:30:00Z", None, "@fix"),
            assigned("2026-11-16T02:00:10Z", Some("@fix"), "mallox"),
            assigned("2026-11-16T03:00:05Z", Some("mallox"), "@fix"),
            assigned("2026-11-16T04:00:10Z", Some("@fix"), "@review-codex"),
            assigned("2026-11-16T05:00:10Z", Some("@review-codex"), "@fix"),
            assigned("2026-11-16T06:00:10Z", Some("@fix"), "@review-codex"),
            assigned("2026-11-16T07:00:10Z", Some("@review-codex"), "@merge"),
        ];
        task
    }

    #[test]
    fn the_prompt_carries_the_question_and_the_newest_fix_and_review_comments() {
        let task = churned_task();
        let picked: Vec<(&str, &str)> = prompt_comments(&task).into_iter().map(|(label, comment)| (label, comment.date.as_str())).collect();
        assert_eq!(
            picked,
            vec![
                ("Question", "2026-11-16T02:00:00Z"),
                ("Answer", "2026-11-16T03:00:00Z"),
                ("Newest fix comment", "2026-11-16T06:00:00Z"),
                ("Newest review comment", "2026-11-16T07:00:00Z"),
            ]
        );

        let prompt = build_prompt(&task, "merge it", None, BRIEF, PromptParts::default()).text;
        assert!(prompt.contains("Comments (7 on the ticket;"), "{prompt}");
        assert!(
            prompt.contains("`lotar show TEST-1 --brief`; one in full: `lotar show TEST-1 --comment <N>`") && prompt.contains("`lotar task timeline TEST-1`"),
            "{prompt}"
        );
        assert!(prompt.contains("- Question, by claude, 2026-11-16T02:00:00Z:\nQuestion: A or B?"), "{prompt}");
        assert!(!prompt.contains("old fix progress") && !prompt.contains("first review") && !prompt.contains("first fix"), "{prompt}");
        assert!(prompt.contains(&format!("Reworked: {} …", "x".repeat(PROMPT_EXCERPT_CHARS - "Reworked: ".len()))), "cut at the set length");
    }

    /// DEV-620, as on DEV-563: the fix agent works on while the owner holds the ticket after a hand-back, with
    /// automation comments in between, and the hand-back is logged just before its question.
    #[test]
    fn work_after_a_hand_back_counts_for_the_phase_before_it() {
        let mut task = sample_task();
        let mut question = comment("2026-11-16T02:00:00.5Z", "automation", "Retry with which agent?");
        question.question = serde_json::from_value(serde_json::json!({"options": []})).ok();
        task.comments = vec![
            comment("2026-11-16T01:00:00Z", "claude", "first fix report"),
            question,
            comment("2026-11-16T02:30:00Z", "mallox", "Answer: retry"),
            comment("2026-11-16T03:00:00Z", "claude", "Rebased and checked"),
            comment("2026-11-16T03:30:00Z", "automation", "The fix agent's job failed"),
        ];
        task.history = vec![assigned("2026-11-16T00:30:00Z", None, "@fix"), assigned("2026-11-16T02:00:00.1Z", Some("@fix"), "mallox")];
        let picked: Vec<(&str, &str)> = prompt_comments(&task).into_iter().map(|(label, comment)| (label, comment.text.as_str())).collect();
        assert_eq!(picked, vec![("Question", "Retry with which agent?"), ("Answer", "Answer: retry"), ("Newest fix comment", "Rebased and checked")]);
    }

    #[test]
    fn a_question_without_an_answer_is_the_open_question() {
        let mut task = churned_task();
        task.comments.truncate(2);
        task.history.truncate(2);
        let picked: Vec<&str> = prompt_comments(&task).into_iter().map(|(label, _)| label).collect();
        assert_eq!(picked, vec!["Newest fix comment", "Open question"]);
    }

    /// DEV-628: the owner's notes before the first fix job and automation's comments are not picked, and the
    /// Comments section is then one line with the count and the commands.
    #[test]
    fn no_comment_picked_leaves_one_comments_line() {
        let mut task = sample_task();
        task.comments =
            vec![comment("2026-11-16T01:00:00Z", "mallox", "Note before any job"), comment("2026-11-16T03:00:00Z", "automation", "The fix agent's job failed")];
        task.history = vec![assigned("2026-11-16T02:00:00Z", None, "@fix")];
        assert!(prompt_comments(&task).is_empty());

        let prompt = build_prompt(&task, "go", None, BRIEF, PromptParts::default()).text;
        assert!(prompt.contains("\nComments (2 on the ticket. All of them, each cut to one line: `lotar show TEST-1 --brief`; one in full: `lotar show TEST-1 --comment <N>`; the history: `lotar task timeline TEST-1`)\n"), "{prompt}");
        assert!(!prompt.contains("below the") && !prompt.contains("Note before any job"), "{prompt}");

        // Automation's comment is never a fix comment, but before a hand-back it is the open question.
        task.history.push(assigned("2026-11-16T04:00:00Z", Some("@fix"), "mallox"));
        let picked: Vec<_> = prompt_comments(&task).into_iter().map(|(label, comment)| (label, comment.text.as_str())).collect();
        assert_eq!(picked, vec![("Open question", "The fix agent's job failed")]);
    }

    #[test]
    fn recent_context_keeps_the_newest_entries_cut_and_full_history_brings_back_the_old_prompt() {
        use crate::services::agent_context_service::{AgentContextFile, build_assistant_message, build_user_message};
        let task = churned_task();
        let context = AgentContextFile {
            ticket_id: task.id.clone(),
            updated_at: "now".to_string(),
            messages: vec![
                build_user_message("oldest prompt"),
                build_assistant_message("old reply"),
                build_user_message("newest prompt"),
                build_assistant_message(&"r".repeat(3000)),
            ],
        };

        let brief = build_prompt(&task, "go", Some(&context), BRIEF, PromptParts::default()).text;
        assert!(brief.contains("Recent context (the newest 2 of 4 prompts and replies"), "{brief}");
        assert!(!brief.contains("oldest prompt") && brief.contains("- user: newest prompt"), "{brief}");
        assert!(brief.contains(&format!("- assistant: {} …\n", "r".repeat(PROMPT_EXCERPT_CHARS))), "{brief}");

        let none = build_prompt(&task, "go", Some(&context), PromptHistory { full: false, entries: 0 }, PromptParts::default()).text;
        assert!(!none.contains("Recent context"), "{none}");

        let full = build_prompt(&task, "go", Some(&context), PromptHistory { full: true, entries: 0 }, PromptParts::default()).text;
        assert!(full.contains("\nRecent context:\n- user: oldest prompt\n"), "{full}");
        assert!(full.contains(&format!("- assistant: {}\n", "r".repeat(3000))), "uncut");
        assert!(!full.contains("Comments ("), "no comment excerpts: {full}");
    }

    /// DEV-1062: a child's prompt carries its epic's title, status and description, cut at
    /// [`EPIC_DESCRIPTION_CHARS`], and the other children with their titles and status.
    #[test]
    fn a_child_prompt_carries_the_epic_and_its_siblings() {
        let mut task = sample_task();
        task.relationships.parent = Some("TEST-9".to_string());
        let mut epic = sample_task();
        epic.id = "TEST-9".to_string();
        epic.title = "Redesign the board".to_string();
        epic.description = Some(format!("Goal: {}", "g".repeat(3000)));
        epic.relationships.children = vec!["TEST-1".to_string(), "TEST-2".to_string(), "TEST-3".to_string()];
        let mut sibling = sample_task();
        sibling.id = "TEST-2".to_string();
        sibling.title = "Board columns".to_string();
        sibling.status = crate::types::TaskStatus::from("Done");
        let lookup = |id: &str| match id {
            "TEST-9" => Some(epic.clone()),
            "TEST-2" => Some(sibling.clone()),
            _ => None,
        };

        let text = epic_text(&task, lookup).unwrap();
        assert!(text.starts_with("- ID: TEST-9\n- Title: Redesign the board\n- Status: Todo\n"), "{text}");
        assert!(text.contains("- Description (cut at 2000 characters; in full: `lotar show TEST-9`):\nGoal: "), "{text}");
        let description = text.split("):\n").nth(1).unwrap().split(" …\n").next().unwrap();
        assert_eq!(description.chars().count(), EPIC_DESCRIPTION_CHARS, "bounded");
        assert!(text.ends_with("- Other children:\n  - TEST-2: Board columns (Done)\n  - TEST-3: not found\n"), "{text}");
        assert!(!text.contains("- TEST-1:"), "not the ticket itself: {text}");

        let prompt = build_prompt(&task, "go", None, BRIEF, PromptParts { epic: Some(&text), ..PromptParts::default() }).text;
        assert!(prompt.contains("- Parent: TEST-9\n\nEpic (this ticket's parent"), "{prompt}");

        // A short description is whole; many siblings are capped.
        epic.description = Some("Short goal".to_string());
        epic.relationships.children = (1..=40).map(|n| format!("TEST-{}", n + 100)).collect();
        let text = epic_text(&task, |id| (id == "TEST-9").then(|| epic.clone())).unwrap();
        assert!(text.contains("- Description:\nShort goal\n"), "{text}");
        assert!(text.contains("  - TEST-130: not found\n  - and 10 more: `lotar show TEST-9`\n") && !text.contains("TEST-131"), "{text}");
    }

    /// DEV-1062: a parent that can't be read keeps its ID; a ticket without a parent gets no Epic section.
    #[test]
    fn a_missing_parent_keeps_only_its_id() {
        let mut task = sample_task();
        assert_eq!(epic_text(&task, |_| panic!("no lookup without a parent")), None);
        task.relationships.parent = Some("TEST-9".to_string());
        assert_eq!(epic_text(&task, |_| None).as_deref(), Some("- TEST-9: not found in this tasks root; only its ID is known.\n"));

        // A parent in a repo that isn't registered (DEV-1063's `repo:ID` parents) says why it can't be read.
        let dir = tempfile::tempdir().unwrap();
        task.relationships.parent = Some("nosuchrepo:TEST-9".to_string());
        let text = cross_repo_epic_text(dir.path(), &task).unwrap();
        assert!(text.starts_with("- nosuchrepo:TEST-9: can't be read (repo 'nosuchrepo' is not registered"), "{text}");
        task.relationships.parent = Some("TEST-9".to_string());
        assert_eq!(cross_repo_epic_text(dir.path(), &task), None, "a local parent is read by epic_text");
    }

    #[test]
    fn build_prompt_includes_ticket_and_request() {
        let task = sample_task();
        let prompt = build_prompt(&task, "ship it", None, BRIEF, PromptParts::default()).text;
        assert!(prompt.contains("TEST-1"));
        assert!(prompt.contains("ship it"));
        assert!(!prompt.contains("- Link:"), "no public URL, no link: {prompt}");
    }

    /// DEV-849: with `server.public_url` set, the ticket context links the ticket, after its ID.
    #[test]
    fn build_prompt_links_the_ticket_when_a_public_url_is_set() {
        let task = crate::api_types::TaskDTO { url: Some("https://lotar.example.com/task/TEST-1".to_string()), ..sample_task() };
        let prompt = build_prompt(&task, "ship it", None, BRIEF, PromptParts::default()).text;
        assert!(prompt.contains("- ID: TEST-1\n- Link: https://lotar.example.com/task/TEST-1\n- Title: Test task\n"), "{prompt}");
    }

    #[test]
    fn build_prompt_includes_instructions() {
        let task = sample_task();
        let prompt = build_prompt(
            &task,
            "ship it",
            None,
            BRIEF,
            PromptParts { instructions: Some("Use the tools"), job_notes: Some("- Commit to the branch."), ..PromptParts::default() },
        )
        .text;
        assert!(prompt.contains("Agent instructions:"));
        assert!(prompt.contains("Use the tools"));
        let notes_at = prompt.find("This job:\n- Commit to the branch.").unwrap();
        assert!(notes_at < prompt.find("Ticket context:").unwrap());
    }

    /// DEV-767: each part of the prompt starts at its heading, and together they are the whole prompt.
    #[test]
    fn build_prompt_splits_the_prompt_at_its_headings() {
        let mut task = churned_task();
        task.relationships.blocks = vec!["TEST-2".to_string()];
        let prompt = build_prompt(
            &task,
            "ship it",
            None,
            BRIEF,
            PromptParts {
                earlier_sessions: Some("- a session\n"),
                instructions: Some("Use the tools"),
                job_notes: Some("- Commit to the branch."),
                epic: Some("- ID: TEST-9\n"),
            },
        );
        let sections = prompt.sections();
        let headings: Vec<&str> = sections.iter().map(|section| section.heading.as_str()).collect();
        assert_eq!(
            headings,
            ["Agent instructions", "This job", "Ticket context", "Relationships", "Epic", "Comments", "Earlier agent sessions on this ticket", "User request"]
        );
        let chars: Vec<char> = prompt.text.chars().collect();
        let mut next = 0;
        for section in &sections {
            assert_eq!(section.start, next, "{} follows the part before it", section.heading);
            let text: String = chars[section.start..section.start + section.length].iter().collect();
            assert!(text.starts_with(&section.heading), "{text}");
            next = section.start + section.length;
        }
        assert_eq!(next, chars.len());
    }

    #[test]
    fn resolve_agent_instructions_reads_file() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("agent-instructions.txt");
        fs::write(&file_path, "Use the tools").unwrap();

        let mut config = ResolvedConfig::from_global(GlobalConfig::default());
        config.agent_instructions = Some(AgentInstructionsConfig::File { file: "agent-instructions.txt".to_string() });

        let profile = AgentProfileConfig::Runner("claude".to_string()).to_detail();
        let resolved = resolve_agent_instructions(dir.path(), &config, &profile).unwrap();
        assert_eq!(resolved.as_deref(), Some("Use the tools"));
    }

    #[test]
    fn profile_instructions_follow_the_base_instructions() {
        let dir = tempdir().unwrap();
        let mut profile = AgentProfileConfig::Runner("claude".to_string()).to_detail();
        profile.instructions = Some(AgentInstructionsConfig::Inline("You are in the TESTING phase.".to_string()));

        let config = ResolvedConfig::from_global(GlobalConfig::default());
        let resolved = resolve_agent_instructions(dir.path(), &config, &profile).unwrap().unwrap();
        assert!(resolved.contains("## LoTaR CLI\n"), "built-in text kept");
        assert!(resolved.ends_with("You are in the TESTING phase."));

        let mut config = ResolvedConfig::from_global(GlobalConfig::default());
        config.agent_instructions = Some(AgentInstructionsConfig::Inline("Follow AGENTS.md.".to_string()));
        let resolved = resolve_agent_instructions(dir.path(), &config, &profile).unwrap().unwrap();
        assert!(resolved.starts_with("Follow AGENTS.md."));
        assert!(!resolved.contains("## LoTaR CLI\n"));
        assert!(resolved.ends_with("You are in the TESTING phase."));

        config.agent_instructions = crate::config::normalization::parse_global_from_yaml_str("agent:\n  instructions: \"\"\n").unwrap().agent_instructions;
        assert!(config.agent_instructions.is_some(), "empty text is kept");
        let resolved = resolve_agent_instructions(dir.path(), &config, &profile).unwrap().unwrap();
        assert_eq!(resolved, "You are in the TESTING phase.");
    }

    /// DEV-1051: a taken entry whose job this process still starts, or that
    /// another live process took, counts as running, not also as queued. One
    /// no live job holds still counts as queued.
    #[cfg(unix)]
    #[test]
    fn a_starting_job_does_not_count_as_queued() {
        let dir = tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).unwrap();
        // SAFETY: test-local override, as in the tests around it.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1") };
        let entry =
            |ticket: &str| AgentQueueEntry::retry_of(&AgentJobCreateRequest { ticket_id: ticket.into(), prompt: "p".into(), ..Default::default() }, None, None);
        for ticket in ["STA-1", "STA-2", "STA-3", "STA-4"] {
            AgentQueueService::requeue_first(&tasks_dir, &entry(ticket)).unwrap();
        }
        let queued = || AgentQueueService::queue_stats(&tasks_dir, &AgentQueueService::list_pending(&tasks_dir).unwrap()).queued;
        assert_eq!(queued(), 4);

        let taken = AgentQueueService::take_all_for_tests(&tasks_dir);
        // STA-1's job starts in this process.
        let own = taken.iter().find(|entry| entry.ticket_id == "STA-1").unwrap().clone();
        let mut state = unit_job_state("dev1051-own");
        state.record.ticket_id = "STA-1".into();
        state.queue_entry = Some(own);
        JOB_REGISTRY.lock().unwrap().jobs.insert("dev1051-own".into(), state);
        // STA-2 another live process took: the test runner.
        AgentQueueService::set_taken_by_for_tests(&tasks_dir, "STA-2", std::os::unix::process::parent_id());
        // STA-3's worker is gone; STA-4's job here ended before its runner launched.
        AgentQueueService::set_taken_by_for_tests(&tasks_dir, "STA-3", 0);
        assert_eq!(AgentQueueService::list_pending(&tasks_dir).unwrap().len(), 4, "the list still shows every entry");
        assert_eq!(queued(), 2, "STA-3 and STA-4 wait to be queued again; STA-1 and STA-2 start");

        JOB_REGISTRY.lock().unwrap().jobs.remove("dev1051-own");
        assert_eq!(queued(), 3, "STA-1 no job holds any more");
        unsafe { std::env::remove_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER") };
    }

    /// DEV-964: a usage hold set after the queue let a job go (its T3 Code
    /// lookups and worktree setup took minutes in STD-441) keeps the runner
    /// from launching. Checked as the job starts, the entry goes back with
    /// its prompt, tries and job ID and the job leaves no record; checked
    /// right before the launch, the entry goes back as a new job. Until the
    /// launch the entry stays taken in the queue: one that can't go back is
    /// queued again from there, the same request. A job the queue didn't
    /// start runs as asked.
    #[cfg(unix)]
    #[test]
    fn a_hold_set_before_the_runner_launches_puts_the_entry_back() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).unwrap();
        // SAFETY: test-local override, as in the tests around it.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1") };
        let request = AgentJobCreateRequest { ticket_id: "HLD-1".into(), prompt: "p".into(), runner: Some("codex".into()), ..Default::default() };
        let mut entry = AgentQueueEntry::retry_of(&request, None, None);
        entry.attempts = 1;
        // The worker takes the queued entry and starts its job.
        let job = |id: &str| {
            AgentQueueService::requeue_first(&tasks_dir, &entry).unwrap();
            let mut taken = AgentQueueService::take_all_for_tests(&tasks_dir);
            assert_eq!(taken.len(), 1);
            let mut queue_entry = taken.remove(0);
            queue_entry.job_id = Some(id.to_string());
            let mut state = unit_job_state(id);
            state.record.ticket_id = "HLD-1".into();
            state.record.status = AgentJobStatus::Queued;
            state.scope = JobScope { commits: true, provider: "codex".into(), function: None };
            state.queue_entry = Some(queue_entry);
            JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);
        };
        let profile = AgentProfileDetail { runner: "codex".into(), ..Default::default() };
        let config = ResolvedConfig::from_global(crate::config::types::GlobalConfig::default());
        let start = |id: &str| start_job(id, AgentRunnerKind::Codex, &profile, &tasks_dir, "HLD-1", &config, "2026-12-03T00:00:00Z", None);
        let pending = || {
            AgentQueueService::list_pending(&tasks_dir)
                .unwrap()
                .into_iter()
                .map(|entry| (entry.ticket_id, entry.attempts, entry.prompt, entry.runner, entry.job_id))
                .collect::<Vec<_>>()
        };
        let back = |job_id: Option<&str>| vec![("HLD-1".to_string(), 1, "p".to_string(), Some("codex".to_string()), job_id.map(str::to_string))];
        let queued_after = |id: &str| JOB_REGISTRY.lock().unwrap().jobs.get(id).is_some_and(|state| state.queue_entry.is_some());

        // No hold: the entry stays taken until the runner launches, then leaves the queue.
        job("dev964-free");
        assert!(start("dev964-free"));
        assert_eq!(pending(), back(None), "still taken, listed as starting");
        assert!(launch_gate("dev964-free", &tasks_dir).is_none());
        assert!(pending().is_empty() && !queued_after("dev964-free"));

        // The hold comes after the job started, before its runner launches.
        job("dev964-late");
        assert!(start("dev964-late"), "no hold yet");
        AgentQueueService::hold_provider(&tasks_dir, "codex", "2099-12-01T17:00:00Z").unwrap();
        assert!(matches!(launch_gate("dev964-late", &tasks_dir), Some(RunEnd::Held { paused: true, .. })));
        assert_eq!(pending(), back(None), "the next try is a new job");
        AgentQueueService::remove(&tasks_dir, "HLD-1").unwrap();

        // The hold is there as the job starts.
        job("dev964-early");
        assert!(!start("dev964-early"));
        assert!(!JOB_REGISTRY.lock().unwrap().jobs.contains_key("dev964-early"), "the held job leaves no record");
        assert_eq!(pending(), back(Some("dev964-early")));
        AgentQueueService::remove(&tasks_dir, "HLD-1").unwrap();

        JOB_REGISTRY.lock().unwrap().jobs.insert("dev964-direct".into(), unit_job_state("dev964-direct"));
        assert!(launch_gate("dev964-direct", &tasks_dir).is_none(), "a job the queue didn't start runs as asked");

        // A queue that can't take the entry back still keeps the runner from
        // launching; the worker queues the taken entry again later.
        AgentQueueService::hold_provider(&tasks_dir, "codex", "2000-01-01T00:00:00Z").unwrap();
        job("dev964-unsaved");
        assert!(start("dev964-unsaved"));
        AgentQueueService::hold_provider(&tasks_dir, "codex", "2099-12-01T17:00:00Z").unwrap();
        let files: Vec<_> =
            fs::read_dir(dir.path().join("queue/agent-queue")).unwrap().map(|file| file.unwrap().path()).filter(|path| path.is_file()).collect();
        let mode = |mode| files.iter().for_each(|file| fs::set_permissions(file, fs::Permissions::from_mode(mode)).unwrap());
        mode(0o444);
        let held = launch_gate("dev964-unsaved", &tasks_dir);
        mode(0o644);
        let Some(RunEnd::Held { paused: false, note }) = held else { panic!("not launched, not paused") };
        assert!(note.contains("queue worker queues it again"), "{note}");
        assert!(!queued_after("dev964-unsaved"), "the job lets go of the entry");
        AgentQueueService::restore_taken_for_tests(&tasks_dir);
        assert_eq!(pending(), back(None), "the same request is queued again");

        for id in ["dev964-free", "dev964-late", "dev964-direct", "dev964-unsaved"] {
            JOB_REGISTRY.lock().unwrap().jobs.remove(id);
        }
        unsafe { std::env::remove_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER") };
    }

    /// Worktree cleanup holds the registry through slow git commands; an
    /// update waiting for it must not hold the task and sprint locks
    /// meanwhile, or CLI writes fail as busy (DEV-643).
    #[test]
    fn a_task_update_waits_for_the_registry_without_holding_the_storage_locks() {
        let dir = tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).unwrap();
        fs::write(tasks_dir.join("config.yml"), "default:\n  project: LCK\n").unwrap();
        // SAFETY: test-local override, as in the tests around it.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
        let mut storage = Storage::new(&tasks_dir);
        let created = crate::services::task_service::TaskService::create(
            &mut storage,
            crate::api_types::TaskCreate { title: "Locks".to_string(), project: Some("LCK".to_string()), ..Default::default() },
        )
        .unwrap();

        let registry = JOB_REGISTRY.lock().unwrap();
        let update_dir = tasks_dir.clone();
        let update = std::thread::spawn(move || {
            let patch = crate::api_types::TaskUpdate { title: Some("Locks renamed".to_string()), ..Default::default() };
            crate::services::task_service::TaskService::update(&mut Storage::new(&update_dir), &created.id, patch)
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while std::time::Instant::now() < deadline {
            for (dir, name) in [(tasks_dir.join("LCK"), "task"), (tasks_dir.join("@sprints"), crate::storage::safety::sprint_lock_name())] {
                if dir.is_dir() {
                    let lock = crate::storage::safety::acquire_storage_lock_within(&dir, name, std::time::Duration::ZERO);
                    assert!(lock.is_ok(), "{name} lock held while the update waits for the registry: {lock:?}");
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        drop(registry);
        assert_eq!(update.join().unwrap().unwrap().title, "Locks renamed");
    }

    /// A job whose pause wasn't saved fails, and its end applies what the
    /// agent recorded; an assignee the owner set after the pause closed the
    /// job's outcome applied directly and stays (DEV-756).
    #[test]
    fn an_owners_change_while_the_pause_fails_outlasts_the_failed_jobs_end() {
        let dir = tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).unwrap();
        fs::write(tasks_dir.join("config.yml"), "default:\n  project: PSE\n").unwrap();
        // SAFETY: test-local override, as in the tests around it.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
        let mut storage = Storage::new(&tasks_dir);
        let task = crate::services::task_service::TaskService::create(
            &mut storage,
            crate::api_types::TaskCreate { title: "Pause".to_string(), project: Some("PSE".to_string()), ..Default::default() },
        )
        .unwrap();
        let recorded = crate::api_types::JobOutcome {
            job_id: "job-1".to_string(),
            status: Some("HelpNeeded".to_string()),
            assignee: Some("claude".to_string()),
            ..Default::default()
        };
        crate::services::agent_active_jobs::record_outcome(&tasks_dir, &recorded).unwrap();

        let saved = save_retry(&tasks_dir, "job-1", &task.id, |carried| {
            assert_eq!(carried.map(|carried| carried.outcome), Some(recorded.clone()));
            let owners = crate::api_types::JobOutcome { job_id: "job-1".to_string(), assignee: Some("mallox".to_string()), ..Default::default() };
            assert_eq!(crate::services::agent_active_jobs::record_outcome(&tasks_dir, &owners).unwrap(), None, "the pause closed the outcome");
            let patch = crate::api_types::TaskUpdate { assignee: Some("mallox".to_string()), ..Default::default() };
            crate::services::task_service::TaskService::update(&mut Storage::new(&tasks_dir), &task.id, patch).unwrap();
            Err::<(), _>("disk full")
        });

        assert_eq!(saved, None);
        let ended = crate::services::agent_active_jobs::end_and_take_outcome(&tasks_dir, "job-1", &task.id, Some);
        assert_eq!(ended, Some(crate::api_types::JobOutcome { assignee: None, ..recorded }), "the owner's assignee stays");
        crate::services::agent_active_jobs::settle_outcome(&tasks_dir, "job-1");
    }

    #[test]
    fn instructions_expand_to_literal_ticket_values() {
        let dir = tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).unwrap();
        fs::write(tasks_dir.join("config.yml"), "default:\n  project: TPL\nagent:\n  worktree:\n    enabled: true\nagents:\n  merge: claude\n").unwrap();
        let mut storage = Storage::new(&tasks_dir);
        let task = crate::services::task_service::TaskService::create(
            &mut storage,
            crate::api_types::TaskCreate {
                title: "Templates".to_string(),
                project: Some("TPL".to_string()),
                reporter: Some("Sam Example".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        let config = crate::config::resolution::config_for_project(&tasks_dir, Some("TPL")).unwrap();
        let template = instruction_template(&tasks_dir, &config, &task, "job-1", AgentRunnerKind::Claude, Some("merge"));

        let builtin = template.expand(DEFAULT_AGENT_INSTRUCTIONS);
        assert!(!builtin.contains("${{"), "{builtin}");
        assert!(builtin.contains("show TPL-1 --brief   # one comment in full: --comment <N>"), "{builtin}");
        assert!(builtin.contains("--project TPL"), "{builtin}");
        assert!(builtin.contains("to its reporter (Sam Example)"), "{builtin}");

        let merge = template.expand("git -C \"${{workspace.root}}\" merge --ff-only ${{agent.worktree_branch}} (${{agent.profile}})");
        assert!(merge.ends_with("merge --ff-only agent/TPL-1 (merge)"), "{merge}");
        assert!(!merge.contains("\"\""), "workspace root is filled in: {merge}");
    }

    #[test]
    fn job_notes_describe_the_branch_and_who_moves_the_ticket() {
        let dir = tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).unwrap();
        fs::write(tasks_dir.join("config.yml"), "default:\n  project: NOTE\nagents:\n  implement: claude\n").unwrap();
        // SAFETY: test-local override; creating the ticket queues an agent
        // job, which must not land in the user's cache (DEV-380).
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
        let mut storage = Storage::new(&tasks_dir);
        let task = crate::services::task_service::TaskService::create(
            &mut storage,
            crate::api_types::TaskCreate {
                title: "Notes".to_string(),
                project: Some("NOTE".to_string()),
                assignee: Some("@implement".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        let mut config = crate::config::resolution::config_for_project(&tasks_dir, Some("NOTE")).unwrap();

        let notes = job_notes(&tasks_dir, &config, &task.id, false, false, false);
        assert!(notes.contains("main checkout"), "{notes}");
        assert!(notes.contains("No automation rule"), "{notes}");

        config.agent_worktree.enabled = true;
        fs::write(
            tasks_dir.join("automation.yml"),
            "automation:\n  rules:\n    - when:\n        assignee: \"@implement\"\n      on:\n        complete:\n          set:\n            status: Done\n",
        )
        .unwrap();
        let notes = job_notes(&tasks_dir, &config, &task.id, false, false, false);
        assert!(notes.contains("branch `agent/NOTE-1`"), "{notes}");
        assert!(notes.contains("Commit your work"), "{notes}");
        assert!(notes.contains("move this ticket to the next step"), "{notes}");
        assert!(!notes.contains("final summary"), "LoTaR logs the next step itself: {notes}");
        assert!(notes.contains("hand the ticket back"), "{notes}");

        let notes = job_notes(&tasks_dir, &config, &task.id, false, true, false);
        assert!(notes.contains("This job is read-only"), "{notes}");
        assert!(notes.contains("final answer"), "{notes}");
        assert!(!notes.contains("Commit your work"), "{notes}");
    }

    #[test]
    fn resolve_agent_instructions_defaults_when_unset() {
        let dir = tempdir().unwrap();
        let config = ResolvedConfig::from_global(GlobalConfig::default());
        let profile = AgentProfileConfig::Runner("claude".to_string()).to_detail();
        let resolved = resolve_agent_instructions(dir.path(), &config, &profile).unwrap();
        let content = resolved.expect("default instructions");
        assert!(!content.trim().is_empty());
    }

    #[test]
    fn worktree_helpers_sanitize_branch_names() {
        let suffix = sanitize_worktree_token("TEST-1 / scratch");
        assert_eq!(suffix, "TEST-1---scratch");
        let branch = build_worktree_branch("agent", &suffix);
        assert_eq!(branch, "agent/TEST-1---scratch");
    }

    #[test]
    fn resolve_worktree_root_defaults_to_parent_dir() {
        let dir = tempdir().unwrap();
        let repo_root = dir.path().join("repo");
        fs::create_dir_all(&repo_root).unwrap();
        let resolved = resolve_worktree_root(&repo_root, None).unwrap();
        let display = resolved.to_string_lossy();
        assert!(display.contains(".lotar-worktrees"));
    }

    #[test]
    fn a_worktree_job_may_write_the_git_dir_of_a_checkout_whose_git_is_a_file() {
        let tmp = tempdir().unwrap();
        let main = tmp.path().join("main");
        let git_dir = tmp.path().join("git-data");
        let init = crate::utils::git::git_command(tmp.path())
            .args(["init", "--quiet", "--separate-git-dir", &git_dir.to_string_lossy(), &main.to_string_lossy()])
            .output()
            .unwrap();
        assert!(init.status.success(), "{}", String::from_utf8_lossy(&init.stderr));
        let tasks_dir = main.join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let worktree = tmp.path().join("worktree");
        std::fs::create_dir_all(&worktree).unwrap();

        let dirs = extra_writable_dirs(&worktree, &tasks_dir, false);
        assert!(dirs.contains(&git_dir.canonicalize().unwrap()), "{dirs:?}");
    }

    fn git_ok(dir: &std::path::Path, args: &[&str]) {
        let output = crate::utils::git::git_command(dir).args(args).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    }

    /// A repository with `files` tracked files under `files/` and a ticket
    /// worktree on `agent/T-1` that lost all of them.
    fn half_deleted_worktree(files: usize) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let tmp = tempdir().unwrap();
        let main = tmp.path().join("main");
        std::fs::create_dir_all(main.join("files")).unwrap();
        for index in 0..files {
            std::fs::write(main.join("files").join(format!("{index}.txt")), "kept\n").unwrap();
        }
        git_ok(&main, &["init", "--quiet"]);
        git_ok(&main, &["add", "."]);
        git_ok(&main, &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "init"]);
        let worktree = tmp.path().join("wt");
        git_ok(&main, &["worktree", "add", "--quiet", "-b", "agent/T-1", &worktree.to_string_lossy()]);
        std::fs::remove_dir_all(worktree.join("files")).unwrap();
        (tmp, main, worktree)
    }

    #[test]
    fn a_reused_worktree_gets_its_mass_deleted_files_back() {
        let (_tmp, main, worktree) = half_deleted_worktree(MASS_DELETION + 1);
        let note = restore_mass_deletion(&main, &worktree).unwrap().unwrap();
        assert!(note.contains(&format!("Restored {} tracked files", MASS_DELETION + 1)), "{note}");
        assert!(deleted_files(&worktree).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(worktree.join("files").join("7.txt")).unwrap(), "kept\n");
    }

    #[test]
    fn a_few_deleted_files_are_left_to_the_agent() {
        let (_tmp, main, worktree) = half_deleted_worktree(MASS_DELETION);
        assert!(restore_mass_deletion(&main, &worktree).unwrap().is_none());
        assert_eq!(deleted_files(&worktree).unwrap().len(), MASS_DELETION);
    }

    #[test]
    fn a_mass_deletion_on_a_branch_with_commits_stops_the_job() {
        let (_tmp, main, worktree) = half_deleted_worktree(MASS_DELETION + 1);
        git_ok(
            &worktree,
            &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "--allow-empty", "-m", "work"],
        );
        let err = restore_mass_deletion(&main, &worktree).unwrap_err().to_string();
        assert!(err.contains("has commits beyond main"), "{err}");
        assert_eq!(deleted_files(&worktree).unwrap().len(), MASS_DELETION + 1);
    }

    fn worktree_config() -> ResolvedConfig {
        let mut config = ResolvedConfig::from_global(GlobalConfig::default());
        config.agent_worktree.enabled = true;
        config
    }

    #[test]
    fn a_continued_session_gets_its_worktrees_mass_deleted_files_back() {
        let (_tmp, main, worktree) = half_deleted_worktree(MASS_DELETION + 1);
        let context = continued_worktree_context(&main.join(".tasks"), &worktree, &worktree_config()).unwrap();
        assert!(context.note.unwrap_or_default().contains(&format!("Restored {} tracked files", MASS_DELETION + 1)));
        assert_eq!(context.worktree_branch.as_deref(), Some("agent/T-1"));
        assert!(deleted_files(&worktree).unwrap().is_empty());
    }

    #[test]
    fn a_continued_session_on_a_branch_with_commits_and_a_mass_deletion_stops_the_job() {
        let (_tmp, main, worktree) = half_deleted_worktree(MASS_DELETION + 1);
        git_ok(
            &worktree,
            &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "--allow-empty", "-m", "work"],
        );
        let Err(err) = continued_worktree_context(&main.join(".tasks"), &worktree, &worktree_config()) else { panic!("the job started") };
        let err = err.to_string();
        assert!(err.contains("has commits beyond main"), "{err}");
        assert_eq!(deleted_files(&worktree).unwrap().len(), MASS_DELETION + 1);
    }

    #[test]
    fn context_append_respects_limit() {
        let dir = tempdir().unwrap();
        let mut config = ResolvedConfig::from_global(GlobalConfig::default());
        config.agent_context_enabled = true;

        let mut messages = Vec::new();
        for idx in 0..30 {
            messages.push(build_user_message(&format!("msg-{idx}")));
        }
        AgentContextService::append_messages(dir.path(), &config, "TEST-1", messages, Some(5)).unwrap();

        let loaded = AgentContextService::load(dir.path(), &config, "TEST-1").unwrap().unwrap();
        assert_eq!(loaded.messages.len(), 5);
        assert!(loaded.messages.last().unwrap().content.contains("msg-29"));
    }

    fn dev56_workspace() -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "default:\n  project: AJB\nissue:\n  states: [Todo, InProgress, Done]\n  priorities: [Low, Medium, High]\n  types: [Feature]\nagent:\n  worktree:\n    enabled: false\n    max_parallel_jobs: 0\n",
        )
        .unwrap();
        let mut storage = Storage::new(&tasks_dir);
        storage
            .add(&crate::storage::task::Task::new(tasks_dir.clone(), "Padded job target".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
            .unwrap();
        (tmp, tasks_dir)
    }

    #[test]
    fn a_held_job_waits_for_memory_even_with_a_free_slot() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: true\n  worktree:\n    enabled: false\n",
        )
        .unwrap();
        Storage::new(&tasks_dir)
            .add(&crate::storage::task::Task::new(tasks_dir.clone(), "Held job".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
            .unwrap();
        // SAFETY: test-local override of the queue directory (nextest runs
        // each test in its own process).
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
        crate::services::memory_gate::hold_for_test(&tasks_dir, "macOS reports memory pressure warn");

        // No slot limit: only the hold keeps the job queued, also when the
        // queue is tried again (DEV-623).
        let request = AgentJobCreateRequest { prompt: "${{ticket.id}} ${{ticket.title}}: do the thing".to_string(), ..dev56_job_request("AJB-1") };
        let job = AgentJobService::start_job_with_tasks_dir(request, &tasks_dir).unwrap();
        assert_eq!(job.status, "queued");
        process_pending_queue();
        assert!(AgentJobService::waiting_reason(&job.id).unwrap().starts_with("it waits for memory or CPU: macOS reports memory pressure warn"));
    }

    /// DEV-1091: a job in this process's queue whose provider is full and
    /// whose usage fallback entries are all full too says why each entry
    /// doesn't take it, as the shared queue's `waits_for` does.
    #[test]
    fn a_full_providers_wait_reason_names_each_skipped_usage_fallback_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "default:\n  project: AJB\nagent:\n  worktree:\n    enabled: false\n  provider_gate:\n    max_parallel_jobs: 1\nagents:\n  fix:\n    runner: claude\n    model: opus\n    usage_fallback:\n      - provider: codex\n        model: gpt-6.2-sol\n      - provider: antigravity\n        model: pro\n",
        )
        .unwrap();
        Storage::new(&tasks_dir)
            .add(&crate::storage::task::Task::new(tasks_dir.clone(), "Full job".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
            .unwrap();
        // SAFETY: test-local overrides (nextest runs each test in its own
        // process): the queue directory, normal memory, trusted profiles.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
            std::env::set_var("LOTAR_MEMORY_READING", "normal");
            std::env::set_var(crate::config::trust::TRUST_ALL_ENV, "1");
        }
        // Another repository's jobs fill each provider's one slot.
        let other = tmp.path().join("other").join(".tasks");
        std::fs::create_dir_all(&other).unwrap();
        for (job, ticket, provider) in [("job-claude", "OTH-1", "claude"), ("job-codex", "OTH-2", "codex"), ("job-agy", "OTH-3", "antigravity")] {
            let record: crate::services::agent_active_jobs::ActiveJob = serde_json::from_value(serde_json::json!({
                "job_id": job, "ticket_id": ticket, "runner": provider, "provider": provider,
                "owner_pid": std::process::id(), "child_pid": 0, "started_at": time::now_rfc3339(),
            }))
            .unwrap();
            crate::services::agent_active_jobs::register(&other, &record);
        }

        let request = AgentJobCreateRequest { agent: Some("fix".to_string()), runner: None, ..dev56_job_request("AJB-1") };
        let job = AgentJobService::start_job_with_tasks_dir(request, &tasks_dir).unwrap();
        assert_eq!(job.status, "queued");
        process_pending_queue();
        let full = "has no free slot (1 of agent.provider_gate.max_parallel_jobs 1 running)";
        assert_eq!(
            AgentJobService::waiting_reason(&job.id).as_deref(),
            Some(format!(
                "it is waiting for a free claude slot (1 of agent.provider_gate.max_parallel_jobs 1 running); usage_fallback skipped codex (gpt-6.2-sol) {full}, antigravity (pro) {full}"
            ))
            .as_deref()
        );

        // Claude held by its usage limit: the same entries, skipped.
        AgentQueueService::hold_provider(&tasks_dir, "claude", "2099-12-01T17:00:00Z").unwrap();
        let held = AgentJobService::waiting_reason(&job.id).unwrap();
        assert!(held.contains("2099-12-01T17:00"), "{held}");
        assert!(held.ends_with(&format!("; usage_fallback skipped codex (gpt-6.2-sol) {full}, antigravity (pro) {full}")), "{held}");
    }

    /// DEV-978 review: a start reads the gates under the slot lock, so a
    /// hold another process records while the start waits for that lock
    /// keeps the job queued.
    #[test]
    fn a_hold_recorded_while_a_start_waits_for_the_slot_lock_keeps_it_queued() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: true\n  worktree:\n    enabled: false\n",
        )
        .unwrap();
        Storage::new(&tasks_dir)
            .add(&crate::storage::task::Task::new(tasks_dir.clone(), "Raced job".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
            .unwrap();
        // SAFETY: test-local overrides (nextest runs each test in its own
        // process): the queue directory, and memory reads as normal.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
            std::env::set_var("LOTAR_MEMORY_READING", "normal");
        }
        assert!(crate::services::memory_gate::check(&tasks_dir).is_none(), "open before the start");

        // Another start holds the slot lock and records a hold before it lets go.
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let holder_dir = tasks_dir.clone();
        let holder = thread::spawn(move || {
            let lock = crate::services::agent_active_jobs::lock_mac_slots(&holder_dir).unwrap();
            locked_tx.send(()).unwrap();
            thread::sleep(Duration::from_millis(300));
            crate::services::memory_gate::hold_for_test(&holder_dir, "load 70.0 over 56 (4 per core on 14 cores)");
            drop(lock);
        });
        locked_rx.recv().unwrap();
        let job = AgentJobService::start_job_with_tasks_dir(dev56_job_request("AJB-1"), &tasks_dir).unwrap();
        holder.join().unwrap();
        assert!(job.queued_at.is_some(), "the hold recorded under the lock keeps it in the queue");
        assert!(AgentJobService::waiting_reason(&job.id).is_some_and(|why| why.starts_with("it waits for memory or CPU")));
    }

    /// DEV-978: a job sent to its agent host because a gate held this Mac
    /// doesn't run here when the host's setup fails, slots free or not,
    /// until the gate opens.
    #[test]
    fn a_job_whose_host_setup_failed_waits_for_the_gate_not_only_a_slot() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let config = crate::utils::paths::global_config_path(&tasks_dir);
        std::fs::write(&config, "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: true\n  worktree:\n    enabled: false\n").unwrap();
        // SAFETY: test-local override of the queue directory (nextest runs
        // each test in its own process).
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
        crate::services::memory_gate::hold_for_test(&tasks_dir, "load 70.0 over 56 (4 per core on 14 cores)");

        let why = claim_mac_slot("job-1", &tasks_dir, "AJB-1", false).unwrap();
        assert!(why.starts_with("waits for memory or CPU on this Mac: load 70.0"), "{why}");
        assert!(claim_mac_slot("job-1", &tasks_dir, "AJB-1", true).is_some(), "a merge job waits for memory too");

        std::fs::write(&config, "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: false\n  worktree:\n    enabled: false\n").unwrap();
        assert_eq!(claim_mac_slot("job-1", &tasks_dir, "AJB-1", false), None, "the gate opened and a slot is free");
    }

    /// DEV-978: two jobs whose host setups failed during the same hold, at
    /// a one-slot limit, one in this process and one in another (`lotar
    /// serve` and its queue worker), don't count each other: once the gate
    /// opens, the first claims the slot, and the second runs after it.
    #[cfg(unix)]
    #[test]
    fn two_jobs_back_from_their_host_take_the_one_slot_in_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let config = crate::utils::paths::global_config_path(&tasks_dir);
        let gate = |enabled: bool| {
            format!("default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: {enabled}\n  worktree:\n    enabled: false\n    max_parallel_jobs: 1\n")
        };
        std::fs::write(&config, gate(true)).unwrap();
        // SAFETY: test-local override of the queue directory (nextest runs
        // each test in its own process).
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
        crate::services::memory_gate::hold_for_test(&tasks_dir, "load 70.0 over 56 (4 per core on 14 cores)");
        // Both hold their record, as a job back from its host does; the
        // parent process (the test runner) stands for the other one.
        let other = std::os::unix::process::parent_id();
        for (job, ticket, owner) in [("job-1", "AJB-1", std::process::id()), ("job-2", "AJB-2", other)] {
            let record = crate::services::agent_active_jobs::ActiveJob {
                job_id: job.to_string(),
                ticket_id: ticket.to_string(),
                runner: "command".to_string(),
                agent: None,
                owner_pid: owner,
                owner_started: None,
                child_pid: 0,
                started_at: time::now_rfc3339(),
                session_id: None,
                merge: false,
                assignee_at_start: None,
                in_setup: false,
                request: None,
                unrouted_request: None,
                fallback_not_before: None,
                fallback_limited: Vec::new(),
                host: None,
                provider: None,
                starting_since: None,
            };
            crate::services::agent_active_jobs::register(&tasks_dir, &record);
            crate::services::agent_active_jobs::mark_mac_waiting(&tasks_dir, job, ticket);
        }
        assert!(claim_mac_slot("job-1", &tasks_dir, "AJB-1", false).is_some_and(|why| why.starts_with("waits for memory or CPU")));
        assert!(claim_mac_slot("job-2", &tasks_dir, "AJB-2", false).is_some_and(|why| why.starts_with("waits for memory or CPU")));

        std::fs::write(&config, gate(false)).unwrap();
        assert_eq!(claim_mac_slot("job-1", &tasks_dir, "AJB-1", false), None, "the other process's waiting job holds no slot");
        let why = claim_mac_slot("job-2", &tasks_dir, "AJB-2", false).unwrap();
        assert!(why.starts_with("waits for a slot on this Mac"), "{why}");

        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-1");
        assert_eq!(claim_mac_slot("job-2", &tasks_dir, "AJB-2", false), None, "the first job ended");
        assert!(crate::services::agent_active_jobs::mac_waiting(&tasks_dir).is_empty());
    }

    /// DEV-1033: five jobs back from their host at a four-slot limit don't
    /// hold each other's slots: four start, the fifth waits for one of them.
    #[test]
    fn five_jobs_back_from_their_host_at_four_slots_start_four() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let config = crate::utils::paths::global_config_path(&tasks_dir);
        std::fs::write(&config, "default:\n  project: AJB\nagent:\n  worktree:\n    enabled: false\n    max_parallel_jobs: 4\n").unwrap();
        // SAFETY: test-local override of the queue directory (nextest runs
        // each test in its own process).
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
        for n in 1..=5 {
            let (job, ticket) = (format!("job-{n}"), format!("AJB-{n}"));
            let record = crate::services::agent_active_jobs::ActiveJob {
                job_id: job.clone(),
                ticket_id: ticket.clone(),
                runner: "t3".to_string(),
                agent: None,
                owner_pid: std::process::id(),
                owner_started: None,
                child_pid: 0,
                started_at: time::now_rfc3339(),
                session_id: None,
                merge: false,
                assignee_at_start: None,
                in_setup: false,
                request: None,
                unrouted_request: None,
                fallback_not_before: None,
                fallback_limited: Vec::new(),
                host: None,
                provider: None,
                starting_since: None,
            };
            crate::services::agent_active_jobs::register(&tasks_dir, &record);
            crate::services::agent_active_jobs::mark_mac_waiting(&tasks_dir, &job, &ticket);
        }

        for n in 1..=4 {
            assert_eq!(claim_mac_slot(&format!("job-{n}"), &tasks_dir, &format!("AJB-{n}"), false), None, "job-{n} starts");
        }
        let why = claim_mac_slot("job-5", &tasks_dir, "AJB-5", false).unwrap();
        assert!(why.starts_with("waits for a slot on this Mac") && why.contains("4 of"), "{why}");

        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-1");
        assert_eq!(claim_mac_slot("job-5", &tasks_dir, "AJB-5", false), None, "a freed slot goes to the fifth");
        assert!(crate::services::agent_active_jobs::mac_waiting(&tasks_dir).is_empty());
    }

    /// DEV-1108: at a provider gate with one free slot, a job back from its
    /// host and a worker in another tasks folder start one job. The claim
    /// waits for the ledger the worker holds while it reserves the slot,
    /// then sees it taken; once that job ends, the claim takes the slot in
    /// the ledger, and the claimed job's end gives it back.
    #[cfg(unix)]
    #[test]
    fn dev1108_two_claimers_in_two_tasks_folders_at_one_provider_slot_start_one_job() {
        use crate::services::provider_gate::{ProviderSlots, release};
        let tmp = tempfile::tempdir().unwrap();
        let folder = |name: &str| {
            let tasks_dir = tmp.path().join(name).join(".tasks");
            std::fs::create_dir_all(&tasks_dir).unwrap();
            std::fs::write(
                crate::utils::paths::global_config_path(&tasks_dir),
                "default:\n  project: AJB\nagent:\n  provider_gate:\n    max_parallel_jobs: 1\n  worktree:\n    enabled: false\n",
            )
            .unwrap();
            tasks_dir
        };
        let (here, other) = (folder("here"), folder("other"));
        // SAFETY: test-local override of the queue directory (nextest runs
        // each test in its own process).
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
        let mut state = unit_job_state("job-1");
        state.record.ticket_id = "AJB-1".into();
        state.record.tasks_dir = here.clone();
        state.scope.provider = "codex".into();
        JOB_REGISTRY.lock().unwrap().jobs.insert("job-1".into(), state);
        let record = crate::services::agent_active_jobs::ActiveJob {
            job_id: "job-1".to_string(),
            ticket_id: "AJB-1".to_string(),
            runner: "t3".to_string(),
            agent: None,
            owner_pid: std::process::id(),
            owner_started: None,
            child_pid: 0,
            started_at: time::now_rfc3339(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: None,
            provider: Some("codex".to_string()),
            starting_since: None,
        };
        crate::services::agent_active_jobs::register(&here, &record);
        crate::services::agent_active_jobs::mark_mac_waiting(&here, "job-1", "AJB-1");

        // The other folder's worker read the gate and holds the ledger until
        // its reservation is saved.
        let (admitted, worker_admitted) = std::sync::mpsc::channel();
        let worker = {
            let other = other.clone();
            std::thread::spawn(move || {
                let mut slots = ProviderSlots::admit(&other, &[]);
                admitted.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                assert!(slots.reserve(&other, "AJB-2", "codex"), "the worker takes the free slot");
            })
        };
        worker_admitted.recv().unwrap();
        let why = claim_mac_slot("job-1", &here, "AJB-1", false).unwrap();
        assert!(why.starts_with("waits for a slot on this Mac") && why.contains("codex"), "{why}");
        worker.join().unwrap();
        assert!(crate::services::agent_active_jobs::mac_waiting(&here).contains("job-1"), "it still waits");

        // The worker's job didn't start: its slot goes back, and the claim takes it.
        release(&other, "AJB-2", None);
        assert_eq!(claim_mac_slot("job-1", &here, "AJB-1", false), None, "the freed slot goes to the waiting job");
        // As run_job does once the claim returns.
        let claimed = jiff::Timestamp::now();
        let full = || ProviderSlots::read(&other, &[]).wait_reason("codex").is_some();
        assert!(full(), "the claimed job counts in the other tasks folder");
        crate::services::agent_active_jobs::unregister(&here, "job-1");
        assert!(full(), "its slot holds in the ledger until the job gives it back");
        release(&here, "AJB-1", Some(claimed));
        assert!(!full(), "the job's end gives its slot back");
    }

    /// DEV-978: memory or CPU send a held job to its agent host; a held disk
    /// doesn't, as the hosted job sets up its worktree here first. A merge
    /// job passes the disk gate.
    #[test]
    fn only_memory_or_cpu_send_a_held_job_to_its_host() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let config = crate::utils::paths::global_config_path(&tasks_dir);
        let gates = |min_free_gb: u64| {
            format!(
                "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: true\n  disk_gate:\n    min_free_gb: {min_free_gb}\n  worktree:\n    enabled: true\n"
            )
        };
        std::fs::write(&config, gates(0)).unwrap();
        // SAFETY: test-local override of the queue directory (nextest runs
        // each test in its own process).
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
        assert!(!host_takes_held(&tasks_dir, false), "nothing holds the Mac");
        crate::services::memory_gate::hold_for_test(&tasks_dir, "load 70.0 over 56 (4 per core on 14 cores)");
        assert!(host_takes_held(&tasks_dir, false));

        std::fs::write(&config, gates(1_000_000)).unwrap();
        assert!(crate::services::disk_gate::check(&tasks_dir).is_some(), "the disk is held");
        assert!(!host_takes_held(&tasks_dir, false), "a held disk keeps the job queued");
        assert!(host_takes_held(&tasks_dir, true), "a merge job passes the disk gate");
    }

    /// DEV-978: at a one-slot limit, a normal start and a job back from its
    /// host don't both take the slot. The waiting job holds none, so the
    /// normal start finds it free; the waiting job's claim waits for the
    /// slot lock the start holds until its record is saved, then sees the
    /// slot taken.
    #[cfg(unix)]
    #[test]
    fn a_normal_start_and_a_job_back_from_its_host_take_the_one_slot_in_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let config = crate::utils::paths::global_config_path(&tasks_dir);
        std::fs::write(&config, "default:\n  project: AJB\nagent:\n  worktree:\n    enabled: false\n    max_parallel_jobs: 1\n").unwrap();
        // SAFETY: test-local override of the queue directory (nextest runs
        // each test in its own process).
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
        let record = |job: &str, ticket: &str| crate::services::agent_active_jobs::ActiveJob {
            job_id: job.to_string(),
            ticket_id: ticket.to_string(),
            runner: "command".to_string(),
            agent: None,
            owner_pid: std::process::id(),
            owner_started: None,
            child_pid: 0,
            started_at: time::now_rfc3339(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: true,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: None,
            provider: None,
            starting_since: None,
        };
        crate::services::agent_active_jobs::register(&tasks_dir, &record("job-1", "AJB-1"));
        crate::services::agent_active_jobs::mark_mac_waiting(&tasks_dir, "job-1", "AJB-1");
        assert_eq!(
            crate::services::agent_queue_service::AgentQueueService::slot_wait_reason(&tasks_dir, "AJB-2", Vec::new()).unwrap(),
            None,
            "the waiting job holds no slot"
        );

        // The normal start checked the slot and holds the lock until its record is saved.
        let (checked, start_checked) = std::sync::mpsc::channel();
        let start = {
            let tasks_dir = tasks_dir.clone();
            std::thread::spawn(move || {
                let _lock = crate::services::agent_active_jobs::lock_mac_slots(&tasks_dir).unwrap();
                checked.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                crate::services::agent_active_jobs::register(&tasks_dir, &record("job-2", "AJB-2"));
            })
        };
        start_checked.recv().unwrap();
        let why = claim_mac_slot("job-1", &tasks_dir, "AJB-1", false).unwrap();
        assert!(why.starts_with("waits for a slot on this Mac"), "{why}");
        start.join().unwrap();
        assert!(crate::services::agent_active_jobs::mac_waiting(&tasks_dir).contains("job-1"), "it still waits");

        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-2");
        assert_eq!(claim_mac_slot("job-1", &tasks_dir, "AJB-1", false), None, "the normal job ended");
        assert!(
            crate::services::agent_queue_service::AgentQueueService::slot_wait_reason(&tasks_dir, "AJB-3", Vec::new()).unwrap().is_some(),
            "the claimed slot counts"
        );
        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-1");
    }

    /// DEV-978: a job launches on the host definition that admitted it, not
    /// its saved config's, nor one a later placement read: a refused
    /// placement of another job under the same host name, with an edited ssh
    /// target, doesn't change it. A job resumed on a host takes the current
    /// config's definition; a host gone from every definition sends the job
    /// the gated way to this Mac.
    #[test]
    fn a_job_launches_with_the_host_definition_that_admitted_it() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let config = crate::utils::paths::global_config_path(&tasks_dir);
        std::fs::write(&config, "default:\n  project: AJB\nagent:\n  worktree:\n    enabled: false\n").unwrap();
        let saved = crate::config::resolution::config_for_project(&tasks_dir, Some("AJB")).unwrap();
        assert!(saved.agent_hosts.is_empty());
        assert_eq!(placed_host("job-1", &tasks_dir, "AJB-1", &saved), None, "a job not placed on a host");
        let ssh = |placed: Option<(String, Option<crate::config::types::AgentHostConfig>)>| placed.and_then(|(_, host)| host).map(|host| host.ssh);

        // Placed with the definition the placement read.
        std::fs::write(&config, "default:\n  project: AJB\nagents:\n  fix:\n    runner: t3\n").unwrap();
        let dyson = |ssh: &str| crate::config::types::AgentHostConfig {
            ssh: ssh.into(),
            t3_environment: format!("{ssh}-env"),
            max_jobs: 1,
            hours: None,
            timezone: Some("UTC".into()),
            wake: None,
            repos: Vec::new(),
        };
        crate::services::agent_hosts::fake_host("fix", "dyson", dyson("dyson"));
        crate::services::agent_hosts::fake_probe("dyson", crate::services::agent_hosts::Probe::Ready);
        let placement = place_on_host(&tasks_dir, "AJB-1", Some("fix"), &HashMap::new(), false).unwrap().unwrap();
        assert_eq!(placement.name, "dyson");
        crate::services::agent_hosts::assign("job-1", placement);

        // The host's ssh target is edited, and another job's placement under
        // the same name reads it, refused: job-1 holds dyson's one slot.
        crate::services::agent_hosts::fake_host("fix", "dyson", dyson("dyson2"));
        let refused = place_on_host(&tasks_dir, "AJB-2", Some("fix"), &HashMap::new(), false).unwrap();
        assert!(refused.is_err(), "{refused:?}");
        assert_eq!(ssh(placed_host("job-1", &tasks_dir, "AJB-1", &saved)).as_deref(), Some("dyson"), "job-1 keeps the target that admitted it");

        // Its slot freed, the next job is admitted with the edited target;
        // job-1 still launches with its own.
        crate::services::agent_hosts::release("job-1");
        let placement = place_on_host(&tasks_dir, "AJB-2", Some("fix"), &HashMap::new(), false).unwrap().unwrap();
        crate::services::agent_hosts::assign("job-2", placement);
        assert_eq!(ssh(placed_host("job-2", &tasks_dir, "AJB-2", &saved)).as_deref(), Some("dyson2"));
        crate::services::agent_hosts::release("job-2");

        // Resumed on a host: the current config's definition, else none.
        // Hosts come from the home config only (DEV-901).
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".lotar"), "agent:\n  hosts:\n    dyson:\n      ssh: dyson3\n      t3_environment: dyson3-env\n").unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::remove_var("LOTAR_IGNORE_HOME_CONFIG");
            std::env::remove_var("LOTAR_TEST_MODE");
            std::env::remove_var("RUST_TEST_THREADS");
        }
        std::fs::write(&config, "default:\n  project: AJB\nagent:\n  worktree:\n    enabled: false\n").unwrap();
        crate::services::agent_hosts::assign_resumed("job-1", "dyson");
        assert_eq!(ssh(placed_host("job-1", &tasks_dir, "AJB-1", &saved)).as_deref(), Some("dyson3"));
        crate::services::agent_hosts::assign_resumed("job-1", "gone");
        assert_eq!(placed_host("job-1", &tasks_dir, "AJB-1", &saved), Some(("gone".to_string(), None)));
        crate::services::agent_hosts::release("job-1");
    }

    #[cfg(unix)]
    #[test]
    fn a_paused_direct_job_only_wakes_its_host_when_it_can_take_the_retry() {
        use std::os::unix::fs::PermissionsExt;

        let (dir, tasks_dir) = dev56_workspace();
        let queue = dir.path().join("queue");
        let ssh = dir.path().join("ssh");
        fs::write(&ssh, "#!/bin/sh\nexit 255\n").unwrap();
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
        let home_config = dir.path().join(".lotar");
        fs::write(
            &home_config,
            "agent:\n  hosts:\n    spare:\n      ssh: spare\n      t3_environment: spare\n      wake: 'true'\nagents:\n  fix:\n    runner: codex\n    host: spare\n",
        )
        .unwrap();
        fs::set_permissions(&home_config, fs::Permissions::from_mode(0o600)).unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("HOME", dir.path());
            std::env::set_var("HARNESSMUX_HOME", dir.path().join("harnessmux"));
            std::env::remove_var("RUST_TEST_THREADS");
            std::env::remove_var("LOTAR_TEST_MODE");
            std::env::remove_var("LOTAR_IGNORE_HOME_CONFIG");
            std::env::set_var("LOTAR_SSH", &ssh);
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", &queue);
            std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
            std::env::set_var("LOTAR_AGENT_PAUSE_RETRY_SECONDS", "0");
        }
        let request = AgentJobCreateRequest { agent: Some("fix".into()), runner: None, ..dev56_job_request("AJB-1") };
        let retry = AgentQueueEntry::retry_of(&request, None, None);
        AgentQueueService::pause(&tasks_dir, PauseReason::Auth, Some("codex"), "login failed", "earlier-job", &retry).unwrap();
        let (_, profile, name, host) = crate::services::agent_hosts::profile_host(&tasks_dir, "AJB-1", Some("fix")).unwrap();
        crate::services::agent_hosts::prime_probe_cache(&name, &host, &host_check(&profile).unwrap());

        // The stamp is written synchronously when LoTaR invokes the wake hook.
        let woke = crate::services::agent_queue_service::queue_dir().join("host-spare.woke");
        let job = AgentJobService::start_job_with_tasks_dir(request, &tasks_dir).unwrap();
        assert_eq!(job.status, "queued");
        let direct_woke = woke.exists();
        if direct_woke {
            fs::remove_file(&woke).unwrap();
        }
        process_pending_queue();
        let pending_woke = woke.exists();
        assert_eq!((direct_woke, pending_woke), (false, false), "the durable retry has priority over the direct and in-process attempts");

        assert!(AgentQueueService::remove(&tasks_dir, "AJB-1").unwrap());
        let due = AgentQueueService::pauses(&tasks_dir)[0].next_try_at.clone();
        process_pending_queue();
        assert!(woke.exists(), "the in-process retry can now wake the host");
        assert_eq!(AgentQueueService::pauses(&tasks_dir)[0].next_try_at, due, "a host that is still down does not consume the retry");
        assert_eq!(AgentJobService::cancel_job(&job.id).unwrap().unwrap().status, "cancelled");
    }

    /// DEV-870: a job that waited in the pending queue starts with the
    /// ticket as it is then, not as it was when the job was queued.
    #[test]
    fn a_job_from_the_pending_queue_builds_its_prompt_when_it_starts() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join("main").join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            "default:\n  project: AJB\nagent:\n  memory_gate:\n    enabled: true\n  worktree:\n    enabled: false\n",
        )
        .unwrap();
        Storage::new(&tasks_dir)
            .add(&crate::storage::task::Task::new(tasks_dir.clone(), "first".to_string(), crate::types::Priority::from("Medium")), "AJB", None)
            .unwrap();
        // SAFETY: test-local override of the queue directory (nextest runs
        // each test in its own process).
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue")) };
        crate::services::memory_gate::hold_for_test(&tasks_dir, "macOS reports memory pressure warn");
        let request = AgentJobCreateRequest { prompt: "${{ticket.id}} ${{ticket.title}}: do the thing".to_string(), ..dev56_job_request("AJB-1") };
        let job = AgentJobService::start_job_with_tasks_dir(request, &tasks_dir).unwrap();
        assert_eq!(job.status, "queued");

        let file = tasks_dir.join("AJB").join("1.yml");
        let yaml = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, yaml.replace("title: first", "title: The real title")).unwrap();

        let registry = JOB_REGISTRY.lock().unwrap();
        let pending = registry.pending_queue.iter().find(|pending| pending.job_id == job.id).unwrap();
        assert!(pending.prompt.text.contains("- Title: first\n"));
        assert_eq!(pending.user_prompt, "AJB-1 first: do the thing");
        let (started, user_prompt) = pending.current_prompt();
        assert!(started.text.contains("- Title: The real title\n"), "{}", started.text);
        assert!(started.text.contains("AJB-1 The real title: do the thing"), "{}", started.text);
        assert!(!started.text.contains("first"), "{}", started.text);
        assert_eq!(user_prompt, "AJB-1 The real title: do the thing");

        // The ticket can't be read at the start: the prompt built at create.
        std::fs::remove_file(&file).unwrap();
        let (fallback, user_prompt) = pending.current_prompt();
        assert_eq!(fallback.text, pending.prompt.text);
        assert_eq!(user_prompt, pending.user_prompt);
    }

    fn dev56_job_request(ticket: &str) -> AgentJobCreateRequest {
        AgentJobCreateRequest {
            ticket_id: ticket.to_string(),
            prompt: "do the thing".to_string(),
            runner: Some("command".to_string()),
            agent: None,
            ..Default::default()
        }
    }

    pub(super) fn unit_job_state(id: &str) -> AgentJobState {
        let tasks_dir = std::env::temp_dir().join("dev108-no-logs").join(".tasks");
        AgentJobState {
            record: AgentJobRecord {
                id: id.to_string(),
                ticket_id: "TEST-1".to_string(),
                tasks_dir,
                workspace_root: std::env::temp_dir().join("dev108-no-logs"),
                // None keeps AgentLogService::append_event a no-op.
                agent_logs_dir: None,
                runner: "command".to_string(),
                agent_profile: None,
                status: AgentJobStatus::Running,
                created_at: time::now_rfc3339(),
                queued_at: None,
                started_at: None,
                finished_at: None,
                exit_code: None,
                last_message: None,
                summary: None,
                session_id: None,
                worktree_path: None,
                worktree_branch: None,
                model: None,
                effort: None,
                usage: None,
                incomplete_token_usage: false,
                question: None,
                stalled_since: None,
                is_merge_job: false,
            },
            events: Vec::new(),
            next_sequence: 0,
            runtime: None,
            cancellation_finalized: false,
            runner_failed: false,
            runner_errors: Vec::new(),
            worker_running: false,
            checks_since: None,
            main_head_at_start: None,
            assignee_at_start: None,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            fallback_note: None,
            commit_retry: None,
            carried_outcome: None,
            after_limit: false,
            scope: JobScope { commits: true, provider: String::new(), function: None },
            antigravity_usage: None,
            handed_back: false,
            queue_entry: None,
            waits_on_ci: false,
        }
    }

    /// A taken-over merge job whose ticket the agent handed back (DEV-516):
    /// a repository with branch `agent/TKO-1` one commit ahead of main, the
    /// ticket assigned to sam, and the job in the registry as `adopt_orphaned_job`
    /// leaves it. Returns the repository and the tasks directory.
    fn taken_over_merge_job(job_id: &str, assignee_at_start: Option<Option<String>>) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempdir().unwrap();
        let repo = dir.path();
        // SAFETY: test-local override; outcomes and job records stay out of the user's cache.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", repo.join("queue")) };
        let git = |args: &[&str]| assert!(git_command(repo).args(args).output().unwrap().status.success(), "git {args:?}");
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "Agent Tests"]);
        git(&["config", "user.email", "agent-tests@example.com"]);
        git(&["config", "commit.gpgsign", "false"]);
        fs::write(repo.join(".gitignore"), ".tasks/\nqueue/\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);
        git(&["checkout", "-q", "-b", "agent/TKO-1"]);
        fs::write(repo.join("feature.txt"), "feature\n").unwrap();
        git(&["add", "feature.txt"]);
        git(&["commit", "-qm", "TKO-1 feature"]);
        git(&["checkout", "-q", "main"]);
        let tasks_dir = repo.join(".tasks");
        fs::create_dir_all(&tasks_dir).unwrap();
        fs::write(tasks_dir.join("config.yml"), "default:\n  project: TKO\n").unwrap();
        let mut storage = Storage::new(&tasks_dir);
        crate::services::task_service::TaskService::create(
            &mut storage,
            crate::api_types::TaskCreate {
                title: "Taken over".to_string(),
                project: Some("TKO".to_string()),
                assignee: Some("sam".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        let mut state = unit_job_state(job_id);
        state.record.ticket_id = "TKO-1".to_string();
        state.record.tasks_dir = tasks_dir.clone();
        state.record.is_merge_job = true;
        state.record.worktree_branch = Some("agent/TKO-1".to_string());
        state.assignee_at_start = assignee_at_start;
        JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.to_string(), state);
        (dir, tasks_dir)
    }

    #[test]
    fn a_taken_over_merge_job_keeps_its_starting_assignee() {
        let started_unassigned = recorded_assignee(Some(None));
        assert_eq!(started_unassigned.as_deref(), Some(""));
        assert_eq!(restored_assignee(started_unassigned), Some(None));
        assert_eq!(restored_assignee(recorded_assignee(Some(Some("@merge".to_string())))), Some(Some("@merge".to_string())));
        assert_eq!(restored_assignee(recorded_assignee(None)), None, "a job that is no merge job, or a record from an older lotar");
    }

    /// DEV-710: a t3 job whose thread can't be settled says why in its log instead of ending silently.
    #[test]
    fn a_t3_job_that_cannot_settle_its_thread_says_why() {
        let dir = tempdir().unwrap();
        let config = ResolvedConfig::from_global(GlobalConfig::default());
        let notes = |id: &str, session: Option<&str>| {
            let mut state = unit_job_state(id);
            state.record.runner = AgentRunnerKind::T3.as_str().to_string();
            state.record.session_id = session.map(str::to_string);
            JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);
            settle_t3_thread(id, "TEST-1", dir.path(), &config);
            let state = JOB_REGISTRY.lock().unwrap().jobs.remove(id).unwrap();
            state.events.into_iter().filter_map(|event| event.message).collect::<Vec<_>>()
        };
        assert_eq!(notes("job-dev710-no-session", None), vec!["The T3 Code thread was not settled: the job has no harnessmux session.".to_string()]);
        let unreadable = notes("job-dev710-bad-session", Some("bad/name"));
        assert_eq!(unreadable.len(), 1, "{unreadable:?}");
        assert!(unreadable[0].starts_with("The T3 Code thread was not settled: session bad/name can't be read: "), "{unreadable:?}");
    }

    #[test]
    fn a_taken_over_merge_job_handed_back_directly_stays_unmerged() {
        let (dir, tasks_dir) = taken_over_merge_job("job-tko-direct", restored_assignee(Some("sam".to_string())));
        let mut storage = Storage::new(&tasks_dir);
        crate::services::task_service::TaskService::update(
            &mut storage,
            "TKO-1",
            crate::api_types::TaskUpdate { assignee: Some("reviewer".to_string()), ..Default::default() },
        )
        .unwrap();
        let note = ensure_branch_merged("job-tko-direct", "TKO-1", &tasks_dir, "agent/", &[]).unwrap();
        assert_eq!(note.as_deref(), Some("The agent handed TKO-1 back (to reviewer): LoTaR leaves agent/TKO-1 unmerged"));
        assert!(!dir.path().join("feature.txt").exists(), "main stays where it was");
    }

    #[test]
    fn a_taken_over_merge_job_without_a_starting_assignee_still_sees_a_recorded_handback() {
        let (dir, tasks_dir) = taken_over_merge_job("job-tko-recorded", None);
        let outcome = crate::api_types::JobOutcome { job_id: "job-tko-recorded".to_string(), assignee: Some("reviewer".to_string()), ..Default::default() };
        crate::services::agent_active_jobs::record_outcome(&tasks_dir, &outcome).unwrap();
        let note = ensure_branch_merged("job-tko-recorded", "TKO-1", &tasks_dir, "agent/", &[]).unwrap();
        assert_eq!(note.as_deref(), Some("The agent handed TKO-1 back (to reviewer): LoTaR leaves agent/TKO-1 unmerged"));
        assert!(!dir.path().join("feature.txt").exists(), "main stays where it was");
    }

    #[test]
    fn a_taken_over_merge_job_that_finished_is_fast_forwarded() {
        let (dir, tasks_dir) = taken_over_merge_job("job-tko-done", restored_assignee(Some("sam".to_string())));
        let note = ensure_branch_merged("job-tko-done", "TKO-1", &tasks_dir, "agent/", &[]).unwrap();
        assert_eq!(note.as_deref(), Some("Fast-forwarded the main checkout to agent/TKO-1"));
        assert!(dir.path().join("feature.txt").exists());
    }

    /// Comment a report with `checks` (command, result) on TKO-1.
    fn report_checks(tasks_dir: &std::path::Path, checks: &[(&str, &str)]) {
        let report = crate::types::CommentReport {
            checks: checks
                .iter()
                .map(|(command, result)| crate::types::ReportCheck { command: command.to_string(), result: result.to_string(), ..Default::default() })
                .collect(),
            ..Default::default()
        };
        let context = crate::services::task_service::CommentContext { report: Some(report), ..crate::services::task_service::CommentContext::automation() };
        crate::services::task_service::TaskService::add_comment_with_context(&mut Storage::new(tasks_dir), "TKO-1", "report", context).unwrap();
    }

    fn start_now(job_id: &str) {
        update_job(job_id, |state| state.record.started_at = Some("2000-01-01T00:00:00Z".to_string()));
    }

    /// DEV-793: lotar's merge found smoke failing, the agent's turn ended
    /// while it reran it; lotar didn't land the branch for it.
    #[test]
    fn a_merge_job_whose_check_failed_and_never_passed_stays_unmerged() {
        let (dir, tasks_dir) = taken_over_merge_job("job-dev793-failed", restored_assignee(Some("sam".to_string())));
        start_now("job-dev793-failed");
        report_checks(&tasks_dir, &[("npm run -s lint", "passed"), ("npm run -s smoke", "failed")]);
        let err = ensure_branch_merged("job-dev793-failed", "TKO-1", &tasks_dir, "agent/", &[]).unwrap_err();
        assert!(err.contains("no report since the job started names `npm run -s smoke` passed after its latest run"), "{err}");
        assert!(!dir.path().join("feature.txt").exists(), "main stays where it was");
    }

    #[test]
    fn a_merge_job_whose_failed_check_passed_later_is_fast_forwarded() {
        let (dir, tasks_dir) = taken_over_merge_job("job-dev793-passed", restored_assignee(Some("sam".to_string())));
        start_now("job-dev793-passed");
        report_checks(&tasks_dir, &[("npm run -s smoke", "failed")]);
        report_checks(&tasks_dir, &[("npm run -s smoke", "passed")]);
        let note = ensure_branch_merged("job-dev793-passed", "TKO-1", &tasks_dir, "agent/", &[]).unwrap();
        assert_eq!(note.as_deref(), Some("Fast-forwarded the main checkout to agent/TKO-1"));
        assert!(dir.path().join("feature.txt").exists());
    }

    #[test]
    fn a_check_that_failed_before_the_job_started_does_not_hold_its_merge() {
        let (dir, tasks_dir) = taken_over_merge_job("job-dev793-earlier", restored_assignee(Some("sam".to_string())));
        report_checks(&tasks_dir, &[("npm run -s smoke", "failed")]);
        update_job("job-dev793-earlier", |state| state.record.started_at = Some("2999-01-01T00:00:00Z".to_string()));
        ensure_branch_merged("job-dev793-earlier", "TKO-1", &tasks_dir, "agent/", &[]).unwrap();
        assert!(dir.path().join("feature.txt").exists());
    }

    /// DEV-793 review: lotar's merge handed off on a rebase conflict, so
    /// no check ran; the agent's turn ended while it ran them itself.
    #[test]
    fn a_merge_job_whose_configured_checks_never_passed_stays_unmerged() {
        let (dir, tasks_dir) = taken_over_merge_job("job-dev793-conflict", restored_assignee(Some("sam".to_string())));
        start_now("job-dev793-conflict");
        report_checks(&tasks_dir, &[("npm run -s lint", "passed")]);
        let required = ["npm run -s lint".to_string(), "npm run -s smoke".to_string()];
        let err = ensure_branch_merged("job-dev793-conflict", "TKO-1", &tasks_dir, "agent/", &required).unwrap_err();
        assert!(err.contains("no report since the job started names `npm run -s smoke` passed"), "{err}");
        assert!(!dir.path().join("feature.txt").exists(), "main stays where it was");
    }

    #[test]
    fn a_merge_job_whose_configured_checks_passed_is_fast_forwarded() {
        let (dir, tasks_dir) = taken_over_merge_job("job-dev793-all", restored_assignee(Some("sam".to_string())));
        start_now("job-dev793-all");
        report_checks(&tasks_dir, &[(" npm run -s lint ", "passed"), ("npm run -s smoke", "passed")]);
        let required = ["npm run -s lint".to_string(), "npm run -s smoke".to_string()];
        ensure_branch_merged("job-dev793-all", "TKO-1", &tasks_dir, "agent/", &required).unwrap();
        assert!(dir.path().join("feature.txt").exists());
    }

    /// A check lotar skipped because the fix comment's report on the
    /// branch's commit names it passed counts as passed.
    #[test]
    fn a_configured_check_passed_on_the_branch_commit_counts() {
        let (dir, tasks_dir) = taken_over_merge_job("job-dev793-head", restored_assignee(Some("sam".to_string())));
        let head = rev_parse(dir.path(), "refs/heads/agent/TKO-1").unwrap();
        let report = crate::types::CommentReport {
            commits: vec![crate::types::ReportCommit { hash: head[..9].to_string(), ..Default::default() }],
            checks: vec![crate::types::ReportCheck { command: "npm run -s smoke".to_string(), result: "passed".to_string(), ..Default::default() }],
            ..Default::default()
        };
        let context = crate::services::task_service::CommentContext { report: Some(report), ..crate::services::task_service::CommentContext::automation() };
        crate::services::task_service::TaskService::add_comment_with_context(&mut Storage::new(&tasks_dir), "TKO-1", "fixed", context).unwrap();
        update_job("job-dev793-head", |state| state.record.started_at = Some("2999-01-01T00:00:00Z".to_string()));
        ensure_branch_merged("job-dev793-head", "TKO-1", &tasks_dir, "agent/", &["npm run -s smoke".to_string()]).unwrap();
        assert!(dir.path().join("feature.txt").exists());
    }

    /// DEV-793 review: the gate holds back only lotar's fast-forward; an
    /// agent that landed the work reworked on main itself (DEV-411) still
    /// merged, whether or not it reported the checks.
    #[test]
    fn a_merge_job_that_landed_its_work_reworked_completes_without_check_reports() {
        let (dir, tasks_dir) = taken_over_merge_job("job-dev793-reworked", restored_assignee(Some("sam".to_string())));
        start_now("job-dev793-reworked");
        let repo = dir.path();
        let start = rev_parse(repo, "HEAD").unwrap();
        update_job("job-dev793-reworked", |state| state.main_head_at_start = Some(start.clone()));
        fs::write(repo.join("feature.txt"), "feature, reworked\n").unwrap();
        let git = |args: &[&str]| assert!(git_command(repo).args(args).status().unwrap().success(), "git {args:?}");
        git(&["add", "feature.txt"]);
        git(&["commit", "-qm", "TKO-1 feature, reworked"]);
        let note = ensure_branch_merged("job-dev793-reworked", "TKO-1", &tasks_dir, "agent/", &["npm run -s smoke".to_string()]).unwrap();
        let note = note.unwrap_or_default();
        assert!(note.starts_with("agent/TKO-1 conflicts with the main checkout, but this job landed its work reworked as "), "{note}");
    }

    /// DEV-793 review: a commit retry (DEV-604) starts later than the run
    /// that reported the checks; it counts reports since that run.
    #[test]
    fn a_commit_retry_counts_the_checks_its_paused_run_reported() {
        let (dir, tasks_dir) = taken_over_merge_job("job-dev793-retry", restored_assignee(Some("sam".to_string())));
        report_checks(&tasks_dir, &[("npm run -s smoke", "passed")]);
        update_job("job-dev793-retry", |state| {
            state.record.started_at = Some("2999-01-01T00:00:00Z".to_string());
            state.checks_since = Some("2000-01-01T00:00:00Z".to_string());
        });
        ensure_branch_merged("job-dev793-retry", "TKO-1", &tasks_dir, "agent/", &["npm run -s smoke".to_string()]).unwrap();
        assert!(dir.path().join("feature.txt").exists());
    }

    #[test]
    fn the_merge_hand_off_names_the_checks_lotar_waits_for() {
        let summary =
            merge::Summary { text: "lotar's merge needs the merge agent: rebasing conflicts.".to_string(), report: Default::default(), ci_note: None };
        let settings =
            crate::config::types::AgentMergeConfig { checks: vec!["npm run -s lint".to_string(), "npm run -s smoke".to_string()], ..Default::default() };
        let prompt = merge::hand_off_prompt(&summary, &settings);
        assert!(prompt.contains(r#"`--check "npm run -s lint=passed" --check "npm run -s smoke=passed"`"#), "{prompt}");
        assert!(prompt.contains("Don't end your turn while a check still runs"), "{prompt}");
        assert!(!merge::hand_off_prompt(&summary, &Default::default()).contains("--check"));
        assert!(!prompt.contains("GitHub Actions"), "{prompt}");
    }

    /// DEV-1079: a merge agent the merge of a repository with
    /// `agent.merge.ci` hands to reruns the checks on CI, and takes no
    /// share of the machine's check lock for them.
    #[test]
    fn a_ci_merge_hand_off_reruns_the_checks_on_ci_without_the_lock() {
        let ci = crate::config::types::AgentMergeCiConfig { workflow: "ci.yml".to_string(), ..Default::default() };
        let summary = merge::Summary {
            text: "lotar's merge needs the merge agent: the CI run failed.".to_string(),
            report: Default::default(),
            ci_note: Some(merge::ci_rerun_note(&ci, "origin", "DEV-7")),
        };
        let settings = crate::config::types::AgentMergeConfig { checks: vec!["npm run -s lint".to_string()], ci: Some(ci), ..Default::default() };
        let prompt = merge::hand_off_prompt(&summary, &settings);
        for part in [
            "`git push --force origin HEAD:refs/heads/merge/DEV-7`",
            "`gh run list --workflow ci.yml --branch merge/DEV-7 --commit <sha>`",
            "`gh run view <id> --log-failed`",
            "`git push origin --delete merge/DEV-7`",
        ] {
            assert!(prompt.contains(part), "{part} in {prompt}");
        }
        assert!(!merge_agent_takes_check_lock(Some(&settings)));
        assert!(merge_agent_takes_check_lock(Some(&Default::default())));
        assert!(merge_agent_takes_check_lock(None));
    }

    /// DEV-1077: the merge agent's Check lock note has it take the lock
    /// for each check only, through `lotar agent check-lock`.
    #[test]
    fn the_check_lock_note_takes_the_lock_only_while_a_check_runs() {
        let note = check_lock_note(None, None);
        assert!(note.contains("lotar agent check-lock -- <check>"), "{note}");
        assert!(note.contains("all of its cores"), "{note}");
        assert!(note.contains("never while you read or edit"), "{note}");
        assert!(!note.contains("until it ends"), "{note}");
        // DEV-1078: a repository's share of the cores.
        let note = check_lock_note(Some(4), None);
        assert!(note.contains("lotar agent check-lock --cores 4 -- <check>"), "{note}");
        assert!(note.contains(", 4 of its cores for this repository's checks"), "{note}");
    }

    /// DEV-1137: a merge agent on an agent host takes the host's lock,
    /// through the lotar on the host's PATH, not the Mac's port or binary.
    #[test]
    fn a_hosted_merge_agents_check_lock_note_names_the_hosts_lock() {
        let note = check_lock_note(Some(4), Some("dyson"));
        assert!(
            note.contains("Merge checks on dyson, the agent host this job runs on, run under dyson's own check lock, not the Mac's (4 of its cores"),
            "{note}"
        );
        assert!(note.contains("`lotar agent check-lock --cores 4 -- <check>`, with the lotar on dyson's PATH"), "{note}");
        assert!(!note.contains("port"), "{note}");
        if let Some(mac_lotar) = current_lotar_binary() {
            assert!(!note.contains(&mac_lotar.display().to_string()), "{note}");
        }
    }

    /// DEV-1137: only lotar's own merge with local checks runs them on this
    /// Mac before the agent, wherever the agent then runs.
    #[test]
    fn only_lotars_own_merge_with_local_checks_runs_them_here_first() {
        use crate::config::types::{AgentMergeCiConfig, AgentMergeConfig};
        assert!(!lotar_merge_checks_here(None));
        assert!(!lotar_merge_checks_here(Some(&AgentMergeConfig::default())));
        let checks = AgentMergeConfig { checks: vec!["npm test".into()], ..Default::default() };
        assert!(lotar_merge_checks_here(Some(&checks)));
        let ci = AgentMergeConfig { ci: Some(AgentMergeCiConfig { workflow: "ci.yml".into(), ..Default::default() }), ..checks };
        assert!(!lotar_merge_checks_here(Some(&ci)));
    }

    /// DEV-793 (DEV-780): lotar's own merge logs no branch; a taken-over
    /// merge job falls back to the ticket's, so its end checks the merge.
    #[test]
    fn a_taken_over_merge_job_without_a_logged_branch_uses_the_tickets() {
        let config = ResolvedConfig::from_global(GlobalConfig::default());
        assert_eq!(takeover_branch(None, true, "DEV-780", &config).as_deref(), Some("agent/DEV-780"));
        assert_eq!(takeover_branch(None, false, "DEV-780", &config), None, "other jobs keep working without one");
    }

    #[test]
    fn the_job_end_logs_where_the_rules_moved_the_ticket() {
        let todo = ("Todo".to_string(), Some("claude".to_string()));
        assert_eq!(ticket_move_note("DEV-1", &todo, &todo), None, "nothing moved, nothing logged");
        let review = ("Review".to_string(), Some("mallox".to_string()));
        assert_eq!(ticket_move_note("DEV-1", &todo, &review).as_deref(), Some("DEV-1 is now Review, assigned to mallox"));
        let unassigned = ("Done".to_string(), None);
        assert_eq!(ticket_move_note("DEV-1", &todo, &unassigned).as_deref(), Some("DEV-1 is now Done, unassigned"));
    }

    #[test]
    fn built_in_instructions_let_the_request_name_who_gets_a_question() {
        assert!(DEFAULT_AGENT_INSTRUCTIONS.contains("the person your request below names for questions; if it names no one, to its reporter"));
        assert!(!DEFAULT_AGENT_INSTRUCTIONS.contains("Summarize changes and tests"));
    }

    /// DEV-516: a merge job handed back as soon as lint hit a sandbox-blocked sccache, since "a command you need is
    /// refused" read as a blocker. The instructions now retry such a command first, and only a check that fails on
    /// the work stops a merge.
    #[test]
    fn built_in_instructions_retry_a_sandbox_blocked_command_before_a_handback() {
        let text = DEFAULT_AGENT_INSTRUCTIONS;
        let sandbox = text.find("## Commands the sandbox blocks").expect("sandbox section");
        let blockers = text.find("## Clarifications, blockers and feedback").expect("blockers section");
        assert!(sandbox < blockers, "the retries come before the handback");
        for phrase in [
            "`Operation not permitted`",
            "Rerun the same command with your harness's approval to run it outside the sandbox.",
            "use the fallback the repository's guidance documents",
            "Hand the ticket back only when the retries are refused or fail too",
            "A merge job doesn't land a branch whose checks fail.",
            "keeps failing, also after the retries under \"Commands the sandbox blocks\"",
        ] {
            assert!(text.contains(phrase), "missing: {phrase}");
        }
    }

    /// DEV-620: the built-in instructions were 3.9k characters in every job; they say the same in two thirds.
    #[test]
    fn built_in_instructions_stay_short() {
        assert!(DEFAULT_AGENT_INSTRUCTIONS.chars().count() <= 2600, "{} characters", DEFAULT_AGENT_INSTRUCTIONS.chars().count());
    }

    #[test]
    fn built_in_instructions_ask_for_short_markdown_comments_with_a_report() {
        assert!(DEFAULT_AGENT_INSTRUCTIONS.contains("short markdown"));
        assert!(DEFAULT_AGENT_INSTRUCTIONS.contains("-F - <<'EOF'"), "shows how to pass a multi-line comment");
        for field in ["--commit", "--check", "--next"] {
            assert!(DEFAULT_AGENT_INSTRUCTIONS.contains(field), "names the report field {field}");
        }
    }

    #[test]
    fn push_event_sequences_start_positive_and_stay_strictly_monotonic() {
        let mut state = unit_job_state("job-dev108-mono");
        let started = push_event(&mut state, "agent_job_started", None);
        let first = push_event(&mut state, "agent_job_progress", Some("identical".into()));
        let second = push_event(&mut state, "agent_job_progress", Some("identical".into()));

        assert_eq!(started.sequence, 1, "sequences are positive and start at 1");
        assert!(first.sequence > started.sequence);
        assert!(second.sequence > first.sequence);
        // Identical payloads must still carry distinct identities.
        assert_eq!(first.kind, second.kind);
        assert_eq!(first.message, second.message);
        assert_ne!(first.sequence, second.sequence);
        assert_eq!(state.events.iter().map(|event| event.sequence).collect::<Vec<_>>(), vec![1, 2, 3]);
    }

    #[test]
    fn push_event_writes_the_log_only_when_flushed_after_the_lock() {
        let workspace = tempdir().expect("temp dir");
        let mut state = unit_job_state("job-dev521-log");
        state.record.workspace_root = workspace.path().to_path_buf();
        state.record.agent_logs_dir = Some("logs".to_string());
        AgentLogService::init_log(
            workspace.path(),
            Some("logs"),
            crate::services::agent_log_service::JobLogHeader {
                job_id: state.record.id.clone(),
                ticket_id: "TEST-1".to_string(),
                runner: "command".to_string(),
                created_at: time::now_rfc3339(),
                queued_at: None,
                worktree_path: None,
                worktree_branch: None,
                model: None,
                effort: None,
                agent_profile: None,
                host: Default::default(),
            },
        )
        .expect("init log");
        push_event(&mut state, "agent_job_started", None);
        push_event(&mut state, "agent_job_progress", Some("second".into()));
        let logged = || AgentLogService::load_events(workspace.path(), "logs", "job-dev521-log").expect("load events");
        assert!(logged().is_empty(), "no file I/O while the registry may be locked");

        flush_event_log();
        let kinds: Vec<String> = logged().into_iter().map(|entry| entry.kind).collect();
        assert_eq!(kinds, vec!["agent_job_started", "agent_job_progress"], "written in sequence order");
    }

    fn orphan_record(job_id: &str, agent: Option<&str>, merge: bool) -> crate::services::agent_active_jobs::ActiveJob {
        crate::services::agent_active_jobs::ActiveJob {
            job_id: job_id.to_string(),
            ticket_id: "TEST-1".to_string(),
            runner: "t3".to_string(),
            agent: agent.map(str::to_string),
            owner_pid: 0,
            owner_started: None,
            child_pid: 0,
            started_at: time::now_rfc3339(),
            session_id: Some("thread-1".to_string()),
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            merge,
            host: Default::default(),
            provider: None,
            starting_since: None,
        }
    }

    /// DEV-1010: a running job's record keeps the quota function it was
    /// classified under, so the takeover after a restart holds and retries it
    /// under that function, also once the profile's `quota_function` changed.
    #[test]
    fn a_taken_over_job_keeps_its_quota_function_after_the_profile_changed() {
        let queue = tempdir().expect("queue dir");
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
        let tasks = tempdir().expect("tasks dir");
        let request = AgentJobCreateRequest {
            ticket_id: "TEST-1".into(),
            prompt: "go".into(),
            agent: Some("research".into()),
            quota_function: Some("research".into()),
            ..Default::default()
        };
        let record = crate::services::agent_active_jobs::ActiveJob {
            request: Some(request.clone()),
            unrouted_request: Some(request),
            ..orphan_record("job-dev1010-restart", Some("research"), false)
        };
        crate::services::agent_active_jobs::register(tasks.path(), &record);

        // What the process that takes the job over reads.
        let saved = crate::services::agent_active_jobs::orphaned(tasks.path()).into_iter().find(|job| job.job_id == "job-dev1010-restart").expect("the record");
        let changed = AgentProfileDetail { runner: "claude".into(), quota_function: Some("ops".into()), ..Default::default() };
        assert_eq!(job_function(saved.request.as_ref(), &changed).as_deref(), Some("research"), "the takeover's hold scope");
        assert_eq!(saved.unrouted_request.and_then(|request| request.quota_function).as_deref(), Some("research"), "its retry on the usual route");
        assert_eq!(job_function(None, &changed).as_deref(), Some("ops"), "a record without one takes the profile's");
    }

    #[test]
    fn a_job_whose_log_ended_is_not_taken_over() {
        let queue = tempdir().expect("queue dir");
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
        let workspace = tempdir().expect("temp dir");
        let tasks_dir = workspace.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).expect("tasks dir");
        let logs_dir = tasks_dir.join(crate::services::agent_log_service::DEFAULT_LOGS_DIR).to_string_lossy().to_string();
        let job_id = "job-dev544-ended";
        AgentLogService::init_log(
            workspace.path(),
            Some(&logs_dir),
            crate::services::agent_log_service::JobLogHeader {
                job_id: job_id.to_string(),
                ticket_id: "TEST-1".to_string(),
                runner: "t3".to_string(),
                created_at: time::now_rfc3339(),
                queued_at: None,
                worktree_path: None,
                worktree_branch: Some("agent/TEST-1".to_string()),
                model: None,
                effort: None,
                agent_profile: Some("review".to_string()),
                host: Default::default(),
            },
        )
        .expect("init log");
        let status = crate::services::agent_log_service::JobStatusLine {
            status: "completed".to_string(),
            at: time::now_rfc3339(),
            exit_code: Some(0),
            summary: Some("Review passed".to_string()),
            usage: None,
            round_kind: None,
            session_id: None,
            worktree_path: None,
            worktree_branch: None,
            ticket_commit: None,
            agent_session: None,
            resumes_at: None,
        };
        AgentLogService::write_status_with_usage(workspace.path(), Some(&logs_dir), job_id, status).expect("status line");
        crate::services::agent_active_jobs::register(&tasks_dir, &orphan_record(job_id, Some("review"), false));

        AgentJobService::recover_orphaned_jobs(&tasks_dir);

        assert!(crate::services::agent_active_jobs::orphaned(&tasks_dir).is_empty(), "the leftover record is gone");
        assert!(!JOB_REGISTRY.lock().expect("registry").jobs.contains_key(job_id), "the job doesn't run again");
        let events = AgentLogService::load_events(workspace.path(), &logs_dir, job_id).expect("events");
        assert!(events.is_empty(), "nothing is added to the ended job's log: {events:?}");
    }

    #[test]
    fn a_job_saves_its_record_before_its_start_is_logged() {
        let queue = tempdir().expect("queue dir");
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
        let tasks = tempdir().expect("tasks dir");
        let mut state = unit_job_state("job-dev593-start");
        state.record.status = AgentJobStatus::Queued;

        mark_started(&mut state, tasks.path(), "TEST-1", "2026-11-15T22:00:00Z");

        assert_eq!(state.events.last().map(|event| event.kind.as_str()), Some("agent_job_started"));
        let record = crate::services::agent_active_jobs::find(tasks.path(), "job-dev593-start").expect("the record goes with the start");
        assert_eq!((record.ticket_id.as_str(), record.session_id), ("TEST-1", None), "no session before the runner starts one");
    }

    /// Killed after it saved its record, before the start reached the log
    /// (or during its `job_started` rules): the takeover fails the job and
    /// starts no session (DEV-593).
    #[test]
    fn a_job_killed_before_its_session_started_fails_when_taken_over() {
        let queue = tempdir().expect("queue dir");
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
        let workspace = tempdir().expect("temp dir");
        let tasks_dir = workspace.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).expect("tasks dir");
        let logs_dir = tasks_dir.join(crate::services::agent_log_service::DEFAULT_LOGS_DIR).to_string_lossy().to_string();
        let job_id = "job-dev593-unstarted";
        AgentLogService::init_log(
            workspace.path(),
            Some(&logs_dir),
            crate::services::agent_log_service::JobLogHeader {
                job_id: job_id.to_string(),
                ticket_id: "TEST-1".to_string(),
                runner: "t3".to_string(),
                created_at: time::now_rfc3339(),
                queued_at: None,
                worktree_path: None,
                worktree_branch: None,
                model: None,
                effort: None,
                agent_profile: Some("fix".to_string()),
                host: Default::default(),
            },
        )
        .expect("init log");
        let record = crate::services::agent_active_jobs::ActiveJob { session_id: None, ..orphan_record(job_id, Some("fix"), false) };
        crate::services::agent_active_jobs::register(&tasks_dir, &record);

        AgentJobService::recover_orphaned_jobs(&tasks_dir);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while AgentJobService::get_job(job_id).is_none_or(|job| job.status == "running") {
            assert!(std::time::Instant::now() < deadline, "the taken-over job ends");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let job = AgentJobService::get_job(job_id).expect("job");
        assert_eq!(job.status, "failed", "{job:?}");
        assert!(job.orphaned_since.is_none(), "the job has a new owner");
        let events = AgentLogService::load_events(workspace.path(), &logs_dir, job_id).expect("events");
        assert!(events.iter().any(|event| event.kind == "agent_job_orphaned"), "{events:?}");
        let reason = job.summary.or(job.last_message).unwrap_or_default();
        assert!(reason.contains("exited before the job ended, before it started the t3 session"), "{reason}");
    }

    /// The exited process held the turns it reported; the continuation's counts alone get no list price (DEV-1006).
    #[test]
    fn a_taken_over_job_saves_no_list_price() {
        let queue = tempdir().expect("queue dir");
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
        let workspace = tempdir().expect("temp dir");
        let tasks_dir = workspace.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).expect("tasks dir");
        let job_id = "job-dev1006-taken-over";
        let record = crate::services::agent_active_jobs::ActiveJob { session_id: None, ..orphan_record(job_id, Some("fix"), false) };
        crate::services::agent_active_jobs::register(&tasks_dir, &record);

        AgentJobService::recover_orphaned_jobs(&tasks_dir);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while AgentJobService::get_job(job_id).is_none_or(|job| job.status == "running") {
            assert!(std::time::Instant::now() < deadline, "the taken-over job ends");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        let mut record = job_record(job_id).expect("taken over");
        record.model = Some("opus".to_string());
        record.usage = Some(crate::api_types::AgentJobUsage {
            input_tokens: Some(10),
            cached_input_tokens: Some(2),
            cache_write_tokens: Some(3),
            output_tokens: Some(5),
            ..Default::default()
        });
        let mut config = ResolvedConfig::from_global(GlobalConfig::default());
        let rate = Some(1.0);
        config
            .agent_model_prices
            .insert("opus".to_string(), crate::config::types::AgentModelPrice { input: rate, cache_read: rate, cache_write: rate, output: rate });
        let mut fresh = AgentJobRecord { incomplete_token_usage: false, ..record.clone() };
        fresh.price_usage(&config);
        assert!(fresh.usage.and_then(|usage| usage.list_price_cost_usd).is_some(), "the same counts in the job's own process get a price");
        record.price_usage(&config);
        assert_eq!(record.usage.and_then(|usage| usage.list_price_cost_usd), None);
    }

    #[test]
    fn a_job_on_a_merging_ticket_is_a_merge_job_only_without_another_profile() {
        let merging = crate::api_types::TaskDTO { status: crate::types::TaskStatus::from("Merging"), ..sample_task() };
        assert!(is_merge_job_candidate(&merging, Some("merge")));
        assert!(is_merge_job_candidate(&merging, None), "no profile: the status decides");
        assert!(is_merge_job_candidate(&merging, Some(" ")), "a blank profile is none");
        assert!(!is_merge_job_candidate(&merging, Some("fix")), "a merge's retry assigns @fix and leaves Merging (DEV-886)");
        assert!(!is_merge_job_candidate(&merging, Some("review")));
        assert!(is_merge_job_candidate(&sample_task(), Some("Merge")));
        assert!(!is_merge_job_candidate(&sample_task(), None));
    }

    #[test]
    fn a_taken_over_job_keeps_the_kind_it_started_as() {
        assert!(!takes_over_as_merge_job(&orphan_record("job-1", Some("review"), false)), "a review job stays one on a Merging ticket");
        assert!(takes_over_as_merge_job(&orphan_record("job-2", Some("fix"), true)), "a job that started on a Merging ticket");
        assert!(takes_over_as_merge_job(&orphan_record("job-3", Some("merge"), false)), "an older build's record of the merge profile");
        assert!(!takes_over_as_merge_job(&orphan_record("job-4", None, false)));
        let json = serde_json::to_string(&orphan_record("job-5", None, false)).expect("json");
        assert!(!json.contains("merge"), "a record of a job that isn't a merge job stays as older builds wrote it: {json}");
    }

    #[test]
    fn push_event_sequence_survives_event_log_truncation() {
        let mut state = unit_job_state("job-dev108-trunc");
        let total = EVENT_LOG_LIMIT + 25;
        for idx in 0..total {
            push_event(&mut state, "agent_job_progress", Some(format!("m{idx}")));
        }

        assert_eq!(state.events.len(), EVENT_LOG_LIMIT, "snapshot is capped");
        let sequences: Vec<u64> = state.events.iter().map(|event| event.sequence).collect();
        assert!(sequences.windows(2).all(|pair| pair[0] < pair[1]), "capped snapshot stays strictly monotonic");
        assert_eq!(sequences.first(), Some(&((total - EVENT_LOG_LIMIT + 1) as u64)), "oldest entries are trimmed, not renumbered");
        assert_eq!(sequences.last(), Some(&(total as u64)));

        // Sequences are never reused after the cap: the next push continues
        // the lifetime counter instead of deriving from the vec length.
        let next = push_event(&mut state, "agent_job_progress", Some("after-cap".into()));
        assert_eq!(next.sequence, total as u64 + 1);
        assert_eq!(state.events.len(), EVENT_LOG_LIMIT);
        assert_eq!(state.events.last().map(|event| event.sequence), Some(next.sequence));
    }

    #[test]
    fn a_held_job_past_the_event_cap_returns_its_whole_thread_with_live_sequences() {
        // DEV-518 review: a job this process holds gave only its last EVENT_LOG_LIMIT events.
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join(".tasks");
        fs::create_dir_all(&tasks_dir).unwrap();
        let logs_dir = crate::services::agent_log_service::effective_logs_dir(&tasks_dir, None);
        let id = "job-dev518-held";
        let mut state = unit_job_state(id);
        state.record.tasks_dir = tasks_dir.clone();
        state.record.workspace_root = tmp.path().to_path_buf();
        state.record.agent_logs_dir = logs_dir.clone();
        // An event from before the log was opened lives only in memory, and the cap drops it.
        push_event(&mut state, "agent_job_progress", Some("before the log".into()));
        flush_event_log();
        AgentLogService::init_log(
            tmp.path(),
            logs_dir.as_deref(),
            crate::services::agent_log_service::JobLogHeader {
                job_id: id.to_string(),
                ticket_id: "TEST-1".to_string(),
                runner: "command".to_string(),
                created_at: time::now_rfc3339(),
                queued_at: None,
                worktree_path: None,
                worktree_branch: None,
                model: None,
                effort: None,
                agent_profile: None,
                host: Default::default(),
            },
        )
        .unwrap();
        let total = EVENT_LOG_LIMIT + 50;
        for index in 1..total {
            push_event(&mut state, "agent_job_message", Some(format!("m{index}")));
        }
        flush_event_log();
        assert_eq!(state.events.len(), EVENT_LOG_LIMIT);
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);

        let thread = AgentJobService::job_with_events_in(&tasks_dir, id).map(|(_, events)| events);
        let full = AgentJobService::full_thread_in(&tasks_dir, id);
        JOB_REGISTRY.lock().unwrap().jobs.remove(id);

        let thread = thread.unwrap();
        assert_eq!(thread.iter().map(|event| event.sequence).collect::<Vec<_>>(), (2..=total as u64).collect::<Vec<_>>());
        assert_eq!(thread[0].message.as_deref(), Some("m1"), "the oldest logged events are back");
        assert_eq!(full.len(), total - 1);
    }

    #[cfg(unix)]
    #[test]
    fn output_left_in_the_pipe_at_exit_is_read_however_slow_its_lines_are() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        for index in 0..20 {
            writeln!(writer, "line-{index}").unwrap();
        }
        drop(writer);
        let exited = AtomicBool::new(true);
        let mut lines = Vec::new();
        // Each line takes longer than the whole drain limit (DEV-358).
        let result = read_job_output(reader, &exited, Duration::from_millis(1), |line| {
            thread::sleep(Duration::from_millis(5));
            lines.push(line.trim_end().to_string());
        });
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(lines.len(), 20);
        assert_eq!(lines.last().map(String::as_str), Some("line-19"));
    }

    /// A pipe a descendant never lets run dry: a real writer thread can be
    /// descheduled for longer than the drain limit under load (DEV-559).
    struct NeverDryPipe;

    impl Read for NeverDryPipe {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let line = b"still-running\n";
            let count = line.len().min(buffer.len());
            buffer[..count].copy_from_slice(&line[..count]);
            Ok(count)
        }
    }

    impl JobOutputPipe for NeverDryPipe {
        fn output_ready(&self) -> std::io::Result<bool> {
            Ok(true)
        }

        fn output_available(&self) -> std::io::Result<usize> {
            Ok(0)
        }
    }

    #[test]
    fn output_after_exit_is_limited() {
        let exited = AtomicBool::new(true);
        let started = Instant::now();
        let result = read_job_output(NeverDryPipe, &exited, Duration::from_millis(50), |_| thread::sleep(Duration::from_millis(1)));
        assert_eq!(result.map_err(|error| error.kind()), Err(std::io::ErrorKind::TimedOut));
        assert!(started.elapsed() >= Duration::from_millis(50));
    }

    #[test]
    fn a_streamed_reply_splits_at_paragraphs_outside_code_blocks() {
        let mut reply = ReplyStream::default();
        assert_eq!(reply.push("First "), None);
        assert_eq!(reply.push("part.\n\n```sh\nls\n\n"), Some("First part.".to_string()));
        assert_eq!(reply.push("pwd\n```\n\nLast"), Some("```sh\nls\n\npwd\n```".to_string()));
        assert_eq!(reply.flush(), Some("Last".to_string()));
        assert!(reply.streamed);
    }

    #[test]
    fn a_job_costs_what_the_session_total_grew_by() {
        let usage = |cost: f64| harnessmux::Event {
            v: 1,
            ts: String::new(),
            session: "s".to_string(),
            project: None,
            seq: 1,
            turn: None,
            body: harnessmux::EventBody::Usage(harnessmux::Usage { cost_usd: Some(cost), ..Default::default() }),
            raw: None,
        };
        let mut meter = CostMeter::after(&[usage(1.0)]);
        meter.report(1.5);
        assert_eq!((meter.job, meter.turn), (0.5, Some(0.5)));
        // The agent process started again: its total starts over.
        meter.report(0.25);
        assert_eq!(meter.job, 0.75);
    }

    #[test]
    fn record_and_emit_carries_exact_pushed_sequence_and_at() {
        static SSE_TEST_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let job_id = format!("job-dev108-sse-{}-{}", std::process::id(), SSE_TEST_COUNTER.fetch_add(1, Ordering::SeqCst));
        let mut state = unit_job_state(&job_id);
        let rx = crate::api_events::subscribe();

        let first = record_and_emit(&mut state, "agent_job_progress", Some("same".into()));
        let second = record_and_emit(&mut state, "agent_job_progress", Some("same".into()));
        // Log-only kinds consume sequence numbers but are never emitted.
        push_event(&mut state, "agent_job_raw", Some("raw line".into()));
        push_event(&mut state, "agent_job_init", None);
        push_event(&mut state, "agent_job_result", None);

        let mut sse = Vec::new();
        while let Ok(event) = rx.recv_timeout(Duration::from_millis(150)) {
            if event.data.get("id").and_then(|id| id.as_str()) == Some(job_id.as_str()) {
                sse.push(event);
            }
        }

        assert_eq!(sse.len(), 2, "only the emitted pair reaches SSE");
        for (received, pushed) in sse.iter().zip([&first, &second]) {
            assert_eq!(received.kind, "agent_job_progress");
            assert_eq!(received.data.get("sequence"), Some(&serde_json::json!(pushed.sequence)));
            assert_eq!(received.data.get("at"), Some(&serde_json::json!(pushed.at)));
            assert_eq!(received.data.get("message"), Some(&serde_json::json!("same")));
        }
        assert_eq!(sse[0].data.get("sequence"), Some(&serde_json::json!(1)));

        // REST snapshot parity: the emitted entries are byte-identical members
        // of the stored log, and push-only kinds hold their own sequences.
        assert_eq!(
            state.events.iter().map(|event| (event.kind.as_str(), event.sequence)).collect::<Vec<_>>(),
            vec![("agent_job_progress", 1), ("agent_job_progress", 2), ("agent_job_raw", 3), ("agent_job_init", 4), ("agent_job_result", 5),]
        );
    }

    #[test]
    fn padded_job_start_registers_canonical_and_holds_back_canonical_updates() {
        let (_tmp, tasks_dir) = dev56_workspace();
        // SAFETY: test-local override of the queue directory (nextest runs
        // each test in its own process).
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _tmp.path().join("queue")) };

        // Padded alias start registers the CANONICAL ticket (queue mode via
        // max_parallel_jobs: 0 keeps the job pending, so no runner spawns).
        let job = AgentJobService::start_job_with_tasks_dir(dev56_job_request("AJB-001"), &tasks_dir).unwrap();
        assert_eq!(job.ticket_id, "AJB-1", "record carries canonical id");
        assert!(AgentJobService::has_active_job("AJB-1"), "canonical lookup must see the padded-start registration");

        // Duplicate alias jobs are refused.
        let err = AgentJobService::start_job_with_tasks_dir(dev56_job_request("AJB-1"), &tasks_dir).unwrap_err();
        assert!(err.to_string().contains("already has an active job"), "{err}");

        // Canonical and padded status/assignee updates from unrelated callers
        // don't touch the ticket; they become the job's outcome (DEV-320).
        let mut storage = Storage::new(&tasks_dir);
        for (id, status) in [("AJB-1", "InProgress"), ("AJB-001", "Done")] {
            let receipt = crate::services::task_service::TaskService::update_with_receipt(
                &mut storage,
                id,
                crate::api_types::TaskUpdate { status: Some(status.to_string()), ..Default::default() },
                crate::services::task_service::TaskUpdateContext::default(),
            )
            .unwrap();
            assert!(!receipt.changed, "update via {id} must wait for the job");
            assert_eq!(receipt.dto.status.as_str(), "Todo");
            let deferred = receipt.deferred.expect("recorded as the outcome");
            assert_eq!(deferred.job_id, job.id);
            assert_eq!(deferred.status.as_deref(), Some(status));
        }
        let recorded = crate::services::agent_active_jobs::peek_outcome(&tasks_dir, &job.id).unwrap();
        assert_eq!(recorded.status.as_deref(), Some("Done"), "the last change wins");
    }

    #[test]
    fn job_start_refuses_cross_root_ticket_before_registration() {
        let (_tmp, tasks_dir) = dev56_workspace();
        // Sibling workspace holding the target ticket.
        let workspace = tasks_dir.parent().unwrap().to_path_buf();
        let sibling = workspace.join("sibling").join(".tasks");
        std::fs::create_dir_all(sibling.join("AJB2")).unwrap();
        std::fs::write(sibling.join("AJB2").join("1.yml"), "title: elsewhere\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n")
            .unwrap();

        let err = AgentJobService::start_job_with_tasks_dir(dev56_job_request("AJB2-1"), &tasks_dir).unwrap_err();
        assert!(err.to_string().contains("cannot be managed from"), "{err}");
        assert!(!AgentJobService::has_active_job("AJB2-1"), "no registration side effect on refusal");
    }

    #[test]
    fn resolve_profile_uses_agent_map() {
        let mut config = ResolvedConfig::from_global(GlobalConfig::default());
        config.agent_profiles.insert("codex-default".to_string(), AgentProfileConfig::Runner("codex".to_string()).to_detail());
        let req = AgentJobCreateRequest {
            ticket_id: "TEST-1".to_string(),
            prompt: "hello".to_string(),
            runner: None,
            agent: Some("codex-default".to_string()),
            ..Default::default()
        };
        let profile = resolve_profile(&config, &req).unwrap();
        assert_eq!(profile.runner, "codex");
    }

    /// DEV-966: T3 Code knows Claude only as `claudeAgent`, so a t3 job's
    /// `--provider claude` (and a fallback's) launches there; other runners
    /// keep the name.
    #[test]
    fn a_t3_jobs_claude_provider_is_t3s_claude_agent() {
        let mut config = ResolvedConfig::from_global(GlobalConfig::default());
        let mut t3 = AgentProfileConfig::Runner("t3".to_string()).to_detail();
        t3.provider = Some("codex".to_string());
        t3.usage_fallback = Some(AgentUsageFallbacks::One(AgentUsageFallback { provider: "Claude".to_string(), model: "claude-opus-5-5".to_string() }));
        config.agent_profiles.insert("fix".to_string(), t3);
        config.agent_profiles.insert("headless".to_string(), AgentProfileConfig::Runner("claude".to_string()).to_detail());
        let req = |agent: &str, provider: Option<&str>| AgentJobCreateRequest {
            ticket_id: "TEST-1".to_string(),
            prompt: "hello".to_string(),
            agent: Some(agent.to_string()),
            provider: provider.map(str::to_string),
            ..Default::default()
        };
        let profile = resolve_profile(&config, &req("fix", Some("claude"))).unwrap();
        assert_eq!(profile.provider.as_deref(), Some("claudeAgent"));
        assert_eq!(profile.usage_fallback.map(|fallback| fallback.entries()[0].provider.clone()).as_deref(), Some("claudeAgent"));
        assert_eq!(resolve_profile(&config, &req("fix", None)).unwrap().provider.as_deref(), Some("codex"));
        // A headless runner is its own provider (DEV-986): no `claudeAgent`.
        let headless = resolve_profile(&config, &req("headless", Some("claude"))).unwrap();
        assert_eq!((headless.runner.as_str(), headless.provider.as_deref(), job_provider(&headless).as_str()), ("claude", None, "claude"));
    }

    /// DEV-986: a headless profile's usage fallback names another
    /// headless runner; the job runs there with that runner's own agent, not
    /// the profile's command, args and options. Any headless runner, also
    /// antigravity, as the profile's or an entry's (DEV-1085).
    #[test]
    fn a_headless_usage_fallback_switches_the_runner() {
        let mut config = ResolvedConfig::from_global(GlobalConfig::default());
        let mut detail = AgentProfileConfig::Runner("codex".to_string()).to_detail();
        detail.model = Some("gpt-6.2-sol".to_string());
        detail.command = Some("/opt/my-codex-acp".to_string());
        detail.args = vec!["--sandbox".to_string()];
        detail.options.insert("reasoning_effort".to_string(), "ultra".to_string());
        detail.usage_fallback = Some(AgentUsageFallbacks::One(AgentUsageFallback { provider: "claudeAgent".to_string(), model: "opus".to_string() }));
        config.agent_profiles.insert("review-after-claude".to_string(), detail.clone());
        let mut req = AgentJobCreateRequest {
            ticket_id: "TEST-1".to_string(),
            prompt: "hello".to_string(),
            agent: Some("review-after-claude".to_string()),
            ..Default::default()
        };
        let regular = resolve_profile(&config, &req).unwrap();
        assert_eq!((regular.runner.as_str(), regular.command.as_deref()), ("codex", Some("/opt/my-codex-acp")));

        AgentJobService::apply_fallback_request(&mut req, &detail.usage_fallback.as_ref().unwrap().entries()[0]);
        let profile = resolve_profile(&config, &req).unwrap();
        assert_eq!((profile.runner.as_str(), profile.provider.as_deref(), profile.model.as_deref()), ("claude", None, Some("opus")));
        assert_eq!(profile.session, Some(AgentSession::Fresh));
        assert_eq!((profile.command.as_deref(), profile.args.len(), profile.options.len()), (None, 0, 0), "codex's own program stays with codex");

        // Naming its own runner as the provider keeps the profile as it is.
        req.provider = Some("codex".to_string());
        let own = resolve_profile(&config, &req).unwrap();
        assert_eq!((own.runner.as_str(), own.provider.as_deref(), own.command.as_deref()), ("codex", None, Some("/opt/my-codex-acp")));

        // Antigravity, as an entry of a list and as the profile's runner.
        let mut listed = detail.clone();
        listed.usage_fallback = Some(AgentUsageFallbacks::List(vec![
            AgentUsageFallback { provider: "antigravity".to_string(), model: "gemini-4-neon".to_string() },
            AgentUsageFallback { provider: "claude".to_string(), model: "opus".to_string() },
        ]));
        config.agent_profiles.insert("review-after-claude".to_string(), listed.clone());
        let mut req = AgentJobCreateRequest {
            ticket_id: "TEST-1".to_string(),
            prompt: "hello".to_string(),
            agent: Some("review-after-claude".to_string()),
            ..Default::default()
        };
        assert!(resolve_profile(&config, &req).is_ok());
        let mut on_agy = req.clone();
        AgentJobService::apply_fallback_request(&mut on_agy, &listed.usage_fallback.as_ref().unwrap().entries()[0]);
        let profile = resolve_profile(&config, &on_agy).unwrap();
        assert_eq!((profile.runner.as_str(), profile.model.as_deref(), job_provider(&profile).as_str()), ("antigravity", Some("gemini-4-neon"), "antigravity"));
        let mut agy = AgentProfileConfig::Runner("antigravity".to_string()).to_detail();
        agy.usage_fallback = Some(AgentUsageFallbacks::One(AgentUsageFallback { provider: "codex".to_string(), model: "gpt-6.2-sol".to_string() }));
        config.agent_profiles.insert("review-gemini".to_string(), agy);
        req.agent = Some("review-gemini".to_string());
        assert!(resolve_profile(&config, &req).is_ok(), "an antigravity profile takes a usage fallback");
        req.agent = Some("review-after-claude".to_string());

        let mut wrong = detail.clone();
        wrong.usage_fallback = Some(AgentUsageFallbacks::One(AgentUsageFallback { provider: "anthropic".to_string(), model: "pro".to_string() }));
        config.agent_profiles.insert("review-after-claude".to_string(), wrong);
        assert!(resolve_profile(&config, &req).is_err(), "a headless entry names a runner");
        let mut empty = detail.clone();
        empty.usage_fallback = Some(AgentUsageFallbacks::List(Vec::new()));
        config.agent_profiles.insert("review-after-claude".to_string(), empty);
        assert!(resolve_profile(&config, &req).is_err(), "an empty list");
        let mut command = AgentProfileConfig::Runner("command".to_string()).to_detail();
        command.usage_fallback = detail.usage_fallback;
        config.agent_profiles.insert("review-after-claude".to_string(), command);
        assert!(resolve_profile(&config, &req).is_err());
    }

    /// DEV-512: a profile's command and args reach its harnessmux agent
    /// instead of being refused (DEV-503).
    #[test]
    fn agent_profiles_with_a_command_are_accepted() {
        let mut config = ResolvedConfig::from_global(GlobalConfig::default());
        let mut detail = AgentProfileConfig::Runner("claude".to_string()).to_detail();
        detail.args = vec!["--verbose".to_string()];
        config.agent_profiles.insert("pinned".to_string(), detail);
        let req =
            AgentJobCreateRequest { ticket_id: "TEST-1".to_string(), prompt: "hello".to_string(), agent: Some("pinned".to_string()), ..Default::default() };
        let profile = resolve_profile(&config, &req).unwrap();
        assert_eq!(profile.args, ["--verbose"]);
    }

    /// DEV-619: a run's thread_name (a rule's) wins over the profile's; an empty one keeps the profile's.
    #[test]
    fn a_runs_thread_name_wins_over_the_profiles() {
        let mut config = ResolvedConfig::from_global(GlobalConfig::default());
        let mut detail = AgentProfileConfig::Runner("t3".to_string()).to_detail();
        detail.thread_name = Some("${{ticket.id}} fix".to_string());
        config.agent_profiles.insert("fix".to_string(), detail);
        let req = |thread_name: &str| AgentJobCreateRequest {
            ticket_id: "TEST-1".to_string(),
            prompt: "hello".to_string(),
            agent: Some("fix".to_string()),
            thread_name: Some(thread_name.to_string()),
            ..Default::default()
        };
        assert_eq!(resolve_profile(&config, &req("${{ticket.id}} merge")).unwrap().thread_name.as_deref(), Some("${{ticket.id}} merge"));
        assert_eq!(resolve_profile(&config, &req("  ")).unwrap().thread_name.as_deref(), Some("${{ticket.id}} fix"));
    }

    /// DEV-619: the thread name fills in the ticket's templates once (a title that holds `${{` stays as written);
    /// unset or empty, it is `<ID> <title>`.
    #[test]
    fn a_t3_threads_title_comes_from_thread_name_or_the_ticket() {
        let task = crate::api_types::TaskDTO { title: "Fix ${{ticket.id}}".to_string(), ..sample_task() };
        assert_eq!(t3_thread_title("TEST-1", Some(&task), Some("${{ticket.id}} fix: ${{ticket.title}}")), "TEST-1 fix: Fix ${{ticket.id}}");
        assert_eq!(t3_thread_title("TEST-1", Some(&task), None), "TEST-1 Fix ${{ticket.id}}");
        assert_eq!(t3_thread_title("TEST-1", Some(&task), Some("${{ticket.field:missing}}")), "TEST-1 Fix ${{ticket.id}}");
        assert_eq!(t3_thread_title("TEST-1", None, Some("${{ticket.id}} fix")), "TEST-1");
    }

    /// DEV-1079: a merge job that waits for its CI run frees the merge slot,
    /// so the next merge starts and checks at once; after its run it takes
    /// the slot back only while no other merge job holds it, so merges land
    /// one at a time.
    #[test]
    fn a_merge_waiting_on_ci_frees_the_merge_slot_and_lands_after_the_other() {
        let merge = |id: &str| {
            let mut state = unit_job_state(id);
            state.record.is_merge_job = true;
            JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);
        };
        let busy = || has_active_merge_job(&JOB_REGISTRY.lock().unwrap());

        merge("dev1079-first");
        assert!(busy(), "a merge holds the slot while it rebases");
        free_merge_slot("dev1079-first");
        assert!(!busy(), "the next merge starts while the first waits on CI");
        merge("dev1079-second");
        assert!(!take_merge_slot_back("dev1079-first"), "the second rebases and pushes: the first waits to land");
        free_merge_slot("dev1079-second");
        assert!(take_merge_slot_back("dev1079-first"), "both wait on CI: the first takes the slot back");
        assert!(busy());
        assert!(!take_merge_slot_back("dev1079-second"), "the first lands or hands off first");
        JOB_REGISTRY.lock().unwrap().jobs.get_mut("dev1079-first").unwrap().record.status = AgentJobStatus::Completed;
        assert!(take_merge_slot_back("dev1079-second"));
    }
}

#[cfg(test)]
mod dev21_ticket_done_state_tests {
    use super::{AgentLogService, prune_job_logs, ticket_done_state};

    fn write_task(root: &std::path::Path, prefix: &str, num: u32, status: &str) {
        let dir = root.join(".tasks").join(prefix);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{num}.yml")),
            format!("title: t{num}\nstatus: {status}\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n"),
        )
        .unwrap();
    }

    fn write_config(root: &std::path::Path, done: &str) {
        let tasks = root.join(".tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        std::fs::write(tasks.join("config.yml"), format!("issue:\n  states: [Todo, Done, Shipped]\n  done_states: [{done}]\n")).unwrap();
    }

    /// DEV-21 review F1: cleanup eligibility classifies against the ticket's
    /// ACTUAL root policy, not the issuing workspace's policy. Destructive
    // guards are elsewhere and unchanged; this covers classification only.
    #[test]
    fn ticket_done_state_uses_actual_ticket_root() {
        let tmp = tempfile::tempdir().unwrap();
        // Nested-workspace layout (the locator's monorepo discovery): B is a
        // separate tasks root discovered from A.
        let root_a = tmp.path().join("wsa");
        let root_b = tmp.path().join("wsa").join("wsb");
        write_config(&root_a, "Shipped");
        write_config(&root_b, "Done");
        write_task(&root_a, "PX", 1, "Done");
        write_task(&root_b, "PX", 2, "Done");

        let tasks_a = root_a.join(".tasks");
        let tasks_b = root_b.join(".tasks");

        // Issued from A: PX-1 (in A, Done non-terminal) is open; PX-2 (in
        // sibling B, Done terminal under B's policy) is done.
        assert_eq!(ticket_done_state(&tasks_a, "PX-1"), Some(false));
        assert_eq!(ticket_done_state(&tasks_a, "PX-2"), Some(true));

        // Issued from B: the local ticket still classifies under B's
        // policy. The PARENT workspace A is not discoverable from the
        // nested root (locator discovers downward only), so PX-1 stays
        // indeterminate from B — conservatively no cleanup.
        assert_eq!(ticket_done_state(&tasks_b, "PX-1"), None);
        assert_eq!(ticket_done_state(&tasks_b, "PX-2"), Some(true));

        // Unknown identity stays indeterminate (conservatively no cleanup).
        assert_eq!(ticket_done_state(&tasks_a, "PX-99"), None);
    }

    /// DEV-693: logs go by age, but an open ticket's jobs stay.
    #[test]
    fn old_job_logs_go_unless_their_ticket_is_open() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_config(root, "Done");
        write_task(root, "PX", 1, "Done");
        write_task(root, "PX", 2, "Todo");
        let tasks = root.join(".tasks");
        let logs = tasks.join("@agent-logs");
        let fifteen_days_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(15 * 86_400);
        for (job, ticket) in [("job-done", "PX-1"), ("job-open", "PX-2"), ("job-gone", "PX-99"), ("job-running", "PX-1")] {
            let header = crate::services::agent_log_service::JobLogHeader {
                job_id: job.to_string(),
                ticket_id: ticket.to_string(),
                runner: "claude".to_string(),
                created_at: "2026-11-01T00:00:00Z".to_string(),
                queued_at: None,
                worktree_path: None,
                worktree_branch: None,
                model: None,
                effort: None,
                agent_profile: None,
                host: Default::default(),
            };
            AgentLogService::init_log(root, logs.to_str(), header).unwrap();
            let path = logs.join(format!("{job}.jsonl"));
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(fifteen_days_ago).unwrap();
        }

        let history = crate::config::types::AgentJobHistoryConfig::default();
        prune_job_logs(&tasks, root, logs.to_str().unwrap(), &history, "job-running");

        assert!(!logs.join("job-done.jsonl").exists(), "a Done ticket's 15-day-old job goes");
        assert!(!logs.join("job-gone.jsonl").exists(), "a deleted ticket's job goes");
        assert!(logs.join("job-open.jsonl").exists(), "an open ticket's 15-day-old job stays");
        assert!(logs.join("job-running.jsonl").exists(), "a running job stays");
    }

    /// DEV-697: a ticket ID held by two tasks roots is indeterminate, so its
    /// old job stays, also under the size guard.
    #[test]
    fn old_job_log_of_an_ambiguous_ticket_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let root_a = tmp.path().join("wsa");
        let root_b = root_a.join("wsb");
        write_config(&root_a, "Done");
        write_config(&root_b, "Done");
        write_task(&root_a, "PX", 1, "Done");
        write_task(&root_b, "PX", 1, "Done");
        write_task(&root_a, "PX", 2, "Done");
        let tasks = root_a.join(".tasks");
        assert!(matches!(
            crate::storage::manager::Storage::new(&tasks).resolve_task_location("PX-1"),
            Err(crate::storage::identity::TaskLookupError::Ambiguous { .. })
        ));
        let logs = tasks.join("@agent-logs");
        let fifteen_days_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(15 * 86_400);
        for (job, ticket) in [("job-ambiguous", "PX-1"), ("job-done", "PX-2")] {
            let header = crate::services::agent_log_service::JobLogHeader {
                job_id: job.to_string(),
                ticket_id: ticket.to_string(),
                runner: "claude".to_string(),
                created_at: "2026-11-01T00:00:00Z".to_string(),
                queued_at: None,
                worktree_path: None,
                worktree_branch: None,
                model: None,
                effort: None,
                agent_profile: None,
                host: Default::default(),
            };
            AgentLogService::init_log(&root_a, logs.to_str(), header).unwrap();
            let path = logs.join(format!("{job}.jsonl"));
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(fifteen_days_ago).unwrap();
        }

        let over_size = crate::config::types::AgentJobHistoryConfig { keep_days: 365, max_mb: 1 };
        let ambiguous_log = logs.join("job-ambiguous.jsonl");
        let mut contents = std::fs::read(&ambiguous_log).unwrap();
        contents.extend(std::iter::repeat_n(b'\n', 2 * 1024 * 1024));
        std::fs::write(&ambiguous_log, contents).unwrap();
        std::fs::File::options().write(true).open(&ambiguous_log).unwrap().set_modified(fifteen_days_ago).unwrap();
        prune_job_logs(&tasks, &root_a, logs.to_str().unwrap(), &over_size, "job-starting");
        assert!(logs.join("job-ambiguous.jsonl").exists(), "the size guard keeps an ambiguous ticket's job");

        let by_age = crate::config::types::AgentJobHistoryConfig::default();
        prune_job_logs(&tasks, &root_a, logs.to_str().unwrap(), &by_age, "job-starting");
        assert!(logs.join("job-ambiguous.jsonl").exists(), "an ambiguous ticket's 15-day-old job stays");
        assert!(!logs.join("job-done.jsonl").exists(), "a Done ticket's 15-day-old job goes");
    }

    /// DEV-703: an archived ticket's old log goes, also when its status is open,
    /// and so does a log whose header names no ticket ID.
    #[test]
    fn old_job_logs_of_archived_and_malformed_tickets_go() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_config(root, "Done");
        write_task(root, "PX", 1, "Todo");
        write_task(root, "PX", 2, "Todo");
        let project = root.join(".tasks").join("PX");
        let archive = project.join("@archive");
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::rename(project.join("1.yml"), archive.join("1.yml")).unwrap();
        let tasks = root.join(".tasks");
        let logs = tasks.join("@agent-logs");
        let fifteen_days_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(15 * 86_400);
        for (job, ticket) in [("job-archived", "PX-1"), ("job-malformed", "not-a-ticket"), ("job-open", "PX-2")] {
            let header = crate::services::agent_log_service::JobLogHeader {
                job_id: job.to_string(),
                ticket_id: ticket.to_string(),
                runner: "claude".to_string(),
                created_at: "2026-11-01T00:00:00Z".to_string(),
                queued_at: None,
                worktree_path: None,
                worktree_branch: None,
                model: None,
                effort: None,
                agent_profile: None,
                host: Default::default(),
            };
            AgentLogService::init_log(root, logs.to_str(), header).unwrap();
            let path = logs.join(format!("{job}.jsonl"));
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(fifteen_days_ago).unwrap();
        }

        let history = crate::config::types::AgentJobHistoryConfig::default();
        prune_job_logs(&tasks, root, logs.to_str().unwrap(), &history, "none");

        assert!(!logs.join("job-archived.jsonl").exists(), "an archived ticket's 15-day-old job goes");
        assert!(!logs.join("job-malformed.jsonl").exists(), "a 15-day-old job without a valid ticket ID goes");
        assert!(logs.join("job-open.jsonl").exists(), "an open ticket's 15-day-old job stays");
    }
}

#[cfg(test)]
mod dev520_session_events_tests {
    use super::{CostMeter, RunEnd, SessionEvents, TurnControl, TurnSettings, drive_turns};
    use harnessmux::{Event, EventBody, StopReason, Usage};
    use std::io::Write as _;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    struct Idle;

    impl TurnControl for Idle {
        fn name(&self) -> &str {
            "s"
        }

        fn cancel(&self) {}

        fn idle(&self) -> bool {
            true
        }
    }

    fn delta(seq: u64, turn: u64) -> Event {
        event(seq, turn, EventBody::MessageDelta { text: format!("chunk {seq}") })
    }

    fn event(seq: u64, turn: u64, body: EventBody) -> Event {
        Event { v: harnessmux::event::EVENT_VERSION, ts: String::new(), session: "s".into(), project: None, seq, turn: Some(turn), body, raw: None }
    }

    /// Opens `log`, then turn 1 ends with `end` at seq 100 and turn 2 sends 1400 more events (each
    /// written to `written` first) into harnessmux's 1024-event channel before the job reads one, and the session
    /// ends: the channel has dropped turn 1's end, the log has it.
    fn lagged(end: EventBody, log: Result<PathBuf, String>, written: &Path) -> SessionEvents {
        lagged_with(end, log, written, |_| true)
    }

    /// [`lagged`], with only the events `logged` accepts written whole to the log; the others as a broken line.
    fn lagged_with(end: EventBody, log: Result<PathBuf, String>, written: &Path, logged: impl Fn(u64) -> bool) -> SessionEvents {
        let (tx, rx) = tokio::sync::broadcast::channel(1024);
        let (events, _) = SessionEvents::open(log, || rx);
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(written).unwrap();
        let mut end = Some(end);
        for seq in 1..=1500 {
            let event = match seq {
                ..100 => delta(seq, 1),
                100 => event(seq, 1, end.take().unwrap()),
                _ => delta(seq, 2),
            };
            if logged(seq) {
                writeln!(file, "{}", serde_json::to_string(&event).unwrap()).unwrap();
            } else {
                writeln!(file, "{{\"seq\":{seq},").unwrap();
            }
            tx.send(event).unwrap();
        }
        events
    }

    fn finished() -> EventBody {
        EventBody::TurnFinished { stop_reason: StopReason::EndTurn, usage: Usage::default() }
    }

    fn drive(events: &mut SessionEvents, tasks_dir: &Path, job_id: &str) -> RunEnd {
        let usage_source = crate::services::provider_usage::Source { provider: "fake".into(), account: None };
        let settings = TurnSettings {
            first: 1,
            prefixes: &[],
            budget: None,
            stall_timeout_seconds: None,
            agent: "fake",
            agent_session: None,
            link: None,
            usage_source: &usage_source,
            asks_result: false,
        };
        drive_turns(job_id, tasks_dir, &Idle, events, settings, CostMeter::default(), &mut Vec::new())
    }

    #[test]
    fn a_lagging_stream_replays_the_missed_events_from_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let mut events = lagged(finished(), Ok(path.clone()), &path);
        let mut seen = Vec::new();
        while let Ok(Some(event)) = events.next(Duration::from_millis(50)) {
            assert_eq!(event.body.ends_turn(), event.seq == 100);
            seen.push(event.seq);
        }
        assert_eq!(seen, (1..=1500).collect::<Vec<_>>(), "every event once, in order, the turn's end included");
    }

    #[test]
    fn a_job_whose_turn_end_the_stream_dropped_ends_with_the_turns_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("finished.jsonl");
        let mut events = lagged(finished(), Ok(path.clone()), &path);
        assert!(matches!(drive(&mut events, dir.path(), "dev520-test"), RunEnd::Exited(Some(0))));

        let path = dir.path().join("failed.jsonl");
        let mut events = lagged(EventBody::failed("boom"), Ok(path.clone()), &path);
        assert!(matches!(drive(&mut events, dir.path(), "dev520-test"), RunEnd::Exited(Some(1))));
    }

    #[test]
    fn missed_events_lotar_cannot_read_back_fail_the_job() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let mut events = lagged(finished(), Err("no status".into()), &path);
        let RunEnd::Failed(why) = drive(&mut events, dir.path(), "dev520-test") else { panic!("an unknown log fails the job") };
        assert!(why.contains("can't read back") && why.contains("no status"), "{why}");

        // A directory where the log should be: reading it fails.
        let unreadable = dir.path().join("unreadable");
        std::fs::create_dir(&unreadable).unwrap();
        let mut events = lagged(finished(), Ok(unreadable), &path);
        let RunEnd::Failed(why) = drive(&mut events, dir.path(), "dev520-test") else { panic!("an unreadable log fails the job") };
        assert!(why.contains("can't read back"), "{why}");

        // harnessmux hasn't created the log, or another one is written.
        let mut events = lagged(finished(), Ok(dir.path().join("missing.jsonl")), &path);
        let RunEnd::Failed(why) = drive(&mut events, dir.path(), "dev520-test") else { panic!("a missing log fails the job") };
        assert!(why.contains("doesn't have them"), "{why}");

        // A broken line where turn 1's end should be: the gap shows.
        let broken = dir.path().join("broken.jsonl");
        let mut events = lagged_with(finished(), Ok(broken.clone()), &broken, |seq| seq != 100);
        let RunEnd::Failed(why) = drive(&mut events, dir.path(), "dev520-test") else { panic!("a log with a gap fails the job") };
        assert!(why.contains("events 100 to 100"), "{why}");

        // Broken lines from the first event through turn 1's end: the gap before the first event lotar sees shows too.
        let broken = dir.path().join("broken-start.jsonl");
        let mut events = lagged_with(finished(), Ok(broken.clone()), &broken, |seq| seq > 100);
        let RunEnd::Failed(why) = drive(&mut events, dir.path(), "dev520-test") else { panic!("a log missing its first events fails the job") };
        assert!(why.contains("events 1 to 100"), "{why}");
    }

    /// The log holds earlier turns when the job opens it, and events come while it subscribes (in the log only).
    #[test]
    fn events_start_after_the_logs_last_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let write = |seqs: std::ops::RangeInclusive<u64>| {
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
            for seq in seqs {
                writeln!(file, "{}", serde_json::to_string(&delta(seq, 1)).unwrap()).unwrap();
            }
        };
        write(1..=10);
        let (tx, rx) = tokio::sync::broadcast::channel(1024);
        let (mut events, earlier) = SessionEvents::open(Ok(path.clone()), || {
            write(11..=15);
            rx
        });
        assert_eq!(earlier.iter().map(|event| event.seq).collect::<Vec<_>>(), (1..=10).collect::<Vec<_>>(), "what the session logged before");
        let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        for seq in 16..=1515 {
            let event = delta(seq, 2);
            writeln!(file, "{}", serde_json::to_string(&event).unwrap()).unwrap();
            tx.send(event).unwrap();
        }
        drop(tx);
        let mut seen = Vec::new();
        while let Ok(Some(event)) = events.next(Duration::from_millis(50)) {
            seen.push(event.seq);
        }
        assert_eq!(seen, (11..=1515).collect::<Vec<_>>());
    }

    /// A lotar that took the job over owns the session now; harnessmux's new owner counts on from the count the old one
    /// last saved, below the log's last seq (DEV-510's takeover). Its events are new all the same.
    #[test]
    fn a_new_owner_that_numbers_events_again_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
        for seq in 1..=3 {
            writeln!(file, "{}", serde_json::to_string(&delta(seq, 1)).unwrap()).unwrap();
        }
        let (tx, rx) = tokio::sync::broadcast::channel(1024);
        let (mut events, _) = SessionEvents::open(Ok(path.clone()), || rx);
        for event in [delta(2, 2), event(3, 2, EventBody::failed("boom"))] {
            writeln!(file, "{}", serde_json::to_string(&event).unwrap()).unwrap();
            tx.send(event).unwrap();
        }
        let mut seen = Vec::new();
        while let Ok(Some(event)) = events.next(Duration::from_millis(50)) {
            seen.push((event.seq, event.turn));
        }
        assert_eq!(seen, [(2, Some(2)), (3, Some(2))]);
    }

    /// harnessmux still shows the turn when the job asks, so the job waits for the next event.
    struct Busy;

    impl TurnControl for Busy {
        fn name(&self) -> &str {
            "s"
        }

        fn cancel(&self) {}

        fn idle(&self) -> bool {
            false
        }
    }

    /// `bodies` from seq 1 in turn 1, then the session ends idle.
    fn ends_idle_after(bodies: Vec<EventBody>, tasks_dir: &Path) -> RunEnd {
        let (tx, rx) = tokio::sync::broadcast::channel(16);
        let (mut events, _) = SessionEvents::open(Err("no log".into()), || rx);
        let mut seq = 0;
        for body in bodies {
            seq += 1;
            tx.send(event(seq, 1, body)).unwrap();
        }
        tx.send(Event { turn: None, ..event(seq + 1, 1, EventBody::SessionEnded { reason: "idle".into() }) }).unwrap();
        let usage_source = crate::services::provider_usage::Source { provider: "fake".into(), account: None };
        let settings = TurnSettings {
            first: 1,
            prefixes: &[],
            budget: None,
            stall_timeout_seconds: None,
            agent: "fake",
            agent_session: None,
            link: None,
            usage_source: &usage_source,
            asks_result: false,
        };
        drive_turns("dev644-test", tasks_dir, &Busy, &mut events, settings, CostMeter::default(), &mut Vec::new())
    }

    #[test]
    fn a_session_that_ends_idle_after_its_turn_ended_keeps_the_turns_outcome() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(ends_idle_after(vec![finished()], dir.path()), RunEnd::Exited(Some(0))));
        let failed = EventBody::failed("boom");
        assert!(matches!(ends_idle_after(vec![failed], dir.path()), RunEnd::Exited(Some(1))));

        // A turn that started and didn't end: the session's end fails the job.
        let RunEnd::Failed(why) = ends_idle_after(vec![finished(), EventBody::TurnStarted { prompt: "more".into() }], dir.path()) else {
            panic!("a session that ends during a turn fails the job")
        };
        assert!(why.contains("ended: idle"), "{why}");
        let RunEnd::Failed(_) = ends_idle_after(vec![], dir.path()) else { panic!("a session that ends before the first turn ends fails the job") };
    }

    /// The agent's usage window goes to `lotar usage` (DEV-862).
    #[test]
    fn a_usage_window_the_agent_reports_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        // nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path()) };
        let limit = harnessmux::RateLimit {
            status: "allowed_warning".into(),
            window: Some("seven_day".into()),
            resets_at: Some("2026-12-01T16:00:00.000Z".into()),
            utilization: Some(0.89),
        };
        let usage = EventBody::Usage(Usage { rate_limit: Some(limit), ..Usage::default() });
        assert!(matches!(ends_idle_after(vec![usage, finished()], dir.path()), RunEnd::Exited(Some(0))));
        let readings = crate::services::provider_usage::readings().unwrap();
        let [reading] = readings.as_slice() else { panic!("one reading: {readings:?}") };
        assert_eq!((reading.provider.as_str(), reading.window.as_deref(), reading.used_percent), ("fake", Some("seven_day"), Some(89.0)));
        assert_eq!((reading.resets_at.as_deref(), reading.job_id.as_deref()), (Some("2026-12-01T16:00:00.000Z"), Some("dev644-test")));
    }

    /// A turn that fails on a usage limit keeps its error as the job's last message, which becomes its summary;
    /// the note that the budget went unchecked is in the log only (DEV-704).
    #[test]
    fn a_failed_turns_error_stays_the_last_message_when_no_cost_came() {
        let dir = tempfile::tempdir().unwrap();
        let job_id = "job-dev704-limit";
        super::JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.to_string(), super::tests::unit_job_state(job_id));
        let error = "Internal error: You've hit your 5-hour limit · resets 6pm (America/Los_Angeles)";
        let (tx, rx) = tokio::sync::broadcast::channel(16);
        let (mut events, _) = SessionEvents::open(Err("no log".into()), || rx);
        tx.send(event(1, 1, EventBody::failed(error))).unwrap();
        tx.send(Event { turn: None, ..event(2, 1, EventBody::SessionEnded { reason: "idle".into() }) }).unwrap();
        let usage_source = crate::services::provider_usage::Source { provider: "fake".into(), account: None };
        let settings = TurnSettings {
            first: 1,
            prefixes: &[],
            budget: Some(5.0),
            stall_timeout_seconds: None,
            agent: "fake",
            agent_session: None,
            link: None,
            usage_source: &usage_source,
            asks_result: false,
        };
        let end = drive_turns(job_id, dir.path(), &Busy, &mut events, settings, CostMeter::default(), &mut Vec::new());
        let state = super::JOB_REGISTRY.lock().unwrap().jobs.remove(job_id).unwrap();
        assert!(matches!(end, RunEnd::Exited(Some(1))));
        assert_eq!(state.record.last_message.as_deref(), Some(error));
        let messages = state.events.iter().filter_map(|entry| entry.message.as_deref()).collect::<Vec<_>>();
        assert_eq!(messages, [error, "The agent reported no cost, so the profile's max_budget_usd was not checked."]);
    }

    /// A t3 job's turn: its `{summary}` result is the job's last message, the reply stays in the log; without one the
    /// reply is, also after harnessmux's notice, and the log says so (DEV-877). Milestones are in the log.
    fn t3_turn(job_id: &str, output: Option<serde_json::Value>) -> super::AgentJobState {
        let dir = tempfile::tempdir().unwrap();
        super::JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.to_string(), super::tests::unit_job_state(job_id));
        let (tx, rx) = tokio::sync::broadcast::channel(16);
        let (mut events, _) = SessionEvents::open(Err("no log".into()), || rx);
        let milestone =
            EventBody::Milestone { name: "thread.run_settled".into(), run: Some("run:1".into()), outcome: Some("completed".into()), request: None, kind: None };
        let mut bodies = vec![milestone, EventBody::Message { text: "Fixed it.\n\nAll tests pass.".into() }];
        match output {
            Some(output) => bodies.push(EventBody::Output { output }),
            None => bodies.push(EventBody::Notice { text: "The T3 Code thread's run submitted no result for its output schema".into() }),
        }
        bodies.push(finished());
        for (seq, body) in (1..).zip(bodies) {
            tx.send(event(seq, 1, body)).unwrap();
        }
        let usage_source = crate::services::provider_usage::Source { provider: "fake".into(), account: None };
        let settings = TurnSettings {
            first: 1,
            prefixes: &[],
            budget: None,
            stall_timeout_seconds: None,
            agent: "t3",
            agent_session: None,
            link: None,
            usage_source: &usage_source,
            asks_result: true,
        };
        assert!(matches!(drive_turns(job_id, dir.path(), &Idle, &mut events, settings, CostMeter::default(), &mut Vec::new()), RunEnd::Exited(Some(0))));
        super::JOB_REGISTRY.lock().unwrap().jobs.remove(job_id).unwrap()
    }

    #[test]
    fn a_t3_turns_submitted_summary_is_the_jobs_last_message() {
        let state = t3_turn("job-dev877-summary", Some(serde_json::json!({"summary": " Fixed the parser; DEV-1 is Done. "})));
        assert_eq!(state.record.last_message.as_deref(), Some("Fixed the parser; DEV-1 is Done."));
        let logged = state.events.iter().map(|entry| (entry.kind.as_str(), entry.message.as_deref().unwrap_or_default())).collect::<Vec<_>>();
        assert_eq!(
            logged,
            [
                ("agent_job_progress", "T3 Code milestone thread.run_settled: run run:1, outcome completed"),
                ("agent_job_message", "Fixed it.\n\nAll tests pass."),
                ("agent_job_progress", "The agent's summary: Fixed the parser; DEV-1 is Done."),
            ]
        );
    }

    #[test]
    fn a_t3_turn_without_a_summary_keeps_its_reply_as_the_last_message() {
        for output in [None, Some(serde_json::json!({"summary": "  "})), Some(serde_json::json!({"status": "Done"}))] {
            let state = t3_turn("job-dev877-missing", output);
            assert_eq!(state.record.last_message.as_deref(), Some("Fixed it.\n\nAll tests pass."));
            let last = state.events.last().and_then(|entry| entry.message.as_deref()).unwrap_or_default();
            assert!(last.starts_with("The agent submitted no result with a summary"), "{last}");
        }
    }

    /// DEV-766: tool calls are `agent_job_tool` entries with what the raw ACP update holds, thinking is
    /// `agent_job_thought` by paragraph, and the context window is the job's latest.
    #[test]
    fn tool_calls_thinking_and_the_context_window_reach_the_job_and_its_log() {
        let dir = tempfile::tempdir().unwrap();
        let job_id = "job-dev766-tools";
        let mut state = super::tests::unit_job_state(job_id);
        state.record.workspace_root = dir.path().to_path_buf();
        state.record.agent_logs_dir = Some("logs".to_string());
        let header = crate::services::agent_log_service::JobLogHeader {
            job_id: job_id.to_string(),
            ticket_id: "DEV-1".to_string(),
            runner: "claude".to_string(),
            created_at: "2026-11-21T00:00:00Z".to_string(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: None,
            host: Default::default(),
        };
        super::AgentLogService::init_log(dir.path(), Some("logs"), header).unwrap();
        super::JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.to_string(), state);

        let usage = |used| EventBody::Usage(Usage { context_used: Some(used), context_size: Some(200_000), ..Usage::default() });
        let mut bodies = vec![
            usage(29_310),
            EventBody::ThoughtDelta { text: "Look at the diff first.\n\nThen ".into() },
            EventBody::ThoughtDelta { text: "the tests.".into() },
            EventBody::Plan {
                entries: vec![
                    harnessmux::PlanEntry { content: "Read the diff".into(), status: "completed".into(), priority: "high".into() },
                    harnessmux::PlanEntry { content: "Run the tests".into(), status: "in_progress".into(), priority: String::new() },
                ],
            },
        ];
        // 40 Claude Bash calls as harnessmux 0.3 sends them: the command only in `tool.updated`, long coloured output
        // cut at harnessmux's 16 KB.
        let output = harnessmux::acp_map::cap_output(&format!("```console\n\u{1b}[32m{}\u{1b}[0m\n```", "x".repeat(20_000)), 0);
        for call in 0..40 {
            let id = format!("toolu_{call}");
            let command = format!("cargo test case_{call}");
            bodies.push(EventBody::ToolStarted { id: id.clone(), title: "Terminal".into(), kind: Some("execute".into()), input: None, locations: Vec::new() });
            let input = Some(serde_json::json!({"command": command}));
            bodies.push(EventBody::ToolUpdated { id: id.clone(), title: Some(command.clone()), kind: None, input, locations: Vec::new() });
            let input = Some(serde_json::json!({"command": command, "description": "Run one test"}));
            bodies.push(EventBody::ToolUpdated { id: id.clone(), title: None, kind: None, input, locations: Vec::new() });
            bodies.push(EventBody::ToolFinished { id, status: "completed".into(), title: None, output: Some(output.clone()) });
        }
        let input = Some(serde_json::json!({"command": "cat nope", "cwd": "/w"}));
        bodies.push(EventBody::ToolStarted { id: "exec-1".into(), title: "cat nope".into(), kind: Some("execute".into()), input, locations: Vec::new() });
        bodies.push(EventBody::ToolFinished { id: "exec-1".into(), status: "failed".into(), title: None, output: Some("error: no such file".into()) });
        bodies.push(EventBody::Plan { entries: Vec::new() });
        bodies.push(usage(31_000));
        bodies.push(finished());

        let (tx, rx) = tokio::sync::broadcast::channel(256);
        let (mut events, _) = SessionEvents::open(Err("no log".into()), || rx);
        for (seq, body) in (1..).zip(bodies) {
            tx.send(Event { ts: format!("2026-11-21T21:00:{:02}.000Z", seq % 60), ..event(seq, 1, body) }).unwrap();
        }
        let end = drive(&mut events, dir.path(), job_id);
        let state = super::JOB_REGISTRY.lock().unwrap().jobs.remove(job_id).unwrap();
        assert!(matches!(end, RunEnd::Exited(Some(0))));

        let usage = state.record.usage.unwrap();
        assert_eq!((usage.context_used, usage.context_size), (Some(31_000), Some(200_000)), "the latest report, not a sum");
        let thoughts = state.events.iter().filter(|e| e.kind == "agent_job_thought").filter_map(|e| e.message.as_deref()).collect::<Vec<_>>();
        assert_eq!(thoughts, ["Look at the diff first.", "Then the tests."], "by paragraph, the rest before the first tool");

        let log = std::fs::read_to_string(dir.path().join("logs").join(format!("{job_id}.jsonl"))).unwrap();
        assert!(log.len() < 200 * 1024, "40 tool calls with long output: {} bytes", log.len());
        let lines: Vec<crate::services::agent_log_service::JobLogEntry> =
            log.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok()).filter_map(|line| serde_json::from_value(line).ok()).collect();
        let plans: Vec<_> = lines.iter().filter(|line| line.kind == "agent_job_plan").collect();
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].message.as_deref(), Some("- [x] Read the diff\n- [ ] Run the tests (in progress)"));
        let plan = plans[0].plan.as_deref().unwrap();
        assert_eq!((plan[1].content.as_str(), plan[1].status.as_str(), plan[0].priority.as_str()), ("Run the tests", "in_progress", "high"));
        assert_eq!((plans[1].message.as_deref(), plans[1].plan.as_deref()), (Some("Plan cleared"), Some(&[][..])));

        let entries: Vec<_> = lines.iter().filter(|line| line.kind == "agent_job_tool").collect();
        assert_eq!(entries.len(), 122, "per Claude call a start, one update that names the command and an end");
        let named = entries[1].tool.as_ref().unwrap();
        assert_eq!((entries[1].message.as_deref(), named.status.as_str()), (Some("cargo test case_0"), "running"));
        let first_end = entries[2].tool.as_ref().unwrap();
        assert_eq!(
            (first_end.status.as_str(), first_end.title.as_str(), first_end.input.as_deref()),
            ("completed", "cargo test case_0", Some("cargo test case_0"))
        );
        assert_eq!(first_end.raw_input.as_deref(), Some(r#"{"command":"cargo test case_0","description":"Run one test"}"#));
        assert_eq!(first_end.output.as_deref().map(str::len), Some(super::tools::OUTPUT_LIMIT));
        assert!(!first_end.output.as_deref().unwrap().contains('\u{1b}') && !first_end.output.as_deref().unwrap().starts_with("```"));
        assert!(first_end.output_bytes.is_some_and(|bytes| (20_000..20_020).contains(&bytes)), "{:?}", first_end.output_bytes);
        assert_eq!(first_end.started_at.as_deref(), Some("2026-11-21T21:00:05.000Z"));
        let failed = entries.last().unwrap();
        assert_eq!(failed.message.as_deref(), Some("Failed: cat nope"));
        let tool = failed.tool.as_ref().unwrap();
        assert_eq!((tool.input.as_deref(), tool.output.as_deref()), (Some("cat nope"), Some("error: no such file")));
    }
}

#[cfg(test)]
mod dev853_job_reporter_tests {
    use super::*;
    use crate::config::types::GlobalConfig;
    use tempfile::tempdir;

    fn profile_of(runner: &str, provider: Option<&str>, env: &[(&str, &str)]) -> AgentProfileDetail {
        AgentProfileDetail {
            runner: runner.to_string(),
            provider: provider.map(str::to_string),
            env: env.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_job_env_names_the_agent_as_reporter_unless_its_profile_does() {
        let dir = tempdir().unwrap();
        let config = ResolvedConfig::from_global(GlobalConfig::default());
        let reporter = |runner: &str, kind: AgentRunnerKind, env: &[(&str, &str)]| {
            job_env("job-1", dir.path(), "NONE-1", &config, &profile_of(runner, None, env), kind).remove(REPORTER_VAR)
        };
        assert_eq!(reporter("claude", AgentRunnerKind::Claude, &[]).as_deref(), Some("claude"));
        assert_eq!(reporter("codex", AgentRunnerKind::Codex, &[]).as_deref(), Some("codex"));
        assert_eq!(reporter("codex", AgentRunnerKind::Codex, &[(REPORTER_VAR, "reviewer-bot")]).as_deref(), Some("reviewer-bot"));
        assert_eq!(reporter("command", AgentRunnerKind::Command, &[]), None);
        assert_eq!(reporter("command", AgentRunnerKind::Command, &[(REPORTER_VAR, "script")]).as_deref(), Some("script"));
    }

    #[test]
    fn a_t3_job_reporter_is_its_providers_agent() {
        let reporter = |provider: Option<&str>, env: &[(&str, &str)]| job_reporter(&profile_of("t3", provider, env), AgentRunnerKind::T3);
        assert_eq!(reporter(Some("claudeAgent"), &[]).as_deref(), Some("claude"));
        assert_eq!(reporter(Some("codex"), &[]).as_deref(), Some("codex"));
        assert_eq!(reporter(Some("Cursor"), &[]).as_deref(), Some("cursor"));
        assert_eq!(reporter(None, &[]), None);
        assert_eq!(reporter(Some("codex"), &[(REPORTER_VAR, "Jane Doe")]).as_deref(), Some("Jane Doe"));
    }

    #[test]
    fn t3_thread_notes_tell_the_agent_its_reporter() {
        let dir = tempdir().unwrap();
        let config = ResolvedConfig::from_global(GlobalConfig::default());
        let notes = |reporter| t3_thread_notes(dir.path(), &config, "NONE-1", true, reporter);
        assert!(notes(Some("claude")).contains("Put `LOTAR_DEFAULT_REPORTER=claude` in front of every lotar command"), "{}", notes(Some("claude")));
        assert!(notes(Some("Jane O'Doe")).contains("`LOTAR_DEFAULT_REPORTER='Jane O'\\''Doe'`"), "{}", notes(Some("Jane O'Doe")));
        assert!(notes(None).contains("`LOTAR_DEFAULT_REPORTER=<your agent name>` (`claude`, `codex`)"), "{}", notes(None));
        assert!(!notes(Some("")).contains(REPORTER_VAR), "{}", notes(Some("")));
    }
}

#[cfg(test)]
mod dev782_logged_question_tests {
    use super::saved_job_dto;
    /// DEV-782: a logged job another process runs reports the question its last event asks, without options;
    /// a later event, an end or no live process clears it.
    #[test]
    fn a_logged_job_reports_the_question_its_last_event_asks() {
        use crate::services::agent_log_service::{JobLogEntry, JobLogHeader, JobStatusLine, SavedJob};
        let event = |kind: &str, message: &str| -> JobLogEntry {
            serde_json::from_value(serde_json::json!({"kind": kind, "at": "2026-11-22T10:00:00Z", "message": message})).expect("event")
        };
        let header: JobLogHeader =
            serde_json::from_value(serde_json::json!({"job_id": "job-1", "ticket_id": "DEV-1", "runner": "claude", "created_at": "2026-11-22T10:00:00Z"}))
                .expect("header");
        let asks = vec![event("agent_job_started", ""), event("agent_job_question", "Run ls? (Allow, Reject)")];
        let job = |events: Vec<JobLogEntry>, status: Option<JobStatusLine>, running: bool| {
            saved_job_dto(&SavedJob { header: header.clone(), events, status }, running).question
        };

        let question = job(asks.clone(), None, true).expect("the job asks");
        assert_eq!(question.title, "Run ls? (Allow, Reject)");
        assert!(question.options.is_empty() && question.request.is_empty(), "only the job's own process can answer: {question:?}");

        for later in ["agent_job_progress", "agent_job_message", "agent_job_tool"] {
            let mut events = asks.clone();
            events.push(event(later, "Run ls?: allow (owner)"));
            assert!(job(events, None, true).is_none(), "{later} after the question clears it");
        }
        let ended: JobStatusLine = serde_json::from_value(serde_json::json!({"status": "completed", "at": "2026-11-22T10:01:00Z"})).expect("status");
        assert!(job(asks.clone(), Some(ended), true).is_none(), "an end status clears it");
        assert!(job(asks, None, false).is_none(), "a job no live process holds asks nothing");
    }
}

#[cfg(test)]
mod turn_usage_tests {
    use super::turn_usage;

    fn usage(input: u64, read: u64, output: u64) -> harnessmux::Usage {
        harnessmux::Usage { input_tokens: Some(input), cached_input_tokens: Some(read), output_tokens: Some(output), ..Default::default() }
    }

    /// DEV-1006: the counts of harnessmux 0.5.0's recordings (`copilot-one-turn`, `claude-two-turns`, `codex-two-turns`).
    #[test]
    fn input_holds_the_whole_prompt_for_each_agent() {
        let copilot = turn_usage("copilot", &usage(16_148, 0, 5), Some(16_145));
        assert_eq!((copilot.input_tokens, copilot.cached_input_tokens, copilot.cache_write_tokens), (Some(16_148), Some(0), Some(16_145)));
        let claude = turn_usage("claude", &usage(2, 27_392, 56), Some(11_520));
        assert_eq!(claude.input_tokens, Some(38_914));
        let codex = turn_usage("codex", &usage(12_919, 13_440, 5), Some(0));
        assert_eq!(codex.input_tokens, Some(26_359));
        assert_eq!(turn_usage("claude", &harnessmux::Usage::default(), None).input_tokens, None);
    }
}

#[cfg(test)]
mod dev1022_saved_last_message_tests {
    use super::saved_job_dto;
    /// DEV-1022: a takeover or stall note after progress leaves the snapshot's last message on that progress.
    #[test]
    fn takeover_and_stall_notes_keep_the_progress_line_as_last_message() {
        use crate::services::agent_log_service::{JobLogEntry, JobLogHeader, SavedJob};
        let event = |kind: &str, message: &str| -> JobLogEntry {
            serde_json::from_value(serde_json::json!({"kind": kind, "at": "2026-12-03T10:00:00Z", "message": message})).expect("event")
        };
        let header: JobLogHeader =
            serde_json::from_value(serde_json::json!({"job_id": "job-1", "ticket_id": "DEV-1", "runner": "claude", "created_at": "2026-12-03T10:00:00Z"}))
                .expect("header");
        let last_message = |events: Vec<JobLogEntry>| saved_job_dto(&SavedJob { header: header.clone(), events, status: None }, true).last_message;

        let progress = vec![event("agent_job_started", ""), event("agent_job_progress", "Running the tests")];
        for notes in [vec!["agent_job_orphaned"], vec!["agent_job_stalled"], vec!["agent_job_orphaned", "agent_job_stalled"]] {
            let mut events = progress.clone();
            events.extend(notes.iter().map(|kind| event(kind, "a note")));
            assert_eq!(last_message(events).as_deref(), Some("Running the tests"), "{notes:?}");
        }
        let mut events = progress;
        events.push(event("agent_job_orphaned", "a note"));
        events.push(event("agent_job_progress", "Fixing the parser"));
        assert_eq!(last_message(events).as_deref(), Some("Fixing the parser"), "progress after a takeover is the last message");
    }
}
