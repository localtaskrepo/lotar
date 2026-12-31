//! DEV-1544: CLI forms agents keep trying. An empty assignee clears it as
//! `--clear` does, and `agent list-jobs --ticket` lists one ticket's jobs.

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};
use std::path::Path;

fn stdout(root: &Path, args: &[&str]) -> String {
    lotar_in(root).stdout_ok(args)
}

#[test]
fn an_empty_assignee_clears_as_the_clear_flag_does() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    stdout(root, &["add", "one", "-p", "ALPH", "--assignee", "bob"]);
    let assignee = || lotar_in(root).json_ok(&["--format", "json", "show", "ALPH-1"])["assignee"].clone();

    let flag_preview = stdout(root, &["assignee", "ALPH-1", "--clear", "--dry-run"]);
    assert!(flag_preview.contains("would clear"), "{flag_preview}");
    assert_eq!(stdout(root, &["assignee", "ALPH-1", "", "--dry-run"]), flag_preview);
    assert_eq!(assignee(), "bob", "a dry run must not write");

    // Set, cleared, then nothing left to clear: the same output each time, in text and JSON.
    for format in ["text", "json"] {
        let outputs = |clear: &[&str]| {
            stdout(root, &["assignee", "ALPH-1", "bob"]);
            let args = [&["--format", format], clear].concat();
            let cleared = stdout(root, &args);
            assert!(assignee().is_null(), "{args:?} leaves {}", assignee());
            [cleared, stdout(root, &args)]
        };
        let flag = outputs(&["assignee", "ALPH-1", "--clear"]);
        for form in [&["assignee", "ALPH-1", ""][..], &["assignee", "ALPH-1", "  "], &["task", "assignee", "ALPH-1", ""], &["task", "assignee", "ALPH-1", "  "]]
        {
            assert_eq!(outputs(form), flag, "{form:?}");
        }
    }
}

/// The log of the `n`th job, on `ticket`.
fn job_log(root: &Path, n: usize, ticket: &str) -> String {
    let id = format!("job-20260101T00000{n}.000Z-{n}");
    let logs = root.join("job-logs");
    std::fs::create_dir_all(&logs).unwrap();
    let lines = format!(
        "{{\"type\":\"header\",\"job_id\":\"{id}\",\"ticket_id\":\"{ticket}\",\"runner\":\"claude\",\"created_at\":\"2026-01-01T00:00:0{n}Z\"}}\n\
         {{\"type\":\"status\",\"status\":\"completed\",\"at\":\"2026-01-01T00:01:00Z\"}}\n"
    );
    std::fs::write(logs.join(format!("{id}.jsonl")), lines).unwrap();
    id
}

#[test]
fn list_jobs_takes_a_ticket() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    fixtures.create_config_in_dir(&fixtures.tasks_root, "default:\n  project: ALPH\nagent:\n  logs_dir: job-logs\n");
    std::fs::create_dir_all(fixtures.tasks_root.join("BETA")).unwrap();
    for (title, project) in [("moves", "ALPH"), ("stays", "ALPH"), ("no jobs", "ALPH"), ("other", "BETA")] {
        stdout(root, &["add", title, "-p", project]);
    }
    let ids = |args: &[&str]| -> Vec<String> {
        let json = lotar_in(root).json_ok(&[&["--format", "json", "agent", "list-jobs"], args].concat());
        json["jobs"].as_array().unwrap().iter().map(|job| job["id"].as_str().unwrap().to_string()).collect()
    };
    let none: [String; 0] = [];

    assert_eq!(ids(&["--ticket", "ALPH-1"]), none, "no logs at all");
    let first = job_log(root, 1, "ALPH-1");
    let second = job_log(root, 2, "ALPH-1");
    let newer: Vec<String> = (3..=5).map(|n| job_log(root, n, "ALPH-2")).collect();

    // The limit counts the ticket's jobs, not the newer ones of another ticket.
    assert_eq!(ids(&["--ticket", "ALPH-1", "-n", "2"]), [second.clone(), first.clone()]);
    assert_eq!(ids(&["--ticket", "1", "-n", "1"]), std::slice::from_ref(&second));
    assert_eq!(ids(&["-n", "1"]), [newer[2].clone()]);

    let text = |args: &[&str]| {
        let out = lotar_in(root).succeeds(&[&["agent", "list-jobs"], args].concat());
        (String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
    };
    let (out, err) = text(&["--ticket", "ALPH-1"]);
    assert_eq!(out, format!("job_id\tticket\tstatus\trunner\n{second}\tALPH-1\tcompleted\tclaude\n{first}\tALPH-1\tcompleted\tclaude\n"));
    assert!(!err.contains("Showing"), "nothing left out: {err}");
    let (_, err) = text(&["--ticket", "ALPH-1", "-n", "1"]);
    assert!(err.contains("newest 1 of 2 jobs (--ticket ALPH-1)") && err.contains("-n "), "{err}");
    let (_, err) = text(&["-n", "2"]);
    assert!(err.contains("newest 2 of 5 jobs") && err.contains("-n ") && err.contains("--ticket "), "{err}");
    let json = lotar_in(root).succeeds(&["--format", "json", "agent", "list-jobs", "-n", "2"]);
    assert!(!String::from_utf8_lossy(&json.stderr).contains("Showing"), "JSON output stays as it was");

    // A ticket without jobs, and IDs that name none.
    assert_eq!(ids(&["--ticket", "ALPH-3"]), none);
    assert!(text(&["--ticket", "ALPH-3"]).0.contains("No job logs found for ALPH-3"));
    for invalid in ["nonsense", "ALPH-x", ""] {
        let (ok, text) = lotar_in(root).text(&["agent", "list-jobs", "--ticket", invalid]);
        assert!(!ok, "'{invalid}' is refused: {text}");
    }

    // After a move, both its new and its old ID find the jobs of both.
    stdout(root, &["task", "move", "ALPH-1", "--to", "BETA"]);
    let after = job_log(root, 6, "BETA-2");
    for id in ["BETA-2", "ALPH-1"] {
        assert_eq!(ids(&["--ticket", id]), [after.clone(), second.clone(), first.clone()], "{id}");
        assert_eq!(lotar::services::agent_usage_history::ticket_and_earlier_ids(&fixtures.tasks_root, id), ["BETA-2", "ALPH-1"], "{id}");
    }
}
