//! DEV-1848: where the clocks change at midnight, that day's midnight is
//! skipped or happens twice. Every word for such a day means its start: the
//! first time that exists, and the first of two midnights.

use crate::common::cli::{Run, silent_in};
use jiff::Timestamp;
use jiff::civil::{Date, Weekday};
use lotar::utils::time::{self, Rfc3339, days};
use std::fs;
use tempfile::TempDir;

#[derive(Clone, Copy, Debug)]
enum Midnight {
    Skipped,
    Repeated,
}

/// A time zone where it is about noon now, so no test runs into the end of a
/// day, and whose clocks change around the midnight that starts a given day.
struct Noon {
    /// Hours to add to local standard time to get UTC.
    west: i64,
    today: Date,
}

impl Noon {
    fn now() -> Self {
        let now = jiff::tz::Offset::UTC.to_datetime(Timestamp::now());
        let west = i64::from(now.hour()) - 12;
        Self { west, today: now.checked_sub(jiff::SignedDuration::from_hours(west)).unwrap().date() }
    }

    /// The `TZ` value for a clock change on `day`, and the instant `day` starts.
    fn change_on(&self, day: Date, midnight: Midnight) -> (String, Timestamp) {
        let index = |date: Date| date.day_of_year() - 1;
        let standard_midnight = time::utc(day, 0, 0, 0) + jiff::SignedDuration::from_hours(self.west);
        let (rule, start) = match midnight {
            // 00:00 becomes 01:00, and 03:00 becomes 02:00.
            Midnight::Skipped => (format!("{0}/0,{0}/3", index(day)), standard_midnight),
            // Summer time from the day before, until 01:00 becomes 00:00.
            Midnight::Repeated => (format!("{}/2,{}/1", index(day - days(1)), index(day)), standard_midnight - jiff::SignedDuration::from_hours(1)),
        };
        (format!("AAA{}BBB,{rule}", self.west), start)
    }
}

/// Words with the day they mean on `today`.
fn words(today: Date) -> Vec<(String, Date)> {
    let name = |date: Date| date.strftime("%A").to_string().to_lowercase();
    let next_business_day = (1..).map(|n| today + days(n)).find(|date| !matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday)).unwrap();
    let next_monday = today + days(7 - i64::from(today.weekday().to_monday_zero_offset()));
    let mut words =
        vec![(format!("this {}", name(today)), today), (name(today + days(2)), today + days(2)), (format!("next {}", name(today)), today + days(7))];
    for (word, day) in [
        ("today", today),
        ("tomorrow", today + days(1)),
        ("yesterday", today - days(1)),
        ("next week", today + days(7)),
        ("next week monday", next_monday),
        ("+1bd", next_business_day),
        ("next business day", next_business_day),
        ("+0d", today),
        ("+3d", today + days(3)),
        ("-1d", today - days(1)),
        ("in 3 days", today + days(3)),
        ("3 days ago", today - days(3)),
    ] {
        words.push((word.to_string(), day));
    }
    words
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

/// The instants the CLI in `tz` reads the sprint starts `starts` as.
fn read_in(tz: &str, starts: &[&str]) -> Vec<Timestamp> {
    let tmp = workspace();
    let sprints = tmp.path().join(".tasks/@sprints");
    fs::create_dir_all(&sprints).unwrap();
    let mut read = Vec::new();
    for (id, start) in (1..).zip(starts) {
        fs::write(sprints.join(format!("{id}.yml")), format!("plan:\n  starts_at: {start}\n  length: 1w\n")).unwrap();
        let summary = lotar(&tmp, tz).json_ok(&["--format", "json", "sprint", "summary", &id.to_string()]);
        let instant = &summary["lifecycle"]["planned_start"];
        read.push(instant.as_str().unwrap_or_else(|| panic!("{start} in {tz}: {summary}")).parse().unwrap());
    }
    read
}

#[test]
fn every_word_and_the_plain_date_mean_the_start_of_the_day() {
    let noon = Noon::now();
    for midnight in [Midnight::Skipped, Midnight::Repeated] {
        for (word, day) in words(noon.today) {
            let (tz, start) = noon.change_on(day, midnight);
            assert_eq!(read_in(&tz, &[&word, &day.to_string()]), [start, start], "{word} and {day}, {midnight:?}, TZ={tz}");
        }
    }
}

#[test]
fn plain_dates_start_at_the_first_time_that_exists() {
    for (tz, date, start) in [
        ("America/Santiago", "2027-09-05", "2027-09-05T04:00:00Z"),
        ("Africa/Cairo", "2027-04-30", "2027-04-29T22:00:00Z"),
        ("America/Havana", "2027-11-07", "2027-11-07T04:00:00Z"),
        ("Atlantic/Azores", "2027-10-31", "2027-10-31T00:00:00Z"),
        // No change at midnight.
        ("Europe/Berlin", "2026-10-25", "2026-10-24T22:00:00Z"),
    ] {
        assert_eq!(read_in(tz, &[date]), [start.parse::<Timestamp>().unwrap()], "{date} in {tz}");
    }
}

#[test]
fn due_since_and_sprint_start_take_today() {
    let noon = Noon::now();
    for midnight in [Midnight::Skipped, Midnight::Repeated] {
        let (tz, start) = noon.change_on(noon.today, midnight);
        let tmp = workspace();

        let this_weekday = format!("this {}", noon.today.strftime("%A"));
        for (id, due) in [("DEMO-1", "today"), ("DEMO-2", this_weekday.as_str())] {
            lotar(&tmp, &tz).succeeds(&["add", "x", "--due", due]);
            let shown = lotar(&tmp, &tz).json_ok(&["--format", "json", "show", id]);
            assert!(shown.to_string().contains(&format!("\"due_date\":\"{}\"", noon.today)), "{due}, {midnight:?}: {shown}");
        }

        let changed = lotar(&tmp, &tz).json_ok(&["--format", "json", "stats", "changed", "--since", "today"]);
        assert_eq!(changed["since"], start.to_rfc3339(), "{midnight:?}: {changed}");

        lotar(&tmp, &tz).succeeds(&["sprint", "create", "--starts-at", "today", "--length", "1w"]);
        let sprint = fs::read_to_string(tmp.path().join(".tasks/@sprints/1.yml")).unwrap();
        assert!(sprint.contains(&start.to_rfc3339()), "{midnight:?}, expected {start}: {sprint}");
    }
}
