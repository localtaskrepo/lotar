//! DEV-1720: a burndown ends with its sprint, not with the last ticket edit,
//! and its ideal line reaches 0 on the computed end. The sprints here are in
//! UTC, so the days are too.
//! DEV-1956: days after today have an ideal value, but nothing remaining yet.

use crate::common::cli::{Run, silent_in};
use jiff::Timestamp;
use lotar::services::sprint_reports::{SprintBurndownComputation, SprintBurndownContext, compute_sprint_burndown};
use lotar::services::sprint_service::SprintService;
use lotar::storage::manager::Storage;
use serde_json::{Value, json};
use std::fs;
use tempfile::TempDir;

const PLAN: &str = "  starts_at: 2026-06-01T00:00:00Z\n  ends_at: 2026-06-05T00:00:00Z\n";
const STARTED: &str = "  started_at: 2026-06-01T00:00:00Z\n";
const EDITED_LATER: &str = "status: Todo\nmodified: 2026-12-20T00:00:00Z\neffort: 2pt\n";

fn closed(at: &str) -> String {
    format!("{STARTED}  closed_at: {at}\n")
}

fn status_change(at: &str) -> String {
    format!("- at: {at}\n  changes:\n  - field: status\n    old: Todo\n    new: Done\n")
}

fn workspace(plan: &str, actual: &str, tickets: &[&str]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::create_dir_all(tasks_dir.join("@sprints")).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\nissue:\n  states: [Todo, Done]\n").unwrap();
    let mut sprint = format!("plan:\n  label: S\n{plan}actual:\n{actual}tasks:\n");
    for (index, ticket) in tickets.iter().enumerate() {
        let id = index + 1;
        sprint.push_str(&format!("  - id: DEMO-{id}\n"));
        let task = format!("title: T\npriority: Medium\ntype: Feature\ncreated: 2026-06-01T00:00:00Z\n{ticket}");
        fs::write(tasks_dir.join(format!("DEMO/{id}.yml")), task).unwrap();
    }
    fs::write(tasks_dir.join("@sprints/1.yml"), sprint).unwrap();
    tmp
}

fn report(tmp: &TempDir, now: &str) -> SprintBurndownContext {
    let _tz = crate::common::env_mutex::EnvVarGuard::set("TZ", "UTC");
    let storage = Storage::new(&tmp.path().join(".tasks"));
    let record = SprintService::get(&storage, 1).unwrap();
    let now: Timestamp = now.parse().unwrap();
    compute_sprint_burndown(&storage, &record, now).unwrap()
}

fn burndown(tmp: &TempDir, now: &str) -> SprintBurndownComputation {
    report(tmp, now).computation
}

/// One field of every day in the JSON that CLI, REST and MCP share; `None` where it is left out.
fn json_field(tmp: &TempDir, now: &str, field: &str) -> Vec<Option<Value>> {
    let payload = serde_json::to_value(report(tmp, now).payload).unwrap();
    payload["series"].as_array().unwrap().iter().map(|point| point.get(field).cloned()).collect()
}

fn remaining(computation: &SprintBurndownComputation) -> Vec<usize> {
    computation.series.iter().filter_map(|point| point.remaining_tasks).collect()
}

/// The ideal task line, after checking that points and hours follow it.
fn ideal(computation: &SprintBurndownComputation) -> Vec<f64> {
    let line: Vec<f64> = computation.series.iter().map(|point| point.ideal_tasks).collect();
    let share = |value: Option<f64>, total: Option<f64>| value.zip(total).map(|(value, total)| value / total);
    for point in &computation.series {
        let expected = point.ideal_tasks / computation.totals.tasks as f64;
        for actual in [share(point.ideal_points, computation.totals.points), share(point.ideal_hours, computation.totals.hours)].into_iter().flatten() {
            assert!((actual - expected).abs() < 1e-9, "{point:?}");
        }
    }
    line
}

#[test]
fn closed_sprint_ends_on_the_close_day_despite_later_edits() {
    let hours = EDITED_LATER.replace("2pt", "4h");
    let tmp = workspace(PLAN, &closed("2026-06-05T00:00:00Z"), &[EDITED_LATER, EDITED_LATER, &hours, &hours]);
    let result = burndown(&tmp, "2026-12-24T12:00:00Z");
    assert_eq!(ideal(&result), [4.0, 3.0, 2.0, 1.0, 0.0]);
    assert_eq!(result.totals.points, Some(4.0));
    assert_eq!(result.totals.hours, Some(8.0));
    let out = silent_in(tmp.path()).env("TZ", "UTC").env_remove("LOTAR_TASKS_DIR").stdout_ok(&["sprint", "burndown", "1"]);
    assert!(out.contains("Ideal horizon: 4 days"), "{out}");
}

#[test]
fn closed_sprint_keeps_its_values_when_tickets_change_later() {
    let before_close = format!("status: Done\nmodified: 2026-06-03T10:00:00Z\nhistory:\n{}", status_change("2026-06-03T10:00:00Z"));
    let same_day = format!("status: Done\nmodified: 2026-06-05T18:00:00Z\nhistory:\n{}", status_change("2026-06-05T18:00:00Z"));
    let re_estimated = "status: Todo\nmodified: 2026-07-01T00:00:00Z\neffort: 8pt\nhistory:\n- at: 2026-06-02T00:00:00Z\n  changes:\n  - field: effort\n    new: 3pt\n- at: 2026-07-01T00:00:00Z\n  changes:\n  - field: effort\n    old: 3pt\n    new: 8pt\n";
    // Created as Done, so without status history, then edited and commented on.
    let created_done =
        "status: Done\nmodified: 2026-07-01T00:00:00Z\ncomments:\n- date: 2026-06-02T08:00:00Z\n  text: hi\n- date: 2026-07-01T00:00:00Z\n  text: later\n";
    let tmp = workspace(PLAN, &closed("2026-06-05T17:00:00Z"), &[&before_close, &same_day, re_estimated, created_done]);
    let result = burndown(&tmp, "2026-12-24T12:00:00Z");
    assert_eq!(remaining(&result), [4, 3, 2, 2, 2]);
    assert_eq!(result.totals.points, Some(3.0));
}

#[test]
fn sprint_closed_early_ends_above_zero_and_late_stays_at_zero() {
    let early = burndown(&workspace(PLAN, &closed("2026-06-03T12:00:00Z"), &[EDITED_LATER; 4]), "2026-12-24T12:00:00Z");
    assert_eq!(ideal(&early), [4.0, 3.0, 2.0]);
    assert_eq!(early.ideal_days, 4);
    let late = burndown(&workspace(PLAN, &closed("2026-06-07T12:00:00Z"), &[EDITED_LATER; 4]), "2026-12-24T12:00:00Z");
    assert_eq!(ideal(&late), [4.0, 3.0, 2.0, 1.0, 0.0, 0.0, 0.0]);
}

#[test]
fn open_sprint_runs_to_its_end_and_an_overdue_one_to_today() {
    let untouched = "status: Todo\nmodified: 2026-06-01T00:00:00Z\neffort: 2pt\n";
    let length = "  starts_at: 2026-06-01T00:00:00Z\n  length: 4d\n";
    for plan in [PLAN, length] {
        let tmp = workspace(plan, STARTED, &[untouched; 4]);
        let before_end = burndown(&tmp, "2026-06-02T12:00:00Z");
        assert_eq!(ideal(&before_end), [4.0, 3.0, 2.0, 1.0, 0.0]);
        let overdue = burndown(&tmp, "2026-06-07T12:00:00Z");
        assert_eq!(ideal(&overdue), [4.0, 3.0, 2.0, 1.0, 0.0, 0.0, 0.0]);
        assert_eq!(overdue.ideal_days, 4);
    }
}

#[test]
fn without_a_planned_end_the_ideal_aims_at_the_close_or_the_latest_ticket_time() {
    let edited = "status: Todo\nmodified: 2026-06-03T00:00:00Z\n";
    let open = burndown(&workspace("", STARTED, &[edited; 2]), "2026-12-24T12:00:00Z");
    assert_eq!(ideal(&open), [2.0, 1.0, 0.0]);
    let closed = burndown(&workspace("", &closed("2026-06-05T00:00:00Z"), &[EDITED_LATER; 4]), "2026-12-24T12:00:00Z");
    assert_eq!(ideal(&closed), [4.0, 3.0, 2.0, 1.0, 0.0]);
}

#[test]
fn closed_sprint_without_a_start_ends_on_the_close_day_before_its_tickets() {
    let closed = "  closed_at: 2026-05-20T12:00:00Z\n";
    let result = burndown(&workspace("", closed, &[EDITED_LATER]), "2026-12-24T12:00:00Z");
    assert_eq!(result.series.len(), 1);
    assert_eq!(result.series[0].date.date().to_string(), "2026-05-20");
}

/// Two tickets with points and two with hours; the first is done on June 2.
fn mixed_tickets() -> [String; 4] {
    let open = |effort: &str| format!("status: Todo\nmodified: 2026-06-01T00:00:00Z\neffort: {effort}\n");
    let done = format!("status: Done\nmodified: 2026-06-02T10:00:00Z\neffort: 2pt\nhistory:\n{}", status_change("2026-06-02T10:00:00Z"));
    [done, open("2pt"), open("4h"), open("4h")]
}

fn mixed_workspace(actual: &str) -> TempDir {
    let tickets = mixed_tickets();
    workspace(PLAN, actual, &tickets.each_ref().map(String::as_str))
}

#[test]
fn running_sprint_has_nothing_remaining_after_today() {
    let tmp = mixed_workspace(STARTED);
    // The first and the last moment of June 3.
    for now in ["2026-06-03T00:00:00Z", "2026-06-03T23:59:59Z"] {
        assert_eq!(json_field(&tmp, now, "remaining_tasks"), [Some(json!(4)), Some(json!(3)), Some(json!(3)), None, None], "{now}");
        assert_eq!(json_field(&tmp, now, "remaining_points"), [Some(json!(4.0)), Some(json!(2.0)), Some(json!(2.0)), None, None], "{now}");
        assert_eq!(json_field(&tmp, now, "remaining_hours"), [Some(json!(8.0)), Some(json!(8.0)), Some(json!(8.0)), None, None], "{now}");
        assert_eq!(ideal(&burndown(&tmp, now)), [4.0, 3.0, 2.0, 1.0, 0.0], "{now}");
    }
}

#[test]
fn sprint_that_has_not_started_has_only_ideal_values() {
    let tmp = mixed_workspace("  {}\n");
    let now = "2026-05-30T12:00:00Z";
    for field in ["remaining_tasks", "remaining_points", "remaining_hours"] {
        assert_eq!(json_field(&tmp, now, field), vec![None; 5], "{field}");
    }
    assert_eq!(ideal(&burndown(&tmp, now)), [4.0, 3.0, 2.0, 1.0, 0.0]);
}

#[test]
fn closed_and_overdue_sprints_have_a_remaining_value_every_day() {
    let closed = mixed_workspace(&closed("2026-06-04T12:00:00Z"));
    assert_eq!(json_field(&closed, "2026-12-24T12:00:00Z", "remaining_tasks"), [4, 3, 3, 3].map(|left| Some(json!(left))));
    let overdue = mixed_workspace(STARTED);
    assert_eq!(json_field(&overdue, "2026-06-07T12:00:00Z", "remaining_tasks"), [4, 3, 3, 3, 3, 3, 3].map(|left| Some(json!(left))));
}

#[test]
fn text_table_shows_a_dash_for_future_days_below_the_totals() {
    let day = |offset: i64| Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC).date().saturating_add(lotar::utils::time::days(offset));
    let plan = format!("  starts_at: {}\n  ends_at: {}\n", day(-3), day(3));
    let tickets = mixed_tickets();
    let tmp = workspace(&plan, &format!("  started_at: {}\n", day(-3)), &tickets.each_ref().map(String::as_str));
    // Not today or the days next to it: the clock may pass midnight during the test.
    let (past, future) = (day(-2).to_string(), day(2).to_string());
    for (metric, total, left) in [("tasks", "Total tasks: 4", "3"), ("points", "Total points: 4", "2"), ("hours", "Total hours: 8", "8")] {
        let out = silent_in(tmp.path()).env("TZ", "UTC").env_remove("LOTAR_TASKS_DIR").stdout_ok(&["sprint", "burndown", "1", "--metric", metric]);
        let remaining = |day: &str| out.lines().find(|line| line.starts_with(day)).and_then(|line| line.split_whitespace().nth(1));
        assert_eq!(remaining(&past), Some(left), "{out}");
        assert_eq!(remaining(&future), Some("-"), "{out}");
        let line = |start: &str| out.lines().position(|line| line.starts_with(start)).unwrap_or_else(|| panic!("no {start}: {out}"));
        assert_eq!(line(total) + 1, line("Date "), "{out}");
        assert!(line("-----") + 1 == line("20"), "{out}");
    }
}
