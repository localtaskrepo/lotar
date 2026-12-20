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

    // DEV-1183: the project routes serialize through these types; they must keep the JSON the
    // routes built by hand before.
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
