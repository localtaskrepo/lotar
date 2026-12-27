//! DEV-1696: a sprint is named by number, `#N` or keyword on every CLI command
//! and MCP tool that takes one; deleting a sprint and cleaning its references
//! take no keyword.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Sprint 1 is closed, 2 is active and 3 is pending.
fn workspace() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("@sprints")).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
    seed(&tasks_dir, 1, "plan:\n  label: First\nactual:\n  started_at: 2026-01-01T09:00:00Z\n  closed_at: 2026-01-10T09:00:00Z\n");
    seed(&tasks_dir, 2, "plan:\n  label: Second\n  ends_at: 2026-01-20T09:00:00Z\nactual:\n  started_at: 2026-01-11T09:00:00Z\n");
    seed(&tasks_dir, 3, "plan:\n  label: Third\n  starts_at: 2999-01-21T09:00:00Z\n  ends_at: 2999-01-30T09:00:00Z\n");
    (tmp, tasks_dir)
}

fn seed(tasks_dir: &Path, id: u32, yaml: &str) {
    fs::write(sprint_file(tasks_dir, id), yaml).unwrap();
}

fn sprint_file(tasks_dir: &Path, id: u32) -> PathBuf {
    tasks_dir.join(format!("@sprints/{id}.yml"))
}

fn stored(tasks_dir: &Path, id: u32) -> String {
    fs::read_to_string(sprint_file(tasks_dir, id)).unwrap()
}

fn cli(tmp: &TempDir, args: &[&str]) -> (bool, String) {
    let out = silent_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").output_of(args);
    (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
}

fn mcp(tool: &str, arguments: &Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}).to_string();
    serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap()
}

const REFERENCES: [(&str, &str); 7] =
    [("2", "Second"), ("#2", "Second"), ("active", "Second"), ("ACTIVE", "Second"), ("next", "Third"), ("previous", "First"), ("prev", "First")];

#[test]
fn cli_reading_commands_take_numbers_and_keywords() {
    let (tmp, _) = workspace();
    for command in ["show", "summary", "review", "stats", "burndown"] {
        for (reference, label) in REFERENCES {
            let (ok, out) = cli(&tmp, &["sprint", command, reference]);
            assert!(ok && out.contains(label), "sprint {command} {reference} reads {label}: {out}");
        }
    }
}

#[test]
fn cli_changing_commands_take_numbers_and_keywords() {
    let (tmp, tasks_dir) = workspace();
    for (args, id, expected) in [
        (vec!["update", "#1", "--goal", "by number"], 1, "by number"),
        (vec!["update", "--sprint", "#1", "--goal", "by flag"], 1, "by flag"),
        (vec!["update", "next", "--goal", "by keyword"], 3, "by keyword"),
        (vec!["update", "--sprint", "active", "--goal", "by flag keyword"], 2, "by flag keyword"),
        (vec!["normalize", "active", "--write"], 2, "Second"),
        (vec!["normalize", "#3", "--write"], 3, "Third"),
        (vec!["start", "next"], 3, "started_at"),
        (vec!["close", "#3"], 3, "closed_at"),
        (vec!["close", "active"], 2, "closed_at"),
    ] {
        let (ok, out) = cli(&tmp, &[&["sprint"], args.as_slice()].concat());
        assert!(ok, "{args:?}: {out}");
        assert!(stored(&tasks_dir, id).contains(expected), "{args:?} changes sprint {id}: {}", stored(&tasks_dir, id));
    }
}

#[test]
fn cli_delete_and_cleanup_refs_take_a_number_but_no_keyword() {
    let (tmp, tasks_dir) = workspace();
    for args in [vec!["delete", "active", "--force"], vec!["delete", "--sprint", "next", "--force"], vec!["cleanup-refs", "previous"]] {
        let (ok, out) = cli(&tmp, &[&["sprint"], args.as_slice()].concat());
        assert!(!ok && out.contains("takes no keyword"), "{args:?}: {out}");
    }
    assert!((1..=3).all(|id| sprint_file(&tasks_dir, id).exists()));

    let (ok, out) = cli(&tmp, &["sprint", "cleanup-refs", "#1"]);
    assert!(ok, "{out}");
    let (ok, out) = cli(&tmp, &["sprint", "delete", "#1", "--force"]);
    assert!(ok && !sprint_file(&tasks_dir, 1).exists(), "{out}");
}

#[test]
fn cli_names_the_reason_a_reference_matches_no_sprint() {
    let (tmp, tasks_dir) = workspace();
    let refused = |reference: &str, reason: &str| {
        for command in ["show", "summary", "start"] {
            let (ok, out) = cli(&tmp, &["sprint", command, reference]);
            assert!(!ok && out.contains(reason), "sprint {command} {reference} says {reason:?}: {out}");
        }
    };
    refused("later", "Expected a number, #N, or a keyword (active, next, previous)");
    refused("#9", "Sprint not found: 9");

    fs::remove_file(sprint_file(&tasks_dir, 3)).unwrap();
    refused("next", "Sprint #2 is already the latest sprint");
    fs::remove_file(sprint_file(&tasks_dir, 1)).unwrap();
    refused("previous", "Sprint #2 is the earliest sprint");

    seed(&tasks_dir, 3, "actual:\n  started_at: 2026-01-12T09:00:00Z\n");
    refused("active", "Multiple active sprints detected. 'active' needs exactly one active sprint");
    for id in [2, 3] {
        seed(&tasks_dir, id, "plan:\n  label: Pending\n");
    }
    refused("active", "No active sprint found. 'active' needs exactly one active sprint");
    refused("next", "No active sprint found. 'next' needs exactly one active sprint");
}

#[test]
fn mcp_tools_take_numbers_and_keywords() {
    let (_tmp, tasks_dir) = workspace();
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    for tool in ["sprint_get", "sprint_summary", "sprint_burndown"] {
        for (reference, label) in REFERENCES {
            let answer = mcp(tool, &json!({"sprint": reference}));
            assert!(answer["error"].is_null() && answer.to_string().contains(label), "{tool} {reference} reads {label}: {answer}");
        }
        let answer = mcp(tool, &json!({"sprint": "next", "sprint_id": 1}));
        assert!(answer.to_string().contains("First"), "sprint_id wins: {answer}");
    }

    let answer = mcp("sprint_update", &json!({"sprint": "next", "goal": "by keyword"}));
    assert!(answer["error"].is_null() && stored(&tasks_dir, 3).contains("by keyword"), "{answer}");
}

#[test]
fn mcp_names_the_reason_a_reference_matches_no_sprint() {
    let (_tmp, tasks_dir) = workspace();
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    seed(&tasks_dir, 2, "plan:\n  label: Second\n");
    for tool in ["sprint_get", "sprint_summary", "sprint_burndown", "sprint_update"] {
        for (reference, code, reason) in [
            ("active", Some(-32602), "No active sprint found"),
            ("later", Some(-32602), "a keyword (active, next, previous)"),
            ("#0", Some(-32602), "a keyword (active, next, previous)"),
            ("#9", None, "Sprint #9 not found"),
        ] {
            let answer = mcp(tool, &json!({"sprint": reference}));
            assert_eq!(answer["error"]["code"].as_i64(), code, "{tool} {reference}: {answer}");
            assert!(answer.to_string().contains(reason), "{tool} {reference} says {reason:?}: {answer}");
        }
    }
}

#[test]
fn mcp_delete_takes_a_number_but_no_keyword() {
    let (_tmp, tasks_dir) = workspace();
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let answer = mcp("sprint_delete", &json!({"sprint": "active"}));
    assert_eq!(answer["error"]["code"], -32602, "{answer}");
    assert!(answer.to_string().contains("takes no keyword"), "{answer}");
    assert!(sprint_file(&tasks_dir, 2).exists());

    let answer = mcp("sprint_delete", &json!({"sprint": "#2"}));
    assert!(answer["error"].is_null() && !sprint_file(&tasks_dir, 2).exists(), "{answer}");
}

#[test]
fn mcp_delete_takes_a_json_number() {
    let answers = [json!({"sprint": 1}), json!({"sprint": "#1"}), json!({"sprint": "1"}), json!({"sprint_id": 1}), json!({"sprint": 2, "sprint_id": 1})].map(
        |arguments| {
            let (_tmp, tasks_dir) = workspace();
            let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
            let answer = mcp("sprint_delete", &arguments);
            assert!(answer["error"].is_null(), "{arguments}: {answer}");
            assert_eq!([1, 2, 3].map(|id| sprint_file(&tasks_dir, id).exists()), [false, true, true], "{arguments}: {answer}");
            answer
        },
    );
    assert!(answers.iter().all(|answer| *answer == answers[0]), "{answers:?}");
}

#[test]
fn mcp_delete_refuses_numbers_and_keywords_that_name_no_sprint() {
    let (_tmp, tasks_dir) = workspace();
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    for (reference, reason) in [
        (json!(0), "sprint must be a positive number"),
        (json!(-1), "sprint must be a positive number"),
        (json!("active"), "takes no keyword"),
        (json!("next"), "takes no keyword"),
        (json!("previous"), "takes no keyword"),
        (json!(9), "Sprint #9 not found"),
    ] {
        let answer = mcp("sprint_delete", &json!({"sprint": reference}));
        assert!(answer.to_string().contains(reason), "{reference} says {reason:?}: {answer}");
        assert!((1..=3).all(|id| sprint_file(&tasks_dir, id).exists()), "{reference} deletes nothing");
    }
}
