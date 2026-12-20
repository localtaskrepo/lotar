use serde::de::Deserializer;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::config::types::SyncRemoteConfig;

mod task_body;
pub use task_body::{TASK_CREATE_KEYS, TASK_UPDATE_KEYS};

/// Configuration endpoints serialize this shared resolved contract, including
/// project-only `review_reviewers` (empty for global resolution).
pub type ResolvedConfigDTO = crate::config::types::ResolvedConfig;

// Single lifecycle-visibility enum shared by the storage filter and the API
// list filter (DEV-92). Defined in the storage layer next to `TaskFilter`.
pub use crate::storage::filter::DeletionFilter;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipKind {
    Dependency,
    Hierarchy,
    Related,
    Fixes,
    Duplicate,
}

/// Mutation vocabulary is relative to the addressed source task. Graph edge
/// kinds remain canonical and deliberately do not encode storage direction.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipField {
    DependsOn,
    Blocks,
    Related,
    Fixes,
    Parent,
    Children,
    DuplicateOf,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipOperation {
    Add,
    Remove,
    ChangeKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RelationshipGraphRequest {
    pub project: Option<String>,
    pub task_id: Option<String>,
    pub depth: Option<usize>,
    pub max_nodes: Option<usize>,
    pub relationship_kinds: Option<Vec<RelationshipKind>>,
    pub include_isolated: Option<bool>,
    #[serde(default)]
    pub filters: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipTaskSummary {
    pub id: String,
    pub title: String,
    pub status: crate::types::TaskStatus,
    pub priority: crate::types::Priority,
    pub task_type: crate::types::TaskType,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task_state: Option<TaskStateDTO>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reporter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub assignee: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort: Option<String>,
    pub tags: Vec<String>,
    pub sprints: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub due_date: Option<String>,
    pub created: String,
    pub modified: String,
    pub custom_fields: crate::types::CustomFields,
}

impl From<&TaskDTO> for RelationshipTaskSummary {
    fn from(task: &TaskDTO) -> Self {
        Self {
            id: task.id.clone(),
            title: task.title.clone(),
            status: task.status.clone(),
            priority: task.priority.clone(),
            task_type: task.task_type.clone(),
            task_state: task.task_state.clone(),
            reporter: task.reporter.clone(),
            assignee: task.assignee.clone(),
            effort: task.effort.clone(),
            tags: task.tags.clone(),
            sprints: task.sprints.clone(),
            due_date: task.due_date.clone(),
            created: task.created.clone(),
            modified: task.modified.clone(),
            custom_fields: task.custom_fields.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipNode {
    pub id: String,
    pub title: Option<String>,
    pub status: Option<String>,
    pub project: String,
    /// active, external (read-only sibling workspace), deleted, missing,
    /// ambiguous, or unreadable. No filesystem paths are exposed.
    pub state: String,
    pub is_done: bool,
    pub matches_filter: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task: Option<RelationshipTaskSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipProvenance {
    pub task_id: String,
    pub field: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipEdge {
    pub source: String,
    pub target: String,
    pub kind: RelationshipKind,
    pub provenance: Vec<RelationshipProvenance>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipIssue {
    pub id: String,
    pub code: String,
    pub severity: String,
    pub message: String,
    pub tasks: Vec<String>,
    pub repairable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipGraphResponse {
    pub nodes: Vec<RelationshipNode>,
    pub edges: Vec<RelationshipEdge>,
    pub issues: Vec<RelationshipIssue>,
    pub revision: String,
    pub complete: bool,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipCheckResponse {
    pub issues: Vec<RelationshipIssue>,
    pub revision: String,
    pub complete: bool,
}

/// A task in another repo's LoTaR (DEV-386), read now: its status, title
/// and link, or why it is unresolved.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CrossRepoTaskDTO {
    /// `repo:ID` with the canonical ID; the request's value when unresolved.
    pub reference: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub status: Option<String>,
    /// Done by the other repo's done-state policy.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub done: Option<bool>,
    /// The other repo's web link (its `server.public_url`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub url: Option<String>,
    /// Why the reference does not resolve now.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub unresolved: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipMutationRequest {
    pub source: String,
    pub target: String,
    pub kind: RelationshipField,
    pub operation: RelationshipOperation,
    pub from_kind: Option<RelationshipField>,
    pub expected_current: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipMutationResponse {
    pub changed: bool,
    pub changed_tasks: Vec<String>,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RelationshipRepairRequest {
    pub project: Option<String>,
    #[serde(default)]
    pub issue_ids: Vec<String>,
    #[serde(default)]
    pub apply: bool,
    pub revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipRepairResponse {
    pub applied: bool,
    pub changed_tasks: Vec<String>,
    pub revision: String,
    pub issues: Vec<RelationshipIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskDTO {
    pub id: String,
    /// The task's web link `<server.public_url>/task/<ID>` (DEV-332);
    /// omitted while the workspace sets no public URL.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub url: Option<String>,
    pub title: String,
    pub status: crate::types::TaskStatus,
    pub priority: crate::types::Priority,
    pub task_type: crate::types::TaskType,
    /// Soft-deletion tombstone timestamp (UTC RFC3339, DEV-92). Serialized
    /// only while the task is deleted; omitted for active tasks. Lifecycle
    /// transitions never touch `modified`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub deleted_at: Option<String>,
    /// The task is archived (DEV-4): its file is in the project's
    /// `@archive` folder and it is read-only. Serialized only when true.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub archived: bool,
    /// Earlier IDs of a task moved between projects, oldest first (DEV-183).
    /// Requests may still use them; they resolve to this task.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub moved_from: Vec<String>,
    /// Server-computed runtime projection (DEV-21): completion flag, due
    /// bucket, and the server-local calendar day at build time. Computed
    /// from the task's own project configuration and the shared due
    /// parser; never persisted in the task YAML.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task_state: Option<TaskStateDTO>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reporter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub assignee: Option<String>,
    pub created: String,
    pub modified: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub due_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub subtitle: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub description: Option<String>,
    // Always serialized, even when empty: the API contract and the web
    // types treat these collections as required (DEV-276).
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub relationships: crate::types::TaskRelationships,
    #[serde(default)]
    pub comments: Vec<crate::types::TaskComment>,
    #[serde(default)]
    pub references: Vec<crate::types::ReferenceEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub sprints: Vec<u32>,
    #[serde(skip_serializing_if = "crate::api_types::btreemap_u32_is_empty", default)]
    pub sprint_order: BTreeMap<u32, u32>,
    /// Releases the task belongs to (DEV-393).
    #[serde(default)]
    pub releases: Vec<u32>,
    #[serde(default)]
    pub history: Vec<crate::types::TaskChangeLogEntry>,
    #[serde(default)]
    pub custom_fields: crate::types::CustomFields,
    /// The children's status and how many are finished (DEV-1061); omitted
    /// for a task without children. Computed when the task is read, never
    /// stored.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub child_progress: Option<ChildProgressDTO>,
}

/// A parent's children and how many of them are finished (DEV-1061).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ChildProgressDTO {
    /// Children in a done state of their project, or in a won't-do state.
    pub done: usize,
    pub total: usize,
    /// Its `children` list plus every task whose `parent` names it: the list's
    /// order first, then those named only by `parent`.
    pub children: Vec<ChildStatusDTO>,
}

/// One child of a parent, as [`ChildProgressDTO`] lists it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChildStatusDTO {
    pub id: String,
    pub title: String,
    pub status: crate::types::TaskStatus,
    /// Whether it counts as finished: a done state or a won't-do state.
    pub done: bool,
    /// A child in another repo (`repo:ID`, DEV-1063): its web link from
    /// that repo's `server.public_url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A child in another repo that cannot be read now, and why; it counts
    /// as not finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved: Option<String>,
}

/// Response from `POST /api/tasks/comment`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskCommentResponse {
    pub data: TaskDTO,
    /// Present and true when the question was already open.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped: bool,
    /// Date of the identical open question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_question: Option<String>,
}

/// Due classification for [`TaskStateDTO`], matching the shared query
/// executor's due-bucket vocabulary. Only the `overdue` bucket excludes
/// terminal tasks; a task due today stays `today` even when done, and a
/// terminal past-due task has no bucket at all.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TaskDueBucketDTO {
    Today,
    Soon,
    Later,
    Overdue,
}

/// Server-computed runtime task state (DEV-21), attached to every
/// `TaskDTO` produced by the actual task service (get/list/create/update/
/// bulk/reference and SSE payloads). All fields are derived from the
/// task's own project configuration, the shared due parser, and the
/// injected clock at DTO build time.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskStateDTO {
    /// Whether the task's status is terminal under its project's
    /// effective `issue.done_states` policy.
    pub is_done: bool,
    /// The ordered EFFECTIVE completion policy actually used for THIS task
    /// (resolved from the task's actual storage root; explicit lists keep
    /// their configured order, inferred lists follow the inference steps).
    /// Lets clients classify optimistic status changes for homonymous or
    /// foreign-root tasks without borrowing a prefix-level config policy
    /// that may belong to a different root. Never persisted in task YAML.
    pub done_states: Vec<String>,
    /// Due bucket from the shared due parser and server-local calendar
    /// day; `null` when the task has no (parseable) due date or when a
    /// terminal task is past due. Always serialized (the declared
    /// contract marks it required-nullable).
    pub due_bucket: Option<TaskDueBucketDTO>,
    /// Server-local calendar day (`YYYY-MM-DD`) when this snapshot was
    /// computed, so clients can detect day rollover.
    pub calendar_day: String,
}

pub fn btreemap_u32_is_empty(map: &BTreeMap<u32, u32>) -> bool {
    map.is_empty()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskOrderRequest {
    pub task: String,
    #[serde(default)]
    pub sprint: Option<u32>,
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub allow_closed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskOrderResponse {
    pub status: String,
    pub tasks: Vec<String>,
    pub changed: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sprint_id: Option<u32>,
}

fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let inner = Option::<T>::deserialize(deserializer)?;
    Ok(Some(inner))
}

/// Creation payload shared by REST, MCP, and UI clients.
///
/// Enum values (`status`, `priority`, `task_type`) are raw strings validated
/// and canonicalized by the service against the target project's resolved
/// configuration, so callers must not pre-validate against global config.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TaskCreate {
    pub title: String,
    pub project: Option<String>,
    /// Initial status; validated against the target project's config. When
    /// omitted, branch inference or the project default applies atomically.
    pub status: Option<String>,
    pub priority: Option<String>,
    pub task_type: Option<String>,
    pub reporter: Option<String>,
    pub assignee: Option<String>,
    pub due_date: Option<String>,
    pub effort: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub relationships: Option<crate::types::TaskRelationships>,
    /// Object form wins per key over legacy `fields` key/value payloads.
    pub custom_fields: Option<crate::types::CustomFields>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub sprints: Vec<u32>,
    /// Release ids to add the new task to (DEV-393).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub releases: Vec<u32>,
}

/// A status and/or assignee change made while an agent job runs on the
/// ticket (DEV-320). It is not applied now: the job's end applies it in
/// place of the `set` of the `job_completed`, `job_failed` or
/// `job_cancelled` rules. An empty `assignee` clears the assignee.
/// `cleared` names fields whose recorded change was dropped because they
/// were set back to the ticket's current value (DEV-340); the job's rules
/// decide them again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobOutcome {
    pub job_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleared: Vec<JobOutcomeField>,
}

/// A field a job's outcome can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobOutcomeField {
    Status,
    Assignee,
}

impl JobOutcomeField {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Assignee => "assignee",
        }
    }
}

impl JobOutcome {
    /// One line per field, for command output: "HelpNeeded will be set when
    /// job <id> ends".
    pub fn describe(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(status) = self.status.as_deref() {
            lines.push(format!("{status} will be set when job {} ends", self.job_id));
        }
        match self.assignee.as_deref() {
            Some("") => lines.push(format!("The assignee will be cleared when job {} ends", self.job_id)),
            Some(assignee) => lines.push(format!("{assignee} will be assigned when job {} ends", self.job_id)),
            None => {}
        }
        for field in &self.cleared {
            lines.push(format!("deferred {} cleared; the job's rules decide when job {} ends", field.as_str(), self.job_id));
        }
        lines
    }

    pub fn is_empty(&self) -> bool {
        self.status.is_none() && self.assignee.is_none() && self.cleared.is_empty()
    }
}

/// How a finding report was handled (DEV-317).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FindingState {
    /// No ticket had the key; one was created.
    New,
    /// The newest ticket with the key is done; a new one was created.
    Recurred,
    /// An open ticket has the key; a report with a new description was
    /// added to it as a comment, one without only updated `finding_seen`.
    Open,
    /// The newest ticket with the key was closed as won't do; nothing changed.
    Suppressed,
    /// No open ticket had the key; it was added to the open bundle ticket of
    /// the day (`lotar add --bundle`, DEV-800).
    Bundled,
}

/// An open ticket whose title shares most words with a new one's (DEV-562):
/// the `similar` list of `/api/tasks/add` and MCP `task_create`. It may
/// report the same problem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimilarTask {
    pub id: String,
    pub title: String,
}

/// What a finding report did: the `finding` object of `/api/tasks/add`,
/// MCP `task_create` and `lotar add --finding --format json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingReport {
    pub created: bool,
    pub state: FindingState,
    /// The new ticket, or the existing one that already reports the finding.
    pub id: String,
    /// An open ticket got this report as a comment; `false` when the report
    /// said nothing new and only `finding_seen` was updated (DEV-321). Not
    /// part of the wire format.
    #[serde(skip)]
    pub commented: bool,
}

impl FindingReport {
    /// One line naming the ticket, for text output.
    pub fn describe(&self, key: &str) -> String {
        match self.state {
            FindingState::New => format!("Created {} for finding {key}", self.id),
            FindingState::Recurred => format!("Created {} for finding {key}; it was fixed before and came back", self.id),
            FindingState::Open if self.commented => format!("{} already reports finding {key}; added this report as a comment", self.id),
            FindingState::Open => format!("{} already reports finding {key}; seen again with nothing new, no comment added", self.id),
            FindingState::Suppressed => format!("{} reported finding {key} and was closed as won't do; nothing created", self.id),
            FindingState::Bundled => format!("Added finding {key} to {}, today's bundle", self.id),
        }
    }
}

/// Patch payload shared by REST, MCP, and UI clients.
///
/// Field presence is tri-state on the wire: omitted = no-op, `null` = clear,
/// value = set. Internally `None` means no-op and the empty sentinel (empty
/// string for scalars, empty collection/map for lists) means clear, matching
/// the historical empty-clears behavior. Transport adapters translate `null`
/// to the empty sentinel. `title`, `status`, `priority`, and `task_type`
/// cannot be cleared: `null` is treated as omitted. Enum strings are
/// validated and canonicalized by the service against the task's project
/// configuration. `tags`, `acceptance_criteria`, `relationships`,
/// `custom_fields`, and `sprints` replace the whole value when set.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TaskUpdate {
    pub title: Option<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub task_type: Option<String>,
    /// Empty string clears.
    pub reporter: Option<String>,
    /// Empty string clears.
    pub assignee: Option<String>,
    /// Empty string clears.
    pub due_date: Option<String>,
    /// Empty string clears.
    pub effort: Option<String>,
    /// Empty string clears.
    pub description: Option<String>,
    /// Replace whole list; empty list clears.
    pub tags: Option<Vec<String>>,
    /// Replace whole list; empty list clears.
    pub acceptance_criteria: Option<Vec<String>>,
    /// Replace whole map; empty map clears.
    pub relationships: Option<crate::types::TaskRelationships>,
    /// Replace whole map; empty map clears all fields.
    pub custom_fields: Option<crate::types::CustomFields>,
    /// Replace sprint memberships; empty list clears them.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sprints: Option<Vec<u32>>,
    /// Replace release memberships; empty list clears them (DEV-393).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub releases: Option<Vec<u32>>,
}

/// Move a task to another project (DEV-183). The task gets the next free
/// number there; its old ID keeps working through a redirect. Values that the
/// target project does not allow fall back to its defaults unless set here.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TaskMoveRequest {
    /// The task to move (an old ID of an already moved task works too).
    pub id: String,
    /// Prefix of the project to move it to.
    pub project: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub priority: Option<String>,
    /// Empty string clears.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reporter: Option<String>,
    /// Empty string clears.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub assignee: Option<String>,
    /// Custom field values to set; `null` or an empty string removes one.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub custom_fields: Option<crate::types::CustomFields>,
    /// Report what would happen without changing anything.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub dry_run: bool,
}

/// One value the move changed to fit the target project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskMoveChange {
    pub field: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub old: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub new: Option<String>,
}

/// Result of a task move (DEV-183). For a dry run, `task` shows the task as
/// it would look after the move and nothing was written.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskMoveResponse {
    /// The ID the task had (after following earlier moves).
    pub from: String,
    /// Its new ID.
    pub to: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub changes: Vec<TaskMoveChange>,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub dry_run: bool,
    pub task: TaskDTO,
}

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
    /// Jobs that reported token counts: the token sums cover only these (T3 Code jobs often report turns only).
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
    /// The agent host the job runs or ran on (DEV-901); none: this Mac.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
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
    /// part of the REST body: `POST /api/jobs` ignores it, it comes from the
    /// profile's `quota_function`.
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
    /// This Mac's running jobs the load supervisor paused (DEV-1241, DEV-1326); the server's own folder only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub load_paused: Vec<AgentLoadPaused>,
    /// How many jobs the load supervisor lets this Mac run now (DEV-1233, DEV-1326); the server's own folder only,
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
    /// `signing`, `disk`, `auth` or `usage`
    pub reason: String,
    /// The provider of an `auth` or `usage` pause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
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
    /// How many jobs this Mac may run now, `light` profiles' not counted.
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
    /// A worker took it and is starting its job: it can't be moved (DEV-786)
    pub starting: bool,
    /// What the ticket waits for: a free slot, its ticket's running job, memory, a paused queue, a worker
    pub waits_for: String,
    /// A queue pause or a usage limit's reset holds the entry back; the pause tries again or the limit resets then (DEV-1362)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub held_until: Option<String>,
    /// The provider its job would run on: the entry's own, else its profile's, else its runner (DEV-1362)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub provider: Option<String>,
    /// The model its job would run: the entry's own, else its profile's (DEV-1362)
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationSetRequest {
    /// Required: `None` only so the route can answer "Missing yaml payload".
    #[serde(default)]
    pub yaml: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationSetResponse {
    pub updated: bool,
    pub warnings: Vec<String>,
    pub info: Vec<String>,
    pub errors: Vec<String>,
}

/// Run rules' manual actions (`on.manual`) on the tasks they match now
/// (DEV-241). This is how automations run on a schedule: from cron.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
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
    /// Tickets HelpNeeded or Blocked, longest waiting first.
    pub waiting: Vec<StatusWaitingTicket>,
    pub jobs_24h: StatusJobActivity,
    pub hosts: Vec<StatusAgentHost>,
    /// This machine's gates that hold new jobs (DEV-1477).
    pub machine: StatusMachine,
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
    /// Number of entries.
    pub count: usize,
    /// The queue starts no new job: memory is short, the queue is paused, or the last queue worker stopped on an error.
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
    /// `HelpNeeded` or `Blocked`.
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
    Up,
    Down,
    Last,
}

/// Body of `POST /api/agent-queue/move`.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// Project the profiles were resolved for (the default project when none was asked for).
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
pub struct AgentJobMessageRequest {
    pub id: String,
    pub message: String,
}

/// Answers the job's open question (`AgentJob.question`) with one of its options.
#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentUploadRequest {
    pub id: String,
    pub filename: String,
    pub content_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentUploadResponse {
    pub stored_path: String,
    pub attached: bool,
    pub task: TaskDTO,
    /// Camera, location and other personal metadata was removed from the
    /// image before it was stored (DEV-216).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub metadata_removed: bool,
    /// Problems worth telling the uploader about, e.g. an image extension on
    /// a file that is not an image. The upload still succeeded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Repository branding for the web UI (DEV-218).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BrandingResponse {
    /// Default theme id for everyone (`ui.theme`); absent = built-in default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Where `theme` comes from: `home` (the person's ~/.lotar, which wins)
    /// or `repository` (.tasks/config.yml). Absent with the built-in default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_source: Option<String>,
    /// The repository's own `ui.theme` when ~/.lotar overrides it, so the
    /// Config page can say so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_theme: Option<String>,
    /// The repository skin's path (`ui.theme_file`) when it is usable; the
    /// theme `custom` then shows it (CSS at /api/branding/theme.css).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_file: Option<String>,
    /// Name shown next to the logo and in the browser tab (`ui.name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The repository's folder name; the browser tab shows it without `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// URL of the logo, when one is configured and can be served.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    /// URL of the logo for dark mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_dark: Option<String>,
    /// URL of the app icon (browser tab icon).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Without `ui.icon`: the repository's own icon file that `icon` shows
    /// (e.g. `public/favicon.svg`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_icon: Option<String>,
    /// Why configured images are not shown (missing file, not an image…).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    /// A commit's web page without the hash, from the first git remote on
    /// a known host; report comments link their commits with it (DEV-490).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrandingUploadResponse {
    /// Path of the stored image, relative to the repository (for `ui.logo` etc.).
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrandingUploadRequest {
    /// `logo`, `logo-dark` or `icon`.
    pub image: String,
    pub filename: String,
    pub content_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentReorderRequest {
    pub id: String,
    /// The task's attachments (stored names) in their new order. Must list
    /// every managed attachment of the task exactly once.
    pub attachments: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentInfoRequest {
    #[serde(default)]
    pub project: Option<String>,
    pub attachments: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentInfo {
    pub attachment: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentInfoResponse {
    pub items: Vec<AttachmentInfo>,
}

/// File names found in ticket text, to look up in the repository (DEV-549).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileResolveRequest {
    /// Directory of the repository file the references appear in, for
    /// relative links inside repository markdown.
    #[serde(default)]
    pub base: Option<String>,
    /// Project whose repository the names refer to; the server's own when
    /// unset. A hub serves several repositories (DEV-1019).
    #[serde(default)]
    pub project: Option<String>,
    pub references: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileResolveItem {
    pub reference: String,
    /// Repository-relative path with `/` separators.
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileResolveResponse {
    pub items: Vec<FileResolveItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentRemoveRequest {
    pub id: String,
    pub stored_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentRemoveResponse {
    pub task: TaskDTO,
    pub deleted: bool,
    pub still_referenced: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkReferenceAddRequest {
    pub id: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkReferenceAddResponse {
    pub task: TaskDTO,
    pub added: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkReferenceRemoveRequest {
    pub id: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkReferenceRemoveResponse {
    pub task: TaskDTO,
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeReferenceAddRequest {
    pub id: String,
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeReferenceAddResponse {
    pub task: TaskDTO,
    pub added: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeReferenceRemoveRequest {
    pub id: String,
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeReferenceRemoveResponse {
    pub task: TaskDTO,
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileReferenceAddRequest {
    pub id: String,
    /// Repository-relative file path (never a managed attachments-store
    /// blob; store content is referenced through attachment endpoints).
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileReferenceAddResponse {
    pub task: TaskDTO,
    pub added: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileReferenceRemoveRequest {
    pub id: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileReferenceRemoveResponse {
    pub task: TaskDTO,
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenericReferenceAddRequest {
    pub id: String,
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenericReferenceAddResponse {
    pub task: TaskDTO,
    pub added: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenericReferenceRemoveRequest {
    pub id: String,
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenericReferenceRemoveResponse {
    pub task: TaskDTO,
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TaskListFilter {
    pub status: Vec<crate::types::TaskStatus>,
    pub priority: Vec<crate::types::Priority>,
    pub task_type: Vec<crate::types::TaskType>,
    pub project: Option<String>,
    pub tags: Vec<String>,
    pub text_query: Option<String>,
    pub sprints: Vec<u32>,
    /// Assignee equality filter (any-of, `member_for_comparison` semantics).
    /// `@me` is expected to be resolved by the caller. Deserializes from
    /// either a single string (legacy wire shape) or an array.
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    pub assignee: Vec<String>,
    /// Keep only tasks with no assignee (`__none__`).
    #[serde(default)]
    pub assignee_none: bool,
    #[serde(default)]
    pub custom_fields: BTreeMap<String, Vec<String>>,
    /// Lifecycle visibility (DEV-92): `active` (default) hides tombstones,
    /// `deleted` selects only tombstones, `all` returns everything.
    #[serde(default)]
    pub deletion: DeletionFilter,
    /// Archive visibility (DEV-4): `no` (default) skips `@archive` folders,
    /// `yes` lists only archived tasks, `all` lists both.
    #[serde(default)]
    pub archived: crate::storage::layout::ArchiveFilter,
}

pub fn deserialize_string_or_vec<'de, D>(d: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum StringOrVec {
        Str(String),
        Vec(Vec<String>),
    }
    match StringOrVec::deserialize(d)? {
        StringOrVec::Str(s) if s.is_empty() => Ok(Vec::new()),
        StringOrVec::Str(s) => Ok(vec![s]),
        StringOrVec::Vec(v) => Ok(v),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TaskListResponse {
    /// Tasks matching the query (all of them, also when `ids` narrows `tasks`).
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub tasks: Vec<TaskListRow>,
    /// With `ids` (DEV-692): each returned task's index in the full
    /// filtered order, so a client can place it without the whole list.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub positions: BTreeMap<String, usize>,
}

/// A task as `GET /api/tasks/list` returns it (DEV-692): the [`TaskDTO`]
/// without its description, comments and history, which make up most of a
/// ticket and which no list view shows, plus what list views show of them.
/// `GET /api/tasks/get` returns the whole ticket.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskListRow {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub url: Option<String>,
    pub title: String,
    pub status: crate::types::TaskStatus,
    pub priority: crate::types::Priority,
    pub task_type: crate::types::TaskType,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub deleted_at: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub archived: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub moved_from: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task_state: Option<TaskStateDTO>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reporter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub assignee: Option<String>,
    pub created: String,
    pub modified: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub due_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub relationships: crate::types::TaskRelationships,
    #[serde(default)]
    pub references: Vec<crate::types::ReferenceEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub sprints: Vec<u32>,
    #[serde(skip_serializing_if = "crate::api_types::btreemap_u32_is_empty", default)]
    pub sprint_order: BTreeMap<u32, u32>,
    #[serde(default)]
    pub releases: Vec<u32>,
    #[serde(default)]
    pub custom_fields: crate::types::CustomFields,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub child_progress: Option<ChildProgressDTO>,
    /// Number of comments.
    pub comment_count: usize,
    /// Number of history entries.
    pub history_count: usize,
    /// The newest question comment no answer points to (DEV-488), which
    /// list rows and board cards let the reader answer.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub open_question: Option<crate::types::TaskComment>,
    /// When the task entered its current status (board age rules, DEV-133):
    /// the latest recorded change into it; the creation time when its
    /// status never changed; else the latest recorded status change.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub status_since: Option<String>,
    /// The whole history, only with `include=history`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub history: Option<Vec<crate::types::TaskChangeLogEntry>>,
    /// When and by whom each comment was written, only with
    /// `include=history`: comments record no history entry (DEV-1035).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub comment_activity: Option<Vec<CommentActivity>>,
}

/// A comment's time and author, without its text (DEV-1035).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CommentActivity {
    pub date: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub author: Option<String>,
}

impl TaskListRow {
    /// The list row of `task`; `with_history` keeps its history and the
    /// comment times.
    pub fn from_task(task: TaskDTO, with_history: bool) -> Self {
        let open_question = Self::open_question_of(&task.comments).cloned();
        let status_since = Self::status_since_of(task.status.as_str(), &task.created, &task.history);
        let comment_activity =
            with_history.then(|| task.comments.iter().map(|comment| CommentActivity { date: comment.date.clone(), author: comment.author.clone() }).collect());
        Self {
            comment_activity,
            comment_count: crate::types::live_comments(&task.comments).count(),
            history_count: task.history.len(),
            open_question,
            status_since,
            history: with_history.then_some(task.history),
            id: task.id,
            url: task.url,
            title: task.title,
            status: task.status,
            priority: task.priority,
            task_type: task.task_type,
            deleted_at: task.deleted_at,
            archived: task.archived,
            moved_from: task.moved_from,
            task_state: task.task_state,
            reporter: task.reporter,
            assignee: task.assignee,
            created: task.created,
            modified: task.modified,
            due_date: task.due_date,
            effort: task.effort,
            subtitle: task.subtitle,
            tags: task.tags,
            relationships: task.relationships,
            references: task.references,
            acceptance_criteria: task.acceptance_criteria,
            sprints: task.sprints,
            sprint_order: task.sprint_order,
            releases: task.releases,
            custom_fields: task.custom_fields,
            child_progress: task.child_progress,
        }
    }

    /// The newest question comment no answer points to (DEV-488), as the web
    /// view's `lastOpenQuestion` picks it.
    pub fn open_question_of(comments: &[crate::types::TaskComment]) -> Option<&crate::types::TaskComment> {
        crate::types::open_questions(comments).last().map(|&index| &comments[index])
    }

    /// When a task entered its current status; see [`TaskListRow::status_since`].
    pub fn status_since_of(status: &str, created: &str, history: &[crate::types::TaskChangeLogEntry]) -> Option<String> {
        let wanted = status_key(status);
        let mut latest_into: Option<(jiff::Timestamp, &str)> = None;
        let mut latest_any: Option<(jiff::Timestamp, &str)> = None;
        let mut saw_status_change = false;
        for entry in history {
            let changes: Vec<_> = entry.changes.iter().filter(|change| change.field == "status").collect();
            if changes.is_empty() {
                continue;
            }
            saw_status_change = true;
            let Ok(at) = entry.at.parse::<jiff::Timestamp>() else { continue };
            if latest_any.is_none_or(|(seen, _)| at > seen) {
                latest_any = Some((at, entry.at.as_str()));
            }
            if changes.iter().any(|change| change.new.as_deref().is_some_and(|new| status_key(new) == wanted)) && latest_into.is_none_or(|(seen, _)| at > seen)
            {
                latest_into = Some((at, entry.at.as_str()));
            }
        }
        if let Some((_, at)) = latest_into {
            return Some(at.to_string());
        }
        if !saw_status_change {
            return created.parse::<jiff::Timestamp>().ok().map(|_| created.to_string());
        }
        latest_any.map(|(_, at)| at.to_string())
    }
}

/// Status labels compared like board columns: case, spaces, `_` and `-`
/// do not count.
fn status_key(value: &str) -> String {
    value.chars().filter(|c| !c.is_whitespace() && *c != '_' && *c != '-').flat_map(char::to_lowercase).collect()
}

/// Deletion request shared by REST, MCP, and UI clients (DEV-92).
///
/// `hard` defaults to `false`: ordinary deletion is a soft tombstone that
/// keeps the task file, ID, sprints, and content. Hard deletion physically
/// removes the task file while preserving attachment blobs.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TaskDeleteRequest {
    pub id: String,
    #[serde(default)]
    pub hard: bool,
}

/// Result of a task deletion (or a read-only deletion preview, where
/// `deleted` is `false`). All fields are always serialized. `deleted` is
/// true whenever the task is in the deleted state after the call, so a
/// repeated soft deletion of an already-deleted task stays `true`
/// (idempotent). `warnings` is non-empty only for hard deletions, where it
/// lists retained attachment blobs (with stored paths) and incoming
/// relationships from other stored tasks; nothing is cleaned up.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TaskDeleteResponse {
    pub deleted: bool,
    pub hard: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SprintSelector {
    Id(u32),
    Keyword(String),
}

impl SprintSelector {
    pub fn as_reference(&self) -> String {
        match self {
            SprintSelector::Id(id) => id.to_string(),
            SprintSelector::Keyword(value) => value.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SprintAssignmentRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sprint: Option<SprintSelector>,
    #[serde(default)]
    pub tasks: Vec<String>,
    #[serde(default)]
    pub allow_closed: bool,
    #[serde(default)]
    pub cleanup_missing: bool,
    #[serde(default)]
    pub force_single: bool,
    /// Also act on the tasks this search selects, in the web search syntax
    /// (DEV-236), e.g. `status:todo tag:ui`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub query: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SprintCreateRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_length: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capacity_points: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capacity_hours: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overdue_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub skip_defaults: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintCreateResponse {
    pub status: String,
    pub sprint: SprintListItem,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub applied_defaults: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintUpdateRequest {
    pub sprint: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_length: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "crate::api_types::deserialize_double_option")]
    pub capacity_points: Option<Option<u32>>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "crate::api_types::deserialize_double_option")]
    pub capacity_hours: Option<Option<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overdue_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "crate::api_types::deserialize_double_option")]
    pub actual_started_at: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "crate::api_types::deserialize_double_option")]
    pub actual_closed_at: Option<Option<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintUpdateResponse {
    pub status: String,
    pub sprint: SprintListItem,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SprintReassignment {
    pub task_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub previous: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintAssignmentResponse {
    pub status: String,
    pub action: String,
    pub sprint_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sprint_label: Option<String>,
    pub modified: Vec<String>,
    pub unchanged: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub replaced: Vec<SprintReassignment>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub messages: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity: Option<SprintIntegrityDiagnostics>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SprintDeleteRequest {
    pub sprint: u32,
    #[serde(default)]
    pub cleanup_missing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintDeleteResponse {
    pub status: String,
    pub deleted: bool,
    pub sprint_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sprint_label: Option<String>,
    pub removed_references: usize,
    pub updated_tasks: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity: Option<SprintIntegrityDiagnostics>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SprintIntegrityDiagnostics {
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub missing_sprints: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tasks_with_missing: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_cleanup: Option<SprintCleanupSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SprintCleanupSummary {
    pub removed_references: usize,
    pub updated_tasks: usize,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub removed_by_sprint: Vec<SprintCleanupMetric>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub remaining_missing: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintCleanupMetric {
    pub sprint_id: u32,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintBacklogItem {
    pub id: String,
    pub title: String,
    pub status: String,
    pub priority: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub assignee: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub due_date: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintBacklogResponse {
    pub status: String,
    pub count: usize,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub tasks: Vec<SprintBacklogItem>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub missing_sprints: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity: Option<SprintIntegrityDiagnostics>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintListItem {
    pub id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub created: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub modified: Option<String>,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planned_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planned_end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub actual_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub actual_end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub computed_end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub plan_length: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub overdue_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub capacity_points: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub capacity_hours: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintListResponse {
    pub status: String,
    pub total: usize,
    pub count: usize,
    pub limit: usize,
    pub offset: usize,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub sprints: Vec<SprintListItem>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub missing_sprints: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity: Option<SprintIntegrityDiagnostics>,
}

/// A release (DEV-393) with counts over its tickets.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReleaseListItem {
    pub id: u32,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notes: Option<String>,
    /// `YYYY-MM-DD`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planned_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub released_at: Option<String>,
    /// `planned` or `released`.
    pub state: String,
    /// Planned for a day before today and not released.
    pub overdue: bool,
    pub task_count: usize,
    pub done_count: usize,
    pub open_count: usize,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub created: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub modified: Option<String>,
}

/// A release named by ID (`3`) or by `#3`, version or label.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ReleaseSelector {
    Id(u32),
    Reference(String),
}

impl ReleaseSelector {
    pub fn as_reference(&self) -> String {
        match self {
            ReleaseSelector::Id(id) => id.to_string(),
            ReleaseSelector::Reference(value) => value.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseListResponse {
    pub status: String,
    pub total: usize,
    /// In version order.
    #[serde(default)]
    pub releases: Vec<ReleaseListItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseGetResponse {
    pub status: String,
    pub release: ReleaseListItem,
    /// The release's tickets.
    #[serde(default)]
    pub tasks: Vec<TaskDTO>,
    #[serde(default)]
    pub history: Vec<crate::types::TaskChangeLogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ReleaseCreateRequest {
    /// `0.15.0` or `v0.15.0` (stored without the `v`).
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notes: Option<String>,
    /// `YYYY-MM-DD`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planned_date: Option<String>,
    /// RFC 3339 or `YYYY-MM-DD`; set for a release that is already out.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub released_at: Option<String>,
}

/// Fields left out stay as they are; an empty string clears one.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseUpdateRequest {
    pub release: ReleaseSelector,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planned_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub released_at: Option<String>,
}

/// Mark a release released (at `at`, default now), reopen it, or delete it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseActionRequest {
    pub release: ReleaseSelector,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseMutationResponse {
    pub status: String,
    pub release: ReleaseListItem,
    /// False when the request changed nothing.
    pub changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseDeleteResponse {
    pub status: String,
    pub deleted: bool,
    pub release_id: u32,
    /// Tickets the release was taken off.
    #[serde(default)]
    pub removed_from: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseAssignmentRequest {
    pub release: ReleaseSelector,
    #[serde(default)]
    pub tasks: Vec<String>,
    /// Also act on the tasks this search selects, in the web search syntax.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub query: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseAssignmentResponse {
    pub status: String,
    /// `add`, `move` or `remove`.
    pub action: String,
    pub release_id: u32,
    pub release_version: String,
    #[serde(default)]
    pub modified: Vec<String>,
    #[serde(default)]
    pub unchanged: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseBacklogResponse {
    pub status: String,
    pub total: usize,
    pub count: usize,
    pub limit: usize,
    pub offset: usize,
    /// Open tickets in no release.
    #[serde(default)]
    pub tasks: Vec<TaskDTO>,
    /// With `ids` (DEV-1365): the named tickets as list rows, wherever they
    /// stand (backlog, a release, done); `tasks` is then empty.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub named: Vec<TaskListRow>,
    /// With `ids`: the backlog index of each named ticket that is in it.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub positions: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectListResponse {
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    #[serde(default)]
    pub projects: Vec<ProjectDTO>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDTO {
    pub name: String,
    pub prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProjectStatsDTO {
    pub name: String,
    pub open_count: u64,
    pub done_count: u64,
    pub recent_modified: Option<String>,
    pub tags_top: Vec<String>,
}

/// The distinct people, tags and custom field values a project's tasks hold,
/// for the task panel's suggestions without whole tasks (DEV-545).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct TaskValuesDTO {
    /// Assignees and reporters as stored.
    pub people: Vec<String>,
    pub tags: Vec<String>,
    /// String and number values by field name; list fields item by item.
    pub custom_fields: std::collections::BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncRequest {
    pub remote: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auth_profile: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub include_report: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub write_report: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub client_run_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncValidateRequest {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub remote: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auth_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub remote_config: Option<SyncRemoteConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncValidateResponse {
    pub status: String,
    pub provider: String,
    pub remote: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub filter: Option<String>,
    pub checked_at: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub info: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanTarget {
    pub file: String,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScanRequest {
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub include: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub exclude: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub strip_attributes: Option<bool>,
    #[serde(default)]
    pub reanchor: bool,
    #[serde(default)]
    pub modified_only: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub targets: Vec<ScanTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScanSummary {
    pub created: usize,
    pub updated: usize,
    pub skipped: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanEntry {
    pub status: String,
    pub action: String,
    pub file: String,
    pub line: usize,
    pub title: String,
    pub annotation: String,
    pub code_reference: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub existing_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub original_line: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub updated_line: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResponse {
    pub status: String,
    pub dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    pub summary: ScanSummary,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub info: Vec<String>,
    pub entries: Vec<ScanEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SyncSummary {
    pub created: usize,
    pub updated: usize,
    pub skipped: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncReportEntry {
    pub status: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncReportMeta {
    pub id: String,
    pub created_at: String,
    pub status: String,
    pub direction: String,
    pub provider: String,
    pub remote: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    pub dry_run: bool,
    pub summary: SyncSummary,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub info: Vec<String>,
    pub entries_total: usize,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub stored_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncReport {
    pub id: String,
    pub created_at: String,
    pub status: String,
    pub direction: String,
    pub provider: String,
    pub remote: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    pub dry_run: bool,
    pub summary: SyncSummary,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub info: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub entries: Vec<SyncReportEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncReportListResponse {
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    /// Always present, including `[]` for scopes without reports.
    pub reports: Vec<SyncReportMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncResponse {
    /// `ok`, or `partial` when some items failed (DEV-300).
    pub status: String,
    pub direction: String,
    pub provider: String,
    pub remote: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    pub dry_run: bool,
    pub summary: SyncSummary,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub info: Vec<String>,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub report: Option<SyncReportMeta>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub report_entries: Vec<SyncReportEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectCreateRequest {
    /// Required: empty only so the route can answer "Project name is required".
    #[serde(default)]
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub prefix: Option<String>,
    /// A non-string value is kept as its JSON text.
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "deserialize_text_values")]
    pub values: Option<BTreeMap<String, String>>,
}

fn deserialize_text_values<'de, D>(deserializer: D) -> Result<Option<BTreeMap<String, String>>, D::Error>
where
    D: Deserializer<'de>,
{
    let values = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match values {
        Some(serde_json::Value::Object(map)) => Some(
            map.into_iter()
                .map(|(key, value)| match value {
                    serde_json::Value::String(text) => (key, text),
                    other => (key, other.to_string()),
                })
                .collect(),
        ),
        _ => None,
    })
}

/// The `error` object of every REST error response: `{"error": ApiErrorPayload}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiErrorPayload {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferenceSnippetLineDTO {
    pub number: usize,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferenceSnippetDTO {
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub highlight_start: usize,
    pub highlight_end: usize,
    pub lines: Vec<ReferenceSnippetLineDTO>,
    pub has_more_before: bool,
    pub has_more_after: bool,
    pub total_lines: usize,
}

// -- Insights (DEV-1364) ------------------------------------------------------------------------------------------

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
    /// Bug-like task types among the matching tasks (Bug, Defect, Incident, Regression, Hotfix).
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
    /// In a waiting status (a word of its name starts with block, help or wait: Blocked, HelpNeeded); neither in
    /// progress nor waiting to start (DEV-1466).
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub waiting: bool,
    /// For waiting work: its last move into a waiting status from one that isn't, or its creation when created
    /// waiting (DEV-1467).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub waiting_since: Option<i64>,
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
    /// Closed in a done status that isn't a won't-do one (WontDo, Won't fix, Cancelled, Rejected, Declined).
    pub completed: usize,
    /// Closed as won't do; not part of `completed` or any duration (DEV-1466).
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dto(extra: &serde_json::Value) -> TaskDTO {
        let mut base = json!({
            "id": "DEMO-1", "title": "One", "status": "Doing", "priority": "Low", "task_type": "Feature",
            "created": "2026-01-01T00:00:00Z", "modified": "2026-01-05T00:00:00Z",
            "description": "long text", "tags": ["a"], "relationships": {}, "comments": [], "references": [],
            "sprints": [], "releases": [], "history": [], "custom_fields": {}
        });
        for (key, value) in extra.as_object().into_iter().flatten() {
            base[key] = value.clone();
        }
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn list_row_keys_match_task_dto_but_heavy_fields() {
        let task = dto(&json!({"assignee": "me", "due_date": "2026-02-01", "effort": "1d", "subtitle": "s",
            "acceptance_criteria": ["x"], "sprints": [1], "sprint_order": {"1": 2}, "releases": [3],
            "archived": true, "moved_from": ["OLD-1"], "deleted_at": "2026-01-06T00:00:00Z", "reporter": "r",
            "url": "u", "references": [{"link": "https://x"}],
            "child_progress": {"done": 0, "total": 1, "children": [{"id": "DEMO-2", "title": "Two", "status": "Todo", "done": false}]},
            "comments": [{"date": "2026-01-02T00:00:00Z", "text": "c"}],
            "history": [{"at": "2026-01-03T00:00:00Z", "changes": [{"field": "status", "old": "Todo", "new": "Doing"}]}]}));
        let full = serde_json::to_value(&task).unwrap();
        let row = serde_json::to_value(TaskListRow::from_task(task, false)).unwrap();
        let mut full_keys: Vec<_> = full.as_object().unwrap().keys().cloned().collect();
        full_keys.retain(|key| !["description", "comments", "history"].contains(&key.as_str()));
        let mut row_keys: Vec<_> = row.as_object().unwrap().keys().cloned().collect();
        row_keys.retain(|key| !["comment_count", "history_count", "open_question", "status_since"].contains(&key.as_str()));
        full_keys.sort();
        row_keys.sort();
        assert_eq!(row_keys, full_keys, "TaskListRow must carry every TaskDTO field but description, comments and history");
        assert_eq!(row["comment_count"], 1);
        assert_eq!(row["history_count"], 1);
        assert_eq!(row["status_since"], "2026-01-03T00:00:00Z");
    }

    #[test]
    fn list_row_keeps_history_only_when_asked() {
        let history = json!([{"at": "2026-01-03T00:00:00Z", "changes": [{"field": "title", "new": "One"}]}]);
        let comments = json!([{"date": "2026-01-04T00:00:00Z", "author": "ana", "text": "c"}]);
        let row = serde_json::to_value(TaskListRow::from_task(dto(&json!({"history": history.clone(), "comments": comments.clone()})), true)).unwrap();
        assert_eq!(row["history"], history);
        assert_eq!(row["comment_activity"], json!([{"date": "2026-01-04T00:00:00Z", "author": "ana"}]));
        let row = serde_json::to_value(TaskListRow::from_task(dto(&json!({"history": history, "comments": comments})), false)).unwrap();
        assert!(row.get("history").is_none(), "{row}");
        assert!(row.get("comment_activity").is_none(), "{row}");
    }

    #[test]
    fn open_question_is_the_newest_unanswered_question() {
        let question = |date: &str| json!({"date": date, "text": "q", "question": {"options": [{"key": "a", "label": "A"}]}});
        let answer = json!({"date": "2026-01-04T00:00:00Z", "text": "A", "answer": {"to": "2026-01-03T00:00:00Z", "choice": ["A"]}});
        let comments = json!([question("2026-01-02T00:00:00Z"), question("2026-01-03T00:00:00Z"), answer]);
        let row = TaskListRow::from_task(dto(&json!({"comments": comments})), false);
        assert_eq!(row.open_question.map(|c| c.date).as_deref(), Some("2026-01-02T00:00:00Z"));
        let answered = json!([question("2026-01-03T00:00:00Z"), {"date": "2026-01-04T00:00:00Z", "text": "A", "answer": {"to": "2026-01-03T00:00:00Z"}}]);
        assert!(TaskListRow::from_task(dto(&json!({"comments": answered})), false).open_question.is_none());
    }

    #[test]
    fn status_since_follows_the_board_age_rules() {
        let since = |history: serde_json::Value| TaskListRow::from_task(dto(&json!({"history": history})), false).status_since;
        assert_eq!(since(json!([])).as_deref(), Some("2026-01-01T00:00:00Z"), "no status change: created");
        let into = json!([
            {"at": "2026-01-02T00:00:00Z", "changes": [{"field": "status", "new": "doing"}]},
            {"at": "2026-01-03T00:00:00Z", "changes": [{"field": "status", "new": "Review"}]},
            {"at": "2026-01-04T00:00:00Z", "changes": [{"field": "status", "new": "DOING"}]},
            {"at": "2026-01-05T00:00:00Z", "changes": [{"field": "title", "new": "x"}]}
        ]);
        assert_eq!(since(into).as_deref(), Some("2026-01-04T00:00:00Z"), "latest change into the status, any case");
        let elsewhere = json!([
            {"at": "2026-01-02T00:00:00Z", "changes": [{"field": "status", "new": "Todo"}]},
            {"at": "2026-01-03T00:00:00Z", "changes": [{"field": "status", "new": "Review"}]}
        ]);
        assert_eq!(since(elsewhere).as_deref(), Some("2026-01-03T00:00:00Z"), "no change into it: latest status change");
    }

    #[test]
    fn sprint_update_request_handles_absent_closed_at() {
        let payload: SprintUpdateRequest = serde_json::from_value(json!({
            "sprint": 1
        }))
        .unwrap();
        assert!(payload.actual_closed_at.is_none());
    }

    #[test]
    fn sprint_update_request_handles_null_closed_at() {
        let payload: SprintUpdateRequest = serde_json::from_value(json!({
            "sprint": 1,
            "actual_closed_at": null
        }))
        .unwrap();
        assert!(matches!(payload.actual_closed_at, Some(None)));
    }

    #[test]
    fn sprint_update_request_handles_value_closed_at() {
        let iso = "2025-01-01T00:00:00Z";
        let payload: SprintUpdateRequest = serde_json::from_value(json!({
            "sprint": 1,
            "actual_closed_at": iso
        }))
        .unwrap();
        assert!(matches!(payload.actual_closed_at, Some(Some(ref value)) if value == iso));
    }

    #[test]
    fn sprint_update_request_handles_null_capacity_points() {
        let payload: SprintUpdateRequest = serde_json::from_value(json!({
            "sprint": 1,
            "capacity_points": null
        }))
        .unwrap();
        assert!(matches!(payload.capacity_points, Some(None)));
    }

    // DEV-1183: the agent, automation and project routes serialize through these types; they must keep the JSON the
    // routes built by hand before.
    #[test]
    fn job_cancel_all_response_sends_an_empty_jobs_list() {
        let body = serde_json::to_value(AgentJobCancelAllResponse { cancelled: 0, jobs: Vec::new() }).unwrap();
        assert_eq!(body, json!({"cancelled": 0, "jobs": []}));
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

    #[test]
    fn project_create_request_keeps_non_string_values_as_json_text() {
        let body: ProjectCreateRequest = serde_json::from_value(json!({"values": {"a": "x", "b": 3, "c": true}})).unwrap();
        assert!(body.name.is_empty());
        let values = body.values.unwrap();
        assert_eq!(values.get("a").map(String::as_str), Some("x"));
        assert_eq!(values.get("b").map(String::as_str), Some("3"));
        assert_eq!(values.get("c").map(String::as_str), Some("true"));
        let ignored: ProjectCreateRequest = serde_json::from_value(json!({"name": "P", "values": "nope"})).unwrap();
        assert!(ignored.values.is_none());
    }

    #[test]
    fn api_error_payload_leaves_out_missing_details() {
        let body = serde_json::to_value(ApiErrorPayload { code: "NOT_FOUND".into(), message: "gone".into(), details: None }).unwrap();
        assert_eq!(body, json!({"code": "NOT_FOUND", "message": "gone"}));
    }
}
