//! lotar's own merge (DEV-605). A merge job of a repository with
//! `agent.merge` rebases the ticket's branch onto the main checkout's
//! branch, runs the repository's checks, fast-forwards, pushes and reruns a
//! finding's check, the steps the merge agent's prompt names, before any
//! agent starts. Only what needs judgment starts the merge agent: a
//! conflict, a check that fails twice, others' unfinished unpushed commits
//! nobody works on, a refused push.
//! A rebase or an amend that signing or a full disk fails starts none: an
//! agent couldn't commit either, so the queue pauses and the merge runs again
//! after it (DEV-2226).
//! A round's checks run under the machine's check lock (DEV-784); a hand-off
//! frees it, also one from the checks, so the next merge's checks run while
//! the merge agent reads and edits; the agent takes it again for each check
//! it reruns (DEV-1077). With
//! `agent.merge.ci` the checks it covers run on GitHub Actions instead, from
//! a temporary `merge/<ticket>` branch, and take no share of the lock
//! (DEV-1079). Merges that wait while one checks on this machine share its
//! run (DEV-2243, [`group`]). A check that fails because the network is down
//! or the machine overloaded waits and runs again ([`rerun`]).

mod group;
mod load;
mod named;
mod network;
mod rerun;

pub(super) use group::checked_in_group;

use self::load::{Loads, PeakLoad};
use self::rerun::{FailedRun, Failures};
use super::check_watch::{Limits, Watch};
use super::{
    JOB_REGISTRY, check_sandbox, finish_checkout, git_command, guard_files, landing, linked_worktrees, merged_landed, prepare_worktree, record_and_emit,
    resolve_repo_root, rev_parse, should_stop_job, update_job,
};
use crate::config::AgentConfigExt;
use crate::config::types::{AgentCheckSandbox, AgentMergeCiConfig, AgentMergeConfig, ResolvedConfig};
use crate::errors::AgentResult;
use crate::services::agent_active_jobs::{self, MergeCiPush};
use crate::services::agent_log_service::{AgentLogService, OutputOf};
use crate::services::agent_queue_service::AgentQueueService;
use crate::services::check_gate::{CheckHold, ForJob};
use crate::services::process_runner::BoundedTail;
use crate::services::text::without_colour_codes;
use crate::storage::identity::TaskId;
use crate::task_hooks::agent_job_states;
use crate::trust::{TrustService, TrustState};
use crate::types::{CommentReport, ReportCheck, ReportCommit, TaskComment};
use crate::utils::git::GitError;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Rounds of rebase and checks when main moves on meanwhile.
const MAX_ROUNDS: usize = 3;
/// Rounds in all, counting those that land a run passed on CI after a
/// clean rebase: such a round runs no checks, so it doesn't count toward
/// `MAX_ROUNDS` (DEV-1079).
const MAX_CI_ROUNDS: usize = 10;
/// Lines of a failed command's output that a hand-off quotes.
const OUTPUT_TAIL_LINES: usize = 30;
/// Bytes of a command's output kept for its tail.
const OUTPUT_TAIL_BYTES: usize = 16 * 1024;
/// Files whose change makes the worktree's dependencies stale (lotar DEV-556).
const LOCKFILES: &[&str] = &["package-lock.json", "pnpm-lock.yaml", "yarn.lock"];
/// The prefix of the temporary branch a CI run checks (DEV-1079).
const CI_BRANCH_PREFIX: &str = "merge/";
/// How long deleting that branch may take; it runs also after a cancel (DEV-1098).
const CI_DELETE_LIMIT: Duration = Duration::from_secs(30);
/// How long the merge waits for another git process to release the main
/// checkout's `index.lock` (DEV-1754).
const INDEX_LOCK_LIMIT: Duration = Duration::from_mins(1);
/// How long a wait for `index.lock` pauses before it looks again.
const INDEX_LOCK_POLL: Duration = Duration::from_millis(250);
/// How long the merge waits for merges in other lotar processes to push the
/// commits they landed before it (DEV-1792).
const OTHERS_PUSH_LIMIT: Duration = Duration::from_mins(10);
/// How long that wait pauses before it looks again.
const OTHERS_PUSH_POLL: Duration = Duration::from_secs(1);
/// How long after its last job a ticket may still get its next one: the end
/// rules run and assign the next agent meanwhile (DEV-2285).
const NEXT_JOB_LIMIT: Duration = Duration::from_mins(2);
/// How long asking the remote for the pushed branch may take.
const REMOTE_LIMIT: Duration = Duration::from_mins(1);
/// How often a running push is looked at for a wait for the check lock.
const PUSH_WAIT_POLL: Duration = Duration::from_millis(500);
/// How long the CI wait gives Actions to start the push's run.
const CI_START_LIMIT: Duration = Duration::from_mins(5);
/// How long a merge that looks again for its earlier run asks a GitHub that
/// doesn't answer, when `CI_START_LIMIT` is over already (DEV-2224).
const CI_FIND_AGAIN_LIMIT: Duration = Duration::from_mins(1);
/// How often the CI wait asks GitHub about the run: first after
/// `CI_FIRST_POLL`, twice as long each time up to `CI_POLL`.
const CI_POLL: Duration = Duration::from_secs(30);
const CI_FIRST_POLL: Duration = Duration::from_secs(5);
/// Minutes the CI wait waits for a run by default (`timeout_minutes`).
const CI_DEFAULT_TIMEOUT_MINUTES: u64 = 120;
/// Failed requests in a row after which the merge gives up on GitHub.
const CI_MAX_ERRORS: usize = 10;
/// What the merge asks about a failed run's jobs: a run's full answer lists
/// every step and can outgrow `OUTPUT_TAIL_BYTES`.
const CI_JOBS_FILTER: &str = "[.jobs[] | {databaseId, name, conclusion, steps: (.steps | length)}]";
/// GitHub's note on a job it found no runner for.
const CI_NO_RUNNER_NOTE: &str = "not acquired by Runner";
/// GitHub's note on a job it refused to start, such as over the account's
/// payments or spending limit (DEV-2219).
const CI_NOT_STARTED_NOTE: &str = "The job was not started because";
/// Lines of a failed run's log (`gh run view --log-failed`) a hand-off quotes.
const CI_LOG_LINES: usize = 60;

/// How lotar's merge ended.
pub(super) enum Outcome {
    /// Landed, or nothing to merge: the job completes.
    Completed(Summary),
    /// A step needs judgment: the merge agent takes over, without the check
    /// lock: it takes it for each check it reruns (DEV-1077).
    HandOff(Summary),
    /// Signing or a full disk stopped it, as this says: the queue pauses.
    Paused(String),
    /// The job was cancelled.
    Cancelled,
}

/// The outcome comment: its text and report.
pub(super) struct Summary {
    pub text: String,
    pub report: CommentReport,
    /// How the merge agent reruns the checks on CI (`agent.merge.ci`).
    pub ci_note: Option<String>,
}

/// Why the merge stopped before its end.
#[derive(Debug)]
pub(super) enum Stop {
    Nothing(String),
    HandOff(String),
    /// Signing or a full disk failed a commit.
    Pause(String),
    /// Main moved while a check waited to run again: rebase and check again.
    Rebase(String),
    Cancelled,
}

fn hand_off(why: impl std::fmt::Display) -> Stop {
    Stop::HandOff(why.to_string())
}

/// `why` with its full stop; none after a closing code fence, which only
/// closes the quote on a line of its own (DEV-1872).
fn sentence(why: &str) -> String {
    if why.ends_with("```") { why.to_string() } else { format!("{why}.") }
}

/// Merge `ticket_id`'s branch as the merge agent would, for a merge job of
/// a repository with `agent.merge`.
pub(super) fn run(job_id: &str, tasks_dir: &Path, ticket_id: &str, config: &ResolvedConfig, settings: &AgentMergeConfig) -> Outcome {
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return Outcome::HandOff(Summary {
            text: "lotar's merge needs the merge agent: no git repository found.".to_string(),
            report: CommentReport::default(),
            ci_note: None,
        });
    };
    let mut merge = Merge::new(job_id, tasks_dir, ticket_id, config, settings, repo_root);
    // A cancelled job's step that found no free process stops the merge, it
    // hands nothing off (DEV-2493).
    let hooks = check_sandbox::hooks(merge.sandbox.as_ref(), &merge.repo_root).map_err(hand_off);
    let result = hooks.and_then(|_hooks| merge.land()).map_err(|stop| if should_stop_job(job_id) { Stop::Cancelled } else { stop });
    // The merge agent takes over: its own runs count from now on.
    if matches!(result, Err(Stop::HandOff(_))) {
        agent_active_jobs::clear_merge_ci_push(tasks_dir, ticket_id);
    }
    if !matches!(result, Err(Stop::Pause(_) | Stop::Cancelled)) {
        agent_active_jobs::clear_merge_group_check(tasks_dir, ticket_id);
        landing::forget_unfinished_landing(&merge.repo_root, &merge.branch);
    }
    let steps = merge.done.iter().map(|step| format!("\n- {step}")).collect::<String>();
    let report = CommentReport { commits: merge.landed.clone(), checks: merge.checks.clone(), ..CommentReport::default() };
    match result {
        Ok(()) => {
            Outcome::Completed(Summary { text: format!("Merged without an agent: `{}` is in `{}`.\n{steps}", merge.branch, merge.main), report, ci_note: None })
        }
        Err(Stop::Nothing(why)) => Outcome::Completed(Summary { text: format!("Nothing to merge: {why}.\n{steps}"), report, ci_note: None }),
        Err(Stop::HandOff(why) | Stop::Rebase(why)) => Outcome::HandOff(Summary {
            text: format!("lotar's merge needs the merge agent: {}\n{steps}", sentence(&why)),
            report: CommentReport { next: Some("The merge agent takes over in a new session".to_string()), ..report },
            ci_note: settings.ci.as_ref().map(|ci| ci_rerun_note(ci, &ci_remote(&merge.repo_root, &merge.main), ticket_id)),
        }),
        Err(Stop::Pause(why)) => {
            merge.progress(&format!("The merge pauses: {}\n{steps}", sentence(&why)));
            // The retry's worktree, whose build output a disk pause deletes.
            let worktree = linked_worktrees(&merge.repo_root).ok().and_then(|all| all.into_iter().find(|(_, on)| on.as_deref() == Some(&merge.branch)));
            update_job(job_id, |state| {
                state.record.worktree_path = worktree.as_ref().map(|(path, _)| path.display().to_string());
                state.record.worktree_branch = Some(merge.branch.clone());
            });
            Outcome::Paused(why)
        }
        Err(Stop::Cancelled) => Outcome::Cancelled,
    }
}

/// After lotar fast-forwarded the branch the merge agent left to it
/// (`ensure_branch_merged`): the steps lotar's merge takes after landing
/// (DEV-1199), else the commit stays unpushed and holds up every later
/// merge's push. A stop in the amend, the trust or the push leaves main as
/// it is and the job completes, the work is landed; the comment says why
/// main isn't pushed. An amend that signing or a full disk fails pauses the
/// job: its retry takes the steps left. A finding check that still lists its
/// finding fails the job. The note for the job log, or why the job fails.
pub(super) fn after_fast_forward(
    job_id: &str,
    tasks_dir: &Path,
    ticket_id: &str,
    config: &ResolvedConfig,
    settings: &AgentMergeConfig,
    main_before: &str,
    trusted_before: bool,
) -> AgentResult<String> {
    let Some(repo_root) = resolve_repo_root(tasks_dir) else {
        return Ok("Fast-forwarded the main checkout; no git repository found for lotar's steps after landing".to_string());
    };
    let mut merge = Merge::new(job_id, tasks_dir, ticket_id, config, settings, repo_root);
    let root = merge.repo_root.clone();
    merge.main = git(&root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).unwrap_or_else(|_| "HEAD".to_string());
    let merged = rev_parse(&root, "HEAD").unwrap_or_default();
    merge.done.push(format!("Fast-forwarded `{}` to `{}`", merge.main, short(&merged)));
    let mut after = || -> Result<(), Stop> {
        merge.install_main(main_before, &merged)?;
        merge.amend_landed(&merged, main_before, trusted_before)?;
        merge.trust(trusted_before)?;
        if merge.settings.push {
            merge.push(main_before)?;
        }
        Ok(())
    };
    let not_pushed = match after() {
        Ok(()) => None,
        Err(Stop::Pause(why)) => {
            merge.comment_pause(&why);
            return Err(why.into());
        }
        Err(Stop::HandOff(why) | Stop::Nothing(why) | Stop::Rebase(why)) => Some(why),
        Err(Stop::Cancelled) => return Ok(format!("Fast-forwarded the main checkout to {}; the job was cancelled after", merge.branch)),
    };
    let unfixed = match merge.finding_check() {
        Ok(()) => None,
        Err(Stop::HandOff(why) | Stop::Nothing(why) | Stop::Pause(why) | Stop::Rebase(why)) => Some(why),
        Err(Stop::Cancelled) => return Ok(format!("Fast-forwarded the main checkout to {}; the job was cancelled after", merge.branch)),
    };
    merge.landed = landed_commits(&root, main_before);
    let steps = merge.done.iter().map(|step| format!("\n- {step}")).collect::<String>();
    let unpushed = not_pushed.map(|why| format!("\n\n`{}` stays unpushed: {}", merge.main, sentence(&why))).unwrap_or_default();
    let head = format!("The merge agent left the fast-forward to lotar: `{}` is in `{}`.", merge.branch, merge.main);
    let text = match &unfixed {
        Some(why) => format!("{head} The merge isn't done: {}\n{steps}{unpushed}", sentence(why)),
        None => format!("{head}\n{steps}{unpushed}"),
    };
    let report = CommentReport { commits: merge.landed.clone(), checks: merge.checks.clone(), ..CommentReport::default() };
    super::comment_merge(job_id, tasks_dir, ticket_id, &Summary { text: text.clone(), report, ci_note: None });
    match unfixed {
        Some(why) => Err(format!("Merge job finished, but {why}").into()),
        None => Ok(text.lines().next().unwrap_or_default().to_string()),
    }
}

/// What the merge agent reads before its prompt when lotar's merge hands
/// off: what lotar did and where it stopped.
pub(super) fn hand_off_prompt(summary: &Summary, settings: &AgentMergeConfig, sandbox: Option<&AgentCheckSandbox>) -> String {
    let landed = if summary.report.commits.is_empty() {
        String::new()
    } else {
        "\nThe work is in the main checkout's branch already: don't stop at \"nothing to merge\", do the steps after the fast-forward that are left."
            .to_string()
    };
    format!(
        "LoTaR started this merge itself and stopped where it needs your judgment. Its comment on the ticket:\n\n{}\n{landed}{}{}{}\nContinue from there with the steps below.\n\n",
        summary.text.trim(),
        checks_note(&settings.checks),
        sandbox_note(settings, sandbox),
        summary.ci_note.as_deref().unwrap_or_default()
    )
}

/// How the merge agent reruns the checks on GitHub Actions, as lotar's
/// merge does (DEV-1079): this machine's check lock stays free for others. A
/// run that passed holds over a clean rebase, as in `land` (DEV-2205).
pub(super) fn ci_rerun_note(ci: &AgentMergeCiConfig, remote: &str, ticket_id: &str) -> String {
    let branch = ci_branch(ticket_id);
    let covered =
        if ci.covers.is_empty() { "the checks".to_string() } else { ci.covers.iter().map(|check| format!("`{check}`")).collect::<Vec<_>>().join(", ") };
    format!(
        "\nThis repository runs {covered} on GitHub Actions (`agent.merge.ci`), not on this machine: rerun them there. Push the branch's commit with \
`git push --force {remote} HEAD:refs/heads/{branch}`, find its run with `gh run list --workflow {workflow} --branch {branch} --commit <sha>`, wait with \
`gh run watch <id> --exit-status`, read a failure with `gh run view <id> --log-failed`, and delete the branch after, pass or fail: \
`git push {remote} --delete {branch}`. Name the run's URL in the check's reason (`on CI: <url>`). Only when GitHub can't be used, run them here.\n\
When main moves after a run passed, rebase onto it again. Clean, with no conflict and no other change since the run: fast-forward main at once, without \
a new run, also where the steps below say to run the checks again, and name the run's URL, the commit it passed on and the clean rebase \
(`on CI: <url>, on <sha> before a clean rebase`) in the check's reason. A rebase that conflicted, or any other change to the work, needs a new run on \
the resulting commit. Checks you ran on this machine you run again after every rebase. The repository's other merges wait until this job ends: none of \
them moves main meanwhile, other work can.\n",
        workflow = ci.workflow
    )
}

/// The temporary branch a ticket's CI run checks.
fn ci_branch(ticket_id: &str) -> String {
    format!("{CI_BRANCH_PREFIX}{}", super::sanitize_worktree_token(ticket_id))
}

/// The remote the main checkout's `main` branch pushes to, else `origin`.
fn ci_remote(root: &Path, main: &str) -> String {
    git(root, &["config", &format!("branch.{main}.remote")]).ok().filter(|remote| !remote.is_empty() && remote != ".").unwrap_or_else(|| "origin".to_string())
}

/// What became of a CI run.
enum CiRun {
    /// The run passed on the pushed commit: its URL and how long the merge waited.
    Passed { url: String, took: Duration, note: Option<String> },
    /// GitHub couldn't be used, had no runner or refused to start a job: the checks run here, under the lock.
    Unavailable(String),
}

/// The fields of a `GhRun`.
const CI_RUN_FIELDS: &str = "databaseId,url,status,conclusion,headSha,attempt";

/// A workflow run, as `gh run list` and `gh run view` print it.
#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct GhRun {
    database_id: u64,
    #[serde(default)]
    url: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    conclusion: String,
    #[serde(default)]
    head_sha: String,
    #[serde(default)]
    attempt: u64,
}

/// A job of an attempt of a run, as `CI_JOBS_FILTER` prints it.
#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct GhJob {
    database_id: u64,
    name: String,
    #[serde(default)]
    conclusion: String,
    /// How many steps it has: none when it never ran.
    #[serde(default)]
    steps: usize,
    /// GitHub's note on a failed job without a step.
    #[serde(skip)]
    note: Option<String>,
}

/// The jobs of a failed run's attempt that didn't pass (DEV-1672).
#[derive(Default)]
struct UnsuccessfulJobs {
    /// Ran and didn't pass.
    failed: Vec<GhJob>,
    /// GitHub found no runner for them, and cancelled them.
    no_runner: Vec<GhJob>,
    /// GitHub refused to start them, as its note says (DEV-2219).
    refused: Vec<GhJob>,
    /// Cancelled while they waited for a runner, because another job failed.
    never_started: Vec<GhJob>,
}

impl UnsuccessfulJobs {
    /// Whether jobs GitHub didn't run are all that kept the run from passing.
    fn only_unrun(&self) -> bool {
        self.failed.is_empty() && !(self.no_runner.is_empty() && self.refused.is_empty())
    }

    /// Which jobs GitHub didn't run, and why; empty when there are none.
    fn unrun_text(&self) -> String {
        let mut parts = Vec::new();
        if !self.no_runner.is_empty() {
            parts.push(format!("GitHub had no runner for {}", job_names(&self.no_runner)));
        }
        if !self.refused.is_empty() {
            let mut notes: Vec<_> = self.refused.iter().filter_map(|job| job.note.as_deref()).map(|note| format!("\"{note}\"")).collect();
            notes.sort();
            notes.dedup();
            parts.push(format!("GitHub didn't start {} (its note: {})", job_names(&self.refused), notes.join(", ")));
        }
        parts.join(", and ")
    }

    /// A sentence per kind of job: what failed, and what never ran.
    fn text(&self) -> String {
        let mut parts = Vec::new();
        if !self.failed.is_empty() {
            let failed = self.failed.iter().map(|job| match (job.conclusion.as_str(), &job.note) {
                ("failure", Some(note)) => format!("`{}` (GitHub's note: \"{note}\")", job.name),
                ("failure", None) => format!("`{}`", job.name),
                (other, _) => format!("`{}` ({other})", job.name),
            });
            parts.push(format!("Failed: {}.", failed.collect::<Vec<_>>().join(", ")));
        }
        let unrun = self.unrun_text();
        if !unrun.is_empty() {
            parts.push(format!("{unrun}."));
        }
        if !self.never_started.is_empty() {
            parts.push(format!("Cancelled before it started: {}.", job_names(&self.never_started)));
        }
        parts.join(" ")
    }
}

fn job_names(jobs: &[GhJob]) -> String {
    jobs.iter().map(|job| format!("`{}`", job.name)).collect::<Vec<_>>().join(", ")
}

/// Why an attempt of a CI run failed.
struct CiFailure {
    run: u64,
    attempt: u64,
    /// `None` when GitHub didn't answer.
    jobs: Option<UnsuccessfulJobs>,
    /// The tail of the failed jobs' log.
    log: String,
}

impl CiFailure {
    /// The jobs when only ones GitHub didn't run kept the attempt from passing.
    fn only_unrun(&self) -> Option<&UnsuccessfulJobs> {
        self.jobs.as_ref().filter(|jobs| jobs.only_unrun())
    }

    /// Whether a job that didn't run in this attempt failed in `earlier`,
    /// or may have: its failure still stands.
    fn leaves_failure_of(&self, earlier: &Self) -> bool {
        let (Some(jobs), Some(before)) = (&self.jobs, &earlier.jobs) else {
            return true;
        };
        let mut unrun = jobs.no_runner.iter().chain(&jobs.refused).chain(&jobs.never_started);
        unrun.any(|job| before.failed.iter().any(|failed| failed.name == job.name))
    }

    /// The jobs and their log, for the merge comment.
    fn text(&self) -> String {
        let jobs = self.jobs.as_ref().map(UnsuccessfulJobs::text).filter(|text| !text.is_empty());
        let command = format!("`gh run view {} --log-failed --attempt {}`", self.run, self.attempt);
        let log = match (self.log.trim().is_empty(), &jobs) {
            (false, _) => format!("Its failed jobs' log ({command}):\n```\n{}\n```", self.log),
            (true, Some(_)) => format!("Its failed jobs' log ({command}) is empty"),
            (true, None) => format!("Its failed jobs' log ({command}) is empty, and GitHub didn't say which jobs failed"),
        };
        jobs.map(|jobs| format!("{jobs} {log}")).unwrap_or(log)
    }
}

/// The run a CI wait is for.
#[derive(Clone, Copy)]
struct CiTarget<'a> {
    gh: &'a str,
    workflow: &'a str,
    dir: &'a Path,
    branch: &'a str,
    head: &'a str,
    /// How long the merge waits from the push (`timeout_minutes`).
    limit: Duration,
    /// When the push started.
    started: std::time::Instant,
    /// Whether an earlier process of this merge pushed it (DEV-2224).
    again: bool,
}

/// What the hand-off tells the agent about the checks LoTaR waits for
/// before it fast-forwards the branch itself (lotar DEV-793).
fn checks_note(checks: &[String]) -> String {
    let checks: Vec<_> = checks.iter().map(|check| check.trim()).filter(|check| !check.is_empty()).collect();
    if checks.is_empty() {
        return String::new();
    }
    let flags = checks.iter().map(|check| format!("--check \"{check}=passed\"")).collect::<Vec<_>>().join(" ");
    format!(
        "\nIf you leave the fast-forward to LoTaR, it lands the branch only when a comment of yours names each of these checks passed, with these exact commands, after any failure: `{flags}`. Don't end your turn while a check still runs: wait for its result.\n"
    )
}

/// What the hand-off tells the agent about the sandbox lotar runs the
/// repository's checks in (DEV-2517); empty without one.
fn sandbox_note(settings: &AgentMergeConfig, sandbox: Option<&AgentCheckSandbox>) -> String {
    let commands = settings.install.iter().chain(&settings.checks).chain(&settings.finding_check).map(|command| command.trim());
    let (outside, inside): (Vec<_>, Vec<_>) = commands
        .filter(|command| !command.is_empty())
        .map(|command| (command, check_sandbox::wrapped(sandbox, command)))
        .partition(|(command, wrapped)| command == wrapped);
    if inside.is_empty() {
        return String::new();
    }
    let list = |commands: Vec<(&str, String)>| commands.into_iter().map(|(_, run)| format!("\n- `{run}`")).collect::<String>();
    let outside = if outside.is_empty() { String::new() } else { format!("\n\nIt runs these without the sandbox; run them as they are:{}", list(outside)) };
    format!(
        "\nLoTaR runs this repository's commands in a sandbox, as the branch can change what they do. Run them the same way, unless your own shell is sandboxed already, and report them under their usual names:{}{outside}\n",
        list(inside)
    )
}

struct Merge<'a> {
    job_id: &'a str,
    tasks_dir: &'a Path,
    ticket_id: &'a str,
    config: &'a ResolvedConfig,
    settings: &'a AgentMergeConfig,
    repo_root: PathBuf,
    branch: String,
    /// Where the repository's checks and hooks run (DEV-2517).
    sandbox: Option<AgentCheckSandbox>,
    /// The main checkout's current branch.
    main: String,
    /// What lotar did, for the comment.
    done: Vec<String>,
    checks: Vec<ReportCheck>,
    /// The commits this merge brought to main.
    landed: Vec<ReportCommit>,
    /// The check gate while a round's checks run.
    lock: Option<Box<dyn CheckHold>>,
    /// The limits of a round's checks, from when it took the gate (DEV-1190).
    watch: Option<Watch>,
    /// The CI run this merge found last, and its commit: a later push of the
    /// same commit waits for a new run (DEV-2224).
    past_run: Option<(u64, String)>,
    /// The commit whose dependencies the worktree has; `None` before its
    /// first install, or after one that failed.
    installed_for: Option<String>,
    /// Whether the checks' own scripts are told that the check lock is held.
    lock_held: bool,
    /// The merge stopped in a wait for the network or the load, which says
    /// nothing about the tickets whose checks it ran (DEV-2286, DEV-2312).
    wait_stop: bool,
}

/// The CI run an earlier process of this merge pushed for and still waited
/// on when it exited (DEV-2224).
struct EarlierRun {
    push: MergeCiPush,
    /// The commit of main the pushed one was rebased onto.
    base: String,
}

/// Whether the workflow runs `check`.
fn ci_covers(ci: &AgentMergeCiConfig, check: &str) -> bool {
    ci.covers.is_empty() || ci.covers.iter().any(|covered| covered.trim() == check)
}

/// When a push `pushed_at` was on this process's clock; now when that can't be told.
fn instant_of(pushed_at: &str) -> std::time::Instant {
    let now = std::time::Instant::now();
    let ago = pushed_at.parse::<jiff::Timestamp>().ok().and_then(|at| Duration::try_from(jiff::Timestamp::now().duration_since(at)).ok());
    ago.and_then(|ago| now.checked_sub(ago)).unwrap_or(now)
}

impl<'a> Merge<'a> {
    fn new(job_id: &'a str, tasks_dir: &'a Path, ticket_id: &'a str, config: &'a ResolvedConfig, settings: &'a AgentMergeConfig, repo_root: PathBuf) -> Self {
        let branch = super::build_worktree_branch(&config.agent().agent_worktree.branch_prefix, &super::sanitize_worktree_token(ticket_id));
        Self {
            job_id,
            tasks_dir,
            ticket_id,
            config,
            settings,
            repo_root,
            branch,
            sandbox: check_sandbox::of_job(job_id, config),
            main: String::new(),
            done: Vec::new(),
            checks: Vec::new(),
            landed: Vec::new(),
            lock: None,
            watch: None,
            past_run: None,
            installed_for: None,
            lock_held: false,
            wait_stop: false,
        }
    }
}

impl Merge<'_> {
    /// The CI run to wait for again: the process that pushed the branch's
    /// commit exited before the merge ended (DEV-2224). `None` when the
    /// branch has another commit, the settings now ask the workflow for more
    /// than that run covers, or main moved and checks here would have to run
    /// on the new base anyway.
    fn earlier_run(&self, worktree: &Path) -> Option<EarlierRun> {
        let ci = self.settings.ci.as_ref()?;
        let push = agent_active_jobs::merge_ci_push(self.tasks_dir, self.ticket_id)?;
        let tip = rev_parse(worktree, "HEAD")?;
        if push.commit != tip || push.workflow != ci.workflow.trim() {
            return None;
        }
        let main = rev_parse(&self.repo_root, "HEAD")?;
        let base = git(&self.repo_root, &["merge-base", &main, &tip]).ok()?;
        let passed = passed_checks(self.tasks_dir, self.ticket_id, &tip);
        let to_run = self.settings.checks.iter().map(|check| check.trim()).filter(|check| !check.is_empty() && !passed.iter().any(|passed| passed == check));
        let (on_ci, here): (Vec<&str>, Vec<&str>) = to_run.partition(|check| ci_covers(ci, check));
        let covered = !on_ci.is_empty() && on_ci.iter().all(|check| push.checks.iter().any(|ran| ran == check));
        (covered && (base == main || here.is_empty())).then_some(EarlierRun { push, base })
    }

    fn land(&mut self) -> Result<(), Stop> {
        let root = self.repo_root.clone();
        self.main = git(&root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).map_err(|err| hand_off(no_main_branch(&err.to_string())))?;
        let branch = self.branch.clone();
        if rev_parse(&root, &format!("refs/heads/{branch}")).is_none() {
            return Err(hand_off(format!("`{branch}` doesn't exist")));
        }
        let landed = merged_landed(&root, self.tasks_dir, &branch).unwrap_or(false);
        // Work in another repository is merged there first (DEV-677), also
        // when this branch has commits of its own (DEV-679).
        if let Some(elsewhere) = work_elsewhere(self.tasks_dir, self.ticket_id, &root, &branch, &[]) {
            let here = if landed { format!("`{branch}` is in `{}` already", self.main) } else { format!("`{branch}` isn't merged yet") };
            return Err(hand_off(format!(
                "{here}, but the ticket's work is in another repository: {elsewhere}. Review and merge it there, and `{branch}` here too"
            )));
        }
        if landed {
            if let Some(landed_on) = landing::unfinished_landing(&root, &branch) {
                // What the paused merge landed counts as this job's.
                update_job(self.job_id, |state| state.main_head_at_start = Some(landed_on.clone()));
                return self.finish_landing(&landed_on, true);
            }
            if let Some(landed_on) = unpushed_landing(self.settings, &root, self.ticket_id) {
                return self.finish_landing(&landed_on, false);
            }
            return Err(Stop::Nothing(format!("`{branch}` is in `{}` already", self.main)));
        }
        let trusted_before = TrustService::state(self.tasks_dir) == TrustState::Trusted;
        let (worktree, fresh) = self.worktree()?;
        self.installed_for = if fresh { None } else { rev_parse(&worktree, "HEAD") };
        let main_before = rev_parse(&root, "HEAD").ok_or_else(|| hand_off("the main checkout has no commit"))?;
        if self.sandbox.is_some() {
            let note = match guard_files::changed(&worktree, self.tasks_dir, self.config, &main_before, "HEAD") {
                Ok(files) => guard_files::note(&files),
                Err(err) => Some(format!("Could not list the changed hooks, CI and check files: {err}")),
            };
            self.done.extend(note);
        }
        // Main's tip right before the fast-forward: while this merge waited
        // on CI, another may have landed and amended its commit, so
        // `main_before` can be a copy main no longer holds (DEV-1792).
        let mut landed_on = main_before.clone();

        let mut local_rounds = 0;
        // The commit whose checks all passed on CI before another merge
        // landed first: after a clean rebase the branch lands without a new
        // run, and main's own CI run catches what the rebase broke (owner
        // 2026-12-06, DEV-1079).
        let mut passed_on_ci: Option<String> = None;
        let mut earlier = self.earlier_run(&worktree);
        for round in 1.. {
            let earlier = earlier.take();
            // Waiting for the earlier run again leaves its commit alone: a
            // main that moved since refuses the fast-forward below, and the
            // rebase follows as if it had moved during the wait (DEV-2224).
            let target = match &earlier {
                Some(earlier) => earlier.base.clone(),
                None => rev_parse(&root, "HEAD").ok_or_else(|| hand_off("the main checkout has no commit"))?,
            };
            let before = rev_parse(&worktree, "HEAD").ok_or_else(|| hand_off(format!("`{}` has no commit", worktree.display())))?;
            if earlier.is_none() {
                self.rebase(&worktree, &target)?;
            }
            let after = rev_parse(&worktree, "HEAD").ok_or_else(|| hand_off(format!("`{}` has no commit", worktree.display())))?;
            if earlier.is_some() {
                self.done.push(format!(
                    "The lotar process that pushed `{}` to CI exited before this merge ended: waited for that commit's run again, without a new rebase",
                    short(&after)
                ));
            } else if before == after {
                self.done.push(format!("Rebase onto `{}` changed nothing (`{}`)", self.main, short(&after)));
            } else {
                self.done.push(format!("Rebased `{branch}` onto `{}` (`{}`): `{}`", self.main, short(&target), short(&after)));
            }
            if let Some(passed) = passed_on_ci.take() {
                match fast_forward(self.job_id, &root, &branch)? {
                    Ok(tip) => {
                        landed_on = tip.unwrap_or(target);
                        self.done.push(format!(
                            "The CI run passed on `{}`, and the rebase onto `{}` was clean: `{}` landed without a new run",
                            short(&passed),
                            self.main,
                            short(&after)
                        ));
                        for check in self.checks.iter_mut().filter(|check| check.result == "passed") {
                            check.reason = check.reason.take().map(|reason| format!("{reason}, on `{}` before a clean rebase", short(&passed)));
                        }
                        break;
                    }
                    Err(err) => {
                        if round >= MAX_CI_ROUNDS || rev_parse(&root, "HEAD").as_deref() == Some(target.as_str()) {
                            return Err(hand_off(format!("`git merge --ff-only {branch}` in the main checkout refused: {err}")));
                        }
                        self.done.push(format!("`{}` moved on during the rebase: rebasing again", self.main));
                        passed_on_ci = Some(passed);
                        continue;
                    }
                }
            }
            let settings = self.settings;
            let checks: Vec<&str> = settings.checks.iter().map(|check| check.trim()).filter(|check| !check.is_empty()).collect();
            self.checks.clear();
            // An earlier merge's run checked these files too (DEV-2243):
            // nothing to install or run.
            let in_group = earlier.is_none() && self.passed_in_group(&after, &checks);
            if !in_group {
                self.install_for(&worktree, &after)?;
            }
            let passed_on_head = if before == after { passed_checks(self.tasks_dir, self.ticket_id, &after) } else { Vec::new() };
            let to_run: Vec<&str> = checks.iter().copied().filter(|check| !in_group && !passed_on_head.iter().any(|passed| passed == check)).collect();
            // Checks CI runs take no share of the check lock (DEV-1079).
            let on_ci: Vec<&str> = match self.settings.ci.as_ref() {
                Some(ci) => to_run.iter().copied().filter(|check| ci_covers(ci, check)).collect(),
                None => Vec::new(),
            };
            let mut ran_on_ci = false;
            if let Some(ci) = self.settings.ci.as_ref().filter(|_| !on_ci.is_empty()) {
                match self.ci(ci, &worktree, &after, &on_ci, earlier.as_ref().map(|earlier| &earlier.push))? {
                    CiRun::Passed { url, took, note } => {
                        ran_on_ci = true;
                        for check in &on_ci {
                            self.checks.push(ReportCheck {
                                command: (*check).to_string(),
                                result: "passed".to_string(),
                                reason: Some(format!("on CI: {url}")),
                                ..ReportCheck::default()
                            });
                        }
                        let names = on_ci.iter().map(|check| format!("`{check}`")).collect::<Vec<_>>().join(", ");
                        self.done.push(format!(
                            "The checks {names} passed on CI in {} on `{}`: {url}{}",
                            crate::services::text::duration_text(took),
                            short(&after),
                            note.map(|note| format!("\n{note}")).unwrap_or_default()
                        ));
                    }
                    CiRun::Unavailable(why) if earlier.is_some() => {
                        agent_active_jobs::clear_merge_ci_push(self.tasks_dir, self.ticket_id);
                        let note = format!("The earlier CI run doesn't count, so the merge rebases and starts a new one: {why}");
                        self.progress(&note);
                        self.done.push(note);
                        continue;
                    }
                    CiRun::Unavailable(why) => {
                        let note = format!("Ran the checks here, under the machine's check lock: {why}");
                        self.progress(&note);
                        self.done.push(note);
                    }
                }
            }
            let local: Vec<&str> = to_run.iter().copied().filter(|check| !(ran_on_ci && on_ci.contains(check))).collect();
            let mut check_here = || -> Result<(), Stop> {
                if !local.is_empty() {
                    self.check_lock(&worktree)?;
                }
                let in_group = in_group || (!local.is_empty() && !ran_on_ci && self.check_group(&worktree, &target, (&before, &after), &checks)?);
                for check in checks.iter().copied().filter(|_| !in_group) {
                    if passed_on_head.iter().any(|passed| passed == check) {
                        self.checks.push(ReportCheck {
                            command: check.to_string(),
                            result: "not_run".to_string(),
                            reason: Some(format!("skipped: passed on `{}`, which the rebase left unchanged", short(&after))),
                            ..ReportCheck::default()
                        });
                        continue;
                    }
                    if local.contains(&check) {
                        self.check(check, &worktree, &mut |_, _| false)?;
                    }
                }
                Ok(())
            };
            let checked = check_here();
            // A check that hands off frees the lock with the merge, before the agent starts.
            self.lock = None;
            self.watch = None;
            match checked {
                Err(Stop::Rebase(why)) if round < MAX_CI_ROUNDS => {
                    self.wait_stop = false;
                    self.done.push(format!("{why}: rebasing again"));
                    continue;
                }
                checked => checked?,
            }
            let changes = git(&worktree, &["status", "--porcelain"]).map_err(hand_off)?;
            if !changes.is_empty() {
                return Err(hand_off(format!("the checks left changes in `{}`:\n```\n{}\n```", worktree.display(), first_lines(&changes, 10))));
            }
            // The branch lands only on the commit its checks passed on.
            if rev_parse(&worktree, "HEAD").as_deref() != Some(after.as_str()) {
                return Err(hand_off(format!("`{branch}` moved during the checks, from `{}`", short(&after))));
            }
            match fast_forward(self.job_id, &root, &branch)? {
                Ok(tip) => {
                    landed_on = tip.unwrap_or(target);
                    break;
                }
                Err(err) => {
                    let moved = rev_parse(&root, "HEAD").as_deref() != Some(target.as_str());
                    let all_on_ci = ran_on_ci && local.is_empty();
                    if !all_on_ci {
                        local_rounds += 1;
                    }
                    if !moved || local_rounds >= MAX_ROUNDS || round >= MAX_CI_ROUNDS {
                        return Err(hand_off(format!("`git merge --ff-only {branch}` in the main checkout refused: {err}")));
                    }
                    self.done.push(format!("`{}` moved on during the checks: rebasing again", self.main));
                    if all_on_ci {
                        passed_on_ci = Some(after.clone());
                    }
                }
            }
        }
        let merged = rev_parse(&root, "HEAD").unwrap_or_default();
        self.done.push(format!("Fast-forwarded `{}` to `{}`", self.main, short(&merged)));
        self.landed = landed_commits(&root, &landed_on);

        self.install_main(&main_before, &merged)?;
        if let Err(stop) = self.amend_landed(&merged, &landed_on, trusted_before) {
            if let Stop::Pause(why) = &stop {
                self.comment_pause(why);
            }
            return Err(stop);
        }
        self.trust(trusted_before)?;
        if self.settings.push {
            self.push(&landed_on)?;
        }
        self.finding_check()?;
        // The amend rewrote the tip: the report names the commits on main.
        self.landed = landed_commits(&root, &landed_on);
        Ok(())
    }

    /// The steps after the fast-forward that an earlier merge left out, for
    /// the ticket's commits after `landed_on`; each may run twice. Trust isn't
    /// one: a merge that changed rules leaves the repository untrusted, and
    /// lotar's merge doesn't start there. Whether it was trusted before is
    /// unknown by now, so that stays with the merge agent. `paused`: the
    /// earlier merge noted `landed_on` when it paused (DEV-2226), so while
    /// nothing landed since, every commit after it is this branch's, whatever
    /// its subject.
    fn finish_landing(&mut self, landed_on: &str, paused: bool) -> Result<(), Stop> {
        let root = self.repo_root.clone();
        let tip = rev_parse(&root, "HEAD").ok_or_else(|| hand_off("the main checkout has no commit"))?;
        let all_ours = paused && rev_parse(&root, &format!("refs/heads/{}", self.branch)).as_deref() == Some(tip.as_str());
        let ours = |merge: &Self| {
            let mut commits = landed_commits(&root, landed_on);
            commits.retain(|commit| all_ours || commit.what.as_deref().is_some_and(|subject| names_ticket(subject, merge.ticket_id)));
            commits
        };
        let state = if paused { "" } else { ", but not pushed" };
        self.done.push(format!("`{}` was in `{}` already{state}: took the steps an earlier merge left", self.branch, self.main));
        self.landed = ours(self);
        self.install_main(landed_on, &tip)?;
        // Another ticket's commit may be main's tip by now: it isn't ours to amend.
        if all_ours || git(&root, &["log", "-1", "--format=%s", &tip]).is_ok_and(|subject| names_ticket(&subject, self.ticket_id)) {
            self.amend_tasks(&tip)?;
        }
        if self.settings.push {
            // Commits on top of the landed ones count as others' too.
            self.push(if all_ours { landed_on } else { "HEAD" })?;
        }
        self.finding_check()?;
        self.landed = ours(self);
        Ok(())
    }

    /// The worktree that has the ticket's branch checked out, else a new
    /// one of LoTaR's; `true` when its dependencies need an install: for a
    /// new one, one a failed setup left half-made, or one an earlier merge
    /// left on a group's commit.
    fn worktree(&mut self) -> Result<(PathBuf, bool), Stop> {
        let left_behind = self.end_group_left_behind()?;
        let worktrees = linked_worktrees(&self.repo_root).map_err(|err| hand_off(err.to_string()))?;
        if let Some((path, _)) = worktrees.into_iter().find(|(path, on)| on.as_deref() == Some(self.branch.as_str()) && path.is_dir()) {
            // What differs from the branch there are clones, not changes (DEV-2496).
            let finished = finish_checkout(&self.repo_root, &path).map_err(|err| hand_off(format!("no worktree for `{}`: {err}", self.branch)))?;
            let fresh = left_behind || finished.is_some();
            self.done.extend(finished);
            let changes = git(&path, &["status", "--porcelain"]).map_err(hand_off)?;
            if !changes.is_empty() {
                return Err(hand_off(format!("`{}` has uncommitted changes, which lotar leaves alone", path.display())));
            }
            return Ok((path, fresh));
        }
        let context =
            prepare_worktree(self.tasks_dir, self.ticket_id, self.config).map_err(|err| hand_off(format!("no worktree for `{}`: {err}", self.branch)))?;
        self.done.push(format!("Checked `{}` out in the new worktree `{}`", self.branch, context.working_dir.display()));
        self.done.extend(context.note);
        Ok((context.working_dir, true))
    }

    /// Rebase the branch onto `target`, main's commit, without the old copies
    /// of main's commits it starts with: replayed, they conflict in the
    /// ticket files main's tip was amended with (DEV-1749).
    fn rebase(&mut self, worktree: &Path, target: &str) -> Result<(), Stop> {
        let copies = super::landing::old_copy_base(worktree, self.tasks_dir, target, "HEAD");
        // A cancel that ended the look's wait isn't "no old copies" (DEV-2493).
        if should_stop_job(self.job_id) {
            return Err(Stop::Cancelled);
        }
        let rebased = match &copies {
            Some(copy) => run_git(worktree, &["rebase", "--quiet", "--onto", target, copy]),
            None => run_git(worktree, &["rebase", "--quiet", target]),
        };
        let Err(err) = rebased else {
            if let Some(copy) = copies {
                self.done.push(format!("Left `{}` out of the rebase: an old copy of a commit that `{}` has amended", short(&copy), self.main));
            }
            return Ok(());
        };
        // No process was free, so there is nothing to abort, and no reason to
        // wait for one again, for a cancelled job least of all (DEV-2493).
        if matches!(&err, GitError::Run(cause) if cause.kind() == std::io::ErrorKind::WouldBlock) {
            let why = format!("rebasing `{}` onto `{}` did not start, the branch is unchanged: {err}", self.branch, self.main);
            return Err(if super::pauses_on(self.job_id, &err.to_string()) { Stop::Pause(why) } else { Stop::HandOff(why) });
        }
        let err = git_failure(&["rebase"], err);
        // A cancelled job doesn't leave the rebase half done (DEV-2493).
        let _patience = crate::utils::spawn::StartPatience::despite_stop();
        let conflicts = git(worktree, &["diff", "--name-only", "--diff-filter=U", "-z"]).unwrap_or_default();
        let aborted = git(worktree, &["rebase", "--abort"]).is_ok();
        let state = if aborted { format!("lotar aborted the rebase, `{}` is unchanged", self.branch) } else { "`git rebase --abort` failed too".to_string() };
        // The merge agent's own rebase must leave the old copies out too.
        let state = match &copies {
            Some(copy) => {
                format!("{state}; rebase it with `git rebase --onto {} {}`, which leaves out old copies of commits `{0}` has amended", self.main, short(copy))
            }
            None => state,
        };
        if conflicts.is_empty() {
            let why = format!("rebasing `{}` onto `{}` failed ({state}): {err}", self.branch, self.main);
            return Err(if super::pauses_on(self.job_id, &err.to_string()) { Stop::Pause(why) } else { Stop::HandOff(why) });
        }
        let files = conflicts.split_terminator('\0').map(|file| format!("`{file}`")).collect::<Vec<_>>().join(", ");
        Err(hand_off(format!("rebasing `{}` onto `{}` conflicts in {files}; {state}", self.branch, self.main)))
    }

    /// Run `install` in the worktree when it is new or `commit`'s lockfiles
    /// aren't those it last installed.
    fn install_for(&mut self, worktree: &Path, commit: &str) -> Result<(), Stop> {
        let settings = self.settings;
        let stale = self.installed_for.take().is_none_or(|installed| lockfile_changed(worktree, &installed, commit));
        if let Some(install) = settings.install.as_deref().filter(|install| stale && !install.trim().is_empty()) {
            self.install(install, worktree, "")?;
        }
        self.installed_for = Some(commit.to_string());
        Ok(())
    }

    /// Run the repository's `install` in `dir` (`place` names it in the
    /// comment, after the command); a failure hands off with its output's tail.
    fn install(&mut self, command: &str, dir: &Path, place: &str) -> Result<(), Stop> {
        self.progress(&format!("Running the install `{command}` in {}", dir.display()));
        let mut watch = Watch::without_lock(Limits::from_env());
        match run_shell(self.job_id, &check_sandbox::wrapped(self.sandbox.as_ref(), command), dir, &[], Some(&mut watch))? {
            Ok((true, _)) => {
                self.done.push(format!("The install `{command}`{place} passed"));
                Ok(())
            }
            Ok((false, output)) => Err(hand_off(format!("the install `{command}`{place} failed:\n```\n{}\n```", last_lines(&output, OUTPUT_TAIL_LINES)))),
            Err(err) => Err(hand_off(format!("the install `{command}`{place} could not run or finish: {err}"))),
        }
    }

    /// Run `install` in the main checkout when the fast-forward from
    /// `main_before` to `merged` changed a lockfile, before the amend: its
    /// dependencies are stale, and a repository's commit gate checks them
    /// (DEV-1295).
    fn install_main(&mut self, main_before: &str, merged: &str) -> Result<(), Stop> {
        let Some(install) = self.settings.install.as_deref().filter(|install| !install.trim().is_empty()) else {
            return Ok(());
        };
        let root = self.repo_root.clone();
        if !lockfile_changed(&root, main_before, merged) {
            return Ok(());
        }
        self.install(install, &root, " in the main checkout")
    }

    /// Run a check; one that fails runs once more right away, before the
    /// next check starts, and the merge goes on when that run passes: most
    /// failures of lotar's own merge were tests that pass alone (DEV-783).
    /// The comment quotes a failed run's last lines and names the file with
    /// all of its output: the failure can come first (DEV-1872). A check
    /// that fails twice goes to [`Self::check_again`].
    /// `explained` sees a failed run's last output and that file; when the
    /// first run's is enough for it, the check doesn't run again (DEV-2302).
    /// A first run with a network error or on an overloaded machine always
    /// does, as its failure may say nothing about the work.
    fn check(&mut self, command: &str, dir: &Path, explained: &mut dyn FnMut(&str, Option<&Path>) -> bool) -> Result<(), Stop> {
        self.progress(&format!("Running the check `{command}` in {}", dir.display()));
        let (ran, first_file, first_load) = self.run_measured(command, dir)?;
        let load_note = first_load.map(PeakLoad::note).unwrap_or_default();
        let output = match ran {
            Ok((true, _)) => {
                self.checks.push(ReportCheck { command: command.to_string(), result: "passed".to_string(), ..ReportCheck::default() });
                self.done.push(format!("The check `{command}` passed"));
                return Ok(());
            }
            Ok((false, output)) => output,
            Err(err) => {
                self.checks.push(ReportCheck { command: command.to_string(), result: "failed".to_string(), ..ReportCheck::default() });
                return Err(hand_off(format!(
                    "the check `{command}` could not run or finish: {err}{load_note}{}",
                    output_note(&[("its output", &first_file)])
                )));
            }
        };
        let first_run = FailedRun { output, file: first_file.clone() };
        let of_the_work = first_run.offline_line().is_none() && !first_load.is_some_and(PeakLoad::is_overload);
        if of_the_work && explained(&first_run.output, first_file.as_deref()) {
            return Err(hand_off(format!("the check `{command}` failed{load_note}{}", output_note(&[("full output", &first_file)]))));
        }
        let first = last_lines(&first_run.output, OUTPUT_TAIL_LINES);
        self.progress(&format!("Rerunning the check `{command}` once on its own: its first run failed{load_note}"));
        let (rerun, rerun_file, rerun_load) = self.run_measured(command, dir)?;
        let loads = Loads(vec![first_load, rerun_load]);
        let passed = matches!(rerun, Ok((true, _)));
        self.checks.push(ReportCheck {
            command: command.to_string(),
            result: "failed".to_string(),
            reason: Some(if passed { "first run; the rerun passed" } else { "first run" }.to_string()),
            ..ReportCheck::default()
        });
        self.checks.push(ReportCheck {
            command: command.to_string(),
            result: if passed { "passed" } else { "failed" }.to_string(),
            reason: Some("rerun".to_string()),
            ..ReportCheck::default()
        });
        match rerun {
            Ok((true, _)) => {
                self.done.push(format!(
                    "The check `{command}` failed{load_note}, then passed when rerun on its own. Its first run's output{}:\n```\n{first}\n```",
                    output_note(&[("all of it", &first_file)])
                ));
                Ok(())
            }
            Ok((false, output)) => {
                self.progress(&format!("The check `{command}` failed again{}", rerun_load.map(PeakLoad::note).unwrap_or_default()));
                let last = FailedRun { output, file: rerun_file };
                self.check_again(Failures { command, dir, first_file, last, loads }, explained)
            }
            Err(err) => Err(hand_off(format!(
                "the check `{command}` failed, and its rerun could not run or finish: {err}{}{}",
                loads.note(),
                output_note(&[("its output", &rerun_file), ("first run", &first_file)])
            ))),
        }
    }

    /// Run `checks` on GitHub Actions (DEV-1079): push `head` to
    /// `merge/<ticket>`, wait for the workflow's run on that commit, and
    /// delete the branch after, pass or fail. A failed run reruns its failed
    /// jobs once, as a failed local check reruns; failing again it hands off
    /// with the failed jobs' log. When GitHub can't be used, or had no
    /// runner for the jobs that didn't pass (DEV-1672), the checks run here
    /// instead. With `earlier`, `head` was pushed by a process that exited
    /// since: wait for that push's run again (DEV-2224).
    fn ci(&mut self, ci: &AgentMergeCiConfig, worktree: &Path, head: &str, checks: &[&str], earlier: Option<&MergeCiPush>) -> Result<CiRun, Stop> {
        let gh = ci.gh.as_deref().map(str::trim).filter(|gh| !gh.is_empty()).unwrap_or("gh").to_string();
        let workflow = ci.workflow.trim();
        if workflow.is_empty() {
            return Ok(CiRun::Unavailable("`agent.merge.ci` names no workflow".to_string()));
        }
        match self.gh(&gh, worktree, &["auth", "status"], Some(Duration::from_secs(60)))? {
            Ok((true, _)) => {}
            Ok((false, output)) => return Ok(CiRun::Unavailable(format!("`{gh} auth status` failed: {}", last_lines(&output, 3)))),
            Err(err) => return Ok(CiRun::Unavailable(format!("`{gh}` could not run: {err}"))),
        }
        let remote = ci_remote(&self.repo_root, &self.main);
        let branch = ci_branch(self.ticket_id);
        let started = if let Some(push) = earlier {
            instant_of(&push.pushed_at)
        } else {
            self.progress(&format!("Pushing `{}` to `{branch}` on `{remote}` for CI", short(head)));
            let (started, pushed_at) = (std::time::Instant::now(), crate::utils::time::now_rfc3339());
            match self.push_ref(worktree, &["push", "--force", "--quiet", &remote, &format!("{head}:refs/heads/{branch}")])? {
                Ok((true, _)) => {}
                Ok((false, output)) => return Ok(CiRun::Unavailable(format!("pushing to `{branch}` failed: {}", last_lines(&output, 3)))),
                Err(err) => return Ok(CiRun::Unavailable(format!("`git push` could not run: {err}"))),
            }
            let checks = checks.iter().map(ToString::to_string).collect();
            let push = MergeCiPush { commit: head.to_string(), workflow: workflow.to_string(), checks, pushed_at };
            agent_active_jobs::note_merge_ci_push(self.tasks_dir, self.ticket_id, &push);
            started
        };
        let target = CiTarget {
            gh: &gh,
            workflow,
            dir: worktree,
            branch: &branch,
            head,
            limit: Duration::from_secs(ci.timeout_minutes.unwrap_or(CI_DEFAULT_TIMEOUT_MINUTES).saturating_mul(60)),
            started,
            again: earlier.is_some(),
        };
        // The repository's other merges start and check while this one waits on CI.
        super::free_merge_slot(self.job_id);
        let result = self.ci_wait(&target, checks);
        // The temporary branch goes, pass or fail, also when cancelled: the
        // delete doesn't stop for the cancel, only after a short limit (DEV-1098).
        let _once = crate::utils::spawn::stopped().then(crate::utils::spawn::NoStartPatience::new);
        let delete = push_command(worktree, &["push", "--quiet", &remote, "--delete", &branch]);
        match run_process(None, delete, Some(CI_DELETE_LIMIT), None) {
            Ok(Ok((true, _))) => {}
            // The process that exited had deleted it already.
            Ok(Ok((false, output))) if target.again && output.contains("remote ref does not exist") => {}
            Ok(Ok((false, output))) => self.done.push(format!("Deleting `{branch}` on `{remote}` failed: {}", last_lines(&output, 3))),
            Ok(Err(err)) => self.done.push(format!("Deleting `{branch}` on `{remote}` could not run: {err}")),
            Err(_) => {}
        }
        if matches!(result, Err(Stop::Cancelled)) {
            return result;
        }
        self.take_merge_slot_back("CI is done", "CI")?;
        result
    }

    /// Wait until no other merge job holds the repository's merge slot, then
    /// take it: its merges land, check locally and hand off one at a time
    /// (DEV-1079, DEV-1671). `over` tells the job log what ended, `after`
    /// names it in the comment.
    fn take_merge_slot_back(&mut self, over: &str, after: &str) -> Result<(), Stop> {
        let waited = std::time::Instant::now();
        let mut behind: Vec<String> = Vec::new();
        while let Err(holder) = super::take_merge_slot_back(self.job_id) {
            if let Some(ticket) = holder.filter(|ticket| !behind.contains(ticket)) {
                self.progress(&format!("{over}: waiting for the merge of {ticket} to land or hand off"));
                behind.push(ticket);
            }
            self.pause(Duration::from_secs(2))?;
        }
        if !behind.is_empty() {
            self.done.push(format!(
                "Waited {} after {after} for the merge of {} to land or hand off",
                crate::services::text::duration_text(waited.elapsed()),
                behind.join(", then ")
            ));
        }
        Ok(())
    }

    fn ci_wait(&mut self, target: &CiTarget<'_>, checks: &[&str]) -> Result<CiRun, Stop> {
        let CiTarget { gh, workflow, dir, branch, head, started, again, .. } = *target;
        // Actions starts the push's run.
        let looking = std::time::Instant::now();
        let mut last_error = String::new();
        let found = loop {
            let listed = self.gh(
                gh,
                dir,
                &["run", "list", "--workflow", workflow, "--branch", branch, "--commit", head, "--event", "push", "--limit", "1", "--json", CI_RUN_FIELDS],
                Some(Duration::from_secs(60)),
            )?;
            let mut answered = false;
            match listed.map(
                |(ok, output)| if ok { serde_json::from_str::<Vec<GhRun>>(output.trim()).map_err(|err| err.to_string()) } else { Err(last_lines(&output, 3)) },
            ) {
                Ok(Ok(runs)) => {
                    let past = self.past_run.as_ref().filter(|(_, commit)| commit == head).map(|(id, _)| *id);
                    if let Some(run) = runs.into_iter().next().filter(|run| Some(run.database_id) != past) {
                        break Some(run);
                    }
                    answered = true;
                    last_error = format!("Actions started no run of `{workflow}` for it");
                }
                Ok(Err(err)) | Err(err) => last_error = err,
            }
            if started.elapsed() >= CI_START_LIMIT && (answered || looking.elapsed() >= CI_FIND_AGAIN_LIMIT) {
                break None;
            }
            self.pause(Duration::from_secs(10))?;
        };
        let Some(run) = found else {
            return Ok(CiRun::Unavailable(format!("no CI run within {} min: {last_error}", CI_START_LIMIT.as_secs() / 60)));
        };
        let url = run.url.clone();
        self.past_run = Some((run.database_id, head.to_string()));
        let names = checks.iter().map(|check| format!("`{check}`")).collect::<Vec<_>>().join(", ");
        self.progress(&if again {
            format!("Waiting again for the CI run {url} of {names}: the merge waited for it before its lotar process exited")
        } else {
            format!("Waiting for the CI run {url} of {names}")
        });
        // A later attempt is the one rerun the merge allows: the process that
        // exited asked for it.
        let mut first = match run.attempt {
            attempt if again && attempt > 1 => Some(self.ci_failure(gh, dir, run.database_id, attempt - 1)?),
            _ => None,
        };
        let mut run = self.ci_until_done(target, run, 0)?;
        let Some(done) = run.as_ref() else {
            return Ok(CiRun::Unavailable(format!("lost GitHub while the CI run {url} ran")));
        };
        if first.is_none() && matches!(done.conclusion.as_str(), "failure" | "timed_out") && done.head_sha == head {
            let failure = self.ci_failure(gh, dir, done.database_id, done.attempt.max(1))?;
            self.progress(&format!("Rerunning the failed jobs of the CI run {url} once: its first attempt failed"));
            let attempt = done.attempt.max(1);
            let id = done.database_id.to_string();
            let refused = match self.gh(gh, dir, &["run", "rerun", &id, "--failed"], Some(Duration::from_secs(60)))? {
                Ok((true, _)) => None,
                Ok((false, output)) => Some(format!("`gh run rerun --failed` refused: {}", last_lines(&output, 3))),
                Err(err) => Some(format!("`gh run rerun` could not run: {err}")),
            };
            // Something else, such as a workflow of the repository, may have
            // started the rerun first: that attempt is the one rerun (DEV-1817).
            let newer = match &refused {
                Some(_) => self.ci_view(gh, dir, done.database_id)?.filter(|now| now.attempt > attempt),
                None => None,
            };
            if let (Some(refused), Some(newer)) = (&refused, &newer) {
                let waits = format!("waited for its attempt {}, which something else had started", newer.attempt);
                self.progress(&format!("The CI run {url} is being rerun already: waiting for its attempt {}", newer.attempt));
                self.done.push(format!("Didn't rerun the CI run {url}, but {waits}: {refused}"));
            } else if let Some(refused) = refused {
                if let Some(jobs) = failure.only_unrun() {
                    return Ok(CiRun::Unavailable(format!("{} in the CI run {url}, and {refused}", jobs.unrun_text())));
                }
                return Err(self.ci_failed(checks, &url, format!("the CI run {url} failed, and {refused}\n\n{}", failure.text())));
            }
            let rerun = newer.or_else(|| run.take().map(|previous| GhRun { status: String::new(), conclusion: String::new(), ..previous }));
            if let Some(rerun) = rerun {
                run = self.ci_until_done(target, rerun, attempt)?;
            }
            first = Some(failure);
        }
        let Some(done) = run else {
            return Ok(CiRun::Unavailable(format!("lost GitHub while the CI run {url} ran")));
        };
        if done.head_sha != head {
            return Ok(CiRun::Unavailable(format!("the CI run {url} checked `{}`, not `{}`", short(&done.head_sha), short(head))));
        }
        match done.conclusion.as_str() {
            "success" => {
                let note = first.map(|first| match first.only_unrun() {
                    Some(jobs) => format!("{} in its first attempt; the rerun passed.", jobs.unrun_text()),
                    None => format!("Its first attempt failed, then its failed jobs passed when rerun. The first attempt: {}", first.text()),
                });
                Ok(CiRun::Passed { url, took: started.elapsed(), note })
            }
            "failure" | "timed_out" => {
                let last = self.ci_failure(gh, dir, done.database_id, done.attempt.max(1))?;
                // A job that failed and then didn't run again still counts as failed.
                let unproven = first.as_ref().filter(|first| last.leaves_failure_of(first));
                if let (Some(jobs), None) = (last.only_unrun(), unproven) {
                    let unrun = jobs.unrun_text();
                    let before = match &first {
                        Some(first) if first.only_unrun().is_none() => {
                            format!(" when its failed jobs reran. Its first attempt failed on other jobs, which passed since: {}", first.text())
                        }
                        Some(_) => ", also when it reran".to_string(),
                        None => String::new(),
                    };
                    return Ok(CiRun::Unavailable(format!("{unrun} in the CI run {url}{before}")));
                }
                let again = if first.is_some() { ", and again when its failed jobs reran" } else { "" };
                // Without a failed job of its own, the last attempt says nothing about the failure.
                let earlier =
                    unproven.filter(|_| last.only_unrun().is_some()).map(|first| format!("\n\nIts first attempt: {}", first.text())).unwrap_or_default();
                Err(self.ci_failed(checks, &url, format!("the CI run {url} failed on `{}`{again}. {}{earlier}", short(head), last.text())))
            }
            other => Ok(CiRun::Unavailable(format!("the CI run {url} ended `{}`", if other.is_empty() { "without a conclusion" } else { other }))),
        }
    }

    /// Poll the run until it completes past attempt `after`: `None` when
    /// GitHub stopped answering or the run outlasted `limit` (then it is
    /// cancelled).
    fn ci_until_done(&mut self, target: &CiTarget<'_>, run: GhRun, after: u64) -> Result<Option<GhRun>, Stop> {
        let CiTarget { gh, dir, started, limit, .. } = *target;
        let run_id = run.database_id;
        let mut current = run;
        let mut errors = 0;
        let mut wait = CI_FIRST_POLL;
        loop {
            if current.status == "completed" && current.attempt > after {
                return Ok(Some(current));
            }
            if started.elapsed() >= limit {
                let _ = self.gh(gh, dir, &["run", "cancel", &run_id.to_string()], Some(Duration::from_secs(60)))?;
                self.done.push(format!("The CI run {} didn't finish within {} min: lotar cancelled it", current.url, limit.as_secs() / 60));
                return Ok(None);
            }
            self.pause(wait)?;
            wait = (wait * 2).min(CI_POLL);
            if let Some(run) = self.ci_view(gh, dir, run_id)? {
                errors = 0;
                current = run;
            } else {
                errors += 1;
                if errors >= CI_MAX_ERRORS {
                    return Ok(None);
                }
            }
        }
    }

    /// The latest attempt of run `id`; `None` when GitHub doesn't answer.
    fn ci_view(&self, gh: &str, dir: &Path, id: u64) -> Result<Option<GhRun>, Stop> {
        let viewed = self.gh(gh, dir, &["run", "view", &id.to_string(), "--json", CI_RUN_FIELDS], Some(Duration::from_secs(60)))?;
        Ok(match viewed {
            Ok((true, output)) => serde_json::from_str(output.trim()).ok(),
            Ok((false, _)) | Err(_) => None,
        })
    }

    /// Why `attempt` of run `id` failed, also when a newer one has started
    /// (DEV-1817).
    fn ci_failure(&mut self, gh: &str, dir: &Path, id: u64, attempt: u64) -> Result<CiFailure, Stop> {
        let log = self.ci_failed_log(gh, dir, id, attempt)?;
        Ok(CiFailure { run: id, attempt, jobs: self.ci_unsuccessful_jobs(gh, dir, id, attempt)?, log })
    }

    /// The jobs of `attempt` of run `id` that didn't pass; `None`
    /// when GitHub doesn't answer. GitHub cancels a job it finds no runner
    /// for, which then has no steps, and the run ends as `failure`
    /// (DEV-1672). A matrix's fail-fast cancels a waiting job the same way,
    /// so next to a failed or refused job only GitHub's note tells them
    /// apart. A job it refuses to start ends as `failure` without a step,
    /// with a note that says so (DEV-2219).
    fn ci_unsuccessful_jobs(&mut self, gh: &str, dir: &Path, id: u64, attempt: u64) -> Result<Option<UnsuccessfulJobs>, Stop> {
        let args = ["run", "view", &id.to_string(), "--json", "jobs", "--jq", CI_JOBS_FILTER, "--attempt", &attempt.to_string()];
        let Ok((true, output)) = self.gh(gh, dir, &args, Some(Duration::from_secs(60)))? else {
            return Ok(None);
        };
        let Ok(all) = serde_json::from_str::<Vec<GhJob>>(output.trim()) else {
            return Ok(None);
        };
        let unsuccessful = all.into_iter().filter(|job| !matches!(job.conclusion.as_str(), "success" | "skipped" | "neutral"));
        let (waiting, ended): (Vec<_>, Vec<_>) = unsuccessful.partition(|job| job.conclusion == "cancelled" && job.steps == 0);
        let mut jobs = UnsuccessfulJobs::default();
        for mut job in ended {
            if job.conclusion == "failure" && job.steps == 0 {
                job.note = self.ci_job_note(gh, dir, job.database_id)?;
            }
            if job.note.as_deref().is_some_and(|note| note.contains(CI_NOT_STARTED_NOTE)) {
                jobs.refused.push(job);
            } else {
                jobs.failed.push(job);
            }
        }
        let alone = jobs.failed.is_empty() && jobs.refused.is_empty();
        for job in waiting {
            if alone || self.ci_job_note(gh, dir, job.database_id)?.is_some_and(|note| note.contains(CI_NO_RUNNER_NOTE)) {
                jobs.no_runner.push(job);
            } else {
                jobs.never_started.push(job);
            }
        }
        Ok(Some(jobs))
    }

    /// GitHub's notes on job `id`, on one line; `None` when it has none or
    /// GitHub doesn't answer.
    fn ci_job_note(&mut self, gh: &str, dir: &Path, id: u64) -> Result<Option<String>, Stop> {
        let path = format!("repos/{{owner}}/{{repo}}/check-runs/{id}/annotations");
        let notes = self.gh(gh, dir, &["api", &path, "--jq", ".[].message"], Some(Duration::from_secs(60)))?;
        Ok(match notes {
            Ok((true, output)) => Some(output.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|note| !note.is_empty()),
            Ok((false, _)) | Err(_) => None,
        })
    }

    /// The tail of the failed jobs' log of `attempt` of run `id`.
    fn ci_failed_log(&mut self, gh: &str, dir: &Path, id: u64, attempt: u64) -> Result<String, Stop> {
        let (id, attempt) = (id.to_string(), attempt.to_string());
        Ok(match self.gh(gh, dir, &["run", "view", &id, "--log-failed", "--attempt", &attempt], Some(Duration::from_secs(120)))? {
            Ok((true, output)) => last_lines(&output, CI_LOG_LINES),
            Ok((false, output)) => format!("(`gh run view {id} --log-failed --attempt {attempt}` failed: {})", last_lines(&output, 3)),
            Err(err) => format!("(`gh run view {id} --log-failed --attempt {attempt}` could not run: {err})"),
        })
    }

    /// Report `checks` failed on the run, and hand off with `why`.
    fn ci_failed(&mut self, checks: &[&str], url: &str, why: String) -> Stop {
        for check in checks {
            self.checks.push(ReportCheck {
                command: (*check).to_string(),
                result: "failed".to_string(),
                reason: Some(format!("on CI: {url}")),
                ..ReportCheck::default()
            });
        }
        hand_off(why)
    }

    /// Run the GitHub CLI in `dir`, without prompts.
    fn gh(&self, gh: &str, dir: &Path, args: &[&str], limit: Option<Duration>) -> Result<Result<(bool, String), String>, Stop> {
        let mut cmd = Command::new(gh);
        cmd.args(args).current_dir(dir).env("GH_PROMPT_DISABLED", "1").env("GH_NO_UPDATE_NOTIFIER", "1").env("NO_COLOR", "1");
        crate::utils::git::clear_repository_env(&mut cmd);
        run_process(Some(self.job_id), cmd, limit, None)
    }

    /// `git push ...` in `dir`, without prompts.
    fn push_ref(&self, dir: &Path, args: &[&str]) -> Result<Result<(bool, String), String>, Stop> {
        run_process(Some(self.job_id), push_command(dir, args), Some(crate::utils::git::GIT_LONG_TIMEOUT), None)
    }

    /// Wait `duration`, unless the job is cancelled meanwhile.
    fn pause(&self, duration: Duration) -> Result<(), Stop> {
        pause(self.job_id, duration)
    }

    /// Take the machine's check lock for this round's checks (DEV-784),
    /// `agent.merge.check_cores` of it (DEV-1078), and note whether the
    /// checks' own scripts are to be told it is held. Under a
    /// run that holds it already (`LOTAR_CHECK_LOCK_HELD=1`) the checks run
    /// in it; when the port can't be opened, without it. The merge comment
    /// says how long the merge waited, or that it ran without it (DEV-797).
    /// The round's checks get the limits of `lotar agent check-lock`
    /// (DEV-1161), one hold from now, also without a lock of their own (DEV-1190).
    fn check_lock(&mut self, worktree: &Path) -> Result<(), Stop> {
        let held = self.take_check_lock(worktree);
        if !matches!(held, Err(Stop::Cancelled)) {
            self.start_watch();
        }
        self.lock_held = held?;
        if !super::upgrade_wait::begin_checks(self.job_id) {
            return self.leave_checks_to_the_upgrade();
        }
        Ok(())
    }

    /// This process exits for an upgrade once the merges that check already
    /// are done: wait for that exit without the check lock and the merge
    /// slot, which those merges may need, instead of beginning checks it
    /// would cut off (DEV-2523). Ends only when the job is cancelled.
    fn leave_checks_to_the_upgrade(&mut self) -> Result<(), Stop> {
        self.lock = None;
        self.watch = None;
        super::free_merge_slot(self.job_id);
        self.progress("lotar was upgraded: this merge's checks start in the next lotar process, once this one exits");
        loop {
            self.pause(Duration::from_secs(1))?;
        }
    }

    /// What a check's scripts are told about the check lock (DEV-784).
    fn check_env(&self) -> &'static [(&'static str, &'static str)] {
        if self.lock_held { &[(crate::services::agent_env::CHECK_LOCK_HELD, "1")] } else { &[] }
    }

    /// The limits of one run of the checks, from now.
    fn start_watch(&mut self) {
        let line = self.lock.as_ref().map(|lock| lock.line());
        self.watch = Some(if crate::services::check_gate::gate().gates_merges() {
            Watch::new(Limits::from_env(), line)
        } else {
            Watch::without_lock(Limits::from_env())
        });
    }

    fn take_check_lock(&mut self, worktree: &Path) -> Result<bool, Stop> {
        let holder = format!(
            "lotar's merge checks of {} in {} (pid {}), since {}",
            self.ticket_id,
            worktree.display(),
            std::process::id(),
            jiff::Timestamp::now().strftime("%H:%M UTC")
        );
        match crate::services::check_gate::gate()
            .for_job(self.job_id, self.tasks_dir, self.ticket_id, self.settings.check_cores, &holder, &|line| self.progress(line))
        {
            ForJob::Held(lock, waited) => {
                if let Some((held_by, waited)) = waited {
                    self.done.push(format!("Waited {} for the machine's check lock, held by {held_by}", crate::services::text::duration_text(waited)));
                }
                self.lock = Some(lock);
                Ok(true)
            }
            ForJob::HeldAbove => Ok(true),
            ForJob::Unavailable(why) => {
                let note = format!("Ran the checks without the machine's check lock: {why}");
                self.progress(&note);
                self.done.push(note);
                Ok(false)
            }
            ForJob::Cancelled => Err(Stop::Cancelled),
            ForJob::TimedOut(why) => Err(hand_off(why)),
            #[cfg(any(test, not(feature = "machine")))]
            ForJob::Open => Ok(false),
        }
    }

    /// [`Self::amend_tasks`] right after the fast-forward from `landed_on`.
    /// When it pauses, the note for the retry is left, and rules the merge
    /// changed are trusted now: lotar's merge doesn't start in an untrusted
    /// repository.
    fn amend_landed(&mut self, merged: &str, landed_on: &str, trusted_before: bool) -> Result<(), Stop> {
        let result = self.amend_tasks(merged);
        if matches!(result, Err(Stop::Pause(_))) {
            self.trust(trusted_before)?;
            landing::note_unfinished_landing(&self.repo_root, &self.branch, landed_on).map_err(|err| hand_off(err.to_string()))?;
            self.landed = landed_commits(&self.repo_root, landed_on);
        }
        result
    }

    /// Comment what a merge that pauses after landing did: its retry names
    /// only the steps left.
    fn comment_pause(&self, why: &str) {
        let steps = self.done.iter().map(|step| format!("\n- {step}")).collect::<String>();
        let text = format!(
            "`{}` is in `{}`, but the merge pauses before its last steps, which it takes once the queue runs again: {}\n{steps}",
            self.branch,
            self.main,
            sentence(why)
        );
        let report = CommentReport { commits: self.landed.clone(), checks: self.checks.clone(), ..CommentReport::default() };
        super::comment_merge(self.job_id, self.tasks_dir, self.ticket_id, &Summary { text, report, ci_note: None });
    }

    /// Amend the main checkout's pending ticket changes into the commit
    /// just merged while it is still main's tip and unpushed: they belong to
    /// no ticket (owner 2026-11-12, the merge prompt's step 4; DEV-1393).
    /// The work is landed and checked by then, so an amend that fails, such
    /// as on the repository's commit hook, doesn't stop the merge (DEV-1660).
    fn amend_tasks(&mut self, merged: &str) -> Result<(), Stop> {
        let Some(tasks) = self.tasks_in_repo() else {
            return Ok(());
        };
        let root = self.repo_root.clone();
        if git(&root, &["status", "--porcelain", "--", &tasks]).map_err(hand_off)?.is_empty() || rev_parse(&root, "HEAD").as_deref() != Some(merged) {
            return Ok(());
        }
        if head_is_pushed(&root).map_err(hand_off)? {
            self.done.push(format!("Left pending `{tasks}` changes in the working tree: `{}` is already pushed", short(merged)));
            return Ok(());
        }
        // Another process may commit while lotar waits for its `index.lock`:
        // the amend must never rewrite that commit (DEV-1754).
        let still_tip =
            || -> AgentResult<()> { if rev_parse(&root, "HEAD").as_deref() == Some(merged) { Ok(()) } else { Err("another commit landed meanwhile".into()) } };
        // The index before the amend: what someone else staged stays staged
        // when it fails.
        let mut staged = None;
        let mut added_to_index = false;
        let mut amend = || -> Result<AgentResult<()>, Stop> {
            let added = when_unlocked(self.job_id, &root, INDEX_LOCK_LIMIT, || {
                still_tip()?;
                staged = Some(git(&root, &["write-tree"])?);
                git(&root, &["add", "--all", "--", &tasks])
            })?;
            if let Err(err) = added {
                return Ok(Err(err));
            }
            added_to_index = true;
            when_unlocked(self.job_id, &root, INDEX_LOCK_LIMIT, || {
                still_tip()?;
                git(&root, &["commit", "--quiet", "--amend", "--no-edit", "--", &tasks]).map(|_| ())
            })
        };
        if let Err(err) = amend()? {
            // A cancelled job doesn't leave them staged (DEV-2493).
            let _patience = (added_to_index && crate::utils::spawn::stopped()).then(crate::utils::spawn::StartPatience::despite_stop);
            let err = err.to_string();
            let failed = format!("amending the pending `{tasks}` changes into `{}` failed", short(merged));
            // Broken signing or a full disk stops the next commit too, and a
            // moved tip isn't the commit the checks passed on.
            let moved = rev_parse(&root, "HEAD").as_deref() != Some(merged);
            let pauses = !moved && super::pauses_on(self.job_id, &err);
            if moved || (!pauses && super::pause_cause_in([err.as_str()]).is_some()) {
                return Err(hand_off(format!("{failed}: {err}")));
            }
            let unstaged = match staged {
                Some(tree) => when_unlocked(self.job_id, &root, INDEX_LOCK_LIMIT, || git(&root, &["reset", "--quiet", &tree, "--", &tasks]))?,
                None => Ok(String::new()),
            };
            let still_staged = unstaged.err().map(|err| format!(" Unstaging them failed, so they are still staged: {err}.")).unwrap_or_default();
            if pauses {
                return Err(Stop::Pause(format!("{failed}.{still_staged} {err}")));
            }
            self.done.push(format!(
                "Kept the merged commit as it was: {failed}, so they stay in the working tree.{still_staged} The end of the output:\n```\n{}\n```",
                last_lines(&err, OUTPUT_TAIL_LINES)
            ));
            return Ok(());
        }
        self.done.push(format!("Amended the pending `{tasks}` changes into the merged commit: `{}`", short(&rev_parse(&root, "HEAD").unwrap_or_default())));
        Ok(())
    }

    /// The tasks directory's path in the repository; `None` when it isn't a
    /// folder in it.
    fn tasks_in_repo(&self) -> Option<String> {
        let tasks = std::path::absolute(self.tasks_dir).ok()?;
        let tasks = tasks.strip_prefix(&self.repo_root).ok()?.to_string_lossy().to_string();
        (!tasks.is_empty()).then_some(tasks)
    }

    /// Trust the merged rules and agent profiles again (owner 2026-11-11),
    /// when the repository was trusted before the merge changed them.
    fn trust(&mut self, trusted_before: bool) -> Result<(), Stop> {
        if TrustService::state(self.tasks_dir).allows_commands() {
            return Ok(());
        }
        if !trusted_before {
            self.done.push(
                "The merge changed rules, agent profiles or `agent.merge` of a repository that wasn't trusted: lotar didn't run `lotar trust`".to_string(),
            );
            return Ok(());
        }
        TrustService::trust_again(self.tasks_dir)
            .map_err(|err| hand_off(format!("trusting the repository again failed after the merge changed rules, agent profiles or `agent.merge`: {err}")))?;
        self.done.push("The merge changed rules, agent profiles or `agent.merge`: trusted them again".to_string());
        for run in crate::services::automation_service::AutomationService::rerun_skipped_runs(self.tasks_dir) {
            let what = if run.result == "rule_changed" { "not run, its run command changed" } else { run.result };
            self.done.push(format!("Rule '{}' skipped on {} while untrusted: {what}", run.rule, run.ticket));
        }
        Ok(())
    }

    /// Main's unpushed commits up to `main_before` that aren't this ticket's,
    /// as `<hash> <subject>`. One it landed in an earlier round is its own.
    fn others_unpushed(&self, main_before: &str) -> Result<Vec<String>, Stop> {
        let commits = git(&self.repo_root, &["log", "--format=%h %s", &format!("@{{u}}..{main_before}")]).map_err(hand_off)?;
        Ok(commits.lines().filter(|line| !names_ticket(subject_of(line), self.ticket_id)).map(str::to_string).collect())
    }

    /// The tickets whose merges in other lotar processes account for every
    /// one of `others`; `None` when one has no such merge. A merge in this
    /// process can't be pushing: this one holds the merge slot. Another
    /// process's can: an older lotar's, which records no slot, or one whose
    /// end rules push.
    fn merges_pushing(&self, others: &[String]) -> Option<Vec<String>> {
        if others.is_empty() {
            return None;
        }
        let running: Vec<String> = crate::services::agent_active_jobs::list_all()
            .iter()
            .filter(|(_, job)| job.merge && job.owner_pid != std::process::id())
            .filter(|(dir, _)| dir.as_deref().is_some_and(|dir| super::dispatch::shares_merge_slot(self.tasks_dir, dir)))
            .map(|(_, job)| job.ticket_id.clone())
            .collect();
        let mut tickets =
            others.iter().map(|line| running.iter().find(|ticket| names_ticket(subject_of(line), ticket)).cloned()).collect::<Option<Vec<_>>>()?;
        tickets.sort();
        tickets.dedup();
        Some(tickets)
    }

    /// What the unpushed commit `line` (`<hash> <subject>`) of another ticket
    /// means for the push. `left` are the commits earlier merges left
    /// unpushed. Its subject has to start with the ID of a ticket whose project
    /// lists its `issue.done_states`; what can't be read is stuck, and a status
    /// that counts as done only by inference isn't enough.
    fn standing(&self, line: &str, left: &[String]) -> Standing {
        if line.split_once(' ').is_some_and(|(hash, _)| left.iter().any(|commit| commit.starts_with(hash))) {
            return Standing::Pushable;
        }
        let Some(id) = leading_ticket(subject_of(line)) else {
            return Standing::Stuck;
        };
        let ticket = id.canonical();
        let Some((root, config)) = super::ticket_root_config(self.tasks_dir, &ticket) else {
            return Standing::Stuck;
        };
        let Some(done) = super::ticket_done_state(self.tasks_dir, &ticket).filter(|_| config.issue_done_states.is_some()) else {
            return Standing::Stuck;
        };
        let dirs = [self.tasks_dir, root.as_path()];
        let has_job = dirs.iter().any(|dir| agent_job_states(dir).iter().any(|(other, _)| TaskId::parse(other).is_ok_and(|other| other.same_in_any_case(&id))));
        let queue_read = dirs.iter().all(|dir| AgentQueueService::list_pending(dir).is_ok());
        match (done, has_job) {
            (false, true) => Standing::InWork(ticket),
            (true, false) if queue_read => Standing::Pushable,
            (false, false) if queue_read => Standing::Idle(ticket, root),
            _ => Standing::Stuck,
        }
    }

    /// The tickets that keep main unpushed because they are still being worked
    /// on; none when each of main's unpushed commits of others can be pushed.
    /// A hand-off when one can't and nobody works on its ticket. A ticket whose
    /// last job ended just now gets time for its next one first.
    fn tickets_in_work(&mut self, main_before: &str) -> Result<Vec<String>, Stop> {
        let since = std::time::Instant::now();
        let mut deadlines = std::collections::HashMap::new();
        let mut waited_for: Option<String> = None;
        loop {
            let others = self.others_unpushed(main_before)?;
            let left = left_unpushed(&self.repo_root)?;
            let (mut in_work, mut idle, mut stuck) = (Vec::new(), Vec::new(), false);
            for line in &others {
                match self.standing(line, &left) {
                    Standing::Pushable => {}
                    Standing::InWork(ticket) => in_work.push(ticket),
                    Standing::Idle(ticket, root) => {
                        let until = *deadlines.entry(ticket.clone()).or_insert_with(|| next_job_deadline(&root, &ticket));
                        stuck |= until.is_none_or(|until| jiff::Timestamp::now() >= until);
                        idle.push(ticket);
                    }
                    Standing::Stuck => stuck = true,
                }
            }
            if stuck || idle.is_empty() {
                let waited =
                    waited_for.take().map(|tickets| format!("Waited {} for the next job of {tickets}", crate::services::text::duration_text(since.elapsed())));
                self.done.extend(waited);
            }
            if stuck {
                return Err(hand_off(format!(
                    "`{}` holds unpushed commits that aren't this merge's, so lotar didn't push:\n```\n{}\n```",
                    self.main,
                    first_lines(&others.join("\n"), 10)
                )));
            }
            if idle.is_empty() {
                in_work.sort();
                in_work.dedup();
                return Ok(in_work);
            }
            idle.sort();
            idle.dedup();
            let tickets = idle.join(", ");
            if waited_for.as_ref() != Some(&tickets) {
                let limit = crate::services::text::duration_text(NEXT_JOB_LIMIT);
                self.progress(&format!("Waiting up to {limit} for the next job of {tickets}: the last one ended just now"));
                waited_for = Some(tickets);
            }
            self.pause(OTHERS_PUSH_POLL)?;
        }
    }

    /// Leave main unpushed while `tickets` are still being worked on: the last
    /// of their merges pushes it, with this merge's commits, which are noted
    /// for it and for the merges until then.
    fn leave_unpushed(&mut self, main_before: &str, tickets: &[String]) -> Result<(), Stop> {
        let others = self.others_unpushed(main_before)?;
        let commits = git(&self.repo_root, &["log", "--format=%h %s", "@{u}..HEAD"]).map_err(hand_off)?;
        let ours = commits.lines().filter(|line| !others.iter().any(|other| other == line));
        for hash in ours.filter_map(|line| line.split_once(' ')).map(|(hash, _)| hash) {
            landing::note_left_unpushed(&self.repo_root, hash).map_err(|err| hand_off(format!("noting that `{hash}` stays unpushed failed: {err}")))?;
        }
        let (are, merge) = if tickets.len() == 1 { ("is", "its merge pushes") } else { ("are", "the last of their merges pushes") };
        self.done.push(format!(
            "`{}` stays unpushed: {} {are} still being worked on; {merge} these commits:\n```\n{commits}\n```",
            self.main,
            tickets.join(", ")
        ));
        Ok(())
    }

    /// Push only finished work (owner 2026-11-12): a clean main checkout
    /// whose unpushed commits are this ticket's or [pushable](Self::standing)
    /// ones of others, after a wait for merges in other lotar processes that
    /// still push theirs (DEV-1792). Main stays unpushed while a ticket with
    /// an unpushed commit is still being worked on (DEV-2285). Untracked files
    /// can't be in the pushed commits, so they don't count (DEV-1199), and neither
    /// do ticket changes, which other sessions write at any time (DEV-1659).
    fn push(&mut self, main_before: &str) -> Result<(), Stop> {
        let root = self.repo_root.clone();
        // Without an upstream there is nothing to compare; the step below says so.
        if git(&root, &["rev-parse", "--verify", "--quiet", "@{u}"]).is_ok() {
            let pushing = || Ok(self.merges_pushing(&self.others_unpushed(main_before)?));
            let waited = wait_for_pushes(self.job_id, OTHERS_PUSH_LIMIT, pushing, &|line| self.progress(line))?;
            self.done.extend(waited);
        }
        if head_is_pushed(&root).map_err(hand_off)? {
            landing::forget_pushed(&root);
            let upstream = git(&root, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]).unwrap_or_else(|_| "@{u}".to_string());
            self.done.push(format!("`{}` is already on `{upstream}`: nothing to push", self.main));
            return Ok(());
        }
        let tasks = self.tasks_in_repo();
        let but_tasks = tasks.as_ref().map(|tasks| format!(":(top,exclude,literal){tasks}"));
        let mut status = vec!["status", "--porcelain", "--untracked-files=no", "--", "."];
        status.extend(but_tasks.as_deref());
        let changes = git(&root, &status).map_err(hand_off)?;
        if !changes.is_empty() {
            return Err(hand_off(format!("the main checkout has uncommitted changes, so lotar didn't push:\n```\n{}\n```", first_lines(&changes, 10))));
        }
        if let Some(tasks) = tasks {
            let pending = git(&root, &["status", "--porcelain", "--untracked-files=all", "--", &format!(":(top,literal){tasks}")]).map_err(hand_off)?;
            if !pending.is_empty() {
                self.done.push(format!("Left pending `{tasks}` changes in the working tree for the next commit:\n```\n{}\n```", first_lines(&pending, 10)));
            }
        }
        let upstream = git(&root, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])
            .map_err(|_| hand_off(format!("`{}` has no upstream, so lotar didn't push", self.main)))?;
        let in_work = self.tickets_in_work(main_before)?;
        if !in_work.is_empty() {
            return self.leave_unpushed(main_before, &in_work);
        }
        let ours = git(&root, &["rev-list", "@{u}..HEAD"]).map_err(hand_off)?;
        let others = self.others_unpushed(main_before)?;
        let waits = |pid| crate::services::check_gate::gate().waits_below(pid);
        let note = push_head(Some(self.job_id), &root, Limits::for_push(), &waits, &|line| self.progress(line))?;
        landing::forget_pushed(&root);
        let count = ours.lines().count();
        let note = note.unwrap_or_default();
        self.done.push(format!("Pushed {count} commit{} to `{upstream}`{note}", if count == 1 { "" } else { "s" }));
        if !others.is_empty() {
            self.done.push(format!("The push included commits of other tickets:\n```\n{}\n```", others.join("\n")));
        }
        Ok(())
    }

    /// For a ticket with finding keys: the finding check must no longer
    /// list any of them. It runs once per key; a bundle (DEV-800) has several.
    fn finding_check(&mut self) -> Result<(), Stop> {
        let Some(command) = self.settings.finding_check.as_deref().map(str::trim).filter(|command| !command.is_empty()) else {
            return Ok(());
        };
        let storage = crate::storage::manager::Storage::new(self.tasks_dir);
        let keys = crate::services::task_service::TaskService::get(&storage, self.ticket_id, None)
            .ok()
            .and_then(|task| crate::utils::custom_fields::extract_value_strings(&task.custom_fields, crate::utils::custom_fields::FINDING_FIELD))
            .unwrap_or_default();
        let root = self.repo_root.clone();
        for key in keys.iter().map(|key| key.trim()).filter(|key| !key.is_empty()) {
            self.progress(&format!("Running the finding check `{command}` for `[{key}]`"));
            let mut watch = Watch::without_lock(Limits::from_env());
            let check = shell_command(&check_sandbox::wrapped(self.sandbox.as_ref(), command), &root, &[("LOTAR_FINDING", key)]);
            let ran = run_process_status(Some(self.job_id), check, None, Some(&mut watch), None)?;
            let listed = format!("[{key}]");
            // A health check exits 0 or 1 (findings left) and prints its
            // findings; any other exit, or no output, is a check that didn't
            // run, never a fixed finding (DEV-1201).
            let ran = ran.and_then(|(status, output)| match status.code() {
                Some(0 | 1) if !output.trim().is_empty() => Ok(output),
                Some(code @ (0 | 1)) => Err(format!("it exited with {code} without output")),
                Some(code) => Err(format!("it exited with {code}:\n```\n{}\n```", last_lines(&output, OUTPUT_TAIL_LINES))),
                None => Err(format!("it was ended by a signal:\n```\n{}\n```", last_lines(&output, OUTPUT_TAIL_LINES))),
            });
            match ran {
                Ok(output) if !output.contains(&listed) => {
                    self.checks.push(ReportCheck { command: command.to_string(), result: "passed".to_string(), ..ReportCheck::default() });
                    self.done.push(format!("The finding check `{command}` no longer lists `{listed}`"));
                }
                Ok(output) => {
                    self.checks.push(ReportCheck {
                        command: command.to_string(),
                        result: "failed".to_string(),
                        reason: Some(format!("still lists {listed}")),
                        ..ReportCheck::default()
                    });
                    let line = output.lines().find(|line| line.contains(&listed)).unwrap_or_default().trim();
                    return Err(hand_off(format!("the finding check `{command}` still lists `{listed}`: {line}")));
                }
                Err(err) => {
                    self.checks.push(ReportCheck {
                        command: command.to_string(),
                        result: "failed".to_string(),
                        reason: Some("could not run".to_string()),
                        ..ReportCheck::default()
                    });
                    return Err(hand_off(format!("the finding check `{command}` could not run or finish: {err}")));
                }
            }
        }
        Ok(())
    }

    fn progress(&self, message: &str) {
        progress(self.job_id, message);
    }
}

fn progress(job_id: &str, message: &str) {
    update_job(job_id, |state| {
        record_and_emit(state, "agent_job_progress", Some(message.to_string()));
    });
}

/// Wait `duration`, unless job `job_id` is cancelled meanwhile.
fn pause(job_id: &str, duration: Duration) -> Result<(), Stop> {
    let until = std::time::Instant::now() + duration;
    while std::time::Instant::now() < until {
        if should_stop_job(job_id) {
            return Err(Stop::Cancelled);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// What another ticket's unpushed commit means for the push.
enum Standing {
    /// Its ticket is finished, or its own merge left the push to a later one.
    Pushable,
    /// Its ticket isn't done and has a running or waiting job.
    InWork(String),
    /// Its ticket, in this tasks root, isn't done and has no job.
    Idle(String, PathBuf),
    /// Neither finished nor being worked on, or it can't be told.
    Stuck,
}

fn left_unpushed(root: &Path) -> Result<Vec<String>, Stop> {
    let commits = git(root, &["for-each-ref", "--format=%(objectname)", landing::UNPUSHED_REFS]).map_err(hand_off)?;
    Ok(commits.lines().map(str::to_string).collect())
}

/// Until when `ticket` may get its next job, by the end of its last one in the
/// job logs; `None` without one.
fn next_job_deadline(tasks_dir: &Path, ticket: &str) -> Option<jiff::Timestamp> {
    let ended = super::saved_job_summaries(tasks_dir)
        .into_iter()
        .filter(|job| crate::storage::identity::aliases_match(&job.header.ticket_id, ticket))
        .filter_map(|job| crate::utils::time::parse_rfc3339(&job.status.as_ref()?.at).ok())
        .max()?;
    ended.checked_add(NEXT_JOB_LIMIT).ok()
}

/// Wait while `pushing` names tickets whose merges still push, for up to
/// `limit`: the comment's line about the wait, `None` without one.
fn wait_for_pushes(job_id: &str, limit: Duration, pushing: impl Fn() -> Result<Option<Vec<String>>, Stop>, say: &dyn Fn(&str)) -> Result<Option<String>, Stop> {
    let since = std::time::Instant::now();
    let mut waited_for = None;
    while let Some(tickets) = pushing()? {
        let tickets = tickets.join(", ");
        if waited_for.as_ref() != Some(&tickets) {
            say(&format!("Waiting up to {} for the merge of {tickets} to push", crate::services::text::duration_text(limit)));
            waited_for = Some(tickets);
        }
        if since.elapsed() >= limit {
            break;
        }
        pause(job_id, OTHERS_PUSH_POLL.min(limit))?;
    }
    Ok(waited_for.map(|tickets| format!("Waited {} for the merge of {tickets} to push", crate::services::text::duration_text(since.elapsed()))))
}

/// With `push`, the commit below the oldest of `ticket_id`'s unpushed
/// commits on main: a merge landed them and ended before its push, such as
/// when lotar exited (DEV-1845) or the push was refused (DEV-1870). `None`
/// when none is left, and without an upstream.
pub(super) fn unpushed_landing(settings: &AgentMergeConfig, root: &Path, ticket_id: &str) -> Option<String> {
    if !settings.push {
        return None;
    }
    let commits = git(root, &["log", "--format=%H %s", "@{u}..HEAD"]).ok()?;
    let oldest = commits.lines().rfind(|line| names_ticket(subject_of(line), ticket_id))?;
    rev_parse(root, &format!("{}^", oldest.split_once(' ')?.0))
}

/// The subject in a `<hash> <subject>` line.
fn subject_of(line: &str) -> &str {
    line.split_once(' ').map_or("", |(_, subject)| subject)
}

/// Whether a commit's subject starts with the ticket's ID: `DEV-1 Title`,
/// `DEV-1: ...`, `DEV-1-fix`, not `DEV-10`.
fn names_ticket(subject: &str, ticket_id: &str) -> bool {
    subject.get(..ticket_id.len()).is_some_and(|start| start.eq_ignore_ascii_case(ticket_id))
        && !subject[ticket_id.len()..].starts_with(|ch: char| ch.is_ascii_alphanumeric())
}

/// The ticket ID a commit's subject starts with, as [`names_ticket`] reads it.
fn leading_ticket(subject: &str) -> Option<TaskId> {
    let ends = subject.char_indices().filter(|(_, ch)| !ch.is_ascii_alphanumeric()).map(|(at, _)| at).chain([subject.len()]);
    ends.map(|end| &subject[..end]).find_map(|start| TaskId::parse(start).ok())
}

/// Fast-forward the main checkout to `branch`, waiting for another git
/// process's `index.lock` ([`when_unlocked`]): main's commit before it. A
/// cancelled job leaves main as it is.
pub(super) fn fast_forward(job_id: &str, root: &Path, branch: &str) -> Result<AgentResult<Option<String>>, Stop> {
    let merged = when_unlocked(job_id, root, INDEX_LOCK_LIMIT, || {
        let before = rev_parse(root, "HEAD");
        // Asked after the look at main, whose wait the cancel may have ended (DEV-2493).
        if should_stop_job(job_id) {
            return Ok(Err(Stop::Cancelled));
        }
        git(root, &["merge", "--ff-only", "--quiet", branch])?;
        Ok(Ok(before))
    })?;
    Ok(match merged {
        Ok(before) => Ok(before?),
        Err(err) => Err(err),
    })
}

/// Run `step`, which runs git in `root`, again while git refuses it because
/// another process holds the checkout's `index.lock`, for up to `limit`
/// (DEV-1754). The lock is never removed: when it stays, the error says how
/// old it is. Any other error is answered at once.
fn when_unlocked<T>(job_id: &str, root: &Path, limit: Duration, mut step: impl FnMut() -> AgentResult<T>) -> Result<AgentResult<T>, Stop> {
    let mut wait: Option<(PathBuf, std::time::Instant)> = None;
    loop {
        let err = match step() {
            Err(err) if refused_by_index_lock(&err.to_string()) => err,
            result => return Ok(result),
        };
        let (lock, since) = match &wait {
            Some(wait) => wait,
            None => {
                let Ok(lock) = git(root, &["rev-parse", "--path-format=absolute", "--git-path", "index.lock"]) else {
                    return Ok(Err(err));
                };
                progress(job_id, &format!("Waiting up to {} for another git process to release `{lock}`", crate::services::text::duration_text(limit)));
                wait.insert((PathBuf::from(lock), std::time::Instant::now()))
            }
        };
        if since.elapsed() >= limit {
            let age = std::fs::metadata(lock).and_then(|meta| meta.modified()).ok().and_then(|at| at.elapsed().ok());
            let state = match age {
                Some(age) => format!("`{}` is {} old, and lotar left it alone", lock.display(), crate::services::text::duration_text(age)),
                None => format!("`{}` is gone now", lock.display()),
            };
            return Ok(Err(format!("{err}\nlotar waited {} for the lock: {state}", crate::services::text::duration_text(limit)).into()));
        }
        pause(job_id, INDEX_LOCK_POLL)?;
        while lock.exists() && since.elapsed() < limit {
            pause(job_id, INDEX_LOCK_POLL)?;
        }
    }
}

/// Whether git's error output says that another process holds `index.lock`,
/// not that git may not write there (a sandbox).
fn refused_by_index_lock(err: &str) -> bool {
    err.lines().any(|line| line.contains("index.lock'") && line.contains("File exists"))
}

/// `git` in `dir`: its trimmed output, or its error output.
fn git(dir: &Path, args: &[&str]) -> AgentResult<String> {
    run_git(dir, args).map_err(|err| git_failure(args, err))
}

/// [`git`] for a caller that needs to know whether git ran at all.
fn run_git(dir: &Path, args: &[&str]) -> Result<String, GitError> {
    use crate::utils::git::{GIT_RETRY_TIMEOUT, GitOpts, git_out};
    let out = git_out(dir, args, GitOpts { no_editor: true, retry: Some(GIT_RETRY_TIMEOUT), ..GitOpts::default() })?;
    Ok(out.trim().to_string())
}

/// Why `git <args>` failed, as the ticket's comment quotes it.
fn git_failure(args: &[&str], err: GitError) -> crate::errors::AgentError {
    match err {
        GitError::Run(err) => format!("git {}: {err}", args.join(" ")).into(),
        // May be a commit hook's output.
        GitError::Failed(text) => without_colour_codes(&text, false).into(),
    }
}

/// Why the main checkout's branch is unknown. `git symbolic-ref --quiet` says
/// nothing on a detached HEAD; anything else is git's own failure, such as one
/// that couldn't start (DEV-2486).
fn no_main_branch(err: &str) -> String {
    if err.is_empty() { "the main checkout is on no branch".to_string() } else { format!("the main checkout's branch can't be read: {err}") }
}

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

fn first_lines(text: &str, count: usize) -> String {
    text.lines().take(count).collect::<Vec<_>>().join("\n")
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<_> = text.trim_end().lines().collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

/// Whether `HEAD` is already reachable from the current branch's upstream
/// (`@{u}..HEAD` is empty; DEV-1393). Branches without an upstream return
/// `false`.
fn head_is_pushed(root: &Path) -> AgentResult<bool> {
    if git(root, &["rev-parse", "--verify", "--quiet", "@{u}"]).is_err() {
        return Ok(false);
    }
    Ok(git(root, &["rev-list", "-n", "1", "@{u}..HEAD"])?.is_empty())
}

/// Push the main checkout's branch, each try within `limits`, as a check
/// (DEV-2228): a hook that is slow but works goes on. Time a process
/// of the push `waits` for the check lock doesn't count (DEV-1673). A try
/// that runs past them is stopped with its hook's processes. After a failed
/// try, however it ended, the remote is asked: when it has the commit, it is
/// pushed; when it has commits the local branch lacks, a second try can't
/// help; else the push is tried once more (DEV-1709). What the comment says
/// about a try that failed, with the file that holds all it printed (DEV-2220).
fn push_head(job_id: Option<&str>, root: &Path, limits: Limits, waits: &dyn Fn(u32) -> bool, progress: &dyn Fn(&str)) -> Result<Option<String>, Stop> {
    let mut first: Option<FailedPush> = None;
    loop {
        let Some(failed) = push_once(job_id, root, limits, waits)? else {
            return Ok(
                first.map(|first| format!(" (on the second try; the first {}); the first try {}", first.why, first.printed(&[("all of it", &first.file)])))
            );
        };
        let ahead = match ask_remote(job_id, root)? {
            Remote::HasHead => {
                let first =
                    first.map(|first| format!("; the first try {} and {}", first.why, first.printed(&[("all of it", &first.file)]))).unwrap_or_default();
                let file = output_note(&[("its output", &failed.file)]);
                return Ok(Some(format!(" (the push {}, but the remote has the commit){file}{first}", failed.why)));
            }
            Remote::Ahead { upstream, commits } => format!("`{upstream}` has commits the local branch lacks:\n```\n{commits}\n```\n"),
            Remote::Other => String::new(),
        };
        if let Some(first) = first {
            return Err(hand_off(format!(
                "`git push` {} on the first try and {} on the second. {ahead}The second try {}",
                first.why,
                failed.why,
                failed.printed(&[("full output", &failed.file), ("first try", &first.file)])
            )));
        }
        if !ahead.is_empty() {
            return Err(hand_off(format!(
                "`git push` {}, and a second try can't help: {ahead}The push {}",
                failed.why,
                failed.printed(&[("full output", &failed.file)])
            )));
        }
        progress(&format!("`git push` {}: trying once more", failed.why));
        if job_id.is_some_and(should_stop_job) {
            return Err(Stop::Cancelled);
        }
        first = Some(failed);
    }
}

/// A try to push that failed.
struct FailedPush {
    /// How it ended: refused by the hook, the remote or the connection,
    /// stopped at its limits with every process it started, or not run.
    why: String,
    output: String,
    /// Holds all of its output; `None` when it printed nothing or job logs are off.
    file: Option<PathBuf>,
}

impl FailedPush {
    /// The end of what the push and its hook printed, and where `files` are.
    fn printed(&self, files: &[(&str, &Option<PathBuf>)]) -> String {
        let output = last_lines(&self.output, OUTPUT_TAIL_LINES);
        let files = output_note(files);
        if output.is_empty() { format!("printed nothing{files}") } else { format!("printed last{files}:\n```\n{output}\n```") }
    }
}

/// `git push ...` in `dir`, without prompts. Its hooks don't act for the
/// rule or job whose command started this process (DEV-2594).
fn push_command(dir: &Path, args: &[&str]) -> Command {
    let mut push = git_command(dir);
    push.args(args).env("GIT_TERMINAL_PROMPT", "0");
    let mut push = push.into_command();
    crate::job_env::clear_run_vars(&mut push);
    push
}

/// One try to push: `None` when it got through.
fn push_once(job_id: Option<&str>, root: &Path, limits: Limits, waits: &dyn Fn(u32) -> bool) -> Result<Option<FailedPush>, Stop> {
    let (path, copy) = job_id.and_then(|job_id| output_file(job_id, OutputOf::Push)).unzip();
    let tried = try_push(job_id, root, limits, waits, copy);
    let file = keep_output(path, matches!(tried, Ok(Some(_))));
    Ok(tried?.map(|(why, output)| FailedPush { why, output, file }))
}

/// [`push_once`], with all output also in `copy`: how a failed try ended and
/// its output's tail.
fn try_push(
    job_id: Option<&str>,
    root: &Path,
    limits: Limits,
    waits: &dyn Fn(u32) -> bool,
    copy: Option<std::fs::File>,
) -> Result<Option<(String, String)>, Stop> {
    use crate::services::process_runner::Ended;
    use crate::services::text::duration_text;
    let not_run = |err: String| Some((format!("could not run ({err})"), String::new()));
    let running = match start_step(push_command(root, &["push", "--quiet"]), copy) {
        Ok(running) => running,
        Err(err) => return Ok(not_run(err.to_string())),
    };
    // Recorded while it runs, so a takeover ends it should this process die (DEV-1188).
    let _marked = job_id.map(|job_id| MarkedCheck::new(job_id, running.pid()));
    let mut watch = Watch::without_lock(limits);
    let mut looked = std::time::Instant::now();
    let mut watched = looked;
    let mut waited = Duration::ZERO;
    let finished = running.wait(|pid| {
        if job_id.is_some_and(should_stop_job) {
            return Some(Stop::Cancelled);
        }
        let since = looked.elapsed();
        if since < PUSH_WAIT_POLL {
            return None;
        }
        looked = std::time::Instant::now();
        if waits(pid) {
            waited += since;
            watch.skip(since);
            return None;
        }
        if watched.elapsed() < watch.every() {
            return None;
        }
        watched = looked;
        watch.check(pid).map(|ended| {
            let besides = if waited.is_zero() { String::new() } else { format!(", besides {} waiting for the machine's check lock", duration_text(waited)) };
            Stop::HandOff(format!("was stopped {ended}{besides}"))
        })
    });
    Ok(match finished {
        Err(err) => not_run(err.to_string()),
        Ok(finished) => match finished.ended {
            Ended::Exited(status) if status.success() => None,
            Ended::Exited(_) => Some(("was refused".to_string(), quotable(&finished.stdout))),
            Ended::Stopped(Stop::HandOff(why)) => Some((why, quotable(&finished.stdout))),
            Ended::Stopped(stop) => return Err(stop),
        },
    })
}

/// What the upstream branch has after a push that failed.
enum Remote {
    /// `HEAD` is there: the push got through.
    HasHead,
    /// It has commits that `HEAD` lacks, the first of them in `commits`.
    Ahead { upstream: String, commits: String },
    /// Neither, or the remote didn't answer within [`REMOTE_LIMIT`].
    Other,
}

/// Asks the remote itself: a push stopped after its transfer didn't update
/// the tracking branch, and a refused one doesn't say what the remote has.
fn ask_remote(job_id: Option<&str>, root: &Path) -> Result<Remote, Stop> {
    let Ok(branch) = git(root, &["symbolic-ref", "HEAD"]) else { return Ok(Remote::Other) };
    let upstream = git(root, &["for-each-ref", "--format=%(upstream:remotename) %(upstream:remoteref)", &branch]).unwrap_or_default();
    let Some((remote, theirs)) = upstream.split_once(' ').filter(|(remote, theirs)| !remote.is_empty() && !theirs.is_empty()) else {
        return Ok(Remote::Other);
    };
    let mut fetch = git_command(root);
    fetch.args(["fetch", "--quiet", "--no-tags", remote, theirs]).env("GIT_TERMINAL_PROMPT", "0");
    if !matches!(run_process(job_id, fetch.into_command(), Some(REMOTE_LIMIT), None)?, Ok((true, _))) {
        return Ok(Remote::Other);
    }
    if head_is_pushed(root).unwrap_or(false) {
        return Ok(Remote::HasHead);
    }
    let commits = git(root, &["log", "-n", "10", "--format=%h %s", "HEAD..@{u}"]).unwrap_or_default();
    if commits.is_empty() {
        return Ok(Remote::Other);
    }
    let upstream = git(root, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]).unwrap_or_else(|_| "@{u}".to_string());
    Ok(Remote::Ahead { upstream, commits })
}

/// Whether `before..after` changes a lockfile anywhere in the tree.
fn lockfile_changed(dir: &Path, before: &str, after: &str) -> bool {
    before != after
        && git(dir, &["diff", "--name-only", "-z", before, after]).is_ok_and(|files| {
            files.split('\0').any(|file| LOCKFILES.contains(&Path::new(file).file_name().and_then(|name| name.to_str()).unwrap_or_default()))
        })
}

/// `main_before..HEAD` in the main checkout, oldest first.
fn landed_commits(root: &Path, main_before: &str) -> Vec<ReportCommit> {
    git(root, &["log", "--reverse", "--format=%h %s", &format!("{main_before}..HEAD")])
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (hash, subject) = line.split_once(' ').unwrap_or((line, ""));
            (!hash.is_empty()).then(|| ReportCommit { hash: hash.to_string(), what: Some(subject.to_string()), ..ReportCommit::default() })
        })
        .collect()
}

/// The checks the ticket's latest report on `head` names as passed: the
/// fix or rework comment's, when the rebase left its commit unchanged.
fn passed_checks(tasks_dir: &Path, ticket_id: &str, head: &str) -> Vec<String> {
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    let Ok(task) = crate::services::task_service::TaskService::get(&storage, ticket_id, None) else {
        return Vec::new();
    };
    let on_head = |comment: &&TaskComment| {
        comment.report.as_ref().is_some_and(|report| report.commits.iter().any(|commit| commit.hash.len() >= 7 && head.starts_with(commit.hash.as_str())))
    };
    task.comments
        .iter()
        .rev()
        .filter(|comment| !comment.is_deleted())
        .find(on_head)
        .and_then(|comment| comment.report.as_ref())
        .map(|report| report.checks.iter().filter(|check| check.result == "passed").map(|check| check.command.trim().to_string()).collect())
        .unwrap_or_default()
}

/// The checks that keep a merge from landing on the agent's behalf (lotar
/// DEV-793): those a report on the ticket since `since` (the job's start)
/// names failed, lotar's merge hand-off for one, with no later report
/// naming them passed; and those of `required` (the repository's
/// `agent.merge.checks`) no report since names passed, unless the latest
/// report on `head`, the branch's commit, does. The merge agent's turn may
/// have ended while it ran them.
pub(super) fn unpassed_checks(tasks_dir: &Path, ticket_id: &str, since: &str, required: &[String], head: Option<&str>) -> Vec<String> {
    let Ok(since) = crate::utils::time::parse_rfc3339(since) else {
        return Vec::new();
    };
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    let Ok(task) = crate::services::task_service::TaskService::get(&storage, ticket_id, None) else {
        return Vec::new();
    };
    // Each command's latest result since the job started, in first-seen order.
    let mut latest: Vec<(String, bool)> = Vec::new();
    let reports = task
        .comments
        .iter()
        .filter(|comment| crate::utils::time::parse_rfc3339(&comment.date).is_ok_and(|date| date >= since))
        .filter_map(|comment| comment.report.as_ref());
    for check in reports.flat_map(|report| report.checks.iter()) {
        let passed = match check.result.as_str() {
            "passed" => true,
            "failed" => false,
            _ => continue,
        };
        let command = check.command.trim();
        match latest.iter_mut().find(|(seen, _)| seen == command) {
            Some(entry) => entry.1 = passed,
            None => latest.push((command.to_string(), passed)),
        }
    }
    let passed_on_head = head.map(|head| passed_checks(tasks_dir, ticket_id, head)).unwrap_or_default();
    let mut unpassed: Vec<String> = latest.iter().filter(|(_, passed)| !passed).map(|(command, _)| command.clone()).collect();
    for command in required.iter().map(|command| command.trim()).filter(|command| !command.is_empty()) {
        let reported = latest.iter().any(|(seen, _)| seen == command);
        if !reported && !passed_on_head.iter().any(|passed| passed == command) && !unpassed.iter().any(|seen| seen == command) {
            unpassed.push(command.to_string());
        }
    }
    unpassed
}

/// Another repository the ticket names, by a path in its description or
/// comments, whose `branch` holds commits beyond that repository's main
/// checkout branch: lotar's own branch being on main then says nothing
/// about the ticket's work (lotar DEV-677). A branch whose work landed there
/// reworked, such as amended with another file (DEV-1545), or that holds only
/// `dropped` commits (hashes, full or abbreviated, DEV-1353) beyond it, holds
/// none, as `landing::landed_without` says.
pub(super) fn work_elsewhere(tasks_dir: &Path, ticket_id: &str, root: &Path, branch: &str, dropped: &[String]) -> Option<String> {
    named_checkouts(tasks_dir, ticket_id, root)?.into_iter().find_map(|(checkout, main)| {
        let branch_ref = format!("refs/heads/{branch}");
        let ahead = super::landing::commits_off_main(&checkout, tasks_dir, &main, &branch_ref).map(|commits| commits.len());
        match ahead {
            Ok(ahead @ 1..)
                if !super::landing::landed_without(&checkout, tasks_dir, &branch_ref, branch, &super::landing::resolve_commits(&checkout, dropped))
                    .unwrap_or(false) =>
            {
                Some(format!("`{branch}` in `{}` holds {ahead} commit{} beyond its `{main}`", checkout.display(), if ahead == 1 { "" } else { "s" }))
            }
            _ => None,
        }
    })
}

/// Whether a commit named after the ticket is on the main checkout's branch
/// of `root` or of another repository the ticket names. A fix job that
/// wrote nothing leaves none (lotar DEV-680). A commit that changes only
/// attachments holds the ticket's uploads, not its work (DEV-2341); one of
/// other files in the tasks directory, such as its config, counts. `true`
/// when lotar can't tell.
pub(super) fn built_anywhere(tasks_dir: &Path, ticket_id: &str, root: &Path) -> bool {
    let Some(others) = named_checkouts(tasks_dir, ticket_id, root) else {
        return true;
    };
    let attachments = attachments_in_repo(tasks_dir, ticket_id, root);
    let only_uploads = |dir: &Path, commit: &str| {
        attachments.as_deref().is_some_and(|attachments| {
            git(dir, &["show", "--format=", "--name-only", "--no-renames", "--diff-merges=first-parent", "-z", commit]).is_ok_and(|changed| {
                let mut files = changed.split('\0').filter(|file| !file.is_empty()).peekable();
                files.peek().is_some() && files.all(|file| Path::new(file).starts_with(attachments))
            })
        })
    };
    let on_main = |dir: &Path, main: &str| {
        git(dir, &["log", "--format=%H %s", "--regexp-ignore-case", "--fixed-strings", &format!("--grep={ticket_id}"), main]).map(|commits| {
            commits.lines().filter_map(|line| line.split_once(' ')).any(|(commit, subject)| names_ticket(subject, ticket_id) && !only_uploads(dir, commit))
        })
    };
    if on_main(root, "HEAD").unwrap_or(true) {
        return true;
    }
    others.iter().any(|(checkout, main)| on_main(checkout, main).unwrap_or(true))
}

/// The attachments folder's path in the repository at `root`; another
/// repository's is taken to be at the same place. `None` when it is no
/// folder in it.
fn attachments_in_repo(tasks_dir: &Path, ticket_id: &str, root: &Path) -> Option<PathBuf> {
    let config = super::worktree::ticket_config(tasks_dir, ticket_id)?;
    let folder = crate::utils::paths::dir_setting_path(tasks_dir, "attachments_dir", &config.attachments_dir).ok()?;
    crate::utils::git::repo_relative_path(root, &folder).filter(|path| !path.as_os_str().is_empty())
}

/// The main checkouts of the other repositories the ticket names, by a path
/// in its description or comments, with their current branch.
fn named_checkouts(tasks_dir: &Path, ticket_id: &str, root: &Path) -> Option<Vec<(PathBuf, String)>> {
    let storage = crate::storage::manager::Storage::new(tasks_dir);
    let task = crate::services::task_service::TaskService::get(&storage, ticket_id, None).ok()?;
    let ours = crate::utils::git::common_dir(root)?;
    let texts = std::iter::once(task.description.unwrap_or_default()).chain(
        task.comments
            .into_iter()
            .filter(|comment| !comment.is_deleted())
            .flat_map(|comment| std::iter::once(comment.text).chain(comment.report.and_then(|report| report.next))),
    );
    let mut seen = vec![ours];
    let mut checkouts = Vec::new();
    for path in texts.flat_map(|text| named_paths(&text)) {
        let Some(common) =
            path.ancestors().find(|dir| dir.exists()).and_then(crate::utils::git::find_repo_root).and_then(|repo| crate::utils::git::common_dir(&repo))
        else {
            continue;
        };
        if seen.contains(&common) {
            continue;
        }
        seen.push(common.clone());
        let Some(checkout) = common.parent().filter(|_| common.file_name().is_some_and(|name| name == ".git")) else {
            continue;
        };
        let Ok(main) = git(checkout, &["symbolic-ref", "--quiet", "--short", "HEAD"]) else {
            continue;
        };
        checkouts.push((checkout.to_path_buf(), main));
    }
    Some(checkouts)
}

/// The absolute and `~/` paths in `text`.
fn named_paths(text: &str) -> Vec<PathBuf> {
    text.split(|ch: char| ch.is_whitespace() || "`'\"()[]<>,;".contains(ch))
        .map(|token| token.trim_end_matches(['.', ':']))
        .filter(|token| token.starts_with("~/") || token.starts_with('/'))
        .filter_map(crate::services::state_dir::expand_home)
        .collect()
}

/// Run `command` through the shell in `dir`, without LoTaR's own
/// environment: a check that runs lotar must not change this workspace.
/// `watch` ends it past the check lock's limits.
fn run_shell(job_id: &str, command: &str, dir: &Path, env: &[(&str, &str)], watch: Option<&mut Watch>) -> Result<Result<(bool, String), String>, Stop> {
    run_process(Some(job_id), shell_command(command, dir, env), None, watch)
}

/// What a merge step ended with: whether it succeeded and its output's tail,
/// or why it couldn't start or finish.
type Ran = Result<(bool, String), String>;

/// [`run_shell`] for a check, with the file that holds all of its output
/// (DEV-1872): `None` when it passed or printed nothing, or job logs are off.
fn run_check(job_id: &str, command: &str, dir: &Path, env: &[(&str, &str)], watch: Option<&mut Watch>) -> Result<(Ran, Option<PathBuf>), Stop> {
    let (path, file) = output_file(job_id, OutputOf::Check).unzip();
    let ran = run_process_status(Some(job_id), shell_command(command, dir, env), None, watch, file);
    let failed = matches!(&ran, Ok(Err(_))) || matches!(&ran, Ok(Ok((status, _))) if !status.success());
    let path = keep_output(path, failed);
    Ok((ran?.map(|(status, output)| (status.success(), output)), path))
}

/// A new file next to the job's log for all output of a step; `None` when
/// job logs are off or it can't be written.
fn output_file(job_id: &str, of: OutputOf) -> Option<(PathBuf, std::fs::File)> {
    let (root, logs_dir) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let record = &registry.jobs.get(job_id)?.record;
        Some((record.workspace_root.clone(), record.agent_logs_dir.clone()))
    })?;
    AgentLogService::create_output(&root, logs_dir.as_deref(), job_id, of)
}

/// `path` when the step `failed` and printed something; else the file goes.
fn keep_output(path: Option<PathBuf>, failed: bool) -> Option<PathBuf> {
    path.filter(|path| {
        let kept = failed && std::fs::metadata(path).is_ok_and(|file| file.len() > 0);
        if !kept {
            let _ = std::fs::remove_file(path);
        }
        kept
    })
}

/// A step's output as comments quote it: without colour codes (DEV-2220).
fn quotable(output: &BoundedTail) -> String {
    without_colour_codes(&output.text(), output.dropped > 0)
}

/// Where the outputs a failed check or push left are, in brackets; empty without any.
fn output_note(files: &[(&str, &Option<PathBuf>)]) -> String {
    let named: Vec<_> = files.iter().filter_map(|(what, path)| Some(format!("{what}: `{}`", path.as_ref()?.display()))).collect();
    if named.is_empty() { String::new() } else { format!(" ({})", named.join(", ")) }
}

/// `command` for [`run_shell`]: through the shell in `dir`, without LoTaR's own environment.
fn shell_command(command: &str, dir: &Path, env: &[(&str, &str)]) -> Command {
    crate::storage::safety::check_no_storage_lock("a merge check");
    let mut cmd = crate::services::process_runner::shell_command(command);
    cmd.current_dir(dir);
    crate::utils::git::clear_repository_env(&mut cmd);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("LOTAR_") {
            cmd.env_remove(name);
        }
    }
    cmd.envs(env.iter().copied());
    cmd
}

/// Run `cmd` until it exits, `job_id` (when given) is cancelled, `limit`
/// passes or `watch` ends it (DEV-1161): `Ok((success, output))` with its
/// stdout and stderr's tail, or why it couldn't start or finish.
fn run_process(job_id: Option<&str>, cmd: Command, limit: Option<Duration>, watch: Option<&mut Watch>) -> Result<Result<(bool, String), String>, Stop> {
    Ok(run_process_status(job_id, cmd, limit, watch, None)?.map(|(status, output)| (status.success(), output)))
}

/// [`run_process`] with the exit status, for a step that tells exit codes
/// apart; all of its output also goes to `copy`.
fn run_process_status(
    job_id: Option<&str>,
    cmd: Command,
    limit: Option<Duration>,
    mut watch: Option<&mut Watch>,
    copy: Option<std::fs::File>,
) -> Result<Result<(std::process::ExitStatus, String), String>, Stop> {
    use crate::services::process_runner::Ended;
    let running = match start_step(cmd, copy) {
        Ok(running) => running,
        Err(err) => return Ok(Err(err.to_string())),
    };
    // Recorded while it runs, so a takeover ends it should this process die (DEV-1188).
    let _marked = job_id.map(|job_id| MarkedCheck::new(job_id, running.pid()));
    let started = std::time::Instant::now();
    let mut watched = started;
    let finished = running.wait(|pid| {
        if job_id.is_some_and(should_stop_job) {
            return Some(Err(Stop::Cancelled));
        }
        if let Some(limit) = limit.filter(|limit| started.elapsed() >= *limit) {
            return Some(Ok(format!("did not finish within {}s", limit.as_secs())));
        }
        let watch = watch.as_deref_mut().filter(|watch| watched.elapsed() >= watch.every())?;
        watched = std::time::Instant::now();
        watch.check(pid).map(|ended| Ok(format!("it was ended {ended}")))
    });
    match finished {
        Err(err) => Ok(Err(err.to_string())),
        Ok(finished) => match finished.ended {
            Ended::Exited(status) => Ok(Ok((status, quotable(&finished.stdout)))),
            Ended::Stopped(stopped) => stopped.map(Err),
        },
    }
}

/// Start a merge step, keeping its output's tail, and all of it in `copy`.
fn start_step(cmd: Command, copy: Option<std::fs::File>) -> std::io::Result<crate::services::process_runner::Running> {
    let runner = crate::services::process_runner::ProcessRunner::new(cmd);
    let runner = match copy {
        Some(file) => runner.copy_to(file),
        None => runner,
    };
    runner
        .tail(OUTPUT_TAIL_BYTES)
        .merged_output()
        .grace(super::process::TERMINATE_GRACE)
        // What the command left running in its group is stopped after
        // `OUTPUT_DRAIN_LIMIT`, or one dev server a check starts holds up
        // every later merge; a shared sccache server stays (DEV-1226).
        .sweep_leftovers(super::OUTPUT_DRAIN_LIMIT, sweep)
        .spawn()
}

/// What a merge step left running in its process group.
fn sweep(root: u32, exited: std::time::Instant) {
    #[cfg(unix)]
    super::process::sweep_leftovers(root, exited);
    #[cfg(not(unix))]
    let _ = (root, exited);
}

/// A merge step's process in its job's record, until dropped.
struct MarkedCheck<'a>(&'a str);

impl<'a> MarkedCheck<'a> {
    fn new(job_id: &'a str, pid: u32) -> Self {
        super::mark_check(job_id, crate::services::agent_active_jobs::OwnedProcess::of(pid));
        Self(job_id)
    }
}

impl Drop for MarkedCheck<'_> {
    fn drop(&mut self) {
        super::mark_check(self.0, None);
    }
}

/// Whether `job_id` is a merge job.
pub(super) fn is_merge_job(job_id: &str) -> bool {
    JOB_REGISTRY.lock().ok().is_some_and(|registry| registry.jobs.get(job_id).is_some_and(|state| state.record.is_merge_job))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::services::agent_active_jobs::stops_running;

    /// DEV-2073: git escapes and quotes a path with a non-English letter by
    /// default, so its file name would not be a lockfile's.
    #[test]
    fn a_lockfile_in_a_folder_with_a_non_english_letter_counts_as_changed() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        let commit = |message: &str| {
            git(root, &["add", "--all"]).expect("add");
            git(root, &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", message]).expect("commit");
            git(root, &["rev-parse", "HEAD"]).expect("head")
        };
        git(root, &["init", "-q"]).expect("init");
        std::fs::create_dir(root.join("Bücher")).expect("folder");
        std::fs::write(root.join("Bücher/notes.txt"), "a\n").expect("notes");
        let first = commit("first");
        std::fs::write(root.join("Bücher/notes.txt"), "b\n").expect("notes");
        let notes = commit("notes");
        std::fs::write(root.join("Bücher/package-lock.json"), "{}\n").expect("lockfile");
        let lockfile = commit("lockfile");
        assert!(!lockfile_changed(root, &first, &notes));
        assert!(lockfile_changed(root, &notes, &lockfile));
    }

    /// DEV-1161: a check of lotar's own merge round that runs past the check
    /// lock's limit is ended with the processes it started, so the lock
    /// frees, and the merge hears why.
    #[test]
    #[cfg(unix)]
    fn a_merge_check_past_the_lock_limit_is_ended_with_its_processes() {
        let dir = tempfile::tempdir().expect("dir");
        let pid = dir.path().join("pid");
        let mut watch = Watch::new(Limits::new(Some(Duration::from_secs(1)), None, Duration::from_millis(50)), None);
        let started = std::time::Instant::now();
        let ran = run_shell("DEV-1161-test", &format!("sleep 60 & echo $! > '{}'; wait", pid.display()), dir.path(), &[], Some(&mut watch));
        let why = match ran {
            Ok(Err(why)) => why,
            Ok(Ok((passed, output))) => panic!("the check ended on its own (passed: {passed}): {output}"),
            Err(_) => panic!("the merge stopped"),
        };
        assert!(why.contains("it was ended after") && why.contains("it ran past LOTAR_CHECK_LOCK_MAX (1 s)"), "{why}");
        assert!(started.elapsed() < Duration::from_secs(30), "ended at its limit, not when it finished");
        let sleep = std::fs::read_to_string(&pid).expect("the check started its sleep");
        assert!(stops_running(&sleep), "the check's child was killed too");
    }

    /// DEV-1187: a check whose processes ignore SIGTERM is still ended with
    /// all of them (SIGKILL after the grace) before the lock frees.
    #[test]
    #[cfg(unix)]
    fn a_merge_check_that_ignores_sigterm_is_killed_with_its_processes() {
        let dir = tempfile::tempdir().expect("dir");
        let pid = dir.path().join("pid");
        let mut watch = Watch::new(Limits::new(Some(Duration::from_secs(1)), None, Duration::from_millis(50)), None);
        let started = std::time::Instant::now();
        let script = format!("trap '' TERM; sleep 60 & echo $! > '{}'; wait", pid.display());
        let ran = run_shell("DEV-1187-test", &script, dir.path(), &[], Some(&mut watch));
        assert!(matches!(ran, Ok(Err(ref why)) if why.contains("it was ended after")), "the check was ended at its limit");
        assert!(started.elapsed() < Duration::from_secs(30), "ended at its limit, not when it finished");
        let sleep = std::fs::read_to_string(&pid).expect("the check started its sleep");
        assert!(stops_running(&sleep), "the check's child that ignores SIGTERM was killed too");
    }

    /// DEV-1226: a server a check started with its output elsewhere
    /// (`> log 2>&1 &`) is stopped after the check exits.
    #[test]
    #[cfg(unix)]
    fn a_merge_check_that_leaves_a_server_writing_elsewhere_stops_it() {
        let dir = tempfile::tempdir().expect("dir");
        let pid = dir.path().join("pid");
        let script = format!("sleep 600 > '{}/log' 2>&1 & echo $! > '{}'; echo checked", dir.path().display(), pid.display());
        let ran = run_shell("DEV-1226-test", &script, dir.path(), &[], None);
        assert!(matches!(ran, Ok(Ok((true, ref output))) if output.contains("checked")), "{ran:?}");
        let sleep = std::fs::read_to_string(&pid).expect("the check started its server");
        assert!(stops_running(&sleep), "the check's server was stopped");
    }

    /// DEV-1190: a round's checks share one MAX, counted from when the
    /// round took the lock, not one per check.
    #[test]
    #[cfg(unix)]
    fn the_checks_of_a_round_share_one_max() {
        let dir = tempfile::tempdir().expect("dir");
        let mut watch = Watch::new(Limits::new(Some(Duration::from_secs(2)), None, Duration::from_millis(50)), None);
        let first = run_shell("DEV-1190-test", "sleep 1.5", dir.path(), &[], Some(&mut watch));
        assert!(matches!(first, Ok(Ok((true, _)))), "the first check passed within MAX");
        let started = std::time::Instant::now();
        let second = run_shell("DEV-1190-test", "sleep 60", dir.path(), &[], Some(&mut watch));
        assert!(matches!(second, Ok(Err(ref why)) if why.contains("it ran past LOTAR_CHECK_LOCK_MAX (2 s)")), "{second:?}");
        assert!(started.elapsed() < Duration::from_millis(1500), "the second check got only what was left of MAX");
    }

    /// DEV-1190: STALL counts per check: a new check starts its own clock.
    #[test]
    #[cfg(unix)]
    fn each_check_of_a_round_has_its_own_stall_time() {
        let dir = tempfile::tempdir().expect("dir");
        let mut watch = Watch::new(Limits::new(None, Some(Duration::from_secs(2)), Duration::from_millis(50)), None);
        for _ in 0..2 {
            let ran = run_shell("DEV-1190-test", "sleep 1.2", dir.path(), &[], Some(&mut watch));
            assert!(matches!(ran, Ok(Ok((true, _)))), "{ran:?}");
        }
    }

    /// DEV-1190: an install or finding check that hangs is ended at MAX,
    /// without claiming it held the check lock.
    #[test]
    #[cfg(unix)]
    fn a_step_without_the_lock_is_ended_at_max() {
        let dir = tempfile::tempdir().expect("dir");
        let mut watch = Watch::without_lock(Limits::new(Some(Duration::from_secs(1)), None, Duration::from_millis(50)));
        let ran = run_shell("DEV-1190-test", "sleep 60", dir.path(), &[], Some(&mut watch));
        let Ok(Err(why)) = ran else { panic!("the step was not ended: {ran:?}") };
        assert_eq!(why, "it was ended after 1 s: it ran past LOTAR_CHECK_LOCK_MAX (1 s)");
    }

    #[test]
    fn a_subject_names_the_ticket_it_starts_with() {
        for (subject, ticket) in [
            ("DEV-1 Title", Some("DEV-1")),
            ("DEV-12: title", Some("DEV-12")),
            ("DEV-1-fix", Some("DEV-1")),
            ("DEV-1", Some("DEV-1")),
            ("MY-APP-3 Title", Some("MY-APP-3")),
            ("DEV-1x Title", None),
            ("Fix DEV-1", None),
            ("Übersetzung", None),
            ("", None),
        ] {
            assert_eq!(leading_ticket(subject).map(|id| id.canonical()).as_deref(), ticket, "{subject}");
        }
    }

    #[test]
    fn a_wait_for_other_merges_ends_at_its_limit() {
        let said = std::cell::RefCell::new(Vec::new());
        let say = |line: &str| said.borrow_mut().push(line.to_string());
        let pushing = || Ok(Some(vec!["DEV-1".to_string(), "DEV-2".to_string()]));
        let note = wait_for_pushes("no-job", Duration::from_millis(200), pushing, &say).expect("not cancelled").expect("a note");
        assert!(note.starts_with("Waited ") && note.ends_with(" for the merge of DEV-1, DEV-2 to push"), "{note}");
        assert_eq!(*said.borrow(), vec!["Waiting up to 200 ms for the merge of DEV-1, DEV-2 to push"]);
    }

    /// A main checkout with one commit its bare remote lacks, and `hook` as
    /// its pre-push hook.
    #[cfg(unix)]
    fn unpushed_checkout(hook: &str) -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("dir");
        let run = |cwd: &Path, args: &[&str]| git(cwd, args).unwrap_or_else(|err| panic!("git {args:?}: {err}"));
        run(dir.path(), &["init", "--quiet", "--bare", "remote.git"]);
        run(dir.path(), &["init", "--quiet", "-b", "main", "root"]);
        let root = dir.path().join("root");
        for (key, value) in [("user.name", "Test"), ("user.email", "test@example.com"), ("commit.gpgsign", "false"), ("core.hooksPath", ".git/hooks")] {
            run(&root, &["config", key, value]);
        }
        run(&root, &["remote", "add", "origin", "../remote.git"]);
        run(&root, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
        run(&root, &["push", "--quiet", "-u", "origin", "main"]);
        run(&root, &["commit", "--quiet", "--allow-empty", "-m", "landed"]);
        let path = root.join(".git/hooks/pre-push");
        std::fs::create_dir_all(path.parent().expect("hooks")).expect("hooks folder");
        std::fs::write(&path, format!("#!/bin/sh\necho try >> '{}/tries'\n{hook}\n", dir.path().display())).expect("hook");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("executable hook");
        dir
    }

    /// Whether the remote has the checkout's commit, and how often the hook ran.
    #[cfg(unix)]
    fn pushed(dir: &Path) -> (bool, usize) {
        let remote = git(&dir.join("remote.git"), &["rev-parse", "main"]).expect("remote main");
        let tries = std::fs::read_to_string(dir.join("tries")).unwrap_or_default().lines().count();
        (remote == git(&dir.join("root"), &["rev-parse", "HEAD"]).expect("HEAD"), tries)
    }

    /// The limits of a push that may go without CPU progress for `stall`.
    #[cfg(unix)]
    fn stall_after(stall: Duration) -> Limits {
        Limits::new(None, Some(stall), Duration::from_millis(50))
    }

    #[cfg(unix)]
    fn push_within(dir: &Path, stall: Duration) -> Result<Option<String>, Stop> {
        push_head(None, &dir.join("root"), stall_after(stall), &|_| false, &|_| {})
    }

    /// DEV-2594: the lotar calls of a repository's pre-push checks are not
    /// those of the rule whose command started the merge.
    #[test]
    #[cfg(unix)]
    fn a_pushs_hook_does_not_see_the_rule_that_started_lotar() {
        for (name, value) in [("LOTAR_AUTOMATION_EVENT", "updated"), ("LOTAR_TICKET_ID", "TP-1"), ("LOTAR_AGENT_JOB_ID", "job-1")] {
            // SAFETY: nextest runs each test in a process of its own.
            unsafe { std::env::set_var(name, value) };
        }
        let dir = unpushed_checkout("env | grep -E '^LOTAR_(AUTOMATION_EVENT|TICKET_ID|AGENT_JOB_ID)=' > ../seen; true");
        push_within(dir.path(), Duration::from_secs(30)).expect("the push gets through");
        assert_eq!(pushed(dir.path()), (true, 1));
        assert_eq!(std::fs::read_to_string(dir.path().join("seen")).expect("the hook ran"), "");
    }

    /// DEV-2228: a hook that keeps working past the stall time isn't
    /// stopped: the push lands on the first try.
    #[test]
    #[cfg(unix)]
    fn a_push_whose_hook_keeps_working_is_not_stopped() {
        let dir = unpushed_checkout("end=$(($(date +%s) + 7)); while [ \"$(date +%s)\" -lt $end ]; do :; done");
        let note = push_within(dir.path(), Duration::from_secs(3)).expect("the push gets through");
        assert_eq!((note, pushed(dir.path())), (None, (true, 1)));
    }

    /// DEV-2228: a hook that works without end is stopped at the maximum.
    #[test]
    #[cfg(unix)]
    fn a_push_whose_hook_never_ends_is_stopped_at_the_maximum() {
        let dir = unpushed_checkout("while :; do :; done");
        let limits = Limits::new(Some(Duration::from_secs(1)), Some(Duration::from_secs(60)), Duration::from_millis(50));
        let ended = push_head(None, &dir.path().join("root"), limits, &|_| false, &|_| {});
        let Err(Stop::HandOff(why)) = ended else { panic!("the push didn't hand off: {ended:?}") };
        assert!(why.contains("it ran past LOTAR_CHECK_LOCK_MAX (1 s) on the second"), "{why}");
        assert_eq!(pushed(dir.path()), (false, 2));
    }

    /// DEV-1673: a push whose hook hangs is stopped with every
    /// process the hook started, then tried once more.
    #[test]
    #[cfg(unix)]
    fn a_push_that_times_out_is_tried_once_more_without_its_first_hook() {
        let dir = unpushed_checkout(
            r#"d=$(git rev-parse --show-toplevel)/..
if [ -e "$d/pid" ]; then kill -0 "$(cat "$d/pid")" 2>/dev/null && touch "$d/overlap"; exit 0; fi
sh -c 'trap "" TERM; echo $$ > "$0/pid"; sleep 60; :' "$d" & wait"#,
        );
        let note = push_within(dir.path(), Duration::from_secs(3)).expect("the second try pushes").expect("the comment says it was tried twice");
        assert!(note.contains("second try") && note.contains("the first was stopped after ") && note.contains("no CPU progress since "), "{note}");
        assert_eq!(pushed(dir.path()), (true, 2));
        assert!(!dir.path().join("overlap").exists(), "the first hook's process was gone before the second try");
    }

    /// DEV-1673: a push that got through before its limit ended it counts as pushed.
    #[test]
    #[cfg(unix)]
    fn a_push_that_times_out_counts_when_the_remote_has_the_commit() {
        let dir = unpushed_checkout("git push --quiet --no-verify origin HEAD:main; git update-ref refs/remotes/origin/main HEAD~1; exec sleep 60");
        let note = push_within(dir.path(), Duration::from_secs(3)).expect("the remote has the commit").expect("the comment says how it ended");
        assert!(note.contains("the remote has the commit"), "{note}");
        assert_eq!(pushed(dir.path()), (true, 1), "no second try");
    }

    /// DEV-1673: the second timeout hands off with the hook's last output.
    #[test]
    #[cfg(unix)]
    fn a_push_that_times_out_twice_hands_off_with_its_output() {
        let dir = unpushed_checkout("echo 'running the suite'; echo 'test 7 of 90' >&2; exec sleep 60");
        let Err(Stop::HandOff(why)) = push_within(dir.path(), Duration::from_secs(2)) else { panic!("the push didn't hand off") };
        // Stdout and stderr are separate pipes: either line can come first.
        assert!(why.contains("(LOTAR_CHECK_LOCK_STALL: 2 s) on the second") && why.contains("running the suite") && why.contains("test 7 of 90"), "{why}");
        assert_eq!(pushed(dir.path()), (false, 2));
        let silent = unpushed_checkout("exec sleep 60");
        let Err(Stop::HandOff(why)) = push_within(silent.path(), Duration::from_secs(1)) else { panic!("the push didn't hand off") };
        assert!(why.contains("printed nothing"), "{why}");
    }

    /// DEV-1709: a hook that fails once (a flaky test) gets a second try, and
    /// the comment quotes what the first one printed.
    #[test]
    #[cfg(unix)]
    fn a_refused_push_is_tried_once_more() {
        let dir = unpushed_checkout("[ \"$(wc -l < \"$(git rev-parse --show-toplevel)/../tries\")\" -gt 1 ] || { echo 'flaky test failed'; exit 1; }");
        let note = push_within(dir.path(), Duration::from_secs(60)).expect("the second try pushes").expect("the comment says it was tried twice");
        assert!(note.contains("on the second try; the first was refused") && note.contains("flaky test failed"), "{note}");
        assert_eq!(pushed(dir.path()), (true, 2));
    }

    /// DEV-1709: refused twice hands off with the second try's output.
    #[test]
    #[cfg(unix)]
    fn a_push_refused_twice_hands_off_with_the_second_output() {
        let dir = unpushed_checkout("echo \"lint failed on try $(wc -l < \"$(git rev-parse --show-toplevel)/../tries\" | tr -d ' ')\"; exit 1");
        let Err(Stop::HandOff(why)) = push_within(dir.path(), Duration::from_secs(60)) else { panic!("the push didn't hand off") };
        assert!(why.contains("`git push` was refused on the first try and was refused on the second"), "{why}");
        assert!(why.contains("lint failed on try 2") && !why.contains("lint failed on try 1"), "{why}");
        assert_eq!(pushed(dir.path()), (false, 2));
    }

    /// DEV-1709: a remote that can't be asked doesn't stop the second try.
    #[test]
    #[cfg(unix)]
    fn a_push_whose_remote_cant_be_reached_is_tried_once_more() {
        let dir = unpushed_checkout("");
        std::fs::rename(dir.path().join("remote.git"), dir.path().join("away.git")).expect("take the remote away");
        let back = |_: &str| std::fs::rename(dir.path().join("away.git"), dir.path().join("remote.git")).expect("bring the remote back");
        let note = push_head(None, &dir.path().join("root"), stall_after(Duration::from_secs(60)), &|_| false, &back).expect("the second try pushes");
        assert!(note.is_some_and(|note| note.contains("the first was refused")));
        assert!(pushed(dir.path()).0);
    }

    /// DEV-1709: a second try can't help when the remote has other commits.
    #[test]
    #[cfg(unix)]
    fn a_push_refused_by_a_remote_that_is_ahead_hands_off_at_once() {
        let dir = unpushed_checkout("");
        let run = |cwd: &Path, args: &[&str]| git(cwd, args).unwrap_or_else(|err| panic!("git {args:?}: {err}"));
        run(dir.path(), &["clone", "--quiet", "-b", "main", "remote.git", "other"]);
        let other = dir.path().join("other");
        let commit =
            ["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "--allow-empty", "-m", "theirs"];
        run(&other, &commit);
        run(&other, &["push", "--quiet", "origin", "main"]);
        let retried = std::cell::Cell::new(false);
        let ended = push_head(None, &dir.path().join("root"), stall_after(Duration::from_secs(60)), &|_| false, &|_| retried.set(true));
        let Err(Stop::HandOff(why)) = ended else { panic!("the push didn't hand off: {ended:?}") };
        assert!(why.contains("`git push` was refused") && why.contains("`origin/main` has commits the local branch lacks") && why.contains("theirs"), "{why}");
        assert!(!retried.get() && !pushed(dir.path()).0, "no second try");
    }

    /// DEV-1709: a timeout and a refusal together make two tries, not three.
    #[test]
    #[cfg(unix)]
    fn a_push_that_times_out_and_is_refused_hands_off_after_two_tries() {
        let first = "[ \"$(wc -l < \"$(git rev-parse --show-toplevel)/../tries\")\" -gt 1 ]";
        let timed_out = "(LOTAR_CHECK_LOCK_STALL: 3 s)";
        for (hook, one, two) in
            [(format!("{first} || exec sleep 60; exit 1"), timed_out, "was refused"), (format!("{first} || exit 1; exec sleep 60"), "was refused", timed_out)]
        {
            let dir = unpushed_checkout(&hook);
            let Err(Stop::HandOff(why)) = push_within(dir.path(), Duration::from_secs(3)) else { panic!("the push didn't hand off") };
            assert!(why.contains(&format!("{one} on the first try")) && why.contains(&format!("{two} on the second")), "{why}");
            assert_eq!(pushed(dir.path()), (false, 2));
        }
    }

    /// Push as a job whose log is in `dir`'s `logs`, and the names of the
    /// push files left there.
    #[cfg(unix)]
    fn push_with_logs(dir: &Path, job: &str, stall: Duration) -> (Result<Option<String>, Stop>, Vec<String>) {
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).expect("logs folder");
        std::fs::write(logs.join(format!("{job}.jsonl")), "").expect("job log");
        let mut state = super::super::test_support::unit_job_state(job);
        state.record.agent_logs_dir = Some(logs.display().to_string());
        JOB_REGISTRY.lock().expect("registry").jobs.insert(job.to_string(), state);
        let ended = push_head(Some(job), &dir.join("root"), stall_after(stall), &|_| false, &|_| {});
        JOB_REGISTRY.lock().expect("registry").jobs.remove(job);
        let entries = std::fs::read_dir(&logs).expect("logs").flatten().map(|entry| entry.file_name().to_string_lossy().into_owned());
        let mut files: Vec<_> = entries.filter(|name| name.contains(".push-")).collect();
        files.sort();
        (ended, files)
    }

    /// DEV-2220: a try stopped at its limit leaves its output in a file, one
    /// that printed nothing leaves none, and the comment names what is there.
    #[test]
    #[cfg(unix)]
    fn a_push_that_times_out_leaves_its_output_in_a_file() {
        let first = "[ \"$(wc -l < \"$(git rev-parse --show-toplevel)/../tries\")\" -gt 1 ]";
        let dir = unpushed_checkout(&format!("{first} && exec sleep 60; echo 'FAIL first'; seq 1 60; exec sleep 60"));
        let (ended, files) = push_with_logs(dir.path(), "job-DEV-2220-timeout", Duration::from_secs(2));
        let Err(Stop::HandOff(why)) = ended else { panic!("the push didn't hand off: {ended:?}") };
        assert_eq!(files, ["job-DEV-2220-timeout.push-1.log"], "the silent second try leaves none");
        let file = dir.path().join("logs").join(&files[0]);
        assert!(why.ends_with(&format!("The second try printed nothing (first try: `{}`)", file.display())), "{why}");
        assert!(std::fs::read_to_string(&file).expect("the file").starts_with("FAIL first\n1\n"));
    }

    /// DEV-2220: a try that failed though the remote took the commit names its file too.
    #[test]
    #[cfg(unix)]
    fn a_push_that_times_out_after_it_got_through_names_its_file() {
        let dir =
            unpushed_checkout("echo pushing; git push --quiet --no-verify origin HEAD:main; git update-ref refs/remotes/origin/main HEAD~1; exec sleep 60");
        let (ended, files) = push_with_logs(dir.path(), "job-DEV-2220-through", Duration::from_secs(3));
        let note = ended.expect("the remote has the commit").expect("the comment says how it ended");
        assert_eq!(files.len(), 1);
        assert!(note.contains("the remote has the commit) (its output: `") && note.contains(&files[0]), "{note}");
    }

    /// DEV-1709: a job cancelled after the first try starts no second one.
    #[test]
    #[cfg(unix)]
    fn a_cancelled_job_does_not_push_a_second_time() {
        let dir = unpushed_checkout("exit 1");
        let job = "DEV-1709-cancel";
        JOB_REGISTRY.lock().expect("registry").jobs.insert(job.to_string(), super::super::test_support::unit_job_state(job));
        let cancel = |_: &str| {
            let mut registry = JOB_REGISTRY.lock().expect("registry");
            registry.jobs.get_mut(job).expect("job").record.status = crate::services::agent_job_service::AgentJobStatus::Cancelled;
        };
        let ended = push_head(Some(job), &dir.path().join("root"), stall_after(Duration::from_secs(60)), &|_| false, &cancel);
        JOB_REGISTRY.lock().expect("registry").jobs.remove(job);
        assert!(matches!(ended, Err(Stop::Cancelled)), "{ended:?}");
        assert_eq!(pushed(dir.path()), (false, 1));
    }

    /// DEV-1673: while the hook waits in the check lock's line, the push's
    /// limit stands still.
    #[test]
    #[cfg(all(unix, feature = "machine"))]
    fn a_hooks_wait_for_the_check_lock_does_not_count() {
        let dir = unpushed_checkout(
            r#"q=$(git rev-parse --show-toplevel)/../line; mkdir "$q"
f=$q/$(printf '%015d-%010d-0000' 1 $$); touch "$f"; sleep 5; rm "$f""#,
        );
        let queue = dir.path().join("line");
        let waits = |pid| super::super::check_lock::waits_below(&queue, pid);
        let limits = Limits::new(Some(Duration::from_secs(3)), Some(Duration::from_secs(3)), Duration::from_millis(50));
        let note = push_head(None, &dir.path().join("root"), limits, &waits, &|_| {}).expect("the push gets through");
        assert_eq!((note, pushed(dir.path())), (None, (true, 1)));
    }

    /// DEV-1673: cancelling the job ends the push and its hook's wait for the lock.
    #[test]
    #[cfg(unix)]
    fn cancelling_the_job_ends_the_push_and_its_wait() {
        let dir = unpushed_checkout("echo $$ > \"$(git rev-parse --show-toplevel)/../pid\"; exec sleep 60");
        let job = "DEV-1673-cancel";
        JOB_REGISTRY.lock().expect("registry").jobs.insert(job.to_string(), super::super::test_support::unit_job_state(job));
        let pid = dir.path().join("pid");
        let cancel = {
            let pid = pid.clone();
            std::thread::spawn(move || {
                while std::fs::read_to_string(&pid).unwrap_or_default().trim().is_empty() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                let mut registry = JOB_REGISTRY.lock().expect("registry");
                registry.jobs.get_mut(job).expect("job").record.status = crate::services::agent_job_service::AgentJobStatus::Cancelled;
            })
        };
        let started = std::time::Instant::now();
        let ended = push_head(Some(job), &dir.path().join("root"), stall_after(Duration::from_secs(60)), &|_| true, &|_| {});
        cancel.join().expect("cancelled");
        JOB_REGISTRY.lock().expect("registry").jobs.remove(job);
        assert!(matches!(ended, Err(Stop::Cancelled)), "{ended:?}");
        assert!(started.elapsed() < Duration::from_secs(30), "not when the hook ended");
        assert!(stops_running(&std::fs::read_to_string(&pid).expect("pid")), "the hook was stopped");
        assert_eq!(pushed(dir.path()), (false, 1));
    }

    /// DEV-1754: a lock that stays is left alone, and the error names its age.
    #[cfg(unix)]
    #[test]
    fn an_index_lock_that_stays_is_reported_with_its_age_and_kept() {
        let dir = unpushed_checkout("exit 0");
        let root = dir.path().join("root");
        let lock = root.join(".git").join("index.lock");
        let file = std::fs::File::create(&lock).expect("lock");
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(3 * 60 * 60)).expect("age");
        let ended = when_unlocked("DEV-1754-stays", &root, Duration::from_millis(600), || git(&root, &["add", "--all"]));
        let err = ended.expect("not cancelled").expect_err("still locked").to_string();
        assert!(err.contains("File exists") && err.contains("index.lock` is 3 h"), "{err}");
        assert!(lock.exists(), "lotar leaves another process's lock alone");
    }

    /// DEV-1754: only a held lock is waited for.
    #[cfg(unix)]
    #[test]
    fn a_refusal_without_a_held_index_lock_is_answered_at_once() {
        let dir = unpushed_checkout("exit 0");
        for refusal in ["fatal: Not possible to fast-forward, aborting.", "fatal: Unable to create '/r/.git/index.lock': Operation not permitted"] {
            let mut tries = 0;
            let ended = when_unlocked("DEV-1754-other", dir.path(), INDEX_LOCK_LIMIT, || -> AgentResult<()> {
                tries += 1;
                Err(refusal.into())
            });
            assert_eq!(ended.expect("not cancelled").expect_err("refused").to_string(), refusal);
            assert_eq!(tries, 1);
        }
    }

    /// DEV-2486: a git that couldn't start was handed off as a detached checkout.
    #[test]
    fn only_a_detached_checkout_is_on_no_branch() {
        let dir = tempfile::tempdir().unwrap();
        let symbolic_ref = || git(dir.path(), &["symbolic-ref", "--quiet", "--short", "HEAD"]).unwrap_err().to_string();
        assert!(no_main_branch(&symbolic_ref()).starts_with("the main checkout's branch can't be read: "), "{}", symbolic_ref());
        git(dir.path(), &["init", "-q", "-b", "main"]).unwrap();
        git(
            dir.path(),
            &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "one"],
        )
        .unwrap();
        git(dir.path(), &["checkout", "-q", "--detach"]).unwrap();
        assert_eq!(no_main_branch(&symbolic_ref()), "the main checkout is on no branch");
    }
}
