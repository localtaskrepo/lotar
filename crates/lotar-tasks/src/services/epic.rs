//! Epics (DEV-1061): a parent's children with their status, how many are
//! finished, and closing an Epic when its last child finishes.
//!
//! A parent's children are the IDs in its `children` list plus every task
//! whose `parent` names it, so both sides count when reciprocal links are
//! off. A child is finished in a done state of its own project or in one of
//! its `issue.wont_do_states` (DEV-1856).
//!
//! The `children` list may name a ticket in another repo as `repo:ID`
//! (DEV-1063). It is read from that repo now; one that cannot be read
//! counts as open, so an unavailable repo never closes an epic. Tasks in
//! other repos whose `parent` names this one are not looked for: the epic
//! lists them. Such a child finishing tells this repo nothing, so
//! `lotar automation run` closes the epics whose children are all finished
//! ([`close_if_all_finished`]).

use crate::api_types::{ChildProgressDTO, ChildStatusDTO, TaskDTO, TaskUpdate};
use crate::config::types::ResolvedConfig;
use crate::services::task_service::{CommentContext, TaskService, TaskUpdateContext};
use crate::storage::TaskId;
use crate::storage::manager::Storage;
use crate::storage::task_index::TaskSummary;
use crate::storage::task_row::TaskRow;
use std::collections::HashMap;
use std::path::PathBuf;

/// Whether `status` finishes a child in a project with this config: one of
/// its done states, or of its `issue.wont_do_states`.
fn finishes(config: &ResolvedConfig, status: &str) -> bool {
    crate::services::completion::effective_done_statuses(config).contains(&crate::types::status_key(status)) || config.is_wont_do_state(status)
}

/// Whether a task counts as finished for its parent: done in its project,
/// or won't do.
pub fn is_finished(storage: &Storage, task: &TaskDTO) -> bool {
    task.task_state.as_ref().is_some_and(|state| state.is_done)
        || TaskId::parse(&task.id)
            .is_ok_and(|id| TaskService::resolve_config_for_project(&storage.root_path, &id.project).is_wont_do_state(task.status.as_str()))
}

/// Whether the task is of the Epic type, the one that closes by itself.
pub fn is_epic(task: &TaskDTO) -> bool {
    task.task_type.as_str().eq_ignore_ascii_case("epic")
}

/// Project configurations by (tasks root, prefix), read once per call.
#[derive(Default)]
pub struct ConfigCache(HashMap<(PathBuf, String), ResolvedConfig>);

impl ConfigCache {
    fn get(&mut self, root: PathBuf, project: &str) -> &ResolvedConfig {
        self.0.entry((root, project.to_string())).or_insert_with_key(|(root, _)| TaskService::resolve_config_for_project(root, project))
    }
}

/// The child `raw` names: its current ID, title and status, or `None` when
/// it is missing, deleted or unreadable.
///
/// A child is read from `listed` when the scan found it there, so listing
/// epics does not walk the project folders again per child (DEV-1125).
fn child_status(storage: &Storage, raw: &str, listed: &Listing, configs: &mut ConfigCache) -> Option<ChildStatusDTO> {
    if let Some(reference) = crate::services::external_tasks::canonical(raw) {
        return Some(external_child(&storage.root_path, &reference));
    }
    let id = crate::storage::moves::follow(&storage.root_path, raw).ok()?.unwrap_or_else(|| raw.to_string());
    let parsed = TaskId::parse(&id).ok()?;
    let (summary, root) = match listed.get(&parsed.canonical()) {
        Some(Some((summary, root))) => (summary.clone(), root.clone()),
        _ => {
            let task = storage.get(&id, &parsed.project)?;
            let root = storage.resolve_task_location(&id).map(|location| location.root.clone()).unwrap_or_else(|_| storage.root_path.clone());
            (TaskSummary::of(&TaskRow::of(&task, root.as_path().into())), root)
        }
    };
    if summary.deleted_at.is_some() || summary.moved_to.is_some() {
        return None;
    }
    let config = configs.get(root, &parsed.project);
    let done = finishes(config, summary.status.as_str());
    let configured_status = crate::services::completion::configured_status(config, &summary.status);
    Some(ChildStatusDTO { id: parsed.canonical(), title: summary.title, status: summary.status, configured_status, done, url: None, unresolved: None })
}

/// A child in another repo, as that repo has it now: finished in a done
/// state of its project there or in a won't-do state. Unresolved, it is
/// listed and open, with the reason.
fn external_child(local_root: &std::path::Path, reference: &str) -> ChildStatusDTO {
    match crate::services::external_tasks::resolve(local_root, reference) {
        Ok(task) => ChildStatusDTO {
            done: task.done || task.wont_do,
            id: task.reference,
            title: task.title,
            status: task.status.into(),
            configured_status: task.configured_status,
            url: task.url,
            unresolved: None,
        },
        Err(reason) => ChildStatusDTO {
            id: reference.to_string(),
            title: String::new(),
            status: String::new().into(),
            configured_status: None,
            done: false,
            url: None,
            unresolved: Some(reason),
        },
    }
}

/// The scanned tasks by canonical ID, with the tasks root each was read
/// from; `None` for an ID found in more than one workspace root, which the
/// child lookup then resolves (and reports) as before. A number stored twice
/// in one project is listed once by the scan (`layout::unique_numbers`, first
/// path wins), so the child counts as `lotar list` shows it, though
/// `lotar show` refuses its ID (DEV-1127).
type Listing = HashMap<String, Option<(TaskSummary, PathBuf)>>;

/// Tasks by the parent their own `parent` names (its current, canonical
/// ID), and every task the scan read, in one scan. It reads the persistent
/// task index, so only files changed since the last scan are parsed
/// (DEV-1332).
fn scan(storage: &Storage) -> (HashMap<String, Vec<String>>, Listing) {
    let mut index: HashMap<String, Vec<String>> = HashMap::new();
    let mut listed = Listing::new();
    let moves = crate::storage::moves::MoveResolver::new(&storage.root_path);
    for (id, task, root) in storage.summaries_located() {
        let parent = task.parent.as_deref().filter(|_| task.moved_to.is_none()).map(|parent| moves.current(parent));
        if let Some(parsed) = parent.and_then(|parent| TaskId::parse(&parent).ok()) {
            index.entry(parsed.canonical()).or_default().push(id.clone());
        }
        let key = TaskId::parse(&id).map(|parsed| parsed.canonical()).unwrap_or(id);
        listed.entry(key).and_modify(|entry| *entry = None).or_insert(Some((task, root)));
    }
    (index, listed)
}

/// The children `children` names, and how many are finished; `None` without
/// (readable) children.
fn child_progress<'a>(
    storage: &Storage,
    children: impl IntoIterator<Item = &'a str>,
    scanned: &Listing,
    configs: &mut ConfigCache,
) -> Option<ChildProgressDTO> {
    let mut seen: Vec<String> = Vec::new();
    let mut listed = Vec::new();
    for raw in children {
        let Some(child) = child_status(storage, raw, scanned, configs) else {
            continue;
        };
        if seen.contains(&child.id) {
            continue;
        }
        seen.push(child.id.clone());
        listed.push(child);
    }
    if listed.is_empty() {
        return None;
    }
    Some(ChildProgressDTO { done: listed.iter().filter(|child| child.done).count(), total: listed.len(), children: listed })
}

/// Set `child_progress` on each task that has children: in its `children`
/// list or naming it as their `parent`.
pub fn attach_progress<'a>(storage: &Storage, tasks: impl IntoIterator<Item = &'a mut TaskDTO>) {
    let items: Vec<ProgressItem> = tasks.into_iter().map(|task| (task.id.as_str(), task.relationships.children.as_slice(), &mut task.child_progress)).collect();
    if !items.is_empty() {
        attach_scanned_progress(storage, &scan(storage), items);
    }
}

/// Show each list row's links to moved tasks under their current IDs, as a
/// single read does (DEV-2012), and set `child_progress` on each row that has
/// children. After pagination, so non-page tasks need neither a [`TaskDTO`]
/// nor a lookup (DEV-1391). One scan serves both: only a linked ID it
/// doesn't list (moved, archived, deleted, unknown) is read, once.
pub fn complete_rows<'a>(storage: &Storage, rows: impl IntoIterator<Item = &'a mut crate::api_types::TaskListRow>) {
    let mut rows: Vec<_> = rows.into_iter().collect();
    if rows.is_empty() {
        return;
    }
    let scanned = scan(storage);
    // Another workspace root may hold a task under a number moved away here.
    let primary = storage.root_path.canonicalize().unwrap_or_else(|_| storage.root_path.clone());
    let here = |entry: &Option<(TaskSummary, PathBuf)>| entry.as_ref().is_some_and(|(task, root)| task.moved_to.is_none() && *root == primary);
    let live = scanned.1.iter().filter(|(_, entry)| here(entry)).map(|(id, _)| id.clone());
    crate::storage::moves::current_relationships_in_list(&storage.root_path, live, rows.iter_mut().map(|row| &mut row.relationships));
    let items = rows.into_iter().map(|row| (row.id.as_str(), row.relationships.children.as_slice(), &mut row.child_progress)).collect();
    attach_scanned_progress(storage, &scanned, items);
}

/// A task's ID, its declared children and where its progress goes.
type ProgressItem<'a> = (&'a str, &'a [String], &'a mut Option<ChildProgressDTO>);

fn attach_scanned_progress(storage: &Storage, (named_parent, listed): &(HashMap<String, Vec<String>>, Listing), items: Vec<ProgressItem>) {
    let mut configs = ConfigCache::default();
    for (own_id, declared_children, slot) in items {
        let by_parent = named_parent.get(own_id).map(Vec::as_slice).unwrap_or_default();
        if declared_children.is_empty() && by_parent.is_empty() {
            continue;
        }
        let children = declared_children.iter().chain(by_parent).map(String::as_str).filter(|child| !crate::storage::identity::aliases_match(child, own_id));
        *slot = child_progress(storage, children, listed, &mut configs);
    }
}

/// After `task` changed from `previous`: when it just finished, close each
/// Epic it belongs to whose children are now all finished, with a comment
/// naming them. A close that fails is reported and leaves the epic as it
/// was; the child's change stays.
pub fn close_finished_parents(storage: &mut Storage, previous: &TaskDTO, task: &TaskDTO) {
    if task.deleted_at.is_some() || previous.status == task.status || is_finished(storage, previous) || !is_finished(storage, task) {
        return;
    }
    for parent_id in parents_of(storage, task) {
        if let Err(message) = close_if_all_finished(storage, &parent_id) {
            report_failure(&storage.root_path, &parent_id, &message);
        }
    }
}

/// The tasks `task` is a child of: its `parent` and every task listing it in
/// `children` (both, since reciprocal links may be off), read from the
/// task index (DEV-1332).
fn parents_of(storage: &Storage, task: &TaskDTO) -> Vec<String> {
    // A parent in another repo is never written from here (DEV-1063).
    let mut parents: Vec<String> =
        task.relationships.parent.iter().filter(|parent| crate::services::external_tasks::parse(parent).is_none()).cloned().collect();
    for (id, candidate, _) in storage.summaries_located() {
        let lists_it = candidate.moved_to.is_none() && candidate.children.iter().any(|child| crate::storage::identity::aliases_match(child, &task.id));
        if lists_it && !parents.iter().any(|known| crate::storage::identity::aliases_match(known, &id)) {
            parents.push(id);
        }
    }
    parents
}

/// Close the open Epic `parent_id` when every child, in this repo or
/// another, is finished, with a comment naming them (DEV-1063): what
/// `lotar automation run` does for the children in other repos, which
/// never tell this repo they finished. `Ok(true)` when it closed it; an
/// `Err` leaves it as it was.
pub fn close_if_all_finished(storage: &mut Storage, parent_id: &str) -> Result<bool, String> {
    let Ok(parent) = TaskService::get(storage, parent_id, None) else {
        // A parent that no longer exists has nothing to close.
        return Ok(false);
    };
    if !is_epic(&parent) || is_finished(storage, &parent) {
        return Ok(false);
    }
    let Some(progress) = parent.child_progress.as_ref().filter(|progress| progress.done == progress.total) else {
        return Ok(false);
    };
    let project = TaskId::parse(&parent.id).map(|parsed| parsed.project).unwrap_or_default();
    let config = TaskService::resolve_config_for_project(&storage.root_path, &project);
    let done_values = crate::services::completion::effective_done_status_values(&config);
    let Some(done) = done_values.iter().find(|status| status.eq_ignore_ascii_case("done")).or_else(|| done_values.first()).cloned() else {
        return Err(format!("{} has no done state to close it with", parent.id));
    };
    let named: Vec<String> = progress.children.iter().map(|child| format!("{} ({})", child.id, child.status)).collect();
    let context = TaskUpdateContext {
        question_answer: None,
        expected_modified: None,
        edit: None,
        run_automation: true,
        bypass_work_lease: true,
        enforce_review_owner: false,
        emit_api_event: true,
        keep_assignee: false,
        any_person: true,
        any_tag: true,
        no_actor: true,
    };
    // The epic keeps its assignee: naming it in the patch stops the
    // first-status-change auto-assign from handing it to whoever closed
    // the last child.
    let patch = TaskUpdate { status: Some(done.clone()), assignee: Some(parent.assignee.clone().unwrap_or_default()), ..TaskUpdate::default() };
    TaskService::update_with_context(storage, &parent.id, patch, context)
        .map_err(|err| format!("Could not set {} to {done} although all its children are finished: {err}", parent.id))?;
    let comment = format!("All children are finished, so this epic is {done}: {}.", named.join(", "));
    TaskService::add_comment_with_context(storage, &parent.id, &comment, CommentContext::automation())
        .map_err(|err| format!("{} is {done}, but its comment could not be written: {err}", parent.id))?;
    Ok(true)
}

fn report_failure(tasks_dir: &std::path::Path, ticket: &str, message: &str) {
    eprintln!("[lotar][warn] {ticket}: {message}");
    crate::api_events::emit_failure(
        tasks_dir,
        &crate::api_events::ApiEvent { kind: "automation_failed".into(), data: serde_json::json!({"id": ticket, "rule": "epic-close", "message": message}) },
    );
}
