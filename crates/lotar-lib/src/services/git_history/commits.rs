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

impl GitHistory {
    /// List commits touching a specific file (relative to repo root),
    /// newest first. Follows renames, so a task moved into a subfolder or the
    /// archive keeps its earlier history; each event carries the file's path
    /// in that commit (DEV-4). `--follow` also takes a new file that resembles
    /// another one for its copy; the other file's commits are left out.
    pub fn list_commits_for_file(repo_root: &Path, file_rel: &Path) -> Result<Vec<FileCommitEvent>, String> {
        let output = crate::utils::git::git_command(repo_root)
            // Without this git quotes and escapes names with non-ASCII letters.
            .args(["-c", "core.quotepath=off"])
            .args(["log", "--no-merges", "--follow", "--name-status"])
            .arg("--pretty=format:%H%x00%an%x00%ae%x00%cI%x00%s")
            .arg("--")
            .arg(Self::git_path_arg(file_rel))
            .output()
            .map_err(|e| format!("Failed to run git: {}", e))?;
        if !output.status.success() {
            if !Self::has_commits(repo_root) {
                return Ok(Vec::new());
            }
            return Err(format!("git log failed (status {}): {}", output.status, String::from_utf8_lossy(&output.stderr)));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);

        let mut items: Vec<FileCommitEvent> = Vec::new();
        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(header) = Self::parse_commit_header(trimmed) {
                let Some(message) = header.message else {
                    continue;
                };
                items.push(FileCommitEvent {
                    commit: header.sha,
                    author: header.author,
                    email: header.email,
                    date: header.date,
                    message,
                    path: file_rel.to_path_buf(),
                });
            } else if let Some(last) = items.last_mut()
                && let Some(path) = trimmed.rsplit('\t').next()
                && trimmed.contains('\t')
            {
                // `M\tpath` or `R097\told\tnew`: the file is at the last path.
                last.path = PathBuf::from(path);
                if trimmed.starts_with('C') {
                    break;
                }
            }
        }

        Ok(items)
    }

    /// [`Self::list_commits_for_file`] for a task file, plus the commits of
    /// the files it had under earlier IDs before it moved to another project
    /// (DEV-183, `moved_from`). Newest first; a commit touching both files
    /// (the move itself) is listed once, with the task's own path.
    pub fn list_commits_for_task(repo_root: &Path, tasks_root: &Path, file_rel: &Path) -> Result<Vec<FileCommitEvent>, String> {
        let mut events = Self::list_commits_for_file(repo_root, file_rel)?;
        let moved_from = std::fs::read_to_string(repo_root.join(file_rel))
            .ok()
            .and_then(|content| crate::storage::task::parse_task_yaml_tolerant(&content))
            .map(|task| task.moved_from)
            .unwrap_or_default();
        if moved_from.is_empty() {
            return Ok(events);
        }
        let tasks_rel = crate::utils::git::repo_relative_path(repo_root, tasks_root).unwrap_or_else(|| tasks_root.to_path_buf());
        let mut seen: std::collections::HashSet<String> = events.iter().map(|event| event.commit.clone()).collect();
        for old in moved_from {
            let Ok(location) = crate::storage::identity::resolve(tasks_root, &old) else {
                continue;
            };
            let Ok(inner) = location.file.strip_prefix(&location.root) else {
                continue;
            };
            let old_rel = tasks_rel.join(inner);
            for event in Self::list_commits_for_file(repo_root, &old_rel)? {
                if seen.insert(event.commit.clone()) {
                    events.push(event);
                }
            }
        }
        events.sort_by_key(|event| std::cmp::Reverse(event.date));
        Ok(events)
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
    /// [`Self::list_commits_for_file`] result and the current path. For a
    /// commit that didn't touch the file, the one of those paths its tree
    /// holds; `None` when it holds none, such as before the file was created.
    pub fn path_at_commit(repo_root: &Path, events: &[FileCommitEvent], commit: &str, current: &Path) -> Result<Option<PathBuf>, String> {
        if let Some(event) = events.iter().find(|event| event.commit == commit) {
            return Ok(Some(event.path.clone()));
        }
        // Newest first, so the latest path wins.
        let mut paths = vec![Self::git_path_str(current)];
        for event in events {
            let path = Self::git_path_str(&event.path);
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        let present = Self::files_at_commit(repo_root, commit, &paths)?;
        Ok(paths.into_iter().find(|path| present.contains(path)).map(PathBuf::from))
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
