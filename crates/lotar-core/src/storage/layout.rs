//! Where task files live inside a project folder (DEV-4).
//!
//! A task's identity is its project folder plus its numeric file name
//! (`DEV/12.yml` is `DEV-12`); the folders in between carry no meaning.
//! Tasks may sit in any subfolder of their project, so teams can group them
//! by hand. Folders whose names start with `.` or `@` are not scanned
//! (`@attachments`, editor folders), with one exception: `<project>/@archive`
//! holds archived tasks. Normal scans skip it, lookups by ID still find it.
//!
//! Every place that maps a task ID to a file, lists a project's tasks, or
//! reads a task ID back from a path goes through this module.

use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Folder inside a project that holds archived tasks.
pub const ARCHIVE_DIR: &str = "@archive";

/// Which tasks a scan includes, by whether they are archived.
///
/// Query value `archived=no` (default), `yes` (only archived) or `all`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ArchiveFilter {
    #[default]
    #[serde(rename = "no")]
    Exclude,
    #[serde(rename = "yes")]
    Only,
    #[serde(rename = "all")]
    All,
}

impl ArchiveFilter {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "no" | "false" | "" => Ok(Self::Exclude),
            "yes" | "true" | "only" => Ok(Self::Only),
            "all" => Ok(Self::All),
            other => Err(format!("Invalid archived value '{other}'. Use yes, no or all")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exclude => "no",
            Self::Only => "yes",
            Self::All => "all",
        }
    }

    fn includes(self, archived: bool) -> bool {
        match self {
            Self::Exclude => !archived,
            Self::Only => archived,
            Self::All => true,
        }
    }
}

/// One task file found in a project folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskFile {
    pub number: u64,
    pub path: PathBuf,
    pub archived: bool,
}

/// Every task file of a project matching `filter`, sorted by number then path.
/// Symlinked folders are not followed, so a link cannot pull in another tree
/// or loop.
pub fn task_files(project_dir: &Path, filter: ArchiveFilter) -> Vec<TaskFile> {
    let mut found = Vec::new();
    if filter.includes(false) {
        walk(project_dir, false, &mut |_| true, &mut found);
    }
    if filter.includes(true) {
        walk(&project_dir.join(ARCHIVE_DIR), true, &mut |_| true, &mut found);
    }
    found.sort_by(|a, b| a.number.cmp(&b.number).then_with(|| a.path.cmp(&b.path)));
    found
}

/// One file per number within a project: a number stored twice (two
/// folders, or a folder and the archive) is listed once, the first path
/// wins, and a warning names the ID. Lookups refuse such an ID instead.
/// Copies of an ID in different workspace roots are not affected.
pub fn unique_numbers(project: &str, files: Vec<TaskFile>) -> Vec<TaskFile> {
    let mut out: Vec<TaskFile> = Vec::with_capacity(files.len());
    for file in files {
        if out.last().is_some_and(|prev| prev.number == file.number) {
            crate::storage::safety::warn_duplicate_once(&format!("{project}-{}", file.number));
            continue;
        }
        out.push(file);
    }
    out
}

/// Every file of a project, archived or not, stored as task `number`. More
/// than one result means the number is duplicated (for example after a
/// merge), and callers must refuse to pick one.
pub fn find(project_dir: &Path, number: u64) -> Vec<TaskFile> {
    TaskFilesMemo::find(project_dir, number).unwrap_or_else(|| {
        let found = find_on_disk(project_dir, number);
        TaskFilesMemo::keep(project_dir, number, &found);
        found
    })
}

fn find_on_disk(project_dir: &Path, number: u64) -> Vec<TaskFile> {
    let mut found = Vec::new();
    let mut wanted = |n: u64| n == number;
    walk(project_dir, false, &mut wanted, &mut found);
    walk(&project_dir.join(ARCHIVE_DIR), true, &mut wanted, &mut found);
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

/// Task files by number, their paths below the project folder.
type FilesByNumber = HashMap<u64, Vec<TaskFile>>;

thread_local! {
    /// By canonical project folder, so every spelling of it shares one listing.
    static FILES_MEMO: RefCell<Option<HashMap<PathBuf, FilesByNumber>>> = const { RefCell::new(None) };
}

/// While open, [`find`] lists a project's folders once on this thread, not
/// once per lookup: archiving one ticket looks it up about ten times, which
/// took 0.3 s per ticket in a project of 4000 (DEV-1565). A remembered file
/// that is gone, or a number not listed, is looked for on disk again. Meant
/// for one command: a second copy of a listed ticket that another process
/// adds while it is open stays unseen until it drops.
pub struct TaskFilesMemo {
    owner: bool,
}

impl TaskFilesMemo {
    pub fn open() -> Self {
        let owner = FILES_MEMO.with(|memo| {
            let mut memo = memo.borrow_mut();
            memo.is_none().then(|| *memo = Some(HashMap::new())).is_some()
        });
        Self { owner }
    }

    /// The remembered files of `number`, all still there; `None` when they
    /// must be looked for on disk.
    fn find(project_dir: &Path, number: u64) -> Option<Vec<TaskFile>> {
        Self::with(project_dir, |files| {
            let found: Vec<TaskFile> = files.get(&number)?.iter().map(|file| TaskFile { path: project_dir.join(&file.path), ..file.clone() }).collect();
            found.iter().all(|file| file.path.is_file()).then_some(found)
        })
        .flatten()
    }

    /// Remember where `number` is stored now; without files, forget it.
    pub(crate) fn keep(project_dir: &Path, number: u64, found: &[TaskFile]) {
        Self::with(project_dir, |files| {
            let relative = |file: &TaskFile| file.path.strip_prefix(project_dir).ok().map(|path| TaskFile { path: path.to_path_buf(), ..file.clone() });
            match found.iter().map(relative).collect::<Option<Vec<_>>>() {
                Some(found) if !found.is_empty() => files.insert(number, found),
                _ => files.remove(&number),
            };
        });
    }

    /// Run `body` on the project's listing, read on first use; `None` when no
    /// memo is open.
    fn with<T>(project_dir: &Path, body: impl FnOnce(&mut FilesByNumber) -> T) -> Option<T> {
        FILES_MEMO.with(|memo| {
            let mut memo = memo.borrow_mut();
            let key = memo.is_some().then(|| project_dir.canonicalize().ok()).flatten()?;
            let files = memo.as_mut()?.entry(key).or_insert_with(|| {
                let mut files = FilesByNumber::new();
                for file in task_files(project_dir, ArchiveFilter::All) {
                    if let Ok(path) = file.path.strip_prefix(project_dir) {
                        files.entry(file.number).or_default().push(TaskFile { path: path.to_path_buf(), ..file });
                    }
                }
                files
            });
            Some(body(files))
        })
    }
}

impl Drop for TaskFilesMemo {
    fn drop(&mut self) {
        if self.owner {
            FILES_MEMO.with(|memo| memo.borrow_mut().take());
        }
    }
}

/// Folder entries [`walk`] read, on any thread.
static ENTRIES_READ: AtomicU64 = AtomicU64::new(0);

/// How many folder entries this process read looking for task files so far,
/// for tests that check a run doesn't list the project per ticket (DEV-1565).
#[doc(hidden)]
pub fn entries_read() -> u64 {
    ENTRIES_READ.load(Ordering::Relaxed)
}

/// Symlinked task files [`walk`] `stat`ed, on any thread.
static LINKS_FOLLOWED: AtomicU64 = AtomicU64::new(0);

/// How many `stat` calls this process made looking for task files so far,
/// for tests that check a scan makes none for a plain file (DEV-1423).
#[doc(hidden)]
pub fn links_followed() -> u64 {
    LINKS_FOLLOWED.load(Ordering::Relaxed)
}

/// Highest task number stored anywhere in the project, archive included, so a
/// new task never reuses the number of a nested or archived one.
pub fn max_number(project_dir: &Path) -> u64 {
    task_files(project_dir, ArchiveFilter::All).last().map(|file| file.number).unwrap_or(0)
}

/// Where a task file moves when archived (`archive == true`) or brought back.
/// The path below the project folder is kept, so `DEV/web/12.yml` archives to
/// `DEV/@archive/web/12.yml` and comes back to the same place.
pub fn archive_target(project_dir: &Path, file: &Path, archive: bool) -> Option<PathBuf> {
    let rel = file.strip_prefix(project_dir).ok()?;
    let in_archive = rel.starts_with(ARCHIVE_DIR);
    match (archive, in_archive) {
        (true, false) => Some(project_dir.join(ARCHIVE_DIR).join(rel)),
        (false, true) => Some(project_dir.join(rel.strip_prefix(ARCHIVE_DIR).ok()?)),
        _ => None,
    }
}

/// A task path relative to the tasks root, read back as an identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelativeTask {
    pub project: String,
    pub number: u64,
    pub archived: bool,
}

impl RelativeTask {
    pub fn id(&self) -> String {
        format!("{}-{}", self.project, self.number)
    }
}

/// Read `<project>/[@archive/][folders/]<number>.yml` (relative to the tasks
/// root) back as a task. Returns `None` for anything that is not a task file
/// under the rules above: configs, sprint files, attachments, hidden folders.
pub fn parse_relative(rel: &Path) -> Option<RelativeTask> {
    let mut parts: Vec<&str> = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            _ => return None,
        }
    }
    let (file, dirs) = parts.split_last()?;
    let (project, folders) = dirs.split_first()?;
    if !crate::storage::safety::is_valid_project_prefix(project) {
        return None;
    }
    let (stem, ext) = file.rsplit_once('.')?;
    if !ext.eq_ignore_ascii_case("yml") {
        return None;
    }
    let number = crate::utils::filesystem::parse_numeric_stem(stem)?;
    let archived = folders.first() == Some(&ARCHIVE_DIR);
    let nested = if archived { &folders[1..] } else { folders };
    if nested.iter().any(|name| is_skipped_dir(name)) {
        return None;
    }
    Some(RelativeTask { project: project.to_string(), number, archived })
}

/// True when `file` is inside its project's archive folder.
pub fn is_archived(project_dir: &Path, file: &Path) -> bool {
    file.strip_prefix(project_dir).is_ok_and(|rel| rel.starts_with(ARCHIVE_DIR))
}

fn is_skipped_dir(name: &str) -> bool {
    name.starts_with('.') || name.starts_with('@')
}

fn walk(dir: &Path, archived: bool, wanted: &mut dyn FnMut(u64) -> bool, found: &mut Vec<TaskFile>) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            ENTRIES_READ.fetch_add(1, Ordering::Relaxed);
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                let name = entry.file_name();
                if !name.to_str().is_some_and(is_skipped_dir) {
                    stack.push(path);
                }
                continue;
            }
            let is_yml = path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("yml"));
            // The folder entry already says a plain file is one. Only a
            // symlinked task file needs the `stat` that follows it: one per
            // task file made a list of 5,000 tasks take seconds on a busy
            // disk (DEV-1423).
            if is_yml
                && let Some(number) = crate::utils::filesystem::file_numeric_stem(&path)
                && wanted(number)
                && (kind.is_file() || (kind.is_symlink() && follows_to_file(&path)))
            {
                found.push(TaskFile { number, path, archived });
            }
        }
    }
}

fn follows_to_file(path: &Path) -> bool {
    LINKS_FOLLOWED.fetch_add(1, Ordering::Relaxed);
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "title: x\n").unwrap();
    }

    /// DEV-1423: a scan `stat`s only symlinks, which it still follows to a
    /// task file; a link to a folder or to nothing is no task.
    #[cfg(unix)]
    #[test]
    fn a_scan_stats_only_symlinked_task_files() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let dev = tmp.path().join("DEV");
        for number in 1..=20 {
            touch(&dev.join(format!("{number}.yml")));
        }
        let elsewhere = tmp.path().join("elsewhere.yml");
        fs::write(&elsewhere, "title: x\n").unwrap();
        symlink(&elsewhere, dev.join("21.yml")).unwrap();
        symlink(tmp.path().join("missing.yml"), dev.join("22.yml")).unwrap();
        symlink(tmp.path(), dev.join("23.yml")).unwrap();

        let before = links_followed();
        let numbers = task_files(&dev, ArchiveFilter::All).into_iter().map(|file| file.number).collect::<Vec<_>>();
        assert_eq!(numbers, (1..=21).collect::<Vec<_>>());
        assert_eq!(links_followed() - before, 3, "one stat per symlink, none for the 20 plain files");
        assert_eq!(max_number(&dev), 21);
    }

    #[test]
    fn scans_nested_folders_and_keeps_archive_apart() {
        let tmp = tempfile::tempdir().unwrap();
        let dev = tmp.path().join("DEV");
        touch(&dev.join("1.yml"));
        touch(&dev.join("web").join("2.yml"));
        touch(&dev.join("web").join("deep").join("3.yml"));
        touch(&dev.join("@archive").join("4.yml"));
        touch(&dev.join("@archive").join("2025").join("5.yml"));
        touch(&dev.join("@attachments").join("6.yml"));
        touch(&dev.join(".git").join("7.yml"));
        touch(&dev.join("config.yml"));

        let numbers = |filter| task_files(&dev, filter).into_iter().map(|file| file.number).collect::<Vec<_>>();
        assert_eq!(numbers(ArchiveFilter::Exclude), [1, 2, 3]);
        assert_eq!(numbers(ArchiveFilter::Only), [4, 5]);
        assert_eq!(numbers(ArchiveFilter::All), [1, 2, 3, 4, 5]);
        assert_eq!(max_number(&dev), 5);
        assert!(find(&dev, 5)[0].archived);
        assert_eq!(find(&dev, 3)[0].path, dev.join("web/deep/3.yml"));
        assert!(find(&dev, 6).is_empty());
    }

    #[test]
    fn find_reports_duplicates() {
        let tmp = tempfile::tempdir().unwrap();
        let dev = tmp.path().join("DEV");
        touch(&dev.join("a").join("1.yml"));
        touch(&dev.join("@archive").join("1.yml"));
        assert_eq!(find(&dev, 1).len(), 2);
    }

    #[test]
    fn an_open_memo_lists_the_project_once_and_follows_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let dev = tmp.path().join("DEV");
        for number in 1..=50 {
            touch(&dev.join(format!("{number}.yml")));
        }
        touch(&dev.join("web").join("50.yml"));
        let paths = |number| find(&dev, number).into_iter().map(|file| (file.path, file.archived)).collect::<Vec<_>>();

        let _memo = TaskFilesMemo::open();
        assert_eq!(paths(1), [(dev.join("1.yml"), false)]);
        assert_eq!(paths(50).len(), 2, "a duplicate is still reported");
        // Another process moves, adds and deletes tickets.
        fs::create_dir_all(dev.join(ARCHIVE_DIR)).unwrap();
        fs::rename(dev.join("1.yml"), dev.join(ARCHIVE_DIR).join("1.yml")).unwrap();
        assert_eq!(paths(1), [(dev.join(ARCHIVE_DIR).join("1.yml"), true)]);
        touch(&dev.join("51.yml"));
        assert_eq!(paths(51), [(dev.join("51.yml"), false)]);
        fs::remove_file(dev.join("2.yml")).unwrap();
        assert!(paths(2).is_empty());
        fs::remove_file(dev.join("web").join("50.yml")).unwrap();
        assert_eq!(paths(50), [(dev.join("50.yml"), false)]);
    }

    #[test]
    fn archive_target_keeps_the_subfolder() {
        let dev = Path::new("/t/DEV");
        assert_eq!(archive_target(dev, &dev.join("web/12.yml"), true).unwrap(), dev.join("@archive/web/12.yml"));
        assert_eq!(archive_target(dev, &dev.join("@archive/web/12.yml"), false).unwrap(), dev.join("web/12.yml"));
        assert!(archive_target(dev, &dev.join("12.yml"), false).is_none());
        assert!(archive_target(dev, &dev.join("@archive/12.yml"), true).is_none());
    }

    #[test]
    fn parse_relative_reads_ids_from_paths() {
        let parse = |p: &str| parse_relative(Path::new(p));
        assert_eq!(parse("DEV/12.yml").unwrap().id(), "DEV-12");
        assert_eq!(parse("DEV/web/12.yml").unwrap().id(), "DEV-12");
        let archived = parse("DEV/@archive/2025/12.yml").unwrap();
        assert!(archived.archived);
        assert_eq!(archived.id(), "DEV-12");
        for not_task in [
            "DEV/config.yml",
            "@sprints/1.yml",
            "DEV/@attachments/1.yml",
            "DEV/.hidden/1.yml",
            "DEV/web/@archive/1.yml",
            "12.yml",
            "DEV/12.txt",
            "../DEV/12.yml",
        ] {
            assert!(parse(not_task).is_none(), "{not_task}");
        }
    }
}
