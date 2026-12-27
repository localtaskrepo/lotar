//! DEV-1788: sprint dates, burndown days and activity days are days in the
//! machine's time zone. Each test runs in a zone east and one west of UTC.

use crate::common::cli::{Run, silent_in};
use assert_cmd::Command;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const EAST: &str = "Europe/Berlin";
const WEST: &str = "America/Los_Angeles";

fn lotar(tmp: &TempDir, tz: &str) -> Command {
    let mut cmd = silent_in(tmp.path());
    cmd.env_remove("LOTAR_TASKS_DIR").env("TZ", tz);
    cmd
}

/// A workspace with sprints 1, 2, ... of the given YAML.
fn workspace(sprints: &[&str]) -> TempDir {
    let tmp = crate::common::temp_dir();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::create_dir_all(tasks_dir.join("@sprints")).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\nissue:\n  states: [Todo, Done]\n").unwrap();
    for (index, sprint) in sprints.iter().enumerate() {
        fs::write(tasks_dir.join(format!("@sprints/{}.yml", index + 1)), sprint).unwrap();
    }
    tmp
}

fn done_ticket(tmp: &TempDir, id: u32, done_at: &str) {
    let task = format!(
        "title: T\nstatus: Done\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: {done_at}\n\
         history:\n- at: {done_at}\n  changes:\n  - field: status\n    old: Todo\n    new: Done\n"
    );
    fs::write(tmp.path().join(format!(".tasks/DEMO/{id}.yml")), task).unwrap();
}

/// A sprint closed on its planned last day, both given as dates.
fn closed_sprint(start: &str, end: &str) -> String {
    format!("plan:\n  label: S\n  starts_at: {start}\n  ends_at: {end}\nactual:\n  started_at: {start}\n  closed_at: {end}\n")
}

fn series(burndown: &Value) -> Vec<(String, u64)> {
    let points = burndown["series"].as_array().unwrap();
    points.iter().map(|point| (point["date"].as_str().unwrap().to_string(), point["remaining_tasks"].as_u64().unwrap())).collect()
}

/// The first column of the rows that begin with a year.
fn printed_days(text: &str) -> Vec<&str> {
    text.lines().filter(|line| line.starts_with("20")).filter_map(|line| line.split_whitespace().next()).collect()
}

#[test]
fn list_and_calendar_show_planned_dates_as_given() {
    let tmp = workspace(&["plan:\n  label: Planned\n  starts_at: 2026-12-28\n  ends_at: 2027-01-08\n"]);
    for tz in [EAST, WEST] {
        let list = lotar(&tmp, tz).stdout_ok(&["sprint", "list"]);
        assert!(list.contains(" Dec 28 -> Jan 8 "), "{tz}: {list}");
        let calendar = lotar(&tmp, tz).stdout_ok(&["sprint", "calendar"]);
        assert!(calendar.contains("2026-12-28 -> 2027-01-08"), "{tz}: {calendar}");
    }
    // Santiago's clocks skip midnight on this day.
    let tmp = workspace(&["plan:\n  label: Skipped\n  starts_at: 2025-09-07\n  ends_at: 2025-09-09\n"]);
    let list = lotar(&tmp, "America/Santiago").stdout_ok(&["sprint", "list"]);
    assert!(list.contains(" Sep 7 -> Sep 9 "), "{list}");
}

#[test]
fn list_calendar_and_velocity_show_timestamps_in_local_time() {
    let tmp = workspace(&["plan:\n  label: Timed\n  starts_at: 2026-06-01T23:30:00Z\n  ends_at: 2026-06-05T12:00:00Z\n\
        actual:\n  started_at: 2026-06-01T23:30:00Z\n  closed_at: 2026-06-05T23:00:00Z\n"]);
    for (tz, window, days, closed) in [
        (EAST, "Jun 2 01:30 -> Jun 6 01:00", "2026-06-02 -> 2026-06-06", "2026-06-06"),
        (WEST, "Jun 1 16:30 -> Jun 5 16:00", "2026-06-01 -> 2026-06-05", "2026-06-05"),
    ] {
        let list = lotar(&tmp, tz).stdout_ok(&["sprint", "list"]);
        assert!(list.contains(window), "{tz}: {list}");
        let calendar = lotar(&tmp, tz).stdout_ok(&["sprint", "calendar", "--include-complete"]);
        assert!(calendar.contains(days), "{tz}: {calendar}");
        let velocity = lotar(&tmp, tz).stdout_ok(&["sprint", "velocity"]);
        let row = velocity.lines().find(|line| line.contains("Timed")).unwrap();
        assert!(row.contains(closed), "{tz}: {row}");

        let json = lotar(&tmp, tz).json_ok(&["--format", "json", "sprint", "calendar", "--include-complete"]);
        assert_eq!(json["sprints"][0]["start"], "2026-06-01T23:30:00+00:00", "{tz}");
    }
}

#[test]
fn burndown_covers_the_sprints_local_days() {
    let mut sprint = closed_sprint("2026-06-01", "2026-06-05");
    sprint.push_str("tasks:\n- id: DEMO-1\n- id: DEMO-2\n");
    for (tz, offset) in [(EAST, "+02:00"), (WEST, "-07:00")] {
        let tmp = workspace(&[&sprint]);
        done_ticket(&tmp, 1, &format!("2026-06-03T00:30:00{offset}"));
        done_ticket(&tmp, 2, &format!("2026-06-03T23:30:00{offset}"));

        let text = lotar(&tmp, tz).stdout_ok(&["sprint", "burndown", "1"]);
        assert_eq!(printed_days(&text), ["2026-06-01", "2026-06-02", "2026-06-03", "2026-06-04", "2026-06-05"], "{tz}: {text}");

        let expected: Vec<(String, u64)> =
            [(1, 2), (2, 2), (3, 0), (4, 0), (5, 0)].map(|(day, left)| (format!("2026-06-0{day}T00:00:00{offset}"), left)).into();
        let burndown = lotar(&tmp, tz).json_ok(&["--format", "json", "sprint", "burndown", "1"]);
        assert_eq!(series(&burndown), expected, "{tz}");

        let frames = [
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "sprint_burndown", "arguments": {"sprint": 1}}}),
        ];
        let out = lotar(&tmp, tz).arg("mcp").write_stdin(frames.map(|frame| format!("{frame}\n")).concat()).output().unwrap();
        let reply: Value =
            String::from_utf8_lossy(&out.stdout).lines().filter_map(|line| serde_json::from_str(line).ok()).find(|v: &Value| v["id"] == 1).unwrap();
        let burndown: Value = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(series(&burndown), expected, "{tz}, MCP: {reply}");
    }
}

#[test]
fn burndown_has_each_day_once_across_a_clock_change() {
    for (tz, start, end, starts) in [
        (EAST, "2026-10-24", "2026-10-26", ["2026-10-24T00:00:00+02:00", "2026-10-25T00:00:00+02:00", "2026-10-26T00:00:00+01:00"]),
        (EAST, "2026-03-28", "2026-03-30", ["2026-03-28T00:00:00+01:00", "2026-03-29T00:00:00+01:00", "2026-03-30T00:00:00+02:00"]),
        (WEST, "2026-10-31", "2026-11-02", ["2026-10-31T00:00:00-07:00", "2026-11-01T00:00:00-07:00", "2026-11-02T00:00:00-08:00"]),
        (WEST, "2026-03-07", "2026-03-09", ["2026-03-07T00:00:00-08:00", "2026-03-08T00:00:00-08:00", "2026-03-09T00:00:00-07:00"]),
        // Midnight is skipped, then repeated.
        ("America/Santiago", "2025-09-06", "2025-09-08", ["2025-09-06T00:00:00-04:00", "2025-09-07T01:00:00-03:00", "2025-09-08T00:00:00-03:00"]),
        ("America/Havana", "2025-11-01", "2025-11-03", ["2025-11-01T00:00:00-04:00", "2025-11-02T00:00:00-04:00", "2025-11-03T00:00:00-05:00"]),
    ] {
        let tmp = workspace(&[&closed_sprint(start, end)]);
        let burndown = lotar(&tmp, tz).json_ok(&["--format", "json", "sprint", "burndown", "1"]);
        let dates: Vec<String> = series(&burndown).into_iter().map(|(date, _)| date).collect();
        assert_eq!(dates, starts, "{tz}");
    }
}

/// The REST answer to `path`, with this process in time zone `tz`.
fn rest(tmp: &Path, tz: &str, path: &str, query: &[(&str, &str)]) -> Value {
    let _tz = crate::common::env_mutex::EnvVarGuard::set("TZ", tz);
    let _tasks = crate::common::env_mutex::EnvVarGuard::set("LOTAR_TASKS_DIR", &tmp.join(".tasks").to_string_lossy());
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "GET".to_string(),
        path: path.to_string(),
        query: query.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect(),
        headers: Default::default(),
        body: Vec::new(),
    });
    let body: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(resp.status, 200, "{body}");
    body["data"].clone()
}

fn rest_burndown_days(tz: &str) -> Vec<String> {
    let tmp = workspace(&[&closed_sprint("2026-06-01", "2026-06-02")]);
    series(&rest(tmp.path(), tz, "/api/sprints/burndown", &[("sprint", "1")])).into_iter().map(|(date, _)| date).collect()
}

#[test]
fn rest_burndown_starts_on_the_local_day_east_of_utc() {
    assert_eq!(rest_burndown_days(EAST), ["2026-06-01T00:00:00+02:00", "2026-06-02T00:00:00+02:00"]);
}

#[test]
fn rest_burndown_starts_on_the_local_day_west_of_utc() {
    assert_eq!(rest_burndown_days(WEST), ["2026-06-01T00:00:00-07:00", "2026-06-02T00:00:00-07:00"]);
}

mod git_required {
    use super::*;
    use crate::common::git::{git, git_with, init_repo};

    fn commit_all(tmp: &TempDir, date: &str) {
        git(tmp, &["add", "."]);
        git_with(tmp, &["commit", "-qm", "add"], &[("GIT_AUTHOR_DATE", date), ("GIT_COMMITTER_DATE", date)]);
    }

    fn committed_at(date: &str) -> TempDir {
        crate::common::require_git();
        let tmp = workspace(&[]);
        init_repo(&tmp);
        done_ticket(&tmp, 1, "2026-01-02T00:00:00Z");
        commit_all(&tmp, date);
        tmp
    }

    // The first is a Sunday in its zone and a Monday, the next ISO week, in UTC;
    // the second a Monday in its zone and still Sunday in UTC.
    const CASES: [(&str, &str, &str, &str); 2] =
        [(WEST, "2026-12-20T23:30:00-08:00", "2026-12-20", "2026-W51"), (EAST, "2026-12-21T00:30:00+01:00", "2026-12-21", "2026-W52")];

    #[test]
    fn stats_activity_groups_by_local_day_and_week() {
        for (tz, at, day, week) in CASES {
            let tmp = committed_at(at);
            for (group, key) in [("day", day), ("week", week)] {
                let args = ["--format", "json", "stats", "activity", "--group-by", group, "--since", "2026-12-01", "--until", "2026-12-31"];
                let items = lotar(&tmp, tz).json_ok(&args)["items"].clone();
                assert_eq!(items[0]["key"], key, "{tz}: {items}");
                assert!(items[0]["last_date"].as_str().unwrap().ends_with("+00:00"), "{items}");
            }
        }
    }

    fn rest_activity_groups((tz, at, day, week): (&str, &str, &str, &str)) {
        let tmp = committed_at(at);
        for (group, key) in [("day", day), ("week", week)] {
            let window = [("group", group), ("since", "2026-12-01T00:00:00Z"), ("until", "2026-12-31T00:00:00Z")];
            assert_eq!(rest(tmp.path(), tz, "/api/activity/series", &window)[0]["key"], key, "{tz}");
        }
    }

    #[test]
    fn rest_activity_groups_by_local_day_and_week_west_of_utc() {
        rest_activity_groups(CASES[0]);
    }

    #[test]
    fn rest_activity_groups_by_local_day_and_week_east_of_utc() {
        rest_activity_groups(CASES[1]);
    }

    /// DEV-1881: DEMO-1 is committed the day before, DEMO-2 in the last second
    /// of 10 December and DEMO-3 at the midnight that ends it.
    #[test]
    fn stats_until_a_day_counts_that_day_in_full() {
        const DAY: [&str; 4] = ["--since", "2025-12-10", "--until", "2025-12-10"];
        for (tz, offset) in [(EAST, "+01:00"), (WEST, "-08:00")] {
            let tmp = committed_at(&format!("2025-12-09T12:00:00{offset}"));
            for (id, at) in [(2, "2025-12-10T23:59:59"), (3, "2025-12-11T00:00:00")] {
                done_ticket(&tmp, id, "2025-12-10T00:00:00Z");
                commit_all(&tmp, &format!("{at}{offset}"));
            }
            let stats = |command: &[&str], window: &[&str]| lotar(&tmp, tz).json_ok(&[&["--format", "json", "stats"], command, window].concat());

            for command in ["changed", "churn"] {
                let found = stats(&[command], &DAY);
                assert_eq!(found["count"], 1, "{tz} {command}: {found}");
                assert_eq!(found["items"][0]["id"], "DEMO-2", "{tz} {command}: {found}");
            }
            for command in ["authors", "activity"] {
                let found = stats(&[command], &DAY);
                assert_eq!(found["items"][0]["commits"].as_u64().or(found["items"][0]["count"].as_u64()), Some(1), "{tz} {command}: {found}");
            }
            let effort = stats(&["effort", "--transitions", "Done"], &DAY);
            assert_eq!(effort["items"][0]["tasks"], 1, "{tz}: {effort}");
            for command in [["time-in-status"].as_slice(), &["status", "DEMO-1", "--time-in-status"]] {
                let found = stats(command, &DAY);
                assert_eq!(found["items"][0]["id"], "DEMO-1", "{tz}: {found}");
                assert_eq!(found["items"][0]["total_seconds"], 86_400, "{tz}: {found}");
            }

            // A clock time stays exact.
            let found = stats(&["changed"], &["--since", "2025-12-10", "--until", "2025-12-10 23:59:58"]);
            assert_eq!(found["count"], 0, "{tz}: {found}");
        }
    }

    /// DEV-1963: 30 whole local days, also across the clock change of
    /// 26 October (east) and 2 November (west). DEMO-1 is committed in the last
    /// second before them, DEMO-2 in their first and DEMO-3 in their last.
    #[test]
    fn stats_until_a_past_day_alone_covers_the_30_days_up_to_its_end() {
        const UNTIL: [&str; 2] = ["--until", "2025-11-10"];
        for (tz, summer, winter) in [(EAST, "+02:00", "+01:00"), (WEST, "-07:00", "-08:00")] {
            let tmp = committed_at(&format!("2025-10-11T23:59:59{summer}"));
            for (id, at) in [(2, format!("2025-10-12T00:00:00{summer}")), (3, format!("2025-11-10T23:59:59{winter}"))] {
                done_ticket(&tmp, id, "2025-10-12T00:00:00Z");
                commit_all(&tmp, &at);
            }
            let stats = |command: &[&str]| lotar(&tmp, tz).json_ok(&[&["--format", "json", "stats"], command, &UNTIL].concat());

            for command in ["changed", "churn"] {
                let found = stats(&[command]);
                let mut ids: Vec<_> = found["items"].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap()).collect();
                ids.sort_unstable();
                assert_eq!(ids, ["DEMO-2", "DEMO-3"], "{tz} {command}: {found}");
            }
            let authors = stats(&["authors"]);
            assert_eq!(authors["items"][0]["commits"], 2, "{tz}: {authors}");
            let activity = stats(&["activity", "--group-by", "author"]);
            assert_eq!(activity["items"][0]["count"], 2, "{tz}: {activity}");
            let effort = stats(&["effort", "--transitions", "Done"]);
            assert_eq!(effort["items"][0]["tasks"], 2, "{tz}: {effort}");
            for command in [["time-in-status"].as_slice(), &["status", "DEMO-1", "--time-in-status"]] {
                let found = stats(command);
                let spent = found["items"].as_array().unwrap().iter().find(|item| item["id"] == "DEMO-1").unwrap();
                // 30 days, one of them an hour longer.
                assert_eq!(spent["total_seconds"], 30 * 86_400 + 3600, "{tz}: {found}");
            }

            let reversed = lotar(&tmp, tz).args(["stats", "changed", "--since", "2025-11-11"]).args(UNTIL).assert().code(1);
            let stderr = String::from_utf8_lossy(&reversed.get_output().stderr).into_owned();
            for part in ["--since", "2025-11-11", "--until", "2025-11-10"] {
                assert!(stderr.contains(part), "{part}: {stderr}");
            }
            lotar(&tmp, tz).args(["stats", "changed", "--until=-9999-01-10"]).assert().code(1);
        }
    }

    /// DEV-2092, DEV-2132: `14d` and `-14d` are the day 14 days ago, for `--until` and `--since` alike.
    #[test]
    fn stats_bare_and_minus_offsets_count_back_for_both_options() {
        let days_ago = |n: i64, time: &str| {
            let day = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::get(EAST).unwrap()).date() - jiff::SignedDuration::from_hours(24 * n);
            format!("{day}T{time}[{EAST}]").parse::<jiff::ZonedDateTime>().unwrap().timestamp().to_string()
        };
        let tmp = committed_at(&days_ago(31, "12:00:00"));
        for (id, at) in [(2, days_ago(30, "00:00:00")), (3, days_ago(14, "23:59:59")), (4, days_ago(13, "00:00:00"))] {
            done_ticket(&tmp, id, "2026-01-02T00:00:00Z");
            commit_all(&tmp, &at);
        }

        for command in [
            ["changed"].as_slice(),
            &["churn"],
            &["authors"],
            &["activity"],
            &["effort", "--transitions", "Done"],
            &["time-in-status"],
            &["status", "DEMO-1", "--time-in-status"],
        ] {
            let stats = |window: &[&str]| lotar(&tmp, EAST).json_ok(&[&["--format", "json", "stats"], command, window].concat());
            let signed = stats(&["--until=-14d"]);
            for bare in ["14d", "2w"] {
                assert_eq!(stats(&["--until", bare]), signed, "{command:?} {bare}");
            }
            let between = stats(&["--since", "30d", "--until", "14d"]);
            assert_eq!(between, stats(&["--since", "30d", "--until=-14d"]), "{command:?}");
            assert_eq!(between, stats(&["--since=-30d", "--until=-14d"]), "{command:?}");
            // The end is a past day: the time in a status up to now would differ between two runs.
            let recent = stats(&["--since", "14d", "--until", "1d"]);
            for signed in ["--since=-14d", "--since=-2w", "--since=-14 days"] {
                assert_eq!(stats(&[signed, "--until", "1d"]), recent, "{command:?} {signed}");
            }
            if command == ["changed"] {
                for (window, expected) in [(&between, ["DEMO-2", "DEMO-3"]), (&recent, ["DEMO-3", "DEMO-4"])] {
                    let mut ids: Vec<_> = window["items"].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap()).collect();
                    ids.sort_unstable();
                    assert_eq!(ids, expected, "{window}");
                }
            }

            for (window, message) in [
                (["--since", "7d", "--until", "14d"].as_slice(), "is later than --until"),
                (&["--since=-7d", "--until=-14d"], "is later than --until"),
                (&["--since=-99999999999d"], "Invalid --since offset: '-99999999999d' is out of range"),
                (&["--until", "99999999999d"], "Invalid --until offset: '99999999999d' is out of range"),
                (&["--until", "foo"], "Invalid --until value: 'foo'"),
            ] {
                let refused = lotar(&tmp, EAST).arg("stats").args(command).args(window).assert().code(1);
                let stderr = String::from_utf8_lossy(&refused.get_output().stderr).into_owned();
                assert!(stderr.contains(message), "{command:?} {window:?}: {stderr}");
            }
        }
    }

    #[test]
    fn stats_until_today_counts_commits_but_no_time_still_to_come() {
        let hour_ago = (jiff::Timestamp::now() - jiff::SignedDuration::from_hours(1)).to_string();
        let tmp = committed_at(&hour_ago);
        done_ticket(&tmp, 2, "2026-01-02T00:00:00Z");
        commit_all(&tmp, &jiff::Timestamp::now().to_string());

        for until in ["today", "tomorrow"] {
            let window = ["--since", "2 days ago", "--until", until];
            let changed = lotar(&tmp, EAST).json_ok(&[&["--format", "json", "stats", "changed"], window.as_slice()].concat());
            assert_eq!(changed["count"], 2, "{until}: {changed}");
            let spent = lotar(&tmp, EAST).json_ok(&[&["--format", "json", "stats", "status", "DEMO-1", "--time-in-status"], window.as_slice()].concat());
            let seconds = spent["items"][0]["total_seconds"].as_i64().unwrap();
            assert!((3600..3900).contains(&seconds), "{until}: {spent}");
        }
    }
}
