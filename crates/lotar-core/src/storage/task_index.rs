//! A persistent summary of each task file (DEV-1332), so a command that
//! needs one field of every task (who names a parent, which status a task
//! has) does not parse every task file of the project.
//!
//! One index file per project folder lives in the user's cache directory
//! (`LOTAR_TASK_INDEX_DIR` overrides it), keyed by the folder's path. An
//! entry holds the file's metadata when it was read: device-independent
//! inode, size, and modification and change times in nanoseconds. A file
//! whose metadata differs is parsed again. The change time cannot be set
//! back by tools that preserve timestamps, and an atomic replace changes the
//! inode, so an edit is always seen. A file changed within
//! [`RACY_WINDOW_NS`] of being indexed is not trusted (it could change again
//! within the clock's resolution) and is read again next time.
//!
//! The index only saves work: without a cache directory, or with an index
//! that cannot be read or written, every file is parsed as before.

use crate::storage::layout::TaskFile;
use crate::storage::task::Task;
use crate::types::{Priority, TaskStatus, TaskType};
#[cfg(feature = "parallel")]
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Bump when [`TaskSummary`] or the metadata key changes: older index files
/// are then ignored and rebuilt. An index another lotar release wrote is
/// rebuilt too, since it may parse task files differently.
const INDEX_VERSION: u32 = 2;

/// Files changed this recently before they were read are read again next
/// time instead of trusted.
const RACY_WINDOW_NS: i128 = 2_000_000_000;

/// Index files not written for this long are removed.
const STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(14 * 24 * 3600);

/// The fields of a task that scans read without parsing the whole file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskSummary {
    pub title: String,
    pub status: TaskStatus,
    pub priority: Priority,
    pub task_type: TaskType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
    /// The parent the task's own `relationships.parent` names, as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The task's own `relationships.children`, as written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<String>,
    /// The newest of the task's created, modified, history and comment
    /// times (RFC 3339), for project stats (DEV-1336).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<String>,
}

impl TaskSummary {
    pub fn of(task: &Task) -> Self {
        Self {
            title: task.title.clone(),
            status: task.status.clone(),
            priority: task.priority.clone(),
            task_type: task.task_type.clone(),
            tags: task.tags.clone(),
            deleted_at: task.deleted_at.clone(),
            moved_to: task.moved_to.clone(),
            parent: task.relationships.parent.clone(),
            children: task.relationships.children.clone(),
            latest: latest_activity(task),
        }
    }

    /// A task holding only the summarized fields, for filters that read no
    /// others.
    pub fn as_task(&self) -> Task {
        let mut task = Task {
            title: self.title.clone(),
            status: self.status.clone(),
            priority: self.priority.clone(),
            task_type: self.task_type.clone(),
            tags: self.tags.clone(),
            deleted_at: self.deleted_at.clone(),
            moved_to: self.moved_to.clone(),
            ..Task::default()
        };
        task.relationships.parent = self.parent.clone();
        task.relationships.children = self.children.clone();
        task
    }
}

/// The newest parseable time among the task's created, modified, history
/// and comment times.
fn latest_activity(task: &Task) -> Option<String> {
    use crate::utils::time::Rfc3339;
    [task.created.as_str(), task.modified.as_str()]
        .into_iter()
        .chain(task.history.iter().map(|entry| entry.at.as_str()))
        .chain(task.comments.iter().map(|comment| comment.date.as_str()))
        .filter_map(|raw| crate::utils::time::parse_rfc3339(raw).ok())
        .max()
        .map(|at| at.to_rfc3339())
}

/// What identifies a file's content without reading it. The in-memory
/// parse cache trusts it the same way (DEV-1339).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileKey {
    ino: u64,
    len: u64,
    mtime_ns: i128,
    ctime_ns: i128,
}

/// Task files [`FileKey::of`] `stat`ed, on any thread.
static STAT_COUNT: AtomicU64 = AtomicU64::new(0);

/// How many task files this process `stat`ed for their key so far, for
/// tests that check a list `stat`s each file once (DEV-1346).
#[doc(hidden)]
pub fn file_key_count() -> u64 {
    STAT_COUNT.load(Ordering::Relaxed)
}

impl FileKey {
    pub(crate) fn of(path: &Path) -> Option<Self> {
        STAT_COUNT.fetch_add(1, Ordering::Relaxed);
        let meta = std::fs::metadata(path).ok()?;
        let mtime_ns = nanos(meta.modified().ok()?);
        #[cfg(unix)]
        let (ino, ctime_ns) = {
            use std::os::unix::fs::MetadataExt;
            (meta.ino(), i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()))
        };
        #[cfg(not(unix))]
        let (ino, ctime_ns) = (0, mtime_ns);
        Some(Self { ino, len: meta.len(), mtime_ns, ctime_ns })
    }

    /// Changed so shortly before `read_at` that a later write could leave the
    /// same key.
    pub(crate) fn racy(&self, read_at: i128) -> bool {
        read_at - self.mtime_ns.max(self.ctime_ns) < RACY_WINDOW_NS
    }
}

/// The keys taken in [`with_one_stat_per_file`] on one thread.
struct KeyMemo {
    /// When it began, before any key was taken.
    began: i128,
    keys: HashMap<PathBuf, Option<FileKey>>,
}

thread_local! {
    static KEY_MEMO: std::cell::RefCell<Option<KeyMemo>> = const { std::cell::RefCell::new(None) };
}

/// Run `body` with each task file `stat`ed at most once on this thread: a
/// task list matches the index and the parse cache, then scans every
/// project's summaries for epic progress, and all of it reads one key per
/// file (DEV-1346). Only for reads: a file `body` writes keeps the key it
/// had before. Nested calls share the outer one's keys.
pub fn with_one_stat_per_file<T>(body: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            if self.0 {
                KEY_MEMO.with(|memo| memo.borrow_mut().take());
            }
        }
    }
    let outermost = KEY_MEMO.with(|memo| {
        let mut memo = memo.borrow_mut();
        memo.is_none().then(|| *memo = Some(KeyMemo { began: now_ns(), keys: HashMap::new() })).is_some()
    });
    let _reset = Reset(outermost);
    body()
}

/// The time before every key [`key_of`] returns from now on was taken: when
/// [`with_one_stat_per_file`] began, else now.
pub(crate) fn read_at() -> i128 {
    KEY_MEMO.with(|memo| memo.borrow().as_ref().map(|memo| memo.began)).unwrap_or_else(now_ns)
}

/// The key of `path`: the one taken before in [`with_one_stat_per_file`],
/// else a `stat`.
pub(crate) fn key_of(path: &Path) -> Option<FileKey> {
    KEY_MEMO.with(|memo| match memo.borrow_mut().as_mut() {
        Some(memo) => *memo.keys.entry(path.to_path_buf()).or_insert_with(|| FileKey::of(path)),
        None => FileKey::of(path),
    })
}

/// The current time in nanoseconds, as [`FileKey::racy`] compares it.
pub(crate) fn now_ns() -> i128 {
    nanos(SystemTime::now())
}

fn nanos(time: SystemTime) -> i128 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    key: FileKey,
    summary: TaskSummary,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct IndexFile {
    version: u32,
    #[serde(default)]
    lotar: String,
    /// By path below the project folder (`12.yml`, `@archive/web/3.yml`).
    entries: HashMap<String, Entry>,
}

/// Where index files are kept; `None` keeps no index.
fn index_dir() -> Option<PathBuf> {
    match std::env::var("LOTAR_TASK_INDEX_DIR") {
        Ok(dir) if !dir.trim().is_empty() => Some(PathBuf::from(dir)),
        // Unit tests never touch the user's cache directory.
        _ if cfg!(test) => None,
        _ => Some(dirs::cache_dir()?.join("lotar").join("task-index")),
    }
}

fn index_path(dir: &Path, project_dir: &Path) -> PathBuf {
    let canonical = project_dir.canonicalize().unwrap_or_else(|_| project_dir.to_path_buf());
    dir.join(format!("{}.json", blake3::hash(canonical.as_os_str().as_encoded_bytes()).to_hex()))
}

fn load(path: &Path) -> IndexFile {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<IndexFile>(&bytes).ok())
        .filter(|index| index.version == INDEX_VERSION && index.lotar == env!("CARGO_PKG_VERSION"))
        .unwrap_or_default()
}

/// Write `index` atomically; a failure leaves the old one (or none).
fn store(dir: &Path, path: &Path, index: &IndexFile) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(index) else {
        return;
    };
    // Unique per write: `lotar serve` threads update one index at once (DEV-1333).
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let temp = path.with_extension(format!("{}.{}.tmp", std::process::id(), WRITES.fetch_add(1, Ordering::Relaxed)));
    if std::fs::write(&temp, bytes).is_ok() && std::fs::rename(&temp, path).is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    prune(dir);
}

/// Remove index files of project folders not read for [`STALE_AFTER`]
/// (test workspaces, deleted checkouts), at most once a day.
fn prune(dir: &Path) {
    let marker = dir.join(".pruned");
    let recent = std::fs::metadata(&marker)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age < std::time::Duration::from_secs(24 * 3600));
    if recent || std::fs::write(&marker, b"").is_err() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let old = entry.metadata().and_then(|meta| meta.modified()).ok().and_then(|at| at.elapsed().ok()).is_some_and(|age| age > STALE_AFTER);
        if old && path.extension().is_some_and(|ext| ext == "json" || ext == "tmp") {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The summary of each of `files` (one project folder's, from
/// [`crate::storage::layout::task_files`]), in order: from the index when the
/// file is unchanged, else parsed (and indexed). `None` for a file that
/// cannot be read or parsed, as [`crate::storage::search::StorageSearch::load_task_file`]
/// skips it.
pub fn summaries(project_dir: &Path, files: &[TaskFile]) -> Vec<Option<TaskSummary>> {
    keyed_summaries(project_dir, files).summaries.into_iter().map(|(_, summary)| summary).collect()
}

/// [`summaries`] with the metadata key each file had when it was looked up.
pub(crate) struct KeyedSummaries {
    /// When the keys were taken, before any of them, for [`FileKey::racy`].
    pub read_at: i128,
    pub summaries: Vec<(Option<FileKey>, Option<TaskSummary>)>,
}

/// [`summaries`], keeping each file's key, so a caller that loads the files
/// next does not `stat` them again (DEV-1346). Each file is `stat`ed once,
/// on this thread: a list of index hits is a `stat` and a lookup per file,
/// which costs less than handing it to rayon. Only files that must be
/// parsed fan out.
pub(crate) fn keyed_summaries(project_dir: &Path, files: &[TaskFile]) -> KeyedSummaries {
    let dir = index_dir();
    let path = dir.as_deref().map(|dir| index_path(dir, project_dir));
    let mut index = path.as_deref().map(load).unwrap_or_default();
    let read_at = read_at();

    let relative = |file: &TaskFile| file.path.strip_prefix(project_dir).unwrap_or(&file.path).to_string_lossy().replace('\\', "/");
    let mut found: Vec<(String, Option<FileKey>, Option<TaskSummary>)> = files
        .iter()
        .map(|file| {
            let name = relative(file);
            let key = key_of(&file.path);
            let hit = key.and_then(|key| index.entries.get(&name).filter(|entry| entry.key == key && !key.racy(read_at)).map(|entry| entry.summary.clone()));
            (name, key, hit)
        })
        .collect();
    let misses: Vec<usize> = found.iter().enumerate().filter(|(_, (_, _, hit))| hit.is_none()).map(|(at, _)| at).collect();
    let parse = |&at: &usize| {
        let file: &TaskFile = &files[at];
        crate::storage::search::StorageSearch::load_task_file_shared_keyed(&file.path, found[at].1, read_at).map(|task| TaskSummary::of(&task))
    };
    #[cfg(feature = "parallel")]
    let parsed: Vec<Option<TaskSummary>> = if misses.len() > 1 { misses.par_iter().map(parse).collect() } else { misses.iter().map(parse).collect() };
    #[cfg(not(feature = "parallel"))]
    let parsed: Vec<Option<TaskSummary>> = misses.iter().map(parse).collect();

    // Entries of files this scan could have seen but did not are gone.
    let scanned_archive = files.iter().any(|file| file.archived);
    let scanned_active = files.iter().any(|file| !file.archived) || files.is_empty();
    let seen: std::collections::HashSet<&str> = found.iter().map(|(name, ..)| name.as_str()).collect();
    let before = index.entries.len();
    index.entries.retain(|name, _| {
        let archived = name.starts_with(&format!("{}/", crate::storage::layout::ARCHIVE_DIR));
        seen.contains(name.as_str()) || (archived && !scanned_archive) || (!archived && !scanned_active)
    });
    let mut changed = index.entries.len() != before;

    for (at, summary) in misses.into_iter().zip(parsed) {
        let (name, key, slot) = &mut found[at];
        match (*key, &summary) {
            (Some(key), Some(summary)) if !key.racy(read_at) => {
                index.entries.insert(name.clone(), Entry { key, summary: summary.clone() });
                changed = true;
            }
            _ => changed |= index.entries.remove(name.as_str()).is_some(),
        }
        *slot = summary;
    }
    if changed && let (Some(dir), Some(path)) = (dir.as_deref(), path.as_deref()) {
        index.version = INDEX_VERSION;
        index.lotar = env!("CARGO_PKG_VERSION").to_string();
        store(dir, path, &index);
    }
    KeyedSummaries { read_at, summaries: found.into_iter().map(|(_, key, summary)| (key, summary)).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_changed_within_the_window_is_racy() {
        let key = FileKey { ino: 1, len: 1, mtime_ns: 10_000_000_000, ctime_ns: 10_000_000_000 };
        assert!(key.racy(11_000_000_000));
        assert!(!key.racy(12_000_000_001));
    }

    /// DEV-1333: `lotar serve` threads update one project's index at once.
    #[test]
    fn concurrent_stores_of_one_index_leave_a_loadable_index() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("project.json");
        std::thread::scope(|scope| {
            for thread in 0..8_usize {
                let (dir, path) = (dir.path(), path.as_path());
                scope.spawn(move || {
                    for round in 0..50_usize {
                        let mut index = IndexFile { version: INDEX_VERSION, lotar: env!("CARGO_PKG_VERSION").to_string(), ..IndexFile::default() };
                        for n in 0..(1 + (thread * 50 + round) % 400) {
                            let key = FileKey { ino: n as u64, len: 1, mtime_ns: 0, ctime_ns: 0 };
                            let summary = TaskSummary { title: format!("thread {thread} round {round} task {n}"), ..TaskSummary::default() };
                            index.entries.insert(format!("{n}.yml"), Entry { key, summary });
                        }
                        store(dir, path, &index);
                        // Whichever thread wrote last, the index holds one whole write.
                        assert!(!load(path).entries.is_empty(), "the index loads after a concurrent write");
                    }
                });
            }
        });
        assert!(!load(&path).entries.is_empty(), "the index written last loads");
        let leftovers: Vec<_> =
            std::fs::read_dir(dir.path()).expect("read dir").flatten().filter(|entry| entry.path().extension().is_some_and(|ext| ext == "tmp")).collect();
        assert!(leftovers.is_empty(), "no temp files left: {leftovers:?}");
    }
}
