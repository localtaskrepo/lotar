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
//! go. Other fields stay editable.

use crate::api_types::{JobOutcome, TaskDTO, TaskUpdate};
use crate::config::types::ResolvedConfig;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::task_query::AgentJobState;
use crate::storage::manager::Storage;
use crate::types::{OptionSet, TaskComment};
use std::cell::Cell;
use std::path::Path;
use std::sync::OnceLock;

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

thread_local! {
    static TASK_EVENTS_PAUSED: Cell<bool> = const { Cell::new(false) };
}

/// While alive, this thread fires no [`TaskEvent`]s: an automation rule's own
/// `archive:` action must not run `archived` rules again.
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

/// Fire `event` on `task` unless a [`TaskEventsPaused`] holds. `vars` are
/// extra template values (`sprint.id`, `release.version`).
pub(crate) fn fire_task_event(storage: &mut Storage, event: TaskEvent, task: &TaskDTO, previous: Option<&TaskDTO>, vars: &[(&str, String)]) {
    if TASK_EVENTS_PAUSED.with(Cell::get) {
        return;
    }
    get().task_event(storage, event, task, previous, vars);
}

pub trait TaskHooks: Sync {
    /// Prepare the check of an update of `task_id` before the task locks
    /// are taken (DEV-955): what it needs from git it finds out now, as git
    /// must not run under them (DEV-815). `None`: nothing can refuse it.
    fn prepare_update_check(&self, storage: &Storage, task_id: &str) -> Option<Box<dyn UpdateCheck>>;
    /// [`Self::prepare_update_check`] for a new ticket in `project`
    /// (DEV-1463): it has no work yet, so the check never asks git.
    fn prepare_create_check(&self, storage: &Storage, project: &str) -> Option<Box<dyn UpdateCheck>>;
    /// A task was created (`previous` is `None`) or updated: run automation.
    fn task_saved(&self, storage: &mut Storage, previous: Option<&TaskDTO>, task: &TaskDTO, config: &ResolvedConfig);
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
    fn hold_changes(&self, tasks_dir: &Path, changes: &JobOutcome) -> std::io::Result<Option<JobOutcome>>;
    /// The lease holder a comment the caller writes on the ticket comes
    /// from, recorded on the comment (DEV-1356).
    fn comment_lease(&self, tasks_dir: &Path, ticket_id: &str) -> Option<String>;
    /// What works on the ticket or waits to, said for an error ("an agent
    /// job running or queued"): moving it now would split that work.
    fn work_pending(&self, tasks_dir: &Path, ticket_id: &str) -> Option<String>;
    /// The update an answered option's `set:` makes, as an automation
    /// `set:` would (DEV-488).
    fn option_set_patch(&self, storage: &Storage, task: &TaskDTO, config: &ResolvedConfig, set: &OptionSet) -> LoTaRResult<TaskUpdate>;
    /// The tickets agent jobs work on in this tasks folder, in any process,
    /// each with what its job does now, for the `agent:` filter (DEV-1292).
    fn agent_job_states(&self, tasks_dir: &Path) -> Vec<(String, AgentJobState)>;
}

struct NoHooks;

impl TaskHooks for NoHooks {
    fn prepare_update_check(&self, _: &Storage, _: &str) -> Option<Box<dyn UpdateCheck>> {
        None
    }
    fn prepare_create_check(&self, _: &Storage, _: &str) -> Option<Box<dyn UpdateCheck>> {
        None
    }
    fn task_saved(&self, _: &mut Storage, _: Option<&TaskDTO>, _: &TaskDTO, _: &ResolvedConfig) {}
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
    fn hold_changes(&self, _: &Path, _: &JobOutcome) -> std::io::Result<Option<JobOutcome>> {
        Ok(None)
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
    fn agent_job_states(&self, _: &Path) -> Vec<(String, AgentJobState)> {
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
