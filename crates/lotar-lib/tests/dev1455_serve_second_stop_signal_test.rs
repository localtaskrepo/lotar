//! DEV-1455: `lotar serve` hands its agent jobs back on a stop signal
//! (DEV-1454), which waits for the agent queue's lock. A second Ctrl-C or
//! SIGTERM meanwhile ends it at once instead of doing nothing.
#![cfg(unix)]

use crate::common::TestFixtures;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct Workspace {
    _fixtures: TestFixtures,
    root: PathBuf,
    started: PathBuf,
    release: PathBuf,
    children: Vec<Child>,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.release, "");
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn lotar(root: &Path) -> Command {
    let mut cmd = Command::new(crate::common::lotar_bin());
    cmd.current_dir(root)
        .env_remove("RUST_TEST_THREADS")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1")
        .env("LOTAR_AGENT_QUEUE_DIR", root.join("queue"))
        .env("LOTAR_DEFAULT_REPORTER", "tester")
        .env("LOTAR_TEST_SILENT", "1");
    cmd
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One slot on the machine, taken by a `slow` job of another process.
fn workspace() -> Workspace {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let started = root.join("started");
    let release = root.join("release");
    std::fs::create_dir_all(&started).unwrap();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!(
            "default:\n  project: SIG\nagent:\n  worktree:\n    enabled: false\n    max_parallel_jobs: 1\nagents:\n  slow:\n    runner: command\n    command: sh\n    args: ['-c', 'touch \"$(mktemp \"{s}/job.XXXXXX\")\"; while [ ! -f \"{r}\" ] && {alive}; do sleep 0.05; done']\n",
            s = started.display(),
            r = release.display(),
            alive = crate::common::while_this_test_runs(),
        ),
    )
    .unwrap();
    for title in ["one", "two"] {
        assert!(lotar(&root).args(["add", title]).status().unwrap().success());
    }
    let mut ws = Workspace { _fixtures: fixtures, root, started, release, children: Vec::new() };
    ws.children.push(lotar(&ws.root).args(["agent", "run", "SIG-1", "go", "--agent", "slow", "--wait"]).spawn().unwrap());
    wait_until("the other process's job to start", || std::fs::read_dir(&ws.started).is_ok_and(|dir| dir.count() == 1));
    ws
}

#[test]
fn a_second_stop_signal_ends_serve_while_it_waits_to_hand_its_jobs_back() {
    let mut ws = workspace();
    let mut serve =
        lotar(&ws.root).env_remove("LOTAR_TEST_SILENT").args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let (stdout, stderr) = (serve.stdout.take().unwrap(), serve.stderr.take().unwrap());
    let pid = serve.id().to_string();
    ws.children.push(serve);
    let (url_tx, url_rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some((_, origin)) = line.split_once("URL:") {
                let _ = url_tx.send(origin.trim().to_string());
            }
        }
    });
    let (err_tx, err_rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = err_tx.send(line);
        }
    });
    let origin = url_rx.recv_timeout(Duration::from_secs(60)).expect("lotar serve did not start");

    // The server holds SIG-2 for a free slot.
    let mut response = ureq::post(&format!("{origin}/api/jobs"))
        .send_json(serde_json::json!({"ticket_id": "SIG-2", "prompt": "go", "agent": "slow"}))
        .expect("POST /api/jobs");
    let job: serde_json::Value = response.body_mut().read_json().unwrap();
    assert_eq!(job["data"]["job"]["status"], "queued", "{job}");

    // Hold the agent queue's lock, as a worker's long start pass does
    // (DEV-1316); a removal makes its file.
    lotar(&ws.root).args(["agent", "queue", "remove", "SIG-1"]).output().unwrap();
    let queues = std::fs::read_dir(ws.root.join("queue/agent-queue"))
        .unwrap()
        .map_while(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("queue-") && name.to_string_lossy().ends_with(".json")))
        .map(|path| File::options().read(true).write(true).open(path).unwrap())
        .collect::<Vec<_>>();
    assert!(!queues.is_empty(), "no agent queue file");
    for queue in &queues {
        queue.lock().unwrap();
    }

    let interrupt = || assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
    interrupt();
    let handing = Instant::now();
    let mut lines = Vec::new();
    while !lines.iter().any(|line: &String| line.contains("handing its agent jobs")) {
        assert!(handing.elapsed() < Duration::from_secs(10), "no hand-back note: {lines:?}");
        if let Ok(line) = err_rx.recv_timeout(Duration::from_millis(100)) {
            lines.push(line);
        }
    }
    assert!(lines.iter().any(|line| line.contains("again")), "the note doesn't say a second signal stops it at once: {lines:?}");

    interrupt();
    let serve = ws.children.last_mut().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = serve.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "lotar serve kept running after a second SIGINT");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.signal(), Some(libc::SIGINT), "{status:?}");
}
