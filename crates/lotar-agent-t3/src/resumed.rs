//! T3 Code threads that run again after their job ended (DEV-626). T3 Code
//! resumes the turns a restart cut off, and a turn it paused for a usage
//! limit; an answer in a thread starts a new turn. No lotar job follows such
//! a thread, so its outcome never reached the ticket. lotar takes the newest
//! one of a ticket over as a job, which ends like any other, and stops the
//! others through T3 Code's internal API (DEV-836): at a usage limit's reset
//! T3 Code resumes every limited thread, and a ticket's threads share one
//! worktree. A Blocked ticket's threads are all stopped. A run a background
//! task started in a paused job's thread leaves the work to the job's retry
//! after the usage limit (DEV-2222).

use super::thread_api::T3Cli;
use super::{
    AgentJobRecord, AgentJobService, AgentJobState, AgentJobStatus, JOB_REGISTRY, RunningJobSlot, active_record_of, is_merge_job_candidate, make_job_id,
    prune_finished_jobs, record_and_emit, resume_session_to_end, saved_job_summaries, start_job, t3_clis, t3_thread_show, ticket_done_state, update_job,
};
use crate::config::AgentConfigExt;
use crate::config::types::{AgentProfileDetail, AgentRunnerKind};
use crate::errors::AgentResult;
use crate::services::task_service::{CommentContext, TaskService, TaskUpdateContext};
use crate::storage::manager::Storage;
use crate::utils::time;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// How often a process asks T3 Code for its threads: a worker calls in every
/// few hundred milliseconds, and each `t3` call takes about half a second.
/// `LOTAR_AGENT_RESUMED_LOOK_SECONDS` sets another interval.
const LOOK_EVERY: Duration = Duration::from_secs(30);

fn look_every() -> Duration {
    crate::services::agent_env::seconds(crate::services::agent_env::RESUMED_LOOK_SECONDS, LOOK_EVERY)
}

static LAST_LOOK: LazyLock<Mutex<HashMap<PathBuf, Instant>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// An ended `t3` job whose thread T3 Code runs again.
struct Resumed {
    cancelled: bool,
    /// The job handed the ticket back to wait for an answer in the thread.
    answered: bool,
    ticket_id: String,
    job_id: String,
    agent: Option<String>,
    thread: String,
    run: String,
    link: Option<String>,
    waiting: bool,
    ended_at: String,
    worktree_path: Option<String>,
    worktree_branch: Option<String>,
    /// The agent host the thread runs on (DEV-901).
    host: Option<String>,
}

impl Resumed {
    fn shown(&self) -> &str {
        self.link.as_deref().unwrap_or(&self.thread)
    }

    /// Whether a background task started the run; not when T3 Code can't say.
    fn woken_by_task(&self, tasks_dir: &Path) -> bool {
        self.cli(tasks_dir).and_then(|cli| super::thread_api::woken_by_task(&cli, &self.thread, &self.run).ok()).unwrap_or(false)
    }

    /// T3's CLI for the T3 Code server the job's profile ran the thread on.
    fn cli(&self, tasks_dir: &Path) -> Option<T3Cli> {
        super::job_t3_cli(tasks_dir, &self.ticket_id, self.agent.as_deref())
    }
}

/// Take over or report the threads of the tasks directory's ended `t3` jobs
/// that T3 Code runs again, and settle the threads lotar kept active whose
/// time came ([`super::kept`]), at most every [`LOOK_EVERY`] ([`look_every`]). Host jobs
/// whose question is gone end their wait there (DEV-929). T3 Code is
/// asked nothing while no ended job has a thread and no project runs `t3`.
pub(super) fn look(tasks_dir: &Path) {
    {
        let Ok(mut looks) = LAST_LOOK.lock() else {
            return;
        };
        if looks.get(tasks_dir).is_some_and(|at| at.elapsed() < look_every()) {
            return;
        }
        looks.insert(tasks_dir.to_path_buf(), Instant::now());
    }
    look_at_threads(tasks_dir);
    // After the takeovers: the job of an answered thread holds the ticket,
    // so its wait isn't ended (stopped) under it.
    #[cfg(feature = "machine")]
    super::close_dropped_waits_on_host(tasks_dir);
}

fn look_at_threads(tasks_dir: &Path) {
    let ended = ended_threads(tasks_dir);
    let kept = super::kept::threads(tasks_dir);
    // A job thread no job log names any more is found in T3 Code's list (DEV-810).
    if kept.is_empty() && !super::kept::runs_t3(tasks_dir) {
        return;
    }
    // The T3 Code servers the jobs' profiles ran their threads on (DEV-1021).
    let jobs = ended.iter().map(|resumed| (resumed.ticket_id.as_str(), resumed.agent.as_deref()));
    let clis = t3_clis(tasks_dir, jobs.chain(kept.values().flatten().map(super::kept::Thread::job)));
    // T3 Code can't list its threads: the next look tries again.
    let Some(listing) = list_threads(&clis, tasks_dir) else {
        return;
    };
    let listed = &listing.threads;
    let mut by_ticket: BTreeMap<String, Vec<Resumed>> = BTreeMap::new();
    for mut resumed in ended {
        let Some(thread) = listed.get(&resumed.thread).filter(|thread| thread.status == "running" || thread.status == "waiting") else {
            continue;
        };
        resumed.run = thread.run.clone();
        resumed.link = thread.link.clone();
        resumed.waiting = thread.status == "waiting";
        by_ticket.entry(resumed.ticket_id.clone()).or_default().push(resumed);
    }
    for (ticket_id, mut threads) in by_ticket {
        threads.sort_by(|a, b| b.ended_at.cmp(&a.ended_at));
        on_ticket(tasks_dir, &ticket_id, threads);
    }
    super::kept::settle(tasks_dir, kept, &listing, None);
}

/// Each thread of an ended `t3` job with the newest job that ran it, unless
/// that job was cancelled.
fn ended_threads(tasks_dir: &Path) -> Vec<Resumed> {
    let mut threads: HashMap<String, Resumed> = HashMap::new();
    for job in saved_job_summaries(tasks_dir).into_iter().filter(|job| job.header.runner == AgentRunnerKind::T3.as_str()) {
        let Some(status) = &job.status else {
            continue;
        };
        let Some(thread) = status.agent_session.clone() else {
            continue;
        };
        if threads.get(&thread).is_some_and(|newer| newer.ended_at >= status.at) {
            continue;
        }
        let Ok(ticket) = crate::storage::TaskId::parse(&job.header.ticket_id) else {
            continue;
        };
        let resumed = Resumed {
            cancelled: status.status == AgentJobStatus::Cancelled.as_str(),
            answered: status.status == AgentJobStatus::Failed.as_str() && status.exit_code == Some(super::WAITS_FOR_ANSWER),
            ticket_id: ticket.canonical(),
            job_id: job.header.job_id.clone(),
            agent: job.header.agent_profile.clone(),
            thread: thread.clone(),
            run: String::new(),
            link: None,
            waiting: false,
            ended_at: status.at.clone(),
            worktree_path: status.worktree_path.clone().or_else(|| job.header.worktree_path.clone()),
            worktree_branch: status.worktree_branch.clone().or_else(|| job.header.worktree_branch.clone()),
            host: job.header.host.clone(),
        };
        threads.insert(thread, resumed);
    }
    // The cancel stopped its job's thread, and said no job follows it,
    // should T3 Code still run it.
    threads.into_values().filter(|resumed| !resumed.cancelled).collect()
}

/// A thread as `t3 thread list --json` lists it, or T3 Code's internal API in that shape.
pub(super) struct Listed {
    pub(super) status: String,
    run: String,
    pub(super) link: Option<String>,
    /// Settled in T3 Code's sidebar (DEV-747).
    pub(super) settled: bool,
    pub(super) title: String,
    /// The runtime mode of the profile's permissions for a job's thread (`full-access` before harnessmux 0.6.1),
    /// `auto` for the owner's own (DEV-810, DEV-1096).
    pub(super) runtime_mode: String,
}

/// Whether this process logged that T3 Code's internal API couldn't list threads.
static API_LIST_FAILED: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
impl Listed {
    pub(super) fn of(status: &str, settled: bool) -> Self {
        Self { status: status.to_string(), run: String::new(), link: None, settled, title: String::new(), runtime_mode: String::new() }
    }
}

/// What [`list_threads`] found: the threads by id, the configured hosts
/// whose threads it didn't list (DEV-990), and the T3 Code servers that
/// couldn't list theirs (DEV-1021).
pub(super) struct Listing {
    pub(super) threads: HashMap<String, Listed>,
    /// Job threads, by id, on hosts left out by [`hosts_to_ask`] or whose
    /// list failed, that no earlier list showed settled: unknown, not
    /// settled for not being listed.
    pub(super) unknown: HashSet<String>,
    /// The CLIs whose server couldn't list its threads: its threads are left
    /// out, not settled or archived.
    pub(super) unreachable: Vec<T3Cli>,
}

impl Listing {
    pub(super) fn get(&self, thread: &str) -> Option<&Listed> {
        self.threads.get(thread)
    }

    /// Whether the T3 Code server of a job on the agent profile `agent` of
    /// `ticket_id` listed its threads, so a thread of it `threads` leaves out
    /// is settled or archived.
    pub(super) fn lists_job(&self, tasks_dir: &Path, ticket_id: &str, agent: Option<&str>) -> bool {
        self.unreachable.is_empty() || super::job_t3_cli(tasks_dir, ticket_id, agent).is_some_and(|cli| !self.unreachable.contains(&cli))
    }
}

/// The project's unsettled threads by id, and the recently settled ones, from the internal API of each
/// T3 Code server `clis` reach ([`super::thread_api::list_threads`], DEV-941); where that
/// fails, every thread from `t3 thread list --json`. A thread a server doesn't list is settled or
/// archived, unless it is in [`Listing::unknown`]; a server that can't list its threads keeps the
/// others' ([`Listing::lists_job`]). `None` when no server listed its threads, or no `t3` reaches one.
pub(super) fn list_threads(clis: &[T3Cli], tasks_dir: &Path) -> Option<Listing> {
    crate::storage::safety::check_no_storage_lock("t3 thread list");
    let project = crate::services::agent_runner::session_project(tasks_dir);
    let mut listed = Vec::new();
    let mut unreachable = Vec::new();
    for cli in clis {
        match list_on(cli, &project) {
            Some(threads) => listed.extend(threads),
            None => unreachable.push(cli.clone()),
        }
    }
    if unreachable.len() == clis.len() {
        return None;
    }
    // The threads of host jobs are on the hosts' T3 Code, in a project at the same path (DEV-901).
    #[cfg(feature = "machine")]
    let unknown = super::host_threads::list(tasks_dir, &project, &mut listed);
    #[cfg(not(feature = "machine"))]
    let unknown = HashSet::new();
    let text = |thread: &serde_json::Value, key: &str| thread.get(key).and_then(|value| value.as_str()).unwrap_or_default().to_string();
    let threads = listed
        .iter()
        .map(|thread| {
            let link = Some(text(thread, "link")).filter(|link| !link.is_empty());
            let settled = thread.get("settled").and_then(serde_json::Value::as_bool).unwrap_or(false);
            let listed = Listed {
                status: text(thread, "status"),
                run: text(thread, "latestRunId"),
                link,
                settled,
                title: text(thread, "title"),
                runtime_mode: text(thread, "runtimeMode"),
            };
            (text(thread, "threadId"), listed)
        })
        .collect();
    Some(Listing { threads, unknown, unreachable })
}

/// The project's threads on the T3 Code server `cli` reaches.
fn list_on(cli: &T3Cli, project: &Path) -> Option<Vec<serde_json::Value>> {
    match super::thread_api::list_threads(cli, project) {
        Ok(threads) => Some(threads),
        Err(err) => {
            if !API_LIST_FAILED.swap(true, Ordering::Relaxed) && !crate::services::agent_env::test_silent() {
                eprintln!("[lotar] T3 Code's internal API can't list threads, so `t3 thread list` lists them: {err}");
            }
            let mut command = cli.command();
            command.args(["thread", "list", "--project"]).arg(project).arg("--json");
            // It pages through every thread the project ever had, but a job's end work waits on it (DEV-969).
            let output = crate::utils::git::output_within(&mut command, crate::services::agent_env::t3_limit(Duration::from_secs(120)))
                .ok()
                .filter(|output| output.status.success())?;
            match serde_json::from_slice(&output.stdout).ok()? {
                serde_json::Value::Array(threads) => Some(threads),
                _ => None,
            }
        }
    }
}

/// The ticket's running threads, newest job's first: the first is taken over
/// when no job runs or waits for the ticket and no thread of it waits for an
/// answer, or left to the job queued for it; the others are stopped. On a ticket in
/// one of its project's `issue.blocked_states` (DEV-1482) all are stopped; on one
/// assigned to a person only an answered thread is taken over. Under
/// the ticket's lock, so one process handles them, once per run.
fn on_ticket(tasks_dir: &Path, ticket_id: &str, threads: Vec<Resumed>) {
    let Some(_lock) = crate::services::agent_active_jobs::lock_resumed_threads(tasks_dir, ticket_id) else {
        return;
    };
    // A thread a running session follows belongs to a job; one that waits
    // for an answer holds the ticket until it is answered (DEV-600), so no
    // other thread of it is taken over (DEV-639).
    let (waiting, threads): (Vec<Resumed>, Vec<Resumed>) = threads
        .into_iter()
        .filter(|resumed| session_of(&resumed.thread).is_none_or(|record| !followed(&record)))
        .partition(|resumed| resumed.waiting || waits_for_answer(tasks_dir, resumed));
    // The owner's own use of a done ticket's thread.
    if threads.is_empty() || ticket_done_state(tasks_dir, ticket_id) == Some(true) {
        return;
    }
    // A blocked ticket waits for something other than a person, such as
    // another ticket: none of its threads runs.
    if let Some(status) = blocked_status(tasks_dir, ticket_id) {
        for resumed in threads {
            if crate::services::agent_active_jobs::first_look_at_run(tasks_dir, &resumed.thread, &resumed.run) {
                stop(tasks_dir, ticket_id, &resumed, &format!("while {ticket_id} is {status}"));
            }
        }
        return;
    }
    // The cancel of the ticket's newest job stopped the work, so no thread of
    // an earlier job takes it up again (DEV-899). Read under the lock, after
    // T3 Code listed the threads, so a cancel since the jobs were read counts.
    if newest_job_cancelled(tasks_dir, ticket_id) {
        return;
    }
    // On a ticket assigned to a person, only an answer goes on as a job: the
    // thread's job handed the ticket back to wait for it there. Any other
    // thread is left to that person (owner 2026-12-03, DEV-899: "Only a
    // thread whose job handed the ticket back for an answer").
    let mut threads = threads;
    if assigned_to_person(tasks_dir, ticket_id) {
        let Some(at) = threads.iter().position(|resumed| resumed.answered) else {
            return;
        };
        let answered = threads.remove(at);
        threads.insert(0, answered);
    }
    let busy = AgentJobService::has_active_job_in(tasks_dir, ticket_id)
        || crate::services::agent_active_jobs::orphaned(tasks_dir).iter().any(|job| crate::storage::identity::aliases_match(&job.ticket_id, ticket_id));
    // A queued job waits for the newest thread (DEV-600), and the others are
    // stopped; the owner or a rule chose it. A job's retry after a usage
    // limit doesn't: T3 Code resumed the paused job's own turn after the
    // reset, so the thread is taken over and the retry goes (DEV-584). A run
    // a background task started isn't that turn: the job that follows it
    // keeps the retry, which waits for the job (DEV-2222).
    let limit_retries = if busy { None } else { limit_retries(tasks_dir, ticket_id) };
    let waited_for = !busy && limit_retries.is_none() && queued(tasks_dir, ticket_id);
    let mut threads = threads.into_iter();
    let mut beside = waiting.first().filter(|_| !busy).map(|held| format!("the thread {} that waits for an answer", held.shown()));
    if waited_for
        && beside.is_none()
        && let Some(first) = threads.next()
    {
        beside = Some(format!("the thread {} that the ticket's queued job waits for", first.shown()));
    }
    if !busy
        && !waited_for
        && beside.is_none()
        && let Some(first) = threads.next()
    {
        if !crate::services::agent_active_jobs::first_look_at_run(tasks_dir, &first.thread, &first.run) {
            return;
        }
        let carried = limit_retries.as_ref().and_then(|entries| entries.iter().find_map(|entry| entry.carried_outcome.clone()));
        let retried = limit_retries.as_ref().and_then(|entries| entries.first()).map(crate::services::agent_queue_service::AgentQueueEntry::request);
        let woken = limit_retries.is_some() && first.woken_by_task(tasks_dir);
        match adopt(tasks_dir, ticket_id, &first, retried, carried, woken) {
            Ok(job_id) => {
                for entry in limit_retries.iter().flatten().filter(|_| !woken) {
                    let _ = crate::services::agent_queue_service::AgentQueueService::remove(tasks_dir, &entry.ticket_id);
                }
                beside = Some(format!("the thread {} that the job {job_id} took over", first.shown()));
            }
            Err(why) => {
                comment(
                    tasks_dir,
                    ticket_id,
                    &format!(
                        "T3 Code runs the thread {} of the job {} again, with no lotar job, and lotar can't take it over: {why}. Stop it in T3 Code, or let it finish and move the ticket on yourself.",
                        first.shown(),
                        first.job_id
                    ),
                );
                beside = Some(format!("the thread {} that lotar could not take over", first.shown()));
            }
        }
    }
    let beside = beside.unwrap_or_else(|| {
        match AgentJobService::active_job_id(ticket_id).or_else(|| crate::services::agent_active_jobs::for_ticket(tasks_dir, ticket_id).map(|job| job.job_id)) {
            Some(job_id) => format!("the running job {job_id}"),
            None => "the ticket's running job".to_string(),
        }
    });
    for resumed in threads {
        if crate::services::agent_active_jobs::first_look_at_run(tasks_dir, &resumed.thread, &resumed.run) {
            stop(tasks_dir, ticket_id, &resumed, &format!("beside {beside}"));
        }
    }
}

/// Whether the ticket is assigned to someone other than an agent profile (`@<profile>`).
fn assigned_to_person(tasks_dir: &Path, ticket_id: &str) -> bool {
    super::ticket_state(tasks_dir, ticket_id)
        .and_then(|(_, assignee)| assignee)
        .is_some_and(|assignee| !assignee.trim().is_empty() && !assignee.starts_with('@'))
}

/// The ticket's status when its project's `issue.blocked_states` lists it.
fn blocked_status(tasks_dir: &Path, ticket_id: &str) -> Option<String> {
    let (status, _) = super::ticket_state(tasks_dir, ticket_id)?;
    super::ticket_config(tasks_dir, ticket_id)?.blocked_states().iter().any(|state| state.eq_ignore_case(&status)).then_some(status)
}

/// Whether the ticket's newest job, of any runner, was cancelled.
fn newest_job_cancelled(tasks_dir: &Path, ticket_id: &str) -> bool {
    saved_job_summaries(tasks_dir)
        .into_iter()
        .filter(|job| crate::storage::identity::aliases_match(&job.header.ticket_id, ticket_id))
        .max_by(|a, b| a.header.created_at.cmp(&b.header.created_at))
        .is_some_and(|job| job.status.as_ref().is_some_and(|status| status.status == AgentJobStatus::Cancelled.as_str()))
}

/// Stop a thread T3 Code runs again `why` ("beside the job …"), and comment
/// what lotar did: a ticket runs one thread at a time (DEV-836).
fn stop(tasks_dir: &Path, ticket_id: &str, resumed: &Resumed, why: &str) {
    let reason = format!("lotar runs one thread of {ticket_id} at a time, none while it is blocked");
    let stopped = resumed.cli(tasks_dir).ok_or_else(|| "harnessmux has no t3 agent to reach T3 Code with".into());
    let text = match stopped.and_then(|cli| super::thread_api::stop_thread(&cli, &resumed.thread, &reason)) {
        Ok(()) => format!(
            "T3 Code ran the thread {} of the job {} again, {why}. lotar stopped it: a ticket runs one thread at a time, none while it is blocked.",
            resumed.shown(),
            resumed.job_id
        ),
        Err(err) => format!(
            "T3 Code runs the thread {} of the job {} again, {why}. lotar takes over only one thread per ticket and could not stop this one ({err}): stop it in T3 Code.",
            resumed.shown(),
            resumed.job_id
        ),
    };
    comment(tasks_dir, ticket_id, &text);
}

/// The harnessmux session whose agent session is `thread`.
pub(super) fn session_of(thread: &str) -> Option<harnessmux::SessionRecord> {
    let registry = crate::services::agent_runner::registry();
    registry.list(None).ok()?.into_iter().filter(|record| record.agent_session.as_deref() == Some(thread)).max_by(|a, b| a.last_used.cmp(&b.last_used))
}

/// Whether a process owns the session, following its thread: its owner
/// answers, as a pid saved before a restart may be another process's now.
pub(super) fn followed(record: &harnessmux::SessionRecord) -> bool {
    let registry = crate::services::agent_runner::registry();
    super::block_on(harnessmux::ipc::owner_running(&registry, &record.name))
}

fn waits_for_answer(tasks_dir: &Path, resumed: &Resumed) -> bool {
    resumed
        .cli(tasks_dir)
        .and_then(|cli| t3_thread_show(&cli, &resumed.thread))
        .and_then(|shown| shown.get("pendingRequestCount").and_then(serde_json::Value::as_u64))
        .is_some_and(|count| count > 0)
}

/// The ticket's queued entries when every one is a job's retry after a
/// usage limit (`not_before`) and no job of it waits in this process.
fn limit_retries(tasks_dir: &Path, ticket_id: &str) -> Option<Vec<crate::services::agent_queue_service::AgentQueueEntry>> {
    let pending = crate::services::agent_queue_service::AgentQueueService::list_pending(tasks_dir).ok()?;
    let entries: Vec<_> = pending.into_iter().filter(|entry| crate::storage::identity::aliases_match(&entry.ticket_id, ticket_id)).collect();
    let in_memory = JOB_REGISTRY.lock().map_or(true, |registry| registry.pending_queue.iter().any(|job| job.ticket_id == ticket_id));
    (!entries.is_empty() && !in_memory && entries.iter().all(|entry| entry.not_before.is_some())).then_some(entries)
}

fn queued(tasks_dir: &Path, ticket_id: &str) -> bool {
    let pending = crate::services::agent_queue_service::AgentQueueService::list_pending(tasks_dir).unwrap_or_default();
    pending.iter().any(|entry| crate::storage::identity::aliases_match(&entry.ticket_id, ticket_id))
        || JOB_REGISTRY.lock().is_ok_and(|registry| registry.pending_queue.iter().any(|job| job.ticket_id == ticket_id))
}

fn comment(tasks_dir: &Path, ticket_id: &str, text: &str) {
    let _ = TaskService::add_comment_with_context(&mut Storage::new(tasks_dir), ticket_id, text, CommentContext::automation());
}

/// The request of a taken-over job when nothing holds the earlier one: a log
/// of an older build, or one without its `run_inputs` line.
const GO_ON: &str = "Go on with the ticket's work in this thread, where it stopped.";

/// What the job taking over the thread asks, should it run again (DEV-920):
/// the request of the usage-limit retry it replaces, else the earlier job's
/// from this process's record, else from its log's `User request` (a job
/// taken over itself writes the request it asks there, DEV-932), else
/// [`GO_ON`]. The job keeps the thread's profile.
fn takeover_request(
    resumed: &Resumed,
    ticket_id: &str,
    retried: Option<crate::api_types::AgentJobCreateRequest>,
    workspace_root: &Path,
    logs_dir: Option<&str>,
) -> crate::api_types::AgentJobCreateRequest {
    let recorded = || JOB_REGISTRY.lock().ok().and_then(|registry| registry.jobs.get(&resumed.job_id).and_then(|state| state.request.clone()));
    let mut request = retried.or_else(recorded).unwrap_or_else(|| crate::api_types::AgentJobCreateRequest {
        prompt: earlier_request(workspace_root, logs_dir, &resumed.job_id).unwrap_or_else(|| GO_ON.to_string()),
        ..Default::default()
    });
    request.ticket_id = ticket_id.to_string();
    request.runner = resumed.agent.is_none().then(|| AgentRunnerKind::T3.as_str().to_string());
    request.agent = resumed.agent.clone();
    request
}

/// The user request the job `job_id` started with, from its log's prompt.
fn earlier_request(workspace_root: &Path, logs_dir: Option<&str>, job_id: &str) -> Option<String> {
    let inputs = crate::services::agent_log_service::AgentLogService::load_run_inputs(workspace_root, logs_dir?, job_id).ok()??;
    let section = inputs.sections.iter().find(|section| section.heading == "User request")?;
    let text: String = inputs.prompt.chars().skip(section.start).take(section.length).collect();
    let request = text.trim().strip_prefix("User request:")?.trim();
    (!request.is_empty()).then(|| request.to_string())
}

/// Take the thread over as a new job of its job's profile: the ticket goes
/// back to that profile, the `job_started` rules run, and the job follows the
/// thread's run and ends like any job; `woken`: a background task started the
/// run while a retry waits. The new job's id, or why not.
fn adopt(
    tasks_dir: &Path,
    ticket_id: &str,
    resumed: &Resumed,
    retried: Option<crate::api_types::AgentJobCreateRequest>,
    carried_outcome: Option<crate::services::agent_queue_service::CarriedOutcome>,
    woken: bool,
) -> AgentResult<String> {
    let parsed = crate::storage::TaskId::parse(ticket_id).map_err(|err| err.to_string())?;
    let config = crate::config::resolution::config_for_project(tasks_dir, Some(&parsed.project))?;
    let profile = match resumed.agent.as_deref() {
        Some(name) => config.agent().agent_profiles.get(name).cloned().ok_or_else(|| format!("its profile {name} is no longer configured"))?,
        None => AgentProfileDetail { runner: AgentRunnerKind::T3.as_str().to_string(), ..Default::default() },
    };
    if profile.runner != AgentRunnerKind::T3.as_str() {
        return Err(format!("its profile {} runs on {} now", resumed.agent.as_deref().unwrap_or_default(), profile.runner).into());
    }
    let mut record = session_of(&resumed.thread).ok_or_else(|| "no harnessmux session has the thread".to_string())?;
    let name = record.name.clone();
    // The thread's run is a turn of its own, which T3 Code started: recorded as
    // one cut off, the session's resume follows it instead of sending a prompt.
    // harnessmux follows only a turn the record counts and the log hasn't ended.
    record.turns += 1;
    record.state = harnessmux::SessionState::Running;
    record.owner_pid = None;
    crate::services::agent_runner::registry().save(&record).map_err(|err| err.to_string())?;

    let mut storage = Storage::new(tasks_dir);
    let task = TaskService::get(&storage, ticket_id, None)?;
    let assignee = resumed.agent.as_deref().map(|agent| format!("@{agent}"));
    // The ticket goes back to the job's profile, so its rules match as they
    // did while the job ran; no assignment rule starts another job.
    if let Some(assignee) = assignee.as_ref().filter(|assignee| task.assignee.as_deref() != Some(assignee.as_str())) {
        let patch = crate::api_types::TaskUpdate { assignee: Some(assignee.clone()), ..Default::default() };
        TaskService::update_with_context(&mut storage, ticket_id, patch, TaskUpdateContext::automation_disabled())?;
    }

    let job_id = make_job_id();
    let started_at = time::now_rfc3339();
    let workspace_root = tasks_dir.parent().map(Path::to_path_buf).unwrap_or_else(|| tasks_dir.to_path_buf());
    let agent_logs_dir = crate::services::agent_log_service::effective_logs_dir(tasks_dir, config.agent().agent_logs_dir.as_deref());
    // The job pauses like any other on a usage limit and runs again then
    // (DEV-912): without a request it failed into the failure rules.
    let request = takeover_request(resumed, ticket_id, retried, &workspace_root, agent_logs_dir.as_deref());
    let function = super::job_function(Some(&request), &profile);
    let asks = request.prompt.clone();
    {
        let mut registry = JOB_REGISTRY.lock().map_err(|_| "the job registry is unavailable".to_string())?;
        registry.active_by_ticket.insert(ticket_id.to_string(), job_id.clone());
        prune_finished_jobs(&mut registry);
        registry.jobs.insert(
            job_id.clone(),
            AgentJobState {
                record: AgentJobRecord {
                    id: job_id.clone(),
                    ticket_id: ticket_id.to_string(),
                    tasks_dir: tasks_dir.to_path_buf(),
                    workspace_root,
                    agent_logs_dir,
                    runner: AgentRunnerKind::T3.as_str().to_string(),
                    agent_profile: resumed.agent.clone(),
                    status: AgentJobStatus::Queued,
                    queued_at: None,
                    created_at: started_at.clone(),
                    started_at: None,
                    finished_at: None,
                    exit_code: None,
                    last_message: None,
                    summary: None,
                    session_id: Some(name.clone()),
                    worktree_path: resumed.worktree_path.clone(),
                    worktree_branch: resumed.worktree_branch.clone(),
                    model: profile.model.clone(),
                    effort: profile.effort.clone(),
                    usage: None,
                    incomplete_token_usage: false,
                    question: None,
                    stalled_since: None,
                    last_message_at: None,
                    is_merge_job: is_merge_job_candidate(tasks_dir, &task, resumed.agent.as_deref()),
                },
                events: Vec::new(),
                next_sequence: 0,
                agent_signs: 0,
                runtime: None,
                cancellation_finalized: false,
                runner_failed: false,
                runner_errors: Vec::new(),
                worker_running: true,
                main_head_at_start: None,
                checks_since: None,
                assignee_at_start: None,
                request: Some(request),
                unrouted_request: None,
                fallback_not_before: None,
                fallback_limited: Vec::new(),
                fallback_note: None,
                commit_retry: None,
                carried_outcome: None,
                after_limit: false,
                scope: super::JobScope {
                    commits: super::job_commits_with(&config, &profile),
                    provider: super::job_provider(&crate::services::provider_registry::ProviderRegistry::of(&config), &profile),
                    runner: profile.runner.clone(),
                    function,
                },
                #[cfg(feature = "machine")]
                antigravity_usage: None,
                handed_back: false,
                queue_entry: None,
                merge_slot_freed: false,
            },
        );
        // It counts toward max_parallel_jobs, so queued jobs wait for it.
        registry.running_count += 1;
        if woken {
            crate::services::agent_active_jobs::mark_woken(tasks_dir, &job_id, &resumed.run);
        }
        // Other processes see it before the ticket's lock goes; one that
        // takes it over after this process died follows the same thread.
        if let Some(state) = registry.jobs.get(&job_id) {
            crate::services::agent_active_jobs::register(tasks_dir, &active_record_of(state, ticket_id, &started_at, Some(name.clone())));
            if state.record.is_merge_job {
                crate::services::agent_active_jobs::mark_merge_slot(tasks_dir, &job_id, ticket_id);
            }
        }
    }
    let what = match assignee.as_deref() {
        Some(assignee) => format!("{ticket_id} goes back to {assignee}, and the job's end rules run when the thread's run ends"),
        None => "the job's end rules run when the thread's run ends".to_string(),
    };
    let cause = if woken {
        "a background task the paused job left running woke it"
    } else {
        "it resumed a turn a restart or a usage limit cut off, or someone wrote in the thread"
    };
    let retry = if woken { " The retry after the usage limit stays queued and waits for that end." } else { "" };
    let text = format!(
        "T3 Code runs the thread {} of the job {} again, with no lotar job ({cause}). lotar takes it over as the job {job_id}: {what}.{retry}",
        resumed.shown(),
        resumed.job_id
    );
    comment(tasks_dir, ticket_id, &text);
    let (tasks_dir, ticket_id, old_job) = (tasks_dir.to_path_buf(), ticket_id.to_string(), resumed.job_id.clone());
    let new_job = job_id.clone();
    let worktree = (resumed.worktree_path.clone(), resumed.worktree_branch.clone());
    let host = resumed.host.clone();
    std::thread::spawn(move || {
        let job_id = new_job.as_str();
        let _slot = RunningJobSlot { job_id, ticket_id: &ticket_id, tasks_dir: &tasks_dir, started: jiff::Timestamp::now() };
        if !start_job(job_id, AgentRunnerKind::T3, &profile, &tasks_dir, &ticket_id, &config, &started_at, Some(worktree)) {
            return;
        }
        // What it asks, for a takeover of it in a process that has no record of it.
        super::run_inputs::record(
            job_id,
            super::run_inputs::takeover_inputs(AgentRunnerKind::T3, &asks, super::run_inputs::agent_profile_of(job_id), &profile, &name),
        );
        // What the job paused on a usage limit recorded, as its retry would have.
        if let Some(carried) = carried_outcome {
            super::carry_outcome(job_id, &tasks_dir, &ticket_id, carried);
        }
        // Other processes see that this job follows the session.
        let active = JOB_REGISTRY
            .lock()
            .ok()
            .and_then(|registry| registry.jobs.get(job_id).map(|state| active_record_of(state, &ticket_id, &started_at, Some(name.clone()))));
        if let Some(active) = active.as_ref() {
            crate::services::agent_active_jobs::register(&tasks_dir, active);
        }
        update_job(job_id, |state| {
            let note = format!("T3 Code runs the thread of the job {old_job} again, with no lotar job; this job takes it over.");
            record_and_emit(state, "agent_job_progress", Some(note));
        });
        let why = format!("T3 Code runs the thread of the job {old_job} again");
        resume_session_to_end(
            job_id,
            AgentRunnerKind::T3,
            AgentRunnerKind::T3.as_str(),
            &name,
            &profile,
            &tasks_dir,
            &ticket_id,
            &config,
            &why,
            host.as_deref(),
        );
    });
    Ok(job_id)
}
