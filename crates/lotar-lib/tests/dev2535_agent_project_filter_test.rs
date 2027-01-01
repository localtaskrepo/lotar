//! DEV-2535: `-p` limits `lotar agent list-jobs` to one project's jobs, and it and `lotar agent usage` refuse a project
//! that doesn't exist.

use crate::common::cli::silent_in;
use serde_json::{Value, json};
use std::path::Path;
use tempfile::TempDir;

/// The logged jobs, oldest first. `GONE` has no folder.
const JOBS: [&str; 6] = ["WEB-1", "OPS-1", "WEB-2", "WEB-1", "OPS-1", "GONE-1"];
const UNKNOWN: &str = "Project 'NOPE' not found. Existing projects: OPS, WEB.";

/// Projects WEB ("Web Shop", the default) and OPS with the logs and the usage history of [`JOBS`].
fn workspace() -> TempDir {
    let temp = tempfile::tempdir().unwrap();
    let tasks = temp.path().join(".tasks");
    let logs = tasks.join("@agent-logs");
    for dir in [&logs, &tasks.join("WEB"), &tasks.join("OPS")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(tasks.join("config.yml"), "default:\n  project: WEB\n").unwrap();
    std::fs::write(tasks.join("WEB/config.yml"), "project:\n  name: Web Shop\n").unwrap();
    for ticket in ["WEB/1", "WEB/2", "OPS/1"] {
        std::fs::write(tasks.join(format!("{ticket}.yml")), "title: T\nstatus: Todo\npriority: Low\ntype: Bug\n").unwrap();
    }
    let mut history = String::new();
    for (index, ticket) in JOBS.iter().enumerate() {
        let id = job_id(index);
        let log = [
            json!({"type": "header", "job_id": id, "ticket_id": ticket, "runner": "command", "created_at": "2026-12-01T10:00:00Z"}),
            json!({"type": "status", "status": "completed", "at": "2026-12-01T11:00:00Z"}),
        ];
        std::fs::write(logs.join(format!("{id}.jsonl")), format!("{}\n{}\n", log[0], log[1])).unwrap();
        let record = json!({
            "job_id": id, "ticket_id": ticket, "project": ticket.split('-').next(), "round_kind": "fix", "runner": "command",
            "outcome": "completed", "started_at": "2026-12-01T10:00:00Z", "finished_at": "2026-12-01T11:00:00Z",
        });
        history.push_str(&format!("{record}\n"));
    }
    std::fs::write(logs.join("usage-history.jsonl"), history).unwrap();
    temp
}

fn job_id(index: usize) -> String {
    format!("job-20261201T10000{index}.000Z-{index}")
}

/// Exit code, stdout and stderr of `lotar agent <args>`.
fn agent(root: &Path, args: &[&str]) -> (i32, String, String) {
    let out = silent_in(root).arg("agent").args(args).output().unwrap();
    (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
}

/// The tickets of the jobs listed, newest first, the same in text and JSON; and the text form's stderr.
fn listed(root: &Path, args: &[&str]) -> (Vec<String>, String) {
    let args = [&["list-jobs"], args].concat();
    let (code, text, stderr) = agent(root, &args);
    assert_eq!(code, 0, "{args:?}: {stderr}");
    let rows: Vec<String> = text.lines().skip(1).map(|line| line.split('\t').nth(1).unwrap().to_string()).collect();
    let (_, text, _) = agent(root, &[&args[..], &["--format", "json"]].concat());
    let json: Value = serde_json::from_str(&text).unwrap();
    let json: Vec<&str> = json["jobs"].as_array().unwrap().iter().map(|job| job["ticket_id"].as_str().unwrap()).collect();
    assert_eq!(rows, json, "{args:?}");
    (rows, stderr)
}

#[test]
fn list_jobs_lists_only_the_projects_jobs() {
    let temp = workspace();
    let root = temp.path();
    for name in ["WEB", "web", "Web Shop", "web shop"] {
        assert_eq!(listed(root, &["-p", name]).0, ["WEB-1", "WEB-2", "WEB-1"], "{name}");
    }

    let (rows, stderr) = listed(root, &["-p", "web", "-n", "1"]);
    assert_eq!(rows, ["WEB-1"]);
    assert!(stderr.contains("Showing the newest 1 of 3 jobs (--project WEB)."), "{stderr}");
    assert_eq!(listed(root, &["-p", "OPS", "-n", "2"]), (vec!["OPS-1".to_string(); 2], String::new()));
}

#[test]
fn list_jobs_without_a_project_lists_all_also_with_a_default_project() {
    let temp = workspace();
    let newest_first: Vec<&str> = JOBS.into_iter().rev().collect();
    assert_eq!(listed(temp.path(), &[]).0, newest_first);
}

#[test]
fn a_full_ticket_id_wins_over_the_project() {
    let temp = workspace();
    let root = temp.path();
    for project in ["WEB", "NOPE"] {
        assert_eq!(listed(root, &["-p", project, "--ticket", "OPS-1"]).0, ["OPS-1", "OPS-1"], "{project}");
    }
    assert_eq!(listed(root, &["-p", "OPS", "--ticket", "1"]).0, ["OPS-1", "OPS-1"]);
    assert_eq!(listed(root, &["-p", "Web Shop", "--ticket", "2"]).0, ["WEB-2"]);
}

#[test]
fn a_project_without_jobs_says_so() {
    let temp = workspace();
    std::fs::create_dir_all(temp.path().join(".tasks/NEW")).unwrap();
    std::fs::write(temp.path().join(".tasks/NEW/config.yml"), "project:\n  name: New\n").unwrap();
    let (code, stdout, stderr) = agent(temp.path(), &["list-jobs", "-p", "NEW"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(format!("{stdout}{stderr}").contains("No job logs found for project NEW."), "{stdout}{stderr}");
}

#[test]
fn an_unknown_project_is_refused_as_lotar_list_does() {
    let temp = workspace();
    let root = temp.path();
    let list = silent_in(root).args(["list", "-p", "NOPE"]).output().unwrap();
    assert!(String::from_utf8_lossy(&list.stderr).contains(UNKNOWN));
    for args in [&["list-jobs"][..], &["list-jobs", "--ticket", "1"], &["usage"], &["usage", "--ticket", "1"]] {
        for format in ["text", "json"] {
            let (code, stdout, stderr) = agent(root, &[args, &["-p", "NOPE", "--format", format]].concat());
            assert_eq!(code, 1, "{args:?} {format}: {stdout}{stderr}");
            assert!(format!("{stdout}{stderr}").contains(UNKNOWN), "{args:?} {format}: {stdout}{stderr}");
        }
    }
    assert_eq!(agent(root, &["list-jobs", "-p", "GONE"]).0, 1);

    // Without any job log too.
    std::fs::remove_dir_all(root.join(".tasks/@agent-logs")).unwrap();
    for command in ["list-jobs", "usage"] {
        let (code, _, stderr) = agent(root, &[command, "-p", "NOPE"]);
        assert!(code == 1 && stderr.contains(UNKNOWN), "{command}: {code} {stderr}");
    }
}

#[test]
fn usage_takes_a_project_by_name_and_one_only_the_history_has() {
    let temp = workspace();
    for (name, jobs) in [("WEB", 3), ("web shop", 3), ("OPS", 2), ("GONE", 1), ("gone", 1)] {
        let (code, text, stderr) = agent(temp.path(), &["usage", "-p", name, "--format", "json"]);
        assert_eq!(code, 0, "{name}: {stderr}");
        let report: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(report["totals"]["jobs"], jobs, "{name}");
    }
}
