//! The one place lotar starts processes (DEV-2319); clippy.toml refuses
//! `Command::spawn`, `output` and `status` elsewhere.
//!
//! macOS can't make a pipe that is close-on-exec from the start: std makes
//! the pipe, then marks it. A process another thread starts in between
//! inherits the pipe, and whoever reads it waits until that process ends too,
//! an hour for an agent job. So on macOS one child starts at a time, under the
//! lock harnessmux starts the agents with (DEV-2324): a start that hangs holds
//! the others up for 5 seconds at most, then they go on without the lock.
//! Linux and Windows have no such gap and start without a lock.
//!
//! At the user's process limit the system refuses a start with `EAGAIN`
//! ("Resource temporarily unavailable", os error 35 on macOS). A thread that
//! holds a [`StartPatience`] waits for a free process instead (DEV-2486), but
//! never while it also holds a [`NoStartPatience`], as the locks others need do.

use std::cell::{Cell, RefCell};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long a refused start waits before it is tried again.
const START_RETRY: Duration = if cfg!(test) { Duration::from_millis(10) } else { Duration::from_secs(1) };

/// How long a job waits for a free process when the user's process limit is
/// reached: its worktree setup, its agent's start, its merge steps and its end
/// rules' commands failed within milliseconds, and each such job used up a
/// step of a retry chain (DEV-2486, DEV-2494).
pub const PROCESS_WAIT: Duration = Duration::from_secs(10 * 60);

#[derive(Clone)]
struct Patience {
    limit: Duration,
    /// Asked before and after each wait: `true` gives up at once.
    stop: Option<Rc<dyn Fn() -> bool>>,
    /// The waits go on whatever `stop` answers ([`StartPatience::despite_stop`]).
    despite: bool,
    /// `stop` cut a wait short: nothing starts any more, as the caller may
    /// take the refused start for an answer and go on.
    stopped: bool,
    /// When the first of the starts refused since the last successful one was
    /// refused: calls in a row share one `limit`.
    refused_since: Option<Instant>,
    /// The same for the starts refused under a [`StartPatience::despite_stop`]
    /// after the stop: the next such guard goes on from here (DEV-2500).
    refused_since_stop: Option<Instant>,
}

thread_local! {
    static PATIENCE: RefCell<Option<Patience>> = const { RefCell::new(None) };
    /// How many [`NoStartPatience`] this thread holds.
    static NO_PATIENCE: Cell<usize> = const { Cell::new(0) };
}

/// While it lives, a process this thread can't start for want of a free
/// process slot is tried again for up to the limit. Other threads fail at
/// once, so a web request never hangs on it.
#[must_use]
pub struct StartPatience {
    outer: Option<Patience>,
    /// Belongs to the thread that made it.
    _thread: std::marker::PhantomData<*const ()>,
}

impl StartPatience {
    pub fn up_to(limit: Duration) -> Self {
        Self::set(Some(Patience { limit, stop: None, despite: false, stopped: false, refused_since: None, refused_since_stop: None }))
    }

    /// [`Self::up_to`], but a start gives up within a second once `stop`
    /// answers `true`, and every later one is refused without a try, so that
    /// no step runs on what a refused one left out. What must still run after
    /// a stop holds [`Self::despite_stop`] or a [`NoStartPatience`]. `stop`
    /// runs between two tries, outside any lock of this module.
    pub fn up_to_unless(limit: Duration, stop: impl Fn() -> bool + 'static) -> Self {
        Self::set(Some(Patience { limit, stop: Some(Rc::new(stop)), despite: false, stopped: false, refused_since: None, refused_since_stop: None }))
    }

    /// The patience this thread has, if any, whatever its `stop` answers: for
    /// what a stopped job still has to do. It has its whole limit again, but
    /// such guards in a row share the one that began with the stop.
    /// [`stopped`] still tells, so a cleanup in between is tried once.
    pub fn despite_stop() -> Self {
        let patience = PATIENCE.with_borrow(Clone::clone);
        Self::set(patience.map(|patience| Patience { despite: true, refused_since: patience.refused_since_stop, ..patience }))
    }

    fn set(patience: Option<Patience>) -> Self {
        Self { outer: PATIENCE.replace(patience), _thread: std::marker::PhantomData }
    }
}

impl Drop for StartPatience {
    fn drop(&mut self) {
        let ended = PATIENCE.replace(self.outer.take());
        if let Some(ended) = ended.filter(|patience| patience.despite) {
            PATIENCE.with_borrow_mut(|outer| {
                if let Some(outer) = outer {
                    outer.refused_since_stop = ended.refused_since_stop;
                }
            });
        }
    }
}

/// Whether this thread's [`StartPatience`] is stopped: its waits end at once,
/// but for those under a [`StartPatience::despite_stop`].
pub fn stopped() -> bool {
    PATIENCE.with_borrow(Clone::clone).is_some_and(|patience| patience.stopped || patience.stop.is_some_and(|stop| stop()))
}

/// While one lives, each start on this thread is tried once and a refused one
/// fails at once, whatever its [`StartPatience`]. Part of the guard of a lock
/// that web requests or other jobs wait for, and held by the cleanups of a
/// stopped job. A count, as such guards drop in any order.
#[must_use]
pub struct NoStartPatience {
    /// Belongs to the thread that made it.
    _thread: std::marker::PhantomData<*const ()>,
}

impl NoStartPatience {
    #[expect(clippy::new_without_default, reason = "a guard is taken on purpose, never as a default")]
    pub fn new() -> Self {
        NO_PATIENCE.set(NO_PATIENCE.get() + 1);
        Self { _thread: std::marker::PhantomData }
    }
}

impl Drop for NoStartPatience {
    fn drop(&mut self) {
        NO_PATIENCE.set(NO_PATIENCE.get() - 1);
    }
}

/// Runs `start` again while the system has no process to spare and this
/// thread's [`StartPatience`] lasts. For a process another library starts,
/// or a check before each try; others go through [`spawn`].
pub fn start_patiently<T>(program: &std::ffi::OsStr, mut start: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    if NO_PATIENCE.get() == 0 && PATIENCE.with_borrow(|patience| patience.as_ref().is_some_and(|patience| patience.stopped && !patience.despite)) {
        return Err(std::io::ErrorKind::WouldBlock.into());
    }
    loop {
        let result = start();
        // `WouldBlock` is `EAGAIN`: no process was started.
        if !result.as_ref().is_err_and(|err| err.kind() == std::io::ErrorKind::WouldBlock) {
            PATIENCE.with_borrow_mut(|patience| {
                if let Some(patience) = patience {
                    patience.refused_since = None;
                    patience.refused_since_stop = None;
                }
            });
            return result;
        }
        let Some(patience) = PATIENCE.with_borrow(Clone::clone).filter(|_| NO_PATIENCE.get() == 0) else { return result };
        let since = patience.refused_since.unwrap_or_else(|| {
            eprintln!(
                "[lotar][warn] No free process to start {}: the user's process limit is reached{}; trying again for up to {}s",
                program.to_string_lossy(),
                super::process_limit::in_use().map(|programs| format!(" ({programs})")).unwrap_or_default(),
                patience.limit.as_secs()
            );
            Instant::now()
        });
        let refused_since_stop = patience
            .refused_since_stop
            .or_else(|| (patience.despite && self::stopped()).then(|| if patience.refused_since.is_none() { since } else { Instant::now() }));
        PATIENCE.set(Some(Patience { refused_since: Some(since), refused_since_stop, ..patience.clone() }));
        let stopped = || {
            let stopped = !patience.despite && patience.stop.as_ref().is_some_and(|stop| stop());
            if stopped {
                PATIENCE.set(Some(Patience { stopped, ..patience.clone() }));
            }
            stopped
        };
        if since.elapsed() >= patience.limit || stopped() {
            return result;
        }
        std::thread::sleep(START_RETRY);
        // Asked again, so nothing starts for a job cancelled meanwhile.
        if stopped() {
            return result;
        }
    }
}

/// [`Command::spawn`], safe beside starts on other threads.
pub fn spawn(command: &mut Command) -> std::io::Result<Child> {
    let program = command.get_program().to_os_string();
    start_patiently(&program, || {
        // Taken for each try, so a wait doesn't hold up the other threads.
        #[cfg(target_vendor = "apple")]
        let _turn = harnessmux::spawn::turn();
        #[expect(clippy::disallowed_methods, reason = "the one place that starts processes")]
        command.spawn()
    })
}

/// [`Command::output`] through [`spawn`]. Stdin is empty; stdout and stderr
/// are captured, whatever `command` set for them.
pub fn output(command: &mut Command) -> std::io::Result<Output> {
    spawn(command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()))?.wait_with_output()
}

/// [`Command::status`] through [`spawn`].
pub fn status(command: &mut Command) -> std::io::Result<ExitStatus> {
    spawn(command)?.wait()
}

#[cfg(all(test, unix))]
mod tests {
    use super::spawn;
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::mpsc::channel;
    use std::time::Duration;

    const SHORT_THREADS: usize = 6;
    const SHORT_CHILDREN: usize = 100;

    #[test]
    fn a_long_child_does_not_hold_a_short_childs_output_open() {
        let (stop, stopped) = channel::<()>();
        let long = std::thread::spawn(move || {
            let mut children = Vec::new();
            while children.len() < 300 && stopped.try_recv().is_err() {
                let mut sleep = Command::new("sleep");
                children.push(spawn(sleep.arg("60").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())).expect("sleep"));
            }
            children
        });
        let (sender, ended) = channel();
        // Several threads, so that nearly each long child starts while a pipe is being made.
        for _ in 0..SHORT_THREADS {
            let sender = sender.clone();
            std::thread::spawn(move || {
                for _ in 0..SHORT_CHILDREN {
                    let mut child = spawn(Command::new("true").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())).expect("true");
                    let mut output = Vec::new();
                    child.stdout.take().expect("stdout").read_to_end(&mut output).expect("read stdout");
                    child.stderr.take().expect("stderr").read_to_end(&mut output).expect("read stderr");
                    child.wait().expect("wait");
                    let _ = sender.send(());
                }
            });
        }
        drop(sender);
        // The channel closes after the last short child; a gap of 10 s before that is a held pipe.
        let mut finished = 0;
        while ended.recv_timeout(Duration::from_secs(10)).is_ok() {
            finished += 1;
        }
        drop(stop);
        for mut child in long.join().expect("long children") {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert_eq!(finished, SHORT_THREADS * SHORT_CHILDREN, "a short child's output stayed open after it ended");
    }

    /// Starts `true` on another thread; the channel tells when it has started.
    #[cfg(target_vendor = "apple")]
    fn start_on_another_thread() -> std::sync::mpsc::Receiver<()> {
        let (sender, started) = channel();
        std::thread::spawn(move || {
            let mut child = spawn(&mut Command::new("true")).expect("true");
            let _ = sender.send(());
            let _ = child.wait();
        });
        started
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_start_waits_for_harnessmuxs_turn() {
        let turn = harnessmux::spawn::turn();
        let started = start_on_another_thread();
        assert!(started.recv_timeout(Duration::from_millis(500)).is_err(), "the child started during harnessmux's turn");
        drop(turn);
        started.recv_timeout(Duration::from_secs(4)).expect("the child starts once the turn is free");
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_start_that_hangs_does_not_block_the_others() {
        let _hanging = harnessmux::spawn::turn();
        start_on_another_thread().recv_timeout(Duration::from_secs(30)).expect("the child starts without the turn");
    }

    /// A start the system refuses `refusals` times, and how often it was tried.
    fn refused_start(refusals: u32) -> (std::io::Result<()>, u32) {
        let mut tries = 0;
        let result = super::start_patiently("git".as_ref(), || {
            tries += 1;
            if tries <= refusals { Err(std::io::Error::from_raw_os_error(libc::EAGAIN)) } else { Ok(()) }
        });
        (result, tries)
    }

    /// DEV-2486: jobs failed in their worktree setup while the user's process
    /// limit was reached.
    #[test]
    fn a_patient_thread_waits_for_a_free_process() {
        let (result, tries) = refused_start(1);
        assert_eq!((result.unwrap_err().raw_os_error(), tries), (Some(libc::EAGAIN), 1), "without patience it fails at once");
        let patience = super::StartPatience::up_to(Duration::from_secs(60));
        let (result, tries) = refused_start(3);
        assert!(result.is_ok());
        assert_eq!(tries, 4);
        drop(patience);
        assert_eq!(refused_start(1).1, 1, "the patience ended with its guard");
    }

    #[test]
    fn a_thread_that_holds_a_shared_lock_does_not_wait() {
        let _patience = super::StartPatience::up_to(Duration::from_secs(60));
        let (first, second) = (super::NoStartPatience::new(), super::NoStartPatience::new());
        assert_eq!(refused_start(1).1, 1);
        drop(first);
        assert_eq!(refused_start(1).1, 1, "the second lock is still held");
        drop(second);
        assert_eq!(refused_start(1).1, 2, "it waits again once both are free");
    }

    #[test]
    fn refused_starts_in_a_row_share_one_limit() {
        let _patience = super::StartPatience::up_to(Duration::from_millis(50));
        let (result, tries) = refused_start(u32::MAX);
        assert!(result.is_err() && tries > 1, "{tries}");
        assert_eq!(refused_start(u32::MAX).1, 1, "the limit is used up");
        assert!(refused_start(0).0.is_ok());
        assert!(refused_start(u32::MAX).1 > 1, "a start that worked renews it");
    }

    /// DEV-2493: a cancelled job waited on for up to 10 minutes.
    #[test]
    fn a_stopped_thread_gives_up_but_waits_again_despite_the_stop() {
        let stopped = std::rc::Rc::new(std::cell::Cell::new(false));
        let asked = stopped.clone();
        let _patience = super::StartPatience::up_to_unless(Duration::from_secs(60), move || asked.get());
        assert_eq!(refused_start(3).1, 4, "it waits until it is stopped");
        stopped.set(true);
        let (result, tries) = refused_start(u32::MAX);
        assert_eq!((result.unwrap_err().raw_os_error(), tries), (Some(libc::EAGAIN), 1));
        {
            let _end = super::StartPatience::despite_stop();
            assert_eq!(refused_start(3).1, 4);
        }
        assert!(refused_start(1).0.is_err(), "the stop counts again");
    }

    /// DEV-2493: a command ran though its job was cancelled during the wait,
    /// when a process was free again by the next try.
    #[test]
    fn a_stop_between_two_tries_starts_nothing() {
        // `false` when asked before the wait, `true` after it.
        let asked = std::cell::Cell::new(0);
        let _patience = super::StartPatience::up_to_unless(Duration::from_secs(60), move || asked.replace(asked.get() + 1) > 0);
        let (result, tries) = refused_start(1);
        assert_eq!((result.unwrap_err().raw_os_error(), tries), (Some(libc::EAGAIN), 1));
    }

    /// DEV-2493: a cancelled merge took its refused look at main's commit for
    /// an answer, and the fast-forward after it ran: a process was free again.
    #[test]
    fn nothing_starts_after_a_wait_the_stop_ended() {
        let stopped = std::rc::Rc::new(std::cell::Cell::new(false));
        let asked = stopped.clone();
        let _patience = super::StartPatience::up_to_unless(Duration::from_secs(60), move || asked.get());
        stopped.set(true);
        assert!(refused_start(0).0.is_ok(), "no wait was cut short yet");
        assert_eq!(refused_start(1).1, 1);
        let (result, tries) = refused_start(0);
        assert_eq!((result.unwrap_err().kind(), tries), (std::io::ErrorKind::WouldBlock, 0));
        {
            let _cleanup = super::NoStartPatience::new();
            assert_eq!(refused_start(u32::MAX).1, 1, "a cleanup tries once");
            assert!(refused_start(0).0.is_ok());
        }
        {
            let _end = super::StartPatience::despite_stop();
            assert_eq!(refused_start(3).1, 4);
        }
        assert_eq!(refused_start(0).1, 0, "the stop counts again");
    }

    /// DEV-2493 review: a stopped job's cleanup under `despite_stop` didn't
    /// see the stop and waited, as closing a host's bridge did.
    #[test]
    fn a_stop_is_still_seen_under_despite_stop() {
        let _patience = super::StartPatience::up_to_unless(Duration::from_secs(60), || true);
        assert_eq!(refused_start(1).1, 1, "a wait was cut short");
        let _end = super::StartPatience::despite_stop();
        assert!(super::stopped());
        assert_eq!(refused_start(3).1, 4, "its starts still wait");
        let _cleanup = super::stopped().then(super::NoStartPatience::new);
        assert_eq!(refused_start(u32::MAX).1, 1, "a cleanup tries once");
    }

    /// DEV-2500: a cancelled job on another host waited its limit to bring its
    /// commits back, then once more for its end rules.
    #[test]
    fn waits_despite_a_stop_in_a_row_share_one_limit() {
        let _patience = super::StartPatience::up_to_unless(Duration::from_millis(50), || true);
        let despite = |refused| {
            let _end = super::StartPatience::despite_stop();
            refused_start(refused).1
        };
        assert!(despite(u32::MAX) > 1, "the first waits");
        assert_eq!(despite(u32::MAX), 1, "the limit is used up");
        {
            let _cleanup = super::NoStartPatience::new();
            assert!(refused_start(0).0.is_ok());
        }
        assert!(despite(u32::MAX) > 1, "a start that worked renews it");
    }

    /// DEV-2500: what a job waited before its cancel doesn't count.
    #[test]
    fn a_wait_before_the_stop_leaves_the_limit_for_after_it() {
        let stopped = std::rc::Rc::new(std::cell::Cell::new(false));
        let asked = stopped.clone();
        let _patience = super::StartPatience::up_to_unless(Duration::from_millis(50), move || asked.get());
        let despite = || {
            let _end = super::StartPatience::despite_stop();
            refused_start(u32::MAX).1
        };
        assert!(despite() > 1);
        stopped.set(true);
        assert!(despite() > 1, "the first after the stop has the whole limit");
        assert_eq!(despite(), 1);
    }

    #[test]
    fn a_thread_without_patience_gets_none_despite_a_stop() {
        let _end = super::StartPatience::despite_stop();
        assert_eq!(refused_start(1).1, 1);
    }

    #[test]
    fn a_missing_program_is_not_tried_again() {
        let _patience = super::StartPatience::up_to(Duration::from_secs(60));
        let started = std::time::Instant::now();
        assert_eq!(spawn(&mut Command::new("lotar-no-such-program")).unwrap_err().kind(), std::io::ErrorKind::NotFound);
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn output_and_status_answer_like_the_commands_own() {
        let output = super::output(Command::new("sh").args(["-c", "cat; echo out; echo err >&2; exit 3"])).expect("output");
        assert_eq!((output.status.code(), &output.stdout[..], &output.stderr[..]), (Some(3), &b"out\n"[..], &b"err\n"[..]));
        assert_eq!(super::status(Command::new("sh").args(["-c", "exit 4"])).expect("status").code(), Some(4));
    }
}
