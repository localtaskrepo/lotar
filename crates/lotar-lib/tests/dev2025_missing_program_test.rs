//! DEV-2025: a job whose program can't be started says which program, and
//! nothing of its arguments or environment.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use std::process::Command;

/// The wrapper's exit code and stderr for `program`, run with an argument and a variable that hold secrets.
fn wrapper_run(program: &str) -> (Option<i32>, String) {
    let out = Command::new(common::workspace_bin("lotar-agent-wrapper"))
        .args(["--job-id", "job-1", "--", program, "--token", "arg-secret"])
        .env("API_KEY", "env-secret")
        .output()
        .unwrap();
    (out.status.code(), String::from_utf8(out.stderr).unwrap())
}

#[test]
fn the_wrapper_names_a_program_it_cannot_start() {
    let missing = "lotar-agent-wrapper: could not start '/nope/x': No such file or directory (os error 2)\n";
    assert_eq!(wrapper_run("/nope/x"), (Some(1), missing.to_string()));

    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("not-executable");
    std::fs::write(&plain, "#!/bin/sh\n").unwrap();
    let plain = plain.to_str().unwrap();
    let denied = format!("lotar-agent-wrapper: could not start '{plain}': Permission denied (os error 13)\n");
    assert_eq!(wrapper_run(plain), (Some(1), denied));
}

/// DEV-2494: a job's command refused at the user's process limit (macOS: os error 35) failed the job at once. macOS
/// only: Linux counts threads too.
#[cfg(target_vendor = "apple")]
#[test]
fn the_wrapper_waits_for_a_free_process_for_a_jobs_command() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt;
    let mut wrapper = Command::new(common::workspace_bin("lotar-agent-wrapper"));
    wrapper.args(["--job-id", "job-1", "--", "/usr/bin/true"]).stderr(std::process::Stdio::piped());
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        wrapper.pre_exec(|| {
            let limit = libc::rlimit { rlim_cur: 1, rlim_max: 1 };
            if libc::setrlimit(libc::RLIMIT_NPROC, &raw const limit) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
        });
    }
    let mut wrapper = wrapper.spawn().unwrap();
    let mut said = String::new();
    BufReader::new(wrapper.stderr.take().unwrap()).read_line(&mut said).unwrap();
    let ended = wrapper.try_wait().unwrap();
    wrapper.kill().unwrap();
    wrapper.wait().unwrap();
    assert!(said.contains("No free process to start /usr/bin/true"), "{said}");
    assert_eq!(ended, None);
}

/// DEV-2494 review: a wrapper that waits for a free process while its lotar dies never starts the command, which would
/// work beside a retry of the job.
#[cfg(target_vendor = "apple")]
#[test]
fn a_waiting_wrapper_whose_lotar_died_exits_without_starting_the_command() {
    use std::io::{BufRead, BufReader, Read};
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("command-ran");
    // The shell stands in for lotar: the wrapper's parent, which has no process limit itself.
    let mut lotar = Command::new("/bin/sh")
        .args(["-c", r#"(ulimit -u 1; exec /bin/sh -c 'echo $$ >&2; exec "$0" "$@"' "$@") & read -r _"#, "sh"])
        .arg(common::workspace_bin("lotar-agent-wrapper"))
        .args(["--job-id", "job-1", "--", "/usr/bin/touch"])
        .arg(&marker)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(lotar.stderr.take().unwrap());
    let (mut pid, mut waits) = (String::new(), String::new());
    stderr.read_line(&mut pid).unwrap();
    stderr.read_line(&mut waits).unwrap();
    lotar.kill().unwrap();
    lotar.wait().unwrap();
    // The wrapper's stderr closes when it exits.
    let (sender, exited) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut rest = String::new();
        let _ = stderr.read_to_string(&mut rest);
        let _ = sender.send(rest);
    });
    let rest = exited.recv_timeout(std::time::Duration::from_secs(20));
    if rest.is_err() {
        let _ = Command::new("/bin/kill").args(["-9", pid.trim()]).status();
    }
    assert!(waits.contains("No free process to start /usr/bin/touch"), "{waits}");
    assert!(rest.expect("the wrapper still waits after its lotar died").contains("never started"));
    assert!(!marker.exists(), "the command ran");
}

#[test]
fn a_job_with_a_missing_program_fails_and_names_it() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        "default:\n  project: TEST\nagents:\n  gone:\n    runner: command\n    command: /nope/x\n    args: ['--token', 'arg-secret']\n    env:\n      API_KEY: env-secret\n",
    )
    .unwrap();
    let cmd = || {
        let mut cmd = Command::new(common::lotar_bin());
        cmd.current_dir(&root)
            .env_remove("RUST_TEST_THREADS")
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .env("LOTAR_AGENT_QUEUE_DIR", root.join("queue"))
            .env("LOTAR_AGENT_WRAPPER", common::workspace_bin("lotar-agent-wrapper"))
            .env("LOTAR_TEST_SILENT", "1");
        cmd
    };
    assert!(cmd().args(["add", "missing program"]).status().unwrap().success());
    let run = cmd().args(["agent", "run", "TEST-1", "go", "--agent", "gone", "--wait"]).output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    assert!(!run.status.success(), "{said}");
    assert!(said.contains(" failed\n"), "{said}");
    assert!(said.contains("could not start '/nope/x': No such file or directory (os error 2)"), "{said}");
    assert!(!said.contains("secret"), "{said}");
}
