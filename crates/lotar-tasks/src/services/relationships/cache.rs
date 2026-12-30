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
    /// The whole of the tasks this change writes: the inventory holds rows
    /// without their texts (DEV-2441). `None` for a file that did not load.
    whole: RefCell<BTreeMap<PathBuf, Option<(blake3::Hash, Task)>>>,
    /// The compacted history of the tasks a repair looks at, `None` within
    /// for one that needs no change.
    compacted: RefCell<BTreeMap<PathBuf, Option<(blake3::Hash, CompactedHistory)>>>,
    /// Files a write under the locks needed in `whole` and `compacted`.
    unread: RefCell<BTreeSet<PathBuf>>,
    uncompacted: RefCell<BTreeSet<PathBuf>>,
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
use crate::utils::cores::on_every_core;

/// A task file and the digest of the content its row was parsed from.
pub(super) type TaskSource = (PathBuf, blake3::Hash);

type CompactedHistory = Option<Vec<TaskChangeLogEntry>>;

fn read_whole(path: &Path) -> Option<(blake3::Hash, Task)> {
    #[cfg(test)]
    slow_step();
    crate::storage::search::StorageSearch::load_with_digest(path)
}

/// What `known` holds for each of `sources`; every file it lacks, or holds
/// with other content, is noted in `missing` and the write tries again.
fn known_or_missing<T: Clone>(
    known: &RefCell<BTreeMap<PathBuf, Option<(blake3::Hash, T)>>>,
    missing: &RefCell<BTreeSet<PathBuf>>,
    sources: &[TaskSource],
) -> LoTaRResult<Vec<T>> {
    let known = known.borrow();
    let mut found = Vec::with_capacity(sources.len());
    for (path, digest) in sources {
        match known.get(path) {
            Some(Some((read, value))) if read == digest => found.push(value.clone()),
            _ => _ = missing.borrow_mut().insert(path.clone()),
        }
    }
    if found.len() == sources.len() { Ok(found) } else { Err(incomplete()) }
}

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
        if relationships.is_empty() {
            return Rc::default();
        }
        let cache = Self::warm(storage, relationships);
        cache.read_changed(storage, &TaskRelationships::default(), relationships);
        cache
    }

    /// Read the whole tasks `ids` before the locks: a write that changes only
    /// these needs one attempt.
    pub(super) fn read_ahead<'a>(&self, storage: &Storage, ids: impl IntoIterator<Item = &'a str>) {
        for raw in ids {
            let id = crate::storage::moves::current_id(&storage.root_path, raw);
            // The path as an inventory names it: under the canonical root.
            if let Ok(path) = storage.resolve_task_location(&id).map_err(drop).and_then(|location| location.file.canonicalize().map_err(drop)) {
                self.unread.borrow_mut().insert(path);
            }
        }
        self.fill();
    }

    /// [`Self::read_ahead`] for the tasks a change from `before` to `after`
    /// links or unlinks: the other side of each link is written too.
    pub(crate) fn read_changed(&self, storage: &Storage, before: &TaskRelationships, after: &TaskRelationships) {
        let refs = |rel: &TaskRelationships| -> BTreeSet<(&'static str, String)> {
            field_values(rel).into_iter().flat_map(|(field, values)| values.into_iter().map(move |raw| (field, raw.clone()))).collect()
        };
        let (before, after) = (refs(before), refs(after));
        self.read_ahead(storage, before.symmetric_difference(&after).map(|(_, raw)| raw.as_str()));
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
        let unread: Vec<PathBuf> = std::mem::take(&mut *self.unread.borrow_mut()).into_iter().collect();
        let uncompacted: Vec<PathBuf> = std::mem::take(&mut *self.uncompacted.borrow_mut()).into_iter().collect();
        let mut whole = self.whole.borrow_mut();
        let mut compacted = self.compacted.borrow_mut();
        // One read before changed since; the first read of each is finite.
        let read_again = unread.iter().any(|path| whole.contains_key(path)) || uncompacted.iter().any(|path| compacted.contains_key(path));
        let changed = !unparsed.is_empty() || !files.is_empty() || self.stale.take() || read_again;
        if !changed && unresolved.is_empty() && unmoved.is_empty() && unread.is_empty() && uncompacted.is_empty() {
            return None;
        }
        let read = on_every_core(&unread, |path| read_whole(path));
        whole.extend(unread.into_iter().zip(read));
        let read = on_every_core(&uncompacted, |path| read_whole(path).map(|(digest, task)| (digest, compacted_history(&task.history))));
        compacted.extend(uncompacted.into_iter().zip(read));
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

/// How other repos' tickets and the texts of tasks are looked up: directly,
/// or, under the storage locks, from what a [`RelationshipCache`] read before
/// them.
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

    /// The whole task of each of `sources`, in order.
    pub(super) fn whole(self, sources: &[TaskSource]) -> LoTaRResult<Vec<Task>> {
        match self {
            Self::Direct => sources.iter().map(|source| read_source(source).ok_or_else(incomplete)).collect(),
            Self::Cached(cache) => known_or_missing(&cache.whole, &cache.unread, sources),
        }
    }

    /// The history of each of `sources` compacted, `None` where that changes
    /// nothing. Only that is kept of each task: a repair looks at them all.
    pub(super) fn compacted(self, sources: &[TaskSource]) -> LoTaRResult<Vec<CompactedHistory>> {
        match self {
            Self::Direct => on_every_core(sources, |source| read_source(source).map(|task| compacted_history(&task.history)))
                .into_iter()
                .map(|history| history.ok_or_else(incomplete))
                .collect(),
            Self::Cached(cache) => known_or_missing(&cache.compacted, &cache.uncompacted, sources),
        }
    }
}

fn read_source((path, digest): &TaskSource) -> Option<Task> {
    read_whole(path).filter(|(read, _)| read == digest).map(|(_, task)| task)
}

/// The row of the task in `bytes`, read from `path`, from the process's cache:
/// a server's graph requests share one parse of each file instead of each
/// parsing every file again (DEV-1387).
fn parse_task(path: &Path, bytes: &[u8]) -> Option<Arc<TaskRow>> {
    #[cfg(test)]
    slow_step();
    crate::storage::search::StorageSearch::shared_task(path, bytes)
}

/// [`parse_task`] for each.
pub(super) fn parse_tasks(unparsed: &[(&Path, &[u8])]) -> Vec<Option<Arc<TaskRow>>> {
    on_every_core(unparsed, |(path, bytes)| parse_task(path, bytes))
}
