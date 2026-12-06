use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Utilities for discovering task storage locations across nested workspaces.
pub struct StorageLocator;

thread_local! {
    static MEMO: RefCell<Option<HashMap<PathBuf, Vec<PathBuf>>>> = const { RefCell::new(None) };
}

#[cfg(test)]
static PARENT_LISTINGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// While open, [`StorageLocator::candidate_task_roots`] lists a root's parent
/// once on this thread, not once per lookup: a run that resolves many tasks
/// listed the parent per relationship, 40 s for one `automation run` with the
/// tasks dir right in `$TMPDIR` (DEV-1099). Meant for one command: a `.tasks`
/// folder added next to the root while it is open stays unseen until it drops.
pub struct TaskRootsMemo {
    owner: bool,
}

impl TaskRootsMemo {
    pub fn open() -> Self {
        let owner = MEMO.with(|memo| {
            let mut memo = memo.borrow_mut();
            memo.is_none().then(|| *memo = Some(HashMap::new())).is_some()
        });
        Self { owner }
    }
}

impl Drop for TaskRootsMemo {
    fn drop(&mut self) {
        if self.owner {
            MEMO.with(|memo| memo.borrow_mut().take());
        }
    }
}

impl StorageLocator {
    /// Return the set of candidate `.tasks` roots to inspect when operating on storage.
    ///
    /// The search includes:
    /// - the provided `root_path`
    /// - its canonical form (to handle symlinks)
    /// - any sibling directories that contain their own `.tasks` folder (monorepo layout)
    pub fn candidate_task_roots(root_path: &Path) -> Vec<PathBuf> {
        if let Some(roots) = MEMO.with(|memo| memo.borrow().as_ref().and_then(|memo| memo.get(root_path).cloned())) {
            return roots;
        }
        let roots = Self::scan_task_roots(root_path);
        MEMO.with(|memo| {
            if let Some(memo) = memo.borrow_mut().as_mut() {
                memo.insert(root_path.to_path_buf(), roots.clone());
            }
        });
        roots
    }

    fn scan_task_roots(root_path: &Path) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = Vec::new();
        let mut seen: HashSet<PathBuf> = HashSet::new();

        let mut push_unique = |path: &Path| {
            let canonical_or_original = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());

            if seen.insert(canonical_or_original.clone()) {
                roots.push(canonical_or_original);
            }
        };

        push_unique(root_path);

        if let Some(parent) = root_path.parent() {
            #[cfg(test)]
            PARENT_LISTINGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            for (_, dir_path) in crate::utils::filesystem::list_visible_subdirs(parent) {
                let child_tasks = dir_path.join(".tasks");
                if child_tasks.exists() && child_tasks.is_dir() {
                    push_unique(&child_tasks);
                }
            }
        }

        roots.sort();
        roots
    }

    /// Identify project folders matching the provided identifier (typically a prefix).
    pub fn project_folders_for_name(root_path: &Path, project_name: &str) -> Vec<String> {
        let resolved = crate::utils::project::resolve_project_input(project_name, root_path);
        let candidate = root_path.join(&resolved);
        if candidate.exists() { vec![resolved] } else { Vec::new() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn an_open_memo_lists_the_parent_once() {
        let parent = tempfile::tempdir().expect("tempdir");
        let root = parent.path().join("tasks");
        std::fs::create_dir_all(root.join("TST")).expect("root");
        std::fs::create_dir_all(parent.path().join("other").join(".tasks")).expect("sibling");
        for index in 0..50 {
            std::fs::create_dir(parent.path().join(format!("dir{index}"))).expect("dir");
        }

        let before = PARENT_LISTINGS.load(Ordering::Relaxed);
        {
            let _memo = TaskRootsMemo::open();
            let _nested = TaskRootsMemo::open();
            let first = StorageLocator::candidate_task_roots(&root);
            assert_eq!(first.len(), 2, "the root and the sibling's .tasks: {first:?}");
            for _ in 0..100 {
                assert_eq!(StorageLocator::candidate_task_roots(&root), first);
            }
        }
        assert_eq!(PARENT_LISTINGS.load(Ordering::Relaxed) - before, 1);

        // Closed, every lookup lists again and sees a new sibling at once.
        std::fs::create_dir_all(parent.path().join("later").join(".tasks")).expect("later sibling");
        assert_eq!(StorageLocator::candidate_task_roots(&root).len(), 3);
    }
}
