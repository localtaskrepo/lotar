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

type Edge = (String, String, RelationshipKind);

pub(crate) fn begin_create(root: &Path, project: &str, links: &TaskRelationships) -> LoTaRResult<MultiFileTransaction> {
    if links.is_empty() {
        MultiFileTransaction::begin(root, &[project.to_string()])
    } else if links.extra.is_empty() && field_values(links).iter().all(|(field, values)| *field == "related" || values.is_empty()) {
        begin_related(root, project, links.related.iter().map(String::as_str))
    } else {
        MultiFileTransaction::begin_all(root, &[project.to_string()])
    }
}

fn begin_related<'a>(root: &Path, project: &str, ids: impl IntoIterator<Item = &'a str>) -> LoTaRResult<MultiFileTransaction> {
    MultiFileTransaction::begin_selecting_projects(root, &[project.to_string()], |projects| {
        let mut selected = Vec::new();
        for raw in ids {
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
    task: Option<Arc<Task>>,
}

/// Parsed task files by path and content hash. A scan under the storage
/// locks reuses what was parsed without them and only reads and hashes the
/// files, so writers wait milliseconds rather than seconds (DEV-815).
type Parsed = std::collections::HashMap<PathBuf, (blake3::Hash, Option<Arc<Task>>)>;

/// An other repo's ticket (`repo:ID`) as resolved from a tasks root: found,
/// or why not.
type Resolved = BTreeMap<(PathBuf, String), Result<(), String>>;

/// What a relationship write needs that is slow to get: parsed task files,
/// other repos' tickets and the current IDs of moved tasks. Gathered
/// without the storage locks; a write
/// that finds it incomplete under them gives up its locks, fills it in and
/// tries again ([`with_cache`], DEV-815).
#[derive(Default)]
pub(crate) struct RelationshipCache {
    parsed: RefCell<Parsed>,
    resolved: RefCell<Resolved>,
    /// Task files a scan under the locks found changed since they were parsed.
    unparsed: RefCell<Vec<(PathBuf, Vec<u8>)>>,
    /// Tickets in other repos a write under the locks needed and had not resolved.
    unresolved: RefCell<BTreeSet<(PathBuf, String)>>,
    /// Task files a write reads whole under the locks ([`Self::task`]),
    /// parsed into the shared parse cache once they are released.
    files: RefCell<BTreeSet<PathBuf>>,
    /// The ID each reference means today, from its tasks root's move stubs,
    /// with the files that lookup read.
    moves: RefCell<BTreeMap<(PathBuf, String), (String, MoveTrace)>>,
    /// References a write under the locks needed the current ID of.
    unmoved: RefCell<BTreeSet<(PathBuf, String)>>,
    /// Cached moves this attempt used: [`Self::complete`] checks that their
    /// files still read the same under the locks.
    used: RefCell<BTreeSet<(PathBuf, String)>>,
    /// A used move whose files changed since it was looked up.
    stale: std::cell::Cell<bool>,
}

use crate::storage::moves::MoveTrace;

impl RelationshipCache {
    /// Every task file parsed, and the other repos' tickets `references` name
    /// resolved, before any lock is taken.
    pub(crate) fn warm(storage: &Storage, references: &TaskRelationships) -> Rc<Self> {
        let cache = Self::default();
        if let Ok(inventory) = Inventory::load(storage) {
            *cache.parsed.borrow_mut() = inventory.parsed;
        }
        let local_root = canonical_root(&storage.root_path);
        let mut unresolved = cache.unresolved.borrow_mut();
        for (_, values) in field_values(references) {
            unresolved.extend(values.into_iter().filter_map(|raw| crate::services::external_tasks::canonical(raw)).map(|r| (local_root.clone(), r)));
        }
        drop(unresolved);
        cache.fill();
        Rc::new(cache)
    }

    /// The cache for a task write that sets `relationships`: none needed
    /// when it sets none.
    pub(crate) fn for_change(storage: &Storage, relationships: &TaskRelationships) -> Rc<Self> {
        if relationships.is_empty() { Rc::default() } else { Self::warm(storage, relationships) }
    }

    /// Parse the task files, resolve the tickets and follow the moves the
    /// last attempt missed. `None` when it missed nothing; else whether a
    /// task file changed since the cache saw it. Runs without the storage
    /// locks.
    fn fill(&self) -> Option<bool> {
        let unparsed = std::mem::take(&mut *self.unparsed.borrow_mut());
        let unresolved = std::mem::take(&mut *self.unresolved.borrow_mut());
        let files = std::mem::take(&mut *self.files.borrow_mut());
        let unmoved = std::mem::take(&mut *self.unmoved.borrow_mut());
        let changed = !unparsed.is_empty() || !files.is_empty() || self.stale.take();
        if !changed && unresolved.is_empty() && unmoved.is_empty() {
            return None;
        }
        for file in files {
            #[cfg(test)]
            slow_step();
            crate::storage::search::StorageSearch::load_task_file(&file);
        }
        let mut moves = self.moves.borrow_mut();
        for (root, raw) in unmoved {
            #[cfg(test)]
            slow_step();
            let (current, trace) = crate::storage::moves::current_id_traced(&root, &raw);
            moves.insert((root, raw), (current, trace));
        }
        let mut parsed = self.parsed.borrow_mut();
        for (path, bytes) in unparsed {
            let task = parse_task(&path, &bytes);
            parsed.insert(path, (blake3::hash(&bytes), task));
        }
        let mut resolved = self.resolved.borrow_mut();
        for (root, reference) in unresolved {
            let found = crate::services::external_tasks::resolve(&root, &reference).map(|_| ());
            resolved.insert((root, reference), found);
        }
        Some(changed)
    }

    /// Look up, without the locks, what the last calls missed.
    pub(crate) fn prepare(&self) {
        self.fill();
    }

    /// Parse the task file `file` into the shared parse cache, before the
    /// locks, so [`Self::task`] finds it under them.
    pub(crate) fn preload_task(&self, file: &Path) {
        #[cfg(test)]
        slow_step();
        crate::storage::search::StorageSearch::load_task_file(file);
    }

    /// The task `id` of `project` under the locks, from a parse made
    /// before them; one whose file changed since makes the write try again.
    pub(crate) fn task(&self, storage: &Storage, id: &str, project: &str) -> LoTaRResult<Option<Task>> {
        storage.get_parsed(id, project).map_err(|file| {
            self.files.borrow_mut().insert(file);
            incomplete()
        })
    }

    /// The ID `raw` means today in `root` (DEV-183), as found before the
    /// locks. One not looked up yet reads as itself, canonicalized, and
    /// [`Self::complete`] then makes the write try again.
    pub(crate) fn current_id(&self, root: &Path, raw: &str) -> String {
        let key = (canonical_root(root), raw.to_string());
        if let Some((current, _)) = self.moves.borrow().get(&key) {
            let current = current.clone();
            self.used.borrow_mut().insert(key);
            return current;
        }
        self.unmoved.borrow_mut().insert(key);
        TaskId::parse(raw.trim()).map_or_else(|_| raw.trim().to_string(), |id| id.canonical())
    }

    /// An error that makes the write try again when [`Self::current_id`]
    /// missed a reference, or a move it answered from the cache no longer
    /// holds: a file its lookup read changed since (a new move stub, say).
    /// Under the locks only those files are read and hashed; a stale move is
    /// looked up again once they are released. Call it after the last
    /// [`Self::current_id`] of an attempt, before it decides or commits.
    pub(crate) fn complete(&self) -> LoTaRResult<()> {
        let used = std::mem::take(&mut *self.used.borrow_mut());
        let mut moves = self.moves.borrow_mut();
        for key in used {
            if moves.get(&key).is_some_and(|(_, trace)| !crate::storage::moves::trace_holds(&key.0, trace)) {
                moves.remove(&key);
                self.unmoved.borrow_mut().insert(key);
                self.stale.set(true);
            }
        }
        if self.unmoved.borrow().is_empty() { Ok(()) } else { Err(incomplete()) }
    }

    /// The ticket `reference` names in another repo, as resolved before the
    /// locks; one not resolved yet makes the write try again.
    fn resolve(&self, root: &Path, reference: &str) -> LoTaRResult<Result<(), String>> {
        let key = (canonical_root(root), reference.to_string());
        if let Some(found) = self.resolved.borrow().get(&key) {
            return Ok(found.clone());
        }
        self.unresolved.borrow_mut().insert(key);
        Err(incomplete())
    }
}

/// How often a relationship write gives up its locks because a task file
/// changed meanwhile. Missing tickets and moves are finite: each is looked
/// up once and stays in the cache, so they do not count.
const CACHE_ATTEMPTS: usize = 4;

/// Run a relationship write, `attempt`, which takes the storage locks and
/// reads only what `cache` holds under them. When it found something
/// missing, its locks are released by then: parse and resolve that, and try
/// again (DEV-815).
pub(crate) fn with_cache<T>(cache: &Rc<RelationshipCache>, mut attempt: impl FnMut(&Rc<RelationshipCache>) -> LoTaRResult<T>) -> LoTaRResult<T> {
    let mut changes = 0;
    loop {
        #[cfg(test)]
        run_hook(&BEFORE_ATTEMPT);
        cache.used.borrow_mut().clear();
        let result = attempt(cache);
        match cache.fill() {
            None => return result,
            Some(true) => {
                changes += 1;
                if changes == CACHE_ATTEMPTS {
                    return result;
                }
            }
            Some(false) => {}
        }
    }
}

fn incomplete() -> LoTaRError {
    invalid("Relationship snapshot unavailable: task files or tickets in other repos kept changing while the locks were taken; retry after the writers finish")
}

/// How other repos' tickets are looked up: directly, or, under the storage
/// locks, from what a [`RelationshipCache`] resolved before them.
#[derive(Clone, Copy)]
enum Resolver<'a> {
    Direct,
    Cached(&'a RelationshipCache),
}

impl Resolver<'_> {
    fn resolve(self, root: &Path, reference: &str) -> LoTaRResult<Result<(), String>> {
        match self {
            Self::Direct => Ok(crate::services::external_tasks::resolve(root, reference).map(|_| ())),
            Self::Cached(cache) => cache.resolve(root, reference),
        }
    }
}

/// The task in `bytes`, read from `path`, from the process's parse cache:
/// a server's graph requests share one parse of each file instead of each
/// parsing every file again (DEV-1387).
fn parse_task(path: &Path, bytes: &[u8]) -> Option<Arc<Task>> {
    #[cfg(test)]
    slow_step();
    crate::storage::search::StorageSearch::shared_task(path, bytes)
}

/// [`parse_task`] for each, on every core once there are many: parsed one
/// after another, the first dependency check of a manual automation run took
/// 0.4 s of its 1.4 s on 1100 tickets (DEV-1119).
fn parse_tasks(unparsed: &[(&Path, &[u8])]) -> Vec<Option<Arc<Task>>> {
    const PER_THREAD: usize = 64;
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get).min(unparsed.len().div_ceil(PER_THREAD));
    if threads <= 1 {
        return unparsed.iter().map(|(path, bytes)| parse_task(path, bytes)).collect();
    }
    std::thread::scope(|scope| {
        let workers: Vec<_> = unparsed
            .chunks(unparsed.len().div_ceil(threads))
            .map(|chunk| scope.spawn(move || chunk.iter().map(|(path, bytes)| parse_task(path, bytes)).collect::<Vec<_>>()))
            .collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    })
}

struct Inventory {
    records: BTreeMap<String, Vec<Record>>,
    /// Move stubs (DEV-183): old ID -> the ID its task moved to.
    moved: BTreeMap<String, String>,
    revision: String,
    local_root: PathBuf,
    sources: BTreeMap<PathBuf, Vec<String>>,
    parsed: Parsed,
}

struct ReadSnapshot {
    _locks: Vec<crate::storage::safety::StorageLock>,
    projects: BTreeMap<PathBuf, Vec<String>>,
}

impl ReadSnapshot {
    #[cfg(test)]
    fn load(&self, storage: &Storage) -> LoTaRResult<Inventory> {
        self.scan(storage)?.finish()
    }

    /// The task files as they are under the locks, read and hashed; parsed
    /// by [`Scan::finish`] once the locks are released.
    fn scan(&self, storage: &Storage) -> LoTaRResult<Scan> {
        let scan = Inventory::scan(storage, &Parsed::new())?;
        let inventory = &scan.inventory;
        if inventory.sources != self.projects {
            return Err(invalid(
                "Relationship snapshot unavailable: project inventory changed during inspection (loaded source manifest differs from locked manifest)",
            ));
        }
        let current_roots = roots(storage)?;
        if current_roots != self.projects.keys().cloned().collect::<Vec<_>>() {
            return Err(invalid("Relationship snapshot unavailable: workspace roots changed during inspection"));
        }
        for (root, projects) in &self.projects {
            if *projects != MultiFileTransaction::project_prefixes(root)? {
                return Err(invalid("Relationship snapshot unavailable: project inventory changed during inspection"));
            }
        }
        Ok(scan)
    }
}

pub(crate) struct ExternalSnapshot(ReadSnapshot, Rc<RelationshipCache>);

impl ExternalSnapshot {
    pub(crate) fn verify(&self, storage: &Storage) -> LoTaRResult<()> {
        let local = canonical_root(&storage.root_path);
        let current: Vec<_> = roots(storage)?.into_iter().filter(|root| *root != local).collect();
        if current != self.0.projects.keys().cloned().collect::<Vec<_>>() {
            return Err(invalid("Relationship snapshot unavailable: external roots changed after lock acquisition"));
        }
        for (root, projects) in &self.0.projects {
            if *projects != MultiFileTransaction::project_prefixes(root)? {
                return Err(invalid("Relationship snapshot unavailable: external project manifest changed after lock acquisition"));
            }
        }
        Ok(())
    }

    /// The inventory under the locks, from task files parsed before them.
    /// One changed since is not parsed here: the write gives up its locks
    /// and tries again ([`with_cache`]).
    fn load(&self, storage: &Storage) -> LoTaRResult<Inventory> {
        let scan = self.scan(storage)?;
        if !scan.unparsed.is_empty() {
            let mut unparsed = self.1.unparsed.borrow_mut();
            for (id, index, bytes) in scan.unparsed {
                unparsed.push((scan.inventory.records[&id][index].path.clone(), bytes));
            }
            return Err(incomplete());
        }
        scan.finish()
    }

    /// The task files as they are under the locks, read and hashed; those
    /// not in the cache are parsed by [`Scan::finish`].
    fn scan(&self, storage: &Storage) -> LoTaRResult<Scan> {
        self.verify(storage)?;
        let scan = Inventory::scan(storage, &self.1.parsed.borrow())?;
        let inventory = &scan.inventory;
        let external: BTreeMap<_, _> =
            inventory.sources.iter().filter(|(root, _)| **root != inventory.local_root).map(|(root, projects)| (root.clone(), projects.clone())).collect();
        if external != self.0.projects {
            return Err(invalid("Relationship snapshot unavailable: loaded external sources differ from locked manifest"));
        }
        self.verify(storage)?;
        Ok(scan)
    }

    fn resolver(&self) -> Resolver<'_> {
        Resolver::Cached(&self.1)
    }
}

fn invalid(message: impl Into<String>) -> LoTaRError {
    LoTaRError::ValidationError(message.into())
}

fn canonical_root(root: &Path) -> PathBuf {
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf())
}

fn roots(storage: &Storage) -> LoTaRResult<Vec<PathBuf>> {
    let selected_root = storage
        .root_path
        .canonicalize()
        .map_err(|error| invalid(format!("Relationship snapshot unavailable: cannot resolve tasks root {}: {error}", storage.root_path.display())))?;
    let mut roots = vec![selected_root.clone()];
    if !roots[0].is_dir() {
        return Err(invalid("Relationship tasks root is not a directory"));
    }
    if let Some(parent) = selected_root.parent() {
        for entry in fs::read_dir(parent)
            .map_err(|error| invalid(format!("Relationship snapshot unavailable: cannot enumerate workspace directory {}: {error}", parent.display())))?
        {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name.contains('@') || name.eq_ignore_ascii_case("sprints") {
                continue;
            }
            let ty = entry.file_type()?;
            let is_dir = if ty.is_symlink() {
                fs::metadata(entry.path())
                    .map_err(|error| {
                        invalid(format!("Relationship snapshot unavailable: cannot inspect workspace source {}: {error}", entry.path().display()))
                    })?
                    .is_dir()
            } else {
                ty.is_dir()
            };
            if is_dir {
                let candidate = entry.path().join(".tasks");
                match fs::metadata(&candidate) {
                    Ok(metadata) if metadata.is_dir() => roots.push(candidate.canonicalize()?),
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(invalid(format!("Relationship snapshot unavailable: cannot inspect tasks root {}: {e}", candidate.display()))),
                }
            }
        }
    }
    roots.sort();
    roots.dedup();
    Ok(roots)
}

/// Lock-file creation is synchronization infrastructure only. In particular,
/// this never delegates to transaction begin, which could recover task data.
fn read_lock(path: &Path, busy: &mut bool) -> LoTaRResult<crate::storage::safety::StorageLock> {
    let file = read_lock_with(path, busy, FileExt::try_lock_shared)?;
    Ok(crate::storage::safety::StorageLock::tracked(file, path.to_path_buf()))
}

fn read_lock_with(path: &Path, busy: &mut bool, acquire: impl FnOnce(&File) -> std::io::Result<()>) -> LoTaRResult<File> {
    if fs::symlink_metadata(path).is_ok_and(|metadata| !metadata.is_file()) {
        return Err(invalid(format!("Relationship snapshot refuses symlink or nonregular lock {}", path.display())));
    }
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Refuse a symlink/FIFO swapped in between inspection and open too.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file =
        options.open(path).map_err(|e| invalid(format!("Relationship snapshot unavailable: cannot open synchronization lock {}: {e}", path.display())))?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Relationship snapshot refuses nonregular lock"));
    }
    acquire(&file).map_err(|e| {
        *busy = e.kind() == std::io::ErrorKind::WouldBlock || e.raw_os_error().is_some_and(|code| Some(code) == fs2::lock_contended_error().raw_os_error());
        invalid(format!("Relationship snapshot unavailable: lock {} is busy or unsupported: {e}", path.display()))
    })?;
    Ok(file)
}

fn snapshot_locks(storage: &Storage) -> LoTaRResult<ReadSnapshot> {
    snapshot_locks_with_wait(storage, std::thread::sleep)
}

static LOCK_HOME: OnceLock<PathBuf> = OnceLock::new();

/// A hub (DEV-997) serves other folders read-only: from then on, missing
/// synchronization locks are created only in `root`, its own folder. Other
/// roots lock only the ones that exist and get no files from the server;
/// their first writer is not excluded. Without a hub every root gets them.
pub fn create_locks_only_in(root: &Path) {
    let _ = LOCK_HOME.set(canonical_root(root));
}

fn creates_locks_in(root: &Path) -> bool {
    LOCK_HOME.get().is_none_or(|home| home == root)
}

fn snapshot_locks_with_wait(storage: &Storage, mut wait: impl FnMut(Duration)) -> LoTaRResult<ReadSnapshot> {
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        let mut busy = false;
        // Re-discover roots and manifests on each attempt. An error drops the
        // entire partial set before retrying, including coordinator locks.
        match lock_roots(&roots(storage)?, &mut busy) {
            Err(_) if busy && Instant::now() < deadline => {
                wait(Duration::from_millis(10).min(deadline.saturating_duration_since(Instant::now())));
            }
            Err(error) if busy => {
                return Err(invalid(format!("{error}; still busy after the 500 ms snapshot wait budget; retry after the writer finishes")));
            }
            result => return result,
        }
    }
}

/// External roots are read-only context, but their assertions and identity
/// collisions must not change during local cycle validation and publication.
/// The task files under them are read from `cache` ([`with_cache`]).
pub(crate) fn external_locks(storage: &Storage, cache: &Rc<RelationshipCache>) -> LoTaRResult<ExternalSnapshot> {
    let local = canonical_root(&storage.root_path);
    let external: Vec<_> = roots(storage)?.into_iter().filter(|r| *r != local).collect();
    lock_roots(&external, &mut false).map(|snapshot| ExternalSnapshot(snapshot, Rc::clone(cache)))
}

fn lock_roots(roots: &[PathBuf], busy: &mut bool) -> LoTaRResult<ReadSnapshot> {
    let mut locks = Vec::new();
    let mut projects = BTreeMap::new();
    for root in roots {
        let coordinator_dir = root.join("@sprints");
        if fs::symlink_metadata(&coordinator_dir).is_ok_and(|metadata| metadata.is_symlink()) {
            return Err(invalid("Relationship snapshot refuses a symlink coordinator directory"));
        }
        let existing_only = !creates_locks_in(root);
        let coordinator = root.join("@sprints/.sprints.lock");
        if !(existing_only && !coordinator.try_exists()?) {
            fs::create_dir_all(&coordinator_dir).map_err(|error| {
                invalid(format!("Relationship snapshot unavailable: cannot initialize synchronization directory {}: {error}", coordinator_dir.display()))
            })?;
            locks.push(read_lock(&coordinator, busy)?);
        }
        if root.join(crate::storage::transaction::JOURNAL_FILE_NAME).try_exists()? {
            return Err(invalid(format!(
                "Relationship snapshot unavailable: pending transaction journal in {}; recovery must run through a mutation",
                root.display()
            )));
        }
    }
    for root in roots {
        let existing_only = !creates_locks_in(root);
        let prefixes = MultiFileTransaction::project_prefixes(root)?;
        for project in &prefixes {
            let lock = root.join(project).join(".task.lock");
            if !(existing_only && !lock.try_exists()?) {
                locks.push(read_lock(&lock, busy)?);
            }
        }
        projects.insert(root.clone(), prefixes);
    }
    Ok(ReadSnapshot { _locks: locks, projects })
}

/// An inventory whose task files are read and hashed but not all parsed:
/// [`Scan::finish`] parses the rest once the storage locks are released.
struct Scan {
    inventory: Inventory,
    /// Task files not in the cache: canonical ID, index in its records, bytes.
    unparsed: Vec<(String, usize, Vec<u8>)>,
}

impl Scan {
    fn finish(mut self) -> LoTaRResult<Inventory> {
        let paths: Vec<PathBuf> = self.unparsed.iter().map(|(id, index, _)| self.inventory.records[id][*index].path.clone()).collect();
        let files: Vec<(&Path, &[u8])> = paths.iter().map(PathBuf::as_path).zip(self.unparsed.iter().map(|(_, _, bytes)| bytes.as_slice())).collect();
        let tasks = parse_tasks(&files);
        drop(files);
        for ((id, index, bytes), task) in self.unparsed.into_iter().zip(tasks) {
            if let Some(record) = self.inventory.records.get_mut(&id).and_then(|records| records.get_mut(index)) {
                self.inventory.parsed.insert(record.path.clone(), (blake3::hash(&bytes), task.clone()));
                record.task = task;
            }
        }
        self.inventory.index()?;
        Ok(self.inventory)
    }
}

impl Inventory {
    fn load(storage: &Storage) -> LoTaRResult<Self> {
        Self::scan(storage, &Parsed::new())?.finish()
    }

    /// Read and hash every task file; parse none: those `reuse` holds with
    /// the same hash come from there, the others are left to [`Scan::finish`].
    fn scan(storage: &Storage, reuse: &Parsed) -> LoTaRResult<Scan> {
        #[cfg(test)]
        run_hook(&INVENTORY_SCAN);
        let mut parsed_files = Parsed::new();
        let mut unparsed = Vec::new();
        let mut records: BTreeMap<String, Vec<Record>> = BTreeMap::new();
        let mut hash = blake3::Hasher::new();
        let mut count = 0;
        let mut sources = BTreeMap::new();
        for root in roots(storage)? {
            hash.update(root.as_os_str().as_encoded_bytes());
            let mut paths = Vec::new();
            let projects = MultiFileTransaction::project_prefixes(&root)?;
            sources.insert(root.clone(), projects.clone());
            for project in projects {
                let directory = root.join(&project);
                let unavailable = |error: std::io::Error| {
                    invalid(format!("Relationship snapshot unavailable: cannot enumerate task directory {}: {error}", directory.display()))
                };
                fs::read_dir(&directory).map_err(unavailable)?;
                // Archived tasks included: links to them must still resolve (DEV-4).
                for file in crate::storage::layout::task_files(&directory, crate::storage::layout::ArchiveFilter::All) {
                    paths.push((project.clone(), file.path));
                }
                let config = crate::utils::paths::project_config_path(&root, &project);
                hash_file(&mut hash, &config)?;
            }
            hash_file(&mut hash, &crate::utils::paths::global_config_path(&root))?;
            paths.sort();
            for (project, path) in paths {
                count += 1;
                if count > 10_000 {
                    return Err(invalid("Relationship inventory exceeds 10000 files; snapshot unavailable"));
                }
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
                let raw = format!("{project}-{stem}");
                let Ok(parsed) = TaskId::parse(&raw) else {
                    // Configuration and other non-task YAML files are not task identities.
                    continue;
                };
                hash.update(path.as_os_str().as_encoded_bytes());
                let task = if fs::symlink_metadata(&path)
                    .map_err(|error| invalid(format!("Relationship snapshot unavailable: cannot inspect task source {}: {error}", path.display())))?
                    .is_symlink()
                {
                    hash.update(b"symlink");
                    None
                } else {
                    match fs::read(&path) {
                        Ok(bytes) => {
                            hash.update(&bytes);
                            let digest = blake3::hash(&bytes);
                            // The process's parse cache before a parse: each
                            // graph request held every file's text until it
                            // parsed it again (DEV-1387).
                            let known = reuse
                                .get(&path)
                                .filter(|(known, _)| *known == digest)
                                .map(|(_, task)| task.clone())
                                .or_else(|| crate::storage::search::StorageSearch::cached_shared_task(&path, digest).map(Some));
                            match known {
                                Some(task) => {
                                    parsed_files.insert(path.clone(), (digest, task.clone()));
                                    task
                                }
                                None => {
                                    let id = parsed.canonical();
                                    let index = records.get(&id).map_or(0, Vec::len);
                                    unparsed.push((id, index, bytes));
                                    None
                                }
                            }
                        }
                        Err(error) => {
                            hash.update(error.to_string().as_bytes());
                            None
                        }
                    }
                };
                records.entry(parsed.canonical()).or_default().push(Record { root: root.clone(), path, task });
            }
        }
        let inventory = Self {
            records,
            moved: BTreeMap::new(),
            revision: hash.finalize().to_hex().to_string(),
            local_root: canonical_root(&storage.root_path),
            sources,
            parsed: parsed_files,
        };
        Ok(Scan { inventory, unparsed })
    }

    /// Check the inventory's size and find its move stubs, once every task
    /// file is parsed.
    fn index(&mut self) -> LoTaRResult<()> {
        let assertion_count: usize = self
            .records
            .values()
            .flatten()
            .filter_map(|record| record.task.as_ref())
            .map(|task| {
                let rel = &task.relationships;
                rel.depends_on.len()
                    + rel.blocks.len()
                    + rel.children.len()
                    + rel.related.len()
                    + rel.fixes.len()
                    + usize::from(rel.parent.is_some())
                    + usize::from(rel.duplicate_of.is_some())
            })
            .sum();
        if assertion_count > 50_000 {
            return Err(invalid("Relationship inventory exceeds 50000 assertions; snapshot unavailable"));
        }
        self.moved = self
            .records
            .iter()
            .filter_map(|(id, list)| {
                let [record] = list.as_slice() else {
                    return None;
                };
                let target = record.task.as_ref()?.moved_to.as_deref()?;
                Some((id.clone(), TaskId::parse(target.trim()).ok()?.canonical()))
            })
            .collect();
        Ok(())
    }

    /// The current ID of a canonical ID: old IDs of moved tasks follow their
    /// stubs (DEV-183), so every relationship naming an old ID means the task
    /// it became. Loops and overlong chains stop where they are.
    fn current(&self, canonical: String) -> String {
        let mut id = canonical;
        for _ in 0..crate::storage::moves::MAX_MOVE_HOPS {
            match self.moved.get(&id) {
                Some(next) if next != &id => id = next.clone(),
                _ => break,
            }
        }
        id
    }

    fn unique(&self, id: &str) -> Option<&Record> {
        let parsed = TaskId::parse(id).ok()?;
        let records = self.records.get(&self.current(parsed.canonical()))?;
        (records.len() == 1).then(|| &records[0])
    }

    fn key(&self, raw: &str) -> String {
        match TaskId::parse(raw) {
            Ok(parsed) if self.unique(raw).is_some() => self.current(parsed.canonical()),
            _ => raw.to_string(),
        }
    }

    fn state(&self, id: &str) -> &'static str {
        let Ok(parsed) = TaskId::parse(id) else {
            return "missing";
        };
        match self.records.get(&self.current(parsed.canonical())) {
            None => "missing",
            Some(records) if records.len() != 1 => "ambiguous",
            Some(records) => match &records[0].task {
                None => "unreadable",
                Some(task) if task.deleted_at.is_some() => "deleted",
                Some(_) => "active",
            },
        }
    }

    fn active_local(&self, root: &Path, raw: &str) -> LoTaRResult<String> {
        let id = self.current(TaskId::parse(raw).map_err(|e| invalid(format!("Invalid relationship task '{raw}': {e}")))?.canonical());
        let state = self.state(&id);
        let record = match self.unique(&id) {
            Some(record) if state == "active" => record,
            _ if state == "missing" => {
                return Err(invalid(format!(
                    "Relationship task '{raw}' is missing; name a ticket in another repo as <repo>:<ID>, with <repo> from the repos setting"
                )));
            }
            _ => {
                return Err(invalid(format!("Relationship task '{raw}' is {state}")));
            }
        };
        if record.root != canonical_root(root) {
            return Err(invalid(format!("Cross-root relationship writes are not supported for '{raw}'; external context is read-only")));
        }
        Ok(id)
    }

    /// A copy of an active task to edit; callers check it with `active_local` first.
    fn active_task(&self, id: &str) -> LoTaRResult<Task> {
        self.unique(id).and_then(|record| record.task.as_deref().cloned()).ok_or_else(|| invalid(format!("Relationship task '{id}' is {}", self.state(id))))
    }

    fn assertions(&self) -> BTreeMap<Edge, Vec<RelationshipProvenance>> {
        let mut edges: BTreeMap<Edge, Vec<RelationshipProvenance>> = BTreeMap::new();
        for (id, records) in &self.records {
            if records.len() != 1 {
                continue;
            }
            if let Some(task) = &records[0].task {
                for (edge, field, raw) in assertions(id, &task.relationships, self) {
                    edges.entry(edge).or_default().push(RelationshipProvenance { task_id: id.clone(), field: field.into(), value: raw });
                }
            }
        }
        edges
    }
}

fn hash_file(hash: &mut blake3::Hasher, path: &Path) -> LoTaRResult<()> {
    hash.update(path.as_os_str().as_encoded_bytes());
    match fs::read(path) {
        Ok(bytes) => {
            hash.update(&bytes);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            hash.update(b"absent");
        }
        Err(e) => {
            return Err(invalid(format!("Relationship snapshot unavailable: cannot read configuration source {}: {e}", path.display())));
        }
    }
    Ok(())
}

fn edge(source: String, target: String, kind: RelationshipKind) -> Edge {
    if kind == RelationshipKind::Related && source > target { (target, source, kind) } else { (source, target, kind) }
}

fn field_edge(source: String, target: String, field: RelationshipField) -> Edge {
    match field {
        RelationshipField::DependsOn => edge(target, source, RelationshipKind::Dependency),
        RelationshipField::Blocks => edge(source, target, RelationshipKind::Dependency),
        RelationshipField::Parent => edge(target, source, RelationshipKind::Hierarchy),
        RelationshipField::Children => edge(source, target, RelationshipKind::Hierarchy),
        RelationshipField::Related => edge(source, target, RelationshipKind::Related),
        RelationshipField::Fixes => edge(source, target, RelationshipKind::Fixes),
        RelationshipField::DuplicateOf => edge(source, target, RelationshipKind::Duplicate),
    }
}

fn assertions(id: &str, rel: &TaskRelationships, inventory: &Inventory) -> Vec<(Edge, &'static str, String)> {
    let mut out = Vec::new();
    for (field, values, kind, reverse) in [
        ("depends_on", &rel.depends_on, RelationshipKind::Dependency, true),
        ("blocks", &rel.blocks, RelationshipKind::Dependency, false),
        ("related", &rel.related, RelationshipKind::Related, false),
        ("children", &rel.children, RelationshipKind::Hierarchy, false),
        ("fixes", &rel.fixes, RelationshipKind::Fixes, false),
    ] {
        // Cross-repo references are outside the local graph (DEV-386).
        for raw in values.iter().filter(|raw| crate::services::external_tasks::parse(raw).is_none()) {
            let target = inventory.key(raw);
            let (source, target) = if reverse { (target, id.to_string()) } else { (id.to_string(), target) };
            out.push((edge(source, target, kind), field, raw.clone()));
        }
    }
    for (field, raw, kind, reverse) in
        [("parent", &rel.parent, RelationshipKind::Hierarchy, true), ("duplicate_of", &rel.duplicate_of, RelationshipKind::Duplicate, false)]
    {
        if let Some(raw) = raw.as_ref().filter(|raw| crate::services::external_tasks::parse(raw).is_none()) {
            let target = inventory.key(raw);
            let (source, target) = if reverse { (target, id.to_string()) } else { (id.to_string(), target) };
            out.push((edge(source, target, kind), field, raw.clone()));
        }
    }
    out
}

fn issue(code: &str, tasks: Vec<String>, repairable: bool, message: String) -> RelationshipIssue {
    let mut identity_tasks = tasks.clone();
    identity_tasks.sort();
    identity_tasks.dedup();
    let identity = serde_json::to_vec(&(code, identity_tasks, &message)).expect("strings always serialize to JSON");
    RelationshipIssue {
        id: blake3::hash(&identity).to_hex().to_string(),
        code: code.into(),
        severity: if repairable { "warning" } else { "error" }.into(),
        message,
        tasks,
        repairable,
    }
}

/// Iterative strongly-connected components keep checks bounded by graph size,
/// rather than doing a graph traversal for every assertion or recursing on
/// user-controlled chain depth. Each directional category is independent.
fn conflicting_edges(edges: &BTreeSet<Edge>) -> BTreeSet<Edge> {
    let mut bad: BTreeSet<_> = edges.iter().filter(|e| e.0 == e.1).cloned().collect();
    for kind in [RelationshipKind::Dependency, RelationshipKind::Hierarchy, RelationshipKind::Duplicate] {
        let mut forward: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut reverse: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (source, target, _) in edges.iter().filter(|e| e.2 == kind) {
            forward.entry(source).or_default().push(target);
            forward.entry(target).or_default();
            reverse.entry(target).or_default().push(source);
        }
        let mut visited = BTreeSet::new();
        let mut order = Vec::new();
        for start in forward.keys() {
            let mut stack = vec![(*start, false)];
            while let Some((id, exiting)) = stack.pop() {
                if exiting {
                    order.push(id);
                    continue;
                }
                if !visited.insert(id) {
                    continue;
                }
                stack.push((id, true));
                for next in &forward[id] {
                    if !visited.contains(next) {
                        stack.push((next, false));
                    }
                }
            }
        }
        let mut component = BTreeMap::new();
        for (index, start) in order.into_iter().rev().enumerate() {
            if component.contains_key(start) {
                continue;
            }
            let mut stack = vec![start];
            while let Some(id) = stack.pop() {
                if component.contains_key(id) {
                    continue;
                }
                component.insert(id, index);
                if let Some(previous) = reverse.get(id) {
                    stack.extend(previous);
                }
            }
        }
        for e in edges.iter().filter(|e| e.2 == kind) {
            if component.get(e.0.as_str()) == component.get(e.1.as_str()) {
                bad.insert(e.clone());
            }
        }
        if matches!(kind, RelationshipKind::Hierarchy | RelationshipKind::Duplicate) {
            let mut counts = BTreeMap::new();
            for e in edges.iter().filter(|e| e.2 == kind) {
                *counts.entry(if kind == RelationshipKind::Hierarchy { &e.1 } else { &e.0 }).or_insert(0usize) += 1;
            }
            for e in edges.iter().filter(|e| e.2 == kind) {
                if counts[if kind == RelationshipKind::Hierarchy { &e.1 } else { &e.0 }] > 1 {
                    bad.insert(e.clone());
                }
            }
        }
    }
    bad
}

/// DEV-16: whether links added to this task are also written to the other
/// task (`auto.reciprocal_relationships`, on by default).
fn reciprocal_links(root: &Path, task_id: &str) -> bool {
    let Ok(id) = TaskId::parse(task_id) else {
        return true;
    };
    crate::config::resolution::config_for_project(root, Some(&id.project)).map(|config| config.auto_reciprocal_relationships).unwrap_or(true)
}

/// Projects whose tasks do not get the other side of links written; their
/// one-sided links are expected, not missing mirrors.
fn one_sided_projects(inventory: &Inventory) -> BTreeSet<String> {
    let mut seen = BTreeMap::<String, bool>::new();
    for (id, records) in &inventory.records {
        let Ok(parsed) = TaskId::parse(id) else {
            continue;
        };
        if seen.contains_key(&parsed.project) {
            continue;
        }
        let root = records.first().map(|record| record.root.clone()).unwrap_or_else(|| inventory.local_root.clone());
        let on = crate::config::resolution::config_for_project(&root, Some(&parsed.project)).map(|config| config.auto_reciprocal_relationships).unwrap_or(true);
        seen.insert(parsed.project, on);
    }
    seen.into_iter().filter(|(_, on)| !on).map(|(project, _)| project).collect()
}

fn one_sided(projects: &BTreeSet<String>, e: &Edge) -> bool {
    !projects.is_empty() && [&e.0, &e.1].iter().any(|id| TaskId::parse(id).is_ok_and(|id| projects.contains(&id.project)))
}

fn mirrors(e: &Edge) -> Vec<(String, &'static str, String)> {
    let (source, target, kind) = e;
    match kind {
        RelationshipKind::Dependency => vec![(source.clone(), "blocks", target.clone()), (target.clone(), "depends_on", source.clone())],
        RelationshipKind::Hierarchy => vec![(source.clone(), "children", target.clone()), (target.clone(), "parent", source.clone())],
        RelationshipKind::Related => vec![(source.clone(), "related", target.clone()), (target.clone(), "related", source.clone())],
        RelationshipKind::Fixes => vec![(source.clone(), "fixes", target.clone())],
        RelationshipKind::Duplicate => vec![(source.clone(), "duplicate_of", target.clone())],
    }
}

// Apply selected alias substitutions before deduplication, independently of
// request order. Batch repair deliberately keeps its combined normalization.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum RepairAction {
    PaddedAlias { owner: String, field: &'static str, target: String, raw: String },
    DuplicateAssertion { owner: String, field: &'static str, target: String },
    MissingMirror { owner: String, field: &'static str, target: String },
}

impl RepairAction {
    fn assertion(&self) -> (&str, &str, &str) {
        match self {
            Self::PaddedAlias { owner, field, target, .. }
            | Self::DuplicateAssertion { owner, field, target }
            | Self::MissingMirror { owner, field, target } => (owner, field, target),
        }
    }

    fn apply(&self, rel: &mut TaskRelationships, inventory: &Inventory) {
        let (_, field, target) = self.assertion();
        let scalar = match field {
            "parent" => Some(&mut rel.parent),
            "duplicate_of" => Some(&mut rel.duplicate_of),
            _ => None,
        };
        if let Some(scalar) = scalar {
            match self {
                Self::PaddedAlias { raw, .. } if scalar.as_ref() == Some(raw) => *scalar = Some(target.into()),
                Self::MissingMirror { .. } if scalar.is_none() => *scalar = Some(target.into()),
                _ => {}
            }
            return;
        }
        let values = match field {
            "blocks" => &mut rel.blocks,
            "depends_on" => &mut rel.depends_on,
            "children" => &mut rel.children,
            "related" => &mut rel.related,
            "fixes" => &mut rel.fixes,
            _ => unreachable!(),
        };
        match self {
            Self::PaddedAlias { raw, .. } => {
                for value in values.iter_mut().filter(|value| *value == raw) {
                    *value = target.into();
                }
            }
            Self::DuplicateAssertion { .. } => {
                let mut found = false;
                values.retain(|value| {
                    if inventory.key(value) != target {
                        return true;
                    }
                    let keep = !found;
                    found = true;
                    keep
                });
            }
            Self::MissingMirror { .. } => {
                if !values.iter().any(|value| inventory.key(value) == target) {
                    values.push(target.into());
                }
            }
        }
    }
}

/// The issues; other repos' tickets are looked up only for tasks `in_scope`,
/// whose issues the caller keeps (DEV-1373).
fn inspect(inventory: &Inventory, in_scope: &dyn Fn(&str) -> bool) -> LoTaRResult<Vec<RelationshipIssue>> {
    inspect_actions(inventory, Some(Resolver::Direct), in_scope).map(|(issues, _)| issues)
}

/// Whether task `id` is in `project`, or any project without one.
fn in_project(project: Option<&str>) -> impl Fn(&str) -> bool + '_ {
    move |id| project.is_none_or(|p| TaskId::parse(id).is_ok_and(|id| id.project == p))
}

type Inspection = (Vec<RelationshipIssue>, BTreeMap<String, RepairAction>);

/// The issues and the repairs of the safe ones. Without a `resolver`, other
/// repos' tickets are not looked up: their issues (never safe) are left out,
/// as are those of tasks not `in_scope`.
fn inspect_actions(inventory: &Inventory, resolver: Option<Resolver<'_>>, in_scope: &dyn Fn(&str) -> bool) -> LoTaRResult<Inspection> {
    let assertions = inventory.assertions();
    let one_sided_projects = one_sided_projects(inventory);
    let edges: BTreeSet<Edge> = assertions.keys().cloned().collect();
    let conflicting = conflicting_edges(&edges);
    let conflicted_tasks: BTreeSet<_> = conflicting.iter().flat_map(|e| [&e.0, &e.1]).collect();
    let mut parent_counts = BTreeMap::new();
    for e in edges.iter().filter(|e| e.2 == RelationshipKind::Hierarchy) {
        *parent_counts.entry(&e.1).or_insert(0usize) += 1;
    }
    let mut issues = Vec::new();
    let mut actions = BTreeMap::new();
    let fully_known = inventory.records.keys().all(|id| !matches!(inventory.state(id), "ambiguous" | "unreadable"));
    for id in inventory.records.keys() {
        let state = inventory.state(id);
        if state == "ambiguous" || state == "unreadable" {
            issues.push(issue(state, vec![id.clone()], false, format!("Task '{id}' is {state}")));
        }
    }
    issues.extend(cross_repo_issues(inventory, resolver, in_scope)?);
    for (e, provenance) in &assertions {
        let tasks = vec![e.0.clone(), e.1.clone()];
        let valid = inventory.state(&e.0) == "active" && inventory.state(&e.1) == "active";
        // Soft delete keeps a ticket's links so restore brings them back
        // (DEV-971): they are warnings, not errors, until then.
        let tombstoned = !valid && [&e.0, &e.1].iter().all(|id| matches!(inventory.state(id), "active" | "deleted"));
        let finding = |code: &str, repairable: bool, message: String| {
            let mut finding = issue(code, tasks.clone(), repairable, message);
            if tombstoned {
                finding.severity = "warning".into();
            }
            finding
        };
        for id in [&e.0, &e.1] {
            let state = inventory.state(id);
            if state != "active" {
                issues.push(finding(state, false, format!("Relationship endpoint '{id}' is {state}")));
            }
        }
        let conflict = conflicting.contains(e);
        if conflict {
            let code = if e.0 == e.1 {
                "self_link"
            } else if e.2 == RelationshipKind::Hierarchy && parent_counts[&e.1] > 1 {
                "parent_conflict"
            } else {
                "cycle"
            };
            issues.push(issue(code, tasks.clone(), false, format!("Conflicting {:?} relationship {} -> {}", e.2, e.0, e.1)));
        }
        let local_pair =
            inventory.unique(&e.0).zip(inventory.unique(&e.1)).is_some_and(|(a, b)| a.root == inventory.local_root && b.root == inventory.local_root);
        let safe = valid && !conflict && local_pair && fully_known && !conflicted_tasks.contains(&e.0) && !conflicted_tasks.contains(&e.1);
        for (owner, field, target) in mirrors(e) {
            let found: Vec<_> = provenance.iter().filter(|p| p.task_id == owner && p.field == field).collect();
            if found.is_empty() && !one_sided(&one_sided_projects, e) {
                let diagnostic = finding("missing_mirror", safe, format!("Missing {owner}.{field} = {target}"));
                if safe {
                    actions.insert(diagnostic.id.clone(), RepairAction::MissingMirror { owner: owner.clone(), field, target: target.clone() });
                }
                issues.push(diagnostic);
            }
            if found.len() > 1 {
                let diagnostic = finding("duplicate_assertion", safe, format!("Duplicate {owner}.{field} = {target}"));
                if safe {
                    actions.insert(diagnostic.id.clone(), RepairAction::DuplicateAssertion { owner: owner.clone(), field, target: target.clone() });
                }
                issues.push(diagnostic);
            }
            for p in found {
                // Only padded spellings: an old ID of a moved task is a valid
                // reference that resolves at run time (DEV-183).
                let padded = TaskId::parse(&p.value).is_ok_and(|id| id.canonical() == target);
                if p.value != target && padded && inventory.unique(&p.value).is_some() {
                    let diagnostic = finding("padded_alias", safe, format!("Canonicalize {owner}.{field}: {} -> {target}", p.value));
                    if safe {
                        actions.insert(
                            diagnostic.id.clone(),
                            RepairAction::PaddedAlias { owner: owner.clone(), field, target: target.clone(), raw: p.value.clone() },
                        );
                    }
                    issues.push(diagnostic);
                }
            }
        }
    }
    Ok((issues, actions))
}

/// Every relationship field with its values.
fn field_values(rel: &TaskRelationships) -> [(&'static str, Vec<&String>); 7] {
    [
        ("depends_on", rel.depends_on.iter().collect()),
        ("related", rel.related.iter().collect()),
        ("blocks", rel.blocks.iter().collect()),
        ("children", rel.children.iter().collect()),
        ("fixes", rel.fixes.iter().collect()),
        ("parent", rel.parent.iter().collect()),
        ("duplicate_of", rel.duplicate_of.iter().collect()),
    ]
}

/// Warnings for cross-repo references (DEV-386) that do not resolve now or
/// sit in a field that cannot hold them. The other repo may only be
/// unavailable for a while, so they never fail a check. Only tasks `in_scope`
/// are looked at, and each ticket is looked up once: a workspace holds
/// thousands of such references, and looking each up for every graph took the
/// Dependencies page 28 s on standards (DEV-1373).
fn cross_repo_issues(inventory: &Inventory, resolver: Option<Resolver<'_>>, in_scope: &dyn Fn(&str) -> bool) -> LoTaRResult<Vec<RelationshipIssue>> {
    let Some(resolver) = resolver else {
        return Ok(Vec::new());
    };
    let mut issues = Vec::new();
    let mut resolved = BTreeMap::new();
    let mut tasks_dirs = BTreeMap::new();
    for (id, records) in inventory.records.iter().filter(|(id, _)| in_scope(id)) {
        let [Record { root, task: Some(task), .. }] = records.as_slice() else {
            continue;
        };
        for (field, values) in field_values(&task.relationships) {
            for reference in values.into_iter().filter_map(|raw| crate::services::external_tasks::canonical(raw)) {
                let problem = if CROSS_REPO_FIELDS.contains(&field) {
                    let result = match resolver {
                        Resolver::Direct => resolve_once(&mut tasks_dirs, &mut resolved, root, &reference),
                        Resolver::Cached(_) => resolver.resolve(root, &reference)?,
                    };
                    result.err().map(|reason| ("external_unresolved", format!("{id}.{field} = {reference} is unresolved: {reason}")))
                } else {
                    Some(("external_field", format!("{id}.{field} = {reference}: a task in another repo can only be in {CROSS_REPO_FIELD_NAMES}")))
                };
                if let Some((code, message)) = problem {
                    let mut finding = issue(code, vec![id.clone()], false, message);
                    finding.severity = "warning".into();
                    issues.push(finding);
                }
            }
        }
    }
    Ok(issues)
}

/// [`crate::services::external_tasks::resolve`] of `reference` from tasks
/// `root`, each repo binding read once per root and each ticket once per
/// tasks folder it lives in: sibling roots sharing a repo share its reads,
/// roots that point the same name elsewhere do not (DEV-1373).
fn resolve_once(
    tasks_dirs: &mut BTreeMap<(PathBuf, String), Result<PathBuf, String>>,
    resolved: &mut BTreeMap<(PathBuf, String), Result<(), String>>,
    root: &Path,
    reference: &str,
) -> Result<(), String> {
    let (repo, _) = crate::services::external_tasks::parse(reference).ok_or_else(|| format!("'{reference}' is not a repo:ID reference"))?;
    let dir = tasks_dirs
        .entry((root.to_path_buf(), repo.clone()))
        .or_insert_with(|| crate::services::external_tasks::tasks_dir(root, &repo).map(|dir| canonical_root(&dir)))
        .clone()?;
    // The reason names the repo, so its name is part of the key.
    resolved
        .entry((dir.clone(), reference.to_string()))
        .or_insert_with(|| crate::services::external_tasks::resolve_with(reference, |_| Ok(dir)).map(|_| ()))
        .clone()
}

pub fn check(storage: &Storage, project: Option<&str>) -> LoTaRResult<RelationshipCheckResponse> {
    let inventory = snapshot_inventory(storage, project)?;
    let issues = scoped_issues(inspect(&inventory, &in_project(project))?, project);
    let complete = !inventory.records.keys().any(|id| matches!(inventory.state(id), "ambiguous" | "unreadable")) && !issues.iter().any(|i| i.code == "missing");
    Ok(RelationshipCheckResponse { issues, revision: inventory.revision, complete })
}

/// A coherent inventory: its task files read and hashed under the snapshot
/// locks, parsed once they are released. What readers do with it (resolving
/// other repos' tickets, reading configuration) needs no lock either; under
/// them it once kept CLI and web UI writes waiting for seconds (DEV-815).
fn snapshot_inventory(storage: &Storage, project: Option<&str>) -> LoTaRResult<Inventory> {
    let snapshot = snapshot_locks(storage)?;
    validate_scope(storage, project)?;
    let scan = snapshot.scan(storage)?;
    drop(snapshot);
    scan.finish()
}

fn validate_scope(storage: &Storage, project: Option<&str>) -> LoTaRResult<()> {
    let Some(project) = project else {
        return Ok(());
    };
    crate::storage::safety::validate_project_prefix(project).map_err(invalid)?;
    for root in roots(storage)? {
        if MultiFileTransaction::project_prefixes(&root)?.iter().any(|prefix| prefix == project) {
            return Ok(());
        }
    }
    Err(invalid(format!("Relationship project scope '{project}' does not exist")))
}

fn scoped_issues(issues: Vec<RelationshipIssue>, project: Option<&str>) -> Vec<RelationshipIssue> {
    issues.into_iter().filter(|i| project.is_none_or(|p| i.tasks.iter().any(|id| TaskId::parse(id).is_ok_and(|id| id.project == p)))).collect()
}

pub fn graph(storage: &Storage, request: &RelationshipGraphRequest) -> LoTaRResult<RelationshipGraphResponse> {
    if request.depth.is_some_and(|depth| depth > 8) {
        return Err(invalid("Relationship graph depth must be between 0 and 8"));
    }
    if request.max_nodes.is_some_and(|limit| !(1..=500).contains(&limit)) {
        return Err(invalid("Relationship graph max_nodes must be between 1 and 500"));
    }
    if let Some(project) = &request.project {
        crate::storage::safety::validate_project_prefix(project).map_err(invalid)?;
    }
    if let Some(id) = &request.task_id {
        TaskId::parse(id).map_err(|e| invalid(format!("Invalid graph task '{id}': {e}")))?;
    }
    let inventory = snapshot_inventory(storage, request.project.as_deref())?;
    let assertions = inventory.assertions();
    let projection_edges: Vec<_> =
        assertions.keys().filter(|edge| request.relationship_kinds.as_ref().is_none_or(|kinds| kinds.contains(&edge.2))).cloned().collect();
    let now = Timestamp::now();
    let mut query: std::collections::HashMap<_, _> = request.filters.clone().into_iter().collect();
    if let Some(project) = &request.project {
        query.insert("project".into(), project.clone());
    }
    // Like task-list, cross-project validation uses the selected base config;
    // explicit project validation/identity uses that project's actual root.
    let query_root = query
        .get("project")
        .and_then(|project| {
            if inventory.sources.get(&inventory.local_root).is_some_and(|projects| projects.contains(project)) {
                Some(&inventory.local_root)
            } else {
                inventory.sources.iter().find(|(_, projects)| projects.contains(project)).map(|(root, _)| root)
            }
        })
        .unwrap_or(&inventory.local_root);
    let query_config = crate::config::resolution::load_and_merge_configs(Some(query_root))
        .map_err(|error| invalid(format!("Relationship filter configuration unavailable: {error}")))?;
    let crate::services::task_list::TaskQuery { filter, field_filters: unknown, options, config: query_config, exclude, releases, parents, agent } =
        crate::services::task_list::TaskQueryInput::from_params(&query)
            .and_then(|input| input.resolve(&query_config, query_root))
            .map_err(|e| invalid(e.to_string()))?;
    // Resolve typed identity against the strict project-scoped inventory, not
    // filtered/title matches: other predicates must not hide numeric ambiguity.
    let exact = if request.relationship_kinds.is_some() || request.include_isolated.is_some() {
        filter.text_query.as_deref().and_then(|text| {
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            let full = TaskId::parse(text).ok();
            let numeric = text.bytes().all(|byte| byte.is_ascii_digit());
            let number = text.parse::<u64>().ok();
            let candidates: Vec<_> = inventory
                .records
                .keys()
                .filter(|key| {
                    let Ok(id) = TaskId::parse(key) else {
                        return false;
                    };
                    if filter.project.as_ref().is_some_and(|project| *project != id.project) {
                        return false;
                    }
                    if let Some(full) = &full {
                        return *full == id;
                    }
                    if numeric {
                        return number == Some(id.number);
                    }
                    text.strip_prefix(&id.project).is_some_and(|suffix| {
                        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()) && suffix.parse::<u64>().ok() == Some(id.number)
                    })
                })
                .collect();
            (candidates.len() == 1 && inventory.unique(candidates[0]).is_some()).then(|| candidates[0].clone())
        })
    } else {
        None
    };
    let storage_filter = crate::storage::TaskFilter {
        status: filter.status.clone(),
        priority: filter.priority.clone(),
        task_type: filter.task_type.clone(),
        project: filter.project.clone(),
        tags: filter.tags.clone(),
        text_query: filter.text_query.clone(),
        custom_fields: filter.custom_fields.clone(),
        deletion: filter.deletion,
        archived: filter.archived,
        sprints: Vec::new(),
    };
    let exact_filter = crate::storage::TaskFilter { text_query: None, ..storage_filter.clone() };
    let mut configs = BTreeMap::new();
    let mut sprint_lookups = BTreeMap::new();
    let mut matching = Vec::new();
    // The locked strict inventory is the sole source of graph membership. In
    // particular, do not call the task-list search (which can omit corrupt IDs).
    for (root, projects) in &inventory.sources {
        let root_storage = Storage { root_path: root.clone() };
        let sprints = sprint_lookups.entry(root.clone()).or_insert_with(|| crate::services::task_service::TaskService::sprint_lookup_for_root(&root_storage));
        for project in projects {
            configs.insert(
                (root.clone(), project.clone()),
                crate::config::resolution::config_for_project(root, Some(project))
                    .map_err(|error| invalid(format!("Relationship metadata configuration unavailable: {error}")))?,
            );
        }
        for (id, records) in &inventory.records {
            if records.len() != 1 || records[0].root != *root {
                continue;
            }
            let Some(task) = records[0].task.as_ref() else {
                continue;
            };
            let project = TaskId::parse(id).map_err(|e| invalid(format!("Invalid relationship task '{id}': {e}")))?.project;
            if filter.project.as_ref().is_some_and(|p| *p != project)
                || !crate::storage::search::StorageSearch::task_matches_filter(
                    id,
                    task,
                    if exact.as_ref() == Some(id) { &exact_filter } else { &storage_filter },
                )
                || (!filter.sprints.is_empty() && !sprints.get(id).is_some_and(|orders| orders.keys().any(|s| filter.sprints.contains(s))))
                || releases.as_ref().is_some_and(|releases| !releases.matches(&task.releases))
            {
                continue;
            }
            let cfg = &configs[&(root.clone(), project)];
            let graph_task = GraphTask::new(task, sprints.get(id), cfg, now);
            let mut candidate = vec![(id.clone(), graph_task)];
            crate::services::task_list::apply_field_filters(&mut candidate, &unknown, &query_config);
            matching.extend(candidate);
        }
    }
    crate::services::task_service::TaskService::filter_assignees(&mut matching, &filter);
    crate::services::task_list::apply_parent_filter(storage, &mut matching, &parents);
    crate::services::task_list::apply_agent_filter(storage, &mut matching, &agent);
    crate::services::task_query::apply(&mut matching, &options, now);
    // Excluded filters (`-key:value`, DEV-5) leave tasks out of the matches.
    crate::services::task_list::remove_matching(storage, &exclude, &mut matching, now);
    matching.sort_by_key(|(id, _)| exact.as_ref() != Some(id));
    let matches: BTreeSet<_> = matching.iter().map(|(id, _)| id.clone()).collect();
    let exact = exact.filter(|id| matches.contains(id));
    let mut selected: BTreeSet<String> = if let Some(id) = &request.task_id {
        BTreeSet::from([inventory.key(id)])
    } else {
        inventory.records.keys().filter(|id| request.project.as_deref().is_none_or(|p| TaskId::parse(id).is_ok_and(|id| id.project == p))).cloned().collect()
    };
    let limit = request.max_nodes.unwrap_or(100);
    if request.task_id.is_none() && !request.filters.is_empty() {
        selected = matches.clone();
    }
    let mut truncated = selected.len() > limit;
    selected = if request.task_id.is_none() && !request.filters.is_empty() {
        matching.iter().take(limit).map(|(id, _)| id.clone()).collect()
    } else {
        selected.into_iter().take(limit).collect()
    };
    let depth = request.depth.unwrap_or(if request.task_id.is_some() { 1 } else { 0 });
    // Even project-wide graphs show boundary endpoints rather than dangling IDs.
    let expansion_depth = if request.task_id.is_some() { depth } else { depth.max(1) };
    for _ in 0..expansion_depth {
        let mut additions = BTreeSet::new();
        for e in &projection_edges {
            if selected.contains(&e.0) || selected.contains(&e.1) {
                additions.insert(e.0.clone());
                additions.insert(e.1.clone());
            }
        }
        let before = selected.len();
        for id in additions {
            if selected.contains(&id) {
                continue;
            }
            if selected.len() == limit {
                truncated = true;
                break;
            }
            selected.insert(id);
        }
        if selected.len() == before {
            break;
        }
    }
    if request.relationship_kinds.is_some() || request.include_isolated.is_some() {
        // Match and sort before budgeting. Allocate actual endpoint pairs rather
        // than filling the budget with seeds whose counterparts cannot fit.
        let adjacency = projection_edges.iter().fold(BTreeMap::<String, BTreeSet<String>>::new(), |mut map, e| {
            map.entry(e.0.clone()).or_default().insert(e.1.clone());
            map.entry(e.1.clone()).or_default().insert(e.0.clone());
            map
        });
        let explicit = request.task_id.as_ref().map(|id| inventory.key(id));
        let mut seeds: Vec<String> = if let Some(id) = &explicit { vec![id.clone()] } else { matching.iter().map(|(id, _)| id.clone()).collect() };
        // Unknown identities remain visible diagnostics even without metadata.
        if explicit.is_none() && request.filters.is_empty() {
            seeds.extend(
                inventory
                    .records
                    .keys()
                    .filter(|id| {
                        matches!(inventory.state(id), "ambiguous" | "unreadable")
                            && request.project.as_ref().is_none_or(|p| TaskId::parse(id).is_ok_and(|id| id.project == *p))
                    })
                    .cloned(),
            );
        }
        seeds.retain(|id| {
            request.include_isolated != Some(false)
                || adjacency.contains_key(id)
                || explicit.as_ref() == Some(id)
                || exact.as_ref() == Some(id)
                || matches!(inventory.state(id), "ambiguous" | "unreadable" | "missing")
        });
        let mut eligible: BTreeSet<_> = seeds.iter().cloned().collect();
        let mut frontier = eligible.clone();
        for _ in 0..expansion_depth {
            let next: BTreeSet<_> =
                frontier.iter().flat_map(|id| adjacency.get(id).into_iter().flatten()).filter(|id| !eligible.contains(*id)).cloned().collect();
            eligible.extend(next.iter().cloned());
            frontier = next;
            if frontier.is_empty() {
                break;
            }
        }
        selected.clear();
        if let Some(id) = &explicit {
            selected.insert(id.clone());
        }
        for seed in seeds {
            if selected.len() == limit {
                break;
            }
            let mut queue = std::collections::VecDeque::from([seed]);
            let mut visited = BTreeSet::new();
            while let Some(id) = queue.pop_front() {
                if !visited.insert(id.clone()) || !eligible.contains(&id) {
                    continue;
                }
                let neighbors = adjacency.get(&id);
                if !selected.contains(&id) {
                    let attached = neighbors.is_some_and(|neighbors| neighbors.iter().any(|n| selected.contains(n)));
                    let partner = neighbors.and_then(|neighbors| neighbors.iter().find(|n| eligible.contains(*n)));
                    if attached || partner.is_none() || partner == Some(&id) || exact.as_ref() == Some(&id) {
                        if selected.len() < limit {
                            selected.insert(id.clone());
                        }
                    } else if let Some(partner) = partner.filter(|_| selected.len() + 2 <= limit) {
                        selected.insert(id.clone());
                        selected.insert(partner.clone());
                    }
                }
                if selected.contains(&id) {
                    queue.extend(neighbors.into_iter().flatten().filter(|n| eligible.contains(*n)).cloned());
                }
                if selected.len() == limit {
                    break;
                }
            }
        }
        truncated = eligible.iter().any(|id| !selected.contains(id));
    }
    let mut nodes = Vec::new();
    let node_order: Vec<_> = if request.filters.is_empty() {
        selected.iter().collect()
    } else {
        matching.iter().map(|(id, _)| id).filter(|id| selected.contains(*id)).chain(selected.iter().filter(|id| !matches.contains(*id))).collect()
    };
    for id in node_order {
        let record = inventory.unique(id);
        let task = record.and_then(|r| r.task.as_ref());
        let project = TaskId::parse(id).map(|id| id.project).unwrap_or_default();
        let is_done = match (record, task) {
            (Some(record), Some(task)) if task.deleted_at.is_none() => {
                let config = &configs[&(record.root.clone(), project.clone())];
                let status = if task.status.is_empty() { config.effective_default_status().unwrap_or_default() } else { task.status.clone() };
                crate::services::completion::effective_done_statuses(config).contains(&status.as_str().to_ascii_lowercase())
            }
            _ => false,
        };
        let summary = match (record, task) {
            (Some(record), Some(task)) => {
                let config = &configs[&(record.root.clone(), project.clone())];
                let sprints = sprint_lookups.get(&record.root).and_then(|lookup| lookup.get(id));
                Some(GraphTask::new(task, sprints, config, now).to_summary(id))
            }
            _ => None,
        };
        nodes.push(RelationshipNode {
            id: id.clone(),
            title: task.map(|t| t.title.clone()),
            status: task.map(|t| t.status.to_string()),
            project,
            state: if inventory.state(id) == "active" && record.is_some_and(|record| record.root != inventory.local_root) {
                "external".into()
            } else {
                inventory.state(id).into()
            },
            is_done,
            matches_filter: matches.contains(id),
            task: summary,
        });
    }
    let edges = assertions
        .into_iter()
        .filter(|(e, _)| selected.contains(&e.0) && selected.contains(&e.1) && request.relationship_kinds.as_ref().is_none_or(|kinds| kinds.contains(&e.2)))
        .map(|((source, target, kind), provenance)| RelationshipEdge { source, target, kind, provenance })
        .collect();
    let mut issues: Vec<_> = inspect(&inventory, &|id| selected.contains(id))?.into_iter().filter(|i| i.tasks.iter().any(|id| selected.contains(id))).collect();
    for node in &nodes {
        if node.state == "missing" && !issues.iter().any(|issue| issue.tasks.contains(&node.id)) {
            issues.push(issue("missing", vec![node.id.clone()], false, format!("Task '{}' is missing", node.id)));
        }
    }
    let complete = !truncated
        && !inventory.records.keys().any(|id| matches!(inventory.state(id), "ambiguous" | "unreadable"))
        && !issues.iter().any(|i| i.code == "missing");
    Ok(RelationshipGraphResponse { nodes, edges, issues, revision: inventory.revision, complete, truncated })
}

/// Borrowed view of an inventory task for graph filtering and summaries,
/// avoiding `Task::clone` and `to_dto` on every task in the inventory
/// (DEV-1391).
#[derive(Clone)]
struct GraphTask<'a> {
    task: &'a Task,
    status: Option<crate::types::TaskStatus>,
    priority: Option<crate::types::Priority>,
    task_type: Option<crate::types::TaskType>,
    assignee: Option<String>,
    reporter: Option<String>,
    task_state: crate::api_types::TaskStateDTO,
    sprints: Vec<u32>,
}

impl<'a> GraphTask<'a> {
    fn new(task: &'a Task, sprint_orders: Option<&BTreeMap<u32, u32>>, config: &crate::config::types::ResolvedConfig, now: jiff::Timestamp) -> Self {
        let status = if task.status.is_empty() { config.effective_default_status() } else { None };
        let priority = if task.priority.is_empty() { config.effective_default_priority() } else { None };
        let task_type = if task.task_type.is_empty() {
            config.effective_default_task_type().map(|mut default_type| {
                default_type.ensure_leading_uppercase();
                default_type
            })
        } else {
            None
        };
        let is_agent = |name: &str| config.agent_profiles.contains_key(name);
        let assignee = task.assignee.as_deref().and_then(|a| {
            let normalized = crate::utils::member::normalize_member_value(a, is_agent);
            (normalized != a).then_some(normalized)
        });
        let reporter = task.reporter.as_deref().and_then(|r| {
            let normalized = crate::utils::member::normalize_member_value(r, is_agent);
            (normalized != r).then_some(normalized)
        });
        let effective_status = status.as_ref().unwrap_or(&task.status);
        let task_state = crate::services::completion::compute_task_state(effective_status, task.due_date.as_deref(), config, now);
        let sprints = sprint_orders.map(|orders| orders.keys().copied().collect()).unwrap_or_default();
        Self { task, status, priority, task_type, assignee, reporter, task_state, sprints }
    }

    fn status(&self) -> &crate::types::TaskStatus {
        self.status.as_ref().unwrap_or(&self.task.status)
    }

    fn priority(&self) -> &crate::types::Priority {
        self.priority.as_ref().unwrap_or(&self.task.priority)
    }

    fn task_type(&self) -> &crate::types::TaskType {
        self.task_type.as_ref().unwrap_or(&self.task.task_type)
    }

    fn assignee(&self) -> Option<&str> {
        self.assignee.as_deref().or(self.task.assignee.as_deref())
    }

    fn reporter(&self) -> Option<&str> {
        self.reporter.as_deref().or(self.task.reporter.as_deref())
    }

    fn modified(&self) -> &str {
        if self.task.modified.is_empty() { &self.task.created } else { &self.task.modified }
    }

    fn to_summary(&self, id: &str) -> RelationshipTaskSummary {
        RelationshipTaskSummary {
            id: id.to_string(),
            title: self.task.title.clone(),
            status: self.status().clone(),
            priority: self.priority().clone(),
            task_type: self.task_type().clone(),
            task_state: Some(self.task_state.clone()),
            reporter: self.reporter().map(str::to_string),
            assignee: self.assignee().map(str::to_string),
            effort: self.task.effort.clone(),
            tags: self.task.tags.clone(),
            sprints: self.sprints.clone(),
            due_date: self.task.due_date.clone(),
            created: self.task.created.clone(),
            modified: self.modified().to_string(),
            custom_fields: self.task.custom_fields.clone(),
        }
    }
}

impl crate::utils::text_search::Searchable for GraphTask<'_> {
    fn search_document<'a>(&'a self, id: &'a str) -> crate::utils::text_search::SearchDocument<'a> {
        self.task.search_document(id)
    }
}

impl crate::utils::custom_fields::TaskFilterSource for GraphTask<'_> {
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

    fn custom_fields(&self) -> &crate::types::CustomFields {
        &self.task.custom_fields
    }
}

impl crate::services::task_query::TaskSortFields for GraphTask<'_> {
    fn title_str(&self) -> &str {
        self.task.title.as_str()
    }
    fn status_str(&self) -> String {
        self.status().to_string()
    }
    fn priority_str(&self) -> String {
        self.priority().to_string()
    }
    fn type_str(&self) -> String {
        self.task_type().to_string()
    }
    fn assignee(&self) -> Option<&str> {
        self.assignee()
    }
    fn reporter(&self) -> Option<&str> {
        self.reporter()
    }
    fn tags(&self) -> &[String] {
        self.task.tags.as_slice()
    }
    fn sprints(&self) -> Vec<u32> {
        let mut ids = self.sprints.clone();
        ids.sort_unstable();
        ids
    }
    fn releases(&self) -> &[u32] {
        self.task.releases.as_slice()
    }
    fn due_date(&self) -> Option<&str> {
        self.task.due_date.as_deref()
    }
    fn effort(&self) -> Option<&str> {
        self.task.effort.as_deref()
    }
    fn created(&self) -> &str {
        self.task.created.as_str()
    }
    fn modified(&self) -> &str {
        self.modified()
    }
    fn custom_field_value(&self, name: &str) -> Option<String> {
        crate::utils::custom_fields::extract_value_strings(&self.task.custom_fields, name).and_then(|values| values.into_iter().next())
    }
    fn custom_field_version(&self, name: &str) -> Option<crate::utils::version::Version> {
        let value = crate::utils::custom_fields::find_value(&self.task.custom_fields, name)?;
        crate::utils::version::value_versions(value).into_iter().min_by(crate::utils::version::Version::sort_cmp)
    }
}

impl crate::services::task_query::TaskQueryView for GraphTask<'_> {
    fn is_done(&self) -> bool {
        self.task_state.is_done
    }
    fn deleted_at(&self) -> Option<&str> {
        self.task.deleted_at.as_deref()
    }
    fn is_archived(&self) -> bool {
        self.task.archived
    }
    fn status_ref(&self) -> &crate::types::TaskStatus {
        self.status()
    }
    fn priority_ref(&self) -> &crate::types::Priority {
        self.priority()
    }
    fn task_type_ref(&self) -> &crate::types::TaskType {
        self.task_type()
    }
    fn references(&self) -> &[crate::types::ReferenceEntry] {
        &self.task.references
    }
    fn comments(&self) -> &[crate::types::TaskComment] {
        &self.task.comments
    }
    fn sprint_ids(&self) -> &[u32] {
        &self.sprints
    }
    fn parent_ref(&self) -> Option<&str> {
        self.task.relationships.parent.as_deref()
    }
}

fn change_assertion(rel: &mut TaskRelationships, field: &str, target: &str, add: bool, inventory: &Inventory) {
    let scalar = match field {
        "parent" => Some(&mut rel.parent),
        "duplicate_of" => Some(&mut rel.duplicate_of),
        _ => None,
    };
    if let Some(scalar) = scalar {
        if add {
            *scalar = Some(target.into());
        } else if scalar.as_deref().is_some_and(|raw| inventory.key(raw) == target) {
            *scalar = None;
        }
        return;
    }
    let values = match field {
        "blocks" => &mut rel.blocks,
        "depends_on" => &mut rel.depends_on,
        "children" => &mut rel.children,
        "related" => &mut rel.related,
        "fixes" => &mut rel.fixes,
        _ => unreachable!(),
    };
    if add {
        if !values.iter().any(|raw| inventory.key(raw) == target) {
            values.push(target.into());
        }
    } else {
        values.retain(|raw| inventory.key(raw) != target);
    }
}

fn repair_assertion(rel: &mut TaskRelationships, field: &str, target: &str, inventory: &Inventory) {
    match field {
        "parent" => {
            rel.parent = Some(target.into());
            return;
        }
        "duplicate_of" => {
            rel.duplicate_of = Some(target.into());
            return;
        }
        _ => {}
    }
    let values = match field {
        "blocks" => &mut rel.blocks,
        "depends_on" => &mut rel.depends_on,
        "children" => &mut rel.children,
        "related" => &mut rel.related,
        "fixes" => &mut rel.fixes,
        _ => unreachable!(),
    };
    let mut found = false;
    values.retain_mut(|raw| {
        if inventory.key(raw) != target {
            return true;
        }
        if found {
            return false;
        }
        found = true;
        *raw = target.into();
        true
    });
    if !found {
        values.push(target.into());
    }
}

fn apply_edge(inventory: &Inventory, root: &Path, tasks: &mut BTreeMap<String, Task>, e: &Edge, add: bool, only_owner: Option<&str>) -> LoTaRResult<()> {
    let mut sides = mirrors(e);
    // DEV-16: with reciprocal links off, an added link is written only to the
    // task being edited. Removing still clears both sides, because a link
    // stays in place while either task lists it.
    if add
        && let Some(owner) = only_owner
        && sides.iter().any(|(side, _, _)| side == owner)
    {
        sides.retain(|(side, _, _)| side == owner);
    }
    for (owner, field, target) in sides {
        // Missing/corrupt targets can be detached from the surviving task,
        // but are never guessed, rewritten, or resurrected.
        if !add {
            let Some(record) = inventory.unique(&owner) else {
                if inventory.state(&owner) == "ambiguous" {
                    return Err(invalid(format!("Cannot completely remove relationship from ambiguous task '{owner}'")));
                }
                continue;
            };
            let Some(task) = &record.task else {
                continue;
            };
            if !assertions(&owner, &task.relationships, inventory).iter().any(|(old, old_field, _)| old == e && *old_field == field) {
                continue;
            }
            if task.deleted_at.is_some() {
                return Err(invalid(format!("Cannot completely remove relationship asserted by deleted task '{owner}'; restore it first")));
            }
        }
        inventory.active_local(root, &owner)?;
        let task = edited_task(tasks, inventory, &owner)?;
        change_assertion(&mut task.relationships, field, &target, add, inventory);
    }
    Ok(())
}

fn validate_additions(inventory: &Inventory, root: &Path, before: &BTreeSet<Edge>, after: &BTreeSet<Edge>) -> LoTaRResult<()> {
    let conflicting = conflicting_edges(after);
    for e in after.difference(before) {
        inventory.active_local(root, &e.0)?;
        inventory.active_local(root, &e.1)?;
        if conflicting.contains(e) {
            return Err(invalid(format!("Relationship {:?} {} -> {} creates a self-link, cycle, or parent conflict", e.2, e.0, e.1)));
        }
    }
    // Unknown local tasks could conceal a cycle or a second parent. Removal
    // and unrelated metadata edits remain possible despite legacy corruption.
    if after.difference(before).next().is_some() && inventory.records.keys().any(|id| matches!(inventory.state(id), "ambiguous" | "unreadable")) {
        return Err(invalid("Relationship additions require a complete, unambiguous task inventory"));
    }
    Ok(())
}

/// Stage reciprocal differences in an existing task transaction. The primary
/// task is staged by its caller, preserving its ordinary history/automation.
/// Returns counterpart IDs whose events must be emitted after commit.
pub(crate) fn stage_task_change(
    txn: &mut MultiFileTransaction,
    storage: &Storage,
    id: &str,
    previous: &TaskRelationships,
    candidate: &TaskRelationships,
    external: Option<&ExternalSnapshot>,
) -> LoTaRResult<Vec<String>> {
    if previous == candidate {
        return Ok(Vec::new());
    }
    let (inventory, old, new) = plan_task_change(storage, id, previous, candidate, external)?;
    let mut tasks = BTreeMap::new();
    for e in old.difference(&new) {
        apply_edge(&inventory, &storage.root_path, &mut tasks, e, false, None)?;
    }
    let only_owner = (!reciprocal_links(&storage.root_path, id)).then_some(id);
    for e in new.difference(&old) {
        apply_edge(&inventory, &storage.root_path, &mut tasks, e, true, only_owner)?;
    }
    tasks.remove(id);
    stage_tasks(txn, storage, &inventory, tasks)
}

/// Check a new task's links the way creating it does, without writing:
/// `lotar add --dry-run` fails where `lotar add` would (DEV-494).
pub fn check_new_task(storage: &Storage, id: &str, candidate: &TaskRelationships) -> LoTaRResult<()> {
    plan_task_change(storage, id, &TaskRelationships::default(), candidate, None).map(|_| ())
}

/// The inventory and the old and new edges of a task's relationship
/// change, after checking the additions.
type EdgePlan = (Inventory, BTreeSet<Edge>, BTreeSet<Edge>);

fn plan_task_change(
    storage: &Storage,
    id: &str,
    previous: &TaskRelationships,
    candidate: &TaskRelationships,
    external: Option<&ExternalSnapshot>,
) -> LoTaRResult<EdgePlan> {
    let resolver = external.map_or(Resolver::Direct, ExternalSnapshot::resolver);
    validate_cross_repo(&storage.root_path, previous, candidate, resolver)?;
    let mut inventory = if let Some(external) = external { external.load(storage)? } else { Inventory::load(storage)? };
    // A newly allocated task does not exist physically until the transaction
    // commits; include only its identity in the candidate graph.
    if !inventory.records.contains_key(id) {
        let parsed = TaskId::parse(id).map_err(|e| invalid(e.to_string()))?;
        inventory.records.insert(
            id.into(),
            vec![Record {
                root: canonical_root(&storage.root_path),
                path: storage.root_path.join(&parsed.project).join(format!("{}.yml", parsed.number)),
                task: Some(Arc::default()),
            }],
        );
    }
    let before: BTreeSet<_> = inventory.assertions().keys().cloned().collect();
    let old: BTreeSet<_> = assertions(id, previous, &inventory).into_iter().map(|a| a.0).collect();
    let new: BTreeSet<_> = assertions(id, candidate, &inventory).into_iter().map(|a| a.0).collect();
    let mut after = before.clone();
    for e in old.difference(&new) {
        after.remove(e);
    }
    after.extend(new.iter().cloned());
    validate_additions(&inventory, &storage.root_path, &before, &after)?;
    Ok((inventory, old, new))
}

/// The fields that may name a task in another repo: `depends_on` and
/// `related` (DEV-386), `parent` and `children` for epics across repos
/// (DEV-1063).
const CROSS_REPO_FIELDS: [&str; 4] = ["depends_on", "related", "parent", "children"];
const CROSS_REPO_FIELD_NAMES: &str = "depends_on, related, parent or children";

/// Cross-repo references (DEV-386) go only in [`CROSS_REPO_FIELDS`],
/// and a new one must name a task that resolves. Existing ones stay as
/// they are, resolved or not, so they never block unrelated edits. Under
/// the storage locks they come from what was resolved before (DEV-815).
fn validate_cross_repo(local_root: &Path, previous: &TaskRelationships, candidate: &TaskRelationships, resolver: Resolver<'_>) -> LoTaRResult<()> {
    let external = |values: Vec<&String>| values.into_iter().filter_map(|raw| crate::services::external_tasks::canonical(raw)).collect::<BTreeSet<_>>();
    // Every reference the cache misses is recorded before the write tries
    // again, so it needs one more attempt, not one per reference.
    let mut missed = None;
    for ((field, old), (_, new)) in field_values(previous).into_iter().zip(field_values(candidate)) {
        let old = external(old);
        for reference in external(new).difference(&old) {
            if !CROSS_REPO_FIELDS.contains(&field) {
                return Err(invalid(format!("Task '{reference}' in another repo can only be in {CROSS_REPO_FIELD_NAMES}, not {field}")));
            }
            match resolver.resolve(local_root, reference) {
                Ok(found) => found.map_err(|reason| invalid(format!("Cross-repo task '{reference}' is unresolved: {reason}")))?,
                Err(error) => missed = Some(error),
            }
        }
    }
    missed.map_or(Ok(()), Err)
}

/// Add, remove or move a reference to a task in another repo (DEV-386):
/// only the source task changes; the other repo is never written.
fn mutate_cross_repo(storage: &Storage, request: &RelationshipMutationRequest, reference: &str) -> LoTaRResult<RelationshipMutationResponse> {
    let field_name = |field: RelationshipField| match field {
        RelationshipField::DependsOn => Ok("depends_on"),
        RelationshipField::Related => Ok("related"),
        RelationshipField::Parent => Ok("parent"),
        RelationshipField::Children => Ok("children"),
        _ => Err(invalid(format!("Task '{reference}' in another repo can only be in {CROSS_REPO_FIELD_NAMES}"))),
    };
    let field = field_name(request.kind)?;
    let from = match (request.operation, request.from_kind) {
        (RelationshipOperation::ChangeKind, Some(from)) if from == request.kind => return Err(invalid("change_kind requires a different kind")),
        (RelationshipOperation::ChangeKind, Some(from)) => Some(field_name(from)?),
        (RelationshipOperation::ChangeKind, None) => return Err(invalid("change_kind requires from_kind")),
        (_, Some(_)) => return Err(invalid("from_kind is only valid for change_kind")),
        (_, None) => None,
    };
    if request.expected_current.is_some() && field != "parent" {
        return Err(invalid("expected_current is only valid for parent, children, or duplicate_of"));
    }
    if request.operation != RelationshipOperation::Remove {
        crate::services::external_tasks::resolve(&storage.root_path, reference)
            .map_err(|reason| invalid(format!("Cross-repo task '{reference}' is unresolved: {reason}")))?;
    }
    let cache = RelationshipCache::warm(storage, &TaskRelationships::default());
    with_cache(&cache, |cache| {
        let external = external_locks(storage, cache)?;
        let mut txn = MultiFileTransaction::begin_all(&storage.root_path, &[])?;
        let inventory = external.load(storage)?;
        let source = inventory.active_local(&storage.root_path, &request.source)?;
        let mut tasks = BTreeMap::new();
        let same = |raw: &String| crate::services::external_tasks::canonical(raw).as_deref() == Some(reference);
        if field == "parent" && request.operation != RelationshipOperation::Remove {
            let current = inventory.active_task(&source)?.relationships.parent.filter(|current| !same(current));
            if let Some(current) = current {
                let local = crate::services::external_tasks::canonical(&current).is_none();
                let current_key = crate::services::external_tasks::canonical(&current).unwrap_or_else(|| inventory.key(&current));
                let expected =
                    request.expected_current.as_deref().map(|raw| crate::services::external_tasks::canonical(raw).unwrap_or_else(|| inventory.key(raw)));
                match expected {
                    None => return Err(invalid("Scalar relationship replacement requires expected_current")),
                    Some(expected) if expected != current_key => return Err(invalid("Expected current relationship is stale or conflicting")),
                    Some(_) => {}
                }
                // A parent in this repo also loses the child from its
                // `children`, as when one local parent replaces another.
                if local {
                    apply_edge(&inventory, &storage.root_path, &mut tasks, &field_edge(source.clone(), current_key, RelationshipField::Parent), false, None)?;
                }
            }
        }
        let task = edited_task(&mut tasks, &inventory, &source)?;
        if let Some(from) = from
            && !cross_repo_remove(&mut task.relationships, from, &same)
        {
            return Err(invalid("The relationship to change no longer exists"));
        }
        if request.operation == RelationshipOperation::Remove {
            cross_repo_remove(&mut task.relationships, field, &same);
        } else if field == "parent" {
            task.relationships.parent = Some(reference.to_string());
        } else {
            let list = cross_repo_values(&mut task.relationships, field);
            if !list.iter().any(same) {
                list.push(reference.to_string());
            }
        }
        let changed_tasks = stage_tasks(&mut txn, storage, &inventory, tasks)?;
        let changed = !changed_tasks.is_empty();
        let locks = txn.commit_retaining_locks_checked(|| external.verify(storage))?;
        let revision = external.scan(storage)?.inventory.revision;
        drop(locks);
        drop(external);
        emit_counterparts(storage, &changed_tasks);
        Ok(RelationshipMutationResponse { changed, changed_tasks, revision })
    })
}

fn cross_repo_values<'a>(rel: &'a mut TaskRelationships, field: &str) -> &'a mut Vec<String> {
    match field {
        "depends_on" => &mut rel.depends_on,
        "children" => &mut rel.children,
        _ => &mut rel.related,
    }
}

/// Drop the cross-repo reference `same` matches from `field`; whether it was there.
fn cross_repo_remove(rel: &mut TaskRelationships, field: &str, same: &dyn Fn(&String) -> bool) -> bool {
    if field == "parent" {
        let found = rel.parent.as_ref().is_some_and(same);
        if found {
            rel.parent = None;
        }
        return found;
    }
    let list = cross_repo_values(rel, field);
    let before = list.len();
    list.retain(|raw| !same(raw));
    list.len() != before
}

fn stage_tasks(txn: &mut MultiFileTransaction, storage: &Storage, inventory: &Inventory, tasks: BTreeMap<String, Task>) -> LoTaRResult<Vec<String>> {
    txn.ensure_no_unexpected_projects()?;
    let mut changed = Vec::new();
    for (id, mut task) in tasks {
        let record = inventory.unique(&id).ok_or_else(|| invalid(format!("Ambiguous task '{id}'")))?;
        let previous = record.task.as_ref().ok_or_else(|| invalid(format!("Relationship task '{id}' is unreadable")))?;
        let relationships_changed = previous.relationships != task.relationships;
        if !relationships_changed && previous.history == task.history {
            continue;
        }
        let parsed = TaskId::parse(&id).map_err(|e| invalid(format!("Invalid relationship task '{id}': {e}")))?;
        txn.ensure_covers(std::slice::from_ref(&parsed.project))?;
        // Reciprocal links write both tasks; an archived one stays read-only.
        crate::storage::operations::ensure_writable(&record.root.join(&parsed.project), &record.path, &id)?;
        if relationships_changed {
            task.modified = time::now_rfc3339();
            if let Some(change) = super::relationship_history::change(&previous.relationships, &task.relationships) {
                task.history.push(TaskChangeLogEntry {
                    extra: Default::default(),
                    at: task.modified.clone(),
                    actor: crate::utils::identity::resolve_current_user_for_project(Some(&storage.root_path), Some(&parsed.project)),
                    changes: vec![change],
                });
            }
        }
        let relative = record.path.strip_prefix(canonical_root(&storage.root_path)).map_err(|_| invalid("Cross-root relationship staging refused"))?;
        txn.stage(&storage.root_path.join(relative), serde_yaml_ng::to_string(&task)?)?;
        changed.push(id);
    }
    Ok(changed)
}

/// Counterparts are API events only: reciprocal maintenance must not recurse
/// through automation (and events must never be sent before commit).
pub(crate) fn emit_counterparts(storage: &Storage, ids: &[String]) {
    if ids.is_empty() {
        return;
    }
    let Ok(inventory) = Inventory::load(storage) else {
        return;
    };
    let sprint_lookup = crate::services::task_service::TaskService::load_sprint_lookup(storage);
    for id in ids {
        if let Some(record) = inventory.unique(id)
            && let Some(mut task) = record.task.as_deref().cloned()
            && let Ok(TaskId { project, .. }) = TaskId::parse(id)
        {
            let config = crate::services::task_service::TaskService::resolve_config_for_project(&record.root, &project);
            crate::services::task_service::TaskService::ensure_task_defaults(&mut task, &config, false);
            let dto = crate::services::task_service::TaskService::to_dto(id, task, Some(&sprint_lookup), &config, Timestamp::now());
            let actor = crate::utils::identity::resolve_current_user_for_project(Some(&storage.root_path), Some(&project));
            crate::api_events::emit_task_updated(&dto, actor.as_deref());
        }
    }
}

pub fn mutate(storage: &Storage, request: &RelationshipMutationRequest) -> LoTaRResult<RelationshipMutationResponse> {
    let cross_repo =
        crate::services::external_tasks::canonical(&request.target).or_else(|| crate::services::external_tasks::qualify(&storage.root_path, &request.target));
    if let Some(reference) = cross_repo {
        return mutate_cross_repo(storage, request, &reference);
    }
    let cache = RelationshipCache::warm(storage, &TaskRelationships::default());
    with_cache(&cache, |cache| {
        let external = external_locks(storage, cache)?;
        let mut txn = MultiFileTransaction::begin_all(&storage.root_path, &[])?;
        let inventory = external.load(storage)?;
        let source = if request.operation == RelationshipOperation::Remove {
            inventory.key(&request.source)
        } else {
            inventory.active_local(&storage.root_path, &request.source)?
        };
        let target = if request.operation == RelationshipOperation::Remove {
            inventory.key(&request.target)
        } else {
            inventory.active_local(&storage.root_path, &request.target)?
        };
        let request_source = source.clone();
        let e = field_edge(source.clone(), target.clone(), request.kind);
        let before: BTreeSet<_> = inventory.assertions().keys().cloned().collect();
        let mut after = before.clone();
        let mut removals = Vec::new();
        if request.operation == RelationshipOperation::ChangeKind {
            let from = request.from_kind.ok_or_else(|| invalid("change_kind requires from_kind"))?;
            if from == request.kind {
                return Err(invalid("change_kind requires a different kind"));
            }
            let old = field_edge(source, target, from);
            if !after.remove(&old) {
                return Err(invalid("The relationship to change no longer exists"));
            }
            removals.push(old);
        } else if request.from_kind.is_some() {
            return Err(invalid("from_kind is only valid for change_kind"));
        }
        if request.operation == RelationshipOperation::Remove {
            after.remove(&e);
            removals.push(e.clone());
        } else {
            // The graph leaves out a parent in another repo (DEV-1063), so
            // it would be overwritten unseen: it is removed first instead.
            if e.2 == RelationshipKind::Hierarchy
                && let Some(external) = inventory
                    .unique(&e.1)
                    .and_then(|record| record.task.as_ref())
                    .and_then(|task| task.relationships.parent.as_deref())
                    .and_then(crate::services::external_tasks::canonical)
            {
                return Err(invalid(format!("{} has the parent {external} in another repo; remove it first", e.1)));
            }
            if matches!(e.2, RelationshipKind::Hierarchy | RelationshipKind::Duplicate) {
                let current: Vec<_> = after
                    .iter()
                    .filter(|other| other.2 == e.2 && if e.2 == RelationshipKind::Hierarchy { other.1 == e.1 } else { other.0 == e.0 })
                    .cloned()
                    .collect();
                let expected = request.expected_current.as_deref().map(|p| inventory.key(p));
                let current_target = current.first().map(|old| if e.2 == RelationshipKind::Hierarchy { old.0.clone() } else { old.1.clone() });
                if current.len() > 1 || (expected.is_some() && expected != current_target) {
                    return Err(invalid("Expected current relationship is stale or conflicting"));
                }
                if current.first().is_some_and(|old| *old != e) {
                    if expected.is_none() {
                        return Err(invalid("Scalar relationship replacement requires expected_current"));
                    }
                    for old in current {
                        after.remove(&old);
                        removals.push(old);
                    }
                }
            } else if request.expected_current.is_some() {
                return Err(invalid("expected_current is only valid for parent, children, or duplicate_of"));
            }
            after.insert(e.clone());
        }
        validate_additions(&inventory, &storage.root_path, &before, &after)?;
        let mut tasks = BTreeMap::new();
        for old in removals {
            apply_edge(&inventory, &storage.root_path, &mut tasks, &old, false, None)?;
        }
        if request.operation != RelationshipOperation::Remove && !before.contains(&e) {
            let focused = request_source.as_str();
            let only_owner = (!reciprocal_links(&storage.root_path, focused)).then_some(focused);
            apply_edge(&inventory, &storage.root_path, &mut tasks, &e, true, only_owner)?;
        }
        let changed_tasks = stage_tasks(&mut txn, storage, &inventory, tasks)?;
        let changed = !changed_tasks.is_empty();
        let locks = txn.commit_retaining_locks_checked(|| external.verify(storage))?;
        let revision = external.scan(storage)?.inventory.revision;
        drop(locks);
        drop(external);
        emit_counterparts(storage, &changed_tasks);
        Ok(RelationshipMutationResponse { changed, changed_tasks, revision })
    })
}

fn repair_plan(storage: &Storage, inventory: &Inventory, project: Option<&str>) -> LoTaRResult<BTreeMap<String, Task>> {
    let assertions = inventory.assertions();
    let one_sided_projects = one_sided_projects(inventory);
    let edges: BTreeSet<_> = assertions.keys().cloned().collect();
    let conflicting = conflicting_edges(&edges);
    let conflicted_tasks: BTreeSet<_> = conflicting.iter().flat_map(|e| [&e.0, &e.1]).collect();
    let mut tasks = BTreeMap::new();
    // Unknown assertions elsewhere could conceal a parent conflict or cycle.
    if inventory.records.keys().any(|id| matches!(inventory.state(id), "ambiguous" | "unreadable")) {
        return Ok(tasks);
    }
    for e in &edges {
        if project.is_some_and(|p| ![&e.0, &e.1].iter().any(|id| TaskId::parse(id).is_ok_and(|id| id.project == p))) {
            continue;
        }
        if inventory.active_local(&storage.root_path, &e.0).is_err()
            || inventory.active_local(&storage.root_path, &e.1).is_err()
            || conflicting.contains(e)
            || conflicted_tasks.contains(&e.0)
            || conflicted_tasks.contains(&e.1)
        {
            continue;
        }
        let skip_missing = one_sided(&one_sided_projects, e);
        for (owner, field, target) in mirrors(e) {
            if skip_missing && !assertions[e].iter().any(|p| p.task_id == owner && p.field == field) {
                continue;
            }
            let task = edited_task(&mut tasks, inventory, &owner)?;
            repair_assertion(&mut task.relationships, field, &target, inventory);
        }
    }
    retain_changed(&mut tasks, inventory);
    Ok(tasks)
}

fn selected_repair_plan(
    storage: &Storage,
    inventory: &Inventory,
    request: &RelationshipRepairRequest,
    resolver: Option<Resolver<'_>>,
) -> LoTaRResult<BTreeMap<String, Task>> {
    if request.issue_ids.is_empty() {
        let project = request.project.as_deref();
        let mut tasks = repair_plan(storage, inventory, project)?;
        compact_history(inventory, project, &mut tasks);
        return Ok(tasks);
    }
    let (issues, actions) = inspect_actions(inventory, resolver, &in_project(request.project.as_deref()))?;
    let scoped: BTreeSet<_> = scoped_issues(issues, request.project.as_deref()).into_iter().map(|issue| issue.id).collect();
    let mut tasks = BTreeMap::new();
    let mut selected = BTreeSet::new();
    for id in &request.issue_ids {
        if !scoped.contains(id) {
            // Unlooked-up issues of other repos' tickets are never safe.
            if resolver.is_none() {
                return Err(invalid(format!(
                    "Relationship issue '{id}' is unknown, stale, out of scope, or unsafe for automatic repair; refresh diagnostics and preview again"
                )));
            }
            return Err(invalid(format!("Unknown, stale, or out-of-scope relationship issue '{id}'; refresh diagnostics and preview again")));
        }
        let action = actions.get(id).ok_or_else(|| invalid(format!("Relationship issue '{id}' is unsafe for automatic repair")))?;
        selected.insert(action);
    }
    for action in selected {
        let (owner, _, _) = action.assertion();
        inventory.active_local(&storage.root_path, owner)?;
        let task = edited_task(&mut tasks, inventory, owner)?;
        action.apply(&mut task.relationships, inventory);
    }
    retain_changed(&mut tasks, inventory);
    Ok(tasks)
}

fn compact_history(inventory: &Inventory, project: Option<&str>, tasks: &mut BTreeMap<String, Task>) {
    for (id, records) in &inventory.records {
        let [record] = records.as_slice() else {
            continue;
        };
        let Some(previous) = &record.task else {
            continue;
        };
        let Ok(parsed) = TaskId::parse(id) else {
            continue;
        };
        if record.root != inventory.local_root
            || project.is_some_and(|project| project != parsed.project)
            || previous.deleted_at.is_some()
            || previous.moved_to.is_some()
            || crate::storage::operations::ensure_writable(&record.root.join(&parsed.project), &record.path, id).is_err()
        {
            continue;
        }
        if let Some(history) = compacted_history(&previous.history) {
            tasks.entry(id.clone()).or_insert_with(|| Task::clone(previous)).history = history;
        }
    }
}

/// `history` with legacy relationship snapshots compacted and the
/// `comment_added` markers dropped (DEV-1035: the comment carries its own time
/// and author); `None` when nothing changes.
fn compacted_history(history: &[TaskChangeLogEntry]) -> Option<Vec<TaskChangeLogEntry>> {
    let mut changed = false;
    let compacted = history
        .iter()
        .filter_map(|entry| {
            let changes: Vec<_> = entry
                .changes
                .iter()
                .filter(|change| change.field != "comment_added")
                .map(|change| super::history_compaction::compact_legacy_change(change).unwrap_or_else(|| change.clone()))
                .collect();
            if changes != entry.changes {
                changed = true;
            }
            (!changes.is_empty() || entry.changes.is_empty()).then(|| TaskChangeLogEntry { changes, ..entry.clone() })
        })
        .collect();
    changed.then_some(compacted)
}

/// The edited copy of `id` in `tasks`, taken from the inventory on first use.
fn edited_task<'a>(tasks: &'a mut BTreeMap<String, Task>, inventory: &Inventory, id: &str) -> LoTaRResult<&'a mut Task> {
    Ok(match tasks.entry(id.to_string()) {
        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::btree_map::Entry::Vacant(entry) => entry.insert(inventory.active_task(id)?),
    })
}

/// Keeps only tasks whose relationships differ from the stored copy; a task the
/// inventory no longer resolves stays, so staging reports it.
fn retain_changed(tasks: &mut BTreeMap<String, Task>, inventory: &Inventory) {
    tasks.retain(|id, task| inventory.unique(id).and_then(|record| record.task.as_ref()).is_none_or(|previous| previous.relationships != task.relationships));
}

fn repair_issues(inventory: &Inventory, request: &RelationshipRepairRequest) -> LoTaRResult<Vec<RelationshipIssue>> {
    Ok(scoped_issues(inspect(inventory, &in_project(request.project.as_deref()))?, request.project.as_deref())
        .into_iter()
        .filter(|issue| request.issue_ids.is_empty() || request.issue_ids.contains(&issue.id))
        .collect())
}

pub fn repair(storage: &Storage, request: &RelationshipRepairRequest) -> LoTaRResult<RelationshipRepairResponse> {
    validate_scope(storage, request.project.as_deref())?;
    if !request.apply {
        let inventory = snapshot_inventory(storage, request.project.as_deref())?;
        let tasks = selected_repair_plan(storage, &inventory, request, Some(Resolver::Direct))?;
        return Ok(RelationshipRepairResponse {
            applied: false,
            changed_tasks: tasks.into_keys().collect(),
            revision: repair_revision(&inventory, request),
            issues: repair_issues(&inventory, request)?,
        });
    }
    let expected = request.revision.as_deref().ok_or_else(|| invalid("Repair application requires the preview revision"))?;
    let cache = RelationshipCache::warm(storage, &TaskRelationships::default());
    with_cache(&cache, |cache| {
        let external = external_locks(storage, cache)?;
        let mut txn = MultiFileTransaction::begin_all(&storage.root_path, &[])?;
        validate_scope(storage, request.project.as_deref())?;
        let inventory = external.load(storage)?;
        if expected != repair_revision(&inventory, request) {
            return Err(invalid("Relationship repair preview is stale or has a different scope; preview again"));
        }
        // Other repos' tickets are not looked up under the locks: their
        // issues are never safe to repair (DEV-815).
        let tasks = selected_repair_plan(storage, &inventory, request, None)?;
        let changed_tasks = stage_tasks(&mut txn, storage, &inventory, tasks)?;
        let locks = txn.commit_retaining_locks_checked(|| external.verify(storage))?;
        let scan = external.scan(storage)?;
        drop(locks);
        drop(external);
        let inventory = scan.finish()?;
        emit_counterparts(storage, &changed_tasks);
        Ok(RelationshipRepairResponse {
            applied: true,
            changed_tasks,
            revision: repair_revision(&inventory, request),
            issues: repair_issues(&inventory, request)?,
        })
    })
}

fn repair_revision(inventory: &Inventory, request: &RelationshipRepairRequest) -> String {
    let ids: BTreeSet<_> = request.issue_ids.iter().collect();
    let scope = serde_json::to_string(&(&request.project, ids)).expect("strings always serialize to JSON");
    blake3::hash(format!("{}:{scope}", inventory.revision).as_bytes()).to_hex().to_string()
}

/// Incoming `blocks` is authoritative even before repair. Caller-supplied
/// depends_on is included for freshly projected, not-yet-persisted DTOs.
pub fn blocked_dependencies(storage: &Storage, id: &str, declared: &[String]) -> LoTaRResult<Vec<String>> {
    let graph = DependencyGraph::current(storage)?;
    let inventory = &graph.inventory;
    let key = inventory.key(id);
    let mut dependencies: BTreeSet<_> = declared.iter().map(|d| inventory.key(d)).collect();
    dependencies.extend(graph.incoming.get(&key).into_iter().flatten().cloned());
    let mut blocked = Vec::new();
    for dep in dependencies {
        if crate::services::external_tasks::parse(&dep).is_some() {
            // Unresolved counts as open (DEV-386).
            if !crate::services::external_tasks::resolve(&storage.root_path, &dep).is_ok_and(|task| task.done) {
                blocked.push(dep);
            }
            continue;
        }
        let done = match inventory.unique(&dep) {
            Some(record) if inventory.state(&dep) == "active" => task_is_done(record, &dep)?,
            _ => false,
        };
        if !done {
            blocked.push(dep);
        }
    }
    Ok(blocked)
}

/// A complete inventory and, per task, the tasks that depend on it.
struct DependencyGraph {
    root: PathBuf,
    writes: u64,
    inventory: Inventory,
    incoming: BTreeMap<String, BTreeSet<String>>,
}

thread_local! {
    /// Open: the graph [`blocked_dependencies`] last read on this thread.
    static DEPENDENCY_MEMO: RefCell<Option<Option<Rc<DependencyGraph>>>> = const { RefCell::new(None) };
}

impl DependencyGraph {
    /// The memo's graph while it is open, the root matches and this thread
    /// wrote no task since it was read; else read and keep a fresh one.
    fn current(storage: &Storage) -> LoTaRResult<Rc<Self>> {
        let writes = crate::storage::write_log::writes();
        let kept = DEPENDENCY_MEMO.with(|memo| memo.borrow().as_ref().and_then(|graph| graph.clone()));
        if let Some(graph) = kept.filter(|graph| graph.writes == writes && graph.root == storage.root_path) {
            return Ok(graph);
        }
        let inventory = snapshot_inventory(storage, None)?;
        if inventory.records.keys().any(|id| matches!(inventory.state(id), "ambiguous" | "unreadable")) {
            return Err(invalid("Dependency graph is incomplete or ambiguous"));
        }
        let mut incoming: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (source, target, kind) in inventory.assertions().into_keys() {
            if kind == RelationshipKind::Dependency {
                incoming.entry(target).or_default().insert(source);
            }
        }
        let graph = Rc::new(Self { root: storage.root_path.clone(), writes, inventory, incoming });
        DEPENDENCY_MEMO.with(|memo| {
            if let Some(kept) = memo.borrow_mut().as_mut() {
                *kept = Some(Rc::clone(&graph));
            }
        });
        Ok(graph)
    }
}

/// While open, [`blocked_dependencies`] reads the relationship inventory once
/// on this thread, and again only after the thread wrote a task: a manual
/// automation run checked each ticket with prerequisites against a fresh
/// read of every ticket, 22 s on 1100 tickets (DEV-1117). Meant for one
/// command: another process's writes stay unseen until a write here.
pub struct DependencyMemo {
    owner: bool,
}

impl DependencyMemo {
    pub fn open() -> Self {
        let owner = DEPENDENCY_MEMO.with(|memo| {
            let mut memo = memo.borrow_mut();
            memo.is_none().then(|| *memo = Some(None)).is_some()
        });
        Self { owner }
    }
}

impl Drop for DependencyMemo {
    fn drop(&mut self) {
        if self.owner {
            DEPENDENCY_MEMO.with(|memo| memo.borrow_mut().take());
        }
    }
}

fn task_is_done(record: &Record, id: &str) -> LoTaRResult<bool> {
    let project = TaskId::parse(id).map_err(|e| invalid(e.to_string()))?.project;
    let config = crate::config::resolution::config_for_project(&record.root, Some(&project))
        .map_err(|e| invalid(format!("Relationship completion policy unavailable for '{id}': {e}")))?;
    let task = record.task.as_ref().ok_or_else(|| invalid(format!("Relationship task '{id}' is unreadable")))?;
    let status = if task.status.is_empty() { config.effective_default_status().unwrap_or_default() } else { task.status.clone() };
    Ok(crate::services::completion::effective_done_statuses(&config).contains(&status.as_str().to_ascii_lowercase()))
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
#[path = "../../tests/common/dev15_relationship_cases.rs"]
mod dev15_relationship_cases;

/// Task IDs written in `text` (DEV-7): `DEV-12`, `ABC-OPS-3`. Words glued to
/// more ID characters (`DEV-12a`, `x-DEV-12`), tasks in another repo
/// (`lotar:DEV-12`) and text inside inline code or fenced code blocks do not
/// count.
pub fn mentioned_ids(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        // Drop inline code spans (`...`).
        let mut prose = String::with_capacity(line.len());
        for (index, part) in line.split('`').enumerate() {
            if index % 2 == 0 {
                prose.push_str(part);
            }
            prose.push(' ');
        }
        let is_id_char = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
        for word in prose.split(|c: char| !is_id_char(c)) {
            // `lotar:DEV-12` names a task in another repo (DEV-386).
            let before = &prose[..word.as_ptr() as usize - prose.as_ptr() as usize];
            if before.strip_suffix(':').and_then(|rest| rest.chars().next_back()).is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
                continue;
            }
            let word = word.trim_end_matches(['-', '_']);
            let Some((prefix, number)) = word.rsplit_once('-') else {
                continue;
            };
            if prefix.is_empty()
                || number.is_empty()
                || !number.chars().all(|c| c.is_ascii_digit())
                || !prefix.chars().next().is_some_and(|c| c.is_alphanumeric())
            {
                continue;
            }
            if TaskId::parse(word).is_ok() {
                found.insert(word.to_string());
            }
        }
    }
    found
}

/// DEV-7: link task `id` as `related` to tasks first mentioned in `text`
/// (mentions already in `previous` were handled when they were written).
/// Mentions of unknown, deleted or moved-away IDs, the task itself, and tasks
/// already linked to it in any way are skipped. Links are only ever added.
/// Respects `auto.link_mentions` and, for the other side,
/// `auto.reciprocal_relationships`. Returns whether anything changed.
pub(crate) fn link_mentions(storage: &Storage, id: &str, text: &str, previous: &str) -> LoTaRResult<bool> {
    let mut mentioned = mentioned_ids(text);
    if mentioned.is_empty() {
        return Ok(false);
    }
    for old in mentioned_ids(previous) {
        mentioned.remove(&old);
    }
    if mentioned.is_empty() {
        return Ok(false);
    }
    let Ok(parsed) = TaskId::parse(id) else {
        return Ok(false);
    };
    let enabled =
        crate::config::resolution::config_for_project(&storage.root_path, Some(&parsed.project)).map(|config| config.auto_link_mentions).unwrap_or(true);
    if !enabled {
        return Ok(false);
    }

    // A clone has only the projects git tracks, not local scenario projects
    // (ignored or never added): a tracked project's task links none of them,
    // or its clone reports missing links (DEV-970). Untracked tasks link each
    // other. Ask git now: it must not run under the task locks (DEV-815).
    let tracked_projects = tracked_projects(&storage.root_path, &parsed.project, &mentioned);

    let cache = RelationshipCache::warm(storage, &TaskRelationships::default());
    with_cache(&cache, |cache| {
        let external = external_locks(storage, cache)?;
        let mut txn = begin_related(&storage.root_path, &parsed.project, std::iter::once(id).chain(mentioned.iter().map(String::as_str)))?;
        let inventory = external.load(storage)?;
        let source = inventory.active_local(&storage.root_path, id)?;
        let before: BTreeSet<_> = inventory.assertions().keys().cloned().collect();
        let linked = |other: &str| before.iter().any(|e| (e.0 == source && e.1 == other) || (e.1 == source && e.0 == other));
        let only_owner = (!reciprocal_links(&storage.root_path, &source)).then_some(source.as_str());
        let project = |id: &str| TaskId::parse(id).map(|parsed| parsed.project).ok();
        // Tasks of one project share its state; a target whose project git was
        // not asked about (an ID that moved projects) is skipped.
        let same_tracking = |target: &str| match (project(&source), project(target)) {
            (Some(a), Some(b)) if a == b => true,
            (Some(a), Some(b)) => matches!((tracked_projects.get(&a), tracked_projects.get(&b)), (Some(x), Some(y)) if x == y),
            _ => false,
        };
        let mut additions = Vec::new();
        for raw in &mentioned {
            let Ok(target) = inventory.active_local(&storage.root_path, raw) else {
                continue;
            };
            if target == source || linked(&target) {
                continue;
            }
            if !same_tracking(&target) {
                continue;
            }
            // An archived task is read-only; link it only when its side is not
            // written.
            if only_owner.is_none()
                && let Some(record) = inventory.unique(&target)
                && let Ok(target_id) = TaskId::parse(&target)
                && crate::storage::operations::ensure_writable(&record.root.join(&target_id.project), &record.path, &target).is_err()
            {
                continue;
            }
            let e = field_edge(source.clone(), target, RelationshipField::Related);
            if !additions.contains(&e) {
                additions.push(e);
            }
        }
        if additions.is_empty() {
            return Ok(false);
        }
        let mut after = before.clone();
        after.extend(additions.iter().cloned());
        validate_additions(&inventory, &storage.root_path, &before, &after)?;
        let mut tasks = BTreeMap::new();
        for e in &additions {
            apply_edge(&inventory, &storage.root_path, &mut tasks, e, true, only_owner)?;
        }
        let changed = stage_tasks(&mut txn, storage, &inventory, tasks)?;
        let locks = txn.commit_retaining_locks_checked(|| external.verify(storage))?;
        drop(locks);
        drop(external);
        emit_counterparts(storage, &changed);
        Ok(!changed.is_empty())
    })
}

/// Whether git tracks each of `source`'s and the `mentioned` tasks' projects
/// under `root`. Empty when every mention is in `source`'s own project.
fn tracked_projects(root: &Path, source: &str, mentioned: &BTreeSet<String>) -> BTreeMap<String, bool> {
    let mut projects: BTreeSet<String> = mentioned.iter().filter_map(|raw| TaskId::parse(raw).ok()).map(|parsed| parsed.project).collect();
    if projects.iter().all(|project| project == source) {
        return BTreeMap::new();
    }
    projects.insert(source.to_string());
    let root = canonical_root(root);
    projects.into_iter().map(|project| (project.clone(), git_tracks(&root, &root.join(&project)))).collect()
}

/// Whether git tracks any file in the project directory `dir`, checked in
/// `root`'s repository. Outside a repository, or without git, every project
/// counts as tracked.
fn git_tracks(root: &Path, dir: &Path) -> bool {
    match crate::utils::git::git_command(root).args(["ls-files", "--"]).arg(dir).output() {
        Ok(output) if output.status.success() => !output.stdout.is_empty(),
        _ => true,
    }
}
