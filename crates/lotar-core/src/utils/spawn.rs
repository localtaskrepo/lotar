//! The one place lotar starts processes (DEV-2319); clippy.toml refuses
//! `Command::spawn`, `output` and `status` elsewhere.
//!
//! macOS can't make a pipe that is close-on-exec from the start: std makes
//! the pipe, then marks it. A process another thread starts in between
//! inherits the pipe, and whoever reads it waits until that process ends too,
//! an hour for an agent job. So on macOS one child starts at a time.
//! Linux and Windows have no such gap and start without a lock.

use std::process::{Child, Command, ExitStatus, Output, Stdio};

/// [`Command::spawn`], safe beside starts on other threads.
pub fn spawn(command: &mut Command) -> std::io::Result<Child> {
    #[cfg(target_vendor = "apple")]
    let _turn = turn::take(&turn::STARTING, turn::LIMIT);
    #[expect(clippy::disallowed_methods, reason = "the one place that starts processes")]
    command.spawn()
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

#[cfg(target_vendor = "apple")]
mod turn {
    use std::sync::{Condvar, Mutex, PoisonError};
    use std::time::Duration;

    /// How long a start waits for another one. A start takes milliseconds,
    /// but can hang in a folder macOS holds behind a permission prompt; the
    /// others then go on without a turn instead of hanging too.
    pub(super) const LIMIT: Duration = Duration::from_secs(5);

    /// Whether a child is being started, and the wake-up for when it has.
    pub(super) struct Starting {
        busy: Mutex<bool>,
        done: Condvar,
    }

    pub(super) static STARTING: Starting = Starting::new();

    impl Starting {
        pub(super) const fn new() -> Self {
            Self { busy: Mutex::new(false), done: Condvar::new() }
        }
    }

    /// The right to start a child, given up when dropped.
    pub(super) struct Turn<'a>(&'a Starting);

    /// Waits for a turn; `None` when none came within `limit`.
    pub(super) fn take(starting: &Starting, limit: Duration) -> Option<Turn<'_>> {
        let busy = starting.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut busy, waited) = starting.done.wait_timeout_while(busy, limit, |busy| *busy).unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            return None;
        }
        *busy = true;
        Some(Turn(starting))
    }

    impl Drop for Turn<'_> {
        fn drop(&mut self) {
            *self.0.busy.lock().unwrap_or_else(PoisonError::into_inner) = false;
            self.0.done.notify_one();
        }
    }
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

    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_start_that_hangs_does_not_block_the_others() {
        use super::turn::{Starting, take};
        let starting = Starting::new();
        let hanging = take(&starting, Duration::ZERO).expect("a free turn");
        assert!(take(&starting, Duration::from_millis(10)).is_none(), "the wait ends without a turn");
        drop(hanging);
        assert!(take(&starting, Duration::ZERO).is_some(), "the turn is free again");
    }

    #[test]
    fn output_and_status_answer_like_the_commands_own() {
        let output = super::output(Command::new("sh").args(["-c", "cat; echo out; echo err >&2; exit 3"])).expect("output");
        assert_eq!((output.status.code(), &output.stdout[..], &output.stderr[..]), (Some(3), &b"out\n"[..], &b"err\n"[..]));
        assert_eq!(super::status(Command::new("sh").args(["-c", "exit 4"])).expect("status").code(), Some(4));
    }
}
