//! Canonical relationship graph and bounded, transactional relationship edits.
//!
//! Advisory locks coordinate participating LoTaR writers, not external editors.
//! Read snapshots initialize only advisory-lock infrastructure, never task or
//! configuration data and never journal recovery. Pending recovery or an
//! unavailable coherent inventory is an error, never a clean check.
//! Standalone snapshots retry writer contention for at most 500 ms, releasing
//! every partial lock set before sleeping. External context under a local writer
//! is fail-fast to avoid circular waits between workspace mutations.
use crate::api_types::*;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::storage::TaskId;
use crate::storage::manager::Storage;
use crate::storage::task::Task;
use crate::storage::task_row::TaskRow;
use crate::storage::transaction::MultiFileTransaction;
use crate::types::{TaskChangeLogEntry, TaskRelationships};
use crate::utils::time;
use fs2::FileExt;
use jiff::Timestamp;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

mod cache;
mod check;
mod folders;
mod graph;
mod inventory;
mod locks;
mod mentions;
mod mutate;
mod repair;

pub(crate) use cache::*;
pub use check::*;
use folders::*;
pub use graph::*;
use inventory::*;
pub use locks::*;
pub use mentions::*;
pub use mutate::*;
pub use repair::*;

type Edge = (String, String, RelationshipKind);

pub(crate) fn begin_create(root: &Path, project: &str, links: &TaskRelationships) -> LoTaRResult<MultiFileTransaction> {
    if links.is_empty() {
        MultiFileTransaction::begin(root, &[project.to_string()])
    } else if links.extra.is_empty() && field_values(links).iter().all(|(field, values)| *field == "related" || values.is_empty()) {
        begin_related(root, project, &links.related.iter().map(String::as_str))
    } else {
        MultiFileTransaction::begin_all(root, &[project.to_string()])
    }
}

fn begin_related<'a>(root: &Path, project: &str, ids: &(impl Iterator<Item = &'a str> + Clone)) -> LoTaRResult<MultiFileTransaction> {
    MultiFileTransaction::begin_selecting_projects(root, &[project.to_string()], |projects| {
        let mut selected = Vec::new();
        for raw in ids.clone() {
            // Moves take the coordinator too, so a chain followed here stays
            // put. Only the task it ends at is written; a missing task is not.
            let target = match crate::storage::moves::follow(root, raw) {
                Ok(Some(target)) => target,
                Ok(None) => raw.to_string(),
                Err(_) => return projects.to_vec(),
            };
            let Ok(id) = TaskId::parse(&target) else { continue };
            if projects.contains(&id.project) && id.locate(root).iter().any(|location| fs::symlink_metadata(&location.file).is_ok_and(|m| m.is_file())) {
                selected.push(id.project);
            }
        }
        selected
    })
}

#[derive(Clone)]
struct Record {
    root: PathBuf,
    path: PathBuf,
    task: Option<Arc<TaskRow>>,
}

/// What a relationship change writes to one task.
struct Edit {
    relationships: TaskRelationships,
    /// The task's history compacted, when a repair changes it.
    history: Option<Vec<TaskChangeLogEntry>>,
}

type Edits = BTreeMap<String, Edit>;

/// Parsed task files by path and content hash. A scan under the storage
/// locks reuses what was parsed without them and only reads and hashes the
/// files, so writers wait milliseconds rather than seconds (DEV-815).
type Parsed = std::collections::HashMap<PathBuf, (blake3::Hash, Option<Arc<TaskRow>>)>;

/// An other repo's ticket (`repo:ID`) as resolved from a tasks root: found,
/// or why not.
type Resolved = BTreeMap<(PathBuf, String), Result<(), String>>;

fn invalid(message: impl Into<String>) -> LoTaRError {
    LoTaRError::ValidationError(message.into())
}

#[cfg(test)]
type Hook = Option<Box<dyn Fn()>>;

#[cfg(test)]
thread_local! {
    /// Runs at each slow step: parsing a task file, reading another repo's
    /// ticket. Tests pause it there to check the locks are free (DEV-815).
    static SLOW_STEP: RefCell<Hook> = const { RefCell::new(None) };
    /// Runs before each attempt of [`with_cache`].
    static BEFORE_ATTEMPT: RefCell<Hook> = const { RefCell::new(None) };
    /// Runs at each [`Inventory::scan`], which reads every task file.
    static INVENTORY_SCAN: RefCell<Hook> = const { RefCell::new(None) };
}

#[cfg(test)]
fn run_hook(hook: &'static std::thread::LocalKey<RefCell<Hook>>) {
    hook.with(|hook| {
        if let Some(hook) = hook.borrow().as_ref() {
            hook();
        }
    });
}

#[cfg(test)]
pub(crate) fn slow_step() {
    run_hook(&SLOW_STEP);
}

#[cfg(test)]
#[path = "../../../tests/common/dev15_relationship_cases.rs"]
mod dev15_relationship_cases;
