//! DEV-1797: days and weeks in a sprint's `length` and `overdue_after` are
//! calendar days in the machine's time zone, so a clock change in between
//! doesn't move the end; hours are elapsed time.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use lotar::services::sprint_status::derive_status;
use lotar::storage::sprint::{Sprint, SprintPlan};
use std::fs;

/// The computed end of a sprint with this YAML, as the CLI in Berlin prints it.
fn computed_end(sprint: &str) -> String {
    let tmp = crate::common::temp_dir();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("@sprints")).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
    fs::write(tasks_dir.join("@sprints/1.yml"), sprint).unwrap();
    let mut lotar = silent_in(tmp.path());
    lotar.env_remove("LOTAR_TASKS_DIR").env("TZ", "Europe/Berlin");
    let shown = lotar.json_ok(&["--format", "json", "sprint", "show", "1"]);
    shown["sprint"]["computed_end"].as_str().unwrap().to_string()
}

#[test]
fn length_ends_at_the_same_local_time_across_a_clock_change() {
    for (start, length, end) in [
        // Autumn: back an hour on 2026-10-25. Local midnight of 2 November.
        ("2026-10-19", "2w", "2026-11-01T23:00:00+00:00"),
        ("2026-10-19", "14d", "2026-11-01T23:00:00+00:00"),
        ("2026-10-19 09:00", "2w", "2026-11-02T08:00:00+00:00"),
        // Spring: forward an hour on 2026-03-29. Local midnight of 6 April.
        ("2026-03-23", "2w", "2026-04-05T22:00:00+00:00"),
        ("2026-03-23 09:00", "14 days", "2026-04-06T07:00:00+00:00"),
        // No clock change.
        ("2026-06-01", "2w", "2026-06-14T22:00:00+00:00"),
    ] {
        assert_eq!(computed_end(&format!("plan:\n  starts_at: {start}\n  length: {length}\n")), end, "planned {start} + {length}");
        // A started sprint counts from its actual start.
        let started = format!("plan:\n  starts_at: 2026-01-05\n  length: {length}\nactual:\n  started_at: {start}\n");
        assert_eq!(computed_end(&started), end, "started {start} + {length}");
    }
}

#[test]
fn overdue_after_counts_days_by_the_calendar_and_hours_by_the_clock() {
    let _tz = EnvVarGuard::set("TZ", "Europe/Berlin");
    for (end, grace, overdue_at) in [
        ("2026-10-25", "1d", "2026-10-25T23:00:00Z"),
        ("2026-10-25", "24h", "2026-10-25T22:00:00Z"),
        ("2026-03-29", "1d", "2026-03-29T22:00:00Z"),
        ("2026-03-29", "24h", "2026-03-29T23:00:00Z"),
    ] {
        let plan = SprintPlan { ends_at: Some(end.to_string()), overdue_after: Some(grace.to_string()), ..SprintPlan::default() };
        let status = derive_status(&Sprint { plan: Some(plan), ..Sprint::default() }, jiff::Timestamp::now());
        assert_eq!(status.overdue_at, Some(overdue_at.parse().unwrap()), "{end} + {grace}");
    }
}
