//! The tickets a job filed itself, which it may still correct (DEV-2598):
//! a folder per job with one file per ticket, holding a fingerprint of the
//! ticket as the job last wrote it. A ticket that no longer matches was
//! changed by someone else. Comments, links and the effort don't count: an
//! estimate approves nothing, and a rule may set it right after the filing
//! (DEV-2607). What can't be read or written here is refused later, never
//! allowed.

use super::{Caller, JobCaller};
use crate::storage::identity::TaskId;
use crate::storage::task::{Task, parse_task_yaml_tolerant};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum State {
    NotFiled,
    Changed,
    Started,
    Unchanged,
}

/// A change the limits allowed, until its file is written.
struct Expected {
    id: String,
    job: String,
    file: PathBuf,
    fingerprint: String,
}

thread_local! {
    static EXPECTED: RefCell<Vec<Expected>> = const { RefCell::new(Vec::new()) };
}

fn canonical(id: &str) -> String {
    TaskId::parse(id).map_or_else(|_| id.trim().to_string(), |parsed| parsed.canonical())
}

/// The ticket's file in the job's folder.
fn file(folder: &Path, root: &Path, id: &str) -> PathBuf {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let key = blake3::hash(format!("{}\n{}", root.display(), canonical(id).to_lowercase()).as_bytes()).to_hex();
    folder.join(&key[..32])
}

fn started(file: &Path) -> PathBuf {
    file.with_extension("started")
}

/// What the ticket says, as its file gives it back: without its comments,
/// links, sprints and effort and their history.
fn fingerprint(task: &Task) -> Option<String> {
    let mut task = parse_task_yaml_tolerant(&serde_yaml_ng::to_string(task).ok()?)?;
    task.comments.clear();
    task.relationships = Default::default();
    task.sprints = Default::default();
    task.effort = None;
    task.modified = String::new();
    task.archived = false;
    for entry in &mut task.history {
        entry.changes.retain(|change| !matches!(change.field.as_str(), "relationships" | "effort") && !change.field.starts_with("comment"));
    }
    task.history.retain(|entry| !entry.changes.is_empty());
    Some(blake3::hash(serde_yaml_ng::to_string(&task).ok()?.as_bytes()).to_hex().to_string())
}

/// The caller files `task` as `id`.
pub fn record_filed(root: &Path, id: &str, task: &Task) {
    let Some(folder) = super::job().filter(|job| !job.ended).and_then(|job| job.filed.clone()) else { return };
    if let Some(fingerprint) = fingerprint(task)
        && std::fs::create_dir_all(&folder).is_ok()
    {
        let _ = crate::storage::safety::atomic_write_file(&file(&folder, root, id), &fingerprint);
    }
}

/// A job started on `id`, which the job of `folder` may have filed.
pub fn mark_started(folder: &Path, root: &Path, id: &str) -> std::io::Result<()> {
    let file = file(folder, root, id);
    if file.exists() { std::fs::write(started(&file), "") } else { Ok(()) }
}

pub(super) fn state(job: &JobCaller, root: &Path, id: &str, now: &Task) -> State {
    let Some(file) = job.filed.as_ref().map(|folder| file(folder, root, id)) else { return State::NotFiled };
    let Ok(stored) = std::fs::read_to_string(&file) else { return State::NotFiled };
    if started(&file).exists() {
        State::Started
    } else if fingerprint(now).is_some_and(|now| now == stored.trim()) {
        State::Unchanged
    } else {
        State::Changed
    }
}

/// The job is about to write `after` to a ticket it filed.
pub(super) fn expect(job: &JobCaller, root: &Path, id: &str, after: &Task) {
    if let (Some(folder), Some(fingerprint)) = (job.filed.as_ref(), fingerprint(after)) {
        let expected = Expected { id: canonical(id), job: job.job.clone(), file: file(folder, root, id), fingerprint };
        EXPECTED.with(|all| all.borrow_mut().push(expected));
    }
}

/// Drop what an earlier change of `id`, never written, left.
pub(super) fn forget(id: &str) {
    take(id);
}

fn take(id: &str) -> Option<Expected> {
    let id = canonical(id);
    EXPECTED.with(|all| {
        let mut all = all.borrow_mut();
        let at = all.iter().position(|expected| expected.id == id)?;
        Some(all.swap_remove(at))
    })
}

/// The file of `id` was written.
pub(crate) fn written(id: &str) {
    if EXPECTED.with(|all| all.borrow().is_empty()) {
        return;
    }
    let same_job = |expected: &Expected| super::CALLER.with(|caller| matches!(caller.borrow().as_ref(), Some(Caller::Job(job)) if job.job == expected.job));
    // A ticket of the job whose folder is gone stays refused.
    if let Some(expected) = take(id).filter(same_job) {
        let _ = crate::storage::safety::atomic_write_file(&expected.file, &expected.fingerprint);
    }
}
