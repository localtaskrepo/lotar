use jiff::civil::Date;
use lotar::utils::time;
use serde_json::Value;

use crate::common;
use common::TestFixtures;

fn ymd_string(days_from_today: i64) -> String {
    let d = time::local_today() + time::days(days_from_today);
    d.strftime("%Y-%m-%d").to_string()
}

#[test]
fn parse_shortcuts_and_offsets() {
    let fixtures = TestFixtures::new();
    let temp_dir = fixtures.temp_dir.path();

    // Create a task so ID 1 exists
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(temp_dir).arg("add").arg("Task for due-date parsing").assert().success();

    // today
    let mut cmd = crate::common::lotar_cmd().unwrap();
    let out = cmd.current_dir(temp_dir).arg("due-date").arg("1").arg("today").arg("--format=json").assert().success().get_output().stdout.clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["new_due_date"], Value::String(ymd_string(0)));

    // in 3 days
    let mut cmd = crate::common::lotar_cmd().unwrap();
    let out = cmd.current_dir(temp_dir).arg("due-date").arg("1").arg("in 3 days").arg("--format=json").assert().success().get_output().stdout.clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["new_due_date"], Value::String(ymd_string(3)));

    // +2w
    let mut cmd = crate::common::lotar_cmd().unwrap();
    let out = cmd.current_dir(temp_dir).arg("due-date").arg("1").arg("+2w").arg("--format=json").assert().success().get_output().stdout.clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["new_due_date"], Value::String(ymd_string(14)));

    // next business day
    let mut cmd = crate::common::lotar_cmd().unwrap();
    let out = cmd.current_dir(temp_dir).arg("due-date").arg("1").arg("next business day").arg("--format=json").assert().success().get_output().stdout.clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    // result should be >= tomorrow but skip weekend specifics by just ensuring it's not in the past
    let new_date = v["new_due_date"].as_str().unwrap();
    let today = time::local_today();
    let parsed = Date::strptime("%Y-%m-%d", new_date).unwrap();
    assert!(parsed >= today);

    // +2bd
    let mut cmd = crate::common::lotar_cmd().unwrap();
    let out = cmd.current_dir(temp_dir).arg("due-date").arg("1").arg("+2bd").arg("--format=json").assert().success().get_output().stdout.clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    let new_date = v["new_due_date"].as_str().unwrap();
    let parsed = Date::strptime("%Y-%m-%d", new_date).unwrap();
    assert!(parsed >= today);
}

#[test]
fn parse_weekday_phrases() {
    let fixtures = TestFixtures::new();
    let temp_dir = fixtures.temp_dir.path();

    // Create a task so ID 1 exists
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(temp_dir).arg("add").arg("Task for weekday phrases").assert().success();

    for phrase in ["this friday", "by fri", "fri", "next week monday"] {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        let out = cmd.current_dir(temp_dir).arg("due-date").arg("1").arg(phrase).arg("--format=json").assert().success().get_output().stdout.clone();
        let v: Value = serde_json::from_slice(&out).unwrap();
        let new_date = v["new_due_date"].as_str().unwrap();
        // Ensure it's a valid YYYY-MM-DD and in the future; on a Friday "this" and "by" mean today
        let parsed = Date::strptime("%Y-%m-%d", new_date).unwrap();
        let today = time::local_today();
        let may_be_today = phrase.starts_with("this ") || phrase.starts_with("by ");
        assert!(parsed > today || (may_be_today && parsed == today), "{phrase}: {parsed}, today {today}");
    }
}

#[test]
fn parse_rfc3339_and_local_datetime() {
    let fixtures = TestFixtures::new();
    let temp_dir = fixtures.temp_dir.path();

    // Create a task so ID 1 exists
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(temp_dir).arg("add").arg("Task for datetime parsing").assert().success();

    // RFC3339 with Z
    let mut cmd = crate::common::lotar_cmd().unwrap();
    let out =
        cmd.current_dir(temp_dir).arg("due-date").arg("1").arg("2025-12-31T10:00:00Z").arg("--format=json").assert().success().get_output().stdout.clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    let s = v["new_due_date"].as_str().unwrap();
    // Should be RFC3339
    assert!(s.contains('T') && (s.ends_with('Z') || s.contains('+') || s.contains('-')));

    // Local datetime
    let mut cmd = crate::common::lotar_cmd().unwrap();
    let out = cmd.current_dir(temp_dir).arg("due-date").arg("1").arg("2025-12-31 09:30").arg("--format=json").assert().success().get_output().stdout.clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    let s = v["new_due_date"].as_str().unwrap();
    assert!(s.contains('T'));
}

#[test]
fn list_overdue_and_due_soon_filters() {
    let fixtures = TestFixtures::new();
    let temp_dir = fixtures.temp_dir.path();

    // Create tasks with due dates
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(temp_dir).arg("add").arg("Past due task").arg("--due=2000-01-01").assert().success();

    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(temp_dir).arg("add").arg("Due this week").arg("--due=+3d").assert().success();

    // Overdue should find the first task
    let mut cmd = crate::common::lotar_cmd().unwrap();
    let result = cmd.current_dir(temp_dir).arg("list").arg("due:overdue").arg("--format=json").assert().success();
    let output = String::from_utf8_lossy(&result.get_output().stdout).to_string();
    let json: Value = serde_json::from_str(&output).unwrap();
    let tasks = json["tasks"].as_array().unwrap();
    assert!(tasks.iter().any(|t| t["title"] == "Past due task"));

    // Due soon should find the second task
    let mut cmd = crate::common::lotar_cmd().unwrap();
    let result = cmd.current_dir(temp_dir).arg("list").arg("due_within:7").arg("--format=json").assert().success();
    let output = String::from_utf8_lossy(&result.get_output().stdout).to_string();
    let json: Value = serde_json::from_str(&output).unwrap();
    let tasks = json["tasks"].as_array().unwrap();
    assert!(tasks.iter().any(|t| t["title"] == "Due this week"));
}

/// DEV-2141: `weekdays` is not weeks and `decades` is not days, and a refused date saves nothing.
#[test]
fn a_word_that_only_starts_like_a_unit_is_refused_and_saves_nothing() {
    let fixtures = TestFixtures::new();
    let dir = fixtures.temp_dir.path();
    let lotar = |args: &[&str]| common::lotar_cmd().unwrap().current_dir(dir).args(args).output().unwrap();
    let refused = |args: &[&str], message: &str| {
        let out = lotar(args);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && stderr.contains(message), "{args:?}: {stderr}");
    };
    assert!(lotar(&["add", "Seeded", "--due", "2030-01-02"]).status.success());

    for text in ["in 3 weekdays", "+3 weekdays", "3 weekdays ago", "in 3 decades", "in 2 dozen", "+3 businessfoo"] {
        refused(&["due-date", "1", text], "Invalid date");
        refused(&["add", "Second", "--due", text], "Invalid date");
        refused(&["sprint", "create", "--label", "Refused", "--starts-at", text], "Invalid date");
    }
    for option in ["--since", "--until"] {
        for text in ["3 weekdays", "3 decades"] {
            refused(&["stats", "changed", option, text], &format!("Invalid {option} value: '{text}'"));
        }
    }

    let tasks: Value = serde_json::from_slice(&lotar(&["list", "--format=json"]).stdout).unwrap();
    let dues: Vec<_> = tasks["tasks"].as_array().unwrap().iter().map(|task| task["due_date"].as_str()).collect();
    assert_eq!(dues, [Some("2030-01-02")], "{tasks}");
    let sprints: Value = serde_json::from_slice(&lotar(&["sprint", "list", "--format=json"]).stdout).unwrap();
    assert_eq!(sprints["sprints"].as_array().map(Vec::len), Some(0), "{sprints}");
}
