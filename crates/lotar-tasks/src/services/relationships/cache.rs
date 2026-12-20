//! The relationship cache: parsed tasks and resolved references, shared by one change.

use super::*;

/// What a relationship write needs that is slow to get: parsed task files,
/// other repos' tickets and the current IDs of moved tasks. Gathered
/// without the storage locks; a write
/// that finds it incomplete under them gives up its locks, fills it in and
/// tries again ([`with_cache`], DEV-815).
#[derive(Default)]
pub(crate) struct RelationshipCache {
    pub(super) parsed: RefCell<Parsed>,
    pub(super) resolved: RefCell<Resolved>,
    /// Task files a scan under the locks found changed since they were parsed.
    pub(super) unparsed: RefCell<Vec<(PathBuf, Vec<u8>)>>,
    /// Tickets in other repos a write under the locks needed and had not resolved.
    pub(super) unresolved: RefCell<BTreeSet<(PathBuf, String)>>,
    /// Task files a write reads whole under the locks ([`Self::task`]),
    /// parsed into the shared parse cache once they are released.
    pub(super) files: RefCell<BTreeSet<PathBuf>>,
    /// The ID each reference means today, from its tasks root's move stubs,
    /// with the files that lookup read.
    pub(super) moves: RefCell<BTreeMap<(PathBuf, String), (String, MoveTrace)>>,
    /// References a write under the locks needed the current ID of.
    unmoved: RefCell<BTreeSet<(PathBuf, String)>>,
    /// Cached moves this attempt used: [`Self::complete`] checks that their
    /// files still read the same under the locks.
    pub(super) used: RefCell<BTreeSet<(PathBuf, String)>>,
    /// A used move whose files changed since it was looked up.
    pub(super) stale: std::cell::Cell<bool>,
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
    pub(super) fn fill(&self) -> Option<bool> {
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
    pub(super) fn resolve(&self, root: &Path, reference: &str) -> LoTaRResult<Result<(), String>> {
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

pub(super) fn incomplete() -> LoTaRError {
    invalid("Relationship snapshot unavailable: task files or tickets in other repos kept changing while the locks were taken; retry after the writers finish")
}

/// How other repos' tickets are looked up: directly, or, under the storage
/// locks, from what a [`RelationshipCache`] resolved before them.
#[derive(Clone, Copy)]
pub(super) enum Resolver<'a> {
    Direct,
    Cached(&'a RelationshipCache),
}

impl Resolver<'_> {
    pub(super) fn resolve(self, root: &Path, reference: &str) -> LoTaRResult<Result<(), String>> {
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
pub(super) fn parse_tasks(unparsed: &[(&Path, &[u8])]) -> Vec<Option<Arc<Task>>> {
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
