//! The commits of a folder, read from git once and then asked for one ticket
//! after another. The answers are those of `git log` with that ticket's paths,
//! which leaves out the side of a merge that the merge didn't take over.

use super::commits::{GraphCommit, TicketFiles, TicketLog};
use super::*;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// What a commit's files are compared with: `None` for its only parent, or
/// for nothing at the first commit, and one parent's position for a merge.
type Side = (usize, Option<usize>);

struct LogCommit {
    sha: String,
    /// `None` when git has no valid date for the commit.
    header: Option<CommitHeader>,
    parents: Vec<usize>,
}

impl LogCommit {
    fn date(&self) -> Timestamp {
        self.header.as_ref().map_or(Timestamp::UNIX_EPOCH, |header| header.date)
    }
}

struct LogPath {
    path: String,
    /// Where the file changed, with git's letter for how.
    changes: Vec<(Side, String)>,
}

/// Every commit up to `HEAD`, with the files it changed in one folder.
#[derive(Default)]
pub(super) struct CommitLog {
    /// `HEAD` first.
    commits: Vec<LogCommit>,
    paths: Vec<LogPath>,
    by_path: HashMap<String, usize>,
    /// The `.yml` files by each ending of their number: `112.yml` is under
    /// `112`, `12` and `2`, as [`TicketFiles::pathspec`] finds it.
    by_number: HashMap<String, Vec<usize>>,
}

impl CommitLog {
    /// Reads the log of `folder`, relative to the repository root.
    pub(super) fn read(repo_root: &Path, folder: &Path) -> Result<Self, String> {
        let mut log = Self::default();
        let format = "--pretty=format:%H%x00%an%x00%ae%x00%cI%x00%s%x00%P";
        let Some(output) = Self::git_log(repo_root, folder, "HEAD", &[format])? else {
            return Ok(log);
        };
        let mut positions: HashMap<&str, usize> = HashMap::new();
        let mut parents: Vec<&str> = Vec::new();
        for line in output.lines() {
            if let Some((fields, of)) = line.rsplit_once('\0') {
                let sha = fields.split('\0').next().unwrap_or_default();
                positions.insert(sha, log.commits.len());
                parents.push(of);
                log.commits.push(LogCommit { sha: sha.to_string(), header: GitHistory::parse_commit_header(fields), parents: Vec::new() });
            } else if let Some((status, path)) = line.split_once('\t')
                && let Some(commit) = log.commits.len().checked_sub(1)
            {
                log.add_change((commit, None), status, path);
            }
        }
        for (commit, parents) in log.commits.iter_mut().zip(parents) {
            commit.parents = parents.split_whitespace().filter_map(|parent| positions.get(parent).copied()).collect();
        }
        if log.commits.iter().any(|commit| commit.parents.len() > 1) {
            log.read_merges(repo_root, folder, &positions)?;
        }
        Ok(log)
    }

    /// Adds what each merge changed against each of its parents.
    fn read_merges(&mut self, repo_root: &Path, folder: &Path, positions: &HashMap<&str, usize>) -> Result<(), String> {
        let head = self.commits[0].sha.clone();
        // Of the one-line formats only git's own names the parent.
        let options = ["--merges", "-m", "--pretty=oneline", "--no-abbrev-commit", "--no-decorate", "--no-color", "--no-show-signature"];
        let output = Self::git_log(repo_root, folder, &head, &options)?.unwrap_or_default();
        let mut side = None;
        for line in output.lines() {
            // `<hash> (from <parent>) <subject>`, then `M<tab><path>` lines.
            if let Some(&commit) = line.split(' ').next().and_then(|sha| positions.get(sha)) {
                let parent = line.split_once(" (from ").and_then(|(_, rest)| rest.split_once(')'));
                side = parent.and_then(|(parent, _)| positions.get(parent)).map(|&parent| (commit, Some(parent)));
            } else if let (Some(side), Some((status, path))) = (side, line.split_once('\t')) {
                self.add_change(side, status, path);
            }
        }
        Ok(())
    }

    /// `git log` of every commit up to `rev`, also of those that changed
    /// nothing in `folder`; `None` in a repository without commits.
    fn git_log(repo_root: &Path, folder: &Path, rev: &str, options: &[&str]) -> Result<Option<String>, String> {
        let output = crate::utils::git::git_command(repo_root)
            // Without the first git quotes and escapes names with non-ASCII letters.
            .args(["-c", "core.quotepath=off", "-c", "log.diffMerges=separate"])
            .args(["log", "--full-history", "--sparse", "--no-renames", "--name-status"])
            .args(options)
            .args([rev, "--"])
            .args((!folder.as_os_str().is_empty()).then(|| format!(":(literal){}", GitHistory::git_path_str(folder))))
            .output()
            .map_err(|e| format!("Failed to run git: {}", e))?;
        if !output.status.success() {
            if !GitHistory::has_commits(repo_root) {
                return Ok(None);
            }
            return Err(format!("git log failed (status {}): {}", output.status, String::from_utf8_lossy(&output.stderr)));
        }
        Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned()))
    }

    fn add_change(&mut self, side: Side, status: &str, path: &str) {
        let index = self.by_path.get(path).copied().unwrap_or_else(|| {
            let index = self.paths.len();
            self.by_path.insert(path.to_string(), index);
            if let Some((stem, extension)) = path.rsplit_once('.')
                && extension.eq_ignore_ascii_case("yml")
            {
                let digits = stem.len() - stem.trim_end_matches(|c: char| c.is_ascii_digit()).len();
                // No ticket number is longer than 20 digits.
                for length in 1..=digits.min(20) {
                    self.by_number.entry(stem[stem.len() - length..].to_string()).or_default().push(index);
                }
            }
            self.paths.push(LogPath { path: path.to_string(), changes: Vec::new() });
            index
        });
        self.paths[index].changes.push((side, status.to_string()));
    }

    /// Whether `commit` changed a file, and the parents its history goes on
    /// with: a merge that has the files of one parent continues only there.
    fn simplified(&self, commit: usize, changed: &HashSet<Side>) -> (bool, &[usize]) {
        let parents = &self.commits[commit].parents;
        if parents.len() < 2 {
            return (changed.contains(&(commit, None)), parents);
        }
        match parents.iter().position(|&parent| !changed.contains(&(commit, Some(parent)))) {
            Some(same) => (false, &parents[same..=same]),
            None => (true, parents),
        }
    }

    /// The commits that changed one of `files`, up to `HEAD` or the commit
    /// before `before`.
    pub(super) fn ticket_log(&self, before: Option<&str>, files: &[TicketFiles]) -> TicketLog {
        let start = match before {
            Some(before) => self.commits.iter().find(|commit| commit.sha == before).and_then(|commit| commit.parents.first().copied()),
            None => (!self.commits.is_empty()).then_some(0),
        };
        let mut found: Vec<usize> = Vec::new();
        for files in files {
            let numbered = self.by_number.get(&files.number.to_string()).into_iter().flatten();
            found.extend(numbered.filter(|&&index| Path::new(&self.paths[index].path).starts_with(&files.project_dir)));
        }
        // In git's order.
        found.sort_by_key(|&index| &self.paths[index].path);
        found.dedup();
        let mut changed: HashSet<Side> = HashSet::new();
        let mut changes: HashMap<usize, Vec<(String, PathBuf)>> = HashMap::new();
        for file in found.into_iter().map(|index| &self.paths[index]) {
            let path = Path::new(&file.path);
            let listed = files.iter().any(|files| files.contains(path));
            for (side, status) in &file.changes {
                changed.insert(*side);
                if listed && side.1.is_none() {
                    changes.entry(side.0).or_default().push((status.clone(), path.to_path_buf()));
                }
            }
        }

        let mut commits = Vec::new();
        let mut merged = false;
        let mut seen = vec![false; self.commits.len()];
        let mut queue = ByDate::default();
        if let Some(start) = start {
            seen[start] = true;
            queue.push(self.commits[start].date(), start);
        }
        while let Some(index) = queue.pop() {
            let (shown, parents) = self.simplified(index, &changed);
            for &parent in parents {
                if !std::mem::replace(&mut seen[parent], true) {
                    queue.push(self.commits[parent].date(), parent);
                }
            }
            if shown && parents.len() > 1 {
                merged = true;
            } else if shown && let Some(header) = &self.commits[index].header {
                commits.push((header.clone(), changes.remove(&index).unwrap_or_default()));
            }
        }
        (commits, merged)
    }

    /// The commits that changed one of `paths`, as [`GraphCommit`]s, parents first.
    pub(super) fn graph(&self, paths: &HashSet<String>) -> Vec<GraphCommit> {
        let files = paths.iter().filter_map(|path| self.by_path.get(path));
        let changed: HashSet<Side> = files.flat_map(|&index| self.paths[index].changes.iter().map(|(side, _)| *side)).collect();
        if self.commits.is_empty() {
            return Vec::new();
        }

        let mut children = vec![0_usize; self.commits.len()];
        let mut seen = vec![false; self.commits.len()];
        let mut stack = vec![0];
        seen[0] = true;
        while let Some(index) = stack.pop() {
            for &parent in self.simplified(index, &changed).1 {
                children[parent] += 1;
                if !std::mem::replace(&mut seen[parent], true) {
                    stack.push(parent);
                }
            }
        }

        // `git log --date-order`: the newest commit whose children are all listed.
        let mut graph = Vec::new();
        let mut queue = ByDate::default();
        queue.push(self.commits[0].date(), 0);
        while let Some(index) = queue.pop() {
            let (shown, parents) = self.simplified(index, &changed);
            for &parent in parents {
                children[parent] -= 1;
                if children[parent] == 0 {
                    queue.push(self.commits[parent].date(), parent);
                }
            }
            if shown && let Some(header) = &self.commits[index].header {
                let parents = parents.iter().filter_map(|&parent| self.nearest_shown(parent, &changed));
                graph.push((header.sha.clone(), parents.map(|parent| self.commits[parent].sha.clone()).collect(), header.date));
            }
        }
        graph.reverse();
        graph
    }

    /// `commit`, or the first one before it that changed a file.
    fn nearest_shown(&self, mut commit: usize, changed: &HashSet<Side>) -> Option<usize> {
        loop {
            let (shown, parents) = self.simplified(commit, changed);
            if shown {
                return Some(commit);
            }
            commit = *parents.first()?;
        }
    }
}

/// Commits by date, newest first; those of one date in the order they came.
#[derive(Default)]
struct ByDate {
    queue: BinaryHeap<(Timestamp, Reverse<usize>, usize)>,
    pushed: usize,
}

impl ByDate {
    fn push(&mut self, date: Timestamp, commit: usize) {
        self.pushed += 1;
        self.queue.push((date, Reverse(self.pushed), commit));
    }

    fn pop(&mut self) -> Option<usize> {
        self.queue.pop().map(|(_, _, commit)| commit)
    }
}
