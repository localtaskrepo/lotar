//! Which process starts the queue worker, by its macOS priority (DEV-1753).
//! A process in macOS's background class hands that class to every process it
//! starts and can't leave it, so a worker started from one runs its jobs,
//! checks and pushes several times slower, and so does the worker it hands
//! its queue to after an upgrade. Such a worker first leaves the start to a
//! `lotar serve` at normal priority, and runs the queue itself when that
//! server doesn't start one. On other systems no process counts as in the class.
use crate::services::instance;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a worker in the background class leaves the start to the server,
/// which looks for a missing worker every 30 s, between its other looks.
const SERVER_START_LIMIT: Duration = Duration::from_secs(120);
/// How long a server that is gone may take to come back: an upgrade restarts it too.
const SERVER_RESTART_GRACE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(500);

/// Whether the process `pid` runs in macOS's background class. `None`: the
/// process is gone, or another user's.
///
/// Every thread's base priority is 4 at most there. The kernel's
/// `PROC_FLAG_DARWINBG` is no answer: it is set by `taskpolicy -b` but not
/// for a launchd job of type `Background`, nor for what that job starts.
#[cfg(target_os = "macos")]
fn in_background_class(pid: u32) -> Option<bool> {
    /// `PROC_PIDLISTTHREADS` of `<sys/proc_info.h>`, which `libc` lacks.
    const PROC_PIDLISTTHREADS: libc::c_int = 6;
    /// `MAXPRI_THROTTLE` of the kernel's `sched.h`.
    const BACKGROUND_PRIORITY: i32 = 4;
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut threads = [0u64; 1024];
    let size = libc::c_int::try_from(std::mem::size_of_val(&threads)).ok()?;
    // SAFETY: `threads` holds `size` writable bytes; the call writes at most that many.
    let written = unsafe { libc::proc_pidinfo(pid, PROC_PIDLISTTHREADS, 0, threads.as_mut_ptr().cast(), size) };
    let count = usize::try_from(written).ok()? / size_of::<u64>();
    let highest = threads
        .iter()
        .take(count)
        .filter_map(|&thread| {
            // SAFETY: all fields are integers, for which zero is valid.
            let mut info: libc::proc_threadinfo = unsafe { std::mem::zeroed() };
            let size = libc::c_int::try_from(size_of::<libc::proc_threadinfo>()).ok()?;
            // SAFETY: `info` holds `size` writable bytes; the call writes at most that many.
            let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTHREADINFO, thread, std::ptr::from_mut(&mut info).cast(), size) };
            // A thread that ended meanwhile reads nothing.
            (written == size).then_some(info.pth_priority)
        })
        .max()?;
    Some(highest <= BACKGROUND_PRIORITY)
}

#[cfg(not(target_os = "macos"))]
fn in_background_class(_pid: u32) -> Option<bool> {
    None
}

fn this_process_in_background() -> bool {
    in_background_class(std::process::id()) == Some(true)
}

/// The running server that starts the worker of `tasks_dir` instead of this
/// process: this one is in the background class and the server is not. A
/// server whose class can't be read doesn't count.
pub(crate) fn starting_server(tasks_dir: &Path) -> Option<u32> {
    if !this_process_in_background() {
        return None;
    }
    normal_server(tasks_dir)
}

fn normal_server(tasks_dir: &Path) -> Option<u32> {
    instance::running_server(tasks_dir).filter(|&pid| in_background_class(pid) == Some(false))
}

/// Called by a worker process before it takes the queue: true when it runs
/// the queue itself, false when it is no longer `needed` (another worker
/// runs, or nothing waits).
pub(crate) fn runs_here(tasks_dir: &Path, needed: impl FnMut() -> bool) -> bool {
    if !this_process_in_background() {
        return true;
    }
    leave_to_server(|| normal_server(tasks_dir).is_some(), needed, SERVER_START_LIMIT, SERVER_RESTART_GRACE, POLL)
}

/// Wait while a server at normal priority may start the worker: up to
/// `limit`, and `grace` once that server is gone. Without one, no wait.
fn leave_to_server(mut server: impl FnMut() -> bool, mut needed: impl FnMut() -> bool, limit: Duration, grace: Duration, poll: Duration) -> bool {
    if !server() {
        return true;
    }
    let start = Instant::now();
    let mut seen = start;
    loop {
        if !needed() {
            return false;
        }
        if server() {
            seen = Instant::now();
        }
        if start.elapsed() >= limit || seen.elapsed() >= grace {
            return true;
        }
        std::thread::sleep(poll);
    }
}

/// Before a worker in the background class hands its queue on after an
/// upgrade: the server restarts for the same upgrade, so when it is gone just
/// now, give it a moment to come back. The next worker then finds it.
pub(crate) fn await_restarting_server(tasks_dir: &Path) {
    if !this_process_in_background() || !instance::had_server(tasks_dir) {
        return;
    }
    let start = Instant::now();
    while instance::running_server(tasks_dir).is_none() && start.elapsed() < SERVER_RESTART_GRACE {
        std::thread::sleep(POLL);
    }
}

/// Note in its lock file which process the worker is, for [`background_worker`].
pub(crate) fn record_worker(mut lock: &File) {
    let _ = lock.set_len(0).and_then(|()| lock.seek(SeekFrom::Start(0))).and_then(|_| write!(lock, "{}", std::process::id()));
}

/// A running queue worker in macOS's background class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackgroundWorker {
    pub pid: u32,
}

impl BackgroundWorker {
    /// What that means and what to do about it.
    pub fn reason(self) -> String {
        let pid = self.pid;
        format!(
            "the queue worker (pid {pid}) runs in macOS's background class, so its jobs, checks and pushes run several times slower; once no job runs, stop it with `kill {pid}` and start one at normal priority with `lotar agent queue resume` in a terminal"
        )
    }

    pub fn to_json(self) -> serde_json::Value {
        serde_json::json!({ "pid": self.pid, "reason": self.reason() })
    }
}

/// The worker that holds `lock_path`, when it runs in the background class. A
/// worker of an older lotar didn't note its pid, so it isn't found.
pub(crate) fn background_worker(lock_path: &PathBuf) -> Option<BackgroundWorker> {
    let pid = std::fs::read_to_string(lock_path).ok()?.trim().parse().ok()?;
    (in_background_class(pid) == Some(true)).then_some(BackgroundWorker { pid })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    const LONG: Duration = Duration::from_secs(600);

    #[test]
    fn without_a_server_the_worker_runs_the_queue_at_once() {
        assert!(leave_to_server(|| false, || panic!("no wait"), LONG, LONG, LONG));
    }

    #[test]
    fn the_servers_worker_ends_the_wait() {
        let mut looks = 0;
        let needed = || {
            looks += 1;
            looks < 4
        };
        assert!(!leave_to_server(|| true, needed, LONG, LONG, MS));
        assert_eq!(looks, 4);
    }

    #[test]
    fn a_server_that_starts_no_worker_leaves_the_queue_to_this_one() {
        assert!(leave_to_server(|| true, || true, 20 * MS, LONG, MS));
    }

    #[test]
    fn a_server_that_is_gone_for_good_leaves_the_queue_to_this_one() {
        let mut looks = 0;
        let server = || {
            looks += 1;
            looks < 3
        };
        assert!(leave_to_server(server, || true, LONG, 20 * MS, MS));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_the_class_of_a_process() {
        for (args, background) in [(&["-b"][..], true), (&["-c", "background"][..], true), (&["-c", "utility"][..], this_process_in_background())] {
            let mut child = std::process::Command::new("/usr/sbin/taskpolicy").args(args).args(["/bin/sleep", "30"]).spawn().unwrap();
            let start = Instant::now();
            // taskpolicy sets the class, then becomes the program.
            while in_background_class(child.id()) != Some(background) && start.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(10 * MS);
            }
            let class = in_background_class(child.id());
            child.kill().unwrap();
            child.wait().unwrap();
            assert_eq!(class, Some(background), "{args:?}");
        }
    }
}
