//! A task's timeline (DEV-518): its field changes, comments, event log notes (DEV-1027), the commits of its file or
//! naming its ID (DEV-297) and its agent jobs in one list, oldest first, for the task panel, `lotar task timeline` and
//! the MCP tool `task_timeline`.

use crate::api_types::{TaskTimeline, TaskTimelineEntry};
use crate::errors::LoTaRResult;
use crate::services::agent_job_service::AgentJobService;
use crate::services::git_history::GitHistory;
use crate::services::task_service::TaskService;
use crate::storage::manager::Storage;
use crate::utils::time;
use crate::utils::time::Rfc3339;
use jiff::Timestamp;
use std::path::Path;

pub struct TaskTimelineService;

impl TaskTimelineService {
    /// The task's timeline, also of a soft-deleted task (DEV-2179). `threads` adds each job's whole thread.
    pub fn build(tasks_dir: &Path, id: &str, project: Option<&str>, threads: bool) -> LoTaRResult<TaskTimeline> {
        Self::build_newest(tasks_dir, id, project, threads, None).map(|(timeline, _)| timeline)
    }

    /// The timeline cut to its newest `last` entries, still oldest first, and how many older ones that left out
    /// (DEV-2472). `None` keeps them all.
    pub fn build_newest(tasks_dir: &Path, id: &str, project: Option<&str>, threads: bool, last: Option<usize>) -> LoTaRResult<(TaskTimeline, usize)> {
        // A read creates nothing, also in a folder a hub serves (DEV-997).
        let storage = Storage::open_read_only(tasks_dir);
        let task = TaskService::get_including_deleted(&storage, id, project)?;
        let mut entries: Vec<TaskTimelineEntry> = Vec::new();
        // A comment's own entry stands for its `comment_added` change.
        entries.extend(task.history.iter().filter_map(|entry| {
            let changes: Vec<_> = entry.changes.iter().filter(|change| change.field != "comment_added").cloned().collect();
            (!changes.is_empty()).then(|| TaskTimelineEntry::Change { at: entry.at.clone(), actor: entry.actor.clone(), changes })
        }));
        // Deleted comments are left out (DEV-809); their deletion shows as a change.
        entries.extend(crate::types::live_comments(&task.comments).map(|(index, comment)| TaskTimelineEntry::Comment {
            at: comment.date.clone(),
            index,
            comment: Box::new(comment.clone()),
        }));
        entries.extend(crate::services::ticket_event_log::load(tasks_dir, &task.id).into_iter().map(|event| TaskTimelineEntry::Event {
            at: event.at,
            actor: event.actor,
            text: event.text,
        }));
        entries.extend(task_commits(tasks_dir, &task.id, &task.moved_from).into_iter().map(|commit| TaskTimelineEntry::Commit {
            at: commit.date.to_rfc3339(),
            commit: commit.commit,
            author: commit.author,
            email: commit.email,
            message: commit.message,
        }));
        // Jobs from before a move name the task's old ID (DEV-183).
        let moves = crate::storage::moves::MoveResolver::new(tasks_dir);
        let mut jobs = AgentJobService::list_jobs_in(tasks_dir);
        jobs.retain(|job| job.ticket_id == task.id || moves.same(&job.ticket_id, &task.id));
        AgentJobService::read_texts(&mut jobs);
        entries.extend(jobs.into_iter().map(|job| TaskTimelineEntry::Job { at: job.created_at.clone(), job: Box::new(job), thread: None }));
        entries.sort_by_key(|entry| sort_key(entry.at()));
        let left_out = last.map_or(0, |last| entries.len().saturating_sub(last));
        entries.drain(..left_out);
        if threads {
            for entry in &mut entries {
                if let TaskTimelineEntry::Job { job, thread, .. } = entry {
                    *thread = Some(AgentJobService::full_thread_in(tasks_dir, &job.id));
                }
            }
        }
        Ok((TaskTimeline { task_id: task.id, entries }, left_out))
    }
}

/// Times come in different offsets and precisions; ones that don't parse sort first.
fn sort_key(at: &str) -> Option<Timestamp> {
    time::parse_rfc3339(at).ok()
}

/// The commits of the task's file and those whose message names the task's ID or an ID it had before a move
/// (DEV-297), each once; none outside a git repository.
fn task_commits(tasks_dir: &Path, id: &str, moved_from: &[String]) -> Vec<crate::services::git_history::FileCommitEvent> {
    let Ok(parsed) = crate::storage::TaskId::parse(id) else {
        return Vec::new();
    };
    let Some((repo_root, tasks_rel)) = crate::utils::git::tasks_repository(tasks_dir) else {
        return Vec::new();
    };
    let file = crate::storage::operations::StorageOperations::get_file_path_for_id(&tasks_dir.join(&parsed.project), &parsed.canonical());
    let mut commits = file
        .and_then(|file| file.strip_prefix(tasks_dir).ok().map(|inner| tasks_rel.join(inner)))
        .map(|file_rel| GitHistory::list_commits_for_task(&repo_root, tasks_dir, &file_rel).unwrap_or_default())
        .unwrap_or_default();
    let ids: Vec<String> = std::iter::once(parsed.canonical()).chain(moved_from.iter().cloned()).collect();
    let mut seen: std::collections::HashSet<String> = commits.iter().map(|commit| commit.commit.clone()).collect();
    for commit in GitHistory::list_commits_mentioning(&repo_root, &ids).unwrap_or_default() {
        if seen.insert(commit.commit.clone()) {
            commits.push(commit);
        }
    }
    commits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_offsets_sort_by_time() {
        let mut times = ["2026-01-01T10:00:00+02:00", "2026-01-01T09:30:00Z", "bad"];
        times.sort_by_key(|at| sort_key(at));
        assert_eq!(times, ["bad", "2026-01-01T10:00:00+02:00", "2026-01-01T09:30:00Z"]);
    }
}
