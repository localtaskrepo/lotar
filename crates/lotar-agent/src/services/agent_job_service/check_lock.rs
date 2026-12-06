//! The machine's check lock (DEV-784): one heavy check run at a time across
//! jobs, worktrees and processes. Several jobs that run the full suites at
//! once load the machine far beyond its cores, and timing tests then fail.
//!
//! The lock is a listening socket on `127.0.0.1:PORT`, so the OS frees it
//! when its holder ends or is killed. The repository's scripts take the
//! same port (`scripts/check-lock.mjs`); a holder answers a connection with
//! one line that says who it is, which a waiting run logs. A run that holds
//! the lock gives its commands `HELD_ENV=1`, so the scripts they run don't
//! wait for it again.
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

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The port DEV-586's smoke lock held, so older smoke runs wait as well.
pub(super) const PORT: u16 = 47_586;
/// Another port for the lock, where tests hold their own.
pub(super) const PORT_ENV: &str = "LOTAR_CHECK_LOCK_PORT";
/// Set for the commands of a run that holds the lock.
pub(super) const HELD_ENV: &str = "LOTAR_CHECK_LOCK_HELD";
/// How often a waiting run tries again.
const RETRY: Duration = Duration::from_millis(500);
/// How long a waiting run waits for the holder's line.
const HOLDER_TIMEOUT: Duration = Duration::from_secs(1);
/// A queue entry no waiting run touched for this long belongs to a run that ended.
const STALE: Duration = Duration::from_secs(30);

/// The held lock; dropping it frees the port.
pub(super) struct CheckLock {
    /// How long the run waited for it, `None` when it was free.
    pub waited: Option<Duration>,
    stop: Arc<AtomicBool>,
    server: Option<JoinHandle<()>>,
    /// Kept here when the listener can't serve the holder's line.
    _listener: Option<TcpListener>,
}

impl Drop for CheckLock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

pub(super) enum Acquired {
    Held(CheckLock),
    /// The port can't be opened for another reason than being in use.
    Unavailable(String),
    Cancelled,
}

/// The lock's port: `LOTAR_CHECK_LOCK_PORT` when set, else [`PORT`].
pub(super) fn port() -> u16 {
    std::env::var(PORT_ENV).ok().and_then(|port| port.parse().ok()).unwrap_or(PORT)
}

/// What a job's wait for the lock ended with.
pub(super) enum ForJob {
    /// The lock, and whom the job waited for and how long (`None`: it was free).
    Held(CheckLock, Option<(String, Duration)>),
    /// The lotar run that started this one holds it (`LOTAR_CHECK_LOCK_HELD=1`).
    HeldAbove,
    /// The port can't be opened: the job goes on without the lock (why).
    Unavailable(String),
    Cancelled,
}

/// Take the lock for job `job_id` as `holder`, waiting while another run
/// holds it; `progress` logs the wait and each step up in line. Cancelling
/// the job ends the wait, also `lotar agent cancel` from another process.
pub(super) fn for_job(job_id: &str, tasks_dir: &Path, holder: &str, progress: impl Fn(&str)) -> ForJob {
    if std::env::var(HELD_ENV).is_ok_and(|held| held == "1") {
        return ForJob::HeldAbove;
    }
    let port = port();
    let mut held_by = String::new();
    let waiting = |wait: Waiting| {
        if let Waiting::Started { holder, .. } = &wait {
            held_by = holder.to_string();
        }
        progress(&waiting_line(port, &wait));
    };
    match acquire(port, &queue_dir(port), holder, waiting, || super::wait_cancelled(job_id, tasks_dir)) {
        Acquired::Held(lock) => {
            let waited = lock.waited.map(|waited| {
                progress(&format!("Took the check lock after {}", duration_text(waited)));
                (held_by, waited)
            });
            ForJob::Held(lock, waited)
        }
        Acquired::Unavailable(err) => ForJob::Unavailable(format!("port {port} can't be opened ({err})")),
        Acquired::Cancelled => ForJob::Cancelled,
    }
}

/// The line a waiting run logs when its wait starts or it moves up in line.
fn waiting_line(port: u16, wait: &Waiting) -> String {
    match wait {
        Waiting::Started { holder, place } => {
            let place = place.map(|place| format!("; {} in line", in_line(place))).unwrap_or_default();
            format!("Waiting for the machine's check lock (port {port}), held by {holder}{place}")
        }
        Waiting::Moved(place) => format!("Now {} in line for the machine's check lock", in_line(*place)),
    }
}

/// Run `command` under the lock and free it when the command ends
/// (DEV-1077): a merge agent's check waits in line for the lock, runs with
/// `HELD_ENV=1`, so the scripts it runs don't wait for it again, and lets
/// the next run go once it ends. Under `HELD_ENV=1` it runs at once; where
/// the port can't be opened it runs without the lock. `progress` hears the
/// wait. The command's exit code (128 + the signal that ended it), or why
/// it couldn't start.
pub(super) fn run_command(command: &[String], progress: impl Fn(&str)) -> Result<i32, String> {
    if std::env::var(HELD_ENV).is_ok_and(|held| held == "1") {
        return run_in(None, command);
    }
    let port = port();
    run_on(port, &queue_dir(port), command, progress)
}

fn run_on(port: u16, queue: &Path, command: &[String], progress: impl Fn(&str)) -> Result<i32, String> {
    let dir = std::env::current_dir().map(|dir| dir.display().to_string()).unwrap_or_default();
    let holder = format!("the check `{}` in {dir} (pid {}), since {}", command.join(" "), std::process::id(), jiff::Timestamp::now().strftime("%H:%M UTC"));
    let lock = match acquire(port, queue, &holder, |wait| progress(&waiting_line(port, &wait)), || false) {
        Acquired::Held(lock) => {
            if let Some(waited) = lock.waited {
                progress(&format!("Took the check lock after {}", duration_text(waited)));
            }
            Some(lock)
        }
        Acquired::Unavailable(err) => {
            progress(&format!("Running without the machine's check lock: port {port} can't be opened ({err})"));
            None
        }
        Acquired::Cancelled => return Err("the wait for the machine's check lock was cancelled".to_string()),
    };
    run_in(lock, command)
}

/// Run `command` while `_lock` is held, then free it.
fn run_in(_lock: Option<CheckLock>, command: &[String]) -> Result<i32, String> {
    let (program, args) = command.split_first().ok_or("Name the command after `--`")?;
    let status = std::process::Command::new(program).args(args).env(HELD_ENV, "1").status().map_err(|err| format!("`{program}` could not run: {err}"))?;
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(&status);
    #[cfg(not(unix))]
    let signal: Option<i32> = None;
    Ok(status.code().or(signal.map(|signal| 128 + signal)).unwrap_or(1))
}

/// Whom a merge job that started now would wait for at the lock (DEV-1076):
/// its holder (`named`: the holder's line, else "another check run"), or
/// the first run in its line; `None` when it is free and no run waits, or
/// the lotar run that started this one holds it. It reads without joining
/// the line, so a queue worker keeps a merge entry queued, holding no slot,
/// until the job would take the lock at once.
pub(super) fn taken_by(named: bool) -> Option<String> {
    if std::env::var(HELD_ENV).is_ok_and(|held| held == "1") {
        return None;
    }
    let port = port();
    taken_on(port, &queue_dir(port), named)
}

fn taken_on(port: u16, queue: &Path, named: bool) -> Option<String> {
    let addr = SocketAddr::from(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    if TcpStream::connect_timeout(&addr, HOLDER_TIMEOUT).is_ok() {
        let holder = named.then(|| holder_of(addr)).flatten().unwrap_or_else(|| "another check run".to_string());
        return Some(format!("held by {holder}"));
    }
    first_in_line(queue).map(|first| format!("{first} waits for it first"))
}

/// The line of the first live run in the lock's line, `None` when none waits.
fn first_in_line(queue: &Path) -> Option<String> {
    let now = SystemTime::now();
    let mut waiting: Vec<(String, PathBuf)> = std::fs::read_dir(queue)
        .ok()?
        .flatten()
        .filter(|item| item.metadata().and_then(|meta| meta.modified()).is_ok_and(|at| now.duration_since(at).unwrap_or_default() < STALE))
        .filter_map(|item| Some((item.file_name().into_string().ok()?, item.path())))
        .filter(|(name, _)| name.starts_with(|c: char| c.is_ascii_digit()))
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
}

/// Take the lock on `port`, waiting while another run holds it. Waiters
/// take it in the order they started waiting (DEV-1053): each joins the
/// queue in `queue`, and only the first one tries the port. `waiting` hears
/// the wait start and each step up in line; `cancelled` ends the wait.
pub(super) fn acquire(port: u16, queue: &Path, holder: &str, mut waiting: impl FnMut(Waiting), mut cancelled: impl FnMut() -> bool) -> Acquired {
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let started = Instant::now();
    let entry = Entry::join(queue, holder);
    let (mut told, mut asked, mut last_place) = (false, false, None);
    loop {
        // Without a queue (its folder can't be written) a run tries the port each time.
        let place = entry.as_ref().and_then(Entry::place);
        if place.is_none_or(|place| place <= 1) {
            match TcpListener::bind(addr) {
                Ok(listener) => {
                    let waited = told.then(|| started.elapsed());
                    return Acquired::Held(serve(listener, format!("{holder}\n"), waited));
                }
                Err(err) if err.kind() == ErrorKind::AddrInUse => {}
                Err(err) => return Acquired::Unavailable(err.to_string()),
            }
        }
        if !told {
            // A run behind others in line can look before the first one took the port (DEV-1057).
            let named = holder_of(addr.into()).or_else(|| entry.as_ref().and_then(Entry::first_ahead));
            if named.is_none() && !asked {
                // The holder may have let go since this run tried the port: try it again first.
                asked = true;
                continue;
            }
            let holder = named.unwrap_or_else(|| "another check run".to_string());
            waiting(Waiting::Started { holder: &holder, place });
            told = true;
        } else if let (Some(now), Some(before)) = (place, last_place)
            && now < before
        {
            waiting(Waiting::Moved(now));
        }
        last_place = place.or(last_place);
        if cancelled() {
            return Acquired::Cancelled;
        }
        std::thread::sleep(RETRY);
    }
}

/// The machine's queue of runs waiting for the lock on `port`: a folder
/// every process sees, also `scripts/check-lock.mjs`.
pub(super) fn queue_dir(port: u16) -> PathBuf {
    let base = if cfg!(unix) { PathBuf::from("/tmp") } else { std::env::temp_dir() };
    base.join(format!("lotar-check-lock-{port}"))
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
        let touched = std::fs::File::options().write(true).open(&self.path).and_then(|file| file.set_modified(SystemTime::now()));
        if touched.is_err() {
            // Another run took it for stale (the machine slept): back in the same place.
            std::fs::create_dir_all(self.path.parent()?).and_then(|()| std::fs::write(&self.path, &self.line)).ok()?;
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

/// Answer each connection with `line` until the lock is dropped.
fn serve(listener: TcpListener, line: String, waited: Option<Duration>) -> CheckLock {
    let stop = Arc::new(AtomicBool::new(false));
    if listener.set_nonblocking(true).is_err() {
        return CheckLock { waited, stop, server: None, _listener: Some(listener) };
    }
    let stopped = Arc::clone(&stop);
    let server = std::thread::spawn(move || {
        while !stopped.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.write_all(line.as_bytes());
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    });
    CheckLock { waited, stop, server: Some(server), _listener: None }
}

/// The holder's line, `None` when no run holds the port or it sends none (an older smoke run).
fn holder_of(addr: SocketAddr) -> Option<String> {
    let line = TcpStream::connect_timeout(&addr, HOLDER_TIMEOUT)
        .ok()
        .and_then(|stream| {
            stream.set_read_timeout(Some(HOLDER_TIMEOUT)).ok()?;
            let mut line = String::new();
            let _ = stream.take(512).read_to_string(&mut line);
            Some(line.trim().to_string())
        })
        .unwrap_or_default();
    (!line.is_empty()).then_some(line)
}

/// `3 min` or `40 s`.
pub(super) fn duration_text(duration: Duration) -> String {
    let secs = duration.as_secs();
    if secs < 60 { format!("{secs} s") } else { format!("{} min", secs.div_ceil(60)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn free_port() -> u16 {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|listener| listener.local_addr()).map(|addr| addr.port()).expect("a free port")
    }

    fn queue() -> tempfile::TempDir {
        tempfile::tempdir().expect("a queue folder")
    }

    /// The holder's line when the wait started.
    fn started(wait: &Waiting) -> Option<String> {
        match wait {
            Waiting::Started { holder, .. } => Some(holder.to_string()),
            Waiting::Moved(_) => None,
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
                    let Acquired::Held(lock) = acquire(port, &queue, &holder, |wait| waits.lock().expect("waits").extend(started(&wait)), || false) else {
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
        let Acquired::Held(holder) = acquire(port, queue.path(), "holder", |_| {}, || false) else { panic!("the free lock") };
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
                    };
                    let _ = places_tx.send((name, place));
                };
                let Acquired::Held(lock) = acquire(port, &queue, name, tell, || false) else { panic!("{name} didn't get the lock") };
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
        let Acquired::Held(_lock) = acquire(port, queue.path(), "me", |wait| told = started(&wait), || false) else { panic!("the lock") };
        assert_eq!(told, None, "the run didn't wait");
        assert!(!stale.exists(), "the stale entry is gone");
    }

    #[test]
    fn a_cancelled_wait_gives_up_and_a_dropped_lock_is_free_again() {
        let (port, queue) = (free_port(), queue());
        let Acquired::Held(lock) = acquire(port, queue.path(), "first", |_| {}, || false) else { panic!("the free lock") };
        assert_eq!(lock.waited, None);
        let mut told = None;
        assert!(matches!(acquire(port, queue.path(), "second", |wait| told = started(&wait), || true), Acquired::Cancelled));
        assert_eq!(told.as_deref(), Some("first"));
        assert!(!queue.path().exists(), "the cancelled run left the queue");
        drop(lock);
        assert!(matches!(acquire(port, queue.path(), "third", |_| {}, || false), Acquired::Held(_)));
    }

    #[test]
    fn a_run_without_a_queue_still_takes_the_lock() {
        let port = free_port();
        let file = tempfile::NamedTempFile::new().expect("a file where the queue folder would be");
        assert!(matches!(acquire(port, file.path(), "me", |_| {}, || false), Acquired::Held(_)));
    }

    #[test]
    fn a_waiter_behind_a_run_that_has_not_taken_the_port_yet_names_that_run() {
        let (port, queue) = (free_port(), queue());
        std::fs::write(queue.path().join("000000000000001-0000000001-0000"), "run ahead (pid 1)").expect("entry ahead");
        let mut told = None;
        assert!(matches!(acquire(port, queue.path(), "me", |wait| told = started(&wait), || true), Acquired::Cancelled));
        assert_eq!(told.as_deref(), Some("run ahead (pid 1)"));
    }

    #[test]
    fn a_holder_that_sends_no_line_is_another_check_run() {
        let queue = queue();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        let addr = listener.local_addr().expect("addr");
        let mut told = None;
        assert!(matches!(acquire(addr.port(), queue.path(), "me", |wait| told = started(&wait), || true), Acquired::Cancelled));
        assert_eq!(told.as_deref(), Some("another check run"));
    }

    #[test]
    fn a_free_lock_with_no_line_is_taken_by_nobody_a_holder_or_a_waiter_is_named() {
        let (port, queue) = (free_port(), queue());
        assert_eq!(taken_on(port, queue.path(), true), None, "free, nobody waits");
        let stale = queue.path().join("000000000000001-0000000001-0000");
        std::fs::write(&stale, "a run that ended").expect("stale entry");
        std::fs::File::options().write(true).open(&stale).expect("open").set_modified(SystemTime::now() - STALE * 2).expect("age it");
        std::fs::write(queue.path().join("000000000000002-0000000001-0000"), "DEV-1's merge checks (pid 1)").expect("waiter");
        std::fs::write(queue.path().join("000000000000003-0000000001-0000"), "DEV-2's merge checks (pid 2)").expect("waiter");
        assert_eq!(taken_on(port, queue.path(), true).as_deref(), Some("DEV-1's merge checks (pid 1) waits for it first"));
        assert!(stale.exists(), "a reading leaves the line as it is");
        let Acquired::Held(lock) = acquire(port, &queue.path().join("own"), "DEV-3's merge checks (pid 3)", |_| {}, || false) else { panic!("the free lock") };
        assert_eq!(taken_on(port, queue.path(), true).as_deref(), Some("held by DEV-3's merge checks (pid 3)"));
        assert_eq!(taken_on(port, queue.path(), false).as_deref(), Some("held by another check run"), "unnamed: no wait for the holder's line");
        drop(lock);
    }

    /// DEV-1077: a merge agent's check waits for the lock, runs in it with
    /// `HELD_ENV=1`, frees it when it ends and exits with its exit code.
    #[test]
    fn a_check_waits_for_the_lock_runs_in_it_and_frees_it() {
        let (port, queue) = (free_port(), queue());
        let Acquired::Held(other) = acquire(port, queue.path(), "OTHER-1's merge checks (pid 1)", |_| {}, || false) else { panic!("the free lock") };
        let out = tempfile::tempdir().expect("out");
        let file = out.path().join("held");
        let script = format!("echo held=${HELD_ENV} > '{}'; exit 3", file.display());
        let command = vec!["sh".to_string(), "-c".to_string(), script];
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let check = {
            let (queue, lines) = (queue.path().to_path_buf(), Arc::clone(&lines));
            std::thread::spawn(move || run_on(port, &queue, &command, |line| lines.lock().expect("lines").push(line.to_string())))
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while lines.lock().expect("lines").is_empty() {
            assert!(Instant::now() < deadline, "the check didn't wait");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(lines.lock().expect("lines")[0].ends_with("held by OTHER-1's merge checks (pid 1); next in line"), "{lines:?}");
        assert!(!file.exists(), "the check ran while another run held the lock");
        drop(other);
        assert_eq!(check.join().expect("check"), Ok(3), "the check's exit code");
        assert_eq!(std::fs::read_to_string(&file).expect("the check ran"), "held=1\n");
        assert!(lines.lock().expect("lines").iter().any(|line| line.starts_with("Took the check lock after")), "{lines:?}");
        assert!(matches!(acquire(port, queue.path(), "next", |_| {}, || true), Acquired::Held(_)), "the check freed the lock");
    }

    #[test]
    fn places_read_as_ordinals() {
        let places: Vec<_> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 111].into_iter().map(in_line).collect();
        assert_eq!(places, ["next", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "23rd", "111th"]);
    }

    #[test]
    fn durations_read_in_seconds_then_minutes() {
        assert_eq!(duration_text(Duration::from_secs(40)), "40 s");
        assert_eq!(duration_text(Duration::from_secs(61)), "2 min");
    }
}
