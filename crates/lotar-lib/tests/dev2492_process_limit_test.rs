//! DEV-2492: the queue worker and `lotar serve` raise the lower process limit
//! of the shell that started them, for themselves and the commands they start.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, queue_lotar};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// Writes the highest soft limit the system allows to the file `allowed`, then
/// runs its arguments under a lower one.
const LOWER_LIMIT: &str = r#"
ulimit -S -u "$(ulimit -H -u)" && allowed=$(ulimit -S -u) && echo "$allowed" > allowed || exit 1
if [ "$allowed" = unlimited ]; then lower=30000; else lower=$((allowed - 1)); fi
ulimit -S -u "$lower" && [ "$(ulimit -S -u)" = "$lower" ] || exit 1
exec "$@"
"#;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    // `ulimit -u` is bash's: Linux's `sh` may lack it.
    let probe = fixtures.get_temp_path().join("probe.sh");
    std::fs::write(&probe, format!("#!/usr/bin/env bash\nulimit -S -u > '{}'\n", fixtures.get_temp_path().join("seen").display())).unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let probe = probe.display();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!("default:\n  project: LIM\nagent:\n  worktree:\n    enabled: false\nagents:\n  probe:\n    runner: command\n    command: '{probe}'\n"),
    )
    .unwrap();
    std::fs::write(
        fixtures.tasks_root.join("automation.yml"),
        format!("automation:\n  rules:\n    - name: Probe\n      when:\n        tags: [probe]\n      on:\n        created:\n          run: '{probe}'\n"),
    )
    .unwrap();
    fixtures
}

fn lotar(root: &Path) -> Command {
    let mut cmd = queue_lotar(root, root.join("queue"));
    for name in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT"] {
        cmd.env_remove(name);
    }
    cmd.env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1").env("LOTAR_TRUST_ALL", "1");
    cmd
}

/// `lotar` started from a shell with the lower limit.
fn limited_lotar(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("bash");
    cmd.args(["-c", LOWER_LIMIT, "bash"]).arg(common::lotar_bin()).args(args);
    let plain = lotar(root);
    cmd.current_dir(root);
    for (name, value) in plain.get_envs() {
        match value {
            Some(value) => cmd.env(name, value),
            None => cmd.env_remove(name),
        };
    }
    cmd
}

fn assert_raised(root: &Path) {
    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap_or_else(|err| panic!("{name}: {err}"));
    assert_eq!(read("seen"), read("allowed"), "the soft limit of a command it started, and the highest allowed");
}

#[test]
fn a_worker_from_a_limited_shell_runs_jobs_with_the_full_process_limit() {
    let fixtures = workspace();
    let root = fixtures.get_temp_path();
    lotar(root).stdout_ok(&["add", "A job"]);
    lotar(root).stdout_ok(&["assignee", "LIM-1", "@probe"]);
    let out = limited_lotar(root, &["agent", "worker"]).env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_raised(root);
}

#[test]
fn a_server_from_a_limited_shell_runs_rule_commands_with_the_full_process_limit() {
    let fixtures = workspace();
    let root = fixtures.get_temp_path();
    let mut server = Server(limited_lotar(root, &["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap());
    let mut lines = BufReader::new(server.0.stdout.take().unwrap()).lines();
    let port: u16 = lines
        .by_ref()
        .map_while(Result::ok)
        .find(|line| line.contains("URL:"))
        .and_then(|line| line.trim_end_matches('/').rsplit(':').next()?.trim().parse().ok())
        .expect("lotar serve prints its URL");
    // Keeps the pipe open and empty while the server runs.
    std::thread::spawn(move || lines.for_each(drop));

    let body = r#"{"title": "Over REST", "project": "LIM", "tags": ["probe"]}"#;
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "POST /api/tasks/add HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 2"), "{response}");
    assert_raised(root);
}
