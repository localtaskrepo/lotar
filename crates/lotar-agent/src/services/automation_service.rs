use crate::api_types::{AgentJobCreateRequest, TaskDTO, TaskUpdate};
use crate::automation::persistence as automation_persistence;
use crate::automation::template::{Prerequisite, TemplateContext};
use crate::automation::types::{
    AutomationAction, AutomationActionSet, AutomationComment, AutomationFile, AutomationNotify, AutomationQueuePlace, AutomationRule, AutomationRunAction,
    AutomationTagAction, StringOrVec,
};
use crate::config::AgentConfigExt;
use crate::config::types::ResolvedConfig;
use crate::config::validation::errors::ValidationResult;
use crate::errors::AgentResult;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::rule_changes::RuleChange;
use crate::services::agent_active_jobs::TicketBefore;
use crate::services::agent_job_service::{AgentJobService, AgentOrchestratorMode};
use crate::services::agent_queue_service::{AgentQueueEntry, AgentQueueService};
use crate::services::automation_matching::{
    ChangeSet, MatchMode, MatchState, UpdateMatch, WorkLanded, current_fields, has_actor_condition, has_comment_condition, has_work_condition, matches_rule,
    update_match,
};
use crate::services::automation_validation::{parse_cooldown, validate_rules};
use crate::services::sprint_service::SprintService;
use crate::services::task_edit::TaskEdit;
use crate::services::task_service::{CommentContext, TaskService, TaskUpdateContext};
use crate::services::task_validation as validation;
use crate::storage::manager::Storage;
use crate::trust::{SkippedRun, TrustService};
use crate::types::{Priority, TaskChange, TaskStatus, TaskType, eq_letters};
use crate::utils::identity::resolve_me_alias;
use crate::utils::member::is_builtin_directive;
use crate::utils::tags::normalize_tags;
use crate::utils::time;
use jiff::SignedDuration;
use jiff::Timestamp;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::Instant;

const DEFAULT_AUTO_PROMPT: &str = "Work on this ticket using the provided context and agent instructions. Make concrete changes in the repo (code/config/tests), run or update relevant tests, and summarize what changed and how you verified it. If you are blocked or missing information, hand the ticket back as your instructions describe.";
const DEFAULT_MAX_ITERATIONS: u32 = 10;
/// How long an ended job counts for the loop guard.
const LOOP_GUARD_WINDOW: SignedDuration = SignedDuration::from_hours(24);

// ── Cooldown tracker ────────────────────────────────────────────────────────

/// Key: (rule identity, ticket_id).  Rule identity is the rule `name` if present,
/// otherwise its 0-based index in the automation file.
type CooldownKey = (String, String);

static COOLDOWN_STATE: std::sync::LazyLock<Mutex<HashMap<CooldownKey, Instant>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Return a stable identity string for a rule (name if present, else index).
fn rule_identity(rule: &AutomationRule, index: usize) -> String {
    rule.name.as_deref().map(|n| n.to_string()).unwrap_or_else(|| format!("__rule_{index}"))
}

/// Check whether the rule's cooldown allows firing on this ticket.
/// Returns `true` if the rule is allowed to fire (no cooldown or cooldown expired).
/// The last firing is remembered in memory and in a small state file, so
/// separate processes (cron `lotar automation run`, CLI edits) honour it
/// too (DEV-278).
fn cooldown_allows(rule: &AutomationRule, rule_key: &str, ticket_id: &str, tasks_dir: &Path) -> bool {
    let cooldown_str = match rule.cooldown.as_deref() {
        Some(s) => s,
        None => return true,
    };
    let duration = match parse_cooldown(cooldown_str) {
        Some(d) => d,
        None => return false, // Invalid hand-edited rules must not disable loop protection.
    };
    let key = (rule_key.to_string(), ticket_id.to_string());
    let map = COOLDOWN_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(last_fired) = map.get(&key)
        && last_fired.elapsed() < duration
    {
        return false;
    }
    drop(map);
    match cooldown_store::last_fired(tasks_dir, rule_key, ticket_id) {
        Some(at) => std::time::Duration::try_from(Timestamp::now().duration_since(at)).is_ok_and(|elapsed| elapsed >= duration),
        None => true,
    }
}

/// Record the current instant as the last-fired time for this rule+ticket.
fn cooldown_record(rule: &AutomationRule, rule_key: &str, ticket_id: &str, tasks_dir: &Path) {
    if rule.cooldown.is_some() {
        let key = (rule_key.to_string(), ticket_id.to_string());
        let mut map = COOLDOWN_STATE.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(key, Instant::now());
        drop(map);
        cooldown_store::record(tasks_dir, rule_key, ticket_id);
    }
}

/// Last-fired times of rules with a cooldown, shared by every process:
/// `<cache dir>/lotar/automation-cooldowns.json` (or the directory in
/// `LOTAR_AUTOMATION_STATE_DIR`), keyed by tasks directory, rule and ticket.
mod cooldown_store {
    use super::time;
    use crate::utils::time::Rfc3339;
    use jiff::Timestamp;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    const MAX_AGE_DAYS: i64 = 90;

    fn state_file() -> Option<PathBuf> {
        Some(crate::services::state_dir::automation()?.join("automation-cooldowns.json"))
    }

    fn entry_key(tasks_dir: &Path, rule: &str, ticket: &str) -> String {
        let dir = tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf());
        format!("{}\u{1f}{rule}\u{1f}{ticket}", dir.display())
    }

    fn with_state<T>(apply: impl FnOnce(&mut BTreeMap<String, String>) -> T) -> Option<T> {
        crate::services::locked_file::locked_json_file(&state_file()?, crate::services::locked_file::STATE_LOCK_WAIT, apply).ok()
    }

    pub(super) fn last_fired(tasks_dir: &Path, rule: &str, ticket: &str) -> Option<Timestamp> {
        let key = entry_key(tasks_dir, rule, ticket);
        with_state(|state| state.get(&key).cloned()).flatten().and_then(|raw| time::parse_rfc3339(&raw).ok())
    }

    pub(super) fn record(tasks_dir: &Path, rule: &str, ticket: &str) {
        let key = entry_key(tasks_dir, rule, ticket);
        let now = Timestamp::now();
        let _ = with_state(|state| {
            state.retain(|_, at| time::parse_rfc3339(at).is_ok_and(|at| now.duration_since(at) < time::days(MAX_AGE_DAYS)));
            state.insert(key, now.to_rfc3339());
        });
    }
}

/// Report a failed rule action (DEV-278): later rules still run, and the
/// failure is printed to stderr and sent as an `automation_failed` event.
fn rule_failure(tasks_dir: &Path, rule: &AutomationRule, rule_key: &str, ticket_id: &str, err: &LoTaRError) -> String {
    let name = rule_label(rule, rule_key);
    let message = format!("Automation rule '{name}' failed on {ticket_id}: {err}");
    eprintln!("[lotar][warn] {message}");
    crate::api_events::emit_failure(
        tasks_dir,
        &crate::api_events::ApiEvent { kind: "automation_failed".into(), data: serde_json::json!({"id": ticket_id, "rule": name, "message": err.to_string()}) },
    );
    message
}

fn rule_label(rule: &AutomationRule, rule_key: &str) -> String {
    rule.name.clone().unwrap_or_else(|| rule_key.to_string())
}

/// Times a job end's write runs again while another writer holds the lock.
const BUSY_RETRIES: u32 = if cfg!(test) { 1 } else { 10 };

/// A write refused because another writer held the storage lock: it didn't run.
fn is_busy(err: &LoTaRError) -> bool {
    matches!(err, LoTaRError::IoError(err) if err.kind() == std::io::ErrorKind::WouldBlock)
}

/// Run a job end's write again while the storage lock stays busy: many jobs
/// ending at once can hold it past its 2-second wait, and the rules and the
/// agent's recorded outcome were lost (DEV-467). A busy lock means the write
/// was not run; the action re-reads the ticket, so a rerun is safe. A
/// command's write waited long enough by itself (DEV-1614).
pub(crate) fn retry_while_busy<T>(mut write: impl FnMut() -> LoTaRResult<T>) -> LoTaRResult<T> {
    let mut retries = 0;
    loop {
        match write() {
            Err(err) if is_busy(&err) && retries < BUSY_RETRIES && crate::storage::safety::command_lock_wait().is_none() => {
                retries += 1;
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            result => return result,
        }
    }
}

fn failures_result(failures: &[String]) -> LoTaRResult<()> {
    if failures.is_empty() { Ok(()) } else { Err(LoTaRError::ValidationError(failures.join("; "))) }
}

/// Reset all cooldown state (useful for tests).
pub fn cooldown_reset() {
    let mut map = COOLDOWN_STATE.lock().unwrap_or_else(|e| e.into_inner());
    map.clear();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AutomationEvent {
    // Ticket events
    Created,
    Updated,
    Assigned,
    Commented,
    SprintChanged,
    ReleaseChanged,

    // Whole-ticket, sprint and release events (DEV-1038)
    Archived,
    Unarchived,
    Deleted,
    Restored,
    Moved,
    SprintStarted,
    SprintClosed,
    Released,

    // Job events
    JobStarted,
    JobCompleted,
    JobFailed,
    JobCancelled,
    /// A job stopped on a provider's usage limit or a pause of the queue and
    /// runs again later (DEV-584): no end rule ran, its retry runs them.
    JobPaused,

    // Started on purpose: `lotar automation run`, cron, "Run now" (DEV-241)
    Manual,

    // The ticket's last open prerequisite is done (DEV-385)
    Unblocked,

    // The budget planner's forecast leaves the provider's budget (DEV-1457)
    PlanDrift,

    // The agent queue stalled, and moves again (DEV-1479)
    QueueStall,
    QueueMoving,
    // A job start makes agent work run away: a profile loops, a ticket runs many jobs (DEV-1478)
    AgentAnomaly,
}

impl std::fmt::Display for AutomationEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Created => "created",
            Self::Updated => "updated",
            Self::Assigned => "assigned",
            Self::Commented => "commented",
            Self::SprintChanged => "sprint_changed",
            Self::ReleaseChanged => "release_changed",
            Self::Archived => "archived",
            Self::Unarchived => "unarchived",
            Self::Deleted => "deleted",
            Self::Restored => "restored",
            Self::Moved => "moved",
            Self::SprintStarted => "sprint_started",
            Self::SprintClosed => "sprint_closed",
            Self::Released => "released",
            Self::JobStarted => "job_started",
            Self::JobCompleted => "job_completed",
            Self::JobFailed => "job_failed",
            Self::JobCancelled => "job_cancelled",
            Self::JobPaused => "job_paused",
            Self::Manual => "manual",
            Self::Unblocked => "unblocked",
            Self::PlanDrift => "plan_drift",
            Self::QueueStall => "queue_stall",
            Self::QueueMoving => "queue_moving",
            Self::AgentAnomaly => "agent_anomaly",
        })
    }
}

impl std::str::FromStr for AutomationEvent {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "created" => Ok(Self::Created),
            "updated" => Ok(Self::Updated),
            "assigned" => Ok(Self::Assigned),
            "commented" => Ok(Self::Commented),
            "sprint_changed" => Ok(Self::SprintChanged),
            "release_changed" => Ok(Self::ReleaseChanged),
            "archived" => Ok(Self::Archived),
            "unarchived" => Ok(Self::Unarchived),
            "deleted" => Ok(Self::Deleted),
            "restored" => Ok(Self::Restored),
            "moved" => Ok(Self::Moved),
            "sprint_started" => Ok(Self::SprintStarted),
            "sprint_closed" => Ok(Self::SprintClosed),
            "released" => Ok(Self::Released),
            "job_started" | "job_start" => Ok(Self::JobStarted),
            "job_completed" | "complete" | "success" => Ok(Self::JobCompleted),
            "job_failed" | "error" | "failure" => Ok(Self::JobFailed),
            "job_cancelled" | "cancel" => Ok(Self::JobCancelled),
            "job_paused" | "pause" => Ok(Self::JobPaused),
            "manual" => Ok(Self::Manual),
            "unblocked" => Ok(Self::Unblocked),
            "plan_drift" => Ok(Self::PlanDrift),
            "queue_stall" => Ok(Self::QueueStall),
            "queue_moving" => Ok(Self::QueueMoving),
            "agent_anomaly" => Ok(Self::AgentAnomaly),
            _ => Err(format!(
                "Unknown event: '{}'. Expected: created, updated, assigned, commented, sprint_changed, release_changed, archived, unarchived, deleted, restored, moved, sprint_started, sprint_closed, released, job_started, job_completed, job_failed, job_cancelled, job_paused, manual, unblocked, plan_drift, queue_stall, queue_moving, agent_anomaly",
                s
            )),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AutomationJobContext {
    pub job_id: String,
    pub runner: String,
    pub agent: Option<String>,
    pub worktree_path: Option<String>,
    pub worktree_branch: Option<String>,
    /// What the job used, once it finished (for `${{agent.cost_usd}}` and friends).
    pub usage: Option<crate::api_types::AgentJobUsage>,
    /// The ticket's assignee once the job's start rules ran (empty: none;
    /// `None`: not known), so its end sees whether the ticket was moved on
    /// while it ran (DEV-566).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_at_start: Option<String>,
    /// Why a failed job failed, its last message (for `job: { error: ... }`
    /// conditions, DEV-617); `None` for a job that didn't fail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The provider the job runs on, also after a usage fallback (`claude`
    /// for `claudeAgent`), else its runner (DEV-835, DEV-1094), for
    /// `${{agent.provider}}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// The queue pause this job opened (`signing`, `disk`, `auth`), for
    /// `job: { pause: ... }` (DEV-835); `None` when it opened none, also
    /// when it joined an open one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause: Option<String>,
}

#[derive(Debug, Clone)]
struct AutomationActionContext {
    event: AutomationEvent,
    job: Option<AutomationJobContext>,
    previous: Option<TaskDTO>,
    comment: Option<crate::types::TaskComment>,
    /// The prerequisites an `unblocked` ticket waited for, all done now.
    unblocked_by: Vec<Prerequisite>,
    /// The rule's name, for reporting a skipped `run` (DEV-514).
    rule: String,
    /// The sprint or release of a `sprint_*` or `released` event
    /// (`sprint.id`, `release.version`), DEV-1038.
    vars: Vec<(String, String)>,
    /// The change that fired the rule named its assignee: the action's
    /// `set.assignee` is left out (DEV-1596).
    keep_assignee: bool,
}

impl AutomationActionContext {
    /// The context of `rule` firing on `event`, with no job, previous
    /// ticket, comment, prerequisites or variables.
    fn for_rule(event: AutomationEvent, rule: String) -> Self {
        Self { event, job: None, previous: None, comment: None, unblocked_by: Vec::new(), rule, vars: Vec::new(), keep_assignee: false }
    }
}

/// Fire the rules that match `task` for `events`, in rule order (DEV-1430):
/// each rule that matches and whose cooldown allows runs its action for
/// every event it handles, then its legacy `on.start` when `legacy_start`
/// (on the first event), and records its cooldown when any action ran.
/// `context` adds the event's own fields to [`AutomationActionContext::for_rule`].
/// The jobs of the rules go to `starts`, for [`start_agents`] once every rule
/// ran (DEV-2307).
/// Returns the failures; later rules still run after one fails.
#[expect(
    clippy::too_many_arguments,
    reason = "each event path passes its own ticket, changes, match mode and events; a struct for them would only rename the call"
)]
fn fire_rules(
    storage: &mut Storage,
    rules: &[AutomationRule],
    task: &TaskDTO,
    changes: &ChangeSet,
    mode: MatchMode,
    config: &ResolvedConfig,
    events: &[AutomationEvent],
    legacy_start: bool,
    starts: &mut AgentStarts,
    context: impl Fn(AutomationActionContext) -> AutomationActionContext,
) -> Vec<String> {
    let tasks_dir = storage.root_path.clone();
    let active_sprints = compute_active_sprint_ids(storage);
    let mut failures = Vec::new();
    for (rule_idx, rule) in rules.iter().enumerate() {
        // The actions come first: matching may ask git (`work` conditions).
        let mut actions: Vec<(AutomationEvent, &AutomationAction)> =
            events.iter().filter_map(|&event| resolve_action_for_event(&rule.on, event).map(|action| (event, action))).collect();
        if legacy_start && let Some(action) = rule.on.start.as_ref() {
            actions.push((events.first().copied().unwrap_or(AutomationEvent::Updated), action));
        }
        if actions.is_empty() || !matches_rule(rule, task, changes, mode, config, &active_sprints) {
            continue;
        }
        let rk = rule_identity(rule, rule_idx);
        if !cooldown_allows(rule, &rk, &task.id, &tasks_dir) {
            continue;
        }
        for &(event, action) in &actions {
            let action_context = context(AutomationActionContext::for_rule(event, rule_label(rule, &rk)));
            starts.save(storage, assigns(action) || action.run.is_some() || action.set.as_ref().is_some_and(|set| set.status.is_some()));
            if let Err(err) = apply_action(storage, task, config, action, &action_context, starts) {
                failures.push(rule_failure(&storage.root_path, rule, &rk, &task.id, &err));
            }
            starts.save(storage, false);
            #[cfg(test)]
            checkpoint_fault::exit_at("rule");
        }
        cooldown_record(rule, &rk, &task.id, &tasks_dir);
    }
    failures
}

#[derive(Debug, Clone)]
pub struct AutomationInspectResult {
    pub scope: AutomationScope,
    pub source: AutomationScope,
    pub scope_exists: bool,
    pub scope_yaml: String,
    pub effective_yaml: String,
    /// The version of the scope's file, for [`AutomationService::set_expecting`].
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationScope {
    Global,
    Home,
    Project,
    /// The shared rules of the instance that serves the folder (DEV-1031).
    Instance,
    BuiltIn,
}

impl AutomationScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            AutomationScope::Global => "global",
            AutomationScope::Home => "home",
            AutomationScope::Project => "project",
            AutomationScope::Instance => "instance",
            AutomationScope::BuiltIn => "built_in",
        }
    }
}

pub struct AutomationSetOutcome {
    pub updated: bool,
    pub validation: ValidationResult,
}

pub struct AutomationService;

impl AutomationService {
    pub fn inspect(tasks_dir: &Path, project: Option<&str>) -> LoTaRResult<AutomationInspectResult> {
        let config = resolve_config_for_project(tasks_dir, project)?;
        let scope = if project.is_some() { AutomationScope::Project } else { AutomationScope::Global };
        let (effective, source) = load_effective_automation(tasks_dir, project, Some(&config))?;
        // The scope's file is what the rule editor saves back, so it is read strictly (DEV-1165): the lenient
        // runtime load leaves out a rule with a key lotar doesn't know, and a save would delete that rule.
        let (scope_file, version) = automation_persistence::load_scope_strict(tasks_dir, project).map_err(|e| {
            LoTaRError::ValidationError(format!("The automation file doesn't parse: {e}. Fix it in the file; `lotar config validate` lists every problem"))
        })?;

        let scope_exists = scope_file.is_some();
        let scope_yaml = automation_persistence::to_canonical_yaml(&scope_file.unwrap_or_default())?;
        let effective_yaml = automation_persistence::to_canonical_yaml(&effective)?;

        Ok(AutomationInspectResult { scope, source, scope_exists, scope_yaml, effective_yaml, version })
    }

    /// A line saying the instance's shared rules are off or cut to a list for
    /// a project (else the repository), naming the file whose `shared:` says
    /// so (DEV-1305) and, for a list, which allowed rules an own rule of the
    /// same name replaces or turns off (DEV-1308); `None` when the folder
    /// takes them all or no instance serves it.
    pub fn shared_rules_note(tasks_dir: &Path, project: Option<&str>) -> LoTaRResult<Option<String>> {
        let (own, scope, shared) = load_own_and_shared_automation(tasks_dir, project)?;
        let (Some(shared), Some(setting)) = (shared, own.automation.shared()) else {
            return Ok(None);
        };
        let file = match (scope, project) {
            (AutomationScope::Project, Some(prefix)) => crate::utils::paths::project_automation_path(tasks_dir, prefix).display().to_string(),
            (AutomationScope::Global, _) => crate::utils::paths::global_automation_path(tasks_dir).display().to_string(),
            _ => automation_persistence::resolve_home_automation_path()?.display().to_string(),
        };
        let total = shared.automation.rules().len();
        Ok(match setting {
            crate::automation::types::SharedRules::All(true) => None,
            crate::automation::types::SharedRules::All(false) => {
                Some(format!("The instance's {total} shared automation rule(s) are off here: `shared: false` in {file}."))
            }
            crate::automation::types::SharedRules::Only(_) => {
                // An own rule with an allowed rule's name takes its place, as `merge_shared_rules` does (DEV-1308).
                let (mut allowed, mut replaced, mut off) = (Vec::new(), Vec::new(), Vec::new());
                for kept in shared.automation.rules().iter().filter(|rule| setting.keeps(rule.name.as_deref())) {
                    // A blank name, which `shared: [""]` keeps, names no own rule that could take its place.
                    let Some(name) = rule_name(kept) else {
                        allowed.push("a rule with a blank name".to_string());
                        continue;
                    };
                    match own.automation.rules().iter().find(|rule| rule_name(rule).as_deref() == Some(name.as_str())) {
                        Some(rule) if rule.enabled == Some(false) => off.push(name.clone()),
                        Some(_) => replaced.push(name.clone()),
                        None => {}
                    }
                    allowed.push(name);
                }
                let allowed = if allowed.is_empty() { "none".to_string() } else { allowed.join(", ") };
                let mut note = format!("Of the instance's {total} shared automation rule(s), `shared:` in {file} allows {allowed}.");
                let overrides: Vec<String> = [("replaces", replaced), ("turns off", off)]
                    .into_iter()
                    .filter(|(_, names)| !names.is_empty())
                    .map(|(verb, names)| format!("{verb} {}", names.join(", ")))
                    .collect();
                if !overrides.is_empty() {
                    note.push_str(&format!(" A rule of the same name here {}.", overrides.join(" and ")));
                }
                Some(note)
            }
        })
    }

    /// The rules that run for a project (else the repository): a rule that doesn't parse is skipped (DEV-1165).
    pub fn effective_rules(tasks_dir: &Path, project: Option<&str>) -> LoTaRResult<AutomationFile> {
        load_effective_automation(tasks_dir, project, None).map(|(file, _)| file)
    }

    /// Check the automation file of a scope (the project's, else the
    /// repository's) as saving it would; `None` when there is no file.
    pub fn validate_scope(tasks_dir: &Path, project: Option<&str>) -> LoTaRResult<Option<ValidationResult>> {
        let (file, _) = automation_persistence::load_scope_strict(tasks_dir, project)?;
        let Some(file) = file else {
            return Ok(None);
        };
        let config = resolve_config_for_project(tasks_dir, project)?;
        Ok(Some(validate_file(tasks_dir, project, &file, &config)))
    }

    /// Save the rules of a scope, whatever its file holds now.
    pub fn set(tasks_dir: &Path, project: Option<&str>, yaml: &str) -> LoTaRResult<AutomationSetOutcome> {
        Self::set_expecting(tasks_dir, project, yaml, None)
    }

    /// [`Self::set`], refused as a conflict when the scope's file is no longer
    /// the one with `expected_version` ([`AutomationInspectResult::version`]).
    pub fn set_expecting(tasks_dir: &Path, project: Option<&str>, yaml: &str, expected_version: Option<&str>) -> LoTaRResult<AutomationSetOutcome> {
        let file: AutomationFile = crate::utils::yaml::from_str(yaml).map_err(LoTaRError::from)?;
        let config = resolve_config_for_project(tasks_dir, project)?;
        let validation = validate_file(tasks_dir, project, &file, &config);
        if validation.has_errors() {
            return Err(LoTaRError::ValidationError(validation.to_string()));
        }

        let updated = automation_persistence::save_automation(tasks_dir, project, &file, expected_version)?;
        Ok(AutomationSetOutcome { updated, validation })
    }

    /// Prepare the check of an update of `task_id` (DEV-955): the first
    /// matching `updating` rule with `refuse` turns the update down with its
    /// text, so the CLI, the web UI, the REST API and other rules refuse
    /// alike. Runs no git: the check asks it only when a rule's answer
    /// depends on whether the ticket's work landed (DEV-1112), outside the
    /// task locks (DEV-815). `None` when no rule can refuse. With `no_actor`
    /// the change isn't the caller's own, and `actor` conditions see an
    /// unknown one (DEV-2298).
    pub fn prepare_update_check(storage: &Storage, task_id: &str, no_actor: bool) -> Option<Box<dyn crate::hooks::UpdateCheck>> {
        let project = crate::storage::TaskId::parse(task_id).map(|parsed| parsed.project).unwrap_or_default();
        Self::prepare_refusal_check(storage, &project, Some(task_id), no_actor)
    }

    /// [`Self::prepare_update_check`] for a ticket created in `project`
    /// (DEV-1463): its conditions see every set field as changed, and a new
    /// ticket has no work, so `work: { landed: true }` matches without git.
    pub fn prepare_create_check(storage: &Storage, project: &str, no_actor: bool) -> Option<Box<dyn crate::hooks::UpdateCheck>> {
        Self::prepare_refusal_check(storage, project, None, no_actor)
    }

    /// [`Self::prepare_update_check`] for a move of `task_id` to the project
    /// `target` (DEV-1992): the rules of `target` decide, as the ticket gets
    /// its values there; whether its work landed is asked of the old ID.
    pub fn prepare_move_check(storage: &Storage, task_id: &str, target: &str) -> Option<Box<dyn crate::hooks::UpdateCheck>> {
        Self::prepare_refusal_check(storage, target, Some(task_id), false)
    }

    /// Check an agent job someone starts on `task` (DEV-2298) as the update
    /// that assigns the ticket to `profile` would be, also when the ticket is
    /// already `profile`'s. `Err` when a refusal rule turns it down.
    pub fn check_job_start(storage: &Storage, task: TaskDTO, profile: &str, config: &ResolvedConfig) -> LoTaRResult<()> {
        let Some(check) = Self::prepare_update_check(storage, &task.id, false) else {
            return Ok(());
        };
        let assignee = format!("@{profile}");
        let next = TaskDTO { assignee: Some(assignee.clone()), ..task.clone() };
        let previous = TaskDTO { assignee: task.assignee.clone().filter(|current| !eq_letters(current, &assignee)), ..task };
        // A runner without a profile is an agent too: `@agent` matches it.
        let mut config = config.clone();
        config.agent_mut().agent_profiles.entry(profile.to_string()).or_default();
        let refusal = || check.check(storage, &|| (Some(previous.clone()), next.clone()), &config);
        match refusal() {
            Err(_) if check.ask_git(storage) => refusal(),
            result => result,
        }
    }

    /// The refusal check of an update of `task_id`, or of a new ticket.
    fn prepare_refusal_check(storage: &Storage, project: &str, task_id: Option<&str>, no_actor: bool) -> Option<Box<dyn crate::hooks::UpdateCheck>> {
        let project = (!project.is_empty()).then_some(project);
        // A configuration or automation file that can't be read fails the
        // update under the locks, as before.
        let rules = match load_effective_automation(&storage.root_path, project, None) {
            Ok((automation, _)) => automation
                .automation
                .rules()
                .iter()
                .filter_map(|rule| rule.on.updating.as_ref().and_then(|action| action.refuse.clone()).map(|text| (rule.clone(), text)))
                .collect::<Vec<_>>(),
            Err(err) => return Some(Box::new(RefusalCheck::Failed(err.to_string()))),
        };
        if rules.is_empty() {
            return None;
        }
        let asks_actor = !no_actor && rules.iter().any(|(rule, _)| has_actor_condition(rule));
        let actor = asks_actor.then(|| crate::utils::identity::resolve_current_user_for_project(Some(&storage.root_path), project)).flatten();
        let verified = asks_actor && crate::utils::job_identity::actor_verified(actor.as_deref());
        let work_landed = RefCell::new(task_id.is_none().then_some(Some(true)));
        Some(Box::new(RefusalCheck::Rules { task_id: task_id.map(str::to_string), actor, verified, rules, work_landed, wants_git: Cell::new(false) }))
    }

    /// Run the rules of a created or changed ticket. With `keep_assignee`
    /// none of them sets the assignee: the change named it (DEV-1596).
    pub fn apply_task_update(
        storage: &mut Storage,
        previous: Option<&TaskDTO>,
        current: &TaskDTO,
        config: &ResolvedConfig,
        keep_assignee: bool,
    ) -> LoTaRResult<()> {
        let mut starts = AgentStarts::default();
        let mut failures = Self::run_update_rules(storage, previous, current, config, keep_assignee, &mut starts, |storage, start, starts| {
            starts.add(storage, start);
        })?;
        failures.extend(start_agents(storage, &current.id, config, starts).1);
        failures_result(&failures)
    }

    /// The rules of [`Self::apply_task_update`]: `assigned` gets the job of an
    /// agent the change itself assigned, before they run. Returns their failures.
    fn run_update_rules(
        storage: &mut Storage,
        previous: Option<&TaskDTO>,
        current: &TaskDTO,
        config: &ResolvedConfig,
        keep_assignee: bool,
        starts: &mut AgentStarts,
        assigned: impl FnOnce(&Storage, Option<AgentStart>, &mut AgentStarts),
    ) -> LoTaRResult<Vec<String>> {
        let tasks_dir = storage.root_path.clone();
        let project = crate::storage::TaskId::parse(&current.id).map(|parsed| parsed.project).unwrap_or_default();
        let (automation, _) = load_effective_automation(&tasks_dir, if project.is_empty() { None } else { Some(project.as_str()) }, Some(config))?;
        let changes = ChangeSet::new(previous, current);

        // Implicit agent job queueing: when assignee changes to an agent profile, start a job
        let start = AgentStart::on_assignment(
            None,
            previous.and_then(|t| t.assignee.as_deref()),
            current.assignee.as_deref(),
            config,
            assignment_run_settings(&automation, current),
        );
        assigned(storage, start, starts);

        // Determine which events to fire
        let is_create = previous.is_none();
        let assignee_changed = previous.is_some() && previous.and_then(|t| t.assignee.as_deref()) != current.assignee.as_deref();
        let sprints_changed = previous.is_some() && previous.map(|t| &t.sprints) != Some(&current.sprints);
        let releases_changed = previous.is_some() && previous.map(|t| &t.releases) != Some(&current.releases);

        let events: Vec<AutomationEvent> = if is_create {
            vec![AutomationEvent::Created]
        } else {
            let mut evts = vec![AutomationEvent::Updated];
            if assignee_changed {
                evts.push(AutomationEvent::Assigned);
            }
            if sprints_changed {
                evts.push(AutomationEvent::SprintChanged);
            }
            if releases_changed {
                evts.push(AutomationEvent::ReleaseChanged);
            }
            evts
        };

        Ok(fire_rules(storage, automation.automation.rules(), current, &changes, MatchMode::OnChange, config, &events, true, starts, |context| {
            AutomationActionContext { previous: previous.cloned(), keep_assignee, ..context }
        }))
    }

    /// Fire automation rules for a comment being added to a task; `verified`
    /// when lotar knows who wrote it.
    pub fn apply_comment_event(
        storage: &mut Storage,
        task: &TaskDTO,
        comment: &crate::types::TaskComment,
        config: &ResolvedConfig,
        verified: bool,
    ) -> LoTaRResult<()> {
        let tasks_dir = storage.root_path.clone();
        let project = crate::storage::TaskId::parse(&task.id).map(|parsed| parsed.project).unwrap_or_default();
        let (automation, _) = load_effective_automation(&tasks_dir, if project.is_empty() { None } else { Some(project.as_str()) }, Some(config))?;
        let changes = ChangeSet::commented(task, Some(comment), verified);
        let mut starts = AgentStarts::default();
        let mut failures = fire_rules(
            storage,
            automation.automation.rules(),
            task,
            &changes,
            MatchMode::Current,
            config,
            &[AutomationEvent::Commented],
            false,
            &mut starts,
            |context| AutomationActionContext { comment: Some(comment.clone()), ..context },
        );
        failures.extend(start_agents(storage, &task.id, config, starts).1);
        failures_result(&failures)
    }

    /// Called after every committed update (DEV-385): when `current` went
    /// from open to done, by its own project's policy, fire `unblocked` on
    /// each open dependent whose prerequisites are all done now. A job
    /// `current` itself held back for its prerequisites is dropped: the
    /// ticket needs it no more (DEV-637).
    pub(crate) fn fire_unblocked_dependents(storage: &mut Storage, previous: &TaskDTO, current: &TaskDTO) {
        let is_done = |task: &TaskDTO| task.task_state.as_ref().is_some_and(|state| state.is_done);
        if is_done(previous) || !is_done(current) {
            return;
        }
        if let Err(err) = AgentQueueService::take_parked(&storage.root_path, &current.id) {
            report_automation_failure(
                &storage.root_path,
                &current.id,
                "done",
                &format!("Could not drop the job that waited for the prerequisites ({err}): remove it with `lotar agent queue remove {}`", current.id),
            );
        }
        let mut dependents: Vec<String> = current.relationships.blocks.clone();
        for (id, task) in storage.search_shared(&crate::storage::TaskFilter::default()) {
            if task.deleted_at.is_none()
                && task.moved_to.is_none()
                && task.relationships.depends_on.iter().any(|dep| crate::storage::identity::aliases_match(dep, &current.id))
                && !dependents.iter().any(|known| crate::storage::identity::aliases_match(known, &id))
            {
                dependents.push(id);
            }
        }
        for id in dependents {
            Self::unblock_dependent(storage, &id, Some(current));
        }
        // Under a `lotar serve` instance, the tickets of the other folders it
        // serves that depend on this one as `repo:ID` unblock too (DEV-1145).
        for folder in crate::config::instance::other_served(&storage.root_path) {
            let Some(mut other) = Storage::try_open(&folder) else {
                continue;
            };
            let here = storage.root_path.canonicalize().unwrap_or_else(|_| storage.root_path.clone());
            let mut repos: HashMap<String, bool> = HashMap::new();
            let mut names_current = |dep: &str| {
                let Some((repo, id)) = crate::services::external_tasks::parse(dep) else {
                    return false;
                };
                crate::storage::identity::aliases_match(&id, &current.id)
                    && *repos.entry(repo).or_insert_with_key(|repo| {
                        crate::services::external_tasks::tasks_dir(&folder, repo).ok().and_then(|path| path.canonicalize().ok()).as_ref() == Some(&here)
                    })
            };
            let dependents: Vec<String> = other
                .search_shared(&crate::storage::TaskFilter::default())
                .into_iter()
                .filter(|(_, task)| task.deleted_at.is_none() && task.moved_to.is_none() && task.relationships.depends_on.iter().any(|dep| names_current(dep)))
                .map(|(id, _)| id)
                .collect();
            for id in dependents {
                Self::unblock_dependent(&mut other, &id, None);
            }
        }
    }

    /// Fire `unblocked` on the open dependent `id` once all its
    /// prerequisites are done; `current` is the local one that just was.
    fn unblock_dependent(storage: &mut Storage, id: &str, current: Option<&TaskDTO>) {
        let Ok(dependent) = TaskService::get(storage, id, None) else {
            return;
        };
        if dependent.task_state.as_ref().is_some_and(|state| state.is_done) {
            return;
        }
        match find_blocked_dependencies(storage, &dependent) {
            Ok(open) if open.is_empty() => {}
            Ok(_) => return,
            Err(err) => {
                report_automation_failure(&storage.root_path, &dependent.id, "unblocked", &format!("its prerequisites could not be checked: {err}"));
                return;
            }
        }
        let mut by = prerequisites_of(storage, &dependent);
        if let Some(current) = current {
            by.retain(|dep| !crate::storage::identity::aliases_match(&dep.id, &current.id));
            by.push(Prerequisite::from(current));
        }
        // A held-back job continues the ticket itself; the rules are for
        // tickets that wait without one.
        if resume_parked_job(storage, &dependent.id) {
            return;
        }
        // Each failed rule already reported itself (rule_failure).
        let _ = Self::apply_unblocked_event(storage, &dependent.id, &by);
    }

    /// Fire the `unblocked` rules of `dependent_id` (DEV-385); `by` are the
    /// prerequisites it waited for, for `${{unblocked.by}}`.
    pub fn apply_unblocked_event(storage: &mut Storage, dependent_id: &str, by: &[Prerequisite]) -> LoTaRResult<()> {
        let tasks_dir = storage.root_path.clone();
        let project = crate::storage::TaskId::parse(dependent_id).map(|parsed| parsed.project).unwrap_or_default();
        let config = resolve_config_for_project(&tasks_dir, Some(&project))?;
        let task = TaskService::get(storage, dependent_id, None)?;
        let (automation, _) = load_effective_automation(&tasks_dir, Some(project.as_str()), Some(&config))?;
        let mut starts = AgentStarts::default();
        let mut failures = fire_rules(
            storage,
            automation.automation.rules(),
            &task,
            &ChangeSet::empty(&task),
            MatchMode::Current,
            &config,
            &[AutomationEvent::Unblocked],
            false,
            &mut starts,
            |context| AutomationActionContext { unblocked_by: by.to_vec(), ..context },
        );
        failures.extend(start_agents(storage, &task.id, &config, starts).1);
        failures_result(&failures)
    }

    /// Fire the rules of a whole-ticket, sprint or release event (DEV-1038)
    /// on `task`, matched on the ticket as it is. `previous` is the ticket
    /// before a move; `vars` name the sprint or release.
    pub fn apply_task_event(
        storage: &mut Storage,
        event: AutomationEvent,
        task: &TaskDTO,
        previous: Option<&TaskDTO>,
        vars: &[(&str, String)],
    ) -> LoTaRResult<()> {
        let tasks_dir = storage.root_path.clone();
        let project = crate::storage::TaskId::parse(&task.id).map(|parsed| parsed.project).unwrap_or_default();
        let config = resolve_config_for_project(&tasks_dir, Some(&project))?;
        let (automation, _) = load_effective_automation(&tasks_dir, Some(project.as_str()), Some(&config))?;
        let mut starts = AgentStarts::default();
        let mut failures = fire_rules(
            storage,
            automation.automation.rules(),
            task,
            &ChangeSet::empty(task),
            MatchMode::Current,
            &config,
            &[event],
            false,
            &mut starts,
            |context| AutomationActionContext {
                previous: previous.cloned(),
                vars: vars.iter().map(|(key, value)| ((*key).to_string(), value.clone())).collect(),
                ..context
            },
        );
        failures.extend(start_agents(storage, &task.id, &config, starts).1);
        failures_result(&failures)
    }

    pub fn apply_job_event(tasks_dir: &Path, ticket_id: &str, event: AutomationEvent, job_context: Option<AutomationJobContext>) -> LoTaRResult<()> {
        match job_event_inputs(tasks_dir, ticket_id, is_job_end(event)) {
            Ok(inputs) => Self::apply_job_event_with(tasks_dir, ticket_id, event, job_context, inputs),
            // A job end whose config or ticket can't be read yet is kept,
            // with its outcome, and runs at a later look (DEV-1201).
            Err(err) => match job_context.filter(|_| is_job_end(event)) {
                Some(job) => Err(match keep_job_end(tasks_dir, ticket_id, event, job) {
                    Ok(()) => LoTaRError::ValidationError(format!("{err}; the end rules wait and run once the ticket and its config can be read")),
                    Err(keep) => LoTaRError::ValidationError(format!("{err}; keeping the job end failed too: {keep}")),
                }),
                None => Err(err),
            },
        }
    }

    fn apply_job_event_with(
        tasks_dir: &Path,
        ticket_id: &str,
        event: AutomationEvent,
        job_context: Option<AutomationJobContext>,
        inputs: JobEventInputs,
    ) -> LoTaRResult<()> {
        let JobEventInputs { config, task, automation } = inputs;
        let mut storage = Storage::new(tasks_dir);
        // A status/assignee set while the job ran is the job's outcome
        // (DEV-320): it replaces those fields of the end rules' `set`.
        let ending_job = job_context.as_ref().filter(|_| is_job_end(event)).map(|job| job.job_id.clone());
        let mut action_context = AutomationActionContext { job: job_context, ..AutomationActionContext::for_rule(event, String::new()) };
        let mut failures: Vec<String> = Vec::new();

        // A ticket reassigned while the job ran (a rule the agent ran, such
        // as `lotar automation run`) is in its next stage already: the end
        // rules would advance it a second time (DEV-566).
        let moved = ending_job.is_some() && action_context.job.as_ref().is_some_and(|job| reassigned_during_job(job, task.assignee.as_deref()));
        let rules = if moved { &[][..] } else { automation.automation.rules() };

        let active_sprints = compute_active_sprint_ids(&storage);
        let outcome = ending_job.as_deref().and_then(|job_id| crate::services::agent_active_jobs::peek_outcome(tasks_dir, job_id));
        let changes = ChangeSet::job_event(&task, action_context.job.as_ref(), outcome.as_ref());
        let mut actions = Vec::new();
        for (rule_idx, rule) in rules.iter().enumerate() {
            if !matches_rule(rule, &task, &changes, MatchMode::Current, &config, &active_sprints) {
                continue;
            }
            let rk = rule_identity(rule, rule_idx);
            if !cooldown_allows(rule, &rk, ticket_id, tasks_dir) {
                continue;
            }
            if let Some(action) = resolve_action_for_event(&rule.on, event) {
                actions.push((rule, rk, action));
            }
        }
        let rule_assigns = actions.iter().any(|(_, _, action)| action.set.as_ref().is_some_and(|set| set.assignee.is_some()));
        let recorded = outcome.and_then(|outcome| without_agent_reporter_hand_back(outcome, task.reporter.as_deref(), rule_assigns));

        // A paused job's rules have no checkpoint: none runs twice, so an
        // exit from here on drops those that didn't run.
        if let Some(job) = action_context.job.as_ref().filter(|_| event == AutomationEvent::JobPaused) {
            drop_job_end(tasks_dir, &job.job_id);
        }
        let mut end_actions = Vec::new();
        let mut end_rules = Vec::new();
        let mut starts = AgentStarts::default();
        for (rule, rk, action) in actions {
            let action = without_outcome_fields(action, recorded.as_ref());
            action_context.rule = rule_label(rule, &rk);
            if ending_job.is_some() {
                end_actions.push((action_context.rule.clone(), action.into_owned()));
                end_rules.push((rule, rk));
                continue;
            }
            if let Err(err) = retry_while_busy(|| apply_action(&mut storage, &task, &config, &action, &action_context, &mut starts)) {
                failures.push(rule_failure(tasks_dir, rule, &rk, ticket_id, &err));
            }
            cooldown_record(rule, &rk, ticket_id, tasks_dir);
        }
        failures.extend(start_agents(&mut storage, ticket_id, &config, starts).1);

        // Only once their checkpoint is saved: an exit before that leaves
        // these rules to the next look, which a cooldown would hold back.
        let start_cooldowns = || {
            for (rule, rk) in &end_rules {
                cooldown_record(rule, rk, ticket_id, tasks_dir);
            }
        };
        if let Some(job_id) = ending_job.as_deref() {
            let steps = end_action_steps(&end_actions);
            let pending = PendingEndAction {
                current: task.clone(),
                event,
                job: action_context.job.clone(),
                rule_assigns,
                before: None,
                rule_moves: false,
                steps,
                starts: Vec::new(),
                queue: None,
            };
            if let Err(err) = apply_durable_end_action(&mut storage, &config, pending, job_id, start_cooldowns) {
                failures.push(format!("End rules for {ticket_id}: {err}"));
            }
        }

        #[cfg(test)]
        action_read_barrier::pause();

        // The rules have run: end the job's guard and apply the outcome,
        // including anything recorded while they ran. While steps of the
        // end rules wait in their checkpoint, the outcome waits behind them
        // (DEV-543), so `previous` is the ticket after every end rule.
        let taken = ending_job.as_deref().and_then(|job_id| {
            let outcome = crate::services::agent_active_jobs::end_and_take_outcome(tasks_dir, job_id, ticket_id, |outcome| {
                without_agent_reporter_hand_back(outcome, task.reporter.as_deref(), rule_assigns)
            });
            drop_job_end(tasks_dir, job_id);
            Some((job_id, outcome?))
        });
        if let Some((job_id, outcome)) = taken {
            if end_action_path(tasks_dir, job_id).exists() || is_unsaved_end_action(tasks_dir, job_id) {
                crate::services::agent_active_jobs::defer_outcome(tasks_dir, job_id);
                failures.push(format!("Outcome recorded during job {job_id} for {ticket_id} waits for its end rules; the next worker or server applies it"));
            } else {
                match retry_while_busy(|| apply_job_outcome(&mut storage, ticket_id, &config, &outcome, None)) {
                    Err(err) if is_busy(&err) => {
                        crate::services::agent_active_jobs::defer_outcome(tasks_dir, job_id);
                        failures.push(format!("Outcome recorded during job {job_id} for {ticket_id} failed: {err}; the next worker or server applies it"));
                    }
                    result => {
                        crate::services::agent_active_jobs::settle_outcome(tasks_dir, job_id);
                        if let Err(err) = result {
                            failures.push(format!("Outcome recorded during job {job_id} for {ticket_id} failed: {err}"));
                        }
                    }
                }
            }
        }
        failures_result(&failures)
    }

    /// Apply the outcomes that job ends left pending (DEV-467): the storage
    /// lock stayed busy, or their process exited first. Runs as a worker or
    /// server looks for orphaned jobs; a lock still busy waits for the next look.
    pub fn apply_pending_outcomes(tasks_dir: &Path) {
        replay_end_actions(tasks_dir);
        Self::replay_kept_job_ends(tasks_dir);
        for pending in crate::services::agent_active_jobs::pending_outcomes(tasks_dir) {
            let job_id = &pending.outcome.holder;
            // A kept end would hand its outcome on again once this one is applied (DEV-2056).
            if end_action_path(tasks_dir, job_id).exists() || is_unsaved_end_action(tasks_dir, job_id) || kept_job_end_path(tasks_dir, job_id).exists() {
                continue;
            }
            let project = crate::storage::TaskId::parse(&pending.ticket_id).map(|parsed| parsed.project).unwrap_or_default();
            // A config that can't be read yet keeps the outcome for the next look (DEV-1201).
            let Ok(config) = resolve_config_strict(tasks_dir, &project) else {
                continue;
            };
            let Some((_lock, pending)) = crate::services::agent_active_jobs::lock_pending(tasks_dir, job_id) else {
                continue;
            };
            let result = apply_job_outcome(&mut Storage::new(tasks_dir), &pending.ticket_id, &config, &pending.outcome, pending.before.as_ref());
            if result.as_ref().is_err_and(is_busy) {
                crate::services::agent_active_jobs::defer_outcome(tasks_dir, &pending.outcome.holder);
            } else {
                crate::services::agent_active_jobs::settle_outcome(tasks_dir, &pending.outcome.holder);
            }
        }
    }

    /// Run the job ends kept because their config or ticket couldn't be read
    /// (DEV-1201) or their process exited first (DEV-2039), once all of it reads again: their end rules, then their
    /// outcome, as the job's end would have. A ticket gone drops its end. The
    /// end stays on disk until its outcome is taken, so an exit on the way
    /// leaves what is open to the next look (DEV-2056).
    fn replay_kept_job_ends(tasks_dir: &Path) {
        let dir = kept_job_ends_dir(tasks_dir);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            let Some(name) = path.file_stem().and_then(|name| name.to_str()).filter(|_| path.extension().is_some_and(|ext| ext == "json")) else {
                continue;
            };
            let Ok(_lock) = crate::storage::safety::acquire_storage_lock(&dir, name) else {
                continue;
            };
            // Asked before the end is read: a checkpoint that finishes in
            // between has noted itself in the end by then.
            let checkpointed = end_actions_dir(tasks_dir).join(format!("{name}.json")).exists();
            let Some(kept) = std::fs::read_to_string(&path).ok().and_then(|json| serde_json::from_str::<KeptJobEnd>(&json).ok()) else {
                continue;
            };
            if let Some(rules) = &kept.saved_rules {
                let outcome = kept.outcome.and_then(|outcome| without_agent_reporter_hand_back(outcome, rules.reporter.as_deref(), rules.assign));
                match crate::services::agent_active_jobs::leave_outcome(tasks_dir, &kept.job.job_id, &kept.ticket_id, outcome) {
                    Ok(()) => drop_job_end(tasks_dir, &kept.job.job_id),
                    Err(err) => eprintln!("The outcome recorded during job {} for {} waits for the next look: {err}", kept.job.job_id, kept.ticket_id),
                }
                continue;
            }
            // Its rules are in the checkpoint, which hasn't noted that yet.
            if checkpointed {
                continue;
            }
            let inputs = match job_event_inputs(tasks_dir, &kept.ticket_id, true) {
                Ok(inputs) => inputs,
                Err(LoTaRError::TaskNotFound(_)) if ticket_gone(tasks_dir, &kept.ticket_id) => {
                    eprintln!("End rules of job {} dropped: {} no longer exists", kept.job.job_id, kept.ticket_id);
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                Err(_) => continue,
            };
            if let Some(outcome) = &kept.outcome
                && let Err(err) = crate::services::agent_active_jobs::restore_outcome(tasks_dir, outcome)
            {
                eprintln!("End rules for {}: restoring the outcome of job {} failed: {err}", kept.ticket_id, kept.job.job_id);
                continue;
            }
            // The review's verdict its job's end couldn't read (DEV-1375):
            // tagged first, the inputs read the ticket again.
            crate::services::agent_job_service::tag_kept_review_verdict(tasks_dir, &kept.ticket_id, kept.event, &kept.job);
            let inputs = job_event_inputs(tasks_dir, &kept.ticket_id, true).unwrap_or(inputs);
            if let Err(err) = Self::apply_job_event_with(tasks_dir, &kept.ticket_id, kept.event, Some(kept.job), inputs) {
                eprintln!("End rules for {}: {err}", kept.ticket_id);
            }
        }
    }

    /// Whether an automation rule moves this ticket when its agent job ends,
    /// judged on the ticket as it is now (the assignee that started the job).
    pub fn handles_job_end(tasks_dir: &Path, ticket_id: &str) -> bool {
        let project_prefix = crate::storage::TaskId::parse(ticket_id).map(|parsed| parsed.project).unwrap_or_default();
        let Ok(config) = resolve_config_for_project(tasks_dir, Some(&project_prefix)) else {
            return false;
        };
        let storage = Storage::new(tasks_dir);
        let Ok(task) = TaskService::get(&storage, ticket_id, None) else {
            return false;
        };
        let Ok((automation, _)) = load_effective_automation(tasks_dir, Some(project_prefix.as_str()), Some(&config)) else {
            return false;
        };
        let active_sprints = compute_active_sprint_ids(&storage);
        // A job that completes with no status recorded (DEV-1914).
        let changes = ChangeSet::job_event(&task, None, None);
        automation
            .automation
            .rules()
            .iter()
            .any(|rule| rule.on.job_completed.is_some() && matches_rule(rule, &task, &changes, MatchMode::Current, &config, &active_sprints))
    }

    /// Simulate automation rules without applying changes
    pub fn simulate(tasks_dir: &Path, ticket_id: &str, event: AutomationEvent) -> LoTaRResult<SimulateResult> {
        let project_prefix = project_of(tasks_dir, ticket_id);
        let config = resolve_config_for_project(tasks_dir, Some(&project_prefix))?;
        let storage = Storage::new(tasks_dir);
        let task = TaskService::get(&storage, ticket_id, None)?;
        let (automation, _) = load_effective_automation(tasks_dir, Some(project_prefix.as_str()), Some(&config))?;
        Self::simulate_rules(&storage, &task, &config, automation.automation.rules(), event)
    }

    /// [`Self::simulate`] for one rule that is not saved yet, e.g. the rule
    /// being edited in the web UI (DEV-241). A rule that is switched off is
    /// simulated anyway: the editor shows what it would do once on.
    pub fn simulate_rule(tasks_dir: &Path, ticket_id: &str, event: AutomationEvent, rule: &AutomationRule) -> LoTaRResult<SimulateResult> {
        let project_prefix = project_of(tasks_dir, ticket_id);
        let config = resolve_config_for_project(tasks_dir, Some(&project_prefix))?;
        let storage = Storage::new(tasks_dir);
        let task = TaskService::get(&storage, ticket_id, None)?;
        let mut rule = rule.clone();
        rule.enabled = None;
        Self::simulate_rules(&storage, &task, &config, std::slice::from_ref(&rule), event)
    }

    fn simulate_rules(
        storage: &Storage,
        task: &TaskDTO,
        config: &ResolvedConfig,
        rules: &[AutomationRule],
        event: AutomationEvent,
    ) -> LoTaRResult<SimulateResult> {
        let active_sprints = compute_active_sprint_ids(storage);
        // Rules that only an update changing several fields at once fires.
        let mut skipped: Vec<String> = Vec::new();
        // Like a real event (DEV-477): every rule is matched on the ticket as
        // it was, and each matching rule acts on the result of the ones before.
        let mut matched_rules = Vec::new();
        let mut task_after = task.clone();
        let mut warnings: Vec<String> = Vec::new();

        for (rule_idx, rule) in rules.iter().enumerate() {
            let mut notes = Vec::new();
            // Change events match the way a real update does (DEV-362).
            let matched = match event {
                AutomationEvent::Created => matches_rule(rule, task, &ChangeSet::new(None, task), MatchMode::OnChange, config, &active_sprints),
                AutomationEvent::Updated | AutomationEvent::Assigned | AutomationEvent::SprintChanged | AutomationEvent::ReleaseChanged => {
                    let base: &[&str] = if matches!(event, AutomationEvent::Assigned) { &["assignee"] } else { &[] };
                    match update_match(rule, task, base, config, &active_sprints) {
                        UpdateMatch::Always => true,
                        UpdateMatch::OneOf(fields) => {
                            notes.push(format!("Matches only when {} changes in the same update.", fields.join(" or ")));
                            true
                        }
                        UpdateMatch::Together(fields) => {
                            if resolve_action_for_event_with_fallback(&rule.on, event).is_some() {
                                let name = rule.name.clone().unwrap_or_else(|| format!("Rule {}", rule_idx + 1));
                                skipped.push(format!(
                                    "{name}: matches only when {} change in the same update; a change of one of them alone does not fire it.",
                                    join_and(&fields)
                                ));
                            }
                            false
                        }
                        UpdateMatch::Never => false,
                    }
                }
                // The latest comment stands in for the new one (DEV-383), as
                // one whose author is verified.
                AutomationEvent::Commented => matches_rule(
                    rule,
                    task,
                    &ChangeSet::commented(task, task.comments.iter().rfind(|comment| !comment.is_deleted()), true),
                    MatchMode::Current,
                    config,
                    &active_sprints,
                ),
                _ => matches_rule(rule, task, &ChangeSet::empty(task), MatchMode::Current, config, &active_sprints),
            };
            if !matched {
                continue;
            }
            if matches!(event, AutomationEvent::Commented) && has_comment_condition(rule) {
                match task.comments.iter().rfind(|comment| !comment.is_deleted()).and_then(|comment| comment.author.as_deref()) {
                    Some(author) => notes.push(format!("Checked against the latest comment, by {author}.")),
                    None => notes.push("Checked against the latest comment, which has no author.".to_string()),
                }
            }
            let now = current_fields(rule);
            if !now.is_empty()
                && matches!(
                    event,
                    AutomationEvent::Created
                        | AutomationEvent::Updated
                        | AutomationEvent::Assigned
                        | AutomationEvent::SprintChanged
                        | AutomationEvent::ReleaseChanged
                )
            {
                notes.push(format!("Checked on the ticket as it is now: {}.", now.join(", ")));
            }
            if let Some(action) = resolve_action_for_event_with_fallback(&rule.on, event) {
                let mut preview = PreviewContext::new(task);
                if event == AutomationEvent::Unblocked {
                    // The ticket's prerequisites stand in for the ones that just finished.
                    let by = prerequisites_of(storage, task);
                    preview.tmpl = std::mem::take(&mut preview.tmpl).with_unblocked(&by);
                }
                task_after = simulate_action(task, &task_after, action, config, storage, &mut preview);
                let name = rule.name.clone().unwrap_or_else(|| format!("Rule {}", rule_idx + 1));
                matched_rules.push((name, action, preview, notes));
            }
        }
        // Described last: a job starts with the ticket every rule left (DEV-2307).
        let matched_rules: Vec<SimulatedRule> = matched_rules
            .into_iter()
            .map(|(name, action, mut preview, mut notes)| {
                preview.at_start = TemplateContext::from_task(&task_after);
                let actions = describe_action(action, task, event, config, &mut preview);
                notes.extend(preview.into_warnings());
                warnings.extend(notes.iter().cloned());
                SimulatedRule { name, actions, warnings: notes }
            })
            .collect();
        if matched_rules.is_empty() {
            return Ok(SimulateResult { matched: false, rules: vec![], actions: vec![], task_after: None, warnings: skipped });
        }
        let actions = matched_rules.iter().flat_map(|rule| rule.actions.iter().cloned()).collect();
        Ok(SimulateResult { matched: true, rules: matched_rules, actions, task_after: Some(task_after), warnings })
    }
}

/// One rule acting on one task in a manual run (DEV-241).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ManualRunEntry {
    pub rule: String,
    pub task: String,
    /// What the action does (or would do, in a dry run).
    pub actions: Vec<SimulatedAction>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Why the action failed; the run carries on with the next task.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The outcome of [`AutomationService::run_manual`].
#[derive(Debug, Clone, serde::Serialize)]
pub struct ManualRunReport {
    pub dry_run: bool,
    /// Rules with an `on.manual` action that were considered, and
    /// `unblocked` rules run on tickets whose prerequisites are done (DEV-388, DEV-663).
    /// Epics closed because all their children are finished report as
    /// `epic-close` (DEV-1063).
    pub rules: Vec<String>,
    /// How many tasks were checked against them.
    pub checked: usize,
    pub entries: Vec<ManualRunEntry>,
}

impl AutomationService {
    /// Run the `on.manual` actions of the named rules (or of every rule that
    /// has one) on each task they match right now (DEV-241). This is how
    /// automations run on a schedule: from cron, `lotar automation run`.
    /// `query` narrows the tasks with the search syntax of `lotar list`.
    /// Each task's own project rules apply; disabled rules never run.
    ///
    /// `check` gets the very tasks the rules run on, before the first action,
    /// and its error stops the run (DEV-2063).
    pub fn run_manual(
        storage: &mut Storage,
        rule_names: &[String],
        query: Option<&str>,
        dry_run: bool,
        check: impl FnOnce(&[(String, TaskDTO)]) -> LoTaRResult<()>,
    ) -> LoTaRResult<ManualRunReport> {
        let tasks_dir = storage.root_path.clone();
        let base = resolve_config_for_project(&tasks_dir, None)?;
        let _least_busy = LeastBusyMemo::new();
        // One listing of the tasks dir's parent for the run (DEV-1099).
        let _roots = crate::storage::locator::TaskRootsMemo::open();
        // One listing of each project's files for the ID lookups (DEV-1565).
        let _files = crate::storage::layout::TaskFilesMemo::open();
        // One relationship inventory, read again after a write (DEV-1117).
        let _dependencies = crate::services::relationships::DependencyMemo::open();
        // One listing for the whole run: reading each task on its own
        // reloaded the sprints and walked the project tree per task, which
        // took minutes in a repo with hundreds of tasks (DEV-400).
        let tasks: Vec<(String, TaskDTO)> = match query.map(str::trim).filter(|q| !q.is_empty()) {
            Some(search) => {
                crate::services::task_list::select(storage, &base, &tasks_dir, search).map_err(|err| LoTaRError::ValidationError(err.cli_message()))?
            }
            None => TaskService::list(storage, &crate::api_types::TaskListFilter::default()),
        };
        check(&tasks)?;
        let checked = tasks.len();
        let wanted: Vec<String> = rule_names.iter().map(|name| name.trim().to_lowercase()).filter(|name| !name.is_empty()).collect();
        let active_sprints = compute_active_sprint_ids(storage);
        let mut rules_seen: Vec<String> = Vec::new();
        let mut found: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut entries = Vec::new();
        let mut cache: HashMap<String, (ResolvedConfig, AutomationFile)> = HashMap::new();
        let written = crate::storage::write_log::WriteLog::open();

        for (_, mut task) in tasks {
            if written.wrote(&task.id) {
                // An earlier action in this run changed it (closing a task
                // fires its dependents' `unblocked` rules): match what it is
                // now, not the listing (DEV-410).
                match TaskService::get(storage, &task.id, None) {
                    Ok(current) => task = current,
                    Err(_) => continue,
                }
            } else {
                // As a single read would: tombstones stay out, links to moved
                // tasks show their current IDs.
                if task.deleted_at.is_some() {
                    continue;
                }
                crate::storage::moves::current_relationships(&active_sprints.moves, &mut task.relationships);
            }
            let mut changed = false;
            let mut starts = AgentStarts::default();
            let first_entry = entries.len();
            let project = crate::storage::TaskId::parse(&task.id).map(|parsed| parsed.project).unwrap_or_default();
            if !cache.contains_key(&project) {
                let config = resolve_config_for_project(&tasks_dir, Some(&project))?;
                let (file, _) = load_effective_automation(&tasks_dir, Some(&project), None)?;
                cache.insert(project.clone(), (config, file));
            }
            // Borrowed: a clone per task was a tenth of a dry run (DEV-1119).
            let (config, file) = cache.get(&project).expect("cached above");
            for (index, rule) in file.automation.rules().iter().enumerate() {
                if rule.on.manual.is_none() && rule.on.unblocked.is_none() {
                    continue;
                }
                let name = rule.name.clone().unwrap_or_else(|| format!("Rule {}", index + 1));
                if !wanted.is_empty() && !wanted.contains(&name.to_lowercase()) {
                    continue;
                }
                found.insert(name.to_lowercase());
                if !rule.is_enabled() {
                    continue;
                }
                if !rules_seen.contains(&name) {
                    rules_seen.push(name.clone());
                }
                let Some(action) = rule.on.manual.as_ref() else {
                    continue;
                };
                let changes = ChangeSet::empty(&task);
                if !matches_rule(rule, &task, &changes, MatchMode::Current, config, &active_sprints) {
                    continue;
                }
                let key = rule_identity(rule, index);
                if !dry_run && !cooldown_allows(rule, &key, &task.id, &tasks_dir) {
                    continue;
                }
                let mut preview = PreviewContext::new(&task);
                let actions = describe_action(action, &task, AutomationEvent::Manual, config, &mut preview);
                let mut entry = ManualRunEntry {
                    rule: name.clone(),
                    task: task.id.clone(),
                    actions,
                    warnings: if dry_run { preview.into_warnings() } else { Vec::new() },
                    error: None,
                };
                if !dry_run {
                    let context = AutomationActionContext {
                        event: AutomationEvent::Manual,
                        job: None,
                        previous: None,
                        comment: None,
                        unblocked_by: Vec::new(),
                        rule: name.clone(),
                        vars: Vec::new(),
                        keep_assignee: false,
                    };
                    match apply_action(storage, &task, config, action, &context, &mut starts) {
                        Ok(note) => {
                            entry.warnings.extend(note);
                            changed = true;
                            cooldown_record(rule, &key, &task.id, &tasks_dir);
                        }
                        Err(err) => entry.error = Some(err.to_string()),
                    }
                }
                entries.push(entry);
            }
            start_for_entries(storage, &task.id, config, starts, &mut entries[first_entry..]);
            entries.extend(Self::run_unblocked(storage, &task, changed, config, file, &wanted, dry_run));
            if wanted.is_empty() || wanted.iter().any(|name| name == EPIC_CLOSE) {
                found.insert(EPIC_CLOSE.into());
                entries.extend(Self::run_epic_close(storage, &task, changed, dry_run));
            }
        }

        if let Some(missing) = wanted.iter().find(|name| checked > 0 && !found.contains(*name)) {
            return Err(LoTaRError::ValidationError(format!(
                "No rule named '{missing}' with a manual or unblocked action (on.manual, on.unblocked) applies to the selected tasks"
            )));
        }
        Ok(ManualRunReport { dry_run, rules: rules_seen, checked, entries })
    }
}

/// The name a manual run reports epic closes under, and selects them by.
const EPIC_CLOSE: &str = "epic-close";

impl AutomationService {
    /// A child in another repo never tells this one it finished (DEV-1063),
    /// so a manual run closes each open Epic whose children, in every repo,
    /// are all finished, as the last local child finishing does.
    fn run_epic_close(storage: &mut Storage, task: &TaskDTO, changed: bool, dry_run: bool) -> Option<ManualRunEntry> {
        let ready = |task: &TaskDTO| {
            crate::services::epic::is_epic(task)
                && !crate::services::epic::is_finished(storage, task)
                && task.child_progress.as_ref().is_some_and(|progress| progress.total > 0 && progress.done == progress.total)
        };
        if !ready(task) {
            return None;
        }
        let entry = |error: Option<String>| ManualRunEntry {
            rule: EPIC_CLOSE.into(),
            task: task.id.clone(),
            actions: vec![SimulatedAction { action: "set_status".into(), description: "Close the epic: all its children are finished".into() }],
            warnings: Vec::new(),
            error,
        };
        if dry_run {
            return Some(entry(None));
        }
        // A rule that just changed it may have closed it or its children.
        if changed && !TaskService::get(storage, &task.id, None).is_ok_and(|current| ready(&current)) {
            return None;
        }
        match crate::services::epic::close_if_all_finished(storage, &task.id) {
            Ok(true) => Some(entry(None)),
            Ok(false) => None,
            Err(message) => Some(entry(Some(message))),
        }
    }

    /// A prerequisite in another repo never tells this one it closed
    /// (DEV-388), and an in-repo close can lose its event (DEV-663), so a
    /// manual run fires `unblocked` on each open ticket that has
    /// prerequisites and none open. The rule's own conditions (`when:
    /// status: Blocked` plus a `set` that leaves Blocked) keep it from
    /// firing on every run.
    fn run_unblocked(
        storage: &mut Storage,
        task: &TaskDTO,
        changed: bool,
        config: &ResolvedConfig,
        file: &AutomationFile,
        wanted: &[String],
        dry_run: bool,
    ) -> Vec<ManualRunEntry> {
        let tasks_dir = storage.root_path.clone();
        let mut entries = Vec::new();
        let mut starts = AgentStarts::default();
        let waits = |task: &TaskDTO| !task.relationships.depends_on.is_empty() && !task.task_state.as_ref().is_some_and(|state| state.is_done);
        // Read again when a manual rule just changed it; its epic progress
        // reads every ticket, so only when it can matter (DEV-1565).
        let reread;
        let task = if changed {
            if !TaskService::get_without_progress(storage, &task.id, None).is_ok_and(|current| waits(&current)) {
                return entries;
            }
            let Ok(current) = TaskService::get(storage, &task.id, None) else {
                return entries;
            };
            reread = current;
            &reread
        } else {
            task
        };
        if !waits(task) || !find_blocked_dependencies(storage, task).is_ok_and(|open| open.is_empty()) {
            return entries;
        }
        // A job held back for the prerequisites continues the ticket itself
        // (DEV-530); the rules are for tickets that wait without one.
        let held = if dry_run { holds_parked_job(&tasks_dir, task) } else { resume_parked_job(storage, &task.id) };
        if held {
            return entries;
        }
        // Read for the first rule that matches: most match no ticket (DEV-1119).
        let mut by = None;
        let active_sprints = compute_active_sprint_ids(storage);
        for (index, rule) in file.automation.rules().iter().enumerate() {
            let Some(action) = rule.on.unblocked.as_ref() else {
                continue;
            };
            let name = rule.name.clone().unwrap_or_else(|| format!("Rule {}", index + 1));
            if !wanted.is_empty() && !wanted.contains(&name.to_lowercase()) {
                continue;
            }
            if !rule.is_enabled() || !matches_rule(rule, task, &ChangeSet::empty(task), MatchMode::Current, config, &active_sprints) {
                continue;
            }
            let key = rule_identity(rule, index);
            if !dry_run && !cooldown_allows(rule, &key, &task.id, &tasks_dir) {
                continue;
            }
            let by = by.get_or_insert_with(|| prerequisites_of(storage, task));
            let mut preview = PreviewContext::new(task);
            preview.tmpl = std::mem::take(&mut preview.tmpl).with_unblocked(by);
            let actions = describe_action(action, task, AutomationEvent::Unblocked, config, &mut preview);
            let mut entry = ManualRunEntry {
                rule: name.clone(),
                task: task.id.clone(),
                actions,
                warnings: if dry_run { preview.into_warnings() } else { Vec::new() },
                error: None,
            };
            if !dry_run {
                let context = AutomationActionContext {
                    event: AutomationEvent::Unblocked,
                    job: None,
                    previous: None,
                    comment: None,
                    unblocked_by: by.clone(),
                    rule: name.clone(),
                    vars: Vec::new(),
                    keep_assignee: false,
                };
                match apply_action(storage, task, config, action, &context, &mut starts) {
                    Ok(note) => {
                        entry.warnings.extend(note);
                        cooldown_record(rule, &key, &task.id, &tasks_dir);
                    }
                    Err(err) => entry.error = Some(err.to_string()),
                }
            }
            entries.push(entry);
        }
        start_for_entries(storage, &task.id, config, starts, &mut entries);
        entries
    }
}

/// The ticket's prerequisites for `${{unblocked.by}}`: local tasks and
/// tasks in another repo (DEV-388) that can be read.
fn prerequisites_of(storage: &Storage, task: &TaskDTO) -> Vec<Prerequisite> {
    task.relationships
        .depends_on
        .iter()
        .filter_map(|dep| match crate::services::external_tasks::parse(dep) {
            Some(_) => crate::services::external_tasks::resolve(&storage.root_path, dep).ok().map(Prerequisite::from),
            None => TaskService::get(storage, dep, None).ok().map(|task| Prerequisite::from(&task)),
        })
        .collect()
}

/// Result of simulating automation rules
pub struct SimulateResult {
    pub matched: bool,
    /// Every rule the event fires, in file order.
    pub rules: Vec<SimulatedRule>,
    /// The actions of all those rules, in the same order.
    pub actions: Vec<SimulatedAction>,
    pub task_after: Option<TaskDTO>,
    /// Parts of the preview that cannot be known until the rule really runs.
    pub warnings: Vec<String>,
}

/// One rule the simulated event fires (DEV-477)
#[derive(Debug, Clone, serde::Serialize)]
pub struct SimulatedRule {
    /// The rule's name, or `Rule <position>` when it has none.
    pub name: String,
    pub actions: Vec<SimulatedAction>,
    pub warnings: Vec<String>,
}

/// A single simulated action
#[derive(Debug, Clone, serde::Serialize)]
pub struct SimulatedAction {
    pub action: String,
    pub description: String,
}

/// The preview's line for a field an empty value clears.
fn set_or_clear(label: &str, value: &str) -> String {
    if value.trim().is_empty() { format!("Clear {label}") } else { format!("Set {label} to '{value}'") }
}

/// Describe what an automation action would do
fn describe_action(
    action: &AutomationAction,
    current: &TaskDTO,
    event: AutomationEvent,
    config: &ResolvedConfig,
    preview: &mut PreviewContext,
) -> Vec<SimulatedAction> {
    let mut actions = Vec::new();
    fn push(actions: &mut Vec<SimulatedAction>, action: &str, description: String) {
        actions.push(SimulatedAction { action: action.to_string(), description });
    }

    if let Some(set) = action.set.as_ref() {
        // An empty value clears its field; one every ticket has stays as it is.
        for (value, action, label) in [(&set.status, "set_status", "status"), (&set.priority, "set_priority", "priority"), (&set.task_type, "set_type", "type")]
        {
            if let Some(value) = value.as_ref().map(|value| preview.expand(value)).filter(|value| !value.trim().is_empty()) {
                push(&mut actions, action, format!("Set {label} to '{value}'"));
            }
        }
        if let Some(value) = set.assignee.as_ref() {
            let value = preview.expand(value);
            let resolved = if is_builtin_directive(&value) {
                "current user".to_string()
            } else if value == "@reporter" {
                current.reporter.clone().unwrap_or_else(|| "reporter".to_string())
            } else if value.starts_with('@') && config.is_agent(&value[1..]) {
                format!("agent '{}'", &value[1..])
            } else {
                value
            };
            let description = if resolved.trim().is_empty() { "Clear assignee".to_string() } else { format!("Set assignee to {resolved}") };
            push(&mut actions, "set_assignee", description);
        }
        if let Some(value) = set.title.as_ref().map(|value| preview.expand(value)).filter(|value| !value.trim().is_empty()) {
            push(&mut actions, "set_title", format!("Set title to '{value}'"));
        }
        if let Some(value) = set.reporter.as_ref().map(|value| preview.expand(value)) {
            let description = if is_builtin_directive(&value) { "Set reporter to current user".to_string() } else { set_or_clear("reporter", &value) };
            push(&mut actions, "set_reporter", description);
        }
        for (value, action, label) in
            [(&set.description, "set_description", "description"), (&set.due_date, "set_due_date", "due date"), (&set.effort, "set_effort", "effort")]
        {
            if let Some(value) = value.as_ref().map(|value| preview.expand(value)) {
                push(&mut actions, action, set_or_clear(label, &value));
            }
        }
        if let Some(values) = set.tags.as_ref().or(set.labels.as_ref()).map(|values| normalize_tags(expand_values(values, |value| preview.expand(value)))) {
            let description = if values.is_empty() { "Clear tags".to_string() } else { format!("Set tags: {}", values.join(", ")) };
            push(&mut actions, "set_tags", description);
        }
        if let Some(map) = set.custom_fields.as_ref() {
            for (key, value) in map {
                let value = crate::types::custom_value_items(&expand_custom_value(value, &mut |value| preview.expand(value))).join(", ");
                push(&mut actions, "set_custom_field", set_or_clear(&format!("custom field '{key}'"), &value));
            }
        }
    }

    if let Some(add) = action.add.as_ref() {
        let add = &expand_tag_action(add, |value| preview.expand(value));
        let tags = tag_action_values(add);
        if !tags.is_empty() {
            actions.push(SimulatedAction { action: "add_tags".to_string(), description: format!("Add tags: {}", tags.join(", ")) });
        }
        if let Some(sprint) = add.sprint.as_ref() {
            actions.push(SimulatedAction { action: "add_sprint".to_string(), description: format!("Add to sprint: {}", sprint) });
        }
        if let Some(release) = add.release.as_ref() {
            actions.push(SimulatedAction { action: "add_release".to_string(), description: format!("Add to release: {}", release) });
        }
        for (field, vals) in [("depends_on", &add.depends_on), ("blocks", &add.blocks), ("related", &add.related)] {
            if let Some(v) = vals {
                actions.push(SimulatedAction { action: format!("add_{}", field), description: format!("Add {}: {}", field, v.as_vec().join(", ")) });
            }
        }
    }

    if let Some(remove) = action.remove.as_ref() {
        let remove = &expand_tag_action(remove, |value| preview.expand(value));
        let tags = tag_action_values(remove);
        if !tags.is_empty() {
            actions.push(SimulatedAction { action: "remove_tags".to_string(), description: format!("Remove tags: {}", tags.join(", ")) });
        }
        if let Some(sprint) = remove.sprint.as_ref() {
            actions.push(SimulatedAction { action: "remove_sprint".to_string(), description: format!("Remove from sprint: {}", sprint) });
        }
        if let Some(release) = remove.release.as_ref() {
            actions.push(SimulatedAction { action: "remove_release".to_string(), description: format!("Remove from release: {}", release) });
        }
        for (field, vals) in [("depends_on", &remove.depends_on), ("blocks", &remove.blocks), ("related", &remove.related)] {
            if let Some(v) = vals {
                actions.push(SimulatedAction { action: format!("remove_{}", field), description: format!("Remove {}: {}", field, v.as_vec().join(", ")) });
            }
        }
    }

    if let Some(run) = action.run.as_ref() {
        let description = match run {
            AutomationRunAction::Shell(command) => {
                format!("Run command: {}", preview.expand(command))
            }
            AutomationRunAction::Command(command) => {
                if command.args.is_empty() {
                    format!("Run command: {}", preview.expand(&command.command))
                } else {
                    let args: Vec<String> = command.args.iter().map(|arg| preview.expand(arg)).collect();
                    format!("Run command: {} {}", preview.expand(&command.command), args.join(" "))
                }
            }
        };
        actions.push(SimulatedAction { action: "run_command".to_string(), description });
    }

    if let Some(comment) = action.comment.as_ref() {
        let (text, question) = expand_comment(comment, |raw| preview.expand(raw));
        actions.push(match question {
            Some(question) => SimulatedAction {
                action: "ask_question".to_string(),
                description: format!("Ask: {}", crate::services::task_questions::question_text(&text, &question)),
            },
            None => SimulatedAction { action: "add_comment".to_string(), description: format!("Add comment: {text}") },
        });
    }

    if let Some(note) = action.note.as_deref() {
        actions.push(SimulatedAction { action: "add_note".to_string(), description: format!("Note on the event log: {}", preview.expand(note)) });
    }

    if let Some((title, body)) = action.notify.as_ref().and_then(|notify| expand_notify(notify, current, |raw| preview.expand(raw))) {
        actions.push(SimulatedAction { action: "notify".to_string(), description: format!("Notify the devices with notifications on: {title}: {body}") });
    }

    if let Some(tell) = action.tell_agent.as_ref() {
        let fallback =
            tell.agent.as_deref().map(|agent| format!(" (or start @{} if the ticket has no agent)", agent.trim().trim_start_matches('@'))).unwrap_or_default();
        actions.push(SimulatedAction {
            action: "tell_agent".to_string(),
            description: format!("Tell the ticket's agent{fallback}: {}", preview.expand(&tell.message)),
        });
    }

    if let Some(archive) = action.archive {
        actions.push(SimulatedAction {
            action: if archive { "archive" } else { "unarchive" }.to_string(),
            description: if archive { "Archive the task (move it into @archive)".to_string() } else { "Bring the task back out of @archive".to_string() },
        });
    }

    if let Some(place) = action.queue {
        let machine = if place == AutomationQueuePlace::Machine { ", also before this machine's other tasks folders" } else { "" };
        actions.push(SimulatedAction {
            action: "move_in_queue".to_string(),
            description: format!("Put the ticket's waiting agent job first in the queue{machine}, once the event's jobs are queued"),
        });
    }

    // Detect if assignee change would trigger agent job. Only a manual run
    // starts the job of the agent the ticket already has (DEV-701).
    if let Some(set) = action.set.as_ref()
        && let Some(assignee) = set.assignee.as_ref()
        && assignee.starts_with('@')
        && config.is_agent(&assignee[1..])
    {
        if event != AutomationEvent::Manual && current.assignee.as_deref() == Some(assignee.as_str()) {
            actions.push(SimulatedAction {
                action: "no_agent_job".to_string(),
                description: format!("No agent job: the ticket is already assigned to {assignee} (tell_agent starts it)"),
            });
            return actions;
        }
        if let Some(reason) = crate::services::agent_job_service::epic_refuses_job(current) {
            actions.push(SimulatedAction { action: "no_agent_job".to_string(), description: format!("No agent job: {reason}") });
            return actions;
        }
        let mut description = format!("Queue agent job for profile '{}'", &assignee[1..]);
        if let Some(agent) = action.agent.as_ref() {
            let mut settings: Vec<String> = Vec::new();
            for (name, value) in [("model", &agent.model), ("effort", &agent.effort), ("provider", &agent.provider)] {
                if let Some(value) = expand_run_setting(value.as_deref(), |raw| preview.expand_at_start(raw)) {
                    settings.push(format!("{name} {value}"));
                }
            }
            if let Some(name) = expand_run_setting(agent.thread_name.as_deref(), |raw| preview.expand_at_start(raw)) {
                settings.push(format!("thread name {name}"));
            }
            if let Some(prompt) = agent.prompt.as_ref() {
                settings.push(format!("prompt: {}", preview.expand_at_start(prompt)));
            }
            if !settings.is_empty() {
                description.push_str(&format!(" ({})", settings.join(", ")));
            }
        }
        actions.push(SimulatedAction { action: "queue_agent".to_string(), description });
    }

    actions
}

/// Tag values of an add/remove action, including the `labels` alias.
fn tag_action_values(action: &AutomationTagAction) -> Vec<String> {
    action.tags.as_ref().map(StringOrVec::as_vec).into_iter().flatten().chain(action.labels.as_ref().map(StringOrVec::as_vec).into_iter().flatten()).collect()
}

/// The values of an action's list with their `${{...}}` templates filled in.
fn expand_values(values: &StringOrVec, mut expand: impl FnMut(&str) -> String) -> Vec<String> {
    values.as_vec().iter().map(|value| expand(value)).collect()
}

/// An add/remove action with its `${{...}}` templates filled in (DEV-2449).
/// Each value stays one tag or reference, whatever it holds; an empty one is
/// left out, so an empty sprint reference never means the active sprint.
pub(crate) fn expand_tag_action(action: &AutomationTagAction, mut expand: impl FnMut(&str) -> String) -> AutomationTagAction {
    let mut one = |value: &str| Some(expand(value).trim().to_string()).filter(|value| !value.is_empty());
    let sprint = action.sprint.as_deref().and_then(&mut one);
    let release = action.release.as_deref().and_then(&mut one);
    let mut list = |values: &Option<StringOrVec>| {
        let values: Vec<String> = values.as_ref()?.as_vec().iter().filter_map(|value| one(value)).collect();
        (!values.is_empty()).then_some(StringOrVec::List(values))
    };
    AutomationTagAction {
        tags: list(&action.tags),
        labels: list(&action.labels),
        sprint,
        release,
        depends_on: list(&action.depends_on),
        blocks: list(&action.blocks),
        related: list(&action.related),
    }
}

/// A custom field's value with the `${{...}}` templates in its texts filled in;
/// numbers and booleans keep their type (DEV-2449). A text the templates leave
/// blank becomes empty, which clears the field; in a list it is left out, and a
/// list left without items is empty too.
fn expand_custom_value(value: &serde_yaml_ng::Value, expand: &mut dyn FnMut(&str) -> String) -> serde_yaml_ng::Value {
    use serde_yaml_ng::Value;
    let emptied = |before: &Value, after: &Value| after.as_str() == Some("") && before.as_str() != Some("");
    match value {
        Value::String(text) => {
            let filled = expand(text);
            Value::String(if filled != *text && filled.trim().is_empty() { String::new() } else { filled })
        }
        Value::Sequence(items) => {
            let filled: Vec<Value> = items
                .iter()
                .map(|item| (item, expand_custom_value(item, expand)))
                .filter(|(item, filled)| !emptied(item, filled))
                .map(|(_, filled)| filled)
                .collect();
            if filled.is_empty() && !items.is_empty() { Value::String(String::new()) } else { Value::Sequence(filled) }
        }
        Value::Mapping(map) => Value::Mapping(map.iter().map(|(key, value)| (key.clone(), expand_custom_value(value, expand))).collect()),
        other => other.clone(),
    }
}

/// Template expansion and warnings for one preview (DEV-118).
struct PreviewContext {
    tmpl: TemplateContext,
    /// The ticket as an agent job this action starts finds it.
    at_start: TemplateContext,
    unresolved: Vec<String>,
    warnings: Vec<String>,
}

impl PreviewContext {
    fn new(task: &TaskDTO) -> Self {
        Self { tmpl: TemplateContext::from_task(task), at_start: TemplateContext::from_task(task), unresolved: Vec::new(), warnings: Vec::new() }
    }

    fn expand(&mut self, input: &str) -> String {
        self.tmpl.expand_preview(input, &mut self.unresolved)
    }

    /// An agent setting: its `${{ticket.*}}` come from the ticket at the job's start.
    fn expand_at_start(&mut self, input: &str) -> String {
        let input = self.at_start.expand_ticket_only(input);
        self.expand(&input)
    }

    fn warn(&mut self, message: String) {
        if !self.warnings.contains(&message) {
            self.warnings.push(message);
        }
    }

    fn into_warnings(mut self) -> Vec<String> {
        for key in std::mem::take(&mut self.unresolved) {
            self.warnings.push(format!("Template value '${{{{{}}}}}' comes from the triggering event and is shown unexpanded", key));
        }
        self.warnings
    }
}

/// Assignee tokens whose result is only decided when the rule runs.
/// `@round_robin` advances a stored turn, so previewing it would change
/// the next real assignment.
fn is_runtime_assignee(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "@round_robin" | "@random")
}

/// Preview what the task would look like after applying an action, with the
/// same field coverage as `apply_action` (DEV-118). Nothing is written:
/// sprint membership, comments and run commands are listed in the described
/// actions but not applied to the preview. Like `apply_action`, aliases such
/// as `@assignee` resolve against `event_task`, the ticket the event fired on,
/// while the changes build on `current`, the result of earlier rules.
fn simulate_action(
    event_task: &TaskDTO,
    current: &TaskDTO,
    action: &AutomationAction,
    config: &ResolvedConfig,
    storage: &Storage,
    preview: &mut PreviewContext,
) -> TaskDTO {
    let mut simulated = current.clone();

    if let Some(set) = action.set.as_ref() {
        let mut plan = SetPlan::parse(set, config, |value| preview.expand(value));
        plan.check_people(current, config, storage.root_path.as_path());
        for (field, value) in &plan.rejected {
            if field.is_left_to_run(value) {
                match field {
                    CheckedField::Effort => simulated.effort = Some(value.clone()),
                    CheckedField::Assignee => simulated.assignee = Some(value.clone()),
                    CheckedField::Reporter => simulated.reporter = Some(value.clone()),
                    _ => {}
                }
                continue;
            }
            if field.is_empty_required(value) {
                preview.warn(format!("The {} can't be empty: the rule would skip it", field.label()));
                continue;
            }
            let problem = if *field == CheckedField::DueDate { "Unreadable" } else { "Unknown" };
            preview.warn(format!("{problem} {} '{}' would be skipped", field.label(), value));
        }
        if let Some(status) = plan.status {
            simulated.status = status;
        }
        if let Some(priority) = plan.priority {
            simulated.priority = priority;
        }
        if let Some(task_type) = plan.task_type {
            simulated.task_type = task_type;
        }
        if let Some(title) = plan.title {
            simulated.title = title;
        }
        if let Some(description) = plan.description {
            simulated.description = (!description.is_empty()).then_some(description);
        }
        if let Some(due_date) = plan.due_date {
            simulated.due_date = (!due_date.trim().is_empty()).then_some(due_date);
        }
        if let Some(effort) = plan.effort {
            simulated.effort = (!effort.is_empty()).then_some(effort);
        }
        if let Some(value) = plan.assignee.as_deref() {
            if is_runtime_assignee(value) {
                preview.warn(format!("Assignee '{}' is chosen when the rule runs; the preview shows the token", value.trim()));
                simulated.assignee = Some(value.trim().to_string());
            } else if let Some(resolved) = resolve_assignee_value(value, event_task, config, storage) {
                simulated.assignee = (!resolved.is_empty()).then_some(resolved);
            }
        }
        if let Some(value) = plan.reporter.as_deref()
            && let Some(resolved) = resolve_reporter_value(value, event_task, storage.root_path.as_path())
        {
            simulated.reporter = (!resolved.is_empty()).then_some(resolved);
        }
        if let Some(values) = plan.tags {
            simulated.tags = normalize_tags(values);
        }
        for (key, value) in plan.custom_fields {
            crate::utils::custom_fields::set_value(&mut simulated.custom_fields, &key, value);
        }
    }

    let add = action.add.as_deref().map(|add| expand_tag_action(add, |value| preview.expand(value)));
    let remove = action.remove.as_deref().map(|remove| expand_tag_action(remove, |value| preview.expand(value)));
    apply_tag_actions(add.as_ref(), remove.as_ref(), &mut simulated.tags);
    let moves = crate::storage::moves::MoveResolver::new(storage.root_path.as_path());
    for (tag_action, add) in [(add.as_ref(), true), (remove.as_ref(), false)] {
        let Some(tag_action) = tag_action else {
            continue;
        };
        apply_relationship_action(Some(&|raw| moves.current(raw)), tag_action, add, &mut simulated.relationships);
        if tag_action.sprint.is_some() {
            preview.warn("Sprint membership changes are listed in actions but not reflected in task_after".to_string());
        }
        if let Some(reference) = tag_action.release.as_deref() {
            apply_release_change(&storage.root_path, &mut simulated.releases, reference, add);
        }
    }

    // The simulated state must reflect the projected completion/due
    // classification (DEV-21), not the pre-action snapshot.
    simulated.task_state =
        Some(crate::services::completion::compute_task_state(&simulated.status, &simulated.task_type, simulated.due_date.as_deref(), config, Timestamp::now()));

    simulated
}

/// Look up the action for a specific task event from the `on` block.
/// Does NOT fall back to `start` — the caller handles that for backward compat.
/// Resolve which action a rule should execute for a given event.
///
/// For task events (`Created/Updated/Assigned`) the `start` catch-all is NOT
/// included here; the caller handles the legacy fallback separately so the new
/// event-specific hooks always take priority.
fn resolve_action_for_event(on: &crate::automation::types::AutomationRuleActions, event: AutomationEvent) -> Option<&AutomationAction> {
    match event {
        AutomationEvent::Created => on.created.as_ref(),
        AutomationEvent::Updated => on.updated.as_ref(),
        AutomationEvent::Assigned => on.assigned.as_ref(),
        AutomationEvent::Commented => on.commented.as_ref(),
        AutomationEvent::SprintChanged => on.sprint_changed.as_ref(),
        AutomationEvent::ReleaseChanged => on.release_changed.as_ref(),
        AutomationEvent::Archived => on.archived.as_ref(),
        AutomationEvent::Unarchived => on.unarchived.as_ref(),
        AutomationEvent::Deleted => on.deleted.as_ref(),
        AutomationEvent::Restored => on.restored.as_ref(),
        AutomationEvent::Moved => on.moved.as_ref(),
        AutomationEvent::SprintStarted => on.sprint_started.as_ref(),
        AutomationEvent::SprintClosed => on.sprint_closed.as_ref(),
        AutomationEvent::Released => on.released.as_ref(),
        AutomationEvent::JobStarted => on.job_started.as_ref(),
        AutomationEvent::JobCompleted => on.job_completed.as_ref(),
        AutomationEvent::JobFailed => on.job_failed.as_ref(),
        AutomationEvent::JobCancelled => on.job_cancelled.as_ref(),
        AutomationEvent::JobPaused => on.job_paused.as_ref(),
        AutomationEvent::Manual => on.manual.as_ref(),
        AutomationEvent::Unblocked => on.unblocked.as_ref(),
        AutomationEvent::PlanDrift => on.plan_drift.as_ref(),
        AutomationEvent::QueueStall => on.queue_stall.as_ref(),
        AutomationEvent::QueueMoving => on.queue_moving.as_ref(),
        AutomationEvent::AgentAnomaly => on.agent_anomaly.as_ref(),
    }
}

/// "a", "a and b", "a, b and c".
fn join_and(items: &[String]) -> String {
    match items.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => items.join(""),
    }
}

/// Like `resolve_action_for_event` but falls back to the legacy `start`
/// catch-all for task events (used by the simulate path).
fn resolve_action_for_event_with_fallback(on: &crate::automation::types::AutomationRuleActions, event: AutomationEvent) -> Option<&AutomationAction> {
    resolve_action_for_event(on, event).or(match event {
        AutomationEvent::Created
        | AutomationEvent::Updated
        | AutomationEvent::Assigned
        | AutomationEvent::Commented
        | AutomationEvent::SprintChanged
        | AutomationEvent::ReleaseChanged => on.start.as_ref(),
        _ => None,
    })
}

/// Check the automation file of a scope, `config` being the scope's.
fn validate_file(tasks_dir: &Path, project: Option<&str>, file: &AutomationFile, config: &ResolvedConfig) -> ValidationResult {
    let scope = std::cell::LazyCell::new(|| crate::services::automation_condition_names::Scope::new(tasks_dir, project, config));
    let mut result = validate_rules(file, config, &|field, value| scope.lists(field, value));
    crate::services::automation_condition_names::warn_conditions_that_never_match(&scope, file, &mut result);
    crate::services::automation_variable_names::warn_unknown_variables(&scope, file, config, &mut result);
    result
}

fn resolve_config_for_project(tasks_dir: &Path, project: Option<&str>) -> LoTaRResult<ResolvedConfig> {
    crate::config::resolution::config_for_project(tasks_dir, project).map_err(|e| LoTaRError::ValidationError(e.to_string()))
}

/// [`resolve_config_for_project`] that refuses a config file that doesn't parse, as ticket writes do.
fn resolve_config_strict(tasks_dir: &Path, project: &str) -> LoTaRResult<ResolvedConfig> {
    crate::config::resolution::config_for_project_strict(tasks_dir, Some(project)).map_err(|e| LoTaRError::ValidationError(e.to_string()))
}

/// The `updating` rules that refuse (DEV-955).
enum RefusalCheck {
    Failed(String),
    Rules {
        /// `None` for a new ticket (DEV-1463).
        task_id: Option<String>,
        /// Who makes the change, when a rule asks (DEV-2298).
        actor: Option<String>,
        verified: bool,
        rules: Vec<(AutomationRule, String)>,
        /// Whether the ticket's work landed, once git was asked.
        work_landed: RefCell<Option<Option<bool>>>,
        /// A rule's answer depends on git: ask it and try again.
        wants_git: Cell<bool>,
    },
}

impl crate::hooks::UpdateCheck for RefusalCheck {
    fn check(&self, storage: &Storage, before_and_after: &dyn Fn() -> (Option<TaskDTO>, TaskDTO), config: &ResolvedConfig) -> LoTaRResult<()> {
        let (actor, verified, rules, work_landed, wants_git) = match self {
            Self::Failed(err) => return Err(LoTaRError::ValidationError(format!("Failed to read the automation that checks this update: {err}"))),
            Self::Rules { actor, verified, rules, work_landed, wants_git, .. } => (actor, *verified, rules, work_landed, wants_git),
        };
        let (previous, next) = before_and_after();
        let task_id = &next.id;
        let changes = ChangeSet::updating(previous.as_ref(), &next, actor.as_deref(), verified);
        let state = compute_active_sprint_ids(storage);
        let matches = |rule: &AutomationRule, landed: Option<bool>| {
            let state = MatchState { work_landed: WorkLanded::Known(landed), ..state.clone() };
            matches_rule(rule, &next, &changes, MatchMode::OnChange, config, &state)
        };
        let known = *work_landed.borrow();
        let mut refusing = None;
        for (rule, text) in rules {
            let matched = match known {
                Some(landed) => matches(rule, landed),
                None if !has_work_condition(rule) => matches(rule, None),
                // Git is asked only when its answer could change the rule's
                // (DEV-1112): a tag edit can't match `status: Done`.
                None => {
                    let [landed, open, unknown] = [Some(true), Some(false), None].map(|landed| matches(rule, landed));
                    if landed != open || open != unknown {
                        wants_git.set(true);
                        return Err(LoTaRError::ValidationError(format!("automation rule needs to know whether {task_id}'s work landed")));
                    }
                    landed
                }
            };
            if matched {
                refusing = Some((rule, text));
                break;
            }
        }
        let Some((rule, text)) = refusing else {
            return Ok(());
        };
        let message = TemplateContext::from_task(&next).with_previous(previous.as_ref()).expand(text);
        let message = message.trim();
        let rule_name = rule.name.as_deref().map(|name| format!("automation rule '{name}'")).unwrap_or_else(|| "an automation rule".to_string());
        let error = match (message.is_empty(), &previous) {
            (false, _) => format!("{message} ({rule_name})"),
            (true, Some(_)) => format!("{rule_name} refused the change to {task_id}"),
            (true, None) => format!("{rule_name} refused to create {task_id}"),
        };
        if let Some(previous) = &previous {
            LAST_REFUSAL.with(|last| *last.borrow_mut() = Some(Refusal { error: error.clone(), change: describe_change(previous, &next) }));
        }
        Err(LoTaRError::ValidationError(error))
    }

    fn ask_git(&self, storage: &Storage) -> bool {
        let Self::Rules { task_id: Some(task_id), work_landed, wants_git, .. } = self else {
            return false;
        };
        if !wants_git.replace(false) {
            return false;
        }
        let tasks_dir = &storage.root_path;
        let project = crate::storage::TaskId::parse(task_id).map(|parsed| parsed.project).unwrap_or_default();
        let project = (!project.is_empty()).then_some(project.as_str());
        let landed = resolve_config_for_project(tasks_dir, project).ok().and_then(|config| {
            let task = storage.get(task_id, project.unwrap_or_default())?;
            crate::services::agent_job_service::ticket_work_landed(tasks_dir, &config, task_id, &task.comments)
        });
        *work_landed.borrow_mut() = Some(landed);
        true
    }
}

/// An update an `updating` rule turned down (DEV-1070).
struct Refusal {
    /// The error the update failed with.
    error: String,
    /// What the update would have changed, for the ticket's comment.
    change: String,
}

thread_local! {
    /// The last update [`RefusalCheck`] turned down on this thread, taken by
    /// [`noting_refusal`]. A refusal of a person's update stays unread here.
    static LAST_REFUSAL: RefCell<Option<Refusal>> = const { RefCell::new(None) };
}

/// The fields a refused update would have set, as "status to Done".
fn describe_change(previous: &TaskDTO, next: &TaskDTO) -> String {
    let mut parts = Vec::new();
    if previous.status != next.status {
        parts.push(format!("status to {}", next.status));
    }
    if previous.assignee != next.assignee {
        parts.push(next.assignee.as_deref().map_or_else(|| "no assignee".to_string(), |assignee| format!("assignee to {assignee}")));
    }
    if previous.priority != next.priority {
        parts.push(format!("priority to {}", next.priority));
    }
    if previous.task_type != next.task_type {
        parts.push(format!("type to {}", next.task_type));
    }
    if parts.is_empty() { "update the ticket".to_string() } else { format!("set {}", parts.join(", ")) }
}

/// Run an update automation makes, and leave a comment on the ticket when
/// an `updating` rule refuses it (DEV-1070): otherwise only stderr and
/// `automation_failed` say why the ticket didn't move. The comment repeats
/// at most once a day (DEV-1025); a failure to write it is reported the
/// same way, and the update's own error is returned unchanged. A job's end
/// names the job, so each job's refusal gets its own comment and only a
/// replay of the same job end is left out (DEV-1352).
fn noting_refusal<T>(storage: &mut Storage, ticket_id: &str, job_end: Option<&str>, update: impl FnOnce(&mut Storage) -> LoTaRResult<T>) -> LoTaRResult<T> {
    LAST_REFUSAL.with(|last| last.borrow_mut().take());
    let result = update(storage);
    let refusal = LAST_REFUSAL.with(|last| last.borrow_mut().take());
    if let (Err(LoTaRError::ValidationError(error)), Some(refusal)) = (&result, refusal)
        && *error == refusal.error
    {
        let text = match job_end {
            Some(job_id) => format!("Automation couldn't {} at the end of job {job_id}: {error}", refusal.change),
            None => format!("Automation couldn't {}: {error}", refusal.change),
        };
        if let Err(err) = append_automation_comment(storage, ticket_id, &text) {
            report_automation_failure(&storage.root_path, ticket_id, "refusal comment", &format!("{text}. The comment could not be written: {err}"));
        }
    }
    result
}

fn compute_active_sprint_ids(storage: &Storage) -> MatchState {
    MatchState {
        active_sprints: match SprintService::list(storage) {
            Ok(records) => crate::services::sprint_assignment::active_sprint_ids(&records),
            Err(_) => Vec::new(),
        },
        releases: crate::services::release_service::ReleaseService::list(&storage.root_path).unwrap_or_default(),
        work_landed: WorkLanded::Ask(storage.root_path.clone()),
        moves: crate::storage::moves::MoveResolver::owned(storage.root_path.clone()),
    }
}

/// The rules for `project` in `tasks_dir` and where its own come from: the
/// first file found (project, home, repository) on top of the shared rules
/// of an instance that serves the folder (DEV-1031), as many of them as its
/// `shared:` takes (DEV-1305).
fn load_effective_automation(tasks_dir: &Path, project: Option<&str>, _config: Option<&ResolvedConfig>) -> LoTaRResult<(AutomationFile, AutomationScope)> {
    let (own, scope, shared) = load_own_and_shared_automation(tasks_dir, project)?;
    let Some(shared) = shared else {
        return Ok((own, scope));
    };
    if scope == AutomationScope::BuiltIn {
        return Ok((shared, AutomationScope::Instance));
    }
    Ok((merge_shared_rules(&shared, &own), scope))
}

/// The folder's own rules, where they come from, and the shared rules of an
/// instance that serves the folder, if any.
fn load_own_and_shared_automation(tasks_dir: &Path, project: Option<&str>) -> LoTaRResult<(AutomationFile, AutomationScope, Option<AutomationFile>)> {
    let (own, scope) = load_own_automation(tasks_dir, project)?;
    let Some(root) = crate::config::instance::serving(tasks_dir) else {
        return Ok((own, scope, None));
    };
    // In the instance's own folder, the repository file is the shared file.
    if scope == AutomationScope::Global && crate::config::instance::hub_layer_root(tasks_dir).is_none() {
        return Ok((own, scope, None));
    }
    let shared = automation_persistence::load_global_automation(&root)?;
    Ok((own, scope, shared))
}

/// A rule's trimmed name, `None` when it has none: an own rule takes the place of the shared rule it names.
fn rule_name(rule: &AutomationRule) -> Option<String> {
    rule.name.as_deref().map(str::trim).filter(|name| !name.is_empty()).map(str::to_string)
}

/// The instance's shared rules with a folder's own: of the shared rules its
/// `shared:` takes (DEV-1305), an own rule with a shared rule's name takes
/// its place (with `enabled: false`, turns it off), the other own rules
/// follow, in their order.
fn merge_shared_rules(shared: &AutomationFile, own: &AutomationFile) -> AutomationFile {
    let own_rules = own.automation.rules();
    let taken = |rule: &&AutomationRule| own.automation.shared().is_none_or(|setting| setting.keeps(rule.name.as_deref()));
    let mut replaced = vec![false; own_rules.len()];
    let mut rules = Vec::with_capacity(shared.automation.rules().len() + own_rules.len());
    for rule in shared.automation.rules().iter().filter(taken) {
        let replacement = rule_name(rule).and_then(|name| own_rules.iter().position(|candidate| rule_name(candidate).as_deref() == Some(name.as_str())));
        match replacement {
            Some(index) => {
                replaced[index] = true;
                rules.push(own_rules[index].clone());
            }
            None => rules.push(rule.clone()),
        }
    }
    rules.extend(own_rules.iter().zip(replaced).filter(|(_, replaced)| !replaced).map(|(rule, _)| rule.clone()));
    let max_iterations = own.automation.max_iterations().or(shared.automation.max_iterations());
    AutomationFile { automation: crate::automation::types::AutomationRuleSet::Rules { rules, max_iterations, shared: None } }
}

fn load_own_automation(tasks_dir: &Path, project: Option<&str>) -> LoTaRResult<(AutomationFile, AutomationScope)> {
    if let Some(prefix) = project
        && !prefix.trim().is_empty()
        && let Some(file) = automation_persistence::load_project_automation(tasks_dir, prefix)?
    {
        return Ok((file, AutomationScope::Project));
    }

    if let Some(file) = automation_persistence::load_home_automation()? {
        return Ok((file, AutomationScope::Home));
    }

    if let Some(file) = automation_persistence::load_global_automation(tasks_dir)? {
        return Ok((file, AutomationScope::Global));
    }

    // No automation file found - return empty ruleset
    Ok((AutomationFile::default(), AutomationScope::BuiltIn))
}

/// Build LOTAR_* environment variables for a task in the given project context.
///
/// This is the shared core used by both automation `run` actions and agent runner
/// processes so that every child process sees a consistent set of context vars.
pub(crate) fn build_lotar_env(
    task: &TaskDTO,
    config: &ResolvedConfig,
    tasks_dir: &Path,
    event_label: Option<&str>,
    job: Option<&AutomationJobContext>,
) -> HashMap<String, String> {
    let mut env = HashMap::new();
    let workspace_root = tasks_dir.parent().unwrap_or(tasks_dir);

    env.insert("LOTAR_TASKS_DIR".to_string(), tasks_dir.to_string_lossy().to_string());
    env.insert("LOTAR_WORKSPACE_ROOT".to_string(), workspace_root.to_string_lossy().to_string());
    // Its lotar commands resolve the instance's settings and rules too (DEV-1031).
    if let Some(root) = crate::config::instance::serving(tasks_dir) {
        env.insert(crate::config::instance::INSTANCE_DIR_ENV.to_string(), root.to_string_lossy().to_string());
    }
    if let Some(label) = event_label {
        env.insert("LOTAR_AUTOMATION_EVENT".to_string(), label.to_string());
    }
    env.insert("LOTAR_TICKET_ID".to_string(), task.id.clone());
    if let Some((project, _)) = task.id.rsplit_once('-') {
        env.insert("LOTAR_TICKET_PROJECT".to_string(), project.to_string());
    }
    env.insert("LOTAR_TICKET_STATUS".to_string(), task.status.to_string());
    env.insert("LOTAR_TICKET_PRIORITY".to_string(), task.priority.to_string());
    env.insert("LOTAR_TICKET_TYPE".to_string(), task.task_type.to_string());
    env.insert("LOTAR_TICKET_TITLE".to_string(), task.title.clone());

    if let Some(assignee) = task.assignee.as_ref() {
        env.insert("LOTAR_TICKET_ASSIGNEE".to_string(), assignee.clone());
    }
    if let Some(reporter) = task.reporter.as_ref() {
        env.insert("LOTAR_TICKET_REPORTER".to_string(), reporter.clone());
    }

    if let Some(job) = job {
        env.insert("LOTAR_AGENT_JOB_ID".to_string(), job.job_id.clone());
        env.insert("LOTAR_AGENT_RUNNER".to_string(), job.runner.clone());
        if let Some(agent) = job.agent.as_ref() {
            env.insert("LOTAR_AGENT_PROFILE".to_string(), agent.clone());
        }
        if let Some(path) = job.worktree_path.as_ref() {
            env.insert("LOTAR_AGENT_WORKTREE_PATH".to_string(), path.clone());
        }
        if let Some(branch) = job.worktree_branch.as_ref() {
            env.insert("LOTAR_AGENT_WORKTREE_BRANCH".to_string(), branch.clone());
        }
    }

    if !env.contains_key("LOTAR_AGENT_PROFILE")
        && let Some(assignee) = task.assignee.as_ref()
        && assignee.starts_with('@')
    {
        let trimmed = assignee.trim_start_matches('@');
        if config.is_agent(trimmed) {
            env.insert("LOTAR_AGENT_PROFILE".to_string(), trimmed.to_string());
        }
    }

    env
}

fn build_automation_env(task: &TaskDTO, config: &ResolvedConfig, tasks_dir: &Path, context: &AutomationActionContext) -> HashMap<String, String> {
    let event_label = context.event.to_string();
    let mut env = build_lotar_env(task, config, tasks_dir, Some(&event_label), context.job.as_ref());
    // An ordinary event a job's write fired: the command carries that job's
    // id, also when the instance runs it for a forwarded write, whose own
    // environment has none (DEV-1172).
    if context.job.is_none()
        && let Some(job_id) = crate::job_env::job_var("LOTAR_AGENT_JOB_ID")
    {
        env.insert("LOTAR_AGENT_JOB_ID".to_string(), job_id);
    }
    env
}

fn resolve_run_cwd(tasks_dir: &Path, raw: Option<&str>) -> LoTaRResult<std::path::PathBuf> {
    let workspace_root = tasks_dir.parent().unwrap_or(tasks_dir);
    let Some(raw) = raw else {
        return Ok(workspace_root.to_path_buf());
    };

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LoTaRError::ValidationError("Automation run cwd cannot be empty".to_string()));
    }

    let path = std::path::Path::new(trimmed);
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    if path.components().any(|component| matches!(component, std::path::Component::ParentDir)) {
        return Err(LoTaRError::ValidationError("Automation run cwd cannot contain '..'".to_string()));
    }
    Ok(workspace_root.join(path))
}

/// Whether `run` actions may execute for this task: rules from the home
/// automation file always may; repository rules need a trusted workspace.
fn run_allowed(tasks_dir: &Path, task: &TaskDTO) -> bool {
    let project = crate::storage::TaskId::parse(&task.id).map(|parsed| parsed.project).unwrap_or_default();
    let project_file = !project.is_empty() && crate::utils::paths::project_automation_path(tasks_dir, &project).exists();
    if !project_file && matches!(automation_persistence::load_home_automation(), Ok(Some(_))) {
        // Shared rules of an instance merge with the home file's: they need its trust.
        return crate::config::instance::serving(tasks_dir).is_none_or(|root| TrustService::state(&root).allows_commands());
    }
    TrustService::allows_commands(tasks_dir)
}

/// Report a `run` held back in an untrusted workspace (DEV-514) on stderr,
/// as an `automation_skipped` event and as a note on the ticket's event log
/// (DEV-1027). The rule's other actions still apply.
fn report_skipped_run(storage: &mut Storage, ticket_id: &str, rule: &str, kept: bool) -> LoTaRResult<()> {
    let reason = TrustService::untrusted_message(&storage.root_path, "its run command");
    let later = if kept { " `lotar trust` runs it then, unless the rule's run command changes before." } else { "" };
    let message = format!("Automation rule '{rule}' skipped on {ticket_id}. {reason} The rule's other actions applied.{later}");
    eprintln!("[lotar][warn] {message}");
    crate::api_events::emit(&crate::api_events::ApiEvent {
        kind: "automation_skipped".into(),
        data: serde_json::json!({"id": ticket_id, "rule": rule, "message": reason}),
    });
    append_automation_note(storage, ticket_id, &message)
}

/// Keep a skipped `run`, as it would have run now, for `lotar trust`
/// (DEV-717). Returns whether it was kept.
fn keep_skipped_run(
    run: &AutomationRunAction,
    task: &TaskDTO,
    config: &ResolvedConfig,
    tasks_dir: &Path,
    context: &AutomationActionContext,
    tmpl: &TemplateContext,
) -> bool {
    let kept = prepare_run(run, task, config, tasks_dir, context, tmpl).and_then(|prepared| {
        let skipped = SkippedRun {
            ticket: task.id.clone(),
            rule: context.rule.clone(),
            skipped_at: time::now_rfc3339(),
            run: serde_json::to_string(run).map_err(|err| LoTaRError::SerializationError(err.to_string()))?,
            program: prepared.program,
            args: prepared.args,
            env: prepared.env.into_iter().collect(),
            cwd: prepared.cwd,
            wait: prepared.wait,
            ignore_failure: prepared.ignore_failure,
            timeout_secs: prepared.timeout.as_secs(),
        };
        TrustService::record_skipped_run(tasks_dir, skipped)
    });
    if let Err(err) = &kept {
        eprintln!("[lotar][warn] Could not keep the skipped run of rule '{}' on {} for `lotar trust`: {err}", context.rule, task.id);
    }
    kept.is_ok()
}

/// What `lotar trust` did with a run skipped while untrusted (DEV-717).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SkippedRunOutcome {
    pub ticket: String,
    pub rule: String,
    pub skipped_at: String,
    /// `ran`, `failed` or `rule_changed` (not run).
    pub result: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl AutomationService {
    /// Run the rule runs skipped while this workspace was untrusted, once it
    /// is trusted (DEV-717, owner 2026-11-19: right away, but only those
    /// whose rule's `run` is unchanged; the others are listed, not run).
    /// A failed run is also a comment on its ticket, any other outcome a note.
    pub fn rerun_skipped_runs(tasks_dir: &Path) -> Vec<SkippedRunOutcome> {
        if !TrustService::allows_commands(tasks_dir) {
            return Vec::new();
        }
        let skipped = match TrustService::take_skipped_runs(tasks_dir) {
            Ok(skipped) => skipped,
            Err(err) => {
                eprintln!("[lotar][warn] Could not read the runs skipped before `lotar trust`: {err}");
                return Vec::new();
            }
        };
        let mut storage = Storage::new(tasks_dir);
        skipped
            .into_iter()
            .map(|skipped| {
                let (result, error) = if !rule_run_unchanged(tasks_dir, &skipped) {
                    ("rule_changed", None)
                } else {
                    let prepared = PreparedRun {
                        program: skipped.program.clone(),
                        args: skipped.args.clone(),
                        env: skipped.env.clone().into_iter().collect(),
                        cwd: skipped.cwd.clone(),
                        ignore_failure: skipped.ignore_failure,
                        wait: skipped.wait,
                        timeout: std::time::Duration::from_secs(skipped.timeout_secs),
                    };
                    match execute_prepared_run(prepared, &skipped.ticket) {
                        Ok(_) => ("ran", None),
                        Err(err) => ("failed", Some(err.to_string())),
                    }
                };
                let SkippedRun { ticket, rule, skipped_at, .. } = skipped;
                let comment = match (result, &error) {
                    ("ran", _) => format!("Automation rule '{rule}' ran on {ticket} after `lotar trust`: its run command was skipped at {skipped_at}."),
                    ("failed", Some(err)) => {
                        format!("Automation rule '{rule}' failed on {ticket} after `lotar trust` (its run command was skipped at {skipped_at}): {err}")
                    }
                    _ => format!(
                        "Automation rule '{rule}' didn't run on {ticket} after `lotar trust`: its run command changed since it was skipped at {skipped_at}."
                    ),
                };
                // A failure needs someone; the rest is a status note (DEV-1027).
                let written = if result == "failed" {
                    append_automation_comment(&mut storage, &ticket, &comment)
                } else {
                    append_automation_note(&mut storage, &ticket, &comment)
                };
                if let Err(err) = written {
                    eprintln!("[lotar][warn] {comment} (not on the ticket: {err})");
                }
                SkippedRunOutcome { ticket, rule, skipped_at, result, error }
            })
            .collect()
    }
}

/// Whether the ticket's rule of that name still has the `run` it had when
/// it was skipped.
fn rule_run_unchanged(tasks_dir: &Path, skipped: &SkippedRun) -> bool {
    let Ok(wanted) = serde_json::from_str::<serde_json::Value>(&skipped.run) else {
        return false;
    };
    let project = crate::storage::TaskId::parse(&skipped.ticket).map(|parsed| parsed.project).unwrap_or_default();
    let Ok((automation, _)) = load_effective_automation(tasks_dir, Some(project.as_str()), None) else {
        return false;
    };
    automation.automation.rules().iter().enumerate().filter(|(index, rule)| rule_label(rule, &rule_identity(rule, *index)) == skipped.rule).any(|(_, rule)| {
        let on = serde_json::to_value(&rule.on).unwrap_or_default();
        let mut runs = Vec::new();
        collect_runs(&on, &mut runs);
        runs.contains(&&wanted)
    })
}

/// Every `run` value in a rule's `on` block, at any depth.
fn collect_runs<'a>(value: &'a serde_json::Value, out: &mut Vec<&'a serde_json::Value>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                if key == "run" && !child.is_null() {
                    out.push(child);
                } else {
                    collect_runs(child, out);
                }
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|item| collect_runs(item, out)),
        _ => {}
    }
}

/// Default time a waited-for `run` command may take.
const DEFAULT_RUN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// Run a waited-for command without handing it this process's stdio
/// (DEV-278): stdin is empty, so it can't swallow MCP requests, and its
/// output goes to stderr, so it can't corrupt MCP frames or `--format json`
/// output. A command that outlives `timeout` is stopped with its children.
/// Returns its output, and the exit status `ignore_failure` let pass;
/// `not_started` is the error of one that can't start.
fn run_and_wait(
    cmd: Command,
    timeout: std::time::Duration,
    ignore_failure: bool,
    not_started: impl FnOnce(std::io::Error) -> LoTaRError,
) -> LoTaRResult<(String, Option<std::process::ExitStatus>)> {
    use crate::services::process_runner::{Ended, ProcessRunner};
    let running =
        ProcessRunner::new(cmd).tail(ASYNC_STDERR_LOG_LIMIT).poll(std::time::Duration::from_millis(20)).drain_wait(timeout).spawn().map_err(not_started)?;
    // From here: the start may have waited for a free process (DEV-2486).
    let deadline = Instant::now() + timeout;
    let finished = running.wait(|_| (Instant::now() >= deadline).then_some(()))?;
    let out = finished.stdout.snapshot();
    let err = finished.stderr.snapshot();
    for text in [&out, &err] {
        let text = text.trim_end();
        if !text.is_empty() {
            eprintln!("{text}");
        }
    }
    let output = format!("{out}\n{err}");
    match finished.ended {
        Ended::Stopped(()) => Err(LoTaRError::ValidationError(format!("{RUN_TIMED_OUT} {}s and was stopped", timeout.as_secs()))),
        Ended::Exited(status) if !status.success() && !ignore_failure => {
            let detail = err.trim();
            Err(LoTaRError::ValidationError(if detail.is_empty() { format!("{RUN_FAILED} {status}") } else { format!("{RUN_FAILED} {status}: {detail}") }))
        }
        Ended::Exited(status) => Ok((output, Some(status).filter(|status| !status.success()))),
    }
}

/// Times a run whose write met a busy storage lock runs again (DEV-1265):
/// with the 2-second lock wait, the last one starts 30 s after the first.
const RUN_BUSY_RERUNS: u32 = 4;

/// How long a `run` command's lotar writes wait for a busy storage lock,
/// unless `LOTAR_STORAGE_LOCK_WAIT_MS` says otherwise.
const RUN_LOCK_WAIT_MS: u64 = 30_000;

/// Whether a waited-for run failed on a write a busy storage lock refused.
fn met_busy_lock(err: &LoTaRError) -> bool {
    matches!(err, LoTaRError::ValidationError(msg) if msg.starts_with(RUN_FAILED) && crate::storage::safety::names_busy_storage_lock(msg))
}

/// How a waited-for run whose command failed fails.
const RUN_FAILED: &str = "Automation run command failed with status";

/// How a waited-for run that ran out of time fails.
const RUN_TIMED_OUT: &str = "Automation run command did not finish within";

/// `it did not finish within <timeout>`, when the run failed by running out of time.
fn run_timeout(err: &LoTaRError) -> Option<String> {
    match err {
        LoTaRError::ValidationError(msg) => {
            msg.strip_prefix(RUN_TIMED_OUT).map(|rest| format!("it did not finish within{}", rest.trim_end_matches(" and was stopped")))
        }
        _ => None,
    }
}

/// A `run` with its templates expanded: what runs, where and how.
#[derive(Clone)]
struct PreparedRun {
    program: String,
    args: Vec<String>,
    env: HashMap<String, String>,
    cwd: std::path::PathBuf,
    ignore_failure: bool,
    wait: bool,
    timeout: std::time::Duration,
}

fn execute_run_action(
    run: &AutomationRunAction,
    task: &TaskDTO,
    config: &ResolvedConfig,
    tasks_dir: &Path,
    context: &AutomationActionContext,
    tmpl: &TemplateContext,
) -> LoTaRResult<()> {
    let prepared = prepare_run(run, task, config, tasks_dir, context, tmpl)?;
    let shown = shown_command(&prepared);
    let started = Instant::now();
    let mut result = execute_prepared_run(prepared.clone(), &task.id);
    // A write the busy storage lock refused didn't run: the run runs again,
    // each wait twice the last, from the lock's own wait (DEV-1265). The
    // owner's answers to four tickets were lost to one busy lock.
    let mut wait = crate::storage::safety::storage_lock_wait();
    for rerun in 1..=RUN_BUSY_RERUNS {
        if !result.as_ref().is_err_and(met_busy_lock) {
            break;
        }
        note_run(format!(
            "Automation rule '{}' ran `{shown}` on {}: a storage lock was busy; run {} of {} in {}.",
            context.rule,
            task.id,
            rerun + 1,
            RUN_BUSY_RERUNS + 1,
            crate::services::text::duration_text(wait)
        ));
        std::thread::sleep(wait);
        wait = wait.saturating_mul(2);
        result = execute_prepared_run(prepared.clone(), &task.id);
    }
    let took = crate::services::text::duration_text(started.elapsed());
    note_run(match &result {
        Ok(None) => format!("Automation rule '{}' started `{shown}` on {} (wait: false, so its end isn't logged here).", context.rule, task.id),
        Ok(Some((output, None))) => format!("Automation rule '{}' ran `{shown}` on {}: exit 0 in {took}.{}", context.rule, task.id, output_tail(output)),
        Ok(Some((output, Some(status)))) => format!(
            "Automation rule '{}' ran `{shown}` on {}: failed ({}) in {took}, ignored (ignore_failure).{}",
            context.rule,
            task.id,
            exit_label(*status),
            output_tail(output)
        ),
        Err(err) => format!("Automation rule '{}' ran `{shown}` on {} for {took}: {err}", context.rule, task.id),
    });
    result.map(|_| ())
}

/// A run's exit, as `exit <code>` or the signal that ended it.
fn exit_label(status: std::process::ExitStatus) -> String {
    if let Some(code) = status.code() {
        return format!("exit {code}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return format!("signal {signal}");
        }
    }
    status.to_string()
}

/// The command a prepared run starts, as one line: a short-form `run` shows
/// its script, the `command` form its program and arguments.
fn shown_command(run: &PreparedRun) -> String {
    match run.args.as_slice() {
        [flag, script] if run.program == "sh" && flag == "-c" => script.clone(),
        [flag, script] if run.program == "cmd" && flag == "/C" => script.clone(),
        args => std::iter::once(run.program.as_str()).chain(args.iter().map(String::as_str)).collect::<Vec<_>>().join(" "),
    }
}

/// How many of a run's last output lines go to the job's log.
const RUN_NOTE_LINES: usize = 10;

/// The last [`RUN_NOTE_LINES`] non-empty lines of a run's output, each on
/// its own line after a colon; empty when it printed nothing.
fn output_tail(output: &str) -> String {
    let lines: Vec<&str> = output.lines().map(str::trim_end).filter(|line| !line.trim().is_empty()).collect();
    if lines.is_empty() {
        return String::new();
    }
    let tail = &lines[lines.len().saturating_sub(RUN_NOTE_LINES)..];
    format!(" Output:\n{}", tail.join("\n"))
}

thread_local! {
    /// Notes on the rule runs of the job end that [`with_run_notes`]
    /// collects on this thread (DEV-726); `None` outside one.
    static RUN_NOTES: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

fn note_run(note: String) {
    RUN_NOTES.with(|notes| {
        if let Some(notes) = notes.borrow_mut().as_mut() {
            notes.push(note);
        }
    });
}

/// Restores the collection [`with_run_notes`] replaced, also on a panic.
struct RunNotesScope(Option<Option<Vec<String>>>);

impl Drop for RunNotesScope {
    fn drop(&mut self) {
        if let Some(outer) = self.0.take() {
            RUN_NOTES.with(|notes| *notes.borrow_mut() = outer);
        }
    }
}

/// Run `f`, and return with its result a note on each rule `run` it ran on
/// this thread: what ran, for which rule, and how it ended (DEV-726). A
/// job's end puts them in the job's log; elsewhere a run's output goes to
/// stderr only.
pub(crate) fn with_run_notes<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    let mut scope = RunNotesScope(Some(RUN_NOTES.with(|notes| notes.replace(Some(Vec::new())))));
    let result = f();
    let notes = RUN_NOTES.with(|notes| notes.replace(scope.0.take().unwrap_or_default())).unwrap_or_default();
    (result, notes)
}

fn prepare_run(
    run: &AutomationRunAction,
    task: &TaskDTO,
    config: &ResolvedConfig,
    tasks_dir: &Path,
    context: &AutomationActionContext,
    tmpl: &TemplateContext,
) -> LoTaRResult<PreparedRun> {
    let (program, args, env, cwd, ignore_failure, wait, timeout) = match run {
        AutomationRunAction::Shell(raw) => {
            let expanded = tmpl.expand_for_shell(raw);
            let trimmed = expanded.script.trim().to_string();
            if trimmed.is_empty() {
                return Err(LoTaRError::ValidationError("Automation run command cannot be empty".to_string()));
            }
            // cmd.exe expands %VARS% before parsing, so it cannot keep
            // values out of the command line; refuse rather than inject.
            if cfg!(windows) && !expanded.env.is_empty() {
                return Err(LoTaRError::ValidationError(
                    "Template values in a short-form run command are not supported on Windows; use the command/args form or the LOTAR_TICKET_* environment variables".to_string(),
                ));
            }
            let (program, args) = crate::services::process_runner::shell_argv(&trimmed);
            (program, args, expanded.env.into_iter().collect::<HashMap<String, String>>(), None, false, true, DEFAULT_RUN_TIMEOUT)
        }
        AutomationRunAction::Command(command) => {
            let expanded_cmd = tmpl.expand(&command.command);
            let trimmed = expanded_cmd.trim().to_string();
            if trimmed.is_empty() {
                return Err(LoTaRError::ValidationError("Automation run command cannot be empty".to_string()));
            }
            let args = command.args.iter().map(|a| tmpl.expand(a)).collect();
            let env = command.env.iter().map(|(k, v)| (k.clone(), tmpl.expand(v))).collect();
            (
                trimmed,
                args,
                env,
                command.cwd.as_ref().map(|c| tmpl.expand(c)),
                command.ignore_failure,
                command.wait,
                match command.timeout.as_deref() {
                    None => DEFAULT_RUN_TIMEOUT,
                    Some(raw) => parse_cooldown(raw)
                        .ok_or_else(|| LoTaRError::ValidationError(format!("Invalid run timeout '{raw}': use a number followed by s, m, h or d")))?,
                },
            )
        }
    };

    let cwd = resolve_run_cwd(tasks_dir, cwd.as_deref())?;
    let mut merged_env = build_automation_env(task, config, tasks_dir, context);
    // A command's own writes wait long for a busy lock, whatever it runs
    // (DEV-1265): a write that gives up leaves the command half done.
    if std::env::var_os(crate::storage::safety::STORAGE_LOCK_WAIT_ENV).is_none() {
        merged_env.insert(crate::storage::safety::STORAGE_LOCK_WAIT_ENV.to_string(), RUN_LOCK_WAIT_MS.to_string());
    }
    merged_env.extend(env);
    Ok(PreparedRun { program, args, env: merged_env, cwd, ignore_failure, wait, timeout })
}

/// Start a prepared run. A waited-for one returns its output and the exit
/// status `ignore_failure` let pass; one that runs on returns `None`.
fn execute_prepared_run(run: PreparedRun, ticket_id: &str) -> LoTaRResult<Option<(String, Option<std::process::ExitStatus>)>> {
    let PreparedRun { program, args, env, cwd, ignore_failure, wait, timeout } = run;
    crate::storage::safety::check_no_storage_lock("an automation run command");
    let mut cmd = Command::new(&program);
    cmd.args(args).current_dir(&cwd).envs(&env);
    // The OS error alone names neither the program nor the folder (DEV-2454).
    // Its kind stays, so a job's end still runs again what a full disk stopped.
    let not_started = |err: std::io::Error| {
        let why = crate::services::process_runner::start_failure(&program, &cwd, env.get("PATH").map(String::as_str), &err);
        LoTaRError::IoError(std::io::Error::new(err.kind(), format!("Automation run command could not start `{program}` in {}: {why}", cwd.display())))
    };

    if wait {
        return run_and_wait(cmd, timeout, ignore_failure, not_started).map(Some);
    }
    // Async: spawn, then monitor in background threads for logging.
    // Keep detached commands independent of the caller's stdio handles.
    // stdin/stdout are NUL and stderr is captured by a pipe that a
    // dedicated reader drains while the exit is awaited, so a chatty
    // child cannot deadlock on a full pipe before its exit is observed.
    //
    // Windows additionally needs the child to not inherit THIS
    // process's own stdio pipe write ends: see
    // `windows_async_stdio::detach_stdio_for_async_children`.
    #[cfg(windows)]
    windows_async_stdio::detach_stdio_for_async_children();
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
    let child = crate::utils::spawn::spawn(&mut cmd).map_err(not_started)?;
    spawn_async_run_monitor(child, ticket_id.to_string());
    Ok(None)
}

/// Bounded stderr retained for async run failure logging.
const ASYNC_STDERR_LOG_LIMIT: usize = 8 * 1024;

/// How long the monitor waits for stderr EOF after the async child exits.
/// A descendant that inherited the pipe's write end keeps EOF away for its
/// own lifetime; the monitor must report without following it.
const ASYNC_STDERR_EOF_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

pub use crate::services::process_runner::BoundedTail;

/// Monitor a fire-and-forget automation child: one reader thread drains
/// stderr concurrently (so pipe backpressure can never wedge the child
/// while it runs), while this thread observes the exit and then waits at
/// most [`ASYNC_STDERR_EOF_GRACE`] for EOF. If the pipe stays open past
/// the child's exit — a descendant inherited its write end — the monitor
/// logs the bounded tail collected so far instead of blocking until that
/// descendant exits.
fn spawn_async_run_monitor(mut child: std::process::Child, task_id: String) {
    use std::io::Read;

    let stderr = child.stderr.take();
    let tail = std::sync::Arc::new(std::sync::Mutex::new(BoundedTail::new(ASYNC_STDERR_LOG_LIMIT)));
    let (eof_tx, eof_rx) = std::sync::mpsc::channel::<()>();
    if let Some(mut stderr) = stderr {
        let tail = std::sync::Arc::clone(&tail);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            loop {
                match stderr.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => tail.lock().unwrap_or_else(|e| e.into_inner()).push(&chunk[..n]),
                }
            }
            let _ = eof_tx.send(());
        });
    } else {
        let _ = eof_tx.send(());
    }

    std::thread::spawn(move || {
        let status = match child.wait() {
            Ok(status) => status,
            Err(e) => {
                eprintln!("[lotar][warn] Async automation run for task {task_id} failed to complete: {e}");
                return;
            }
        };
        let drained = stderr_eof_within_grace(&eof_rx, ASYNC_STDERR_EOF_GRACE);
        let stderr_text = tail.lock().unwrap_or_else(|e| e.into_inner()).snapshot();
        let held_note = if drained { "" } else { " (stderr pipe still open, likely held by a descendant; tail truncated)" };
        if !status.success() {
            if stderr_text.trim().is_empty() {
                eprintln!("[lotar][warn] Async automation run for task {task_id} exited with {status}{held_note}");
            } else {
                eprintln!("[lotar][warn] Async automation run for task {task_id} exited with {status}{held_note}: {}", stderr_text.trim());
            }
        } else if !drained {
            eprintln!("[lotar][warn] Async automation run for task {task_id} exited successfully; a descendant still holds its stderr pipe");
        }
    });
}

/// EOF (or a vanished reader) counts as drained; a pipe that stays silent
/// past `grace` is treated as held open by a descendant.
#[doc(hidden)]
pub fn stderr_eof_within_grace(eof_rx: &std::sync::mpsc::Receiver<()>, grace: std::time::Duration) -> bool {
    matches!(eof_rx.recv_timeout(grace), Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected))
}

/// Windows stdio inheritance scope for fire-and-forget automation runs.
///
/// Stable `std` spawns Windows children through `CreateProcessW` with
/// `bInheritHandles=TRUE` and cannot attach
/// `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` (the `CommandExt` attribute APIs
/// are nightly-only), so every child inherits ALL currently-inheritable
/// handles of this process — including our own stdout/stderr pipe write
/// ends, which whatever spawned us (Node/execa/libuv) created inheritable.
/// A `wait: false` child then holds those write ends for its whole
/// lifetime, and any observer awaiting OUR stdio EOF (execa resolves on
/// `close` = exit + streams ended) blocks until the child exits: a
/// fire-and-forget run silently couples the caller's return to the child.
///
/// Clearing `HANDLE_FLAG_INHERIT` on our own std slots removes exactly
/// those handles from every future child. `Stdio::inherit` spawns keep
/// working because std duplicates the std slot into a fresh inheritable
/// handle at spawn time (`Stdio::to_handle` → `Handle::duplicate(0, true,
/// DUPLICATE_SAME_ACCESS)`), so explicit inheritance never depended on
/// the parent flag. Only this process's own handle-table entries change;
/// no system-wide state is touched, and console handles that refuse the
/// flag change are left as-is.
#[cfg(windows)]
#[doc(hidden)]
pub mod windows_async_stdio {
    use std::sync::Once;

    type Handle = *mut core::ffi::c_void;

    pub const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
    pub const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;
    pub const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> Handle;
        fn SetHandleInformation(hObject: Handle, dwMask: u32, dwFlags: u32) -> i32;
        fn GetHandleInformation(hObject: Handle, lpdwFlags: *mut u32) -> i32;
        fn GetFileType(hObject: Handle) -> u32;
    }

    static DETACH_ONCE: Once = Once::new();

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SlotDetach {
        NoHandle,
        Cleared,
        NotClearable,
    }

    pub fn clear_std_slot(slot: u32) -> SlotDetach {
        // SAFETY: both calls take plain handle values; null and
        // INVALID_HANDLE_VALUE mean "no such stdio slot".
        unsafe {
            let handle = GetStdHandle(slot);
            if handle.is_null() || handle == usize::MAX as Handle {
                return SlotDetach::NoHandle;
            }
            if SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) != 0 { SlotDetach::Cleared } else { SlotDetach::NotClearable }
        }
    }

    /// Idempotent, process-lifetime detach of this process's own stdio
    /// write ends from every future child's inherited handle set.
    pub fn detach_stdio_for_async_children() {
        DETACH_ONCE.call_once(|| {
            let _ = clear_std_slot(STD_OUTPUT_HANDLE);
            let _ = clear_std_slot(STD_ERROR_HANDLE);
        });
    }

    pub fn std_slot_flags(slot: u32) -> Option<u32> {
        // SAFETY: GetHandleInformation writes a u32 flags value.
        unsafe {
            let handle = GetStdHandle(slot);
            if handle.is_null() || handle == usize::MAX as Handle {
                return None;
            }
            let mut flags: u32 = 0;
            if GetHandleInformation(handle, &mut flags) != 0 { Some(flags) } else { None }
        }
    }

    /// Windows `GetFileType` code for the std slot, so tests can separate
    /// captured pipe stdio (the detach must verifiably succeed there) from
    /// console/character handles (which legitimately refuse the flag
    /// change). `FILE_TYPE_UNKNOWN` (0) covers absent handles too.
    pub fn std_slot_file_type(slot: u32) -> u32 {
        // SAFETY: GetFileType returns a DWORD file-type code for the handle.
        unsafe {
            let handle = GetStdHandle(slot);
            if handle.is_null() || handle == usize::MAX as Handle {
                return 0;
            }
            GetFileType(handle)
        }
    }
}

#[cfg(test)]
pub(crate) mod action_read_barrier {
    use std::cell::RefCell;
    thread_local! { static HOOK: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) }; }
    pub(crate) fn install(hook: impl FnOnce() + 'static) {
        HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }
    pub(super) fn pause() {
        if let Some(hook) = HOOK.with(|slot| slot.borrow_mut().take()) {
            hook();
        }
    }
}

/// Fails the next checkpoint locks of this thread as a full disk would, or
/// unwinds from them as the process's exit would leave the disk.
#[cfg(test)]
pub(crate) mod checkpoint_fault {
    use std::cell::Cell;
    thread_local! {
        static DISK_FULL: Cell<bool> = const { Cell::new(false) };
        static EXITS: Cell<bool> = const { Cell::new(false) };
        static EXITS_AT: Cell<Option<&'static str>> = const { Cell::new(None) };
    }
    /// Exit at the next pass of `point`: "assigned", a ticket that has its new
    /// agent but no job yet, "queued", once it has the job, "changed", an
    /// outcome's change before its rules, "rule" after one of those, or
    /// "step" after an end rule's step.
    pub(crate) fn set_exits_at(point: Option<&'static str>) {
        EXITS_AT.with(|slot| slot.set(point));
    }
    pub(super) fn exit_at(point: &str) {
        if EXITS_AT.with(Cell::get) == Some(point) {
            set_exits_at(None);
            panic!("the process exits here, {point}");
        }
    }
    pub(crate) fn set_exits(exits: bool) {
        EXITS.with(|slot| slot.set(exits));
    }
    pub(super) fn exit() {
        assert!(!EXITS.with(Cell::get), "the process exits here");
    }
    pub(super) fn set_disk_full(full: bool) {
        DISK_FULL.with(|slot| slot.set(full));
    }
    pub(super) fn disk_full() -> bool {
        DISK_FULL.with(Cell::get)
    }
}

/// What a job event's rules read before they run.
struct JobEventInputs {
    config: ResolvedConfig,
    task: TaskDTO,
    automation: AutomationFile,
}

/// The project of the ticket `ticket_id` names today.
fn project_of(tasks_dir: &Path, ticket_id: &str) -> String {
    crate::storage::TaskId::parse(&crate::storage::moves::current_id(tasks_dir, ticket_id)).map(|parsed| parsed.project).unwrap_or_default()
}

/// `strict` for a job end (DEV-1201): a config file that doesn't parse is
/// an error, not the defaults, whose ticket writes would fail anyway and
/// lose the end rules and outcome.
fn job_event_inputs(tasks_dir: &Path, ticket_id: &str, strict: bool) -> LoTaRResult<JobEventInputs> {
    let project_prefix = crate::storage::TaskId::parse(ticket_id).map(|parsed| parsed.project).unwrap_or_default();
    let config = if strict { resolve_config_strict(tasks_dir, &project_prefix)? } else { resolve_config_for_project(tasks_dir, Some(&project_prefix))? };
    let task = TaskService::get(&Storage::new(tasks_dir), ticket_id, None)?;
    let (automation, _) = load_effective_automation(tasks_dir, Some(project_prefix.as_str()), Some(&config))?;
    Ok(JobEventInputs { config, task, automation })
}

/// Whether the ticket was deleted or its file is gone: a file that doesn't
/// parse (half-written) reads as not found too, and its job end waits.
fn ticket_gone(tasks_dir: &Path, ticket_id: &str) -> bool {
    let storage = Storage::new(tasks_dir);
    TaskService::get_including_deleted(&storage, ticket_id, None).is_ok() || storage.resolve_task_location(ticket_id).is_err()
}

fn is_job_end(event: AutomationEvent) -> bool {
    matches!(event, AutomationEvent::JobCompleted | AutomationEvent::JobFailed | AutomationEvent::JobCancelled)
}

/// A job end whose config or ticket couldn't be read (DEV-1201), or whose
/// process exited before its rules ran (DEV-2039), with the outcome recorded
/// while the job ran.
#[derive(serde::Serialize, serde::Deserialize)]
struct KeptJobEnd {
    ticket_id: String,
    event: AutomationEvent,
    job: AutomationJobContext,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outcome: Option<crate::api_types::JobOutcome>,
    /// Set on a held or kept end once its rules' checkpoint is saved: only the
    /// outcome is left to it (DEV-2045).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved_rules: Option<SavedEndRules>,
}

/// What [`without_agent_reporter_hand_back`] needs of end rules that may have run already.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedEndRules {
    /// The ticket's reporter when the job ended.
    reporter: Option<String>,
    /// Whether one of the rules assigns the ticket.
    assign: bool,
}

fn kept_job_ends_dir(tasks_dir: &Path) -> std::path::PathBuf {
    end_actions_dir(tasks_dir).join("jobs")
}

/// Keep the job's end, with its outcome taken off the job, for
/// [`AutomationService::apply_pending_outcomes`] to run.
fn keep_job_end(tasks_dir: &Path, ticket_id: &str, event: AutomationEvent, job: AutomationJobContext) -> LoTaRResult<()> {
    let dir = kept_job_ends_dir(tasks_dir);
    std::fs::create_dir_all(&dir)?;
    let name = crate::services::agent_queue_service::queue_hash(Path::new(&job.job_id));
    let _lock = crate::storage::safety::acquire_storage_lock(&dir, &name)?;
    let path = kept_job_end_path(tasks_dir, &job.job_id);
    let outcome = crate::services::agent_active_jobs::end_and_hold_outcome(tasks_dir, &job.job_id);
    save_job_end(&path, &KeptJobEnd { ticket_id: ticket_id.to_string(), event, job, outcome, saved_rules: None })
}

/// Whether a held or kept end of job `job_id` is on disk.
#[cfg(test)]
pub(crate) fn holds_job_end(tasks_dir: &Path, job_id: &str) -> bool {
    held_job_end_path(tasks_dir, job_id).exists() || kept_job_end_path(tasks_dir, job_id).exists()
}

/// A job's end no process runs, for [`AutomationService::replay_kept_job_ends`].
fn kept_job_end_path(tasks_dir: &Path, job_id: &str) -> std::path::PathBuf {
    held_job_end_path(tasks_dir, job_id).with_extension("json")
}

/// The end of a job its own process still runs, held from before its log
/// gets the final status until its rules ran (DEV-2039) and its outcome is
/// taken (DEV-2045).
fn held_job_end_path(tasks_dir: &Path, job_id: &str) -> std::path::PathBuf {
    kept_job_ends_dir(tasks_dir).join(format!("{}.held", crate::services::agent_queue_service::queue_hash(Path::new(job_id))))
}

/// Hold the job's end before its log gets the final status: if this process
/// exits before the end rules run, the takeover releases it
/// ([`release_held_job_end`]). No look at the kept ends runs a held one.
pub(crate) fn hold_job_end(tasks_dir: &Path, ticket_id: &str, event: AutomationEvent, job: Option<&AutomationJobContext>) {
    let Some(job) = job.filter(|_| is_job_end(event) || event == AutomationEvent::JobPaused) else {
        return;
    };
    let held = KeptJobEnd { ticket_id: ticket_id.to_string(), event, job: job.clone(), outcome: None, saved_rules: None };
    if let Err(err) = save_job_end(&held_job_end_path(tasks_dir, &job.job_id), &held) {
        eprintln!("The end of job {} is lost if this process exits before its rules run: {err}", job.job_id);
    }
}

fn save_job_end(path: &Path, end: &KeptJobEnd) -> LoTaRResult<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string(end).map_err(|err| LoTaRError::ValidationError(err.to_string()))?;
    crate::storage::safety::atomic_write_file(path, &json)?;
    Ok(())
}

fn read_job_end(path: &Path) -> Option<KeptJobEnd> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The end's rules are in their checkpoint: a held or kept end left by an
/// exit only has the job's outcome to apply. Runs before the first of their
/// steps, so neither a takeover nor a replay runs them again.
fn hold_only_outcome(tasks_dir: &Path, pending: &PendingEndAction) {
    let Some(job) = &pending.job else {
        return;
    };
    for path in [held_job_end_path(tasks_dir, &job.job_id), kept_job_end_path(tasks_dir, &job.job_id)] {
        let Some(mut end) = read_job_end(&path).filter(|end| end.saved_rules.is_none()) else {
            continue;
        };
        end.saved_rules = Some(SavedEndRules { reporter: pending.current.reporter.clone(), assign: pending.rule_assigns });
        if let Err(err) = save_job_end(&path, &end) {
            eprintln!("The outcome recorded during job {} is lost if this process exits before its end rules ran: {err}", job.job_id);
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// The job's end is saved elsewhere, ran or never will: forget its held end.
pub(crate) fn drop_held_job_end(tasks_dir: &Path, job_id: &str) {
    let _ = std::fs::remove_file(held_job_end_path(tasks_dir, job_id));
}

/// The job's end ran, by its own process or a replay: forget it.
fn drop_job_end(tasks_dir: &Path, job_id: &str) {
    drop_held_job_end(tasks_dir, job_id);
    let _ = std::fs::remove_file(kept_job_end_path(tasks_dir, job_id));
}

/// Drop the record of a job whose process exited after it logged the job's
/// end. An end still held becomes a kept one, with the outcome recorded
/// during the job, for the next [`AutomationService::apply_pending_outcomes`]
/// to run. One whose checkpoint was saved goes on from there, and the outcome
/// waits behind it.
pub(crate) fn release_held_job_end(tasks_dir: &Path, job_id: &str) {
    use crate::services::agent_active_jobs;
    // The process may have exited between the two writes; a checkpoint gone
    // by now was run by another look, which did this first.
    if let Some(pending) =
        std::fs::read_to_string(end_action_path(tasks_dir, job_id)).ok().and_then(|json| serde_json::from_str::<PendingEndAction>(&json).ok())
    {
        hold_only_outcome(tasks_dir, &pending);
    }
    let path = held_job_end_path(tasks_dir, job_id);
    let held = read_job_end(&path);
    if let Some(KeptJobEnd { ticket_id, saved_rules: Some(rules), .. }) = &held {
        agent_active_jobs::end_and_take_outcome(tasks_dir, job_id, ticket_id, |outcome| {
            without_agent_reporter_hand_back(outcome, rules.reporter.as_deref(), rules.assign)
        });
        agent_active_jobs::defer_outcome(tasks_dir, job_id);
    } else if let Some(mut end) = held {
        let name = crate::services::agent_queue_service::queue_hash(Path::new(job_id));
        // The replay waits until the record is gone, which takes the outcome file with it.
        let released = crate::storage::safety::acquire_storage_lock(&kept_job_ends_dir(tasks_dir), &name).map_err(LoTaRError::from).and_then(|lock| {
            // A paused job's outcome is its retry's.
            end.outcome = is_job_end(end.event).then(|| agent_active_jobs::close_outcome(tasks_dir, job_id)).flatten();
            save_job_end(&path, &end)?;
            std::fs::rename(&path, kept_job_end_path(tasks_dir, job_id))?;
            Ok(lock)
        });
        match released {
            Ok(_lock) => agent_active_jobs::unregister(tasks_dir, job_id),
            // The record stays, so the next takeover tries again.
            Err(err) => eprintln!("The end rules of job {job_id} wait for the next look: {err}"),
        }
        return;
    }
    agent_active_jobs::unregister(tasks_dir, job_id);
    drop_held_job_end(tasks_dir, job_id);
}

// Each checkpoint contains the uncompleted steps of one job-end dispatch. Keep
// its original template inputs even if a preceding part changed the ticket.
#[derive(serde::Serialize, serde::Deserialize)]
struct PendingEndAction {
    current: TaskDTO,
    event: AutomationEvent,
    job: Option<AutomationJobContext>,
    /// [`SavedEndRules::assign`].
    #[serde(default)]
    rule_assigns: bool,
    /// The ticket before the first of `steps`, or of `starts` once no step is
    /// left, when a job depends on what happens to it from there (DEV-2296).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before: Option<TicketBefore>,
    /// A change rule that sets the status or assignee runs since `before`: a
    /// moved ticket is no sign that someone else moved it.
    #[serde(default)]
    rule_moves: bool,
    /// Each step with the name of the rule it comes from.
    steps: Vec<(String, AutomationAction)>,
    /// The jobs of the steps that ran; they start after the last step.
    #[serde(default)]
    starts: Vec<AgentStart>,
    /// [`AgentStarts::queue`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queue: Option<QueueRequest>,
}

impl PendingEndAction {
    /// Note the ticket as it is before the next step or start, for a process
    /// that goes on from here after an exit.
    fn note_ticket(&mut self, storage: &Storage) {
        self.rule_moves = false;
        let needed = !self.starts.is_empty() || self.queue.is_some() || self.steps.first().is_some_and(|(_, step)| assigns(step));
        self.before = needed.then(|| TaskService::get_without_progress(storage, &self.current.id, None).ok()).flatten().map(TicketBefore::of);
    }
}

fn end_actions_dir(tasks_dir: &Path) -> std::path::PathBuf {
    let root = crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir);
    crate::services::agent_queue_service::queue_dir().join(format!("end-actions-{}", crate::services::agent_queue_service::queue_hash(&root)))
}

/// The checkpoint of a job end's unfinished rule steps, named by its job.
fn end_action_path(tasks_dir: &Path, key: &str) -> std::path::PathBuf {
    end_actions_dir(tasks_dir).join(format!("{}.json", crate::services::agent_queue_service::queue_hash(Path::new(key))))
}

fn save_end_action(path: &Path, pending: &PendingEndAction) -> LoTaRResult<()> {
    let json = serde_json::to_string(pending).map_err(|err| LoTaRError::ValidationError(err.to_string()))?;
    crate::storage::safety::atomic_write_file(path, &json)?;
    Ok(())
}

/// Job ends whose checkpoint couldn't be written (DEV-633): a full disk
/// refuses even its lock file. None of their steps ran; this process keeps
/// them and saves them at the next look for pending outcomes, which runs them.
/// Other errors aren't kept (DEV-642): a permanent one would retry forever,
/// and a busy lock's holder may be this job's checkpoint finishing its steps.
static UNSAVED_END_ACTIONS: std::sync::LazyLock<Mutex<Vec<(std::path::PathBuf, String, PendingEndAction)>>> =
    std::sync::LazyLock::new(|| Mutex::new(Vec::new()));

/// Whether a thread retries [`UNSAVED_END_ACTIONS`]; set and cleared under its lock.
static RETRYING_UNSAVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Keep a job end whose checkpoint couldn't be saved, and retry it every
/// half minute while this process runs: a server's job has no worker poll.
fn keep_unsaved_end_action(tasks_dir: &Path, key: &str, pending: PendingEndAction) {
    use std::sync::atomic::Ordering;
    let Ok(mut unsaved) = UNSAVED_END_ACTIONS.lock() else {
        return;
    };
    unsaved.push((tasks_dir.to_path_buf(), key.to_string(), pending));
    if RETRYING_UNSAVED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(30));
            let dirs: HashSet<std::path::PathBuf> = {
                let Ok(unsaved) = UNSAVED_END_ACTIONS.lock() else {
                    return;
                };
                if unsaved.is_empty() {
                    RETRYING_UNSAVED.store(false, Ordering::SeqCst);
                    return;
                }
                unsaved.iter().map(|(dir, _, _)| dir.clone()).collect()
            };
            for dir in dirs {
                AutomationService::apply_pending_outcomes(&dir);
            }
        }
    });
}

/// Whether this process keeps job ends it couldn't save yet; a worker waits for them.
pub fn has_unsaved_end_actions() -> bool {
    UNSAVED_END_ACTIONS.lock().is_ok_and(|unsaved| !unsaved.is_empty())
}

fn is_unsaved_end_action(tasks_dir: &Path, key: &str) -> bool {
    UNSAVED_END_ACTIONS.lock().is_ok_and(|unsaved| unsaved.iter().any(|(dir, job, _)| dir == tasks_dir && job == key))
}

fn is_storage_full(err: &LoTaRError) -> bool {
    matches!(err, LoTaRError::IoError(err) if err.kind() == std::io::ErrorKind::StorageFull)
}

/// A step that failed because the disk was full runs again: it didn't write the ticket.
fn is_retryable(err: &LoTaRError) -> bool {
    is_busy(err) || is_storage_full(err)
}

/// Run what is left of a job end's checkpoint: its steps, then the jobs they
/// start. `resumed` when an exit may have cut the first of them off.
fn finish_end_action(path: &Path, storage: &mut Storage, config: &ResolvedConfig, pending: &mut PendingEndAction, resumed: bool) -> LoTaRResult<()> {
    let tasks_dir = storage.root_path.clone();
    // From here on the checkpoint runs them, also after an exit.
    hold_only_outcome(&tasks_dir, pending);
    let mut cut_off = pending.before.clone().filter(|_| resumed);
    let resumed = cut_off.is_some();
    if pending.before.is_none() {
        pending.note_ticket(storage);
        if pending.before.is_some() {
            save_end_action(path, pending)?;
        }
    }
    let mut failure = None;
    while let Some((rule, step)) = pending.steps.first().cloned() {
        let context = AutomationActionContext {
            event: pending.event,
            job: pending.job.clone(),
            previous: None,
            comment: None,
            unblocked_by: Vec::new(),
            rule,
            vars: Vec::new(),
            keep_assignee: false,
        };
        let step = match cut_off.take() {
            Some(before) => rest_of_step(storage, config, pending, step, &context, &before),
            None => step,
        };
        let mut starts = AgentStarts { jobs: std::mem::take(&mut pending.starts), queue: pending.queue.take(), checkpoint: None };
        let result = retry_while_busy(|| apply_action(storage, &pending.current, config, &step, &context, &mut starts));
        pending.starts = starts.jobs;
        pending.queue = starts.queue;
        if let Err(err) = result {
            if is_retryable(&err) {
                // Nothing cut the step off: it runs as a whole again.
                pending.before = None;
                save_end_action(path, pending)?;
                return Err(err);
            }
            // Permanent failures must not replay external commands on every
            // poll. The jobs of the steps before it still start.
            failure = Some(err);
            pending.steps.clear();
            pending.note_ticket(storage);
            if let Err(err) = save_end_action(path, pending) {
                std::fs::remove_file(path)?;
                eprintln!("The jobs the end rules of {} start are not saved: {err}", pending.current.id);
            }
            break;
        }
        pending.steps.remove(0);
        pending.note_ticket(storage);
        save_end_action(path, pending)?;
        #[cfg(test)]
        checkpoint_fault::exit_at("step");
    }
    while let Some(start) = pending.starts.first().cloned() {
        if let Some(before) = cut_off.take()
            && let Ok(ticket) = TaskService::get_without_progress(storage, &pending.current.id, None)
        {
            if has_job_since(&tasks_dir, &ticket, start.assignee.as_deref(), &before) {
                pending.starts.remove(0);
                pending.note_ticket(storage);
                save_end_action(path, pending)?;
                continue;
            }
            // Someone moved the ticket since: it stays as it is, without a job.
            if !pending.rule_moves && !before.moves(&ticket).is_empty() {
                pending.queue = None;
                break;
            }
        }
        let has_job = |pending: &PendingEndAction| {
            let (Some(before), Some(agent)) = (&pending.before, start.assignee.as_deref()) else {
                return false;
            };
            has_job_since(&tasks_dir, &pending.current, Some(agent), before)
        };
        let had_job = resumed && has_job(pending);
        match retry_while_busy(|| start_agent(storage, &pending.current.id, config, &start)) {
            Err(err) if is_retryable(&err) => {
                // Not started: the next look starts it.
                pending.before = None;
                if path.exists() {
                    save_end_action(path, pending)?;
                }
                return Err(err);
            }
            Err(err) => failure = failure.or(Some(err)),
            Ok(_) => {
                if resumed
                    && !had_job
                    && has_job(pending)
                    && let (Some(job), Some(agent)) = (&pending.job, start.assignee.as_deref())
                {
                    note_queued_for_exited(&tasks_dir, config, &job.job_id, &pending.current.id, agent);
                }
            }
        }
        pending.starts.remove(0);
        pending.note_ticket(storage);
        if path.exists() {
            save_end_action(path, pending)?;
        }
    }
    // An exit cut the move itself off: a ticket someone moved since stays as it is.
    if let Some(before) = cut_off
        && !pending.rule_moves
        && TaskService::get_without_progress(storage, &pending.current.id, None).is_ok_and(|ticket| !before.moves(&ticket).is_empty())
    {
        pending.queue = None;
    }
    if let Some(queue) = &pending.queue
        && let Err(err) = retry_while_busy(|| queue.apply(&tasks_dir, &pending.current.id))
    {
        if is_retryable(&err) {
            return Err(err);
        }
        failure = failure.or(Some(err));
    }
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    failure.map_or(Ok(()), Err)
}

fn assigns(action: &AutomationAction) -> bool {
    action.tell_agent.is_some() || action.set.as_ref().is_some_and(|set| set.assignee.is_some())
}

/// What is left of an end rule's `step` that an exit cut off after `before`
/// was saved (DEV-2296). When the step had handed the ticket to its agent and
/// nobody moved it since, the agent's job goes to `starts` here; a ticket
/// someone moved keeps its status and assignee and gets no job, also none of
/// the steps before.
fn rest_of_step(
    storage: &Storage,
    config: &ResolvedConfig,
    pending: &mut PendingEndAction,
    mut step: AutomationAction,
    context: &AutomationActionContext,
    before: &TicketBefore,
) -> AutomationAction {
    let Ok(ticket) = TaskService::get_without_progress(storage, &pending.current.id, None) else {
        return step;
    };
    let tmpl = TemplateContext::from_task(&pending.current).with_job(context.job.as_ref());
    let moves = before.moves(&ticket);
    let handed_over = assigns(&step) && matches!(moves.as_slice(), [changes] if changes.iter().any(|change| change.field == "assignee"));
    let status = step.set.as_ref().and_then(|set| set.status.as_deref()).map(|status| tmpl.expand(status));
    let set_status = matches!(moves.as_slice(), [changes] if changes.iter().all(|change| {
        change.field == "status" && change.new.as_deref().zip(status.as_deref()).is_some_and(|(new, status)| eq_letters(new, status.trim()))
    }));
    let ours = moves.is_empty() || handed_over || set_status;
    if !ours {
        pending.starts.clear();
        pending.queue = None;
        step.queue = None;
        pending.steps.iter_mut().for_each(|(_, step)| step.queue = None);
    }
    if step.tell_agent.is_some() {
        // It starts the job also for an agent the ticket has already.
        if !ours || has_job_since(&storage.root_path, &ticket, ticket.assignee.as_deref(), before) {
            step.tell_agent = None;
        }
        return step;
    }
    // A build before DEV-2307 queued the job within the step.
    if handed_over && !has_job_since(&storage.root_path, &ticket, ticket.assignee.as_deref(), before) {
        let run = step.agent.as_ref().map(|agent| AgentRunSettings::from_action(agent, &tmpl)).unwrap_or_default();
        pending.starts.extend(AgentStart::on_assignment(Some(&context.rule), before.ticket.assignee.as_deref(), ticket.assignee.as_deref(), config, run));
    }
    if moves.is_empty() { step } else { without_set_fields(&step, true, true).into_owned() }
}

fn note_queued_for_exited(tasks_dir: &Path, config: &ResolvedConfig, job_id: &str, ticket_id: &str, agent: &str) {
    let message =
        format!("The lotar process exited before it queued the {agent} job of {ticket_id}; lotar (pid {}) queued the {agent} job.", std::process::id());
    let entry = crate::services::agent_log_service::JobLogEntry {
        kind: "agent_job_progress".to_string(),
        at: time::now_rfc3339(),
        message: Some(message),
        sequence: None,
        tool: None,
        plan: None,
        transcript: None,
        question: None,
    };
    let logs_dir = crate::services::agent_log_service::effective_logs_dir(tasks_dir, config.agent().agent_logs_dir.as_deref());
    let workspace_root = tasks_dir.parent().unwrap_or(tasks_dir);
    if let Err(err) = crate::services::agent_log_service::AgentLogService::append_event(workspace_root, logs_dir.as_deref(), job_id, entry) {
        eprintln!("Could not note the queued job in the log of job {job_id}: {err}");
    }
}

/// Whether `assignee`, an agent as `@name` (`None`: any), got a job on
/// `ticket` after `before`: one that waits, runs or has ended. The queue is
/// read first, as a job goes from there to the records and logs.
fn has_job_since(tasks_dir: &Path, ticket: &TaskDTO, assignee: Option<&str>, before: &TicketBefore) -> bool {
    let agent = assignee.map(|assignee| assignee.trim_start_matches('@'));
    let ours = |id: &str, profile: Option<&str>| crate::storage::identity::aliases_match(id, &ticket.id) && (agent.is_none() || profile == agent);
    let since = |at: &str| matches!((time::parse_rfc3339(at), time::parse_rfc3339(&before.at)), (Ok(at), Ok(before)) if at >= before);
    let entries = |entry: &AgentQueueEntry| ours(&entry.ticket_id, Some(&entry.agent));
    AgentQueueService::list_pending(tasks_dir).is_ok_and(|pending| pending.iter().any(entries))
        || AgentQueueService::list_parked(tasks_dir).is_ok_and(|parked| parked.iter().any(|item| entries(&item.entry) && since(&item.entry.queued_at)))
        || crate::services::agent_active_jobs::queued_elsewhere(tasks_dir).iter().any(|job| ours(&job.ticket_id, job.agent.as_deref()))
        || AgentJobService::folder_jobs(tasks_dir).iter().any(|job| ours(&job.ticket_id, job.agent.as_deref()) && since(&job.created_at))
}

fn end_action_steps(actions: &[(String, AutomationAction)]) -> Vec<(String, AutomationAction)> {
    let mut steps = Vec::new();
    for (rule, action) in actions {
        let mut push = |step| steps.push((rule.clone(), step));
        let mut patch = action.clone();
        patch.comment = None;
        patch.note = None;
        patch.notify = None;
        patch.run = None;
        patch.tell_agent = None;
        patch.archive = None;
        if let Some(sprint) = patch.add.as_mut().and_then(|add| add.sprint.take()) {
            push(AutomationAction { add: Some(Box::new(AutomationTagAction { sprint: Some(sprint), ..Default::default() })), ..Default::default() });
        }
        if let Some(sprint) = patch.remove.as_mut().and_then(|remove| remove.sprint.take()) {
            push(AutomationAction { remove: Some(Box::new(AutomationTagAction { sprint: Some(sprint), ..Default::default() })), ..Default::default() });
        }
        push(patch);
        if let Some(comment) = &action.comment {
            push(AutomationAction { comment: Some(comment.clone()), ..Default::default() });
        }
        if let Some(note) = &action.note {
            push(AutomationAction { note: Some(note.clone()), ..Default::default() });
        }
        if let Some(notify) = &action.notify {
            push(AutomationAction { notify: Some(notify.clone()), ..Default::default() });
        }
        if let Some(run) = &action.run {
            push(AutomationAction { run: Some(run.clone()), ..Default::default() });
        }
        if let Some(tell) = &action.tell_agent {
            push(AutomationAction { tell_agent: Some(tell.clone()), agent: action.agent.clone(), ..Default::default() });
        }
        if let Some(archive) = action.archive {
            push(AutomationAction { archive: Some(archive), ..Default::default() });
        }
    }
    steps
}

/// Lock a job end's checkpoint, creating its folder.
fn lock_end_action(tasks_dir: &Path, key: &str) -> std::io::Result<crate::storage::safety::StorageLock> {
    #[cfg(test)]
    {
        checkpoint_fault::exit();
        if checkpoint_fault::disk_full() {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
    }
    let dir = end_actions_dir(tasks_dir);
    std::fs::create_dir_all(&dir)?;
    let name = crate::services::agent_queue_service::queue_hash(Path::new(key));
    crate::storage::safety::acquire_storage_lock(&dir, &name)
}

/// Save a new checkpoint under its lock; an existing one wins.
fn save_new_end_action(tasks_dir: &Path, key: &str, pending: &PendingEndAction) -> LoTaRResult<()> {
    let _lock = lock_end_action(tasks_dir, key)?;
    let path = end_action_path(tasks_dir, key);
    if !path.exists() {
        save_end_action(&path, pending)?;
    }
    Ok(())
}

/// Save the checkpoint `fresh` of the job end `key` and run its steps;
/// `on_kept` runs once an exit no longer loses them, or this process keeps them.
fn apply_durable_end_action(storage: &mut Storage, config: &ResolvedConfig, fresh: PendingEndAction, key: &str, on_kept: impl Fn()) -> LoTaRResult<()> {
    let tasks_dir = storage.root_path.clone();
    let path = end_action_path(&tasks_dir, key);
    let keep = |err: LoTaRError, pending: PendingEndAction| {
        if !is_storage_full(&err) {
            return err;
        }
        keep_unsaved_end_action(&tasks_dir, key, pending);
        on_kept();
        LoTaRError::ValidationError(format!("{err}; the end rules are kept and run once their checkpoint can be saved"))
    };
    let _lock = match lock_end_action(&tasks_dir, key) {
        Ok(lock) => lock,
        Err(err) => return Err(keep(err.into(), fresh)),
    };
    let mut pending = if path.exists() {
        serde_json::from_str(&std::fs::read_to_string(&path)?).map_err(|err| LoTaRError::ValidationError(err.to_string()))?
    } else {
        if let Err(err) = save_end_action(&path, &fresh) {
            return Err(keep(err, fresh));
        }
        fresh
    };
    on_kept();
    let resumed = pending.before.is_some();
    finish_end_action(&path, storage, config, &mut pending, resumed)
}

/// Save the checkpoints of this tasks directory's kept job ends, so the replay
/// runs them; one that fails other than on a full disk or busy lock is dropped.
fn save_unsaved_end_actions(tasks_dir: &Path) {
    let Ok(mut unsaved) = UNSAVED_END_ACTIONS.lock() else {
        return;
    };
    unsaved.retain(|(dir, key, pending)| {
        if dir != tasks_dir {
            return true;
        }
        match save_new_end_action(tasks_dir, key, pending) {
            Ok(()) => false,
            Err(err) if is_retryable(&err) => true,
            Err(err) => {
                eprintln!("End rules for {}: {err}", pending.current.id);
                false
            }
        }
    });
}

fn replay_end_actions(tasks_dir: &Path) {
    save_unsaved_end_actions(tasks_dir);
    let dir = end_actions_dir(tasks_dir);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|name| name.to_str()) else {
            continue;
        };
        let Ok(_lock) = crate::storage::safety::acquire_storage_lock(&dir, name) else {
            continue;
        };
        let Ok(json) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut pending) = serde_json::from_str::<PendingEndAction>(&json) else {
            continue;
        };
        let project = crate::storage::TaskId::parse(&pending.current.id).map(|id| id.project).unwrap_or_default();
        if let Ok(config) = resolve_config_for_project(tasks_dir, Some(&project))
            && let Err(err) = finish_end_action(&path, &mut Storage::new(tasks_dir), &config, &mut pending, true)
        {
            eprintln!("Pending end rule for {}: {err}", pending.current.id);
        }
    }
}

/// Apply one automation action.
///
/// Collection updates (tags, custom fields, relationships) compose against
/// the freshest persisted task state so sequential actions across rules and
/// hooks in one dispatch keep earlier committed changes instead of
/// overwriting them with event-time snapshots. `current` stays the
/// event-time snapshot: templates and assignee alias tokens keep resolving
/// the pre-change values that conditions were matched against.
///
/// The agent job it starts goes to `starts`, for once the event's other rules
/// ran; it stays there when a later part of the action fails.
/// Returns notes for the manual run, such as a skipped question.
fn apply_action(
    storage: &mut Storage,
    current: &TaskDTO,
    config: &ResolvedConfig,
    action: &AutomationAction,
    action_context: &AutomationActionContext,
    starts: &mut AgentStarts,
) -> LoTaRResult<Vec<String>> {
    let job_end = action_context.job.as_ref().filter(|_| is_job_end(action_context.event)).map(|job| job.job_id.as_str());
    recording_changes(storage, &current.id, &action_context.rule, |storage| {
        noting_refusal(storage, &current.id, job_end, |storage| apply_action_steps(storage, current, config, action, action_context, starts))
    })
}

/// Run `act` and record what it changed on the ticket as the changes of `rule`.
fn recording_changes<T>(storage: &mut Storage, ticket_id: &str, rule: &str, act: impl FnOnce(&mut Storage) -> T) -> T {
    let before = crate::rule_changes::collecting().then(|| TaskService::get_without_progress(storage, ticket_id, None).ok()).flatten();
    let result = act(storage);
    // A rule that failed partway may have changed the ticket too.
    if let Some(before) = before
        && let Ok(after) = TaskService::get_without_progress(storage, ticket_id, None)
    {
        crate::rule_changes::record(changes_between(&before, &after).into_iter().map(|change| RuleChange {
            id: after.id.clone(),
            rule: rule.to_string(),
            change,
        }));
    }
    result
}

/// What happened to a ticket between two reads: its new history entries and
/// comments, and its sprints, which its history doesn't record.
fn changes_between(before: &TaskDTO, after: &TaskDTO) -> Vec<TaskChange> {
    let mut changes: Vec<TaskChange> = after.history.iter().skip(before.history.len()).flat_map(|entry| entry.changes.clone()).collect();
    if before.sprints != after.sprints {
        let listed = |sprints: &[u32]| (!sprints.is_empty()).then(|| sprints.iter().map(u32::to_string).collect::<Vec<_>>().join(", "));
        changes.push(TaskChange { field: "sprints".into(), old: listed(&before.sprints), new: listed(&after.sprints) });
    }
    let comments = after.comments.iter().skip(before.comments.len());
    changes.extend(comments.map(|comment| TaskChange { field: "comment".into(), old: None, new: Some(comment.text.clone()) }));
    // The history writes an emptied list as an empty value.
    for change in &mut changes {
        change.old.take_if(|old| old.is_empty());
        change.new.take_if(|new| new.is_empty());
    }
    changes
}

fn apply_action_steps(
    storage: &mut Storage,
    current: &TaskDTO,
    config: &ResolvedConfig,
    action: &AutomationAction,
    action_context: &AutomationActionContext,
    starts: &mut AgentStarts,
) -> LoTaRResult<Vec<String>> {
    let action = &*without_set_fields(action, false, action_context.keep_assignee);
    // Compose against the latest persisted state, including side effects of
    // earlier actions in this dispatch (collection commits, sprint
    // assignment, comments). No step reads its epic progress, which would
    // read every ticket for each one a rule acts on (DEV-1565).
    let base = TaskService::get_without_progress(storage, &current.id, None)?;
    #[cfg(test)]
    action_read_barrier::pause();

    let tmpl = action_context.vars.iter().fold(
        TemplateContext::from_task(current)
            .with_previous(action_context.previous.as_ref())
            .with_job(action_context.job.as_ref())
            .with_comment(action_context.comment.as_ref())
            .with_unblocked(&action_context.unblocked_by),
        |tmpl, (key, value)| tmpl.with_var(key, value),
    );

    let mut patch = TaskUpdate::default();
    let mut updated_tags = base.tags.clone();
    let mut custom_fields = base.custom_fields.clone();
    let add = action.add.as_deref().map(|add| expand_tag_action(add, |value| tmpl.expand(value)));
    let remove = action.remove.as_deref().map(|remove| expand_tag_action(remove, |value| tmpl.expand(value)));
    let has_relationship_delta =
        [add.as_ref(), remove.as_ref()].into_iter().flatten().any(|action| action.depends_on.is_some() || action.blocks.is_some() || action.related.is_some());

    let mut rejected = Vec::new();
    if let Some(set) = action.set.as_ref() {
        rejected = apply_set_action(set, current, config, storage, &mut patch, &mut updated_tags, &mut custom_fields, |value| tmpl.expand(value))?;
    }

    apply_tag_actions(add.as_ref(), remove.as_ref(), &mut updated_tags);
    let mut releases = base.releases.clone();
    if let Some(add) = add.as_ref() {
        if let Some(sprint_ref) = add.sprint.as_ref() {
            apply_sprint_action(storage, &current.id, sprint_ref, true)?;
        }
        if let Some(reference) = add.release.as_deref() {
            apply_release_change(&storage.root_path, &mut releases, reference, true);
        }
    }
    if let Some(remove) = remove.as_ref() {
        if let Some(sprint_ref) = remove.sprint.as_ref() {
            apply_sprint_action(storage, &current.id, sprint_ref, false)?;
        }
        if let Some(reference) = remove.release.as_deref() {
            apply_release_change(&storage.root_path, &mut releases, reference, false);
        }
    }
    // Added and removed on the ticket as it is stored when the rule writes, so
    // a change made meanwhile stays; `set: tags` replaces the list (DEV-2255,
    // DEV-2257).
    let mut edit = TaskEdit::default();
    edit.change_releases(&base.releases, &releases);
    if action.set.as_ref().is_some_and(|set| set.tags.is_some() || set.labels.is_some()) {
        patch.tags = (updated_tags != base.tags).then_some(updated_tags);
    } else {
        edit.change_tags(&base.tags, &updated_tags);
    }
    edit.change_fields(&base.custom_fields, &custom_fields);
    let changes = patch_has_changes(&patch) || !edit.is_empty();
    let update_context = TaskUpdateContext { edit: Some(edit), ..TaskUpdateContext::automation_disabled() };

    let mut next_task = None;
    if has_relationship_delta {
        // Under the task's locks: moves come from what the update looked up
        // before them (DEV-815).
        next_task = Some(TaskService::update_with_relationship_delta(storage, &base.id, patch, update_context, |relationships, current| {
            if let Some(add) = &add {
                apply_relationship_action(Some(current), add, true, relationships);
            }
            if let Some(remove) = &remove {
                apply_relationship_action(Some(current), remove, false, relationships);
            }
        })?);
    } else if changes {
        next_task = Some(TaskService::update_with_context(storage, &base.id, patch, update_context)?);
    }
    // A manual run that assigns the agent the ticket already has starts its
    // job too, as `tell_agent` does: the run asks for that agent (DEV-701).
    let reassigns_agent = matches!(action_context.event, AutomationEvent::Manual) && action.set.as_ref().is_some_and(|set| set.assignee.is_some());
    let mut notes = Vec::new();
    if let Some(updated) = next_task.as_ref().or(reassigns_agent.then_some(&base)) {
        let run = action.agent.as_ref().map(|agent| AgentRunSettings::from_action(agent, &tmpl)).unwrap_or_default();
        let previous = if reassigns_agent { None } else { base.assignee.as_deref() };
        starts.add(storage, AgentStart::on_assignment(Some(&action_context.rule), previous, updated.assignee.as_deref(), config, run));
    }

    if let Some(place) = action.queue {
        starts.queue = Some(QueueRequest { rule: action_context.rule.clone(), place });
    }

    // A value the ticket can't take, or a date nobody can read, changes
    // nothing: the ticket says so before the rule's comment reads as if it
    // had (DEV-1452).
    for (field, value) in rejected {
        let text = format!("Automation rule '{}' didn't set {} '{value}' on {}: {}", action_context.rule, field.label(), current.id, field.refusal(&value));
        note_run(text.clone());
        append_automation_comment(storage, &current.id, &text)?;
    }

    let task_for_env = next_task.as_ref().unwrap_or(&base);

    if let Some(comment) = action.comment.as_ref() {
        let (text, question) = expand_comment(comment, |raw| tmpl.expand(raw));
        if !text.trim().is_empty() {
            match question {
                Some(question) => {
                    let asked = TaskService::ask_question_with_context(storage, &current.id, &text, question, CommentContext::automation())?;
                    if let Some(open) = asked.identical_open {
                        let note = format!("Not posted: {} has this question open since {open}", current.id);
                        note_run(note.clone());
                        notes.push(note);
                    }
                }
                None => append_automation_comment(storage, &current.id, &text)?,
            }
        }
    }

    if let Some(note) = action.note.as_deref() {
        let text = tmpl.expand(note);
        if !text.trim().is_empty() {
            crate::services::ticket_event_log::note(storage, &current.id, &text)?;
        }
    }

    // No `lotar trust` needed: it runs no command, and only the server of this tasks folder sends it.
    if let Some((title, body)) = action.notify.as_ref().and_then(|notify| expand_notify(notify, current, |raw| tmpl.expand(raw))) {
        let data = serde_json::json!({"id": current.id, "rule": action_context.rule, "title": title, "body": body});
        crate::api_events::notify_devices(&storage.root_path, &crate::api_events::ApiEvent { kind: "automation_notify".into(), data });
    }

    if let Some(run) = action.run.as_ref() {
        // Repository rules run commands only in a trusted workspace (DEV-259).
        if run_allowed(&storage.root_path, task_for_env) {
            if let Err(err) = execute_run_action(run, task_for_env, config, storage.root_path.as_path(), action_context, &tmpl) {
                // A server's log line alone left the owner's answer looking
                // unanswered (DEV-808): the ticket says what stopped.
                if let Some(why) = run_timeout(&err) {
                    let text =
                        format!("Automation rule '{}' stopped its run on {}: {why}. The rule's actions after it didn't run.", action_context.rule, current.id);
                    if let Err(note) = append_automation_comment(storage, &current.id, &text) {
                        eprintln!("[lotar][warn] {text} (no comment on the ticket: {note})");
                    }
                } else if met_busy_lock(&err) {
                    // Its runs all met the busy lock: the ticket says so once
                    // the lock frees (DEV-1265).
                    let why = match &err {
                        LoTaRError::ValidationError(msg) => msg.clone(),
                        other => other.to_string(),
                    };
                    let text = format!(
                        "Automation rule '{}' ran its command on {} {} times; each time a storage lock was busy and a write it made did not run. The rule's actions after it didn't run. {why}",
                        action_context.rule,
                        current.id,
                        RUN_BUSY_RERUNS + 1
                    );
                    if let Err(note) = retry_while_busy(|| append_automation_comment(storage, &current.id, &text)) {
                        eprintln!("[lotar][warn] {text} (no comment on the ticket: {note})");
                    }
                }
                return Err(err);
            }
        } else {
            let kept = keep_skipped_run(run, task_for_env, config, storage.root_path.as_path(), action_context, &tmpl);
            note_run(format!("Automation rule '{}' skipped its run on {}: this workspace isn't trusted (`lotar trust`).", action_context.rule, current.id));
            report_skipped_run(storage, &current.id, &action_context.rule, kept)?;
            // `lotar trust` may have taken the skipped runs between the trust
            // check and the record above: replay it then (DEV-821).
            if kept && TrustService::allows_commands(&storage.root_path) {
                AutomationService::rerun_skipped_runs(&storage.root_path);
            }
        }
    }

    if let Some(tell) = action.tell_agent.as_ref() {
        let message = tmpl.expand(&tell.message).trim().to_string();
        if !message.is_empty() {
            let run = action.agent.as_ref().map(|agent| AgentRunSettings::from_action(agent, &tmpl)).unwrap_or_default();
            let told = tell_agent(storage, &current.id, config, &message, tell.agent.as_deref(), run, false);
            let start = note_told(storage, &current.id, &action_context.rule, told)?;
            starts.add(storage, start);
        }
    }

    if let Some(archive) = action.archive {
        // A rule's own archive runs no `archived` rules (DEV-1038).
        let _paused = crate::hooks::TaskEventsPaused::new();
        TaskService::archive_with_receipt(storage, &current.id, None, archive)?;
    }

    Ok(notes)
}

/// A job's hand-back to the ticket's reporter reaches no one when that
/// reporter is an agent name (claude, codex): nothing picks up a ticket
/// assigned to it. When an end rule assigns the ticket, that hand-back
/// (its status and assignee) is dropped and the rule decides (owner
/// 2026-11-14, DEV-528). `None` when nothing is left to apply.
fn without_agent_reporter_hand_back(outcome: crate::api_types::JobOutcome, reporter: Option<&str>, rule_assigns: bool) -> Option<crate::api_types::JobOutcome> {
    let to_agent_reporter = outcome.assignee.as_deref().is_some_and(|assignee| {
        reporter.is_some_and(|reporter| eq_letters(reporter, assignee))
            && crate::config::types::AgentRunnerKind::NAMES.iter().any(|runner| runner.eq_ignore_ascii_case(assignee))
    });
    if rule_assigns && to_agent_reporter { None } else { Some(outcome) }
}

/// Whether the ticket's assignee is no longer the one its job started with.
pub fn reassigned_during_job(job: &AutomationJobContext, assignee: Option<&str>) -> bool {
    job.assignee_at_start.as_deref().is_some_and(|at_start| at_start != assignee.unwrap_or_default())
}

/// The action without the `set` fields a job outcome decides (DEV-320).
fn without_outcome_fields<'a>(action: &'a AutomationAction, outcome: Option<&crate::api_types::JobOutcome>) -> std::borrow::Cow<'a, AutomationAction> {
    without_set_fields(action, outcome.is_some_and(|outcome| outcome.status.is_some()), outcome.is_some_and(|outcome| outcome.assignee.is_some()))
}

/// The action without its `set.status` and/or `set.assignee`.
fn without_set_fields(action: &AutomationAction, status: bool, assignee: bool) -> std::borrow::Cow<'_, AutomationAction> {
    if !status && !assignee {
        return std::borrow::Cow::Borrowed(action);
    }
    let mut action = action.clone();
    if let Some(set) = action.set.as_mut() {
        if status {
            set.status = None;
        }
        if assignee {
            set.assignee = None;
        }
    }
    std::borrow::Cow::Owned(action)
}

/// Apply the status/assignee recorded while a job ran. The agent made
/// that change, so it fires the change rules (updated, assigned) as the
/// same change outside a job would, with `previous` the ticket after the
/// end rules ran (DEV-406); an agent profile as the new assignee starts
/// its job.
///
/// `before` is set when an exit cut this off (DEV-2296): once the ticket has
/// the change, only the change rules and the agent's job are left, and a
/// ticket someone moved since stays as it is. An exit while the change rules
/// run drops the rest of them, so none runs twice; the jobs asked for by then
/// still start.
fn apply_job_outcome(
    storage: &mut Storage,
    ticket_id: &str,
    config: &ResolvedConfig,
    outcome: &crate::api_types::JobOutcome,
    before: Option<&TicketBefore>,
) -> LoTaRResult<()> {
    let tasks_dir = storage.root_path.clone();
    let base = TaskService::get(storage, ticket_id, None)?;
    if let Some(before) = before {
        let moves = before.moves(&base);
        if let [changes, later @ ..] = moves.as_slice() {
            let recorded = |change: &&TaskChange| {
                let value = if change.field == "status" { &outcome.status } else { &outcome.assignee };
                value.as_deref().zip(change.new.as_deref()).is_some_and(|(value, new)| eq_letters(value, new))
            };
            if !later.is_empty() || !changes.iter().all(recorded) {
                return Ok(());
            }
            return run_outcome_rules(storage, config, outcome, &before.ticket, &base, Some(before));
        }
    }
    crate::services::agent_active_jobs::note_applying(&tasks_dir, &outcome.holder, &base)?;
    let patch = TaskUpdate { status: outcome.status.clone(), assignee: outcome.assignee.clone(), ..TaskUpdate::default() };
    let receipt = noting_refusal(storage, &base.id, Some(&outcome.holder), |storage| {
        TaskService::update_with_receipt(storage, &base.id, patch, TaskUpdateContext::automation_disabled())
    })?;
    if !receipt.changed {
        return Ok(());
    }
    #[cfg(test)]
    checkpoint_fault::exit_at("changed");
    run_outcome_rules(storage, config, outcome, &base, &receipt.dto, None)
}

/// Run the change rules of an applied outcome, then start its agent's job and
/// theirs. The jobs are in the job end's checkpoint before the outcome is
/// settled, so an exit from there on leaves them to the next process and
/// runs no rule twice. `cut_off` when an exit came before that.
fn run_outcome_rules(
    storage: &mut Storage,
    config: &ResolvedConfig,
    outcome: &crate::api_types::JobOutcome,
    previous: &TaskDTO,
    updated: &TaskDTO,
    cut_off: Option<&TicketBefore>,
) -> LoTaRResult<()> {
    let tasks_dir = storage.root_path.clone();
    let lock = lock_end_action(&tasks_dir, &outcome.holder);
    let checkpoint = PendingEndAction {
        current: updated.clone(),
        event: AutomationEvent::JobCompleted,
        job: Some(AutomationJobContext {
            job_id: outcome.holder.clone(),
            runner: String::new(),
            agent: None,
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        }),
        rule_assigns: false,
        before: None,
        rule_moves: false,
        steps: Vec::new(),
        starts: Vec::new(),
        queue: None,
    };
    let mut starts = AgentStarts { checkpoint: lock.is_ok().then(|| (end_action_path(&tasks_dir, &outcome.holder), checkpoint)), ..AgentStarts::default() };
    let keep_assignee = outcome.keep_assignee && outcome.assignee.is_some();
    let mut failures = AutomationService::run_update_rules(storage, Some(previous), updated, config, keep_assignee, &mut starts, |storage, start, starts| {
        // A build before DEV-2307 queued the job before it settled the outcome.
        let queued = cut_off.is_some_and(|before| has_job_since(&tasks_dir, updated, updated.assignee.as_deref(), before));
        starts.add(storage, start.filter(|_| !queued));
        crate::services::agent_active_jobs::settle_outcome(&tasks_dir, &outcome.holder);
    })?;
    if let Some((path, mut pending)) = starts.checkpoint {
        pending.starts = starts.jobs;
        pending.queue = starts.queue;
        if let Err(err) = finish_end_action(&path, storage, config, &mut pending, cut_off.is_some()) {
            failures.push(err.to_string());
        }
    } else {
        failures.extend(start_agents(storage, &updated.id, config, starts).1);
    }
    failures_result(&failures)
}

/// Fields of a `set` block whose values are checked, named as in automation YAML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CheckedField {
    Status,
    Priority,
    Type,
    Title,
    Effort,
    DueDate,
    Assignee,
    Reporter,
}

impl CheckedField {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Priority => "priority",
            Self::Type => "type",
            Self::Title => "title",
            Self::Effort => "effort",
            Self::DueDate => "due_date",
            Self::Assignee => "assignee",
            Self::Reporter => "reporter",
        }
    }

    /// An effort, due date or name whose template only the run can expand: neither
    /// the check on save nor the preview can judge it.
    pub(crate) fn is_left_to_run(self, value: &str) -> bool {
        matches!(self, Self::Effort | Self::DueDate | Self::Assignee | Self::Reporter) && value.contains("${{")
    }

    /// An empty value for a field every ticket has (DEV-2047).
    pub(crate) fn is_empty_required(self, value: &str) -> bool {
        matches!(self, Self::Status | Self::Priority | Self::Type | Self::Title) && value.trim().is_empty()
    }

    /// Why a value was skipped, for the ticket's comment.
    fn refusal(self, value: &str) -> String {
        let person_refusal = |label, value| validation::check_names_someone(label, value).and_then(|()| validation::check_person_format(label, value)).err();
        if self.is_empty_required(value) {
            return format!("every ticket has a {}, so a rule can't clear it.", self.label());
        }
        match self {
            Self::Title => String::new(),
            Self::Status | Self::Priority | Self::Type => "the project doesn't configure it.".to_string(),
            Self::Effort => "it is not a valid effort such as 2h or 5pt.".to_string(),
            Self::DueDate => validation::normalize_due_date(value).err().unwrap_or_default(),
            Self::Assignee => person_refusal("Assignee", value).unwrap_or_default(),
            Self::Reporter => person_refusal("Reporter", value).unwrap_or_default(),
        }
    }
}

/// Typed view of an action's `set` block, parsed once and shared by apply,
/// preview (simulate) and validation so the supported fields and enum
/// parsing cannot drift between them (DEV-118).
///
/// Text values are passed through `expand` (template expansion on apply,
/// identity elsewhere). Enum values that do not parse against the project
/// config, efforts that are none and due dates nobody can read are skipped
/// and reported in `rejected`; a relative due date becomes the date it means.
/// Assignee and reporter stay raw: checking them ([`SetPlan::check_people`])
/// and resolving aliases such as `@me` or agent profiles is the caller's job.
#[derive(Debug, Default)]
pub(crate) struct SetPlan {
    pub status: Option<TaskStatus>,
    pub priority: Option<Priority>,
    pub task_type: Option<TaskType>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub due_date: Option<String>,
    pub effort: Option<String>,
    pub assignee: Option<String>,
    pub reporter: Option<String>,
    /// Values from `tags`, else from its alias `labels`/`label`.
    pub tags: Option<Vec<String>>,
    pub custom_fields: BTreeMap<String, serde_yaml_ng::Value>,
    /// Inputs (after expansion) that did not parse.
    pub rejected: Vec<(CheckedField, String)>,
}

impl SetPlan {
    pub(crate) fn parse(set: &AutomationActionSet, config: &ResolvedConfig, mut expand: impl FnMut(&str) -> String) -> Self {
        let mut plan = SetPlan::default();
        if let Some(value) = set.status.as_ref() {
            let value = expand(value);
            match TaskStatus::parse_with_config(&value, config) {
                Ok(status) => plan.status = Some(status),
                Err(_) => plan.rejected.push((CheckedField::Status, value)),
            }
        }
        if let Some(value) = set.priority.as_ref() {
            let value = expand(value);
            match Priority::parse_with_config(&value, config) {
                Ok(priority) => plan.priority = Some(priority),
                Err(_) => plan.rejected.push((CheckedField::Priority, value)),
            }
        }
        if let Some(value) = set.task_type.as_ref() {
            let value = expand(value);
            match TaskType::parse_with_config(&value, config) {
                Ok(task_type) => plan.task_type = Some(task_type),
                Err(_) => plan.rejected.push((CheckedField::Type, value)),
            }
        }
        if let Some(value) = set.title.as_deref() {
            let value = crate::storage::task::single_line_title(expand(value));
            if value.trim().is_empty() {
                plan.rejected.push((CheckedField::Title, value));
            } else {
                plan.title = Some(value);
            }
        }
        plan.description = set.description.as_deref().map(&mut expand);
        if let Some(value) = set.due_date.as_deref() {
            let value = expand(value);
            match validation::resolve_due_date(&value, None) {
                Ok(due_date) => plan.due_date = Some(due_date.unwrap_or_default()),
                Err(_) => plan.rejected.push((CheckedField::DueDate, value)),
            }
        }
        if let Some(value) = set.effort.as_deref() {
            let value = expand(value);
            // An empty value clears the effort.
            match crate::utils::effort::parse_effort(&value) {
                Ok(parsed) => plan.effort = Some(parsed.canonical),
                Err(_) if value.trim().is_empty() => plan.effort = Some(String::new()),
                Err(_) => plan.rejected.push((CheckedField::Effort, value)),
            }
        }
        plan.assignee = set.assignee.as_deref().map(&mut expand);
        plan.reporter = set.reporter.as_deref().map(&mut expand);
        plan.tags = set.tags.as_ref().or(set.labels.as_ref()).map(|values| expand_values(values, &mut expand));
        plan.custom_fields = set.custom_fields.iter().flatten().map(|(key, value)| (key.clone(), expand_custom_value(value, &mut expand))).collect();
        plan
    }

    /// Skip an assignee or reporter `task` can't take (DEV-1653). Tokens such
    /// as `@assignee_or_reporter` read as names and pass.
    fn check_people(&mut self, task: &TaskDTO, config: &ResolvedConfig, tasks_dir: &Path) {
        let project = crate::storage::TaskId::parse(&task.id).map(|parsed| parsed.project).ok();
        let people = validation::PersonCheck {
            config,
            tasks_dir: Some(tasks_dir),
            project: project.as_deref(),
            on_ticket: [task.assignee.as_deref(), task.reporter.as_deref()],
        };
        for (field, value) in [(CheckedField::Assignee, &mut self.assignee), (CheckedField::Reporter, &mut self.reporter)] {
            if let Some(refused) = value.take_if(|value| people.check(field.label(), value).is_err()) {
                self.rejected.push((field, refused));
            }
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "independent inputs from the single caller; bundling them only for this lint would not clarify the call")]
fn apply_set_action(
    set: &AutomationActionSet,
    current: &TaskDTO,
    config: &ResolvedConfig,
    storage: &Storage,
    patch: &mut TaskUpdate,
    updated_tags: &mut Vec<String>,
    custom_fields: &mut crate::types::CustomFields,
    expand: impl FnMut(&str) -> String,
) -> LoTaRResult<Vec<(CheckedField, String)>> {
    let tasks_dir = storage.root_path.as_path();
    let mut plan = SetPlan::parse(set, config, expand);
    plan.check_people(current, config, tasks_dir);
    if let Some(status) = plan.status {
        patch.status = Some(status.to_string());
    }
    if let Some(priority) = plan.priority {
        patch.priority = Some(priority.to_string());
    }
    if let Some(task_type) = plan.task_type {
        patch.task_type = Some(task_type.to_string());
    }
    if let Some(title) = plan.title {
        patch.title = Some(title);
    }
    if let Some(description) = plan.description {
        patch.description = Some(description);
    }
    if let Some(due_date) = plan.due_date {
        patch.due_date = Some(due_date);
    }
    if let Some(effort) = plan.effort {
        patch.effort = Some(effort);
    }
    // A token such as `@reporter` can stand for a "none" an old ticket holds:
    // the field then stays as it is.
    let takes_name = |name: &str| !crate::utils::member::names_nobody(name) || name.strip_prefix('@').is_some_and(|name| config.is_agent(name));
    if let Some(value) = plan.assignee.as_deref() {
        patch.assignee = resolve_assignee_value(value, current, config, storage).filter(|name| takes_name(name));
    }
    if let Some(value) = plan.reporter.as_deref() {
        patch.reporter = resolve_reporter_value(value, current, tasks_dir).filter(|name| takes_name(name));
    }

    if let Some(values) = plan.tags {
        *updated_tags = normalize_tags(values);
    }

    for (key, value) in plan.custom_fields {
        crate::utils::custom_fields::set_value(custom_fields, &key, value);
    }

    Ok(plan.rejected)
}

/// The automation `set:` an answer's option makes (DEV-488).
pub(crate) fn option_set_as_action(set: &crate::types::OptionSet) -> AutomationActionSet {
    AutomationActionSet {
        status: set.status.clone(),
        assignee: set.assignee.clone(),
        reporter: set.reporter.clone(),
        priority: set.priority.clone(),
        task_type: set.task_type.clone(),
        due_date: set.due_date.clone(),
        effort: set.effort.clone(),
        tags: set.tags.clone().map(StringOrVec::List),
        ..AutomationActionSet::default()
    }
}

/// The update that applies an answered option's `set:` to `current`, as an
/// automation `set:` would, without template expansion: option text comes
/// from whoever asked (DEV-488).
pub(crate) fn option_set_patch(storage: &Storage, current: &TaskDTO, config: &ResolvedConfig, set: &crate::types::OptionSet) -> LoTaRResult<TaskUpdate> {
    let mut patch = TaskUpdate::default();
    let mut tags = current.tags.clone();
    let mut custom_fields = current.custom_fields.clone();
    apply_set_action(&option_set_as_action(set), current, config, storage, &mut patch, &mut tags, &mut custom_fields, str::to_string)?;
    if tags != current.tags {
        patch.tags = Some(tags);
    }
    Ok(patch)
}

/// Add and remove the action's tags, whatever their case. An added tag stays
/// when only another spelling of it is removed (DEV-2352).
fn apply_tag_actions(add: Option<&AutomationTagAction>, remove: Option<&AutomationTagAction>, tags: &mut Vec<String>) {
    let values = |action: Option<&AutomationTagAction>| normalize_tags(action.map(tag_action_values).unwrap_or_default());
    let (added, removed) = (values(add), values(remove));
    if added.is_empty() && removed.is_empty() {
        return;
    }
    let holds = |tags: &[String], tag: &str| tags.iter().any(|held| eq_letters(held, tag));
    let stays = |tag: &String| !holds(&removed, tag) || (added.contains(tag) && !removed.contains(tag));
    let mut merged = normalize_tags(std::mem::take(tags));
    merged.retain(stays);
    for tag in &added {
        if stays(tag) && !holds(&merged, tag) {
            merged.push(tag.clone());
        }
    }
    *tags = merged;
}

/// `current`: the ID a reference means today; old IDs of moved tasks name
/// the task they became (DEV-183).
fn apply_relationship_action(
    current: Option<&dyn Fn(&str) -> String>,
    action: &AutomationTagAction,
    add: bool,
    relationships: &mut crate::types::TaskRelationships,
) {
    let identity = |value: &str| match (current, crate::storage::TaskId::parse(value)) {
        (Some(current), Ok(_)) => current(value),
        (None, Ok(id)) => id.canonical(),
        (_, Err(_)) => value.to_string(),
    };
    let modify_vec = |vec: &mut Vec<String>, values: &[String], add: bool| {
        if add {
            for v in values {
                let trimmed = v.trim();
                let key = identity(trimmed);
                if !trimmed.is_empty() && !vec.iter().any(|e| identity(e) == key) {
                    vec.push(key);
                }
            }
        } else {
            let remove: HashSet<String> = values.iter().map(|v| identity(v.trim())).collect();
            vec.retain(|e| !remove.contains(&identity(e)));
        }
    };

    if let Some(vals) = action.depends_on.as_ref() {
        modify_vec(&mut relationships.depends_on, &vals.as_vec(), add);
    }
    if let Some(vals) = action.blocks.as_ref() {
        modify_vec(&mut relationships.blocks, &vals.as_vec(), add);
    }
    if let Some(vals) = action.related.as_ref() {
        modify_vec(&mut relationships.related, &vals.as_vec(), add);
    }
}

/// Add or remove the release a reference names (`@next`: the first planned
/// release in version order). An unknown release is skipped, as for sprints.
fn apply_release_change(tasks_root: &Path, releases: &mut Vec<u32>, reference: &str, add: bool) {
    let records = crate::services::release_service::ReleaseService::list(tasks_root).unwrap_or_default();
    let found = if reference.trim().eq_ignore_ascii_case("@next") {
        records.iter().find(|record| !record.release.is_released())
    } else {
        crate::services::release_service::resolve_in(&records, reference).ok()
    };
    let Some(record) = found else {
        return;
    };
    *releases = crate::services::release_service::ReleaseService::with_release(tasks_root, releases, record.id, add);
}

fn apply_sprint_action(storage: &mut Storage, task_id: &str, sprint_ref: &str, add: bool) -> LoTaRResult<()> {
    use crate::services::sprint_assignment;

    // A rule's own sprint change runs no rules (DEV-2147).
    let _paused = crate::hooks::TaskEventsPaused::new();

    let mut records = SprintService::list(storage)?;
    if records.is_empty() {
        return Ok(());
    }

    let reference = match sprint_ref.trim().to_ascii_lowercase().as_str() {
        "@active" | "active" => None, // resolve_sprint_id defaults to active
        other => Some(other.to_string()),
    };

    let sprint_id = match sprint_assignment::resolve_sprint_id(&records, reference.as_deref()) {
        Ok(id) => id,
        Err(_) => return Ok(()), // silently skip if no matching sprint
    };

    let tasks = vec![task_id.to_string()];
    if add {
        let _ = sprint_assignment::assign_tasks(
            storage,
            &mut records,
            &tasks,
            Some(&sprint_id.to_string()),
            true,  // allow_closed
            false, // force_single
        );
    } else {
        let _ = sprint_assignment::remove_tasks(storage, &mut records, &tasks, Some(&sprint_id.to_string()));
    }
    Ok(())
}

/// A comment action's text and question with their `${{...}}` templates
/// filled in: the text and each option's label (DEV-852).
pub(crate) fn expand_comment(comment: &AutomationComment, mut expand: impl FnMut(&str) -> String) -> (String, Option<crate::types::CommentQuestion>) {
    let text = expand(comment.text());
    let question = comment.question().cloned().map(|mut question| {
        for option in &mut question.options {
            option.label = expand(&option.label);
        }
        question
    });
    (text, question)
}

/// A `notify` action's title and body with their `${{...}}` templates filled in. An empty one is filled from the ticket;
/// `None` when both are empty: then nobody is notified.
fn expand_notify(notify: &AutomationNotify, ticket: &TaskDTO, mut expand: impl FnMut(&str) -> String) -> Option<(String, String)> {
    let (title, body) = notify.parts();
    let (title, body) = (expand(title).trim().to_string(), expand(body).trim().to_string());
    match (title.is_empty(), body.is_empty()) {
        (true, true) => None,
        (true, false) => Some((format!("{}: {}", ticket.id, ticket.title), body)),
        (false, true) => Some((title, ticket.title.clone())),
        (false, false) => Some((title, body)),
    }
}

/// Append a comment to a task through the shared comment pipeline (used
/// by the automation comment action). The comment is recorded under the
/// `automation` actor and never re-dispatches `on.commented` rules, so
/// comment actions cannot recurse.
fn append_automation_comment(storage: &mut Storage, task_id: &str, text: &str) -> LoTaRResult<()> {
    TaskService::add_comment_with_context(storage, task_id, text, CommentContext::automation()).map(|_| ())
}

/// A status note nobody needs to act on (DEV-1027): to the ticket's event
/// log outside git, else a comment.
fn append_automation_note(storage: &mut Storage, task_id: &str, text: &str) -> LoTaRResult<()> {
    crate::services::ticket_event_log::note(storage, task_id, text)
}

fn patch_has_changes(patch: &TaskUpdate) -> bool {
    patch.title.is_some()
        || patch.description.is_some()
        || patch.status.is_some()
        || patch.priority.is_some()
        || patch.task_type.is_some()
        || patch.assignee.is_some()
        || patch.reporter.is_some()
        || patch.due_date.is_some()
        || patch.effort.is_some()
        || patch.tags.is_some()
        || patch.custom_fields.is_some()
        || patch.relationships.is_some()
        || patch.sprints.is_some()
        || patch.releases.is_some()
}

/// An action's model or effort with its `${{...}}` templates filled in
/// (DEV-316). An empty result means "not set", so the job keeps the
/// profile's own value instead of getting an empty flag.
fn expand_run_setting(raw: Option<&str>, expand: impl FnOnce(&str) -> String) -> Option<String> {
    raw.map(|raw| expand(raw).trim().to_string()).filter(|value| !value.is_empty())
}

/// Run settings an automation action gives the job its assignment starts.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct AgentRunSettings {
    /// `model`, `effort` and `provider` keep `${{ticket.*}}` as a template until
    /// the event's rules ran ([`Self::for_ticket`]).
    model: Option<String>,
    effort: Option<String>,
    provider: Option<String>,
    session: Option<crate::config::types::AgentSession>,
    /// `${{ticket.*}}` still a template, filled in when the job starts.
    prompt: Option<String>,
    /// Still a template: the job fills it in from the ticket when it starts.
    thread_name: Option<String>,
}

impl AgentRunSettings {
    fn from_action(agent: &crate::automation::types::AutomationAgentAction, tmpl: &TemplateContext) -> Self {
        Self {
            model: expand_run_setting(agent.model.as_deref(), |raw| tmpl.expand_keeping_ticket(raw)),
            effort: expand_run_setting(agent.effort.as_deref(), |raw| tmpl.expand_keeping_ticket(raw)),
            provider: expand_run_setting(agent.provider.as_deref(), |raw| tmpl.expand_keeping_ticket(raw)),
            session: agent.session,
            prompt: agent.prompt.as_ref().map(|prompt| tmpl.expand_keeping_ticket(prompt)).filter(|prompt| !prompt.trim().is_empty()),
            thread_name: thread_name_template(agent.thread_name.as_deref()),
        }
    }

    /// The settings with the model, effort and provider `task` gives them.
    fn for_ticket(self, task: &TaskDTO) -> Self {
        let tmpl = TemplateContext::from_task(task);
        let fill = |raw: Option<String>| expand_run_setting(raw.as_deref(), |raw| tmpl.expand_ticket_only(raw));
        Self { model: fill(self.model), effort: fill(self.effort), provider: fill(self.provider), ..self }
    }
}

/// An agent job an event starts once all its rules ran, so it gets the
/// ticket's fields as they left them (DEV-2307).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct AgentStart {
    /// The rule that starts it; `None` for the change's own assignment.
    rule: Option<String>,
    /// The agent the ticket was assigned to, as `@name`; `None` for a
    /// message's follow-up to a running job, which takes that job's agent.
    assignee: Option<String>,
    run: AgentRunSettings,
    /// The message of a `tell_agent` that found no running job.
    message: Option<String>,
}

/// A rule's `queue`: moves the ticket's waiting jobs once those of the event
/// are queued (DEV-2335). A ticket without one stays as it is.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct QueueRequest {
    rule: String,
    place: AutomationQueuePlace,
}

impl QueueRequest {
    fn apply(&self, tasks_dir: &Path, ticket_id: &str) -> LoTaRResult<()> {
        AgentQueueService::move_waiting_first(tasks_dir, ticket_id, self.place == AutomationQueuePlace::Machine)
    }
}

/// The jobs an event's rules asked for so far.
#[derive(Default)]
struct AgentStarts {
    jobs: Vec<AgentStart>,
    /// The `queue` of the last rule that has one, for once the jobs are queued.
    queue: Option<QueueRequest>,
    /// Where they are saved as they come, so an exit while the rules run
    /// leaves them to the next process; `None` for an event that isn't resumed.
    checkpoint: Option<(std::path::PathBuf, PendingEndAction)>,
}

impl AgentStarts {
    fn add(&mut self, storage: &Storage, start: Option<AgentStart>) {
        if let Some(start) = start {
            self.jobs.push(start);
            self.save(storage, false);
        }
    }

    /// `rule_moves` before a rule that sets the status or assignee runs.
    fn save(&mut self, storage: &Storage, rule_moves: bool) {
        let Some((path, pending)) = self.checkpoint.as_mut() else {
            return;
        };
        pending.starts.clone_from(&self.jobs);
        pending.queue.clone_from(&self.queue);
        if pending.starts.is_empty() && pending.queue.is_none() && !path.exists() {
            return;
        }
        pending.note_ticket(storage);
        pending.rule_moves = rule_moves;
        if let Err(err) = save_end_action(path, pending) {
            eprintln!("The agent jobs of {} are lost if this process exits before they start: {err}", pending.current.id);
        }
    }
}

impl AgentStart {
    /// The job an assignment starts: `None` when the assignee stays or is no agent.
    fn on_assignment(rule: Option<&str>, previous: Option<&str>, new: Option<&str>, config: &ResolvedConfig, run: AgentRunSettings) -> Option<Self> {
        let assignee = new.filter(|new| previous != Some(*new) && new.strip_prefix('@').is_some_and(|name| config.is_agent(name)))?;
        Some(Self { rule: rule.map(str::to_string), assignee: Some(assignee.to_string()), run, message: None })
    }
}

/// Start the jobs of an event whose rules ran, in the order they were asked
/// for, then move them where a rule's `queue` says. Returns why some don't run
/// now, by rule, and the failures.
fn start_agents(storage: &mut Storage, ticket_id: &str, config: &ResolvedConfig, starts: AgentStarts) -> (Vec<(String, String)>, Vec<String>) {
    let mut notes = Vec::new();
    let mut failures = Vec::new();
    for start in starts.jobs {
        match retry_while_busy(|| start_agent(storage, ticket_id, config, &start)) {
            Ok(note) => notes.extend(start.rule.zip(note)),
            Err(err) => {
                let message = format!("Could not start the {} job on {ticket_id}: {err}", start.assignee.as_deref().unwrap_or("follow-up"));
                report_automation_failure(&storage.root_path, ticket_id, start.rule.as_deref().unwrap_or("agent assignment"), &message);
                failures.push(message);
            }
        }
    }
    if let Some(queue) = starts.queue
        && let Err(err) = retry_while_busy(|| queue.apply(&storage.root_path, ticket_id))
    {
        let message = format!("Could not move the waiting job of {ticket_id} to the front: {err}");
        report_automation_failure(&storage.root_path, ticket_id, &queue.rule, &message);
        failures.push(message);
    }
    (notes, failures)
}

/// [`start_agents`] for a manual run: each rule's entry says why its job doesn't run now.
fn start_for_entries(storage: &mut Storage, ticket_id: &str, config: &ResolvedConfig, starts: AgentStarts, entries: &mut [ManualRunEntry]) {
    let jobs = starts.jobs.into_iter().map(|start| (start.rule.clone(), AgentStarts { jobs: vec![start], ..AgentStarts::default() }));
    let queue = starts.queue.map(|queue| (Some(queue.rule.clone()), AgentStarts { queue: Some(queue), ..AgentStarts::default() }));
    for (rule, starts) in jobs.chain(queue) {
        let entry = entries.iter_mut().find(|entry| Some(&entry.rule) == rule.as_ref());
        let (notes, failures) = start_agents(storage, ticket_id, config, starts);
        if let Some(entry) = entry {
            entry.warnings.extend(notes.into_iter().map(|(_, note)| note));
            if entry.error.is_none() {
                entry.error = failures.into_iter().next();
            }
        }
    }
}

/// Start one job with the ticket as it is now. A ticket that a later rule
/// took from the agent gets none. Returns why the job doesn't run now.
fn start_agent(storage: &mut Storage, ticket_id: &str, config: &ResolvedConfig, start: &AgentStart) -> LoTaRResult<Option<String>> {
    let task = TaskService::get_without_progress(storage, ticket_id, None)?;
    if let Some(agent) = start.assignee.as_deref().filter(|agent| task.assignee.as_deref() != Some(*agent)) {
        let now = task.assignee.as_deref().map_or_else(|| "is unassigned".to_string(), |assignee| format!("is assigned to {assignee}"));
        let why = format!("No {agent} job: {} {now} since the event's other rules ran.", task.id);
        append_automation_note(storage, &task.id, &why)?;
        return Ok(Some(why));
    }
    let start_job = |storage: &Storage, task: &TaskDTO, run: AgentRunSettings| {
        maybe_queue_agent_on_assignment(&storage.root_path, None, task.assignee.as_deref(), task, config, run.for_ticket(task))
    };
    // A job that can't be queued says so on the ticket (DEV-2348).
    let assign = |storage: &mut Storage| {
        start_job(storage, &task, start.run.clone()).unwrap_or_else(|failure| {
            if let Err(err) = append_automation_note(storage, &task.id, &failure) {
                report_automation_failure(&storage.root_path, &task.id, "agent assignment", &format!("{failure} The note could not be written: {err}"));
            }
            Some(failure)
        })
    };
    let Some(rule) = start.rule.as_deref() else {
        return Ok(assign(storage));
    };
    recording_changes(storage, ticket_id, rule, |storage| {
        let Some(message) = start.message.as_deref() else {
            return Ok(assign(storage));
        };
        // A job may have started since: it gets the message instead.
        let told = match tell_agent(storage, ticket_id, config, message, None, start.run.clone(), true) {
            Ok(Told::Starts { run, .. }) => TaskService::get_without_progress(storage, ticket_id, None)
                .map(|task| start_job(storage, &task, run).unwrap_or_else(Some).map_or(Told::Done, Told::Later)),
            told => told,
        };
        note_told(storage, ticket_id, rule, told).map(|_| None)
    })
}

/// A rule's `thread_name`, left as a template: the job fills it in from the
/// ticket when it starts, as it does the profile's (DEV-619).
fn thread_name_template(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim).filter(|raw| !raw.is_empty()).map(str::to_string)
}

/// The run settings for a job started by assigning the ticket by hand: those
/// of the first rule that assigns the same agent profile and says how its
/// job runs (DEV-576). A review or merge profile assigned by hand then gets
/// the review or merge prompt, not the generic one that changes the repo.
fn assignment_run_settings(automation: &AutomationFile, task: &TaskDTO) -> AgentRunSettings {
    let Some(assignee) = task.assignee.as_deref().filter(|assignee| assignee.starts_with('@')) else {
        return AgentRunSettings::default();
    };
    let agent = automation
        .automation
        .rules()
        .iter()
        .filter(|rule| rule.is_enabled())
        .flat_map(|rule| rule.on.actions())
        .filter(|action| action.set.as_ref().and_then(|set| set.assignee.as_deref()).is_some_and(|value| value.trim() == assignee))
        .find_map(|action| action.agent.as_ref());
    agent.map(|agent| AgentRunSettings::from_action(agent, &TemplateContext::from_task(task))).unwrap_or_default()
}

/// Queue `req` for the worker, whose queue checks the prerequisites again
/// before the job starts (DEV-524, DEV-530). `Err` says why it isn't queued.
fn enqueue_for_prerequisites_check(tasks_dir: &Path, req: AgentJobCreateRequest) -> Result<(), String> {
    let ticket = req.ticket_id.clone();
    let _watch = step(&ticket, "the agent queue to take the job");
    AgentQueueService::enqueue(tasks_dir, req).map(|_| ()).map_err(|err| {
        let message = format!("Could not queue the agent job: {err}");
        report_automation_failure(tasks_dir, &ticket, "agent assignment", &message);
        message
    })
}

/// The max_iterations safety net: why `agent_name`'s job on `task` is
/// refused, after tagging the ticket automation-limit-reached and saying so
/// on it; `None` lets the job start. The merge job is never refused
/// (owner 2026-12-17, DEV-1421): a failed merge goes back through fix and
/// review, whose starts the guard still counts. The agent jobs' limit refuses
/// every other start; the one of command jobs in a row only the next command
/// job, since an agent job ends the row (DEV-1560).
fn loop_guard_refusal(tasks_dir: &Path, task: &TaskDTO, config: &ResolvedConfig, agent_name: &str) -> Option<String> {
    if crate::services::agent_job_service::is_merge_profile(Some(agent_name)) {
        return None;
    }
    let project_prefix = crate::storage::TaskId::parse(&task.id).ok().map(|parsed| parsed.project).unwrap_or_default();
    let (automation, _) = load_effective_automation(tasks_dir, Some(project_prefix.as_str()), Some(config)).ok()?;
    let limit = automation.automation.max_iterations().unwrap_or(DEFAULT_MAX_ITERATIONS);
    let watch = step(&task.id, "the job logs of the last day (loop guard)");
    let ended = loop_guard_jobs(tasks_dir, task);
    drop(watch);
    let starts_command = config.agent().agent_profiles.get(agent_name).is_some_and(|profile| runs_command(&profile.runner));
    let (count, what) = if ended.agent.len() >= limit as usize {
        (&ended.agent, "command jobs between them not counted, the limit (max_iterations)")
    } else if starts_command && ended.command_row.len() >= limit as usize {
        (&ended.command_row, "all of them command jobs, the limit for command jobs in a row (also max_iterations)")
    } else {
        return None;
    };
    let mut storage = Storage::new(tasks_dir);
    let _watch = step(&task.id, "the ticket update (tag automation-limit-reached)");
    let tagged = TaskEdit { add_tags: vec!["automation-limit-reached".to_string()], ..TaskEdit::default() };
    let _ = TaskService::update_with_context(
        &mut storage,
        &task.id,
        TaskUpdate::default(),
        TaskUpdateContext { edit: Some(tagged), ..TaskUpdateContext::automation_disabled() },
    );
    // Said on the ticket on every path, the merge after a review too
    // (DEV-1421): status and assignee alone don't tell that no job runs.
    // A zero limit refuses every start, also with no jobs and after
    // an answer (DEV-1422): only a higher limit lets one through.
    let reason = if limit == 0 {
        format!(
            "No @{agent_name} job on {}: the limit (max_iterations) is 0, so the loop guard refuses every guarded start, also after an answer. Raise max_iterations in the automation rules, then assign the agent again. Tagged automation-limit-reached",
            task.id
        )
    } else {
        let next = match loop_guard_frees_at(count, limit as usize) {
            Some(at) => format!("The next start is possible from {}", at.strftime("%Y-%m-%d %H:%M UTC")),
            None => "The next start is possible once fewer jobs ended in the last 24 hours".to_string(),
        };
        format!(
            "No @{agent_name} job on {}: {} agent jobs ended on it in the last 24 hours since the last answer to a question, {what} is {limit}. {next}, or at once after an answer to a question on the ticket; then assign the agent again. Tagged automation-limit-reached",
            task.id,
            count.len()
        )
    };
    let _ = append_automation_comment(&mut storage, &task.id, &reason);
    Some(reason)
}

/// Whether `agent`'s jobs start only once their ticket's prerequisites are
/// done: `wait_for_prerequisites` of its profile, on unless set (DEV-2240).
fn waits_for_prerequisites(config: &ResolvedConfig, agent: &str) -> bool {
    config.agent().agent_profiles.get(agent).and_then(|profile| profile.wait_for_prerequisites).unwrap_or(true)
}

/// Hold `req` back while `task` has open prerequisites: park it and block
/// the ticket, or queue it when it can't be parked or the check fails.
/// `Ok` gives `req` back to start now; `Err` is what
/// [`maybe_queue_agent_on_assignment`] returns instead (`Ok(None)`: queued,
/// the ticket's note says why).
fn prerequisites_route(
    tasks_dir: &Path,
    task: &TaskDTO,
    config: &ResolvedConfig,
    agent_name: &str,
    req: AgentJobCreateRequest,
) -> Result<AgentJobCreateRequest, Result<Option<String>, String>> {
    if !waits_for_prerequisites(config, agent_name) {
        return Ok(req);
    }
    let mut storage = Storage::new(tasks_dir);
    let watch = step(&task.id, "the prerequisites check");
    let dependencies = find_blocked_dependencies(&storage, task);
    drop(watch);
    match dependencies {
        Ok(blocked_by) if blocked_by.is_empty() => Ok(req),
        Ok(blocked_by) => {
            let waits = format!("{} waits for {}", task.id, blocked_by.join(", "));
            // A job that can't be parked waits in the queue, which checks the
            // prerequisites again before it starts (DEV-530).
            let watch = step(&task.id, "the ticket update and the agent queue to park the job");
            let parked = mark_task_blocked(&mut storage, task, config, &AgentQueueEntry::retry_of(&req, None, None), &blocked_by);
            drop(watch);
            let Err(err) = parked else {
                return Err(Ok(Some(waits)));
            };
            report_automation_failure(tasks_dir, &task.id, "agent assignment", &format!("Could not hold the job for its prerequisites: {err}"));
            Err(enqueue_for_prerequisites_check(tasks_dir, req).map(|()| Some(waits)))
        }
        // A check that fails is no prerequisite (DEV-524): the ticket keeps
        // its state, and the queue checks again before the job starts.
        Err(err) => {
            let message =
                format!("The prerequisites could not be checked ({err}). The @{agent_name} job waits in the queue, which checks them again before it starts.");
            let watch = step(&task.id, "the ticket note on the failed prerequisites check");
            let _ = append_automation_note(&mut storage, &task.id, &message);
            drop(watch);
            report_automation_failure(tasks_dir, &task.id, "agent assignment", &message);
            // Queued for the worker; the note above says why.
            Err(enqueue_for_prerequisites_check(tasks_dir, req).map(|()| None))
        }
    }
}

/// Automatically queue an agent job when the assignee changes to an agent profile.
/// This is the implicit behavior: assigning a ticket to an agent starts a job.
/// Returns why the agent's job doesn't run now, for [`tell_agent`] to say on
/// the ticket (DEV-525); `None` when it runs, is queued for the worker, or
/// the assignee is no agent. `Err` is a job that could not be queued, which
/// the caller says on the ticket.
fn maybe_queue_agent_on_assignment(
    tasks_dir: &Path,
    previous_assignee: Option<&str>,
    new_assignee: Option<&str>,
    task: &TaskDTO,
    config: &ResolvedConfig,
    run: AgentRunSettings,
) -> Result<Option<String>, String> {
    // No change in assignee
    if previous_assignee == new_assignee {
        return Ok(None);
    }

    // Check if new assignee is an agent profile
    let Some(agent_name) = new_assignee
        .filter(|assignee| assignee.starts_with('@'))
        .map(|assignee| assignee.trim_start_matches('@'))
        .filter(|name| config.is_agent(name))
        .map(str::to_string)
    else {
        return Ok(None);
    };
    #[cfg(test)]
    checkpoint_fault::exit_at("assigned");

    // An Epic gets no job, whatever the rules say (DEV-1060); the ticket says why.
    if let Some(reason) = crate::services::agent_job_service::epic_refuses_job(task) {
        let mut storage = Storage::new(tasks_dir);
        let _ = append_automation_comment(&mut storage, &task.id, &format!("No @{agent_name} job: {reason}"));
        return Ok(Some(reason));
    }

    // Don't queue if there's already an active job for this ticket. One that
    // only runs its end rules in another process won't read the ticket again:
    // the new job waits in the queue until it is gone (DEV-1621).
    let watch = step(&task.id, "its running jobs");
    let elsewhere = crate::services::agent_active_jobs::for_ticket_elsewhere(tasks_dir, &task.id);
    let ending = elsewhere.as_ref().is_some_and(|job| crate::services::agent_active_jobs::is_ending(tasks_dir, &job.job_id));
    let has_job = AgentJobService::has_active_job(&task.id) || (elsewhere.is_some() && !ending);
    drop(watch);
    if has_job {
        return Ok(Some(format!("{} already has a job; it reads the ticket when it starts", task.id)));
    }

    if let Some(reason) = loop_guard_refusal(tasks_dir, task, config, &agent_name) {
        return Ok(Some(reason));
    }

    let req = AgentJobCreateRequest {
        ticket_id: task.id.clone(),
        prompt: run.prompt.unwrap_or_else(|| DEFAULT_AUTO_PROMPT.to_string()),
        runner: None,
        agent: Some(agent_name.clone()),
        model: run.model,
        effort: run.effort,
        provider: run.provider,
        session: run.session,
        thread_name: run.thread_name,
        quota_function: None,
    };

    let req = match prerequisites_route(tasks_dir, task, config, &agent_name, req) {
        Ok(req) => req,
        Err(not_now) => return not_now,
    };

    // This job replaces one still parked from an earlier assignment. Dropped
    // first: once the job is queued, the worker may park it again.
    let _watch = step(&task.id, "the agent queue to take the job");
    if let Err(err) = AgentQueueService::take_parked(tasks_dir, &req.ticket_id) {
        report_automation_failure(tasks_dir, &task.id, "agent assignment", &format!("Could not drop the job that waited for the prerequisites: {err}"));
    }
    let ticket = req.ticket_id.clone();
    let server = matches!(AgentJobService::orchestrator_mode(), AgentOrchestratorMode::Server);
    // Its job may wait there from an earlier event: a second one doesn't
    // start beside it (DEV-2542).
    let started = if server && AgentQueueService::has_waiting(tasks_dir, &ticket, &agent_name) {
        AgentQueueService::enqueue(tasks_dir, req).map(|_| Some(format!("{ticket} already has a job in the queue; it reads the ticket when it starts")))
    } else if server && !ending {
        AgentJobService::start_or_queue(req, tasks_dir).map(|why| why.map(|why| format!("The agent job is queued: {why}")))
    } else {
        AgentQueueService::enqueue(tasks_dir, req).map(|_| None)
    };
    #[cfg(test)]
    checkpoint_fault::exit_at("queued");
    // An assignment that can't start its job must say so (DEV-278).
    started.map_err(|err| {
        let message = format!("Could not start an agent job: {err}");
        report_automation_failure(tasks_dir, &ticket, "agent assignment", &message);
        message
    })
}

/// Name `what` on stderr while it keeps `ticket`'s automation waiting over
/// 10 s (DEV-1316): a replay killed at its time limit said nothing about
/// where it hung.
fn step(ticket: &str, what: &str) -> crate::utils::step_watch::StepWatch {
    crate::utils::step_watch::watch(Some(ticket), what)
}

/// Print an automation failure that belongs to no rule and send it as an
/// `automation_failed` event (DEV-278).
pub(crate) fn report_automation_failure(tasks_dir: &Path, ticket: &str, rule: &str, message: &str) {
    eprintln!("[lotar][warn] {ticket}: {message}");
    crate::api_events::emit_failure(
        tasks_dir,
        &crate::api_events::ApiEvent { kind: "automation_failed".into(), data: serde_json::json!({"id": ticket, "rule": rule, "message": message}) },
    );
}

/// The `tell_agent` action (DEV-384), also the start-or-queue path for
/// other hooks: a running job on the ticket gets the message as its next
/// turn; a job that can't take it gets a follow-up job queued behind it.
/// Otherwise the ticket goes to its agent, which starts with the message as
/// the next turn of the ticket's last session where there is one. A job
/// never tells itself: an agent's own comment doesn't come back to it.
/// The job itself is the caller's to start ([`Told::Starts`]), also the
/// follow-up unless the event's rules ran (`rules_ran`).
fn tell_agent(
    storage: &mut Storage,
    ticket_id: &str,
    config: &ResolvedConfig,
    message: &str,
    fallback: Option<&str>,
    mut run: AgentRunSettings,
    rules_ran: bool,
) -> LoTaRResult<Told> {
    let tasks_dir = storage.root_path.clone();
    let task = TaskService::get(storage, ticket_id, None)?;
    run.session = Some(crate::config::types::AgentSession::Continue);
    run.prompt = Some(message.to_string());
    // An Epic gets no agent, nor the assignment (DEV-1060).
    if let Some(reason) = crate::services::agent_job_service::epic_refuses_job(&task) {
        return Ok(Told::Later(reason));
    }
    let watch = step(&task.id, "its running jobs");
    let running = crate::services::agent_active_jobs::for_ticket(&tasks_dir, &task.id);
    drop(watch);
    if let Some(job) = running {
        if crate::job_env::job_var("LOTAR_AGENT_JOB_ID").is_some_and(|own| own == job.job_id) {
            return Ok(Told::Done);
        }
        let watch = step(&task.id, &format!("its running job {} to take the message", job.job_id));
        let told = crate::services::agent_job_service::tell_running_job(&job, message);
        drop(watch);
        if told {
            return Ok(Told::Done);
        }
        let Some(agent) = job.agent.clone() else {
            return Err(LoTaRError::ValidationError(format!("The job running on {} has no agent profile to tell", task.id)));
        };
        if !rules_ran {
            return Ok(Told::Starts { assignee: None, message: message.to_string(), run });
        }
        let run = run.for_ticket(&task);
        let req = AgentJobCreateRequest {
            ticket_id: task.id.clone(),
            prompt: message.to_string(),
            runner: None,
            agent: Some(agent),
            model: run.model,
            effort: run.effort,
            provider: run.provider,
            session: run.session,
            thread_name: run.thread_name,
            quota_function: None,
        };
        let _watch = step(&task.id, "the agent queue to take the follow-up job");
        AgentQueueService::enqueue(&tasks_dir, req)?;
        return AgentQueueService::ensure_worker(&tasks_dir).map(|()| Told::Done);
    }
    if let Some(job_id) = AgentJobService::active_job_id(&task.id) {
        // Queued in this process: the job reads the ticket when it starts.
        let reason = AgentJobService::waiting_reason(&job_id).unwrap_or_else(|| "it is starting".to_string());
        return Ok(Told::Later(format!("Agent job {job_id} is queued: {reason}. It reads the ticket when it starts")));
    }
    let Some(agent) = ticket_agent(&task, config, fallback) else {
        return Err(LoTaRError::ValidationError(format!("{} has no agent to tell: set tell_agent.agent", task.id)));
    };
    if !config.is_agent(&agent) {
        return Err(LoTaRError::ValidationError(format!("Unknown agent profile '{agent}' for {}", task.id)));
    }
    let assignee = format!("@{agent}");
    if task.assignee.as_deref() != Some(assignee.as_str()) {
        let patch = TaskUpdate { assignee: Some(assignee.clone()), ..TaskUpdate::default() };
        let _watch = step(&task.id, "the assignee change");
        TaskService::update_with_context(storage, &task.id, patch, TaskUpdateContext::automation_disabled())?;
    }
    Ok(Told::Starts { assignee: Some(assignee), message: message.to_string(), run })
}

/// What became of a `tell_agent` message.
#[derive(Debug, PartialEq)]
enum Told {
    /// A job has it, or it needs none.
    Done,
    /// Why the agent doesn't get it now (DEV-525).
    Later(String),
    /// A job starts with it: see [`AgentStart::assignee`].
    Starts { assignee: Option<String>, message: String, run: AgentRunSettings },
}

/// Say on the ticket why a message reaches no agent (DEV-525); `Some` is the
/// job that starts with it.
fn note_told(storage: &mut Storage, ticket_id: &str, rule: &str, told: LoTaRResult<Told>) -> LoTaRResult<Option<AgentStart>> {
    match told {
        Ok(Told::Done) => Ok(None),
        Ok(Told::Starts { assignee, message, run }) => Ok(Some(AgentStart { rule: Some(rule.to_string()), assignee, run, message: Some(message) })),
        Ok(Told::Later(why)) => {
            let text = format!("Automation rule '{rule}' told no agent on {ticket_id} yet. {}.", why.trim_end_matches('.'));
            append_automation_note(storage, ticket_id, &text).map(|()| None)
        }
        Err(err) => {
            append_automation_comment(storage, ticket_id, &format!("Automation rule '{rule}' told no agent on {ticket_id}: {err}"))?;
            Err(err)
        }
    }
}

/// The ticket's agent profile: its assignee when that is one, else the
/// rule's `agent`, else the last one it was assigned to. The rule's profile
/// comes first, so a ticket a merge agent handed back doesn't go to @merge
/// (DEV-396).
fn ticket_agent(task: &TaskDTO, config: &ResolvedConfig, rule_agent: Option<&str>) -> Option<String> {
    let profile = |value: Option<&str>| value.and_then(|value| value.strip_prefix('@')).filter(|name| config.is_agent(name)).map(str::to_string);
    let rule_agent = rule_agent.map(|name| name.trim().trim_start_matches('@').to_string());
    profile(task.assignee.as_deref()).or(rule_agent).or_else(|| {
        task.history
            .iter()
            .rev()
            .flat_map(|entry| entry.changes.iter().rev())
            .filter(|change| change.field == "assignee")
            .find_map(|change| profile(change.new.as_deref()).or_else(|| profile(change.old.as_deref())))
    })
}

/// When the jobs the loop guard counts ended, oldest first.
#[derive(Debug, Default, PartialEq)]
struct LoopGuardJobs {
    /// Jobs of every runner but `command`.
    agent: Vec<Timestamp>,
    /// Command jobs (a script, no model) since the last of those: a loop
    /// made only of them has no agent job to stop it.
    command_row: Vec<Timestamp>,
}

/// Whether a job of `runner` runs a program of its profile's own. A log that
/// names no runner is an agent's (DEV-1560).
fn runs_command(runner: &str) -> bool {
    runner.parse() == Ok(crate::config::types::AgentRunnerKind::Command)
}

/// Jobs on this ticket that ended (completed, failed or cancelled, which
/// includes stall and timeout ends) in the last day, in any process of this
/// tasks folder: their logs keep them (DEV-1201). A window keeps the loop
/// guard from blocking a ticket forever in a long-running server (DEV-279);
/// loops run within minutes. Jobs that ended before the last answer to a
/// question on the ticket don't count: an answer is the owner's word, so the
/// start it asks for gets through (DEV-1421). A job without an end time counts
/// from its last message, start or creation, so an old log without a final
/// status ages out too.
fn loop_guard_jobs(tasks_dir: &Path, task: &TaskDTO) -> LoopGuardJobs {
    let last_answer = task
        .comments
        .iter()
        .filter(|comment| comment.answer.is_some() && comment.deleted_at.is_none())
        .filter_map(|comment| time::parse_rfc3339(&comment.date).ok())
        .max();
    let since = last_answer.into_iter().fold(Timestamp::now() - LOOP_GUARD_WINDOW, Timestamp::max);
    let mut ended: Vec<(Timestamp, bool)> = AgentJobService::folder_jobs(tasks_dir)
        .iter()
        .filter(|job| crate::storage::identity::aliases_match(&job.ticket_id, &task.id) && matches!(job.status.as_str(), "completed" | "failed" | "cancelled"))
        .filter_map(|job| {
            let at = [job.finished_at.as_deref(), job.last_message_at.as_deref(), job.started_at.as_deref(), Some(job.created_at.as_str())]
                .into_iter()
                .flatten()
                .find_map(|at| time::parse_rfc3339(at).ok())?;
            Some((at, runs_command(&job.runner)))
        })
        .filter(|(at, _)| *at >= since)
        .collect();
    ended.sort();
    let mut jobs = LoopGuardJobs::default();
    for (at, command) in ended {
        if command {
            jobs.command_row.push(at);
        } else {
            jobs.command_row.clear();
            jobs.agent.push(at);
        }
    }
    jobs
}

/// When fewer than `limit` of the `ended` jobs (oldest first) are left in the
/// window, without another one ending.
fn loop_guard_frees_at(ended: &[Timestamp], limit: usize) -> Option<Timestamp> {
    let over = ended.len().checked_sub(limit)?;
    ended.get(over).map(|at| *at + LOOP_GUARD_WINDOW)
}

/// Tries of the dependency check before it counts as failed (DEV-524): the
/// snapshot waits 500 ms for a busy lock, a writer can hold it longer.
const DEPENDENCY_CHECK_TRIES: u32 = 3;
const DEPENDENCY_CHECK_RETRY_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// The open prerequisites of `task`. An error is the caller's to report,
/// never a prerequisite (DEV-524).
fn find_blocked_dependencies(storage: &Storage, task: &TaskDTO) -> LoTaRResult<Vec<String>> {
    let mut tries = 1;
    loop {
        match crate::services::relationships::blocked_dependencies(storage, &task.id, &task.relationships.depends_on) {
            Err(_) if tries < DEPENDENCY_CHECK_TRIES => {
                tries += 1;
                std::thread::sleep(DEPENDENCY_CHECK_RETRY_WAIT);
            }
            result => return result,
        }
    }
}

/// Park a ticket whose agent job waits for open prerequisites (DEV-524): it
/// goes to the project's first `issue.blocked_states` entry, when it sets one
/// (DEV-1482), and keeps its agent. The job
/// waits next to the queue and starts as it was once the last one is done
/// (DEV-530).
fn mark_task_blocked(storage: &mut Storage, task: &TaskDTO, config: &ResolvedConfig, entry: &AgentQueueEntry, blocked_by: &[String]) -> LoTaRResult<()> {
    let blocked = config.blocked_states().first().cloned();
    let earlier = (blocked.as_ref() != Some(&task.status)).then(|| task.status.to_string());
    // A job that isn't parked is the caller's to queue, so nothing else
    // changes before it is, and it is taken back when the status can't be set.
    AgentQueueService::park(&storage.root_path, entry, earlier.as_deref())?;
    if let Some(status) = blocked
        && task.status != status
    {
        let patch = TaskUpdate { status: Some(status.to_string()), ..Default::default() };
        if let Err(err) = TaskService::update_with_context(storage, &task.id, patch, TaskUpdateContext::automation_disabled()) {
            let _ = AgentQueueService::take_parked(&storage.root_path, &task.id);
            return Err(err);
        }
    }
    let agent = &entry.agent;
    let from = held_until_due(config, task, earlier.as_deref()).map(|due| format!(", on {due} at the earliest")).unwrap_or_default();
    let message = format!("The @{agent} job waits for its open prerequisites: {}. It starts once they are done{from}.", blocked_by.join(", "));
    if let Err(err) = append_automation_note(storage, &task.id, &message) {
        report_automation_failure(&storage.root_path, &task.id, "dependency check", &format!("{message} The note could not be written: {err}"));
    }
    // No job ends here, so the waiting ticket's build output goes now (DEV-712).
    for note in crate::services::agent_job_service::run_waiting_command(&task.id, &storage.root_path, config, None) {
        if note.failed {
            report_automation_failure(&storage.root_path, &task.id, "agent.worktree.waiting_run", &note.message);
        }
    }
    Ok(())
}

/// The due date a held-back job still waits for once its prerequisites are
/// done (DEV-2278): a future one, on a ticket that was blocked before the
/// hold too (`earlier`, its status then; `None`: the one the hold sets) and
/// still is. On any other ticket the due date is a deadline.
fn held_until_due(config: &ResolvedConfig, task: &TaskDTO, earlier: Option<&str>) -> Option<jiff::civil::Date> {
    let is_blocked = |status: &str| config.blocked_states().iter().any(|state| state.eq_ignore_case(status));
    if !is_blocked(task.status.as_str()) || !earlier.is_none_or(is_blocked) {
        return None;
    }
    let due = crate::utils::time::parse_stored_due(task.due_date.as_deref()?)?.local_date();
    (due > crate::utils::time::local_today()).then_some(due)
}

/// Start the job the dependency check held back for `ticket_id`, as it was,
/// and give the ticket back the status it had (DEV-530). The job stays
/// parked until it is handed to the queue: a ticket that can't be read, a
/// status that can't be restored or a job that can't be queued keeps it for
/// the next try (`lotar automation run`, or assigning the agent again), and
/// so does a due date it waits for ([`held_until_due`]).
/// `true` when the ticket has such a job, resumed or kept for the next try,
/// so the `unblocked` rules leave it alone; `false` when it has none (also a
/// ticket blocked before lotar kept jobs) or was given to someone else.
fn resume_parked_job(storage: &mut Storage, ticket_id: &str) -> bool {
    let tasks_dir = storage.root_path.clone();
    let parked = match AgentQueueService::list_parked(&tasks_dir) {
        Ok(parked) => parked.into_iter().find(|item| crate::storage::identity::aliases_match(&item.entry.ticket_id, ticket_id)),
        Err(err) => {
            report_automation_failure(&storage.root_path, ticket_id, "unblocked", &format!("Could not read the job that waits for the prerequisites: {err}"));
            return false;
        }
    };
    let Some(parked) = parked else {
        return false;
    };
    let task = match TaskService::get(storage, ticket_id, None) {
        Ok(task) => task,
        Err(err) => {
            report_automation_failure(
                &storage.root_path,
                ticket_id,
                "unblocked",
                &format!("The job that waited for the prerequisites stays parked: the ticket can't be read ({err})"),
            );
            return true;
        }
    };
    // Given to someone else meanwhile: that decides what comes next.
    if task.assignee.as_deref() != Some(format!("@{}", parked.entry.agent).as_str()) {
        if let Err(err) = AgentQueueService::take_parked(&tasks_dir, ticket_id) {
            report_automation_failure(&storage.root_path, ticket_id, "unblocked", &format!("Could not drop the job that waited for the prerequisites: {err}"));
        }
        return false;
    }
    let config = crate::services::agent_job_service::backend::ticket_config(&tasks_dir, ticket_id);
    if config.as_ref().is_some_and(|config| held_until_due(config, &task, parked.status.as_deref()).is_some()) {
        return true;
    }
    // Still in the blocked status the hold set (DEV-1482: one of its
    // project's `issue.blocked_states`), not moved on by someone meanwhile.
    let blocked = config.is_some_and(|config| config.blocked_states().iter().any(|state| state.eq_ignore_case(task.status.as_str())));
    if let Some(status) = parked.status
        && blocked
    {
        let patch = TaskUpdate { status: Some(status), ..Default::default() };
        if let Err(err) = TaskService::update_with_context(storage, ticket_id, patch, TaskUpdateContext::automation_disabled()) {
            report_automation_failure(
                &storage.root_path,
                ticket_id,
                "unblocked",
                &format!("The job that waited for the prerequisites stays parked: the status can't be restored ({err})"),
            );
            return true;
        }
    }
    // The queue checks the prerequisites again before it starts the job, so
    // one that reopened meanwhile parks it again. Moved in one step, so a
    // worker that parks it again meanwhile isn't undone.
    if let Err(err) = AgentQueueService::unpark(&tasks_dir, ticket_id) {
        report_automation_failure(
            &storage.root_path,
            ticket_id,
            "unblocked",
            &format!("The job that waited for the prerequisites stays parked: it can't be started ({err})"),
        );
    }
    true
}

/// Whether `task` has a held-back job that still belongs to its agent, for
/// a dry run of [`resume_parked_job`].
fn holds_parked_job(tasks_dir: &Path, task: &TaskDTO) -> bool {
    AgentQueueService::list_parked(tasks_dir).is_ok_and(|parked| {
        parked.iter().any(|item| {
            crate::storage::identity::aliases_match(&item.entry.ticket_id, &task.id)
                && task.assignee.as_deref() == Some(format!("@{}", item.entry.agent).as_str())
        })
    })
}

/// Whether a queued job's ticket is still in the stage it was queued for:
/// not assigned to another agent profile since. A job queued while the
/// ticket was busy (a merge queued by a fix job's end rules, while the review
/// ran) would otherwise start after the ticket moved on, for example back to
/// @fix with a blocking review (DEV-566). Nor does a merge while the ticket
/// carries a blocking review. The ticket gets a comment instead, which this
/// returns; `None` starts the job.
pub(crate) fn queued_stage_refusal(tasks_dir: &Path, req: &AgentJobCreateRequest) -> Option<String> {
    let agent = req.agent.as_deref().map(|agent| agent.trim().trim_start_matches('@')).filter(|agent| !agent.is_empty());
    let mut storage = Storage::new(tasks_dir);
    // Starting the job reports a ticket that can't be read.
    let task = TaskService::get(&storage, &req.ticket_id, None).ok()?;
    if let Some(message) = crate::services::agent_job_service::review_blocks_merge(tasks_dir, &task, agent) {
        let _ = append_automation_comment(&mut storage, &task.id, &message);
        return Some(message);
    }
    let agent = agent?;
    let project = crate::storage::TaskId::parse(&task.id).map(|parsed| parsed.project).unwrap_or_default();
    let config = resolve_config_for_project(tasks_dir, Some(&project)).ok()?;
    let now = task.assignee.as_deref().and_then(|assignee| assignee.strip_prefix('@')).filter(|name| config.is_agent(name))?;
    if eq_letters(now, agent) {
        return None;
    }
    let message = format!("The queued @{agent} job didn't start: {} is assigned to @{now} now.", task.id);
    let _ = append_automation_comment(&mut storage, &task.id, &message);
    Some(message)
}

/// The queue worker's check just before it starts `req` (DEV-524): `Ok(true)`
/// starts the job, `Ok(false)` takes it out of the queue (it is parked until
/// its open prerequisites are done, DEV-530, or the last try failed and says
/// so on the ticket), and `Err` puts it back for another try, also when it
/// can't be parked.
pub(crate) fn prerequisites_allow_start(tasks_dir: &Path, entry: &AgentQueueEntry, last_try: bool) -> AgentResult<bool> {
    let mut storage = Storage::new(tasks_dir);
    // Starting the job reports a ticket that can't be read.
    let Ok(task) = TaskService::get(&storage, &entry.ticket_id, None) else {
        return Ok(true);
    };
    let agent = &entry.agent;
    let project = crate::storage::TaskId::parse(&task.id).map(|parsed| parsed.project).unwrap_or_default();
    let config = resolve_config_for_project(tasks_dir, Some(&project));
    if config.as_ref().is_ok_and(|config| !waits_for_prerequisites(config, agent)) {
        return Ok(true);
    }
    match find_blocked_dependencies(&storage, &task) {
        Ok(blocked_by) if blocked_by.is_empty() => Ok(true),
        Ok(blocked_by) => {
            let config = config?;
            mark_task_blocked(&mut storage, &task, &config, entry, &blocked_by)?;
            Ok(false)
        }
        Err(err) if last_try => {
            let message = format!("The @{agent} job didn't start: the queue could not check its prerequisites ({err}).");
            let _ = append_automation_comment(&mut storage, &task.id, &message);
            report_automation_failure(tasks_dir, &task.id, "agent queue", &message);
            Ok(false)
        }
        Err(err) => Err(err.to_string().into()),
    }
}

fn resolve_assignee_value(value: &str, task: &TaskDTO, config: &ResolvedConfig, storage: &Storage) -> Option<String> {
    let normalized = value.trim();
    match normalized.to_ascii_lowercase().as_str() {
        "@assignee" => task.assignee.clone(),
        "@reporter" => task.reporter.clone(),
        "@assignee_or_reporter" => {
            if let Some(assignee) = task.assignee.clone()
                && config.agent().agent_profiles.keys().any(|name| eq_letters(&assignee, &format!("@{}", name)))
            {
                return task.reporter.clone();
            }
            task.assignee.clone().or_else(|| task.reporter.clone())
        }
        "@round_robin" => resolve_round_robin(config, storage, task),
        "@random" => resolve_random(config),
        "@least_busy" => resolve_least_busy(config, storage, task),
        _ => resolve_me_alias(normalized, Some(storage.root_path.as_path())),
    }
}

/// Filter project members to exclude @-prefixed special tokens, agent
/// profiles and words for "no one".
fn real_members(config: &ResolvedConfig) -> Vec<String> {
    config
        .members
        .iter()
        .filter(|m| !m.starts_with('@') && !crate::utils::member::names_nobody(m))
        .filter(|m| !config.agent().agent_profiles.keys().any(|name| eq_letters(m, name)))
        .cloned()
        .collect()
}

fn resolve_round_robin(config: &ResolvedConfig, storage: &Storage, task: &TaskDTO) -> Option<String> {
    let project = crate::storage::TaskId::parse(&task.id).map(|parsed| parsed.project).unwrap_or_default();
    crate::services::round_robin::next(&storage.root_path, &project, &real_members(config))
}

fn resolve_random(config: &ResolvedConfig) -> Option<String> {
    let members = real_members(config);
    if members.is_empty() {
        return None;
    }
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    // Use a deterministic but varied seed based on current time
    let mut hasher = DefaultHasher::new();
    std::time::SystemTime::now().hash(&mut hasher);
    std::thread::current().id().hash(&mut hasher);
    let idx = (hasher.finish() as usize) % members.len();
    Some(members[idx].clone())
}

thread_local! {
    /// Active-task counts per member, kept for one manual automation run so
    /// each `@least_busy` resolution does not rescan the workspace (DEV-292).
    /// `None`: no run active; `Some(None)`: active, not counted yet.
    static LEAST_BUSY_MEMO: std::cell::RefCell<Option<Option<HashMap<String, usize>>>> =
        const { std::cell::RefCell::new(None) };
}

/// Keeps `@least_busy` counts in memory until dropped. Assignments made
/// while it lives update the counts, so a run spreads work the same way
/// one-at-a-time resolutions would.
struct LeastBusyMemo;

impl LeastBusyMemo {
    fn new() -> Self {
        LEAST_BUSY_MEMO.with(|memo| *memo.borrow_mut() = Some(None));
        Self
    }
}

impl Drop for LeastBusyMemo {
    fn drop(&mut self) {
        LEAST_BUSY_MEMO.with(|memo| *memo.borrow_mut() = None);
    }
}

/// Active (not done) tasks per assignee. Reads stored tasks without building
/// DTOs; each task is classified under its own project's completion policy
/// (DEV-21), with one config resolution per (root, project).
fn active_counts_by_assignee(storage: &Storage) -> HashMap<String, usize> {
    let mut done_sets: HashMap<(std::path::PathBuf, String), HashSet<String>> = HashMap::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for crate::storage::search::LocatedSharedTask { id, task, root, .. } in storage.search_shared_located(&crate::storage::TaskFilter::default()) {
        if task.moved_to.is_some() {
            continue;
        }
        let Some(assignee) = task.assignee.as_deref().filter(|a| !a.trim().is_empty()) else {
            continue;
        };
        let prefix = crate::storage::TaskId::parse(&id).map(|parsed| parsed.project).unwrap_or_default();
        let done = done_sets.entry((root.clone(), prefix.clone())).or_insert_with(|| {
            crate::config::resolution::config_for_project(root.as_path(), Some(&prefix))
                .map(|config| crate::services::completion::effective_done_statuses(&config))
                .unwrap_or_default()
        });
        if !done.contains(&crate::types::status_key(task.status.as_str())) {
            *counts.entry(assignee.to_string()).or_insert(0) += 1;
        }
    }
    counts
}

fn resolve_least_busy(config: &ResolvedConfig, storage: &Storage, task: &TaskDTO) -> Option<String> {
    let members = real_members(config);
    if members.is_empty() {
        return None;
    }
    let memoized = LEAST_BUSY_MEMO.with(|memo| memo.borrow().is_some());
    let counts = if memoized {
        LEAST_BUSY_MEMO.with(|memo| {
            let mut memo = memo.borrow_mut();
            memo.as_mut().expect("memo is active").get_or_insert_with(|| active_counts_by_assignee(storage)).clone()
        })
    } else {
        active_counts_by_assignee(storage)
    };

    let chosen = members.into_iter().min_by_key(|m| counts.get(m).copied().unwrap_or(0))?;
    if memoized {
        let task_active = !task.task_state.as_ref().is_some_and(|state| state.is_done);
        LEAST_BUSY_MEMO.with(|memo| {
            if let Some(Some(counts)) = memo.borrow_mut().as_mut()
                && task_active
                && task.assignee.as_deref() != Some(chosen.as_str())
            {
                if let Some(previous) = task.assignee.as_deref()
                    && let Some(count) = counts.get_mut(previous)
                {
                    *count = count.saturating_sub(1);
                }
                *counts.entry(chosen.clone()).or_insert(0) += 1;
            }
        });
    }
    Some(chosen)
}

fn resolve_reporter_value(value: &str, task: &TaskDTO, tasks_dir: &Path) -> Option<String> {
    let normalized = value.trim();
    match normalized.to_ascii_lowercase().as_str() {
        "@assignee" => task.assignee.clone(),
        "@reporter" => task.reporter.clone(),
        "@assignee_or_reporter" => task.assignee.clone().or_else(|| task.reporter.clone()),
        _ => resolve_me_alias(normalized, Some(tasks_dir)),
    }
}

#[cfg(test)]
mod cooldown_tests {
    use super::*;
    use crate::automation::types::AutomationRuleSet;
    use std::time::Duration;

    #[test]
    fn cooldown_parser_checks_units_and_arithmetic() {
        for (input, seconds) in [("0s", 0), ("30s", 30), (" 5m ", 300), ("2h", 7200), ("1d", 86400)] {
            assert_eq!(parse_cooldown(input), Some(Duration::from_secs(seconds)));
        }
        for input in ["", "5", "-1s", "1.5m", "1\u{e9}", "\u{1d11e}", "18446744073709551615d", "18446744073709551616s"] {
            assert_eq!(parse_cooldown(input), None, "invalid cooldown: {input}");
            let rule = AutomationRule { cooldown: Some(input.into()), ..Default::default() };
            assert!(!cooldown_allows(&rule, "invalid", "TEST-1", Path::new(".")));
        }
        assert!(cooldown_allows(&AutomationRule::default(), "absent", "TEST-1", Path::new(".")));
    }

    #[test]
    fn invalid_cooldown_save_preserves_existing_rules() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("automation.yml");
        let original = "automation: []\n";
        std::fs::write(&path, original).unwrap();
        for input in ["", "1\u{e9}", "18446744073709551615h"] {
            let file = AutomationFile { automation: AutomationRuleSet::List(vec![AutomationRule { cooldown: Some(input.into()), ..Default::default() }]) };
            let yaml = serde_yaml_ng::to_string(&file).unwrap();
            let result = AutomationService::set(dir.path(), None, &yaml);
            assert!(matches!(result, Err(LoTaRError::ValidationError(ref message)) if message.contains("cooldown")));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
        let outcome = AutomationService::set(dir.path(), None, "automation:\n- cooldown: 30s\n").unwrap();
        assert!(outcome.updated);
        assert!(!outcome.validation.has_errors());
    }
}

#[cfg(test)]
mod dev21_cross_root_dependency_tests {
    use super::*;
    use crate::api_types::TaskDTO;

    #[test]
    fn padded_alias_actions_preserve_noop_bytes_history_events_and_remove_both_assertions() {
        use crate::api_types::{RelationshipField, RelationshipMutationRequest, RelationshipOperation};
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("workspace");
        write_config(&workspace, "Done");
        write_task(&workspace, "PX", 1, "Todo");
        write_task(&workspace, "BB", 1, "Todo");
        let mut storage = Storage { root_path: workspace.join(".tasks") };
        crate::services::relationships::mutate(
            &storage,
            &RelationshipMutationRequest {
                source: "PX-1".into(),
                target: "BB-1".into(),
                kind: RelationshipField::DependsOn,
                operation: RelationshipOperation::Add,
                from_kind: None,
                expected_current: None,
            },
        )
        .unwrap();
        let current = TaskService::get(&storage, "PX-1", None).unwrap();
        let config = TaskService::resolve_config_for_project(&storage.root_path, "PX");
        let context = AutomationActionContext {
            event: AutomationEvent::Updated,
            job: None,
            previous: None,
            comment: None,
            unblocked_by: Vec::new(),
            rule: String::new(),
            vars: Vec::new(),
            keep_assignee: false,
        };
        let source = storage.root_path.join("PX/1.yml");
        let target = storage.root_path.join("BB/1.yml");
        let before_source = std::fs::read(&source).unwrap();
        let before_target = std::fs::read(&target).unwrap();
        let events = crate::api_events::subscribe();
        let add: AutomationAction = serde_yaml_ng::from_str("add:\n  depends_on: [BB-001]\n").unwrap();
        apply_action(&mut storage, &current, &config, &add, &context, &mut AgentStarts::default()).unwrap();
        assert_eq!(std::fs::read(&source).unwrap(), before_source);
        assert_eq!(std::fs::read(&target).unwrap(), before_target);
        assert!(events.try_iter().next().is_none());
        let remove: AutomationAction = serde_yaml_ng::from_str("remove:\n  depends_on: [BB-001]\n").unwrap();
        apply_action(&mut storage, &current, &config, &remove, &context, &mut AgentStarts::default()).unwrap();
        let after = TaskService::get(&storage, "PX-1", None).unwrap();
        assert!(after.relationships.depends_on.is_empty());
        assert!(TaskService::get(&storage, "BB-1", None).unwrap().relationships.blocks.is_empty());
        assert_eq!(after.history.len(), current.history.len() + 1);
        let emitted: Vec<_> = events.try_iter().collect();
        assert_eq!(emitted.iter().filter(|event| event.kind == "task_updated").count(), 2);
    }

    /// A tag and a field saved between a rule's read and its write stay (DEV-2255).
    #[test]
    fn a_rule_keeps_tags_and_fields_saved_while_it_runs() {
        for (rule, tags, late, fields) in [
            ("add:\n  tags: [ruled]\nset:\n  custom_fields:\n    ours: rule", vec!["old", "late", "ruled"], Some("late"), Some("rule")),
            ("remove:\n  tags: [old]", vec!["late"], Some("late"), None),
            // The whole list is what this rule says.
            ("set:\n  tags: [only]", vec!["only"], Some("late"), None),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let workspace = temp.path().join("workspace");
            write_config(&workspace, "Done");
            write_task(&workspace, "PX", 1, "Todo");
            let root = workspace.join(".tasks");
            let mut storage = Storage { root_path: root.clone() };
            let save = |edit: TaskEdit| {
                let context = TaskUpdateContext { edit: Some(edit), ..TaskUpdateContext::automation_disabled() };
                TaskService::update_with_context(&mut Storage { root_path: root.clone() }, "PX-1", TaskUpdate::default(), context).unwrap()
            };
            let current = save(TaskEdit { add_tags: vec!["old".into()], ..TaskEdit::default() });
            let config = TaskService::resolve_config_for_project(&root, "PX");
            let action: AutomationAction = serde_yaml_ng::from_str(rule).unwrap();
            let late_root = root.clone();
            action_read_barrier::install(move || {
                let edit = TaskEdit {
                    add_tags: vec!["late".into()],
                    fields: vec![("theirs".into(), Some(crate::types::custom_value_string("late")))],
                    ..TaskEdit::default()
                };
                let context = TaskUpdateContext { edit: Some(edit), ..TaskUpdateContext::automation_disabled() };
                TaskService::update_with_context(&mut Storage { root_path: late_root }, "PX-1", TaskUpdate::default(), context).unwrap();
            });
            let context = AutomationActionContext {
                event: AutomationEvent::Updated,
                job: None,
                previous: None,
                comment: None,
                unblocked_by: Vec::new(),
                rule: String::new(),
                vars: Vec::new(),
                keep_assignee: false,
            };
            apply_action(&mut storage, &current, &config, &action, &context, &mut AgentStarts::default()).unwrap();
            let saved = TaskService::get(&storage, "PX-1", None).unwrap();
            assert_eq!(saved.tags, tags, "{rule}");
            assert_eq!(saved.custom_fields.get("theirs").and_then(|value| value.as_str()), late, "{rule}");
            assert_eq!(saved.custom_fields.get("ours").and_then(|value| value.as_str()), fields, "{rule}");
        }
    }

    /// A release added between a rule's read and its write stays (DEV-2257).
    #[test]
    fn a_rule_keeps_a_release_added_while_it_runs() {
        use crate::services::release_service::ReleaseService;
        for (rule, releases) in [("add:\n  release: 1.2.0", vec![1, 2, 3]), ("remove:\n  release: 1.1.0", vec![3])] {
            let temp = tempfile::tempdir().unwrap();
            let workspace = temp.path().join("workspace");
            write_config(&workspace, "Done");
            write_task(&workspace, "PX", 1, "Todo");
            let root = workspace.join(".tasks");
            for version in ["1.1.0", "1.2.0", "1.3.0"] {
                ReleaseService::create(&root, crate::storage::release::Release { version: version.into(), ..Default::default() }).unwrap();
            }
            let mut storage = Storage { root_path: root.clone() };
            let add = |root: &Path, id: u32| {
                let edit = TaskEdit { add_releases: vec![id], ..TaskEdit::default() };
                let context = TaskUpdateContext { edit: Some(edit), ..TaskUpdateContext::automation_disabled() };
                TaskService::update_with_context(&mut Storage { root_path: root.to_path_buf() }, "PX-1", TaskUpdate::default(), context).unwrap()
            };
            let current = add(&root, 1);
            let config = TaskService::resolve_config_for_project(&root, "PX");
            let action: AutomationAction = serde_yaml_ng::from_str(rule).unwrap();
            let late_root = root.clone();
            action_read_barrier::install(move || {
                add(&late_root, 3);
            });
            let context = AutomationActionContext {
                event: AutomationEvent::Updated,
                job: None,
                previous: None,
                comment: None,
                unblocked_by: Vec::new(),
                rule: String::new(),
                vars: Vec::new(),
                keep_assignee: false,
            };
            apply_action(&mut storage, &current, &config, &action, &context, &mut AgentStarts::default()).unwrap();
            assert_eq!(TaskService::get(&storage, "PX-1", None).unwrap().releases, releases, "{rule}");
        }
    }

    #[test]
    fn relationship_deltas_compose_after_concurrent_user_commit_and_keep_rule_atomic() {
        use crate::api_types::{RelationshipField, RelationshipMutationRequest, RelationshipOperation};
        use std::fs;
        use std::sync::mpsc;
        use std::time::Duration;
        for removing in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let workspace = temp.path().join("workspace");
            write_config(&workspace, "Done");
            for number in 1..=3 {
                write_task(&workspace, "PX", number, "Todo");
            }
            let storage = Storage { root_path: workspace.join(".tasks") };
            let request = RelationshipMutationRequest {
                source: "PX-1".into(),
                target: "PX-2".into(),
                kind: RelationshipField::DependsOn,
                operation: RelationshipOperation::Add,
                from_kind: None,
                expected_current: None,
            };
            if removing {
                crate::services::relationships::mutate(&storage, &request).unwrap();
            }
            let current = TaskService::get(&storage, "PX-1", None).unwrap();
            let config = TaskService::resolve_config_for_project(&storage.root_path, "PX");
            let action: AutomationAction =
                serde_yaml_ng::from_str(&format!("set:\n  title: rule edit\n{}:\n  depends_on: [PX-2]\n", if removing { "remove" } else { "add" })).unwrap();
            let (read_tx, read_rx) = mpsc::channel();
            let (resume_tx, resume_rx) = mpsc::channel();
            let root = storage.root_path.clone();
            let worker = std::thread::spawn(move || {
                action_read_barrier::install(move || {
                    read_tx.send(()).unwrap();
                    resume_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                });
                apply_action(
                    &mut Storage { root_path: root },
                    &current,
                    &config,
                    &action,
                    &AutomationActionContext {
                        event: AutomationEvent::Updated,
                        job: None,
                        previous: None,
                        comment: None,
                        unblocked_by: Vec::new(),
                        rule: String::new(),
                        vars: Vec::new(),
                        keep_assignee: false,
                    },
                    &mut AgentStarts::default(),
                )
            });
            read_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            crate::services::relationships::mutate(
                &storage,
                &RelationshipMutationRequest { target: "PX-3".into(), kind: RelationshipField::Blocks, ..request },
            )
            .unwrap();
            resume_tx.send(()).unwrap();
            worker.join().unwrap().unwrap();
            let updated = TaskService::get(&storage, "PX-1", None).unwrap();
            assert_eq!(updated.title, "rule edit");
            assert_eq!(updated.relationships.blocks, ["PX-3"]);
            assert_eq!(TaskService::get(&storage, "PX-3", None).unwrap().relationships.depends_on, ["PX-1"]);
            assert_eq!(updated.relationships.depends_on, if removing { vec![] } else { vec!["PX-2".to_string()] });
            assert_eq!(TaskService::get(&storage, "PX-2", None).unwrap().relationships.blocks, if removing { vec![] } else { vec!["PX-1".to_string()] });

            let before: Vec<_> = (1..=3).map(|n| fs::read(storage.root_path.join(format!("PX/{n}.yml"))).unwrap()).collect();
            let invalid: AutomationAction = serde_yaml_ng::from_str("set:\n  title: must not publish\nadd:\n  depends_on: [ABSENT-99]\n").unwrap();
            let mut current_storage = Storage { root_path: storage.root_path.clone() };
            let config = TaskService::resolve_config_for_project(&storage.root_path, "PX");
            assert!(
                apply_action(
                    &mut current_storage,
                    &updated,
                    &config,
                    &invalid,
                    &AutomationActionContext {
                        event: AutomationEvent::Updated,
                        job: None,
                        previous: None,
                        comment: None,
                        unblocked_by: Vec::new(),
                        rule: String::new(),
                        vars: Vec::new(),
                        keep_assignee: false,
                    },
                    &mut AgentStarts::default(),
                )
                .is_err()
            );
            for n in 1..=3 {
                assert_eq!(fs::read(storage.root_path.join(format!("PX/{n}.yml"))).unwrap(), before[n - 1]);
            }
            assert!(!storage.root_path.join("ABSENT").exists());
        }
    }

    #[test]
    fn relationship_actions_preserve_exact_case_task_identities() {
        let action: AutomationTagAction = serde_yaml_ng::from_str("depends_on: [aa-1]\n").unwrap();
        let mut relationships = crate::types::TaskRelationships { depends_on: vec!["AA-1".into()], ..Default::default() };
        apply_relationship_action(None, &action, true, &mut relationships);
        assert_eq!(relationships.depends_on, ["AA-1", "aa-1"]);
        apply_relationship_action(None, &action, false, &mut relationships);
        assert_eq!(relationships.depends_on, ["AA-1"]);
    }

    /// DEV-524: a busy sprints lock is retried, and one that stays busy is
    /// an error, never a prerequisite named after it.
    #[test]
    fn dependency_check_retries_a_busy_lock_and_returns_an_error_when_it_stays() {
        use fs2::FileExt;
        let tmp = tempfile::tempdir().unwrap();
        write_config(tmp.path(), "Done");
        write_task(tmp.path(), "PX", 1, "Done");
        let storage = Storage::new(&tmp.path().join(".tasks"));
        let lock_path = tmp.path().join(".tasks/@sprints/.sprints.lock");
        std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        let hold = || {
            let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&lock_path).unwrap();
            file.lock_exclusive().unwrap();
            file
        };
        let dependent = dependent_dto("PX-9", &["PX-1"]);

        // Busy past the snapshot's own 500 ms wait.
        let lock = hold();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(800));
            drop(lock);
        });
        assert_eq!(find_blocked_dependencies(&storage, &dependent).unwrap(), Vec::<String>::new());
        release.join().unwrap();

        let _lock = hold();
        assert!(find_blocked_dependencies(&storage, &dependent).is_err());
    }

    /// DEV-530: the queue checks the prerequisites again before a job
    /// starts; one that reopened parks the job, which keeps the ticket's
    /// earlier status for later.
    #[test]
    fn a_queued_job_whose_prerequisite_reopened_is_held_back_again() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = tmp.path().join(".tasks");
        std::fs::create_dir_all(tasks.join("PX")).unwrap();
        std::fs::write(tasks.join("config.yml"), "issue:\n  states: [Todo, Blocked, Reviewing, Done]\n  blocked_states: [Blocked]\n").unwrap();
        write_task(tmp.path(), "PX", 1, "Reviewing");
        std::fs::write(
            tasks.join("PX/2.yml"),
            "title: t2\nstatus: Reviewing\npriority: medium\ntype: task\nassignee: '@review'\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\nrelationships:\n  depends_on: [PX-1]\n",
        )
        .unwrap();
        let req = AgentJobCreateRequest { ticket_id: "PX-2".into(), prompt: "Review PX-2".into(), agent: Some("review".into()), ..Default::default() };

        assert!(!prerequisites_allow_start(&tasks, &AgentQueueEntry::retry_of(&req, None, None), false).unwrap());
        let storage = Storage::new(&tasks);
        let task = TaskService::get(&storage, "PX-2", None).unwrap();
        assert_eq!(task.status.as_str(), "Blocked");
        assert!(task.comments.is_empty(), "the wait is an event, not a comment (DEV-1027): {:?}", task.comments);
        assert!(crate::services::ticket_event_log::load(&tasks, "PX-2").last().is_some_and(|event| event.text.contains("PX-1")));
        let parked = AgentQueueService::take_parked(&tasks, "PX-2").unwrap().expect("parked job");
        assert_eq!((parked.entry.prompt.as_str(), parked.status.as_deref()), ("Review PX-2", Some("Reviewing")));

        write_task(tmp.path(), "PX", 1, "Done");
        assert!(prerequisites_allow_start(&tasks, &AgentQueueEntry::retry_of(&req, None, None), false).unwrap(), "nothing open: the job starts");
    }

    /// DEV-530: a job the queue can't park for its reopened prerequisite
    /// (here the queue can't be written) goes back to the queue for another
    /// try and is never started, also on the last try; the ticket stays as
    /// it was.
    #[test]
    fn a_queued_job_that_cannot_be_parked_goes_back_to_the_queue() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = tmp.path().join(".tasks");
        std::fs::create_dir_all(tasks.join("PX")).unwrap();
        std::fs::write(tasks.join("config.yml"), "issue:\n  states: [Todo, Blocked, Reviewing, Done]\n  blocked_states: [Blocked]\n").unwrap();
        write_task(tmp.path(), "PX", 1, "Reviewing");
        write_task(tmp.path(), "PX", 2, "Reviewing");
        let path = tasks.join("PX/2.yml");
        let yaml = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{yaml}relationships:\n  depends_on: [PX-1]\n")).unwrap();
        let not_a_dir = tmp.path().join("queue");
        std::fs::write(&not_a_dir, "").unwrap();
        // nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", &not_a_dir) };
        let req = AgentJobCreateRequest { ticket_id: "PX-2".into(), prompt: "Review PX-2".into(), agent: Some("review".into()), ..Default::default() };

        let results = [
            prerequisites_allow_start(&tasks, &AgentQueueEntry::retry_of(&req, None, None), false),
            prerequisites_allow_start(&tasks, &AgentQueueEntry::retry_of(&req, None, None), true),
        ];
        assert!(results.iter().all(Result::is_err), "{results:?}");
        let task = TaskService::get(&Storage::new(&tasks), "PX-2", None).unwrap();
        assert_eq!(task.status.as_str(), "Reviewing");
        assert!(task.comments.is_empty(), "{:?}", task.comments);
    }

    /// DEV-530: an assignment whose job can't be held for its open
    /// prerequisite (here the blocked status can't be set) queues the job
    /// instead, which checks them again before it starts; the ticket keeps
    /// its status and the assignment says what it waits for.
    #[test]
    fn an_assignment_that_cannot_hold_its_job_for_prerequisites_queues_it() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = tmp.path().join(".tasks");
        std::fs::create_dir_all(tasks.join("PX")).unwrap();
        std::fs::write(
            tasks.join("config.yml"),
            "issue:\n  states: [Todo, Done]\n  blocked_states: [Blocked]\nagents:\n  fix:\n    runner: command\n    command: /usr/bin/true\n",
        )
        .unwrap();
        write_task(tmp.path(), "PX", 1, "Todo");
        write_task(tmp.path(), "PX", 2, "Todo");
        let path = tasks.join("PX/2.yml");
        let yaml = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{yaml}relationships:\n  depends_on: [PX-1]\n")).unwrap();
        // nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
            std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        }
        let storage = Storage::new(&tasks);
        let config = resolve_config_for_project(&tasks, Some("PX")).unwrap();
        let task = TaskService::get(&storage, "PX-2", None).unwrap();

        let note = maybe_queue_agent_on_assignment(&tasks, None, Some("@fix"), &task, &config, AgentRunSettings::default()).unwrap();
        assert_eq!(note.as_deref(), Some("PX-2 waits for PX-1"));
        let pending = AgentQueueService::list_pending(&tasks).unwrap();
        assert_eq!(pending.iter().map(|item| item.ticket_id.as_str()).collect::<Vec<_>>(), ["PX-2"], "queued instead");
        assert!(AgentQueueService::list_parked(&tasks).unwrap().is_empty(), "not parked");
        assert_eq!(TaskService::get(&storage, "PX-2", None).unwrap().status.as_str(), "Todo");
    }

    /// DEV-2240: a profile with `wait_for_prerequisites: false`, also through
    /// `extends`, gets its job despite an open prerequisite, from the
    /// assignment and from the queue, and the ticket keeps its status. A
    /// profile without the key, or one that sets it back, still waits.
    #[test]
    fn a_profile_that_does_not_wait_for_prerequisites_gets_its_job() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = tmp.path().join(".tasks");
        std::fs::create_dir_all(tasks.join("PX")).unwrap();
        std::fs::write(
            tasks.join("config.yml"),
            "issue:\n  states: [Todo, Asking, Parked, Done]\n  blocked_states: [Parked]\nagents:\n  fix:\n    runner: command\n    command: /usr/bin/true\n  triage:\n    extends: fix\n    wait_for_prerequisites: false\n  triage-light:\n    extends: triage\n  triage-waits:\n    extends: triage\n    wait_for_prerequisites: true\n",
        )
        .unwrap();
        // nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
            std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        }
        write_task(tmp.path(), "PX", 1, "Todo");
        let storage = Storage::new(&tasks);
        let config = resolve_config_for_project(&tasks, Some("PX")).unwrap();
        for (number, agent, waits) in [(2, "triage", false), (3, "triage-light", false), (4, "fix", true), (5, "triage-waits", true)] {
            let id = format!("PX-{number}");
            let reset = || {
                write_task(tmp.path(), "PX", number, "Asking");
                let path = tasks.join(format!("PX/{number}.yml"));
                let yaml = std::fs::read_to_string(&path).unwrap();
                std::fs::write(&path, format!("{yaml}relationships:\n  depends_on: [PX-1]\n")).unwrap();
            };
            let status = || TaskService::get(&storage, &id, None).unwrap().status.to_string();
            let expected = if waits { "Parked" } else { "Asking" };

            reset();
            let task = TaskService::get(&storage, &id, None).unwrap();
            let note = maybe_queue_agent_on_assignment(&tasks, None, Some(&format!("@{agent}")), &task, &config, AgentRunSettings::default()).unwrap();
            assert_eq!(note, waits.then(|| format!("{id} waits for PX-1")), "@{agent}");
            let queued = AgentQueueService::list_pending(&tasks).unwrap().iter().any(|item| item.ticket_id == id);
            let parked = AgentQueueService::list_parked(&tasks).unwrap().iter().any(|item| item.entry.ticket_id == id);
            assert_eq!((queued, parked, status().as_str()), (!waits, waits, expected), "@{agent} on assignment");

            reset();
            let req = AgentJobCreateRequest { ticket_id: id.clone(), prompt: "Look".into(), agent: Some(agent.into()), ..Default::default() };
            let starts = prerequisites_allow_start(&tasks, &AgentQueueEntry::retry_of(&req, None, None), false).unwrap();
            assert_eq!((starts, status().as_str()), (!waits, expected), "@{agent} from the queue");
        }
    }

    /// DEV-2348: an assignment, by hand or by a rule, whose job can't be
    /// queued (here the queue can't be written) says so once in the ticket's
    /// event log, also with an open prerequisite; `tell_agent` keeps its own
    /// one note.
    #[test]
    fn an_assignment_whose_job_cannot_be_queued_says_so_once_on_the_ticket() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = tmp.path().join(".tasks");
        std::fs::create_dir_all(tasks.join("PX")).unwrap();
        std::fs::write(
            tasks.join("config.yml"),
            "issue:\n  states: [Todo, Reviewing, Done]\nagents:\n  fix:\n    runner: command\n    command: /usr/bin/true\n",
        )
        .unwrap();
        for number in 1..=5 {
            write_task(tmp.path(), "PX", number, "Todo");
        }
        let path = tasks.join("PX/4.yml");
        let yaml = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{yaml}relationships:\n  depends_on: [PX-5]\n")).unwrap();
        AutomationService::set(
            &tasks,
            None,
            "automation:\n  rules:\n    - name: Assign\n      when:\n        status: Reviewing\n      on:\n        updated:\n          set:\n            assignee: '@fix'\n    - name: Tell\n      on:\n        commented:\n          tell_agent:\n            agent: fix\n            message: Work it\n",
        )
        .unwrap();
        let not_a_dir = tmp.path().join("queue");
        std::fs::write(&not_a_dir, "").unwrap();
        // nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", &not_a_dir);
            std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        }
        let mut storage = Storage::new(&tasks);
        let by_hand = || TaskUpdate { assignee: Some("@fix".into()), ..TaskUpdate::default() };

        TaskService::update(&mut storage, "PX-1", by_hand()).unwrap();
        TaskService::update(&mut storage, "PX-2", TaskUpdate { status: Some("Reviewing".into()), ..TaskUpdate::default() }).unwrap();
        TaskService::add_comment(&mut storage, "PX-3", "please").unwrap();
        TaskService::update(&mut storage, "PX-4", by_hand()).unwrap();

        for (id, starts_with) in [
            ("PX-1", "Could not start an agent job: "),
            ("PX-2", "Could not start an agent job: "),
            ("PX-3", "Automation rule 'Tell' told no agent on PX-3 yet. Could not start an agent job: "),
            ("PX-4", "Could not queue the agent job: "),
        ] {
            assert_eq!(TaskService::get(&storage, id, None).unwrap().assignee.as_deref(), Some("@fix"), "{id}");
            let notes: Vec<_> = crate::services::ticket_event_log::load(&tasks, id).into_iter().map(|event| event.text).collect();
            assert!(matches!(notes.as_slice(), [note] if note.starts_with(starts_with)), "{id}: {notes:?}");
        }
    }

    /// DEV-1060: assigning an Epic to an agent queues no job and says why on
    /// the ticket; `tell_agent` leaves it unassigned; simulate says so. A
    /// Feature on the same rules still queues its job.
    #[test]
    fn an_epic_gets_no_agent_job_whatever_the_rules_say() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = tmp.path().join(".tasks");
        std::fs::create_dir_all(tasks.join("PX")).unwrap();
        std::fs::write(tasks.join("config.yml"), "agents:\n  fix:\n    runner: command\n    command: /usr/bin/true\n").unwrap();
        for (id, kind) in [(1, "Epic"), (2, "Feature")] {
            std::fs::write(
                tasks.join(format!("PX/{id}.yml")),
                format!("title: t{id}\nstatus: Todo\npriority: medium\ntype: {kind}\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"),
            )
            .unwrap();
        }
        // nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
            std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        }
        let mut storage = Storage::new(&tasks);
        let config = resolve_config_for_project(&tasks, Some("PX")).unwrap();
        let epic = TaskService::get(&storage, "PX-1", None).unwrap();
        let reason = "PX-1 is an Epic: it groups child tickets, and lotar starts no agent job for it.";

        let note = maybe_queue_agent_on_assignment(&tasks, None, Some("@fix"), &epic, &config, AgentRunSettings::default()).unwrap();
        assert_eq!(note.as_deref(), Some(reason));
        let said: Vec<_> = TaskService::get(&storage, "PX-1", None).unwrap().comments.into_iter().map(|comment| comment.text).collect();
        assert_eq!(said, [format!("No @fix job: {reason}")]);
        assert!(AgentQueueService::list_pending(&tasks).unwrap().is_empty());

        let told = tell_agent(&mut storage, "PX-1", &config, "Work it", Some("fix"), AgentRunSettings::default(), false).unwrap();
        assert_eq!(told, Told::Later(reason.to_string()));
        assert_eq!(TaskService::get(&storage, "PX-1", None).unwrap().assignee, None, "not assigned to the agent");

        let action: AutomationAction = serde_yaml_ng::from_str("set:\n  assignee: '@fix'\n").unwrap();
        let described = describe_action(&action, &epic, AutomationEvent::Updated, &config, &mut PreviewContext::new(&epic));
        assert!(described.iter().any(|action| action.action == "no_agent_job" && action.description == format!("No agent job: {reason}")), "{described:?}");

        let feature = TaskService::get(&storage, "PX-2", None).unwrap();
        assert_eq!(maybe_queue_agent_on_assignment(&tasks, None, Some("@fix"), &feature, &config, AgentRunSettings::default()), Ok(None));
        assert_eq!(AgentQueueService::list_pending(&tasks).unwrap().len(), 1, "other types keep their jobs");
    }

    /// A ticket PX-2 that waits for PX-1 (done now) with a parked @review
    /// job; the queue is the test's own and runs no worker.
    fn parked_review(tmp: &std::path::Path, prompt: &str) -> std::path::PathBuf {
        let tasks = tmp.join(".tasks");
        std::fs::create_dir_all(tasks.join("PX")).unwrap();
        std::fs::write(
            tasks.join("config.yml"),
            "issue:\n  states: [Todo, Blocked, Reviewing, Done]\n  blocked_states: [Blocked]\nagents:\n  review:\n    runner: command\n    command: /usr/bin/true\n",
        )
        .unwrap();
        write_task(tmp, "PX", 1, "Done");
        std::fs::write(
            tasks.join("PX/2.yml"),
            "title: t2\nstatus: Blocked\npriority: medium\ntype: task\nassignee: '@review'\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\nrelationships:\n  depends_on: [PX-1]\n",
        )
        .unwrap();
        // nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.join("queue"));
            std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        }
        let req = AgentJobCreateRequest { ticket_id: "PX-2".into(), prompt: prompt.into(), agent: Some("review".into()), ..Default::default() };
        AgentQueueService::park(&tasks, &AgentQueueEntry::retry_of(&req, None, None), Some("Reviewing")).unwrap();
        tasks
    }

    fn parked_and_pending(tasks: &std::path::Path) -> (usize, usize) {
        (AgentQueueService::list_parked(tasks).unwrap().len(), AgentQueueService::list_pending(tasks).unwrap().len())
    }

    /// DEV-530: the parked job goes to the queue and the ticket gets its
    /// status back.
    #[test]
    fn a_parked_job_resumes_into_the_queue() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = parked_review(tmp.path(), "Review PX-2");
        let mut storage = Storage::new(&tasks);
        resume_parked_job(&mut storage, "PX-2");
        assert_eq!(parked_and_pending(&tasks), (0, 1));
        assert_eq!(AgentQueueService::list_pending(&tasks).unwrap()[0].prompt, "Review PX-2");
        assert_eq!(TaskService::get(&storage, "PX-2", None).unwrap().status.as_str(), "Reviewing");
    }

    /// DEV-2278: a ticket that was blocked before its job was held back waits
    /// for its due date too. One held back from an open status starts at once
    /// (its due date is a deadline), and so does one moved out of Blocked.
    #[test]
    fn a_parked_job_on_a_ticket_filed_blocked_waits_for_its_due_date() {
        let day = |days: i64| (crate::utils::time::local_today() + crate::utils::time::days(days)).to_string();
        for (due, before, now, waits) in [
            (day(7), None, "Blocked", true),
            (day(7), Some("OnHold"), "Blocked", true),
            (day(0), None, "Blocked", false),
            (day(-1), None, "Blocked", false),
            (day(7), Some("Reviewing"), "Blocked", false),
            (day(7), None, "Reviewing", false),
        ] {
            let case = format!("due {due}, before {before:?}, now {now}");
            let tmp = tempfile::tempdir().unwrap();
            let tasks = parked_review(tmp.path(), "Review PX-2");
            let config = std::fs::read_to_string(tasks.join("config.yml")).unwrap();
            let config = config.replace("[Todo, Blocked,", "[Todo, Blocked, OnHold,").replace("blocked_states: [Blocked]", "blocked_states: [Blocked, OnHold]");
            std::fs::write(tasks.join("config.yml"), config).unwrap();
            let task = std::fs::read_to_string(tasks.join("PX/2.yml")).unwrap();
            std::fs::write(tasks.join("PX/2.yml"), task.replace("status: Blocked", &format!("status: {now}\ndue_date: {due}"))).unwrap();
            let entry = AgentQueueService::take_parked(&tasks, "PX-2").unwrap().unwrap().entry;
            AgentQueueService::park(&tasks, &entry, before).unwrap();

            assert!(resume_parked_job(&mut Storage::new(&tasks), "PX-2"), "{case}: the rules leave the ticket to its job");
            assert_eq!(parked_and_pending(&tasks), if waits { (1, 0) } else { (0, 1) }, "{case}");
        }
    }

    /// DEV-1482: the ticket gets its status back from whichever status its
    /// project's `issue.blocked_states` names, not only one called Blocked.
    #[test]
    fn a_parked_job_restores_the_status_from_a_configured_blocked_state() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = parked_review(tmp.path(), "Review PX-2");
        std::fs::write(
            tasks.join("config.yml"),
            "issue:\n  states: [Todo, OnHold, Reviewing, Done]\n  blocked_states: [OnHold]\nagents:\n  review:\n    runner: command\n    command: /usr/bin/true\n",
        )
        .unwrap();
        let task = std::fs::read_to_string(tasks.join("PX/2.yml")).unwrap().replace("status: Blocked", "status: OnHold");
        std::fs::write(tasks.join("PX/2.yml"), task).unwrap();
        let mut storage = Storage::new(&tasks);
        resume_parked_job(&mut storage, "PX-2");
        assert_eq!(parked_and_pending(&tasks), (0, 1));
        assert_eq!(TaskService::get(&storage, "PX-2", None).unwrap().status.as_str(), "Reviewing");
    }

    /// DEV-530: the server queues the job too, rather than start it itself,
    /// so the queue checks the prerequisites again and nothing is left
    /// half-started when a start fails.
    #[test]
    fn a_parked_job_resumes_into_the_queue_in_the_server_too() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = parked_review(tmp.path(), "Review PX-2");
        AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
        resume_parked_job(&mut Storage::new(&tasks), "PX-2");
        AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Standalone);
        assert_eq!(parked_and_pending(&tasks), (0, 1));
        assert!(AgentJobService::list_jobs().iter().all(|job| job.ticket_id != "PX-2"));
    }

    /// DEV-530: a ticket that can't be read keeps its job parked.
    #[test]
    fn a_parked_job_stays_when_its_ticket_cannot_be_read() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = parked_review(tmp.path(), "Review PX-2");
        std::fs::write(tasks.join("PX/2.yml"), "title: [unclosed\n").unwrap();
        resume_parked_job(&mut Storage::new(&tasks), "PX-2");
        assert_eq!(parked_and_pending(&tasks), (1, 0));
    }

    /// DEV-530: a status that can't be restored keeps the job parked, never
    /// started under Blocked.
    #[cfg(unix)]
    #[test]
    fn a_parked_job_stays_when_the_status_cannot_be_restored() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let tasks = parked_review(tmp.path(), "Review PX-2");
        let mut storage = Storage::new(&tasks);
        // The lock exists, so only the write fails.
        TaskService::update_with_context(
            &mut storage,
            "PX-2",
            TaskUpdate { title: Some("t2".into()), ..Default::default() },
            TaskUpdateContext::automation_disabled(),
        )
        .unwrap();
        let project = tasks.join("PX");
        std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o555)).unwrap();
        resume_parked_job(&mut storage, "PX-2");
        std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(parked_and_pending(&tasks), (1, 0));
        assert_eq!(TaskService::get(&storage, "PX-2", None).unwrap().status.as_str(), "Blocked");
    }

    /// DEV-530: a job the queue refuses (here an empty prompt) stays parked.
    #[test]
    fn a_parked_job_stays_when_the_queue_refuses_it() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = parked_review(tmp.path(), "  ");
        resume_parked_job(&mut Storage::new(&tasks), "PX-2");
        assert_eq!(parked_and_pending(&tasks), (1, 0));
    }

    fn write_task(root: &std::path::Path, prefix: &str, num: u32, status: &str) {
        let dir = root.join(".tasks").join(prefix);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{num}.yml")),
            format!("title: t{num}\nstatus: {status}\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n"),
        )
        .unwrap();
    }

    fn write_config(root: &std::path::Path, done: &str) {
        let tasks = root.join(".tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        std::fs::write(tasks.join("config.yml"), format!("issue:\n  states: [Todo, Done, Shipped]\n  done_states: [{done}]\n")).unwrap();
    }

    /// DEV-843, DEV-845: a rule's job prompt fills in the event when the
    /// rule fires and keeps the ticket's values for the job's start, so a job
    /// that waited in the queue commits with the ticket's title then.
    #[test]
    fn a_rules_prompt_keeps_the_tickets_values_for_the_jobs_start() {
        let agent = crate::automation::types::AutomationAgentAction {
            prompt: Some("Commit \"${{ticket.id}} ${{ticket.title}}\" (was ${{ticket.status}}): ${{comment.text}}".to_string()),
            ..Default::default()
        };
        let comment: crate::types::TaskComment = serde_json::from_value(serde_json::json!({"date": "now", "text": "see the log"})).unwrap();
        let tmpl = TemplateContext::from_task(&dependent_dto("PX-2", &[])).with_comment(Some(&comment));
        let run = AgentRunSettings::from_action(&agent, &tmpl);
        assert_eq!(run.prompt.as_deref(), Some("Commit \"${{ticket.id}} ${{ticket.title}}\" (was ${{ticket.status}}): see the log"));
    }

    pub(super) fn dependent_dto(id: &str, deps: &[&str]) -> TaskDTO {
        TaskDTO {
            url: None,
            task_state: None,
            deleted_at: None,
            archived: false,
            moved_from: Vec::new(),
            id: id.to_string(),
            title: "dependent".to_string(),
            status: crate::types::TaskStatus::from("Todo"),
            priority: crate::types::Priority::from("Medium"),
            task_type: crate::types::TaskType::from("Feature"),
            reporter: None,
            assignee: None,
            created: "2026-01-01T00:00:00Z".to_string(),
            modified: "2026-01-01T00:00:00Z".to_string(),
            due_date: None,
            effort: None,
            subtitle: None,
            description: None,
            tags: Vec::new(),
            relationships: crate::types::TaskRelationships { depends_on: deps.iter().map(|d| (*d).to_string()).collect(), ..Default::default() },
            comments: Vec::new(),
            references: Vec::new(),
            acceptance_criteria: Vec::new(),
            sprints: Vec::new(),
            sprint_order: Default::default(),
            releases: Vec::new(),
            history: Vec::new(),
            custom_fields: Default::default(),
            child_progress: None,
        }
    }

    /// DEV-21 review F1: dependencies classify under the policy of the root
    /// that actually holds them. Two IDs share prefix PX across sibling
    /// roots with different terminal sets; both dep input orders agree.
    #[test]
    fn blocked_dependencies_classify_each_dep_by_actual_root() {
        let tmp = tempfile::tempdir().unwrap();
        // Nested-workspace layout (the locator's monorepo discovery): B is a
        // separate tasks root discovered from A.
        let root_a = tmp.path().join("wsa");
        let root_b = tmp.path().join("wsa").join("wsb");
        write_config(&root_a, "Shipped");
        write_config(&root_b, "Done");
        // PX-1 lives in A where Done is NOT terminal; PX-2 lives in B where
        // Done IS terminal. Different IDs, same prefix: unambiguous.
        write_task(&root_a, "PX", 1, "Done");
        write_task(&root_b, "PX", 2, "Done");

        let storage = Storage::new(&root_a.join(".tasks"));

        for deps in [["PX-1", "PX-2"], ["PX-2", "PX-1"]] {
            let blocked = find_blocked_dependencies(&storage, &dependent_dto("PX-9", &deps)).unwrap();
            // PX-1 (Done, non-terminal in A) blocks; PX-2 (Done, terminal
            // in its own root B) does not — regardless of input order.
            assert_eq!(blocked, vec!["PX-1".to_string()], "deps: {deps:?}");
        }
    }

    #[test]
    fn deleted_terminal_and_missing_dependencies_remain_unresolved() {
        let tmp = tempfile::tempdir().unwrap();
        write_config(tmp.path(), "Done");
        write_task(tmp.path(), "PX", 1, "Done");
        write_task(tmp.path(), "PX", 2, "Done");
        let file = tmp.path().join(".tasks/PX/2.yml");
        let mut yaml = std::fs::read_to_string(&file).unwrap();
        yaml.push_str("deleted_at: 2026-10-01T00:00:00Z\n");
        std::fs::write(file, yaml).unwrap();
        let storage = Storage::new(&tmp.path().join(".tasks"));
        assert_eq!(
            find_blocked_dependencies(&storage, &dependent_dto("PX-9", &["PX-1", "PX-2", "PX-3"])).unwrap(),
            vec!["PX-2".to_string(), "PX-3".to_string()]
        );
    }
}

#[cfg(test)]
mod retry_while_busy_tests {
    use super::*;

    #[test]
    fn a_busy_lock_is_retried_and_other_errors_are_not() {
        let busy = || LoTaRError::IoError(std::io::Error::new(std::io::ErrorKind::WouldBlock, "Storage lock is still busy"));
        let mut calls = 0;
        let result = retry_while_busy(|| {
            calls += 1;
            if calls <= BUSY_RETRIES { Err(busy()) } else { Ok(calls) }
        });
        assert_eq!(result.ok(), Some(BUSY_RETRIES + 1));

        let mut calls = 0;
        let result: LoTaRResult<()> = retry_while_busy(|| {
            calls += 1;
            Err(busy())
        });
        assert!(result.is_err_and(|err| is_busy(&err)));
        assert_eq!(calls, BUSY_RETRIES + 1);

        let mut calls = 0;
        let result: LoTaRResult<()> = retry_while_busy(|| {
            calls += 1;
            Err(LoTaRError::ValidationError("bad".into()))
        });
        assert!(result.is_err());
        assert_eq!(calls, 1);
    }
}

#[cfg(test)]
mod run_note_tests {
    use super::*;

    fn prepared(program: &str, args: &[&str]) -> PreparedRun {
        PreparedRun {
            program: program.into(),
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
            env: HashMap::new(),
            cwd: std::env::temp_dir(),
            ignore_failure: false,
            wait: true,
            timeout: DEFAULT_RUN_TIMEOUT,
        }
    }

    /// DEV-726: a job's end collects a note per run; the collection ends
    /// with it, and an outer one gets back what it had.
    #[test]
    fn run_notes_are_collected_only_inside_their_scope() {
        note_run("outside".into());
        let ((), outer) = with_run_notes(|| {
            note_run("first".into());
            let ((), inner) = with_run_notes(|| note_run("inner".into()));
            assert_eq!(inner, vec!["inner".to_string()]);
            note_run("second".into());
        });
        assert_eq!(outer, vec!["first".to_string(), "second".to_string()]);
        let ((), none) = with_run_notes(|| ());
        assert!(none.is_empty());
    }

    /// DEV-744: a `run` held back in an untrusted workspace leaves a note
    /// too, so a job's log says the rule didn't run.
    #[test]
    fn a_run_skipped_while_untrusted_leaves_a_note() {
        let temp = tempfile::tempdir().unwrap();
        // SAFETY: test-local overrides; nextest runs each test in its own process.
        unsafe {
            std::env::remove_var("LOTAR_TRUST_ALL");
            std::env::set_var("LOTAR_TRUST_FILE", temp.path().join("trust.yml"));
            std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "1");
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", temp.path().join("queue"));
        }
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, Done]\n").unwrap();
        std::fs::write(
            tasks_dir.join("PX/1.yml"),
            "title: t1\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n",
        )
        .unwrap();
        let marker = temp.path().join("ran");
        std::fs::write(
            tasks_dir.join("automation.yml"),
            format!("automation:\n  rules:\n    - name: Set up\n      on:\n        job_started:\n          run: 'touch \"{}\"'\n", marker.display()),
        )
        .unwrap();

        let (result, notes) = with_run_notes(|| AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobStarted, None));
        result.unwrap();
        assert!(!marker.exists());
        assert_eq!(notes, vec!["Automation rule 'Set up' skipped its run on PX-1: this workspace isn't trusted (`lotar trust`).".to_string()]);
    }

    /// DEV-1629: a due date nobody can read is in the run's notes, so a
    /// job's log says why the rule didn't set it.
    #[test]
    fn an_unreadable_due_date_leaves_a_note() {
        let temp = tempfile::tempdir().unwrap();
        // SAFETY: test-local override; nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "1") };
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "default.project: PX\n").unwrap();
        std::fs::write(tasks_dir.join("PX/1.yml"), "title: One\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n").unwrap();
        std::fs::write(
            tasks_dir.join("automation.yml"),
            "automation:\n  rules:\n    - name: Dates\n      on:\n        job_started:\n          set: {due_date: 2026-02-30}\n",
        )
        .unwrap();

        let (result, notes) = with_run_notes(|| AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobStarted, None));
        result.unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].starts_with("Automation rule 'Dates' didn't set due_date '2026-02-30' on PX-1: Invalid date format: '2026-02-30'."), "{notes:?}");
    }

    /// DEV-1027: `note:` writes to the ticket's event log, not its file; a
    /// rule with both `comment` and `note` writes both.
    #[test]
    fn a_note_goes_to_the_event_log_and_leaves_the_ticket_file_alone() {
        let temp = tempfile::tempdir().unwrap();
        // SAFETY: test-local overrides; nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "1");
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", temp.path().join("queue"));
        }
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, Done]\n").unwrap();
        let ticket = "title: t1\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n";
        std::fs::write(tasks_dir.join("PX/1.yml"), ticket).unwrap();
        let rules = "automation:\n  rules:\n    - name: Started\n      on:\n        job_started:\n          note: 'Job started on ${{ticket.id}}'\n";
        std::fs::write(tasks_dir.join("automation.yml"), rules).unwrap();

        AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobStarted, None).unwrap();
        assert_eq!(std::fs::read_to_string(tasks_dir.join("PX/1.yml")).unwrap(), ticket, "the ticket file doesn't change");
        let texts: Vec<_> = crate::services::ticket_event_log::load(&tasks_dir, "PX-1").into_iter().map(|event| event.text).collect();
        assert_eq!(texts, vec!["Job started on PX-1".to_string()]);

        let both = "automation:\n  rules:\n    - name: Started\n      on:\n        job_started:\n          comment: 'A comment'\n          note: 'A note'\n";
        std::fs::write(tasks_dir.join("automation.yml"), both).unwrap();
        AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobStarted, None).unwrap();
        let task = TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap();
        assert_eq!(task.comments.iter().map(|comment| comment.text.as_str()).collect::<Vec<_>>(), vec!["A comment"]);
        assert_eq!(crate::services::ticket_event_log::load(&tasks_dir, "PX-1").pop().map(|event| event.text).as_deref(), Some("A note"));
    }

    #[test]
    fn a_note_shows_the_command_and_the_last_output_lines() {
        assert_eq!(shown_command(&prepared("sh", &["-c", "cargo clean"])), "cargo clean");
        assert_eq!(shown_command(&prepared("lotar", &["agent", "worktree", "run", "DEV-1"])), "lotar agent worktree run DEV-1");
        assert_eq!(output_tail("\n  \n"), "");
        let output = (1..=12).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n\n");
        let tail = output_tail(&output);
        assert!(tail.starts_with(" Output:\nline 3\n") && tail.ends_with("line 12"), "{tail}");
    }
}

#[cfg(test)]
mod pending_outcome_tests {
    use super::*;

    /// The project's task lock, held as another writer holds it: taken on a
    /// thread of its own, so this thread's own lock checks don't see it.
    fn held_by_another_writer(project: &Path) -> crate::storage::safety::StorageLock {
        let project = project.to_path_buf();
        std::thread::spawn(move || crate::storage::safety::acquire_storage_lock(&project, "task").unwrap()).join().unwrap()
    }

    /// DEV-2307: the job a finished step asked for is in the checkpoint, so
    /// an exit before the last step doesn't lose it; it takes the fields the
    /// steps after the exit set. A checkpoint of an older lotar has no jobs.
    #[test]
    fn a_resumed_job_end_starts_the_job_its_finished_step_asked_for() {
        let temp = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", temp.path().join("queue"));
            std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        }
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "custom_fields: [provider]\nagents:\n  fix:\n    runner: command\n    command: 'true'\n").unwrap();
        std::fs::write(
            tasks_dir.join("PX/1.yml"),
            "title: t1\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n",
        )
        .unwrap();
        let mut storage = Storage::new(&tasks_dir);
        let task = TaskService::get(&storage, "PX-1", None).unwrap();
        let assigned = TaskUpdate { assignee: Some("@fix".into()), ..TaskUpdate::default() };
        TaskService::update_with_context(&mut storage, "PX-1", assigned, TaskUpdateContext::automation_disabled()).unwrap();
        let pick: AutomationAction = serde_yaml_ng::from_str("set:\n  custom_fields: { provider: claudeAgent }\n").unwrap();
        // DEV-2335: the job goes first, though the rule that says so ran before it.
        let first: AutomationAction = serde_yaml_ng::from_str("queue: machine\n").unwrap();
        let start = AgentStart {
            rule: Some("Start".into()),
            assignee: Some("@fix".into()),
            run: AgentRunSettings { provider: Some("${{ticket.field:provider}}".into()), ..Default::default() },
            message: None,
        };
        let pending = PendingEndAction {
            current: task,
            event: AutomationEvent::JobCompleted,
            job: None,
            rule_assigns: true,
            before: None,
            rule_moves: false,
            steps: vec![("First".into(), first), ("Pick".into(), pick)],
            starts: vec![start],
            queue: None,
        };
        save_new_end_action(&tasks_dir, "exited", &pending).unwrap();
        AutomationService::apply_pending_outcomes(&tasks_dir);
        let queued = AgentQueueService::list_pending(&tasks_dir).unwrap();
        assert_eq!(queued.iter().map(|entry| (entry.agent.as_str(), entry.provider.as_deref())).collect::<Vec<_>>(), [("fix", Some("claudeAgent"))]);
        assert!(queued[0].machine);
        assert!(!end_action_path(&tasks_dir, "exited").exists());

        // The exit came before the move, and someone moved the ticket since:
        // the job that waits now isn't the rule's.
        let queue = QueueRequest { rule: "First".into(), place: AutomationQueuePlace::Machine };
        for moved in [false, true] {
            AgentQueueService::move_waiting_first(&tasks_dir, "PX-1", false).unwrap();
            let before = TaskService::get(&storage, "PX-1", None).unwrap();
            let cut_off = PendingEndAction {
                current: before.clone(),
                event: AutomationEvent::JobCompleted,
                job: None,
                rule_assigns: false,
                before: Some(TicketBefore::of(before)),
                rule_moves: false,
                steps: Vec::new(),
                starts: Vec::new(),
                queue: Some(queue.clone()),
            };
            save_new_end_action(&tasks_dir, "cut-off", &cut_off).unwrap();
            if moved {
                let by_hand = TaskUpdate { status: Some("InProgress".into()), ..TaskUpdate::default() };
                TaskService::update_with_context(&mut storage, "PX-1", by_hand, TaskUpdateContext::automation_disabled()).unwrap();
            }
            AutomationService::apply_pending_outcomes(&tasks_dir);
            assert_eq!(AgentQueueService::list_pending(&tasks_dir).unwrap()[0].machine, !moved);
            assert!(!end_action_path(&tasks_dir, "cut-off").exists());
        }

        let mut older = serde_json::to_value(&pending).unwrap();
        older.as_object_mut().unwrap().remove("starts");
        assert_eq!(serde_json::from_value::<PendingEndAction>(older).unwrap().starts, []);
    }

    #[test]
    fn end_rules_resume_in_order_without_overtaking_a_blocked_comment() {
        let queue = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, Reviewing, Done]\n").unwrap();
        std::fs::write(
            tasks_dir.join("PX/1.yml"),
            "title: t1\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n",
        )
        .unwrap();
        std::fs::write(tasks_dir.join("automation.yml"), "automation:\n  rules:\n    - name: First\n      on:\n        job_completed:\n          set:\n            status: Reviewing\n          comment: first\n    - name: Second\n      on:\n        job_completed:\n          set:\n            status: Done\n          comment: second\n").unwrap();
        let held = std::rc::Rc::new(std::cell::RefCell::new(None));
        let hook = held.clone();
        let project = tasks_dir.join("PX");
        action_read_barrier::install(move || {
            action_read_barrier::install(move || {
                *hook.borrow_mut() = Some(crate::storage::safety::acquire_storage_lock(&project, "task").unwrap());
                action_read_barrier::install(move || {
                    action_read_barrier::install(move || {
                        drop(hook.borrow_mut().take());
                    });
                });
            });
        });
        let job = AutomationJobContext {
            job_id: "ordered".into(),
            runner: "t3".into(),
            agent: None,
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        };
        assert!(AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobCompleted, Some(job)).is_err());
        let task = TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap();
        assert_eq!(task.status.as_str(), "Reviewing");
        assert!(task.comments.is_empty());
        drop(held.borrow_mut().take());
        AutomationService::apply_pending_outcomes(&tasks_dir);
        AutomationService::apply_pending_outcomes(&tasks_dir);
        let task = TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap();
        assert_eq!(task.status.as_str(), "Done");
        assert_eq!(task.comments.iter().map(|comment| comment.text.as_str()).collect::<Vec<_>>(), vec!["first", "second"]);
    }

    #[test]
    fn an_end_rule_without_an_outcome_recovers_after_retries_run_out() {
        let queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local queue override, as for the outcome regression below.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, Done]\n").unwrap();
        std::fs::write(
            tasks_dir.join("PX/1.yml"),
            "title: t1\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n",
        )
        .unwrap();
        std::fs::write(tasks_dir.join("automation.yml"), "automation:\n  rules:\n    - name: Finish\n      on:\n        job_completed:\n          set:\n            status: Done\n          comment: finished ${{agent.job_id}}\n").unwrap();
        let job = AutomationJobContext {
            job_id: "no-outcome".into(),
            runner: "t3".into(),
            agent: None,
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        };
        let lock = held_by_another_writer(&tasks_dir.join("PX"));
        assert!(AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobCompleted, Some(job)).is_err());
        crate::services::agent_active_jobs::unregister(&tasks_dir, "no-outcome");
        AutomationService::apply_pending_outcomes(&tasks_dir);
        assert_eq!(TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap().status.as_str(), "Todo");
        drop(lock);
        AutomationService::apply_pending_outcomes(&tasks_dir);
        AutomationService::apply_pending_outcomes(&tasks_dir);
        let task = TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap();
        assert_eq!(task.status.as_str(), "Done");
        assert_eq!(task.comments.iter().filter(|comment| comment.text == "finished no-outcome").count(), 1);
        // The patch completes, but the following comment cannot acquire the
        // lock. Recovery must not replay that patch over a subsequent edit.
        let held = std::rc::Rc::new(std::cell::RefCell::new(None));
        let held_by_hook = held.clone();
        let project_dir = tasks_dir.join("PX");
        action_read_barrier::install(move || {
            action_read_barrier::install(move || {
                *held_by_hook.borrow_mut() = Some(crate::storage::safety::acquire_storage_lock(&project_dir, "task").unwrap());
            });
        });
        let job = AutomationJobContext {
            job_id: "partial".into(),
            runner: "t3".into(),
            agent: None,
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        };
        assert!(AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobCompleted, Some(job)).is_err());
        drop(held.borrow_mut().take());
        TaskService::update_with_context(
            &mut Storage::new(&tasks_dir),
            "PX-1",
            TaskUpdate { status: Some("Todo".into()), ..Default::default() },
            TaskUpdateContext::automation_disabled(),
        )
        .unwrap();
        AutomationService::apply_pending_outcomes(&tasks_dir);
        let task = TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap();
        assert_eq!(task.status.as_str(), "Todo", "completed patch must not replay");
        assert_eq!(task.comments.iter().filter(|comment| comment.text == "finished partial").count(), 1);
    }

    /// DEV-633: a full disk refused the checkpoint's lock file, and the end
    /// rules were lost. They are kept and run once the checkpoint saves.
    #[test]
    fn end_rules_whose_checkpoint_cannot_be_saved_run_later() {
        let queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local queue override, as for the outcome regression below.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, Done]\n").unwrap();
        std::fs::write(
            tasks_dir.join("PX/1.yml"),
            "title: t1\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n",
        )
        .unwrap();
        std::fs::write(tasks_dir.join("automation.yml"), "automation:\n  rules:\n    - name: Failed\n      on:\n        job_failed:\n          set:\n            status: Done\n          comment: merge without it\n").unwrap();
        checkpoint_fault::set_disk_full(true);
        let job = AutomationJobContext {
            job_id: "disk-full".into(),
            runner: "t3".into(),
            agent: None,
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        };
        let err = AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobFailed, Some(job)).unwrap_err();
        assert!(err.to_string().contains("kept"), "{err}");
        assert!(has_unsaved_end_actions());
        AutomationService::apply_pending_outcomes(&tasks_dir);
        assert_eq!(TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap().status.as_str(), "Todo");
        checkpoint_fault::set_disk_full(false);
        AutomationService::apply_pending_outcomes(&tasks_dir);
        let task = TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap();
        assert_eq!(task.status.as_str(), "Done");
        assert_eq!(task.comments.iter().filter(|comment| comment.text == "merge without it").count(), 1);
        assert!(!has_unsaved_end_actions());
        AutomationService::apply_pending_outcomes(&tasks_dir);
        assert_eq!(TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap().comments.len(), 1);
    }

    /// DEV-642: only a full disk keeps the end rules. A permanent error (a
    /// file where the checkpoint folder goes) fails as before, also for end
    /// rules kept earlier, so they don't retry forever and hold the worker.
    #[test]
    fn end_rules_whose_checkpoint_fails_permanently_are_not_kept() {
        let queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local queue override, as for the outcome regression below.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, Done]\n").unwrap();
        for id in [1, 2] {
            std::fs::write(
                tasks_dir.join(format!("PX/{id}.yml")),
                "title: t\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n",
            )
            .unwrap();
        }
        std::fs::write(
            tasks_dir.join("automation.yml"),
            "automation:\n  rules:\n    - name: Failed\n      on:\n        job_failed:\n          set:\n            status: Done\n",
        )
        .unwrap();
        let job = |id: &str| AutomationJobContext {
            job_id: id.into(),
            runner: "t3".into(),
            agent: None,
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        };
        checkpoint_fault::set_disk_full(true);
        let err = AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobFailed, Some(job("kept"))).unwrap_err();
        assert!(err.to_string().contains("kept"), "{err}");
        checkpoint_fault::set_disk_full(false);
        let blocked = end_actions_dir(&tasks_dir);
        std::fs::create_dir_all(blocked.parent().unwrap()).unwrap();
        std::fs::write(&blocked, "").unwrap();
        AutomationService::apply_pending_outcomes(&tasks_dir);
        assert!(!has_unsaved_end_actions());
        let err = AutomationService::apply_job_event(&tasks_dir, "PX-2", AutomationEvent::JobFailed, Some(job("blocked"))).unwrap_err();
        assert!(!err.to_string().contains("kept"), "{err}");
        assert!(!has_unsaved_end_actions());
        assert_eq!(TaskService::get(&Storage::new(&tasks_dir), "PX-2", None).unwrap().status.as_str(), "Todo");
    }

    #[test]
    fn a_step_refused_by_a_full_disk_is_retried() {
        assert!(is_retryable(&LoTaRError::IoError(std::io::Error::from(std::io::ErrorKind::StorageFull))));
        assert!(!is_retryable(&LoTaRError::IoError(std::io::Error::from(std::io::ErrorKind::PermissionDenied))));
    }

    /// DEV-1070: an `updating` rule refuses the Done a job's end rules and
    /// its recorded outcome set. The ticket keeps its status and gets one
    /// comment with the refusal, also when the job end is processed again.
    #[test]
    fn a_refused_job_end_done_leaves_one_comment() {
        let queue = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, Done]\nauto:\n  assign_on_status: false\n").unwrap();
        for (id, tags) in [(1, "[finish]"), (2, "[]")] {
            std::fs::write(
                tasks_dir.join(format!("PX/{id}.yml")),
                format!("title: t\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: {tags}\n"),
            )
            .unwrap();
        }
        std::fs::write(
            tasks_dir.join("automation.yml"),
            "automation:\n  rules:\n    - name: Not yet\n      when:\n        status: Done\n      on:\n        updating:\n          refuse: \"${{ticket.id}} waits for its live step\"\n    - name: Finish\n      when:\n        current: { tags: { any: [finish] } }\n      on:\n        job_completed:\n          set:\n            status: Done\n",
        )
        .unwrap();
        let job = |id: &str| AutomationJobContext {
            job_id: id.into(),
            runner: "t3".into(),
            agent: None,
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        };
        let expected = |id: &str, job: &str| {
            format!("Automation couldn't set status to Done at the end of job {job}: {id} waits for its live step (automation rule 'Not yet')")
        };
        let refusals = |id: &str, job: &str| {
            let task = TaskService::get(&Storage::new(&tasks_dir), id, None).unwrap();
            assert_eq!(task.status.as_str(), "Todo");
            task.comments.iter().filter(|comment| comment.text == expected(id, job) && comment.author.as_deref() == Some("automation")).count()
        };

        // The end rules' Done.
        let err = AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobCompleted, Some(job("end-rules"))).unwrap_err();
        assert!(err.to_string().contains("PX-1 waits for its live step"), "{err}");
        AutomationService::apply_pending_outcomes(&tasks_dir);
        assert_eq!(refusals("PX-1", "end-rules"), 1);
        assert!(!end_action_path(&tasks_dir, "end-rules").exists(), "a refusal is permanent: no replay");
        // The same job end processed again repeats the text: left out (DEV-1025).
        assert!(AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobCompleted, Some(job("end-rules"))).is_err());
        assert_eq!(TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap().comments.len(), 1);
        // A later job's end the same day is told on the ticket too (DEV-1352).
        assert!(AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobCompleted, Some(job("again"))).is_err());
        assert_eq!(refusals("PX-1", "again"), 1);
        assert_eq!(TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap().comments.len(), 2);

        // The agent's recorded outcome.
        let outcome = crate::api_types::JobOutcome { holder: "outcome".into(), status: Some("Done".into()), ..Default::default() };
        crate::services::agent_active_jobs::record_outcome(&tasks_dir, &outcome).unwrap();
        let err = AutomationService::apply_job_event(&tasks_dir, "PX-2", AutomationEvent::JobCompleted, Some(job("outcome"))).unwrap_err();
        assert!(err.to_string().contains("PX-2 waits for its live step"), "{err}");
        AutomationService::apply_pending_outcomes(&tasks_dir);
        assert_eq!(refusals("PX-2", "outcome"), 1);
        // The next job's recorded Done, refused again the same day (DEV-1352).
        let outcome = crate::api_types::JobOutcome { holder: "outcome-2".into(), status: Some("Done".into()), ..Default::default() };
        crate::services::agent_active_jobs::record_outcome(&tasks_dir, &outcome).unwrap();
        assert!(AutomationService::apply_job_event(&tasks_dir, "PX-2", AutomationEvent::JobCompleted, Some(job("outcome-2"))).is_err());
        assert_eq!(refusals("PX-2", "outcome-2"), 1);
    }

    /// DEV-1201: a job that ends while its config can't be read keeps its
    /// end, with the outcome recorded while it ran, past the job's
    /// unregister; the next look once the config reads runs both, once.
    #[test]
    fn a_job_end_with_an_unreadable_config_runs_once_the_config_reads() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        let config = "issue:\n  states: [Todo, InProgress, Reviewing]\n";
        std::fs::write(tasks_dir.join("config.yml"), config).unwrap();
        std::fs::write(
            tasks_dir.join("PX/1.yml"),
            "title: t1\nstatus: InProgress\npriority: medium\ntype: task\nassignee: fixer\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n",
        )
        .unwrap();
        std::fs::write(
            tasks_dir.join("automation.yml"),
            "automation:\n  rules:\n    - name: Review\n      on:\n        job_completed:\n          set:\n            status: Reviewing\n          comment: finished ${{agent.job_id}}\n",
        )
        .unwrap();
        let outcome = crate::api_types::JobOutcome { holder: "broken".into(), assignee: Some("bob".into()), ..Default::default() };
        crate::services::agent_active_jobs::record_outcome(&tasks_dir, &outcome).unwrap();
        let job = AutomationJobContext {
            job_id: "broken".into(),
            runner: "t3".into(),
            agent: None,
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: Some("fixer".into()),
            error: None,
            provider: None,
            pause: None,
        };

        std::fs::write(tasks_dir.join("config.yml"), "issue: [\n").unwrap();
        let err = AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobCompleted, Some(job)).unwrap_err();
        assert!(err.to_string().contains("the end rules wait"), "{err}");
        crate::services::agent_active_jobs::unregister(&tasks_dir, "broken");
        AutomationService::apply_pending_outcomes(&tasks_dir);
        let ticket = || TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap();
        assert_eq!(
            (ticket().status.as_str().to_string(), ticket().assignee),
            ("InProgress".to_string(), Some("fixer".to_string())),
            "waits while the config is broken"
        );

        std::fs::write(tasks_dir.join("config.yml"), config).unwrap();
        AutomationService::apply_pending_outcomes(&tasks_dir);
        AutomationService::apply_pending_outcomes(&tasks_dir);
        let task = ticket();
        assert_eq!((task.status.as_str(), task.assignee.as_deref()), ("Reviewing", Some("bob")));
        assert_eq!(task.comments.iter().filter(|comment| comment.text == "finished broken").count(), 1);
        assert!(
            !std::fs::read_dir(kept_job_ends_dir(&tasks_dir)).unwrap().any(|entry| entry.unwrap().path().extension().is_some_and(|ext| ext == "json")),
            "the kept end is gone"
        );
    }

    /// DEV-1914: `job: { status: ... }` sees the status recorded while the
    /// job ran at each kind of job end, also one kept for a later look; a
    /// job with none recorded, or only an assignee, has no value.
    #[test]
    fn end_rules_match_the_status_recorded_during_the_job() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        let config = "issue:\n  states: [Todo, Parked, Done]\nauto:\n  assign_on_status: false\n";
        let hooks = |tag: &str| {
            ["job_completed", "job_failed", "job_cancelled"].map(|hook| format!("        {hook}:\n          add:\n            tags: [{tag}]\n")).concat()
        };
        let rule = |when: &str, tag: &str| format!("    - name: {tag}\n      when:\n        {when}\n      on:\n{}", hooks(tag));
        std::fs::write(
            tasks_dir.join("automation.yml"),
            format!(
                "automation:\n  rules:\n{}{}{}",
                rule("job: { status: parked }", "is-parked"),
                rule("not: { job: { status: Parked } }", "not-parked"),
                rule("job: { status: { exists: false } }", "none-recorded")
            ),
        )
        .unwrap();
        let mut number = 0;
        for event in [AutomationEvent::JobCompleted, AutomationEvent::JobFailed, AutomationEvent::JobCancelled] {
            for kept in [false, true] {
                for (status, assignee, tags) in [
                    (Some("Parked"), None, vec!["is-parked"]),
                    (Some("Done"), None, vec!["not-parked"]),
                    (None, Some("bob"), vec!["none-recorded", "not-parked"]),
                    (None, None, vec!["none-recorded", "not-parked"]),
                ] {
                    number += 1;
                    let (id, job_id) = (format!("PX-{number}"), format!("job-{number}"));
                    std::fs::write(tasks_dir.join("config.yml"), config).unwrap();
                    std::fs::write(
                        tasks_dir.join(format!("PX/{number}.yml")),
                        "title: t\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n",
                    )
                    .unwrap();
                    let outcome = crate::api_types::JobOutcome {
                        holder: job_id.clone(),
                        status: status.map(Into::into),
                        assignee: assignee.map(Into::into),
                        ..Default::default()
                    };
                    if !outcome.is_empty() {
                        crate::services::agent_active_jobs::record_outcome(&tasks_dir, &outcome).unwrap();
                    }
                    let job = AutomationJobContext {
                        job_id,
                        runner: "t3".into(),
                        agent: None,
                        worktree_path: None,
                        worktree_branch: None,
                        usage: None,
                        assignee_at_start: None,
                        error: None,
                        provider: None,
                        pause: None,
                    };
                    if kept {
                        std::fs::write(tasks_dir.join("config.yml"), "issue: [\n").unwrap();
                        assert!(AutomationService::apply_job_event(&tasks_dir, &id, event, Some(job)).is_err());
                        std::fs::write(tasks_dir.join("config.yml"), config).unwrap();
                        AutomationService::apply_pending_outcomes(&tasks_dir);
                    } else {
                        AutomationService::apply_job_event(&tasks_dir, &id, event, Some(job)).unwrap();
                    }
                    let mut task = TaskService::get(&Storage::new(&tasks_dir), &id, None).unwrap();
                    task.tags.sort();
                    let case = format!("{event:?}, kept: {kept}, recorded: {status:?} {assignee:?}");
                    assert_eq!(task.tags, tags, "{case}");
                    assert_eq!(task.status.as_str(), status.unwrap_or("Todo"), "{case}");
                    assert_eq!(task.assignee.as_deref(), assignee, "{case}");
                }
            }
        }
    }

    /// DEV-1375: a review's job end kept while its ticket couldn't be read
    /// takes its own comment's verdict once replayed, before its end rules;
    /// a failed review gains no pass, and a reassigned ticket skips both.
    #[test]
    fn a_kept_review_end_takes_its_comment_verdict_once_replayed() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, InProgress, Reviewing, Done]\n").unwrap();
        std::fs::write(
            tasks_dir.join("automation.yml"),
            "automation:\n  rules:\n\
             \x20   - name: Passed\n      when:\n        tags: { any: [review-passed] }\n      on:\n        job_completed:\n          set:\n            status: Done\n        job_failed:\n          set:\n            status: Done\n\
             \x20   - name: No verdict\n      when:\n        not: { tags: { any: [review-passed, review-blocked] } }\n      on:\n        job_completed:\n          add:\n            tags: [review-no-verdict]\n        job_failed:\n          add:\n            tags: [review-no-verdict]\n",
        )
        .unwrap();
        let job = |id: &str| AutomationJobContext {
            job_id: id.into(),
            runner: "t3".into(),
            agent: Some("reviewer".into()),
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: Some("reviewer".into()),
            error: None,
            provider: None,
            pause: None,
        };
        let ticket_yaml = |assignee: &str, job: &str| {
            format!(
                "title: t\nstatus: Reviewing\npriority: medium\ntype: task\nassignee: {assignee}\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\ncomments:\n  - date: 2026-01-01T00:00:00Z\n    author: reviewer\n    text: 'Review: passed'\n    job: {job}\n"
            )
        };
        // PX-1 completed, PX-2 failed, PX-3 was handed on while the job ran.
        let ends = [
            ("1", "passed", AutomationEvent::JobCompleted, "reviewer"),
            ("2", "failed", AutomationEvent::JobFailed, "reviewer"),
            ("3", "handed", AutomationEvent::JobCompleted, "next"),
        ];
        for (number, id, event, _) in ends {
            std::fs::write(tasks_dir.join(format!("PX/{number}.yml")), "title: [half-writ").unwrap();
            assert!(AutomationService::apply_job_event(&tasks_dir, &format!("PX-{number}"), event, Some(job(id))).is_err());
        }
        for (number, id, _, assignee) in ends {
            std::fs::write(tasks_dir.join(format!("PX/{number}.yml")), ticket_yaml(assignee, id)).unwrap();
        }
        AutomationService::apply_pending_outcomes(&tasks_dir);
        let ticket = |id: &str| {
            let task = TaskService::get(&Storage::new(&tasks_dir), id, None).unwrap();
            (task.status.as_str().to_string(), task.tags)
        };
        assert_eq!(ticket("PX-1"), ("Done".to_string(), vec!["review-passed".to_string()]), "the verdict path");
        assert_eq!(ticket("PX-2"), ("Reviewing".to_string(), vec!["review-no-verdict".to_string()]), "a failed review gains no pass");
        assert_eq!(ticket("PX-3"), ("Reviewing".to_string(), Vec::<String>::new()), "a reassigned ticket skips both");
    }

    /// DEV-1201: a job end whose ticket file doesn't parse waits; once the
    /// ticket is gone it is dropped, not kept forever.
    #[test]
    fn a_kept_job_end_waits_for_its_ticket_and_drops_once_it_is_gone() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, Done]\n").unwrap();
        let job = AutomationJobContext {
            job_id: "gone".into(),
            runner: "t3".into(),
            agent: None,
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        };
        std::fs::write(tasks_dir.join("PX/9.yml"), "title: [half-writ").unwrap();
        assert!(AutomationService::apply_job_event(&tasks_dir, "PX-9", AutomationEvent::JobFailed, Some(job)).is_err());
        let kept = || {
            std::fs::read_dir(kept_job_ends_dir(&tasks_dir))
                .unwrap()
                .filter(|entry| entry.as_ref().unwrap().path().extension().is_some_and(|ext| ext == "json"))
                .count()
        };
        assert_eq!(kept(), 1);
        AutomationService::apply_pending_outcomes(&tasks_dir);
        assert_eq!(kept(), 1, "a ticket file that doesn't parse keeps its job end");
        std::fs::remove_file(tasks_dir.join("PX/9.yml")).unwrap();
        AutomationService::apply_pending_outcomes(&tasks_dir);
        assert_eq!(kept(), 0);
    }

    /// DEV-1201: the loop guard counts the ended jobs other processes logged
    /// for this tasks folder, cancelled ones too. DEV-1421: a refused start
    /// says on the ticket how many, the limit and when the next start is
    /// possible; an answer to a question starts a new window; the merge
    /// job is never refused.
    #[test]
    fn the_loop_guard_counts_jobs_other_processes_logged() {
        use crate::services::agent_log_service::{AgentLogService, JobLogHeader, JobStatusLine};
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            "issue:\n  states: [Todo, Done]\nagents:\n  fix:\n    runner: command\n    command: /usr/bin/true\n  merge:\n    runner: command\n    command: /usr/bin/true\n",
        )
            .unwrap();
        std::fs::write(
            tasks_dir.join("PX/1.yml"),
            "title: t1\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
        )
        .unwrap();
        AutomationService::set(&tasks_dir, None, "automation:\n  max_iterations: 2\n  rules: []\n").unwrap();
        let logs = crate::services::agent_log_service::effective_logs_dir(&tasks_dir, None).unwrap();
        let now = Timestamp::now();
        let hours_ago = |hours: i64| (now - SignedDuration::from_hours(hours)).to_string();
        for (job_id, ticket, status, ended) in [
            ("job-1", "PX-1", "completed", hours_ago(3)),
            ("job-2", "PX-1", "cancelled", hours_ago(1)),
            ("job-3", "PX-1", "running", hours_ago(1)),
            ("job-4", "PX-2", "failed", hours_ago(1)),
            ("job-5", "PX-1", "failed", hours_ago(25)),
        ] {
            let header = JobLogHeader {
                job_id: job_id.to_string(),
                ticket_id: ticket.to_string(),
                runner: "t3".to_string(),
                created_at: time::now_rfc3339(),
                queued_at: None,
                worktree_path: None,
                worktree_branch: None,
                model: None,
                effort: None,
                agent_profile: None,
                host: None,
            };
            AgentLogService::init_log(temp.path(), Some(&logs), header).unwrap();
            let line = JobStatusLine {
                status: status.to_string(),
                at: ended,
                exit_code: None,
                summary: None,
                usage: None,
                round_kind: None,
                session_id: None,
                worktree_path: None,
                worktree_branch: None,
                ticket_commit: None,
                agent_session: None,
                resumes_at: None,
            };
            AgentLogService::write_status_with_usage(temp.path(), Some(&logs), job_id, line).unwrap();
        }
        // Two-day-old logs without a final status age out too (DEV-1421).
        for job_id in ["job-6", "job-7"] {
            let header = JobLogHeader {
                job_id: job_id.to_string(),
                ticket_id: "PX-1".to_string(),
                runner: "t3".to_string(),
                created_at: hours_ago(48),
                queued_at: None,
                worktree_path: None,
                worktree_branch: None,
                model: None,
                effort: None,
                agent_profile: None,
                host: None,
            };
            AgentLogService::init_log(temp.path(), Some(&logs), header).unwrap();
        }
        let unfinished: Vec<_> = AgentJobService::folder_jobs(&tasks_dir).into_iter().filter(|job| job.id.as_str() >= "job-6").collect();
        assert!(unfinished.iter().all(|job| job.status == "failed" && job.finished_at.is_none()), "{unfinished:?}");
        let storage = Storage::new(&tasks_dir);
        let task = TaskService::get(&storage, "PX-1", None).unwrap();
        let ended_at = |hours: i64| time::parse_rfc3339(&hours_ago(hours)).unwrap() + LOOP_GUARD_WINDOW;
        let ended = loop_guard_jobs(&tasks_dir, &task);
        assert_eq!((ended.agent.len(), ended.command_row.len()), (2, 0));
        assert_eq!(loop_guard_frees_at(&ended.agent, 2), Some(ended_at(3)));
        assert_eq!(loop_guard_frees_at(&ended.agent, 1), Some(ended_at(1)));
        assert_eq!(loop_guard_frees_at(&ended.agent, 3), None);

        // A refused start says so on the ticket.
        let config = resolve_config_for_project(&tasks_dir, Some("PX")).unwrap();
        let reason = maybe_queue_agent_on_assignment(&tasks_dir, Some("@review"), Some("@fix"), &task, &config, AgentRunSettings::default()).unwrap().unwrap();
        let next = ended_at(3).strftime("%Y-%m-%d %H:%M UTC").to_string();
        assert!(reason.starts_with("No @fix job on PX-1: 2 agent jobs ended on it"), "{reason}");
        assert!(reason.contains("the limit (max_iterations) is 2") && reason.contains(&format!("possible from {next}")), "{reason}");
        let task = TaskService::get(&storage, "PX-1", None).unwrap();
        assert_eq!(task.comments.iter().map(|comment| comment.text.as_str()).collect::<Vec<_>>(), [reason.as_str()]);
        assert!(task.tags.iter().any(|tag| tag == "automation-limit-reached"), "{:?}", task.tags);

        // The owner's answer: only the jobs after it count.
        let mut answered = task.clone();
        let answer = format!("date: {}\nauthor: mallox\ntext: retry\nanswer:\n  to: 2026-01-01T00:00:00Z\n", hours_ago(2));
        answered.comments.push(serde_yaml_ng::from_str(&answer).unwrap());
        assert_eq!(loop_guard_jobs(&tasks_dir, &answered).agent.len(), 1);

        // The merge after a passed review starts at the limit too (owner
        // 2026-12-17): its failures go back through fix and review.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", temp.path().join("queue"));
            std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        }
        assert_eq!(loop_guard_jobs(&tasks_dir, &task).agent.len(), 2);
        assert_eq!(maybe_queue_agent_on_assignment(&tasks_dir, Some("@review"), Some("@merge"), &task, &config, AgentRunSettings::default()), Ok(None));
        let queued: Vec<_> = AgentQueueService::list_pending(&tasks_dir).unwrap().into_iter().map(|entry| entry.agent).collect();
        assert_eq!(queued, ["merge"]);
    }

    /// What the loop guard says at `max_iterations: 3` when a rule assigns
    /// PX-1 to `agent` (`fix` runs claude, `shots` and `merge` a command):
    /// `None` when the job is queued. `jobs` are the ticket's ended jobs:
    /// runner (empty: the log names none), status and hours since the end.
    fn loop_guard_says(jobs: &[(&str, &str, i64)], answered_hours_ago: Option<i64>, agent: &str) -> Option<String> {
        let temp = tempfile::tempdir().unwrap();
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", temp.path().join("queue"));
            std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        }
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            "issue:\n  states: [Todo, Done]\nagents:\n  fix:\n    runner: claude\n  shots:\n    runner: command\n    command: /usr/bin/true\n  merge:\n    runner: command\n    command: /usr/bin/true\n",
        )
        .unwrap();
        std::fs::write(
            tasks_dir.join("PX/1.yml"),
            "title: t1\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
        )
        .unwrap();
        AutomationService::set(&tasks_dir, None, "automation:\n  max_iterations: 3\n  rules: []\n").unwrap();
        let logs = tasks_dir.join(crate::services::agent_log_service::DEFAULT_LOGS_DIR);
        std::fs::create_dir_all(&logs).unwrap();
        let hours_ago = |hours: i64| (Timestamp::now() - SignedDuration::from_hours(hours)).to_string();
        for (index, (runner, status, hours)) in jobs.iter().enumerate() {
            let at = hours_ago(*hours);
            let mut header = serde_json::json!({"type": "header", "job_id": format!("job-{index}"), "ticket_id": "PX-1", "created_at": at});
            if !runner.is_empty() {
                header["runner"] = (*runner).into();
            }
            let end = serde_json::json!({"type": "status", "status": status, "at": at});
            std::fs::write(logs.join(format!("job-{index}.jsonl")), format!("{header}\n{end}\n")).unwrap();
        }
        let mut task = TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap();
        if let Some(hours) = answered_hours_ago {
            let answer = format!("date: {}\nauthor: mallox\ntext: retry\nanswer:\n  to: 2026-01-01T00:00:00Z\n", hours_ago(hours));
            task.comments.push(serde_yaml_ng::from_str(&answer).unwrap());
        }
        let config = resolve_config_for_project(&tasks_dir, Some("PX")).unwrap();
        let said = maybe_queue_agent_on_assignment(&tasks_dir, None, Some(&format!("@{agent}")), &task, &config, AgentRunSettings::default()).unwrap();
        let queued = AgentQueueService::list_pending(&tasks_dir).unwrap().len();
        assert_eq!(queued, usize::from(said.is_none()), "{said:?}");
        said
    }

    /// The refusal's next start for a job that ended `hours` ago, to the hour:
    /// the test's clock may pass a minute.
    fn next_start_after(hours: i64) -> String {
        (Timestamp::now() + SignedDuration::from_hours(24 - hours)).strftime("possible from %Y-%m-%d %H:").to_string()
    }

    /// DEV-1560: command jobs (screenshot checks) between agent jobs use up
    /// neither limit; the agent jobs still do, whatever their end, and alone
    /// say when the next start is possible.
    #[test]
    fn command_jobs_between_agent_jobs_do_not_use_up_the_loop_guard() {
        let checks = [("command", "completed", 9), ("claude", "completed", 8), ("command", "failed", 7), ("command", "completed", 6), ("t3", "failed", 5)];
        let mut jobs = checks.to_vec();
        jobs.push(("command", "completed", 4));
        assert_eq!(loop_guard_says(&jobs, None, "fix"), None);
        assert_eq!(loop_guard_says(&jobs, None, "shots"), None);

        jobs.push(("codex", "cancelled", 3));
        for agent in ["fix", "shots"] {
            let reason = loop_guard_says(&jobs, None, agent).expect("the third agent job reaches the limit");
            assert!(reason.starts_with(&format!("No @{agent} job on PX-1: 3 agent jobs ended on it in the last 24 hours")), "{reason}");
            assert!(reason.contains("the limit (max_iterations) is 3") && !reason.contains("in a row"), "{reason}");
            assert!(reason.contains(&next_start_after(8)), "{reason}");
        }
        assert_eq!(loop_guard_says(&jobs, Some(4), "fix"), None, "an answer starts a new count");
        assert_eq!(loop_guard_says(&jobs, None, "merge"), None, "the merge job is never refused");
    }

    /// DEV-1560: a log from which the runner is missing is an agent job's.
    #[test]
    fn a_job_log_without_a_runner_counts_as_an_agent_job() {
        let reason = loop_guard_says(&[("", "completed", 5), ("", "failed", 4), ("claude", "completed", 3)], None, "fix");
        assert!(reason.as_ref().is_some_and(|reason| reason.contains("3 agent jobs ended") && reason.contains(&next_start_after(5))), "{reason:?}");
    }

    /// DEV-1560: command jobs in a row, no agent job between them, reach a
    /// limit of their own, which stops the next command job only.
    #[test]
    fn a_loop_of_command_jobs_reaches_its_own_limit() {
        let jobs =
            [("command", "completed", 9), ("claude", "completed", 8), ("command", "completed", 7), ("command", "failed", 6), ("command", "cancelled", 5)];
        let reason = loop_guard_says(&jobs, None, "shots").expect("three command jobs in a row reach the limit");
        // The start is the text other tools know the loop guard's comment by.
        assert!(reason.starts_with("No @shots job on PX-1: 3 agent jobs ended on it in the last 24 hours"), "{reason}");
        assert!(reason.contains("the limit for command jobs in a row (also max_iterations) is 3"), "{reason}");
        assert!(reason.contains(&next_start_after(7)), "{reason}");
        assert_eq!(loop_guard_says(&jobs, None, "fix"), None, "an agent job ends the row");
        assert_eq!(loop_guard_says(&jobs[..4], None, "shots"), None, "two in a row are below the limit");
        assert_eq!(loop_guard_says(&jobs, Some(6), "shots"), None, "an answer starts a new count");
        assert_eq!(loop_guard_says(&jobs, None, "merge"), None, "the merge job is never refused");
    }

    /// DEV-1422: at a zero limit the refusal names the limit as what must
    /// change, not fewer jobs or an answer, also with no job ended.
    #[test]
    fn a_zero_loop_guard_limit_says_the_limit_must_change() {
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, Done]\nagents:\n  fix:\n    runner: command\n    command: /usr/bin/true\n")
            .unwrap();
        std::fs::write(
            tasks_dir.join("PX/1.yml"),
            "title: t1\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
        )
        .unwrap();
        AutomationService::set(&tasks_dir, None, "automation:\n  max_iterations: 0\n  rules: []\n").unwrap();
        let storage = Storage::new(&tasks_dir);
        let task = TaskService::get(&storage, "PX-1", None).unwrap();
        assert_eq!(loop_guard_jobs(&tasks_dir, &task), LoopGuardJobs::default());
        let config = resolve_config_for_project(&tasks_dir, Some("PX")).unwrap();
        let reason = maybe_queue_agent_on_assignment(&tasks_dir, Some("@review"), Some("@fix"), &task, &config, AgentRunSettings::default()).unwrap().unwrap();
        assert!(reason.starts_with("No @fix job on PX-1: the limit (max_iterations) is 0"), "{reason}");
        assert!(reason.contains("Raise max_iterations"), "{reason}");
        assert!(!reason.contains("fewer jobs") && !reason.contains("at once after an answer"), "{reason}");
    }

    /// DEV-528 on a kept outcome: a hand-back to an agent reporter that an
    /// end rule overrides is dropped before the outcome is kept, so a later
    /// worker (its owner exited) doesn't apply it after all.
    #[test]
    fn a_dropped_hand_back_to_an_agent_reporter_is_not_kept_for_later() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, HelpNeeded, Done]\n").unwrap();
        std::fs::write(
            tasks_dir.join("PX/1.yml"),
            "title: t1\nstatus: Todo\npriority: medium\ntype: task\nreporter: claude\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n",
        )
        .unwrap();
        std::fs::write(
            tasks_dir.join("automation.yml"),
            "automation:\n  rules:\n    - name: Retry\n      on:\n        job_failed:\n          set:\n            assignee: dev\n",
        )
        .unwrap();
        let outcome =
            crate::api_types::JobOutcome { holder: "job-1".into(), status: Some("HelpNeeded".into()), assignee: Some("claude".into()), ..Default::default() };
        crate::services::agent_active_jobs::record_outcome(&tasks_dir, &outcome).unwrap();
        let job = AutomationJobContext {
            job_id: "job-1".into(),
            runner: "t3".into(),
            agent: None,
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        };

        AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobFailed, Some(job)).unwrap();
        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-1");
        // Whatever the end kept now looks as if its owner exited first.
        let root = tasks_dir.canonicalize().unwrap();
        let active = crate::services::agent_queue_service::queue_dir().join(format!("active-{}", crate::services::agent_queue_service::queue_hash(&root)));
        for entry in std::fs::read_dir(&active).unwrap().flatten().filter(|entry| entry.file_name().to_string_lossy().ends_with(".pending.json")) {
            let json = std::fs::read_to_string(entry.path()).unwrap().replace(&format!("\"owner_pid\":{}", std::process::id()), "\"owner_pid\":0");
            std::fs::write(entry.path(), json).unwrap();
        }
        AutomationService::apply_pending_outcomes(&tasks_dir);
        let task = TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap();
        assert_eq!((task.status.as_str(), task.assignee.as_deref()), ("Todo", Some("dev")), "the rule decides, not the dropped hand-back");
        assert!(crate::services::agent_active_jobs::pending_outcomes(&tasks_dir).is_empty());
    }

    /// DEV-543: the lock frees between the end rules' busy step and the
    /// outcome; the outcome still waits for the end rules' checkpoint.
    #[test]
    fn an_outcome_waits_for_the_end_rules_it_follows() {
        let queue = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, Done]\n").unwrap();
        std::fs::write(
            tasks_dir.join("PX/1.yml"),
            "title: t1\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n",
        )
        .unwrap();
        std::fs::write(
            tasks_dir.join("automation.yml"),
            "automation:\n  rules:\n    - name: End\n      on:\n        job_completed:\n          add:\n            tags: [ended]\n          comment: end\n    - name: Outcome\n      when:\n        status: Done\n      on:\n        updated:\n          comment: outcome\n",
        )
        .unwrap();
        let outcome = crate::api_types::JobOutcome { holder: "job-1".into(), status: Some("Done".into()), ..Default::default() };
        crate::services::agent_active_jobs::record_outcome(&tasks_dir, &outcome).unwrap();
        // The tag step applies, the comment step finds the lock busy on
        // both tries, and the lock frees before the outcome.
        let held = std::rc::Rc::new(std::cell::RefCell::new(None));
        let hook = held.clone();
        let project = tasks_dir.join("PX");
        action_read_barrier::install(move || {
            action_read_barrier::install(move || {
                *hook.borrow_mut() = Some(crate::storage::safety::acquire_storage_lock(&project, "task").unwrap());
                action_read_barrier::install(move || {
                    action_read_barrier::install(move || {
                        drop(hook.borrow_mut().take());
                    });
                });
            });
        });
        let job = AutomationJobContext {
            job_id: "job-1".into(),
            runner: "t3".into(),
            agent: None,
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        };
        let err = AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobCompleted, Some(job)).unwrap_err();
        assert!(err.to_string().contains("waits for its end rules"), "{err}");
        assert!(held.borrow().is_none(), "the lock is free before the outcome");
        let task = TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap();
        assert_eq!(task.status.as_str(), "Todo");
        assert_eq!(task.tags, vec!["ended".to_string()]);
        assert!(task.comments.is_empty());

        AutomationService::apply_pending_outcomes(&tasks_dir);
        let task = TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap();
        assert_eq!(task.status.as_str(), "Done");
        assert_eq!(task.comments.iter().map(|comment| comment.text.as_str()).collect::<Vec<_>>(), vec!["end", "outcome"]);
        assert!(crate::services::agent_active_jobs::pending_outcomes(&tasks_dir).is_empty(), "applied once");
    }

    /// DEV-467: the ticket's lock stays busy past every retry of a job's end,
    /// so the agent's recorded outcome is kept and applied once it is free.
    #[test]
    fn an_outcome_the_end_could_not_write_is_applied_later() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "issue:\n  states: [Todo, Done]\n").unwrap();
        std::fs::write(
            tasks_dir.join("PX/1.yml"),
            "title: t1\nstatus: Todo\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n",
        )
        .unwrap();
        let outcome = crate::api_types::JobOutcome { holder: "job-1".into(), status: Some("Done".into()), ..Default::default() };
        crate::services::agent_active_jobs::record_outcome(&tasks_dir, &outcome).unwrap();
        let job = AutomationJobContext {
            job_id: "job-1".into(),
            runner: "t3".into(),
            agent: None,
            worktree_path: None,
            worktree_branch: None,
            usage: None,
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        };
        let status = || TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap().status.as_str().to_string();

        let lock = held_by_another_writer(&tasks_dir.join("PX"));
        let err = AutomationService::apply_job_event(&tasks_dir, "PX-1", AutomationEvent::JobCompleted, Some(job)).unwrap_err();
        assert!(err.to_string().contains("the next worker or server applies it"), "{err}");
        crate::services::agent_active_jobs::unregister(&tasks_dir, "job-1");
        AutomationService::apply_pending_outcomes(&tasks_dir);
        assert_eq!(status(), "Todo", "the lock is still busy");

        drop(lock);
        AutomationService::apply_pending_outcomes(&tasks_dir);
        assert_eq!(status(), "Done");
        assert!(crate::services::agent_active_jobs::pending_outcomes(&tasks_dir).is_empty(), "applied once");
    }

    /// DEV-566: a queued job doesn't start once its ticket moved to another
    /// agent's stage (a merge after the blocking review sent the ticket back
    /// to @fix; a second fix job after the first one's end set @review), nor
    /// a merge while the ticket carries a blocking review.
    #[test]
    fn a_queued_job_does_not_start_after_its_ticket_moved_on() {
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("PX")).unwrap();
        std::fs::write(
            tasks_dir.join("config.yml"),
            "issue:\n  states: [Reviewing, Merging, InProgress]\n  merging_states: [Merging]\nagents:\n  fix: claude\n  review: claude\n  merge: claude\n",
        )
        .unwrap();
        let ticket = |assignee: &str, tags: &str| {
            std::fs::write(
                tasks_dir.join("PX/1.yml"),
                format!("title: t\nstatus: Merging\npriority: medium\ntype: task\nassignee: '{assignee}'\ntags: [{tags}]\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"),
            )
            .unwrap();
        };
        let job = |agent: &str| AgentJobCreateRequest { ticket_id: "PX-1".into(), prompt: "go".into(), agent: Some(agent.into()), ..Default::default() };
        let last_comment = || TaskService::get(&Storage::new(&tasks_dir), "PX-1", None).unwrap().comments.last().map(|comment| comment.text.clone());

        ticket("@merge", "");
        assert!(queued_stage_refusal(&tasks_dir, &job("merge")).is_none());
        ticket("mallox", "");
        assert!(queued_stage_refusal(&tasks_dir, &job("merge")).is_none(), "a person, not another stage");

        ticket("@fix", "review-blocked");
        assert!(queued_stage_refusal(&tasks_dir, &job("merge")).is_some());
        assert_eq!(last_comment().as_deref(), Some("The @merge job didn't start: PX-1 carries tag review-blocked, and no rework has removed it."));
        ticket("@fix", "");
        assert!(queued_stage_refusal(&tasks_dir, &job("merge")).is_some());
        assert_eq!(last_comment().as_deref(), Some("The queued @merge job didn't start: PX-1 is assigned to @fix now."));

        ticket("@merge", "review-blocked");
        assert!(queued_stage_refusal(&tasks_dir, &job("merge")).is_some(), "the blocking review's end rules didn't run");
        assert_eq!(last_comment().as_deref(), Some("The @merge job didn't start: PX-1 carries tag review-blocked, and no rework has removed it."));
        ticket("@fix", "review-blocked");
        assert!(queued_stage_refusal(&tasks_dir, &job("fix")).is_none(), "the rework that removes the tag is no merge job (DEV-886)");
        let unprofiled = AgentJobCreateRequest { ticket_id: "PX-1".into(), prompt: "go".into(), ..Default::default() };
        assert!(queued_stage_refusal(&tasks_dir, &unprofiled).is_some(), "nor without a profile");
        assert_eq!(last_comment().as_deref(), Some("The merge job didn't start: PX-1 carries tag review-blocked, and no rework has removed it."));

        ticket("@review", "");
        assert!(queued_stage_refusal(&tasks_dir, &job("fix")).is_some(), "a second fix job after the first one's end");
        assert_eq!(last_comment().as_deref(), Some("The queued @fix job didn't start: PX-1 is assigned to @review now."));
    }
}

#[cfg(test)]
mod instance_tests {
    use super::*;
    use std::path::PathBuf;

    fn rule(name: &str, comment: &str) -> String {
        format!("    - name: {name}\n      on:\n        updated:\n          comment: {comment}\n")
    }

    /// An instance on `<temp>/hub/.tasks` serving `<temp>/app/.tasks`, with the given automation files.
    fn setup(shared: Option<&str>, own: Option<&str>) -> (tempfile::TempDir, PathBuf, PathBuf) {
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_IGNORE_HOME_CONFIG", "1") };
        let temp = tempfile::tempdir().unwrap();
        let hub = temp.path().join("hub/.tasks");
        let app = temp.path().join("app/.tasks");
        std::fs::create_dir_all(&hub).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(hub.join("config.yml"), "server:\n  serve: [app]\nrepos:\n  app: ../app\n").unwrap();
        std::fs::write(app.join("config.yml"), "default:\n  project: AP\n").unwrap();
        if let Some(rules) = shared {
            std::fs::write(hub.join("automation.yml"), format!("automation:\n  rules:\n{rules}")).unwrap();
        }
        if let Some(rules) = own {
            std::fs::write(app.join("automation.yml"), format!("automation:\n  rules:\n{rules}")).unwrap();
        }
        // SAFETY: as above.
        unsafe { std::env::set_var(crate::config::instance::INSTANCE_DIR_ENV, &hub) };
        (temp, hub, app)
    }

    fn effective(tasks_dir: &Path) -> (Vec<(String, bool)>, AutomationScope) {
        let (file, scope) = load_effective_automation(tasks_dir, None, None).unwrap();
        let rules = file.automation.rules().iter().map(|rule| (rule.name.clone().unwrap_or_default(), rule.enabled != Some(false))).collect();
        (rules, scope)
    }

    #[test]
    fn own_rules_replace_disable_and_follow_the_shared_rules() {
        let shared = [rule("Triage", "shared"), rule("Notify", "shared"), rule("Close", "shared")].concat();
        let own = [rule("Extra", "own"), rule("Notify", "own"), format!("{}      enabled: false\n", rule("Close", "own"))].concat();
        let (_temp, _hub, app) = setup(Some(&shared), Some(&own));
        let (file, scope) = load_effective_automation(&app, None, None).unwrap();
        assert_eq!(scope, AutomationScope::Global);
        let names: Vec<_> = file.automation.rules().iter().map(|rule| rule.name.clone().unwrap_or_default()).collect();
        assert_eq!(names, ["Triage", "Notify", "Close", "Extra"]);
        let yaml = automation_persistence::to_canonical_yaml(&file).unwrap();
        assert!(yaml.contains("comment: own"), "the own Notify replaces the shared one: {yaml}");
        assert_eq!(file.automation.rules()[2].enabled, Some(false), "the own Close turns the shared one off");
    }

    #[test]
    fn a_folder_without_rules_runs_the_shared_rules() {
        let (_temp, _hub, app) = setup(Some(&rule("Triage", "shared")), None);
        assert_eq!(effective(&app), (vec![("Triage".to_string(), true)], AutomationScope::Instance));
    }

    #[test]
    fn the_instance_folder_runs_its_own_file_once() {
        let (_temp, hub, _app) = setup(Some(&rule("Triage", "shared")), None);
        assert_eq!(effective(&hub), (vec![("Triage".to_string(), true)], AutomationScope::Global));
    }

    #[test]
    fn a_project_of_the_instance_folder_merges_with_its_shared_rules() {
        let (_temp, hub, _app) = setup(Some(&[rule("Triage", "shared"), rule("Notify", "shared")].concat()), None);
        std::fs::create_dir_all(hub.join("HUB")).unwrap();
        std::fs::write(hub.join("HUB/automation.yml"), format!("automation:\n  rules:\n{}", rule("Notify", "project"))).unwrap();
        let (file, scope) = load_effective_automation(&hub, Some("HUB"), None).unwrap();
        assert_eq!(scope, AutomationScope::Project);
        let names: Vec<_> = file.automation.rules().iter().map(|rule| rule.name.clone().unwrap_or_default()).collect();
        assert_eq!(names, ["Triage", "Notify"]);
        assert!(automation_persistence::to_canonical_yaml(&file).unwrap().contains("comment: project"));
    }

    fn names(tasks_dir: &Path, project: Option<&str>) -> Vec<String> {
        let (file, _) = load_effective_automation(tasks_dir, project, None).unwrap();
        file.automation.rules().iter().map(|rule| rule.name.clone().unwrap_or_default()).collect()
    }

    /// DEV-1305: standards' INBOX runs only its own triage rules; its other projects keep the shared ones.
    #[test]
    fn a_hub_project_with_shared_false_runs_only_its_own_rules() {
        let (_temp, hub, _app) = setup(Some(&[rule("Triage", "shared"), rule("Notify", "shared")].concat()), None);
        std::fs::create_dir_all(hub.join("HUB")).unwrap();
        std::fs::write(hub.join("HUB/automation.yml"), format!("automation:\n  shared: false\n  rules:\n{}", rule("Inbox", "own"))).unwrap();
        assert_eq!(names(&hub, Some("HUB")), ["Inbox"]);
        assert_eq!(names(&hub, Some("SIB")), ["Triage", "Notify"], "a sibling project without the switch keeps the shared rules");
        let note = AutomationService::shared_rules_note(&hub, Some("HUB")).unwrap().unwrap();
        assert!(note.contains("2 shared automation rule(s) are off here: `shared: false` in") && note.contains("HUB/automation.yml"), "{note}");
        assert_eq!(AutomationService::shared_rules_note(&hub, Some("SIB")).unwrap(), None);
    }

    #[test]
    fn a_served_folder_with_shared_false_runs_only_its_own_rules() {
        let own = format!("  shared: false\n  rules:\n{}", rule("Mine", "own"));
        let (_temp, _hub, app) = setup(Some(&rule("Triage", "shared")), None);
        std::fs::write(app.join("automation.yml"), format!("automation:\n{own}")).unwrap();
        assert_eq!(effective(&app), (vec![("Mine".to_string(), true)], AutomationScope::Global));
        // With no rules of its own, the folder runs none.
        std::fs::write(app.join("automation.yml"), "automation:\n  shared: false\n  rules: []\n").unwrap();
        assert_eq!(effective(&app).0, Vec::<(String, bool)>::new());
    }

    #[test]
    fn a_list_of_shared_rule_names_keeps_only_those() {
        let shared = [rule("Triage", "shared"), rule("Notify", "shared"), rule("Close", "shared")].concat();
        let (_temp, _hub, app) = setup(Some(&shared), None);
        let own = format!("automation:\n  shared: [Notify, Close]\n  rules:\n{}{}", rule("Close", "own"), rule("Mine", "own"));
        std::fs::write(app.join("automation.yml"), own).unwrap();
        let (file, _) = load_effective_automation(&app, None, None).unwrap();
        let names: Vec<_> = file.automation.rules().iter().map(|rule| rule.name.clone().unwrap_or_default()).collect();
        assert_eq!(names, ["Notify", "Close", "Mine"]);
        assert!(automation_persistence::to_canonical_yaml(&file).unwrap().contains("comment: own"), "the own Close replaces the shared one");
        let note = AutomationService::shared_rules_note(&app, None).unwrap().unwrap();
        assert!(note.contains("`shared:` in") && note.contains("automation.yml allows Notify, Close"), "{note}");
        assert!(note.contains("A rule of the same name here replaces Close."), "{note}");
    }

    /// DEV-1308: an allowed shared rule that a disabled own rule replaces doesn't run, and the note says so.
    #[test]
    fn the_shared_rules_note_names_an_allowed_rule_a_disabled_own_rule_turns_off() {
        let (_temp, _hub, app) = setup(Some(&[rule("Triage", "shared"), rule("Notify", "shared")].concat()), None);
        let own = format!("automation:\n  shared: [Triage]\n  rules:\n{}      enabled: false\n", rule("Triage", "own"));
        std::fs::write(app.join("automation.yml"), own).unwrap();
        let (file, _) = load_effective_automation(&app, None, None).unwrap();
        assert_eq!(file.automation.rules().iter().map(|rule| rule.enabled).collect::<Vec<_>>(), [Some(false)]);
        let note = AutomationService::shared_rules_note(&app, None).unwrap().unwrap();
        assert!(note.starts_with("Of the instance's 2 shared automation rule(s), `shared:` in "), "{note}");
        assert!(note.contains("automation.yml allows Triage. A rule of the same name here turns off Triage."), "{note}");
        assert!(!note.contains("apply here"), "{note}");
    }

    /// DEV-1308 review: `shared: [""]` keeps a shared rule with a blank name, so the note can't say "allows none".
    #[test]
    fn the_shared_rules_note_names_an_allowed_rule_with_a_blank_name() {
        let shared = format!("{}{}", rule("Triage", "shared").replace("name: Triage", "name: \"\""), rule("Notify", "shared"));
        let (_temp, _hub, app) = setup(Some(&shared), None);
        std::fs::write(app.join("automation.yml"), "automation:\n  shared: [\"\"]\n  rules: []\n").unwrap();
        assert_eq!(names(&app, None), [""]);
        let note = AutomationService::shared_rules_note(&app, None).unwrap().unwrap();
        assert!(note.contains("automation.yml allows a rule with a blank name."), "{note}");
    }

    #[test]
    fn shared_in_the_instance_file_itself_changes_nothing() {
        let (_temp, hub, _app) = setup(None, None);
        std::fs::write(hub.join("automation.yml"), format!("automation:\n  shared: false\n  rules:\n{}", rule("Triage", "shared"))).unwrap();
        assert_eq!(effective(&hub), (vec![("Triage".to_string(), true)], AutomationScope::Global));
    }

    #[test]
    fn a_folder_the_instance_does_not_serve_keeps_its_own_rules() {
        let (temp, _hub, _app) = setup(Some(&rule("Triage", "shared")), None);
        let other = temp.path().join("other/.tasks");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("automation.yml"), format!("automation:\n  rules:\n{}", rule("Mine", "own"))).unwrap();
        assert_eq!(effective(&other), (vec![("Mine".to_string(), true)], AutomationScope::Global));
    }

    /// DEV-2594: a variable added to a command's environment must not stay in a worker that command starts.
    #[test]
    fn a_worker_drops_every_variable_about_a_ticket_or_job() {
        let (_temp, _hub, app) = setup(None, None);
        let config = crate::config::resolution::load_and_merge_configs(Some(&app)).unwrap();
        let mut task = super::dev21_cross_root_dependency_tests::dependent_dto("AP-1", &[]);
        task.assignee = Some("ann".to_string());
        task.reporter = Some("ben".to_string());
        let some = || Some("x".to_string());
        let job = AutomationJobContext {
            job_id: "job-1".to_string(),
            runner: "claude".to_string(),
            agent: some(),
            worktree_path: some(),
            worktree_branch: some(),
            usage: None,
            error: None,
            pause: None,
            provider: None,
            assignee_at_start: None,
        };
        let env = build_lotar_env(&task, &config, &app, Some("updated"), Some(&job));
        let folders = ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", crate::config::instance::INSTANCE_DIR_ENV];
        let mut about: Vec<&str> = env.keys().map(String::as_str).filter(|name| !folders.contains(name)).collect();
        about.sort_unstable();
        let mut dropped = crate::job_env::RUN_VARS.to_vec();
        dropped.sort_unstable();
        assert_eq!(about, dropped);
    }

    #[test]
    fn jobs_and_run_actions_learn_the_instance() {
        let (_temp, hub, app) = setup(None, None);
        let config = crate::config::resolution::load_and_merge_configs(Some(&app)).unwrap();
        let task = super::dev21_cross_root_dependency_tests::dependent_dto("AP-1", &[]);
        let env = build_lotar_env(&task, &config, &app, None, None);
        assert_eq!(env.get(crate::config::instance::INSTANCE_DIR_ENV).map(PathBuf::from), Some(hub.canonicalize().unwrap()));
    }
}
