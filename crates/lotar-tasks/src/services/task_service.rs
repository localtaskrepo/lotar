use crate::api_types::{DeletionFilter, TaskCreate, TaskDTO, TaskDeleteResponse, TaskListFilter, TaskUpdate};
use crate::config::types::{GlobalConfig, ResolvedConfig};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::attachment_service::AttachmentService;
use crate::services::sprint_service::{SprintRecord, SprintService};
use crate::services::task_validation::{self as validation};
use crate::storage::TaskId;
use crate::storage::identity::{TaskLocation, TaskLookupError};
use crate::storage::locator::StorageLocator;
use crate::storage::manager::Storage;
use crate::storage::operations::StorageOperations;
use crate::storage::sprint::SprintTaskEntry;
use crate::storage::task::Task;
use crate::storage::task_row::TaskRow;
use crate::storage::transaction::MultiFileTransaction;
use crate::types::{Priority, TaskChange, TaskChangeLogEntry, TaskStatus, TaskType, eq_letters};
use crate::utils::identity::{resolve_current_user_for_project, resolve_me_alias_for_project};
use crate::utils::job_identity;
use crate::utils::project::generate_project_prefix;
use crate::utils::tags::normalize_tags;
use crate::utils::time;
use jiff::Timestamp;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

thread_local! {
    static MENTION_LINKING_PAUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While alive, task writes on this thread don't turn mentioned IDs into
/// `related` links. Sync pulls hold one (DEV-286): a Jira key such as
/// ENG-2 in a remote description is not the local task ENG-2.
pub struct MentionLinkingPaused {
    previous: bool,
}

impl MentionLinkingPaused {
    pub fn new() -> Self {
        let previous = MENTION_LINKING_PAUSED.with(|paused| paused.replace(true));
        Self { previous }
    }
}

impl Default for MentionLinkingPaused {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MentionLinkingPaused {
    fn drop(&mut self) {
        MENTION_LINKING_PAUSED.with(|paused| paused.set(self.previous));
    }
}

/// Config defaults and normalized member values that differ from a stored
/// [`Task`]'s fields, computed once without cloning the task (DEV-1394).
#[derive(Clone, Default)]
pub(crate) struct TaskDefaults {
    pub(crate) status: Option<TaskStatus>,
    pub(crate) priority: Option<Priority>,
    pub(crate) task_type: Option<TaskType>,
    pub(crate) assignee: Option<String>,
    pub(crate) reporter: Option<String>,
}

impl TaskDefaults {
    /// Compute effective defaults and `@`-member normalization overrides for
    /// a task's fields against `config` without cloning them.
    pub(crate) fn compute(
        status: &TaskStatus,
        priority: &Priority,
        task_type: &TaskType,
        assignee: Option<&str>,
        reporter: Option<&str>,
        config: &ResolvedConfig,
    ) -> Self {
        let status = if status.is_empty() { config.effective_default_status() } else { None };
        let priority = if priority.is_empty() { config.effective_default_priority() } else { None };
        let task_type = if task_type.is_empty() { config.effective_default_task_type() } else { None };
        // Normalize legacy @-prefixed member values for display consistency.
        let is_agent = |name: &str| config.is_agent(name);
        let assignee = assignee.and_then(|a| {
            let normalized = crate::utils::member::normalize_member_value(a, is_agent);
            (normalized != a).then_some(normalized)
        });
        let reporter = reporter.and_then(|r| {
            let normalized = crate::utils::member::normalize_member_value(r, is_agent);
            (normalized != r).then_some(normalized)
        });
        Self { status, priority, task_type, assignee, reporter }
    }

    fn apply_to(self, task: &mut Task) {
        if let Some(status) = self.status {
            task.status = status;
        }
        if let Some(priority) = self.priority {
            task.priority = priority;
        }
        if let Some(task_type) = self.task_type {
            task.task_type = task_type;
        }
        if let Some(assignee) = self.assignee {
            task.assignee = Some(assignee);
        }
        if let Some(reporter) = self.reporter {
            task.reporter = Some(reporter);
        }
    }
}

/// Shared read-only view of a [`TaskRow`] for listing, filtering, sorting, CSV
/// export, and relationship graph projection without deep-cloning the cached
/// task (DEV-1391, DEV-1394).
///
/// `T` is typically [`Arc<TaskRow>`] (for [`ListedTask`]) or `&TaskRow` (for
/// borrowed graph views). `E` carries caller-specific metadata (such as
/// [`ListedTaskMeta`], or `()` for graph projections).
#[derive(Clone)]
pub struct TaskView<T, E = ()> {
    pub task: T,
    pub archived: bool,
    pub(crate) defaults: TaskDefaults,
    pub task_state: crate::api_types::TaskStateDTO,
    pub sprints: Vec<u32>,
    pub extra: E,
}

/// List-specific metadata attached to [`ListedTask`].
#[derive(Clone)]
pub struct ListedTaskMeta {
    pub id: String,
    pub sprint_order: BTreeMap<u32, u32>,
    pub url: Option<String>,
    pub storage_root: Arc<PathBuf>,
}

/// A task ready for listing, filtering, sorting, or CSV export without
/// deep-cloning the cached [`Task`] (DEV-1391).
///
/// Holds the parse cache's [`Arc<TaskRow>`] plus only the small fields that
/// config defaults, member normalization, sprints, or completion state add.
pub type ListedTask = TaskView<Arc<TaskRow>, ListedTaskMeta>;

impl<T: std::ops::Deref<Target = TaskRow>, E> TaskView<T, E> {
    pub(crate) fn new(task: T, archived: bool, sprints: Vec<u32>, config: &ResolvedConfig, now: Timestamp, extra: E) -> Self {
        let defaults = TaskDefaults::compute(&task.status, &task.priority, &task.task_type, task.assignee.as_deref(), task.reporter.as_deref(), config);
        let effective_status = defaults.status.as_ref().unwrap_or(&task.status);
        let task_state = crate::services::completion::compute_task_state(effective_status, &task.task_type, task.due_date.as_deref(), config, now);
        Self { task, archived, defaults, task_state, sprints, extra }
    }

    pub fn title(&self) -> &str {
        &self.task.title
    }

    pub fn status(&self) -> &TaskStatus {
        self.defaults.status.as_ref().unwrap_or(&self.task.status)
    }

    pub fn priority(&self) -> &Priority {
        self.defaults.priority.as_ref().unwrap_or(&self.task.priority)
    }

    pub fn task_type(&self) -> &TaskType {
        self.defaults.task_type.as_ref().unwrap_or(&self.task.task_type)
    }

    pub fn assignee(&self) -> Option<&str> {
        self.defaults.assignee.as_deref().or(self.task.assignee.as_deref())
    }

    pub fn reporter(&self) -> Option<&str> {
        self.defaults.reporter.as_deref().or(self.task.reporter.as_deref())
    }

    pub fn modified(&self) -> &str {
        if self.task.modified.is_empty() { &self.task.created } else { &self.task.modified }
    }

    pub fn due_date(&self) -> Option<&str> {
        self.task.due_date.as_deref()
    }

    pub fn tags(&self) -> &[String] {
        &self.task.tags
    }
}

impl<'a> TaskView<&'a TaskRow> {
    pub(crate) fn borrowed(task: &'a TaskRow, sprint_orders: Option<&BTreeMap<u32, u32>>, config: &ResolvedConfig, now: Timestamp) -> Self {
        let sprints = sprint_orders.map(|orders| orders.keys().copied().collect()).unwrap_or_default();
        Self::new(task, false, sprints, config, now, ())
    }
}

impl ListedTask {
    pub(crate) fn from_shared(
        id: &str,
        task: Arc<TaskRow>,
        archived: bool,
        sprint_lookup: Option<&HashMap<String, BTreeMap<u32, u32>>>,
        config: &ResolvedConfig,
        now: Timestamp,
        storage_root: Arc<PathBuf>,
    ) -> Self {
        let sprint_order = sprint_lookup.and_then(|lookup| lookup.get(id)).cloned().unwrap_or_default();
        let sprints = sprint_order.keys().copied().collect();
        let meta = ListedTaskMeta { id: id.to_string(), sprint_order, url: config.task_url(id), storage_root };
        Self::new(task, archived, sprints, config, now, meta)
    }

    pub fn id(&self) -> &str {
        &self.extra.id
    }

    pub fn storage_root(&self) -> &Arc<PathBuf> {
        &self.extra.storage_root
    }

    /// The full [`TaskDTO`], read from the task's file, without
    /// `child_progress`: see [`TaskService::full_tasks`]. `None` when the file
    /// is gone since the list.
    fn dto(&self) -> Option<TaskDTO> {
        let mut task = self.task.load()?;
        task.archived = self.archived;
        self.defaults.clone().apply_to(&mut task);
        Some(TaskService::dto_with(self.extra.id.clone(), self.extra.url.clone(), task, self.task_state.clone(), self.extra.sprint_order.clone()))
    }

    /// Build a [`crate::api_types::TaskListRow`] directly from the shared row.
    /// The task's file is read only for `with_history`, or when a configured
    /// default stands in for a missing status.
    pub fn into_list_row(self, with_history: bool) -> crate::api_types::TaskListRow {
        let full = (with_history || self.defaults.status.is_some()).then(|| self.task.load().unwrap_or_default());
        let status_since = match (&self.defaults.status, &full) {
            (Some(status), Some(full)) => crate::api_types::TaskListRow::status_since_of(status.as_str(), &full.created, &full.history),
            _ => self.task.status_since.clone(),
        };
        let status = self.defaults.status.unwrap_or_else(|| self.task.status.clone());
        let priority = self.defaults.priority.unwrap_or_else(|| self.task.priority.clone());
        let task_type = self.defaults.task_type.unwrap_or_else(|| self.task.task_type.clone());
        let assignee = self.defaults.assignee.or_else(|| self.task.assignee.clone());
        let reporter = self.defaults.reporter.or_else(|| self.task.reporter.clone());
        let modified = if self.task.modified.is_empty() { self.task.created.clone() } else { self.task.modified.clone() };
        let full = full.filter(|_| with_history);
        let comment_activity = full.as_ref().map(|full| {
            full.comments.iter().map(|comment| crate::api_types::CommentActivity { date: comment.date.clone(), author: comment.author.clone() }).collect()
        });
        crate::api_types::TaskListRow {
            comment_activity,
            comment_count: self.task.comment_count as usize,
            history_count: self.task.history_count as usize,
            open_question: self.task.open_question.as_deref().cloned(),
            status_since,
            history: full.map(|full| full.history),
            id: self.extra.id,
            url: self.extra.url,
            title: self.task.title.clone(),
            status,
            priority,
            task_type,
            deleted_at: self.task.deleted_at.clone(),
            archived: self.archived,
            moved_from: self.task.moved_from.clone(),
            task_state: Some(self.task_state),
            reporter,
            assignee,
            created: self.task.created.clone(),
            modified,
            due_date: self.task.due_date.clone(),
            effort: self.task.effort.clone(),
            subtitle: self.task.subtitle.clone(),
            tags: self.task.tags.clone(),
            relationships: self.task.relationships.clone(),
            references: self.task.references.to_vec(),
            acceptance_criteria: self.task.acceptance_criteria.clone(),
            sprints: self.sprints,
            sprint_order: self.extra.sprint_order,
            releases: self.task.releases.clone(),
            custom_fields: self.task.custom_fields.to_map(),
            child_progress: None,
        }
    }
}

impl<T: std::ops::Deref<Target = TaskRow>, E> crate::utils::text_search::Searchable for TaskView<T, E> {
    fn search_document<'a>(&'a self, id: &'a str) -> crate::utils::text_search::SearchDocument<'a> {
        self.task.search_document(id)
    }
}

impl<T: std::ops::Deref<Target = TaskRow>, E> crate::utils::custom_fields::TaskFilterSource for TaskView<T, E> {
    fn reserved_field_values(&self, field: &str) -> Option<Vec<String>> {
        match field {
            "assignee" => Some(vec![self.assignee().unwrap_or_default().to_string()]),
            "reporter" => Some(vec![self.reporter().unwrap_or_default().to_string()]),
            "type" => Some(vec![self.task_type().to_string()]),
            "status" => Some(vec![self.status().to_string()]),
            "priority" => Some(vec![self.priority().to_string()]),
            "tags" => Some(self.task.tags.clone()),
            _ => None,
        }
    }

    fn custom_field(&self, name: &str) -> Option<&crate::types::CustomFieldValue> {
        crate::utils::custom_fields::find_value(&self.task.custom_fields, name)
    }
}

pub struct TaskService;

/// What an update looked up before it takes the task locks (DEV-815).
#[derive(Clone, Copy)]
struct BeforeLocks<'a> {
    cache: &'a std::rc::Rc<crate::services::relationships::RelationshipCache>,
    /// Automation's refusal check, with what it asked git (DEV-955).
    update_check: Option<&'a dyn crate::hooks::UpdateCheck>,
}

/// An update's enum, due date and custom-field values, checked against the
/// task's project config and canonicalized before anything changes.
struct ParsedFields {
    status: Option<TaskStatus>,
    priority: Option<Priority>,
    task_type: Option<TaskType>,
    /// `Some(None)` clears it.
    effort: Option<Option<String>>,
    /// `Some(None)` clears the due date.
    due_date: Option<Option<String>>,
    custom_fields: Option<crate::types::CustomFields>,
}

impl ParsedFields {
    fn parse(patch: &TaskUpdate, config: &ResolvedConfig, existing: &Task) -> LoTaRResult<Self> {
        Ok(Self {
            status: patch.status.as_deref().map(|raw| validation::parse_status(raw, config)).transpose()?,
            priority: patch.priority.as_deref().map(|raw| validation::parse_priority(raw, config)).transpose()?,
            task_type: patch.task_type.as_deref().map(|raw| validation::parse_task_type(raw, config)).transpose()?,
            effort: patch.effort.as_deref().map(|raw| validation::parse_effort(raw, existing.effort.as_deref())).transpose()?,
            due_date: patch.due_date.as_deref().map(|raw| validation::resolve_due_date(raw, existing.due_date.as_deref())).transpose()?,
            custom_fields: patch
                .custom_fields
                .as_ref()
                .map(|fields| validation::resolve_custom_fields(fields, config, Some(&existing.custom_fields)))
                .transpose()?,
        })
    }
}

/// [`TaskService::apply_fields`]' result.
struct AppliedFields {
    task: Task,
    changes: Vec<TaskChange>,
    explicit_reporter: bool,
    /// A caller that sets the assignee in the same patch decides it.
    explicit_assignee: bool,
    explicit_tags: bool,
}

/// Record a field's change in the history, unless it stays the same.
fn record_change(changes: &mut Vec<TaskChange>, field: &str, old: Option<String>, new: Option<String>) {
    if old != new {
        changes.push(TaskChange { field: field.to_string(), old, new });
    }
}

#[derive(Debug, Clone)]
pub struct TaskUpdateContext {
    /// Answer to validate and publish with its option fields in the same transaction.
    pub question_answer: Option<super::task_questions::AnswerInput>,
    /// Refuse the update with [`LoTaRError::Conflict`] unless the task's
    /// `modified`, as task responses show it, equals this (an optimistic
    /// precondition, DEV-301).
    pub expected_modified: Option<String>,
    /// Change the description, tags, custom fields and releases, and give the
    /// task its first owner, as it is stored when the update is written
    /// (DEV-1553, DEV-2255, DEV-2257, DEV-2260).
    pub edit: Option<super::task_edit::TaskEdit>,
    /// Run automation on the saved task.
    pub run_automation: bool,
    /// Apply status and assignee changes also while someone holds the
    /// ticket's work lease (automation's own updates). Without it they are
    /// held for the holder (DEV-320).
    pub bypass_work_lease: bool,
    /// External callers must respect review ownership checks.
    pub enforce_review_owner: bool,
    /// Internal automation updates can emit API task events for live UI refresh.
    pub emit_api_event: bool,
    /// The patch's assignee wins over one the automation rules this update
    /// fires would set (DEV-1596).
    pub keep_assignee: bool,
    /// Save the assignee and reporter as given, without the check of their
    /// names (DEV-1653): they come from another system, or lotar chose them.
    pub any_person: bool,
    /// Save the tags as given, without the check against the project's
    /// `issue.tags` (DEV-1713): they come from another system, or lotar
    /// chose them.
    pub any_tag: bool,
    /// Refusal rules see an unknown actor (DEV-2298): the change isn't the
    /// caller's own. Automation makes it, or it comes from another system.
    pub no_actor: bool,
}

impl TaskUpdateContext {
    pub fn automation_disabled() -> Self {
        Self {
            question_answer: None,
            expected_modified: None,
            edit: None,
            run_automation: false,
            bypass_work_lease: true,
            enforce_review_owner: false,
            emit_api_event: true,
            keep_assignee: false,
            any_person: true,
            any_tag: true,
            no_actor: true,
        }
    }
}

impl Default for TaskUpdateContext {
    fn default() -> Self {
        Self {
            question_answer: None,
            expected_modified: None,
            edit: None,
            run_automation: true,
            bypass_work_lease: false,
            enforce_review_owner: true,
            emit_api_event: false,
            keep_assignee: false,
            any_person: false,
            any_tag: false,
            no_actor: false,
        }
    }
}

/// Shared update outcome (DEV-102): the projected task DTO plus whether the
/// update was a genuine effective change. Effective no-ops write nothing
/// (task, project-config, or sprint bytes), never touch `modified` or
/// history, and fire no API events or automation, so transport layers can
/// surface accurate receipts and events from `changed` without any public
/// DTO shape change.
#[derive(Debug)]
pub struct TaskUpdateReceipt {
    pub dto: TaskDTO,
    pub changed: bool,
    /// Status/assignee changes held for the ticket's work lease holder
    /// instead of applied (DEV-320).
    pub deferred: Option<crate::hooks::HeldChanges>,
    /// The queued job the update took off the ticket (DEV-1648).
    pub dropped_job: Option<crate::hooks::DroppedWork>,
}

/// The comments one write just added, in order: one, or a question's
/// background and the question (DEV-2338).
pub(crate) struct PushedComment {
    pub dto: TaskDTO,
    pub comments: Vec<crate::types::TaskComment>,
    pub config: ResolvedConfig,
    pub project: String,
    /// `false` when the comment repeated a recent one and was left out.
    pub stored: bool,
}

/// What [`TaskService::push_comment_unless`] did.
pub(crate) enum Pushed {
    Added(Box<PushedComment>),
    /// Nothing written: the task as it is.
    Kept(Box<TaskDTO>),
}

/// Extras for [`TaskService::create_with`].
#[derive(Debug, Default)]
pub struct CreateOptions {
    /// Stored as the `finding` custom field after validation.
    pub finding: Option<String>,
    /// Stored as the `finding_bundle` custom field: the bundle a new bundle
    /// ticket collects findings for (DEV-800).
    pub bundle: Option<String>,
    /// Leave the `created` automation to the caller, which runs it after
    /// releasing the finding lock.
    pub skip_automation: bool,
    /// The project's human-readable name (`lotar add --project "Alpha
    /// Tools"`), recorded in its config when this create starts the project
    /// or the config still names it by its prefix.
    pub project_name: Option<String>,
    /// Save the assignee and reporter as given, without the check of their
    /// names (DEV-1653): they come from another system, or lotar chose them.
    pub any_person: bool,
    /// Save the tags as given, without the check against the project's
    /// `issue.tags` (DEV-1713): they come from another system, or lotar
    /// chose them.
    pub any_tag: bool,
    /// Refusal rules see an unknown actor (DEV-2298): the ticket comes from
    /// another system.
    pub no_actor: bool,
}

/// Why [`TaskService::try_create_with`] created no task it can name.
#[derive(Debug)]
pub struct CreateFailure {
    pub error: LoTaRError,
    /// The error came before the write started, so no task was created
    /// (DEV-1984). `false`: it came during the write, a rolled-back one too.
    pub nothing_written: bool,
}

/// A ticket about to be created: [`TaskService::new_task`].
struct NewTask {
    task: Task,
    project: String,
    config: ResolvedConfig,
    sprints: BTreeSet<u32>,
}

/// Execution context for comment mutations, shared by every surface so
/// single and bulk operations record identical history and fire identical
/// post-commit hooks.
#[derive(Debug, Clone)]
pub struct CommentContext {
    /// Overrides the actor recorded in history (e.g. `automation`); when
    /// absent the current user is resolved as usual.
    pub actor_override: Option<String>,
    /// Whether to fire `on.commented` automation rules post-commit.
    /// Comments written by automation itself disable this so comment
    /// actions can never recurse.
    pub fire_commented: bool,
    /// The hand-off report stored with the comment (DEV-490).
    pub report: Option<crate::types::CommentReport>,
    /// Write nothing when the same author left the same plain comment
    /// within [`REPEAT_WINDOW`] (DEV-1025).
    pub skip_repeat: bool,
}

/// How long a repeat of lotar's own automation comment is left out: a
/// loop that runs every few minutes adds each text at most once a day
/// (DEV-1025: QIS-254 reached 365 KB).
pub const REPEAT_WINDOW: jiff::SignedDuration = jiff::SignedDuration::from_hours(24);

impl Default for CommentContext {
    fn default() -> Self {
        Self { actor_override: None, fire_commented: true, report: None, skip_repeat: false }
    }
}

impl CommentContext {
    /// Context for comments written by automation: recorded under the
    /// `automation` actor, never re-dispatching `on.commented` rules, and
    /// left out when it repeats one from the last [`REPEAT_WINDOW`].
    pub fn automation() -> Self {
        Self { actor_override: Some("automation".to_string()), fire_commented: false, report: None, skip_repeat: true }
    }
}

/// Whether `comment` repeats a plain comment by its author with its text
/// from within [`REPEAT_WINDOW`] before `now`. Deleted comments, comments
/// dated in the future or with an unreadable date, and comments with a
/// question, answer, review or report never count.
fn repeats(comments: &[crate::types::TaskComment], comment: &crate::types::TaskComment, now: Timestamp) -> bool {
    let plain = |c: &crate::types::TaskComment| c.question.is_none() && c.answer.is_none() && c.review.is_none() && c.report.is_none();
    plain(comment)
        && comments.iter().rev().any(|earlier| {
            plain(earlier)
                && !earlier.is_deleted()
                && earlier.author == comment.author
                && earlier.text == comment.text
                && time::parse_rfc3339(&earlier.date).is_ok_and(|at| (jiff::SignedDuration::ZERO..REPEAT_WINDOW).contains(&now.duration_since(at)))
        })
}

/// A report with trimmed text, or `None` when nothing is left. Refuses a
/// commit that is not a hash and a check without a command or with an
/// unknown result, so every surface stores the same shape (DEV-490).
pub fn normalize_report(report: crate::types::CommentReport) -> LoTaRResult<Option<crate::types::CommentReport>> {
    let text = |value: Option<String>| value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let mut out = crate::types::CommentReport { next: text(report.next), extra: report.extra, ..Default::default() };
    let commit = |mut commit: crate::types::ReportCommit| {
        commit.hash = commit.hash.trim().to_ascii_lowercase();
        if commit.hash.len() < 4 || commit.hash.len() > 64 || !commit.hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(LoTaRError::ValidationError(format!("Report commit '{}' is not a commit hash", commit.hash)));
        }
        commit.what = text(commit.what);
        Ok(commit)
    };
    out.commits = report.commits.into_iter().map(commit).collect::<LoTaRResult<_>>()?;
    out.dropped = report.dropped.into_iter().map(commit).collect::<LoTaRResult<_>>()?;
    for mut check in report.checks {
        check.command = check.command.trim().to_string();
        if check.command.is_empty() {
            return Err(LoTaRError::ValidationError("Report check needs a command".into()));
        }
        check.result = check.result.trim().to_ascii_lowercase().replace('-', "_");
        if !crate::types::REPORT_CHECK_RESULTS.contains(&check.result.as_str()) {
            return Err(LoTaRError::ValidationError(format!(
                "Report check '{}': result '{}' is not one of {}",
                check.command,
                check.result,
                crate::types::REPORT_CHECK_RESULTS.join(", ")
            )));
        }
        check.reason = text(check.reason);
        out.checks.push(check);
    }
    Ok(if out.is_empty() { None } else { Some(out) })
}

/// The comment text without a leading "<author>:", "<author>,",
/// "<author> (...):" or "<author>, <date>:": the comment records its author
/// already, so the name would show twice (DEV-470). Text that is only the
/// name is refused.
pub fn strip_author_prefix<'a>(text: &'a str, author: Option<&str>) -> LoTaRResult<&'a str> {
    let Some(author) = author.map(str::trim).filter(|author| !author.is_empty()) else {
        return Ok(text);
    };
    let start = text.trim_start();
    if !start.get(..author.len()).is_some_and(|head| head.eq_ignore_ascii_case(author)) {
        return Ok(text);
    }
    let rest = &start[author.len()..];
    let body = if let Some(after) = rest.strip_prefix(" (") {
        let Some(close) = after.find(')').filter(|&close| !after[..close].contains('\n')) else {
            return Ok(text);
        };
        let after = &after[close + 1..];
        after.strip_prefix(':').or_else(|| after.strip_prefix(',')).unwrap_or(after)
    } else if let Some(after) = rest.strip_prefix(',') {
        match after.trim_start().split_once(':') {
            Some((date, body)) if !date.is_empty() && date.chars().all(|c| c.is_ascii_digit() || c == '-') => body,
            _ => after,
        }
    } else if let Some(after) = rest.strip_prefix(':') {
        after
    } else {
        return Ok(text);
    };
    let body = body.trim_start();
    if body.is_empty() {
        return Err(LoTaRError::ValidationError(format!("the comment is only its author's name; lotar records the author ({author}) already")));
    }
    Ok(body)
}

#[cfg(test)]
#[path = "../../tests/common/dev55_transaction_cases.rs"]
mod dev55_transaction_cases;

#[cfg(test)]
#[path = "../../tests/common/dev89_prepared_create_cases.rs"]
mod dev89_prepared_create_cases;

#[cfg(test)]
#[path = "../../tests/common/dev1025_repeated_comment_cases.rs"]
mod dev1025_repeated_comment_cases;

/// Whether two `modified` values name the same moment: compared as
/// instants when both are RFC 3339, else as text (hand-written files may
/// hold other formats, which task responses echo unchanged).
fn same_modified(stored: &str, expected: &str) -> bool {
    let parse = |raw: &str| time::parse_rfc3339(raw.trim()).ok();
    match (parse(stored), parse(expected)) {
        (Some(a), Some(b)) => a == b,
        _ => stored.trim() == expected.trim(),
    }
}

impl TaskService {
    /// The project for a create without one: the configured default
    /// project (`default.project`, `LOTAR_PROJECT`) when set (DEV-311), else
    /// an existing project (DEV-312), else a prefix from the repository
    /// folder name.
    pub fn resolve_create_project(tasks_root: &Path, project: Option<String>) -> String {
        project.unwrap_or_else(|| {
            if let Ok(config) = crate::config::resolution::load_and_merge_configs(Some(tasks_root)) {
                let default = config.default_project.trim();
                if !default.is_empty() {
                    // Already the prefix when `--config` or the environment gave a name.
                    if crate::config::resolution::override_project_name_for(default, tasks_root).is_some() {
                        return default.to_string();
                    }
                    return crate::utils::project::resolve_project_input(default, tasks_root);
                }
            }
            if let Some(existing) = crate::config::persistence::auto_detect_prefix(tasks_root) {
                return existing;
            }
            let repo_name = tasks_root
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .map(|s| s.to_string())
                .or_else(crate::project::get_project_name)
                .unwrap_or_else(|| "default".to_string());
            generate_project_prefix(&repo_name)
        })
    }

    pub fn create(storage: &mut Storage, req: TaskCreate) -> LoTaRResult<TaskDTO> {
        Self::create_with(storage, req, CreateOptions::default())
    }

    /// The checks [`Self::create_with`] makes of the new ticket, automation's
    /// refusal rules included, with nothing written (DEV-1986). Left out: the
    /// linked tickets and the sprints.
    pub fn preview_create(storage: &Storage, req: TaskCreate, options: CreateOptions) -> LoTaRResult<()> {
        let (project_name, no_actor) = (options.project_name.clone(), options.no_actor);
        let NewTask { task, project, config, .. } = Self::new_task(storage, req, options)?;
        let (config, _) = Self::plan_configs(&storage.root_path, &project, project_name.as_deref(), &task, config, None)?;
        Self::enforce_membership(&storage.root_path, &task, &config, &project)?;
        let id = format!("{project}-{}", StorageOperations::get_current_id(&storage.root_path.join(&project)) + 1);
        let check = crate::hooks::get().prepare_create_check(storage, &project, no_actor);
        Self::check_refusal(storage, check.as_deref(), &id, None, &task, &config)
    }

    /// The ticket `req` and `options` describe, checked and with the
    /// project's defaults.
    fn new_task(storage: &Storage, req: TaskCreate, options: CreateOptions) -> LoTaRResult<NewTask> {
        let TaskCreate {
            title,
            project,
            status,
            priority,
            task_type,
            reporter,
            assignee,
            due_date,
            effort,
            description,
            tags,
            acceptance_criteria,
            relationships,
            custom_fields,
            sprints,
            releases,
        } = req;
        if title.trim().is_empty() {
            return Err(LoTaRError::ValidationError("Title cannot be empty.".to_string()));
        }
        if !options.no_actor {
            let built_in = [
                ("status", status.is_some()),
                ("priority", priority.is_some()),
                ("type", task_type.is_some()),
                ("assignee", assignee.is_some()),
                ("due_date", due_date.is_some()),
                ("effort", effort.is_some()),
                ("description", description.is_some()),
                ("tags", !tags.is_empty()),
                ("acceptance_criteria", !acceptance_criteria.is_empty()),
                ("relationships", relationships.as_ref().is_some_and(|links| !links.is_empty())),
                ("sprints", !sprints.is_empty()),
                ("releases", !releases.is_empty()),
            ];
            let given = built_in.into_iter().filter(|(_, given)| *given).map(|(field, _)| field);
            job_identity::check_new(&job_identity::Requested {
                assignee: assignee.as_deref(),
                reporter: reporter.as_deref(),
                tags: &tags,
                fields: given.chain(custom_fields.iter().flat_map(|fields| fields.keys().map(String::as_str))).collect(),
            })
            .map_err(LoTaRError::ValidationError)?;
        }
        // A job files tickets under its own name, whoever the caller says it is (DEV-2516).
        let reporter = job_identity::agent_name().filter(|_| !options.no_actor).or(reporter);
        let normalized_sprints = Self::normalize_sprint_ids(&sprints);
        let normalized_releases = Self::normalize_sprint_ids(&releases);
        crate::services::release_service::ReleaseService::ensure_exist(&storage.root_path, &normalized_releases)?;

        // Explicit project, else the configured default, else the repo folder name
        let project = Self::resolve_create_project(&storage.root_path, project);
        crate::utils::project::check_can_create_in(&project, options.project_name.as_deref(), &storage.root_path).map_err(LoTaRError::ValidationError)?;

        let mut config = Self::resolve_config_for_mutation(storage.root_path.as_path(), &project)?;
        crate::config::resolution::pin_guarded_defaults(&mut config, &storage.root_path, &project)
            .map_err(|err| LoTaRError::ValidationError(err.to_string()))?;

        if !options.any_person {
            validation::PersonCheck { config: &config, tasks_dir: Some(&storage.root_path), project: Some(&project), on_ticket: [None, None] }
                .check_both(assignee.as_deref(), reporter.as_deref())?;
        }
        if !options.any_tag {
            validation::check_added_tags(&tags, &[], &config)?;
        }
        let parsed_status = match status.as_deref() {
            Some(raw) => Some(validation::parse_status(raw, &config)?),
            None => None,
        };
        let parsed_priority = match priority.as_deref() {
            Some(raw) => Some(validation::parse_priority(raw, &config)?),
            None => None,
        };
        let parsed_type = match task_type.as_deref() {
            Some(raw) => Some(validation::parse_task_type(raw, &config)?),
            None => None,
        };
        let effort = effort.as_deref().map(|raw| validation::parse_effort(raw, None)).transpose()?.flatten();
        let due_date = match due_date.as_deref() {
            Some(raw) => validation::resolve_due_date(raw, None)?,
            None => None,
        };
        let custom_fields = match custom_fields.as_ref() {
            Some(cf) => Some(validation::resolve_custom_fields(cf, &config, None)?),
            None => None,
        };

        let resolved_priority = parsed_priority
            .or_else(|| crate::utils::task_intel::infer_priority_from_branch(&config))
            .or_else(|| config.effective_default_priority())
            .unwrap_or_else(|| Priority::from("Medium"));

        let resolved_type = parsed_type.unwrap_or_else(|| crate::utils::task_intel::default_task_type_for_new(&config));

        let mut t = Task::new(storage.root_path.clone(), title, resolved_priority.clone());
        t.releases = normalized_releases;
        t.priority = resolved_priority;
        t.task_type = resolved_type;
        t.status = parsed_status
            .or_else(|| crate::utils::task_intel::infer_status_from_branch(&config))
            .or_else(|| config.effective_default_status())
            .unwrap_or_else(|| TaskStatus::from("Todo"));
        let auto = config.auto_set_reporter;
        let explicit_reporter = reporter.as_ref().and_then(|rep| {
            let trimmed = rep.trim();
            if trimmed.is_empty() { None } else { resolve_me_alias_for_project(trimmed, Some(&storage.root_path), Some(&project)) }
        });
        t.reporter = if let Some(rep) = explicit_reporter {
            Some(rep)
        } else if auto {
            // Prefer configured default_reporter, then fall back
            if let Some(rep) = config.default_reporter.clone().and_then(|s| {
                let trimmed = s.trim();
                if trimmed.is_empty() || crate::utils::member::names_nobody(trimmed) {
                    None
                } else {
                    resolve_me_alias_for_project(trimmed, Some(&storage.root_path), Some(&project))
                }
            }) {
                Some(rep)
            } else {
                resolve_current_user_for_project(Some(&storage.root_path), Some(&project))
            }
        } else {
            None
        };
        // Normalize assignee with @me alias if provided
        t.assignee = assignee
            .as_ref()
            .and_then(|a| {
                let trimmed = a.trim();
                if trimmed.is_empty() { None } else { resolve_me_alias_for_project(trimmed, Some(&storage.root_path), Some(&project)) }
            })
            .or_else(|| {
                config.default_assignee.as_ref().and_then(|raw| {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() || crate::utils::member::names_nobody(trimmed) {
                        None
                    } else {
                        resolve_me_alias_for_project(trimmed, Some(&storage.root_path), Some(&project))
                    }
                })
            });
        t.due_date = due_date;

        // Normalize member values: strip @ from non-directive usernames.
        let is_agent = |name: &str| config.is_agent(name);
        t.reporter = t.reporter.map(|v| crate::utils::member::normalize_member_value(&v, is_agent));
        t.assignee = t.assignee.map(|v| crate::utils::member::normalize_member_value(&v, is_agent));

        t.effort = effort;
        t.description = description.filter(|v| !v.is_empty());
        let mut normalized_tags = normalize_tags(tags);
        if normalized_tags.is_empty() {
            if !config.default_tags.is_empty() {
                normalized_tags.extend(config.default_tags.clone());
            }
            if let Some(label) = crate::utils::task_intel::auto_tag_from_path(&config)
                && !normalized_tags.iter().any(|existing| eq_letters(existing, &label))
            {
                normalized_tags.push(label);
            }
        }
        t.tags = normalize_tags(normalized_tags);
        if let Some(mut rel) = relationships {
            crate::services::external_tasks::qualify_new_task(&storage.root_path, &project, &mut rel);
            crate::storage::moves::spell_as_stored(&storage.root_path, &mut rel);
            t.relationships = rel;
        }
        if let Some(cf) = custom_fields {
            t.custom_fields = cf;
        }
        // LoTaR's own field, so it is stored even where the project limits
        // custom fields; later edits keep it as an existing field.
        if let Some(key) = options.finding {
            t.custom_fields.insert(crate::utils::custom_fields::FINDING_FIELD.to_string(), crate::types::custom_value_string(key));
        }
        if let Some(bundle) = options.bundle {
            t.custom_fields.insert(crate::utils::custom_fields::FINDING_BUNDLE_FIELD.to_string(), crate::types::custom_value_string(bundle));
        }
        t.acceptance_criteria = acceptance_criteria.into_iter().map(|item| item.trim().to_string()).filter(|item| !item.is_empty()).collect();

        Self::ensure_task_defaults(&mut t, &config, true);
        crate::storage::safety::validate_project_prefix(&project).map_err(LoTaRError::ValidationError)?;
        Ok(NewTask { task: t, project, config, sprints: normalized_sprints.into_iter().collect() })
    }

    /// [`Self::create`] with the extras a finding report needs (DEV-317).
    pub fn create_with(storage: &mut Storage, req: TaskCreate, options: CreateOptions) -> LoTaRResult<TaskDTO> {
        Self::try_create_with(storage, req, options).map_err(|failure| failure.error)
    }

    /// [`Self::create_with`] for a caller that must know whether a failed
    /// create may have left a task.
    pub fn try_create_with(storage: &mut Storage, req: TaskCreate, options: CreateOptions) -> Result<TaskDTO, CreateFailure> {
        let mut write_started = false;
        Self::create_marking_write(storage, req, options, &mut write_started).map_err(|error| CreateFailure { error, nothing_written: !write_started })
    }

    /// Sets `write_started` right before the first file of the task is written.
    fn create_marking_write(storage: &mut Storage, req: TaskCreate, options: CreateOptions, write_started: &mut bool) -> LoTaRResult<TaskDTO> {
        let _own = options.no_actor.then(job_identity::own_work);
        let (project_name, skip_automation, no_actor) = (options.project_name.clone(), options.skip_automation, options.no_actor);
        let NewTask { task: t, project, sprints: desired_set, .. } = Self::new_task(storage, req, options)?;

        // Coordinated transaction (DEV-55): task file, sprint memberships, and
        // any auto-populated config are validated in full and then
        // published together under the sprints + project locks. Any failure
        // before or during publication leaves every affected file unchanged
        // (rollback failure retains the journal and fails closed); automation
        // and events run only after the commit.
        let project_path = storage.root_path.join(&project);

        let cache = crate::services::relationships::RelationshipCache::for_change(storage, &t.relationships);
        if !desired_set.is_empty() {
            Self::warm_sprint_moves(storage, &cache, None);
        }
        // Automation's refusal rules, read before the locks (DEV-1463).
        let create_check = crate::hooks::get().prepare_create_check(storage, &project, no_actor);
        let (id, config, config_populated, counterparts) = crate::services::relationships::with_cache(&cache, |cache| {
            let relationship_context = if t.relationships.is_empty() { None } else { Some(crate::services::relationships::external_locks(storage, cache)?) };
            let mut txn = crate::services::relationships::begin_create(&storage.root_path, &project, &t.relationships)?;
            let (id, config, config_populated) =
                Self::stage_create(&mut txn, storage, &project_path, (&project, project_name.as_deref()), &t, &desired_set, cache)?;
            Self::check_refusal(storage, create_check.as_deref(), &id, None, &t, &config)?;
            let counterparts = crate::services::relationships::stage_task_change(
                &mut txn,
                storage,
                &id,
                &Default::default(),
                &t.relationships,
                relationship_context.as_ref(),
            )?;
            *write_started = true;
            crate::own_writes::created(&id);
            txn.commit_checked(|| relationship_context.as_ref().map_or(Ok(()), |guard| guard.verify(storage)))?;
            Ok((id, config, config_populated, counterparts))
        })?;
        crate::services::relationships::emit_counterparts(storage, &counterparts);
        if config_populated {
            Self::invalidate_config_caches(storage.root_path.as_path());
        }
        let linked = Self::link_mentions(storage, &id, t.description.as_deref(), None);

        let sprint_lookup = Self::load_sprint_lookup(storage);
        let mut dto = Self::to_dto(&id, t, Some(&sprint_lookup), &config, Timestamp::now());
        if linked {
            dto = Self::get(storage, &id, Some(&project)).unwrap_or(dto);
        }

        if skip_automation {
            return Ok(Self::with_current_links(storage, dto));
        }
        crate::hooks::get().task_saved(storage, None, &dto, &config, false);

        // Re-fetch after automation may have mutated the task
        let dto = Self::get(storage, &id, Some(&project)).unwrap_or(dto);
        Ok(dto)
    }

    /// Automation may refuse a change before it is saved (DEV-955), for every
    /// caller alike, rules' own updates and previews included. `before` is
    /// `None` for a new ticket, `id` then the ID it gets (DEV-1463).
    pub(super) fn check_refusal(
        storage: &Storage,
        check: Option<&dyn crate::hooks::UpdateCheck>,
        id: &str,
        before: Option<&Task>,
        after: &Task,
        config: &ResolvedConfig,
    ) -> LoTaRResult<()> {
        let Some(check) = check else {
            return Ok(());
        };
        let before_and_after = || {
            let sprint_lookup = Self::load_sprint_lookup(storage);
            let now = Timestamp::now();
            let dto = |task: &Task| Self::to_dto(id, task.clone(), Some(&sprint_lookup), config, now);
            (before.map(dto), dto(after))
        };
        check.check(storage, &before_and_after, config)
    }

    /// Stage every write a task creation needs under the coordinated
    /// transaction: sprint memberships, auto-populated configs, and the
    /// new task file itself. Returns the allocated task ID. Any error here
    /// leaves the workspace untouched, except the fail-closed case where the
    /// transaction's own rollback cannot complete (journal retained).
    fn stage_create(
        txn: &mut MultiFileTransaction,
        storage: &Storage,
        project_path: &Path,
        (project, project_name): (&str, Option<&str>),
        t: &Task,
        desired_set: &BTreeSet<u32>,
        cache: &crate::services::relationships::RelationshipCache,
    ) -> LoTaRResult<(String, ResolvedConfig, bool)> {
        // Read again: beginning the transaction may have rolled back the
        // members a crashed write added (DEV-2293).
        let config = Self::resolve_config_for_mutation(&storage.root_path, project)?;
        let (config, config_writes) = Self::plan_configs(&storage.root_path, project, project_name, t, config, Some(&mut *txn))?;
        Self::enforce_membership(&storage.root_path, t, &config, project)?;

        let mut records = SprintService::list(storage)?;
        let next_numeric_id = StorageOperations::get_current_id(project_path) + 1;
        let id = format!("{}-{}", project, next_numeric_id);
        // Sprint members' moves come from the cache: no move stub is read
        // under the locks (DEV-815). The new task was never moved.
        let current = |raw: &str| if raw == id { id.clone() } else { cache.current_id(&storage.root_path, raw) };
        let touched = Self::apply_memberships_to_records(&current, records.as_mut_slice(), &id, desired_set)?;
        cache.complete()?;
        for record in &records {
            if touched.contains(&record.id) {
                SprintService::stage_update(txn, &storage.root_path, record.id, record.sprint.clone())?;
            }
        }
        let config_populated = config_writes.stage(txn, &storage.root_path, project)?;

        let file_path = StorageOperations::get_file_path(project, next_numeric_id, &storage.root_path);
        let file_string = serde_yaml_ng::to_string(t)?;
        txn.stage(&file_path, file_string)?;
        Ok((id, config, config_populated))
    }

    fn invalidate_config_caches(tasks_root: &Path) {
        crate::config::resolution::invalidate_config_cache_for(Some(tasks_root));
        crate::utils::identity::invalidate_identity_cache(Some(tasks_root));
    }

    pub fn get(storage: &Storage, id: &str, project: Option<&str>) -> LoTaRResult<TaskDTO> {
        Self::get_with_deletion(storage, id, project, false)
    }

    /// [`Self::get`] without `child_progress`, which reads the summary of
    /// every task in the workspace (DEV-1565).
    pub fn get_without_progress(storage: &Storage, id: &str, project: Option<&str>) -> LoTaRResult<TaskDTO> {
        Self::read(storage, id, project, false)
    }

    /// The ID a request means today (DEV-183), its project typed in any
    /// letter case. An old ID of a moved task follows its move stub to the
    /// current ID, and an explicit project that names the old or the current
    /// ID's project becomes the current one's. Anything else passes through
    /// unchanged, so the caller's own lookup reports unknown or malformed IDs
    /// exactly as before. A chain that ends nowhere is reported as missing.
    pub(crate) fn follow_moves(storage: &Storage, id: &str, project: Option<&str>) -> LoTaRResult<(String, Option<String>)> {
        let current =
            crate::storage::moves::follow(&storage.root_path, id).map_err(|err| LoTaRError::TaskNotFound(err.to_string()))?.unwrap_or_else(|| id.to_string());
        let project = project.map(|explicit| {
            let names = |id: &TaskId| Self::names_project_of(storage, explicit, id);
            match TaskId::parse(&current) {
                Ok(parsed) if names(&parsed) || TaskId::parse(id.trim()).is_ok_and(|typed| names(&typed)) => parsed.project,
                _ => explicit.to_string(),
            }
        });
        Ok((current, project))
    }

    /// Whether `project` names the project of `id`, each in any letter case. A
    /// project spelled exactly as typed wins over one in another case.
    fn names_project_of(storage: &Storage, project: &str, id: &TaskId) -> bool {
        let root = &storage.root_path;
        let typed = TaskId { project: project.to_string(), number: id.number };
        typed == *id || (typed.same_in_any_case(id) && (!typed.in_any_case(root).contains(&typed) || id.as_stored(root).is_some_and(|stored| stored == typed)))
    }

    /// Fetch a task including its soft-deletion tombstone state (DEV-92).
    /// Returns the DTO with `deleted_at` set for deleted tasks instead of
    /// the default `TaskNotFound` projection.
    pub fn get_including_deleted(storage: &Storage, id: &str, project: Option<&str>) -> LoTaRResult<TaskDTO> {
        Self::get_with_deletion(storage, id, project, true)
    }

    fn get_with_deletion(storage: &Storage, id: &str, project: Option<&str>, include_deleted: bool) -> LoTaRResult<TaskDTO> {
        let mut dto = Self::read(storage, id, project, include_deleted)?;
        crate::services::epic::attach_progress(storage, [&mut dto]);
        Ok(dto)
    }

    /// [`Self::get`] without an epic's progress, which may read other repos.
    pub(crate) fn read(storage: &Storage, id: &str, project: Option<&str>, include_deleted: bool) -> LoTaRResult<TaskDTO> {
        let (id, project) = Self::follow_moves(storage, id, project)?;
        let (id, project) = (id.as_str(), project.as_deref());
        // Canonical parse: the project prefix is everything before the FINAL
        // numeric suffix (ABCD-1 -> ABCD, ABC-OPS-12 -> ABC-OPS).
        let parsed = TaskId::parse(id).map_err(|err| LoTaRError::InvalidTaskId(format!("{id}: {err}")))?;
        let p = project.unwrap_or(&parsed.project).to_string();
        match storage.get(id, &p) {
            Some(mut t) => {
                // Default reads hide tombstones: a deleted task is
                // indistinguishable from a missing one unless the caller
                // explicitly opts into lifecycle state.
                if !include_deleted && t.deleted_at.is_some() {
                    return Err(LoTaRError::TaskNotFound(id.to_string()));
                }
                // Config and sprint memberships come from the tasks root that
                // actually holds the task, not necessarily the primary one.
                let config_root = match storage.resolve_task_location(id) {
                    Ok(location) => location.root.clone(),
                    Err(_) => storage.root_path.clone(),
                };
                let config = Self::resolve_config_for_project(config_root.as_path(), &p);
                Self::ensure_task_defaults(&mut t, &config, false);
                let sprint_lookup = Self::load_sprint_lookup(storage);
                // Padded aliases (TP-001) surface the canonical spelling (TP-1)
                // so all transports agree on the task identity.
                Ok(Self::with_current_links(storage, Self::to_dto(&parsed.canonical(), t, Some(&sprint_lookup), &config, Timestamp::now())))
            }
            None => Err(LoTaRError::TaskNotFound(id.to_string())),
        }
    }

    /// Fail closed for mutations addressed to a soft-deleted task: a
    /// tombstone is read-only until restored (DEV-92).
    pub(crate) fn ensure_not_deleted(task: &Task, id: &str) -> LoTaRResult<()> {
        if task.deleted_at.is_some() {
            return Err(LoTaRError::ValidationError(format!("Task '{id}' is deleted; restore it before modifying it")));
        }
        Ok(())
    }

    /// Where the task is stored, when an update issued from this root may
    /// write it.
    pub(crate) fn updatable_location(storage: &Storage, id: &str) -> LoTaRResult<TaskLocation> {
        match storage.resolve_task_location(id) {
            Ok(location) if !location.is_in_root(&storage.root_path) => Err(LoTaRError::ValidationError(format!(
                "Task '{}' is stored in workspace tasks root {} and cannot be modified from {}; run the command inside that workspace",
                id,
                location.root.display(),
                storage.root_path.display()
            ))),
            Ok(location) => Ok(location),
            Err(TaskLookupError::NotFound(_)) => Err(LoTaRError::TaskNotFound(id.to_string())),
            Err(err) => Err(LoTaRError::ValidationError(err.to_string())),
        }
    }

    /// Refuse, before anything is written, a task that an update can't save
    /// from this root or because it is archived (DEV-1721).
    pub(crate) fn ensure_updatable(storage: &Storage, id: &str) -> LoTaRResult<()> {
        let location = Self::updatable_location(storage, id)?;
        crate::storage::operations::ensure_writable(&location.root.join(&location.id.project), &location.file, id)
    }

    /// Add a comment to a task and fire `on.commented` automation rules.
    pub fn add_comment(storage: &mut Storage, id: &str, text: &str) -> LoTaRResult<TaskDTO> {
        Self::add_comment_with_context(storage, id, text, CommentContext::default())
    }

    /// Add a comment through the shared locked mutation pipeline, honoring
    /// the given [`CommentContext`] for actor attribution and
    /// `on.commented` dispatch. Bulk surfaces delegate here so single and
    /// bulk operations produce identical history, timestamps, and
    /// automation behavior. The comment append and its history entry are
    /// applied to the freshest persisted state under the project task lock,
    /// so concurrent reference (or other) writes can never be lost.
    pub fn add_comment_with_context(storage: &mut Storage, id: &str, text: &str, context: CommentContext) -> LoTaRResult<TaskDTO> {
        let fire_commented = context.fire_commented;
        let report = context.report.clone().map(normalize_report).transpose()?.flatten();
        let pushed = Self::push_comment(storage, id, context, |_, now, actor| {
            let text = strip_author_prefix(text, actor.as_deref())?;
            Ok(crate::types::TaskComment { report: report.map(Box::new), ..crate::types::TaskComment::new(now, actor, text.to_string()) })
        })?;
        Ok(Self::finish_comment(storage, pushed, fire_commented))
    }

    /// A write fails on a broken instance config before it changes a file (DEV-1303, DEV-1309).
    pub(crate) fn ensure_instance_config(storage: &Storage) -> LoTaRResult<()> {
        match crate::config::instance::layer_config(&storage.root_path) {
            Some(Err(err)) => Err(LoTaRError::ValidationError(format!("Invalid instance config: {err}"))),
            _ => Ok(()),
        }
    }

    /// Append the comment `build` makes from the freshest task, its time
    /// and its author, under the project task lock.
    pub(crate) fn push_comment(
        storage: &mut Storage,
        id: &str,
        context: CommentContext,
        build: impl FnOnce(&Task, String, Option<String>) -> LoTaRResult<crate::types::TaskComment>,
    ) -> LoTaRResult<PushedComment> {
        match Self::push_comment_unless(storage, id, context, |task, now, actor| build(task, now, actor).map(|comment| vec![comment]))? {
            Pushed::Added(pushed) => Ok(*pushed),
            Pushed::Kept(_) => Err(LoTaRError::ValidationError("the comment was not stored".to_string())),
        }
    }

    /// [`Self::push_comment`] where `build` may return several comments,
    /// saved in one write, or none: then nothing is written and the current
    /// task comes back (DEV-949).
    pub(crate) fn push_comment_unless(
        storage: &mut Storage,
        id: &str,
        context: CommentContext,
        build: impl FnOnce(&Task, String, Option<String>) -> LoTaRResult<Vec<crate::types::TaskComment>>,
    ) -> LoTaRResult<Pushed> {
        let (id, _) = Self::follow_moves(storage, id, None)?;
        let id = id.as_str();
        let parsed = TaskId::parse(id).map_err(|err| LoTaRError::InvalidTaskId(format!("{id}: {err}")))?;
        let canonical = parsed.canonical();
        Self::ensure_local_task(storage, id)?;
        Self::ensure_instance_config(storage)?;

        let root_path = storage.root_path.clone();
        let canonical_guard = canonical.clone();
        let identity_project = parsed.project.clone();
        let actor_override = context.actor_override;
        // Outside the task lock: finding a T3 job's thread reads its records.
        let posting = if actor_override.is_some() { None } else { crate::hooks::get().comment_lease(&root_path, &canonical) };
        let skip_repeat = context.skip_repeat;
        let mut added = Vec::new();
        let outcome = storage.mutate_task(&canonical, |task| {
            // Lifecycle guard (DEV-92): no comments on a tombstone.
            Self::ensure_not_deleted(task, &canonical_guard)?;
            let stamp = Timestamp::now();
            let now = time::Rfc3339::to_rfc3339(&stamp);
            let actor = actor_override.or_else(|| resolve_current_user_for_project(Some(root_path.as_path()), Some(&identity_project)));
            added = build(task, now.clone(), actor)?;
            for comment in &mut added {
                if comment.job.is_none() {
                    comment.job = posting.clone();
                }
            }
            if added.is_empty() || (skip_repeat && added.iter().all(|comment| repeats(&task.comments, comment, stamp))) {
                return Ok(false);
            }
            // A comment carries its own time and author: no history entry
            // (DEV-1035).
            task.comments.extend(added.iter().cloned());
            task.modified = now;
            Ok(true)
        })?;

        let config = Self::resolve_config_for_project(storage.root_path.as_path(), &parsed.project);
        let sprint_lookup = Self::load_sprint_lookup(storage);
        let dto = Self::to_dto(&canonical, outcome.after, Some(&sprint_lookup), &config, Timestamp::now());
        Ok(if added.is_empty() {
            Pushed::Kept(Box::new(Self::with_current_links(storage, dto)))
        } else {
            Pushed::Added(Box::new(PushedComment { dto, comments: added, config, project: parsed.project, stored: outcome.changed }))
        })
    }

    /// Link the ticket IDs the new comments mention, then fire `on.commented`
    /// for each in order; the task as it is after both.
    pub(crate) fn finish_comment(storage: &mut Storage, pushed: PushedComment, fire_commented: bool) -> TaskDTO {
        let PushedComment { mut dto, comments, config, project, stored } = pushed;
        if !stored {
            return Self::with_current_links(storage, dto);
        }
        for comment in &comments {
            if Self::link_mentions(storage, &dto.id, Some(&comment.text), None) {
                dto = Self::get(storage, &dto.id, Some(&project)).unwrap_or(dto);
            }
        }
        if fire_commented {
            for comment in &comments {
                crate::hooks::get().comment_added(storage, &dto, comment, &config);
                dto = Self::get(storage, &dto.id, Some(&project)).unwrap_or(dto);
            }
        }
        Self::with_current_links(storage, dto)
    }

    /// Edit an existing comment (0-based index) and record a `comment#N`
    /// history entry through the shared locked mutation pipeline. Returns
    /// the unchanged task (no write, no history, no timestamp churn) when
    /// the new text equals the old one. Comment edits deliberately do not
    /// fire `on.commented`; that trigger belongs to new comments only.
    ///
    /// The receipt (DEV-102) carries the locked mutation closure's own
    /// `changed` flag, so transport layers can gate SSE/automation on it
    /// without DTO or timestamp comparisons.
    pub fn update_comment_with_receipt(
        storage: &mut Storage,
        id: &str,
        index: usize,
        text: &str,
        expected_text: Option<&str>,
    ) -> LoTaRResult<TaskUpdateReceipt> {
        let (id, _) = Self::follow_moves(storage, id, None)?;
        let id = id.as_str();
        let parsed = TaskId::parse(id).map_err(|err| LoTaRError::InvalidTaskId(format!("{id}: {err}")))?;
        let canonical = parsed.canonical();
        Self::ensure_local_task(storage, id)?;
        Self::ensure_instance_config(storage)?;

        let root_path = storage.root_path.clone();
        let canonical_guard = canonical.clone();
        let identity_project = parsed.project.clone();
        // Outside the task lock, as for a new comment (DEV-1356).
        let editing = crate::hooks::get().comment_lease(&root_path, &canonical);
        let outcome = storage.mutate_task(&canonical, move |task| {
            // Lifecycle guard (DEV-92): tombstones are read-only.
            Self::ensure_not_deleted(task, &canonical_guard)?;
            if index >= task.comments.len() {
                return Err(LoTaRError::ValidationError(format!("Invalid comment index {index}")));
            }
            if task.comments[index].is_deleted() {
                return Err(LoTaRError::ValidationError(format!("Comment #{} is deleted; restore it first", index + 1)));
            }

            let previous = task.comments[index].text.clone();
            if expected_text.is_some_and(|expected| expected != previous) {
                return Err(LoTaRError::Conflict(format!(
                    "Comment #{} of '{canonical_guard}' changed since it was loaded; reload it and apply the edit again",
                    index + 1
                )));
            }
            super::task_questions::apply_comment_edit(&mut task.comments, index, text)?;
            let stored = task.comments[index].text.clone();
            if previous == stored {
                return Ok(false);
            }
            // The text is the job's only while the job itself edits it: an
            // edit by anyone else leaves the comment no job's (DEV-1356).
            if task.comments[index].job.is_some() && task.comments[index].job != editing {
                task.comments[index].job = None;
            }
            let now = time::now_rfc3339();
            task.history.push(TaskChangeLogEntry {
                extra: Default::default(),
                at: now.clone(),
                actor: resolve_current_user_for_project(Some(root_path.as_path()), Some(&identity_project)),
                changes: vec![TaskChange { field: format!("comment#{}", index + 1), old: Some(previous), new: Some(stored) }],
            });
            task.modified = now;
            Ok(true)
        })?;

        let previous_text = outcome.before.comments.get(index).map(|comment| comment.text.clone());
        let config = Self::resolve_config_for_project(storage.root_path.as_path(), &parsed.project);
        let sprint_lookup = Self::load_sprint_lookup(storage);
        let mut dto = Self::to_dto(&canonical, outcome.after, Some(&sprint_lookup), &config, Timestamp::now());
        if outcome.changed && Self::link_mentions(storage, &canonical, Some(text), previous_text.as_deref()) {
            dto = Self::get(storage, &canonical, Some(&parsed.project)).unwrap_or(dto);
        }
        Ok(TaskUpdateReceipt { dto: Self::with_current_links(storage, dto), changed: outcome.changed, deferred: None, dropped_job: None })
    }

    /// Soft-delete a comment (0-based index, DEV-809): set its `deleted_at`
    /// and record `comment#N.deleted_at`. The comment stays in the file, in
    /// place; views leave it out, and a deleted question is withdrawn. A
    /// comment deleted already is left as it is (`changed` false).
    pub fn delete_comment_with_receipt(storage: &mut Storage, id: &str, index: usize) -> LoTaRResult<TaskUpdateReceipt> {
        Self::set_comment_deleted(storage, id, index, true)
    }

    /// Restore a deleted comment (0-based index, DEV-809), recording
    /// `comment#N.deleted_at` back to none. A comment that isn't deleted is
    /// left as it is (`changed` false). An answer is refused while another one
    /// answers its question (DEV-2162).
    pub fn restore_comment_with_receipt(storage: &mut Storage, id: &str, index: usize) -> LoTaRResult<TaskUpdateReceipt> {
        Self::set_comment_deleted(storage, id, index, false)
    }

    fn set_comment_deleted(storage: &mut Storage, id: &str, index: usize, delete: bool) -> LoTaRResult<TaskUpdateReceipt> {
        let (id, _) = Self::follow_moves(storage, id, None)?;
        let id = id.as_str();
        let parsed = TaskId::parse(id).map_err(|err| LoTaRError::InvalidTaskId(format!("{id}: {err}")))?;
        let canonical = parsed.canonical();
        Self::ensure_local_task(storage, id)?;
        Self::ensure_instance_config(storage)?;

        let root_path = storage.root_path.clone();
        let canonical_guard = canonical.clone();
        let identity_project = parsed.project.clone();
        let outcome = storage.mutate_task(&canonical, move |task| {
            // Lifecycle guard (DEV-92): tombstones are read-only.
            Self::ensure_not_deleted(task, &canonical_guard)?;
            let comment = task.comments.get(index).ok_or_else(|| LoTaRError::ValidationError(format!("Invalid comment index {index}")))?;
            if comment.is_deleted() == delete {
                return Ok(false);
            }
            if !delete
                && let Some(answer) = comment.answer.as_ref()
                && let Some(live) = crate::types::live_answer(&task.comments, &answer.to)
            {
                let (number, live) = (index + 1, live + 1);
                return Err(LoTaRError::ValidationError(format!(
                    "comment #{number} can't be restored: its question is answered by comment #{live} already; delete #{live} first"
                )));
            }
            let now = time::now_rfc3339();
            let comment = &mut task.comments[index];
            let (old, new) = if delete {
                comment.deleted_at = Some(now.clone());
                (None, Some(now.clone()))
            } else {
                (comment.deleted_at.take(), None)
            };
            task.history.push(TaskChangeLogEntry {
                extra: Default::default(),
                at: now.clone(),
                actor: resolve_current_user_for_project(Some(root_path.as_path()), Some(&identity_project)),
                changes: vec![TaskChange { field: format!("comment#{}.deleted_at", index + 1), old, new }],
            });
            task.modified = now;
            Ok(true)
        })?;

        let config = Self::resolve_config_for_project(storage.root_path.as_path(), &parsed.project);
        let sprint_lookup = Self::load_sprint_lookup(storage);
        let dto = Self::to_dto(&canonical, outcome.after, Some(&sprint_lookup), &config, Timestamp::now());
        Ok(TaskUpdateReceipt { dto: Self::with_current_links(storage, dto), changed: outcome.changed, deferred: None, dropped_job: None })
    }

    /// Fail fast for comment/reference mutations addressed to a task that
    /// is missing, ambiguous, or stored in another workspace root.
    /// Missing/ambiguous identities surface as [`LoTaRError::TaskNotFound`]
    /// (matching the previous unlocked `storage.get` lookup); cross-root
    /// refusals keep the actionable "run the command inside that workspace"
    /// message.
    pub(crate) fn ensure_local_task(storage: &Storage, id: &str) -> LoTaRResult<()> {
        match storage.resolve_task_location(id) {
            Ok(location) if !location.is_in_root(&storage.root_path) => Err(LoTaRError::ValidationError(format!(
                "Task '{}' is stored in workspace tasks root {} and cannot be modified from {}; run the command inside that workspace",
                location.full_id(),
                location.root.display(),
                storage.root_path.display()
            ))),
            Ok(_) => Ok(()),
            Err(_) => Err(LoTaRError::TaskNotFound(id.to_string())),
        }
    }

    /// DEV-7: add `related` links for task IDs newly mentioned in `text`.
    /// Best effort: the change it follows is already saved, so a failure here
    /// is reported on stderr in debug runs and otherwise ignored.
    fn link_mentions(storage: &Storage, id: &str, text: Option<&str>, previous: Option<&str>) -> bool {
        let text = text.unwrap_or_default();
        if text.is_empty() || MENTION_LINKING_PAUSED.with(|paused| paused.get()) {
            return false;
        }
        match crate::services::relationships::link_mentions(storage, id, text, previous.unwrap_or_default()) {
            Ok(changed) => changed,
            Err(error) => {
                if std::env::var("LOTAR_DEBUG").is_ok() {
                    eprintln!("[lotar] could not link tasks mentioned in {id}: {error}");
                }
                false
            }
        }
    }

    pub fn update(storage: &mut Storage, id: &str, patch: TaskUpdate) -> LoTaRResult<TaskDTO> {
        Self::update_with_context(storage, id, patch, TaskUpdateContext::default())
    }

    pub fn update_with_context(storage: &mut Storage, id: &str, patch: TaskUpdate, context: TaskUpdateContext) -> LoTaRResult<TaskDTO> {
        Self::update_with_receipt(storage, id, patch, context).map(|receipt| receipt.dto)
    }

    /// Shared task update with a change receipt (DEV-102). The returned
    /// [`TaskUpdateReceipt`] reports whether the update was a genuine
    /// effective change, so transport layers (REST/MCP/CLI) can build
    /// accurate events and responses without any public DTO shape change.
    /// Effective no-ops write nothing, never touch `modified` or history,
    /// and fire no API events or automation.
    pub fn update_with_receipt(storage: &mut Storage, id: &str, patch: TaskUpdate, context: TaskUpdateContext) -> LoTaRResult<TaskUpdateReceipt> {
        Self::update_composed(storage, id, patch, context, None::<fn(&mut crate::types::TaskRelationships, &dyn Fn(&str) -> String)>)
    }

    /// Internal collection deltas compose against the task read under the same
    /// transaction that validates and publishes the rule's complete candidate.
    /// `delta` gets the ID a reference means today (DEV-183), looked up
    /// before the locks; it runs again when the update tries again (DEV-815).
    pub fn update_with_relationship_delta(
        storage: &mut Storage,
        id: &str,
        patch: TaskUpdate,
        context: TaskUpdateContext,
        delta: impl Fn(&mut crate::types::TaskRelationships, &dyn Fn(&str) -> String),
    ) -> LoTaRResult<TaskDTO> {
        Self::update_composed(storage, id, patch, context, Some(delta)).map(|receipt| receipt.dto)
    }

    /// [`Self::update_composed_inner`], then record the status/assignee it
    /// held back for a running job, once the rest of the update succeeded.
    /// A job that ended meanwhile no longer applies an outcome, so they are
    /// applied directly instead (DEV-350).
    fn update_composed<F: Fn(&mut crate::types::TaskRelationships, &dyn Fn(&str) -> String)>(
        storage: &mut Storage,
        id: &str,
        mut patch: TaskUpdate,
        context: TaskUpdateContext,
        relationship_delta: Option<F>,
    ) -> LoTaRResult<TaskUpdateReceipt> {
        // A change lotar makes by itself isn't the calling job's (DEV-2516).
        let _own = context.no_actor.then(job_identity::own_work);
        if let Some(relationships) = &mut patch.relationships {
            crate::storage::moves::spell_as_stored(&storage.root_path, relationships);
        }
        let mut held = TaskUpdate { status: patch.status.clone(), assignee: patch.assignee.clone(), ..TaskUpdate::default() };
        let answering = context.question_answer.is_some();
        // The held status may still get its first owner.
        let first_owner = context.edit.as_ref().and_then(|edit| edit.first_owner.clone());
        let retry_edit = first_owner.map(|owner| super::task_edit::TaskEdit { first_owner: Some(owner), ..Default::default() });
        let retry_context = TaskUpdateContext { question_answer: None, expected_modified: None, edit: retry_edit, bypass_work_lease: true, ..context.clone() };
        let mut deferred = None;
        // Tasks parsed and other repos' tickets resolved before the locks;
        // the update tries again when they changed meanwhile (DEV-815).
        let cache = if relationship_delta.is_some() || patch.relationships.is_some() {
            crate::services::relationships::RelationshipCache::warm(storage, patch.relationships.as_ref().unwrap_or(&Default::default()))
        } else {
            std::rc::Rc::default()
        };
        // The moves the delta looks up on the task as it is now, and the tasks
        // it links or unlinks, so the update needs no second attempt for them.
        if (relationship_delta.is_some() || patch.relationships.is_some())
            && let Ok((current, _)) = Self::follow_moves(storage, id, None)
            && let Ok(parsed) = TaskId::parse(&current)
            && let Some(task) = storage.get(&current, &parsed.project)
        {
            let root = storage.root_path.clone();
            let mut relationships = patch.relationships.clone().unwrap_or_else(|| task.relationships.clone());
            if let Some(delta) = &relationship_delta {
                delta(&mut relationships, &|raw| cache.current_id(&root, raw));
            }
            cache.read_changed(storage, &task.relationships, &relationships);
        }
        if patch.sprints.is_some()
            && let Ok((current, _)) = Self::follow_moves(storage, id, None)
        {
            let current = TaskId::parse(&current).map_or(current, |parsed| parsed.canonical());
            Self::warm_sprint_moves(storage, &cache, Some(&current));
        }
        // Automation's refusal check asks git now: not under the locks (DEV-815).
        let update_check = Self::follow_moves(storage, id, None).ok().and_then(|(current, _)| {
            crate::hooks::get().prepare_update_check(storage, &TaskId::parse(&current).map_or(current.clone(), |parsed| parsed.canonical()), context.no_actor)
        });
        let (check, cache) = (update_check.as_deref(), &cache);
        let attempt = move |storage: &mut Storage, deferred: &mut Option<crate::hooks::HeldChanges>| {
            crate::services::relationships::with_cache(cache, |cache| {
                *deferred = None;
                Self::update_composed_inner(
                    storage,
                    id,
                    patch.clone(),
                    &context,
                    relationship_delta.as_ref(),
                    deferred,
                    BeforeLocks { cache, update_check: check },
                )
            })
        };
        // The check asks git only when a refusal rule's answer depends on
        // it, then the update tries once more (DEV-1112).
        let mut receipt = match attempt(storage, &mut deferred) {
            Err(_) if check.is_some_and(|check| check.ask_git(storage)) => attempt(storage, &mut deferred),
            result => result,
        }?;
        if let Some(outcome) = deferred {
            if answering {
                held.status.clone_from(&outcome.status);
                held.assignee.clone_from(&outcome.assignee);
            }
            match crate::hooks::get().hold_changes(&storage.root_path, &outcome)? {
                Some(recorded) => receipt.deferred = Some(recorded).filter(|recorded| !recorded.is_empty()),
                None => {
                    let applied = Self::update_composed(
                        storage,
                        &receipt.dto.id,
                        held,
                        retry_context,
                        None::<fn(&mut crate::types::TaskRelationships, &dyn Fn(&str) -> String)>,
                    )?;
                    receipt = TaskUpdateReceipt { changed: receipt.changed || applied.changed, ..applied };
                }
            }
        }
        Ok(receipt)
    }

    fn update_composed_inner<F: FnOnce(&mut crate::types::TaskRelationships, &dyn Fn(&str) -> String)>(
        storage: &mut Storage,
        id: &str,
        mut patch: TaskUpdate,
        context: &TaskUpdateContext,
        relationship_delta: Option<F>,
        deferred: &mut Option<crate::hooks::HeldChanges>,
        before_locks: BeforeLocks<'_>,
    ) -> LoTaRResult<TaskUpdateReceipt> {
        let BeforeLocks { cache, update_check } = before_locks;
        let expected_modified = context.expected_modified.as_deref();
        let (id, _) = Self::follow_moves(storage, id, None)?;
        let id = id.as_str();
        // Derive the project prefix from the canonical ID parse (final numeric
        // suffix) to locate the task. `canonical` (padded aliases collapsed,
        // e.g. TP-001 -> TP-1) is the single identity used for every
        // comparison, staged write, event, automation run, and DTO response.
        let parsed = TaskId::parse(id).map_err(|err| LoTaRError::InvalidTaskId(format!("{id}: {err}")))?;
        let derived = parsed.project.clone();
        let canonical = parsed.canonical();
        // Cheap unlocked location check keeps TaskNotFound lock-free and
        // refuses cross-root or ambiguous mutations before any side effect:
        // transactions hold locks and a journal only for the primary root.
        let location = Self::updatable_location(storage, id)?;

        // Coordinated transaction (DEV-55): sprint memberships, task fields,
        // and any auto-populated project config validate fully and publish
        // together under the sprints + project locks. Errors leave every
        // affected file unchanged; automation runs strictly post-commit.
        let changes_relationships = patch.relationships.is_some() || relationship_delta.is_some();
        // Under both locks the task is read from a parse made before them
        // (DEV-815); a plain update parses it under its project lock alone.
        if changes_relationships {
            cache.preload_task(&location.file);
        }
        // Looked up before the locks: the holder's records can be busy for
        // seconds (worktree cleanup holds the job registry through git), and
        // waiting for them under the locks turns other writers away (DEV-643).
        let lease = crate::hooks::get().work_lease(storage.root_path.as_path(), &canonical);
        let relationship_context = if changes_relationships { Some(crate::services::relationships::external_locks(storage, cache)?) } else { None };
        let mut txn = if changes_relationships {
            MultiFileTransaction::begin_all(&storage.root_path, std::slice::from_ref(&derived))?
        } else {
            MultiFileTransaction::begin(&storage.root_path, std::slice::from_ref(&derived))?
        };
        let existing = if changes_relationships { cache.task(storage, id, &derived)? } else { storage.get(id, &derived) };
        let existing = existing.ok_or_else(|| LoTaRError::TaskNotFound(id.to_string()))?;
        // Lifecycle guard (DEV-92): a tombstone is read-only until restored.
        Self::ensure_not_deleted(&existing, id)?;
        // Optimistic precondition (DEV-301), checked under the transaction's
        // locks so no write can slip in between the check and this update.
        if let Some(expected) = expected_modified
            && !same_modified(existing.shown_modified(), expected)
        {
            return Err(LoTaRError::Conflict(format!(
                "Task '{}' changed since it was loaded (modified {}); reload it and apply the change again",
                canonical,
                existing.shown_modified()
            )));
        }
        if let Some(delta) = relationship_delta {
            let mut relationships = patch.relationships.take().unwrap_or_else(|| existing.relationships.clone());
            let root = storage.root_path.clone();
            delta(&mut relationships, &|raw| cache.current_id(&root, raw));
            cache.complete()?;
            patch.relationships = Some(relationships);
        }

        let config = Self::resolve_config_for_mutation(storage.root_path.as_path(), &derived)?;

        let answer_comment = if let Some(input) = context.question_answer.as_ref() {
            let (comment, answer_patch) = super::task_questions::prepare_answer(storage, &canonical, &existing, &config, input)?;
            patch = answer_patch;
            Some(comment)
        } else {
            None
        };

        if let Some(edit) = &context.edit {
            edit.compose(&(&existing).into(), &mut patch)?;
            edit.compose_releases(&storage.root_path, &existing.releases, &mut patch);
        }

        let mut parsed = ParsedFields::parse(&patch, &config, &existing)?;
        Self::check_people_and_tags(&storage.root_path, &derived, &config, &existing, &patch, context)?;

        if context.enforce_review_owner {
            Self::enforce_review_owner_transition(storage, &derived, id, &existing, parsed.status.as_ref(), patch.assignee.as_deref(), &config)?;
        }

        // Whoever holds the ticket's work lease owns its status and assignee
        // (DEV-320): a change from anyone else is held back for the holder
        // and applied when it lets go. Other fields stay editable so people
        // can still talk to whoever works on it.
        let holder = lease.filter(|holder| !context.bypass_work_lease && !crate::hooks::get().caller_holds_lease(holder, &canonical));
        // Checked here, not only where the file is written: a held change is saved later, by lotar itself (DEV-2516).
        // Held, also a cleared or unchanged value counts: it replaces or drops what is held already (DEV-2522).
        let asked = [("assignee", patch.assignee.is_some()), ("status", parsed.status.is_some())];
        let held: Vec<&str> = asked.into_iter().filter(|(_, asked)| *asked && holder.is_some()).map(|(field, _)| field).collect();
        let assignee = patch.assignee.as_deref().map(str::trim).filter(|name| !name.is_empty());
        let assignee = assignee.and_then(|name| resolve_me_alias_for_project(name, Some(&storage.root_path), Some(&derived)));
        let assignee = assignee.map(|name| crate::utils::member::normalize_member_value(&name, |name| config.is_agent(name)));
        let status = parsed.status.as_ref().map(TaskStatus::as_str);
        job_identity::check_status_and_assignee(&storage.root_path, &canonical, &existing, status, assignee.as_deref(), &held)
            .map_err(LoTaRError::ValidationError)?;
        if let Some(holder) = holder {
            let held = crate::hooks::HeldChanges { holder, keep_assignee: context.keep_assignee && patch.assignee.is_some(), ..Default::default() };
            *deferred = Self::hold_for_lease(storage, &derived, &existing, &config, held, &mut patch, &mut parsed.status);
        }
        let sprints = patch.sprints.take();
        let AppliedFields { task: mut t, mut changes, explicit_reporter, explicit_assignee, explicit_tags } =
            Self::apply_fields(storage, &derived, &config, &existing, patch, parsed, answer_comment)?;

        // Sprint members' moves come from the cache, looked up before the
        // locks: no move stub is read under them (DEV-815).
        let root = storage.root_path.clone();
        let current = |raw: &str| cache.current_id(&root, raw);
        let mut sprint_change: Option<(Vec<SprintRecord>, BTreeSet<u32>)> = None;
        let mut previous_order: Option<BTreeMap<u32, u32>> = None;
        if let Some(sprint_ids) = sprints {
            let desired_set: BTreeSet<u32> = Self::normalize_sprint_ids(&sprint_ids).into_iter().collect();
            let records = SprintService::list(storage)?;
            let current_set: BTreeSet<u32> = records
                .iter()
                .filter(|record| {
                    // Canonical match: legacy padded spellings (TP-001) count
                    // as membership of the same task (TP-1).
                    record.sprint.tasks.iter().any(|entry| entry_matches_task(&current, &entry.id, &canonical))
                })
                .map(|record| record.id)
                .collect();
            cache.complete()?;

            if current_set != desired_set {
                job_identity::check_sprints(&storage.root_path, &canonical).map_err(LoTaRError::ValidationError)?;
                let old_display = Self::format_sprint_change(&current_set);
                let new_display = Self::format_sprint_change(&desired_set);
                record_change(&mut changes, "sprints", old_display, new_display);
                previous_order = Some(Self::sprint_orders(&records, &current).remove(&canonical).unwrap_or_default());
                sprint_change = Some((records, desired_set));
            }
        }

        let effective_existing = Self::settle_defaults(&existing, &mut t, &config, explicit_reporter, explicit_assignee, explicit_tags);

        let (config, config_writes) = Self::plan_configs(&storage.root_path, &derived, None, &t, config, Some(&mut txn))?;
        Self::enforce_membership(&storage.root_path, &t, &config, &derived)?;

        // DEV-102 shared effective-no-op boundary: when the patch leaves
        // every comparable field effectively unchanged and sprint membership
        // is identical, return the current DTO without staging task, config,
        // or sprint writes — no `modified` bump, no history entry, no API
        // event, no automation. The original YAML bytes (comments, order,
        // user extensions) and the file mtime are preserved, and a planned
        // member-config repair stays in memory instead of being persisted.
        // Validation above (enum parsing, strict members, journal recovery,
        // review-owner and active-job checks) still ran in full, so invalid
        // patches and pending-journal refusals keep failing closed.
        if sprint_change.is_none() && Self::tasks_effectively_equal(&effective_existing, &t, &config, explicit_tags) {
            // The DTO's sprint orders follow move stubs: without the locks.
            drop(txn);
            drop(relationship_context);
            let sprint_lookup = Self::load_sprint_lookup(storage);
            let dto = Self::to_dto(&canonical, effective_existing, Some(&sprint_lookup), &config, Timestamp::now());
            return Ok(TaskUpdateReceipt { dto: Self::with_current_links(storage, dto), changed: false, deferred: None, dropped_job: None });
        }

        Self::check_refusal(storage, update_check, &canonical, Some(&existing), &t, &config)?;

        let modified = time::now_rfc3339();
        t.modified = modified.clone();

        let fields_changed = !changes.is_empty();
        if fields_changed {
            let history_actor = resolve_current_user_for_project(Some(&storage.root_path), Some(&derived));
            t.history.push(TaskChangeLogEntry { extra: Default::default(), at: modified, actor: history_actor, changes });
        }

        t.sprints.clear();

        // Stage in deterministic order: sprints, config, task file.
        if let Some((mut records, desired_set)) = sprint_change {
            let touched = Self::apply_memberships_to_records(&current, records.as_mut_slice(), &canonical, &desired_set)?;
            // The removal reads every entry, also those the membership check
            // above stopped before: a move it missed tries again before
            // anything is staged.
            cache.complete()?;
            for record in &records {
                if touched.contains(&record.id) {
                    SprintService::stage_update(&mut txn, &storage.root_path, record.id, record.sprint.clone())?;
                }
            }
        }
        let config_populated = config_writes.stage(&mut txn, &storage.root_path, &derived)?;
        let counterparts = crate::services::relationships::stage_task_change(
            &mut txn,
            storage,
            &canonical,
            &existing.relationships,
            &t.relationships,
            relationship_context.as_ref(),
        )?;
        let project_path = storage.root_path.join(&derived);
        // Staged from the task read above under the same locks: no second
        // parse under them (DEV-815).
        let (file_path, file_string) =
            StorageOperations::prepare_task_edit_from(&project_path, &canonical, &existing, &t).map_err(crate::storage::manager::map_storage_error)?;
        txn.stage(&file_path, file_string)?;
        let _announcement = context.emit_api_event.then(|| crate::own_writes::Announcement::of(&storage.root_path, &canonical));
        txn.commit_checked(|| relationship_context.as_ref().map_or(Ok(()), |guard| guard.verify(storage)))?;
        drop(relationship_context);
        crate::services::relationships::emit_counterparts(storage, &counterparts);
        if config_populated {
            Self::invalidate_config_caches(storage.root_path.as_path());
        }

        let (dto, dropped_job) = Self::after_update(storage, context, &canonical, &derived, (existing, previous_order, t), &config, fields_changed);
        Ok(TaskUpdateReceipt { dto, changed: true, deferred: None, dropped_job })
    }

    /// The status and assignee changes the update makes, added to `outcome`
    /// for the ticket's lease holder (DEV-320) and taken out of the update.
    /// Setting the current assignee or status back drops a held one
    /// (DEV-340), except an assignee to keep, which is held as named
    /// (DEV-1596). `None` when the update changes neither.
    fn hold_for_lease(
        storage: &Storage,
        derived: &str,
        existing: &Task,
        config: &ResolvedConfig,
        mut outcome: crate::hooks::HeldChanges,
        patch: &mut TaskUpdate,
        status: &mut Option<TaskStatus>,
    ) -> Option<crate::hooks::HeldChanges> {
        if let Some(next) = patch.assignee.take() {
            let trimmed = next.trim();
            let next_value = if trimmed.is_empty() { None } else { resolve_me_alias_for_project(trimmed, Some(&storage.root_path), Some(derived)) };
            // Assignment-aware identity (DEV-102): a registered agent
            // directive ("@copilot") and the bare human spelling
            // ("copilot") are DIFFERENT assignees.
            // Setting the current assignee back drops a recorded one
            // (DEV-340); clearing always records a cleared assignee.
            let is_agent = |name: &str| config.is_agent(name);
            let same = match (&existing.assignee, &next_value) {
                (Some(a), Some(b)) => {
                    crate::utils::member::member_for_assignment_comparison(a, is_agent) == crate::utils::member::member_for_assignment_comparison(b, is_agent)
                }
                _ => false,
            };
            if same && !outcome.keep_assignee {
                outcome.cleared.push(crate::hooks::HeldField::Assignee);
            } else {
                outcome.assignee = Some(next_value.unwrap_or_default());
            }
        }
        if let Some(next_status) = status.take() {
            patch.status = None;
            if crate::types::enum_token_eq(existing.status.as_str(), next_status.as_str()) {
                outcome.cleared.push(crate::hooks::HeldField::Status);
            } else {
                outcome.status = Some(next_status.to_string());
            }
        }
        (!outcome.is_empty()).then_some(outcome)
    }

    /// Apply the defaults an update saves to the changed task `t`. Returns the
    /// effective existing state for the DEV-102 no-op comparison: exactly
    /// the defaults a read projection applies. An update must not repair
    /// or normalize untouched legacy data (absent enums, default tags,
    /// member spellings) through an effective no-op.
    fn settle_defaults(existing: &Task, t: &mut Task, config: &ResolvedConfig, explicit_reporter: bool, explicit_assignee: bool, explicit_tags: bool) -> Task {
        Self::ensure_task_defaults(t, config, !explicit_tags);
        let mut effective_existing = existing.clone();
        Self::ensure_task_defaults(&mut effective_existing, config, false);
        // Review recovery must not normalize or replace historic provenance.
        if !explicit_reporter {
            t.reporter.clone_from(&existing.reporter);
            effective_existing.reporter.clone_from(&existing.reporter);
        }
        // Nor the untouched assignee: a config that doesn't list the agent
        // profile would save '@triage' as 'triage' (DEV-1168).
        if !explicit_assignee && existing.assignee.is_some() {
            t.assignee.clone_from(&existing.assignee);
            effective_existing.assignee.clone_from(&existing.assignee);
        }
        effective_existing
    }

    /// The task before and after [`Self::update_with_receipt`] would save
    /// `patch` and `edit`, with the same checks, automation's refusal rules
    /// included (DEV-1986), and nothing written (DEV-1922). Both are the same
    /// when it would change nothing. They differ in what the history would
    /// record: a default filled into a field the edit doesn't set is in both.
    /// A status or assignee held back for a running job is in the result, but
    /// no rule is asked about it. Sprints are not previewed.
    pub fn preview_update(storage: &Storage, id: &str, mut patch: TaskUpdate, edit: &super::task_edit::TaskEdit) -> LoTaRResult<(Task, Task)> {
        let (id, _) = Self::follow_moves(storage, id, None)?;
        if let Some(relationships) = &mut patch.relationships {
            crate::storage::moves::spell_as_stored(&storage.root_path, relationships);
        }
        let project = TaskId::parse(&id).map_err(|err| LoTaRError::InvalidTaskId(format!("{id}: {err}")))?.project;
        Self::ensure_updatable(storage, &id)?;
        let existing = storage.get(&id, &project).ok_or_else(|| LoTaRError::TaskNotFound(id.clone()))?;
        Self::ensure_not_deleted(&existing, &id)?;
        let config = Self::resolve_config_for_mutation(&storage.root_path, &project)?;
        edit.compose(&(&existing).into(), &mut patch)?;
        edit.compose_releases(&storage.root_path, &existing.releases, &mut patch);
        let parsed = ParsedFields::parse(&patch, &config, &existing)?;
        Self::check_people_and_tags(&storage.root_path, &project, &config, &existing, &patch, &TaskUpdateContext::default())?;
        Self::enforce_review_owner_transition(storage, &project, &id, &existing, parsed.status.as_ref(), patch.assignee.as_deref(), &config)?;
        let AppliedFields { mut task, changes, explicit_reporter, explicit_assignee, explicit_tags } =
            Self::apply_fields(storage, &project, &config, &existing, patch, parsed, None)?;
        let effective_existing = Self::settle_defaults(&existing, &mut task, &config, explicit_reporter, explicit_assignee, explicit_tags);
        let (config, _) = Self::plan_configs(&storage.root_path, &project, None, &task, config, None)?;
        Self::enforce_membership(&storage.root_path, &task, &config, &project)?;
        if Self::tasks_effectively_equal(&effective_existing, &task, &config, explicit_tags) {
            return Ok((effective_existing.clone(), effective_existing));
        }
        Self::preview_refusal(storage, &id, (&existing, &effective_existing), &task, &config, explicit_tags)?;
        let mut before = existing;
        let recorded = |field: &str| changes.iter().any(|change| change.field == field);
        if !recorded("priority") {
            before.priority.clone_from(&task.priority);
        }
        if !recorded("task_type") {
            before.task_type.clone_from(&task.task_type);
        }
        if !recorded("reporter") {
            before.reporter.clone_from(&task.reporter);
        }
        if !recorded("assignee") {
            before.assignee.clone_from(&task.assignee);
        }
        if !recorded("tags") {
            before.tags.clone_from(&task.tags);
        }
        Ok((before, task))
    }

    /// The refusal [`Self::update_composed`] would end with for the change of
    /// `existing` to `task`, `Ok` when no rule refuses it.
    fn preview_refusal(
        storage: &Storage,
        id: &str,
        (existing, effective_existing): (&Task, &Task),
        task: &Task,
        config: &ResolvedConfig,
        explicit_tags: bool,
    ) -> LoTaRResult<()> {
        let canonical = TaskId::parse(id).map_or_else(|_| id.to_string(), |parsed| parsed.canonical());
        let hooks = crate::hooks::get();
        let Some(check) = hooks.prepare_update_check(storage, &canonical, false) else {
            return Ok(());
        };
        let mut saved = task.clone();
        if hooks.work_lease(&storage.root_path, &canonical).is_some_and(|holder| !hooks.caller_holds_lease(&holder, &canonical)) {
            saved.status.clone_from(&effective_existing.status);
            saved.assignee.clone_from(&effective_existing.assignee);
            if Self::tasks_effectively_equal(effective_existing, &saved, config, explicit_tags) {
                return Ok(());
            }
        }
        let refusal = || Self::check_refusal(storage, Some(check.as_ref()), &canonical, Some(existing), &saved, config);
        match refusal() {
            Err(_) if check.ask_git(storage) => refusal(),
            result => result,
        }
    }

    /// Refuse an assignee, a reporter or an added tag the project doesn't take.
    fn check_people_and_tags(
        tasks_root: &Path,
        project: &str,
        config: &ResolvedConfig,
        existing: &Task,
        patch: &TaskUpdate,
        context: &TaskUpdateContext,
    ) -> LoTaRResult<()> {
        if !context.any_person {
            validation::PersonCheck {
                config,
                tasks_dir: Some(tasks_root),
                project: Some(project),
                on_ticket: [existing.assignee.as_deref(), existing.reporter.as_deref()],
            }
            .check_both(patch.assignee.as_deref(), patch.reporter.as_deref())?;
        }
        if let Some(tags) = patch.tags.as_deref().filter(|_| !context.any_tag) {
            // A task stored without tags shows the default ones (see `ensure_task_defaults`), so a client sends them back.
            let held = if existing.tags.is_empty() { &config.default_tags } else { &existing.tags };
            validation::check_added_tags(tags, held, config)?;
        }
        Ok(())
    }

    /// `patch` applied to a copy of `existing` (with `answer_comment` added),
    /// and the history changes it makes; its sprints apart.
    fn apply_fields(
        storage: &Storage,
        derived: &str,
        config: &ResolvedConfig,
        existing: &Task,
        patch: TaskUpdate,
        parsed: ParsedFields,
        answer_comment: Option<crate::types::TaskComment>,
    ) -> LoTaRResult<AppliedFields> {
        let explicit_reporter = patch.reporter.is_some();
        // A caller that sets the assignee in the same patch decides it; the
        // status auto-assign must not record a phantom intermediate
        // assignment first (DEV-287).
        let explicit_assignee = patch.assignee.is_some();
        let mut t = existing.clone();
        if let Some(comment) = answer_comment {
            t.comments.push(comment);
        }
        let mut changes: Vec<TaskChange> = Vec::new();

        if let Some(v) = patch.title.map(crate::storage::task::single_line_title) {
            if v.trim().is_empty() {
                return Err(LoTaRError::ValidationError("Title cannot be empty.".to_string()));
            }
            let previous = t.title.clone();
            if previous != v {
                record_change(&mut changes, "title", Some(previous), Some(v.clone()));
                t.title = v;
            }
        }
        if let Some(v) = parsed.status {
            let old_status = t.status.clone();
            let new_status = v;
            // Another spelling of the stored status changes nothing: the
            // file keeps its own (DEV-2388).
            if !crate::types::enum_token_eq(old_status.as_str(), new_status.as_str()) {
                record_change(&mut changes, "status", Some(old_status.to_string()), Some(new_status.to_string()));
                t.status = new_status.clone();
            }
            let auto = config.auto_assign_on_status;
            // DEV-102: only a genuine EFFECTIVE status transition
            // auto-assigns. A legacy absent status compares as its
            // DTO-projection default and spelling-only differences
            // (todo vs Todo) are not transitions, so a no-op status
            // patch cannot gain an assignee as a side effect.
            let effective_old_status =
                if old_status.is_empty() { config.effective_default_status().unwrap_or_else(|| old_status.clone()) } else { old_status.clone() };
            let effective_transition = !crate::types::enum_token_eq(effective_old_status.as_str(), new_status.as_str());
            let is_first_change = effective_transition && t.assignee.is_none();
            if auto
                && is_first_change
                && !explicit_assignee
                && let Some(me) = resolve_current_user_for_project(Some(&storage.root_path), Some(derived))
            {
                let previous_assignee = t.assignee.clone();
                if previous_assignee.as_deref() != Some(me.as_str()) {
                    record_change(&mut changes, "assignee", previous_assignee, Some(me.clone()));
                }
                t.assignee = Some(me);
            }
        }
        // As with the status, another spelling changes nothing (DEV-2397).
        if let Some(v) = parsed.priority {
            let previous = t.priority.clone();
            if !crate::types::enum_token_eq(previous.as_str(), v.as_str()) {
                record_change(&mut changes, "priority", Some(previous.to_string()), Some(v.to_string()));
                t.priority = v;
            }
        }
        if let Some(v) = parsed.task_type {
            let previous = t.task_type.clone();
            if !crate::types::enum_token_eq(previous.as_str(), v.as_str()) {
                record_change(&mut changes, "task_type", Some(previous.to_string()), Some(v.to_string()));
                t.task_type = v;
            }
        }
        if let Some(v) = patch.reporter {
            let trimmed = v.trim();
            let new_value = if trimmed.is_empty() {
                None
            } else {
                resolve_me_alias_for_project(trimmed, Some(&storage.root_path), Some(derived))
                    .map(|resolved| crate::utils::member::normalize_member_value(&resolved, |name| config.is_agent(name)))
            };
            let previous = t.reporter.clone();
            if previous != new_value {
                record_change(&mut changes, "reporter", previous, new_value.clone());
                t.reporter = new_value;
            }
        }
        if let Some(v) = patch.assignee {
            let trimmed = v.trim();
            let new_value = if trimmed.is_empty() {
                None
            } else {
                resolve_me_alias_for_project(trimmed, Some(&storage.root_path), Some(derived))
                    .map(|resolved| crate::utils::member::normalize_member_value(&resolved, |name| config.is_agent(name)))
            };
            let previous = t.assignee.clone();
            if previous != new_value {
                record_change(&mut changes, "assignee", previous, new_value.clone());
                t.assignee = new_value;
            }
        }
        if let Some(new_value) = parsed.due_date {
            let previous = t.due_date.clone();
            if previous != new_value {
                record_change(&mut changes, "due_date", previous, new_value.clone());
                t.due_date = new_value;
            }
        }
        if let Some(new_value) = parsed.effort {
            let previous = t.effort.clone();
            if previous != new_value {
                record_change(&mut changes, "effort", previous, new_value.clone());
                t.effort = new_value;
            }
        }
        if let Some(v) = patch.description {
            let new_value = if v.is_empty() { None } else { Some(v.clone()) };
            let previous = t.description.clone();
            if previous != new_value {
                let change = super::history_compaction::description_change(previous.as_deref(), new_value.as_deref());
                record_change(&mut changes, &change.field, change.old, change.new);
                t.description = new_value;
            }
        }
        if let Some(v) = patch.acceptance_criteria {
            let new_criteria: Vec<String> = v.into_iter().map(|item| item.trim().to_string()).filter(|item| !item.is_empty()).collect();
            let previous = t.acceptance_criteria.clone();
            if previous != new_criteria {
                record_change(&mut changes, "acceptance_criteria", Some(previous.join("\n")), Some(new_criteria.join("\n")));
                t.acceptance_criteria = new_criteria;
            }
        }
        let explicit_tags = patch.tags.is_some();
        if let Some(v) = patch.tags {
            let new_tags = normalize_tags(v);
            let previous = t.tags.clone();
            if previous != new_tags {
                record_change(&mut changes, "tags", Some(previous.join(", ")), Some(new_tags.join(", ")));
                t.tags = new_tags;
            }
        }
        if let Some(v) = patch.relationships
            && t.relationships != v
        {
            if let Some(change) = super::relationship_history::change(&t.relationships, &v) {
                record_change(&mut changes, &change.field, change.old, change.new);
            }
            t.relationships = v;
        }
        if let Some(v) = parsed.custom_fields
            && t.custom_fields != v
        {
            changes.extend(super::custom_field_history::changes(&t.custom_fields, &v));
            t.custom_fields = v;
        }

        if let Some(ids) = patch.releases {
            let new_releases = Self::normalize_sprint_ids(&ids);
            if new_releases != t.releases {
                crate::services::release_service::ReleaseService::ensure_exist(&storage.root_path, &new_releases)?;
                let shown = crate::services::release_service::history_value;
                record_change(&mut changes, "releases", shown(&t.releases), shown(&new_releases));
                t.releases = new_releases;
            }
        }
        Ok(AppliedFields { task: t, changes, explicit_reporter, explicit_assignee, explicit_tags })
    }

    /// After a committed update: link the mentions, emit the API event, run
    /// automation and the hooks (DEV-385, DEV-1061); the updated DTO, and the
    /// queued job the update took off the ticket (DEV-1648). `previous_order`
    /// is the ticket's place in each of its sprints before an update that
    /// changed them: the sprint files already hold the new ones (DEV-2147).
    fn after_update(
        storage: &mut Storage,
        context: &TaskUpdateContext,
        canonical: &str,
        derived: &str,
        (existing, previous_order, t): (Task, Option<BTreeMap<u32, u32>>, Task),
        config: &ResolvedConfig,
        fields_changed: bool,
    ) -> (TaskDTO, Option<crate::hooks::DroppedWork>) {
        // First of all, so an assignment the rules make now gets its own job.
        let assignee_changed = existing.assignee != t.assignee;
        let dropped = (assignee_changed || existing.status != t.status)
            .then(|| crate::hooks::get().drop_waiting_work(storage.root_path.as_path(), canonical, assignee_changed))
            .flatten();
        let linked = Self::link_mentions(storage, canonical, t.description.as_deref(), existing.description.as_deref());
        let sprint_lookup = Self::load_sprint_lookup(storage);
        let now = Timestamp::now();
        let mut previous_dto = Self::to_dto(canonical, existing, Some(&sprint_lookup), config, now);
        if let Some(order) = previous_order {
            previous_dto = previous_dto.with_sprint_order(order);
        }
        let mut dto = Self::to_dto(canonical, t, Some(&sprint_lookup), config, now);
        if linked || dropped.is_some() {
            dto = Self::get(storage, canonical, Some(derived)).unwrap_or(dto);
        } else {
            crate::services::epic::attach_progress(storage, [&mut dto]);
        }

        // The rules below compare links as they are stored.
        let shown = Self::with_current_links(storage, dto.clone());
        if context.emit_api_event {
            let actor = resolve_current_user_for_project(Some(storage.root_path.as_path()), Some(derived));
            crate::api_events::emit_task_updated(&shown, actor.as_deref());
        }

        if context.run_automation && (context.question_answer.is_none() || fields_changed) {
            crate::hooks::get().task_saved(storage, Some(&previous_dto), &dto, config, context.keep_assignee);
        }

        if previous_dto.status != dto.status {
            crate::hooks::get().status_changed(storage.root_path.as_path(), canonical);
        }
        // Every close, automation's own included, can unblock dependents (DEV-385).
        crate::hooks::get().dependents_unblocked(storage, &previous_dto, &dto);
        // The last child to finish closes its Epic (DEV-1061).
        crate::services::epic::close_finished_parents(storage, &previous_dto, &dto);

        (shown, dropped)
    }

    /// DEV-102 effective-equality between the projected existing state and
    /// the update candidate for no-op detection. Compares the patchable
    /// surface (plus fields the defaults pipeline touches) using the same
    /// normalizations the update contract applies: canonical enum tokens,
    /// assignment-aware members (config-registered agent directives stay
    /// distinct from bare human spellings), canonical effort,
    /// empty-as-absent scalars, trimmed acceptance criteria, and trimmed
    /// tags; dropping a repeated tag is a real change (DEV-1759). Ordered
    /// collections keep their order — a reordering is a real change, never
    /// sorted away. `tags_relevant` is false when the patch
    /// did not touch tags, so the configured default-tag fill cannot turn
    /// a no-op into a repair. Untouched structured data (comments,
    /// references, custom fields, user extensions, lifecycle state,
    /// history) must match exactly so the guard can never mask real data
    /// differences.
    fn tasks_effectively_equal(a: &Task, b: &Task, config: &ResolvedConfig, tags_relevant: bool) -> bool {
        a.title == b.title
            && crate::types::enum_token_eq(a.status.as_str(), b.status.as_str())
            && crate::types::enum_token_eq(a.priority.as_str(), b.priority.as_str())
            && crate::types::enum_token_eq(a.task_type.as_str(), b.task_type.as_str())
            && Self::member_opt_effectively_equal(&a.reporter, &b.reporter, config)
            && Self::member_opt_effectively_equal(&a.assignee, &b.assignee, config)
            && Self::optional_scalar_effectively_equal(&a.due_date, &b.due_date)
            && Self::effort_effectively_equal(&a.effort, &b.effort)
            && Self::description_effectively_equal(&a.description, &b.description)
            && Self::criteria_effectively_equal(&a.acceptance_criteria, &b.acceptance_criteria)
            && (!tags_relevant || a.tags.iter().map(|tag| tag.trim()).filter(|tag| !tag.is_empty()).eq(b.tags.iter().map(String::as_str)))
            && a.relationships == b.relationships
            && a.custom_fields == b.custom_fields
            && a.releases == b.releases
            && a.comments == b.comments
            && a.references == b.references
            && a.subtitle == b.subtitle
            && a.deleted_at == b.deleted_at
            && a.history == b.history
            && a.extra_fields == b.extra_fields
    }

    /// Member equality under the assignment-aware comparison: case- and
    /// `@`-insensitive for humans, but config-registered agent directives
    /// ("@copilot") and their bare spelling ("copilot") stay DISTINCT, so
    /// agent/human reassignment is never suppressed as a no-op.
    /// Whitespace-only values count as absent.
    fn member_opt_effectively_equal(a: &Option<String>, b: &Option<String>, config: &ResolvedConfig) -> bool {
        let is_agent = |name: &str| config.is_agent(name);
        let norm = |value: &Option<String>| {
            value.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(|v| crate::utils::member::member_for_assignment_comparison(v, is_agent))
        };
        match (norm(a), norm(b)) {
            (Some(a), Some(b)) => a == b,
            (None, None) => true,
            _ => false,
        }
    }

    /// Due-date-style scalar equality where whitespace-only and absent are
    /// equivalent (the update contract stores clears as `None`).
    fn optional_scalar_effectively_equal(a: &Option<String>, b: &Option<String>) -> bool {
        fn norm(value: &Option<String>) -> Option<&str> {
            value.as_deref().map(str::trim).filter(|v| !v.is_empty())
        }
        norm(a) == norm(b)
    }

    /// Description equality keeps every non-empty difference — leading
    /// code-block indentation and trailing newlines included — because the
    /// setter stores the value verbatim and Markdown layout is content.
    /// Only an exact empty string and absence are equivalent (the empty
    /// clear).
    fn description_effectively_equal(a: &Option<String>, b: &Option<String>) -> bool {
        fn norm(value: &Option<String>) -> Option<&str> {
            value.as_deref().filter(|v| !v.is_empty())
        }
        norm(a) == norm(b)
    }

    /// Effort equality in the canonical form the update contract applies;
    /// unparseable legacy values compare by their trimmed text.
    fn effort_effectively_equal(a: &Option<String>, b: &Option<String>) -> bool {
        match (a.as_deref(), b.as_deref()) {
            (Some(a), Some(b)) => Self::canonical_effort(a) == Self::canonical_effort(b),
            (None, None) => true,
            _ => false,
        }
    }

    fn canonical_effort(value: &str) -> String {
        crate::utils::effort::parse_effort(value).map(|parsed| parsed.canonical).unwrap_or_else(|_| value.trim().to_string())
    }

    /// Acceptance-criteria equality after the update contract's trim and
    /// empty-item filtering, preserving order.
    fn criteria_effectively_equal(a: &[String], b: &[String]) -> bool {
        let norm = |values: &[String]| -> Vec<String> { values.iter().map(|item| item.trim().to_string()).filter(|item| !item.is_empty()).collect() };
        norm(a) == norm(b)
    }

    fn enforce_review_owner_transition(
        storage: &Storage,
        project: &str,
        id: &str,
        existing: &Task,
        parsed_status: Option<&TaskStatus>,
        patch_assignee: Option<&str>,
        config: &ResolvedConfig,
    ) -> LoTaRResult<()> {
        if !matches_review_state(&existing.status) {
            return Ok(());
        }

        let status_changed = parsed_status.is_some_and(|next| !crate::types::enum_token_eq(next.as_str(), existing.status.as_str()));
        // Assignment-aware identity (DEV-102): switching between a
        // registered agent directive ("@copilot") and the bare human
        // spelling ("copilot") is a real assignee change and must be
        // authorized by the reporter or a configured project reviewer.
        let is_agent = |name: &str| config.is_agent(name);
        let assignee_changed = patch_assignee.is_some_and(|next| {
            let trimmed = next.trim();
            let next_value = if trimmed.is_empty() { None } else { resolve_me_alias_for_project(trimmed, Some(&storage.root_path), Some(project)) };
            match (&existing.assignee, &next_value) {
                (Some(a), Some(b)) => {
                    crate::utils::member::member_for_assignment_comparison(a, is_agent) != crate::utils::member::member_for_assignment_comparison(b, is_agent)
                }
                (None, None) => false,
                _ => true,
            }
        });

        if !status_changed && !assignee_changed {
            return Ok(());
        }

        let actor = resolve_current_user_for_project(Some(storage.root_path.as_path()), Some(project));
        let reporter = existing.reporter.as_deref();
        let is_reporter = actor.as_deref().zip(reporter).is_some_and(|(current, reporter)| current.eq_ignore_ascii_case(reporter));
        // Only literal identities delegate authority, even for hand-edited files.
        let reviewers: Vec<&str> =
            config.review_reviewers.iter().map(|name| name.trim()).filter(|name| !name.is_empty() && !name.starts_with('@') && *name != "*").collect();
        let is_reviewer = actor.as_deref().is_some_and(|current| reviewers.iter().any(|reviewer| current.trim().eq_ignore_ascii_case(reviewer)));

        if is_reporter || is_reviewer {
            return Ok(());
        }

        let authority = match reporter {
            Some(reporter) if reviewers.is_empty() => format!("Only reporter '{}'", reporter),
            Some(reporter) => format!("Only reporter '{}' or configured reviewers [{}]", reporter, reviewers.join(", ")),
            None if reviewers.is_empty() => {
                return Err(LoTaRError::ValidationError(format!(
                    "Ticket '{}' is awaiting review, but it has no reporter to authorize review transitions. Configure review.reviewers for project '{}' to delegate review resolution.",
                    id, project
                )));
            }
            None => format!("Only configured reviewers [{}] (this ticket has no reporter)", reviewers.join(", ")),
        };
        Err(LoTaRError::ValidationError(format!(
            "Ticket '{}' is awaiting review. {} can change status or assignee until review is resolved. Configure review.reviewers for project '{}' to delegate review resolution.",
            id, authority, project
        )))
    }

    /// Legacy deletion entry point for existing callers: SOFT by default
    /// (DEV-92). Returns whether the task is in the deleted state after the
    /// call; a missing task maps to `Ok(false)` exactly like the previous
    /// physical deletion contract, while cross-project/cross-root refusals
    /// stay errors. Callers that need warnings, hard deletion, or explicit
    /// not-found errors use [`Self::delete_with_options`].
    pub fn delete(storage: &mut Storage, id: &str, project: Option<&str>) -> LoTaRResult<bool> {
        match Self::delete_with_options(storage, id, project, false) {
            Ok(outcome) => Ok(outcome.deleted),
            Err(LoTaRError::TaskNotFound(_)) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Shared preflight for every deletion surface: canonical identity,
    /// project isolation, cross-root refusal, and existence (including
    /// tombstones, which can be deleted again or hard-deleted).
    fn ensure_deletable(storage: &Storage, id: &str, project: Option<&str>) -> LoTaRResult<(String, String)> {
        let parsed = TaskId::parse(id).map_err(|err| LoTaRError::InvalidTaskId(format!("{id}: {err}")))?;
        if let Some(explicit) = project
            && !Self::names_project_of(storage, explicit, &parsed)
        {
            return Err(LoTaRError::ValidationError(format!(
                "Task ID '{id}' belongs to project '{}', not '{explicit}'; refusing to cross projects",
                parsed.project
            )));
        }
        // An old ID of a moved task acts on the task it became (DEV-183).
        let (current, _) = Self::follow_moves(storage, id, None)?;
        let parsed = TaskId::parse(&current).map_err(|err| LoTaRError::InvalidTaskId(format!("{current}: {err}")))?;
        let derived = parsed.project.clone();
        let canonical = parsed.canonical();
        match storage.resolve_task_location(&canonical) {
            Ok(location) if !location.is_in_root(&storage.root_path) => Err(LoTaRError::ValidationError(format!(
                "Task '{}' is stored in workspace tasks root {} and cannot be modified from {}; run the command inside that workspace",
                location.full_id(),
                location.root.display(),
                storage.root_path.display()
            ))),
            Ok(_) => Ok((canonical, derived)),
            Err(TaskLookupError::NotFound(_)) => Err(LoTaRError::TaskNotFound(canonical.clone())),
            Err(err) => Err(LoTaRError::ValidationError(err.to_string())),
        }
    }

    /// Read-only deletion preview (DEV-92): validates exactly like
    /// [`Self::delete_with_options`] but mutates nothing. Returns
    /// `{deleted: false, hard, warnings}` where `warnings` is populated for
    /// hard previews (retained attachment blobs with stored paths and
    /// incoming relationships with canonical dependent IDs) and empty for
    /// soft previews.
    pub fn preview_delete(storage: &Storage, id: &str, project: Option<&str>, hard: bool) -> LoTaRResult<TaskDeleteResponse> {
        let (canonical, derived) = Self::ensure_deletable(storage, id, project)?;
        let warnings = if hard {
            let task = storage.get(&canonical, &derived).ok_or_else(|| LoTaRError::TaskNotFound(canonical.clone()))?;
            Self::hard_delete_warnings(storage, &canonical, &task)
        } else {
            Vec::new()
        };
        Ok(TaskDeleteResponse { deleted: false, hard, warnings })
    }

    /// Delete a task (DEV-92). Soft deletion (default) writes an in-place
    /// `deleted_at` tombstone and appends a `deleted` history entry while
    /// leaving `modified` unchanged; a repeated soft deletion of an already
    /// deleted task is a no-op that keeps reporting `deleted: true`. Hard
    /// deletion physically removes the task file (`Storage::delete` stays
    /// physical for rollback paths), preserves attachment blobs, and returns
    /// warnings describing retained blobs and incoming relationships
    /// detected across stored tasks (including other tombstones).
    pub fn delete_with_options(storage: &mut Storage, id: &str, project: Option<&str>, hard: bool) -> LoTaRResult<TaskDeleteResponse> {
        Self::delete_with_receipt(storage, id, project, hard).map(|(response, _)| response)
    }

    /// [`Self::delete_with_options`] with a change receipt (DEV-102):
    /// returns the unchanged public response plus whether THIS call
    /// genuinely changed persisted state. A repeated soft deletion of an
    /// already-deleted task keeps reporting `deleted: true` (state-after
    /// semantics) with `changed == false`, taken from the locked mutation
    /// closure itself, so routes can gate `task_deleted` SSE on it. Hard
    /// deletions either remove the file (`changed == true`) or fail with
    /// the existing missing-task error; `modified` stays untouched and
    /// tombstones stay read-only exactly as before.
    pub fn delete_with_receipt(storage: &mut Storage, id: &str, project: Option<&str>, hard: bool) -> LoTaRResult<(TaskDeleteResponse, bool)> {
        let (canonical, derived) = Self::ensure_deletable(storage, id, project)?;

        if hard {
            let task = storage.get(&canonical, &derived).ok_or_else(|| LoTaRError::TaskNotFound(canonical.clone()))?;
            let mut warnings = Self::hard_delete_warnings(storage, &canonical, &task);
            Self::refuse_if_busy(storage, &derived)?;
            Self::fire_deleted(storage, &canonical, &derived);
            let removed = storage.delete(&canonical, &derived).map_err(|err| Self::after_rules("deleted", err))?;
            if !removed {
                return Err(LoTaRError::TaskNotFound(canonical.clone()));
            }
            // DEV-270: a later task can take this number again; it must not
            // inherit the deleted task's sprint plans.
            match crate::services::sprint_service::SprintService::remove_task_memberships(storage, &canonical) {
                Ok(sprints) if !sprints.is_empty() => {
                    let list = sprints.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(", ");
                    warnings.push(format!("removed from sprint(s) {list}"));
                }
                Ok(_) => {}
                Err(err) => warnings.push(format!("could not remove the task from its sprints ({err}); edit the sprint files by hand")),
            }
            if let Ok(parsed) = TaskId::parse(&canonical)
                && crate::storage::operations::StorageOperations::get_current_id(&storage.root_path.join(&parsed.project)) < parsed.number
            {
                warnings.push(format!(
                    "{canonical} was the highest number in {}; the next new task there gets this ID again (soft delete keeps it reserved)",
                    parsed.project
                ));
            }
            return Ok((TaskDeleteResponse { deleted: true, hard: true, warnings }, true));
        }

        Self::refuse_if_busy(storage, &derived)?;
        Self::fire_deleted(storage, &canonical, &derived);
        // Soft delete: locked read-modify-write over the freshest state so a
        // concurrent edit can never be lost, and a tombstone never overwrites
        // a concurrent restore. `modified` is deliberately untouched.
        let root_path = storage.root_path.clone();
        let outcome = storage.mutate_task(&canonical, move |task| {
            if task.deleted_at.is_some() {
                // Idempotent no-op: no write, no extra history entry.
                return Ok(false);
            }
            let now = time::now_rfc3339();
            task.history.push(TaskChangeLogEntry {
                extra: Default::default(),
                at: now.clone(),
                actor: resolve_current_user_for_project(Some(root_path.as_path()), Some(&derived)),
                changes: vec![TaskChange { field: "deleted".into(), old: None, new: Some(now.clone()) }],
            });
            task.deleted_at = Some(now);
            Ok(true)
        });
        let outcome = outcome.map_err(|err| Self::after_rules("deleted", err))?;

        Ok((TaskDeleteResponse { deleted: true, hard: false, warnings: Vec::new() }, outcome.changed))
    }

    /// Refuse a busy project before the rules of a deletion or archiving run,
    /// so a command that sends the request again doesn't run them twice (DEV-1614).
    fn refuse_if_busy(storage: &Storage, project: &str) -> LoTaRResult<()> {
        drop(crate::storage::safety::acquire_storage_lock(&storage.root_path.join(project), "task")?);
        Ok(())
    }

    /// A lock that turned busy while the rules ran: the refusal no longer
    /// means that nothing happened, so it must not read as one to send again.
    fn after_rules(event: &str, err: LoTaRError) -> LoTaRError {
        match err {
            LoTaRError::IoError(io) if io.kind() == std::io::ErrorKind::WouldBlock => {
                LoTaRError::IoError(std::io::Error::new(io.kind(), format!("The `{event}` rules ran, but the task was not changed: {io}")))
            }
            err => err,
        }
    }

    /// Fire `deleted` rules on a ticket that isn't deleted yet, while its
    /// file can still be written (DEV-1038).
    fn fire_deleted(storage: &mut Storage, canonical: &str, project: &str) {
        let Some(task) = storage.get(canonical, project).filter(|task| task.deleted_at.is_none()) else {
            return;
        };
        let dto = Self::dto_from_task(storage, canonical, task);
        crate::hooks::fire_task_event(storage, crate::hooks::TaskEvent::Deleted, &dto, None, &[]);
    }

    /// Warnings for a hard deletion: every managed attachment blob that
    /// stays behind (with its stored path) and every stored task — active,
    /// tombstoned or archived — whose relationships point at the deleted
    /// task. Nothing is cleaned up; the caller merely reports the hazards.
    fn hard_delete_warnings(storage: &Storage, canonical: &str, task: &Task) -> Vec<String> {
        let moves = crate::storage::moves::MoveResolver::new(&storage.root_path);
        let current = &|raw: &str| moves.current(raw);
        let mut warnings = Vec::new();
        // DEV-183: old IDs redirect here through their stubs; without this
        // file they lead nowhere.
        if !task.moved_from.is_empty() {
            warnings.push(format!("old ID(s) {} redirect to this task and will no longer resolve", task.moved_from.join(", ")));
        }

        let parsed = TaskId::parse(canonical).ok();
        let config_root = match storage.resolve_task_location(canonical) {
            Ok(location) => location.root.clone(),
            Err(_) => storage.root_path.clone(),
        };
        let attachments_root = parsed.as_ref().and_then(|parsed| {
            let config = Self::resolve_config_for_project(config_root.as_path(), &parsed.project);
            AttachmentService::compute_attachments_root(&config_root, &config).ok()
        });

        let mut seen_blobs = std::collections::BTreeSet::new();
        for name in task.references.iter().filter_map(|r| r.attachment.clone()) {
            if !seen_blobs.insert(name.clone()) {
                continue;
            }
            let location = match &attachments_root {
                Some(root) => root.join(&name).display().to_string(),
                None => name.clone(),
            };
            warnings.push(format!("retained attachment '{name}' ({location}); blob preserved, no cleanup performed"));
        }

        let incoming = crate::storage::TaskFilter { deletion: DeletionFilter::All, archived: crate::storage::layout::ArchiveFilter::All, ..Default::default() };
        for (id, other) in storage.search_shared(&incoming) {
            let mut fields: Vec<&str> = Vec::new();
            let rel = &other.relationships;
            if rel.depends_on.iter().any(|v| entry_matches_task(current, v, canonical)) {
                fields.push("depends_on");
            }
            if rel.blocks.iter().any(|v| entry_matches_task(current, v, canonical)) {
                fields.push("blocks");
            }
            if rel.related.iter().any(|v| entry_matches_task(current, v, canonical)) {
                fields.push("related");
            }
            if rel.parent.as_deref().is_some_and(|v| entry_matches_task(current, v, canonical)) {
                fields.push("parent");
            }
            if rel.children.iter().any(|v| entry_matches_task(current, v, canonical)) {
                fields.push("children");
            }
            if rel.fixes.iter().any(|v| entry_matches_task(current, v, canonical)) {
                fields.push("fixes");
            }
            if rel.duplicate_of.as_deref().is_some_and(|v| entry_matches_task(current, v, canonical)) {
                fields.push("duplicate_of");
            }
            if fields.is_empty() {
                continue;
            }
            let dependent = TaskId::parse(&id).map(|parsed| parsed.canonical()).unwrap_or(id);
            warnings.push(format!("task '{dependent}' references the deleted task via {}; left unchanged", fields.join(", ")));
        }

        warnings
    }

    /// Restore a soft-deleted task (DEV-92): clears `deleted_at` and appends
    /// a `restored` history entry while leaving `modified` unchanged. The
    /// stored status/priority/type are validated against the project's
    /// CURRENT config (fail closed, no status mutation). Restoring an
    /// active task is a no-op that returns the current DTO without history.
    pub fn restore(storage: &mut Storage, id: &str, project: Option<&str>) -> LoTaRResult<TaskDTO> {
        Self::restore_with_receipt(storage, id, project).map(|receipt| receipt.dto)
    }

    /// [`Self::restore`] with a change receipt (DEV-102): the locked
    /// mutation closure's own `changed` flag distinguishes a genuine
    /// tombstone restore from the idempotent active-task no-op, so routes
    /// can gate `task_updated` SSE on it. `modified` stays untouched,
    /// stored enums are still validated against the current config, and
    /// the response body contract is unchanged.
    pub fn restore_with_receipt(storage: &mut Storage, id: &str, project: Option<&str>) -> LoTaRResult<TaskUpdateReceipt> {
        let (canonical, derived) = Self::ensure_deletable(storage, id, project)?;
        Self::ensure_instance_config(storage)?;

        let config = Self::restore_config(storage.root_path.as_path(), &derived)?;
        let root_path = storage.root_path.clone();
        let canonical_guard = canonical.clone();
        let outcome = storage.mutate_task(&canonical, move |task| {
            let Some(deleted_at) = task.deleted_at.clone() else {
                // Active task: idempotent no-op, no history entry.
                return Ok(false);
            };

            // Validate the stored fields against the CURRENT config before
            // clearing the tombstone; a config change that invalidated the
            // stored values blocks the restore without any mutation.
            Self::validate_stored_enums(task, &config, &canonical_guard, "restore")?;

            let now = time::now_rfc3339();
            task.history.push(TaskChangeLogEntry {
                extra: Default::default(),
                at: now.clone(),
                actor: resolve_current_user_for_project(Some(root_path.as_path()), Some(&derived)),
                changes: vec![TaskChange { field: "restored".into(), old: Some(deleted_at), new: None }],
            });
            task.deleted_at = None;
            Ok(true)
        })?;

        let mut dto = Self::dto_from_task(storage, &canonical, outcome.after);
        if outcome.changed {
            crate::hooks::fire_task_event(storage, crate::hooks::TaskEvent::Restored, &dto, None, &[]);
            // The rules may have changed the ticket.
            dto = Self::get(storage, &canonical, None).unwrap_or(dto);
        }
        Ok(TaskUpdateReceipt { dto: Self::with_current_links(storage, dto), changed: outcome.changed, deferred: None, dropped_job: None })
    }

    /// The task that archiving or unarchiving `id` moves, with its current ID
    /// and project; changes nothing. A file that can't be read is refused:
    /// moved, it could get no history entry and not be brought back (DEV-2033).
    pub fn read_for_archive(storage: &Storage, id: &str, project: Option<&str>) -> LoTaRResult<(String, String, Task)> {
        let (canonical, derived) = Self::ensure_deletable(storage, id, project)?;
        if let Some(task) = storage.get(&canonical, &derived) {
            return Ok((canonical, derived, task));
        }
        Err(match storage.resolve_task_location(&canonical) {
            Ok(location) => LoTaRError::ValidationError(format!("Task '{canonical}' can't be read from {}; repair the file first", location.file.display())),
            Err(_) => LoTaRError::TaskNotFound(canonical),
        })
    }

    /// Archive a task, or bring it back (`archive == false`), DEV-4: the file
    /// moves into or out of `<project>/@archive/` and an `archived` or
    /// `unarchived` history entry is appended. Status, links and `modified`
    /// stay as they are. Works for soft-deleted tasks too. Bringing a task
    /// back validates its stored values against the current config, like
    /// [`Self::restore`]. Already in the requested place: no-op, unchanged.
    /// Refuses an unreadable file before anything changes.
    pub fn archive_with_receipt(storage: &mut Storage, id: &str, project: Option<&str>, archive: bool) -> LoTaRResult<TaskUpdateReceipt> {
        let (canonical, derived, stored) = Self::read_for_archive(storage, id, project)?;
        Self::ensure_instance_config(storage)?;
        if !archive {
            let config = Self::restore_config(storage.root_path.as_path(), &derived)?;
            if stored.archived {
                Self::validate_stored_enums(&stored, &config, &canonical, "unarchive")?;
            }
        }

        // `archived` rules run while the file is still writable (DEV-1038).
        let mut rules_ran = false;
        if archive && !crate::hooks::task_events_paused() && !stored.archived {
            Self::refuse_if_busy(storage, &derived)?;
            let dto = Self::dto_from_task(storage, &canonical, stored);
            crate::hooks::fire_task_event(storage, crate::hooks::TaskEvent::Archived, &dto, None, &[]);
            rules_ran = true;
        }
        let moved = StorageOperations::move_archive(storage.root_path.as_path(), &canonical, archive)
            .map_err(|err| if rules_ran { Self::after_rules("archived", err) } else { err })?;
        let changed = moved.is_some();
        let task = if changed {
            // The history entry lands in the moved file, archived or not.
            let _writable = crate::storage::operations::allow_archived_writes(true);
            let root_path = storage.root_path.clone();
            let field = if archive { "archived" } else { "unarchived" };
            storage
                .mutate_task(&canonical, move |task| {
                    task.history.push(TaskChangeLogEntry {
                        extra: Default::default(),
                        at: time::now_rfc3339(),
                        actor: resolve_current_user_for_project(Some(root_path.as_path()), Some(&derived)),
                        changes: vec![TaskChange { field: field.into(), old: None, new: None }],
                    });
                    Ok(true)
                })
                .map_err(|err| LoTaRError::Message(format!("{canonical} was moved, but its history entry was not written: {err}")))?
                .after
        } else {
            storage.get(&canonical, &derived).ok_or_else(|| LoTaRError::TaskNotFound(canonical.clone()))?
        };
        let mut task = task;
        task.archived = archive;
        let mut dto = Self::dto_from_task(storage, &canonical, task);
        if changed && !archive {
            crate::hooks::fire_task_event(storage, crate::hooks::TaskEvent::Unarchived, &dto, None, &[]);
            // The rules may have changed the ticket.
            dto = Self::get(storage, &canonical, None).unwrap_or(dto);
        }
        Ok(TaskUpdateReceipt { dto: Self::with_current_links(storage, dto), changed, deferred: None, dropped_job: None })
    }

    /// Restoration and its preview must not silently skip unreadable layers.
    pub fn restore_config(root: &Path, project: &str) -> LoTaRResult<ResolvedConfig> {
        use crate::config::{persistence, types::ConfigError};
        let validate_layer = |result: Result<(), ConfigError>| match result {
            Ok(()) | Err(ConfigError::FileNotFound(_)) => Ok(()),
            Err(error) => Err(LoTaRError::ValidationError(format!("cannot restore: invalid current configuration: {error}"))),
        };
        validate_layer(persistence::load_global_config(Some(root)).map(|_| ()))?;
        validate_layer(persistence::load_project_config_from_dir(project, root).map(|_| ()))?;
        if persistence::home_config_honored() {
            validate_layer(persistence::load_home_config().map(|_| ()))?;
        }
        crate::config::resolution::config_for_project(root, Some(project))
            .map_err(|error| LoTaRError::ValidationError(format!("cannot restore: invalid current configuration: {error}")))
    }

    /// Enum validation of already-stored values against a resolved config:
    /// canonicalizes nothing and mutates nothing, it only fails closed with
    /// a field-specific message.
    fn validate_stored_enums(task: &Task, config: &ResolvedConfig, id: &str, action: &str) -> LoTaRResult<()> {
        if !task.status.is_empty() {
            validation::parse_status(task.status.as_str(), config)
                .map_err(|err| LoTaRError::ValidationError(format!("cannot {action} '{id}': stored status is invalid under the current config: {err}")))?;
        }
        if !task.priority.is_empty() {
            validation::parse_priority(task.priority.as_str(), config)
                .map_err(|err| LoTaRError::ValidationError(format!("cannot {action} '{id}': stored priority is invalid under the current config: {err}")))?;
        }
        if !task.task_type.is_empty() {
            validation::parse_task_type(task.task_type.as_str(), config)
                .map_err(|err| LoTaRError::ValidationError(format!("cannot {action} '{id}': stored task type is invalid under the current config: {err}")))?;
        }
        Ok(())
    }

    /// Lookup suggestions are always relevance-ranked; ordinary task lists
    /// only when `sort_by=relevance` is requested.
    pub fn suggest(storage: &Storage, query: &str, project: Option<String>, limit: usize) -> Vec<(String, ListedTask)> {
        let filter = TaskListFilter { project, ..Default::default() };
        Self::rank_suggestions(Self::list_shared(storage, &filter), query, limit)
    }

    pub fn rank_suggestions(tasks: impl IntoIterator<Item = (String, ListedTask)>, query: &str, limit: usize) -> Vec<(String, ListedTask)> {
        use crate::utils::text_search::Searchable;
        let query = query.trim();
        let full_id = TaskId::parse(query).ok();
        let number = (!query.is_empty() && query.bytes().all(|b| b.is_ascii_digit())).then(|| query.parse::<u64>().ok()).flatten();
        let search = crate::utils::text_search::SearchQuery::parse(query);
        let folded = query.to_lowercase();
        // Do not prefilter by substring: padded aliases must reach the ranker.
        // ID matches rank first; text matches follow, best score first, with
        // the same rules as list search (all words, phrases, typos).
        let tasks: Vec<(String, ListedTask)> = tasks.into_iter().collect();
        let scores = search.scores(&tasks.iter().map(|(id, task)| task.task.search_document(id)).collect::<Vec<_>>());
        let mut ranked = tasks
            .into_iter()
            .zip(scores)
            .filter_map(|((id, task), score)| {
                let parsed = TaskId::parse(&id).ok()?;
                // An old ID of a moved task counts as an exact match (DEV-183).
                let was = full_id.as_ref().is_some_and(|wanted| task.task.moved_from.iter().any(|old| TaskId::parse(old).is_ok_and(|old| &old == wanted)));
                let folded_id = id.to_lowercase();
                let (rank, score) = if query.is_empty() || full_id.as_ref() == Some(&parsed) || was {
                    (0, 0)
                } else if number == Some(parsed.number) || folded_id == folded || task.task.moved_from.iter().any(|old| old.to_lowercase() == folded) {
                    // A whole ID in another case ranks after the ID as written:
                    // `abc-1` and `ABC-1` can both exist.
                    (1, 0)
                } else if folded_id.starts_with(&folded) || parsed.number.to_string().starts_with(query) {
                    (2, 0)
                } else if folded_id.contains(&folded) {
                    (3, 0)
                } else {
                    (4, score?)
                };
                Some(((rank, std::cmp::Reverse(score), parsed.project, parsed.number, id.clone()), (id, task)))
            })
            .collect::<Vec<_>>();
        ranked.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        ranked.into_iter().take(limit).map(|(_, task)| task).collect()
    }

    /// Tasks matching `filter`. Move stubs (DEV-183) are left out of every
    /// listing, the trash included: they stand for tasks that live on under
    /// another ID.
    pub fn list(storage: &Storage, filter: &TaskListFilter) -> Vec<(String, TaskDTO)> {
        Self::list_matching(storage, filter, false)
    }

    /// [`Self::list`] including move stubs, for scans that must recognize
    /// them (sync pulls match a remote issue to its stub and skip it instead
    /// of importing it again).
    pub fn list_with_moved(storage: &Storage, filter: &TaskListFilter) -> Vec<(String, TaskDTO)> {
        Self::list_matching(storage, filter, true)
    }

    fn list_matching(storage: &Storage, filter: &TaskListFilter, include_moved: bool) -> Vec<(String, TaskDTO)> {
        // The search and the epic progress scan read one key per file (DEV-1346).
        crate::storage::task_index::with_one_stat_per_file(|| Self::list_matching_once(storage, filter, include_moved))
    }

    fn list_matching_once(storage: &Storage, filter: &TaskListFilter, include_moved: bool) -> Vec<(String, TaskDTO)> {
        // Map API filter to storage filter
        let storage_filter = crate::storage::TaskFilter {
            status: filter.status.clone(),
            priority: filter.priority.clone(),
            task_type: filter.task_type.clone(),
            project: filter.project.clone(),
            tags: filter.tags.clone(),
            sprints: Vec::new(),
            custom_fields: filter.custom_fields.clone(),
            deletion: filter.deletion,
            archived: filter.archived,
        };

        // DEV-21 review F1: cache keyed by (actual root, prefix). A
        // prefix-only (or primary-root) key misclassifies DTO policies when
        // two different IDs share one prefix across sibling roots.
        let mut config_cache: HashMap<(std::path::PathBuf, String), ResolvedConfig> = HashMap::new();

        let sprint_lookup = Self::load_sprint_lookup(storage);
        let requested_sprints: HashSet<u32> = filter.sprints.iter().copied().collect();
        let in_roots = |root: &PathBuf| filter.roots.as_ref().is_none_or(|roots| roots.contains(root));
        let mut results: Vec<(String, TaskDTO)> = storage
            .search_located(&storage_filter)
            .into_iter()
            .filter(|(_, task, root)| (include_moved || task.moved_to.is_none()) && in_roots(root))
            .filter(|(id, _, _)| {
                if requested_sprints.is_empty() {
                    return true;
                }
                sprint_lookup.get(id).map(|orders| orders.keys().any(|sprint_id| requested_sprints.contains(sprint_id))).unwrap_or(false)
            })
            .map(|(id, mut t, config_root)| {
                let project_prefix = TaskId::parse(&id).map(|parsed| parsed.project).unwrap_or_default();
                // Config comes from the root the search read the task from
                // (nested/sibling workspaces). Locating every result again
                // walked the project tree per task (DEV-255).
                let config = config_cache
                    .entry((config_root.clone(), project_prefix.clone()))
                    .or_insert_with(|| Self::resolve_config_for_project(config_root.as_path(), &project_prefix));
                Self::ensure_task_defaults(&mut t, config, false);
                (id.clone(), Self::to_dto(&id, t, Some(&sprint_lookup), config, Timestamp::now()))
            })
            .collect();

        Self::filter_assignees(&mut results, filter);
        crate::services::epic::attach_progress(storage, results.iter_mut().map(|(_, dto)| dto));
        results
    }

    /// Tasks matching `filter`, sharing each cached [`Task`] by [`Arc`]
    /// instead of deep-cloning it into a [`TaskDTO`] (DEV-1391). Move stubs
    /// are left out, matching [`Self::list`].
    pub fn list_shared(storage: &Storage, filter: &TaskListFilter) -> Vec<(String, ListedTask)> {
        crate::storage::task_index::with_one_stat_per_file(|| Self::list_shared_once(storage, filter))
    }

    fn list_shared_once(storage: &Storage, filter: &TaskListFilter) -> Vec<(String, ListedTask)> {
        let storage_filter = crate::storage::TaskFilter {
            status: filter.status.clone(),
            priority: filter.priority.clone(),
            task_type: filter.task_type.clone(),
            project: filter.project.clone(),
            tags: filter.tags.clone(),
            sprints: Vec::new(),
            custom_fields: filter.custom_fields.clone(),
            deletion: filter.deletion,
            archived: filter.archived,
        };

        let mut config_cache: HashMap<(PathBuf, String), ResolvedConfig> = HashMap::new();
        let sprint_lookup = Self::load_sprint_lookup(storage);
        let requested_sprints: HashSet<u32> = filter.sprints.iter().copied().collect();
        let in_roots = |root: &PathBuf| filter.roots.as_ref().is_none_or(|roots| roots.contains(root));
        let storage_root = Arc::new(storage.root_path.clone());
        let now = Timestamp::now();
        let mut results: Vec<(String, ListedTask)> = storage
            .search_shared_located(&storage_filter)
            .into_iter()
            .filter(|entry| entry.task.moved_to.is_none() && in_roots(&entry.root))
            .filter(|entry| {
                if requested_sprints.is_empty() {
                    return true;
                }
                sprint_lookup.get(&entry.id).map(|orders| orders.keys().any(|sprint_id| requested_sprints.contains(sprint_id))).unwrap_or(false)
            })
            .map(|entry| {
                let project_prefix = TaskId::parse(&entry.id).map(|parsed| parsed.project).unwrap_or_default();
                let config = config_cache
                    .entry((entry.root.clone(), project_prefix.clone()))
                    .or_insert_with(|| Self::resolve_config_for_project(entry.root.as_path(), &project_prefix));
                let listed = ListedTask::from_shared(&entry.id, entry.task, entry.archived, Some(&sprint_lookup), config, now, Arc::clone(&storage_root));
                (entry.id, listed)
            })
            .collect();

        Self::filter_assignees(&mut results, filter);
        results
    }

    /// Listed tasks, of one or several folders, as full [`TaskDTO`]s with
    /// their epic progress, in the same order: what [`Self::list`] answers.
    pub fn full_tasks(listed: Vec<(String, ListedTask)>) -> Vec<(String, TaskDTO)> {
        // Each task is a file to parse (DEV-2441); one gone since the list is left out.
        let loaded = crate::utils::cores::on_every_core(&listed, |(_, task)| task.dto());
        let mut roots: Vec<Arc<PathBuf>> = Vec::new();
        let mut folders = Vec::with_capacity(listed.len());
        let mut tasks = Vec::with_capacity(listed.len());
        for ((id, task), dto) in listed.into_iter().zip(loaded) {
            let Some(dto) = dto else { continue };
            let folder = roots.iter().position(|root| root == task.storage_root()).unwrap_or_else(|| {
                roots.push(Arc::clone(task.storage_root()));
                roots.len() - 1
            });
            folders.push(folder);
            tasks.push((id, dto));
        }
        for (index, root) in roots.iter().enumerate() {
            let here = tasks.iter_mut().zip(&folders).filter(|(_, folder)| **folder == index).map(|((_, dto), _)| dto);
            crate::services::epic::attach_progress(&Storage { root_path: root.as_ref().clone() }, here);
        }
        tasks
    }

    /// Listed tasks, of one or several folders, as list rows in the same
    /// order, with links to moved tasks under their current IDs and epic
    /// progress. Call it after pagination: it looks up linked tasks.
    pub fn list_rows(listed: Vec<(String, ListedTask)>, with_history: bool) -> Vec<crate::api_types::TaskListRow> {
        let mut roots: Vec<Arc<PathBuf>> = Vec::new();
        let mut rows = Vec::with_capacity(listed.len());
        for (_, task) in listed {
            let root = Arc::clone(task.storage_root());
            if !roots.contains(&root) {
                roots.push(Arc::clone(&root));
            }
            rows.push((root, task.into_list_row(with_history)));
        }
        for root in &roots {
            let here = rows.iter_mut().filter(|(folder, _)| folder == root).map(|(_, row)| row);
            crate::services::epic::complete_rows(&Storage::open_read_only(root), here);
        }
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// Shared member matching for task-list and locked graph projections;
    /// identity tokens such as @me have already been resolved by the parser.
    pub(crate) fn filter_assignees<T: crate::services::task_query::TaskQueryView>(results: &mut Vec<(String, T)>, filter: &TaskListFilter) {
        let assignee_targets: Vec<String> = filter.assignee.iter().map(|a| crate::utils::fuzzy_match::member_key(a)).collect();
        if filter.assignee_none {
            results.retain(|(_, t)| crate::utils::member::is_unassigned(t.assignee().unwrap_or("")));
        } else if !assignee_targets.is_empty() {
            results.retain(|(_, t)| {
                t.assignee().is_some_and(|a| {
                    let key = crate::utils::fuzzy_match::member_key(a);
                    assignee_targets.contains(&key)
                })
            });
        }
    }

    /// Build a DTO from an in-memory task state exactly the way
    /// [`Self::get`] normalizes it (actual-root config defaults plus the
    /// sprint lookup), without re-reading the file. Links stay as stored,
    /// for the rules; answers go through [`Self::with_current_links`]. The
    /// previous/current receipt pair of locked reference mutations uses it so
    /// both DTOs describe one linearized mutation.
    pub(crate) fn dto_from_task(storage: &Storage, canonical_id: &str, task: Task) -> TaskDTO {
        let project = TaskId::parse(canonical_id).map(|parsed| parsed.project).unwrap_or_default();
        let config_root = match storage.resolve_task_location(canonical_id) {
            Ok(location) => location.root.clone(),
            Err(_) => storage.root_path.clone(),
        };
        let config = Self::resolve_config_for_project(config_root.as_path(), &project);
        let mut task = task;
        Self::ensure_task_defaults(&mut task, &config, false);
        let sprint_lookup = Self::load_sprint_lookup(storage);
        Self::to_dto(canonical_id, task, Some(&sprint_lookup), &config, Timestamp::now())
    }

    /// `dto` as answers and events show it: links to moved tasks name their
    /// current IDs (DEV-183, DEV-2014). Automation gets the DTO without this,
    /// as its conditions compare links as they are stored.
    pub(crate) fn with_current_links(storage: &Storage, mut dto: TaskDTO) -> TaskDTO {
        if !dto.relationships.is_empty() {
            let moves = crate::storage::moves::MoveResolver::new(&storage.root_path);
            crate::storage::moves::current_relationships(&moves, &mut dto.relationships);
        }
        dto
    }

    pub(crate) fn to_dto(
        id: &str,
        task: Task,
        sprint_lookup: Option<&HashMap<String, BTreeMap<u32, u32>>>,
        config: &ResolvedConfig,
        now: Timestamp,
    ) -> TaskDTO {
        let sprint_order = sprint_lookup.and_then(|lookup| lookup.get(id)).cloned().unwrap_or_default();
        let task_state = crate::services::completion::compute_task_state(&task.status, &task.task_type, task.due_date.as_deref(), config, now);
        Self::dto_with(id.to_string(), config.task_url(id), task, task_state, sprint_order)
    }

    fn dto_with(id: String, url: Option<String>, task: Task, task_state: crate::api_types::TaskStateDTO, sprint_order: BTreeMap<u32, u32>) -> TaskDTO {
        let modified = task.shown_modified().to_string();
        let sprints: Vec<u32> = sprint_order.keys().copied().collect();
        TaskDTO {
            id,
            url,
            title: task.title,
            status: task.status,
            task_state: Some(task_state),
            deleted_at: task.deleted_at,
            archived: task.archived,
            moved_from: task.moved_from,
            priority: task.priority,
            task_type: task.task_type,
            reporter: task.reporter,
            assignee: task.assignee,
            created: task.created,
            modified,
            due_date: task.due_date,
            effort: task.effort,
            subtitle: task.subtitle,
            description: task.description,
            tags: task.tags,
            relationships: task.relationships,
            comments: task.comments,
            references: task.references,
            acceptance_criteria: task.acceptance_criteria,
            sprints,
            sprint_order,
            releases: task.releases,
            history: task.history,
            custom_fields: task.custom_fields,
            child_progress: None,
        }
    }

    /// Before the locks: the current ID of `task_id` and of every sprint
    /// member, so a sprint change under them reads no move stub (DEV-815).
    fn warm_sprint_moves(storage: &Storage, cache: &crate::services::relationships::RelationshipCache, task_id: Option<&str>) {
        let Ok(records) = SprintService::list(storage) else {
            return;
        };
        for raw in records.iter().flat_map(|record| record.sprint.tasks.iter().map(|entry| entry.id.as_str())).chain(task_id) {
            cache.current_id(&storage.root_path, raw);
        }
        cache.prepare();
    }

    pub fn load_sprint_lookup(storage: &Storage) -> HashMap<String, BTreeMap<u32, u32>> {
        let mut map = Self::sprint_lookup_for_root(storage);

        // DEV-56: merge sprint orders from sibling workspace roots so
        // nested-root tasks resolve memberships from the root that actually
        // holds them. Primary-root entries win when both roots mention the
        // same task ID.
        let primary = storage.root_path.canonicalize().unwrap_or_else(|_| storage.root_path.clone());
        for candidate in StorageLocator::candidate_task_roots(&storage.root_path) {
            if candidate == primary {
                continue;
            }
            let sibling = Storage { root_path: candidate };
            for (task_id, orders) in Self::sprint_lookup_for_root(&sibling) {
                map.entry(task_id).or_insert(orders);
            }
        }

        map
    }

    pub(crate) fn sprint_lookup_for_root(storage: &Storage) -> HashMap<String, BTreeMap<u32, u32>> {
        let Ok(records) = SprintService::list(storage) else {
            return HashMap::new();
        };
        let moves = crate::storage::moves::MoveResolver::new(&storage.root_path);
        Self::sprint_orders(&records, &|raw| moves.current(raw))
    }

    /// Each member's place in the sprints of `records`, under its current ID,
    /// which `current` looks up.
    pub(crate) fn sprint_orders(records: &[SprintRecord], current: &dyn Fn(&str) -> String) -> HashMap<String, BTreeMap<u32, u32>> {
        let mut map: HashMap<String, BTreeMap<u32, u32>> = HashMap::new();
        for record in records {
            let sprint_id = record.id;
            let mut fallback_order = 1u32;
            for entry in record.sprint.tasks.iter() {
                let task_id = entry.id.trim();
                if task_id.is_empty() {
                    continue;
                }
                // Key canonically so legacy padded spellings (TP-001) and old
                // IDs of moved tasks (DEV-183) are found by the task's current
                // ID; unparseable ids stay verbatim.
                let key = current(task_id);
                let slot = map.entry(key).or_default();
                let order = entry.order.unwrap_or_else(|| {
                    let value = fallback_order;
                    fallback_order += 1;
                    value
                });
                slot.insert(sprint_id, order);
            }
        }

        map
    }

    fn format_sprint_change(values: &BTreeSet<u32>) -> Option<String> {
        if values.is_empty() {
            return None;
        }
        Some(values.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", "))
    }

    pub(crate) fn normalize_sprint_ids(ids: &[u32]) -> Vec<u32> {
        let normalized: BTreeSet<u32> = ids.iter().copied().filter(|id| *id > 0).collect();
        normalized.into_iter().collect()
    }

    /// Plan the configs a ticket write changes, without writing them: the
    /// members list a new name joins ([`crate::config::members`]), and with
    /// `project_name` the project's name when its config is new or still names
    /// the project by its prefix. Returns the updated config (for validation
    /// and automation) plus the exact config bytes to stage inside the
    /// transaction, so a validation or publish failure can never leave a
    /// mutated config behind (DEV-55). A preview passes no `txn`.
    fn plan_configs(
        tasks_root: &Path,
        project: &str,
        project_name: Option<&str>,
        task: &Task,
        mut config: ResolvedConfig,
        txn: Option<&mut MultiFileTransaction>,
    ) -> LoTaRResult<(ResolvedConfig, ConfigWrites)> {
        use crate::config::members::{MembersSource, MembersWrite, members_source, plan_new_members};

        let mut writes = ConfigWrites::default();
        let mut project_config = None;
        let missing = if project.trim().is_empty() { Vec::new() } else { Self::missing_members_for_task(task, &config) };
        if !missing.is_empty() {
            let mut source = members_source(tasks_root, Some(project));
            if source == MembersSource::Global
                && let Some(txn) = txn
            {
                // Other projects add names to this list too: read it again
                // now that none can.
                txn.lock_global_config()?;
                source = members_source(tasks_root, Some(project));
            }
            let plan = plan_new_members(tasks_root, project, &source, &missing)
                .map_err(|err| LoTaRError::ValidationError(format!("Failed to auto-populate members for project '{}': {}", project, err)))?;
            if let Some((members, write)) = plan {
                config.members = members;
                match write {
                    MembersWrite::Nothing => {}
                    MembersWrite::Project(planned) => project_config = Some(*planned),
                    MembersWrite::Global(yaml) => writes.global = Some(yaml),
                }
            }
        }
        // Without one, the default project's when it is a full name (DEV-1694).
        let default_name =
            crate::config::resolution::override_project_name_for(&config.default_project, tasks_root).unwrap_or_else(|| config.default_project.clone());
        let default_name = Some(default_name.as_str()).filter(|name| crate::utils::project::needs_project_name(name, project, tasks_root));
        if let Some(name) = project_name.or(default_name).map(str::trim).filter(|name| !name.is_empty()) {
            let members_planned = project_config.is_some();
            let mut named = match project_config.take() {
                Some(planned) => planned,
                None => crate::config::persistence::load_project_config_from_dir(project, tasks_root)
                    .map_err(|err| LoTaRError::ValidationError(format!("Failed to load project config for project '{}': {}", project, err)))?,
            };
            // Recorded when the config is created, or still carries the
            // prefix (or nothing) as its name. A name that says the same in
            // other case stays as written (DEV-407).
            let current = named.project_name.trim();
            let carries_prefix = (current.is_empty() || current.eq_ignore_ascii_case(project)) && !current.eq_ignore_ascii_case(name);
            let renamed = !crate::utils::paths::project_config_path(tasks_root, project).is_file() || carries_prefix;
            if renamed {
                named.project_name = name.to_string();
            }
            if renamed || members_planned {
                project_config = Some(named);
            }
        }
        writes.project = project_config.map(|project_config| crate::config::operations::preserving_project_yaml(tasks_root, project, &project_config));
        Ok((config, writes))
    }

    /// `current` gives the ID a sprint entry means today (DEV-183).
    pub(crate) fn apply_memberships_to_records(
        current: &dyn Fn(&str) -> String,
        records: &mut [SprintRecord],
        task_id: &str,
        desired: &BTreeSet<u32>,
    ) -> LoTaRResult<HashSet<u32>> {
        let mut touched: HashSet<u32> = HashSet::new();
        let mut found: BTreeSet<u32> = BTreeSet::new();

        for record in records.iter_mut() {
            // Canonical matching: legacy padded spellings (TP-001) are the
            // same member as the canonical id (TP-1), so no duplicate
            // entries are created and removal drops every spelling.
            let contains = record.sprint.tasks.iter().any(|entry| entry_matches_task(current, &entry.id, task_id));
            let should_have = desired.contains(&record.id);

            if contains && !should_have {
                record.sprint.tasks.retain(|entry| !entry_matches_task(current, &entry.id, task_id));
                touched.insert(record.id);
            }

            if should_have {
                found.insert(record.id);
                if !contains {
                    record.sprint.tasks.push(SprintTaskEntry { extra: Default::default(), id: task_id.to_string(), order: None });
                    touched.insert(record.id);
                }
            }
        }

        if let Some(missing) = desired.iter().find(|id| !found.contains(id)) {
            return Err(LoTaRError::SprintNotFound(*missing));
        }

        Ok(touched)
    }

    /// Stage the touched sprint records inside a coordinated transaction
    /// instead of writing them one by one (DEV-55).
    pub(crate) fn stage_sprint_records(
        txn: &mut crate::storage::transaction::MultiFileTransaction,
        tasks_root: &Path,
        records: &[SprintRecord],
        touched: &HashSet<u32>,
    ) -> LoTaRResult<()> {
        for record in records {
            if touched.contains(&record.id) {
                SprintService::stage_update(txn, tasks_root, record.id, record.sprint.clone())?;
            }
        }
        Ok(())
    }

    pub fn missing_members_for_task(task: &Task, config: &ResolvedConfig) -> Vec<String> {
        if !config.auto_populate_members {
            return Vec::new();
        }

        let mut candidates: Vec<String> = Vec::new();
        if let Some(reporter) = task.reporter.as_deref() {
            let trimmed = reporter.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('@') {
                candidates.push(trimmed.to_string());
            }
        }
        if let Some(assignee) = task.assignee.as_deref() {
            let trimmed = assignee.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('@') {
                candidates.push(trimmed.to_string());
            }
        }

        if candidates.is_empty() {
            return Vec::new();
        }

        let mut missing: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        for candidate in candidates {
            let lower = candidate.to_ascii_lowercase();
            if !seen.insert(lower.clone()) {
                continue;
            }
            let already_present = config.members.iter().any(|existing| existing.eq_ignore_ascii_case(&candidate));
            if !already_present {
                missing.push(candidate);
            }
        }

        missing
    }

    pub fn resolve_config_for_project(tasks_root: &Path, project_prefix: &str) -> ResolvedConfig {
        crate::config::resolution::config_for_project(tasks_root, Some(project_prefix)).unwrap_or_else(|error| {
            let mut fallback = ResolvedConfig::from_global(GlobalConfig::default());
            crate::config::resolution::apply_cli_overrides(&mut fallback, Some(tasks_root));
            // Read-only DTO paths retain legacy defaults on load errors,
            // but an invalid explicit completion policy must never become
            // the built-in Done policy. Config show/inspect report the
            // policy error; these projections conservatively finish none.
            if matches!(error, crate::config::types::ConfigError::PolicyError(_)) {
                fallback.issue_done_states = Some(crate::config::types::ConfigurableField { values: Vec::new() });
            }
            fallback
        })
    }

    /// Config for validating a write: unlike
    /// [`Self::resolve_config_for_project`], a broken config file fails the
    /// write instead of validating against built-in defaults (DEV-265).
    pub fn resolve_config_for_mutation(tasks_root: &Path, project_prefix: &str) -> LoTaRResult<ResolvedConfig> {
        crate::config::resolution::config_for_project_strict(tasks_root, Some(project_prefix)).map_err(|err| LoTaRError::ValidationError(err.to_string()))
    }

    pub(crate) fn ensure_task_defaults(task: &mut Task, config: &ResolvedConfig, apply_default_tags: bool) {
        TaskDefaults::compute(&task.status, &task.priority, &task.task_type, task.assignee.as_deref(), task.reporter.as_deref(), config).apply_to(task);
        // An explicit tags patch (including a clear) must not resurrect
        // configured default tags; only implicit emptiness does.
        if apply_default_tags && task.tags.is_empty() && !config.default_tags.is_empty() {
            task.tags = normalize_tags(config.default_tags.clone());
        }
    }

    pub fn enforce_membership(tasks_root: &Path, task: &Task, config: &ResolvedConfig, project: &str) -> LoTaRResult<()> {
        if !config.strict_members {
            return Ok(());
        }

        let allowed: Vec<String> = config.members.iter().map(|member| member.trim().to_string()).filter(|member| !member.is_empty()).collect();

        if allowed.is_empty() {
            return Err(LoTaRError::ValidationError(format!(
                "Strict members are enabled for project '{}' but no members are configured. Add entries under members or disable strict_members.",
                project
            )));
        }

        if let Some(reporter) = task.reporter.as_deref() {
            Self::enforce_member_value(tasks_root, "Reporter", reporter, &allowed, project)?;
        }

        if let Some(assignee) = task.assignee.as_deref() {
            Self::enforce_member_value(tasks_root, "Assignee", assignee, &allowed, project)?;
        }

        Ok(())
    }

    fn enforce_member_value(tasks_root: &Path, field_label: &str, value: &str, allowed: &[String], project: &str) -> LoTaRResult<()> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Ok(());
        }

        let norm_val = crate::utils::member::member_for_comparison(trimmed);
        let permitted = allowed.iter().any(|candidate| crate::utils::member::member_for_comparison(candidate) == norm_val);

        if permitted {
            return Ok(());
        }

        let preview_count = allowed.len();
        let preview = if preview_count <= 10 { allowed.join(", ") } else { format!("{} ... (+{} more)", allowed[..10].join(", "), preview_count - 10) };

        Err(LoTaRError::ValidationError(format!(
            "{} '{}' is not in configured members for project '{}'. Allowed members: {}.{}",
            field_label,
            trimmed,
            project,
            preview,
            crate::config::members::outside_list_note(tasks_root, Some(project))
        )))
    }
}

/// The YAML of each config a ticket write changes.
#[derive(Default)]
struct ConfigWrites {
    global: Option<String>,
    project: Option<String>,
}

impl ConfigWrites {
    /// Stage them; whether there were any.
    fn stage(self, txn: &mut MultiFileTransaction, tasks_root: &Path, project: &str) -> LoTaRResult<bool> {
        let any = self.global.is_some() || self.project.is_some();
        if let Some(yaml) = self.global {
            txn.stage(&crate::utils::paths::global_config_path(tasks_root), yaml)?;
        }
        if let Some(yaml) = self.project {
            txn.stage(&crate::utils::paths::project_config_path(tasks_root, project), yaml)?;
        }
        Ok(any)
    }
}

/// Canonical membership comparison: two sprint entry ids denote the same
/// member when their canonical parses agree. Unparseable ids compare
/// verbatim so malformed legacy entries are still matched exactly.
/// `current` gives the ID a reference means today (DEV-183).
fn entry_matches_task(current: &dyn Fn(&str) -> String, entry_id: &str, task_id: &str) -> bool {
    match (TaskId::parse(entry_id.trim()), TaskId::parse(task_id.trim())) {
        // Padded spellings and old IDs of moved tasks (DEV-183) name the
        // same task.
        (Ok(entry), Ok(task)) => entry == task || current(entry_id) == current(task_id),
        _ => entry_id.trim() == task_id.trim(),
    }
}

fn matches_review_state(status: &TaskStatus) -> bool {
    let value = status.as_str();
    value.eq_ignore_ascii_case("NeedsReview") || value.eq_ignore_ascii_case("Review")
}

#[cfg(test)]
mod task_view_defaults_tests {
    use super::{ListedTask, TaskService, TaskView};
    use crate::config::types::ResolvedConfig;
    use crate::services::task_query::{TaskQueryView, TaskSortFields};
    use crate::storage::task::Task;
    use crate::storage::task_row::TaskRow;
    use crate::types::{Priority, TaskStatus, TaskType};
    use crate::utils::custom_fields::TaskFilterSource;
    use jiff::Timestamp;
    use std::path::PathBuf;
    use std::sync::Arc;

    #[test]
    fn defaults_and_member_normalization_agree_across_ensure_list_and_graph_views() {
        // An agent profile without lotar-agent's section: core keeps its name (DEV-1506).
        let global = crate::config::normalization::parse_global_from_yaml_str("agents:\n  bot: codex\n").expect("parses");
        let mut config = ResolvedConfig::from_global(global);
        config.default_status = Some(TaskStatus::from("Todo"));
        config.default_priority = Priority::from("High");
        config.issue_types.values = vec![TaskType::from("bug")];

        let mut raw = Task::new(PathBuf::from("DEV/1.yml"), "Example".to_string(), Priority::from(""));
        raw.status = TaskStatus::from("");
        raw.priority = Priority::from("");
        raw.task_type = TaskType::from("");
        raw.assignee = Some("@alice".to_string());
        raw.reporter = Some("@bot".to_string());

        let mut mutated = raw.clone();
        TaskService::ensure_task_defaults(&mut mutated, &config, false);

        let now = Timestamp::now();
        let row = Arc::new(TaskRow::of(&raw, PathBuf::from("DEV/1.yml").into()));
        let listed = ListedTask::from_shared("DEV-1", Arc::clone(&row), false, None, &config, now, Arc::new(PathBuf::new()));
        let graph = TaskView::borrowed(&row, None, &config, now);

        assert_eq!(mutated.status.as_str(), "Todo");
        assert_eq!(mutated.priority.as_str(), "High");
        assert_eq!(mutated.task_type.as_str(), "bug");
        assert_eq!(mutated.assignee.as_deref(), Some("alice"));
        assert_eq!(mutated.reporter.as_deref(), Some("@bot"));

        assert_eq!(listed.status(), &mutated.status);
        assert_eq!(listed.priority(), &mutated.priority);
        assert_eq!(listed.task_type(), &mutated.task_type);
        assert_eq!(listed.assignee(), mutated.assignee.as_deref());
        assert_eq!(listed.reporter(), mutated.reporter.as_deref());

        assert_eq!(graph.status(), &mutated.status);
        assert_eq!(graph.priority(), &mutated.priority);
        assert_eq!(graph.task_type(), &mutated.task_type);
        assert_eq!(graph.assignee(), mutated.assignee.as_deref());
        assert_eq!(graph.reporter(), mutated.reporter.as_deref());

        assert_eq!(listed.reserved_field_values("assignee"), graph.reserved_field_values("assignee"));
        assert_eq!(listed.reserved_field_values("reporter"), graph.reserved_field_values("reporter"));
        assert_eq!(listed.status_str(), graph.status_str());
        assert_eq!(listed.status_ref(), graph.status_ref());
        assert_eq!(listed.is_done(), graph.is_done());
    }
}
