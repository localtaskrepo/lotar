//! Insights page payloads (DEV-1364).

use serde::{Deserialize, Serialize};

use super::TaskDueBucketDTO;

/// `GET /api/insights`: what the Insights page shows, computed from every matching task's history on the server, so
/// the page loads the numbers instead of every ticket with its history (DEV-1364). Times are epoch milliseconds.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InsightsResponse {
    /// Tasks the filters match (deleted ones only when `deletion` asks for them).
    pub total: usize,
    /// When today ends in the request's time zone, in ms: the open tasks' due buckets change then.
    pub day_end: i64,
    pub range: InsightsRange,
    /// The equally long range just before `range`; none for all time.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub previous: Option<InsightsRange>,
    /// `day` up to 14 days, `week` (from Monday) up to 120, `month` beyond.
    pub unit: String,
    pub buckets: Vec<InsightsBucket>,
    /// Open tasks, without history, comments or description.
    pub open: Vec<InsightsOpenTask>,
    /// Open tasks not changed for 14 days.
    pub stale_open: usize,
    /// Tasks completed in `range`, newest first.
    pub completed: Vec<InsightsCompletedTask>,
    /// The types of the matching tasks that are bugs: their project's `issue.bug_types` (unset, `Bug`) lists them (DEV-1875).
    pub bug_types: Vec<String>,
    pub current: InsightsPeriodStats,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub previous_stats: Option<InsightsPeriodStats>,
    pub series: InsightsSeries,
    /// Durations of the tasks completed in `range`, from start of work to done, in fixed bins.
    pub cycle_histogram: Vec<usize>,
    /// Tasks completed in `range` by type, priority, assignee and project; `""` stands for none.
    pub completed_by: InsightsCompletedBy,
    /// Average days in each status before done, over the tasks completed in `range` that passed through it.
    pub time_in_status: Vec<InsightsStatusTime>,
    /// History entries and comments per actor in `range`; `""` for none.
    pub activity: Vec<InsightsCount>,
    /// What each named actor, closer and assignee in this answer is (DEV-1466); people are `human`.
    #[serde(default)]
    pub actor_kinds: std::collections::BTreeMap<String, InsightsActorKind>,
}

/// Who an actor or assignee is (DEV-1466): only `human` counts as a person.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum InsightsActorKind {
    Human,
    /// An agent runner (claude, codex, ...) or a configured agent profile (triage, ...).
    Agent,
    /// LoTaR's automation rules and LoTaR itself.
    Automation,
    /// An `@` assignee: an agent queue.
    Queue,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct InsightsRange {
    pub start: i64,
    pub end: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct InsightsBucket {
    pub start: i64,
    pub end: i64,
    /// Only part of the bucket lies inside the range.
    pub partial: bool,
}

/// An open task, slimmed to what the page lists and counts: no history, comments, description or completion policy.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InsightsOpenTask {
    pub id: String,
    pub title: String,
    pub status: crate::types::TaskStatus,
    pub priority: crate::types::Priority,
    pub task_type: crate::types::TaskType,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub assignee: Option<String>,
    /// None when the stored creation time doesn't parse (DEV-1467).
    pub created: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub due_date: Option<String>,
    /// From today in the request's time zone (DEV-1467); none without a (parseable) due date.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub due_bucket: Option<TaskDueBucketDTO>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub tags: Vec<String>,
    /// For work in progress (now in an active status: not the starting one, not waiting, not done): its first move
    /// into an active status, or its creation when created in one. None for work not in progress.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub started_at: Option<i64>,
    /// In a status its project's `issue.waiting_states` or `issue.blocked_states` lists (DEV-1482); neither in
    /// progress nor waiting to start (DEV-1466).
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub waiting: bool,
    /// For waiting work: its last move into a waiting status from one that isn't, or its creation when created
    /// waiting (DEV-1467).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub waiting_since: Option<i64>,
    /// Its type is one of its project's `issue.bug_types` (DEV-1875).
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub bug: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InsightsCompletedTask {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub assignee: Option<String>,
    /// Who made the last move into done, from history; none when it was created done or the actor is unknown.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub closed_by: Option<String>,
    pub done_at: i64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub cycle_days: Option<f64>,
}

/// Counts and durations for one range.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct InsightsPeriodStats {
    pub created: usize,
    /// Closed in a done status that isn't in its project's `issue.wont_do_states`.
    pub completed: usize,
    /// Closed in a done status its project's `issue.wont_do_states` lists; not part of `completed` or any duration (DEV-1466).
    #[serde(default)]
    pub wont_do: usize,
    /// Median days from creation to done.
    pub lead_p50: Option<f64>,
    /// Median days from start of work to done.
    pub cycle_p50: Option<f64>,
    /// 85th percentile of the cycle time, from 5 completed tasks on.
    pub cycle_p85: Option<f64>,
    /// Completed tasks with a due date, and those done by the end of it.
    pub with_due: usize,
    pub on_time: usize,
    pub bugs_reported: usize,
    pub bugs_fixed: usize,
    /// Median days from report to fix of the bugs fixed.
    pub bug_fix_p50: Option<f64>,
    /// Tasks moved from a done status back to an open one.
    pub reopened: usize,
    /// Time the completed tasks spent in active statuses (not the starting one, waiting or done) over their summed
    /// lead time, 0 to 1; none without completed time (DEV-1467).
    #[serde(default)]
    pub flow_efficiency: Option<f64>,
}

/// Per-bucket counts in the current range.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct InsightsSeries {
    pub created: Vec<usize>,
    pub completed: Vec<usize>,
    pub bugs_reported: Vec<usize>,
    pub bugs_fixed: Vec<usize>,
    /// Open at each bucket's end (or now).
    pub open: Vec<usize>,
    pub open_bugs: Vec<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct InsightsCompletedBy {
    pub task_type: Vec<InsightsGroup>,
    pub priority: Vec<InsightsGroup>,
    /// By current assignee.
    pub assignee: Vec<InsightsGroup>,
    pub project: Vec<InsightsGroup>,
    /// By who made the last move into done (`closed_by`); `""` for unknown (DEV-1466).
    #[serde(default)]
    pub closer: Vec<InsightsGroup>,
}

/// One group of completed tasks, largest first (ties by key).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InsightsGroup {
    pub key: String,
    pub count: usize,
    /// Completed per bucket.
    pub series: Vec<usize>,
    /// Median cycle time of the group.
    pub cycle_p50: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InsightsStatusTime {
    pub status: String,
    /// Average days in the status over the completed tasks that passed through it.
    pub days: f64,
    /// Share of the completed tasks that passed through the status.
    pub share: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InsightsCount {
    pub key: String,
    pub count: usize,
}
