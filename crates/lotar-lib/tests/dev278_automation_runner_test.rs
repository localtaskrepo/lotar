//! DEV-278: waited-for run commands don't touch the CLI's stdio and time
//! out, cooldowns hold across processes, and one failing rule doesn't stop
//! the rules after it.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};

fn with_rules(rules: &str) -> TestFixtures {
    with_rules_in(TestFixtures::new(), rules)
}

fn with_rules_in(fixtures: TestFixtures, rules: &str) -> TestFixtures {
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: AR\n").unwrap();
    std::fs::write(fixtures.tasks_root.join("automation.yml"), format!("automation:\n  rules:\n{rules}")).unwrap();
    fixtures
}

#[test]
fn run_commands_keep_off_stdout_and_stdin() {
    let fixtures = with_rules("    - name: chatty\n      on:\n        updated:\n          run: \"echo automation-says-hi; cat > STOLEN\"\n");
    lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["add", "one"]);
    let out = lotar_in(fixtures.get_temp_path()).write_stdin("secret input\n").output_of(&["--format", "json", "priority", "AR-1", "High"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str::<serde_json::Value>(stdout.trim()).unwrap_or_else(|e| panic!("stdout must stay JSON ({e}): {stdout}"));
    assert!(String::from_utf8_lossy(&out.stderr).contains("automation-says-hi"));
    let stolen = std::fs::read_to_string(fixtures.get_temp_path().join("STOLEN")).unwrap();
    assert!(stolen.is_empty(), "the command read our stdin: {stolen}");
}

#[test]
fn run_commands_time_out() {
    let fixtures = with_rules(
        "    - name: slow\n      on:\n        updated:\n          run:\n            command: sleep\n            args: ['20']\n            timeout: 1s\n",
    );
    lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["add", "one"]);
    let started = std::time::Instant::now();
    let out = lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["priority", "AR-1", "High"]);
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert!(String::from_utf8_lossy(&out.stderr).contains("did not finish within 1s"), "{}", String::from_utf8_lossy(&out.stderr));
    // The owner sees it on the ticket, not only in a server log (DEV-808).
    let task = std::fs::read_to_string(fixtures.tasks_root.join("AR").join("1.yml")).unwrap();
    assert!(task.contains("stopped its run on AR-1: it did not finish within 1s."), "{task}");
}

/// A run whose command starts a process group of its own, as a nested
/// `lotar` call's run does: the timeout stops that group too, not only the
/// run's own group (DEV-808).
#[test]
fn run_timeout_stops_nested_process_groups() {
    let fixtures = TestFixtures::new();
    let pid_file = fixtures.get_temp_path().join("nested.pid");
    let script = format!("perl -e 'setpgrp(0, 0); sleep 600' & echo $! > {}; wait", pid_file.display());
    let fixtures = with_rules_in(
        fixtures,
        &format!(
            "    - name: nested\n      on:\n        updated:\n          run:\n            command: sh\n            args: ['-c', {script:?}]\n            timeout: 1s\n"
        ),
    );
    lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["add", "one"]);
    let out = lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["priority", "AR-1", "High"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("did not finish within 1s"), "{}", String::from_utf8_lossy(&out.stderr));
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    assert!(stops_running(pid.trim()), "{} in the nested process group is still running", pid.trim());
}

/// Whether `pid` is gone or a zombie within a few seconds.
fn stops_running(pid: &str) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let ps = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
        if !ps.status.success() || String::from_utf8_lossy(&ps.stdout).trim_start().starts_with('Z') {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            let _ = std::process::Command::new("kill").args(["-9", pid]).status();
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn a_failing_rule_does_not_stop_later_rules() {
    let fixtures = with_rules(
        "    - name: broken\n      on:\n        updated:\n          run: \"exit 3\"\n    - name: second\n      on:\n        updated:\n          comment: second rule ran\n",
    );
    lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["add", "one"]);
    let out = lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["priority", "AR-1", "High"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("Automation rule 'broken' failed"));
    let task = std::fs::read_to_string(fixtures.tasks_root.join("AR").join("1.yml")).unwrap();
    assert!(task.contains("second rule ran"), "{task}");
}

#[test]
fn cooldowns_hold_across_processes() {
    let fixtures = with_rules("    - name: Nag\n      cooldown: 1d\n      on:\n        manual:\n          comment: Daily nag\n");
    lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["add", "one"]);
    for _ in 0..2 {
        let out = lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["automation", "run", "Nag"]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    let task = std::fs::read_to_string(fixtures.tasks_root.join("AR").join("1.yml")).unwrap();
    assert_eq!(task.matches("Daily nag").count(), 1, "{task}");
}

/// A run whose command fails on a busy storage lock (`lotar comment` in
/// standards' inbox relay, DEV-1265): `$1` runs it once more for each line
/// in `tries` while fewer than `$2` lines are there.
const BUSY_ONCE: &str = "    - name: relay\n      on:\n        updated:\n          run:\n            command: sh\n            args: ['-c', 'echo try >> tries; [ $(wc -l < tries) -gt $0 ] && exit 0; echo \"Error: IO error: Storage lock /x/INBOX/.task.lock is still busy after 2 seconds; retry after the other writer finishes; mutation was not run\" >&2; exit 1', '{fails}']\n";

fn lotar_quick_locks(fixtures: &TestFixtures, args: &[&str]) -> std::process::Output {
    common::lotar_cmd().unwrap().current_dir(fixtures.get_temp_path()).env("LOTAR_STORAGE_LOCK_WAIT_MS", "50").args(args).output().unwrap()
}

/// DEV-1265: the owner's answers in INBOX were lost when the relay's
/// `lotar comment` met a busy lock. The run runs again and succeeds.
#[test]
fn a_run_that_meets_a_busy_lock_runs_again_and_succeeds() {
    let fixtures = with_rules(&BUSY_ONCE.replace("{fails}", "1"));
    lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["add", "one"]);
    std::fs::remove_file(fixtures.get_temp_path().join("tries")).ok();
    let out = lotar_quick_locks(&fixtures, &["priority", "AR-1", "High"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let tries = std::fs::read_to_string(fixtures.get_temp_path().join("tries")).unwrap();
    assert_eq!(tries.lines().count(), 2, "one busy run, then one that succeeds");
    let task = std::fs::read_to_string(fixtures.tasks_root.join("AR").join("1.yml")).unwrap();
    assert!(!task.contains("storage lock was busy"), "{task}");
}

/// DEV-1265: a run that meets the busy lock on every try stops after five
/// and says so on the ticket, not only in a server log.
#[test]
fn a_run_the_busy_lock_keeps_failing_says_so_on_the_ticket() {
    let fixtures = with_rules(&BUSY_ONCE.replace("{fails}", "99"));
    lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["add", "one"]);
    std::fs::remove_file(fixtures.get_temp_path().join("tries")).ok();
    lotar_quick_locks(&fixtures, &["priority", "AR-1", "High"]);
    let tries = std::fs::read_to_string(fixtures.get_temp_path().join("tries")).unwrap();
    assert_eq!(tries.lines().count(), 5, "the first run and four more");
    let task = std::fs::read_to_string(fixtures.tasks_root.join("AR").join("1.yml")).unwrap();
    assert!(task.contains("ran its command on AR-1 5 times; each time a storage lock was busy"), "{task}");
}

/// DEV-1265: a run command's own lotar writes wait 30 s for a busy lock,
/// not a person's 2 s: a write that gives up leaves the command half done.
#[test]
fn a_run_commands_writes_wait_longer_for_a_busy_lock() {
    let fixtures = with_rules(
        "    - name: wait\n      on:\n        updated:\n          run:\n            command: sh\n            args: ['-c', 'echo \"$LOTAR_STORAGE_LOCK_WAIT_MS\" > wait']\n",
    );
    lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["add", "one"]);
    let out = common::lotar_cmd()
        .unwrap()
        .current_dir(fixtures.get_temp_path())
        .env_remove("LOTAR_STORAGE_LOCK_WAIT_MS")
        .args(["priority", "AR-1", "High"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read_to_string(fixtures.get_temp_path().join("wait")).unwrap().trim(), "30000");
    lotar_quick_locks(&fixtures, &["priority", "AR-1", "Low"]);
    assert_eq!(std::fs::read_to_string(fixtures.get_temp_path().join("wait")).unwrap().trim(), "50", "a set wait is kept");
}
