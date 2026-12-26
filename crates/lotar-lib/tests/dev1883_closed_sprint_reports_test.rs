//! DEV-1883: velocity, review, stats and summary of a closed sprint count its
//! tickets as they were at the close, like its burndown.

use crate::common::cli::{Run, silent_in};
use jiff::Timestamp;
use lotar::config::types::{GlobalConfig, ResolvedConfig};
use lotar::services::sprint_metrics::SprintBurndownMetric;
use lotar::services::sprint_reports::{SprintTaskMetrics, compute_sprint_burndown, compute_sprint_review, compute_sprint_stats, compute_sprint_summary};
use lotar::services::sprint_service::{SprintRecord, SprintService};
use lotar::services::sprint_velocity::{VelocityEntry, VelocityOptions, compute_velocity};
use lotar::storage::manager::Storage;
use serde_json::Value;
use std::fs;
use tempfile::TempDir;

const NOW: &str = "2026-12-24T12:00:00Z";
const IN_SPRINT: &str = "2026-06-03T10:00:00Z";
/// The day of the close, an hour after it.
const LATER: &str = "2026-06-05T18:00:00Z";
const CLOSED: &str = "  closed_at: 2026-06-05T17:00:00Z\n";

fn change(at: &str, field: &str, old: &str, new: &str) -> String {
    format!("- at: {at}\n  changes:\n  - field: {field}\n    old: {old}\n    new: {new}\n")
}

fn ticket(status: &str, effort: &str, modified: &str, history: &[String]) -> String {
    let history = if history.is_empty() { String::new() } else { format!("history:\n{}", history.concat()) };
    format!("title: T\npriority: Medium\ntype: Feature\ncreated: 2026-06-01T00:00:00Z\nmodified: {modified}\nstatus: {status}\neffort: {effort}\n{history}")
}

/// 1 done in the sprint, 2 blocked at the close and done later, 3 reopened
/// later, 4 re-estimated and reassigned later, 5 done without any history.
fn tickets() -> Vec<String> {
    let mut re_estimated = ticket("Todo", "8pt", LATER, &[change(LATER, "effort", "1pt", "8pt"), change(LATER, "assignee", "ana", "bob")]);
    re_estimated.push_str("assignee: bob\n");
    vec![
        ticket("Done", "3pt", IN_SPRINT, &[change(IN_SPRINT, "status", "Todo", "Done")]),
        ticket("Done", "5pt", LATER, &[change(IN_SPRINT, "status", "Todo", "Stuck"), change(LATER, "status", "Stuck", "Done")]),
        ticket("Todo", "4h", LATER, &[change(IN_SPRINT, "status", "Todo", "Done"), change(LATER, "status", "Done", "Todo")]),
        re_estimated,
        ticket("Done", "2h", IN_SPRINT, &[]),
    ]
}

fn write_sprint(tmp: &TempDir, id: u32, start: &str, end: &str, closed: &str, tasks: &[u32]) {
    let tasks: String = tasks.iter().map(|task| format!("  - id: DEMO-{task}\n")).collect();
    let sprint = format!("plan:\n  label: S{id}\n  starts_at: {start}\n  ends_at: {end}\nactual:\n  started_at: {start}\n{closed}tasks:\n{tasks}");
    fs::write(tmp.path().join(format!(".tasks/@sprints/{id}.yml")), sprint).unwrap();
}

fn workspace(closed: &str, tickets: &[String]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::create_dir_all(tasks_dir.join("@sprints")).unwrap();
    let config = "default:\n  project: DEMO\nissue:\n  states: [Todo, Stuck, Done]\n  blocked_states: [Stuck]\n";
    fs::write(tasks_dir.join("config.yml"), config).unwrap();
    for (index, ticket) in tickets.iter().enumerate() {
        fs::write(tasks_dir.join(format!("DEMO/{}.yml", index + 1)), ticket).unwrap();
    }
    let ids: Vec<u32> = (1..=tickets.len() as u32).collect();
    write_sprint(&tmp, 1, "2026-06-01T00:00:00Z", "2026-06-05T00:00:00Z", closed, &ids);
    tmp
}

struct Reports {
    _tmp: TempDir,
    _tz: crate::common::env_mutex::EnvVarGuard,
    storage: Storage,
    config: ResolvedConfig,
    now: Timestamp,
}

impl Reports {
    fn new(tmp: TempDir) -> Self {
        let storage = Storage::new(&tmp.path().join(".tasks"));
        let tz = crate::common::env_mutex::EnvVarGuard::set("TZ", "UTC");
        Self { _tmp: tmp, _tz: tz, storage, config: ResolvedConfig::from_global(GlobalConfig::default()), now: NOW.parse().unwrap() }
    }

    fn record(&self, id: u32) -> SprintRecord {
        SprintService::get(&self.storage, id).unwrap()
    }

    fn velocity(&self, id: u32, metric: SprintBurndownMetric) -> VelocityEntry {
        let options = VelocityOptions { limit: 10, include_active: true, metric };
        let computed = compute_velocity(&self.storage, &[self.record(id)], &self.config, &options, self.now);
        computed.entries.into_iter().next().unwrap()
    }

    /// Remaining tasks, points and hours on the burndown's last day.
    fn burndown_end(&self, id: u32) -> (usize, f64, f64) {
        let context = compute_sprint_burndown(&self.storage, &self.record(id), &self.config, self.now).unwrap();
        let last = context.computation.series.last().unwrap();
        (last.remaining_tasks, last.remaining_points.unwrap_or(0.0), last.remaining_hours.unwrap_or(0.0))
    }
}

/// Done and total tasks, points and hours.
fn counts(metrics: &SprintTaskMetrics) -> [f64; 6] {
    [metrics.done_tasks as f64, metrics.total_tasks as f64, metrics.done_points, metrics.total_points, metrics.done_hours, metrics.total_hours]
}

fn statuses(metrics: &SprintTaskMetrics) -> Vec<(&str, usize, bool)> {
    metrics.status_breakdown.iter().map(|row| (row.status.as_str(), row.count, row.done)).collect()
}

fn assert_matches_burndown(reports: &Reports, metrics: &SprintTaskMetrics) {
    let remaining = (metrics.remaining_tasks_count(), metrics.remaining_points(), metrics.remaining_hours());
    assert_eq!(remaining, reports.burndown_end(1));
}

const AT_CLOSE: [f64; 6] = [3.0, 5.0, 3.0, 9.0, 6.0, 6.0];
const TODAY: [f64; 6] = [3.0, 5.0, 8.0, 16.0, 2.0, 6.0];

#[test]
fn closed_sprint_review_shows_the_tickets_at_the_close() {
    let reports = Reports::new(workspace(CLOSED, &tickets()));
    let metrics = compute_sprint_review(&reports.storage, &reports.record(1), &reports.config, reports.now).metrics;
    assert_eq!(counts(&metrics), AT_CLOSE);
    assert_eq!(statuses(&metrics), [("Done", 3, true), ("Stuck", 1, false), ("Todo", 1, false)]);
    let remaining: Vec<_> = metrics.remaining_tasks.iter().map(|task| (task.id.as_str(), task.status.as_str(), task.assignee.as_deref())).collect();
    assert_eq!(remaining, [("DEMO-2", "Stuck", None), ("DEMO-4", "Todo", Some("ana"))]);
    assert_matches_burndown(&reports, &metrics);
}

#[test]
fn closed_sprint_stats_count_the_tickets_at_the_close() {
    let reports = Reports::new(workspace(CLOSED, &tickets()));
    let metrics = compute_sprint_stats(&reports.storage, &reports.record(1), &reports.config, reports.now).metrics;
    assert_eq!(counts(&metrics), AT_CLOSE);
    assert_matches_burndown(&reports, &metrics);
}

#[test]
fn closed_sprint_summary_counts_the_tickets_at_the_close() {
    let reports = Reports::new(workspace(CLOSED, &tickets()));
    let metrics = compute_sprint_summary(&reports.storage, &reports.record(1), &reports.config, reports.now).metrics;
    assert_eq!(counts(&metrics), AT_CLOSE);
    let blocked: Vec<_> = metrics.blocked_tasks.iter().map(|task| task.id.as_str()).collect();
    assert_eq!(blocked, ["DEMO-2"]);
    assert_matches_burndown(&reports, &metrics);
}

#[test]
fn closed_sprint_velocity_counts_the_tickets_at_the_close() {
    let reports = Reports::new(workspace(CLOSED, &tickets()));
    let metrics = [SprintBurndownMetric::Tasks, SprintBurndownMetric::Points, SprintBurndownMetric::Hours];
    let end = reports.burndown_end(1);
    for (index, (metric, remaining)) in metrics.into_iter().zip([end.0 as f64, end.1, end.2]).enumerate() {
        let entry = reports.velocity(1, metric);
        assert_eq!([entry.completed, entry.committed], AT_CLOSE[index * 2..index * 2 + 2], "{metric:?}");
        assert_eq!(entry.committed - entry.completed, remaining, "{metric:?}");
    }
}

/// Overdue, as its planned end has passed; also what a reopen leaves.
#[test]
fn sprint_without_a_close_counts_the_tickets_as_they_are_now() {
    let reports = Reports::new(workspace("", &tickets()));
    let metrics = compute_sprint_stats(&reports.storage, &reports.record(1), &reports.config, reports.now).metrics;
    assert_eq!(counts(&metrics), TODAY);
    assert_eq!(statuses(&metrics), [("Done", 3, true), ("Todo", 2, false)]);
    let entry = reports.velocity(1, SprintBurndownMetric::Points);
    assert_eq!([entry.completed, entry.committed], TODAY[2..4]);
}

#[test]
fn ticket_finished_in_a_later_sprint_counts_as_completed_only_there() {
    let finished = "2026-06-10T10:00:00Z";
    let tmp = workspace(CLOSED, &[ticket("Done", "3pt", finished, &[change(finished, "status", "Todo", "Done")])]);
    write_sprint(&tmp, 2, "2026-06-08T00:00:00Z", "2026-06-12T00:00:00Z", "  closed_at: 2026-06-12T17:00:00Z\n", &[1]);
    let reports = Reports::new(tmp);
    let completed = [1, 2].map(|id| reports.velocity(id, SprintBurndownMetric::Points).completed);
    assert_eq!(completed, [0.0, 3.0]);
}

/// Edited after the close: its last edit before that, else its creation, is
/// the estimate, as in the burndown.
#[test]
fn ticket_without_history_keeps_the_burndown_estimate() {
    let created_later = ticket("Done", "3pt", LATER, &[]).replace("created: 2026-06-01T00:00:00Z", &format!("created: {LATER}"));
    let reports = Reports::new(workspace(CLOSED, &[ticket("Done", "2pt", LATER, &[]), created_later]));
    let metrics = compute_sprint_review(&reports.storage, &reports.record(1), &reports.config, reports.now).metrics;
    assert_eq!(counts(&metrics), [1.0, 2.0, 2.0, 5.0, 0.0, 0.0]);
    assert_matches_burndown(&reports, &metrics);
}

#[test]
fn cli_reports_agree_and_a_reopened_sprint_counts_the_current_status() {
    let tmp = workspace(CLOSED, &tickets());
    let run = |args: &[&str]| silent_in(tmp.path()).env("TZ", "UTC").env_remove("LOTAR_TASKS_DIR").stdout_ok(args);
    let json = |args: &[&str]| serde_json::from_str::<Value>(&run(&[&["--format", "json"], args].concat())).unwrap();
    let done_points = || {
        let points = |report: &str| json(&["sprint", report, "1"])["metrics"]["points"]["done"].as_f64().unwrap();
        let velocity = json(&["sprint", "velocity", "--include-active", "--metric", "points"]);
        [points("stats"), points("summary"), velocity["entries"][0]["completed"].as_f64().unwrap()]
    };
    assert_eq!(done_points(), [3.0; 3]);
    run(&["sprint", "update", "1", "--actual-closed-at", ""]);
    assert_eq!(done_points(), [8.0; 3]);
}
