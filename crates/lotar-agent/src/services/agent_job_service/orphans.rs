//! Jobs left running by an earlier lotar: adoption, branch moves, resuming sessions.

use super::*;
use crate::config::AgentConfigExt;
use crate::errors::AgentResult;
use crate::services::agent_runner::Open;

/// The branch of a ticket, other than `except`, whose work missing from the
/// main checkout's branch is newest: `ticket_branch`, a branch traced to it
/// (`BranchOwners`) or one a job of the ticket logged (T3 Code may rename
/// the branch it was given), newest tip first, the ticket's branch on a
/// tie. A branch whose work landed, also rebased, doesn't count, nor does
/// one main supersedes (`superseded_removal`): a merge that rebased and
/// amended the fix leaves earlier copies whose content differs. A branch
/// counted only for its logged name must still hold the ticket's work
/// (`holds_logged_work`): cleanup frees the name, and T3 Code may give it to
/// another ticket's thread (DEV-612).
pub(super) fn unlanded_ticket_branch(tasks_dir: &std::path::Path, ticket_id: &str, prefix: &str, except: Option<&str>) -> Option<String> {
    let repo_root = resolve_repo_root(tasks_dir)?;
    let ticket_branch = build_worktree_branch(prefix, &sanitize_worktree_token(ticket_id));
    let refs = git_stdout(&repo_root, &["for-each-ref", "--format=%(committerdate:unix) %(refname:short)", "refs/heads/"]).ok()?;
    let main = git_stdout(&repo_root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).ok().map(|branch| branch.trim().to_string());
    let owners = BranchOwners::load(&repo_root, prefix);
    let jobs: Vec<_> = saved_job_summaries(tasks_dir).into_iter().filter(|job| job.header.ticket_id == ticket_id).collect();
    let commits: Vec<&str> = jobs.iter().filter_map(|job| job.status.as_ref()?.ticket_commit.as_deref()).collect();
    let logged = logged_branches(&jobs);
    refs.lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, branch)| main.as_deref() != Some(*branch) && except != Some(*branch))
        .filter(|(_, branch)| {
            *branch == ticket_branch
                || owners.ticket_branch_of(branch).as_deref() == Some(ticket_branch.as_str())
                || (logged.contains(branch) && holds_logged_work(&repo_root, branch, ticket_id, &commits))
        })
        .filter(|(_, branch)| !branch_landed(&repo_root, tasks_dir, branch).unwrap_or(true))
        .filter(|(_, branch)| {
            rev_parse(&repo_root, &format!("refs/heads/{branch}"))
                .is_some_and(|tip| superseded_removal(&repo_root, tasks_dir, &tip, ticket_id, branch).is_none())
        })
        .max_by_key(|(date, branch)| (date.parse::<i64>().unwrap_or(0), *branch == ticket_branch))
        .map(|(_, branch)| branch.to_string())
}

/// Whether `branch`, a name a job of `ticket_id` logged, still holds the
/// ticket's work: its tip descends from a `commits` entry the jobs logged
/// that main lacks, or a commit main lacks names the ticket first in its
/// subject (`TEST-1 fix`, `TEST-1: fix`, `TEST-1-fix`). A state git can't
/// judge doesn't count.
pub(super) fn holds_logged_work(repo_root: &std::path::Path, branch: &str, ticket_id: &str, commits: &[&str]) -> bool {
    let tip = format!("refs/heads/{branch}");
    let ancestor =
        |commit: &str, of: &str| git_command(repo_root).args(["merge-base", "--is-ancestor", commit, of]).status().is_ok_and(|status| status.success());
    if commits.iter().any(|commit| ancestor(commit, &tip) && !ancestor(commit, "HEAD")) {
        return true;
    }
    let names_ticket = |subject: &str| {
        subject.get(..ticket_id.len()).is_some_and(|start| start.eq_ignore_ascii_case(ticket_id))
            && !subject.get(ticket_id.len()..).and_then(|rest| rest.chars().next()).is_some_and(char::is_alphanumeric)
    };
    git_stdout(repo_root, &["log", "--format=%s", &format!("HEAD..{tip}")]).is_ok_and(|subjects| subjects.lines().any(names_ticket))
}

/// Point the ticket's branch at the ticket's branch with the newest work
/// missing from the main checkout (DEV-602), before a job plans its
/// worktree: a thread before DEV-652 could commit on an earlier thread's branch (`t3/<topic>`)
/// while the ticket's branch stays behind, and the review and merge then
/// start from nothing. The ticket's branch stays when it has work of its
/// own that the newer branch doesn't build on and no branch outside the
/// ticket's thread branches keeps (DEV-687: a thread rebased it and kept
/// the old commit on a backup branch; DEV-689). With no other holder, a
/// ticket branch main supersedes moves to main (`leave_superseded_tip`), and
/// one that builds on superseded commits gets them named
/// (`superseded_under`, DEV-1437). `Ok(Some(note))` when it moved or for the
/// job log; `Err` when git refused to move it to a holder.
pub(super) fn follow_ticket_work(tasks_dir: &std::path::Path, ticket_id: &str, config: &ResolvedConfig) -> AgentResult<Option<String>> {
    if !config.agent().agent_worktree.enabled {
        return Ok(None);
    }
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return Ok(None);
    };
    let prefix = &config.agent().agent_worktree.branch_prefix;
    let ticket_branch = build_worktree_branch(prefix, &sanitize_worktree_token(ticket_id));
    let Some(holder) = unlanded_ticket_branch(tasks_dir, ticket_id, prefix, None) else {
        return Ok(leave_superseded_tip(tasks_dir, &repo_root, ticket_id, &ticket_branch));
    };
    if holder == ticket_branch {
        return Ok(superseded_under(tasks_dir, &repo_root, ticket_id, &ticket_branch));
    }
    if let Some(ticket_tip) = rev_parse(&repo_root, &format!("refs/heads/{ticket_branch}")) {
        let builds_on = git_command(&repo_root).args(["merge-base", "--is-ancestor", &ticket_tip, &format!("refs/heads/{holder}")]).status();
        if !builds_on.is_ok_and(|status| status.success())
            && !branch_landed(&repo_root, tasks_dir, &ticket_branch).unwrap_or(false)
            && branch_keeping(tasks_dir, &repo_root, &ticket_tip, ticket_id, &ticket_branch).is_none()
        {
            return Ok(None);
        }
    }
    let moved = move_ticket_branch(tasks_dir, &repo_root, ticket_id, &ticket_branch, &holder, None, None)
        .map_err(|err| format!("{ticket_branch} can't move to {holder}, which holds {ticket_id}'s newest work that isn't in the main checkout: {err}"))?;
    let tip = rev_parse(&repo_root, &format!("refs/heads/{holder}")).unwrap_or_default();
    Ok(match moved {
        BranchMove::Already => None,
        BranchMove::Moved(kept) => Some(format!(
            "Pointed {ticket_branch} at {holder} ({}), which holds {ticket_id}'s newest work that isn't in the main checkout's branch, so this job starts from it.{}",
            tip.get(..12).unwrap_or(&tip),
            kept_note(kept.as_deref(), &holder)
        )),
        BranchMove::Stayed(why) => Some(why),
    })
}

/// The main checkout's branch, for the job log.
fn main_branch_name(repo_root: &std::path::Path) -> String {
    git_stdout(repo_root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).map_or_else(|_| "HEAD".to_string(), |branch| branch.trim().to_string())
}

fn short_commit(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

/// Move `ticket_branch` to the main checkout's commit when main supersedes
/// its tip (`superseded_removal`: the merge landed the ticket's work
/// reworked, and the branch holds no commit made after that), so a new job
/// doesn't build on the pre-merge copy (DEV-1437). The old tip is kept as
/// `refs/archive/<ticket>/<branch>/<commit>` first. A finished job's
/// worktree on the branch moves with it when clean; with uncommitted
/// changes, or with an agent possibly at work there, the branch stays, as
/// does it when git refuses a step. The note says which, for the job log.
fn leave_superseded_tip(tasks_dir: &std::path::Path, repo_root: &std::path::Path, ticket_id: &str, ticket_branch: &str) -> Option<String> {
    let tip = rev_parse(repo_root, &format!("refs/heads/{ticket_branch}"))?;
    if branch_landed(repo_root, tasks_dir, ticket_branch).unwrap_or(true) {
        return None;
    }
    let removal = superseded_removal(repo_root, tasks_dir, &tip, ticket_id, ticket_branch)?;
    let Removal::Superseded { reference, .. } = &removal else {
        return None;
    };
    let main = rev_parse(repo_root, "HEAD")?;
    let main_branch = main_branch_name(repo_root);
    let stays = |why: String| {
        Some(format!(
            "{ticket_branch} stays at {}, which {main_branch} supersedes ({ticket_id} landed reworked): {why}. This job runs on it as it is.",
            short_commit(&tip)
        ))
    };
    let worktree = match linked_worktrees(repo_root) {
        Ok(worktrees) => worktrees.into_iter().find(|(_, on)| on.as_deref() == Some(ticket_branch)).map(|(path, _)| path),
        Err(err) => return stays(format!("git can't list the worktrees: {err}")),
    };
    if let Some(path) = worktree.as_deref() {
        match git_stdout(path, &["status", "--porcelain"]) {
            Ok(status) if !status.trim().is_empty() => return stays(format!("its worktree {} has uncommitted changes", path.display())),
            Err(err) => return stays(format!("git can't read its worktree {}: {err}", path.display())),
            Ok(_) => {}
        }
        if !finished_job_worktree(tasks_dir, path, None) {
            return stays(format!("its worktree {} may have an agent at work", path.display()));
        }
    }
    if let Err(err) = removal.archive(repo_root) {
        return stays(format!("git can't keep its tip as {reference}: {err}"));
    }
    let moved = match worktree.as_deref() {
        Some(path) => git_stdout(path, &["reset", "--quiet", "--keep", &main]),
        None => git_stdout(repo_root, &["branch", "--force", ticket_branch, &main]),
    };
    if let Err(err) = moved {
        return stays(format!("git refused to move it: {err}"));
    }
    Some(format!(
        "Moved {ticket_branch} from {} to {main_branch} ({}): {main_branch} holds {ticket_id}'s work landed reworked, which supersedes that tip, so this job starts from {main_branch}. The old tip stays as {reference}.",
        short_commit(&tip),
        short_commit(&main)
    ))
}

/// The commits of `ticket_branch` missing from main that main supersedes
/// (`superseded_removal`), named for the job log so the agent rebases the
/// work after them off: the branch itself stays, as it has commits made
/// after the landing commit (DEV-1437). `None` when there are none.
fn superseded_under(tasks_dir: &std::path::Path, repo_root: &std::path::Path, ticket_id: &str, ticket_branch: &str) -> Option<String> {
    let commits = git_stdout(repo_root, &["rev-list", &format!("HEAD..refs/heads/{ticket_branch}")]).ok()?;
    let superseded: Vec<&str> =
        commits.lines().map(str::trim).filter(|commit| superseded_removal(repo_root, tasks_dir, commit, ticket_id, ticket_branch).is_some()).collect();
    let newest = superseded.first()?;
    let main_branch = main_branch_name(repo_root);
    let names: Vec<&str> = superseded.iter().map(|commit| short_commit(commit)).collect();
    Some(format!(
        "{ticket_branch} builds on {}, which {main_branch} supersedes ({ticket_id} landed reworked); it stays, as it holds commits made after that. Rebase those onto {main_branch} without the superseded ones: `git rebase --onto {main_branch} {}`.",
        names.join(", "),
        short_commit(newest)
    ))
}

/// What `move_ticket_branch` did with the ticket's branch.
pub(super) enum BranchMove {
    /// It was at the commit already.
    Already,
    /// It moved; the branch named keeps the commits it held that the new
    /// tip lacks.
    Moved(Option<String>),
    /// It stays where it is, for the reason given: the job's work is in the
    /// main checkout.
    Stayed(String),
}

/// Move `ticket_branch` to the tip of `thread_branch`, or create it there.
/// `Already` when it is there already; an error when it holds a commit
/// the thread's branch lacks and the main checkout doesn't have, which
/// moving it would drop. Unless it is still at `started_from`, the commit
/// the thread started from: then the thread rewrote that commit (an amend),
/// or another local branch keeps its tip (a backup the thread kept when it
/// rebased the commit, DEV-687; not a thread branch of `ticket_id`'s
/// jobs, DEV-689): moving drops nothing then.
/// A worktree of a finished job that still has `ticket_branch` checked out
/// (an earlier thread's, which T3 Code leaves when a later thread takes
/// over the branch, DEV-573) moves with it when clean, else is detached at
/// its commit first; `ending`, the job that moves it, doesn't count as one at
/// work there (DEV-673). Any other worktree on it may be an agent's at work and
/// stays as it is (owner 2026-11-15, DEV-577): the branch then stays too,
/// when the thread's work is in the main checkout, as no job needs it then,
/// and it is an error otherwise.
pub(super) fn move_ticket_branch(
    tasks_dir: &std::path::Path,
    repo_root: &std::path::Path,
    ticket_id: &str,
    ticket_branch: &str,
    thread_branch: &str,
    started_from: Option<&str>,
    ending: Option<&str>,
) -> AgentResult<BranchMove> {
    let git_output = |args: &[&str]| -> AgentResult<String> {
        let output = git_command(repo_root).args(args).output().map_err(|err| format!("git {}: {err}", args.join(" ")))?;
        if !output.status.success() {
            return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim()).into());
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    let tip = git_output(&["rev-parse", "--verify", &format!("refs/heads/{thread_branch}^{{commit}}")])?;
    let mut kept = None;
    if branch_exists(repo_root, ticket_branch) {
        let ticket_ref = format!("refs/heads/{ticket_branch}");
        let ticket_tip = git_output(&["rev-parse", &ticket_ref])?;
        if ticket_tip == tip {
            return Ok(BranchMove::Already);
        }
        let lacks = started_from != Some(ticket_tip.as_str()) && !commits_off_main(repo_root, tasks_dir, &tip, &ticket_ref)?.is_empty();
        if lacks && !branch_landed(repo_root, tasks_dir, ticket_branch).unwrap_or(false) {
            kept = branch_keeping(tasks_dir, repo_root, &ticket_tip, ticket_id, ticket_branch);
            if kept.is_none() {
                return Err(format!("it has commits that {thread_branch} lacks").into());
            }
        }
        let worktrees = linked_worktrees(repo_root)?;
        if let Some((path, _)) = worktrees.iter().find(|(path, on)| on.as_deref() == Some(ticket_branch) && finished_job_worktree(tasks_dir, path, ending)) {
            let in_worktree = |args: &[&str]| -> AgentResult<String> {
                let output = git_command(path).args(args).output().map_err(|err| format!("git {} in {}: {err}", args.join(" "), path.display()))?;
                if !output.status.success() {
                    return Err(format!("git {} in {} failed: {}", args.join(" "), path.display(), String::from_utf8_lossy(&output.stderr).trim()).into());
                }
                Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
            };
            // A clean worktree moves with the branch and keeps it checked
            // out, so a later thread on the branch finds it there (DEV-595).
            if in_worktree(&["status", "--porcelain"])?.is_empty() {
                in_worktree(&["reset", "--quiet", "--keep", &tip])?;
                return Ok(BranchMove::Moved(kept));
            }
            in_worktree(&["checkout", "--quiet", "--detach"])?;
        }
    }
    if let Err(err) = git_output(&["branch", "--force", ticket_branch, &tip]) {
        if !commit_landed(repo_root, tasks_dir, &tip, ticket_branch).unwrap_or(false) {
            return Err(err);
        }
        return Ok(BranchMove::Stayed(format!(
            "{ticket_branch} stays where it is, not at {thread_branch}: the T3 Code thread's work is in the main checkout, and {err}"
        )));
    }
    Ok(BranchMove::Moved(kept))
}

/// A local branch whose history has `commit`, so moving `ticket_branch`
/// away from it loses nothing (DEV-687). Neither `ticket_branch` nor a
/// thread branch a job of `ticket_id` logged counts: the ticket's work on
/// an earlier thread's branch would then drop out of the review and merge
/// (owner 2026-11-18, DEV-689: only branches outside the ticket's own
/// thread branches count).
pub(super) fn branch_keeping(tasks_dir: &std::path::Path, repo_root: &std::path::Path, commit: &str, ticket_id: &str, ticket_branch: &str) -> Option<String> {
    let branches = git_stdout(repo_root, &["for-each-ref", "--contains", commit, "--format=%(refname:short)", "refs/heads/"]).ok()?;
    let jobs: Vec<_> = saved_job_summaries(tasks_dir).into_iter().filter(|job| job.header.ticket_id == ticket_id).collect();
    let logged = logged_branches(&jobs);
    branches.lines().map(str::trim).find(|branch| !branch.is_empty() && *branch != ticket_branch && !logged.contains(branch)).map(str::to_string)
}

/// The branches `jobs` logged as their worktree's.
pub(super) fn logged_branches(jobs: &[Arc<crate::services::agent_log_service::SavedJob>]) -> Vec<&str> {
    jobs.iter()
        .flat_map(|job| [job.header.worktree_branch.as_deref(), job.status.as_ref().and_then(|status| status.worktree_branch.as_deref())])
        .flatten()
        .collect()
}

/// The note's ending that names `kept`, the branch keeping the commits the
/// ticket's branch held that `tip_branch` lacks.
pub(super) fn kept_note(kept: Option<&str>, tip_branch: &str) -> String {
    kept.map(|kept| format!(" Its commits that {tip_branch} lacks stay on {kept}.")).unwrap_or_default()
}

/// Whether `path` is the worktree of a finished job: an ended job's log
/// names it, and no job still works there. A job works there while its log
/// has no end, a running job continues its session, or T3 Code still runs
/// its thread or waits for an answer in it (DEV-594). The job `ending` is
/// left out: it may continue the session of the job that left the worktree
/// while its own thread works elsewhere (DEV-673).
pub(super) fn finished_job_worktree(tasks_dir: &std::path::Path, path: &std::path::Path, ending: Option<&str>) -> bool {
    let Ok(path) = fs::canonicalize(path) else {
        return false;
    };
    let names_it = |worktree: Option<&String>| worktree.and_then(|worktree| fs::canonicalize(worktree).ok()).is_some_and(|worktree| worktree == path);
    let jobs: Vec<_> = saved_jobs(tasks_dir)
        .into_iter()
        .filter(|job| Some(job.header.job_id.as_str()) != ending)
        .filter(|job| names_it(job.header.worktree_path.as_ref()) || names_it(job.status.as_ref().and_then(|status| status.worktree_path.as_ref())))
        .collect();
    let active: Vec<_> = crate::services::agent_active_jobs::list(tasks_dir).into_iter().filter(|job| Some(job.job_id.as_str()) != ending).collect();
    // A log with an end event but no status ended too, when its job no longer
    // runs: its end rules failed before they wrote the status (DEV-675).
    let ended = |job: &Arc<crate::services::agent_log_service::SavedJob>| {
        job.status.is_some()
            || (job.events.iter().any(|event| ["agent_job_completed", "agent_job_failed", "agent_job_cancelled"].contains(&event.kind.as_str()))
                && !active.iter().any(|running| running.job_id == job.header.job_id))
    };
    if jobs.is_empty() || !jobs.iter().all(ended) {
        return false;
    }
    let running: Vec<&String> = active.iter().filter_map(|job| job.session_id.as_ref()).collect();
    let statuses: Vec<_> = jobs.iter().filter_map(|job| job.status.as_ref()).collect();
    if statuses.iter().any(|status| status.session_id.as_ref().is_some_and(|session| running.contains(&session))) {
        return false;
    }
    // Each `t3` job's thread on the T3 Code server its job's profile ran it
    // on; another runner's session is no T3 Code thread, and its profile's
    // command no `t3`.
    !jobs.iter().any(|job| {
        job.status.as_ref().and_then(|status| status.agent_session.as_deref()).is_some_and(|thread| {
            runner_backend_named(&job.header.runner).thread_busy(tasks_dir, &job.header.ticket_id, job.header.agent_profile.as_deref(), thread)
        })
    })
}

/// Take over a job whose process exited before it ended (DEV-378): it runs
/// in this process from now on, so its record, status and end rules work
/// as if it had started here.
pub(super) fn adopt_orphaned_job(tasks_dir: &std::path::Path, orphan: &crate::services::agent_active_jobs::ActiveJob) {
    let Ok(parsed) = crate::storage::TaskId::parse(&orphan.ticket_id) else {
        crate::services::agent_active_jobs::unregister(tasks_dir, &orphan.job_id);
        return;
    };
    let Ok(config) = crate::config::resolution::config_for_project(tasks_dir, Some(&parsed.project)) else {
        return;
    };
    let Some(job) = crate::services::agent_active_jobs::claim(tasks_dir, &orphan.job_id) else {
        return;
    };
    let workspace_root = tasks_dir.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| tasks_dir.to_path_buf());
    let agent_logs_dir = crate::services::agent_log_service::effective_logs_dir(tasks_dir, config.agent().agent_logs_dir.as_deref());
    let mut header = agent_logs_dir.as_deref().and_then(|dir| AgentLogService::load_header(&workspace_root, dir, &job.job_id).ok().flatten());
    let mut ended_processes = continue_orphaned_processes(&job, tasks_dir, header.as_ref().and_then(|header| header.worktree_path.as_deref()));
    ended_processes.extend(end_orphaned_processes(&job));
    let ticket_id = parsed.canonical();
    let runner_kind = job.runner.parse::<AgentRunnerKind>().unwrap_or(AgentRunnerKind::Command);
    // A job whose log has its final status ended; its process exited after
    // that, before it dropped the record (DEV-544). End rules it hadn't run
    // yet run at this look (DEV-2039).
    let ended = agent_logs_dir.as_deref().is_some_and(|dir| AgentLogService::load_status(&workspace_root, dir, &job.job_id).ok().flatten().is_some());
    if ended {
        crate::services::automation_service::release_held_job_end(tasks_dir, &job.job_id);
        return;
    }
    // It goes on here, to an end of its own.
    crate::services::automation_service::drop_held_job_end(tasks_dir, &job.job_id);
    let profile = job
        .agent
        .as_deref()
        .and_then(|name| config.agent().agent_profiles.get(name).cloned())
        .unwrap_or_else(|| AgentProfileDetail { runner: job.runner.clone(), ..Default::default() });
    // Killed during its worktree setup, it has no log yet; the takeover
    // writes one with what the record knows (DEV-598).
    if job.in_setup && header.is_none() {
        let setup_header = crate::services::agent_log_service::JobLogHeader {
            job_id: job.job_id.clone(),
            ticket_id: ticket_id.clone(),
            runner: runner_kind.as_str().to_string(),
            created_at: job.started_at.clone(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: profile.model.clone(),
            effort: profile.effort.clone(),
            agent_profile: job.agent.clone(),
            host: job.host.clone(),
        };
        if AgentLogService::init_log(&workspace_root, agent_logs_dir.as_deref(), setup_header.clone()).is_ok() {
            header = Some(setup_header);
        }
    }
    // Its events go on after the logged ones, so the log keeps one event per sequence (DEV-518).
    let logged = agent_logs_dir
        .as_deref()
        .and_then(|dir| AgentLogService::load_job(&workspace_root, dir, &job.job_id).ok().flatten())
        .map(|saved| saved_events(&saved))
        .unwrap_or_default();
    let logged_sequence = logged.iter().map(|event| event.sequence).max().unwrap_or(0);
    // The step it was at, such as waiting for the check lock or a CI run (DEV-1178).
    let last_step = logged.iter().rev().find(|event| event.kind == "agent_job_progress").and_then(|event| event.message.clone());
    let is_merge_job = takes_over_as_merge_job(&job);
    {
        let Ok(mut registry) = JOB_REGISTRY.lock() else {
            return;
        };
        if registry.jobs.contains_key(&job.job_id) {
            return;
        }
        registry.active_by_ticket.insert(ticket_id.clone(), job.job_id.clone());
        prune_finished_jobs(&mut registry);
        registry.jobs.insert(
            job.job_id.clone(),
            AgentJobState {
                record: AgentJobRecord {
                    id: job.job_id.clone(),
                    ticket_id: ticket_id.clone(),
                    tasks_dir: tasks_dir.to_path_buf(),
                    workspace_root,
                    agent_logs_dir,
                    runner: runner_kind.as_str().to_string(),
                    agent_profile: job.agent.clone(),
                    status: AgentJobStatus::Running,
                    created_at: header.as_ref().map(|header| header.created_at.clone()).unwrap_or_else(|| job.started_at.clone()),
                    queued_at: header.as_ref().and_then(|header| header.queued_at.clone()),
                    started_at: Some(job.started_at.clone()),
                    finished_at: None,
                    exit_code: None,
                    last_message: None,
                    summary: None,
                    session_id: job.session_id.clone(),
                    worktree_path: header.as_ref().and_then(|header| header.worktree_path.clone()),
                    worktree_branch: takeover_branch(header.as_ref(), is_merge_job, &ticket_id, &config),
                    model: header.as_ref().and_then(|header| header.model.clone()),
                    effort: header.as_ref().and_then(|header| header.effort.clone()),
                    usage: None,
                    // The exited process held the earlier turns' counts: pricing only the
                    // continuation would pass a part for the whole (DEV-1006).
                    incomplete_token_usage: true,
                    question: None,
                    stalled_since: None,
                    last_message_at: None,
                    is_merge_job,
                },
                events: Vec::new(),
                next_sequence: logged_sequence,
                agent_signs: 0,
                runtime: None,
                cancellation_finalized: false,
                runner_failed: false,
                runner_errors: Vec::new(),
                worker_running: true,
                main_head_at_start: None,
                checks_since: None,
                assignee_at_start: restored_assignee(job.assignee_at_start.clone()),
                request: job.request.clone(),
                unrouted_request: job.unrouted_request.clone(),
                fallback_not_before: job.fallback_not_before.clone(),
                fallback_limited: job.fallback_limited.clone(),
                fallback_note: None,
                commit_retry: None,
                carried_outcome: None,
                after_limit: false,
                scope: JobScope {
                    commits: true,
                    provider: crate::services::provider_gate::record_provider(Some(tasks_dir), &job),
                    runner: job.runner.clone(),
                    function: job_function(job.request.as_ref(), &profile),
                },
                antigravity_usage: None,
                handed_back: false,
                queue_entry: None,
                merge_slot_freed: false,
                checks_begun: false,
            },
        );
        registry.running_count += 1;
    }
    // Its merge slot is this process's from now on (DEV-2205).
    if is_merge_job {
        crate::services::agent_active_jobs::mark_merge_slot(tasks_dir, &job.job_id, &ticket_id);
    }
    update_job(&job.job_id, |state| {
        let note =
            format!("The lotar process that ran this job (pid {}) exited before it ended; process {} took it over.", orphan.owner_pid, std::process::id());
        record_and_emit(state, "agent_job_orphaned", Some(note));
        for ended in &ended_processes {
            record_and_emit(state, "agent_job_progress", Some(ended.clone()));
        }
    });
    let tasks_dir = tasks_dir.to_path_buf();
    thread::spawn(move || finish_orphaned_job(&job, runner_kind, &profile, &tasks_dir, &ticket_id, &config, last_step.as_deref()));
}

/// Continue what the load supervisor paused for an orphaned job (DEV-1249):
/// the processes below the runner and merge step it recorded and the
/// job's working in its worktree (DEV-1250), so a SIGTERM reaches them and none stays stopped
/// for good. The note for the job log, none when nothing was stopped.
fn continue_orphaned_processes(job: &crate::services::agent_active_jobs::ActiveJob, tasks_dir: &std::path::Path, worktree: Option<&str>) -> Vec<String> {
    let runner = job.child_started.map(|started| crate::services::agent_active_jobs::OwnedProcess { pid: job.child_pid, started });
    let roots = [runner, job.check]
        .into_iter()
        .flatten()
        .filter(|process| process.pid != 0 && crate::services::agent_active_jobs::process_started(process.pid) == Some(process.started))
        .map(|process| process.pid)
        .collect();
    let thread_since = worktree.and_then(|_| super::load_pause::thread_since(tasks_dir, &job.runner, job.session_id.as_deref()));
    match super::load_pause::continue_stopped(
        roots,
        worktree.and_then(|dir| super::load_pause::JobWorktree::new(std::path::Path::new(dir), Some(&job.started_at), thread_since.as_deref())),
    ) {
        0 => Vec::new(),
        count => vec![format!("Continued {count} of the job's processes the exited lotar process had left stopped (SIGSTOP) by the load supervisor.")],
    }
}

/// End the runner and the merge step an orphaned job's process left running
/// (DEV-1188), each only while its pid still names the process started then,
/// so a retry doesn't work beside them. What it ended, for the job log.
fn end_orphaned_processes(job: &crate::services::agent_active_jobs::ActiveJob) -> Vec<String> {
    let runner = job.child_started.map(|started| ("runner", crate::services::agent_active_jobs::OwnedProcess { pid: job.child_pid, started }));
    let check = job.check.map(|check| ("merge step", check));
    [runner, check]
        .into_iter()
        .flatten()
        .filter(|(_, process)| process.end())
        .map(|(what, process)| format!("Ended the job's {what} (pid {}) that the exited lotar process left running.", process.pid))
        .collect()
}

/// End a taken-over job (DEV-378). A session job resumes its session in this
/// process and asks the agent to go on, as its turn ended with the process
/// that owned it, and runs again when that session can't be resumed
/// (DEV-734); a `command` job fails, as its result went with its process.
/// A job cut off in its worktree setup starts again once (DEV-1835).
/// A job that hadn't begun its session, such as a merge waiting for the
/// check lock or its CI run, runs again first in the queue (DEV-1178).
/// `last_step` is the job's last logged step.
pub(super) fn finish_orphaned_job(
    job: &crate::services::agent_active_jobs::ActiveJob,
    runner_kind: AgentRunnerKind,
    profile: &AgentProfileDetail,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    config: &ResolvedConfig,
    last_step: Option<&str>,
) {
    // First, so that it outlives the end rules the slot's guard may run.
    // A cancelled job stops waiting, so it frees its slot (DEV-2501).
    let _patience = {
        let (job_id, tasks_dir) = (job.job_id.clone(), tasks_dir.to_path_buf());
        crate::utils::spawn::StartPatience::up_to_unless(PROCESS_WAIT, move || wait_cancelled(&job_id, &tasks_dir))
    };
    let job_id = job.job_id.as_str();
    let _slot = RunningJobSlot { job_id, ticket_id, tasks_dir, started: jiff::Timestamp::now() };
    // Its process exited during the worktree setup, before any runner (DEV-598).
    if job.in_setup {
        // Its queue entry of the exited worker would start it once more.
        let _ = AgentQueueService::drop_stranded(tasks_dir, ticket_id, job.agent.as_deref().unwrap_or_default());
        if wait_cancelled(job_id, tasks_dir) {
            return;
        }
        let message = "The lotar process running the job exited while it set up the job's worktree, before the job started.";
        match start_again(job, tasks_dir, ticket_id) {
            Ok(note) => end_unfinished_job(job_id, ticket_id, &format!("{message} {note}"), true, None, tasks_dir),
            Err(why) => update_job_failure(job_id, ticket_id, format!("{message}{why}"), tasks_dir),
        }
        return;
    }
    let Some(agent) = harness_agent(runner_kind) else {
        let message = format!("The lotar process running the job exited before the {} runner finished, so its result is unknown.", job.runner);
        update_job_failure(job_id, ticket_id, message, tasks_dir);
        return;
    };
    // Its process exited before it started the session (DEV-593).
    let Some(name) = job.session_id.as_deref() else {
        let phase = match (&job.starting_since, last_step) {
            (Some(_), _) => format!("while it started the {} session", job.runner),
            (None, Some(step)) => format!("before it started an agent session, at: {}", step.trim_end_matches('.')),
            (None, None) => "before it started an agent session".to_string(),
        };
        let message = format!("The lotar process running the job exited before the job ended, {phase}.");
        // A session that was starting may run (a T3 Code thread): a rerun
        // would start a second one beside it (DEV-738). A record of an
        // older build has no request to run again.
        if job.starting_since.is_none() && job.request.is_some() {
            if !crate::services::agent_active_jobs::count_takeover_rerun(tasks_dir, ticket_id) {
                let limit = crate::services::agent_active_jobs::MAX_TAKEOVER_RERUNS;
                let message = format!("{message} It ran again after {limit} such takeovers already, so it doesn't run again by itself.");
                update_job_failure(job_id, ticket_id, message, tasks_dir);
                return;
            }
            if let Some(note) = run_again_in_new_session(job_id, tasks_dir) {
                end_unfinished_job(job_id, ticket_id, &format!("{message} {note}"), true, None, tasks_dir);
                return;
            }
        }
        update_job_failure(job_id, ticket_id, message, tasks_dir);
        return;
    };
    let why = "The lotar process running the job exited before its turn ended";
    resume_session_to_end(job_id, runner_kind, agent, name, profile, tasks_dir, ticket_id, config, why, job.host.as_deref());
}

/// Queue a job cut off in its worktree setup to start again first, as it was
/// asked for: it reached no session, so a `continue` still continues (DEV-1835).
/// The job's note, or why it doesn't start again: its ticket changed
/// meanwhile, or this was its second cut-off.
fn start_again(job: &crate::services::agent_active_jobs::ActiveJob, tasks_dir: &std::path::Path, ticket_id: &str) -> Result<String, String> {
    // A record of an older build has no request to run again. A job on its
    // usage fallback goes back to the profile's usual route (DEV-963).
    let Some(request) = job.unrouted_request.as_ref().or(job.request.as_ref()) else {
        return Err(String::new());
    };
    let request = AgentJobCreateRequest { ticket_id: ticket_id.to_string(), ..request.clone() };
    let assignee = restored_assignee(job.assignee_at_start.clone());
    let mut retry = AgentQueueService::setup_retry(tasks_dir, &request, &job.started_at, assignee.as_ref().map(Option::as_deref))
        .map_err(|why| format!(" It doesn't start again: {why}."))?;
    let agent = job.agent.as_deref().unwrap_or(&job.runner);
    if !crate::services::agent_active_jobs::note_setup_rerun(tasks_dir, ticket_id, agent) {
        return Err(" It started again after such a cut-off already, so it doesn't start again by itself.".to_string());
    }
    retry.fallback_not_before.clone_from(&job.fallback_not_before);
    retry.fallback_limited.clone_from(&job.fallback_limited);
    save_retry(tasks_dir, &job.job_id, ticket_id, |carried| {
        retry.carried_outcome = carried;
        AgentQueueService::requeue_first(tasks_dir, &retry)
    })
    .ok_or_else(|| " It couldn't be queued to start again.".to_string())?;
    Ok("Paused, not failed: the job starts again once, first in the queue.".to_string())
}

/// Resume the session `name` in this process and end the job with its turn:
/// a `t3` session follows its thread's run without sending a turn, others
/// ask the agent to go on. `why` starts the note when it can't be resumed:
/// the job then runs again in a new session, else fails (always for `t3`).
#[expect(clippy::too_many_arguments, reason = "the job's independent inputs from both of its takeovers")]
pub fn resume_session_to_end(
    job_id: &str,
    runner_kind: AgentRunnerKind,
    agent: &str,
    name: &str,
    profile: &AgentProfileDetail,
    tasks_dir: &std::path::Path,
    ticket_id: &str,
    config: &ResolvedConfig,
    why: &str,
    host: Option<&str>,
) {
    // Whatever way the resume ends, the job's slot on its host frees.
    #[cfg(feature = "machine")]
    let _host_slot = HostSlot(job_id);
    // Its host cut it off at the end of its hours (DEV-998), also before a restart of lotar.
    #[cfg(feature = "machine")]
    let after_cut_off = crate::services::agent_hosts::was_cut_off(job_id);
    #[cfg(not(feature = "machine"))]
    let after_cut_off = false;
    // Also for a cancelled job, whose commits there come back (DEV-2501).
    #[cfg(feature = "machine")]
    let attach_wait = host.map(|_| crate::utils::spawn::StartPatience::despite_stop());
    // A host with hours (one that cut the job off, DEV-998) is waited for:
    // until its hours, then until it answers, waking it.
    #[cfg(feature = "machine")]
    if let Some((host_name, host_config)) = host.and_then(|host_name| Some((host_name, config.agent().agent_hosts.get(host_name)?)))
        && crate::services::agent_hosts::scheduled(host_config)
        && !wait_for_host_hours(job_id, tasks_dir, host_name, host_config)
    {
        return;
    }
    // A headless agent on a host goes on there over ssh, in its worktree
    // (DEV-931): its session file is there, not here. A t3 thread runs in
    // the host's T3 Code; the job attaches its worktree first, so its
    // commits come back also when the thread can't be resumed (DEV-998).
    #[cfg(feature = "machine")]
    let headless = !runner_backend(runner_kind).runs_on();
    #[cfg(feature = "machine")]
    let mut on_host = resumed_on_host(job_id, ticket_id, host, tasks_dir, config, !headless, name);
    #[cfg(feature = "machine")]
    drop(attach_wait);
    #[cfg(feature = "machine")]
    let attached = on_host.is_some();
    // Without feature `machine` no host's worktree can be attached.
    #[cfg(not(feature = "machine"))]
    let attached = false;
    // A job whose work is on a host goes on only with that work attached,
    // so its commits come back at its end: never here without it (DEV-998).
    if let Some(host_name) = host.filter(|_| !attached) {
        let message = format!(
            "{why}, and its worktree on {host_name} can't be attached here, so its session doesn't go on. Its worktree and commits stay there. It doesn't run again by itself."
        );
        end_job(job_id, ticket_id, RunEnd::HandedBack(message), &[], tasks_dir, config);
        return;
    }
    let session = (|| {
        // Cancelled while it waited: its agent doesn't start any more (DEV-2501).
        if wait_cancelled(job_id, tasks_dir) {
            return Err(LoTaRError::ValidationError("the job was cancelled".to_string()));
        }
        let table = crate::services::agent_runner::job_agent_table(agent, profile)?;
        #[cfg(feature = "machine")]
        let table = match on_host.as_ref().filter(|_| headless) {
            Some(hosted) => host_agent_table(hosted, table, agent, profile).map_err(|error| LoTaRError::ValidationError(error.to_string()))?,
            None => table,
        };
        // The turn it finishes keeps the environment the job gave it.
        let env = crate::services::agent_runner::registry().load(name).map(|record| record.profile.env.into_iter().collect()).unwrap_or_default();
        let profile = crate::services::agent_runner::session_profile(profile, env)?;
        let cwd = resolve_repo_root(tasks_dir).unwrap_or_else(|| tasks_dir.to_path_buf());
        let opener = crate::services::agent_runner::Opener {
            stop: &|| should_stop_job(job_id),
            note: &|line| {
                update_job(job_id, |state| {
                    record_and_emit(state, "agent_job_progress", Some(line.clone()));
                });
            },
        };
        crate::services::agent_runner::open_session(name, agent, &cwd, &table, &profile, Open::Follow, opener)
            .map_err(|err| LoTaRError::ValidationError(err.to_string()))
    })();
    let session = match session {
        Ok(session) => session,
        // Cancelled while it resumed (DEV-1146): as when cancelled once it
        // resumed, below; what it left uncommitted stays on its host.
        Err(_) if should_stop_job(job_id) => {
            #[cfg(feature = "machine")]
            if let Some(hosted) = on_host {
                finish_on_host(job_id, ticket_id, tasks_dir, hosted, RunEnd::Stopped, name);
            }
            return;
        }
        Err(err) => {
            // A t3 thread may still run in T3 Code, unless its host cut it
            // off (DEV-998) and it stopped there: a new session would start a
            // second thread beside it (DEV-738), and its worktree stays.
            // What it did on a host comes back first, so the next run starts from it.
            #[cfg_attr(not(feature = "machine"), expect(unused_mut, reason = "only a job on a host changes them"))]
            let (mut message, mut thread_may_run, mut recovered) =
                (format!("{why}, and its session {name} could not be resumed: {err}"), runner_backend(runner_kind).runs_on(), host.is_none());
            #[cfg(feature = "machine")]
            if let Some(mut hosted) = on_host.take() {
                // As in `finish_on_host`: its commits come back also when it
                // is cancelled meanwhile (DEV-2501).
                let _patience = crate::utils::spawn::StartPatience::despite_stop();
                if thread_may_run && after_cut_off {
                    match stop_host_thread(job_id, tasks_dir, name, &hosted) {
                        Ok(()) => thread_may_run = false,
                        Err(err) => message.push_str(&format!(". {err}")),
                    }
                }
                release_host(job_id);
                if thread_may_run {
                    message.push_str(&format!(". Its worktree and commits stay on {}", hosted.name));
                } else {
                    match hosted.bring_back(Some(&leftover_commit_message(tasks_dir, ticket_id))) {
                        Ok(notes) => {
                            recovered = true;
                            notes.iter().for_each(|note| {
                                update_job(job_id, |state| {
                                    record_and_emit(state, "agent_job_progress", Some(note.clone()));
                                });
                            });
                        }
                        Err(err) => message.push_str(&format!(". Its commits on {} didn't come back: {err}; its worktree stays there", hosted.name)),
                    }
                }
            }
            // Its commits stay on the host, or its thread cut off there may
            // still run (DEV-998): the ticket goes back, so no run starts
            // without them or beside it, also not a failure's retry.
            if (!thread_may_run && !recovered) || (thread_may_run && after_cut_off) {
                end_job(job_id, ticket_id, RunEnd::HandedBack(format!("{message}. It doesn't run again by itself.")), &[], tasks_dir, config);
                return;
            }
            if thread_may_run {
                let note = "It doesn't run again: its T3 Code thread may still run, and a new session would start a second thread.";
                update_job_failure(job_id, ticket_id, format!("{message}. {note}"), tasks_dir);
                return;
            }
            match run_again_in_new_session(job_id, tasks_dir) {
                Some(note) => end_unfinished_job(job_id, ticket_id, &format!("{message}. {note}"), true, None, tasks_dir),
                None => update_job_failure(job_id, ticket_id, message, tasks_dir),
            }
            return;
        }
    };
    if !publish_session(job_id, &session) {
        end_session(job_id, &session);
        // Cancelled meanwhile: its host slot frees and its commits come back.
        #[cfg(feature = "machine")]
        if let Some(hosted) = on_host {
            finish_on_host(job_id, ticket_id, tasks_dir, hosted, RunEnd::Stopped, name);
        }
        return;
    }
    let prompt = "The process that ran this job stopped before your turn ended. Continue the work from where you stopped, and finish it.";
    // harnessmux's t3 agent follows the thread's run instead of sending the prompt, as that run may still go on (DEV-510).
    let note = if runner_backend(runner_kind).runs_on() {
        format!("Resumed the session {name}; the job ends with its T3 Code thread's run.")
    } else {
        format!("Resumed the session {name}; asked the agent to continue.")
    };
    update_job(job_id, |state| {
        record_and_emit(state, "agent_job_progress", Some(note.clone()));
    });
    let mut context_messages = Vec::new();
    #[cfg(feature = "machine")]
    let watch = on_host.as_ref().and_then(|hosted| watch_host(job_id, hosted));
    let opened_at = Timestamp::now();
    let end = drive_session(job_id, tasks_dir, &session, prompt, &[], profile, &mut context_messages);
    if !attached && let Some(provider) = local_provider(job_id) {
        record_session_health(job_id, tasks_dir, ticket_id, &provider, session.name(), opened_at, &end);
    }
    #[cfg(feature = "machine")]
    let end = match on_host {
        Some(hosted) => match cut_off_by_hours(job_id, &hosted, &end, watch.as_ref()) {
            Some(host_name) => {
                drop((hosted, session, watch));
                let _ = AgentContextService::append_messages(tasks_dir, config, ticket_id, context_messages, None);
                let why = format!("{host_name} went away after its hours ended");
                resume_session_to_end(job_id, runner_kind, agent, name, profile, tasks_dir, ticket_id, config, &why, Some(&host_name));
                return;
            }
            // A t3 thread whose run didn't go on after its host cut it off
            // (DEV-998) stops there, so it can run again beside no other (DEV-738).
            None if !headless
                && after_cut_off
                && !should_stop_job(job_id)
                && !matches!(end, RunEnd::Stopped | RunEnd::WaitingForAnswer(_) | RunEnd::Exited(Some(0))) =>
            {
                let message = format!("{why}, and its thread's run there didn't go on once the hours started");
                // As in `finish_on_host`: its commits come back also when it
                // is cancelled meanwhile (DEV-2501).
                let patience = crate::utils::spawn::StartPatience::despite_stop();
                let stopped = stop_host_thread(job_id, tasks_dir, name, &hosted);
                release_host(job_id);
                let mut hosted = hosted;
                // It runs again only with its commits back and no thread
                // that may still run there; else the ticket goes back.
                let held = match stopped {
                    Ok(()) => match hosted.bring_back(Some(&leftover_commit_message(tasks_dir, ticket_id))) {
                        Ok(notes) => {
                            notes.iter().for_each(|note| {
                                update_job(job_id, |state| {
                                    record_and_emit(state, "agent_job_progress", Some(note.clone()));
                                });
                            });
                            None
                        }
                        Err(err) => Some(format!("Its commits on {} didn't come back: {err}; its worktree stays there", hosted.name)),
                    },
                    Err(err) => Some(format!("{err}. Its worktree and commits stay on {}", hosted.name)),
                };
                drop(patience);
                match held {
                    None => match run_again_in_new_session(job_id, tasks_dir) {
                        Some(note) => end_unfinished_job(job_id, ticket_id, &format!("{message}. {note}"), true, None, tasks_dir),
                        None => update_job_failure(job_id, ticket_id, message, tasks_dir),
                    },
                    Some(held) => {
                        let message = format!("{message}. {held}. It doesn't run again by itself.");
                        end_job(job_id, ticket_id, RunEnd::HandedBack(message), &context_messages, tasks_dir, config);
                    }
                }
                return;
            }
            None => finish_on_host(job_id, ticket_id, tasks_dir, hosted, end, name),
        },
        None => end,
    };
    end_job(job_id, ticket_id, end, &context_messages, tasks_dir, config);
}

/// How long a job its host cut off (DEV-998) tries to stop its thread
/// there: the host's T3 Code may come up after its ssh does.
#[cfg(feature = "machine")]
pub(super) const THREAD_STOP_FOR: Duration = if cfg!(test) { Duration::from_secs(1) } else { Duration::from_secs(60 * 60) };

/// Stop the job's T3 Code thread on its host, with a note, trying again
/// for [`THREAD_STOP_FOR`]; why not. The job keeps its slot there meanwhile.
#[cfg(feature = "machine")]
pub(super) fn stop_host_thread(job_id: &str, tasks_dir: &std::path::Path, session: &str, hosted: &hosted::Hosted) -> AgentResult<()> {
    let thread = host_thread(session, &hosted.ssh).ok_or_else(|| format!("Its thread on {} isn't known, so it may still run there", hosted.name))?;
    let started = std::time::Instant::now();
    loop {
        match host_thread_backend().stop_host_thread(&thread, "lotar's job runs again") {
            Ok(_) => break,
            Err(err) if started.elapsed() >= THREAD_STOP_FOR || wait_cancelled(job_id, tasks_dir) => {
                return Err(format!("Its thread {thread} on {} didn't stop, so it may still run there: {err}", hosted.name).into());
            }
            Err(_) => std::thread::sleep(HOST_WAIT_STEP * 12),
        }
    }
    update_job(job_id, |state| {
        record_and_emit(state, "agent_job_progress", Some(format!("Stopped its thread {thread} on {}.", hosted.name)));
    });
    Ok(())
}

/// Hand a running job a message (DEV-384) as its session's next turn, from
/// whichever process sent it. `false` when the job can't take it (a
/// `command` runner, or no process owns its session).
pub fn tell_running_job(job: &crate::services::agent_active_jobs::ActiveJob, message: &str) -> bool {
    if job.owner_pid == std::process::id() {
        return AgentJobService::send_message(&job.job_id, message).is_ok();
    }
    let request = harnessmux::ipc::Request::Send { prompt: message.to_string() };
    job.session_id.as_deref().is_some_and(|name| crate::services::agent_runner::ask_session(name, &request).is_ok())
}
