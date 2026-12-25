//! DEV-1799: sprint payloads name the dates that were given without a time,
//! so a client in another time zone shows the same days.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use tempfile::TempDir;

/// A workspace with sprints 1, 2, ... of the given YAML.
fn workspace(sprints: &[&str]) -> TempDir {
    let tmp = crate::common::temp_dir();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("@sprints")).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
    for (index, sprint) in sprints.iter().enumerate() {
        fs::write(tasks_dir.join(format!("@sprints/{}.yml", index + 1)), sprint).unwrap();
    }
    tmp
}

const DATES: &str = "plan:\n  starts_at: 2026-12-21\n  ends_at: 2026-12-25\nactual:\n  started_at: 2026-12-22\n  closed_at: 2026-12-24\n";
const TIMES: &str = "plan:\n  starts_at: 2026-12-21T00:00:00+01:00\n  ends_at: 2026-12-25 00:00\n";
const MIXED: &str = "plan:\n  starts_at: 2026-12-21\n  ends_at: 2026-12-25T12:00:00Z\nactual:\n  started_at: 2026-12-21T08:00:00Z\n";
/// The clocks change in both zones between its start and its end.
const LENGTH: &str = "plan:\n  starts_at: 2026-10-20\n  length: 2w\n";
/// The length counts from the actual start, which has a time.
const STARTED: &str = "plan:\n  starts_at: 2026-10-20\n  length: 2w\nactual:\n  started_at: 2026-10-21T08:00:00Z\n";

fn expected() -> [Value; 5] {
    [
        json!({"planned_start": "2026-12-21", "planned_end": "2026-12-25", "actual_start": "2026-12-22", "actual_end": "2026-12-24", "computed_end": "2026-12-25"}),
        Value::Null,
        json!({"planned_start": "2026-12-21"}),
        json!({"planned_start": "2026-10-20", "computed_end": "2026-11-03"}),
        json!({"planned_start": "2026-10-20"}),
    ]
}

#[test]
fn the_sprint_list_names_dates_without_a_time() {
    let tmp = workspace(&[DATES, TIMES, MIXED, LENGTH, STARTED]);
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tmp.path().join(".tasks").to_string_lossy());
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "GET".to_string(),
        path: "/api/sprints/list".to_string(),
        query: Default::default(),
        headers: Default::default(),
        body: Vec::new(),
    });
    let body: Value = serde_json::from_slice(&resp.body).unwrap();
    let sprints = body["data"]["sprints"].as_array().or_else(|| body["sprints"].as_array()).unwrap_or_else(|| panic!("{body}"));
    for (index, dates) in expected().iter().enumerate() {
        let sprint = sprints.iter().find(|sprint| sprint["id"] == index + 1).unwrap();
        assert_eq!(&sprint["dates"], dates, "{sprint}");
    }
    let start = sprints.iter().find(|sprint| sprint["id"] == 1).unwrap()["planned_start"].as_str().unwrap();
    assert!(lotar::utils::time::parse_rfc3339(start).is_ok(), "planned_start stays a timestamp: {start}");
}

#[test]
fn the_summary_lifecycle_names_them_in_every_server_zone() {
    let tmp = workspace(&[DATES, TIMES, MIXED, LENGTH, STARTED]);
    for (tz, midnight) in [("Europe/Berlin", "2026-12-20T23:00:00+00:00"), ("America/Los_Angeles", "2026-12-21T08:00:00+00:00")] {
        for (index, dates) in expected().iter().enumerate() {
            let id = (index + 1).to_string();
            let mut cmd = silent_in(tmp.path());
            cmd.env_remove("LOTAR_TASKS_DIR").env("TZ", tz);
            let summary = cmd.json_ok(&["--format", "json", "sprint", "summary", &id]);
            assert_eq!(&summary["lifecycle"]["dates"], dates, "{tz} {id}: {summary}");
            if index == 0 {
                assert_eq!(summary["lifecycle"]["planned_start"], midnight, "{tz}");
            }
        }
    }
}
