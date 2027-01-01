//! Long-lived `git` processes that answer one request line after another.

use super::*;
use std::io::Write;

/// A `git` process that answers each request on its input, so many requests
/// cost one spawn. A reader thread parses the responses, so a request can
/// give up after a timeout (DEV-466).
struct GitBatch<R> {
    child: std::process::Child,
    /// `None` once [`Drop`] closed it.
    stdin: Option<std::process::ChildStdin>,
    responses: std::sync::mpsc::Receiver<std::io::Result<R>>,
    timeout: std::time::Duration,
}

type Responses = std::io::BufReader<std::process::ChildStdout>;

impl<R: Send + 'static> GitBatch<R> {
    /// Runs `command`, whose responses `read` parses; each request waits at
    /// most `timeout`.
    fn spawn(command: &mut std::process::Command, timeout: std::time::Duration, read: fn(&mut Responses) -> std::io::Result<R>) -> std::io::Result<Self> {
        use std::process::Stdio;
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = crate::utils::git::spawn_in_process_group(command)?;
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
        let (sender, responses) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut stdout = std::io::BufReader::new(stdout);
            loop {
                let response = read(&mut stdout);
                let failed = response.is_err();
                if sender.send(response).is_err() || failed {
                    break;
                }
            }
        });
        Ok(Self { child, stdin: Some(stdin), responses, timeout })
    }

    /// The response to `request`. An `Err` means the process is unusable;
    /// `TimedOut` when it did not answer.
    fn ask(&mut self, request: &str) -> std::io::Result<R> {
        use std::sync::mpsc::RecvTimeoutError;
        let stdin = self.stdin.as_mut().ok_or_else(|| std::io::Error::other("git input closed"))?;
        stdin.write_all(request.as_bytes())?;
        stdin.flush()?;
        match self.responses.recv_timeout(self.timeout) {
            Ok(response) => response,
            Err(RecvTimeoutError::Timeout) => {
                crate::utils::git::kill_process_group(&mut self.child);
                Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("git did not finish within {}s", self.timeout.as_secs())))
            }
            Err(RecvTimeoutError::Disconnected) => Err(std::io::Error::other("git exited")),
        }
    }
}

/// A `git diff-tree --stdin` process that lists the files a commit renamed.
pub(super) struct RenameBatch(GitBatch<Vec<(String, String)>>);

impl RenameBatch {
    pub(super) fn spawn(repo_root: &Path) -> std::io::Result<Self> {
        let mut command = crate::utils::git::git_command(repo_root);
        let command = command.args(super::commits::RENAMES).arg("--stdin").command_mut();
        GitBatch::spawn(command, crate::utils::git::GIT_TIMEOUT, Self::read_response).map(Self)
    }

    /// The old and the new path of each file `commit`, a full hash, renamed.
    pub(super) fn read(&mut self, commit: &str) -> std::io::Result<Vec<(String, String)>> {
        // git sends a line that names no commit back as it is, and with it
        // all it has written before.
        self.0.ask(&format!("{commit}\nend\n"))
    }

    fn read_response(stdout: &mut Responses) -> std::io::Result<Vec<(String, String)>> {
        use std::io::BufRead;
        let mut response = Vec::new();
        while response != b"end\n" && !response.ends_with(b"\0end\n") {
            if stdout.read_until(b'\n', &mut response)? == 0 {
                return Err(std::io::Error::other("git diff-tree exited"));
            }
        }
        response.truncate(response.len() - b"end\n".len());
        Ok(GitHistory::parse_renames(&response))
    }
}

/// A long-lived `git cat-file --batch` process that reads files.
pub struct BlobBatch(GitBatch<Option<String>>);

impl BlobBatch {
    pub fn spawn(repo_root: &Path) -> std::io::Result<Self> {
        Self::spawn_within(crate::utils::git::git_command(repo_root).args(["cat-file", "--batch"]).command_mut(), crate::utils::git::GIT_TIMEOUT)
    }

    /// Runs `command` as the batch process; each read waits at most `timeout`.
    fn spawn_within(command: &mut std::process::Command, timeout: std::time::Duration) -> std::io::Result<Self> {
        GitBatch::spawn(command, timeout, Self::read_response).map(Self)
    }

    /// The blob at `rev:path`, `Ok(None)` when it does not exist there (a
    /// root commit's parent, a file added or deleted by the commit). An `Err`
    /// means the process is unusable; `TimedOut` when it did not answer.
    pub fn read(&mut self, rev: &str, path: &str) -> std::io::Result<Option<String>> {
        if GitHistory::ensure_safe_git_rev(rev).is_err() || path.contains('\n') {
            return Ok(None);
        }
        self.0.ask(&format!("{rev}:{path}\n"))
    }

    fn read_response(stdout: &mut Responses) -> std::io::Result<Option<String>> {
        use std::io::{BufRead, Read};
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

/// How long a dropped [`GitBatch`] waits for git to exit at the end of its
/// input before it is killed.
const BLOB_BATCH_EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

impl<R> Drop for GitBatch<R> {
    /// Closes git's input, so a healthy one exits on its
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

    fn git(root: &Path, args: &[&str], date: &str) {
        let mut command = Command::new("git");
        command.env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").env("GIT_COMMITTER_DATE", date).current_dir(root);
        let output = command.args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().expect("git");
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    }

    /// A repository of two commits with tickets DEV-10 to DEV-49: `add` creates
    /// them, `bulk` gives each a status change, but those ending in 9 only a
    /// new title without a history entry. `bulk_date` is the date of `bulk`.
    fn bulk_repo(bulk_date: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        let git = |args: &[&str], date: &str| git(dir.path(), args, date);
        let tickets = dir.path().join(".tasks/DEV");
        std::fs::create_dir_all(&tickets).expect("tickets");
        let entry = |at: &str, new: &str| format!("- at: {at}\n  changes:\n  - field: status\n    new: {new}\n");
        git(&["init", "-q"], bulk_date);
        for (message, date) in [("add", "2026-01-02T00:00:00Z"), ("bulk", bulk_date)] {
            for number in 10..50 {
                let mut text = format!("title: {message}\nstatus: Todo\ncreated: 2026-01-01T00:00:00Z\nhistory:\n{}", entry("2026-01-01T00:00:00Z", "Todo"));
                if message == "bulk" && number % 10 != 9 {
                    text.push_str(&entry("2026-01-01T12:00:00Z", "Done"));
                }
                std::fs::write(tickets.join(format!("{number}.yml")), text).expect("ticket");
            }
            git(&["add", "-A"], date);
            git(&["commit", "-qm", message], date);
        }
        dir
    }

    /// The feed of [`bulk_repo`] as `<message> <ID>`, and the tickets read from git for it, in order.
    fn feed_and_reads(root: &Path, limit: usize) -> (Vec<String>, Vec<String>) {
        let log = root.join("reads");
        let mut command = Command::new("sh");
        command.arg("-c").arg("tee reads | git cat-file --batch").env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").current_dir(root);
        let mut blobs = Some(BlobBatch::spawn_within(&mut command, Duration::from_secs(60)).expect("spawn"));
        let window = ["2025-01-01T00:00:00Z", "2027-01-01T00:00:00Z"].map(|at| time::parse_rfc3339(at).expect("time"));
        let feed = GitHistory::newest_tracked_activity(root, Path::new(".tasks"), window[0], window[1], None, limit, &mut blobs).expect("feed");
        drop(blobs);
        let mut reads: Vec<String> = Vec::new();
        for line in std::fs::read_to_string(&log).expect("reads").lines() {
            let name = line.rsplit('/').next().unwrap_or_default().trim_end_matches(".yml").to_string();
            if !reads.contains(&name) {
                reads.push(name);
            }
        }
        (feed.iter().map(|item| format!("{} {}", item.message, item.task_id)).collect(), reads)
    }

    /// A small limit reads only the tickets it needs of a large commit; one
    /// without new entries (DEV-49) does not count (DEV-2445).
    #[test]
    fn a_limit_inside_a_large_commit_stops_reading_its_tickets() {
        let repo = bulk_repo("2026-01-03T00:00:00Z");
        let (feed, reads) = feed_and_reads(repo.path(), 5);
        assert_eq!(feed, ["bulk DEV-48", "bulk DEV-47", "bulk DEV-46", "bulk DEV-45", "bulk DEV-44"]);
        assert_eq!(reads, ["49", "48", "47", "46", "45", "44"]);
    }

    /// Every limit answers the start of the whole feed, also when it falls
    /// inside a commit, and when `add` is dated after its child `bulk` and so
    /// comes first, also from behind a page of newer commits (DEV-2445).
    #[test]
    fn a_limit_answers_the_start_of_the_whole_feed() {
        let repo = bulk_repo("2026-01-03T00:00:00Z");
        let (all, _) = feed_and_reads(repo.path(), 1000);
        assert_eq!(all.len(), 36 + 40);
        for limit in [1, 9, 35, 36, 37, 60, 76] {
            assert_eq!(feed_and_reads(repo.path(), limit).0, all[..limit], "limit {limit}");
        }

        let older_child = "2026-01-01T18:00:00Z";
        let repo = bulk_repo(older_child);
        for number in 0..55 {
            std::fs::write(repo.path().join(".tasks/config.yml"), format!("# {number}\n")).expect("config");
            git(repo.path(), &["add", ".tasks"], older_child);
            git(repo.path(), &["commit", "-qm", "config"], older_child);
        }
        let (all, _) = feed_and_reads(repo.path(), 1000);
        assert_eq!(all[0], "add DEV-49");
        for limit in [5, 36, 37, 40, 60] {
            assert_eq!(feed_and_reads(repo.path(), limit).0, all[..limit], "limit {limit}, older child");
        }
    }
}
