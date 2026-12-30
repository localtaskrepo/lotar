//! Uncommitted changes that were in a ticket's worktree before a job
//! started, such as those of a job killed mid-run (DEV-1854). At its end a
//! job's worktree is committed as its work, so they move out first.

use super::*;
use crate::services::agent_log_service::SavedJob;

/// Where the changes moved out of `branch`'s worktrees are kept, one ref per commit.
pub(super) fn left_refs(branch: &str) -> String {
    format!("refs/lotar/left/{branch}/")
}

/// The ticket's last job before `job_id`, by when it ended.
fn last_job(tasks_dir: &std::path::Path, ticket_id: &str, job_id: &str) -> Option<Arc<SavedJob>> {
    let ended = |job: &Arc<SavedJob>| {
        let at = job.status.as_ref().map(|status| &status.at).or_else(|| job.events.last().map(|event| &event.at)).unwrap_or(&job.header.created_at);
        time::parse_rfc3339(at).ok()
    };
    saved_job_summaries(tasks_dir)
        .into_iter()
        .filter(|job| job.header.job_id != job_id && crate::storage::identity::aliases_match(&job.header.ticket_id, ticket_id))
        .max_by_key(ended)
}

/// Whether a job of `profile` goes on with `last`'s work: it continues that
/// job's session, or is the retry of that paused job.
pub(super) fn goes_on_from(last: &SavedJob, profile: Option<&str>, continued: Option<&str>) -> bool {
    last.status.as_ref().is_some_and(|status| {
        (status.status == AgentJobStatus::Paused.as_str() && last.header.agent_profile.as_deref() == profile)
            || (continued.is_some() && status.session_id.as_deref() == continued)
    })
}

/// Before job `job_id` runs in `worktree`: move the uncommitted changes it
/// finds there to a commit under [`left_refs`], so they aren't committed as
/// its work. Changes of the job it goes on from ([`goes_on_from`]) stay.
/// Returns the note for the job log and, for changes that stay, the agent.
pub(super) fn settle_left_changes(
    job_id: &str,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    worktree: &std::path::Path,
    ticket_branch: &str,
    continued: Option<&str>,
) -> LoTaRResult<LeftChanges> {
    if git_stdout(worktree, &["status", "--porcelain"])?.trim().is_empty() {
        return Ok(LeftChanges::None);
    }
    let last = last_job(tasks_dir, ticket_id, job_id);
    let profile = job_record(job_id).and_then(|record| record.agent_profile);
    if let Some(last) = last.as_ref().filter(|last| goes_on_from(last, profile.as_deref(), continued)) {
        return Ok(LeftChanges::Kept(format!(
            "The worktree still holds uncommitted changes of job {}, which this job goes on from. LoTaR commits what is uncommitted when this job succeeds: \
restore what the ticket shouldn't keep, such as a file reverted for a test.",
            last.header.job_id
        )));
    }
    let origin = last.map_or_else(String::new, |last| {
        let status = last.status.as_ref().map_or("ended without a status", |status| status.status.as_str());
        format!("; the ticket's last job was {} ({}, {status})", last.header.job_id, last.header.agent_profile.as_deref().unwrap_or("no profile"))
    });
    let commit = move_out(worktree, ticket_branch, &format!("{ticket_id}: uncommitted changes from before job {job_id}{origin}"))?;
    Ok(commit.map_or(LeftChanges::None, |commit| {
        LeftChanges::Moved(format!(
            "The worktree held uncommitted changes from before this job{origin}. Moved them to commit {commit} ({}{commit}), so they aren't committed as this job's work.",
            left_refs(ticket_branch)
        ))
    }))
}

pub(super) enum LeftChanges {
    None,
    /// They stay: the note for the job log and the agent.
    Kept(String),
    /// They are in a commit: the note for the job log. Every later job's
    /// prompt names it ([`left_changes_text`]).
    Moved(String),
}

/// Commit everything uncommitted in `worktree` under [`left_refs`], then
/// reset the worktree to its `HEAD`. A file written after `git add` is
/// untracked or modified again and not part of the commit; an untracked one stays.
pub(super) fn move_out(worktree: &std::path::Path, ticket_branch: &str, message: &str) -> LoTaRResult<Option<String>> {
    git_stdout(worktree, &["add", "--all"])?;
    let tree = git_stdout(worktree, &["write-tree"])?;
    if tree.trim() == git_stdout(worktree, &["rev-parse", "HEAD^{tree}"])?.trim() {
        return Ok(None);
    }
    let output = git_command(worktree)
        .args(["-c", "commit.gpgSign=false", "commit-tree", tree.trim(), "-p", "HEAD", "-m", message])
        .env("GIT_AUTHOR_NAME", "lotar")
        .env("GIT_AUTHOR_EMAIL", "lotar@localhost")
        .env("GIT_COMMITTER_NAME", "lotar")
        .env("GIT_COMMITTER_EMAIL", "lotar@localhost")
        .output()
        .map_err(LoTaRError::IoError)?;
    if !output.status.success() {
        return Err(LoTaRError::ValidationError(format!(
            "could not save the uncommitted changes in {}: {}",
            worktree.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let commit = String::from_utf8_lossy(&output.stdout).trim().to_string();
    run_git_command(worktree, &["update-ref", &format!("{}{commit}", left_refs(ticket_branch)), &commit])?;
    run_git_command(worktree, &["reset", "--quiet", "--hard", "HEAD"])?;
    Ok(Some(commit))
}

/// What a job's agent reads about uncommitted changes from before it: those
/// that stayed (`kept`), and all moved out on the ticket's branch so far. A
/// job that moved some out may never have reached its agent, and a review
/// leaves them to the next fix, so each job names them again.
pub(super) fn left_changes_text(worktree: &std::path::Path, ticket_branch: &str, kept: Option<&str>) -> String {
    let refs = left_refs(ticket_branch);
    let moved = git_stdout(worktree, &["for-each-ref", "--sort=creatordate", "--format=- `%(objectname:short=12)` %(subject)", &refs]).unwrap_or_default();
    let mut out = String::new();
    if let Some(kept) = kept {
        out.push_str(&format!("{kept}\n"));
    }
    if !moved.trim().is_empty() {
        out.push_str(&format!(
            "LoTaR moved uncommitted changes that earlier jobs left in this ticket's worktree to these commits, which are on no branch:\n{}\n\
They can be unfinished work or a temporary edit, such as a file reverted for a test. Look with `git show <commit>`. A job that takes the work over (a fix or rework) \
brings back only what the ticket still needs: `git show --format= --binary <commit> -- <path> | git apply`. A later job may have done so or dropped them \
already: check the ticket's commits and comments. Any other job leaves them there.\n",
            moved.trim_end()
        ));
    }
    if out.is_empty() { out } else { format!("\nUncommitted changes from before this job:\n{out}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DEV-1854: a paused job's retry and a continued session keep their own changes.
    #[test]
    fn only_the_retry_or_the_continued_session_goes_on_from_the_last_job() {
        let last = |status: &str| SavedJob {
            header: serde_json::from_value(serde_json::json!({
                "job_id": "job-1", "ticket_id": "TEST-1", "runner": "claude", "created_at": "2026-12-22T03:00:00Z", "agent_profile": "fix",
            }))
            .unwrap(),
            events: Vec::new(),
            status: Some(serde_json::from_value(serde_json::json!({"status": status, "at": "2026-12-22T03:10:00Z", "session_id": "s1"})).unwrap()),
            texts_at: None,
        };
        assert!(goes_on_from(&last("paused"), Some("fix"), None), "the paused job's retry");
        assert!(!goes_on_from(&last("paused"), Some("review"), None), "another profile's job");
        assert!(goes_on_from(&last("completed"), Some("fix"), Some("s1")), "the same session");
        assert!(!goes_on_from(&last("completed"), Some("fix"), Some("s2")), "another session");
        assert!(!goes_on_from(&last("failed"), Some("fix"), None), "a killed job");
        assert!(!goes_on_from(&SavedJob { status: None, ..last("failed") }, Some("fix"), Some("s1")), "no end in the log");
    }
}
