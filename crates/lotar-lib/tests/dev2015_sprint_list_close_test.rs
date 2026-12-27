//! DEV-2015: `sprint list` ends a closed sprint's window at its recorded close.

use crate::common::cli::{Run, silent_in};
use crate::common::temp_dir;
use serde_json::Value;
use std::fs;
use tempfile::TempDir;

const PLAN: &str = "plan:\n  starts_at: 2026-06-01\n  ends_at: 2026-06-15\n";
const LENGTH: &str = "plan:\n  starts_at: 2026-06-01\n  length: 2w\n";

fn workspace(sprint: &str) -> TempDir {
    let tmp = temp_dir();
    let sprints = tmp.path().join(".tasks/@sprints");
    fs::create_dir_all(&sprints).unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: DEMO\n").unwrap();
    fs::write(sprints.join("1.yml"), sprint).unwrap();
    tmp
}

fn lotar(tmp: &TempDir) -> assert_cmd::Command {
    let mut cmd = silent_in(tmp.path());
    cmd.env_remove("LOTAR_TASKS_DIR").env("TZ", "UTC");
    cmd
}

/// The row of the only sprint in the text list, and its JSON.
fn listed(tmp: &TempDir) -> (String, Value) {
    let text = lotar(tmp).stdout_ok(&["sprint", "list"]);
    let row = text.lines().find(|line| line.trim_start().starts_with("#1 ")).unwrap_or_else(|| panic!("{text}")).to_string();
    let json = lotar(tmp).json_ok(&["--format", "json", "sprint", "list"]);
    (row, json["sprints"][0].clone())
}

#[test]
fn a_closed_sprint_ends_at_its_close() {
    for (closed_at, shown) in
        [("2026-06-03T17:30:00Z", "Jun 1 -> Jun 3 17:30 "), ("2026-06-20T09:00:00Z", "Jun 1 -> Jun 20 09:00 "), ("2026-06-03", "Jun 1 -> Jun 3 ")]
    {
        for plan in [PLAN, LENGTH] {
            let tmp = workspace(&format!("{plan}actual:\n  started_at: 2026-06-01\n  closed_at: {closed_at}\n"));
            let (row, json) = listed(&tmp);
            assert!(row.contains("[complete]") && row.contains(shown), "{closed_at}: {row}");
            assert_eq!(json["closed_at"], closed_at, "{json}");
            assert_eq!(json["computed_end"], "2026-06-15T00:00:00+00:00", "the planned end stays: {json}");
            let ends_at = if plan == PLAN { "2026-06-15" } else { "2026-06-15T00:00:00+00:00" };
            assert_eq!(json["ends_at"], ends_at, "the planned end stays: {json}");
        }
    }
}

#[test]
fn a_reopened_sprint_ends_at_its_planned_end_again() {
    let tmp = workspace(&format!("{PLAN}actual:\n  started_at: 2026-06-01\n  closed_at: 2026-06-03T17:30:00Z\n"));
    assert_eq!(listed(&tmp).1["closed_at"], "2026-06-03T17:30:00Z");
    lotar(&tmp).stdout_ok(&["sprint", "update", "1", "--actual-closed-at", ""]);
    let (row, json) = listed(&tmp);
    assert!(row.contains("[overdue]") && row.contains("Jun 1 -> Jun 15 "), "{row}");
    assert!(json.get("closed_at").is_none(), "{json}");
}

#[test]
fn an_open_sprint_ends_at_its_planned_end() {
    let pending = "plan:\n  starts_at: 2096-06-01\n  ends_at: 2096-06-15\n";
    for (sprint, status) in [
        (pending.to_string(), "[pending]"),
        (format!("{pending}actual:\n  started_at: 2026-06-01\n"), "[active]"),
        (format!("{PLAN}actual:\n  started_at: 2026-06-01\n"), "[overdue]"),
        // A close that can't be read doesn't close the sprint.
        (format!("{PLAN}actual:\n  started_at: 2026-06-01\n  closed_at: someday\n"), "[overdue!]"),
    ] {
        let (row, json) = listed(&workspace(&sprint));
        assert!(row.contains(status) && row.contains("Jun 1 -> Jun 15 "), "{status}: {row}");
        assert!(json.get("closed_at").is_none(), "{status}: {json}");
    }
}
