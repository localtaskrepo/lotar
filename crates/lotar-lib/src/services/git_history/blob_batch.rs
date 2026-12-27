//! A long-lived `git cat-file --batch` reader.

use super::*;

/// A long-lived `git cat-file --batch` process: each read is one request
/// line and one response, so reading many blobs costs one spawn. A reader
/// thread parses the responses, so a read can give up after a timeout
/// (DEV-466).
pub struct BlobBatch {
    child: std::process::Child,
    /// `None` once [`Drop`] closed it.
    stdin: Option<std::process::ChildStdin>,
    responses: std::sync::mpsc::Receiver<std::io::Result<Option<String>>>,
    timeout: std::time::Duration,
}

impl BlobBatch {
    pub fn spawn(repo_root: &Path) -> std::io::Result<Self> {
        Self::spawn_within(crate::utils::git::git_command(repo_root).args(["cat-file", "--batch"]).command_mut(), crate::utils::git::GIT_TIMEOUT)
    }

    /// Runs `command` as the batch process; each read waits at most `timeout`.
    fn spawn_within(command: &mut std::process::Command, timeout: std::time::Duration) -> std::io::Result<Self> {
        use std::process::Stdio;
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = crate::utils::git::spawn_in_process_group(command)?;
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
        let (sender, responses) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut stdout = std::io::BufReader::new(stdout);
            loop {
                let response = Self::read_response(&mut stdout);
                let failed = response.is_err();
                if sender.send(response).is_err() || failed {
                    break;
                }
            }
        });
        Ok(Self { child, stdin: Some(stdin), responses, timeout })
    }

    /// The blob at `rev:path`, `Ok(None)` when it does not exist there (a
    /// root commit's parent, a file added or deleted by the commit). An `Err`
    /// means the process is unusable; `TimedOut` when it did not answer.
    pub fn read(&mut self, rev: &str, path: &str) -> std::io::Result<Option<String>> {
        use std::io::Write;
        use std::sync::mpsc::RecvTimeoutError;
        if GitHistory::ensure_safe_git_rev(rev).is_err() || path.contains('\n') {
            return Ok(None);
        }
        let stdin = self.stdin.as_mut().ok_or_else(|| std::io::Error::other("git cat-file input closed"))?;
        writeln!(stdin, "{}:{}", rev, path)?;
        stdin.flush()?;
        match self.responses.recv_timeout(self.timeout) {
            Ok(response) => response,
            Err(RecvTimeoutError::Timeout) => {
                crate::utils::git::kill_process_group(&mut self.child);
                Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("git cat-file did not finish within {}s", self.timeout.as_secs())))
            }
            Err(RecvTimeoutError::Disconnected) => Err(std::io::Error::other("git cat-file exited")),
        }
    }

    fn read_response(stdout: &mut impl std::io::BufRead) -> std::io::Result<Option<String>> {
        let mut header = String::new();
        if stdout.read_line(&mut header)? == 0 {
            return Err(std::io::Error::other("git cat-file exited"));
        }
        let header = header.trim_end();
        // "<oid> <type> <size>", or "<spec> missing" / "<spec> ambiguous".
        let mut parts = header.rsplitn(3, ' ');
        let size = parts.next().unwrap_or_default();
        let kind = parts.next().unwrap_or_default();
        let Ok(size) = size.parse::<usize>() else {
            return Ok(None);
        };
        let mut body = vec![0u8; size + 1];
        stdout.read_exact(&mut body)?;
        body.truncate(size);
        if kind != "blob" {
            return Ok(None);
        }
        Ok(Some(crate::utils::yaml::without_bom(&String::from_utf8_lossy(&body)).to_string()))
    }
}

/// How long a dropped [`BlobBatch`] waits for git to exit at the end of its
/// input before it is killed.
const BLOB_BATCH_EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

impl Drop for BlobBatch {
    /// Closes git's input, so a healthy `git cat-file --batch` exits on its
    /// own; only one still running after [`BLOB_BATCH_EXIT_WAIT`] is killed.
    /// Killing walks the process table (DEV-808), which a normal end of the
    /// activity feed does not need (DEV-935).
    fn drop(&mut self) {
        drop(self.stdin.take());
        let deadline = std::time::Instant::now() + BLOB_BATCH_EXIT_WAIT;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(5)),
                _ => break,
            }
        }
        crate::utils::git::kill_process_group(&mut self.child);
    }
}

#[cfg(all(test, unix))]
mod blob_batch_tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    /// A `git cat-file --batch` that hangs after `git log` answered fails the
    /// activity feed at the timeout and leaves no process behind (DEV-466).
    #[test]
    fn hanging_cat_file_fails_the_activity_feed_at_the_timeout() {
        let dir = tempfile::tempdir().expect("temp dir");
        let pid_file = dir.path().join("pid");
        let mut command = Command::new("sh");
        command.arg("-c").arg(format!("sleep 600 & echo $! > {0}.tmp && mv {0}.tmp {0}; wait", pid_file.display()));
        let blobs = BlobBatch::spawn_within(&mut command, Duration::from_millis(300)).expect("spawn");
        // The timeout counts per read, so a slow start under load must not
        // race it: wait until the stub has written its child's pid (DEV-773).
        // From then on the stub never answers, so the 300 ms read timeout
        // fires at any load and no wall-clock budget is asserted (DEV-1087).
        let waiting = Instant::now();
        while !pid_file.exists() {
            assert!(waiting.elapsed() < Duration::from_secs(60), "the stub never wrote its pid file");
            std::thread::sleep(Duration::from_millis(10));
        }
        let commit = ParsedCommit {
            sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
            author: "a".to_string(),
            email: "a@example.com".to_string(),
            date: Timestamp::now(),
            message: "m".to_string(),
            files: vec![PathBuf::from(".tasks/DEV/1.yml")],
        };
        let error = GitHistory::add_tracked_activity(&mut Vec::new(), 50, dir.path(), Path::new(".tasks"), vec![commit], None, &mut Some(blobs))
            .expect_err("a hanging cat-file must fail the feed");
        assert!(error.contains("did not finish"), "{error}");
        let pid = std::fs::read_to_string(&pid_file).expect("pid file");
        assert!(stops_running(pid.trim()), "the hanging child {pid} is still running");
    }

    /// Whether `pid` is gone or a zombie: `kill -0` also finds a killed child
    /// its new parent has not reaped yet (DEV-654, DEV-1087). The minute is a
    /// ceiling for a loaded machine, not a budget.
    fn stops_running(pid: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let ps = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().expect("ps");
            if !ps.status.success() || String::from_utf8_lossy(&ps.stdout).trim_start().starts_with('Z') {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A healthy batch process ends on its own when the feed is done: its
    /// input is closed and it is not killed, so no process-table walk runs
    /// (DEV-935).
    #[test]
    fn dropped_batch_closes_input_instead_of_killing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let marker = dir.path().join("eof");
        let mut command = Command::new("sh");
        command.arg("-c").arg(format!("cat > /dev/null; echo done > {}", marker.display()));
        let blobs = BlobBatch::spawn_within(&mut command, Duration::from_millis(300)).expect("spawn");
        drop(blobs);
        assert!(marker.exists(), "the batch process was killed before it read the end of its input");
    }
}
