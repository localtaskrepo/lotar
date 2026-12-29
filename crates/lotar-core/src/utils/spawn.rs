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

use std::process::{Child, Command, ExitStatus, Output, Stdio};

/// [`Command::spawn`], safe beside starts on other threads.
pub fn spawn(command: &mut Command) -> std::io::Result<Child> {
    #[cfg(target_vendor = "apple")]
    let _turn = harnessmux::spawn::turn();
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

    #[test]
    fn output_and_status_answer_like_the_commands_own() {
        let output = super::output(Command::new("sh").args(["-c", "cat; echo out; echo err >&2; exit 3"])).expect("output");
        assert_eq!((output.status.code(), &output.stdout[..], &output.stderr[..]), (Some(3), &b"out\n"[..], &b"err\n"[..]));
        assert_eq!(super::status(Command::new("sh").args(["-c", "exit 4"])).expect("status").code(), Some(4));
    }
}
