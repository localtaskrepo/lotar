//! In-memory job registry: statics, job state and records, pending jobs, cleanup claims.

use super::*;

pub(super) const EVENT_LOG_LIMIT: usize = 200;
/// How long a runner's descendants may keep its output streams busy after it exits.
pub(super) const OUTPUT_DRAIN_LIMIT: Duration = Duration::from_secs(5);
pub(super) const DEFAULT_AGENT_INSTRUCTIONS: &str = include_str!(concat!(env!("LOTAR_DOCS_DIR"), "/help/agent-instructions.md"));

pub(super) static JOB_COUNTER: AtomicU64 = AtomicU64::new(1);
pub(super) static ORCHESTRATOR_MODE: LazyLock<Mutex<AgentOrchestratorMode>> = LazyLock::new(|| Mutex::new(AgentOrchestratorMode::Standalone));
pub static JOB_REGISTRY: LazyLock<Registry> = LazyLock::new(|| {
    Registry(Mutex::new(JobRegistry {
        jobs: HashMap::new(),
        active_by_ticket: HashMap::new(),
        cleaning: HashSet::new(),
        pending_queue: VecDeque::new(),
        running_count: 0,
        max_parallel_jobs: None,
        exiting: false,
        upgrading: false,
    }))
});

/// The job registry. Worktree cleanup holds it through git, so a thread that
/// holds a task or sprint lock must not wait for it (DEV-643, DEV-815).
pub struct Registry(pub Mutex<JobRegistry>);

impl Registry {
    pub fn lock(&self) -> std::sync::LockResult<RegistryGuard<'_>> {
        crate::storage::safety::check_no_storage_lock("waiting for the job registry");
        self.0.lock().map(RegistryGuard::new).map_err(|err| PoisonError::new(RegistryGuard::new(err.into_inner())))
    }
}

/// The held job registry. Every web request that lists jobs waits for it, so
/// its holder never waits for a free process (DEV-2486).
pub struct RegistryGuard<'a> {
    registry: MutexGuard<'a, JobRegistry>,
    _no_wait: crate::utils::spawn::NoStartPatience,
}

impl<'a> RegistryGuard<'a> {
    fn new(registry: MutexGuard<'a, JobRegistry>) -> Self {
        Self { registry, _no_wait: crate::utils::spawn::NoStartPatience::new() }
    }
}

impl std::ops::Deref for RegistryGuard<'_> {
    type Target = JobRegistry;

    fn deref(&self) -> &JobRegistry {
        &self.registry
    }
}

impl std::ops::DerefMut for RegistryGuard<'_> {
    fn deref_mut(&mut self) -> &mut JobRegistry {
        &mut self.registry
    }
}

/// Signalled when a `CleanupClaim` ends.
pub(super) static CLEANUP_FINISHED: Condvar = Condvar::new();
/// Event log lines queued under `JOB_REGISTRY` in sequence order and written
/// once it is released, so file I/O never holds up other jobs (DEV-521).
pub(super) static EVENT_LOG_QUEUE: Mutex<VecDeque<QueuedLogEvent>> = Mutex::new(VecDeque::new());
/// Held while queued lines are written, so they reach the files in order.
pub(super) static EVENT_LOG_WRITER: Mutex<()> = Mutex::new(());

pub(super) struct QueuedLogEvent {
    pub(super) workspace_root: std::path::PathBuf,
    pub(super) logs_dir: Option<String>,
    pub(super) job_id: String,
    pub(super) entry: crate::services::agent_log_service::JobLogEntry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentJobStatus {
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
    pub fn as_str(&self) -> &'static str {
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
pub struct AgentJobRecord {
    pub id: String,
    pub ticket_id: String,
    pub tasks_dir: std::path::PathBuf,
    /// Workspace root directory (parent of tasks_dir)
    pub workspace_root: std::path::PathBuf,
    /// Optional logs directory from config (agent_logs_dir)
    pub agent_logs_dir: Option<String>,
    pub runner: String,
    pub agent_profile: Option<String>,
    pub status: AgentJobStatus,
    pub created_at: String,
    pub queued_at: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub exit_code: Option<i32>,
    pub last_message: Option<String>,
    /// When the agent reported `last_message`, by [`super::saved::shows_as_last_message`] (DEV-1362).
    pub last_message_at: Option<String>,
    pub summary: Option<String>,
    pub session_id: Option<String>,
    pub worktree_path: Option<String>,
    pub worktree_branch: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub usage: Option<crate::api_types::AgentJobUsage>,
    pub incomplete_token_usage: bool,
    pub question: Option<crate::api_types::AgentJobQuestion>,
    pub stalled_since: Option<String>,
    pub is_merge_job: bool,
}

/// What a running job's agent runs as.
pub enum AgentJobRuntime {
    /// A `command` runner's process.
    Process(Arc<Mutex<Child>>),
    /// The harnessmux session of every other runner (DEV-503).
    Session(harnessmux::Session),
}

/// Without feature `machine` nothing reads usage. The field that holds it stays,
/// so a crate built without the feature can still fill an [`AgentJobState`] of a
/// lotar-agent built with it (DEV-2436).
#[cfg(feature = "machine")]
pub type AntigravityReadings = Vec<crate::services::provider_usage::UsageReading>;
#[cfg(not(feature = "machine"))]
pub type AntigravityReadings = std::convert::Infallible;

pub struct AgentJobState {
    pub record: AgentJobRecord,
    pub events: Vec<AgentJobEvent>,
    /// Per-job lifetime event counter; survives in-memory event truncation so
    /// sequences are never reused even after EVENT_LOG_LIMIT trimming.
    pub next_sequence: u64,
    /// Output lines of a `command` runner so far: the stall watch's sign of
    /// the agent, apart from lotar's own log notes (DEV-1207).
    pub agent_signs: u64,
    pub runtime: Option<AgentJobRuntime>,
    pub cancellation_finalized: bool,
    /// The runner reported a failure in its output (an error result, a
    /// failed turn), so the job fails even if the process exits 0.
    pub runner_failed: bool,
    /// The runner's own reports of a failed turn (harnessmux `TurnFailed`,
    /// with its kind and reset time), apart from the agent's words: a usage
    /// limit is read only from these, so an agent that talked about a rate
    /// limit doesn't pause (DEV-584, DEV-711).
    pub runner_errors: Vec<harnessmux::Failure>,
    /// A worker thread runs the job; it clears this only after the job's
    /// end automation, context and worktree cleanup (DEV-322).
    pub worker_running: bool,
    /// The main checkout's commit when a merge job started, so its end
    /// knows which of main's commits the job landed (DEV-411).
    pub main_head_at_start: Option<String>,
    /// For a commit retry, when the paused job's first run started: a merge
    /// job counts check reports since then, not since the retry (DEV-793).
    pub checks_since: Option<String>,
    /// The ticket's assignee once the job's start rules ran, so its end
    /// sees whether the agent handed the ticket back (DEV-516) or something
    /// moved it on while it ran (DEV-566).
    pub assignee_at_start: Option<Option<String>>,
    /// The request that started the job, for its retry after a pause.
    pub request: Option<AgentJobCreateRequest>,
    /// The request before a usage fallback moved the job to another
    /// provider: its retry after a pause takes the profile's usual route
    /// again, not the fallback's provider (DEV-963).
    pub unrouted_request: Option<AgentJobCreateRequest>,
    /// The job goes to its usage fallback no earlier than this: an earlier
    /// run hit the fallback provider's usage limit (DEV-963).
    pub fallback_not_before: Option<String>,
    /// The fallback providers whose limits the job hit, each kept off until
    /// its reset (DEV-1092).
    pub fallback_limited: Vec<FallbackLimit>,
    /// The job log's note when the queue moved the job to its profile's
    /// usage fallback (DEV-986): set where that is decided, never inferred
    /// from the provider a request names.
    pub fallback_note: Option<String>,
    /// The job only retries a paused job's commit (DEV-604).
    pub commit_retry: Option<CommitRetry>,
    /// The status and assignee change of the paused job this one retries.
    pub carried_outcome: Option<CarriedOutcome>,
    /// The job retries one paused on a usage limit (DEV-833): a t3 job
    /// continues that job's thread, however long it was idle.
    pub after_limit: bool,
    /// Whether it commits and its provider, which say the pauses that hold
    /// it ([`job_commits_with`], [`job_provider`]).
    pub scope: JobScope,
    /// Quota readings already probed from `agy usage --json` when the session ended,
    /// reused by `usage_limit_pause` so a paused job probes Antigravity at most once.
    pub antigravity_usage: Option<AntigravityReadings>,
    /// The job handed its ticket back because its work isn't on the Mac
    /// (DEV-901, DEV-998): it fails, and neither a usage limit nor a queue
    /// pause runs it again.
    pub handed_back: bool,
    /// The queue entry the queue worker started the job from, until the
    /// runner launches: the entry stays taken in the queue till then, and
    /// goes back in its place when a usage hold takes the job's provider
    /// before that (DEV-964).
    pub queue_entry: Option<AgentQueueEntry>,
    /// A merge job waits for its CI run (DEV-1079), the network
    /// (DEV-2286) or the load to fall (DEV-2312): meanwhile it doesn't hold the merge slot, so other merges
    /// start and check at once. It takes the slot back before it lands or
    /// hands off.
    pub merge_slot_freed: bool,
    /// The merge job's checks began, and neither the job has ended nor its
    /// agent's session runs: an upgrade exit waits for it (DEV-2523).
    pub checks_begun: bool,
}

/// Data needed to start a queued job when a slot becomes available
pub struct PendingJob {
    pub(super) job_id: String,
    pub(super) runner_kind: AgentRunnerKind,
    pub(super) profile: AgentProfileDetail,
    pub(super) tasks_dir: std::path::PathBuf,
    pub ticket_id: String,
    /// Built at create; the start builds them again from the ticket and
    /// `request` ([`PendingJob::current_prompt`]).
    pub(super) prompt: JobPrompt,
    pub(super) user_prompt: String,
    /// The request text as asked, `${{ticket.title}}` not yet filled.
    pub(super) request: String,
    pub(super) agent: Option<String>,
    pub(super) config: ResolvedConfig,
    pub(super) is_merge_job: bool,
    pub(super) scope: JobScope,
    /// What the start checks the ticket against, as the queue file's
    /// worker does (DEV-1438): the entry, and the ticket's assignee when
    /// the job was queued.
    pub(super) queued_as: AgentQueueEntry,
    pub(super) assignee_at_queue: Option<String>,
}

impl PendingJob {
    /// The prompt from the ticket as it is now: a job can wait in the queue
    /// for hours, and its title, ticket context and comments change meanwhile
    /// (DEV-870). Its settings are [`PendingJob::current_profile`]'s. When the
    /// ticket or instructions can't be read, the prompt built at create.
    /// Returns the prompt and the request text with the current title.
    pub(super) fn current_prompt(&self) -> (JobPrompt, String) {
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

    /// The job's config, profile and runner as they are now (DEV-1381): a
    /// job can wait in this process's memory for hours, and meanwhile its
    /// profile moves to another runner, model or usage fallback, or `lotar
    /// trust` lets it run. Resolved as the job's start resolves them: the
    /// run's own settings in `req` win over the profile, and the profile
    /// keeps off the ticket's fix provider (`avoid_author`, DEV-1368).
    /// `configs` holds the configs a dispatch round read already. `None`
    /// keeps the settings it was queued with: the config or profile no
    /// longer resolves, or no provider is left.
    pub(super) fn current_profile(
        &self,
        req: &AgentJobCreateRequest,
        queued: Option<&AgentQueueEntry>,
        configs: &mut HashMap<std::path::PathBuf, Option<ResolvedConfig>>,
    ) -> Option<(ResolvedConfig, AgentProfileDetail, AgentRunnerKind)> {
        let project = crate::storage::TaskId::parse(&self.ticket_id).ok()?.project;
        let config = configs
            .entry(self.tasks_dir.join(&project))
            .or_insert_with(|| crate::config::resolution::config_for_project(&self.tasks_dir, Some(&project)).ok())
            .clone()?;
        let mut profile = resolve_queued_profile(&config, req, queued).ok()?;
        ensure_profile_trusted(&self.tasks_dir, req).ok()?;
        let t3_default = if avoids_ticket_author(&self.tasks_dir, &self.ticket_id, &profile) {
            queued
                .and_then(|entry| entry.t3_default.clone())
                .or_else(|| runner_backend_named(&profile.runner).default_model(&self.tasks_dir, &profile, &[], true))
        } else {
            None
        };
        let run_provider = queued.map_or(req.provider.as_deref(), |entry| entry.provider.as_deref());
        route_profile(&self.tasks_dir, &self.ticket_id, &mut profile, t3_default.as_ref(), self.agent.as_deref(), non_blank(run_provider).is_some()).ok()?;
        let runner_kind = profile.runner.parse::<AgentRunnerKind>().ok()?;
        Some((config, profile, runner_kind))
    }
}

pub struct JobRegistry {
    pub jobs: HashMap<String, AgentJobState>,
    pub active_by_ticket: HashMap<String, String>,
    /// Tickets whose worktrees a `CleanupClaim` holds.
    pub cleaning: HashSet<String>,
    pub pending_queue: VecDeque<PendingJob>,
    pub running_count: usize,
    pub max_parallel_jobs: Option<usize>,
    /// This process handed its jobs over and exits: a new one goes to the
    /// agent queue (DEV-2296).
    pub exiting: bool,
    /// An upgrade exit waits for the merges whose checks began: no other
    /// merge begins its checks here (DEV-2523).
    pub upgrading: bool,
}

pub struct AgentJobService;

/// Worktree cleanup runs git for tens of seconds under load, so it holds
/// a ticket's worktrees with this claim instead of `JOB_REGISTRY`
/// (DEV-647): a job for the ticket waits in `start` until it drops, other
/// jobs go on. That start holds this machine's slot lock, so the cleanup
/// never waits for a free process (DEV-2486).
pub(super) struct CleanupClaim {
    ticket_id: String,
    _no_wait: crate::utils::spawn::NoStartPatience,
}

impl CleanupClaim {
    /// Waits for another cleanup of the ticket to end, then claims it while
    /// `registry` is held.
    pub(super) fn take(registry: RegistryGuard<'static>, ticket_id: &str) -> (RegistryGuard<'static>, Self) {
        let mut registry = wait_for_cleanup(registry, ticket_id);
        registry.cleaning.insert(ticket_id.to_string());
        (registry, Self { ticket_id: ticket_id.to_string(), _no_wait: crate::utils::spawn::NoStartPatience::new() })
    }
}

impl Drop for CleanupClaim {
    fn drop(&mut self) {
        JOB_REGISTRY.lock().unwrap_or_else(PoisonError::into_inner).cleaning.remove(&self.ticket_id);
        CLEANUP_FINISHED.notify_all();
    }
}

pub(super) fn wait_for_cleanup(registry: RegistryGuard<'static>, ticket_id: &str) -> RegistryGuard<'static> {
    let RegistryGuard { registry, _no_wait } = registry;
    let registry = CLEANUP_FINISHED.wait_while(registry, |registry| registry.cleaning.contains(ticket_id)).unwrap_or_else(PoisonError::into_inner);
    RegistryGuard { registry, _no_wait }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentOrchestratorMode {
    Standalone,
    Server,
    Worker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStartMode {
    /// A job that can't start now waits in this process, which follows it
    /// (`lotar agent run --wait`).
    RespectLimits,
    /// It waits in the queue file under its job ID (REST), so one order
    /// applies to every waiting job (DEV-2542).
    QueueWithId,
    /// It waits in the queue file as a job the CLI queues, without an ID, so
    /// the worker checks its ticket again before it starts (automation).
    QueueWithoutId,
    Immediate,
}

#[derive(Default)]
pub(in crate::services) struct QueueRoute {
    pub scope: JobScope,
    pub fallback: Option<crate::config::types::AgentUsageFallback>,
    /// Why the job runs on `fallback`, for its job log (DEV-1085).
    pub fallback_why: Option<String>,
    /// The usage fallback entries that can't take the job while its own
    /// provider is held or full, each with why (DEV-1085).
    pub skipped: Vec<String>,
    pub t3_default: Option<ModelSelection>,
}
