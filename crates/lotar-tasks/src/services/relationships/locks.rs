//! Read snapshots: advisory read locks over every tasks folder a check reads.

use super::*;

pub(super) struct ReadSnapshot {
    _locks: Vec<crate::storage::safety::StorageLock>,
    pub(super) projects: BTreeMap<PathBuf, Vec<String>>,
}

impl ReadSnapshot {
    #[cfg(test)]
    pub(super) fn load(&self, storage: &Storage) -> LoTaRResult<Inventory> {
        self.scan(storage)?.finish()
    }

    /// The task files as they are under the locks, read and hashed; parsed
    /// by [`Scan::finish`] once the locks are released.
    pub(super) fn scan(&self, storage: &Storage) -> LoTaRResult<Scan> {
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
    pub(super) fn load(&self, storage: &Storage) -> LoTaRResult<Inventory> {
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
    pub(super) fn scan(&self, storage: &Storage) -> LoTaRResult<Scan> {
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

    pub(super) fn resolver(&self) -> Resolver<'_> {
        Resolver::Cached(&self.1)
    }
}

pub(super) fn canonical_root(root: &Path) -> PathBuf {
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf())
}

pub(super) fn roots(storage: &Storage) -> LoTaRResult<Vec<PathBuf>> {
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
pub(super) fn read_lock(path: &Path, busy: &mut bool) -> LoTaRResult<crate::storage::safety::StorageLock> {
    let file = read_lock_with(path, busy, FileExt::try_lock_shared)?;
    Ok(crate::storage::safety::StorageLock::tracked(file, path.to_path_buf()))
}

pub(super) fn read_lock_with(path: &Path, busy: &mut bool, acquire: impl FnOnce(&File) -> std::io::Result<()>) -> LoTaRResult<File> {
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
        *busy = crate::storage::safety::is_lock_contention(&e, fs2::lock_contended_error().raw_os_error());
        invalid(format!("Relationship snapshot unavailable: lock {} is busy or unsupported: {e}", path.display()))
    })?;
    Ok(file)
}

pub(super) fn snapshot_locks(storage: &Storage) -> LoTaRResult<ReadSnapshot> {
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

pub(super) fn snapshot_locks_with_wait(storage: &Storage, mut wait: impl FnMut(Duration)) -> LoTaRResult<ReadSnapshot> {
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
