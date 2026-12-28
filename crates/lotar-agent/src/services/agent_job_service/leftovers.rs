//! The processes that still use a ticket's worktree, and ending the servers
//! an agent forgot there (DEV-2229).

use super::*;
use std::path::{Path, PathBuf};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System, UpdateKind};

/// A process that uses a worktree: its pid and command, for a person.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct WorktreeProcess {
    pub pid: u32,
    pub command: String,
    /// Tells the process from a later one with the same pid.
    #[serde(skip)]
    started: u64,
}

impl std::fmt::Display for WorktreeProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "process {} (`{}`)", self.pid, self.command)
    }
}

/// What an agent left running from a done ticket's worktree, to end before
/// the worktree goes.
#[derive(Debug, Default)]
pub struct Leftovers {
    dirs: Vec<PathBuf>,
    /// The orphaned processes and everything they started.
    pub processes: Vec<WorktreeProcess>,
}

impl Leftovers {
    /// End them as a cancelled job's: SIGTERM, then SIGKILL after
    /// [`TERMINATE_GRACE`] to what is left. Fails when a process still uses
    /// the worktree afterwards.
    pub fn end(&self) -> LoTaRResult<()> {
        if self.processes.is_empty() {
            return Ok(());
        }
        let mut system = process_table()?;
        self.signal(&system, Signal::Term);
        let deadline = Instant::now() + TERMINATE_GRACE;
        while self.running(&system).next().is_some() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
            refresh(&mut system);
        }
        self.signal(&system, Signal::Kill);
        // A killed process takes a moment to leave the process list.
        let deadline = Instant::now() + Duration::from_secs(1);
        while self.running(&system).next().is_some() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
            refresh(&mut system);
        }
        match users(&system, &self.dirs).as_slice() {
            [] => Ok(()),
            users => Err(in_use(&system, users, "")),
        }
    }

    fn running<'a>(&'a self, system: &'a System) -> impl Iterator<Item = &'a sysinfo::Process> {
        self.processes.iter().filter_map(|left| {
            let process = system.process(Pid::from_u32(left.pid))?;
            (process.start_time() == left.started && process.status() != sysinfo::ProcessStatus::Zombie).then_some(process)
        })
    }

    fn signal(&self, system: &System, signal: Signal) {
        for process in self.running(system) {
            // Windows knows no SIGTERM.
            if process.kill_with(signal).is_none() {
                process.kill();
            }
        }
    }
}

/// The processes to end before the worktree `path` of `ticket_id` goes, or
/// why it stays: the process that uses it. A process uses it with its
/// working directory or its program there (its folder in the build root
/// included). Ended are only orphans (parent pid 1) whose program lies there,
/// with what they started, once the ticket is done and no job or T3 Code
/// thread of it runs or waits; one process that stays keeps them all.
pub(super) fn worktree_leftovers(repo_root: &Path, tasks_dir: &Path, path: &Path, ticket_id: &str) -> LoTaRResult<Leftovers> {
    let target = fs::canonicalize(path).map_err(LoTaRError::IoError)?;
    let build = build_root_dir(repo_root, &target).and_then(|dir| fs::canonicalize(dir).ok());
    let dirs: Vec<_> = std::iter::once(target).chain(build).collect();
    let system = process_table()?;
    let users = users(&system, &dirs);
    if users.is_empty() {
        return Ok(Leftovers::default());
    }

    let orphans = users.iter().copied().filter(|&pid| {
        let process = system.process(pid);
        process.is_some_and(|process| process.parent() == Some(Pid::from_u32(1)) && program(process).is_some_and(|program| is_in(&program, &dirs)))
    });
    let trees: Vec<_> = orphans.map(|orphan| tree(&system, orphan)).collect();
    // A test server can own jobs of other tickets, or be the caller.
    let mut busy: HashSet<u32> = HashSet::from([std::process::id()]);
    if !trees.is_empty() {
        busy.extend(agent_active_jobs::list_all_still_running().into_iter().flat_map(|(_, job, _)| [job.owner_pid, job.child_pid]));
    }
    let ended: Vec<Pid> = trees.into_iter().filter(|tree| !tree.iter().any(|pid| busy.contains(&pid.as_u32()))).flatten().collect();
    let staying: Vec<Pid> = users.iter().copied().filter(|pid| !ended.contains(pid)).collect();
    if !staying.is_empty() {
        return Err(in_use(&system, &staying, ""));
    }
    if let Some(reason) = ticket_in_work(tasks_dir, ticket_id) {
        return Err(in_use(&system, &users, &format!(", and {reason}")));
    }
    Ok(Leftovers { dirs, processes: ended.iter().filter_map(|&pid| describe(&system, pid)).collect() })
}

/// Why the processes of `ticket_id` may still be needed; its running jobs
/// are the caller's to check.
fn ticket_in_work(tasks_dir: &Path, ticket_id: &str) -> Option<String> {
    if ticket_done_state(tasks_dir, ticket_id) != Some(true) {
        return Some(format!("{ticket_id} is not done"));
    }
    if ticket_has_queued_job(tasks_dir, ticket_id) {
        return Some(format!("a job is queued for {ticket_id}"));
    }
    thread_hold(tasks_dir, ticket_id).map(|hold| hold.describe())
}

fn process_table() -> LoTaRResult<System> {
    let mut system = System::new().map_err(|_| LoTaRError::ValidationError("the process list can't be read, so a process may run in it".into()))?;
    refresh(&mut system);
    Ok(system)
}

fn refresh(system: &mut System) {
    let kind = ProcessRefreshKind::nothing().with_cwd(UpdateKind::Always).with_exe(UpdateKind::Always).with_cmd(UpdateKind::Always);
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
}

fn is_in(path: &Path, dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|dir| path.starts_with(dir))
}

/// The real path of the process's program file.
#[cfg(not(target_os = "macos"))]
fn program(process: &sysinfo::Process) -> Option<PathBuf> {
    process.exe().map(Path::to_path_buf)
}

/// The real path of the process's program file. sysinfo gives the path the
/// program was started with here, which can be relative or lead through a
/// symlink.
#[cfg(target_os = "macos")]
fn program(process: &sysinfo::Process) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let pid = i32::try_from(process.pid().as_u32()).ok()?;
    // SAFETY: the buffer is writable for the length passed with it.
    let length = unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    buffer.truncate(usize::try_from(length).ok().filter(|&length| length > 0)?);
    Some(PathBuf::from(std::ffi::OsString::from_vec(buffer)))
}

/// The processes with their working directory or program in `dirs`
/// (canonical), by pid.
fn users(system: &System, dirs: &[PathBuf]) -> Vec<Pid> {
    let uses = |process: &sysinfo::Process| process.cwd().is_some_and(|cwd| is_in(cwd, dirs)) || program(process).is_some_and(|program| is_in(&program, dirs));
    let mut users: Vec<_> = system.processes().iter().filter(|(_, process)| uses(process)).map(|(pid, _)| *pid).collect();
    users.sort_unstable();
    users
}

/// `root` and every process below it.
fn tree(system: &System, root: Pid) -> Vec<Pid> {
    let mut tree = vec![root];
    let mut next = 0;
    while let Some(&parent) = tree.get(next) {
        let children = system.processes().iter().filter(|(_, process)| process.parent() == Some(parent)).map(|(pid, _)| *pid);
        let children: Vec<_> = children.filter(|pid| !tree.contains(pid)).collect();
        tree.extend(children);
        next += 1;
    }
    tree
}

fn describe(system: &System, pid: Pid) -> Option<WorktreeProcess> {
    const MAX_COMMAND: usize = 300;
    let process = system.process(pid)?;
    let words: Vec<_> = process.cmd().iter().map(|word| word.to_string_lossy()).collect();
    let line = if words.is_empty() { process.name().to_string_lossy().into_owned() } else { words.join(" ") };
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut command: String = line.chars().take(MAX_COMMAND).collect();
    if command.len() < line.len() {
        command.push('…');
    }
    Some(WorktreeProcess { pid: pid.as_u32(), command, started: process.start_time() })
}

fn in_use(system: &System, users: &[Pid], reason: &str) -> LoTaRError {
    let named = users.iter().find_map(|&pid| describe(system, pid)).map_or_else(|| "a process".to_string(), |process| process.to_string());
    let more = if users.len() > 1 { format!(" (and {} more)", users.len() - 1) } else { String::new() };
    LoTaRError::ValidationError(format!("{named} runs in it{more}{reason}"))
}
