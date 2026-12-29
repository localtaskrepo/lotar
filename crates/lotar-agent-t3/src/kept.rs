//! T3 Code threads lotar kept active (DEV-747). A job settles its own
//! thread only when it completes (also when its ticket then waits for a
//! person, DEV-1909), so the threads of failed or cancelled jobs, and those
//! T3 Code refused to settle, would stay active for good. Such a thread is
//! settled once its ticket is done, or once the thread of a later job on the
//! ticket is settled: that job moved the ticket on. A new job settles the
//! threads of the ticket's earlier jobs, and a done ticket all of its
//! threads, whatever their run's outcome (DEV-876). A done ticket's job
//! thread no job log names any more is found by its title (DEV-810). A
//! thread whose run ended otherwise than `completed` is settled through T3
//! Code's internal API, as harnessmux settles only completed ones (DEV-917).

use super::{SETTLE_TIMEOUT, resumed, settle_session, ticket_done_state, workspace_root_of};
use crate::config::AgentConfigExt;
use crate::config::types::AgentRunnerKind;
use crate::errors::AgentResult;
use crate::services::agent_log_service::{AgentLogService, JobLogEntry};
use crate::utils::time;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// The threads whose settle failed in this process, so a failure is noted
/// once, not at every look.
static FAILED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// A thread of an ended `t3` job with the newest job that ran it, if a job log still names it.
pub(super) struct Thread {
    ticket_id: String,
    /// The newest job's id and log folder.
    job: Option<(String, String)>,
    agent: Option<String>,
    thread: String,
    ended_at: String,
    /// The agent host the thread runs on, by name (DEV-901).
    #[cfg_attr(not(feature = "machine"), expect(dead_code, reason = "only feature `machine` lists threads on hosts"))]
    host: Option<String>,
}

impl Thread {
    /// The ticket and agent profile of the thread's job.
    pub(super) fn job(&self) -> (&str, Option<&str>) {
        (&self.ticket_id, self.agent.as_deref())
    }
}

/// Each thread of the tasks directory's ended `t3` jobs, whatever their outcome, by ticket and oldest job first.
pub(super) fn threads(tasks_dir: &Path) -> BTreeMap<String, Vec<Thread>> {
    let root = workspace_root_of(tasks_dir);
    let mut by_thread: HashMap<String, Thread> = HashMap::new();
    for logs_dir in super::job_log_dirs(tasks_dir) {
        for job in AgentLogService::load_job_summaries(&root, &logs_dir).into_iter().filter(|job| job.header.runner == AgentRunnerKind::T3.as_str()) {
            let Some(status) = &job.status else { continue };
            let Some(thread) = status.agent_session.clone() else { continue };
            if by_thread.get(&thread).is_some_and(|newer| newer.ended_at >= status.at) {
                continue;
            }
            let Ok(ticket) = crate::storage::TaskId::parse(&job.header.ticket_id) else { continue };
            let kept = Thread {
                ticket_id: ticket.canonical(),
                job: Some((job.header.job_id.clone(), logs_dir.clone())),
                agent: job.header.agent_profile.clone(),
                thread: thread.clone(),
                ended_at: status.at.clone(),
                host: job.header.host.clone(),
            };
            by_thread.insert(thread, kept);
        }
    }
    let mut by_ticket: BTreeMap<String, Vec<Thread>> = BTreeMap::new();
    for thread in by_thread.into_values() {
        by_ticket.entry(thread.ticket_id.clone()).or_default().push(thread);
    }
    for threads in by_ticket.values_mut() {
        threads.sort_by(|a, b| a.ended_at.cmp(&b.ended_at));
    }
    by_ticket
}

#[cfg(feature = "machine")]
/// A job thread on an agent host, with the newest job that ran it (DEV-990).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HostThread {
    /// The host's name.
    pub(super) host: String,
    pub(super) thread: String,
    /// The newest job's id: a job that continues the thread is new work there.
    pub(super) job: String,
}

#[cfg(feature = "machine")]
impl HostThread {
    /// The thread and its newest job, as lotar notes what a host's list showed of it.
    pub(super) fn key(&self) -> String {
        format!("{} {}", self.thread, self.job)
    }
}

#[cfg(feature = "machine")]
/// The threads of the tasks directory's ended `t3` jobs on agent hosts (DEV-990).
pub(super) fn hosted_threads(tasks_dir: &Path) -> Vec<HostThread> {
    threads(tasks_dir)
        .into_values()
        .flatten()
        .filter_map(|thread| Some(HostThread { host: thread.host?, job: thread.job.map(|(id, _)| id).unwrap_or_default(), thread: thread.thread }))
        .collect()
}

/// Whether a thread `t3 thread list` shows with `status` has no run going, so
/// settling it stops nothing: completed, failed, interrupted, cancelled, idle
/// (DEV-876).
fn ended(status: &str) -> bool {
    !matches!(status, "" | "running" | "waiting" | "queued" | "starting" | "preparing")
}

/// Whether a project of the tasks directory has a `t3` agent profile, so T3 Code may hold job threads no job log names.
pub(super) fn runs_t3(tasks_dir: &Path) -> bool {
    let mut projects = vec![None];
    projects.extend(crate::utils::filesystem::list_visible_subdirs(tasks_dir).into_iter().map(|(prefix, _)| Some(prefix)));
    projects.into_iter().any(|project| {
        crate::config::resolution::config_for_project(tasks_dir, project.as_deref())
            .is_ok_and(|config| config.agent().agent_profiles.values().any(|profile| profile.runner == AgentRunnerKind::T3.as_str()))
    })
}

/// How long settling kept threads may take as a job ends, listing them
/// included: the threads still due then wait for the next look (DEV-969).
const JOB_END_BUDGET: Duration = Duration::from_secs(3 * 60);

/// Settle the kept threads now, asking T3 Code for its threads: as a job ends,
/// within [`JOB_END_BUDGET`].
pub(super) fn settle_now(tasks_dir: &Path) {
    let deadline = Instant::now() + crate::services::agent_env::t3_limit(JOB_END_BUDGET);
    let threads = threads(tasks_dir);
    if threads.is_empty() && !runs_t3(tasks_dir) {
        return;
    }
    let clis = super::t3_clis(tasks_dir, threads.values().flatten().map(Thread::job));
    // T3 Code can't list its threads: the next look tries again.
    if let Some(listing) = resumed::list_threads(&clis, tasks_dir) {
        settle(tasks_dir, threads, &listing, Some(deadline));
    }
}

/// Settle the ended threads of the ticket's earlier jobs as a new `t3` job
/// starts on it, all but `own`, the thread the job continues; the notes for
/// its log. T3 Code resumes a thread a usage limit failed at the limit's
/// reset, also when a later job, such as the limited job's retry, took its
/// work over; a settled thread it never resumes (DEV-836). The new job is the
/// ticket's attempt now, so no earlier one stays in the sidebar (DEV-876).
/// A thread whose run still goes is left to the look ([`resumed::look`]).
pub(super) fn settle_superseded(tasks_dir: &Path, ticket_id: &str, own: Option<&str>) -> Vec<String> {
    let Some(earlier) = threads(tasks_dir).remove(ticket_id) else { return Vec::new() };
    let earlier: Vec<Thread> = earlier.into_iter().filter(|thread| Some(thread.thread.as_str()) != own).collect();
    if earlier.is_empty() {
        return Vec::new();
    }
    let clis = super::t3_clis(tasks_dir, earlier.iter().map(Thread::job));
    let Some(listing) = resumed::list_threads(&clis, tasks_dir) else { return Vec::new() };
    let listed = &listing.threads;
    let mut notes = Vec::new();
    for thread in &earlier {
        let Some(shown) = listed.get(&thread.thread).filter(|shown| !shown.settled && ended(&shown.status)) else { continue };
        let link = shown.link.as_deref().unwrap_or(&thread.thread);
        let Some((job, _)) = thread.job.as_ref() else { continue };
        let status = &shown.status;
        let note = match settle_ended(tasks_dir, thread) {
            Ok(()) => format!("Settled the T3 Code thread {link} of the earlier job {job} ({status}): this job is the ticket's attempt now."),
            Err(err) => format!("Could not settle the T3 Code thread {link} of the earlier job {job} ({status}), so it stays in T3 Code's sidebar: {err}"),
        };
        notes.push(note);
    }
    notes
}

/// Settle each ticket's kept threads, those `listed` shows unsettled: on a
/// done ticket all whose run ended, whatever its outcome (DEV-876), else the
/// completed ones of jobs that ended before the job of a settled thread, or
/// of one `listed` leaves out: T3 Code lists no older settled threads and no
/// archived ones (DEV-941). A done ticket's job threads no job log names count
/// too ([`unlogged`]). A thread whose T3 Code server couldn't list its threads
/// is left out: it may be listed as unsettled the next time (DEV-1021). Past
/// `deadline` none is settled any more: the next look settles those.
pub(super) fn settle(tasks_dir: &Path, mut threads: BTreeMap<String, Vec<Thread>>, listed: &resumed::Listing, deadline: Option<Instant>) {
    for threads in threads.values_mut() {
        threads.retain(|thread| listed.lists_job(tasks_dir, &thread.ticket_id, thread.agent.as_deref()));
    }
    for thread in unlogged(tasks_dir, &threads, &listed.threads) {
        threads.entry(thread.ticket_id.clone()).or_default().insert(0, thread);
    }
    for (ticket_id, threads) in threads {
        if !threads.iter().any(|thread| listed.get(&thread.thread).is_some_and(|shown| !shown.settled && ended(&shown.status))) {
            continue;
        }
        let done = ticket_done_state(tasks_dir, &ticket_id) == Some(true);
        let due = due(&threads, listed, done);
        if !due.is_empty() && !settle_ticket(tasks_dir, &ticket_id, &due, deadline) {
            if !crate::services::agent_env::test_silent() {
                eprintln!("[lotar] Settling kept T3 Code threads took its time as the job ended: the next look settles the rest.");
            }
            return;
        }
    }
}

/// The ticket's `threads`, oldest job first, that are due to be settled, with
/// what `listed` shows of them: on a `done` ticket the unsettled ones whose
/// run ended, else the unsettled completed ones before the newest settled or
/// unlisted one. A thread `listed` names unknown, on a host it didn't ask
/// and no earlier list showed settled, is neither (DEV-990).
fn due<'a>(threads: &'a [Thread], listed: &'a resumed::Listing, done: bool) -> Vec<(&'a Thread, &'a resumed::Listed)> {
    let unknown = |thread: &Thread| listed.unknown.contains(&thread.thread);
    let upto = if done {
        threads.len()
    } else {
        threads.iter().rposition(|thread| !unknown(thread) && listed.get(&thread.thread).is_none_or(|shown| shown.settled)).unwrap_or(0)
    };
    threads[..upto]
        .iter()
        .filter_map(|thread| listed.get(&thread.thread).map(|shown| (thread, shown)))
        .filter(|(_, shown)| !shown.settled && if done { ended(&shown.status) } else { shown.status == "completed" })
        .collect()
}

/// The T3 runtime modes harnessmux launches a job's thread in, by the profile's
/// permissions: read-only, workspace (the default) and full. Threads from before
/// harnessmux 0.6.1 all ran in `full-access` (DEV-1096).
const JOB_RUNTIME_MODES: [&str; 3] = ["approval-required", "auto-accept-edits", "full-access"];

/// The job threads `listed` shows that no job log names: unsettled, their run
/// ended in any way ([`ended`], DEV-876), run in a [`JOB_RUNTIME_MODES`] mode as a job's thread does (the owner's own run in `auto`),
/// and titled with the ID of a done ticket of the tasks directory, as a job
/// names its thread (`<ID> <title>`, or `<ID> fix: <title>` by `thread_name`).
/// The title's second word names the profile when one of that name is configured.
fn unlogged(tasks_dir: &Path, logged: &BTreeMap<String, Vec<Thread>>, listed: &HashMap<String, resumed::Listed>) -> Vec<Thread> {
    let known: HashSet<&str> = logged.values().flatten().map(|thread| thread.thread.as_str()).collect();
    let mut done: HashMap<String, bool> = HashMap::new();
    let mut found = Vec::new();
    for (id, shown) in listed {
        if known.contains(id.as_str()) || shown.settled || !ended(&shown.status) || !JOB_RUNTIME_MODES.contains(&shown.runtime_mode.as_str()) {
            continue;
        }
        let mut words = shown.title.split_whitespace();
        let Some(ticket) = words.next().and_then(|word| crate::storage::TaskId::parse(word).ok()) else { continue };
        let ticket_id = ticket.canonical();
        if !*done.entry(ticket_id.clone()).or_insert_with(|| ticket_done_state(tasks_dir, &ticket_id) == Some(true)) {
            continue;
        }
        let profiles = crate::config::resolution::config_for_project(tasks_dir, Some(&ticket.project)).ok().map(|config| config.agent().agent_profiles.clone());
        let agent = words.next().and_then(|word| word.strip_suffix(':')).filter(|name| profiles.as_ref().is_some_and(|profiles| profiles.contains_key(*name)));
        found.push(Thread { ticket_id, job: None, agent: agent.map(str::to_string), thread: id.clone(), ended_at: String::new(), host: None });
    }
    found.sort_by(|a, b| a.thread.cmp(&b.thread));
    found
}

/// Settle `threads` of the ticket, each with what `t3 thread list` shows of it, under its lock, so one process at a time
/// settles them; each one's newest job says how it went. A `completed` thread is settled through harnessmux, which
/// checks `t3 thread show` first; one whose run ended otherwise through T3 Code's internal API, as harnessmux refuses
/// it (DEV-917). Each settle waits at most until `deadline`; false when it passed before the last thread.
fn settle_ticket(tasks_dir: &Path, ticket_id: &str, threads: &[(&Thread, &resumed::Listed)], deadline: Option<Instant>) -> bool {
    let Some(_lock) = crate::services::agent_active_jobs::lock_resumed_threads(tasks_dir, ticket_id) else { return true };
    let prefix = crate::storage::TaskId::parse(ticket_id).ok().map(|parsed| parsed.project);
    let config = crate::config::resolution::config_for_project(tasks_dir, prefix.as_deref()).ok();
    for &(thread, shown) in threads {
        let limit = crate::services::agent_env::t3_limit(SETTLE_TIMEOUT);
        let limit = match deadline.map(|deadline| deadline.saturating_duration_since(Instant::now())) {
            Some(left) if left.is_zero() => return false,
            Some(left) => limit.min(left),
            None => limit,
        };
        // A session a process follows runs the thread now.
        let record = resumed::session_of(&thread.thread);
        if record.as_ref().is_some_and(resumed::followed) {
            continue;
        }
        let link = shown.link.as_deref();
        let settled = match config.as_ref() {
            _ if shown.status != "completed" => settle_ended(tasks_dir, thread).map(|()| link.unwrap_or(&thread.thread).to_string()),
            Some(config) => record_for(tasks_dir, &thread.thread, record, thread.agent.as_deref(), config)
                .and_then(|record| settle_session(&record, thread.agent.as_deref(), config, limit)),
            None => Err(format!("{ticket_id}'s configuration can't be read").into()),
        };
        match settled {
            Ok(settled_link) => note(tasks_dir, thread, format!("Settled the T3 Code thread {settled_link}")),
            Err(err) if FAILED.lock().is_ok_and(|mut failed| failed.insert(thread.thread.clone())) => {
                note(tasks_dir, thread, format!("The T3 Code thread {} was not settled: {err}", link.unwrap_or(&thread.thread)));
            }
            Err(_) => {}
        }
    }
    true
}

/// Settle `thread`, whose run ended otherwise than `completed`, through the internal API (`thread.settle`) of the T3
/// Code server its job's profile ran it on (DEV-1021).
fn settle_ended(tasks_dir: &Path, thread: &Thread) -> AgentResult<()> {
    let cli = super::job_t3_cli(tasks_dir, &thread.ticket_id, thread.agent.as_deref())
        .ok_or_else(|| "harnessmux has no t3 agent to reach T3 Code with".to_string())?;
    super::thread_api::settle_thread(&cli, &thread.thread)
}

/// The harnessmux record to settle `thread` with: the session that holds it, else one made for it, as a ticket's next
/// job reuses its session's name and its record then holds only the newest thread (DEV-810). `t3` runs in the
/// repository's checkout when the session's directory is gone (a worktree the merge removed).
fn record_for(
    tasks_dir: &Path,
    thread: &str,
    record: Option<harnessmux::SessionRecord>,
    agent: Option<&str>,
    config: &crate::config::types::ResolvedConfig,
) -> AgentResult<harnessmux::SessionRecord> {
    let checkout = || super::resolve_repo_root(tasks_dir).unwrap_or_else(|| workspace_root_of(tasks_dir));
    let mut record = match record {
        Some(record) => record,
        None => {
            let profile = match agent.and_then(|name| config.agent().agent_profiles.get(name)) {
                Some(profile) => crate::services::agent_runner::session_profile(profile, HashMap::new())?,
                None => harnessmux::Profile::default(),
            };
            harnessmux::SessionRecord::new("lotar-settle", AgentRunnerKind::T3.as_str(), &checkout(), profile).map_err(|err| err.to_string())?
        }
    };
    record.agent_session = Some(thread.to_string());
    if !record.cwd.is_dir() {
        record.cwd = checkout();
    }
    Ok(record)
}

/// Write `message` to the process's log (the server's or queue worker's stderr) and, when a job log names the thread,
/// to the log of its job, which ended: a job this process still holds gets it as an event too.
fn note(tasks_dir: &Path, thread: &Thread, message: String) {
    if !crate::services::agent_env::test_silent() {
        eprintln!("[lotar] {}: {message}", thread.ticket_id);
    }
    let Some((job_id, logs_dir)) = thread.job.as_ref() else { return };
    let mut held = false;
    super::update_job(job_id, |state| {
        held = true;
        super::record_and_emit(state, "agent_job_progress", Some(message.clone()));
    });
    if held {
        return;
    }
    let root = workspace_root_of(tasks_dir);
    let sequence = AgentLogService::load_job(&root, logs_dir, job_id)
        .ok()
        .flatten()
        .map(|saved| super::saved_events(&saved).iter().map(|event| event.sequence).max().unwrap_or(0) + 1);
    let entry = JobLogEntry {
        kind: "agent_job_progress".to_string(),
        at: time::now_rfc3339(),
        message: Some(message),
        sequence,
        tool: None,
        plan: None,
        transcript: None,
        question: None,
    };
    let _ = AgentLogService::append_event(&root, Some(logs_dir), job_id, entry);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::agent_log_service::{DEFAULT_LOGS_DIR, JobLogHeader, JobStatusLine};
    use std::collections::{HashMap, HashSet};

    fn ended_job(workspace: &Path, logs_dir: &str, job_id: &str, agent: Option<&str>, thread: &str) {
        let header = JobLogHeader {
            job_id: job_id.to_string(),
            ticket_id: "AJB-1".to_string(),
            runner: "t3".to_string(),
            created_at: time::now_rfc3339(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: agent.map(str::to_string),
            host: None,
        };
        AgentLogService::init_log(workspace, Some(logs_dir), header).unwrap();
        let status = JobStatusLine {
            status: "completed".to_string(),
            at: time::now_rfc3339(),
            exit_code: Some(0),
            summary: None,
            usage: None,
            round_kind: None,
            session_id: None,
            worktree_path: None,
            worktree_branch: None,
            ticket_commit: None,
            agent_session: Some(thread.to_string()),
            resumes_at: None,
        };
        AgentLogService::write_status_with_usage(workspace, Some(logs_dir), job_id, status).unwrap();
    }

    /// DEV-1021: a T3 Code server that can't list its threads leaves out only
    /// its own jobs' threads: the profile's healthy server still lists its
    /// threads, and a thread of the failing server doesn't count as settled.
    #[cfg(unix)]
    #[test]
    fn a_failing_server_leaves_the_threads_of_a_healthy_profile_server_listed() {
        let dir = tempfile::tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let global = dir.path().join("global.sh");
        std::fs::write(&global, "exit 1\n").unwrap();
        let profile = dir.path().join("profile.sh");
        let listing = r#"[ "$1 $2" = 'thread list' ] || exit 1
echo '[{"threadId":"mcp:profile","status":"completed","settled":false}]'
"#;
        std::fs::write(&profile, listing).unwrap();
        let harnessmux = dir.path().join("harnessmux");
        std::fs::create_dir_all(harnessmux.join("config")).unwrap();
        std::fs::write(harnessmux.join("config/agents.toml"), format!("[agents.t3]\ncommand = [\"/bin/sh\", \"{}\"]\n", global.display())).unwrap();
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            format!("default:\n  project: AJB\nagents:\n  other-t3:\n    runner: t3\n    command: /bin/sh\n    args: ['{}']\n", profile.display()),
        )
        .unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("HARNESSMUX_HOME", &harnessmux);
            std::env::set_var("T3CODE_HOME", dir.path().join("no-t3-server"));
            std::env::set_var("LOTAR_TEST_SILENT", "1");
        }
        let logs_dir = tasks_dir.join(DEFAULT_LOGS_DIR).to_string_lossy().to_string();
        ended_job(dir.path(), &logs_dir, "job-dev1021-global", None, "mcp:global");
        ended_job(dir.path(), &logs_dir, "job-dev1021-profile", Some("other-t3"), "mcp:profile");

        let kept = threads(&tasks_dir);
        let clis = super::super::t3_clis(&tasks_dir, kept.values().flatten().map(Thread::job));
        assert_eq!(clis.len(), 2, "the agent table's server and the profile's");
        let listing = resumed::list_threads(&clis, &tasks_dir).expect("the profile's server lists its threads");
        assert!(listing.threads.contains_key("mcp:profile"));
        assert!(listing.lists_job(&tasks_dir, "AJB-1", Some("other-t3")), "the profile's thread, absent or not, is known");
        assert!(!listing.lists_job(&tasks_dir, "AJB-1", None), "the global server's threads are left out, not settled");
    }

    /// DEV-1340: the server's look every 30 s per served folder reads the
    /// job logs' headers and status lines from the cached summaries, not
    /// every log with all its events, and still finds each ended thread.
    #[cfg(unix)]
    #[test]
    fn the_periodic_look_reads_no_job_log_in_full() {
        let dir = tempfile::tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        let failing = dir.path().join("t3.sh");
        std::fs::write(&failing, "exit 1\n").unwrap();
        let harnessmux = dir.path().join("harnessmux");
        std::fs::create_dir_all(harnessmux.join("config")).unwrap();
        std::fs::write(harnessmux.join("config/agents.toml"), format!("[agents.t3]\ncommand = [\"/bin/sh\", \"{}\"]\n", failing.display())).unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("HARNESSMUX_HOME", &harnessmux);
            std::env::set_var("T3CODE_HOME", dir.path().join("no-t3-server"));
            std::env::set_var("LOTAR_TEST_SILENT", "1");
        }
        let logs_dir = tasks_dir.join(DEFAULT_LOGS_DIR).to_string_lossy().to_string();
        ended_job(dir.path(), &logs_dir, "job-dev1340-a", None, "mcp:a");
        ended_job(dir.path(), &logs_dir, "job-dev1340-b", None, "mcp:b");
        let whole = || crate::services::agent_log_service::WHOLE_READS.load(std::sync::atomic::Ordering::Relaxed);
        let before = whole();

        resumed::look(&tasks_dir);
        let kept = threads(&tasks_dir);

        let mut found: Vec<&str> = kept.values().flatten().map(|thread| thread.thread.as_str()).collect();
        found.sort_unstable();
        assert_eq!(found, ["mcp:a", "mcp:b"]);
        assert_eq!(whole() - before, 0, "the look read job logs in full");
    }

    #[test]
    fn the_t3_clis_resolve_each_project_and_profile_once() {
        let dir = tempfile::tempdir().unwrap();
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("HARNESSMUX_HOME", dir.path().join("harnessmux"));
            std::env::set_var("T3CODE_HOME", dir.path().join("no-t3-server"));
            std::env::set_var("LOTAR_TEST_SILENT", "1");
        }
        let tickets: Vec<String> = (1..=50).map(|n| format!("DEV-{n}")).chain((1..=50).map(|n| format!("STD-{n}"))).collect();
        let lookups = || crate::PROFILE_LOOKUPS.load(std::sync::atomic::Ordering::Relaxed);
        let before = lookups();

        super::super::t3_clis(&tasks_dir, tickets.iter().map(|ticket| (ticket.as_str(), Some("fix"))).chain([("DEV-1", None)]));

        assert_eq!(lookups() - before, 2, "one config lookup per project and profile, not per job");
    }

    fn thread(id: &str, host: Option<&str>) -> Thread {
        Thread { ticket_id: "DEV-1".to_string(), job: None, agent: None, thread: id.to_string(), ended_at: String::new(), host: host.map(str::to_string) }
    }

    fn due_ids(threads: &[Thread], unknown: &[&str]) -> Vec<String> {
        let shown: HashMap<String, resumed::Listed> = [("mac".to_string(), resumed::Listed::of("completed", false))].into();
        let listed = resumed::Listing { threads: shown, unknown: unknown.iter().map(|id| (*id).to_string()).collect::<HashSet<_>>(), unreachable: Vec::new() };
        due(threads, &listed, false).into_iter().map(|(thread, _)| thread.thread.clone()).collect()
    }

    /// DEV-990: a newer thread on a host the list didn't ask, that no
    /// earlier list showed settled, is unknown, so an older completed Mac
    /// thread of the open ticket stays kept; one an earlier look showed
    /// settled (or this look left out) settles it.
    #[test]
    fn a_thread_on_an_unlisted_host_does_not_settle_earlier_threads() {
        let threads = [thread("mac", None), thread("dyson", Some("dyson"))];
        assert!(due_ids(&threads, &["dyson"]).is_empty(), "dyson wasn't asked: its thread may still be unsettled");
        assert_eq!(due_ids(&threads, &[]), ["mac"], "dyson's thread known settled: the earlier one goes too");
    }
}
