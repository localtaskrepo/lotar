//! DEV-2193: a done, waiting or blocked status counts in every letter case,
//! also with non-English letters.

use crate::common::cli::{Run, silent_in};
use std::path::Path;

const STATUSES: [&str; 7] = ["Todo", "Ärger", "ärger", "Öd", "öd", "Örs", "örs"];

fn write(root: &Path, file: &str, content: &str) {
    let path = root.join(".tasks").join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// One ticket per status, TEST-1 onwards, all in sprint 1.
fn workspace(root: &Path, extra: &str) {
    let states = "issue:\n  states: [Todo, Ärger, Öd, Örs]\n  waiting_states: [Ärger]\n  blocked_states: [Öd]\n";
    write(root, "config.yml", &format!("default:\n  project: TEST\n  reporter: mallox\nauto.identity: false\n{states}{extra}"));
    let mut entries = String::new();
    for (index, status) in STATUSES.iter().enumerate() {
        let number = index + 1;
        let dates = "created: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n";
        write(root, &format!("TEST/{number}.yml"), &format!("title: T\nstatus: {status}\nassignee: mallox\npriority: Low\ntype: Bug\n{dates}"));
        entries.push_str(&format!("  - id: TEST-{number}\n"));
    }
    write(root, "@sprints/1.yml", &format!("plan:\n  label: One\ntasks:\n{entries}"));
}

fn ids(tasks: &serde_json::Value) -> Vec<String> {
    let mut ids: Vec<String> = tasks.as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap().to_string()).collect();
    ids.sort();
    ids
}

#[test]
fn a_status_has_its_role_in_every_letter_case() {
    // The done status inferred as the last one, and listed.
    for extra in ["", "  done_states: [Örs]\n"] {
        let temp = crate::common::temp_dir();
        let root = temp.path();
        workspace(root, extra);
        let listed = |filter: &str| ids(&silent_in(root).json_ok(&["--format", "json", "list", filter])["tasks"]);

        assert_eq!(listed("has:open"), ["TEST-1", "TEST-2", "TEST-3", "TEST-4", "TEST-5"], "{extra}");
        assert_eq!(listed("has:waiting"), ["TEST-2", "TEST-3"], "{extra}");
        assert_eq!(listed("has:on_hold"), ["TEST-2", "TEST-3", "TEST-4", "TEST-5"], "{extra}");

        let summary = silent_in(root).json_ok(&["--format", "json", "sprint", "summary", "1"]);
        assert_eq!(ids(&summary["blocked_tasks"]), ["TEST-4", "TEST-5"], "{summary}");
        assert_eq!(summary["metrics"]["tasks"]["done"], 2, "{summary}");
    }
}

#[test]
fn the_waiting_count_has_every_letter_case() {
    let temp = crate::common::temp_dir();
    workspace(temp.path(), "");
    let event = lotar::services::status_feed::waiting_for_you([temp.path().join(".tasks").as_path()], |_, _| true);
    assert_eq!((event.count, event.statuses), (2, vec!["Ärger".to_string()]));
}

#[test]
fn a_status_list_refuses_the_same_status_in_another_letter_case() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    workspace(root, "");
    for field in ["issue.done_states", "issue.waiting_states"] {
        let output = silent_in(root).args(["config", "set", field, "Örs, örs"]).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success() && stderr.contains("Duplicate"), "{field}: {stderr}");
    }
}
