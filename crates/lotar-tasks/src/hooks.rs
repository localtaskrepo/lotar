//! The task services' calls into the layers above them (DEV-634).
//!
//! Automation and whatever works on tickets (crates/lotar-agent) live above
//! this crate and install their [`TaskHooks`] once at startup
//! (`lotar_agent::install_hooks`, called by the `lotar` binary and by the
//! test setups). Until then every hook but one does nothing: tasks save, but
//! no automation runs and no ticket has a work lease. Answering a question
//! whose option sets fields fails instead, so the answer isn't recorded
//! without its changes.
//!
//! A ticket's *work lease* (DEV-1209) is held by whoever works on it now:
//! while it is held, a status or assignee change from anyone but the holder
//! is held back for it ([`TaskHooks::hold_changes`]) and applied when it lets
//! go. Other fields stay editable. Work that only waits to start holds no
//! lease: the change applies at once, and work it leaves without its reason
//! is dropped ([`TaskHooks::drop_waiting_work`], DEV-1648).

use crate::api_types::{TaskDTO, TaskUpdate};
use crate::config::types::ResolvedConfig;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::storage::manager::Storage;
use crate::types::{OptionSet, TaskComment};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::path::Path;
use std::sync::OnceLock;

/// A status and/or assignee change held back for the work lease's holder
/// (DEV-320, DEV-1503): applied when it lets go, in place of what it would
/// set then. An empty `assignee` clears the assignee. `cleared` names fields
/// whose held change was dropped because they were set back to the ticket's
/// current value (DEV-340); the holder decides them again.
///
/// The holder serializes as `job_id`: the REST shape and the files lotar-agent
/// keeps them in predate this type.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldChanges {
    #[serde(rename = "job_id")]
    pub holder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleared: Vec<HeldField>,
    /// The rules the applied change fires don't set another assignee
    /// (DEV-1596).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_assignee: bool,
}

/// A field [`HeldChanges`] can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HeldField {
    Status,
    Assignee,
}

impl HeldField {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Assignee => "assignee",
        }
    }
}

impl HeldChanges {
    pub fn is_empty(&self) -> bool {
        self.status.is_none() && self.assignee.is_none() && self.cleared.is_empty()
    }
}

/// Work that waited to start and left the queue because an update took its
/// reason away (DEV-1648).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DroppedWork {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    /// What was dropped and why, also written on the ticket.
    pub message: String,
}

/// An update's check, prepared before the task locks (DEV-955).
pub trait UpdateCheck {
    /// The update would turn the task into the second DTO
    /// `before_and_after` builds (the first is `None` for a new ticket,
    /// DEV-1463): `Err` when an automation rule refuses it, before anything
    /// is saved. Runs under the locks, without git: when a rule's answer
    /// depends on git (DEV-1112), it fails and [`Self::ask_git`] says so.
    fn check(&self, storage: &Storage, before_and_after: &dyn Fn() -> (Option<TaskDTO>, TaskDTO), config: &ResolvedConfig) -> LoTaRResult<()>;
    /// After `check` failed, outside the locks: ask git what the check
    /// needed and return `true`, so the update tries again; `false` when
    /// the failure didn't come from that.
    fn ask_git(&self, storage: &Storage) -> bool;
}

/// A change to a whole ticket, a sprint or a release that automation rules
/// can run on (DEV-1038). Sprint and release events fire once per ticket in
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskEvent {
    /// Fired before the file moves into `@archive`, while it is writable.
    Archived,
    Unarchived,
    /// Fired before the tombstone is written or the file removed.
    Deleted,
    Restored,
    /// Fired on the ticket under its new ID; `previous` is it before the move.
    Moved,
    SprintStarted,
    SprintClosed,
    Released,
}

/// The template variables of the sprint events. The code that fires an event
/// and the check of rule files (DEV-2382) both take the names from here.
pub const SPRINT_VARIABLES: [&str; 4] = ["sprint.id", "sprint.label", "sprint.started_at", "sprint.closed_at"];
/// The template variables of `released`.
pub const RELEASE_VARIABLES: [&str; 4] = ["release.id", "release.version", "release.label", "release.released_at"];

thread_local! {
    static TASK_EVENTS_PAUSED: Cell<bool> = const { Cell::new(false) };
}

/// While alive, this thread fires no [`TaskEvent`]s and no rules for sprint
/// adds and removes: an automation rule's own `archive:` or sprint action must
/// not run rules again.
pub struct TaskEventsPaused {
    previous: bool,
}

impl TaskEventsPaused {
    pub fn new() -> Self {
        Self { previous: TASK_EVENTS_PAUSED.with(|paused| paused.replace(true)) }
    }
}

impl Default for TaskEventsPaused {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TaskEventsPaused {
    fn drop(&mut self) {
        TASK_EVENTS_PAUSED.with(|paused| paused.set(self.previous));
    }
}

/// Whether a [`TaskEventsPaused`] holds: no need to read a task for its event.
pub(crate) fn task_events_paused() -> bool {
    TASK_EVENTS_PAUSED.with(Cell::get)
}

/// Fire `event` on `task` unless a [`TaskEventsPaused`] holds. `vars` are
/// extra template values (`sprint.id`, `release.version`).
pub(crate) fn fire_task_event(storage: &mut Storage, event: TaskEvent, task: &TaskDTO, previous: Option<&TaskDTO>, vars: &[(&str, String)]) {
    if task_events_paused() {
        return;
    }
    get().task_event(storage, event, task, previous, vars);
}

pub trait TaskHooks: Sync {
    /// Prepare the check of an update of `task_id` before the task locks
    /// are taken (DEV-955): what it needs from git it finds out now, as git
    /// must not run under them (DEV-815). `None`: nothing can refuse it.
    /// `no_actor`: see [`TaskUpdateContext::no_actor`](crate::services::task_service::TaskUpdateContext::no_actor).
    fn prepare_update_check(&self, storage: &Storage, task_id: &str, no_actor: bool) -> Option<Box<dyn UpdateCheck>>;
    /// [`Self::prepare_update_check`] for a new ticket in `project`
    /// (DEV-1463): it has no work yet, so the check never asks git.
    fn prepare_create_check(&self, storage: &Storage, project: &str, no_actor: bool) -> Option<Box<dyn UpdateCheck>>;
    /// [`Self::prepare_update_check`] for a move of `task_id` to the project
    /// `target`, whose rules check it (DEV-1992).
    fn prepare_move_check(&self, storage: &Storage, task_id: &str, target: &str) -> Option<Box<dyn UpdateCheck>>;
    /// A task was created (`previous` is `None`) or updated: run automation.
    /// With `keep_assignee` its rules don't set the assignee (DEV-1596).
    fn task_saved(&self, storage: &mut Storage, previous: Option<&TaskDTO>, task: &TaskDTO, config: &ResolvedConfig, keep_assignee: bool);
    /// A comment was added: fire `on.commented`.
    fn comment_added(&self, storage: &mut Storage, task: &TaskDTO, comment: &TaskComment, config: &ResolvedConfig);
    /// A ticket was archived, deleted, moved, ..., or its sprint or release
    /// started, closed or shipped: fire `on.<event>` (DEV-1038).
    fn task_event(&self, storage: &mut Storage, event: TaskEvent, task: &TaskDTO, previous: Option<&TaskDTO>, vars: &[(&str, String)]);
    /// A task changed; when it closed, release what waited for it as a
    /// prerequisite and fire `on.unblocked` for its dependents.
    fn dependents_unblocked(&self, storage: &mut Storage, previous: &TaskDTO, task: &TaskDTO);
    /// The ticket's status changed: tidy up what lives outside the task
    /// for its new status.
    fn status_changed(&self, tasks_dir: &Path, ticket_id: &str);
    /// The ticket moved from `from` to `to` (its file is already written):
    /// carry along what is kept under its ID outside the task file. Fires
    /// also while [`TaskEventsPaused`] holds.
    fn ticket_moved(&self, tasks_dir: &Path, from: &str, to: &str, source: &ResolvedConfig, target: &ResolvedConfig);
    /// Who holds the ticket's work lease now, in any process.
    fn work_lease(&self, tasks_dir: &Path, ticket_id: &str) -> Option<String>;
    /// Whether this caller acts for `holder` on the ticket, so its status
    /// and assignee changes apply directly.
    fn caller_holds_lease(&self, holder: &str, ticket_id: &str) -> bool;
    /// Hold status and assignee changes back for the lease holder (the
    /// changes recorded so far); `None` when it no longer holds the lease,
    /// so the caller applies them directly.
    fn hold_changes(&self, tasks_dir: &Path, changes: &HeldChanges) -> std::io::Result<Option<HeldChanges>>;
    /// A saved update changed the ticket's status or assignee: drop the work
    /// that still waits to start and isn't wanted any more, before automation
    /// sees the change, and comment on the ticket (DEV-1648).
    fn drop_waiting_work(&self, tasks_dir: &Path, ticket_id: &str, assignee_changed: bool) -> Option<DroppedWork>;
    /// The lease holder a comment the caller writes on the ticket comes
    /// from, recorded on the comment (DEV-1356).
    fn comment_lease(&self, tasks_dir: &Path, ticket_id: &str) -> Option<String>;
    /// What works on the ticket or waits to, said for an error ("an agent
    /// job running or queued"): moving it now would split that work.
    fn work_pending(&self, tasks_dir: &Path, ticket_id: &str) -> Option<String>;
    /// The update an answered option's `set:` makes, as an automation
    /// `set:` would (DEV-488).
    fn option_set_patch(&self, storage: &Storage, task: &TaskDTO, config: &ResolvedConfig, set: &OptionSet) -> LoTaRResult<TaskUpdate>;
    /// The states the `agent:` filter takes (DEV-1292), lowercase, in the
    /// order errors and tool schemas list them. None without hooks: every
    /// value is refused.
    fn work_states(&self) -> &'static [&'static str];
    /// The tickets something works on in this tasks folder, in any process,
    /// each with one of [`Self::work_states`] per state it is in.
    fn tickets_at_work(&self, tasks_dir: &Path) -> Vec<(String, &'static str)>;
}

struct NoHooks;

impl TaskHooks for NoHooks {
    fn prepare_update_check(&self, _: &Storage, _: &str, _: bool) -> Option<Box<dyn UpdateCheck>> {
        None
    }
    fn prepare_create_check(&self, _: &Storage, _: &str, _: bool) -> Option<Box<dyn UpdateCheck>> {
        None
    }
    fn prepare_move_check(&self, _: &Storage, _: &str, _: &str) -> Option<Box<dyn UpdateCheck>> {
        None
    }
    fn task_saved(&self, _: &mut Storage, _: Option<&TaskDTO>, _: &TaskDTO, _: &ResolvedConfig, _: bool) {}
    fn comment_added(&self, _: &mut Storage, _: &TaskDTO, _: &TaskComment, _: &ResolvedConfig) {}
    fn task_event(&self, _: &mut Storage, _: TaskEvent, _: &TaskDTO, _: Option<&TaskDTO>, _: &[(&str, String)]) {}
    fn dependents_unblocked(&self, _: &mut Storage, _: &TaskDTO, _: &TaskDTO) {}
    fn status_changed(&self, _: &Path, _: &str) {}
    fn ticket_moved(&self, _: &Path, _: &str, _: &str, _: &ResolvedConfig, _: &ResolvedConfig) {}
    fn work_lease(&self, _: &Path, _: &str) -> Option<String> {
        None
    }
    fn caller_holds_lease(&self, _: &str, _: &str) -> bool {
        false
    }
    fn hold_changes(&self, _: &Path, _: &HeldChanges) -> std::io::Result<Option<HeldChanges>> {
        Ok(None)
    }
    fn drop_waiting_work(&self, _: &Path, _: &str, _: bool) -> Option<DroppedWork> {
        None
    }
    fn comment_lease(&self, _: &Path, _: &str) -> Option<String> {
        None
    }
    fn work_pending(&self, _: &Path, _: &str) -> Option<String> {
        None
    }
    fn option_set_patch(&self, _: &Storage, _: &TaskDTO, _: &ResolvedConfig, _: &OptionSet) -> LoTaRResult<TaskUpdate> {
        Err(LoTaRError::ValidationError("an answer that sets fields needs automation (lotar_agent::install_hooks)".to_string()))
    }
    fn work_states(&self) -> &'static [&'static str] {
        &[]
    }
    fn tickets_at_work(&self, _: &Path) -> Vec<(String, &'static str)> {
        Vec::new()
    }
}

static HOOKS: OnceLock<&'static dyn TaskHooks> = OnceLock::new();

/// Install the hooks; later calls keep the first ones.
pub fn install(hooks: &'static dyn TaskHooks) {
    let _ = HOOKS.set(hooks);
}

pub fn installed() -> bool {
    HOOKS.get().is_some()
}

pub(crate) fn get() -> &'static dyn TaskHooks {
    HOOKS.get().copied().unwrap_or(&NoHooks)
}
