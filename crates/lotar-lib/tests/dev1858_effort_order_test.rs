//! DEV-1858: `stats effort` lists the largest groups of the chosen unit
//! first, so `--limit` keeps those.

use crate::common::cli::{Run, silent_in};
use serde_json::Value;
use std::fs;
use tempfile::TempDir;

/// One ticket per assignee and effort; `mia` has both hours and points.
fn workspace() -> TempDir {
    let tmp = TempDir::new().unwrap();
    let project = tmp.path().join(".tasks/DEMO");
    fs::create_dir_all(&project).unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: DEMO\n").unwrap();
    let efforts = [("amy", "1pt"), ("ben", "2pt"), ("cat", "2pt"), ("dan", "1h"), ("eve", "16h"), ("mia", "2h"), ("mia", "9pt"), ("zoe", "40pt")];
    for (index, (assignee, effort)) in efforts.iter().enumerate() {
        let task = format!("title: T\nstatus: Todo\npriority: Medium\ntype: Feature\nassignee: {assignee}\neffort: {effort}\n");
        fs::write(project.join(format!("{}.yml", index + 1)), task).unwrap();
    }
    tmp
}

/// The groups in the order listed, in text and in JSON, which must agree.
fn groups(tmp: &TempDir, unit: &str, limit: &str) -> Vec<String> {
    let args = ["stats", "effort", "--by", "assignee", "--unit", unit, "--limit", limit];
    let run = |args: &[&str]| silent_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").stdout_ok(args);
    let text: Vec<String> = run(&args).lines().filter_map(|line| line.split_whitespace().last()).map(str::to_string).collect();
    let json: Value = serde_json::from_str(&run(&[&["--format", "json"], &args[..]].concat())).unwrap();
    let keys: Vec<String> = json["items"].as_array().unwrap().iter().map(|row| row["key"].as_str().unwrap().to_string()).collect();
    assert_eq!(text, keys, "text and JSON differ for --unit {unit}");
    keys
}

#[test]
fn points_list_the_most_points_first_then_by_key() {
    let tmp = workspace();
    assert_eq!(groups(&tmp, "points", "2"), ["zoe", "mia"]);
    assert_eq!(groups(&tmp, "points", "20"), ["zoe", "mia", "ben", "cat", "amy", "dan", "eve"]);
}

#[test]
fn auto_lists_rows_in_hours_before_rows_in_points() {
    let tmp = workspace();
    assert_eq!(groups(&tmp, "auto", "4"), ["eve", "mia", "dan", "zoe"]);
    assert_eq!(groups(&tmp, "auto", "20"), ["eve", "mia", "dan", "zoe", "ben", "cat", "amy"]);
}

#[test]
fn time_units_list_the_most_hours_first_then_by_key() {
    let tmp = workspace();
    for unit in ["hours", "days", "weeks"] {
        assert_eq!(groups(&tmp, unit, "20"), ["eve", "mia", "dan", "amy", "ben", "cat", "zoe"], "{unit}");
    }
}
