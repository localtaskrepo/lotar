//! Reads the history of tickets, for one or for many.

use super::commit_log::CommitLog;
use super::commits::{GraphCommit, TicketFiles, TicketLog};
use super::*;
use std::rc::Rc;

/// The old and the new path of each file a commit renamed.
pub(super) type Renames = Rc<Vec<(String, String)>>;

/// Git's answers about the tickets of one tasks folder. The versions of their
/// files come through one `git cat-file`.
pub struct HistoryReader {
    pub(super) repo_root: PathBuf,
    pub(super) tasks_root: PathBuf,
    pub(super) tasks_rel: PathBuf,
    /// `None` asks git for each ticket's commits.
    shared: Option<SharedReads>,
    /// The outer `None` until the first read.
    blobs: Option<Option<BlobBatch>>,
}

/// What [`HistoryReader::for_tickets`] reads once for all its tickets.
#[derive(Default)]
struct SharedReads {
    tasks: Option<Result<Rc<CommitLog>, String>>,
    /// The whole repository's, for a ticket that was outside the tasks
    /// folder, such as before the folder was renamed.
    repository: Option<Result<Rc<CommitLog>, String>>,
    renames: HashMap<String, Renames>,
    rename_batch: Option<Option<RenameBatch>>,
}

impl HistoryReader {
    /// Reads one ticket: only its own commits.
    pub fn for_ticket(repo_root: &Path, tasks_root: &Path) -> Self {
        let tasks_rel = crate::utils::git::repo_relative_path(repo_root, tasks_root).unwrap_or_else(|| tasks_root.to_path_buf());
        Self { repo_root: repo_root.to_path_buf(), tasks_root: tasks_root.to_path_buf(), tasks_rel, shared: None, blobs: None }
    }

    /// Reads many tickets: every commit once, at the first ticket, so the
    /// number of `git` processes doesn't grow with the tickets.
    pub fn for_tickets(repo_root: &Path, tasks_root: &Path) -> Self {
        Self { shared: Some(SharedReads::default()), ..Self::for_ticket(repo_root, tasks_root) }
    }

    /// The shared log that covers `folders`; `None` when reading one ticket.
    fn shared_log<'a>(&mut self, mut folders: impl Iterator<Item = &'a Path>) -> Result<Option<Rc<CommitLog>>, String> {
        let Some(shared) = self.shared.as_mut() else {
            return Ok(None);
        };
        let (log, folder) = if folders.all(|folder| folder.starts_with(&self.tasks_rel)) {
            (&mut shared.tasks, self.tasks_rel.as_path())
        } else {
            (&mut shared.repository, Path::new(""))
        };
        log.get_or_insert_with(|| CommitLog::read(&self.repo_root, folder).map(Rc::new)).clone().map(Some)
    }

    /// The commits that changed one of `files`, up to `HEAD` or the commit
    /// before `before`.
    pub(super) fn ticket_log(&mut self, before: Option<&str>, files: &[TicketFiles]) -> Result<TicketLog, String> {
        match self.shared_log(files.iter().map(|files| files.project_dir.as_path()))? {
            Some(log) => Ok(log.ticket_log(before, files)),
            None => GitHistory::ticket_log(&self.repo_root, before, files),
        }
    }

    /// The commits that changed a path of `events`, and the merges between
    /// them, parents first.
    pub(super) fn commit_graph(&mut self, events: &[FileCommitEvent]) -> Result<Vec<GraphCommit>, String> {
        let paths: HashSet<String> = events.iter().map(|event| GitHistory::git_path_str(&event.path)).collect();
        match self.shared_log(events.iter().map(|event| event.path.as_path()))? {
            Some(log) => Ok(log.graph(&paths)),
            None => GitHistory::commit_graph(&self.repo_root, &paths),
        }
    }

    /// The files `commit` renamed.
    pub(super) fn renames(&mut self, commit: &str) -> Result<Renames, String> {
        let Some(shared) = self.shared.as_mut() else {
            return GitHistory::renames(&self.repo_root, commit).map(Rc::new);
        };
        if let Some(known) = shared.renames.get(commit) {
            return Ok(known.clone());
        }
        let batch = shared.rename_batch.get_or_insert_with(|| RenameBatch::spawn(&self.repo_root).ok());
        let renames = match batch.as_mut().map(|batch| batch.read(commit)) {
            Some(Ok(renames)) => renames,
            Some(Err(e)) if e.kind() == std::io::ErrorKind::TimedOut => return Err(format!("Failed to run git: {}", e)),
            _ => {
                *batch = None;
                GitHistory::renames(&self.repo_root, commit)?
            }
        };
        let renames = Rc::new(renames);
        shared.renames.insert(commit.to_string(), renames.clone());
        Ok(renames)
    }

    /// The file's text at `rev`; `None` when it isn't there.
    pub(super) fn text_at(&mut self, rev: &str, path: &Path) -> Result<Option<String>, String> {
        let blobs = self.blobs.get_or_insert_with(|| BlobBatch::spawn(&self.repo_root).ok());
        GitHistory::show_file_batched(blobs, &self.repo_root, rev, path)
    }
}
