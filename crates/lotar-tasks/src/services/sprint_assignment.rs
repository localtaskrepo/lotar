use crate::config::manager::ConfigManager;
use crate::errors::{LoTaRError, LoTaRResult};
use jiff::Timestamp;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::services::sprint_service::{SprintRecord, SprintService};
use crate::services::sprint_status::{self, SprintLifecycleState};
use crate::services::task_service::{ListedTask, TaskService};
use crate::storage::identity::{NumberScope, TaskId, TaskLookupError, is_bare_number, resolve_number};
use crate::storage::manager::Storage;
use crate::storage::sprint::{Sprint, SprintTaskEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SprintAssignmentAction {
    Add,
    Remove,
}

impl SprintAssignmentAction {
    pub fn as_str(self) -> &'static str {
        match self {
            SprintAssignmentAction::Add => "add",
            SprintAssignmentAction::Remove => "remove",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SprintAssignmentOutcome {
    pub action: SprintAssignmentAction,
    pub sprint_id: u32,
    pub sprint_label: Option<String>,
    pub sprint_display_name: String,
    pub modified: Vec<String>,
    pub unchanged: Vec<String>,
    pub replaced: Vec<SprintReassignmentInfo>,
}

#[derive(Debug, Clone)]
pub struct SprintReassignmentInfo {
    pub task_id: String,
    pub previous: Vec<u32>,
}

impl SprintReassignmentInfo {
    pub fn describe(&self) -> Option<String> {
        if self.previous.is_empty() {
            return None;
        }

        let mut previous = self.previous.clone();
        previous.sort_unstable();
        previous.dedup();
        let formatted = previous.into_iter().map(|id| format!("#{}", id)).collect::<Vec<_>>().join(", ");

        Some(format!("{} moved from sprint(s) {}", self.task_id, formatted))
    }
}

/// Refuse a membership change of a sprint or release without tickets, in
/// plain words: `selecting` when a query or filter was there to pick them, so
/// that a selection without matches isn't told to give one (DEV-1947).
pub fn ensure_tasks_chosen(tasks: &[String], selecting: bool) -> Result<(), String> {
    if !tasks.is_empty() {
        return Ok(());
    }
    Err(if selecting {
        "No ticket matches the selection."
    } else {
        "Provide at least one task identifier via arguments or --select filters (REST and MCP: tasks or query)."
    }
    .to_string())
}

/// Refuse a change that would put a soft-deleted task, or an archived one
/// without the force guard, into a sprint (DEV-1669). [`assign_tasks`] checks
/// this itself; a caller that writes something before it, such as the cleanup
/// of missing sprints, asks first, so that a refused call writes nothing.
pub fn ensure_assignable(storage: &Storage, tasks: &[String]) -> LoTaRResult<()> {
    tasks.iter().try_for_each(|raw| ensure_task_assignable(storage, &resolve_task_identifier(storage, raw)?))
}

fn ensure_task_assignable(storage: &Storage, task_id: &str) -> LoTaRResult<()> {
    let location = storage.resolve_task_location(task_id).map_err(|err| err.to_string())?;
    if storage.get(task_id, &location.id.project).is_some_and(|task| task.deleted_at.is_some()) {
        return Err(format!("Task '{task_id}' is soft-deleted; restore it before adding it to a sprint").into());
    }
    crate::storage::operations::ensure_writable(&location.root.join(&location.id.project), &location.file, task_id).map_err(|err| match err {
        // Every surface shows the refusal as written, like the others here.
        LoTaRError::ValidationError(message) => LoTaRError::Message(message),
        err => err,
    })
}

/// Assign tasks to a sprint. The caller-provided records are refreshed under
/// the coordinated sprints lock and written back with the post-transaction
/// state, so membership changes land as one atomic batch (DEV-55).
///
/// `force_single` takes the tasks out of their other sprints. Closed ones keep
/// them, and so their reports, unless `allow_closed` is set (DEV-2182).
pub fn assign_tasks(
    storage: &mut Storage,
    records: &mut Vec<SprintRecord>,
    tasks: &[String],
    sprint_reference: Option<&str>,
    allow_closed: bool,
    force_single: bool,
) -> LoTaRResult<SprintAssignmentOutcome> {
    if records.is_empty() {
        return Err("No sprints found. Create a sprint before assigning tasks.".into());
    }

    apply_assignment(storage, records, tasks, sprint_reference, allow_closed, force_single, SprintAssignmentAction::Add)
}

/// Remove tasks from a sprint with the same atomic guarantees as
/// [`assign_tasks`].
pub fn remove_tasks(
    storage: &mut Storage,
    records: &mut Vec<SprintRecord>,
    tasks: &[String],
    sprint_reference: Option<&str>,
) -> LoTaRResult<SprintAssignmentOutcome> {
    if records.is_empty() {
        return Err("No sprints found. Create a sprint before removing memberships.".into());
    }

    apply_assignment(storage, records, tasks, sprint_reference, true, false, SprintAssignmentAction::Remove)
}

fn apply_assignment(
    storage: &mut Storage,
    records: &mut Vec<SprintRecord>,
    tasks: &[String],
    sprint_reference: Option<&str>,
    allow_closed: bool,
    force_single: bool,
    action: SprintAssignmentAction,
) -> LoTaRResult<SprintAssignmentOutcome> {
    if tasks.is_empty() {
        let message = match action {
            SprintAssignmentAction::Add => "Provide at least one task identifier to assign.".to_string(),
            SprintAssignmentAction::Remove => "Provide at least one task identifier to update.".to_string(),
        };
        return Err(message.into());
    }

    // Coordinated transaction (DEV-55): refresh the sprint state under the
    // sprints lock, compute the full membership batch, then publish every
    // changed sprint file in one staged commit. A mid-batch failure rolls
    // all of them back, so force-single moves cannot lose memberships.
    let mut txn = crate::storage::transaction::MultiFileTransaction::begin(&storage.root_path, &[])?;
    *records = SprintService::list(storage)?;
    if records.is_empty() {
        return Err("No sprints found. Create a sprint before assigning tasks.".into());
    }

    let sprint_id = resolve_sprint_id(records, sprint_reference)?;
    let target_record = records.iter().find(|record| record.id == sprint_id).ok_or_else(|| format!("Sprint #{} not found.", sprint_id))?;

    if action == SprintAssignmentAction::Add && !allow_closed {
        ensure_sprint_is_open(target_record)?;
    }

    // Detach the target metadata before `records` is refreshed post-commit.
    let target_sprint_label = target_record.sprint.plan.as_ref().and_then(|plan| plan.label.clone());
    let target_sprint_display_name = sprint_display_name(target_record);

    let mut sprint_map: BTreeMap<u32, Sprint> = records.iter().map(|record| (record.id, record.sprint.clone())).collect();

    let kept_sprints: HashSet<u32> =
        if allow_closed { HashSet::new() } else { records.iter().filter(|record| is_closed(record)).map(|record| record.id).collect() };

    let mut changed_sprints: HashSet<u32> = HashSet::new();
    let moves_root = storage.root_path.clone();
    let moves = crate::storage::moves::MoveResolver::new(&moves_root);
    let mut membership = build_membership_index(&moves, &sprint_map);
    let previous_orders = TaskService::sprint_orders(records, &|raw| moves.current(raw));
    let mut modified: Vec<String> = Vec::new();
    let mut unchanged: Vec<String> = Vec::new();
    let mut replaced: Vec<SprintReassignmentInfo> = Vec::new();

    let mut seen_tasks: HashSet<String> = HashSet::new();

    for raw in tasks {
        let task_id = resolve_task_identifier(storage, raw)?;
        if !seen_tasks.insert(task_id.clone()) {
            continue;
        }

        match action {
            SprintAssignmentAction::Add => {
                ensure_task_assignable(storage, &task_id)?;
                let current_membership = membership.get(&task_id).map(|set| set.iter().copied().collect::<Vec<_>>()).unwrap_or_default();

                let mut removed_from: Vec<u32> = Vec::new();

                if force_single {
                    for other_id in current_membership.iter().copied() {
                        if other_id == sprint_id || kept_sprints.contains(&other_id) {
                            continue;
                        }
                        if let Some(sprint) = sprint_map.get_mut(&other_id)
                            && remove_task_from_sprint(&moves, sprint, &task_id)
                        {
                            changed_sprints.insert(other_id);
                        }
                        removed_from.push(other_id);
                    }
                }

                let already_in_target = current_membership.contains(&sprint_id);
                let mut added_to_target = false;

                if !already_in_target {
                    let sprint = sprint_map.get_mut(&sprint_id).ok_or_else(|| format!("Sprint #{} not found.", sprint_id))?;
                    if add_task_to_sprint(&moves, sprint, &task_id) {
                        changed_sprints.insert(sprint_id);
                        added_to_target = true;
                    }
                }

                if removed_from.is_empty() && !added_to_target && already_in_target {
                    unchanged.push(task_id.clone());
                    continue;
                }

                if !removed_from.is_empty() {
                    let mut previous = removed_from.clone();
                    previous.sort_unstable();
                    previous.dedup();
                    replaced.push(SprintReassignmentInfo { task_id: task_id.clone(), previous });
                }

                let mut updated_membership: BTreeSet<u32> = current_membership.into_iter().collect();
                for id in &removed_from {
                    updated_membership.remove(id);
                }
                if added_to_target || already_in_target {
                    updated_membership.insert(sprint_id);
                }
                if updated_membership.is_empty() {
                    membership.remove(&task_id);
                } else {
                    membership.insert(task_id.clone(), updated_membership);
                }

                if !modified.contains(&task_id) {
                    modified.push(task_id.clone());
                }
            }
            SprintAssignmentAction::Remove => {
                let current_membership = membership.get(&task_id).map(|set| set.iter().copied().collect::<Vec<_>>()).unwrap_or_default();

                if !current_membership.contains(&sprint_id) {
                    unchanged.push(task_id.clone());
                    continue;
                }

                let sprint = sprint_map.get_mut(&sprint_id).ok_or_else(|| format!("Sprint #{} not found.", sprint_id))?;
                if remove_task_from_sprint(&moves, sprint, &task_id) {
                    changed_sprints.insert(sprint_id);
                }

                let mut updated_membership: BTreeSet<u32> = current_membership.into_iter().collect();
                updated_membership.remove(&sprint_id);
                if updated_membership.is_empty() {
                    membership.remove(&task_id);
                } else {
                    membership.insert(task_id.clone(), updated_membership);
                }

                modified.push(task_id.clone());
            }
        }
    }

    for task_id in &modified {
        crate::utils::job_identity::check_sprints(&storage.root_path, task_id)?;
    }

    // Deterministic publish order for reproducible behavior under failure.
    let mut changed: Vec<u32> = changed_sprints.iter().copied().collect();
    changed.sort_unstable();
    for sprint_id in changed {
        if let Some(sprint) = sprint_map.get(&sprint_id) {
            SprintService::stage_update(&mut txn, &storage.root_path, sprint_id, sprint.clone())?;
        }
    }
    txn.commit()?;
    fire_sprint_changed(storage, &modified, &previous_orders);

    // Write back the durable post-commit state (canonicalized, fresh stamps).
    *records = SprintService::list(storage)?;

    Ok(SprintAssignmentOutcome {
        action,
        sprint_id,
        sprint_label: target_sprint_label,
        sprint_display_name: target_sprint_display_name,
        modified,
        unchanged,
        replaced,
    })
}

/// Run the rules on each ticket whose sprints a saved change changed, as an
/// update of the ticket itself does (DEV-2147). Deleted and archived tickets
/// are skipped, as a rule can't change them; the force guard lets archived
/// ones through.
fn fire_sprint_changed(storage: &mut Storage, modified: &[String], previous_orders: &HashMap<String, BTreeMap<u32, u32>>) {
    if crate::hooks::task_events_paused() {
        return;
    }
    for task_id in modified {
        if ensure_task_assignable(storage, task_id).is_err() {
            continue;
        }
        let Ok(task) = TaskService::get(storage, task_id, None) else {
            continue;
        };
        let previous = task.clone().with_sprint_order(previous_orders.get(task_id).cloned().unwrap_or_default());
        let project = TaskId::parse(task_id).map(|id| id.project).unwrap_or_default();
        let config = TaskService::resolve_config_for_project(&storage.root_path, &project);
        crate::hooks::get().task_saved(storage, Some(&previous), &task, &config, false);
    }
}

fn build_membership_index(moves: &crate::storage::moves::MoveResolver, sprint_map: &BTreeMap<u32, Sprint>) -> HashMap<String, BTreeSet<u32>> {
    let mut map: HashMap<String, BTreeSet<u32>> = HashMap::new();
    for (sprint_id, sprint) in sprint_map.iter() {
        for entry in &sprint.tasks {
            let task_id = entry.id.trim();
            if task_id.is_empty() {
                continue;
            }
            // Canonical keys: legacy padded spellings, canonical ids and old
            // IDs of moved tasks (DEV-183) index the same member.
            let key = moves.current(task_id);
            map.entry(key).or_default().insert(*sprint_id);
        }
    }
    map
}

fn add_task_to_sprint(moves: &crate::storage::moves::MoveResolver, sprint: &mut Sprint, task_id: &str) -> bool {
    let normalized = task_id.trim();
    if normalized.is_empty() {
        return false;
    }
    // Canonical containment: a legacy padded spelling (TP-001) already in the
    // sprint means TP-1 is a member; never append a duplicate spelling.
    let already = sprint.tasks.iter().any(|entry| {
        let entry_id = entry.id.trim();
        match (crate::storage::TaskId::parse(entry_id), crate::storage::TaskId::parse(normalized)) {
            (Ok(entry), Ok(task)) => entry == task || moves.same(entry_id, normalized),
            _ => entry_id == normalized,
        }
    });
    if already {
        return false;
    }
    sprint.tasks.push(SprintTaskEntry { extra: Default::default(), id: normalized.to_string(), order: None });
    true
}

fn remove_task_from_sprint(moves: &crate::storage::moves::MoveResolver, sprint: &mut Sprint, task_id: &str) -> bool {
    let before = sprint.tasks.len();
    // Remove EVERY spelling of the member (TP-1 and TP-001 alike).
    sprint.tasks.retain(|entry| {
        let entry_id = entry.id.trim();
        match (crate::storage::TaskId::parse(entry_id), crate::storage::TaskId::parse(task_id.trim())) {
            (Ok(entry), Ok(task)) => entry != task && !moves.same(entry_id, task_id.trim()),
            _ => entry_id != task_id.trim(),
        }
    });
    before != sprint.tasks.len()
}

#[derive(Debug, Clone)]
pub struct SprintBacklogOptions {
    /// Which tasks to consider: the shared task query (DEV-236).
    pub query: crate::services::task_list::TaskQuery,
    /// Keep the manual backlog order (no explicit sort was asked for).
    pub manual_order: bool,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SprintBacklogEntry {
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

#[derive(Debug, Clone)]
pub struct SprintBacklogResult {
    pub entries: Vec<SprintBacklogEntry>,
    pub truncated: bool,
}

pub fn fetch_backlog(storage: &Storage, options: &SprintBacklogOptions) -> LoTaRResult<SprintBacklogResult> {
    Ok(SprintBacklogResult::first(backlog_tasks(storage, &options.query, options.manual_order)?, options.limit))
}

/// The tasks a query selects that are in no sprint, in the query's order or the manual one.
pub fn backlog_tasks(storage: &Storage, query: &crate::services::task_list::TaskQuery, manual_order: bool) -> LoTaRResult<Vec<(String, ListedTask)>> {
    let mut tasks = crate::services::task_list::run_shared_among(storage, query, Timestamp::now(), |task| task.sprints.is_empty());
    if manual_order {
        let order = crate::services::task_order::backlog_order_for_ids(storage, tasks.iter().map(|(id, _)| id.clone()))?;
        let positions: HashMap<_, _> = order.into_iter().enumerate().map(|(index, id)| (id, index)).collect();
        tasks.sort_by_key(|(id, _)| positions.get(id).copied().unwrap_or(usize::MAX));
    }
    Ok(tasks)
}

impl SprintBacklogResult {
    /// The first `limit` of `tasks`; all of them with a limit of 0.
    pub fn first(mut tasks: Vec<(String, ListedTask)>, limit: usize) -> Self {
        let truncated = limit > 0 && tasks.len() > limit;
        if truncated {
            tasks.truncate(limit);
        }
        let entries = tasks
            .into_iter()
            .map(|(id, task)| SprintBacklogEntry {
                id,
                title: task.title().to_string(),
                status: task.status().to_string(),
                priority: task.priority().to_string(),
                assignee: task.assignee().map(str::to_string),
                due_date: task.due_date().map(str::to_string),
                tags: task.tags().to_vec(),
            })
            .collect();
        Self { entries, truncated }
    }
}

/// How a user names one sprint: its number, `#N`, or a keyword that counts
/// from the active sprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SprintReference {
    Id(u32),
    Active,
    Next,
    Previous,
}

impl std::str::FromStr for SprintReference {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let trimmed = raw.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "active" => Ok(Self::Active),
            "next" => Ok(Self::Next),
            "previous" | "prev" => Ok(Self::Previous),
            _ => trimmed
                .strip_prefix('#')
                .unwrap_or(trimmed)
                .parse()
                .map(Self::Id)
                .map_err(|_| format!("Invalid sprint reference '{raw}'. Expected a number, #N, or a keyword (active, next, previous).")),
        }
    }
}

impl SprintReference {
    /// The sprint number this names. A keyword that matches no sprint is an
    /// error; a number is returned as given, whether or not it exists.
    pub fn resolve(self, records: &[SprintRecord]) -> LoTaRResult<u32> {
        let keyword = match self {
            Self::Id(id) => return Ok(id),
            Self::Active => "active",
            Self::Next => "next",
            Self::Previous => "previous",
        };
        let base =
            single_active_sprint(records).map_err(|reason| format!("{reason} '{keyword}' needs exactly one active sprint; pass a sprint number instead."))?;
        let ids = records.iter().map(|record| record.id);
        match self {
            Self::Next => ids.filter(|id| *id > base).min().ok_or_else(|| format!("Sprint #{base} is already the latest sprint.").into()),
            Self::Previous => ids.filter(|id| *id < base).max().ok_or_else(|| format!("Sprint #{base} is the earliest sprint.").into()),
            _ => Ok(base),
        }
    }
}

/// The existing sprint `reference` names; without one, the active sprint.
pub fn resolve_sprint_id(records: &[SprintRecord], reference: Option<&str>) -> LoTaRResult<u32> {
    if records.is_empty() {
        return Err("No sprints found.".into());
    }
    let Some(token) = reference.filter(|token| !token.trim().is_empty()) else {
        return resolve_default_sprint(records);
    };
    let id = token.parse::<SprintReference>()?.resolve(records)?;
    if !records.iter().any(|record| record.id == id) {
        return Err(format!("Sprint #{id} not found.").into());
    }
    Ok(id)
}

/// IDs of sprints currently active or overdue, in record order.
pub fn active_sprint_ids(records: &[SprintRecord]) -> Vec<u32> {
    let now = Timestamp::now();
    records.iter().filter(|record| sprint_status::derive_status(&record.sprint, now).state.is_active_or_overdue()).map(|record| record.id).collect()
}

/// The one active sprint, or why there is no such one.
fn single_active_sprint(records: &[SprintRecord]) -> Result<u32, &'static str> {
    match active_sprint_ids(records).as_slice() {
        [] => Err("No active sprint found."),
        [id] => Ok(*id),
        _ => Err("Multiple active sprints detected."),
    }
}

fn resolve_default_sprint(records: &[SprintRecord]) -> LoTaRResult<u32> {
    single_active_sprint(records).map_err(|reason| format!("{reason} Pass the sprint with --sprint <id> (REST and MCP: sprint).").into())
}

fn is_closed(record: &SprintRecord) -> bool {
    matches!(sprint_status::derive_status(&record.sprint, Timestamp::now()).state, SprintLifecycleState::Complete)
}

pub fn ensure_sprint_is_open(record: &SprintRecord) -> LoTaRResult<()> {
    if is_closed(record) {
        return Err(format!(
            "Sprint #{} ({}) is closed. Pass --allow-closed (REST and MCP: allow_closed) to override.",
            record.id,
            sprint_display_name(record)
        )
        .into());
    }
    Ok(())
}

pub fn sprint_display_name(record: &SprintRecord) -> String {
    record.sprint.plan.as_ref().and_then(|plan| plan.label.clone()).unwrap_or_else(|| format!("Sprint {}", record.id))
}

pub fn resolve_task_identifier(storage: &Storage, raw: &str) -> LoTaRResult<String> {
    let token = raw.trim();
    if token.is_empty() {
        return Err("Task identifier cannot be empty.".into());
    }

    let token = if is_bare_number(token) {
        let config = ConfigManager::new_manager_with_tasks_dir_readonly(&storage.root_path).map_err(|e| format!("Failed to load config: {e}"))?;
        resolve_number(&storage.root_path, token, NumberScope::Prefer(&config.default_project_or_detected(&storage.root_path)))?
    } else {
        // An old ID of a moved task assigns the task it became (DEV-183).
        crate::storage::moves::current_id(&storage.root_path, token)
    };
    // Canonicalize at this mutation boundary: padded spellings (TP-001) enter
    // assignment flows as TP-1 so memberships are persisted and compared
    // under one identity.
    let id = TaskId::parse(&token).map_err(|err| format!("Task identifier '{token}' is invalid: {err}"))?;
    let project = id.project.clone();
    let id = id.canonical();
    match storage.resolve_task_location(&id) {
        Err(error @ TaskLookupError::Ambiguous { .. }) => Err(error.to_string().into()),
        _ if storage.get(&id, &project).is_some() => Ok(id),
        _ => Err(format!("Task {id} not found.").into()),
    }
}

/// Whether a leading positional token, followed by task tokens or a
/// selection, names the sprint: a keyword, `#N` always, or a bare `N` when sprint #N exists. A
/// sprint wins over a task with the same number (DEV-1221).
pub fn likely_sprint_reference(records: &[SprintRecord], token: &str) -> bool {
    let trimmed = token.trim();
    let lowered = trimmed.to_ascii_lowercase();
    if matches!(lowered.as_str(), "next" | "previous" | "prev" | "active") {
        return true;
    }
    if trimmed.strip_prefix('#').is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())) {
        return true;
    }
    trimmed.parse::<u32>().is_ok_and(|id| records.iter().any(|record| record.id == id))
}
