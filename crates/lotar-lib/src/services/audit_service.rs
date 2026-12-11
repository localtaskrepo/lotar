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

/// A long-lived `git cat-file --batch` process: each read is one request
/// line and one response, so reading many blobs costs one spawn. A reader
/// thread parses the responses, so a read can give up after a timeout
/// (DEV-466).
pub struct BlobBatch {
    child: std::process::Child,
    /// `None` once [`Drop`] closed it.
    stdin: Option<std::process::ChildStdin>,
    responses: std::sync::mpsc::Receiver<std::io::Result<Option<String>>>,
    timeout: std::time::Duration,
}

impl BlobBatch {
    pub fn spawn(repo_root: &Path) -> std::io::Result<Self> {
        Self::spawn_within(crate::utils::git::git_command(repo_root).args(["cat-file", "--batch"]).command_mut(), crate::utils::git::GIT_TIMEOUT)
    }

    /// Runs `command` as the batch process; each read waits at most `timeout`.
    fn spawn_within(command: &mut std::process::Command, timeout: std::time::Duration) -> std::io::Result<Self> {
        use std::process::Stdio;
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = crate::utils::git::spawn_in_process_group(command)?;
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
        let (sender, responses) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut stdout = std::io::BufReader::new(stdout);
            loop {
                let response = Self::read_response(&mut stdout);
                let failed = response.is_err();
                if sender.send(response).is_err() || failed {
                    break;
                }
            }
        });
        Ok(Self { child, stdin: Some(stdin), responses, timeout })
    }

    /// The blob at `rev:path`, `Ok(None)` when it does not exist there (a
    /// root commit's parent, a file added or deleted by the commit). An `Err`
    /// means the process is unusable; `TimedOut` when it did not answer.
    pub fn read(&mut self, rev: &str, path: &str) -> std::io::Result<Option<String>> {
        use std::io::Write;
        use std::sync::mpsc::RecvTimeoutError;
        if AuditService::ensure_safe_git_rev(rev).is_err() || path.contains('\n') {
            return Ok(None);
        }
        let stdin = self.stdin.as_mut().ok_or_else(|| std::io::Error::other("git cat-file input closed"))?;
        writeln!(stdin, "{}:{}", rev, path)?;
        stdin.flush()?;
        match self.responses.recv_timeout(self.timeout) {
            Ok(response) => response,
            Err(RecvTimeoutError::Timeout) => {
                crate::utils::git::kill_process_group(&mut self.child);
                Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("git cat-file did not finish within {}s", self.timeout.as_secs())))
            }
            Err(RecvTimeoutError::Disconnected) => Err(std::io::Error::other("git cat-file exited")),
        }
    }

    fn read_response(stdout: &mut impl std::io::BufRead) -> std::io::Result<Option<String>> {
        let mut header = String::new();
        if stdout.read_line(&mut header)? == 0 {
            return Err(std::io::Error::other("git cat-file exited"));
        }
        let header = header.trim_end();
        // "<oid> <type> <size>", or "<spec> missing" / "<spec> ambiguous".
        let mut parts = header.rsplitn(3, ' ');
        let size = parts.next().unwrap_or_default();
        let kind = parts.next().unwrap_or_default();
        let Ok(size) = size.parse::<usize>() else {
            return Ok(None);
        };
        let mut body = vec![0u8; size + 1];
        stdout.read_exact(&mut body)?;
        body.truncate(size);
        if kind != "blob" {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&body).into_owned()))
    }
}

/// How long a dropped [`BlobBatch`] waits for git to exit at the end of its
/// input before it is killed.
const BLOB_BATCH_EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

impl Drop for BlobBatch {
    /// Closes git's input, so a healthy `git cat-file --batch` exits on its
    /// own; only one still running after [`BLOB_BATCH_EXIT_WAIT`] is killed.
    /// Killing walks the process table (DEV-808), which a normal end of the
    /// activity feed does not need (DEV-935).
    fn drop(&mut self) {
        drop(self.stdin.take());
        let deadline = std::time::Instant::now() + BLOB_BATCH_EXIT_WAIT;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(5)),
                _ => break,
            }
        }
        crate::utils::git::kill_process_group(&mut self.child);
    }
}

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

#[derive(Debug, Serialize, Clone)]
pub struct ActivityFeedChange {
    pub field: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new: Option<String>,
}

#[derive(Debug, Serialize, Clone)]
pub struct ActivityFeedHistoryEntry {
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    pub changes: Vec<ActivityFeedChange>,
}

#[derive(Debug, Serialize, Clone)]
pub struct ActivityFeedItem {
    pub commit: String,
    pub author: String,
    pub email: String,
    #[serde(serialize_with = "crate::utils::time::serialize_rfc3339_z")]
    pub date: Timestamp,
    pub message: String,
    pub task_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
    pub history: Vec<ActivityFeedHistoryEntry>,
}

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

pub struct AuditService;

fn classify_change(field: &str) -> &'static str {
    let lower = field.to_lowercase();
    if lower == "created" {
        return "created";
    }
    if lower.starts_with("comment") {
        return "comment";
    }
    if lower.contains("status") {
        return "status";
    }
    if lower.contains("assignee") || lower.contains("reporter") || lower.contains("owner") {
        return "assignment";
    }
    if lower.contains("tag") {
        return "tags";
    }
    if lower.contains("relationship") {
        return "relationships";
    }
    if lower.contains("custom") {
        return "custom";
    }
    if lower.contains("description") || lower.contains("title") || lower.contains("subtitle") {
        return "content";
    }
    if lower.contains("due") || lower.contains("effort") {
        return "planning";
    }
    "other"
}

fn history_signature(entry: &TaskChangeLogEntry) -> String {
    let mut key = String::new();
    key.push_str(entry.at.as_str());
    key.push('|');
    // Compacting legacy relationship and description history must not replay old activity.
    let changes: Vec<_> = entry.changes.iter().map(|change| compact_legacy_change(change).map_or(Cow::Borrowed(change), Cow::Owned)).collect();
    if let Ok(json) = serde_json::to_string(&changes) {
        key.push_str(json.as_str());
    }
    key
}

/// The field of a comment's feed change, as the history marker comments
/// wrote before DEV-1035.
const COMMENT_FIELD: &str = "comment_added";

/// A task's activity: its history without `comment_added` markers, plus one
/// entry per comment at the comment's time and author. Comments write no
/// marker since DEV-1035 and the repair removes old ones, so the feed takes
/// comments from the comments list for repaired and unrepaired files alike.
fn activity_entries(task: &Task) -> Vec<TaskChangeLogEntry> {
    let history = task.history.iter().filter_map(|entry| {
        if !entry.changes.iter().any(|change| change.field == COMMENT_FIELD) {
            return Some(entry.clone());
        }
        let changes: Vec<TaskChange> = entry.changes.iter().filter(|change| change.field != COMMENT_FIELD).cloned().collect();
        (!changes.is_empty()).then(|| TaskChangeLogEntry { changes, ..entry.clone() })
    });
    let comments = task.comments.iter().map(|comment| TaskChangeLogEntry {
        at: comment.date.clone(),
        actor: comment.author.clone(),
        changes: vec![TaskChange { field: COMMENT_FIELD.to_string(), old: None, new: None }],
        ..Default::default()
    });
    history.chain(comments).collect()
}

fn extract_new_history_entries(previous: &[TaskChangeLogEntry], current: &[TaskChangeLogEntry]) -> Vec<TaskChangeLogEntry> {
    let mut seen: HashSet<String> = HashSet::new();
    for entry in previous {
        seen.insert(history_signature(entry));
    }
    current.iter().filter(|entry| !seen.contains(&history_signature(entry))).cloned().collect()
}

/// The longest change value a feed item carries, in characters: the feed
/// shows values inline, and a ticket's own history keeps them whole (DEV-1338).
const FEED_VALUE_MAX_CHARS: usize = 200;

/// `value` cut to [`FEED_VALUE_MAX_CHARS`] characters, the last one `…`, when
/// it is longer than that.
fn feed_value(value: Option<String>) -> Option<String> {
    let mut value = value?;
    if value.chars().nth(FEED_VALUE_MAX_CHARS).is_some()
        && let Some((cut, _)) = value.char_indices().nth(FEED_VALUE_MAX_CHARS - 1)
    {
        value.truncate(cut);
        value.push('…');
    }
    Some(value)
}

fn to_feed_history_entry(entry: TaskChangeLogEntry) -> ActivityFeedHistoryEntry {
    ActivityFeedHistoryEntry {
        at: entry.at,
        actor: entry.actor,
        changes: entry
            .changes
            .into_iter()
            .map(|change: TaskChange| {
                let TaskChange { field, old, new } = change;
                ActivityFeedChange { kind: classify_change(&field).to_string(), field, old: feed_value(old), new: feed_value(new) }
            })
            .collect(),
    }
}

/// NUL-separated `git log` commit header fields.
struct CommitHeader {
    sha: String,
    author: String,
    email: String,
    date: Timestamp,
    message: Option<String>,
}

impl AuditService {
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

    /// Resolve an optional HTTP-provided `project` filter to a pathspec under
    /// `tasks_rel`. Rejects traversal and non-directory values so the filter
    /// cannot widen the git log scope outside the tasks directory.
    fn resolve_project_pathspec(tasks_rel: &Path, project: Option<&str>) -> Result<PathBuf, String> {
        let Some(project) = project else {
            return Ok(tasks_rel.to_path_buf());
        };
        let trimmed = project.trim();
        if trimmed.is_empty() {
            return Ok(tasks_rel.to_path_buf());
        }
        if trimmed.contains(['/', '\\', '\u{0}']) || trimmed == "." || trimmed == ".." || trimmed.split('/').any(|part| part == "..") {
            return Err(format!("Invalid project filter: '{}'", trimmed));
        }
        let dir = tasks_rel.join(trimmed);
        if !dir.is_dir() {
            return Err(format!("Unknown project: '{}'", trimmed));
        }
        Ok(dir)
    }

    fn git_path_arg(path: &Path) -> OsString {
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

    /// Run `git log` with NUL-separated headers (and optional `--name-only`)
    /// over the given pathspecs, returning raw stdout for line-by-line parsing.
    fn run_git_log(
        repo_root: &Path,
        since: Option<Timestamp>,
        until: Option<Timestamp>,
        with_message: bool,
        name_only: bool,
        page: Option<std::ops::Range<usize>>,
        pathspecs: &[PathBuf],
    ) -> Result<String, String> {
        let mut cmd = crate::utils::git::git_command(repo_root);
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
        if name_only {
            cmd.arg("--name-only");
        }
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

    /// List commits touching a specific file (relative to repo root),
    /// newest first. Follows renames, so a task moved into a subfolder or the
    /// archive keeps its earlier history; each event carries the file's path
    /// in that commit (DEV-4).
    pub fn list_commits_for_file(repo_root: &Path, file_rel: &Path) -> Result<Vec<FileCommitEvent>, String> {
        let output = crate::utils::git::git_command(repo_root)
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

    /// The file's path in `commit`, from a [`Self::list_commits_for_file`]
    /// result; the current path when the commit is not in the list.
    pub fn path_at_commit<'a>(events: &'a [FileCommitEvent], commit: &str, current: &'a Path) -> &'a Path {
        events
            .iter()
            .find(|event| event.commit == commit || (commit.len() >= 4 && event.commit.starts_with(commit)))
            .map(|event| event.path.as_path())
            .unwrap_or(current)
    }

    pub fn list_activity_feed(
        repo_root: &Path,
        tasks_rel: &Path,
        since: Timestamp,
        until: Timestamp,
        project_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ActivityFeedItem>, String> {
        let tasks_root_abs = repo_root.join(tasks_rel);
        let tasks_tracked = Self::tasks_are_tracked(repo_root, tasks_rel);
        let resolved_project_path = match project_filter {
            Some(project) => match Self::resolve_project_path(&tasks_root_abs, tasks_rel, project) {
                Some(path) => Some(path),
                None => return Err(format!("Unknown project: '{}'", project)),
            },
            None => None,
        };

        let path_filters = if tasks_tracked {
            let mut filters = Vec::new();
            if let Some(path) = resolved_project_path.clone() {
                filters.push(path);
            } else {
                filters.push(tasks_rel.to_path_buf());
            }
            Some(filters)
        } else {
            None
        };

        let path_filters = path_filters.unwrap_or_default();
        let mut feed = if tasks_tracked {
            Self::newest_tracked_activity(repo_root, tasks_rel, since, until, project_filter, limit, &path_filters)?
        } else {
            // Untracked history comes from the files; commits only name the
            // entries, so the newest `limit` of them are enough.
            let commits = Self::collect_commits(repo_root, since, until, 0..limit, &path_filters)?;
            Self::build_untracked_activity_feed(&tasks_root_abs, tasks_rel, commits, since, until, project_filter)?
        };
        feed.truncate(limit);
        Ok(feed)
    }

    /// The newest `limit` feed items of tracked tickets: the window's commits
    /// in pages from the newest, so a small limit reads few ticket files
    /// instead of every commit of the window (DEV-1338).
    fn newest_tracked_activity(
        repo_root: &Path,
        tasks_rel: &Path,
        since: Timestamp,
        until: Timestamp,
        project_filter: Option<&str>,
        limit: usize,
        path_filters: &[PathBuf],
    ) -> Result<Vec<ActivityFeedItem>, String> {
        // One `git cat-file --batch` process serves every blob in the window
        // instead of two `git show` spawns per (commit, file) (DEV-292).
        let mut blobs = BlobBatch::spawn(repo_root).ok();
        let mut feed = Vec::new();
        let mut page = 0..limit.max(50);
        loop {
            let commits = Self::collect_commits(repo_root, since, until, page.clone(), path_filters)?;
            let last_page = commits.len() < page.len();
            Self::add_tracked_activity(&mut feed, limit, repo_root, tasks_rel, commits, project_filter, &mut blobs)?;
            if last_page || feed.len() >= limit {
                break;
            }
            page = page.end..page.end + page.len() * 2;
        }
        // Stable: commits of the same second keep git's order, newest first.
        feed.sort_by_key(|item| std::cmp::Reverse(item.date));
        Ok(feed)
    }

    fn tasks_are_tracked(repo_root: &Path, tasks_rel: &Path) -> bool {
        let mut cmd = crate::utils::git::git_command(repo_root);
        cmd.arg("ls-files");
        cmd.arg(Self::git_path_arg(tasks_rel));
        match cmd.output() {
            Ok(output) if output.status.success() => !output.stdout.is_empty(),
            _ => false,
        }
    }

    fn resolve_project_path(tasks_root_abs: &Path, tasks_rel: &Path, project_filter: &str) -> Option<PathBuf> {
        if let Ok(entries) = fs::read_dir(tasks_root_abs) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let name = match path.file_name().and_then(|s| s.to_str()) {
                    Some(name) => name,
                    None => continue,
                };
                if name.eq_ignore_ascii_case(project_filter) {
                    return Some(tasks_rel.join(name));
                }
            }
        }
        None
    }

    fn collect_commits(
        repo_root: &Path,
        since: Timestamp,
        until: Timestamp,
        page: std::ops::Range<usize>,
        path_filters: &[PathBuf],
    ) -> Result<Vec<ParsedCommit>, String> {
        let stdout = Self::run_git_log(repo_root, Some(since), Some(until), true, true, Some(page), path_filters)?;

        let mut commits: Vec<ParsedCommit> = Vec::new();
        let mut current: Option<ParsedCommit> = None;
        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                if let Some(commit) = current.take() {
                    commits.push(commit);
                }
                continue;
            }
            if trimmed.contains('\u{0000}') {
                if let Some(commit) = current.take() {
                    commits.push(commit);
                }
                let Some(header) = Self::parse_commit_header(trimmed) else {
                    continue;
                };
                let Some(message) = header.message else {
                    continue;
                };
                current = Some(ParsedCommit { sha: header.sha, author: header.author, email: header.email, date: header.date, message, files: Vec::new() });
                continue;
            }
            if let Some(commit) = current.as_mut() {
                commit.files.push(PathBuf::from(trimmed));
            }
        }
        if let Some(commit) = current.take() {
            commits.push(commit);
        }
        Ok(commits)
    }

    /// Appends the items of `commits`, newest first as git lists them, until
    /// `feed` holds `limit` items; a commit's items are added whole.
    fn add_tracked_activity(
        feed: &mut Vec<ActivityFeedItem>,
        limit: usize,
        repo_root: &Path,
        tasks_rel: &Path,
        commits: Vec<ParsedCommit>,
        project_filter: Option<&str>,
        blobs: &mut Option<BlobBatch>,
    ) -> Result<(), String> {
        for commit in commits.into_iter() {
            if feed.len() >= limit {
                break;
            }
            if commit.files.is_empty() {
                continue;
            }
            let mut per_task: HashMap<String, ActivityFeedItem> = HashMap::new();
            for file_rel in commit.files.iter() {
                if !file_rel.starts_with(tasks_rel) {
                    continue;
                }
                if file_rel.extension().and_then(|e| e.to_str()) != Some("yml") {
                    continue;
                }
                let (task_id, project_prefix) = match Self::task_id_from_path(tasks_rel, file_rel) {
                    Some(data) => data,
                    None => continue,
                };
                if let Some(filter) = project_filter
                    && !project_prefix.eq_ignore_ascii_case(filter)
                {
                    continue;
                }

                let current_task = Self::load_task_version_batched(blobs, repo_root, &commit.sha, file_rel)?;
                let previous_task = Self::load_task_version_batched(blobs, repo_root, &format!("{}^", commit.sha), file_rel)?;

                let current_history = current_task.as_ref().map(activity_entries).unwrap_or_default();
                let previous_history = previous_task.as_ref().map(activity_entries).unwrap_or_default();

                let mut new_entries = extract_new_history_entries(&previous_history, &current_history);
                if new_entries.is_empty() {
                    continue;
                }
                new_entries.sort_by(|a, b| a.at.cmp(&b.at));

                let title = current_task.as_ref().or(previous_task.as_ref()).map(|task| task.title.clone());

                let entry = per_task.entry(task_id.clone()).or_insert_with(|| ActivityFeedItem {
                    commit: commit.sha.clone(),
                    author: commit.author.clone(),
                    email: commit.email.clone(),
                    date: commit.date,
                    message: commit.message.clone(),
                    task_id: task_id.clone(),
                    task_title: title.clone(),
                    history: Vec::new(),
                });
                if entry.task_title.is_none() {
                    entry.task_title = title;
                }

                entry.history.extend(new_entries.into_iter().map(to_feed_history_entry));
            }

            let mut items: Vec<ActivityFeedItem> = per_task.into_values().filter(|item| !item.history.is_empty()).collect();
            items.sort_by(|a, b| b.task_id.cmp(&a.task_id));
            for mut item in items {
                item.history.sort_by(|a, b| a.at.cmp(&b.at));
                feed.push(item);
            }
        }
        Ok(())
    }

    fn build_untracked_activity_feed(
        tasks_root_abs: &Path,
        tasks_rel: &Path,
        commits: Vec<ParsedCommit>,
        since: Timestamp,
        until: Timestamp,
        project_filter: Option<&str>,
    ) -> Result<Vec<ActivityFeedItem>, String> {
        if !tasks_root_abs.exists() {
            return Ok(Vec::new());
        }

        let commit_refs = commits;
        let mut feed: HashMap<(String, String), ActivityFeedItem> = HashMap::new();
        let project_filter_lower = project_filter.map(|p| p.to_string());

        let projects = fs::read_dir(tasks_root_abs).map_err(|e| format!("Failed to read tasks directory {}: {}", tasks_root_abs.display(), e))?;

        for project_entry in projects.flatten() {
            let project_path = project_entry.path();
            if !project_path.is_dir() {
                continue;
            }
            let project_name = match project_path.file_name().and_then(|s| s.to_str()) {
                Some(name) => name.to_string(),
                None => continue,
            };
            if let Some(filter) = project_filter_lower.as_ref()
                && !project_name.eq_ignore_ascii_case(filter)
            {
                continue;
            }

            fs::read_dir(&project_path).map_err(|e| format!("Failed to read project directory {}: {}", project_path.display(), e))?;

            for file_path in Self::all_task_files(tasks_root_abs, Some(&project_name)) {
                let rel = match file_path.strip_prefix(tasks_root_abs) {
                    Ok(rel) => rel,
                    Err(_) => continue,
                };
                let repo_rel = tasks_rel.join(rel);
                let (task_id, _project_prefix) = match Self::task_id_from_path(tasks_rel, &repo_rel) {
                    Some(info) => info,
                    None => continue,
                };

                let task = match crate::storage::search::StorageSearch::load_task_file(&file_path) {
                    Some(task) => task,
                    None => continue,
                };

                let mut entries: Vec<TaskChangeLogEntry> = activity_entries(&task)
                    .into_iter()
                    .filter(|entry| match Self::parse_history_timestamp(entry) {
                        Some(ts) => ts >= since && ts <= until,
                        None => false,
                    })
                    .collect();
                if entries.is_empty() {
                    continue;
                }
                entries.sort_by(|a, b| a.at.cmp(&b.at));

                let task_title = task.title.clone();
                // Commit messages from before a move name an old ID (DEV-183).
                let mut aliases = vec![task_id.clone()];
                aliases.extend(task.moved_from.iter().cloned());

                for entry in entries.into_iter() {
                    let entry_time = match Self::parse_history_timestamp(&entry) {
                        Some(ts) => ts,
                        None => continue,
                    };
                    let actor = entry.actor.clone();
                    let matched_commit = Self::match_commit_for_entry(&commit_refs, &aliases, entry_time, actor.as_deref());
                    let (commit_id, author, email, message, date) = if let Some(commit) = matched_commit {
                        (commit.sha.clone(), commit.author.clone(), commit.email.clone(), commit.message.clone(), commit.date)
                    } else {
                        (
                            format!("history-{}-{}", task_id, entry_time.as_second()),
                            actor.unwrap_or_else(|| "Unknown".to_string()),
                            String::new(),
                            format!("Task update for {}", task_id),
                            entry_time,
                        )
                    };

                    let key = (commit_id.clone(), task_id.clone());
                    let item = feed.entry(key).or_insert_with(|| ActivityFeedItem {
                        commit: commit_id.clone(),
                        author,
                        email,
                        date,
                        message,
                        task_id: task_id.clone(),
                        task_title: Some(task_title.clone()),
                        history: Vec::new(),
                    });
                    if item.task_title.is_none() {
                        item.task_title = Some(task_title.clone());
                    }
                    item.history.push(to_feed_history_entry(entry));
                }
            }
        }

        let mut items: Vec<ActivityFeedItem> = feed
            .into_values()
            .map(|mut item| {
                item.history.sort_by(|a, b| a.at.cmp(&b.at));
                item
            })
            .collect();

        items.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| b.commit.cmp(&a.commit)).then_with(|| b.task_id.cmp(&a.task_id)));

        Ok(items)
    }

    fn parse_history_timestamp(entry: &TaskChangeLogEntry) -> Option<Timestamp> {
        time::parse_rfc3339(entry.at.as_str()).ok()
    }

    fn match_commit_for_entry<'a>(commits: &'a [ParsedCommit], task_ids: &[String], entry_time: Timestamp, actor: Option<&str>) -> Option<&'a ParsedCommit> {
        if commits.is_empty() {
            return None;
        }

        let ids_upper: Vec<String> = task_ids.iter().map(|id| id.to_uppercase()).collect();
        let mut best: Option<(&ParsedCommit, i64)> = None;
        for commit in commits {
            let message = commit.message.to_uppercase();
            if ids_upper.iter().any(|id| message.contains(id)) {
                let diff = (commit.date - entry_time).as_secs().abs();
                if best.is_none_or(|(_, best_diff)| diff < best_diff) {
                    best = Some((commit, diff));
                }
            }
        }
        if let Some((commit, _)) = best {
            return Some(commit);
        }

        if let Some(actor_value) = actor {
            let actor_lower = actor_value.to_lowercase();
            let mut best_actor: Option<(&ParsedCommit, i64)> = None;
            for commit in commits {
                if commit.author.to_lowercase().contains(&actor_lower) {
                    let diff = (commit.date - entry_time).as_secs().abs();
                    if diff <= SignedDuration::from_mins(10).as_secs() && best_actor.is_none_or(|(_, best_diff)| diff < best_diff) {
                        best_actor = Some((commit, diff));
                    }
                }
            }
            if let Some((commit, _)) = best_actor {
                return Some(commit);
            }
        }

        let mut best_time: Option<(&ParsedCommit, i64)> = None;
        for commit in commits {
            let diff = (commit.date - entry_time).as_secs().abs();
            if diff <= SignedDuration::from_mins(5).as_secs() && best_time.is_none_or(|(_, best_diff)| diff < best_diff) {
                best_time = Some((commit, diff));
            }
        }
        best_time.map(|(commit, _)| commit)
    }

    /// Task ID and project of a repo-relative path under the tasks folder,
    /// in any subfolder or the archive (DEV-4).
    fn task_id_from_path(tasks_rel: &Path, file_rel: &Path) -> Option<(String, String)> {
        let rel = file_rel.strip_prefix(tasks_rel).ok()?;
        let task = crate::storage::layout::parse_relative(rel)?;
        Some((task.id(), task.project))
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
        serde_yaml_ng::from_str::<Task>(content).ok()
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

    /// Show file contents at a specific commit (binary-safe as String lossily)
    pub fn show_file_at(repo_root: &Path, commit: &str, file_rel: &Path) -> Result<String, String> {
        Self::ensure_safe_git_rev(commit)?;
        let spec = format!("{}:{}", commit, Self::git_path_str(file_rel));
        let output = crate::utils::git::git_command(repo_root).arg("show").arg(spec).output().map_err(|e| format!("Failed to run git: {}", e))?;
        if !output.status.success() {
            return Err(format!("git show failed (status {}): {}", output.status, String::from_utf8_lossy(&output.stderr)));
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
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

    /// List changed task files within a time window under the tasks directory, grouped by ticket.
    /// - repo_root: path to the git repository root
    /// - tasks_rel: path to the tasks directory relative to repo_root (e.g., ".tasks")
    /// - since/until: time window in UTC
    /// - author_filter: optional substring (case-insensitive) to filter commit authors
    /// - project_filter: if Some(prefix), restrict to .tasks/<prefix>/ only
    pub fn list_changed_tasks(
        repo_root: &Path,
        tasks_rel: &Path,
        since: Timestamp,
        until: Timestamp,
        author_filter: Option<&str>,
        project_filter: Option<&str>,
    ) -> Result<Vec<ChangedTaskSummary>, String> {
        if let Some(project) = project_filter {
            let tasks_root_abs = repo_root.join(tasks_rel);
            if Self::resolve_project_path(&tasks_root_abs, tasks_rel, project).is_none() {
                return Err(format!("Unknown project: '{}'", project));
            }
        }

        let stdout = Self::run_git_log(repo_root, Some(since), Some(until), false, true, None, &[tasks_rel.to_path_buf()])?;

        let mut summaries: HashMap<String, ChangedTaskSummary> = HashMap::new();
        let mut current_commit: Option<(String, String, String, Timestamp)> = None; // (sha, author, email, date)

        // Header lines contain NUL separators; following non-empty lines are file paths; blank lines separate commits
        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                current_commit = None;
                continue;
            }

            if let Some(header) = Self::parse_commit_header(trimmed) {
                // If author filter provided, skip this commit if it doesn't match
                if let Some(filter) = author_filter {
                    let f = filter.to_lowercase();
                    if !header.author.to_lowercase().contains(&f) && !header.email.to_lowercase().contains(&f) {
                        current_commit = None;
                        continue;
                    }
                }
                current_commit = Some((header.sha, header.author, header.email, header.date));
                continue;
            }

            // If we have a current commit, this line is a file path
            if let Some((ref sha, ref author, ref _email, date)) = current_commit {
                let rel_path = Path::new(trimmed);
                // Ensure it's under tasks_rel
                if !rel_path.starts_with(tasks_rel) {
                    continue;
                }
                // Optional project filter
                if let Some(project) = project_filter {
                    let expect = tasks_rel.join(project);
                    if !rel_path.starts_with(&expect) {
                        continue;
                    }
                }
                // Must be a YAML file with a numeric stem under a project folder
                if rel_path.extension().and_then(|e| e.to_str()) != Some("yml") {
                    continue;
                }
                let Some((id, project)) = Self::task_id_from_path(tasks_rel, rel_path) else {
                    continue;
                };

                let entry = summaries.entry(id.clone()).or_insert_with(|| ChangedTaskSummary {
                    id: id.clone(),
                    project: project.clone(),
                    file: rel_path.to_string_lossy().to_string(),
                    last_commit: sha.clone(),
                    last_author: author.clone(),
                    last_date: date,
                    commits: 0,
                });
                // Update last info if newer
                if date > entry.last_date {
                    entry.last_date = date;
                    entry.last_commit = sha.clone();
                    entry.last_author = author.clone();
                }
                entry.commits += 1;
            }
        }

        let mut items: Vec<ChangedTaskSummary> = summaries.into_values().collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.last_date));
        Ok(items)
    }

    /// Aggregate commits by author for changes under the tasks directory within a window
    pub fn list_authors_activity(
        repo_root: &Path,
        tasks_rel: &Path,
        since: Timestamp,
        until: Timestamp,
        project_filter: Option<&str>,
    ) -> Result<Vec<AuthorActivity>, String> {
        let pathspec = Self::resolve_project_pathspec(tasks_rel, project_filter)?;
        let stdout = Self::run_git_log(repo_root, Some(since), Some(until), false, false, None, &[pathspec])?;

        let mut map: HashMap<(String, String), AuthorActivity> = HashMap::new();
        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(header) = Self::parse_commit_header(trimmed) {
                let key = (header.author.clone(), header.email.clone());
                let entry = map.entry(key).or_insert_with(|| AuthorActivity {
                    author: header.author.clone(),
                    email: header.email.clone(),
                    commits: 0,
                    last_date: header.date,
                });
                entry.commits += 1;
                if header.date > entry.last_date {
                    entry.last_date = header.date;
                }
            }
        }

        let mut items: Vec<AuthorActivity> = map.into_values().collect();
        items.sort_by(|a, b| b.commits.cmp(&a.commits).then(b.last_date.cmp(&a.last_date)));
        Ok(items)
    }

    /// Group commits touching the tasks directory by author|day|week|project
    pub fn list_activity(
        repo_root: &Path,
        tasks_rel: &Path,
        since: Timestamp,
        until: Timestamp,
        group_by: GroupBy,
        project_filter: Option<&str>,
    ) -> Result<Vec<ActivityItem>, String> {
        // If grouping by project we need file names; otherwise headers suffice
        let name_only = matches!(group_by, GroupBy::Project);
        let pathspec = Self::resolve_project_pathspec(tasks_rel, project_filter)?;
        let stdout = Self::run_git_log(repo_root, Some(since), Some(until), false, name_only, None, &[pathspec])?;
        let mut map: std::collections::HashMap<String, ActivityItem> = std::collections::HashMap::new();
        let mut current: Option<(String, String, String, Timestamp)> = None;
        let mut touched_projects: std::collections::HashSet<String> = std::collections::HashSet::new();

        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                // Flush project-level counts per commit
                if matches!(group_by, GroupBy::Project)
                    && let Some((_, _, _, date)) = &current
                {
                    for proj in touched_projects.drain() {
                        let entry = map.entry(proj.clone()).or_insert_with(|| ActivityItem { key: proj.clone(), count: 0, last_date: *date });
                        entry.count += 1;
                        if *date > entry.last_date {
                            entry.last_date = *date;
                        }
                    }
                }
                current = None;
                continue;
            }
            if trimmed.contains('\u{0000}') {
                let parts: Vec<&str> = trimmed.split('\u{0000}').collect();
                if parts.len() >= 4 {
                    let _sha = parts[0].to_string();
                    let author = parts[1].to_string();
                    let _email = parts[2].to_string();
                    let date = match time::parse_rfc3339(parts[3]) {
                        Ok(dt) => dt,
                        Err(_) => continue,
                    };
                    current = Some((_sha, author, _email, date));

                    // `current` was just assigned; bind once instead of
                    // unwrap()ing inside every arm below.
                    let Some((_sha, author, _email, date)) = current.as_ref() else {
                        continue;
                    };

                    // For non-project groups, bump immediately per commit
                    match group_by {
                        GroupBy::Author => {
                            let key = author.clone();
                            let entry = map.entry(key.clone()).or_insert_with(|| ActivityItem { key: key.clone(), count: 0, last_date: *date });
                            entry.count += 1;
                            if *date > entry.last_date {
                                entry.last_date = *date;
                            }
                        }
                        GroupBy::Day => {
                            let key = date.strftime("%Y-%m-%d").to_string();
                            let entry = map.entry(key.clone()).or_insert_with(|| ActivityItem { key: key.clone(), count: 0, last_date: *date });
                            entry.count += 1;
                            if *date > entry.last_date {
                                entry.last_date = *date;
                            }
                        }
                        GroupBy::Week => {
                            // ISO week key: YYYY-Www
                            let iso_week = time::utc_date(*date).iso_week_date();
                            let key = format!("{}-W{:02}", iso_week.year(), iso_week.week());
                            let entry = map.entry(key.clone()).or_insert_with(|| ActivityItem { key: key.clone(), count: 0, last_date: *date });
                            entry.count += 1;
                            if *date > entry.last_date {
                                entry.last_date = *date;
                            }
                        }
                        GroupBy::Project => {
                            // defer until we gather file paths
                        }
                    }
                }
                continue;
            }

            if matches!(group_by, GroupBy::Project) {
                // collect project from file path lines
                let rel_path = std::path::Path::new(trimmed);
                if rel_path.extension().and_then(|e| e.to_str()) == Some("yml")
                    && let Some(project) = rel_path.parent().and_then(|p| p.file_name()).and_then(|s| s.to_str())
                {
                    touched_projects.insert(project.to_string());
                }
            }
        }

        // In case the log doesn't end with a blank line, flush remaining projects
        if matches!(group_by, GroupBy::Project)
            && let Some((_, _, _, date)) = &current
        {
            for proj in touched_projects.drain() {
                let entry = map.entry(proj.clone()).or_insert_with(|| ActivityItem { key: proj.clone(), count: 0, last_date: *date });
                entry.count += 1;
                if *date > entry.last_date {
                    entry.last_date = *date;
                }
            }
        }

        let mut items: Vec<ActivityItem> = map.into_values().collect();
        items.sort_by(|a, b| b.count.cmp(&a.count).then(b.last_date.cmp(&a.last_date)));
        Ok(items)
    }
}

#[derive(Debug, Serialize, Clone)]
pub struct ChangedTaskSummary {
    pub id: String,
    pub project: String,
    pub file: String,
    pub last_commit: String,
    pub last_author: String,
    #[serde(serialize_with = "crate::utils::time::serialize_rfc3339_z")]
    pub last_date: Timestamp,
    pub commits: usize,
}

#[derive(Debug, Serialize, Clone)]
pub struct AuthorActivity {
    pub author: String,
    pub email: String,
    pub commits: usize,
    #[serde(serialize_with = "crate::utils::time::serialize_rfc3339_z")]
    pub last_date: Timestamp,
}

#[derive(Debug, Clone, Copy)]
pub enum GroupBy {
    Author,
    Day,
    Week,
    Project,
}

#[derive(Debug, Serialize, Clone)]
pub struct ActivityItem {
    pub key: String,
    pub count: usize,
    #[serde(serialize_with = "crate::utils::time::serialize_rfc3339_z")]
    pub last_date: Timestamp,
}

#[cfg(test)]
#[test]
fn history_compaction_does_not_replay_old_activity() {
    let at = "2026-01-01T00:00:00Z".to_string();
    let previous = TaskChangeLogEntry {
        at: at.clone(),
        changes: vec![TaskChange {
            field: "relationships".into(),
            old: Some(r#"{"related":["DEV-2"]}"#.into()),
            new: Some(r#"{"related":["DEV-2","DEV-3"]}"#.into()),
        }],
        ..Default::default()
    };
    let compacted = TaskChangeLogEntry {
        at,
        changes: vec![TaskChange { field: "relationships".into(), old: None, new: Some(r#"added: {"related":["DEV-3"]}"#.into()) }],
        ..Default::default()
    };
    assert!(extract_new_history_entries(&[previous], &[compacted]).is_empty());
    let description = |old: Option<&str>, new: &str| TaskChangeLogEntry {
        at: "2026-01-02T00:00:00Z".into(),
        changes: vec![TaskChange { field: "description".into(), old: old.map(Into::into), new: Some(new.into()) }],
        ..Default::default()
    };
    assert!(extract_new_history_entries(&[description(Some("a"), "a\nb")], &[description(None, "+1 -0 lines")]).is_empty());
}

/// Comments write no `comment_added` marker (DEV-1035): a version that only
/// adds a comment still has activity, taken from the comments list, and
/// the repair that removes old markers replays none.
#[cfg(test)]
#[test]
fn comments_are_activity_without_history_markers() {
    use crate::types::TaskComment;
    let marker = |at: &str| TaskChangeLogEntry {
        at: at.into(),
        actor: Some("ann".into()),
        changes: vec![TaskChange { field: COMMENT_FIELD.into(), old: None, new: None }],
        ..Default::default()
    };
    let status = TaskChange { field: "status".into(), old: Some("Todo".into()), new: Some("Done".into()) };
    let first = TaskComment::new("2026-01-01T00:00:00Z".into(), Some("ann".into()), "first".into());
    let mut mixed = marker("2026-01-02T00:00:00Z");
    mixed.changes.push(status.clone());
    let unrepaired = Task { comments: vec![first.clone()], history: vec![marker("2026-01-01T00:00:00Z"), mixed], ..Default::default() };
    let repaired = Task {
        comments: vec![first.clone()],
        history: vec![TaskChangeLogEntry { at: "2026-01-02T00:00:00Z".into(), actor: Some("ann".into()), changes: vec![status], ..Default::default() }],
        ..Default::default()
    };
    // Markers yield to the comments list, so nothing counts twice.
    assert_eq!(activity_entries(&unrepaired), activity_entries(&repaired));
    assert!(extract_new_history_entries(&activity_entries(&unrepaired), &activity_entries(&repaired)).is_empty());

    let mut commented = repaired.clone();
    commented.comments.push(TaskComment::new("2026-01-03T00:00:00Z".into(), Some("bob".into()), "second".into()));
    let new_entries = extract_new_history_entries(&activity_entries(&repaired), &activity_entries(&commented));
    assert_eq!(new_entries.len(), 1, "{new_entries:?}");
    let item = to_feed_history_entry(new_entries.into_iter().next().expect("one entry"));
    assert_eq!((item.at.as_str(), item.actor.as_deref()), ("2026-01-03T00:00:00Z", Some("bob")));
    assert_eq!(item.changes[0].kind, "comment");
}

#[cfg(all(test, unix))]
mod blob_batch_tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    /// A `git cat-file --batch` that hangs after `git log` answered fails the
    /// activity feed at the timeout and leaves no process behind (DEV-466).
    #[test]
    fn hanging_cat_file_fails_the_activity_feed_at_the_timeout() {
        let dir = tempfile::tempdir().expect("temp dir");
        let pid_file = dir.path().join("pid");
        let mut command = Command::new("sh");
        command.arg("-c").arg(format!("sleep 600 & echo $! > {0}.tmp && mv {0}.tmp {0}; wait", pid_file.display()));
        let blobs = BlobBatch::spawn_within(&mut command, Duration::from_millis(300)).expect("spawn");
        // The timeout counts per read, so a slow start under load must not
        // race it: wait until the stub has written its child's pid (DEV-773).
        // From then on the stub never answers, so the 300 ms read timeout
        // fires at any load and no wall-clock budget is asserted (DEV-1087).
        let waiting = Instant::now();
        while !pid_file.exists() {
            assert!(waiting.elapsed() < Duration::from_secs(60), "the stub never wrote its pid file");
            std::thread::sleep(Duration::from_millis(10));
        }
        let commit = ParsedCommit {
            sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
            author: "a".to_string(),
            email: "a@example.com".to_string(),
            date: Timestamp::now(),
            message: "m".to_string(),
            files: vec![PathBuf::from(".tasks/DEV/1.yml")],
        };
        let error = AuditService::add_tracked_activity(&mut Vec::new(), 50, dir.path(), Path::new(".tasks"), vec![commit], None, &mut Some(blobs))
            .expect_err("a hanging cat-file must fail the feed");
        assert!(error.contains("did not finish"), "{error}");
        let pid = std::fs::read_to_string(&pid_file).expect("pid file");
        assert!(stops_running(pid.trim()), "the hanging child {pid} is still running");
    }

    /// Whether `pid` is gone or a zombie: `kill -0` also finds a killed child
    /// its new parent has not reaped yet (DEV-654, DEV-1087). The minute is a
    /// ceiling for a loaded machine, not a budget.
    fn stops_running(pid: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let ps = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().expect("ps");
            if !ps.status.success() || String::from_utf8_lossy(&ps.stdout).trim_start().starts_with('Z') {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A healthy batch process ends on its own when the feed is done: its
    /// input is closed and it is not killed, so no process-table walk runs
    /// (DEV-935).
    #[test]
    fn dropped_batch_closes_input_instead_of_killing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let marker = dir.path().join("eof");
        let mut command = Command::new("sh");
        command.arg("-c").arg(format!("cat > /dev/null; echo done > {}", marker.display()));
        let blobs = BlobBatch::spawn_within(&mut command, Duration::from_millis(300)).expect("spawn");
        drop(blobs);
        assert!(marker.exists(), "the batch process was killed before it read the end of its input");
    }
}

#[cfg(test)]
#[test]
fn feed_values_are_cut_only_when_longer_than_the_limit() {
    let value = |chars: usize| Some("é".repeat(chars));
    assert_eq!(feed_value(None), None);
    assert_eq!(feed_value(value(199)), value(199));
    assert_eq!(feed_value(value(200)), value(200));
    assert_eq!(feed_value(value(201)), Some(format!("{}…", "é".repeat(199))));
}
