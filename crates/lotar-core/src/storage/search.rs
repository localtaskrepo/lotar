use crate::storage::TaskFilter;
use crate::storage::filter::DeletionFilter;
use crate::storage::locator::StorageLocator;
use crate::storage::task::Task;
use crate::storage::task_index::FileKey;
#[cfg(feature = "parallel")]
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

/// A parsed task file, with the digest of the content it was parsed from and
/// the file's metadata key when it was read. A file whose key is unchanged, and
/// was not changed within the racy window before that read, is not read again:
/// the key's inode and change time see atomic replacements, equal-size edits and
/// preserved modification times, as for the persistent task index
/// (DEV-1332). Lists in a long-running `lotar serve` then cost a `stat` per
/// task instead of reading every file (DEV-1339). Otherwise the content is
/// read and compared by digest, so an unchanged file still skips YAML parsing.
/// The digest stands in for the text, which a server serving several folders
/// would otherwise hold in full a second time (DEV-1340).
struct CachedTask {
    key: Option<FileKey>,
    read_at: i128,
    digest: blake3::Hash,
    task: Arc<Task>,
}

/// Upper bound on cached entries so pathological workspaces cannot grow the
/// resident set without limit. Way above any real project's task count.
const TASK_CACHE_MAX_ENTRIES: usize = 100_000;

/// Read-mostly: parallel searches take shared read locks for cache hits.
fn task_cache() -> &'static RwLock<HashMap<PathBuf, CachedTask>> {
    static CACHE: OnceLock<RwLock<HashMap<PathBuf, CachedTask>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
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
/// parse cache's [`Arc<Task>`] instead of deep-cloning every task (DEV-1391).
pub struct LocatedSharedTask {
    pub id: String,
    pub task: Arc<Task>,
    pub archived: bool,
    pub root: PathBuf,
}

/// Search and filtering functionality for task storage
pub struct StorageSearch;

impl StorageSearch {
    /// Load and parse a task file through the parse cache ([`CachedTask`]).
    /// Corrupt files warn once and return None, mirroring uncached behavior.
    pub fn load_task_file(path: &Path) -> Option<Task> {
        // Read time and key before the read: a change after them leaves a
        // key that no longer matches.
        let read_at = crate::storage::task_index::now_ns();
        Self::load_task_file_keyed(path, FileKey::of(path), read_at)
    }

    /// The cached task of `path` when the file's `key` is the one it was
    /// cached under, outside its racy window; no file access. Shares the
    /// cache's [`Arc<Task>`] without cloning the task (DEV-1391).
    fn cached_shared_by_key(path: &Path, key: Option<FileKey>) -> Option<Arc<Task>> {
        let key = key?;
        let cache = task_cache().read().ok()?;
        cache.get(path).filter(|hit| hit.key == Some(key) && !key.racy(hit.read_at)).map(|hit| Arc::clone(&hit.task))
    }

    /// [`Self::load_task_file_keyed`], returning the parse cache's shared
    /// [`Arc<Task>`] instead of deep-cloning the task (DEV-1391).
    pub(crate) fn load_task_file_shared_keyed(path: &Path, key: Option<FileKey>, read_at: i128) -> Option<Arc<Task>> {
        if let Some(task) = Self::cached_shared_by_key(path, key) {
            return Some(task);
        }

        READ_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let content = fs::read_to_string(path).ok()?;
        let cache_key = path.to_path_buf();
        let digest = blake3::hash(content.as_bytes());
        if let Ok(mut cache) = task_cache().write()
            && let Some(hit) = cache.get_mut(&cache_key)
            && hit.digest == digest
        {
            hit.key = key;
            hit.read_at = read_at;
            return Some(Arc::clone(&hit.task));
        }

        let task = Self::parse_to_keep(path, &content)?;
        Self::remember(cache_key, CachedTask { key, read_at, digest, task: Arc::clone(&task) });
        Some(task)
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

    /// [`Self::parse`] for the cache: a copy, as its lists take only the room
    /// they use. The parser leaves room for four entries in each, which kept
    /// about 90 MB for 10,700 tickets (DEV-1423).
    fn parse_to_keep(path: &Path, content: &str) -> Option<Arc<Task>> {
        let parsed = Self::parse(path, content)?;
        Some(Arc::new(parsed.clone()))
    }

    fn remember(path: PathBuf, entry: CachedTask) {
        if let Ok(mut cache) = task_cache().write() {
            // Opportunistic size guard: drop the whole cache if it grew past
            // the bound rather than tracking LRU state. Rebuilding it is
            // cheap (one parse per file) and the case is pathological anyway.
            if cache.len() >= TASK_CACHE_MAX_ENTRIES {
                cache.clear();
            }
            cache.insert(path, entry);
        }
    }

    /// The task parsed from `content`, read from `path`, shared with the
    /// parse cache rather than copied: parsed only when the cache holds
    /// other content for `path`. For readers that hold every task at once,
    /// such as the relationship graph, which parsed each file again on every
    /// request (DEV-1387).
    pub fn shared_task(path: &Path, content: &[u8]) -> Option<Arc<Task>> {
        let digest = blake3::hash(content);
        if let Some(task) = Self::cached_shared_task(path, digest) {
            return Some(task);
        }
        READ_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let task = Self::parse_to_keep(path, std::str::from_utf8(content).ok()?)?;
        // No metadata key: the next keyed read compares the content instead.
        Self::remember(path.to_path_buf(), CachedTask { key: None, read_at: 0, digest, task: Arc::clone(&task) });
        Some(task)
    }

    /// [`Self::load_task_file`] with the file's metadata `key`, taken by the
    /// caller after `read_at` and before this call, so a list `stat`s each
    /// file once (DEV-1346).
    pub(crate) fn load_task_file_keyed(path: &Path, key: Option<FileKey>, read_at: i128) -> Option<Task> {
        Self::load_task_file_shared_keyed(path, key, read_at).map(|task| (*task).clone())
    }

    /// Forget every parsed task, as a new process starts, for tests of what
    /// a command parses (DEV-1332).
    #[doc(hidden)]
    pub fn clear_parse_cache() {
        if let Ok(mut cache) = task_cache().write() {
            cache.clear();
        }
    }

    /// The cached task of `path` when it was parsed from content with
    /// `digest`; parses nothing, so readers under the storage locks may ask.
    pub fn cached_shared_task(path: &Path, digest: blake3::Hash) -> Option<Arc<Task>> {
        let cache = task_cache().read().ok()?;
        cache.get(path).filter(|hit| hit.digest == digest).map(|hit| Arc::clone(&hit.task))
    }

    /// The task in `path` when its current content was parsed before, by
    /// [`Self::load_task_file`]; `None` when it was not, so nothing is parsed
    /// here. For readers under the storage locks, which must not parse
    /// (DEV-815).
    pub fn cached_task_file(path: &Path) -> Option<Task> {
        let content = fs::read_to_string(path).ok()?;
        let cache = task_cache().read().ok()?;
        cache.get(path).filter(|hit| hit.digest == blake3::hash(content.as_bytes())).map(|hit| (*hit.task).clone())
    }

    /// Search for tasks based on filter criteria
    pub fn search(root_path: &Path, filter: &TaskFilter) -> Vec<(String, Task)> {
        Self::search_located(root_path, filter).into_iter().map(|(id, task, _root)| (id, task)).collect()
    }

    /// Like [`Self::search`], sharing each cached [`Task`] by [`Arc`] instead
    /// of deep-cloning it (DEV-1391).
    pub fn search_shared(root_path: &Path, filter: &TaskFilter) -> Vec<(String, Arc<Task>)> {
        Self::search_shared_located(root_path, filter).into_iter().map(|entry| (entry.id, entry.task)).collect()
    }

    /// Like [`Self::search`], plus the tasks root each match was read from,
    /// so callers need not locate every result again (DEV-255: re-locating
    /// walked the whole project tree per task, making listings quadratic).
    ///
    /// When the filter reads only summarized fields (no custom field
    /// filter), files whose indexed summary does not match are not
    /// parsed (DEV-1332).
    pub fn search_located(root_path: &Path, filter: &TaskFilter) -> Vec<(String, Task, PathBuf)> {
        Self::search_shared_located(root_path, filter)
            .into_iter()
            .map(|entry| {
                let mut task = (*entry.task).clone();
                task.archived = entry.archived;
                (entry.id, task, entry.root)
            })
            .collect()
    }

    /// Like [`Self::search_located`], sharing each cached [`Task`] by [`Arc`]
    /// instead of deep-cloning it (DEV-1391).
    pub fn search_shared_located(root_path: &Path, filter: &TaskFilter) -> Vec<LocatedSharedTask> {
        let summarized = filter.custom_fields.is_empty();
        // Each file with its metadata key, `stat`ed once per list (DEV-1346).
        let mut all_files: Vec<(String, crate::storage::layout::TaskFile, PathBuf, Option<FileKey>, i128)> = Vec::new();
        for (project_folder, project_path, root, files) in Self::project_files(root_path, filter) {
            if summarized {
                let keyed = crate::storage::task_index::keyed_summaries(&project_path, &files);
                for (file, (key, summary)) in files.into_iter().zip(keyed.summaries) {
                    if summary.as_ref().is_none_or(|summary| Self::task_matches_filter(&summary.as_task(), filter)) {
                        all_files.push((project_folder.clone(), file, root.clone(), key, keyed.read_at));
                    }
                }
            } else {
                let read_at = crate::storage::task_index::read_at();
                for file in files {
                    let key = crate::storage::task_index::key_of(&file.path);
                    all_files.push((project_folder.clone(), file, root.clone(), key, read_at));
                }
            }
        }

        let matching = |task_id: String, task: Arc<Task>, file: &crate::storage::layout::TaskFile, root: &Path| {
            Self::task_matches_filter(&task, filter).then(|| LocatedSharedTask { id: task_id, task, archived: file.archived, root: root.to_path_buf() })
        };
        // Cache hits on this thread; only files that must be read fan out:
        // handing hits to rayon cost more than the lookups (DEV-1346).
        let mut results = Vec::with_capacity(all_files.len());
        let mut misses = Vec::new();
        for entry in &all_files {
            let (project_folder, file, root, key, _) = entry;
            match Self::cached_shared_by_key(&file.path, *key) {
                Some(task) => results.extend(matching(format!("{}-{}", project_folder, file.number), task, file, root)),
                None => misses.push(entry),
            }
        }
        let load = |(project_folder, file, root, key, read_at): &&(String, crate::storage::layout::TaskFile, PathBuf, Option<FileKey>, i128)| {
            let task = Self::load_task_file_shared_keyed(&file.path, *key, *read_at)?;
            matching(format!("{}-{}", project_folder, file.number), task, file, root)
        };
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
    pub fn task_matches_filter(task: &Task, filter: &TaskFilter) -> bool {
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
                let Some(values) = crate::utils::custom_fields::extract_value_strings(&task.custom_fields, name) else {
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

    /// DEV-1423: a server keeps every ticket's history, most changes with one or two fields.
    #[test]
    fn cached_tasks_keep_no_spare_room() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("1.yml");
        let content = "title: Kept\nstatus: Todo\npriority: Medium\ntype: Task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n\
                       history:\n- at: 2026-01-01T00:00:00Z\n  actor: ann\n  changes:\n  - field: status\n    old: Todo\n    new: Done\n";
        fs::write(&file, content).unwrap();

        let read = StorageSearch::load_task_file_shared_keyed(&file, None, 0).unwrap();
        let shared = StorageSearch::shared_task(&dir.path().join("2.yml"), content.as_bytes()).unwrap();

        for task in [read, shared] {
            assert_eq!((task.history.len(), task.history.capacity()), (1, 1));
            assert_eq!((task.history[0].changes.len(), task.history[0].changes.capacity()), (1, 1));
        }
    }

    /// DEV-1423: a server keeps every comment of every ticket, and few of them ask, answer, review or report.
    /// With those four parts in each comment, one took 584 bytes before its text.
    #[test]
    fn a_plain_comment_keeps_no_room_for_a_question_answer_review_or_report() {
        assert!(std::mem::size_of::<crate::types::TaskComment>() <= 200, "{} bytes", std::mem::size_of::<crate::types::TaskComment>());
    }
}
