use crate::services::sprint_assignment::SprintReference;
use crate::services::sprint_metrics::SprintBurndownMetric;
use clap::{ArgGroup, Args, Subcommand};

/// A sprint's number, `3` or `#3`, for commands where a keyword could hit a
/// sprint the user didn't mean.
fn sprint_number(raw: &str) -> Result<u32, String> {
    match raw.parse() {
        Ok(SprintReference::Id(id)) => Ok(id),
        Ok(_) => Err("this command takes no keyword; pass the sprint's number, such as 3 or #3".to_string()),
        Err(_) => Err("expected a sprint number, such as 3 or #3".to_string()),
    }
}

#[derive(Args, Debug)]
pub struct SprintArgs {
    #[command(subcommand)]
    pub action: Option<SprintAction>,
}

#[derive(Subcommand, Debug)]
pub enum SprintAction {
    /// Create a new sprint from CLI-provided metadata
    Create(SprintCreateArgs),
    /// Update an existing sprint's metadata.
    ///
    /// Use `lotar sprint update --sprint <id> --actual-closed-at <iso8601 timestamp> --actual-started-at <iso8601 timestamp>`
    /// to override lifecycle timestamps for a locked sprint directly from the CLI.
    Update(SprintUpdateArgs),
    /// Mark a sprint as started
    Start(SprintStartArgs),
    /// Mark a sprint as closed
    Close(SprintCloseArgs),
    /// Review sprint outcomes and remaining work
    Review(SprintReviewArgs),
    /// Summarize sprint throughput, capacity, and timeline metrics
    Stats(SprintStatsArgs),
    /// Print a concise health summary for a sprint
    Summary(SprintSummaryArgs),
    /// Generate burndown data for sprint progress tracking
    Burndown(SprintBurndownArgs),
    /// Show an upcoming and in-flight sprint schedule
    Calendar(SprintCalendarArgs),
    /// Summarize completed sprint velocity over time
    Velocity(SprintVelocityArgs),
    /// Remove deleted sprints from the legacy `sprints` field in task files
    CleanupRefs(SprintCleanupRefsArgs),
    /// Normalize sprint files to canonical formatting
    Normalize(SprintNormalizeArgs),
    /// Attach tasks to a sprint
    Add(SprintAddArgs),
    /// Move tasks to a sprint, out of their other open sprints
    Move(SprintMoveArgs),
    /// Detach tasks from a sprint
    Remove(SprintRemoveArgs),
    /// Delete a sprint and take its tasks out of it for good; the tasks themselves stay unchanged
    Delete(SprintDeleteArgs),
    /// List tasks that are not assigned to any sprint
    Backlog(SprintBacklogArgs),
    /// Reorder one task within the backlog or a sprint without changing membership
    Order(SprintOrderArgs),
    /// List stored sprints with optional limit
    List(SprintListArgs),
    /// Show detailed information about a sprint
    Show(SprintShowArgs),
}

#[derive(Args, Debug, Default, Clone)]
pub struct TaskSelectionArgs {
    /// Select tasks with the web search syntax, e.g. `--select 'status:todo tag:ui area=billing'`
    #[arg(long = "select", value_name = "QUERY", allow_hyphen_values = true)]
    pub select: Vec<String>,

    /// Filter by status (repeatable)
    #[arg(long = "select-status")]
    pub status: Vec<String>,

    /// Filter by priority (repeatable)
    #[arg(long = "select-priority")]
    pub priority: Vec<String>,

    /// Filter by task type (repeatable)
    #[arg(long = "select-type", alias = "select-task-type")]
    pub task_type: Vec<String>,

    /// Filter by tag (repeatable)
    #[arg(long = "select-tag")]
    pub tag: Vec<String>,

    /// Restrict selection to a specific project prefix
    ///
    /// The explicit id keeps this apart from the global `-p/--project`:
    /// sharing the id `project` made clap copy `-p X` into this field, so
    /// `lotar -p X sprint add 1` selected every task in X (DEV-260).
    #[arg(id = "select_project", long = "select-project")]
    pub project: Option<String>,
}

#[derive(Args, Debug)]
#[command(group(ArgGroup::new("position").required(true).args(["before", "after"])))]
pub struct SprintOrderArgs {
    /// Task to move (ID or number)
    pub task: String,
    /// Place the task before this one (ID or number)
    #[arg(long)]
    pub before: Option<String>,
    /// Place the task after this one (ID or number)
    #[arg(long)]
    pub after: Option<String>,
    /// Sprint ID or reference; omitted selects the backlog
    #[arg(long)]
    pub sprint: Option<String>,
    /// Allow reordering a closed sprint
    #[arg(long)]
    pub allow_closed: bool,
}

impl TaskSelectionArgs {
    /// Whether a selection flag was passed, also an empty `--select`, which
    /// selects nothing.
    pub fn is_given(&self) -> bool {
        !self.select.is_empty() || self.is_active()
    }

    pub fn is_active(&self) -> bool {
        self.select.iter().any(|q| !q.trim().is_empty())
            || !self.status.is_empty()
            || !self.priority.is_empty()
            || !self.task_type.is_empty()
            || !self.tag.is_empty()
            || self.project.is_some()
    }
}

#[derive(Args, Debug, Default)]
pub struct SprintCreateArgs {
    /// Friendly label for the sprint (e.g. "Sprint 42")
    #[arg(long)]
    pub label: Option<String>,
    /// High-level goal statement for the sprint
    #[arg(long)]
    pub goal: Option<String>,
    /// Planned relative length (e.g. 2w, 10d)
    #[arg(long = "length")]
    pub plan_length: Option<String>,
    /// Planned end date: YYYY-MM-DD, a timestamp, or relative (tomorrow, +2w)
    #[arg(long)]
    pub ends_at: Option<String>,
    /// Planned start date: YYYY-MM-DD, a timestamp, or relative (tomorrow, +2w)
    #[arg(long)]
    pub starts_at: Option<String>,
    /// Planned velocity capacity in points
    #[arg(long)]
    pub capacity_points: Option<u32>,
    /// Planned capacity in hours
    #[arg(long)]
    pub capacity_hours: Option<u32>,
    /// Grace period before overdue warnings (e.g. 12h, 1d)
    #[arg(long)]
    pub overdue_after: Option<String>,
    /// Freeform notes captured in the plan
    #[arg(long)]
    pub notes: Option<String>,
    /// Skip applying global sprint defaults
    #[arg(long)]
    pub no_defaults: bool,
}

#[derive(Args, Debug)]
#[command(group(ArgGroup::new("target").required(true).args(["sprint_id", "sprint"])))]
pub struct SprintUpdateArgs {
    /// Sprint number, `#N`, or keyword (active, next, previous)
    #[arg(value_name = "SPRINT_ID")]
    pub sprint_id: Option<SprintReference>,
    /// Sprint number, `#N`, or keyword (active, next, previous)
    #[arg(long = "sprint", value_name = "SPRINT_ID")]
    pub sprint: Option<SprintReference>,
    /// Friendly label for the sprint (e.g. "Sprint 42")
    #[arg(long)]
    pub label: Option<String>,
    /// High-level goal statement for the sprint
    #[arg(long)]
    pub goal: Option<String>,
    /// Planned relative length (e.g. 2w, 10d)
    #[arg(long = "length")]
    pub plan_length: Option<String>,
    /// Planned end date: YYYY-MM-DD, a timestamp, or relative (tomorrow, +2w)
    #[arg(long)]
    pub ends_at: Option<String>,
    /// Planned start date: YYYY-MM-DD, a timestamp, or relative (tomorrow, +2w)
    #[arg(long)]
    pub starts_at: Option<String>,
    /// Planned velocity capacity in points
    #[arg(long)]
    pub capacity_points: Option<u32>,
    /// Planned capacity in hours
    #[arg(long)]
    pub capacity_hours: Option<u32>,
    /// Grace period before overdue warnings (e.g. 12h, 1d)
    #[arg(long)]
    pub overdue_after: Option<String>,
    /// Freeform notes captured in the plan
    #[arg(long)]
    pub notes: Option<String>,
    /// Observed start date: YYYY-MM-DD, a timestamp, or relative (yesterday, 3 days ago)
    #[arg(long = "actual-started-at")]
    pub actual_started_at: Option<String>,
    /// Observed close date: YYYY-MM-DD, a timestamp, or relative (yesterday, 3 days ago)
    #[arg(long = "actual-closed-at")]
    pub actual_closed_at: Option<String>,
}

impl SprintUpdateArgs {
    pub fn has_mutations(&self) -> bool {
        self.label.is_some()
            || self.goal.is_some()
            || self.plan_length.is_some()
            || self.ends_at.is_some()
            || self.starts_at.is_some()
            || self.capacity_points.is_some()
            || self.capacity_hours.is_some()
            || self.overdue_after.is_some()
            || self.notes.is_some()
            || self.actual_started_at.is_some()
            || self.actual_closed_at.is_some()
    }

    pub fn sprint_reference(&self) -> SprintReference {
        self.sprint.or(self.sprint_id).expect("clap ensures sprint id is provided")
    }
}

#[derive(Args, Debug, Default)]
pub struct SprintStartArgs {
    /// Sprint number, `#N`, or keyword (active, next, previous). When omitted, the CLI selects the next pending sprint.
    pub sprint_id: Option<SprintReference>,
    /// Timestamp to record as the actual start instant (defaults to now)
    #[arg(long = "at")]
    pub at: Option<String>,
    /// Override existing started timestamp if already present
    #[arg(long)]
    pub force: bool,
    /// Suppress lifecycle warnings for this invocation
    #[arg(long = "no-warn")]
    pub no_warn: bool,
}

#[derive(Args, Debug, Default)]
pub struct SprintCloseArgs {
    /// Sprint number, `#N`, or keyword (active, next, previous). When omitted, the CLI selects the most recent active sprint.
    pub sprint_id: Option<SprintReference>,
    /// Timestamp to record as the actual close instant (defaults to now)
    #[arg(long = "at")]
    pub at: Option<String>,
    /// Override existing closed timestamp or close an unstarted sprint
    #[arg(long)]
    pub force: bool,
    /// Suppress lifecycle warnings for this invocation
    #[arg(long = "no-warn")]
    pub no_warn: bool,
    /// Run a review immediately after closing
    #[arg(long)]
    pub review: bool,
}

#[derive(Args, Debug, Default)]
pub struct SprintListArgs {
    /// Maximum number of sprints to display (oldest first)
    #[arg(long)]
    pub limit: Option<usize>,
    /// Automatically remove dangling sprint references before listing
    #[arg(long = "cleanup-missing")]
    pub cleanup_missing: bool,
}

#[derive(Args, Debug)]
pub struct SprintShowArgs {
    /// Sprint number, `#N`, or keyword (active, next, previous)
    pub sprint_id: SprintReference,
}

#[derive(Args, Debug, Default)]
pub struct SprintReviewArgs {
    /// Sprint number, `#N`, or keyword (active, next, previous). When omitted, the CLI selects the most relevant sprint.
    pub sprint_id: Option<SprintReference>,
}

#[derive(Args, Debug, Default)]
pub struct SprintStatsArgs {
    /// Sprint number, `#N`, or keyword (active, next, previous). When omitted, the CLI selects the most relevant sprint.
    pub sprint_id: Option<SprintReference>,
}

#[derive(Args, Debug, Default)]
pub struct SprintSummaryArgs {
    /// Sprint number, `#N`, or keyword (active, next, previous). When omitted, the CLI selects the most relevant sprint.
    pub sprint_id: Option<SprintReference>,
}

#[derive(Args, Debug, Default)]
pub struct SprintBurndownArgs {
    /// Sprint number, `#N`, or keyword (active, next, previous). When omitted, the CLI selects the most relevant sprint.
    pub sprint_id: Option<SprintReference>,
    /// Focus the CLI table on tasks, points, or hours
    #[arg(long, value_parser = super::common::choice::<SprintBurndownMetric>(&SprintBurndownMetric::NAMES), default_value = "tasks")]
    pub metric: SprintBurndownMetric,
}

#[derive(Args, Debug, Default)]
pub struct SprintCalendarArgs {
    /// Maximum number of sprints to display in the calendar view
    #[arg(long)]
    pub limit: Option<usize>,
    /// Include completed sprints alongside pending/active entries
    #[arg(long = "include-complete")]
    pub include_complete: bool,
}

#[derive(Args, Debug, Default)]
pub struct SprintVelocityArgs {
    /// Maximum number of sprints to evaluate (defaults to 6)
    #[arg(long)]
    pub limit: Option<usize>,
    /// Include active or overdue sprints in the velocity calculation
    #[arg(long = "include-active")]
    pub include_active: bool,
    /// Measure velocity using tasks, points, or hours (defaults to points)
    #[arg(long, value_parser = super::common::choice::<SprintBurndownMetric>(&SprintBurndownMetric::NAMES), default_value = "points")]
    pub metric: SprintBurndownMetric,
}

#[derive(Args, Debug, Default)]
pub struct SprintCleanupRefsArgs {
    /// Sprint number or `#N`; keywords are refused. When omitted, all missing sprints are cleaned up.
    #[arg(value_parser = sprint_number)]
    pub sprint_id: Option<u32>,
}

#[derive(Args, Debug, Default)]
pub struct SprintNormalizeArgs {
    /// Sprint number, `#N`, or keyword (active, next, previous). When omitted, all sprints are normalized.
    pub sprint_id: Option<SprintReference>,
    /// Fail if normalization changes would be applied (default)
    #[arg(long)]
    pub check: bool,
    /// Write canonical formatting back to disk
    #[arg(long)]
    pub write: bool,
}

#[derive(Args, Debug, Default)]
pub struct SprintAddArgs {
    /// Explicit sprint reference (number, `#N`, active, next, previous). When omitted, the command defaults to the active sprint.
    #[arg(long = "sprint")]
    pub sprint: Option<String>,
    /// Permit adding tasks to a sprint that is already closed; with --force, also take them out of closed sprints.
    #[arg(long)]
    pub allow_closed: bool,
    /// Move the tasks: take them out of their other open sprints and name those. Without it, they stay in their other sprints too.
    #[arg(long)]
    pub force: bool,
    /// Automatically remove dangling sprint references before assigning
    #[arg(long = "cleanup-missing")]
    pub cleanup_missing: bool,
    /// Sprint reference (optional) followed by task identifiers; may be
    /// omitted when `--select*` flags pick the tasks.
    #[arg(value_name = "TARGET")]
    pub items: Vec<String>,

    #[command(flatten)]
    pub select: TaskSelectionArgs,
}

#[derive(Args, Debug, Default)]
pub struct SprintMoveArgs {
    /// Explicit sprint reference (number, `#N`, active, next, previous). When omitted, the command defaults to the active sprint.
    #[arg(long = "sprint")]
    pub sprint: Option<String>,
    /// Permit moving tasks into a sprint that is already closed, and take them out of closed sprints too.
    #[arg(long)]
    pub allow_closed: bool,
    /// Automatically remove dangling sprint references before moving
    #[arg(long = "cleanup-missing")]
    pub cleanup_missing: bool,
    /// Sprint reference (optional) followed by task identifiers; may be
    /// omitted when `--select*` flags pick the tasks.
    #[arg(value_name = "TARGET")]
    pub items: Vec<String>,

    #[command(flatten)]
    pub select: TaskSelectionArgs,
}

#[derive(Args, Debug, Default)]
pub struct SprintRemoveArgs {
    /// Explicit sprint reference (number, `#N`, active, next, previous). When omitted, the command defaults to the active sprint.
    #[arg(long = "sprint")]
    pub sprint: Option<String>,
    /// Automatically remove dangling sprint references before removing memberships
    #[arg(long = "cleanup-missing")]
    pub cleanup_missing: bool,
    /// Sprint reference (optional) followed by task identifiers; may be
    /// omitted when `--select*` flags pick the tasks.
    #[arg(value_name = "TARGET")]
    pub items: Vec<String>,

    #[command(flatten)]
    pub select: TaskSelectionArgs,
}

#[derive(Args, Debug, Default)]
#[command(group(ArgGroup::new("target").required(true).args(["sprint_id", "sprint"])))]
pub struct SprintDeleteArgs {
    /// Sprint number or `#N`; keywords are refused
    #[arg(value_name = "SPRINT_ID", value_parser = sprint_number)]
    pub sprint_id: Option<u32>,
    /// Sprint number or `#N`; keywords are refused
    #[arg(long = "sprint", value_name = "SPRINT_ID", value_parser = sprint_number)]
    pub sprint: Option<u32>,
    /// Confirm deletion; required with JSON output or non-interactive input
    #[arg(long)]
    pub force: bool,
    /// Also remove deleted sprints from the legacy `sprints` field in task files
    #[arg(long = "cleanup-missing")]
    pub cleanup_missing: bool,
}

impl SprintDeleteArgs {
    pub fn resolved_sprint_id(&self) -> u32 {
        self.sprint.or(self.sprint_id).expect("clap ensures sprint id is provided")
    }
}

#[derive(Args, Debug, Default)]
pub struct SprintBacklogArgs {
    /// Filters and search text in the web search syntax, as for `lotar list`
    #[arg(num_args = 0..)]
    pub query: Vec<String>,
    /// Excluded filters from the query, routed by the argument preprocessor.
    #[arg(long = "query-term", hide = true, allow_hyphen_values = true)]
    pub query_terms: Vec<String>,
    /// Restrict results to a specific project prefix (e.g. TEST)
    #[arg(long, short = 'p')]
    pub project: Option<String>,
    /// Filter by one or more task tags
    #[arg(long = "tag")]
    pub tag: Vec<String>,
    /// Filter by assignee (supports @me)
    #[arg(long)]
    pub assignee: Option<String>,
    /// Filter by one or more statuses
    #[arg(long = "status")]
    pub status: Vec<String>,
    /// Maximum number of backlog tasks to show
    #[arg(long, default_value_t = 20)]
    pub limit: usize,
    /// Automatically remove dangling sprint references before loading the backlog
    #[arg(long = "cleanup-missing")]
    pub cleanup_missing: bool,
}
