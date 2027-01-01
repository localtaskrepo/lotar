//! DEV-2523: `lotar serve --exit-on-upgrade` lets a merge whose check runs
//! finish before it exits, instead of throwing the check's result away.
#![cfg(unix)]

use crate::common::TestFixtures;
use crate::common::cli::queue_lotar;
use crate::common::git::git;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(60);

/// `lotar serve`, killed on drop.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Install lotar as `version` and point `link` at it, as `brew upgrade` does.
fn install(root: &Path, version: &str) -> PathBuf {
    let binary = root.join(version);
    std::fs::copy(crate::common::lotar_bin(), &binary).unwrap();
    let link = root.join("lotar");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(binary, &link).unwrap();
    link
}

/// A repository with a remote and the branch `agent/MRG-1` to merge; its one
/// check notes each start in `<outside>/starts` and ends once `<outside>/release` exists.
fn repository(fixtures: &TestFixtures, outside: &Path) -> String {
    let root = fixtures.get_temp_path();
    git(root, &["init", "-q"]);
    for (key, value) in [("user.name", "Agent Tests"), ("user.email", "agent-tests@example.com"), ("commit.gpgsign", "false")] {
        git(root, &["config", key, value]);
    }
    std::fs::write(root.join("README.md"), "test repo\n").unwrap();
    git(root, &["add", "README.md"]);
    git(root, &["commit", "-qm", "Initial commit"]);
    let main = git(root, &["symbolic-ref", "--short", "HEAD"]);
    let remote = outside.join("origin.git");
    git(outside, &["init", "-q", "--bare", &remote.to_string_lossy()]);
    git(root, &["remote", "add", "origin", &remote.to_string_lossy()]);
    git(root, &["push", "-q", "-u", "origin", &main]);
    let fix = outside.join("fix");
    git(root, &["worktree", "add", "-q", "-b", "agent/MRG-1", &fix.to_string_lossy()]);
    std::fs::write(fix.join("feature.txt"), "feature\n").unwrap();
    git(&fix, &["add", "feature.txt"]);
    git(&fix, &["commit", "-qm", "MRG-1 Merge me"]);

    let check = format!(
        "echo run >> \"{out}/starts\"; while [ ! -f \"{out}/release\" ] && {}; do sleep 0.05; done",
        crate::common::while_this_test_runs(),
        out = outside.display()
    );
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: MRG\nissue:\n  states: [Todo, Merging, Done]\n  priorities: [Low]\n  types: [Feature]\nagent:\n  worktree:\n    enabled: true\n    dir: '{}'\n  merge:\n    push: true\n    checks: ['{check}']\nagents:\n  merge:\n    runner: command\n    command: 'true'\n",
            outside.join("worktrees").display()
        ),
    )
    .unwrap();
    main
}

fn post_merge_job(address: &str) {
    let body = r#"{"ticket_id":"MRG-1","prompt":"Merge the ticket","agent":"merge"}"#;
    let mut stream = TcpStream::connect(address).unwrap();
    write!(
        stream,
        "POST /api/jobs HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 20"), "{response}");
}

fn lines_of(stream: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    rx
}

#[test]
fn a_merge_check_that_runs_at_an_upgrade_counts_and_runs_once() {
    crate::common::require_git();
    let fixtures = TestFixtures::new();
    let outside = tempfile::tempdir().unwrap();
    let out = outside.path();
    let root = fixtures.get_temp_path();
    let main = repository(&fixtures, out);
    let link = install(out, "0.1.0");
    let _check_lock = crate::common::check_lock::test_lock();

    let template = queue_lotar(root, out.join("queue"));
    let lotar = || {
        let mut cmd = std::process::Command::new(&link);
        cmd.current_dir(root);
        for (key, value) in template.get_envs() {
            match value {
                Some(value) => cmd.env(key, value),
                None => cmd.env_remove(key),
            };
        }
        for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_TEST_SILENT", "LOTAR_CHECK_LOCK_MAX"] {
            cmd.env_remove(var);
        }
        cmd.env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1").env("LOTAR_BINARY_WATCH_INTERVAL_MS", "100");
        cmd
    };
    assert!(lotar().args(["add", "Merge me"]).status().unwrap().success());

    let child = lotar().args(["serve", "--port", "0", "--exit-on-upgrade"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut server = Server(child);
    let stdout = lines_of(server.0.stdout.take().unwrap());
    let stderr = lines_of(server.0.stderr.take().unwrap());
    let address = loop {
        let line = stdout.recv_timeout(LIMIT).expect("lotar serve did not start");
        if let Some((_, address)) = line.split_once("URL: http://") {
            break address.trim().to_string();
        }
    };
    post_merge_job(&address);
    wait_until("the check to start", || out.join("starts").exists());

    install(out, "0.2.0");
    loop {
        let line = stderr.recv_timeout(LIMIT).expect("the server ended or said nothing about the merge");
        if line.contains("Waiting up to") {
            assert!(line.contains("MRG-1"), "{line}");
            break;
        }
    }
    assert!(server.0.try_wait().unwrap().is_none(), "the server exited under the check");

    std::fs::write(out.join("release"), "").unwrap();
    let mut status = None;
    wait_until("the server to exit", || {
        status = server.0.try_wait().unwrap();
        status.is_some()
    });
    assert!(status.unwrap().success(), "{status:?}");
    assert_eq!(std::fs::read_to_string(out.join("starts")).unwrap(), "run\n", "the check ran once");
    git(root, &["cat-file", "-e", &format!("{main}:feature.txt")]);
    assert_eq!(git(root, &["rev-parse", &main]), git(out.join("origin.git"), &["rev-parse", &main]), "pushed");
    let ticket = std::fs::read_to_string(fixtures.tasks_root.join("MRG/1.yml")).unwrap();
    assert!(ticket.contains("comments:"), "the merge's comment is saved before the exit: {ticket}");
}
