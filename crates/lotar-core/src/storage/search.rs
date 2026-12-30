use crate::storage::TaskFilter;
use crate::storage::filter::DeletionFilter;
use crate::storage::locator::StorageLocator;
use crate::storage::task::Task;
use crate::storage::task_index::{FileKey, TaskSummary};
use crate::storage::task_row::{RowFields, TaskRow};
use crate::types::{Priority, TaskStatus, TaskType};
#[cfg(feature = "parallel")]
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

/// What a task file was parsed to, with the digest of the content it was parsed
/// from and the file's metadata key when it was read. A file whose key is
/// unchanged, and was not changed within the racy window before that read, is
/// not read again: the key's inode and change time see atomic replacements,
/// equal-size edits and preserved modification times, as for the persistent
/// task index (DEV-1332). Lists in a long-running `lotar serve` then cost a
/// `stat` per task instead of reading every file (DEV-1339). Otherwise the
/// content is read and compared by digest, so an unchanged file still skips
/// YAML parsing. The digest stands in for the text, which a server serving
/// several folders would otherwise hold in full a second time (DEV-1340).
struct Cached<T> {
    key: Option<FileKey>,
    read_at: i128,
    digest: blake3::Hash,
    task: Arc<T>,
}

/// Parsed files by path. When full it is emptied rather than tracking which
/// entry was used last: filling it again costs one parse per file.
struct ParseCache<T> {
    entries: RwLock<HashMap<Arc<Path>, Cached<T>>>,
    max: usize,
}

impl<T> ParseCache<T> {
    fn new(max: usize) -> Self {
        Self { entries: RwLock::new(HashMap::new()), max }
    }

    /// What `path` was parsed to when the file's `key` is the one it was
    /// cached under, outside its racy window; no file access.
    fn by_key(&self, path: &Path, key: Option<FileKey>) -> Option<Arc<T>> {
        let key = key?;
        let entries = self.entries.read().ok()?;
        entries.get(path).filter(|hit| hit.key == Some(key) && !key.racy(hit.read_at)).map(|hit| Arc::clone(&hit.task))
    }

    /// What `path` was parsed to from content with `digest`.
    fn by_digest(&self, path: &Path, digest: blake3::Hash) -> Option<Arc<T>> {
        let entries = self.entries.read().ok()?;
        entries.get(path).filter(|hit| hit.digest == digest).map(|hit| Arc::clone(&hit.task))
    }

    /// [`Self::by_digest`] for content read at `read_at` with metadata `key`,
    /// which the entry then answers to.
    fn refresh(&self, path: &Path, digest: blake3::Hash, key: Option<FileKey>, read_at: i128) -> Option<Arc<T>> {
        let mut entries = self.entries.write().ok()?;
        let hit = entries.get_mut(path).filter(|hit| hit.digest == digest)?;
        hit.key = key;
        hit.read_at = read_at;
        Some(Arc::clone(&hit.task))
    }

    fn remember(&self, path: Arc<Path>, entry: Cached<T>) {
        if let Ok(mut entries) = self.entries.write() {
            if entries.len() >= self.max && !entries.contains_key(&path) {
                entries.clear();
            }
            // Removed first: an insert would keep the old key's own path.
            entries.remove(&path);
            entries.insert(path, entry);
        }
    }

    fn clear(&self) {
        if let Ok(mut entries) = self.entries.write() {
            entries.clear();
        }
    }
}

/// The row of every task file read (DEV-2441): without the texts, which grow
/// with every closed ticket. The bound only stops pathological workspaces.
/// Read-mostly: parallel searches take shared read locks for cache hits.
fn row_cache() -> &'static ParseCache<TaskRow> {
    static CACHE: OnceLock<ParseCache<TaskRow>> = OnceLock::new();
    CACHE.get_or_init(|| ParseCache::new(100_000))
}

/// The whole tasks read last one by one, for a ticket that is open in a view
/// or being edited, and for readers that must not parse
/// ([`StorageSearch::cached_task_file`]).
fn recent_cache() -> &'static ParseCache<Task> {
    static CACHE: OnceLock<ParseCache<Task>> = OnceLock::new();
    CACHE.get_or_init(|| ParseCache::new(256))
}

/// Task files [`StorageSearch::load_task_file`] read, on any thread.
static READ_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many task files this process read through the parse cache so far,
/// for tests that check a list reads only changed files (DEV-1339).
#[doc(hidden)]
pub fn task_file_read_count() -> usize {
    READ_COUNT.load(std::sync::atomic::Ordering::Relaxed)
}

/// A task matched by [`StorageSearch::search_shared_located`], sharing the
/// parse cache's [`Arc<TaskRow>`] instead of copying every task (DEV-1391).
pub struct LocatedSharedTask {
    pub id: String,
    pub task: Arc<TaskRow>,
    pub archived: bool,
    pub root: PathBuf,
}

/// A task file a search may match, with its metadata key, `stat`ed once per
/// list (DEV-1346).
struct Candidate {
    project: String,
    file: crate::storage::layout::TaskFile,
    root: PathBuf,
    key: Option<FileKey>,
    read_at: i128,
}

impl Candidate {
    fn id(&self) -> String {
        format!("{}-{}", self.project, self.file.number)
    }
}

/// The fields a [`TaskFilter`] reads.
pub struct FilterFields<'a> {
    status: &'a TaskStatus,
    priority: &'a Priority,
    task_type: &'a TaskType,
    tags: &'a [String],
    deleted_at: Option<&'a str>,
    /// `None` when unknown: the task index does not hold them.
    custom_fields: Option<&'a RowFields>,
}

impl<'a> From<&'a TaskRow> for FilterFields<'a> {
    fn from(row: &'a TaskRow) -> Self {
        Self {
            status: &row.status,
            priority: &row.priority,
            task_type: &row.task_type,
            tags: &row.tags,
            deleted_at: row.deleted_at.as_deref(),
            custom_fields: Some(&row.custom_fields),
        }
    }
}

impl<'a> From<&'a TaskSummary> for FilterFields<'a> {
    fn from(summary: &'a TaskSummary) -> Self {
        Self {
            status: &summary.status,
            priority: &summary.priority,
            task_type: &summary.task_type,
            tags: &summary.tags,
            deleted_at: summary.deleted_at.as_deref(),
            custom_fields: None,
        }
    }
}

/// Search and filtering functionality for task storage
pub struct StorageSearch;

impl StorageSearch {
    /// Load and parse a task file, or take it from the tasks read last.
    /// Corrupt files warn once and return None, mirroring uncached behavior.
    pub fn load_task_file(path: &Path) -> Option<Task> {
        // Read time and key before the read: a change after them leaves a
        // key that no longer matches.
        let read_at = crate::storage::task_index::now_ns();
        let key = FileKey::of(path);
        if let Some(task) = recent_cache().by_key(path, key) {
            return Some((*task).clone());
        }
        let (content, digest) = Self::read(path)?;
        if let Some(task) = recent_cache().refresh(path, digest, key, read_at) {
            return Some((*task).clone());
        }
        let task = Self::parse(path, &content)?;
        let row = Self::remember_row(path, &task, key, read_at, digest);
        recent_cache().remember(Arc::clone(&row.path), Cached { key, read_at, digest, task: Arc::new(task.clone()) });
        Some(task)
    }

    /// [`Self::load_task_file`] for one of many files: not kept, so reading
    /// every task leaves the memory as it was.
    pub(crate) fn load_once(path: &Path) -> Option<Task> {
        Self::load_once_if(path, |_| true)
    }

    /// [`Self::load_once`] for a file whose content is `wanted`: parsing is
    /// most of the time of a scan. A task read lately needs no parsing, so it
    /// is not asked for.
    pub(crate) fn load_once_if(path: &Path, wanted: impl FnOnce(&str) -> bool) -> Option<Task> {
        if let Some(task) = recent_cache().by_key(path, FileKey::of(path)) {
            return Some((*task).clone());
        }
        READ_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let content = fs::read_to_string(path).ok()?;
        wanted(&content).then(|| Self::parse(path, &content)).flatten()
    }

    /// The whole task in `path` as read now, with the digest of its content.
    pub fn load_with_digest(path: &Path) -> Option<(blake3::Hash, Task)> {
        let (content, digest) = Self::read(path)?;
        Some((digest, Self::parse(path, &content)?))
    }

    fn read(path: &Path) -> Option<(String, blake3::Hash)> {
        READ_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let content = fs::read_to_string(path).ok()?;
        let digest = blake3::hash(content.as_bytes());
        Some((content, digest))
    }

    /// The row of the task in `path`, whose metadata `key` the caller took
    /// after `read_at` and before this call, so a list `stat`s each file once
    /// (DEV-1346). Shared with the cache, not copied (DEV-1391).
    pub(crate) fn load_row(path: &Path, key: Option<FileKey>, read_at: i128) -> Option<Arc<TaskRow>> {
        if let Some(row) = row_cache().by_key(path, key) {
            return Some(row);
        }
        let (content, digest) = Self::read(path)?;
        if let Some(row) = row_cache().refresh(path, digest, key, read_at) {
            return Some(row);
        }
        Some(Self::remember_row(path, &Self::parse(path, &content)?, key, read_at, digest))
    }

    /// The row of the task in `path` as the file is now.
    pub fn row_of_file(path: &Path) -> Option<Arc<TaskRow>> {
        let read_at = crate::storage::task_index::now_ns();
        Self::load_row(path, FileKey::of(path), read_at)
    }

    fn remember_row(path: &Path, task: &Task, key: Option<FileKey>, read_at: i128, digest: blake3::Hash) -> Arc<TaskRow> {
        let path: Arc<Path> = Arc::from(path);
        let row = Arc::new(TaskRow::of(task, Arc::clone(&path)));
        row_cache().remember(path, Cached { key, read_at, digest, task: Arc::clone(&row) });
        row
    }

    fn parse(path: &Path, content: &str) -> Option<Task> {
        crate::storage::task::parsing();
        match crate::utils::yaml::from_str::<Task>(content) {
            Ok(task) => Some(task),
            // Hand-written files may leave out `created` or spell enums in
            // another case; the tolerant parser fills those in and still
            // rejects malformed data (DEV-271).
            Err(e) => crate::storage::task::parse_task_file_tolerant(path, content).or_else(|| {
                crate::storage::safety::warn_corrupt_once(path, &e.to_string());
                None
            }),
        }
    }

    /// The row of the task parsed from `content`, read from `path`, shared
    /// with the row cache rather than copied: parsed only when the cache
    /// holds other content for `path`. For readers that hold every task at
    /// once, such as the relationship graph, which parsed each file again on
    /// every request (DEV-1387).
    pub fn shared_task(path: &Path, content: &[u8]) -> Option<Arc<TaskRow>> {
        let digest = blake3::hash(content);
        if let Some(row) = Self::cached_shared_task(path, digest) {
            return Some(row);
        }
        READ_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let task = Self::parse(path, std::str::from_utf8(content).ok()?)?;
        // No metadata key: the next keyed read compares the content instead.
        Some(Self::remember_row(path, &task, None, 0, digest))
    }

    /// Forget every parsed task, as a new process starts, for tests of what
    /// a command parses (DEV-1332).
    #[doc(hidden)]
    pub fn clear_parse_cache() {
        row_cache().clear();
        recent_cache().clear();
    }

    /// The cached row of `path` when it was parsed from content with
    /// `digest`; parses nothing, so readers under the storage locks may ask.
    pub fn cached_shared_task(path: &Path, digest: blake3::Hash) -> Option<Arc<TaskRow>> {
        row_cache().by_digest(path, digest)
    }

    /// The task in `path` when its current content was among the last that
    /// [`Self::load_task_file`] parsed; `None` when it was not, so nothing is
    /// parsed here. For readers under the storage locks, which must not parse
    /// (DEV-815).
    pub fn cached_task_file(path: &Path) -> Option<Task> {
        let content = fs::read_to_string(path).ok()?;
        recent_cache().by_digest(path, blake3::hash(content.as_bytes())).map(|task| (*task).clone())
    }

    /// Search for tasks based on filter criteria
    pub fn search(root_path: &Path, filter: &TaskFilter) -> Vec<(String, Task)> {
        Self::search_located(root_path, filter).into_iter().map(|(id, task, _root)| (id, task)).collect()
    }

    /// The row of each match, shared with the cache: for callers that need
    /// neither description, comments nor history (DEV-1391, DEV-2441).
    pub fn search_shared(root_path: &Path, filter: &TaskFilter) -> Vec<(String, Arc<TaskRow>)> {
        Self::search_shared_located(root_path, filter).into_iter().map(|entry| (entry.id, entry.task)).collect()
    }

    /// Like [`Self::search`], plus the tasks root each match was read from,
    /// so callers need not locate every result again (DEV-255: re-locating
    /// walked the whole project tree per task, making listings quadratic).
    /// Parses every match: for one-off commands and callers that need the
    /// texts, not for what a server does on each request.
    pub fn search_located(root_path: &Path, filter: &TaskFilter) -> Vec<(String, Task, PathBuf)> {
        let load = |candidate: &Candidate| {
            let path = &candidate.file.path;
            let matches = |row: &TaskRow| Self::task_matches_filter(row, filter);
            let mut task = match row_cache().by_key(path, candidate.key) {
                Some(row) => matches(&row).then(|| Self::load_once(path)).flatten()?,
                None => {
                    let (content, digest) = Self::read(path)?;
                    let task = Self::parse(path, &content)?;
                    matches(&Self::remember_row(path, &task, candidate.key, candidate.read_at, digest)).then_some(task)?
                }
            };
            task.archived = candidate.file.archived;
            Some((candidate.id(), task, candidate.root.clone()))
        };
        let candidates = Self::candidates(root_path, filter);
        #[cfg(feature = "parallel")]
        let mut results: Vec<_> =
            if candidates.len() > 1 { candidates.par_iter().filter_map(load).collect() } else { candidates.iter().filter_map(load).collect() };
        #[cfg(not(feature = "parallel"))]
        let mut results: Vec<_> = candidates.iter().filter_map(load).collect();
        results.sort_by(|a, b| super::compare_task_ids(&a.0, &b.0));
        results
    }

    /// Like [`Self::search_shared`], plus where each match was read from.
    pub fn search_shared_located(root_path: &Path, filter: &TaskFilter) -> Vec<LocatedSharedTask> {
        let candidates = Self::candidates(root_path, filter);
        let matching = |candidate: &Candidate, task: Arc<TaskRow>| {
            Self::task_matches_filter(&*task, filter).then(|| LocatedSharedTask {
                id: candidate.id(),
                task,
                archived: candidate.file.archived,
                root: candidate.root.clone(),
            })
        };
        // Cache hits on this thread; only files that must be read fan out:
        // handing hits to rayon cost more than the lookups (DEV-1346).
        let mut results = Vec::with_capacity(candidates.len());
        let mut misses = Vec::new();
        for candidate in &candidates {
            match row_cache().by_key(&candidate.file.path, candidate.key) {
                Some(row) => results.extend(matching(candidate, row)),
                None => misses.push(candidate),
            }
        }
        let load = |candidate: &&Candidate| matching(candidate, Self::load_row(&candidate.file.path, candidate.key, candidate.read_at)?);
        #[cfg(feature = "parallel")]
        if misses.len() > 1 {
            results.par_extend(misses.par_iter().filter_map(load));
        } else {
            results.extend(misses.iter().filter_map(load));
        }
        #[cfg(not(feature = "parallel"))]
        results.extend(misses.iter().filter_map(load));
        // Deterministic order
        results.sort_by(|a, b| super::compare_task_ids(&a.id, &b.id));
        results
    }

    /// The files that may match `filter`. When it reads only summarized
    /// fields (no custom field filter), files whose indexed summary does not
    /// match are left out unparsed (DEV-1332).
    fn candidates(root_path: &Path, filter: &TaskFilter) -> Vec<Candidate> {
        let summarized = filter.custom_fields.is_empty();
        let mut candidates = Vec::new();
        for (project, project_path, root, files) in Self::project_files(root_path, filter) {
            let mut add = |file, key, read_at| candidates.push(Candidate { project: project.clone(), file, root: root.clone(), key, read_at });
            if summarized {
                let keyed = crate::storage::task_index::keyed_summaries(&project_path, &files);
                for (file, (key, summary)) in files.into_iter().zip(keyed.summaries) {
                    if summary.as_ref().is_none_or(|summary| Self::task_matches_filter(summary, filter)) {
                        add(file, key, keyed.read_at);
                    }
                }
            } else {
                let read_at = crate::storage::task_index::read_at();
                for file in files {
                    let key = crate::storage::task_index::key_of(&file.path);
                    add(file, key, read_at);
                }
            }
        }
        candidates
    }

    /// The summary of every active (not deleted, not archived) task, with
    /// the tasks root it was read from, in ID order: what scans that need a
    /// field or two of every task read instead of parsing them (DEV-1332).
    pub fn summaries_located(root_path: &Path) -> Vec<(String, crate::storage::task_index::TaskSummary, PathBuf)> {
        Self::summaries_matching(root_path, &TaskFilter::default())
    }

    /// [`Self::summaries_located`] of one project's folders only (DEV-1336).
    pub fn project_summaries_located(root_path: &Path, project: &str) -> Vec<(String, crate::storage::task_index::TaskSummary, PathBuf)> {
        Self::summaries_matching(root_path, &TaskFilter { project: Some(project.to_string()), ..TaskFilter::default() })
    }

    fn summaries_matching(root_path: &Path, filter: &TaskFilter) -> Vec<(String, crate::storage::task_index::TaskSummary, PathBuf)> {
        let mut results: Vec<_> = Self::project_files(root_path, filter)
            .into_iter()
            .flat_map(|(project_folder, project_path, root, files)| {
                let summaries = crate::storage::task_index::summaries(&project_path, &files);
                files
                    .into_iter()
                    .zip(summaries)
                    .filter_map(|(file, summary)| {
                        let summary = summary.filter(|summary| summary.deleted_at.is_none())?;
                        Some((format!("{}-{}", project_folder, file.number), summary, root.clone()))
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        results.sort_by(|a, b| super::compare_task_ids(&a.0, &b.0));
        results
    }

    /// The task files of every project folder `filter` selects, in every
    /// candidate root (primary + sibling workspaces): folder name, its path,
    /// the tasks root and its files (one per number).
    fn project_files(root_path: &Path, filter: &TaskFilter) -> Vec<(String, PathBuf, PathBuf, Vec<crate::storage::layout::TaskFile>)> {
        let mut out = Vec::new();
        for candidate_root in StorageLocator::candidate_task_roots(root_path) {
            let folders: Vec<(String, PathBuf)> = match &filter.project {
                Some(project) => StorageLocator::project_folders_for_name(&candidate_root, project)
                    .into_iter()
                    .map(|folder| {
                        let path = candidate_root.join(&folder);
                        (folder, path)
                    })
                    .collect(),
                None => crate::utils::filesystem::list_visible_subdirs(&candidate_root),
            };
            for (project_folder, project_path) in folders {
                let files = crate::storage::layout::unique_numbers(&project_folder, crate::storage::layout::task_files(&project_path, filter.archived));
                out.push((project_folder, project_path, candidate_root.clone(), files));
            }
        }
        out
    }

    /// Whether a task matches every criterion of the filter. Search text is
    /// none: it needs all the tasks searched (`utils::text_search`).
    pub fn task_matches_filter<'a>(task: impl Into<FilterFields<'a>>, filter: &TaskFilter) -> bool {
        let task = task.into();
        // Lifecycle visibility (DEV-92): default hides tombstones, `Deleted`
        // selects only tombstones, `All` returns everything.
        match filter.deletion {
            DeletionFilter::Active if task.deleted_at.is_some() => return false,
            DeletionFilter::Deleted if task.deleted_at.is_none() => return false,
            _ => {}
        }

        // Status, priority and type match in any letter case: a file may hold
        // another spelling than the configured list (DEV-1924).
        // Check status filter (OR logic - match any of the specified statuses)
        if !filter.status.is_empty() && !filter.status.iter().any(|status| status.eq_ignore_case(task.status.as_str())) {
            return false;
        }

        // Check priority filter (OR logic - match any of the specified priorities)
        if !filter.priority.is_empty() && !filter.priority.iter().any(|priority| priority.eq_ignore_case(task.priority.as_str())) {
            return false;
        }

        // Check task type filter (OR logic - match any of the specified types)
        if !filter.task_type.is_empty() && !filter.task_type.iter().any(|task_type| task_type.eq_ignore_case(task.task_type.as_str())) {
            return false;
        }

        // Check tag filters (OR logic - match any of the specified tags)
        if !filter.tags.is_empty() {
            let task_has_matching_tag =
                filter.tags.iter().any(|filter_tag| task.tags.iter().any(|task_tag| crate::utils::fuzzy_match::tag_matches(task_tag, filter_tag)));
            if !task_has_matching_tag {
                return false;
            }
        }

        if !filter.custom_fields.is_empty() {
            for (name, allowed) in &filter.custom_fields {
                let Some(values) = task.custom_fields.and_then(|fields| crate::utils::custom_fields::extract_value_strings(fields, name)) else {
                    return false;
                };
                if values.is_empty() || !crate::utils::fuzzy_match::fuzzy_set_match(&values, allowed) {
                    return false;
                }
            }
        }

        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_shared_reuses_parse_cache_arcs() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("TST");
        fs::create_dir_all(&project_dir).unwrap();
        let file = project_dir.join("1.yml");
        fs::write(
            &file,
            "title: Shared cache task\nstatus: Todo\npriority: Medium\ntype: Task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
        )
        .unwrap();

        let filter = TaskFilter::default();
        let first = StorageSearch::search_shared_located(dir.path(), &filter);
        let second = StorageSearch::search_shared_located(dir.path(), &filter);

        assert_eq!(first.len(), 1);
        assert_eq!(second.len(), 1);
        assert_eq!(first[0].id, "TST-1");
        assert!(Arc::ptr_eq(&first[0].task, &second[0].task), "repeated shared searches should share the cached Arc<Task>");
    }

    /// DEV-2441: a server keeps a row of every ticket, not its texts.
    #[test]
    fn a_search_keeps_no_text_of_the_tasks_it_read() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("TST");
        fs::create_dir_all(&project_dir).unwrap();
        let file = project_dir.join("1.yml");
        let content = "title: Kept\nstatus: Done\npriority: Medium\ntype: Task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n\
                       description: needle-text\ncomments:\n- date: 2026-01-02T00:00:00Z\n  text: needle-text\n\
                       history:\n- at: 2026-01-03T00:00:00Z\n  actor: ann\n  changes:\n  - field: status\n    old: Todo\n    new: Done\n    note: needle-text\n";
        fs::write(&file, content).unwrap();

        let full = StorageSearch::search(dir.path(), &TaskFilter::default());
        assert_eq!(full[0].1.description.as_deref(), Some("needle-text"));
        assert!(StorageSearch::cached_task_file(&file).is_none(), "a search does not fill the cache of whole tasks");

        let rows = StorageSearch::search_shared(dir.path(), &TaskFilter::default());
        let row = &rows[0].1;
        assert!(!format!("{row:?}").contains("needle-text"));
        assert_eq!((row.comment_count, row.history_count), (1, 1));
        assert_eq!(row.status_since.as_deref(), Some("2026-01-03T00:00:00Z"));
        assert_eq!(row.load().unwrap().comments[0].text, "needle-text");
    }

    #[test]
    fn the_cache_of_whole_tasks_stays_small() {
        let cache = ParseCache::new(2);
        for number in 0..5 {
            let path: Arc<Path> = Arc::from(Path::new(&format!("{number}.yml")));
            cache.remember(path, Cached { key: None, read_at: 0, digest: blake3::hash(b""), task: Arc::new(number) });
        }
        let entries = cache.entries.read().unwrap();
        assert!(entries.len() <= 2 && entries.contains_key(Path::new("4.yml")));
    }

    /// DEV-1423: a server keeps every comment of every ticket, and few of them ask, answer, review or report.
    /// With those four parts in each comment, one took 584 bytes before its text.
    #[test]
    fn a_plain_comment_keeps_no_room_for_a_question_answer_review_or_report() {
        assert!(std::mem::size_of::<crate::types::TaskComment>() <= 200, "{} bytes", std::mem::size_of::<crate::types::TaskComment>());
    }
}
