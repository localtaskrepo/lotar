//! A running job the load supervisor paused (DEV-1241): the process that
//! runs the job stops its processes (SIGSTOP) while the supervisor lists it
//! as paused, and continues them (SIGCONT) once it no longer does, or as the
//! job ends in any way. Its [`super::watch::JobWatch`] drives it, so a paused
//! job doesn't stall.

use super::{JOB_REGISTRY, record_and_emit, should_stop_job, update_job};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// How often the job reads the supervisor's list.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// How often the job runs the supervisor's step, which itself changes once a minute.
const SUPERVISE_EVERY: Duration = Duration::from_secs(30);

/// The time a job was paused before, and since when it is paused now.
type PausedTime = (Duration, Option<Instant>);

/// How long each job of this process was paused, and since when it is now:
/// `agent run --wait --timeout` doesn't count that time. A job's total stays
/// until the job leaves the registry, as the wait goes on through the job's
/// end automation.
static PAUSED_TIME: LazyLock<Mutex<HashMap<String, PausedTime>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// How long the job has been paused in all, so far.
pub fn paused_time(job_id: &str) -> Duration {
    PAUSED_TIME
        .lock()
        .ok()
        .and_then(|times| times.get(job_id).map(|(total, since)| *total + since.map_or(Duration::ZERO, |since| since.elapsed())))
        .unwrap_or_default()
}

/// Why the load supervisor lists the job as paused; `None`: it runs. A build
/// without feature `machine` has no supervisor and pauses no job.
#[cfg(feature = "machine")]
fn paused_why(job_id: &str) -> Option<String> {
    crate::services::load_supervisor::paused().into_iter().find(|paused| paused.job_id == job_id).map(|paused| paused.why)
}

#[cfg(not(feature = "machine"))]
fn paused_why(_job_id: &str) -> Option<String> {
    None
}

/// Forget the paused time of a job that left the registry.
pub(super) fn forget_paused_time(job_id: &str) {
    if let Ok(mut times) = PAUSED_TIME.lock() {
        times.remove(job_id);
    }
}

fn note_paused(job_id: &str, paused: bool) {
    if let Ok(mut times) = PAUSED_TIME.lock() {
        let (total, since) = times.entry(job_id.to_string()).or_default();
        match (paused, since.take()) {
            (true, None) => *since = Some(Instant::now()),
            (true, Some(was)) => *since = Some(was),
            (false, Some(was)) => *total += was.elapsed(),
            (false, None) => {}
        }
    }
}

pub(super) struct LoadPause {
    job_id: String,
    tasks_dir: PathBuf,
    next_look: Instant,
    next_supervise: Instant,
    /// The processes it stopped, and since when.
    stopped: Option<(HashSet<u32>, Instant)>,
    /// It was told to pause while a check held the check lock: it waits for the check to end.
    deferred: bool,
    /// When the job's thread first ran ([`thread_since`]), read at its first
    /// pause, as it reads the job logs.
    thread_since: Option<Option<String>>,
}

impl LoadPause {
    pub(super) fn new(job_id: &str, tasks_dir: &Path) -> Self {
        let now = Instant::now();
        Self {
            job_id: job_id.to_string(),
            tasks_dir: tasks_dir.to_path_buf(),
            next_look: now,
            next_supervise: now,
            stopped: None,
            deferred: false,
            thread_since: None,
        }
    }

    pub(super) fn is_stopped(&self) -> bool {
        self.stopped.is_some()
    }

    /// As if the supervisor's pause had stopped the job's processes.
    #[cfg(test)]
    pub(super) fn stop_for_test(&mut self) {
        self.stopped = Some((HashSet::new(), Instant::now()));
    }

    /// Stop or continue the job's processes as the supervisor's list says;
    /// a job that is being stopped continues first, so SIGTERM reaches it.
    pub(super) fn tick(&mut self) {
        let now = Instant::now();
        if self.stopped.is_some() && should_stop_job(&self.job_id) {
            self.resume("as the job ends");
            return;
        }
        if now < self.next_look {
            return;
        }
        self.next_look = now + LOOK_EVERY;
        if now >= self.next_supervise {
            self.next_supervise = now + SUPERVISE_EVERY;
            crate::services::agent_queue_service::AgentQueueService::supervise_load(&self.tasks_dir);
        }
        match paused_why(&self.job_id) {
            Some(why) => self.pause(&why),
            None if self.stopped.is_some() => self.resume("as the load fell"),
            None => self.deferred = false,
        }
    }

    /// Stop the job's processes, also those started since the last look.
    fn pause(&mut self, why: &str) {
        let Some(found) = job_processes(&self.job_id, &mut self.thread_since) else { return };
        if self.stopped.is_none() && found.check_lock {
            if !self.deferred {
                self.deferred = true;
                self.log(&format!("The load supervisor pauses the job once its check under the machine's check lock ends: {why}"));
            }
            return;
        }
        for pid in &found.pids {
            signal(*pid, true);
        }
        match self.stopped.as_mut() {
            Some((pids, _)) => pids.extend(found.pids),
            None => {
                self.stopped = Some((found.pids, Instant::now()));
                note_paused(&self.job_id, true);
                self.log(&format!("Paused by the load supervisor: {why}"));
            }
        }
    }

    /// Continue every process it stopped and any of the job's left stopped.
    pub(super) fn resume(&mut self, why: &str) {
        let Some((mut pids, since)) = self.stopped.take() else { return };
        pids.extend(job_processes(&self.job_id, &mut self.thread_since).map(|found| found.pids).unwrap_or_default());
        for pid in pids {
            signal(pid, false);
        }
        note_paused(&self.job_id, false);
        self.deferred = false;
        self.log(&format!("Resumed by the load supervisor after {} min, {why}.", since.elapsed().as_secs() / 60));
    }

    fn log(&self, message: &str) {
        update_job(&self.job_id, |state| {
            state.record.last_message = Some(message.to_string());
            record_and_emit(state, "agent_job_progress", Some(message.to_string()));
        });
    }
}

impl Drop for LoadPause {
    fn drop(&mut self) {
        self.resume("as the job ends");
    }
}

/// SIGSTOP (`stop`) or SIGCONT to `pid`.
fn signal(pid: u32, stop: bool) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(pid) {
        // SAFETY: plain signal delivery to the job's own processes.
        unsafe {
            let _ = libc::kill(pid, if stop { libc::SIGSTOP } else { libc::SIGCONT });
        }
    }
    #[cfg(not(unix))]
    let _ = (pid, stop);
}

/// The processes of a job, and whether one of them runs a check under the machine's check lock.
struct Found {
    pids: HashSet<u32>,
    check_lock: bool,
}

/// The job's processes: its `command` runner and the processes working in
/// its worktree that started with or after the job ([`JobWorktree`]), each
/// with every process below it; never this process nor its parents. A `t3`
/// job's worktree counts from its thread's first job on ([`thread_since`]),
/// read into `thread_since` once. `None` when the job is gone or the process
/// list can't be read: Windows has no SIGSTOP.
fn job_processes(job_id: &str, thread_since: &mut Option<Option<String>>) -> Option<Found> {
    if cfg!(not(unix)) {
        return None;
    }
    let (runner, worktree, started_at, tasks_dir, kind, session) = JOB_REGISTRY.lock().ok().and_then(|registry| {
        let state = registry.jobs.get(job_id)?;
        let runner = match &state.runtime {
            Some(super::AgentJobRuntime::Process(child)) => child.lock().ok().map(|child| child.id()),
            _ => None,
        };
        Some((
            runner,
            state.record.worktree_path.as_deref().map(PathBuf::from),
            state.record.started_at.clone(),
            state.record.tasks_dir.clone(),
            state.record.runner.clone(),
            state.record.session_id.clone(),
        ))
    })?;
    let thread_since = thread_since.get_or_insert_with(|| self::thread_since(&tasks_dir, &kind, session.as_deref()));
    let worktree = worktree.as_deref().and_then(|dir| JobWorktree::new(dir, started_at.as_deref(), thread_since.as_deref()));
    let (system, pids) = processes_of(runner.into_iter().collect(), worktree)?;
    let check_lock = pids.iter().any(|pid| {
        system.process(sysinfo::Pid::from_u32(*pid)).is_some_and(|process| process.cmd().iter().any(|arg| arg.to_string_lossy().contains("check-lock")))
    });
    Some(Found { pids, check_lock })
}

/// A job's worktree and when the job started (DEV-1250): of the processes
/// working there, only those that started with or after the job are its
/// own. A worktree made by hand (DEV-581) or a continued session's folder
/// also holds the owner's shells, editors and agent sessions, which started
/// before the job; they and every process below them are left alone. One the
/// owner opens there after the job started can't be told apart, nor one
/// from the [`START_TOLERANCE`] before. A `t3` job's agent runs in T3 Code,
/// not below lotar, and started with the thread's first job, which may be an
/// earlier one (a takeover, a continued thread): its worktree counts from
/// then (DEV-1274).
pub(super) struct JobWorktree<'a> {
    dir: &'a Path,
    /// The job's start less [`START_TOLERANCE`], in whole seconds since the
    /// epoch, as process start times are.
    since: u64,
}

/// How much earlier than its real start a process's start time may read.
/// On Linux, sysinfo adds the process's clock ticks since boot to the boot
/// time in whole seconds, so a process started just after the job read up to
/// 2 s before it there (DEV-1250 merge CI); macOS reads the exact start.
const START_TOLERANCE: u64 = 2;

impl<'a> JobWorktree<'a> {
    /// From the earlier of the job's start and its thread's first job
    /// ([`thread_since`]); `None` without the job's start: then only the
    /// runner's tree is the job's.
    pub(super) fn new(dir: &'a Path, started_at: Option<&str>, thread_since: Option<&str>) -> Option<Self> {
        let started = crate::utils::time::parse_rfc3339(started_at?).ok()?;
        let thread = thread_since.and_then(|at| crate::utils::time::parse_rfc3339(at).ok());
        let since = thread.map_or(started, |thread| thread.min(started));
        Some(Self { dir, since: u64::try_from(since.as_second()).ok()?.saturating_sub(START_TOLERANCE) })
    }
}

/// When the agent of the job on the harnessmux session `session` started
/// working in its worktree, if earlier than the job: for a `t3` job, its
/// thread's first job (DEV-1274). None for another runner.
pub(super) fn thread_since(tasks_dir: &Path, runner: &str, session: Option<&str>) -> Option<String> {
    super::runner_backend_named(runner).thread_since(tasks_dir, session)
}

/// Continue the processes of a job whose lotar process died (DEV-1249): only
/// that process continues what the load supervisor paused, so a takeover
/// sends SIGCONT to `roots` and the job's processes working in `worktree`,
/// each with every process below it, before it ends the job's processes. A
/// stopped process would hold a SIGTERM pending, and one that left the
/// runner's tree would stay stopped for good. All of them get it, not only
/// those listed as stopped: on Linux a shell stopped while it starts a
/// process waits for that one in state `D`, its own SIGSTOP pending, and
/// would stop once that one runs on (DEV-1782). How many were listed as
/// stopped; none without a process list.
pub(super) fn continue_stopped(roots: Vec<u32>, worktree: Option<JobWorktree<'_>>) -> usize {
    if cfg!(not(unix)) {
        return 0;
    }
    let Some((system, pids)) = processes_of(roots, worktree) else { return 0 };
    let stopped =
        pids.iter().filter(|pid| system.process(sysinfo::Pid::from_u32(**pid)).is_some_and(|process| process.status() == sysinfo::ProcessStatus::Stop)).count();
    for pid in pids {
        signal(pid, false);
    }
    stopped
}

/// `roots` and the job's processes working in `worktree`, each with every
/// process below it; never this process nor its parents, nor a process that
/// started in the worktree before the job, nor any below one. With the
/// process list read for them (working directory and command line; no
/// threads, which Linux would list as processes), `None` when it can't be read.
fn processes_of(mut roots: Vec<u32>, worktree: Option<JobWorktree<'_>>) -> Option<(sysinfo::System, HashSet<u32>)> {
    let worktree = worktree.map(|worktree| (worktree.dir.canonicalize().unwrap_or_else(|_| worktree.dir.to_path_buf()), worktree.since));
    let mut system = sysinfo::System::new().ok()?;
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::nothing().with_cwd(sysinfo::UpdateKind::Always).with_cmd(sysinfo::UpdateKind::Always).without_tasks(),
    );
    let parent_of = |pid: u32| system.process(sysinfo::Pid::from_u32(pid)).and_then(|process| process.parent()).map(|parent| parent.as_u32());
    // Never stopped, nor what runs below them: this process and its parents,
    // and the owner's: the processes in the worktree from before the job.
    let mut spared = HashSet::new();
    let mut next = Some(std::process::id());
    while let Some(pid) = next.filter(|pid| spared.insert(*pid)) {
        next = parent_of(pid);
    }
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut in_worktree = Vec::new();
    let mut owners = HashSet::new();
    for (pid, process) in system.processes() {
        if let Some(parent) = process.parent() {
            children.entry(parent.as_u32()).or_default().push(pid.as_u32());
        }
        if let (Some((dir, since)), Some(cwd)) = (worktree.as_ref(), process.cwd())
            && cwd.starts_with(dir)
        {
            if process.start_time() >= *since {
                in_worktree.push(pid.as_u32());
            } else {
                owners.insert(pid.as_u32());
            }
        }
    }
    // A process in the worktree below one from before the job is the owner's too.
    let below_spared = |pid: u32| {
        let mut seen = HashSet::new();
        let mut next = parent_of(pid);
        while let Some(parent) = next.filter(|parent| seen.insert(*parent)) {
            if owners.contains(&parent) {
                return true;
            }
            next = parent_of(parent);
        }
        false
    };
    let in_worktree: Vec<u32> = in_worktree.into_iter().filter(|pid| !below_spared(*pid)).collect();
    roots.extend(in_worktree);
    spared.extend(owners);
    let mut pids = HashSet::new();
    while let Some(pid) = roots.pop() {
        if spared.contains(&pid) || !pids.insert(pid) {
            continue;
        }
        roots.extend(children.get(&pid).into_iter().flatten());
    }
    Some((system, pids))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[cfg(feature = "machine")]
    use std::io::Write;

    #[cfg(feature = "machine")]
    fn state(pid: u32) -> String {
        let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().expect("ps runs");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// DEV-1241: a job the supervisor lists as paused stops every process
    /// working in its worktree, and they continue and finish once it no
    /// longer does.
    #[test]
    #[cfg(feature = "machine")]
    fn a_paused_job_stops_and_resumes_its_processes() {
        let dir = tempfile::tempdir().unwrap();
        let queue = dir.path().join("queue");
        // SAFETY: test-local override; the supervisor's state stays in the temp dir.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", &queue) };
        let tasks_dir = dir.path().join(".tasks");
        let worktree = dir.path().join("worktree");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        let id = "dev1241-pause";
        let mut job = super::super::tests::unit_job_state(id);
        job.record.tasks_dir = tasks_dir.clone();
        job.record.worktree_path = Some(worktree.to_string_lossy().into_owned());
        job.record.started_at = Some(crate::utils::time::now_rfc3339());
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), job);
        // An agent's build: a shell in the worktree that counts the lines it gets. It waits
        // for them in its own `read`: a shell stopped while it starts a process waits for
        // that one in state `D` on Linux, not `T` (DEV-1769).
        let mut child = std::process::Command::new("sh")
            .args(["-c", "i=0; while read line; do i=$((i+1)); echo $i > ticks; done"])
            .current_dir(&worktree)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = child.stdin.take().unwrap();
        let ticks = || std::fs::read_to_string(worktree.join("ticks")).unwrap_or_default();
        lines.write_all(b"line\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while ticks().trim() != "1" {
            assert!(Instant::now() < deadline, "the build starts");
            std::thread::sleep(Duration::from_millis(20));
        }

        let allowance = serde_json::json!({
            "jobs": 1, "why": "halved", "adjusted_at": "2026-12-08T20:00:00Z",
            "paused": [{ "job_id": id, "ticket_id": "TEST-1", "since": "2026-12-08T20:00:00Z", "why": "1-minute load 80.0 over 56 on 14 cores for 5 min" }]
        });
        let path = crate::services::load_supervisor::state_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, allowance.to_string()).unwrap();

        let mut pause = LoadPause::new(id, &tasks_dir);
        // No supervisor step in this test: its state is written above.
        pause.next_supervise = Instant::now() + Duration::from_secs(3600);
        pause.tick();
        assert!(pause.is_stopped());
        assert!(state(child.id()).starts_with('T'), "stopped: {}", state(child.id()));
        // More work for it, and the end of it.
        lines.write_all(&b"line\n".repeat(29)).unwrap();
        drop(lines);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(ticks().trim(), "1", "a stopped job makes no progress");
        assert!(paused_time(id) >= Duration::from_millis(300));

        std::fs::write(&path, serde_json::json!({ "jobs": 2, "why": "one more", "adjusted_at": "2026-12-08T20:01:00Z" }).to_string()).unwrap();
        pause.next_look = Instant::now();
        pause.tick();
        assert!(!pause.is_stopped());
        assert!(child.wait().unwrap().success(), "the job finishes");
        assert_eq!(ticks().trim(), "30");
        let notes: Vec<String> = JOB_REGISTRY.lock().unwrap().jobs[id].events.iter().filter_map(|event| event.message.clone()).collect();
        assert_eq!(
            notes,
            [
                "Paused by the load supervisor: 1-minute load 80.0 over 56 on 14 cores for 5 min".to_string(),
                "Resumed by the load supervisor after 0 min, as the load fell.".to_string()
            ]
        );
        JOB_REGISTRY.lock().unwrap().jobs.remove(id);
        forget_paused_time(id);
    }

    /// DEV-1250: in a worktree the owner works in too (one made by hand, a
    /// continued session's folder), a pause stops only the processes that
    /// started with or after the job: the owner's shell from before it runs
    /// on, also what it starts while the job runs.
    #[test]
    #[cfg(feature = "machine")]
    fn a_pause_leaves_the_owners_processes_in_the_worktree_running() {
        let dir = tempfile::tempdir().unwrap();
        let queue = dir.path().join("queue");
        // SAFETY: test-local override; the supervisor's state stays in the temp dir.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", &queue) };
        let tasks_dir = dir.path().join(".tasks");
        let worktree = dir.path().join("worktree");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        // The owner's shell, from before the job: once the job runs, it starts a build of its own.
        let mut owner =
            std::process::Command::new("sh").args(["-c", "sleep 3.8; sleep 30 & echo $! > owners-build; wait"]).current_dir(&worktree).spawn().unwrap();
        // Older than the job by more than its start tolerance, in whole seconds.
        std::thread::sleep(Duration::from_millis(3500));
        let id = "dev1250-owner";
        let mut job = super::super::tests::unit_job_state(id);
        job.record.tasks_dir = tasks_dir.clone();
        job.record.worktree_path = Some(worktree.to_string_lossy().into_owned());
        job.record.started_at = Some(crate::utils::time::now_rfc3339());
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), job);
        let mut agent = std::process::Command::new("sh").args(["-c", "sleep 30"]).current_dir(&worktree).spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let owners_build = loop {
            if let Some(pid) = std::fs::read_to_string(worktree.join("owners-build")).ok().and_then(|pid| pid.trim().parse::<u32>().ok()) {
                break pid;
            }
            assert!(Instant::now() < deadline, "the owner's build starts");
            std::thread::sleep(Duration::from_millis(50));
        };

        let allowance = serde_json::json!({
            "jobs": 1, "why": "halved", "adjusted_at": "2026-12-09T20:00:00Z",
            "paused": [{ "job_id": id, "ticket_id": "TEST-1", "since": "2026-12-09T20:00:00Z", "why": "load" }]
        });
        let path = crate::services::load_supervisor::state_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, allowance.to_string()).unwrap();
        let mut pause = LoadPause::new(id, &tasks_dir);
        pause.next_supervise = Instant::now() + Duration::from_secs(3600);
        pause.tick();
        let (agent_state, owner_state, build_state) = (state(agent.id()), state(owner.id()), state(owners_build));
        pause.resume("as the test ends");
        for pid in [agent.id(), owner.id(), owners_build] {
            // SAFETY: ends only processes this test started.
            unsafe { libc::kill(i32::try_from(pid).unwrap(), libc::SIGKILL) };
        }
        let _ = (agent.wait(), owner.wait());
        JOB_REGISTRY.lock().unwrap().jobs.remove(id);
        forget_paused_time(id);

        assert!(agent_state.starts_with('T'), "the job's process stops: {agent_state}");
        assert!(!owner_state.starts_with('T'), "the owner's shell runs on: {owner_state}");
        assert!(!build_state.starts_with('T'), "what the owner's shell started runs on: {build_state}");
    }

    /// DEV-1274: a `t3` thread lotar takes over has no runner and started
    /// with an earlier job: a pause of the takeover job stops the thread's
    /// agent in the worktree and what it starts, from before the takeover's
    /// `started_at`, and leaves the owner's shell from before the thread's
    /// first job running.
    /// When the thread a takeover job continues started, as crate
    /// lotar-agent-t3's runner reads it from the thread's first job.
    #[cfg(feature = "machine")]
    static THREAD_SINCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    #[cfg(feature = "machine")]
    struct ThreadSince;

    #[cfg(feature = "machine")]
    impl super::super::RunnerBackend for ThreadSince {
        fn thread_since(&self, _tasks_dir: &Path, _session: Option<&str>) -> Option<String> {
            THREAD_SINCE.get().cloned()
        }
    }

    #[test]
    #[cfg(feature = "machine")]
    fn a_pause_of_a_taken_over_thread_stops_its_agent() {
        super::super::register_runner_backend(crate::config::types::AgentRunnerKind::T3, &ThreadSince);
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process; the state stays in the temp dir.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue"));
            std::env::set_var("HARNESSMUX_HOME", dir.path().join("harnessmux"));
        }
        let tasks_dir = dir.path().join(".tasks");
        let worktree = dir.path().join("worktree");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(dir.path().join("harnessmux")).unwrap();
        let mut owner = std::process::Command::new("sh").args(["-c", "sleep 30"]).current_dir(&worktree).spawn().unwrap();
        // Each step older than the next by more than the start tolerance, in whole seconds.
        std::thread::sleep(Duration::from_millis(3500));
        // The thread's first job, which ended; T3 Code runs its agent in the worktree, which builds later.
        let logs_dir = tasks_dir.join(crate::services::agent_log_service::DEFAULT_LOGS_DIR).to_string_lossy().to_string();
        let first = crate::services::agent_log_service::JobLogHeader {
            job_id: "job-dev1274-first".to_string(),
            ticket_id: "TEST-1".to_string(),
            runner: "t3".to_string(),
            created_at: THREAD_SINCE.get_or_init(crate::utils::time::now_rfc3339).clone(),
            queued_at: None,
            worktree_path: Some(worktree.to_string_lossy().into_owned()),
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: None,
            host: None,
        };
        let mut agent =
            std::process::Command::new("sh").args(["-c", "sleep 4.5; sleep 30 & echo $! > agents-build; wait"]).current_dir(&worktree).spawn().unwrap();
        crate::services::agent_log_service::AgentLogService::init_log(dir.path(), Some(&logs_dir), first).unwrap();
        let ended = crate::services::agent_log_service::JobStatusLine {
            status: "completed".to_string(),
            at: crate::utils::time::now_rfc3339(),
            exit_code: Some(0),
            summary: None,
            usage: None,
            round_kind: None,
            session_id: Some("lotar-dev1274-t3".to_string()),
            worktree_path: None,
            worktree_branch: None,
            ticket_commit: None,
            agent_session: Some("thread-dev1274".to_string()),
            resumes_at: None,
        };
        crate::services::agent_log_service::AgentLogService::write_status_with_usage(dir.path(), Some(&logs_dir), "job-dev1274-first", ended).unwrap();
        let record = serde_json::json!({
            "name": "lotar-dev1274-t3", "agent": "t3", "cwd": worktree, "agent_session": "thread-dev1274",
            "created": "2026-12-09T08:00:00Z", "last_used": "2026-12-09T09:00:00Z", "state": "running",
        });
        crate::services::agent_runner::registry().save(&serde_json::from_value(record).unwrap()).unwrap();
        std::thread::sleep(Duration::from_millis(3500));
        // lotar takes the thread over as a new job (`resumed.rs` `adopt`).
        let id = "dev1274-takeover";
        let mut job = super::super::tests::unit_job_state(id);
        job.record.tasks_dir = tasks_dir.clone();
        job.record.workspace_root = dir.path().to_path_buf();
        job.record.runner = "t3".to_string();
        job.record.session_id = Some("lotar-dev1274-t3".to_string());
        job.record.worktree_path = Some(worktree.to_string_lossy().into_owned());
        job.record.started_at = Some(crate::utils::time::now_rfc3339());
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), job);
        let deadline = Instant::now() + Duration::from_secs(10);
        let agents_build = loop {
            if let Some(pid) = std::fs::read_to_string(worktree.join("agents-build")).ok().and_then(|pid| pid.trim().parse::<u32>().ok()) {
                break pid;
            }
            assert!(Instant::now() < deadline, "the agent's build starts");
            std::thread::sleep(Duration::from_millis(50));
        };

        let allowance = serde_json::json!({
            "jobs": 1, "why": "halved", "adjusted_at": "2026-12-09T20:00:00Z",
            "paused": [{ "job_id": id, "ticket_id": "TEST-1", "since": "2026-12-09T20:00:00Z", "why": "load" }]
        });
        let path = crate::services::load_supervisor::state_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, allowance.to_string()).unwrap();
        let mut pause = LoadPause::new(id, &tasks_dir);
        pause.next_supervise = Instant::now() + Duration::from_secs(3600);
        pause.tick();
        let (agent_state, build_state, owner_state) = (state(agent.id()), state(agents_build), state(owner.id()));
        pause.resume("as the test ends");
        for pid in [agent.id(), agents_build, owner.id()] {
            // SAFETY: ends only processes this test started.
            unsafe { libc::kill(i32::try_from(pid).unwrap(), libc::SIGKILL) };
        }
        let _ = (agent.wait(), owner.wait());
        JOB_REGISTRY.lock().unwrap().jobs.remove(id);
        forget_paused_time(id);

        assert!(agent_state.starts_with('T'), "the thread's agent stops: {agent_state}");
        assert!(build_state.starts_with('T'), "what the agent started stops: {build_state}");
        assert!(!owner_state.starts_with('T'), "the owner's shell runs on: {owner_state}");
    }

    /// DEV-1782: a takeover continues every process of the job, counts those
    /// that were stopped, and leaves the owner's from before the job alone:
    /// a stopped one stays stopped.
    #[test]
    #[cfg(feature = "machine")]
    fn a_takeover_counts_the_stopped_processes_and_spares_the_owners() {
        let dir = tempfile::tempdir().unwrap();
        let sleep = || std::process::Command::new("sleep").arg("60").current_dir(dir.path()).spawn().unwrap();
        let mut owner = sleep();
        // Older than the job by more than its start tolerance, in whole seconds.
        std::thread::sleep(Duration::from_millis(3500));
        let started_at = crate::utils::time::now_rfc3339();
        let (mut stopped, mut running) = (sleep(), sleep());
        for pid in [owner.id(), stopped.id()] {
            signal(pid, true);
            let deadline = Instant::now() + Duration::from_secs(10);
            while !state(pid).starts_with('T') {
                assert!(Instant::now() < deadline, "{pid} stops: {}", state(pid));
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let takeover = || continue_stopped(Vec::new(), JobWorktree::new(dir.path(), Some(&started_at), None));
        let first = takeover();
        let deadline = Instant::now() + Duration::from_secs(10);
        while state(stopped.id()).starts_with('T') && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let second = takeover();
        let states = [&owner, &stopped, &running].map(|child| state(child.id()));
        for child in [&mut owner, &mut stopped, &mut running] {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        assert_eq!((first, second), (1, 0), "only stopped processes count");
        assert!(states[0].starts_with('T'), "the owner's process gets no signal: {}", states[0]);
        assert!(!states[1].starts_with('T') && !states[2].starts_with('T'), "the job's processes run: {states:?}");
    }

    /// DEV-1241 review: a job paused until its end keeps its paused time
    /// while it finalizes, so `agent run --wait --timeout` doesn't count it
    /// then; it goes once the job leaves the registry.
    #[test]
    fn paused_time_stays_until_the_job_leaves_the_registry() {
        let dir = tempfile::tempdir().unwrap();
        let id = "dev1241-paused-to-the-end";
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), super::super::tests::unit_job_state(id));
        let mut pause = LoadPause::new(id, dir.path());
        pause.stop_for_test();
        note_paused(id, true);
        std::thread::sleep(Duration::from_millis(200));
        drop(pause);
        let at_end = paused_time(id);
        assert!(at_end >= Duration::from_millis(200), "kept after the run loop: {at_end:?}");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(paused_time(id), at_end, "the pause ended with the run loop");

        let mut registry = JOB_REGISTRY.lock().unwrap();
        let state = registry.jobs.get_mut(id).unwrap();
        state.record.status = super::super::AgentJobStatus::Completed;
        state.record.finished_at = Some("2000-01-01T00:00:00Z".to_string());
        state.runtime = None;
        super::super::events::prune_finished_jobs(&mut registry);
        drop(registry);
        assert_eq!(paused_time(id), Duration::ZERO, "forgotten with the job");
    }
}
