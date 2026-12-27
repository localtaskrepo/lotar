//! A deleted ticket can't be edited, so it never blocks removing a status,
//! type or priority from the config; restoring it checks its values again.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const CONFIG: &str = "issue:\n  states: [Todo, OldStatus, Done]\n  types: [Feature, OldType]\n  priorities: [Low, OldPriority, High]\ndefault:\n  status: Todo\n  priority: Low\n";
const DELETED: &str = "deleted_at: '2026-01-02T00:00:00Z'\n";

/// Each list without the value the seeded tickets use, and that value.
const REMOVALS: [(&str, &str, &str); 3] =
    [("issue.states", "Todo,Done", "OldStatus"), ("issue.types", "Feature", "OldType"), ("issue.priorities", "Low,High", "OldPriority")];

/// A workspace where `ENG-1` is deleted and uses every removed value.
fn workspace() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let tasks = tmp.path().join(".tasks");
    fs::create_dir_all(tasks.join("ENG")).unwrap();
    fs::write(tasks.join("config.yml"), CONFIG).unwrap();
    seed(&tasks, 1, DELETED);
    (tmp, tasks)
}

fn seed(tasks: &Path, number: u64, extra: &str) {
    let yaml = format!("title: Ticket {number}\nstatus: OldStatus\npriority: OldPriority\ntype: OldType\ncreated: '2026-01-01T00:00:00Z'\n{extra}");
    fs::write(tasks.join(format!("ENG/{number}.yml")), yaml).unwrap();
}

fn set(root: &Path, scope: &str, field: &str, value: &str, flags: &[&str]) -> (bool, String) {
    let mut args = vec!["config", "set", field, value, scope];
    args.extend(flags);
    silent_in(root).text(&args)
}

#[test]
fn cli_ignores_deleted_tickets_in_both_scopes() {
    for scope in ["--project=ENG", "--global"] {
        for (field, value, removed) in REMOVALS {
            let (tmp, tasks) = workspace();
            let target = tasks.join(if scope == "--global" { "config.yml" } else { "ENG/config.yml" });
            let before = fs::read_to_string(&target).ok();

            let (ok, output) = set(tmp.path(), scope, field, value, &["--dry-run"]);
            assert!(ok, "{scope} {field} --dry-run: {output}");
            assert!(!output.contains("ENG-1"), "{output}");
            assert_eq!(fs::read_to_string(&target).ok(), before, "a dry run writes nothing");

            let (ok, output) = set(tmp.path(), scope, field, value, &[]);
            assert!(ok, "{scope} {field}: {output}");
            assert!(!output.contains("ENG-1"), "{output}");
            let after = fs::read_to_string(&target).unwrap();
            assert_ne!(Some(&after), before.as_ref());
            assert!(!after.contains(removed), "{scope} {field}: {after}");
        }
    }
}

#[test]
fn cli_names_only_the_tickets_that_are_not_deleted() {
    for scope in ["--project=ENG", "--global"] {
        for (field, value, removed) in REMOVALS {
            let (tmp, tasks) = workspace();
            seed(&tasks, 2, "");

            for flags in [&[][..], &["--dry-run"], &["--force"]] {
                let (ok, output) = set(tmp.path(), scope, field, value, flags);
                assert_eq!(ok, flags == ["--force"], "{scope} {field} {flags:?}: {output}");
                assert!(output.contains("ENG-2") && output.contains(removed), "{scope} {field} {flags:?}: {output}");
                assert!(!output.contains("ENG-1"), "{scope} {field} {flags:?}: {output}");
            }
        }
    }
}

#[test]
fn malformed_ticket_still_blocks() {
    let (tmp, tasks) = workspace();
    fs::write(tasks.join("ENG/2.yml"), format!("{DELETED}title: [broken\n")).unwrap();
    let (ok, output) = set(tmp.path(), "--project=ENG", "issue.states", "Todo,Done", &["--force"]);
    assert!(!ok && output.contains("2.yml"), "{output}");
    assert!(!tasks.join("ENG/config.yml").exists());
}

#[test]
fn restore_names_the_removed_value() {
    for ((field, value, removed), kind) in REMOVALS.into_iter().zip(["status", "task type", "priority"]) {
        let (tmp, tasks) = workspace();
        let (ok, output) = set(tmp.path(), "--project=ENG", field, value, &[]);
        assert!(ok, "{output}");
        let (ok, output) = silent_in(tmp.path()).text(&["task", "restore", "ENG-1"]);
        assert!(!ok, "{field}: {output}");
        assert!(output.contains(&format!("stored {kind} is invalid")) && output.contains(removed), "{field}: {output}");
        assert!(fs::read_to_string(tasks.join("ENG/1.yml")).unwrap().contains("deleted_at"));
    }
}

#[test]
fn rest_ignores_deleted_tickets_and_names_the_others() {
    for scope in [serde_json::json!({"project": "ENG"}), serde_json::json!({"global": true})] {
        let (_tmp, tasks) = workspace();
        let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());
        let mut api = lotar::api_server::ApiServer::new();
        lotar::routes::initialize(&mut api);
        let mut body = scope.clone();
        body["values"] = REMOVALS.iter().map(|(field, value, _)| (field.to_string(), serde_json::json!(value))).collect::<serde_json::Map<_, _>>().into();
        let post = || {
            let response = api.handle_request(&lotar::api_server::HttpRequest {
                method: "POST".into(),
                path: "/api/config/set".into(),
                query: Default::default(),
                headers: Default::default(),
                body: serde_json::to_vec(&body).unwrap(),
            });
            (response.status, String::from_utf8_lossy(&response.body).into_owned())
        };

        seed(&tasks, 2, "");
        let (status, text) = post();
        assert_eq!(status, 400, "{scope}: {text}");
        assert!(text.contains("ENG-2") && !text.contains("ENG-1"), "{scope}: {text}");

        seed(&tasks, 2, DELETED);
        let (status, text) = post();
        assert_eq!(status, 200, "{scope}: {text}");
        assert!(!text.contains("ENG-"), "{scope}: {text}");
    }
}
