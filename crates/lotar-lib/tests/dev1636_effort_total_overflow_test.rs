//! DEV-1636: a total of valid efforts that is too large for a number is
//! capped at the largest one, never `null`, and `stats effort` says so.

use crate::common::cli::{Run, silent_in};
use serde_json::{Value, json};
use std::fs;
use tempfile::TempDir;

/// Two closed sprints; every effort is a done ticket in both of them.
fn workspace(efforts: &[&str]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::create_dir_all(tasks_dir.join("@sprints")).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\nissue:\n  states: [Todo, Done]\ncustom_fields: [estimate]\n").unwrap();
    for id in 1..=2 {
        let window = |start: &str, end: &str| format!("  {start}: 2024-05-01T09:00:00Z\n  {end}: 2024-05-03T17:00:00Z\n");
        let tasks: String = (1..=efforts.len()).map(|task| format!("  - id: DEMO-{task}\n")).collect();
        let sprint = format!("plan:\n  label: S{id}\n{}actual:\n{}tasks:\n{tasks}", window("starts_at", "ends_at"), window("started_at", "closed_at"));
        fs::write(tasks_dir.join(format!("@sprints/{id}.yml")), sprint).unwrap();
    }
    for (index, effort) in efforts.iter().enumerate() {
        let estimate = effort.trim_end_matches(char::is_alphabetic);
        let task = format!(
            "title: T\nstatus: Done\npriority: Medium\ntype: Feature\ncreated: 2024-05-01T09:00:00Z\nmodified: 2024-05-02T09:00:00Z\neffort: {effort}\ncustom_fields:\n  estimate: '{estimate}'\n"
        );
        fs::write(tasks_dir.join(format!("DEMO/{}.yml", index + 1)), task).unwrap();
    }
    tmp
}

fn text(tmp: &TempDir, args: &[&str]) -> String {
    silent_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").stdout_ok(args)
}

fn json_of(tmp: &TempDir, args: &[&str]) -> Value {
    let out = text(tmp, &[&["--format", "json"], args].concat());
    serde_json::from_str(&out).unwrap_or_else(|err| panic!("{err}: {out}"))
}

#[test]
fn stats_effort_caps_a_total_that_is_too_large_and_says_so() {
    for (effort, capped, other) in [("1e308pt", "points", "hours"), ("1e308h", "hours", "points")] {
        let tmp = workspace(&[effort, effort]);
        for unit in [capped, "auto"] {
            let stats = json_of(&tmp, &["stats", "effort", "--by", "status", "--unit", unit]);
            let row = &stats["items"][0];
            assert_eq!(row[capped], json!(f64::MAX), "{stats}");
            assert_eq!(row["capped"], json!([capped]), "{stats}");
            assert!(!stats["items"].to_string().contains("null"), "{stats}");
            let out = text(&tmp, &["stats", "effort", "--by", "status", "--unit", unit]);
            assert!(out.contains("Done (too large, capped)"), "{out}");
        }
        let out = text(&tmp, &["stats", "effort", "--by", "status", "--unit", other]);
        assert!(!out.contains("Done (too large, capped)"), "the shown unit is not capped: {out}");
        assert!(out.trim_end().ends_with(", too large, capped)"), "the note on the other unit says so: {out}");
    }
}

#[test]
fn normal_totals_keep_their_result() {
    let tmp = workspace(&["1.5h", "1d", "3pt", "1e308pt"]);
    let stats = json_of(&tmp, &["stats", "effort", "--by", "status"]);
    let row = &stats["items"][0];
    assert_eq!((&row["hours"], &row["points"], &row["tasks"]), (&json!(9.5), &json!(1e308), &json!(4)), "{stats}");
    assert!(row.get("capped").is_none(), "{stats}");
}

#[test]
fn list_sums_are_capped() {
    let tmp = workspace(&["1e308pt", "1e308pt"]);
    let list = json_of(&tmp, &["list", "--sum", "effort", "--sum", "estimate"]);
    assert_eq!((&list["sums"][0]["points"], &list["sums"][1]["total"]), (&json!(f64::MAX), &json!(f64::MAX)), "{list}");
    let out = text(&tmp, &["list", "--sum", "effort"]);
    assert!(out.contains("Sum of effort: 1797693134862315"), "{out}");
}

#[test]
fn sprint_totals_are_capped() {
    for (effort, metric) in [("1e308pt", "points"), ("1e308h", "hours")] {
        let tmp = workspace(&[effort, effort]);
        let summary = json_of(&tmp, &["sprint", "summary", "1"]);
        assert_eq!(summary["metrics"][metric]["committed"], json!(f64::MAX), "{summary}");
        assert_eq!(summary["metrics"][metric]["done"], json!(f64::MAX), "{summary}");

        let burndown = json_of(&tmp, &["sprint", "burndown", "1", "--metric", metric]);
        assert_eq!(burndown["totals"][metric], json!(f64::MAX), "{burndown}");
        let remaining = &burndown["series"][0][format!("remaining_{metric}")];
        assert!(remaining.is_number(), "{burndown}");

        let velocity = json_of(&tmp, &["sprint", "velocity", "--metric", metric]);
        assert_eq!(velocity["entries"][0]["completed"], json!(f64::MAX), "{velocity}");
        assert!(velocity["average_velocity"].is_number(), "{velocity}");
    }
}
