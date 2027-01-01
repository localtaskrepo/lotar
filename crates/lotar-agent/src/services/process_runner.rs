//! Running a command to its end (DEV-1193): it runs in a process group of
//! its own with empty stdin, the tail of its output is kept, a check the
//! caller passes can stop it, and stopping it stops everything it started.
//! The merge job's steps and automation's waited-for `run` commands use it.

use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Bounded byte buffer keeping the final `limit` bytes and counting what
/// was dropped from the front, so logged stderr can say how much was
/// skipped instead of growing without bound.
#[derive(Default)]
#[doc(hidden)]
pub struct BoundedTail {
    pub data: Vec<u8>,
    pub dropped: usize,
    limit: usize,
}

impl BoundedTail {
    pub fn new(limit: usize) -> Self {
        Self { data: Vec::new(), dropped: 0, limit }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if self.limit == 0 {
            self.dropped += bytes.len();
            return;
        }
        self.data.extend_from_slice(bytes);
        if self.data.len() > self.limit {
            let overflow = self.data.len() - self.limit;
            self.data.drain(..overflow);
            self.dropped += overflow;
        }
    }

    /// The kept bytes, after a note of how many were dropped before them.
    pub fn snapshot(&self) -> String {
        let mut text = self.text();
        if self.dropped > 0 && !self.data.is_empty() {
            text.insert_str(0, &format!("[+{} earlier stderr bytes]\n", self.dropped));
        }
        text
    }

    /// The kept bytes as text.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.data).into_owned()
    }
}

/// The program and arguments that run `script` through the shell: `sh -c`,
/// on Windows `cmd /C`.
pub(crate) fn shell_argv(script: &str) -> (String, Vec<String>) {
    if cfg!(windows) { ("cmd".to_string(), vec!["/C".to_string(), script.to_string()]) } else { ("sh".to_string(), vec!["-c".to_string(), script.to_string()]) }
}

/// `text` quoted for a POSIX shell.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// A command that runs `script` through the shell.
pub(crate) fn shell_command(script: &str) -> Command {
    let (program, args) = shell_argv(script);
    let mut cmd = Command::new(program);
    cmd.args(args);
    cmd
}

/// Why `program` could not start in `dir`. A missing folder, a program that
/// isn't on PATH and a script whose interpreter is missing fail alike, with
/// "No such file or directory" (DEV-730). `own_path` is the PATH the command's
/// own environment sets, which the program is looked up on instead of lotar's.
/// The answer says which PATH that was, not its folders: it reaches tickets
/// and events, which others read (DEV-2458).
pub(crate) fn start_failure(program: &str, dir: &Path, own_path: Option<&str>, err: &std::io::Error) -> String {
    if err.kind() != std::io::ErrorKind::NotFound {
        return err.to_string();
    }
    if !dir.is_dir() {
        return "the folder doesn't exist".to_string();
    }
    let is_path = program.contains(std::path::is_separator);
    let path = own_path.map_or_else(|| std::env::var_os("PATH").unwrap_or_default(), OsString::from);
    let exists = if is_path { dir.join(program).is_file() } else { std::env::split_paths(&path).any(|folder| dir.join(folder).join(program).is_file()) };
    if exists {
        return format!("`{program}` exists, but the interpreter it needs doesn't");
    }
    if is_path {
        return format!("`{program}` doesn't exist");
    }
    let whose = if own_path.is_some() { "the command's" } else { "this lotar's" };
    format!("`{program}` is not on {whose} PATH")
}

/// What stops the processes a command left running after it exited, given
/// its process group and when it exited.
pub(crate) type Sweep = fn(u32, Instant);

/// A command to run to its end; see the module's documentation.
pub(crate) struct ProcessRunner {
    cmd: Command,
    tail: usize,
    merged: bool,
    copy: Option<Arc<File>>,
    poll: Duration,
    grace: Duration,
    drain_wait: Duration,
    leftovers: Option<(Duration, Sweep)>,
}

/// How a command ended: it exited, or the caller's check stopped it.
pub(crate) enum Ended<T> {
    Exited(ExitStatus),
    Stopped(T),
}

/// A command that ended, with the tails of its stdout and stderr (with
/// [`ProcessRunner::merged_output`], both are in `stdout`).
pub(crate) struct Finished<T> {
    pub ended: Ended<T>,
    pub stdout: BoundedTail,
    pub stderr: BoundedTail,
}

impl ProcessRunner {
    /// Runs `cmd`, keeping 16 KiB of each output and looking every 100 ms.
    pub(crate) fn new(cmd: Command) -> Self {
        Self {
            cmd,
            tail: 16 * 1024,
            merged: false,
            copy: None,
            poll: Duration::from_millis(100),
            grace: Duration::ZERO,
            drain_wait: Duration::from_millis(500),
            leftovers: None,
        }
    }

    /// Keep the last `bytes` of each output.
    pub(crate) fn tail(mut self, bytes: usize) -> Self {
        self.tail = bytes;
        self
    }

    /// Keep stdout and stderr in one tail, in the order they came.
    pub(crate) fn merged_output(mut self) -> Self {
        self.merged = true;
        self
    }

    /// Write all output to `file` too, as it comes (DEV-1872).
    pub(crate) fn copy_to(mut self, file: File) -> Self {
        self.copy = Some(Arc::new(file));
        self
    }

    /// How often the command and the caller's check are looked at.
    pub(crate) fn poll(mut self, every: Duration) -> Self {
        self.poll = every;
        self
    }

    /// How long a stopped command gets after SIGTERM before what is left is
    /// killed; zero kills it at once.
    pub(crate) fn grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// How long the output is waited for once the command ended: a process
    /// it left running may hold its pipes open.
    pub(crate) fn drain_wait(mut self, wait: Duration) -> Self {
        self.drain_wait = wait;
        self
    }

    /// Once the command exited, `sweep` stops what it left running in its
    /// process group (DEV-1226). Without process groups (Windows), its
    /// process tree is stopped when its output isn't done within `limit`.
    pub(crate) fn sweep_leftovers(mut self, limit: Duration, sweep: Sweep) -> Self {
        self.leftovers = Some((limit, sweep));
        self
    }

    /// Starts the command in a process group of its own.
    pub(crate) fn spawn(mut self) -> std::io::Result<Running> {
        self.cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = crate::utils::git::spawn_in_process_group(&mut self.cmd)?;
        let stdout = Arc::new(Mutex::new(BoundedTail::new(self.tail)));
        let stderr = if self.merged { Arc::clone(&stdout) } else { Arc::new(Mutex::new(BoundedTail::new(self.tail))) };
        let drains = vec![drain(child.stdout.take(), Arc::clone(&stdout), self.copy.clone()), drain(child.stderr.take(), Arc::clone(&stderr), self.copy)];
        Ok(Running {
            child,
            stdout,
            stderr,
            merged: self.merged,
            drains,
            poll: self.poll,
            grace: self.grace,
            drain_wait: self.drain_wait,
            leftovers: self.leftovers,
        })
    }
}

/// A started [`ProcessRunner`].
pub(crate) struct Running {
    child: Child,
    stdout: Arc<Mutex<BoundedTail>>,
    stderr: Arc<Mutex<BoundedTail>>,
    merged: bool,
    drains: Vec<JoinHandle<()>>,
    poll: Duration,
    grace: Duration,
    drain_wait: Duration,
    leftovers: Option<(Duration, Sweep)>,
}

impl Running {
    /// The command's process id, which is its process group's too.
    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Waits for the command to end. `stop` is asked each poll with the
    /// command's pid; when it answers, the command and everything it
    /// started are stopped and the answer is the command's end.
    pub(crate) fn wait<T>(mut self, mut stop: impl FnMut(u32) -> Option<T>) -> std::io::Result<Finished<T>> {
        let pid = self.child.id();
        let ended = loop {
            if let Some(status) = self.child.try_wait()? {
                break Ended::Exited(status);
            }
            if let Some(reason) = stop(pid) {
                crate::utils::git::stop_process_tree(&mut self.child, self.grace);
                break Ended::Stopped(reason);
            }
            std::thread::sleep(self.poll);
        };
        if let (Ended::Exited(_), Some((limit, sweep))) = (&ended, self.leftovers) {
            let exited = Instant::now();
            #[cfg(unix)]
            {
                let _ = limit;
                sweep(pid, exited);
            }
            #[cfg(not(unix))]
            {
                let _ = sweep;
                if !self.drained_by(exited + limit) {
                    crate::utils::git::stop_process_tree(&mut self.child, self.grace);
                }
            }
        }
        // Output the leftovers wrote before they stopped.
        self.drained_by(Instant::now() + self.drain_wait);
        let take = |tail: &Arc<Mutex<BoundedTail>>| std::mem::take(&mut *tail.lock().unwrap_or_else(|err| err.into_inner()));
        let stdout = take(&self.stdout);
        let stderr = if self.merged { BoundedTail::default() } else { take(&self.stderr) };
        Ok(Finished { ended, stdout, stderr })
    }

    /// Whether both outputs reached their end by `deadline`.
    fn drained_by(&self, deadline: Instant) -> bool {
        loop {
            if self.drains.iter().all(JoinHandle::is_finished) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Reads `pipe` into `tail`, and into `copy` when given, on a thread of its own until its end.
fn drain(pipe: Option<impl Read + Send + 'static>, tail: Arc<Mutex<BoundedTail>>, copy: Option<Arc<File>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let Some(mut pipe) = pipe else { return };
        let mut buf = [0u8; 4096];
        while let Ok(n) = pipe.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut tail = tail.lock().unwrap_or_else(|err| err.into_inner());
            tail.push(&buf[..n]);
            // Under the tail's lock, so merged output has one order in both.
            // A full disk must not stop the command.
            if let Some(mut copy) = copy.as_deref() {
                let _ = copy.write_all(&buf[..n]);
            }
        }
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// DEV-730: a command that can't start says whether its program, its
    /// folder or its interpreter is missing; all fail with the same OS error.
    #[test]
    fn start_failure_names_what_is_missing() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let failure = |program: &str, cwd: &Path, own_path: Option<&str>| {
            let mut command = Command::new(program);
            command.current_dir(cwd).envs(own_path.map(|path| ("PATH", path)));
            start_failure(program, cwd, own_path, &command.output().unwrap_err())
        };

        assert_eq!(failure("lotar-no-such-program", dir, None), "`lotar-no-such-program` is not on this lotar's PATH");
        assert_eq!(failure("lotar-no-such-program", dir, Some("/nope")), "`lotar-no-such-program` is not on the command's PATH");
        assert_eq!(failure("sh", &dir.join("gone"), None), "the folder doesn't exist");
        assert_eq!(failure("./no-such-script", dir, None), "`./no-such-script` doesn't exist");

        let script = dir.join("script");
        std::fs::write(&script, "#!/nope/interpreter\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(failure("./script", dir, None), "`./script` exists, but the interpreter it needs doesn't");
        assert_eq!(failure("script", dir, dir.to_str()), "`script` exists, but the interpreter it needs doesn't");
    }

    #[test]
    fn keeps_the_output_tail_and_the_exit_status() {
        let finished = ProcessRunner::new(shell_command("printf 'abcdef'; printf 'err' >&2; exit 3")).tail(4).spawn().unwrap().wait(|_| None::<()>).unwrap();
        assert!(matches!(finished.ended, Ended::Exited(status) if status.code() == Some(3)));
        assert_eq!(finished.stdout.text(), "cdef");
        assert_eq!(finished.stdout.dropped, 2);
        assert_eq!(finished.stderr.text(), "err");
    }

    #[test]
    fn merged_output_keeps_both_streams_in_one_tail() {
        let finished = ProcessRunner::new(shell_command("echo out; sleep 0.1; echo err >&2")).merged_output().spawn().unwrap().wait(|_| None::<()>).unwrap();
        assert_eq!(finished.stdout.text(), "out\nerr\n");
        assert!(finished.stderr.data.is_empty());
    }

    #[test]
    fn a_stop_ends_the_command_and_its_children() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let script = format!("sleep 60 & echo $! > '{}'; wait", pid_file.display());
        let started = Instant::now();
        let finished = ProcessRunner::new(shell_command(&script))
            .poll(Duration::from_millis(20))
            .spawn()
            .unwrap()
            .wait(|_| (pid_file.exists() && started.elapsed() > Duration::from_millis(200)).then_some("stopped"))
            .unwrap();
        assert!(matches!(finished.ended, Ended::Stopped("stopped")));
        assert!(crate::services::agent_active_jobs::stops_running(&std::fs::read_to_string(&pid_file).unwrap()), "the command's child was stopped too");
    }
}
