//! Ticket worktrees: preparation, cleanup, removal, waiting commands.

use super::*;
use crate::config::AgentConfigExt;

/// The running `lotar` executable, when this process is one (not a test
/// harness or another host embedding the library).
pub(super) fn current_lotar_binary() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let stem = exe.file_stem()?.to_str()?;
    (stem == "lotar").then_some(exe)
}

/// Directories outside the working directory that a workspace-permission
/// job may write: the tasks directory and the repository's git data (also
/// when `.git` is a file, as in a submodule). A merge job gets the main
/// checkout instead, since merging updates it.
pub(super) fn extra_writable_dirs(working_dir: &std::path::Path, tasks_dir: &std::path::Path, is_merge_job: bool) -> Vec<std::path::PathBuf> {
    let canonical = |path: &std::path::Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let work = canonical(working_dir);
    let mut dirs = vec![canonical(tasks_dir)];
    if let Some(repo_root) = resolve_repo_root(tasks_dir) {
        if is_merge_job {
            dirs.push(canonical(&repo_root));
        } else if let Ok(git_dir) = verified_common_dir(&repo_root) {
            dirs.push(canonical(&git_dir));
        }
    }
    dirs.retain(|dir| !dir.starts_with(&work));
    dirs.dedup();
    dirs
}

pub struct WorktreeContext {
    pub working_dir: std::path::PathBuf,
    pub worktree_path: Option<std::path::PathBuf>,
    pub worktree_branch: Option<String>,
    /// Why the job runs in this worktree, for the job log.
    pub note: Option<String>,
}

pub(super) fn prepare_worktree(tasks_dir: &std::path::Path, ticket_id: &str, config: &ResolvedConfig) -> LoTaRResult<WorktreeContext> {
    let repo_root = resolve_repo_root(tasks_dir).ok_or_else(|| LoTaRError::ValidationError("Git repository not found".to_string()))?;

    let mut context = WorktreeContext { working_dir: repo_root.clone(), worktree_path: None, worktree_branch: None, note: None };

    if !config.agent().agent_worktree.enabled {
        return Ok(context);
    }
    let repo_common = verified_common_dir(&repo_root).map_err(LoTaRError::IoError)?;

    let worktree_root = resolve_worktree_root(&repo_root, config.agent().agent_worktree.dir.as_deref())?;
    let build_root = resolve_build_root(&repo_root, config.agent().agent_worktree.build_root.as_deref())?;
    let ticket_token = sanitize_worktree_token(ticket_id);
    let branch = build_worktree_branch(&config.agent().agent_worktree.branch_prefix, &ticket_token);
    // Worktree is per-ticket, not per-job. All phases for a ticket share the same worktree.
    let worktree_path = worktree_root.join(&ticket_token);

    if !branch_exists(&repo_root, &branch) {
        run_git_command(&repo_root, &["branch", &branch])?;
    }

    // Check if worktree already exists (reuse from previous phase)
    if worktree_path.exists() && worktree_path.join(".git").exists() {
        let actual = fs::canonicalize(&worktree_path).map_err(LoTaRError::IoError)?;
        let root = fs::canonicalize(&repo_root).map_err(LoTaRError::IoError)?;
        let head = git_command(&actual).args(["symbolic-ref", "--quiet", "HEAD"]).current_dir(&actual).output().map_err(LoTaRError::IoError)?;
        if actual == root
            || verified_common_dir(&actual).map_err(LoTaRError::IoError)? != repo_common
            || !head.status.success()
            || String::from_utf8_lossy(&head.stdout).trim() != format!("refs/heads/{branch}")
        {
            return Err(LoTaRError::ValidationError("Existing worktree is not the isolated ticket branch".into()));
        }
        // Worktree already set up for this ticket, reuse it
        context.note = join_notes(restore_mass_deletion(&repo_root, &worktree_path)?, restore_build_root_dir(&repo_root, &worktree_path));
        context.working_dir = worktree_path.clone();
        context.worktree_path = Some(worktree_path);
        context.worktree_branch = Some(branch);
        return Ok(context);
    }

    // The ticket's branch checked out in another worktree, one made by hand
    // or a T3 Code thread's from before DEV-652 (DEV-581): git checks a
    // branch out in one worktree only, so the job runs there.
    if let Some(path) = branch_worktree(&repo_root, &branch)? {
        if verified_common_dir(&path).map_err(LoTaRError::IoError)? != repo_common {
            return Err(LoTaRError::ValidationError("Worktree belongs to a different repository".into()));
        }
        let note = format!("{branch} is checked out in the worktree {}, so this job runs there.", path.display());
        let restored = join_notes(restore_mass_deletion(&repo_root, &path)?, restore_build_root_dir(&repo_root, &path));
        context.note = join_notes(Some(note), restored);
        context.working_dir = path.clone();
        context.worktree_path = Some(path);
        context.worktree_branch = Some(branch);
        return Ok(context);
    }

    let cleared = clear_leftover_build_output(&worktree_path)?;
    std::fs::create_dir_all(&worktree_root).map_err(LoTaRError::IoError)?;
    let tasks_cloned = add_worktree(&repo_root, tasks_dir, &worktree_path, &branch)?;
    if verified_common_dir(&worktree_path).map_err(LoTaRError::IoError)? != repo_common {
        return Err(LoTaRError::ValidationError("Worktree belongs to a different repository".into()));
    }
    let build_dir = build_root.map(|root| root.join(repo_root.file_name().unwrap_or_default()).join(&ticket_token));
    let cloned = clone_build_output(&repo_root, &config.agent().agent_worktree.branch_prefix, &branch, &worktree_path, build_dir.as_deref());
    let cloned = join_notes(Some(cloned), clone_dependencies(&repo_root, &worktree_path));
    context.note = join_notes(join_notes(cleared, tasks_cloned), cloned);

    context.working_dir = worktree_path.clone();
    context.worktree_path = Some(worktree_path);
    context.worktree_branch = Some(branch);
    Ok(context)
}

/// The worktree that has `branch` checked out, other than at its configured place.
fn branch_worktree(repo_root: &std::path::Path, branch: &str) -> LoTaRResult<Option<std::path::PathBuf>> {
    Ok(linked_worktrees(repo_root)?.into_iter().find_map(|(path, on)| (on.as_deref() == Some(branch) && path.is_dir()).then_some(path)))
}

/// Where a job of the ticket runs, as [`prepare_worktree`] picks it without
/// changing anything: the worktree at `agent.worktree.dir`, else the one that
/// has the ticket's branch checked out elsewhere (after `dir` changed,
/// DEV-1263), else the place a new one goes.
pub(super) fn ticket_worktree_path(repo_root: &std::path::Path, config: &ResolvedConfig, ticket_id: &str) -> Option<std::path::PathBuf> {
    let ticket_token = sanitize_worktree_token(ticket_id);
    let configured = resolve_worktree_root(repo_root, config.agent().agent_worktree.dir.as_deref()).ok()?.join(&ticket_token);
    if configured.join(".git").exists() {
        return Some(configured);
    }
    let branch = build_worktree_branch(&config.agent().agent_worktree.branch_prefix, &ticket_token);
    Some(branch_worktree(repo_root, &branch).ok().flatten().unwrap_or(configured))
}

pub(super) fn join_notes(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first} {second}")),
        (first, second) => first.or(second),
    }
}

pub fn resolve_repo_root(tasks_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    crate::utils::git::find_repo_root(tasks_dir)
}

/// `agent.worktree.dir` resolved for a repository: `{repo}` in it is the
/// repository's folder name (DEV-1260), so one home config setting such as
/// `/Volumes/Builds/worktrees/{repo}` keeps each repository's worktrees apart.
pub(crate) fn resolve_worktree_root(repo_root: &std::path::Path, configured: Option<&str>) -> LoTaRResult<std::path::PathBuf> {
    let base = repo_root.parent().unwrap_or(repo_root);
    let repo_name = repo_root.file_name().and_then(|name| name.to_str()).unwrap_or("repo");
    if let Some(raw) = configured {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(LoTaRError::ValidationError("agent.worktree.dir cannot be empty".to_string()));
        }
        let expanded = trimmed.replace("{repo}", repo_name);
        let path = std::path::Path::new(&expanded);
        if path.is_absolute() {
            return Ok(path.to_path_buf());
        }
        if path.components().any(|component| matches!(component, std::path::Component::ParentDir)) {
            return Err(LoTaRError::ValidationError("agent.worktree.dir cannot contain '..'".to_string()));
        }
        return Ok(base.join(path));
    }

    Ok(base.join(".lotar-worktrees").join(repo_name))
}

pub fn sanitize_worktree_token(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch.is_whitespace() || ch == '/' || ch == '\\' {
            out.push('-');
        }
    }
    if out.is_empty() { "ticket".to_string() } else { out }
}

pub fn build_worktree_branch(prefix: &str, suffix: &str) -> String {
    let trimmed = prefix.trim();
    let mut normalized = if trimmed.is_empty() { "agent/".to_string() } else { trimmed.to_string() };
    if !normalized.ends_with('/') {
        normalized.push('/');
    }
    normalized.push_str(suffix);
    normalized
}

pub(super) fn branch_exists(repo_root: &std::path::Path, branch: &str) -> bool {
    let reference = format!("refs/heads/{}", branch);
    git_command(repo_root)
        .arg("show-ref")
        .arg("--verify")
        .arg("--quiet")
        .arg(reference)
        .current_dir(repo_root)
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

pub(super) fn run_git_command(repo_root: &std::path::Path, args: &[&str]) -> LoTaRResult<()> {
    git_stdout(repo_root, args).map(drop)
}

/// What a git command prints, or why it failed.
pub(super) fn git_stdout(repo_root: &std::path::Path, args: &[&str]) -> LoTaRResult<String> {
    use crate::utils::git::{GitError, GitOpts, git_out};
    git_out(repo_root, args, GitOpts { retry: Some(GIT_RETRY_TIMEOUT), ..GitOpts::default() }).map_err(|err| match err {
        GitError::Run(err) => LoTaRError::IoError(err),
        GitError::Failed(text) => LoTaRError::ValidationError(format!("git {} failed: {text}", args.join(" "))),
    })
}

#[derive(Debug, Clone)]
pub(super) struct WorktreeCleanupTarget {
    pub(super) path: std::path::PathBuf,
    pub(super) branch: Option<String>,
}

pub(super) fn resolve_job_worktree(job_id: &str) -> Option<WorktreeCleanupTarget> {
    let registry = JOB_REGISTRY.lock().ok()?;
    let state = registry.jobs.get(job_id)?;
    let path = state.record.worktree_path.as_deref()?.trim();
    if path.is_empty() {
        return None;
    }
    Some(WorktreeCleanupTarget { path: std::path::PathBuf::from(path), branch: state.record.worktree_branch.clone() })
}

/// The config of the project that holds the ticket, read from the tasks root
/// that actually holds it, with that root.
pub(super) fn ticket_root_config(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<(std::path::PathBuf, ResolvedConfig)> {
    let (prefix, number) = ticket_id.rsplit_once('-')?;
    if crate::storage::safety::validate_project_prefix(prefix).is_err() || number.parse::<u64>().is_err() {
        return None;
    }
    // DEV-21 review F1: classify against the policy of the tasks root that
    // ACTUALLY holds the ticket, not the issuing workspace — homonymous
    // prefixes across sibling roots carry different completion policies.
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    let root = storage.resolve_task_location(ticket_id).ok()?.root;
    let config = crate::config::resolution::config_for_project(root.as_path(), Some(prefix)).ok()?;
    Some((root, config))
}

/// The config of the project that holds the ticket (its waiting and blocked
/// statuses, DEV-1482), from the tasks root that holds it.
pub fn ticket_config(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<ResolvedConfig> {
    ticket_root_config(tasks_dir, ticket_id).map(|(_, config)| config)
}

pub fn ticket_done_state(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<bool> {
    // A missing or ambiguous identity stays indeterminate (None), which
    // conservatively skips cleanup; every destructive guard is unchanged.
    let (root, config) = ticket_root_config(tasks_dir, ticket_id)?;
    let (prefix, _) = ticket_id.rsplit_once('-')?;
    // Cleanup must not use the tolerant task parser: damaged files are indeterminate.
    let path = crate::storage::operations::StorageOperations::get_file_path_for_id(&root.join(prefix), ticket_id)?;
    let raw = fs::read_to_string(path).ok()?;
    let task = crate::utils::yaml::from_str::<crate::storage::task::Task>(&raw).ok()?;
    if !config.issue_states.values.iter().any(|status| status.eq_ignore_case(task.status.as_str())) {
        return None;
    }
    Some(effective_done_statuses(&config).contains(&crate::types::status_key(task.status.as_str())))
}

/// Whether a finished ticket's worktree can be removed safely: it must be a
/// worktree of this repository, on its own branch, merged into the main
/// checkout, and hold no untracked or modified files. Git-ignored files
/// (build output) only keep it when `allow_ignored` is false.
pub(crate) fn check_worktree_cleanup(
    repo_root: &std::path::Path,
    tasks_dir: &std::path::Path,
    path: &std::path::Path,
    branch: Option<&str>,
    allow_ignored: bool,
) -> LoTaRResult<()> {
    let (root, target) = check_worktree_clean(repo_root, path, allow_ignored)?;
    let branch = branch.ok_or_else(|| LoTaRError::ValidationError("Worktree branch is unknown".into()))?;
    let head = git_command(&target).args(["symbolic-ref", "--quiet", "HEAD"]).current_dir(&target).output().map_err(LoTaRError::IoError)?;
    if !head.status.success() || String::from_utf8_lossy(&head.stdout).trim() != format!("refs/heads/{branch}") {
        return Err(LoTaRError::ValidationError("Worktree branch changed or is unknown".into()));
    }
    if branch_landed(&root, tasks_dir, branch)? {
        Ok(())
    } else {
        Err(LoTaRError::ValidationError(format!("{branch} has commits that are not in the main checkout's current branch")))
    }
}

/// Whether an agent worktree can be removed safely: on its branch as
/// `check_worktree_cleanup` says, or detached from it (DEV-476) with its
/// commit's work in the main checkout.
pub fn check_agent_worktree_cleanup(
    repo_root: &std::path::Path,
    tasks_dir: &std::path::Path,
    worktree: &AgentWorktree,
    allow_ignored: bool,
) -> LoTaRResult<()> {
    if !worktree.detached {
        return check_worktree_cleanup(repo_root, tasks_dir, &worktree.path, Some(&worktree.branch), allow_ignored);
    }
    let (root, target) = check_worktree_clean(repo_root, &worktree.path, allow_ignored)?;
    let head = git_command(&target).args(["symbolic-ref", "--quiet", "HEAD"]).current_dir(&target).output().map_err(LoTaRError::IoError)?;
    let commit = rev_parse(&target, "HEAD").filter(|_| !head.status.success());
    let commit = commit.ok_or_else(|| LoTaRError::ValidationError("Worktree is no longer detached".into()))?;
    if commit_landed(&root, tasks_dir, &commit, &worktree.branch)? {
        Ok(())
    } else {
        Err(LoTaRError::ValidationError(format!("its commit {commit} has work that is not in the main checkout's current branch")))
    }
}

/// Why cleanup may remove a Done ticket's agent worktree or branch: its
/// work is in the main checkout, or main supersedes it (DEV-541).
pub enum Removal {
    Landed,
    /// A version of the ticket's work that differs from what landed, kept
    /// under `reference` before it goes.
    Superseded {
        reference: String,
        commit: String,
    },
}

impl Removal {
    /// Keep a superseded version's commit under `refs/archive/`.
    pub fn archive(&self, repo_root: &std::path::Path) -> LoTaRResult<()> {
        match self {
            Self::Landed => Ok(()),
            Self::Superseded { reference, commit } => run_git_command(repo_root, &["update-ref", reference, commit]),
        }
    }
}

/// How cleanup may remove an agent worktree of the ticket `ticket_id`, and
/// the processes to end before (`worktree_leftovers`); any other process that
/// uses it keeps it. The removal is as `check_agent_worktree_cleanup` allows, or as
/// a superseded version (`superseded_removal`) when it is clean and still on
/// its branch or detached commit.
pub fn check_done_worktree_cleanup(
    repo_root: &std::path::Path,
    tasks_dir: &std::path::Path,
    worktree: &AgentWorktree,
    ticket_id: &str,
    allow_ignored: bool,
) -> LoTaRResult<(Removal, Leftovers)> {
    let removal = done_worktree_removal(repo_root, tasks_dir, worktree, ticket_id, allow_ignored)?;
    Ok((removal, worktree_leftovers(repo_root, tasks_dir, &worktree.path, ticket_id)?))
}

pub(super) fn done_worktree_removal(
    repo_root: &std::path::Path,
    tasks_dir: &std::path::Path,
    worktree: &AgentWorktree,
    ticket_id: &str,
    allow_ignored: bool,
) -> LoTaRResult<Removal> {
    let unlanded = match check_agent_worktree_cleanup(repo_root, tasks_dir, worktree, allow_ignored) {
        Ok(()) => return Ok(Removal::Landed),
        Err(err) => err,
    };
    let (root, target) = check_worktree_clean(repo_root, &worktree.path, allow_ignored)?;
    let head = git_command(&target).args(["symbolic-ref", "--quiet", "HEAD"]).current_dir(&target).output().map_err(LoTaRError::IoError)?;
    let unchanged = if worktree.detached {
        !head.status.success()
    } else {
        head.status.success() && String::from_utf8_lossy(&head.stdout).trim() == format!("refs/heads/{}", worktree.branch)
    };
    let commit = rev_parse(&target, "HEAD").filter(|_| unchanged);
    let label = if worktree.detached { "detached" } else { worktree.branch.as_str() };
    commit.and_then(|commit| superseded_removal(&root, tasks_dir, &commit, ticket_id, label)).ok_or(unlanded)
}

/// How cleanup may delete `branch`, an agent branch no worktree has
/// checked out, with `done_ticket` naming its ticket when that is Done;
/// `None` keeps it.
pub fn branch_removal(repo_root: &std::path::Path, tasks_dir: &std::path::Path, branch: &str, done_ticket: Option<&str>) -> Option<Removal> {
    if branch_landed(repo_root, tasks_dir, branch).unwrap_or(false) {
        return Some(Removal::Landed);
    }
    superseded_removal(repo_root, tasks_dir, &rev_parse(repo_root, &format!("refs/heads/{branch}"))?, done_ticket?, branch)
}

/// Whether main supersedes `commit`, an earlier version of the Done
/// ticket's work that never landed as it is (the merge agent rebased or
/// reworked it): a commit of the checkout's current branch since they
/// forked names the ticket first in its subject, as the merge agent's
/// commits do, was committed later, and changes something outside the tasks
/// directory: one that holds only ticket files, such as the ticket's
/// uploads, lands no work (DEV-2339). Work committed since stays, as does
/// everything when git can't tell. It is archived as `refs/archive/<ticket>/<label>/<commit>`.
pub(super) fn superseded_removal(repo_root: &std::path::Path, tasks_dir: &std::path::Path, commit: &str, ticket_id: &str, label: &str) -> Option<Removal> {
    let committed: u64 = git_stdout(repo_root, &["log", "-1", "--format=%ct", commit]).ok()?.trim().parse().ok()?;
    let base = git_stdout(repo_root, &["merge-base", "HEAD", commit]).ok()?;
    let log = git_stdout(repo_root, &["log", "--format=%H %ct %s", &format!("{}..HEAD", base.trim())]).ok()?;
    let outside = landing::outside_tasks(tasks_dir);
    let lands_work = |landing: &str| {
        let parent = format!("{landing}^");
        let mut args = vec!["diff", "--name-only", "--no-renames", parent.as_str(), landing, "--", ":(top)"];
        args.extend(outside.as_deref());
        git_stdout(repo_root, &args).is_ok_and(|changed| !changed.is_empty())
    };
    let landed = log.lines().any(|line| {
        let mut parts = line.splitn(3, ' ');
        let (Some(landing), Some(time), Some(subject)) = (parts.next(), parts.next(), parts.next()) else {
            return false;
        };
        time.parse::<u64>().is_ok_and(|time| time > committed)
            && subject.split_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case(ticket_id))
            && lands_work(landing)
    });
    landed.then(|| Removal::Superseded { reference: format!("refs/archive/{ticket_id}/{label}/{commit}"), commit: commit.to_string() })
}

/// The repository root and the worktree, canonical, when the worktree is
/// another worktree of this repository without untracked or modified files.
pub(super) fn check_worktree_clean(
    repo_root: &std::path::Path,
    path: &std::path::Path,
    allow_ignored: bool,
) -> LoTaRResult<(std::path::PathBuf, std::path::PathBuf)> {
    let root = fs::canonicalize(repo_root).map_err(LoTaRError::IoError)?;
    let target = fs::canonicalize(path).map_err(LoTaRError::IoError)?;
    if target == root {
        return Err(LoTaRError::ValidationError("Refusing to remove the repository checkout".into()));
    }
    if verified_common_dir(&root).map_err(LoTaRError::IoError)? != verified_common_dir(&target).map_err(LoTaRError::IoError)? {
        return Err(LoTaRError::ValidationError("Worktree belongs to a different repository".into()));
    }
    let mut status_args = vec!["status", "--porcelain", "--untracked-files=all"];
    if !allow_ignored {
        status_args.push("--ignored");
    }
    let status = git_command(&target).args(&status_args).current_dir(&target).output().map_err(LoTaRError::IoError)?;
    if !status.status.success() {
        return Err(LoTaRError::ValidationError("git status failed in the worktree".into()));
    }
    if !status.stdout.is_empty() {
        let first = String::from_utf8_lossy(&status.stdout).lines().next().unwrap_or_default().to_string();
        return Err(LoTaRError::ValidationError(format!(
            "it has uncommitted or {} files (for example `{}`)",
            if allow_ignored { "untracked" } else { "untracked or ignored" },
            first.get(3..).unwrap_or(&first)
        )));
    }
    Ok((root, target))
}

/// Remove a worktree `check_worktree_cleanup` passed, and its branch when
/// `delete_branch` is set. The branch's commits are in the main checkout,
/// possibly rebased, which `git branch -d` would refuse. A failure is
/// logged: the worktree stays for a later cleanup.
pub(super) fn remove_worktree(repo_root: &std::path::Path, path: &std::path::Path, branch: Option<&str>, delete_branch: bool, config: &ResolvedConfig) {
    if let Err(err) = remove_worktree_dir(repo_root, path, config) {
        eprintln!("[lotar][warn] Could not remove the worktree {}: {err}", path.display());
        return;
    }
    if delete_branch
        && let Some(branch) = branch
        && let Err(err) = delete_landed_branch(repo_root, &config.agent().agent_worktree.branch_prefix, branch)
    {
        eprintln!("[lotar][warn] Could not delete the branch {branch}: {err}");
    }
}

/// The suffix of a worktree folder `remove_worktree_dir` renamed aside.
pub(super) const REMOVED_WORKTREE_SUFFIX: &str = ".lotar-removed";

/// Remove a linked worktree of the repository so that an interruption
/// can't leave it half removed (DEV-721). `git worktree remove` deletes the
/// files in place and git's entry last: a git killed with the agent's
/// command left a registered worktree with tracked files missing, which
/// every later cleanup refused as uncommitted. Here one rename moves the
/// folder aside, then git's entry goes, then the renamed folder; cut off,
/// that leaves a folder of trash, which the next removal next to it
/// deletes. A locked worktree stays, as with git.
/// Then it sweeps the build root as `config` sets it, whatever the removal
/// did (DEV-778).
pub fn remove_worktree_dir(repo_root: &std::path::Path, path: &std::path::Path, config: &ResolvedConfig) -> LoTaRResult<()> {
    let linked = fs::canonicalize(path).ok().and_then(|target| build_root_dir(repo_root, &target));
    let removed = remove_linked_worktree(repo_root, path, linked.as_deref());
    sweep_build_root(repo_root, config, linked.as_deref());
    removed
}

pub(super) fn remove_linked_worktree(repo_root: &std::path::Path, path: &std::path::Path, build: Option<&std::path::Path>) -> LoTaRResult<()> {
    let target = fs::canonicalize(path).map_err(LoTaRError::IoError)?;
    let common = verified_common_dir(repo_root).map_err(LoTaRError::IoError)?;
    let git_dir = git_stdout(&target, &["rev-parse", "--absolute-git-dir"])?;
    let git_dir = fs::canonicalize(git_dir.trim()).map_err(LoTaRError::IoError)?;
    if git_dir.parent() != Some(common.join("worktrees").as_path()) {
        return Err(LoTaRError::ValidationError("it is not a linked worktree of this repository".into()));
    }
    if git_dir.join("locked").exists() {
        return Err(LoTaRError::ValidationError("it is locked (`git worktree unlock`)".into()));
    }
    let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(LoTaRError::ValidationError("it has no parent folder".into()));
    };
    for entry in fs::read_dir(parent).map_err(LoTaRError::IoError)?.flatten() {
        let leftover = entry.file_name().to_string_lossy().into_owned();
        if leftover.starts_with('.') && leftover.ends_with(REMOVED_WORKTREE_SUFFIX) {
            let _ = remove_tree(&entry.path());
        }
    }
    let trash = parent.join(format!(".{}{REMOVED_WORKTREE_SUFFIX}", name.to_string_lossy()));
    fs::rename(&target, &trash).map_err(LoTaRError::IoError)?;
    if let Err(err) = remove_tree(&git_dir) {
        let _ = fs::rename(&trash, &target);
        return Err(LoTaRError::IoError(err));
    }
    remove_tree(&trash).map_err(|err| LoTaRError::ValidationError(format!("git no longer lists it; deleting {} failed: {err}", trash.display())))?;
    // Its build in agent.worktree.build_root (DEV-762).
    match build.map(remove_tree) {
        Some(Err(err)) => Err(LoTaRError::ValidationError(format!("the worktree is gone; deleting its build in the build root failed: {err}"))),
        _ => Ok(()),
    }
}

/// The git entry (`.git/worktrees/<id>`) of a linked worktree whose folder
/// is gone, as `remove_worktree_dir` cut off between its rename and the
/// entry's deletion leaves it (DEV-722). Git lists it as prunable and
/// refuses to delete its branch. `None` while the folder exists, the entry
/// is locked or not found.
pub fn missing_worktree_entry(repo_root: &std::path::Path, path: &std::path::Path) -> Option<std::path::PathBuf> {
    if fs::symlink_metadata(path).map_or_else(|err| err.kind() != std::io::ErrorKind::NotFound, |_| true) {
        return None;
    }
    let gitdir = path.join(".git");
    let common = verified_common_dir(repo_root).ok()?;
    fs::read_dir(common.join("worktrees"))
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|entry| fs::read_to_string(entry.join("gitdir")).is_ok_and(|listed| std::path::Path::new(listed.trim()) == gitdir))
        .filter(|entry| !entry.join("locked").exists())
}

/// Delete the git entry `missing_worktree_entry` finds for `path`, as
/// `git worktree prune` would, and the folder `remove_worktree_dir`
/// renamed it to (DEV-723); whether there was an entry. Then the build
/// root is swept, as after `remove_worktree_dir` (DEV-778).
pub fn prune_missing_worktree(repo_root: &std::path::Path, path: &std::path::Path, config: &ResolvedConfig) -> LoTaRResult<bool> {
    let Some(entry) = missing_worktree_entry(repo_root, path) else {
        return Ok(false);
    };
    remove_tree(&entry).map_err(LoTaRError::IoError)?;
    sweep_build_root(repo_root, config, None);
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        let trash = parent.join(format!(".{}{REMOVED_WORKTREE_SUFFIX}", name.to_string_lossy()));
        if let Err(err) = remove_tree(&trash)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(LoTaRError::ValidationError(format!("git no longer lists it; deleting {} failed: {err}", trash.display())));
        }
    }
    Ok(true)
}

/// A worktree of an agent ticket branch (DEV-476): it has the ticket
/// branch or a T3 Code thread branch created from it checked out, or was
/// detached from one when a later thread took over the branch.
#[derive(Debug, Clone)]
pub struct AgentWorktree {
    pub path: std::path::PathBuf,
    /// The branch it has checked out, or the one it was detached from.
    pub branch: String,
    pub detached: bool,
    /// The ticket branch (`agent/DEV-1`) `branch` belongs to.
    pub ticket_branch: String,
}

/// Which ticket branch each local branch belongs to (DEV-476). T3 Code
/// creates a thread's branch (`t3/<topic>`) from the ticket branch or from
/// an earlier thread's branch, which the branch reflogs record (`branch:
/// Created from agent/DEV-1`); renaming a branch keeps its reflog. Deleting
/// a branch deletes its reflog, so before cleanup deletes one, the ticket
/// of each branch traced through it is recorded in the branch's config
/// (`branch.<name>.lotarticket`), which git drops with the branch.
pub(super) struct BranchOwners {
    pub(super) prefix: String,
    /// The branch each branch was created from.
    pub(super) parents: HashMap<String, String>,
    /// The recorded ticket branches.
    pub(super) recorded: HashMap<String, String>,
}

impl BranchOwners {
    pub(super) fn load(repo_root: &std::path::Path, prefix: &str) -> Self {
        let git_lines = |args: &[&str]| {
            let output = git_command(repo_root).args(args).current_dir(repo_root).output();
            output.map(|output| String::from_utf8_lossy(&output.stdout).into_owned()).unwrap_or_default()
        };
        let mut parents = HashMap::new();
        for line in git_lines(&["log", "--walk-reflogs", "--format=%gD%x09%gs", "--branches"]).lines() {
            let Some((selector, subject)) = line.split_once('\t') else {
                continue;
            };
            if let (Some((branch, _)), Some(parent)) = (selector.rsplit_once("@{"), subject.strip_prefix("branch: Created from ")) {
                parents.insert(branch.to_string(), parent.trim().to_string());
            }
        }
        let recorded = git_lines(&["config", "--get-regexp", r"^branch\..*\.lotarticket$"])
            .lines()
            .filter_map(|line| {
                let (key, ticket) = line.split_once(' ')?;
                let branch = key.strip_prefix("branch.")?.strip_suffix(".lotarticket")?;
                Some((branch.to_string(), ticket.trim().to_string()))
            })
            .collect();
        Self { prefix: build_worktree_branch(prefix, ""), parents, recorded }
    }

    /// The ticket branch `branch` belongs to: itself when it has the agent
    /// branch prefix, the recorded one, or the first ticket branch it was
    /// created from; with the branches traced to get there, `branch` first.
    pub(super) fn trace(&self, branch: &str) -> Option<(String, Vec<String>)> {
        let mut current = branch;
        let mut traced = Vec::new();
        for _ in 0..=self.parents.len() {
            if current.starts_with(&self.prefix) {
                return Some((current.to_string(), traced));
            }
            traced.push(current.to_string());
            if let Some(ticket) = self.recorded.get(current) {
                return Some((ticket.clone(), traced));
            }
            current = self.parents.get(current)?;
        }
        None
    }

    pub(super) fn ticket_branch_of(&self, branch: &str) -> Option<String> {
        self.trace(branch).map(|(ticket, _)| ticket)
    }
}

/// The branch a detached worktree was on: the newest `checkout: moving
/// from <branch> to` entry of its HEAD reflog.
pub(super) fn detached_from(worktree: &std::path::Path) -> Option<String> {
    let output = git_command(worktree).args(["log", "--walk-reflogs", "--format=%gs", "HEAD"]).current_dir(worktree).output().ok()?;
    let log = String::from_utf8_lossy(&output.stdout);
    let (branch, _) = log.lines().find_map(|line| line.strip_prefix("checkout: moving from "))?.split_once(" to ")?;
    Some(branch.to_string())
}

/// Where the ticket branch of a detached worktree is recorded once the
/// branch it was detached from is deleted: a file in the worktree's own
/// git directory, which git removes with the worktree.
pub(super) fn detached_ticket_record(worktree: &std::path::Path) -> Option<std::path::PathBuf> {
    let output = git_command(worktree).args(["rev-parse", "--absolute-git-dir"]).current_dir(worktree).output().ok()?;
    output.status.success().then(|| std::path::PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()).join("lotar-ticket-branch"))
}

/// Every worktree git lists for the repository, the main checkout and
/// prunable ones included.
pub(super) fn worktree_paths(repo_root: &std::path::Path) -> LoTaRResult<Vec<std::path::PathBuf>> {
    let output = git_command(repo_root).args(["worktree", "list", "--porcelain"]).current_dir(repo_root).output().map_err(LoTaRError::IoError)?;
    if !output.status.success() {
        return Err(LoTaRError::ValidationError(format!("git worktree list failed: {}", String::from_utf8_lossy(&output.stderr).trim())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).lines().filter_map(|line| line.strip_prefix("worktree ")).map(std::path::PathBuf::from).collect())
}

/// The repository's worktrees other than the main checkout, each with the
/// branch it has checked out, or `None` when detached.
pub(super) fn linked_worktrees(repo_root: &std::path::Path) -> LoTaRResult<Vec<(std::path::PathBuf, Option<String>)>> {
    let output = git_command(repo_root).args(["worktree", "list", "--porcelain"]).current_dir(repo_root).output().map_err(LoTaRError::IoError)?;
    if !output.status.success() {
        return Err(LoTaRError::ValidationError(format!("git worktree list failed: {}", String::from_utf8_lossy(&output.stderr).trim())));
    }
    let mut worktrees = Vec::new();
    for block in String::from_utf8_lossy(&output.stdout).split("\n\n").skip(1) {
        let mut lines = block.lines();
        let Some(path) = lines.next().and_then(|line| line.strip_prefix("worktree ")) else {
            continue;
        };
        let mut branch = None;
        let mut detached = false;
        for line in lines {
            branch = branch.or_else(|| line.strip_prefix("branch refs/heads/").map(str::to_string));
            detached |= line == "detached";
        }
        if branch.is_some() || detached {
            worktrees.push((std::path::PathBuf::from(path), branch));
        }
    }
    Ok(worktrees)
}

/// The worktrees of agent ticket branches (`prefix` names them), detached
/// ones included.
pub fn agent_worktrees(repo_root: &std::path::Path, prefix: &str) -> LoTaRResult<Vec<AgentWorktree>> {
    let owners = BranchOwners::load(repo_root, prefix);
    Ok(linked_worktrees(repo_root)?
        .into_iter()
        .filter_map(|(path, branch)| {
            let detached = branch.is_none();
            let branch = branch.or_else(|| detached_from(&path))?;
            let recorded = detached.then(|| detached_ticket_record(&path)).flatten().and_then(|record| fs::read_to_string(record).ok());
            let ticket_branch = recorded.map(|ticket| ticket.trim().to_string()).or_else(|| owners.ticket_branch_of(&branch))?;
            Some(AgentWorktree { path, branch, detached, ticket_branch })
        })
        .collect())
}

/// The agent branches no worktree has checked out, as (ticket branch,
/// branch): ticket branches and the T3 Code thread branches created from
/// them (DEV-476). With `ticket_branch`, only that ticket's.
pub fn idle_agent_branches(repo_root: &std::path::Path, prefix: &str, ticket_branch: Option<&str>) -> Vec<(String, String)> {
    let Ok(worktrees) = linked_worktrees(repo_root) else {
        return Vec::new();
    };
    let Ok(output) = git_command(repo_root).args(["for-each-ref", "--format=%(refname:short)", "refs/heads/"]).current_dir(repo_root).output() else {
        return Vec::new();
    };
    let main = git_command(repo_root).args(["symbolic-ref", "--quiet", "--short", "HEAD"]).current_dir(repo_root).output().ok();
    let main = main.map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string());
    let owners = BranchOwners::load(repo_root, prefix);
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|branch| main.as_deref() != Some(*branch) && !worktrees.iter().any(|(_, checked_out)| checked_out.as_deref() == Some(*branch)))
        .filter_map(|branch| Some((owners.ticket_branch_of(branch)?, branch.to_string())))
        .filter(|(ticket, _)| ticket_branch.is_none_or(|wanted| wanted == ticket))
        .collect()
}

/// Delete a branch whose work is in the main checkout, possibly rebased,
/// which `git branch -d` would refuse, and its landing records. The
/// branches and detached worktrees traced to their ticket through it get
/// their ticket branch recorded first, so a later cleanup still finds them
/// (`BranchOwners`).
pub fn delete_landed_branch(repo_root: &std::path::Path, prefix: &str, branch: &str) -> LoTaRResult<()> {
    let owners = BranchOwners::load(repo_root, prefix);
    let through = |traced: &str| owners.trace(traced).filter(|(_, path)| path.iter().any(|step| step == branch)).map(|(ticket, _)| ticket);
    for (other, ticket) in owners.parents.keys().filter(|other| *other != branch).filter_map(|other| Some((other, through(other)?))) {
        run_git_command(repo_root, &["config", &format!("branch.{other}.lotarticket"), &ticket])?;
    }
    for (path, _) in linked_worktrees(repo_root)?.into_iter().filter(|(_, checked_out)| checked_out.is_none()) {
        if let (Some(record), Some(ticket)) = (detached_ticket_record(&path), detached_from(&path).and_then(|from| through(&from)))
            && !record.exists()
        {
            fs::write(record, ticket).map_err(LoTaRError::IoError)?;
        }
    }
    run_git_command(repo_root, &["branch", "-D", branch])?;
    forget_landings(repo_root, branch);
    Ok(())
}

/// A ticket that reached Done loses its agent worktrees (DEV-343), whoever
/// set Done: an earlier phase ends with the ticket handed on, and the
/// merge job runs in a worktree of its own, so cleanup at the end of a job
/// alone leaves the ticket branch's worktree behind. That includes the
/// worktrees of its T3 Code thread branches and those detached when a
/// later thread took over the branch, and the branches themselves
/// (DEV-476). Versions main supersedes go too, archived (DEV-541); any
/// other work missing from main, uncommitted changes or a process running
/// in a worktree keep it, except a server an agent left running from the
/// worktree's own build, which ends first (DEV-2229). Waits while a job runs for the ticket; its end
/// calls this again.
pub(crate) fn cleanup_done_ticket_worktree(tasks_dir: &std::path::Path, ticket_id: &str) {
    if ticket_done_state(tasks_dir, ticket_id) == Some(true) {
        cleanup_ticket_worktrees(tasks_dir, ticket_id, true);
    }
}

/// Whether a merge job recorded the commit `worktree` holds as landed
/// (`record_landing`): later commits on its branch have no record.
fn worktree_landing_recorded(repo_root: &std::path::Path, worktree: &AgentWorktree) -> bool {
    rev_parse(&worktree.path, "HEAD").is_some_and(|commit| landing_recorded(repo_root, &worktree.branch, &commit))
}

/// Whether someone may still go on in the worktree of an open ticket whose
/// work landed: a person whose answer the ticket waits for
/// (`issue.waiting_states`) may give it in the job's thread, a queued job may
/// continue a paused one there, and a T3 Code thread may run a turn or wait.
fn open_ticket_needs_worktree(tasks_dir: &std::path::Path, ticket_id: &str, config: &ResolvedConfig) -> bool {
    let Some((status, _)) = ticket_state(tasks_dir, ticket_id) else {
        return true;
    };
    config.waiting_states().iter().any(|waiting| waiting.eq_ignore_case(&status))
        || ticket_has_queued_job(tasks_dir, ticket_id)
        || thread_hold(tasks_dir, ticket_id).is_some()
}

/// Whether a job for the ticket waits in the queue or in another process; an
/// unreadable queue may hold one.
pub(super) fn ticket_has_queued_job(tasks_dir: &std::path::Path, ticket_id: &str) -> bool {
    let same = |other: &str| crate::storage::identity::aliases_match(other, ticket_id);
    AgentQueueService::list_pending(tasks_dir).map_or(true, |entries| entries.iter().any(|entry| same(&entry.ticket_id)))
        || crate::services::agent_active_jobs::queued_elsewhere(tasks_dir).iter().any(|job| same(&job.ticket_id))
}

/// Remove the ticket's worktrees that pass the checks, and its branches when
/// it is `done`. An open ticket loses only worktrees with a recorded landing
/// that nobody goes on in (DEV-1712), and keeps its branches.
fn cleanup_ticket_worktrees(tasks_dir: &std::path::Path, ticket_id: &str, done: bool) {
    let Some((prefix, _)) = ticket_id.rsplit_once('-') else {
        return;
    };
    let Ok(config) = crate::config::resolution::config_for_project(tasks_dir, Some(prefix)) else {
        return;
    };
    if !config.agent().agent_worktree.cleanup_on_done {
        return;
    }
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return;
    };
    let branch_prefix = &config.agent().agent_worktree.branch_prefix;
    let branch = build_worktree_branch(branch_prefix, &sanitize_worktree_token(ticket_id));
    let Ok(worktrees) = agent_worktrees(&repo_root, branch_prefix) else {
        return;
    };
    // The claim keeps a job from starting in the worktree meanwhile.
    let Ok(registry) = JOB_REGISTRY.lock() else {
        return;
    };
    let (registry, _claim) = CleanupClaim::take(registry, ticket_id);
    let busy = registry.active_by_ticket.contains_key(ticket_id) || crate::services::agent_active_jobs::for_ticket_elsewhere(tasks_dir, ticket_id).is_some();
    drop(registry);
    // The state is read again under the claim: a job may have ended meanwhile.
    if busy || ticket_done_state(tasks_dir, ticket_id) != Some(done) || (!done && open_ticket_needs_worktree(tasks_dir, ticket_id, &config)) {
        return;
    }
    let delete_branches = done && config.agent().agent_worktree.cleanup_delete_branches;
    for worktree in worktrees.iter().filter(|worktree| worktree.ticket_branch == branch) {
        if !done && !worktree_landing_recorded(&repo_root, worktree) {
            continue;
        }
        // Its branch then goes with the idle branches below.
        if prune_missing_worktree(&repo_root, &worktree.path, &config).unwrap_or(false) {
            continue;
        }
        let Ok((removal, leftovers)) =
            check_done_worktree_cleanup(&repo_root, tasks_dir, worktree, ticket_id, config.agent().agent_worktree.cleanup_ignored_files)
        else {
            continue;
        };
        // A superseded branch kept without its worktree still holds its commit.
        let keeps_commit = !worktree.detached && !delete_branches;
        if (keeps_commit || removal.archive(&repo_root).is_ok()) && leftovers.end().is_ok() {
            remove_worktree(&repo_root, &worktree.path, (!worktree.detached).then_some(worktree.branch.as_str()), delete_branches, &config);
        }
    }
    if delete_branches {
        for (_, idle) in idle_agent_branches(&repo_root, branch_prefix, Some(&branch)) {
            if branch_removal(&repo_root, tasks_dir, &idle, Some(ticket_id)).is_some_and(|removal| removal.archive(&repo_root).is_ok()) {
                let _ = delete_landed_branch(&repo_root, branch_prefix, &idle);
            }
        }
    }
}

/// A job ended: retry `cleanup_done_ticket_worktree` for every Done ticket
/// that still has an agent worktree (DEV-574). A T3 Code thread's process
/// often still runs in a worktree when its ticket goes Done, which keeps
/// the worktree and its build output; nothing else would retry it.
/// An open ticket whose work a merge job landed loses its worktree here too
/// (DEV-1712): it may wait days for a deploy.
pub(super) fn cleanup_done_worktrees(tasks_dir: &std::path::Path, config: &ResolvedConfig) {
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return;
    };
    let prefix = &config.agent().agent_worktree.branch_prefix;
    let Ok(worktrees) = agent_worktrees(&repo_root, prefix) else {
        return;
    };
    let mut tickets: std::collections::BTreeMap<_, Vec<_>> = std::collections::BTreeMap::new();
    for worktree in &worktrees {
        let ticket_id = worktree.ticket_branch.strip_prefix(prefix.as_str()).unwrap_or(&worktree.ticket_branch).trim_start_matches('/');
        tickets.entry(ticket_id).or_default().push(worktree);
    }
    for (ticket_id, worktrees) in tickets {
        match ticket_done_state(tasks_dir, ticket_id) {
            Some(false) if !worktrees.iter().any(|worktree| worktree_landing_recorded(&repo_root, worktree)) => {}
            Some(done) => cleanup_ticket_worktrees(tasks_dir, ticket_id, done),
            None => {}
        }
    }
}

pub(super) enum JobOutcome {
    Success,
    Failure,
    Cancelled,
}

#[expect(clippy::needless_pass_by_value, reason = "the caller hands this value over and does not use it afterwards")]
pub(super) fn maybe_cleanup_worktree(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig, outcome: JobOutcome) {
    let should_cleanup = match outcome {
        JobOutcome::Success => config.agent().agent_worktree.cleanup_on_done,
        JobOutcome::Failure => config.agent().agent_worktree.cleanup_on_failure,
        JobOutcome::Cancelled => config.agent().agent_worktree.cleanup_on_cancel,
    };
    if !should_cleanup || ticket_done_state(tasks_dir, ticket_id) != Some(true) {
        return;
    }
    let Some(target) = resolve_job_worktree(job_id).filter(|target| target.path.exists()) else {
        cleanup_done_ticket_worktree(tasks_dir, ticket_id);
        return;
    };
    let repo_root = match resolve_repo_root(tasks_dir) {
        Some(root) => root,
        None => return,
    };
    // Do not race a follow-up phase that now owns this ticket's worktree.
    let Ok(registry) = JOB_REGISTRY.lock() else {
        return;
    };
    let (registry, claim) = CleanupClaim::take(registry, ticket_id);
    let taken_over = registry.active_by_ticket.get(ticket_id).is_some_and(|id| id != job_id);
    drop(registry);
    if taken_over {
        return;
    }
    let allow_ignored = config.agent().agent_worktree.cleanup_ignored_files;
    let ready = check_worktree_cleanup(&repo_root, tasks_dir, &target.path, target.branch.as_deref(), allow_ignored)
        .and_then(|()| worktree_leftovers(&repo_root, tasks_dir, &target.path, ticket_id)?.end());
    if let Err(err) = ready {
        let reason = match err {
            LoTaRError::ValidationError(reason) => reason,
            other => other.to_string(),
        };
        let note = format!("Kept the worktree {}: {reason}. Remove it with `lotar agent worktree cleanup` once it is safe.", target.path.display());
        if let Ok(mut registry) = JOB_REGISTRY.lock()
            && let Some(state) = registry.jobs.get_mut(job_id)
        {
            record_and_emit(state, "agent_job_progress", Some(note));
        }
    } else {
        remove_worktree(&repo_root, &target.path, target.branch.as_deref(), config.agent().agent_worktree.cleanup_delete_branches, config);
    }
    drop(claim);
    flush_event_log();
    cleanup_done_ticket_worktree(tasks_dir, ticket_id);
}

/// A job ended: delete `agent.worktree.cleanup_paths` (build output such as
/// `target`) from its worktree, which stays (DEV-364). Finished worktrees
/// otherwise keep gigabytes each until cleanup removes them, and a job that
/// ends with its ticket open keeps its worktree on purpose. Skipped while
/// another job runs for the ticket, as it shares the worktree. Only paths
/// git ignores and tracks nothing under are deleted.
pub(super) fn remove_build_output(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig) {
    let paths = &config.agent().agent_worktree.cleanup_paths;
    if paths.is_empty() {
        return;
    }
    let Some(target) = resolve_job_worktree(job_id).filter(|target| target.path.exists()) else {
        return;
    };
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return;
    };
    let (Ok(root), Ok(worktree)) = (fs::canonicalize(&repo_root), fs::canonicalize(&target.path)) else {
        return;
    };
    if worktree == root || verified_common_dir(&root).ok().is_none_or(|common| verified_common_dir(&worktree).ok() != Some(common)) {
        return;
    }
    let Some(git_dir) = git_command(&worktree)
        .args(["rev-parse", "--absolute-git-dir"])
        .current_dir(&worktree)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| std::path::PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()))
    else {
        return;
    };
    // The claim keeps a job from starting in the worktree while its build
    // output moves out; the slow delete runs after the release.
    let Ok(registry) = JOB_REGISTRY.lock() else {
        return;
    };
    let (registry, claim) = CleanupClaim::take(registry, ticket_id);
    let busy = registry.active_by_ticket.get(ticket_id).is_some_and(|id| id != job_id)
        || crate::services::agent_active_jobs::for_ticket_elsewhere(tasks_dir, ticket_id).is_some();
    drop(registry);
    if busy {
        return;
    }
    let mut moved = Vec::new();
    let mut removed = Vec::new();
    let build_dir = build_root_dir(&root, &worktree);
    for (index, path) in paths.iter().enumerate() {
        // `target` linked to the build root (DEV-762): its folder empties, the link stays.
        if let Some(dir) = build_dir.as_ref().filter(|_| std::path::Path::new(path) == std::path::Path::new("target")) {
            let parked_prefix = format!(".{}{PARKED_BUILD_MARKER}", dir.file_name().unwrap_or_default().to_string_lossy());
            // Parked by an earlier cleanup cut off before its delete (DEV-778).
            let leftovers = dir.parent().and_then(|parent| fs::read_dir(parent).ok()).into_iter().flatten().flatten();
            moved.extend(leftovers.filter(|entry| entry.file_name().to_string_lossy().starts_with(&parked_prefix)).map(|entry| entry.path()));
            let parked = dir.with_file_name(format!("{parked_prefix}{job_id}"));
            if fs::rename(dir, &parked).is_ok() {
                moved.push(parked);
                removed.push(path.as_str());
            }
            let _ = fs::create_dir_all(dir);
            continue;
        }
        if crate::config::types::validate_cleanup_path(path).is_err() || !build_output_removable(&worktree, path) {
            continue;
        }
        let full = worktree.join(path);
        // Moved into the worktree's git dir: same file system, invisible to
        // git and to a job that starts next.
        let parked = git_dir.join(format!("lotar-cleanup-{job_id}-{index}"));
        if fs::rename(&full, &parked).is_ok() {
            moved.push(parked);
            removed.push(path.as_str());
        } else if remove_path(&full).is_ok() {
            removed.push(path.as_str());
        }
    }
    drop(claim);
    if !removed.is_empty()
        && let Ok(mut registry) = JOB_REGISTRY.lock()
        && let Some(state) = registry.jobs.get_mut(job_id)
    {
        let list = removed.iter().map(|path| format!("`{path}`")).collect::<Vec<_>>().join(", ");
        record_and_emit(state, "agent_job_progress", Some(format!("Deleted build output {list} from the worktree {}.", target.path.display())));
    }
    flush_event_log();
    for parked in moved {
        let _ = remove_path(&parked);
    }
}

/// What [`run_waiting_command`] did in one worktree, or why it ran nothing.
pub(crate) struct WaitingRunNote {
    pub failed: bool,
    pub message: String,
}

/// A ticket left waiting (in a status `issue.waiting_states` or
/// `issue.blocked_states` lists, DEV-1482) by a job's end or by its
/// held-back start loses its build output: LoTaR runs
/// `agent.worktree.waiting_run` in each of the ticket's worktrees (DEV-712).
/// Waits that a rule or LoTaR sets fire no `updated` rule, and a rule's own
/// `worktree run` skips while the job is still registered. `job_id` is the
/// job that ends, which doesn't count as running. Runs nothing while another
/// job works for the ticket or a T3 Code thread on it runs a turn; a thread
/// that waits for an answer is idle. A repository's command runs only in a
/// trusted workspace. Nothing else changes when the command fails.
pub(crate) fn run_waiting_command(ticket_id: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig, job_id: Option<&str>) -> Vec<WaitingRunNote> {
    let Some((program, args)) = config.agent().agent_worktree.waiting_run.split_first() else {
        return Vec::new();
    };
    let Ok(task) = TaskService::get(&Storage::new(tasks_dir), ticket_id, None) else {
        return Vec::new();
    };
    let waiting = config.waiting_states().iter().chain(config.blocked_states()).find(|status| status.eq_ignore_case(task.status.as_str()));
    let Some(waiting) = waiting else {
        return Vec::new();
    };
    let command_line = config.agent().agent_worktree.waiting_run.join(" ");
    let note = |failed: bool, message: String| vec![WaitingRunNote { failed, message }];
    // Only a command from the repository needs trust: one the user's own
    // layers (home, env, CLI) set always runs (DEV-715). A project's command
    // wins over the home one, so it needs trust again.
    let own = crate::config::resolution::own_layers_config().agent().agent_worktree.waiting_run == config.agent().agent_worktree.waiting_run;
    if !own && !crate::trust::TrustService::allows_commands(tasks_dir) {
        return note(true, crate::trust::TrustService::untrusted_message(tasks_dir, &format!("agent.worktree.waiting_run (`{command_line}`)")));
    }
    let prefix = &config.agent().agent_worktree.branch_prefix;
    let worktrees: Vec<_> = resolve_repo_root(tasks_dir)
        .and_then(|root| agent_worktrees(&root, prefix).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|wt| {
            let ticket = wt.ticket_branch.strip_prefix(prefix.as_str()).unwrap_or(&wt.ticket_branch).trim_start_matches('/');
            crate::storage::identity::aliases_match(ticket, ticket_id)
        })
        .collect();
    if worktrees.is_empty() {
        return Vec::new();
    }
    // The claim keeps a job for the ticket from starting while the command runs.
    let Ok(registry) = JOB_REGISTRY.lock() else {
        return Vec::new();
    };
    let (registry, claim) = CleanupClaim::take(registry, ticket_id);
    let busy = registry.active_by_ticket.get(ticket_id).is_some_and(|id| Some(id.as_str()) != job_id)
        || crate::services::agent_active_jobs::for_ticket_elsewhere(tasks_dir, ticket_id).is_some();
    drop(registry);
    let skipped = if busy {
        Some(format!("a job runs for {ticket_id}"))
    } else {
        thread_hold(tasks_dir, ticket_id).filter(|hold| !hold.waiting).map(|hold| hold.describe())
    };
    if let Some(reason) = skipped {
        return note(false, format!("{ticket_id} waits ({waiting}), but agent.worktree.waiting_run (`{command_line}`) ran nothing: {reason}."));
    }
    crate::storage::safety::check_no_storage_lock("agent.worktree.waiting_run");
    let notes = worktrees
        .iter()
        .map(|wt| {
            let mut command = Command::new(program);
            command.args(args).current_dir(&wt.path).stdin(Stdio::null());
            clear_repository_env(&mut command);
            let place = wt.path.display();
            let build_dir = resolve_repo_root(tasks_dir).and_then(|root| build_root_dir(&root, &wt.path));
            let output = crate::utils::spawn::output(&mut command);
            if let Some(dir) = build_dir {
                let _ = relink_build_root_dir(&wt.path, &dir);
            }
            match output {
                Ok(output) if output.status.success() => {
                    WaitingRunNote { failed: false, message: format!("{ticket_id} waits ({waiting}): ran `{command_line}` in {place}.") }
                }
                Ok(output) => {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let last = stderr.lines().rev().find(|line| !line.trim().is_empty()).map(|line| format!(": {}", line.trim())).unwrap_or_default();
                    WaitingRunNote {
                        failed: true,
                        message: format!("agent.worktree.waiting_run (`{command_line}`) failed in {place} ({}){last}", output.status),
                    }
                }
                Err(err) => WaitingRunNote {
                    failed: true,
                    message: format!("agent.worktree.waiting_run (`{command_line}`) could not start in {place}: {}", start_failure(program, &wt.path, &err)),
                },
            }
        })
        .collect();
    drop(claim);
    notes
}

/// Why `program` could not start in `dir`. A missing folder and a program
/// that isn't on PATH fail alike, with "No such file or directory" (DEV-730).
pub(super) fn start_failure(program: &str, dir: &std::path::Path, err: &std::io::Error) -> String {
    if err.kind() != std::io::ErrorKind::NotFound {
        return err.to_string();
    }
    if !dir.is_dir() {
        return "the folder is gone".to_string();
    }
    if program.contains('/') {
        return format!("`{program}` doesn't exist");
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    format!("`{program}` is not on this lotar's PATH ({})", path.to_string_lossy())
}

/// The job's [`run_waiting_command`] notes go to its log.
pub(super) fn run_waiting_command_for_job(job_id: &str, ticket_id: &str, tasks_dir: &std::path::Path, config: &ResolvedConfig) {
    let notes = run_waiting_command(ticket_id, tasks_dir, config, Some(job_id));
    if notes.is_empty() {
        return;
    }
    update_job(job_id, |state| {
        for note in &notes {
            record_and_emit(state, "agent_job_progress", Some(note.message.clone()));
        }
    });
    flush_event_log();
}

/// Whether `path` in the worktree exists, is not a symlink, is ignored by
/// git and holds no tracked files.
pub(super) fn build_output_removable(worktree: &std::path::Path, path: &str) -> bool {
    let Ok(metadata) = fs::symlink_metadata(worktree.join(path)) else {
        return false;
    };
    if metadata.file_type().is_symlink() {
        return false;
    }
    let git = |args: &[&str]| git_command(worktree).args(args).current_dir(worktree).output().ok();
    let ignored = git(&["check-ignore", "--quiet", "--", path]).is_some_and(|output| output.status.success());
    ignored && git(&["ls-files", "--", path]).is_some_and(|output| output.status.success() && output.stdout.is_empty())
}

pub(super) fn remove_path(path: &std::path::Path) -> std::io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() { remove_tree(path) } else { fs::remove_file(path) }
}
