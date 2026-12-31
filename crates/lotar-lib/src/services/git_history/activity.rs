//! The activity feed: commits and history entries of task files over a time window.

use super::*;
use crate::storage::TaskId;
use crate::storage::layout::ARCHIVE_DIR;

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

fn classify_change(field: &str) -> &'static str {
    if field.starts_with("field:") {
        return "custom";
    }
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
/// it is longer than that. Link changes are not cut: their JSON would not be
/// readable any more, and every linked ID is shown (DEV-2164).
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
                let shown = if change.link_text().is_some() { |value| value } else { feed_value };
                let TaskChange { field, old, new } = change;
                ActivityFeedChange { kind: classify_change(&field).to_string(), field, old: shown(old), new: shown(new) }
            })
            .collect(),
    }
}

/// Whether `text` holds `id` as a whole word: `ABC-1` is not in `ABC-12`,
/// `XABC-1` or `X-ABC-1`, but is in `ABC-1-fix`. The rule of
/// [`GitHistory::list_commits_mentioning`], for messages already read.
fn names_whole_id(text: &str, id: &str) -> bool {
    let in_word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(id).any(|(start, found)| !text[..start].ends_with(|c: char| in_word(c) || c == '-') && !text[start + found.len()..].starts_with(in_word))
}

/// The words of `text`: its runs of letters, digits and `_`.
fn words(text: &str) -> impl DoubleEndedIterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|word| !word.is_empty())
}

/// Finds the commit an untracked history entry is shown under, without going
/// through every commit of the window for every entry (DEV-2452).
struct CommitMatcher<'a> {
    /// Newest first.
    commits: &'a [ParsedCommit],
    /// The commits whose upper-case message has a word, by that word.
    by_word: HashMap<String, Vec<&'a ParsedCommit>>,
}

impl<'a> CommitMatcher<'a> {
    /// `commits` are sorted by date, newest first.
    fn new(commits: &'a [ParsedCommit]) -> Self {
        let mut by_word: HashMap<String, Vec<&ParsedCommit>> = HashMap::new();
        for commit in commits {
            for word in words(&commit.message.to_uppercase()) {
                by_word.entry(word.to_string()).or_default().push(commit);
            }
        }
        Self { commits, by_word }
    }

    /// The closest commit that names one of `task_ids`, else the closest by
    /// `actor` within ten minutes, else the closest within five. The newest
    /// of equally close ones wins.
    fn commit_for_entry(&self, task_ids: &[String], entry_time: Timestamp, actor: Option<&str>) -> Option<&'a ParsedCommit> {
        let distance = |commit: &ParsedCommit| (commit.date - entry_time).as_secs().abs();
        let nearby = |minutes: i64| {
            let limit = SignedDuration::from_mins(minutes).as_secs();
            // Distances are whole seconds, rounded down.
            let first = self.commits.partition_point(|commit| (commit.date - entry_time).as_secs() > limit);
            self.commits[first..].iter().take_while(move |commit| distance(commit) <= limit)
        };

        // A message with the whole ID has the ID's last word, its number, as a word.
        let named = task_ids
            .iter()
            .map(|id| id.to_uppercase())
            .filter_map(|id| {
                let commits = self.by_word.get(words(&id).next_back()?)?;
                commits.iter().copied().filter(|commit| names_whole_id(&commit.message.to_uppercase(), &id)).min_by_key(|commit| distance(commit))
            })
            .min_by_key(|commit| (distance(commit), std::cmp::Reverse(commit.date)));
        let by_actor = || {
            let actor = actor?.to_lowercase();
            nearby(10).filter(|commit| commit.author.to_lowercase().contains(&actor)).min_by_key(|commit| distance(commit))
        };
        named.or_else(by_actor).or_else(|| nearby(5).min_by_key(|commit| distance(commit)))
    }
}

/// Where the ticket in `file` may have been before a commit put it there:
/// the other files of its ID, and of the IDs it had before a move or a
/// renumbering, that the commit changed (`files_by_id`, by ID), and their
/// usual paths in and out of the archive, for a commit that left the old file.
fn earlier_paths(tasks_rel: &Path, file: &Path, id: &str, task: &Task, files_by_id: &HashMap<String, Vec<&Path>>) -> Vec<PathBuf> {
    let renumbered =
        task.history.iter().flat_map(|entry| &entry.changes).filter(|change| change.field == "renumbered").filter_map(|change| change.old.as_ref());
    let mut paths: Vec<PathBuf> = Vec::new();
    for id in std::iter::once(id).chain(task.moved_from.iter().chain(renumbered).map(String::as_str)) {
        let Ok(id) = TaskId::parse(id.trim()) else {
            continue;
        };
        let project = tasks_rel.join(&id.project);
        let name = format!("{}.yml", id.number);
        let changed = files_by_id.get(&id.canonical()).into_iter().flatten().map(|path| path.to_path_buf());
        for path in changed.chain([project.join(&name), project.join(ARCHIVE_DIR).join(&name)]) {
            if path != file && !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

/// The commits one `git log` is asked about by hash: Windows allows a command
/// line of 32,767 characters.
const MAX_COMMITS_PER_CALL: usize = 500;

impl GitHistory {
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
        let project = Self::resolve_project_filter(repo_root, tasks_rel, project_filter)?;
        let project_filter = project.as_deref();
        let mut feed = if tasks_tracked {
            // One `git cat-file --batch` process serves every blob in the window
            // instead of two `git show` spawns per (commit, file) (DEV-292).
            let mut blobs = BlobBatch::spawn(repo_root).ok();
            Self::newest_tracked_activity(repo_root, tasks_rel, since, until, project_filter, limit, &mut blobs)?
        } else {
            // Untracked history comes from the files; commits only name the
            // entries. Any commit of the window can name one of the newest
            // `limit` items, so all of them are matched (DEV-2452).
            let commits = Self::commits_by_date(repo_root, since, until, &[])?;
            Self::build_untracked_activity_feed(&tasks_root_abs, tasks_rel, &commits, since, until, project_filter)?
        };
        feed.truncate(limit);
        Ok(feed)
    }

    /// The newest `limit` feed items of tracked tickets: the files of the
    /// window's commits in pages from the newest, so a small limit reads few
    /// ticket files instead of every commit of the window (DEV-1338).
    pub(super) fn newest_tracked_activity(
        repo_root: &Path,
        tasks_rel: &Path,
        since: Timestamp,
        until: Timestamp,
        project_filter: Option<&str>,
        limit: usize,
        blobs: &mut Option<BlobBatch>,
    ) -> Result<Vec<ActivityFeedItem>, String> {
        let pathspec = Self::project_pathspec(tasks_rel, project_filter);
        let mut commits = Self::commits_by_date(repo_root, since, until, std::slice::from_ref(&pathspec))?;
        // A move into a project also changes the file it left in another one (DEV-1994).
        let files_in = if project_filter.is_some() { Vec::new() } else { vec![pathspec] };
        let mut feed = Vec::new();
        let mut page = limit.clamp(50, MAX_COMMITS_PER_CALL);
        while !commits.is_empty() && feed.len() < limit {
            let older = commits.split_off(page.min(commits.len()));
            Self::add_changed_files(repo_root, &mut commits, &files_in)?;
            Self::add_tracked_activity(&mut feed, limit, repo_root, tasks_rel, commits, project_filter, blobs)?;
            commits = older;
            page = (page * 2).min(MAX_COMMITS_PER_CALL);
        }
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

    /// The commits touching `path_filters`, newest first, without their files.
    /// Git lists a commit before its parent, even one with a later date (a
    /// clock was off), so the whole window is sorted (DEV-2445); commits of
    /// the same second keep git's order.
    fn commits_by_date(repo_root: &Path, since: Timestamp, until: Timestamp, path_filters: &[PathBuf]) -> Result<Vec<ParsedCommit>, String> {
        let stdout = Self::run_git_log(repo_root, Some(since), Some(until), true, &[], path_filters)?;
        let mut commits: Vec<ParsedCommit> = stdout
            .lines()
            .filter_map(Self::parse_commit_header)
            .filter_map(|header| {
                Some(ParsedCommit {
                    sha: header.sha,
                    author: header.author,
                    email: header.email,
                    date: header.date,
                    message: header.message?,
                    files: Vec::new(),
                })
            })
            .collect();
        commits.sort_by_key(|commit| std::cmp::Reverse(commit.date));
        Ok(commits)
    }

    /// Fills in the files `commits` changed in `path_filters`, or everywhere
    /// without one; at most [`MAX_COMMITS_PER_CALL`] commits.
    fn add_changed_files(repo_root: &Path, commits: &mut [ParsedCommit], path_filters: &[PathBuf]) -> Result<(), String> {
        // Without `--no-renames` git leaves out the old path of a renamed file.
        let mut options = vec!["--no-walk=unsorted", "--name-only", "--no-renames"];
        options.extend(commits.iter().map(|commit| commit.sha.as_str()));
        let stdout = Self::run_git_log(repo_root, None, None, false, &options, path_filters)?;
        let mut files: HashMap<String, Vec<PathBuf>> = HashMap::new();
        let mut sha = String::new();
        for line in stdout.lines().map(str::trim).filter(|line| !line.is_empty()) {
            if let Some(header) = Self::parse_commit_header(line) {
                sha = header.sha;
            } else {
                files.entry(sha.clone()).or_default().push(PathBuf::from(line));
            }
        }
        for commit in commits {
            commit.files = files.remove(&commit.sha).unwrap_or_default();
        }
        Ok(())
    }

    /// Appends the items of `commits`, newest first, a commit's own by ticket
    /// ID from the last, until `feed` holds `limit` items. Tickets after that
    /// are not read (DEV-2445).
    pub(super) fn add_tracked_activity(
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
            let mut files_by_id: HashMap<String, Vec<&Path>> = HashMap::new();
            let mut shown_ids: BTreeSet<String> = BTreeSet::new();
            for file in &commit.files {
                if let Some((id, project)) = Self::task_id_from_path(tasks_rel, file) {
                    if project_filter.is_none_or(|filter| project.eq_ignore_ascii_case(filter)) {
                        shown_ids.insert(id.clone());
                    }
                    files_by_id.entry(id).or_default().push(file);
                }
            }
            let parent = format!("{}^", commit.sha);
            for task_id in shown_ids.iter().rev() {
                if feed.len() >= limit {
                    break;
                }
                let mut item: Option<ActivityFeedItem> = None;
                for &file_rel in &files_by_id[task_id] {
                    // A deleted file has no new entries, and the stub a move leaves
                    // only repeats the moved ticket's own `moved` entry.
                    let Some(current_task) = Self::load_task_version_batched(blobs, repo_root, &commit.sha, file_rel)?.filter(|task| task.moved_to.is_none())
                    else {
                        continue;
                    };
                    let previous_task = Self::load_task_version_batched(blobs, repo_root, &parent, file_rel)?;
                    let mut previous_history = previous_task.as_ref().map(activity_entries).unwrap_or_default();
                    // New at this path, or moved back onto its own stub.
                    if previous_task.is_none_or(|task| task.moved_to.is_some()) {
                        for path in earlier_paths(tasks_rel, file_rel, task_id, &current_task, &files_by_id) {
                            if let Some(task) = Self::load_task_version_batched(blobs, repo_root, &parent, &path)? {
                                previous_history.extend(activity_entries(&task));
                            }
                        }
                    }

                    let new_entries = extract_new_history_entries(&previous_history, &activity_entries(&current_task));
                    if new_entries.is_empty() {
                        continue;
                    }
                    let item = item.get_or_insert_with(|| ActivityFeedItem {
                        commit: commit.sha.clone(),
                        author: commit.author.clone(),
                        email: commit.email.clone(),
                        date: commit.date,
                        message: commit.message.clone(),
                        task_id: task_id.clone(),
                        task_title: Some(current_task.title.clone()),
                        history: Vec::new(),
                    });
                    item.history.extend(new_entries.into_iter().map(to_feed_history_entry));
                }
                if let Some(mut item) = item {
                    item.history.sort_by(|a, b| a.at.cmp(&b.at));
                    feed.push(item);
                }
            }
        }
        Ok(())
    }

    fn build_untracked_activity_feed(
        tasks_root_abs: &Path,
        tasks_rel: &Path,
        commits: &[ParsedCommit],
        since: Timestamp,
        until: Timestamp,
        project_filter: Option<&str>,
    ) -> Result<Vec<ActivityFeedItem>, String> {
        if !tasks_root_abs.exists() {
            return Ok(Vec::new());
        }

        let commits = CommitMatcher::new(commits);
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

                // A move's stub only repeats the moved ticket's own entry. The row says when nothing happened since.
                let row = crate::storage::search::StorageSearch::row_of_file(&file_path);
                let Some(task) = row.filter(|row| row.moved_to.is_none() && row.latest.is_some_and(|at| at >= since)).and_then(|row| row.load()) else {
                    continue;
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
                    let matched_commit = commits.commit_for_entry(&aliases, entry_time, actor.as_deref());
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

    /// List changed task files within a time window under the tasks directory, grouped by ticket,
    /// newest change first and equal times by ticket ID.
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
        let project = Self::resolve_project_filter(repo_root, tasks_rel, project_filter)?;
        let scope = Self::project_pathspec(tasks_rel, project.as_deref());

        let stdout = Self::run_git_log(repo_root, Some(since), Some(until), false, &["--name-only"], &[tasks_rel.to_path_buf()])?;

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
                // Only the tasks directory, or the one project's folder in it.
                if !rel_path.starts_with(&scope) {
                    continue;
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
        items.sort_by(|a, b| b.last_date.cmp(&a.last_date).then_with(|| crate::storage::compare_task_ids(&a.id, &b.id)));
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
        let project = Self::resolve_project_filter(repo_root, tasks_rel, project_filter)?;
        let pathspec = Self::project_pathspec(tasks_rel, project.as_deref());
        let stdout = Self::run_git_log(repo_root, Some(since), Some(until), false, &[], &[pathspec])?;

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
        items.sort_by(|a, b| b.commits.cmp(&a.commits).then(b.last_date.cmp(&a.last_date)).then_with(|| (&a.author, &a.email).cmp(&(&b.author, &b.email))));
        Ok(items)
    }

    /// Group commits touching the tasks directory by author|day|week|project;
    /// days and ISO weeks are local
    pub fn list_activity(
        repo_root: &Path,
        tasks_rel: &Path,
        since: Timestamp,
        until: Timestamp,
        group_by: GroupBy,
        project_filter: Option<&str>,
    ) -> Result<Vec<ActivityItem>, String> {
        Self::activity_commits(repo_root, tasks_rel, since, until, group_by, project_filter).map(|commits| Self::count_activity(&commits))
    }

    /// The commits touching the tasks directory, each with the key it counts
    /// for; by project, once for each file it changed there.
    pub fn activity_commits(
        repo_root: &Path,
        tasks_rel: &Path,
        since: Timestamp,
        until: Timestamp,
        group_by: GroupBy,
        project_filter: Option<&str>,
    ) -> Result<Vec<ActivityCommit>, String> {
        // If grouping by project we need file names; otherwise headers suffice
        let file_options: &[&str] = if matches!(group_by, GroupBy::Project) { &["--name-only"] } else { &[] };
        let project = Self::resolve_project_filter(repo_root, tasks_rel, project_filter)?;
        let pathspec = Self::project_pathspec(tasks_rel, project.as_deref());
        let stdout = Self::run_git_log(repo_root, Some(since), Some(until), false, file_options, &[pathspec])?;
        let mut commits = Vec::new();
        let mut current: Option<CommitHeader> = None;
        for line in stdout.lines().map(str::trim) {
            if line.is_empty() {
                current = None;
            } else if line.contains('\u{0000}') {
                current = Self::parse_commit_header(line);
                let Some(CommitHeader { sha, author, date, .. }) = &current else {
                    continue;
                };
                let key = match group_by {
                    GroupBy::Author => author.clone(),
                    GroupBy::Day => time::local_date(*date).to_string(),
                    GroupBy::Week => {
                        // ISO week key: YYYY-Www
                        let iso_week = time::local_date(*date).iso_week_date();
                        format!("{}-W{:02}", iso_week.year(), iso_week.week())
                    }
                    // The file lines that follow name the projects.
                    GroupBy::Project => continue,
                };
                commits.push(ActivityCommit { sha: sha.clone(), key, date: *date });
            } else if let Some(CommitHeader { sha, date, .. }) = &current
                && let Some(key) = Self::project_from_path(tasks_rel, Path::new(line))
            {
                commits.push(ActivityCommit { sha: sha.clone(), key, date: *date });
            }
        }
        Ok(commits)
    }

    /// One row per key, the most commits first. A commit counts once per key,
    /// also when several tasks directories of its repository list it (DEV-2069).
    pub fn count_activity(commits: &[ActivityCommit]) -> Vec<ActivityItem> {
        let mut seen: HashSet<(&str, &str)> = HashSet::new();
        let mut rows: HashMap<&str, ActivityItem> = HashMap::new();
        for ActivityCommit { sha, key, date } in commits {
            if !seen.insert((sha, key)) {
                continue;
            }
            let row = rows.entry(key).or_insert_with(|| ActivityItem { key: key.clone(), count: 0, last_date: *date });
            row.count += 1;
            row.last_date = row.last_date.max(*date);
        }
        let mut items: Vec<ActivityItem> = rows.into_values().collect();
        items.sort_by(|a, b| b.count.cmp(&a.count).then(b.last_date.cmp(&a.last_date)).then_with(|| a.key.cmp(&b.key)));
        items
    }

    /// The newest `limit` items of several tasks directories' feeds, each
    /// newest first. Directories of one repository can hold the same change,
    /// which is listed once (DEV-2069).
    pub fn merge_activity_feeds(feeds: Vec<Vec<ActivityFeedItem>>, limit: usize) -> Vec<ActivityFeedItem> {
        let mut seen = HashSet::new();
        let mut feed: Vec<ActivityFeedItem> = feeds.into_iter().flatten().filter(|item| seen.insert((item.commit.clone(), item.task_id.clone()))).collect();
        // Stable: a feed's own order stays for changes of the same second.
        feed.sort_by_key(|item| std::cmp::Reverse(item.date));
        feed.truncate(limit);
        feed
    }
}

/// A commit and the author, day, week or project it counts for.
#[derive(Debug)]
pub struct ActivityCommit {
    sha: String,
    key: String,
    date: Timestamp,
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

#[cfg(test)]
#[test]
fn feed_values_are_cut_only_when_longer_than_the_limit() {
    let value = |chars: usize| Some("é".repeat(chars));
    assert_eq!(feed_value(None), None);
    assert_eq!(feed_value(value(199)), value(199));
    assert_eq!(feed_value(value(200)), value(200));
    assert_eq!(feed_value(value(201)), Some(format!("{}…", "é".repeat(199))));
}

#[cfg(test)]
#[test]
fn the_feed_keeps_a_link_change_whole() {
    let ids: Vec<_> = (100..150).map(|number| format!("DEV-{number}")).collect();
    let links = format!("{{\"related\":{}}}", serde_json::json!(ids));
    let feed = |new: String| {
        let changes = vec![TaskChange { field: "relationships".into(), old: None, new: Some(new) }];
        to_feed_history_entry(TaskChangeLogEntry { changes, ..Default::default() }).changes.remove(0).new.unwrap()
    };
    let recorded = format!("added: {links}");
    assert_eq!(feed(recorded.clone()), recorded);
    // An older snapshot can hold every link of the ticket: cut like other values.
    assert_eq!(feed(links).chars().count(), FEED_VALUE_MAX_CHARS);
}

#[cfg(test)]
#[test]
fn a_custom_field_is_custom_whatever_its_name() {
    for name in ["field:foo", "field:due", "field:status", "custom_fields"] {
        assert_eq!(classify_change(name), "custom", "{name}");
    }
}
