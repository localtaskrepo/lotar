//! The machine's check lock (DEV-784): heavy check runs share the machine's
//! cores across jobs, worktrees and processes. Several jobs that run the
//! full suites at once load the machine far beyond its cores, and timing
//! tests then fail.
//!
//! The lock is a budget of the machine's cores (DEV-1078): [`budget`], its
//! core count unless `LOTAR_CHECK_LOCK_CORES` says otherwise. A run takes a
//! share of it (a repository's `agent.merge.check_cores`, default the whole
//! budget), and runs whose shares fit run side by side. Each core is a
//! listening socket on `127.0.0.1:PORT + n` (n = 1..=budget), so the OS
//! frees it when its holder ends or is killed; a run with the whole budget
//! also holds `PORT` itself, which older lotar builds and scripts take as
//! the whole lock, and a run with a share waits while one of those holds it.
//! The repository's scripts take the same ports (`scripts/check-lock.mjs`);
//! a holder answers a connection with one line that says who it is, which a
//! waiting run logs. A run that holds the lock gives its commands
//! `HELD_ENV=1`, so the scripts they run don't wait for it again. On an
//! agent host the ports are that machine's: its own lock.
//!
//! Every merge job takes it (DEV-797): lotar's own merge around a round's
//! checks, and a merge agent only while one of its checks runs, through
//! `lotar agent check-lock -- <check>` ([`run_command`]) or the
//! repository's own scripts (DEV-1077). In between, while the agent reads
//! and edits, the next merge's checks run; lotar's merge frees the lock when
//! it hands off to the agent.
//!
//! Waiters take it in the order they started waiting (DEV-1053), through a
//! queue of files in [`queue_dir`] that `scripts/check-lock.mjs` shares.
//! Only the first in line tries to take its share, so a large run that
//! waits for enough free cores goes before the smaller runs behind it.
//!
//! It is this build's check gate ([`super::check_gate`], cargo feature
//! `machine`, DEV-1498): [`MachineLock`].
//!
//! A check that holds it does so for a limited time (DEV-1153, [`Limits`],
//! [`super::check_watch::Watch`]): one that runs past `LOTAR_CHECK_LOCK_MAX` or makes no CPU
//! progress for `LOTAR_CHECK_LOCK_STALL` is ended with its process tree,
//! so a stalled check can't hold every merge behind it. That goes for a
//! check under `lotar agent check-lock`, each check of lotar's own merge
//! round (DEV-1161) and a run of `scripts/check-lock.mjs`, which reads the
//! same settings.

mod kept_place;

use super::check_watch::{Limits, catch_signals, process_tree_pids, run_in, signalled};
use crate::errors::AgentResult;
use crate::services::check_gate::{CheckGate, CheckHold, ForJob, HolderLine};
use crate::services::text::duration_text;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The machine's check lock as the check gate.
pub(crate) struct MachineLock;

impl CheckGate for MachineLock {
    fn gates_merges(&self) -> bool {
        true
    }

    fn for_job(&self, job_id: &str, tasks_dir: &Path, ticket_id: &str, cores: Option<usize>, holder: &str, progress: &dyn Fn(&str)) -> ForJob {
        for_job(job_id, tasks_dir, ticket_id, cores, holder, progress)
    }

    fn run_command(&self, command: &[String], cores: Option<usize>, progress: &dyn Fn(&str)) -> AgentResult<i32> {
        run_command(command, cores, progress)
    }

    fn held(&self) -> Option<(String, Option<String>)> {
        held()
    }

    fn waits(&self, ticket_id: &str, cores: Option<usize>, named: bool, join: bool) -> Option<String> {
        let own = queued_merge(ticket_id, join);
        taken_by(cores, named, own.as_deref()).map(|taken| format!("waiting for the machine's check lock, {taken}"))
    }

    fn keep_place(&self, tasks_dir: &Path, ticket_id: Option<&str>, still_queued: fn(&Path, &str) -> bool) {
        let place = ticket_id.and_then(|ticket| {
            let queue = crate::services::state_dir::check_lock_line(port());
            Some(kept_place::Place { path: queue.join(merge_line(&queue, ticket)?), ticket_id: ticket.to_string(), line: merge_holder(ticket) })
        });
        kept_place::keep(tasks_dir, place, still_queued);
    }

    fn pass_place(&self, tasks_dir: &Path, ticket_id: &str, queued: &[&str], started: &[String]) {
        if !crate::services::agent_env::is_one(HELD_ENV) {
            kept_place::pass(&crate::services::state_dir::check_lock_line(port()), tasks_dir, ticket_id, queued, started);
        }
    }

    fn waits_below(&self, pid: u32) -> bool {
        waits_below(&crate::services::state_dir::check_lock_line(port()), pid)
    }

    fn agent_note(&self, cores: Option<usize>, host: Option<&str>) -> Option<String> {
        Some(agent_note(cores, host))
    }
}

/// The port DEV-586's smoke lock held, so older smoke runs wait as well.
pub(super) const PORT: u16 = 47_586;
/// Another port for the lock, where tests hold their own.
pub(super) const PORT_ENV: &str = "LOTAR_CHECK_LOCK_PORT";
/// Set for the commands of a run that holds the lock.
pub(super) const HELD_ENV: &str = crate::services::agent_env::CHECK_LOCK_HELD;
/// Another budget of cores than the machine's core count.
pub(super) const CORES_ENV: &str = "LOTAR_CHECK_LOCK_CORES";
/// How often a waiting run tries again.
const RETRY: Duration = Duration::from_millis(500);
/// How long a waiting run waits for the holder's line.
const HOLDER_TIMEOUT: Duration = Duration::from_secs(1);
/// How long a page waits for the holders' lines (DEV-2509).
const PAGE_TIMEOUT: Duration = Duration::from_millis(100);
/// How long the pages share one answer of the holders (DEV-2509).
const PAGE_ANSWER: Duration = Duration::from_secs(2);
/// A queue entry no waiting run touched for this long belongs to a run that ended.
const STALE: Duration = Duration::from_secs(30);
/// How long a run waits for the lock before it gives up, as `scripts/check-lock.mjs`'s `MAX_WAIT_MS` (DEV-1192).
const MAX_WAIT: Duration = Duration::from_secs(90 * 60);
/// How often a waiting run asks the holders again, so its log hears a stalled one.
const RECHECK: Duration = if cfg!(test) { Duration::from_millis(100) } else { Duration::from_secs(60) };

/// The held lock; dropping it frees its ports.
pub(super) struct CheckLock {
    /// How long the run waited for it, `None` when it was free.
    pub waited: Option<Duration>,
    /// The holder's line it answers with, without its newline.
    holder: String,
    line: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
    /// Each listener's thread, waiting in `accept`, with the address that wakes it.
    servers: Vec<(SocketAddr, JoinHandle<()>)>,
    /// Kept here when the listeners can't serve the holder's line.
    _listeners: Vec<TcpListener>,
}

impl CheckHold for CheckLock {
    fn line(&self) -> HolderLine {
        HolderLine { holder: self.holder.clone(), line: Arc::clone(&self.line) }
    }
}

impl Drop for CheckLock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for (addr, server) in self.servers.drain(..) {
            // A connection wakes the thread's `accept`; it sees the stop and
            // closes its port. Not woken, it isn't waited for: the next run
            // that asks for the holder wakes it.
            if (0..3).any(|_| TcpStream::connect_timeout(&addr, HOLDER_TIMEOUT).is_ok()) {
                let _ = server.join();
            }
        }
    }
}

pub(super) enum Acquired {
    Held(CheckLock),
    /// Listening on a port isn't permitted (a sandbox).
    Unavailable(String),
    Cancelled,
    /// The lock stayed held past the wait's limit: whom by, and how to find it (DEV-1192).
    TimedOut(String),
}

/// The lock's port: `LOTAR_CHECK_LOCK_PORT` when set, else [`PORT`].
pub(super) fn port() -> u16 {
    std::env::var(PORT_ENV).ok().and_then(|port| port.parse().ok()).unwrap_or(PORT)
}

/// The machine's budget of cores: `LOTAR_CHECK_LOCK_CORES` when set, else
/// its core count, as `scripts/check-lock.mjs` reads it.
pub(super) fn budget() -> usize {
    std::env::var(CORES_ENV)
        .ok()
        .and_then(|cores| cores.parse().ok())
        .filter(|cores| *cores > 0)
        .or_else(|| std::thread::available_parallelism().ok().map(usize::from))
        .unwrap_or(1)
}

/// The lock's ports: `port`, which a run with the whole budget holds too,
/// and one port per core of the budget after it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Ports {
    port: u16,
    budget: usize,
}

impl Ports {
    /// This machine's: [`port`] and [`budget`].
    pub(super) fn machine() -> Self {
        Self::new(port(), budget())
    }

    fn new(port: u16, budget: usize) -> Self {
        Self { port, budget: budget.clamp(1, usize::from(u16::MAX - port).max(1)) }
    }

    /// The port of each core.
    fn cores(self) -> impl Iterator<Item = u16> {
        (1..=self.budget).filter_map(move |core| u16::try_from(core).ok().and_then(|core| self.port.checked_add(core)))
    }

    /// The ports other runs hold, the base port first.
    fn taken(self) -> Vec<u16> {
        std::iter::once(self.port).chain(self.cores()).filter(|port| matches!(bind(*port), Ok(None))).collect()
    }

    /// The cores a run takes: `cores`, at least one and at most the budget,
    /// or the whole budget when unset.
    pub(super) fn share(self, cores: Option<usize>) -> usize {
        cores.map_or(self.budget, |cores| cores.clamp(1, self.budget))
    }

    /// The holder's line a run with `cores` serves: a share says how many cores it holds.
    fn line(self, holder: &str, cores: usize) -> String {
        if cores < self.budget { format!("{holder}, with {cores} of {} cores", self.budget) } else { holder.to_string() }
    }

    /// What a waiting run waits for: the lock, or a share of it.
    fn wanted(self, cores: usize) -> String {
        let port = self.port;
        if cores < self.budget {
            format!("{cores} of the {} cores of the machine's check lock (port {port})", self.budget)
        } else {
            format!("the machine's check lock (port {port})")
        }
    }
}

/// Take `cores` of the lock (unset: all of it) for the merge job `job_id`
/// of `ticket_id` as `holder`, waiting while other runs hold too many;
/// `progress` logs the wait and each step up in line. The job takes over
/// the place its queue entry kept in line ([`queued_merge`], DEV-1192).
/// Cancelling the job ends the wait, also `lotar agent cancel` from another
/// process; after [`MAX_WAIT`] it gives up.
fn for_job(job_id: &str, tasks_dir: &Path, ticket_id: &str, cores: Option<usize>, holder: &str, progress: &dyn Fn(&str)) -> ForJob {
    if crate::services::agent_env::is_one(HELD_ENV) {
        return ForJob::HeldAbove;
    }
    let ports = Ports::machine();
    let cores = ports.share(cores);
    let mut held_by = String::new();
    let waiting = |wait: Waiting| {
        if let Waiting::Started { holder, .. } = &wait {
            held_by = holder.to_string();
        }
        progress(&waiting_line(ports, cores, &wait));
    };
    let cancelled = || super::wait_cancelled(job_id, tasks_dir);
    match acquire_in(
        ports,
        cores,
        &crate::services::state_dir::check_lock_line(ports.port),
        holder,
        WaitFor { max: MAX_WAIT, merge_of: Some(ticket_id) },
        waiting,
        cancelled,
    ) {
        Acquired::Held(lock) => {
            let waited = lock.waited.map(|waited| {
                progress(&format!("Took the check lock after {}", duration_text(waited)));
                (held_by, waited)
            });
            ForJob::Held(Box::new(lock), waited)
        }
        Acquired::Unavailable(err) => ForJob::Unavailable(format!("port {} can't be opened ({err})", ports.port)),
        Acquired::Cancelled => ForJob::Cancelled,
        Acquired::TimedOut(why) => ForJob::TimedOut(why),
    }
}

/// The line a waiting run logs when its wait starts or it moves up in line.
fn waiting_line(ports: Ports, cores: usize, wait: &Waiting) -> String {
    match wait {
        Waiting::Started { holder, place } => {
            let place = place.map(|place| format!("; {} in line", in_line(place))).unwrap_or_default();
            format!("Waiting for {}, held by {holder}{place}", ports.wanted(cores))
        }
        Waiting::Moved(place) => format!("Now {} in line for the machine's check lock", in_line(*place)),
        Waiting::Holder(holder) => format!("Still waiting for the machine's check lock, held by {holder}"),
    }
}

/// Run `command` under `cores` of the lock (unset: all of it) and free it
/// when the command ends (DEV-1077): a merge agent's check waits in line
/// for the lock, runs with `HELD_ENV=1`, so the scripts it runs don't wait
/// for it again, and lets the next run go once it ends. Under `HELD_ENV=1`
/// it runs at once; where the port can't be opened it runs without the
/// lock. `progress` hears the wait. A command that holds the lock past its
/// [`Limits`] is ended (DEV-1153). The command's exit code (128 + the
/// signal that ended it, [`ENDED`] past a limit), or why it couldn't start.
fn run_command(command: &[String], cores: Option<usize>, progress: &dyn Fn(&str)) -> AgentResult<i32> {
    catch_signals();
    if crate::services::agent_env::is_one(HELD_ENV) {
        return run_in(None, &[(HELD_ENV, "1")], command, Limits::from_env(), progress);
    }
    let ports = Ports::machine();
    run_on(ports, ports.share(cores), &crate::services::state_dir::check_lock_line(ports.port), command, Limits::from_env(), progress)
}

fn run_on(ports: Ports, cores: usize, queue: &Path, command: &[String], limits: Limits, progress: impl Fn(&str)) -> AgentResult<i32> {
    let dir = std::env::current_dir().map(|dir| dir.display().to_string()).unwrap_or_default();
    let holder = format!("the check `{}` in {dir} (pid {}), since {}", command.join(" "), std::process::id(), jiff::Timestamp::now().strftime("%H:%M UTC"));
    let waiting = |wait: Waiting| progress(&waiting_line(ports, cores, &wait));
    let lock = match acquire_in(ports, cores, queue, &holder, WaitFor { max: MAX_WAIT, merge_of: None }, waiting, || signalled().is_some()) {
        Acquired::Held(lock) => {
            if let Some(waited) = lock.waited {
                progress(&format!("Took the check lock after {}", duration_text(waited)));
            }
            Some(lock)
        }
        Acquired::Unavailable(err) => {
            progress(&format!("Running without the machine's check lock: port {} can't be opened ({err})", ports.port));
            None
        }
        Acquired::Cancelled => return Err("the wait for the machine's check lock was cancelled".into()),
        Acquired::TimedOut(why) => return Err(why.into()),
    };
    let code = run_in(lock.as_ref().map(CheckHold::line), &[(HELD_ENV, "1")], command, limits, progress);
    drop(lock);
    code
}

/// What a merge agent reads about the check lock: it holds it only while a
/// check runs (DEV-1077), through `lotar agent check-lock`, which waits in
/// line for it, runs the check with `LOTAR_CHECK_LOCK_HELD=1` and frees it;
/// with the repository's `agent.merge.check_cores`, that share of it
/// (DEV-1078). On an agent host, the host's lock, through the lotar on
/// its PATH (DEV-1137).
pub(super) fn agent_note(cores: Option<usize>, host: Option<&str>) -> String {
    let (lotar, machine) = match host {
        Some(host) => ("lotar".to_string(), format!("{host}, the agent host this job runs on, run under {host}'s own check lock, not this machine's (")),
        None => (
            super::current_lotar_binary().map_or_else(|| "lotar".to_string(), |bin| bin.display().to_string()),
            format!("this machine run under its check lock (port {}, ", port()),
        ),
    };
    let (share, cores) = match cores {
        Some(cores) => (format!("{cores} of its cores for this repository's checks"), format!(" --cores {cores}")),
        None => ("all of its cores for this repository's checks".to_string(), String::new()),
    };
    let path = host.map(|host| format!(", with the lotar on {host}'s PATH")).unwrap_or_default();
    format!(
        "\nCheck lock:\nMerge checks on {machine}{share}, lotar DEV-797, DEV-1078). Take it only \
while a check runs, never while you read or edit: run each check through `{lotar} agent check-lock{cores} -- <check>`{path} \
(`{lotar} agent check-lock{cores} -- npm run test:agent`; a shell line: `{lotar} agent check-lock{cores} -- sh -c '<line>'`). It waits in line \
for the lock, runs the check with LOTAR_CHECK_LOCK_HELD=1, so the repository's scripts that take the same lock don't wait again, \
and frees it when the check ends. Never set LOTAR_CHECK_LOCK_HELD=1 yourself.\n"
    )
}

/// Whom a merge job that takes `cores` of the lock (unset: all of it) and
/// started now would wait for (DEV-1076): the holders of the cores it
/// lacks (`named`: their lines, else "another check run"), or the first run
/// in its line; `None` when its share is free and no run waits, or the
/// lotar run that started this one holds it. A queue worker keeps a merge
/// entry queued, holding no slot, until the job would take the lock at
/// once; `own` is the entry's place in line ([`queued_merge`]): only runs
/// ahead of it count.
fn taken_by(cores: Option<usize>, named: bool, own: Option<&str>) -> Option<String> {
    if crate::services::agent_env::is_one(HELD_ENV) {
        return None;
    }
    let ports = Ports::machine();
    taken_on(ports, ports.share(cores), &crate::services::state_dir::check_lock_line(ports.port), named, own)
}

/// Who holds the machine's check lock, all of it or cores of it, and the
/// first run waiting in its line (DEV-1326); `None` while it is free.
fn held() -> Option<(String, Option<String>)> {
    let ports = Ports::machine();
    let taken = ports.taken();
    if taken.is_empty() {
        return None;
    }
    let holder = page_holders(&taken).unwrap_or_else(|| "another check run".to_string());
    Some((holder, first_in_line(&crate::services::state_dir::check_lock_line(ports.port), None)))
}

/// Whether the ports hold `cores` free: each is tried as [`take`] tries it
/// (DEV-1192), so a program that listens on all addresses, which doesn't
/// keep a run from binding 127.0.0.1 on macOS, doesn't hold it either.
fn taken_on(ports: Ports, cores: usize, queue: &Path, named: bool, own: Option<&str>) -> Option<String> {
    let taken = ports.taken();
    if taken.contains(&ports.port) || ports.cores().filter(|core| !taken.contains(core)).count() < cores {
        let holder = named.then(|| page_holders(&taken)).flatten().unwrap_or_else(|| "another check run".to_string());
        return Some(format!("held by {holder}"));
    }
    first_in_line(queue, own).map(|first| format!("{first} waits for it first"))
}

/// Whether `root` or a process below it waits in the line `queue`
/// (DEV-1673): a waiting run's file names its pid ([`Entry::join`], and
/// `scripts/check-lock.mjs`). The process list is read only when a run waits.
pub(super) fn waits_below(queue: &Path, root: u32) -> bool {
    let now = SystemTime::now();
    let waiting: Vec<u32> = std::fs::read_dir(queue)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|item| item.metadata().and_then(|meta| meta.modified()).is_ok_and(|at| now.duration_since(at).unwrap_or_default() < STALE))
        .filter_map(|item| item.file_name().to_str()?.split('-').nth(1)?.parse().ok())
        // A queued merge's file, which no run holds yet, has pid 0.
        .filter(|pid| *pid != 0)
        .collect();
    !waiting.is_empty() && process_tree_pids(root).iter().any(|pid| waiting.contains(pid))
}

/// The place in line a queued merge of `ticket_id` keeps for its job
/// (DEV-1192): `join` (the queue worker, each time it looks at the merge
/// and only the lock holds it) makes its file or touches it, so runs that
/// start waiting later wait behind it; between the looks [`kept_place`]
/// touches it (DEV-1791). Else only a fresh one is read. `None` under a
/// lock held above, or where the queue can't be written.
fn queued_merge(ticket_id: &str, join: bool) -> Option<String> {
    if crate::services::agent_env::is_one(HELD_ENV) {
        return None;
    }
    let queue = crate::services::state_dir::check_lock_line(port());
    if join { join_merge_line(&queue, ticket_id) } else { merge_line(&queue, ticket_id) }
}

/// The end of a queued merge's file name: names sort by the time before it.
fn merge_suffix(ticket_id: &str) -> String {
    let ticket: String = crate::services::text::safe_name(ticket_id, "-", '_');
    format!("-merge-{ticket}")
}

/// The fresh file of the queued merge of `ticket_id` in `queue`.
fn merge_line(queue: &Path, ticket_id: &str) -> Option<String> {
    let suffix = merge_suffix(ticket_id);
    let now = SystemTime::now();
    std::fs::read_dir(queue)
        .ok()?
        .flatten()
        .filter(|item| item.metadata().and_then(|meta| meta.modified()).is_ok_and(|at| now.duration_since(at).unwrap_or_default() < STALE))
        .filter_map(|item| item.file_name().into_string().ok())
        .filter(|name| name.starts_with(|c: char| c.is_ascii_digit()) && name.ends_with(&suffix))
        .min()
}

/// What a queued merge's file says.
fn merge_holder(ticket_id: &str) -> String {
    format!("lotar's queued merge of {ticket_id} (it waits in the agent queue)")
}

/// Mark the file at `path` in the line as in use now. Another run may have
/// removed it as stale (the machine slept): `line` goes back in the same place.
fn touch(path: &Path, line: &str) -> bool {
    std::fs::File::options().write(true).open(path).and_then(|file| file.set_modified(SystemTime::now())).is_ok()
        || path.parent().is_some_and(|queue| std::fs::create_dir_all(queue).and_then(|()| std::fs::write(path, line)).is_ok())
}

/// Touch the queued merge's file in `queue`, or make it, named by now.
fn join_merge_line(queue: &Path, ticket_id: &str) -> Option<String> {
    let line = merge_holder(ticket_id);
    let name = merge_line(queue, ticket_id).or_else(|| kept_place::of(queue, ticket_id)?.file_name()?.to_str().map(str::to_string));
    if let Some(name) = name.filter(|name| touch(&queue.join(name), &line)) {
        return Some(name);
    }
    let millis = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis();
    // Pid 0: a run that starts waiting in the same millisecond goes after it.
    let name = format!("{millis:015}-0000000000{}", merge_suffix(ticket_id));
    std::fs::create_dir_all(queue).and_then(|()| std::fs::write(queue.join(&name), line)).ok()?;
    Some(name)
}

/// The line of the first live run in the lock's line (ahead of `own` when
/// set), `None` when none waits.
fn first_in_line(queue: &Path, own: Option<&str>) -> Option<String> {
    let now = SystemTime::now();
    let mut waiting: Vec<(String, PathBuf)> = std::fs::read_dir(queue)
        .ok()?
        .flatten()
        .filter(|item| item.metadata().and_then(|meta| meta.modified()).is_ok_and(|at| now.duration_since(at).unwrap_or_default() < STALE))
        .filter_map(|item| Some((item.file_name().into_string().ok()?, item.path())))
        .filter(|(name, _)| name.starts_with(|c: char| c.is_ascii_digit()) && own.is_none_or(|own| name.as_str() < own))
        .collect();
    waiting.sort();
    let (_, path) = waiting.into_iter().next()?;
    let line = std::fs::read_to_string(path).unwrap_or_default().trim().to_string();
    Some(if line.is_empty() { "another check run".to_string() } else { line })
}

/// A place in line: `next`, `2nd`, `3rd`.
fn in_line(place: usize) -> String {
    if place <= 1 {
        return "next".to_string();
    }
    let suffix = match (place % 10, place % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{place}{suffix}")
}

/// What a waiting run hears while it waits.
pub(super) enum Waiting<'a> {
    /// Once, when the wait starts: the holder's line, and the run's place in
    /// line (`1`: next) when it could join the queue.
    Started { holder: &'a str, place: Option<usize> },
    /// The run moved up to this place in line.
    Moved(usize),
    /// The holders answer with another line than before: a check that held it long or stalled (DEV-1153).
    Holder(&'a str),
}

/// Take `cores` of the lock on `ports`, waiting while other runs hold too
/// many. Waiters take it in the order they started waiting (DEV-1053):
/// each joins the queue in `queue`, and only the first one tries to take
/// its share, so smaller runs behind a large one never pass it.
/// `waiting` hears the wait start and each step up in line; `cancelled`
/// ends the wait, and `wait` says when it gives up and which queued merge's
/// place it takes over.
pub(super) fn acquire_in(
    ports: Ports,
    cores: usize,
    queue: &Path,
    holder: &str,
    wait: WaitFor,
    mut waiting: impl FnMut(Waiting),
    mut cancelled: impl FnMut() -> bool,
) -> Acquired {
    let line = ports.line(holder, cores);
    let started = Instant::now();
    let entry = wait.merge_of.and_then(|ticket| Entry::adopt(queue, ticket, &line)).or_else(|| Entry::join(queue, &line));
    let (mut told, mut asked, mut last_place) = (false, false, None);
    let (mut named_holder, mut asked_at) = (None::<String>, Instant::now());
    loop {
        // Without a queue (its folder can't be written) a run tries the ports each time.
        let place = entry.as_ref().and_then(Entry::place);
        if place.is_none_or(|place| place <= 1) {
            match take(ports, cores) {
                Take::Held(listeners) => {
                    let waited = told.then(|| started.elapsed());
                    return Acquired::Held(serve(listeners, line, waited));
                }
                Take::Busy => {}
                Take::Unavailable(err) => return Acquired::Unavailable(err),
            }
        }
        if !told {
            // A run behind others in line can look before the first one took the port (DEV-1057).
            let named = holders(ports).or_else(|| entry.as_ref().and_then(Entry::first_ahead));
            if named.is_none() && !asked {
                // The holder may have let go since this run tried the port: try it again first.
                asked = true;
                continue;
            }
            let holder = named.unwrap_or_else(|| "another check run".to_string());
            waiting(Waiting::Started { holder: &holder, place });
            (told, named_holder, asked_at) = (true, Some(holder), Instant::now());
        } else if let (Some(now), Some(before)) = (place, last_place)
            && now < before
        {
            waiting(Waiting::Moved(now));
        } else if asked_at.elapsed() >= RECHECK {
            asked_at = Instant::now();
            if let Some(holder) = holders(ports)
                && named_holder.as_deref() != Some(holder.as_str())
            {
                waiting(Waiting::Holder(&holder));
                named_holder = Some(holder);
            }
        }
        last_place = place.or(last_place);
        if cancelled() {
            return Acquired::Cancelled;
        }
        if started.elapsed() >= wait.max {
            let holder = holders(ports).or(named_holder).unwrap_or_else(|| "another check run".to_string());
            let port = ports.port;
            return Acquired::TimedOut(format!(
                "The machine's check lock (port {port}) stayed held for {} by {holder}; find it with `lsof -i :{port}`",
                duration_text(wait.max)
            ));
        }
        std::thread::sleep(RETRY);
    }
}

/// How a run waits for the lock (DEV-1192).
#[derive(Debug, Clone, Copy)]
pub(super) struct WaitFor<'a> {
    /// It gives up after this long.
    max: Duration,
    /// A merge job of this ticket takes over the place its queue entry
    /// kept in line ([`queued_merge`]).
    merge_of: Option<&'a str>,
}

/// What a try to take a share ended with.
enum Take {
    Held(Vec<TcpListener>),
    /// Other runs hold too many cores, or a run of an older lotar the whole
    /// lock, or a port can't be bound for now (DEV-1192).
    Busy,
    /// Listening isn't permitted.
    Unavailable(String),
}

/// Take `cores` of the budget at once, or none. A run with the whole budget
/// holds `ports.port` too, so older lotar builds and scripts wait for it; a
/// run with a share only checks that none of those holds it.
fn take(ports: Ports, cores: usize) -> Take {
    let mut held = Vec::new();
    match bind(ports.port) {
        Ok(Some(listener)) if cores >= ports.budget => held.push(listener),
        Ok(Some(_)) => {}
        Ok(None) => return Take::Busy,
        Err(err) => return Take::Unavailable(err.to_string()),
    }
    let mut taken = 0;
    for core in ports.cores() {
        if taken == cores {
            break;
        }
        match bind(core) {
            Ok(Some(listener)) => {
                held.push(listener);
                taken += 1;
            }
            Ok(None) => {}
            Err(err) => return Take::Unavailable(err.to_string()),
        }
    }
    if taken == cores { Take::Held(held) } else { Take::Busy }
}

/// Listen on `port`: `None` when another run does, or it can't for now.
fn bind(port: u16) -> AgentResult<Option<TcpListener>> {
    TcpListener::bind(address(port)).map(Some).or_else(|err| bind_failed(&err))
}

/// A failed bind: only a sandbox that forbids listening (EPERM, EACCES)
/// runs without the lock; anything else (in use, EMFILE, EADDRNOTAVAIL) is
/// tried again, up to [`MAX_WAIT`] (DEV-1192).
fn bind_failed(err: &std::io::Error) -> AgentResult<Option<TcpListener>> {
    if err.kind() == ErrorKind::PermissionDenied { Err(err.to_string().into()) } else { Ok(None) }
}

fn address(port: u16) -> SocketAddr {
    SocketAddr::from(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))
}

/// Who holds the lock: the line of a run that holds it all, or those of
/// the runs that hold cores of it; `None` when none answers with a line.
fn holders(ports: Ports) -> Option<String> {
    let all: Vec<u16> = std::iter::once(ports.port).chain(ports.cores()).collect();
    ask(&all, HOLDER_TIMEOUT).line
}

/// What the runs that hold some ports said.
struct Answer {
    line: Option<String>,
    /// Whether each port answered with a line.
    complete: bool,
}

/// Ask the holder of each port for its line, all at once: a busy machine
/// delays every answer, and one deadline covers them (DEV-2509).
fn ask(ports: &[u16], timeout: Duration) -> Answer {
    let deadline = Instant::now() + timeout;
    // What already arrived is read also after the deadline.
    let left = || deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
    let asked: Vec<_> = ports.iter().map(|port| TcpStream::connect_timeout(&address(*port), left()).ok()).collect();
    let mut answer = Answer { line: None, complete: true };
    let mut lines: Vec<String> = Vec::new();
    for stream in asked {
        let line = stream.and_then(|stream| {
            stream.set_read_timeout(Some(left())).ok()?;
            let mut line = String::new();
            let _ = BufReader::new(stream.take(512)).read_line(&mut line);
            Some(line.trim().to_string()).filter(|line| !line.is_empty())
        });
        match line {
            Some(line) if !lines.contains(&line) => lines.push(line),
            Some(_) => {}
            None => answer.complete = false,
        }
    }
    answer.line = (!lines.is_empty()).then(|| lines.join(" and "));
    answer
}

/// The holders of the `taken` ports as a page last heard them.
struct Heard {
    taken: Vec<u16>,
    line: Option<String>,
    heard_at: Instant,
    asked_at: Instant,
}

/// [`holders`] for a page: requests share one answer for [`PAGE_ANSWER`]
/// and wait [`PAGE_TIMEOUT`] at most, so a holder that a loaded machine
/// makes answer late doesn't hold them up (DEV-2509). While an answer is
/// late, the last line for the same ports stands, up to [`STALE`].
fn page_holders(taken: &[u16]) -> Option<String> {
    static HEARD: Mutex<Option<Heard>> = Mutex::new(None);
    // Requests that come in meanwhile wait for this one's answer.
    let mut heard = HEARD.lock().unwrap_or_else(PoisonError::into_inner);
    let last = heard.take().filter(|last| last.taken == taken);
    let next = match last {
        Some(last) if last.asked_at.elapsed() < PAGE_ANSWER => last,
        last => {
            let (answer, now) = (ask(taken, PAGE_TIMEOUT), Instant::now());
            match last.filter(|last| !answer.complete && last.line.is_some() && last.heard_at.elapsed() < STALE) {
                Some(last) => Heard { asked_at: now, ..last },
                None => Heard { taken: taken.to_vec(), line: answer.line, heard_at: now, asked_at: now },
            }
        }
    };
    heard.insert(next).line.clone()
}

/// A waiting run's file in the queue, named by when it started waiting so
/// names sort in line; removed when the run takes the lock or gives up,
/// with the folder when it is empty then.
/// A run touches it each time it looks, so a file no run touched for
/// [`STALE`] is a run that ended without removing it.
struct Entry {
    path: PathBuf,
    name: String,
    line: String,
}

impl Entry {
    /// The fresh file the queued merge of `ticket_id` kept, now saying `holder`.
    fn adopt(queue: &Path, ticket_id: &str, holder: &str) -> Option<Self> {
        let name = merge_line(queue, ticket_id)?;
        let entry = Self { path: queue.join(&name), name, line: holder.to_string() };
        std::fs::write(&entry.path, &entry.line).ok()?;
        Some(entry)
    }

    fn join(queue: &Path, holder: &str) -> Option<Self> {
        static SEQUENCE: AtomicU32 = AtomicU32::new(0);
        let millis = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis();
        let name = format!("{millis:015}-{:010}-{:04}", std::process::id(), SEQUENCE.fetch_add(1, Ordering::Relaxed) % 10_000);
        let entry = Self { path: queue.join(&name), name, line: holder.to_string() };
        // A run that leaves an empty queue removes its folder; another try makes it again.
        (0..3).any(|_| std::fs::create_dir_all(queue).and_then(|()| std::fs::write(&entry.path, &entry.line)).is_ok()).then_some(entry)
    }

    /// This run's place in line, `1` when no live run waits before it;
    /// `None` when the queue can't be read.
    fn place(&self) -> Option<usize> {
        if !touch(&self.path, &self.line) {
            return None;
        }
        let now = SystemTime::now();
        let mut ahead = 0;
        for item in std::fs::read_dir(self.path.parent()?).ok()?.flatten() {
            let name = item.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.starts_with(|c: char| c.is_ascii_digit()) || name >= self.name.as_str() {
                continue;
            }
            let fresh = item.metadata().and_then(|meta| meta.modified()).is_ok_and(|at| now.duration_since(at).unwrap_or_default() < STALE);
            if fresh {
                ahead += 1;
            } else {
                let _ = std::fs::remove_file(item.path());
            }
        }
        Some(ahead + 1)
    }

    /// The line of the first run waiting before this one, `None` when none does.
    fn first_ahead(&self) -> Option<String> {
        let mut names: Vec<_> = std::fs::read_dir(self.path.parent()?)
            .ok()?
            .flatten()
            .filter_map(|item| item.file_name().into_string().ok())
            .filter(|name| name.starts_with(|c: char| c.is_ascii_digit()) && name < &self.name)
            .collect();
        names.sort();
        names
            .into_iter()
            .find_map(|name| std::fs::read_to_string(self.path.with_file_name(name)).ok())
            .map(|line| line.trim().to_string())
            .filter(|line| !line.is_empty())
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        if let Some(queue) = self.path.parent() {
            let _ = std::fs::remove_dir(queue);
        }
    }
}

/// Answer each connection on `listeners` with the holder's line until the
/// lock is dropped: a thread per listener waits in `accept`, so a run that
/// asks gets the line at once, also under load (DEV-1337).
fn serve(listeners: Vec<TcpListener>, holder: String, waited: Option<Duration>) -> CheckLock {
    let stop = Arc::new(AtomicBool::new(false));
    let line = Arc::new(Mutex::new(format!("{holder}\n")));
    let addrs: Vec<SocketAddr> = listeners.iter().filter_map(|listener| listener.local_addr().ok()).collect();
    if addrs.len() != listeners.len() || listeners.iter().any(|listener| listener.set_nonblocking(false).is_err()) {
        return CheckLock { waited, holder, line, stop, servers: Vec::new(), _listeners: listeners };
    }
    let servers = addrs
        .into_iter()
        .zip(listeners)
        .map(|(addr, listener)| {
            let (stopped, answer) = (Arc::clone(&stop), Arc::clone(&line));
            let server = std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    match stream {
                        Ok(mut stream) => {
                            let line = answer.lock().map(|line| line.clone()).unwrap_or_default();
                            let _ = stream.write_all(line.as_bytes());
                        }
                        // Out of file descriptors, say: no busy loop until they free.
                        Err(_) => std::thread::sleep(Duration::from_millis(50)),
                    }
                }
            });
            (addr, server)
        })
        .collect();
    CheckLock { waited, holder, line, stop, servers, _listeners: Vec::new() }
}

/// A free port for a one-core check lock in a test of another module: its
/// core's port after it is free too, in a block no other test picks.
#[cfg(test)]
pub(crate) fn free_test_port() -> u16 {
    tests::free_port().port
}

#[cfg(test)]
mod tests {
    use super::super::check_watch::{CACHE_CLIENT, ENDED};
    use super::*;

    /// DEV-1673: a run in line is found by the pid in its file's name, below
    /// the process that started it only, and while its file is fresh.
    #[test]
    #[cfg(unix)]
    fn a_waiting_run_is_found_below_the_process_that_started_it() {
        let queue = tempfile::tempdir().expect("queue");
        let start = || std::process::Command::new("sh").args(["-c", "sleep 60 & wait"]).spawn().expect("sh");
        let (mut parent, mut other) = (start(), start());
        let deadline = Instant::now() + Duration::from_secs(10);
        let child = loop {
            if let Some(child) = process_tree_pids(parent.id()).into_iter().find(|pid| *pid != parent.id()) {
                break child;
            }
            assert!(Instant::now() < deadline, "sh started its child");
            std::thread::sleep(Duration::from_millis(20));
        };
        let below = |root: u32| waits_below(queue.path(), root);
        assert!(!below(parent.id()), "nobody waits");
        std::fs::write(queue.path().join("000000000000001-0000000000-merge-T-1"), "").expect("queued merge");
        assert!(!below(parent.id()), "a queued merge is no process");
        let file = queue.path().join(format!("000000000000002-{child:010}-0000"));
        std::fs::write(&file, "").expect("waiting run");
        assert!(below(parent.id()) && below(child) && !below(other.id()));
        std::fs::File::options().write(true).open(&file).expect("file").set_modified(SystemTime::now() - STALE * 2).expect("old");
        assert!(!below(parent.id()), "a file no run touches is no wait");
        for sh in [&mut parent, &mut other] {
            crate::utils::git::kill_process_tree(sh.id());
            let _ = sh.wait();
        }
    }

    /// The ports of a lock with `budget` cores (at most 7) that no run
    /// holds: a block of 8 picked at random below the ephemeral range, so
    /// tests in other processes and the OS's outgoing ports take others.
    pub(super) fn free_ports(budget: usize) -> Ports {
        static PICKS: AtomicU32 = AtomicU32::new(0);
        for _ in 0..100 {
            let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.subsec_nanos()).unwrap_or_default()
                ^ std::process::id().rotate_left(16)
                ^ PICKS.fetch_add(0x9E37_79B9, Ordering::Relaxed);
            let block = u16::try_from(seed.wrapping_mul(2_654_435_761) % 2_500).expect("a block");
            let ports = Ports::new(20_000 + block * 8, budget);
            if ports.cores().count() == budget && std::iter::once(ports.port).chain(ports.cores()).all(|port| TcpListener::bind(address(port)).is_ok()) {
                return ports;
            }
        }
        panic!("no {budget} free ports in a row");
    }

    /// The ports of a lock with one core, as before shares (DEV-1078).
    pub(super) fn free_port() -> Ports {
        free_ports(1)
    }

    /// A run that is no merge job's, waiting up to [`MAX_WAIT`].
    fn acquire(ports: Ports, cores: usize, queue: &Path, holder: &str, waiting: impl FnMut(Waiting), cancelled: impl FnMut() -> bool) -> Acquired {
        acquire_in(ports, cores, queue, holder, WaitFor { max: MAX_WAIT, merge_of: None }, waiting, cancelled)
    }

    fn queue() -> tempfile::TempDir {
        tempfile::tempdir().expect("a queue folder")
    }

    /// The holder's line when the wait started.
    fn started(wait: &Waiting) -> Option<String> {
        match wait {
            Waiting::Started { holder, .. } => Some(holder.to_string()),
            Waiting::Moved(_) | Waiting::Holder(_) => None,
        }
    }

    #[test]
    fn two_runs_never_hold_the_lock_at_once() {
        let (port, queue) = (free_port(), queue());
        let spans = Arc::new(Mutex::new(Vec::<(Instant, Instant)>::new()));
        let waits = Arc::new(Mutex::new(Vec::<String>::new()));
        let runs: Vec<_> = (0..3)
            .map(|run| {
                let (spans, waits, queue) = (Arc::clone(&spans), Arc::clone(&waits), queue.path().to_path_buf());
                std::thread::spawn(move || {
                    let holder = format!("run {run} (pid 1)");
                    let Acquired::Held(lock) =
                        acquire(port, port.budget, &queue, &holder, |wait| waits.lock().expect("waits").extend(started(&wait)), || false)
                    else {
                        panic!("run {run} didn't get the lock");
                    };
                    let start = Instant::now();
                    std::thread::sleep(Duration::from_millis(300));
                    let end = Instant::now();
                    drop(lock);
                    spans.lock().expect("spans").push((start, end));
                })
            })
            .collect();
        for run in runs {
            run.join().expect("run");
        }
        let mut spans = spans.lock().expect("spans").clone();
        spans.sort();
        assert_eq!(spans.len(), 3);
        assert!(spans.windows(2).all(|pair| pair[0].1 <= pair[1].0), "the runs overlapped: {spans:?}");
        let waits = waits.lock().expect("waits");
        assert!(!waits.is_empty(), "a run waited");
        assert!(waits.iter().all(|line| line.starts_with("run ") && line.ends_with("(pid 1)")), "the waiting runs name the holder: {waits:?}");
        assert!(!queue.path().exists(), "the runs left the queue and removed its folder");
    }

    #[test]
    fn three_waiters_take_the_lock_in_the_order_they_started_waiting() {
        let (port, queue) = (free_port(), queue());
        let Acquired::Held(holder) = acquire(port, port.budget, queue.path(), "holder", |_| {}, || false) else { panic!("the free lock") };
        let order = Arc::new(Mutex::new(Vec::<&str>::new()));
        let (places_tx, places) = std::sync::mpsc::channel::<(&str, Option<usize>)>();
        let mut waiters = Vec::new();
        for (place, name) in [(1, "first"), (2, "second"), (3, "third")] {
            let (order, queue, places_tx) = (Arc::clone(&order), queue.path().to_path_buf(), places_tx.clone());
            waiters.push(std::thread::spawn(move || {
                let tell = |wait: Waiting| {
                    let place = match wait {
                        Waiting::Started { place, .. } => place,
                        Waiting::Moved(place) => Some(place),
                        Waiting::Holder(_) => return,
                    };
                    let _ = places_tx.send((name, place));
                };
                let Acquired::Held(lock) = acquire(port, port.budget, &queue, name, tell, || false) else { panic!("{name} didn't get the lock") };
                order.lock().expect("order").push(name);
                std::thread::sleep(Duration::from_millis(50));
                drop(lock);
            }));
            // The next one starts waiting once this one is in line.
            assert_eq!(places.recv_timeout(Duration::from_secs(5)), Ok((name, Some(place))), "{name} joined the line");
        }
        drop(holder);
        for waiter in waiters {
            waiter.join().expect("waiter");
        }
        assert_eq!(*order.lock().expect("order"), ["first", "second", "third"]);
        assert!(places.try_iter().all(|(name, _)| name != "first"), "only those behind move up in line");
    }

    #[test]
    fn a_stale_entry_does_not_hold_up_the_line() {
        let (port, queue) = (free_port(), queue());
        let stale = queue.path().join("000000000000001-0000000001-0000");
        std::fs::write(&stale, "a run that ended").expect("stale entry");
        let file = std::fs::File::options().write(true).open(&stale).expect("open");
        file.set_modified(SystemTime::now() - STALE * 2).expect("age it");
        let mut told = None;
        let Acquired::Held(_lock) = acquire(port, port.budget, queue.path(), "me", |wait| told = started(&wait), || false) else { panic!("the lock") };
        assert_eq!(told, None, "the run didn't wait");
        assert!(!stale.exists(), "the stale entry is gone");
    }

    #[test]
    fn a_cancelled_wait_gives_up_and_a_dropped_lock_is_free_again() {
        let (port, queue) = (free_port(), queue());
        let Acquired::Held(lock) = acquire(port, port.budget, queue.path(), "first", |_| {}, || false) else { panic!("the free lock") };
        assert_eq!(lock.waited, None);
        let mut told = None;
        assert!(matches!(acquire(port, port.budget, queue.path(), "second", |wait| told = started(&wait), || true), Acquired::Cancelled));
        assert_eq!(told.as_deref(), Some("first"));
        assert!(!queue.path().exists(), "the cancelled run left the queue");
        drop(lock);
        assert!(matches!(acquire(port, port.budget, queue.path(), "third", |_| {}, || false), Acquired::Held(_)));
    }

    #[test]
    fn a_run_without_a_queue_still_takes_the_lock() {
        let port = free_port();
        let file = tempfile::NamedTempFile::new().expect("a file where the queue folder would be");
        assert!(matches!(acquire(port, port.budget, file.path(), "me", |_| {}, || false), Acquired::Held(_)));
    }

    #[test]
    fn a_waiter_behind_a_run_that_has_not_taken_the_port_yet_names_that_run() {
        let (port, queue) = (free_port(), queue());
        std::fs::write(queue.path().join("000000000000001-0000000001-0000"), "run ahead (pid 1)").expect("entry ahead");
        let mut told = None;
        assert!(matches!(acquire(port, port.budget, queue.path(), "me", |wait| told = started(&wait), || true), Acquired::Cancelled));
        assert_eq!(told.as_deref(), Some("run ahead (pid 1)"));
    }

    /// DEV-1337: the holder names itself at once. The Agents page and
    /// `GET /api/jobs` ask it; at 50 ms between looks a held lock added
    /// about 100 ms to a request, and 20 answers took 1.1 s. Waiting in
    /// `accept`, it answers within milliseconds.
    #[test]
    fn the_holder_answers_within_a_few_milliseconds() {
        let (port, queue) = (free_ports(2), queue());
        let Acquired::Held(_lock) = acquire(port, 1, queue.path(), "DEV-1's merge checks (pid 1)", |_| {}, || false) else { panic!("the free lock") };
        let core = port.cores().find(|core| ask(&[*core], HOLDER_TIMEOUT).complete).expect("the core it holds");
        let started = Instant::now();
        for _ in 0..20 {
            assert!(ask(&[core], HOLDER_TIMEOUT).line.is_some_and(|line| line.starts_with("DEV-1's merge checks (pid 1)")));
        }
        assert!(started.elapsed() < Duration::from_millis(500), "20 answers took {:?}", started.elapsed());
    }

    /// DEV-2509: holders that answer late, as on a loaded machine, delay the
    /// asker once, not once per port they hold.
    #[test]
    fn late_answers_are_waited_for_together() {
        let ports = free_ports(6);
        let listeners: Vec<_> = ports.cores().map(|core| TcpListener::bind(address(core)).expect("a core")).collect();
        for listener in listeners {
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    std::thread::sleep(Duration::from_millis(400));
                    let _ = writeln!(stream, "slow run");
                }
            });
        }
        let taken = ports.taken();
        assert_eq!(taken.len(), 6);
        let started = Instant::now();
        assert_eq!(ask(&taken, Duration::from_secs(60)).line.as_deref(), Some("slow run"));
        assert!(started.elapsed() < Duration::from_millis(6 * 400), "asked one after another: {:?}", started.elapsed());
        // A page doesn't wait for them, and keeps the wait's outcome for the next request.
        assert_eq!(page_holders(&taken), None);
    }

    /// An older lotar or script holds only the base port and sends no line:
    /// a run with a share waits for it too (DEV-1078).
    #[test]
    fn a_holder_that_sends_no_line_is_another_check_run() {
        let (port, queue) = (free_ports(4), queue());
        let _older = TcpListener::bind(address(port.port)).expect("bind");
        let mut told = None;
        assert!(matches!(acquire(port, 1, queue.path(), "me", |wait| told = started(&wait), || true), Acquired::Cancelled));
        assert_eq!(told.as_deref(), Some("another check run"));
    }

    /// DEV-1078: two runs whose shares fit run side by side, and a run with
    /// the whole budget waits for them while older lotar builds wait for it.
    #[test]
    fn two_small_runs_run_side_by_side() {
        let (port, queue) = (free_ports(4), queue());
        let Acquired::Held(first) = acquire(port, 2, queue.path(), "small one", |_| {}, || false) else { panic!("the first share") };
        let mut told = None;
        let Acquired::Held(second) = acquire(port, 2, queue.path(), "small two", |wait| told = started(&wait), || false) else { panic!("the second share") };
        assert_eq!(told, None, "the second run didn't wait");
        assert_eq!(first.waited, None);
        assert_eq!(second.waited, None);
        assert!(TcpStream::connect_timeout(&address(port.port), HOLDER_TIMEOUT).is_err(), "runs with a share leave the base port free");
        let held = taken_on(port, 4, queue.path(), true, None).expect("the whole budget is taken");
        assert!(held.contains("small one, with 2 of 4 cores") && held.contains("small two, with 2 of 4 cores"), "{held}");
        assert_eq!(taken_on(port, 1, queue.path(), true, None).as_deref(), Some("held by small one, with 2 of 4 cores and small two, with 2 of 4 cores"));
        drop(first);
        assert_eq!(taken_on(port, 2, queue.path(), true, None), None, "two cores are free again");
        drop(second);
        let Acquired::Held(_whole) = acquire(port, 4, queue.path(), "whole", |_| {}, || false) else { panic!("the whole budget") };
        assert!(TcpStream::connect_timeout(&address(port.port), HOLDER_TIMEOUT).is_ok(), "a run with the whole budget holds the base port");
    }

    /// DEV-1078: a large run that waits for cores goes before the small runs
    /// that started waiting after it, though their shares would fit first.
    #[test]
    fn a_large_run_waits_and_then_goes_first() {
        let (port, queue) = (free_ports(4), queue());
        let Acquired::Held(small) = acquire(port, 2, queue.path(), "small holder", |_| {}, || false) else { panic!("the first share") };
        let order = Arc::new(Mutex::new(Vec::<&str>::new()));
        let (waits_tx, waits) = std::sync::mpsc::channel::<(&str, String)>();
        let mut runs = Vec::new();
        for (name, cores) in [("large", 4), ("small", 1)] {
            let (order, queue, waits_tx) = (Arc::clone(&order), queue.path().to_path_buf(), waits_tx.clone());
            runs.push(std::thread::spawn(move || {
                let tell = |wait: Waiting| {
                    if let Some(holder) = started(&wait) {
                        let _ = waits_tx.send((name, holder));
                    }
                };
                let Acquired::Held(lock) = acquire(port, cores, &queue, name, tell, || false) else { panic!("{name} didn't get the lock") };
                order.lock().expect("order").push(name);
                std::thread::sleep(Duration::from_millis(100));
                drop(lock);
            }));
            let (waiter, holder) = waits.recv_timeout(Duration::from_secs(5)).expect("the run waits");
            assert_eq!(waiter, name);
            assert_eq!(holder, "small holder, with 2 of 4 cores", "{name} names the holder");
        }
        // The small run's core is free all along: it waits only for the large run ahead of it.
        std::thread::sleep(Duration::from_millis(1200));
        assert!(order.lock().expect("order").is_empty(), "nobody passed the large run");
        drop(small);
        for run in runs {
            run.join().expect("run");
        }
        assert_eq!(*order.lock().expect("order"), ["large", "small"]);
    }

    #[test]
    fn a_share_is_one_core_to_the_whole_budget() {
        let ports = Ports::new(40_000, 8);
        assert_eq!(ports.share(None), 8);
        assert_eq!(ports.share(Some(0)), 1);
        assert_eq!(ports.share(Some(3)), 3);
        assert_eq!(ports.share(Some(20)), 8);
        assert_eq!(ports.cores().collect::<Vec<_>>(), (40_001..=40_008).collect::<Vec<_>>());
        assert_eq!(Ports::new(u16::MAX - 2, 8).cores().count(), 2, "no core port past the last port");
    }

    #[test]
    fn a_free_lock_with_no_line_is_taken_by_nobody_a_holder_or_a_waiter_is_named() {
        let (port, queue) = (free_port(), queue());
        assert_eq!(taken_on(port, port.budget, queue.path(), true, None), None, "free, nobody waits");
        let stale = queue.path().join("000000000000001-0000000001-0000");
        std::fs::write(&stale, "a run that ended").expect("stale entry");
        std::fs::File::options().write(true).open(&stale).expect("open").set_modified(SystemTime::now() - STALE * 2).expect("age it");
        std::fs::write(queue.path().join("000000000000002-0000000001-0000"), "DEV-1's merge checks (pid 1)").expect("waiter");
        std::fs::write(queue.path().join("000000000000003-0000000001-0000"), "DEV-2's merge checks (pid 2)").expect("waiter");
        assert_eq!(taken_on(port, port.budget, queue.path(), true, None).as_deref(), Some("DEV-1's merge checks (pid 1) waits for it first"));
        assert!(stale.exists(), "a reading leaves the line as it is");
        let Acquired::Held(lock) = acquire(port, port.budget, &queue.path().join("own"), "DEV-3's merge checks (pid 3)", |_| {}, || false) else {
            panic!("the free lock")
        };
        assert_eq!(taken_on(port, port.budget, queue.path(), true, None).as_deref(), Some("held by DEV-3's merge checks (pid 3)"));
        assert_eq!(
            taken_on(port, port.budget, queue.path(), false, None).as_deref(),
            Some("held by another check run"),
            "unnamed: no wait for the holder's line"
        );
        drop(lock);
    }

    /// DEV-1192: a queued merge keeps a place in line, so a run that starts
    /// waiting later waits behind it, and its job takes that place over.
    #[test]
    fn a_queued_merge_keeps_its_place_in_line_for_its_job() {
        let (port, queue) = (free_port(), queue());
        let own = join_merge_line(queue.path(), "DEV-7").expect("the merge joins the line");
        assert_eq!(join_merge_line(queue.path(), "DEV-7").as_deref(), Some(own.as_str()), "a later round touches the same file");
        assert_eq!(taken_on(port, port.budget, queue.path(), true, Some(&own)), None, "nobody ahead of the merge: its job may start");
        assert_eq!(
            taken_on(port, port.budget, queue.path(), true, None).as_deref(),
            Some("lotar's queued merge of DEV-7 (it waits in the agent queue) waits for it first")
        );
        let mut told = None;
        let later = acquire(port, port.budget, queue.path(), "a later run", |wait| told = started(&wait), || true);
        assert!(matches!(later, Acquired::Cancelled), "the later run waits behind the merge");
        assert_eq!(told.as_deref(), Some("lotar's queued merge of DEV-7 (it waits in the agent queue)"));
        let job = WaitFor { max: MAX_WAIT, merge_of: Some("DEV-7") };
        let Acquired::Held(lock) = acquire_in(port, port.budget, queue.path(), "DEV-7's merge checks", job, |_| {}, || false) else { panic!("the free lock") };
        assert_eq!(lock.waited, None, "the job took the merge's place at the head of the line");
        assert!(!queue.path().join(&own).exists(), "the job left the line with the lock");
    }

    /// DEV-1192: whether the lock is free is told as a run would take it: a
    /// program that listens on all addresses holds it only where it keeps a
    /// run from binding 127.0.0.1 (not on macOS).
    #[test]
    fn a_listener_on_all_addresses_holds_the_lock_only_where_it_blocks_a_bind() {
        let (port, queue) = (free_port(), queue());
        let wildcard: Vec<_> =
            std::iter::once(port.port).chain(port.cores()).filter_map(|each| TcpListener::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, each))).ok()).collect();
        assert_eq!(wildcard.len(), 1 + port.budget, "all ports bound on all addresses");
        let probed = taken_on(port, port.budget, queue.path(), false, None);
        let taken = matches!(take(port, port.budget), Take::Held(_));
        assert_eq!(probed.is_none(), taken, "the probe agrees with a take: {probed:?}");
        #[cfg(target_os = "macos")]
        assert_eq!(probed, None, "a wildcard listener doesn't hold the lock on macOS");
    }

    /// DEV-1192: a wait gives up after its limit, naming the holder and how to find it.
    #[test]
    fn a_wait_past_its_limit_gives_up_naming_the_holder() {
        let (port, queue) = (free_port(), queue());
        let Acquired::Held(_holder) = acquire(port, port.budget, queue.path(), "OTHER-1's merge checks (pid 1)", |_| {}, || false) else {
            panic!("the free lock")
        };
        let wait = WaitFor { max: Duration::from_millis(300), merge_of: None };
        let Acquired::TimedOut(why) = acquire_in(port, port.budget, queue.path(), "me", wait, |_| {}, || false) else { panic!("the wait didn't give up") };
        let p = port.port;
        assert_eq!(why, format!("The machine's check lock (port {p}) stayed held for 300 ms by OTHER-1's merge checks (pid 1); find it with `lsof -i :{p}`"));
    }

    /// DEV-1192: only a refused listen runs without the lock; other bind errors are tried again.
    #[cfg(unix)]
    #[test]
    fn only_a_refused_listen_runs_without_the_lock() {
        for errno in [libc::EADDRINUSE, libc::EMFILE, libc::ENOBUFS, libc::EADDRNOTAVAIL] {
            assert!(matches!(bind_failed(&std::io::Error::from_raw_os_error(errno)), Ok(None)), "errno {errno} is tried again");
        }
        for errno in [libc::EPERM, libc::EACCES] {
            assert!(bind_failed(&std::io::Error::from_raw_os_error(errno)).is_err(), "errno {errno} runs without the lock");
        }
    }

    /// DEV-1077: a merge agent's check waits for the lock, runs in it with
    /// `HELD_ENV=1`, frees it when it ends and exits with its exit code.
    #[test]
    fn a_check_waits_for_the_lock_runs_in_it_and_frees_it() {
        let (port, queue) = (free_port(), queue());
        let Acquired::Held(other) = acquire(port, port.budget, queue.path(), "OTHER-1's merge checks (pid 1)", |_| {}, || false) else {
            panic!("the free lock")
        };
        let out = tempfile::tempdir().expect("out");
        let file = out.path().join("held");
        let script = format!("echo held=${HELD_ENV} > '{}'; exit 3", file.display());
        let command = vec!["sh".to_string(), "-c".to_string(), script];
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let check = {
            let (queue, lines) = (queue.path().to_path_buf(), Arc::clone(&lines));
            std::thread::spawn(move || run_on(port, port.budget, &queue, &command, NO_LIMITS, |line| lines.lock().expect("lines").push(line.to_string())))
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while lines.lock().expect("lines").is_empty() {
            assert!(Instant::now() < deadline, "the check didn't wait");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(lines.lock().expect("lines")[0].ends_with("held by OTHER-1's merge checks (pid 1); next in line"), "{lines:?}");
        assert!(!file.exists(), "the check ran while another run held the lock");
        drop(other);
        assert_eq!(check.join().expect("check").unwrap(), 3, "the check's exit code");
        assert_eq!(std::fs::read_to_string(&file).expect("the check ran"), "held=1\n");
        assert!(lines.lock().expect("lines").iter().any(|line| line.starts_with("Took the check lock after")), "{lines:?}");
        assert!(matches!(acquire(port, port.budget, queue.path(), "next", |_| {}, || true), Acquired::Held(_)), "the check freed the lock");
    }

    const NO_LIMITS: Limits = Limits { max: None, stall: None, every: Duration::from_millis(50) };

    fn sh(script: &str) -> Vec<String> {
        vec!["sh".to_string(), "-c".to_string(), script.to_string()]
    }

    /// DEV-1153: a check that runs past `LOTAR_CHECK_LOCK_MAX` is ended
    /// with the processes it started, exits non-zero and frees the lock.
    #[test]
    fn a_check_past_its_limit_is_ended_with_its_processes_and_frees_the_lock() {
        let (port, queue, out) = (free_port(), queue(), tempfile::tempdir().expect("out"));
        let pid = out.path().join("pid");
        let command = sh(&format!("sleep 60 & echo $! > '{}'; wait", pid.display()));
        let limits = Limits { max: Some(Duration::from_secs(1)), ..NO_LIMITS };
        let lines = Mutex::new(Vec::<String>::new());
        let started = Instant::now();
        let code = run_on(port, port.budget, queue.path(), &command, limits, |line| lines.lock().expect("lines").push(line.to_string()));
        assert_eq!(code.unwrap(), ENDED);
        assert!(started.elapsed() < Duration::from_secs(30), "ended at its limit, not when it finished");
        let lines = lines.into_inner().expect("lines");
        assert!(lines.iter().any(|line| line.contains("it ran past LOTAR_CHECK_LOCK_MAX (1 s)")), "{lines:?}");
        #[cfg(unix)]
        assert!(
            crate::services::agent_active_jobs::stops_running(&std::fs::read_to_string(&pid).expect("the check started its sleep")),
            "the check's child was killed too"
        );
        assert!(matches!(acquire(port, port.budget, queue.path(), "next", |_| {}, || true), Acquired::Held(_)), "the check freed the lock");
    }

    /// DEV-1153: a check that makes no CPU progress is named so to the runs
    /// waiting for the lock, then ended, and the waiter takes the lock.
    #[test]
    fn a_stalled_check_is_named_to_its_waiters_and_ended() {
        let (port, queue) = (free_port(), queue());
        let limits = Limits { stall: Some(Duration::from_secs(2)), ..NO_LIMITS };
        let check = {
            let queue = queue.path().to_path_buf();
            std::thread::spawn(move || run_on(port, port.budget, &queue, &sh("sleep 60"), limits, |_| {}))
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while holders(port).is_none() {
            assert!(Instant::now() < deadline, "the check didn't take the lock");
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut lines = Vec::new();
        let waiter = acquire(port, port.budget, queue.path(), "next", |wait| lines.push(waiting_line(port, port.budget, &wait)), || false);
        assert!(matches!(waiter, Acquired::Held(_)), "the waiter took the lock once the check ended");
        assert_eq!(check.join().expect("check").unwrap(), ENDED);
        assert!(lines.iter().any(|line| line.contains("the check `sh -c sleep 60`") && line.contains("no CPU progress since")), "{lines:?}");
    }

    /// DEV-1153: a check that keeps a core busy is no stalled one.
    #[test]
    fn a_busy_check_runs_to_its_end() {
        let (port, queue) = (free_port(), queue());
        let limits = Limits { stall: Some(Duration::from_secs(1)), ..NO_LIMITS };
        let busy = sh("end=$(($(date +%s) + 3)); while [ $(date +%s) -lt $end ]; do i=0; while [ $i -lt 1000 ]; do i=$((i + 1)); done; done; exit 5");
        assert_eq!(run_on(port, port.budget, queue.path(), &busy, limits, |_| {}).unwrap(), 5);
    }

    /// DEV-1189: a check whose compiles run in the compile cache's server, a
    /// daemon outside its process tree, while its own `sccache` client only
    /// waits, is no stalled one. Unix: the client is a symlink to bash, as
    /// uutils' multicall `sleep` (ubuntu-26.04) exits at once under another
    /// name and node 24 renames its main thread on Linux.
    #[cfg(unix)]
    #[test]
    fn a_check_that_waits_on_the_compile_cache_runs_to_its_end() {
        let (port, queue, dir) = (free_port(), queue(), tempfile::tempdir().expect("dir"));
        let client = dir.path().join(CACHE_CLIENT);
        let bash = std::process::Command::new("sh").args(["-c", "command -v bash"]).output().expect("bash on PATH");
        // As Homebrew's: a link named sccache (a copy of a binary loses its signature).
        std::os::unix::fs::symlink(String::from_utf8_lossy(&bash.stdout).trim(), &client).expect("a client named sccache");
        // The server's compile: a busy loop the check leaves behind as a daemon (parent launchd).
        let busy = "end=$(($(date +%s) + 4)); while [ $(date +%s) -lt $end ]; do :; done";
        // Exit 7: the client didn't wait, so the check tested nothing.
        let script = format!(
            "(sh -c '{busy}' >/dev/null 2>&1 &) ; start=$(date +%s); '{}' -c 'sleep 3; :'; [ $(($(date +%s) - start)) -ge 2 ] || exit 7; exit 5",
            client.display()
        );
        let limits = Limits { stall: Some(Duration::from_secs(1)), ..NO_LIMITS };
        assert_eq!(run_on(port, port.budget, queue.path(), &sh(&script), limits, |_| {}).unwrap(), 5);
    }

    #[test]
    fn places_read_as_ordinals() {
        let places: Vec<_> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 111].into_iter().map(in_line).collect();
        assert_eq!(places, ["next", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "23rd", "111th"]);
    }
}
