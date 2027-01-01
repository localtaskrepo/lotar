//! The agent job, queue, automation and status REST types (DEV-1210), on
//! top of the task types in `lotar_core::api_types`, which this module
//! re-exports so `crate::api_types::X` names either.

pub use lotar_core::api_types::*;
/// A status and/or assignee change made while an agent job runs on the
/// ticket (DEV-320): the job holds the ticket's work lease, so the change
/// waits for the job's end and applies there in place of the `set` of the
/// `job_completed`, `job_failed` or `job_cancelled` rules, which decide the
/// fields it cleared (DEV-340). The holder is the job's id.
pub use lotar_tasks::hooks::{DroppedWork as DroppedJob, HeldChanges as JobOutcome, HeldField as JobOutcomeField};

/// One line per field of a job's outcome, for command output: "HelpNeeded
/// will be set when job <id> ends".
pub fn describe_job_outcome(outcome: &JobOutcome) -> Vec<String> {
    let job = &outcome.holder;
    let mut lines = Vec::new();
    if let Some(status) = outcome.status.as_deref() {
        lines.push(format!("{status} will be set when job {job} ends"));
    }
    match outcome.assignee.as_deref() {
        Some("") => lines.push(format!("The assignee will be cleared when job {job} ends")),
        Some(assignee) => lines.push(format!("{assignee} will be assigned when job {job} ends")),
        None => {}
    }
    for field in &outcome.cleared {
        lines.push(format!("deferred {} cleared; the job's rules decide when job {job} ends", field.as_str()));
    }
    lines
}

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Runner usage and the saved list-price estimate when a matching rate applies.
/// Premium requests and changed lines come from old Copilot CLI jobs.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AgentJobUsage {
    /// All input tokens, including cached ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    /// Input tokens read from the prompt cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    /// Input tokens written to the prompt cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    /// Provider of the runner that reported the usage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// USD at the configured list price when the job ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_price_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// Cost in US dollars as computed by the CLI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// The job's turns in its session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u64>,
    /// GitHub Copilot premium requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub premium_requests: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines_added: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines_removed: Option<u64>,
    /// Tokens in the agent's context window, as it last reported (DEV-766): the latest replaces the earlier one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_used: Option<u64>,
    /// The size of the agent's context window, as it last reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_size: Option<u64>,
}

impl AgentJobUsage {
    /// Add another report (Codex reports usage per turn).
    pub fn add(&mut self, other: &AgentJobUsage) {
        fn sum<T: Copy + std::ops::Add<Output = T>>(a: Option<T>, b: Option<T>) -> Option<T> {
            match (a, b) {
                (Some(a), Some(b)) => Some(a + b),
                (a, b) => a.or(b),
            }
        }
        self.input_tokens = sum(self.input_tokens, other.input_tokens);
        self.cached_input_tokens = sum(self.cached_input_tokens, other.cached_input_tokens);
        self.cache_write_tokens = sum(self.cache_write_tokens, other.cache_write_tokens);
        self.output_tokens = sum(self.output_tokens, other.output_tokens);
        self.cost_usd = sum(self.cost_usd, other.cost_usd);
        self.turns = sum(self.turns, other.turns);
        self.premium_requests = sum(self.premium_requests, other.premium_requests);
        self.lines_added = sum(self.lines_added, other.lines_added);
        self.lines_removed = sum(self.lines_removed, other.lines_removed);
        self.context_used = other.context_used.or(self.context_used);
        self.context_size = other.context_size.or(self.context_size);
    }

    /// One line for people: "106,028 tokens in (93,837 cached), 588 out · $0.0040 · 4 turns".
    pub fn describe(&self) -> String {
        let number = |n: u64| {
            let digits = n.to_string();
            let mut out = String::new();
            for (i, ch) in digits.chars().enumerate() {
                if i > 0 && (digits.len() - i).is_multiple_of(3) {
                    out.push(',');
                }
                out.push(ch);
            }
            out
        };
        let mut parts = Vec::new();
        match (self.input_tokens, self.output_tokens) {
            (None, None) => {}
            (input, output) => {
                let mut tokens = String::new();
                if let Some(input) = input {
                    tokens.push_str(&format!("{} tokens in", number(input)));
                    if let Some(cached) = self.cached_input_tokens.filter(|c| *c > 0) {
                        tokens.push_str(&format!(" ({} cached)", number(cached)));
                    }
                    if let Some(written) = self.cache_write_tokens.filter(|n| *n > 0) {
                        tokens.push_str(&format!(" ({} cache writes)", number(written)));
                    }
                }
                if let Some(output) = output {
                    if !tokens.is_empty() {
                        tokens.push_str(", ");
                    }
                    tokens.push_str(&format!("{} out", number(output)));
                }
                parts.push(tokens);
            }
        }
        if let Some(cost) = self.cost_usd {
            parts.push(format!("${cost:.4}"));
        }
        if let Some(cost) = self.list_price_cost_usd {
            parts.push(format!("${cost:.4} list price"));
        }
        if let Some(turns) = self.turns {
            parts.push(format!("{turns} {}", if turns == 1 { "turn" } else { "turns" }));
        }
        if let Some(requests) = self.premium_requests {
            parts.push(format!("{requests} premium {}", if requests == 1.0 { "request" } else { "requests" }));
        }
        if self.lines_added.is_some() || self.lines_removed.is_some() {
            parts.push(format!("+{} −{} lines", self.lines_added.unwrap_or(0), self.lines_removed.unwrap_or(0)));
        }
        parts.join(" · ")
    }
}

/// Agent jobs summed from the usage history (DEV-1293): a group's or the whole report's totals.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AgentUsageTotals {
    pub jobs: u64,
    pub completed: u64,
    pub failed: u64,
    pub cancelled: u64,
    /// Paused jobs, for any reason; `usage_limit_pauses` of them on a provider's usage limit.
    pub paused: u64,
    pub usage_limit_pauses: u64,
    /// Jobs lotar marked stalled (no output for `stall_timeout_seconds`).
    pub stalled: u64,
    /// Jobs that took over a T3 Code thread that ran again without a job.
    pub takeovers: u64,
    /// Jobs by round: implement and other jobs count in `jobs` only.
    pub review_jobs: u64,
    pub fix_jobs: u64,
    pub merge_jobs: u64,
    /// Fix jobs that ended after a review of the same ticket: its review → fix rounds (a ticket's first fix job is
    /// often its implementation).
    pub rework_jobs: u64,
    /// Distinct tickets.
    pub tickets: u64,
    /// Jobs where an agent ran: they reported a turn, tokens or a cost (DEV-1465). A merge that needed no agent
    /// counts in `jobs` only.
    #[serde(default)]
    pub agent_jobs: u64,
    /// Jobs that reported token counts: the token sums cover only these.
    pub metered_jobs: u64,
    /// All input tokens, including cached ones and cache writes.
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub turns: u64,
    /// USD as the agents reported it, of the `reported_cost_jobs` that reported one.
    pub cost_usd: f64,
    #[serde(default)]
    pub reported_cost_jobs: u64,
    /// USD at the configured list prices, of the `priced_jobs` that had one: today's prices from the job's tokens, else
    /// the price saved when the job ended (DEV-1465).
    pub list_price_cost_usd: f64,
    pub priced_jobs: u64,
    /// Seconds jobs waited in the queue and ran.
    pub queued_secs: u64,
    pub running_secs: u64,
}

/// One group of an agent usage report: `key` is the day, week, project, ticket, profile, round, runner, provider,
/// model or outcome; `split` the second grouping's value when one was asked.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AgentUsageRow {
    pub key: String,
    /// The name of a sprint or release key (DEV-1297): a sprint's label or "Sprint 3", a release's version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<String>,
    /// The name of a sprint or release split.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_label: Option<String>,
    #[serde(flatten)]
    pub totals: AgentUsageTotals,
}

/// `GET /api/agent-usage` and `lotar agent usage` (DEV-1293).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AgentUsageReport {
    pub group: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<String>,
    pub totals: AgentUsageTotals,
    pub rows: Vec<AgentUsageRow>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentJob {
    pub id: String,
    pub ticket_id: String,
    /// Project prefix from the ticket ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub runner: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent: Option<String>,
    pub status: String,
    pub created_at: String,
    /// Last recorded activity of an unfinished job whose LoTaR owner has exited (DEV-1003).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphaned_since: Option<String>,
    /// When the job's inactivity timeout fired (DEV-1003).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stalled_since: Option<String>,
    /// When the job was queued, for a job that waited in the queue (DEV-882).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub queued_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub finished_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_message: Option<String>,
    /// When the agent reported `last_message`: its last progress, reply or tool start or failure (DEV-1362).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub last_message_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub worktree_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub worktree_branch: Option<String>,
    /// Model the run was asked to use, when one was set.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub model: Option<String>,
    /// Reasoning effort the run was asked to use, when one was set.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort: Option<String>,
    /// Tokens, cost and similar as reported by the agent, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<AgentJobUsage>,
    /// The agent's permission request that waits for an answer (profile
    /// `on_permission: ask`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<AgentJobQuestion>,
    /// The agent host the job runs or ran on (DEV-901); none: this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Where the log holds `summary` and `last_message`, which are none until read
    /// ([`crate::services::agent_job_service::AgentJobService::read_texts`]).
    #[serde(skip)]
    pub texts_at: Option<std::sync::Arc<crate::services::agent_log_service::TextsAt>>,
}

/// The T3 Code thread of a `t3` job and its state as T3 Code reports it now (DEV-849). This is
/// T3 Code's state, separate from the job's outcome and the ticket's status, and reading it changes
/// neither.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AgentJobT3Thread {
    /// The thread the job ran in, as its log records it; none for a job that recorded no thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    /// The thread's web link in T3 Code, as the job recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// The T3 Code environment in the recorded link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_id: Option<String>,
    /// running, waiting (for an answer), finished, failed, stopped, unknown (a status lotar doesn't
    /// know) or unavailable (no thread recorded, T3 Code doesn't answer, or the thread is gone).
    pub state: String,
    /// The thread's status as T3 Code names it (`running`, `completed`, …); when a milestone gives the state, the
    /// settled run's outcome (`completed`, `failed`, `interrupted`, `cancelled`) or none for a question (DEV-877).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t3_status: Option<String>,
    /// Why the state is unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When T3 Code last changed the thread; when a milestone gives the state, when lotar logged it (DEV-877).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// When lotar asked T3 Code (a cached answer keeps the time it was asked).
    pub checked_at: String,
}

/// One tool call of an agent job (DEV-766): an `agent_job_tool` log entry at its start (`running`) and one at its end
/// (`completed` or `failed`), with the same `id`. The end entry holds everything known about the call.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AgentJobTool {
    /// The agent's tool call id.
    pub id: String,
    /// ACP tool kind: execute, read, edit, search, fetch, think, other, …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub title: String,
    /// running, completed or failed.
    pub status: String,
    /// The input for people: the command, the path, the query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// The tool's arguments as JSON, cut at 1 KB; on the end entry only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<String>,
    /// Files the call works on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// The tool's text output, ANSI codes removed, cut at 4 KB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// The output's full size in bytes, only when `output` was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

/// One step of an agent's plan (its to-do list), on an `agent_job_plan` log entry (DEV-774).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AgentJobPlanEntry {
    pub content: String,
    /// pending, in_progress or completed.
    #[serde(default)]
    pub status: String,
    /// high, medium or low; empty when the agent gives none.
    #[serde(default)]
    pub priority: String,
}

/// One entry of a job's log; `sequence` numbers a job's events from 1.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentJobEvent {
    pub kind: String,
    pub sequence: u64,
    pub at: String,
    pub message: Option<String>,
    /// The tool call of an `agent_job_tool` entry.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tool: Option<AgentJobTool>,
    /// The whole plan of an `agent_job_plan` entry; empty when the agent cleared it.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub plan: Option<Vec<AgentJobPlanEntry>>,
    /// Where an `agent_job_transcript` entry's turn is recorded (DEV-909).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub transcript: Option<AgentJobTranscriptRef>,
}

/// The turn a job sent to its harnessmux session, on an `agent_job_transcript` log entry (DEV-909): the
/// conversation of that turn is in `<harnessmux state>/sessions/<session>.events.jsonl`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AgentJobTranscriptRef {
    /// `harnessmux`.
    pub source: String,
    /// The harnessmux session name.
    pub session: String,
    /// The harnessmux agent the session runs.
    pub agent: String,
    /// The agent's own session id (ACP session id, T3 Code thread id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session: Option<String>,
    /// The turn number `Session::send` returned.
    pub turn: u64,
    /// The reference's format: 1.
    pub format: u32,
    /// Where a person opens the agent's session: a T3 Code thread's link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// `GET /api/jobs/transcript` (DEV-909): the conversation of a job's turns, read from its harnessmux event log, a
/// page at a time.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentJobTranscript {
    /// `ok`; `expired` when the session's event log is gone; `unsupported` when the job names no session, the log
    /// has another format version, or no turn of it falls in the job.
    pub state: String,
    /// `reference` (the job log names the turns) or `time_window` (an older job log: the turns that started while
    /// the job ran).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The harnessmux session name, for `harnessmux attach <session> --from-start`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The job's turns in the session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<u64>,
    /// The session's turn count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_turns: Option<u64>,
    /// The T3 Code thread's link of a t3 job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// Whether the job's turns hold tool calls: a t3 session written by harnessmux 0.2.0 has none.
    pub tool_events: bool,
    /// The page: entries shaped like the job log's, `sequence` being the harnessmux `seq`.
    pub events: Vec<AgentJobEvent>,
    /// The `after` for the next page; none on the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_after: Option<u64>,
    /// Why the state isn't `ok`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Everything that happened on a task, oldest first (DEV-518): field changes, comments, commits of the task
/// file and agent jobs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskTimeline {
    pub task_id: String,
    pub entries: Vec<TaskTimelineEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskTimelineEntry {
    /// One history entry: what an actor changed at once.
    Change {
        at: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        actor: Option<String>,
        changes: Vec<crate::types::TaskChange>,
    },
    Comment {
        at: String,
        /// The comment's 0-based index on the task.
        index: usize,
        comment: Box<crate::types::TaskComment>,
    },
    /// A commit that changed the task's file or names its ID in its message (DEV-297).
    Commit { at: String, commit: String, author: String, email: String, message: String },
    /// An agent job on the task, at the time it was asked for.
    Job {
        at: String,
        job: Box<AgentJob>,
        /// The job's whole thread, only when asked for.
        #[serde(skip_serializing_if = "Option::is_none", default)]
        thread: Option<Vec<AgentJobEvent>>,
    },
    /// A status note from the ticket's event log, kept outside git (DEV-1027).
    Event {
        at: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        actor: Option<String>,
        text: String,
    },
}

impl TaskTimelineEntry {
    pub fn at(&self) -> &str {
        match self {
            Self::Change { at, .. } | Self::Comment { at, .. } | Self::Commit { at, .. } | Self::Job { at, .. } | Self::Event { at, .. } => at,
        }
    }
}

/// A permission request of a job's agent, waiting for an answer (DEV-503).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentJobQuestion {
    pub request: String,
    pub title: String,
    pub options: Vec<AgentJobQuestionOption>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentJobQuestionOption {
    pub id: String,
    pub name: String,
    /// allow_once, allow_always, reject_once or reject_always.
    pub kind: String,
}

/// Body of `POST /api/jobs`, and saved in a running job's record. The route
/// refuses unknown fields, not this type: a record another lotar version wrote
/// must stay readable.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentJobCreateRequest {
    pub ticket_id: String,
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub runner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent: Option<String>,
    /// Overrides the profile's model for this run.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub model: Option<String>,
    /// Overrides the profile's reasoning effort for this run.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort: Option<String>,
    /// Overrides the profile's provider for this run (t3 runner).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub provider: Option<String>,
    /// Overrides the profile's session for this run: `continue` runs it in
    /// the ticket's last T3 Code thread, `fresh` in a new thread also when
    /// that thread has unmerged work.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub session: Option<crate::config::types::AgentSession>,
    /// Overrides the profile's `thread_name` for this run (t3 runner): the
    /// thread's title, with the ticket's `${{...}}` templates filled in when
    /// the job starts.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub thread_name: Option<String>,
    /// The quota function the job was classified under when it was queued
    /// or started (DEV-1010), carried to its retries and saved with a
    /// running job's record, so a takeover after a restart keeps it. Not
    /// part of the REST body: `POST /api/jobs` refuses it with a 400, it comes
    /// from the profile's `quota_function`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_function: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobCreateResponse {
    pub job: AgentJob,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobStatusResponse {
    pub job: AgentJob,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobListResponse {
    pub jobs: Vec<AgentJob>,
    /// Queue statistics
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub queue_stats: Option<AgentQueueStats>,
    /// The tickets waiting in the agent queue of every process (DEV-771)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub queue: Option<AgentQueueOverview>,
    /// Per-repository queue snapshots in hub mode. "." is the server's own queue.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub queues: std::collections::BTreeMap<String, AgentFolderQueue>,
    /// With `limit`: the jobs that match the `ticket_id`, `agent` and `q` filters by status, before `status`,
    /// `active` and paging (DEV-1325)
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub status_counts: std::collections::BTreeMap<String, usize>,
    /// With `limit`: the `before` cursor of the next page, when more jobs match (DEV-1325)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub next_before: Option<String>,
    /// With `limit`: the agent profiles of all jobs, for a filter (DEV-1325)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    /// With `limit`: the projects of all jobs (the job's own, else its ticket's prefix), for a filter (DEV-1360)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    /// With `limit`: the providers of all jobs (the usage's provider, else the runner), for a filter (DEV-1360)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<String>,
    /// With `limit`: the models jobs were asked to use, for a filter (DEV-1360)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// With `tickets=true`: title, status and assignee of each listed job's and waiting entry's ticket (DEV-1325)
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub tickets: std::collections::BTreeMap<String, AgentJobTicket>,
    /// With `threads=true`: the T3 Code link each listed t3 job's log records, by job ID (DEV-1360)
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub thread_links: std::collections::BTreeMap<String, String>,
    /// The agent queue's stall, as `GET /api/status` has it (DEV-1479); absent while it moves
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall: Option<QueueStall>,
}

/// A job's ticket as `GET /api/jobs?tickets=true` lists it (DEV-1325).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobTicket {
    pub title: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub assignee: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentFolderQueue {
    pub queue_stats: AgentQueueStats,
    pub queue: AgentQueueOverview,
}

/// The `agent_queue_changed` SSE event (DEV-1005): a served folder's queue
/// changed, so the `GET /api/jobs` snapshot is stale.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentQueueChangedEvent {
    /// The queue's key in `GET /api/jobs` `queues`: `.` for the server's own folder.
    pub repo: String,
}

/// One provider window's newest usage reading, as `lotar usage` lists it
/// (DEV-862, DEV-1475).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderUsageReading {
    /// `claude`, `codex`, `antigravity`, `antigravity-3p` or the runner's name.
    pub provider: String,
    /// The login (`CLAUDE_CONFIG_DIR` or `CODEX_HOME`); `None` for the default one.
    pub account: Option<String>,
    /// `five_hour`, `seven_day`, …; `None` when a paused job's text names none.
    pub window: Option<String>,
    /// `allowed`, `allowed_warning` or `rejected`.
    pub status: String,
    /// How much of the window is used, 0 to 100; `None` when only the status is known.
    pub used_percent: Option<f64>,
    /// RFC 3339 UTC time when the window resets.
    pub resets_at: Option<String>,
    /// RFC 3339 UTC time when lotar got the reading.
    pub read_at: String,
    /// The job whose agent reported it.
    pub job_id: Option<String>,
}

/// `GET /api/usage` (DEV-1475): each provider window's newest reading.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderUsageResponse {
    pub readings: Vec<ProviderUsageReading>,
}

/// The `waiting_for_you` SSE event (DEV-1480): how many tickets in the
/// folders the server serves are in a status their project's
/// `issue.waiting_states` lists and assigned to the server's user. Sent when a stream opens and
/// whenever a task or config change alters it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingForYouEvent {
    /// The server's user, as `@me` resolves; none when it can't be found (the count is then 0).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub assignee: Option<String>,
    pub count: usize,
    /// Every project's configured waiting statuses, each once; empty when
    /// `issue.waiting_states` is set nowhere, and the count is then 0.
    #[serde(default)]
    pub statuses: Vec<String>,
}

/// `GET /api/capabilities` (DEV-1214): what this server can do, so a client
/// shows only the features it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCapabilities {
    pub agents: AgentCapabilities,
}

/// The agent job features of this build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCapabilities {
    /// Whether this server runs agent jobs at all.
    pub enabled: bool,
    /// The runners a profile can name and this build can run, as profiles name them.
    pub runners: Vec<String>,
    /// Each of `runners` as people know it, such as `Claude Code` for `claude`.
    pub runner_labels: std::collections::BTreeMap<String, String>,
    /// The reasoning efforts a profile can name, lowest first.
    pub efforts: Vec<String>,
    /// The kinds of jobs lotar tells apart by the profile's name, in the queue's order.
    pub kinds: Vec<AgentKindInfo>,
    /// What can hold the queue's work back, as the queue calls it.
    pub holds: Vec<AgentHoldLabel>,
    /// Optional agent features of this build: `holds` (memory and disk
    /// gates), `hosts` (agent hosts), `t3` (the T3 Code runner) and
    /// `transcript` (job transcripts).
    pub features: Vec<String>,
}

/// A kind of agent job, as a queue entry's `kind` names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentKindInfo {
    pub name: String,
    /// Whether it finishes started work, so it starts ahead of other jobs of the same priority.
    pub starts_first: bool,
}

/// The name of one reason the queue holds work back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentHoldLabel {
    /// `memory`, `memory-error`, `disk`, `load`, `provider`, `pause`, `load-paused` or `check-lock`
    pub kind: String,
    pub label: String,
    /// The same in the fewest words, for a narrow screen.
    pub short_label: String,
}

/// The agent queue as `lotar agent queue` shows it (DEV-771).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentQueueOverview {
    /// `active` (a worker process runs), `stopped` (tickets wait, no worker runs) or `idle`
    pub worker_state: String,
    /// What the waiting tickets wait for, with tickets queued
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reason: Option<String>,
    /// The waiting tickets, in start order: priority, kind, arrival; moved entries keep their place (DEV-786)
    pub pending: Vec<AgentQueuedTicket>,
    /// The jobs waiting for their tickets' prerequisites
    pub waiting_for_prerequisites: Vec<AgentParkedTicket>,
    /// Open usage holds, including holds with no entries currently waiting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provider_holds: Vec<AgentProviderHold>,
    /// Active memory-gate hold, including when no entries are waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_hold: Option<AgentMemoryHold>,
    /// Why the memory reading failed, so the queue doesn't wait for memory or CPU (DEV-1326).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_error: Option<String>,
    /// Active disk-gate hold: new jobs in job worktrees wait for disk space (DEV-837, DEV-1326).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_hold: Option<AgentMemoryHold>,
    /// The open pauses of the queue, usage holds included, as `lotar agent queue` lists them (DEV-1326).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pauses: Vec<AgentQueuePause>,
    /// This machine's running jobs the load supervisor paused (DEV-1241, DEV-1326); the server's own folder only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub load_paused: Vec<AgentLoadPaused>,
    /// How many jobs the load supervisor lets this machine run now (DEV-1233, DEV-1326); the server's own folder only,
    /// unset while it doesn't read the load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_allowance: Option<AgentLoadAllowance>,
    /// Who holds the machine's check lock that merges wait for (DEV-1076, DEV-1326); the server's own folder only,
    /// unset while it is free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_lock: Option<AgentCheckLock>,
}

/// An open pause of the agent queue (DEV-604): a job failed on something every job like it would fail on.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentQueuePause {
    /// `signing`, `disk`, `auth`, `network`, `runner` or `usage`
    pub reason: String,
    /// The provider of an `auth`, `network` or `usage` pause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// The runner of a `runner` pause (DEV-1871).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
    /// The quota function of a `usage` hold (DEV-1010).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    /// The output line that showed it.
    pub message: String,
    pub since: String,
    /// When one held job tries again; a usage hold's deadline.
    pub next_try_at: String,
    /// The job that paused the queue, and its ticket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
}

/// A running job the load supervisor paused (DEV-1241).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentLoadPaused {
    pub job_id: String,
    pub ticket_id: String,
    pub since: String,
    pub why: String,
}

/// The load supervisor's allowance (DEV-1233).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentLoadAllowance {
    /// How many jobs this machine may run now, `light` profiles' not counted.
    pub jobs: usize,
    pub why: String,
    /// When it last changed (RFC 3339).
    pub adjusted_at: String,
    /// Since when the load has been too high, while it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overloaded_since: Option<String>,
}

/// The machine's check lock while a run holds it (DEV-1076).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCheckLock {
    /// The holder's line: what runs, where and since when; after a minute, how long it held it.
    pub held_by: String,
    /// The first run waiting in its line, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentMemoryHold {
    /// What the memory gate is waiting for now.
    pub reason: String,
    /// When the hold started (RFC 3339).
    pub since: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProviderHold {
    pub provider: String,
    /// The quota function the hold applies to (DEV-1010); unset: every job on the provider.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub function: Option<String>,
    /// Why the provider or function is held, as the hold was set.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reason: Option<String>,
    pub since: String,
    pub until: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentProviderHoldRequest {
    pub provider: String,
    pub until: String,
    /// Hold only the jobs of this quota function (DEV-1010).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub function: Option<String>,
    /// Why, shown with the hold and in the held jobs' wait reason.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum AgentProviderHoldsRequest {
    Single {
        provider: String,
        until: String,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        function: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        reason: Option<String>,
    },
    Batch {
        holds: Vec<AgentProviderHoldRequest>,
    },
}

/// A ticket waiting in the agent queue.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentQueuedTicket {
    pub ticket_id: String,
    /// Project prefix from the ticket ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Agent profile; empty for a bare runner
    pub agent: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub runner: Option<String>,
    pub queued_at: String,
    /// Failed starts so far
    pub attempts: u32,
    /// The entry starts no earlier than this
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub not_before: Option<String>,
    /// What the job does: `release`, `merge`, `review`, `fix`, another profile's name, or `run` for a bare runner (DEV-786)
    pub kind: String,
    /// The ticket's priority when the entry was queued (DEV-786)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub priority: Option<String>,
    /// Moved by hand, or a paused job's retry: it keeps its place (DEV-786)
    pub pinned: bool,
    /// Moved to the front of this machine: it takes the next free place before other folders' jobs (DEV-2143)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub machine: bool,
    /// A worker took it and is starting its job: it can't be moved (DEV-786)
    pub starting: bool,
    /// What the ticket waits for: a free slot, its ticket's running job, memory, a paused queue, a worker
    pub waits_for: String,
    /// A queue pause or a usage limit's reset holds the entry back; the pause tries again or the limit resets then (DEV-1362)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub held_until: Option<String>,
    /// The provider its job would run on: the entry's own, else its profile's, else its runner; the usage fallback's when avoid_author keeps the job off its profile's (DEV-1362, DEV-1843)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub provider: Option<String>,
    /// The model its job would run: the entry's own, else its profile's; the usage fallback's when avoid_author moves the job there (DEV-1362, DEV-1843)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub model: Option<String>,
}

/// A job waiting for its ticket's prerequisites.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentParkedTicket {
    pub ticket_id: String,
    /// Project prefix from the ticket ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Agent profile; empty for a bare runner
    pub agent: String,
    pub parked_at: String,
    /// The ticket's status before it was set to Blocked
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentJobCancelRequest {
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobCancelResponse {
    pub cancelled: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub job: Option<AgentJob>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobCancelAllResponse {
    pub cancelled: usize,
    #[serde(default)]
    pub jobs: Vec<AgentJob>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationInspectResponse {
    pub scope: String,
    pub source: String,
    pub scope_exists: bool,
    pub scope_yaml: String,
    /// The rules that run for the scope, left out when they are `scope_yaml`
    /// itself, which on a large rule file halves the answer (DEV-1366).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_yaml: Option<String>,
    /// The version of the scope's file, also when there is none: send it as
    /// `expected_version` with the save (DEV-2266).
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationSetRequest {
    /// Required: `None` only so the route can answer "Missing yaml payload".
    #[serde(default)]
    pub yaml: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    /// The `version` the caller read: 409 when the scope's file changed since,
    /// was created or was deleted. Without it the rules are saved regardless.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub expected_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationSetResponse {
    pub updated: bool,
    pub warnings: Vec<String>,
    pub info: Vec<String>,
    pub errors: Vec<String>,
}

/// Answer of `POST /api/config/set` and `POST /api/agents/profiles`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigSetResponse {
    #[serde(flatten)]
    pub outcome: AutomationSetResponse,
    /// The version of the config file after this save, to send as
    /// `expected_version` with the next one (DEV-2271).
    pub version: String,
}

/// Run rules' manual actions (`on.manual`) on the tasks they match now
/// (DEV-241). This is how automations run on a schedule: from cron.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct AutomationRunRequest {
    /// Names of the rules to run; empty runs every rule with a manual action.
    #[serde(default)]
    pub rules: Vec<String>,
    /// Only consider tasks matching this query (search syntax of the task list).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// Report what would change without changing anything.
    #[serde(default)]
    pub dry_run: bool,
}

/// One rule acting on one task in a manual run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationRunEntry {
    pub rule: String,
    pub task: String,
    pub actions: Vec<AutomationSimulatedAction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationRunResponse {
    pub dry_run: bool,
    /// Enabled rules with a manual action that were considered.
    pub rules: Vec<String>,
    /// How many tasks were checked.
    pub checked: usize,
    pub entries: Vec<AutomationRunEntry>,
}

/// Request to simulate automation rules for a given event
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationSimulateRequest {
    /// The task ID to simulate against
    pub ticket_id: String,
    /// The event to simulate. Canonical names: "created", "updated",
    /// "assigned", "commented", "sprint_changed", "release_changed", "archived",
    /// "unarchived", "deleted", "restored", "moved", "sprint_started",
    /// "sprint_closed", "released", "job_started",
    /// "job_completed", "job_failed", "job_cancelled", "job_paused", "manual",
    /// "unblocked", "plan_drift", "queue_stall", "queue_moving", "agent_anomaly". Matching
    /// is case-insensitive and legacy aliases are accepted ("job_start",
    /// "complete", "success", "error", "failure", "cancel", "pause").
    pub event: String,
    /// Optional in the payload but ignored: the automation scope always
    /// follows the ticket's project prefix.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    /// Simulate this rule (an automation rule object, as in automation.yml)
    /// instead of the saved ones, e.g. while it is still being edited
    /// (DEV-241). Its conditions are checked against the task as it is.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub rule: Option<serde_json::Value>,
}

/// Response showing what would happen when automation rules are applied
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationSimulateResponse {
    /// Whether any rules matched
    pub matched: bool,
    /// Every rule the event fires, in file order (DEV-477)
    pub rules: Vec<AutomationSimulatedRule>,
    /// Actions of all those rules, in the same order
    pub actions: Vec<AutomationSimulatedAction>,
    /// Current task state (before automation)
    pub task_before: Option<TaskDTO>,
    /// Simulated task state (after automation)
    pub task_after: Option<TaskDTO>,
    /// Parts of the preview that are only decided when the rule really runs
    /// (event-only template values, runtime assignee tokens, sprint changes),
    /// the fields a change event has to change for the rule to fire, and,
    /// when nothing matched, rules that only fire when several fields change
    /// in the same update.
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// A single action that would be performed by automation
/// One rule a simulated event fires
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationSimulatedRule {
    /// The rule's name, or `Rule <position>` when it has none
    pub name: String,
    /// What this rule would do, on top of the rules before it
    pub actions: Vec<AutomationSimulatedAction>,
    /// This rule's part of the response's warnings
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationSimulatedAction {
    /// Action type: "set_status", "set_assignee", "add_tag", etc.
    pub action: String,
    /// Description of what would change
    pub description: String,
}

/// Queue statistics for agent jobs
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentQueueStats {
    /// Number of jobs currently running
    pub running: usize,
    /// Number of jobs waiting in queue
    pub queued: usize,
    /// Maximum parallel jobs (None = unlimited)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub max_parallel: Option<usize>,
}

/// `GET /api/status` (DEV-881): this instance's running jobs, its agent queue
/// and the tickets that wait for someone, for a tool that shows several
/// instances side by side. Every link is absolute.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusFeed {
    /// Format version; grows when fields are added, changes meaning never.
    pub version: u32,
    pub instance: StatusInstance,
    /// When this document was made (RFC 3339).
    pub generated_at: String,
    /// The jobs running now, oldest first.
    pub running: Vec<StatusRunningJob>,
    pub queue: StatusQueue,
    /// Tickets in a status their project's `issue.waiting_states` or `issue.blocked_states` lists (DEV-1482), longest waiting first.
    pub waiting: Vec<StatusWaitingTicket>,
    /// Tickets in a status their project's `issue.waiting_states` lists, by assignee, unassigned under
    /// `""`; assignees with none are left out, and it is empty when no list is set (DEV-1480).
    #[serde(default)]
    pub waiting_count: std::collections::BTreeMap<String, usize>,
    pub jobs_24h: StatusJobActivity,
    pub hosts: Vec<StatusAgentHost>,
    /// This machine's gates that hold new jobs (DEV-1477).
    pub machine: StatusMachine,
    /// Each provider with running jobs, recent failures or a failure hold on this machine, in every tasks folder,
    /// by name (DEV-1595, version 5).
    #[serde(default)]
    pub providers: Vec<StatusProvider>,
    /// Structured question comments by ticket in the last 24 hours.
    pub questions_24h: std::collections::BTreeMap<String, usize>,
    /// The agent queue's stall once it lasted `agent.stall.minutes` (DEV-1479, version 3); null while it moves.
    #[serde(default)]
    pub stall: Option<QueueStall>,
    /// Runaway agent work (DEV-1478): profiles that loop, then tickets with
    /// many jobs, most jobs first.
    #[serde(default)]
    pub odd: Vec<StatusOdd>,
}

/// Work that could start waits while fewer jobs run than `agent.stall.running`
/// (or a lower `agent.worktree.max_parallel_jobs`), for `agent.stall.minutes`
/// or longer (DEV-1479). A hub counts all the folders it serves.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueueStall {
    /// When the stall began: the first look that saw it (RFC 3339).
    pub since: String,
    /// Whole minutes since then, at the last look.
    pub minutes: u64,
    /// Jobs running at the last look.
    pub running: usize,
    /// Fewer running jobs than this while work could start is a stall.
    pub threshold: usize,
    /// Queued jobs that could start: not those that wait for their own ticket's running job.
    pub queued: usize,
    /// What those jobs wait for, most first.
    pub waits: Vec<QueueStallWait>,
    /// The provider holds those jobs wait for.
    pub holds: Vec<QueueStallHold>,
    /// When the last look was (RFC 3339): `lotar serve` looks every minute.
    pub checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueueStallWait {
    /// The first clause of the entries' `waits_for`: "starting", "a free slot", "the claude usage hold".
    pub waits_for: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueueStallHold {
    pub provider: String,
    /// When the hold ends (RFC 3339).
    pub until: String,
}

/// One sign of runaway agent work in `GET /api/status` (DEV-1478).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusOdd {
    /// `profile_loop` or `ticket_jobs`.
    pub kind: String,
    /// The looping profile (`profile_loop`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The ticket (`ticket_jobs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    /// Runs in the last hour (`profile_loop`), jobs in 24 hours (`ticket_jobs`).
    pub count: usize,
    /// The profile's usual runs per hour over the 23 hours before (`profile_loop`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usual: Option<f64>,
    /// One line for a person: `fix: 12 runs in the last hour, usually 0.5`.
    pub text: String,
    /// The Agents page filtered to the profile or the ticket.
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StatusJobActivity {
    /// Keyed by agent profile, or the empty string for a bare runner.
    pub profiles: std::collections::BTreeMap<String, StatusJobProfile>,
    pub runs_by_ticket: std::collections::BTreeMap<String, usize>,
    /// Newest first.
    pub failed_jobs: Vec<StatusFailedJob>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StatusJobProfile {
    pub finished: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub cost_usd: f64,
    /// Runs by the time they were queued, else created, 24 one-hour buckets ending at generated_at, most recent first.
    pub runs_per_hour: [usize; 24],
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusFailedJob {
    pub ticket_id: String,
    pub profile: String,
    pub finished_at: String,
    pub job_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusAgentHost {
    pub name: String,
    pub hours: Option<String>,
    pub timezone: Option<String>,
    /// Whether it has a `wake` command: it is switched on only when its capacity is needed, so being off is normal (DEV-2575).
    pub on_demand: bool,
    pub within_hours: bool,
    pub reachable: Option<bool>,
    /// When the server last found the host ready (RFC 3339); unset when it hasn't since it started (DEV-1477).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    pub running_job_ids: Vec<String>,
}

/// This machine's gates (DEV-1477): each reading against the limit that holds new jobs here.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StatusMachine {
    /// The 1-minute load average; over `limit` (`max_load_per_core` times the cores) with the CPU busy, new jobs wait.
    pub load: StatusGate,
    /// Free memory in percent of RAM; under `limit` (`warn_min_free_percent`) with memory pressure warn, new jobs wait.
    pub memory: StatusGate,
    /// Free GB on the fullest volume of the job worktrees and the build root; under `limit` (`min_free_gb`), new jobs wait.
    pub disk: StatusGate,
    /// How many jobs the load supervisor lets this machine run now; unset while it doesn't read the load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowance: Option<AgentLoadAllowance>,
    /// Swap in use in percent, against `max_swap_percent`; unset without swap, or with the memory gate off (DEV-1595).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_percent: Option<f64>,
    /// The 5-minute load average per core, against `max_load_per_core`; unset while the load isn't read (DEV-1595).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_per_core: Option<f64>,
}

/// One provider on this machine against `agent.provider_gate` and `agent.provider_health` (DEV-1595).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StatusProvider {
    pub provider: String,
    /// Its jobs that count toward `max_parallel_jobs`: not those on an agent host.
    pub running: usize,
    /// Its failures within `agent.provider_health.window`, not yet counted into a hold.
    pub failures: usize,
    /// When its failure hold ends (RFC 3339); unset while it isn't held for failures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_until: Option<String>,
}

/// One gate's reading (DEV-1477).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StatusGate {
    /// False while the gate is switched off.
    pub enabled: bool,
    /// The reading; unset when off or unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    /// The limit the reading is held against; unset when off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    /// Whether the gate holds new jobs now.
    pub holds: bool,
    /// More of the reading: the CPU use, swap, or why it holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Why the reading failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusInstance {
    /// `ui.name`, else the repository's folder name.
    pub name: String,
    /// The web UI's address: `server.public_url`, else the address the request was sent to.
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusRunningJob {
    pub job_id: String,
    pub ticket_id: String,
    /// The ticket's title; empty when the ticket can't be read.
    pub title: String,
    /// The agent profile (fix, review, merge, ...); empty for a bare runner.
    pub profile: String,
    pub runner: String,
    pub started_at: String,
    /// Since when the job has been starting its agent's session, which has not answered yet; absent once it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting_since: Option<String>,
    /// The job's log in this instance's UI.
    pub job_url: String,
    pub ticket_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusQueue {
    /// Waiting entries over every served folder, as `queue_stats.queued` of the job list.
    pub count: usize,
    /// The queue starts no new job: memory or disk space is short, the queue is paused, or the last queue worker
    /// stopped on an error, in every served folder where work waits. A hold of one provider doesn't count.
    pub held: bool,
    /// Why it is held.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub held_reason: Option<String>,
    /// The waiting entries in start order, as `lotar agent queue` lists them.
    pub entries: Vec<StatusQueueEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusQueueEntry {
    pub ticket_id: String,
    /// The agent profile, the kind of job (fix, review, merge, ...); empty for a bare runner.
    pub profile: String,
    pub queued_at: String,
    /// What the entry waits for.
    pub waits_for: String,
    pub ticket_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusWaitingTicket {
    pub ticket_id: String,
    pub title: String,
    /// The configured waiting or blocked status it is in.
    pub status: String,
    /// Who it waits on.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub assignee: Option<String>,
    /// When it got that status: the date of its question (RFC 3339).
    pub since: String,
    pub ticket_url: String,
}

/// Where `POST /api/agent-queue/move` puts an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentQueueMove {
    First,
    /// To the front, also before the jobs of the machine's other tasks folders (DEV-2143)
    Machine,
    Up,
    Down,
    Last,
}

/// Body of `POST /api/agent-queue/move`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentQueueMoveRequest {
    pub ticket_id: String,
    /// The entry's profile, needed when the ticket is queued for several.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent: Option<String>,
    pub to: AgentQueueMove,
}

/// Answer of `POST /api/agent-queue/move`: the moved entry, its place and the queue.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentQueueMoveResponse {
    pub entry: AgentQueuedTicket,
    /// The entry's place in the start order, from 1
    pub position: usize,
    /// Entries in the queue
    pub total: usize,
    /// The queue after the move, as `GET /api/jobs` lists it
    pub queue: AgentQueueOverview,
}

/// List of available agent profiles
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfilesResponse {
    pub profiles: Vec<AgentProfileInfo>,
    /// Agent CLIs found on the server's PATH.
    #[serde(default)]
    pub installed_runners: Vec<String>,
    /// Project the profiles were resolved for (the default project when none was asked for);
    /// none when no project resolves or the default project has no folder.
    #[serde(default)]
    pub project: Option<String>,
}

/// Basic info about an agent profile
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfileInfo {
    pub name: String,
    pub runner: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub description: Option<String>,
    /// Model the profile asks its CLI for, when set: a name in
    /// `agent.models` resolved to its model ID (DEV-1368).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub model: Option<String>,
    /// The `agent.models` name the profile's `model` uses, when it uses one.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub model_name: Option<String>,
    /// Where `model` came from when it is a name: `agent.models`, or the
    /// `LOTAR_MODEL_<NAME>` variable that overrides it.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub model_source: Option<String>,
    /// Reasoning effort the profile asks for, when set.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort: Option<String>,
    /// Provider the profile runs its model on (t3 runner), when set.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub provider: Option<String>,
    /// `read-only`, `workspace` or `full`.
    pub permissions: String,
}

/// Body of `POST /api/agents/profiles`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct AgentProfileCreateRequest {
    /// Profile name; tickets assigned to `@name` start a job with it.
    pub name: String,
    /// A runner name such as `claude`, `codex` or `copilot` (see the agent docs).
    pub runner: String,
    /// Project prefix to add it to; defaults to the default project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Add it to the global config (all projects) instead.
    #[serde(default)]
    pub global: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// T3 Code provider instance for the t3 runner, such as `claudeAgent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// `read-only`, `workspace` (default) or `full`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobLogsResponse {
    pub job: AgentJob,
    pub events: Vec<AgentJobEvent>,
}

/// `GET /api/jobs/inputs`: what the job's run went in with, `null` when its log has no record (jobs from before
/// DEV-767, logging off, a commit retry that didn't run the agent).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobInputsResponse {
    pub inputs: Option<AgentJobRunInputs>,
}

/// `GET /api/jobs/t3-thread` (DEV-849).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobT3ThreadResponse {
    pub thread: AgentJobT3Thread,
}

/// The prompt and settings a job's run started with (DEV-767), written to its log as the first turn goes out.
/// Secrets stay out: environment variables, MCP server env and HTTP headers are listed by name only.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentJobRunInputs {
    pub at: String,
    /// The first turn's prompt, exactly as the agent got it.
    pub prompt: String,
    /// The prompt's parts in order, covering all of it.
    pub sections: Vec<AgentJobPromptSection>,
    pub instructions_source: AgentJobInstructionsSource,
    pub settings: AgentJobRunSettings,
    /// The environment variables the agent's process got on top of the inherited ones: names only.
    pub env: Vec<String>,
}

/// One part of a job's prompt, from its heading line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentJobPromptSection {
    pub heading: String,
    /// Offset in the prompt, in Unicode code points.
    pub start: usize,
    /// Length in Unicode code points.
    pub length: usize,
}

/// Where the prompt's agent instructions came from; `None` when there were none.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentJobInstructionsSource {
    /// `agent.instructions`, or lotar's built-in text when it is unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<AgentJobInstructionsOrigin>,
    /// The profile's own `instructions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<AgentJobInstructionsOrigin>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentJobInstructionsOrigin {
    /// `builtin` (lotar's docs/help/agent-instructions.md), `inline` (text in the config) or `file`.
    pub kind: String,
    /// The file `builtin` and `file` instructions were read from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// The settings a job's session (or `command` runner) started with.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentJobRunSettings {
    pub runner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_profile: Option<String>,
    /// The harnessmux agent the session runs; `None` for the `command` runner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// `read-only`, `workspace` or `full`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<String>,
    /// `deny`, `allow-reads`, `allow` or `ask`: what happens when the agent asks for a permission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_permission: Option<String>,
    #[serde(default)]
    pub rules: AgentJobRunRules,
    /// The agent's own ACP config options.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
    /// Extra directories the agent may write to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_dirs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<AgentJobMcpServer>,
    /// The directory the agent runs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The T3 Code thread's title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The profile's `command` and `args`, as configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<AgentJobRunSession>,
}

/// The permission rules a session ran with, decided before `on_permission`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentJobRunRules {
    /// Commands refused, such as `git push`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny_commands: Vec<String>,
    /// Tools allowed without asking.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny_tools: Vec<String>,
    /// Edits outside the working directory and `add_dirs` are refused.
    #[serde(default)]
    pub confine_writes: bool,
}

/// An MCP server the session got; `env` and `headers` are names only.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentJobMcpServer {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<String>,
    /// The tools the server offers the job, when lotar limits them (its own `lotar` server).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
}

/// The harnessmux session a job ran in.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentJobRunSession {
    pub name: String,
    /// `new`, `resumed` (the next turn of an existing session) or `taken_over` (a job that took over a T3 Code
    /// thread that ran again without one, DEV-1293).
    pub mode: String,
    /// The profile's `session`: `new`, `continue` or `fresh`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentJobMessageRequest {
    pub id: String,
    pub message: String,
}

/// Answers the job's open question (`AgentJob.question`) with one of its options.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentJobAnswerRequest {
    pub id: String,
    /// `AgentJob.question.request`.
    pub request: String,
    /// One of `AgentJob.question.options[].id`.
    pub option: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobMessageResponse {
    pub accepted: bool,
    pub job: AgentJob,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // DEV-1183: the agent, automation and project routes serialize through these types; they must keep the JSON the
    // routes built by hand before.
    #[test]
    fn job_cancel_all_response_sends_an_empty_jobs_list() {
        let body = serde_json::to_value(AgentJobCancelAllResponse { cancelled: 0, jobs: Vec::new() }).unwrap();
        assert_eq!(body, json!({"cancelled": 0, "jobs": []}));
    }

    // DEV-2021: only the route is strict.
    #[test]
    fn a_saved_job_request_with_another_versions_field_stays_readable() {
        let saved = json!({"ticket_id": "DEV-1", "prompt": "go", "quota_function": "ops", "from_a_newer_lotar": 1});
        let request: AgentJobCreateRequest = serde_json::from_value(saved).unwrap();
        assert_eq!((request.ticket_id.as_str(), request.quota_function.as_deref()), ("DEV-1", Some("ops")));
    }

    #[test]
    fn job_cancel_and_message_responses_carry_the_job() {
        let job = AgentJob { id: "job-1".into(), ..AgentJob::default() };
        let cancel = serde_json::to_value(AgentJobCancelResponse { cancelled: true, job: Some(job.clone()) }).unwrap();
        assert_eq!(cancel["cancelled"], json!(true));
        assert_eq!(cancel["job"]["id"], json!("job-1"));
        let message = serde_json::to_value(AgentJobMessageResponse { accepted: true, job }).unwrap();
        assert_eq!(message["accepted"], json!(true));
        assert_eq!(message["job"]["id"], json!("job-1"));
    }

    #[test]
    fn job_logs_response_keeps_null_event_messages() {
        let event = AgentJobEvent { kind: "agent_job_started".into(), sequence: 1, at: "2026-12-08T00:00:00Z".into(), ..AgentJobEvent::default() };
        let body = serde_json::to_value(AgentJobLogsResponse { job: AgentJob::default(), events: vec![event] }).unwrap();
        assert_eq!(body["events"], json!([{"kind": "agent_job_started", "sequence": 1, "at": "2026-12-08T00:00:00Z", "message": null}]));
    }

    #[test]
    fn job_inputs_response_sends_null_without_a_record() {
        assert_eq!(serde_json::to_value(AgentJobInputsResponse { inputs: None }).unwrap(), json!({"inputs": null}));
    }

    #[test]
    fn agent_profiles_response_sends_runners_and_a_null_project() {
        let body = serde_json::to_value(AgentProfilesResponse { profiles: Vec::new(), installed_runners: vec!["claude".into()], project: None }).unwrap();
        assert_eq!(body, json!({"profiles": [], "installed_runners": ["claude"], "project": null}));
    }

    #[test]
    fn automation_set_request_tells_a_missing_yaml_apart() {
        let missing: AutomationSetRequest = serde_json::from_value(json!({"project": "DEV"})).unwrap();
        assert!(missing.yaml.is_none());
        let empty: AutomationSetRequest = serde_json::from_value(json!({"yaml": ""})).unwrap();
        assert_eq!(empty.yaml.as_deref(), Some(""));
    }
}
