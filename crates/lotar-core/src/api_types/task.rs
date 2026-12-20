//! Task payloads: the task itself, create, update, list, order, move, delete, findings and job outcomes.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::DeletionFilter;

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
}
