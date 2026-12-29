//! Task history read from git: the commits of a task file, the activity
//! feed and the file at a commit.

use crate::services::history_compaction::compact_legacy_change;
use crate::utils::time;
use crate::utils::time::Rfc3339;
use jiff::SignedDuration;
use jiff::Timestamp;
use serde::Serialize;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use crate::storage::task::Task;
use crate::types::{TaskChange, TaskChangeLogEntry};

mod activity;
mod blob_batch;
mod commits;
mod values;

pub use activity::{ActivityCommit, ActivityFeedChange, ActivityFeedHistoryEntry, ActivityFeedItem, ActivityItem, AuthorActivity, ChangedTaskSummary, GroupBy};
pub use blob_batch::BlobBatch;
pub use commits::FileCommitEvent;
pub use values::{ValueChange, ValueHistory};

#[derive(Debug, Serialize, Clone)]
pub struct PropertyChange<T> {
    pub field: String,
    pub old: Option<T>,
    pub new: Option<T>,
    #[serde(serialize_with = "crate::utils::time::serialize_rfc3339_z")]
    pub at: Timestamp,
    pub commit: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct TaskHistory<T> {
    pub id: String,
    pub file: PathBuf,
    pub changes: Vec<PropertyChange<T>>,
}

#[derive(Debug, Clone)]
struct ParsedCommit {
    sha: String,
    author: String,
    email: String,
    date: Timestamp,
    message: String,
    files: Vec<PathBuf>,
}

pub struct GitHistory;

/// NUL-separated `git log` commit header fields.
struct CommitHeader {
    sha: String,
    author: String,
    email: String,
    date: Timestamp,
    message: Option<String>,
}

impl GitHistory {
    fn git_path_str(path: &Path) -> String {
        #[cfg(windows)]
        {
            path.to_string_lossy().replace('\\', "/")
        }
        #[cfg(not(windows))]
        {
            path.to_string_lossy().to_string()
        }
    }

    /// The folder name of the project an optional `project` filter names, in
    /// any letter case; `None` for no or a blank filter. Rejects anything but
    /// the name of a project folder, so the filter cannot widen the git log
    /// scope outside the tasks directory.
    fn resolve_project_filter(repo_root: &Path, tasks_rel: &Path, project: Option<&str>) -> Result<Option<String>, String> {
        let Some(project) = project.map(str::trim).filter(|project| !project.is_empty()) else {
            return Ok(None);
        };
        if project.contains(['/', '\\', '\u{0}']) || project == "." || project == ".." {
            return Err(format!("Invalid project filter: '{project}'"));
        }
        crate::utils::project::project_folder(project, &repo_root.join(tasks_rel)).map(Some).ok_or_else(|| format!("Unknown project: '{project}'"))
    }

    /// The directory whose history `project`, a resolved filter, covers.
    fn project_pathspec(tasks_rel: &Path, project: Option<&str>) -> PathBuf {
        project.map_or_else(|| tasks_rel.to_path_buf(), |project| tasks_rel.join(project))
    }

    /// `path` as a git pathspec; the repository root itself is `.`, since git
    /// refuses an empty one.
    fn git_path_arg(path: &Path) -> OsString {
        if path.as_os_str().is_empty() {
            return OsString::from(".");
        }
        OsString::from(Self::git_path_str(path))
    }

    /// Parse one `--pretty=format:%H%x00%an%x00%ae%x00%cI[%x00%s]` header line.
    fn parse_commit_header(line: &str) -> Option<CommitHeader> {
        if !line.contains('\u{0000}') {
            return None;
        }
        let parts: Vec<&str> = line.split('\u{0000}').collect();
        if parts.len() < 4 {
            return None;
        }
        let date = time::parse_rfc3339(parts[3]).ok()?;
        Some(CommitHeader {
            sha: parts[0].to_string(),
            author: parts[1].to_string(),
            email: parts[2].to_string(),
            date,
            message: parts.get(4).map(|s| s.to_string()),
        })
    }

    /// Run `git log` with NUL-separated headers and `file_options`
    /// (such as `--name-only`) over the given pathspecs, returning raw stdout
    /// for line-by-line parsing.
    fn run_git_log(
        repo_root: &Path,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
        with_message: bool,
        file_options: &[&str],
        page: Option<std::ops::Range<usize>>,
        pathspecs: &[PathBuf],
    ) -> Result<String, String> {
        let mut cmd = crate::utils::git::git_command(repo_root);
        // Without this git quotes and escapes names with non-ASCII letters.
        cmd.args(["-c", "core.quotepath=off"]);
        cmd.arg("log");
        cmd.arg("--no-merges");
        if let Some(s) = since {
            cmd.arg(format!("--since={}", s.to_rfc3339()));
        }
        if let Some(u) = until {
            cmd.arg(format!("--until={}", u.to_rfc3339()));
        }
        if let Some(page) = page {
            cmd.arg(format!("--skip={}", page.start));
            cmd.arg(format!("--max-count={}", page.len()));
        }
        cmd.args(file_options);
        if with_message {
            cmd.arg("--pretty=format:%H%x00%an%x00%ae%x00%cI%x00%s");
        } else {
            cmd.arg("--pretty=format:%H%x00%an%x00%ae%x00%cI");
        }
        cmd.arg("--");
        for path in pathspecs {
            cmd.arg(Self::git_path_arg(path));
        }

        let output = cmd.output().map_err(|e| format!("Failed to run git: {}", e))?;
        if !output.status.success() {
            // A repository without commits yet (fresh `git init`) has no
            // history; that is an empty result, not an error (DEV-217).
            if !Self::has_commits(repo_root) {
                return Ok(String::new());
            }
            return Err(format!("git log failed (status {}): {}", output.status, String::from_utf8_lossy(&output.stderr)));
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    /// Whether the repository's HEAD points at a commit. Asked of git
    /// directly rather than read from (possibly translated) error text.
    fn has_commits(repo_root: &Path) -> bool {
        crate::utils::git::git_command(repo_root)
            .args(["rev-parse", "--verify", "--quiet", "HEAD"])
            .output()
            .map(|output| output.status.success())
            .unwrap_or(true)
    }

    /// Reject commit references that git would parse as command-line options
    /// (leading `-`, e.g. `--output=<path>`) or that carry control characters.
    pub fn ensure_safe_git_rev(rev: &str) -> Result<(), String> {
        if rev.is_empty() || rev.starts_with('-') || rev.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!("Invalid commit reference '{}'", rev));
        }
        Ok(())
    }

    /// Task ID and project of a repo-relative path under the tasks folder,
    /// in any subfolder or the archive (DEV-4).
    fn task_id_from_path(tasks_rel: &Path, file_rel: &Path) -> Option<(String, String)> {
        let rel = file_rel.strip_prefix(tasks_rel).ok()?;
        let task = crate::storage::layout::parse_relative(rel)?;
        Some((task.id(), task.project))
    }

    /// Project of a repo-relative `.yml` path: the first folder below the tasks
    /// folder, for tickets and other files such as its config. `None` for files
    /// of no project (the global config, `@sprints` and other `@` folders).
    fn project_from_path(tasks_rel: &Path, file_rel: &Path) -> Option<String> {
        if !file_rel.extension()?.eq_ignore_ascii_case("yml") {
            return None;
        }
        let folders = file_rel.strip_prefix(tasks_rel).ok()?.parent()?;
        let project = folders.iter().next()?.to_str()?;
        crate::storage::safety::is_valid_project_prefix(project).then(|| project.to_string())
    }

    /// Every task file under the tasks folder (or one project), archive
    /// included: history views cover tasks archived since.
    fn all_task_files(tasks_abs: &Path, project_filter: Option<&str>) -> Vec<PathBuf> {
        let projects: Vec<(String, PathBuf)> = match project_filter {
            Some(project) => vec![(project.to_string(), tasks_abs.join(project))],
            None => crate::utils::filesystem::list_visible_subdirs(tasks_abs),
        };
        projects
            .into_iter()
            .flat_map(|(_, dir)| crate::storage::layout::task_files(&dir, crate::storage::layout::ArchiveFilter::All))
            .map(|file| file.path)
            .collect()
    }

    fn parse_task_yaml(content: &str) -> Option<Task> {
        crate::utils::yaml::from_str::<Task>(content).ok()
    }

    /// Reads through the shared batch process when it is running, and falls
    /// back to `git show` when it could not start or has failed. A batch
    /// that timed out is an error: git hangs, and `git show` would too.
    fn load_task_version_batched(blobs: &mut Option<BlobBatch>, repo_root: &Path, commit: &str, file_rel: &Path) -> Result<Option<Task>, String> {
        if let Some(batch) = blobs.as_mut() {
            match batch.read(commit, &Self::git_path_str(file_rel)) {
                Ok(content) => return Ok(content.and_then(|text| Self::parse_task_yaml(&text))),
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return Err(format!("Failed to run git: {}", e)),
                Err(_) => *blobs = None,
            }
        }
        Ok(Self::load_task_version(repo_root, commit, file_rel))
    }

    fn load_task_version(repo_root: &Path, commit: &str, file_rel: &Path) -> Option<Task> {
        match Self::show_file_at(repo_root, commit, file_rel) {
            Ok(content) => Self::parse_task_yaml(&content),
            Err(_) => None,
        }
    }
}
