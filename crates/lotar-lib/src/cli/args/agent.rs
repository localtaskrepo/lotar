use clap::{Args, Subcommand};

#[derive(Args, Debug)]
pub struct AgentListRunningArgs {
    /// Running jobs of every tasks folder on this machine, not only this one
    #[arg(long)]
    pub all: bool,
}

#[derive(Args)]
pub struct AgentArgs {
    #[command(subcommand)]
    pub action: AgentAction,
}

#[derive(Subcommand)]
pub enum AgentAction {
    /// Run an agent job for a ticket
    Run(AgentRunArgs),
    /// Show job status
    Status {
        /// Job ID, as `lotar agent list-jobs` prints it
        id: String,
    },
    /// Show job log entries
    Logs {
        /// Job ID, as `lotar agent list-jobs` prints it
        id: String,
        /// Show the prompt and settings the job's run started with instead
        #[arg(long)]
        inputs: bool,
    },
    /// Cancel a job
    Cancel {
        /// Job ID, as `lotar agent list-jobs` prints it
        id: String,
    },
    /// Check for in-progress agent work (useful for git hooks)
    Check(AgentCheckArgs),
    /// List running agent jobs
    #[command(name = "list-running", alias = "ls")]
    ListRunning(AgentListRunningArgs),
    /// List all job logs from disk
    #[command(name = "list-jobs")]
    ListJobs(AgentListJobsArgs),
    /// Sum ended jobs' tokens, cost and outcomes from the usage history, by day, week, project, ticket, profile, round, runner, provider, model, outcome, sprint or release
    Usage(AgentUsageArgs),
    /// Show the budget planner's plan per provider (`agent.planner`): budget, rate, in flight, next starts, forecast and drift
    Plan(AgentPlanArgs),
    /// Inspect and manage the file-backed agent queue
    Queue(AgentQueueArgs),
    /// Manage agent worktrees
    Worktree(WorktreeArgs),
    /// Run a check under the machine's check lock: wait in line for it, run the command, free it
    #[command(name = "check-lock")]
    CheckLock(AgentCheckLockArgs),
    /// Internal worker for agent queueing
    #[command(name = "worker", hide = true)]
    Worker(AgentWorkerArgs),
}

#[derive(Args)]
pub struct AgentCheckLockArgs {
    /// The cores of the lock the check takes (default: `agent.merge.check_cores` of the current folder's `.tasks/config.yml`, else all of them); checks whose shares fit run side by side
    #[arg(long, value_parser = clap::builder::TypedValueParser::map(clap::value_parser!(u16).range(1..), usize::from))]
    pub cores: Option<usize>,
    /// The command and its arguments, after `--` (e.g. `-- npm run test:agent`)
    #[arg(last = true, required = true)]
    pub command: Vec<String>,
}

#[derive(Args)]
pub struct WorktreeArgs {
    #[command(subcommand)]
    pub action: WorktreeAction,
}

#[derive(Subcommand)]
pub enum WorktreeAction {
    /// List agent worktrees
    List,
    /// Remove stale agent worktrees and optionally their branches
    Cleanup(WorktreeCleanupArgs),
    /// Run a command in a ticket's worktrees while no job runs for the ticket
    Run(WorktreeRunArgs),
}

#[derive(Args)]
pub struct WorktreeRunArgs {
    /// Ticket ID or number (e.g. TEST-1 or 1)
    pub ticket: String,
    /// Run only in worktrees that hold this path (e.g. `Cargo.toml`), skip the others
    #[arg(long, value_name = "PATH")]
    pub if_exists: Option<String>,
    /// The command and its arguments, after `--` (e.g. `-- cargo clean --workspace`)
    #[arg(last = true, required = true)]
    pub command: Vec<String>,
}

#[derive(Args)]
pub struct WorktreeCleanupArgs {
    /// Also delete the associated git branches
    #[arg(long)]
    pub delete_branches: bool,
    /// Remove all agent worktrees (not just those for completed tickets)
    #[arg(long)]
    pub all: bool,
    /// Preview what would be removed without actually removing anything
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args)]
pub struct AgentRunArgs {
    /// Ticket ID or number (e.g. TEST-1 or 1)
    pub ticket: String,
    /// Prompt for the agent
    pub prompt: String,
    #[arg(long, help = format!("Runner to use ({})", crate::config::types::AgentRunnerKind::NAMES.join(", ")))]
    pub runner: Option<String>,
    /// Named agent profile to use
    #[arg(long)]
    pub agent: Option<String>,
    /// Model for this run, overriding the profile's
    #[arg(long)]
    pub model: Option<String>,
    /// Reasoning effort for this run (low, medium, high, xhigh, max), overriding the profile's
    #[arg(long)]
    pub effort: Option<String>,
    /// Provider for this run (t3 runner: a T3 Code provider instance such as
    /// claudeAgent or codex), overriding the profile's
    #[arg(long)]
    pub provider: Option<String>,
    /// `continue` runs the job as the next turn of the ticket's session of
    /// its profile, `new` and `fresh` in a new session, overriding the
    /// profile's
    #[arg(long, value_parser = super::common::choice::<crate::config::types::AgentSession>(&crate::config::types::AgentSession::NAMES))]
    pub session: Option<crate::config::types::AgentSession>,
    /// Wait for the job to finish
    #[arg(long)]
    pub wait: bool,
    /// Stream job events while waiting
    #[arg(long)]
    pub follow: bool,
    /// Timeout (seconds) when waiting for completion
    #[arg(long, value_parser = clap::value_parser!(u64))]
    pub timeout_seconds: Option<u64>,
}

#[derive(Args)]
pub struct AgentCheckArgs {
    /// Status values to flag (defaults to configured agent start status)
    #[arg(long = "status")]
    pub statuses: Vec<String>,
    /// Filter to a specific assignee (e.g. @claude-review)
    #[arg(long)]
    pub assignee: Option<String>,
}

#[derive(Args)]
pub struct AgentListJobsArgs {
    /// List at most this many jobs, the newest (with --ticket: of that ticket's jobs)
    #[arg(long, short = 'n', default_value = "20")]
    pub limit: usize,
    /// Only this ticket's jobs (ID or number), including those under its earlier IDs;
    /// also a ticket of another registered repo, by its ID or `<repo>:<ID>`
    #[arg(long)]
    pub ticket: Option<String>,
}

#[derive(Args)]
pub struct AgentPlanArgs {
    /// Only this provider's plan (e.g. claude)
    #[arg(long)]
    pub provider: Option<String>,
    /// Also start what the plan admits now, as a job's end would
    #[arg(long)]
    pub start: bool,
}

#[derive(Args)]
pub struct AgentUsageArgs {
    /// Group by day, week, project, ticket, profile, kind (the round), runner, provider, model, outcome, sprint or release (the ticket's)
    #[arg(long, default_value = "day")]
    pub by: String,
    /// Split each group by a second grouping
    #[arg(long)]
    pub split: Option<String>,
    /// Only this ticket's jobs (ID or number), including those under its earlier IDs
    #[arg(long)]
    pub ticket: Option<String>,
    /// Only jobs that ended at or after this day (UTC) or RFC 3339 time
    #[arg(long)]
    pub since: Option<String>,
    /// Only jobs that ended before this RFC 3339 time, or on or before this day (UTC)
    #[arg(long)]
    pub until: Option<String>,
}

#[derive(Args)]
pub struct AgentQueueArgs {
    #[command(subcommand)]
    pub action: Option<AgentQueueAction>,
}

#[derive(Subcommand)]
pub enum AgentQueueAction {
    /// Remove all pending entries from the queue
    Flush,
    /// Remove a specific pending entry by ticket id
    Remove {
        /// The ticket to remove, by ID or number (e.g. PROJ-1 or 1)
        ticket: String,
    },
    /// Start the queue worker for the waiting tickets without queueing a job
    Resume,
    /// Set provider usage holds together before dispatch resumes, or hold one quota function's jobs on a provider
    Hold {
        /// Provider name for the single-provider form (for example claude or codex)
        #[arg(required_unless_present = "holds", requires = "until")]
        provider: Option<String>,
        /// RFC 3339 deadline; a current or past time releases the hold
        #[arg(long, requires = "provider")]
        until: Option<String>,
        /// Hold only the jobs of this quota function (a profile's quota_function) on the provider
        #[arg(long, requires = "provider")]
        function: Option<String>,
        /// Why the provider or function is held, shown with the hold and in each held job's wait reason
        #[arg(long, requires = "provider")]
        reason: Option<String>,
        /// Provider and RFC 3339 deadline; repeat for each provider in the batch
        #[arg(long = "hold", value_names = ["PROVIDER", "RFC3339"], num_args = 2, conflicts_with_all = ["provider", "until"])]
        holds: Vec<String>,
    },
    /// List the memory gate's holds: when each started and ended, and why
    Holds,
    /// Move a waiting entry to the front, one up, one down or to the back;
    /// it keeps its prompt and settings, and its new place
    Move(AgentQueueMoveArgs),
}

#[derive(Args)]
#[command(group(clap::ArgGroup::new("to").required(true).args(["first", "up", "down", "last"])))]
pub struct AgentQueueMoveArgs {
    /// The ticket whose entry moves, by ID or number (e.g. PROJ-1 or 1)
    pub ticket: String,
    /// The entry's agent profile, needed when the ticket is queued for several
    #[arg(long)]
    pub agent: Option<String>,
    /// To the front: it starts next
    #[arg(long)]
    pub first: bool,
    /// With --first: also before other folders' jobs on this machine. The
    /// entry keeps the next free place for itself while its provider is full
    /// or the load supervisor allows no more jobs; memory, CPU and disk gates
    /// and usage holds still hold it. A later move without it ends this
    #[arg(long, requires = "first", conflicts_with_all = ["up", "down", "last"])]
    pub machine: bool,
    /// One place up
    #[arg(long)]
    pub up: bool,
    /// One place down
    #[arg(long)]
    pub down: bool,
    /// To the back
    #[arg(long)]
    pub last: bool,
}

#[derive(Args)]
pub struct AgentWorkerArgs {}
