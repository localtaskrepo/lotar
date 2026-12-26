//! DEV-1915: a local time the clock change repeats means the first of the two;
//! one it skips moves forward by the length of the gap.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use jiff::Timestamp;
use lotar::utils::time::{self, Rfc3339, StoredDue};
use std::fs;
use tempfile::TempDir;

/// Time zone, local time and the instant it means.
const TIMES: [(&str, &str, &str); 5] = [
    ("America/New_York", "2026-11-01 01:30", "2026-11-01T05:30:00Z"),
    ("America/New_York", "2026-03-08 02:30", "2026-03-08T07:30:00Z"),
    ("Europe/Berlin", "2026-10-25 02:30", "2026-10-25T00:30:00Z"),
    ("Europe/Berlin", "2026-03-29 02:30:15", "2026-03-29T01:30:15Z"),
    // The same day, outside the changed hour.
    ("America/New_York", "2026-11-01 03:30", "2026-11-01T08:30:00Z"),
];

/// Each of [`TIMES`] with a space and with a `T`.
fn cases() -> impl Iterator<Item = (&'static str, String, Timestamp)> {
    TIMES.into_iter().flat_map(|(tz, local, instant)| [local.to_string(), local.replace(' ', "T")].map(|text| (tz, text, instant.parse().unwrap())))
}

fn workspace() -> TempDir {
    let tmp = crate::common::temp_dir();
    fs::create_dir(tmp.path().join(".tasks")).unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: DEMO\n").unwrap();
    tmp
}

/// The CLI in `tz`: a process of its own, as jiff keeps the first `TZ` it reads.
fn lotar(tmp: &TempDir, tz: &str) -> assert_cmd::Command {
    let mut cmd = silent_in(tmp.path());
    cmd.env_remove("LOTAR_TASKS_DIR").env("TZ", tz);
    cmd
}

#[test]
fn due_dates_sprints_and_time_windows_take_the_changed_hour() {
    for (tz, local, instant) in cases() {
        let tmp = workspace();
        lotar(&tmp, tz).succeeds(&["add", "x"]);
        let due = lotar(&tmp, tz).json_ok(&["--format", "json", "due-date", "DEMO-1", &local]);
        assert_eq!(due["new_due_date"], instant.to_rfc3339(), "{local} in {tz}: {due}");

        lotar(&tmp, tz).succeeds(&["sprint", "create", "--starts-at", &local, "--length", "1w"]);
        let sprint = lotar(&tmp, tz).json_ok(&["--format", "json", "sprint", "summary", "1"]);
        let start: Timestamp = sprint["lifecycle"]["planned_start"].as_str().unwrap().parse().unwrap();
        assert_eq!(start, instant, "{local} in {tz}: {sprint}");

        let changed = lotar(&tmp, tz).json_ok(&["--format", "json", "stats", "changed", "--since", &local, "--until", &local]);
        for end in ["since", "until"] {
            assert_eq!(changed[end], instant.to_rfc3339(), "--{end} {local} in {tz}: {changed}");
        }
    }
}

fn assert_stored_due_reads_in(zone: &'static str) {
    let _tz = EnvVarGuard::set("TZ", zone);
    for (_, local, instant) in cases().filter(|(tz, ..)| *tz == zone) {
        assert_eq!(time::parse_stored_due(&local), Some(StoredDue::Instant(instant)), "{local} in {zone}");
    }
}

#[test]
fn a_due_date_stored_by_hand_reads_the_same_in_new_york() {
    assert_stored_due_reads_in("America/New_York");
}

#[test]
fn a_due_date_stored_by_hand_reads_the_same_in_berlin() {
    assert_stored_due_reads_in("Europe/Berlin");
}

#[test]
fn malformed_dates_are_still_refused() {
    let tmp = workspace();
    let tz = "America/New_York";
    lotar(&tmp, tz).succeeds(&["add", "x"]);
    for bad in ["2026-11-01 25:30", "2026-11-31 01:30", "2026-11-01 01:30 pm"] {
        for (args, error) in [
            (vec!["due-date", "DEMO-1", bad], format!("Invalid date format: '{bad}'")),
            (vec!["stats", "changed", "--since", bad], format!("Invalid --since value: '{bad}'")),
            (vec!["sprint", "create", "--starts-at", bad], format!("Invalid date/time: '{bad}'")),
        ] {
            let (ok, text) = lotar(&tmp, tz).text(&args);
            assert!(!ok && text.contains(&error), "{args:?}: {text}");
        }
    }
}
