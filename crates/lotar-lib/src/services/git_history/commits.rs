//! The commits of a task file and the file at a commit.

use super::*;
use crate::storage::TaskId;
use crate::storage::layout::parse_relative;

#[derive(Debug, Serialize, Clone)]
pub struct FileCommitEvent {
    pub commit: String,
    pub author: String,
    pub email: String,
    #[serde(serialize_with = "crate::utils::time::serialize_rfc3339_z")]
    pub date: Timestamp,
    pub message: String,
    /// Repo-relative path of the file in this commit. Differs from the
    /// current path once the task moved (nested folder or archive, DEV-4).
    #[serde(skip)]
    pub path: PathBuf,
}

/// The commits of a ticket, newest first.
#[derive(Default)]
pub(super) struct TicketCommits {
    /// Without the merge commits.
    pub(super) events: Vec<FileCommitEvent>,
    /// Whether a merge has a version that is neither side's. Without one, each
    /// commit follows the one before it in the list.
    pub(super) merged: bool,
}

/// Commits, newest first, each with the ticket files it changed and git's
/// letter for how, and whether merges are among them.
pub(super) type TicketLog = (Vec<(CommitHeader, Vec<(String, PathBuf)>)>, bool);

/// A commit's hash, the nearest listed commits before it on each side, and
/// its date.
pub(super) type GraphCommit = (String, Vec<String>, Timestamp);

/// The places the file of one ticket can have in its project folder.
pub(super) struct TicketFiles {
    tasks_rel: PathBuf,
    pub(super) project_dir: PathBuf,
    pub(super) number: u64,
}

impl TicketFiles {
    /// `None` for a file without a ticket's number.
    fn of(tasks_rel: &Path, file: &Path) -> Option<Self> {
        let task = file.strip_prefix(tasks_rel).ok().and_then(crate::storage::layout::parse_relative);
        let number = crate::utils::filesystem::file_numeric_stem(file)?;
        let project_dir = match task {
            Some(task) => tasks_rel.join(task.project),
            // Such as the place before the tasks folder was renamed.
            None => {
                let folder = file.parent().unwrap_or(Path::new(""));
                let archive = folder.ancestors().find(|dir| dir.ends_with(crate::storage::layout::ARCHIVE_DIR));
                archive.and_then(Path::parent).unwrap_or(folder).to_path_buf()
            }
        };
        Some(Self { tasks_rel: tasks_rel.to_path_buf(), project_dir, number })
    }

    /// Takes in `012.yml` and `112.yml` for 12; [`Self::contains`] decides.
    fn pathspec(&self) -> String {
        let mut spec = ":(glob)".to_string();
        for c in GitHistory::git_path_str(&self.project_dir).chars() {
            if r"*?[\".contains(c) {
                spec.push('\\');
            }
            spec.push(c);
        }
        if !self.project_dir.as_os_str().is_empty() {
            spec.push('/');
        }
        format!("{spec}**/*{}.[yY][mM][lL]", self.number)
    }

    pub(super) fn contains(&self, path: &Path) -> bool {
        crate::utils::filesystem::file_numeric_stem(path) == Some(self.number)
            && path.strip_prefix(&self.tasks_rel).map_or(true, |rel| crate::storage::layout::parse_relative(rel).is_some())
    }

    /// Where archiving or unarchiving the file at `path` puts it.
    fn other_side_of_archive(&self, path: &Path) -> Option<PathBuf> {
        [true, false].into_iter().find_map(|archive| crate::storage::layout::archive_target(&self.project_dir, path, archive))
    }
}

/// `git diff-tree` for the files a commit renamed.
pub(super) const RENAMES: [&str; 7] = ["diff-tree", "-r", "-z", "-M", "--diff-filter=R", "--name-status", "--no-commit-id"];

impl HistoryReader {
    /// List the commits of the ticket whose file is `file_rel` (relative to
    /// the repo root), newest first. The ticket is followed by its number
    /// through the folders of its project and the archive, each event carrying
    /// the file's path in that commit (DEV-4): git's `--follow` loses a short
    /// ticket when archiving adds more text than it had, and takes another
    /// ticket with the same text for it (DEV-2168).
    fn list_commits_for_file(&mut self, file_rel: &Path) -> Result<TicketCommits, String> {
        let mut found = TicketCommits::default();
        let mut path = file_rel.to_path_buf();
        let mut before: Option<String> = None;
        loop {
            let Some(files) = TicketFiles::of(&self.tasks_rel, &path) else {
                return Ok(found);
            };
            let before_archiving = files.other_side_of_archive(&path);
            let (mut older, mut added) = self.follow_ticket(&files, path, before.as_deref())?;
            if found.events.is_empty()
                && older.events.is_empty()
                && let Some(earlier) = before_archiving.filter(|earlier| !self.repo_root.join(earlier).exists())
            {
                // Archived or brought back, and not committed since.
                (older, added) = self.follow_ticket(&files, earlier, before.as_deref())?;
            }
            found.events.extend(older.events);
            found.merged |= older.merged;
            // A renamed project or tasks folder, or a renumbered ticket.
            let Some(first) = found.events.last().filter(|_| added) else {
                return Ok(found);
            };
            let Some(source) = self.renamed_from(&first.commit, &first.path)? else {
                return Ok(found);
            };
            before = Some(first.commit.clone());
            path = source;
        }
    }

    /// The commits of the ticket at `path`, newest first and only those before
    /// the commit `before`, as long as its number stays, and whether the
    /// oldest one added its file.
    fn follow_ticket(&mut self, files: &TicketFiles, mut path: PathBuf, before: Option<&str>) -> Result<(TicketCommits, bool), String> {
        let (commits, merged) = self.ticket_log(before, std::slice::from_ref(files))?;
        let mut events = Vec::new();
        let mut added = false;
        // The file came to `path` in a commit that removed it nowhere else;
        // the commit before may have.
        let mut look_before = false;
        for (header, changes) in commits {
            let status = changes.iter().find(|(_, changed)| *changed == path).map(|(status, _)| status.as_str());
            if status.is_none() && (!look_before || changes.is_empty()) {
                continue;
            }
            let removed = || changes.iter().filter(|(status, other)| status == "D" && *other != path).map(|(_, other)| other);
            // With two files of one number, the one that only changed between
            // the archive and its folder is this ticket's.
            let before = removed().find(|other| files.other_side_of_archive(other).as_ref() == Some(&path)).or_else(|| removed().next()).cloned();
            let mut event_path = path.clone();
            if status.is_some() {
                added = status == Some("A");
                if let Some(before) = before.filter(|_| added) {
                    path = before;
                    added = false;
                }
                look_before = added;
            } else {
                look_before = false;
                // Still there when the file came to `path`: another ticket's.
                let Some(before) = before else {
                    continue;
                };
                event_path = before.clone();
                path = before;
                added = false;
            }
            events.extend(GitHistory::file_event(header, event_path));
        }
        Ok((TicketCommits { events, merged }, added))
    }

    /// Adds the edits made on a branch that still had the ticket where it was
    /// before the archive or a move, when they are newer than that: following
    /// the file by date passes them over (DEV-2308). Another ticket that had
    /// the same path was created at another time.
    fn add_edits_at_earlier_paths(&mut self, events: &mut Vec<FileCommitEvent>) -> Result<(), String> {
        let mut files: Vec<TicketFiles> = Vec::new();
        for place in events.iter().filter_map(|event| TicketFiles::of(&self.tasks_rel, &event.path)) {
            if !files.iter().any(|known| known.number == place.number && known.project_dir == place.project_dir) {
                files.push(place);
            }
        }
        if files.is_empty() {
            return Ok(());
        }
        let (mut commits, _) = self.ticket_log(None, &files)?;
        let listed: HashSet<&str> = events.iter().map(|event| event.commit.as_str()).collect();
        commits.retain(|(header, changes)| !changes.is_empty() && !listed.contains(header.sha.as_str()));
        if commits.is_empty() {
            return Ok(());
        }
        let mut known: HashSet<String> = HashSet::new();
        for event in events.iter() {
            known.extend(self.created_at(&event.commit, &event.path)?);
        }
        for (header, changes) in commits {
            for (_, path) in changes.into_iter().filter(|(status, _)| status != "D") {
                if self.created_at(&header.sha, &path)?.is_some_and(|created| known.contains(&created)) {
                    events.extend(GitHistory::file_event(header, path));
                    break;
                }
            }
        }
        events.sort_by_key(|event| std::cmp::Reverse(event.date));
        Ok(())
    }

    /// When the ticket in the file at `commit` was created.
    fn created_at(&mut self, commit: &str, path: &Path) -> Result<Option<String>, String> {
        let task = self.text_at(commit, path)?.and_then(|text| crate::storage::task::parse_task_yaml_tolerant(&text));
        Ok(task.map(|task| task.created).filter(|created| !created.is_empty()))
    }

    /// The file `commit` renamed to `path`, when it holds the same ticket: one
    /// created at the same time, as other tickets can have the same text.
    fn renamed_from(&mut self, commit: &str, path: &Path) -> Result<Option<PathBuf>, String> {
        let name = GitHistory::git_path_str(path);
        let Some(source) = self.renames(commit)?.iter().find(|(_, new)| *new == name).map(|(old, _)| PathBuf::from(old)) else {
            return Ok(None);
        };
        let mut created = |rev: &str, file: &Path| -> Result<Option<String>, String> {
            Ok(self.text_at(rev, file)?.and_then(|text| GitHistory::parse_task_yaml(&text)).map(|task| task.created))
        };
        let (old, new) = (created(&format!("{commit}^"), &source)?, created(commit, path)?);
        let same = match (old, new) {
            (Some(old), Some(new)) if !(old.is_empty() && new.is_empty()) => old == new,
            _ => source.file_name() == path.file_name(),
        };
        Ok(same.then_some(source))
    }

    /// [`GitHistory::list_commits_for_task`], and whether merges decided its text.
    pub(super) fn ticket_commits(&mut self, file_rel: &Path) -> Result<TicketCommits, String> {
        let TicketCommits { mut events, mut merged } = self.list_commits_for_file(file_rel)?;
        let moved_from = std::fs::read_to_string(self.repo_root.join(file_rel))
            .ok()
            .and_then(|content| crate::storage::task::parse_task_yaml_tolerant(&content))
            .map(|task| task.moved_from)
            .unwrap_or_default();
        let mut seen: HashSet<String> = events.iter().map(|event| event.commit.clone()).collect();
        for old in &moved_from {
            let Ok(location) = crate::storage::identity::resolve(&self.tasks_root, old) else {
                continue;
            };
            let Ok(inner) = location.file.strip_prefix(&location.root) else {
                continue;
            };
            let old_rel = self.tasks_rel.join(inner);
            let older = self.list_commits_for_file(&old_rel)?;
            merged |= older.merged;
            for event in older.events {
                if seen.insert(event.commit.clone()) {
                    events.push(event);
                }
            }
        }
        if !moved_from.is_empty() {
            events.sort_by_key(|event| std::cmp::Reverse(event.date));
        }
        if merged {
            self.add_edits_at_earlier_paths(&mut events)?;
        }
        Ok(TicketCommits { events, merged })
    }
}

impl GitHistory {
    /// The commits that changed one of `files`, up to `HEAD` or the commit
    /// before `before`.
    pub(super) fn ticket_log(repo_root: &Path, before: Option<&str>, files: &[TicketFiles]) -> Result<TicketLog, String> {
        let output = crate::utils::git::git_command(repo_root)
            // Without this git quotes and escapes names with non-ASCII letters.
            .args(["-c", "core.quotepath=off"])
            .args(["log", "--no-renames", "--name-status"])
            .arg("--pretty=format:%H%x00%an%x00%ae%x00%cI%x00%s%x00%P")
            .args([before.map_or("HEAD".to_string(), |commit| format!("{commit}^")).as_str(), "--"])
            .args(files.iter().map(TicketFiles::pathspec))
            .output()
            .map_err(|e| format!("Failed to run git: {}", e))?;
        if !output.status.success() {
            if !Self::has_commits(repo_root) {
                return Ok((Vec::new(), false));
            }
            return Err(format!("git log failed (status {}): {}", output.status, String::from_utf8_lossy(&output.stderr)));
        }

        let mut commits: Vec<(CommitHeader, Vec<(String, PathBuf)>)> = Vec::new();
        let mut merged = false;
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if line.rsplit_once('\0').is_some_and(|(_, parents)| parents.contains(' ')) {
                // git lists no files for a merge.
                merged = true;
            } else if let Some(header) = Self::parse_commit_header(line.trim()) {
                commits.push((header, Vec::new()));
            } else if let Some((status, changed)) = line.split_once('\t')
                && let Some((_, changes)) = commits.last_mut()
                && files.iter().any(|files| files.contains(Path::new(changed)))
            {
                changes.push((status.to_string(), PathBuf::from(changed)));
            }
        }
        Ok((commits, merged))
    }

    fn file_event(header: CommitHeader, path: PathBuf) -> Option<FileCommitEvent> {
        Some(FileCommitEvent { commit: header.sha, author: header.author, email: header.email, date: header.date, message: header.message?, path })
    }

    /// The commits of a task file, plus those of the files it had under
    /// earlier IDs before it moved to another project (DEV-183, `moved_from`). Newest first; a commit touching both files
    /// (the move itself) is listed once, with the task's own path.
    pub fn list_commits_for_task(repo_root: &Path, tasks_root: &Path, file_rel: &Path) -> Result<Vec<FileCommitEvent>, String> {
        HistoryReader::for_ticket(repo_root, tasks_root).ticket_commits(file_rel).map(|commits| commits.events)
    }

    /// The old and the new path of each file `commit` renamed.
    pub(super) fn renames(repo_root: &Path, commit: &str) -> Result<Vec<(String, String)>, String> {
        let output = crate::utils::git::git_command(repo_root).args(RENAMES).arg(commit).output().map_err(|e| format!("Failed to run git: {}", e))?;
        if !output.status.success() {
            return Err(format!("git diff-tree failed (status {}): {}", output.status, String::from_utf8_lossy(&output.stderr)));
        }
        Ok(Self::parse_renames(&output.stdout))
    }

    /// Reads the output of [`RENAMES`] for one commit.
    pub(super) fn parse_renames(stdout: &[u8]) -> Vec<(String, String)> {
        let stdout = String::from_utf8_lossy(stdout);
        let fields: Vec<&str> = stdout.split('\0').collect();
        // Each rename is `R097`, the old and the new path.
        fields.as_chunks::<3>().0.iter().map(|[_, old, new]| (old.to_string(), new.to_string())).collect()
    }

    /// Commits whose message names one of `ids` as a whole word (`DEV-29` is
    /// not `DEV-297`), newest first (DEV-297). Their `path` is empty.
    pub fn list_commits_mentioning(repo_root: &Path, ids: &[String]) -> Result<Vec<FileCommitEvent>, String> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut cmd = crate::utils::git::git_command(repo_root);
        cmd.args(["log", "--no-merges", "--extended-regexp", "--pretty=format:%H%x00%an%x00%ae%x00%cI%x00%s"]);
        for id in ids {
            let escaped: String = id.chars().flat_map(|c| r"\.[]()*+?{}|^$".contains(c).then_some('\\').into_iter().chain([c])).collect();
            cmd.arg(format!("--grep=(^|[^[:alnum:]_-]){escaped}($|[^[:alnum:]_])"));
        }
        let output = cmd.output().map_err(|e| format!("Failed to run git: {}", e))?;
        if !output.status.success() {
            if !Self::has_commits(repo_root) {
                return Ok(Vec::new());
            }
            return Err(format!("git log failed (status {}): {}", output.status, String::from_utf8_lossy(&output.stderr)));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| Self::parse_commit_header(line.trim()))
            .filter_map(|header| {
                Some(FileCommitEvent {
                    commit: header.sha,
                    author: header.author,
                    email: header.email,
                    date: header.date,
                    message: header.message?,
                    path: PathBuf::new(),
                })
            })
            .collect())
    }

    /// The file's path in `commit` (a full hash), from a
    /// [`Self::list_commits_for_task`] result and the current path. For a
    /// commit that didn't touch the file, the one of those paths its tree
    /// holds; `None` when it holds none, such as before the file was created.
    pub fn path_at_commit(repo_root: &Path, events: &[FileCommitEvent], commit: &str, current: &Path) -> Result<Option<PathBuf>, String> {
        if let Some(event) = events.iter().find(|event| event.commit == commit) {
            return Ok(Some(event.path.clone()));
        }
        let paths = Self::paths_of(events, current);
        let present = Self::files_at_commit(repo_root, commit, &paths)?;
        Ok(paths.into_iter().find(|path| present.contains(path)).map(PathBuf::from))
    }

    /// The paths of a ticket, the latest first.
    pub(super) fn paths_of(events: &[FileCommitEvent], current: &Path) -> Vec<String> {
        let mut paths = vec![Self::git_path_str(current)];
        // Newest first, so the latest path wins.
        for event in events {
            let path = Self::git_path_str(&event.path);
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        paths
    }

    /// The file of the task `id` in `commit`, archived or in any folder of
    /// its project; `None` when the commit holds none.
    pub fn task_path_at_commit(repo_root: &Path, tasks_rel: &Path, commit: &str, id: &TaskId) -> Result<Option<PathBuf>, String> {
        let project = Self::git_path_str(&tasks_rel.join(&id.project));
        let files = Self::files_at_commit(repo_root, commit, &[project])?;
        Ok(files.into_iter().map(PathBuf::from).find(|path| {
            let task = path.strip_prefix(tasks_rel).ok().and_then(parse_relative);
            task.is_some_and(|task| task.project == id.project && task.number == id.number)
        }))
    }

    /// The files `commit` holds at or below `paths`.
    fn files_at_commit(repo_root: &Path, commit: &str, paths: &[String]) -> Result<Vec<String>, String> {
        let output = crate::utils::git::git_command(repo_root)
            .args(["ls-tree", "-r", "-z", "--name-only", "--full-tree", commit, "--"])
            .args(paths)
            .output()
            .map_err(|e| format!("Failed to run git: {}", e))?;
        if !output.status.success() {
            return Err(format!("git ls-tree failed (status {}): {}", output.status, String::from_utf8_lossy(&output.stderr)));
        }
        Ok(String::from_utf8_lossy(&output.stdout).split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect())
    }

    /// The full hash of a commit given as a short hash, branch, tag or `HEAD~2`.
    pub fn resolve_commit(repo_root: &Path, rev: &str) -> Result<String, String> {
        Self::ensure_safe_git_rev(rev)?;
        let output = crate::utils::git::git_command(repo_root)
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("{rev}^{{commit}}"))
            .output()
            .map_err(|e| format!("Failed to run git: {}", e))?;
        if !output.status.success() {
            return Err(format!("Commit '{rev}' not found, or the short hash is ambiguous"));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// A task file's text at a commit, without a byte order mark; bytes that
    /// aren't UTF-8 are replaced.
    pub fn show_file_at(repo_root: &Path, commit: &str, file_rel: &Path) -> Result<String, String> {
        Self::ensure_safe_git_rev(commit)?;
        let spec = format!("{}:{}", commit, Self::git_path_str(file_rel));
        let output = crate::utils::git::git_command(repo_root).arg("show").arg(spec).output().map_err(|e| format!("Failed to run git: {}", e))?;
        if !output.status.success() {
            return Err(format!("git show failed (status {}): {}", output.status, String::from_utf8_lossy(&output.stderr)));
        }
        Ok(crate::utils::yaml::without_bom(&String::from_utf8_lossy(&output.stdout)).to_string())
    }

    /// Get raw patch for a specific commit restricted to file
    pub fn show_file_diff(repo_root: &Path, commit: &str, file_rel: &Path) -> Result<String, String> {
        Self::ensure_safe_git_rev(commit)?;
        let output = crate::utils::git::git_command(repo_root)
            .arg("show")
            .arg(commit)
            .arg("--")
            .arg(Self::git_path_arg(file_rel))
            .output()
            .map_err(|e| format!("Failed to run git: {}", e))?;
        if !output.status.success() {
            return Err(format!("git show failed (status {}): {}", output.status, String::from_utf8_lossy(&output.stderr)));
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }
}
