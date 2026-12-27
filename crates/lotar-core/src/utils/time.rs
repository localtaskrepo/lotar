use jiff::civil::{Date, Weekday};
use jiff::tz::{Offset, TimeZone};
use jiff::{SignedDuration as Duration, Span, Timestamp, ZonedDateTime};

/// RFC 3339 text for a [`Timestamp`] in the shapes chrono wrote, so stored
/// and printed timestamps keep their exact bytes.
pub trait Rfc3339 {
    /// UTC as chrono's `to_rfc3339()` wrote it, the shape task files, history
    /// and comments store: offset `+00:00`, and the fraction left out or
    /// written with 3, 6 or 9 digits.
    fn to_rfc3339(&self) -> String;

    /// [`Rfc3339::to_rfc3339`] with `Z` for UTC, the shape chrono serialized
    /// `DateTime<Utc>` with in JSON output.
    fn to_rfc3339_z(&self) -> String;
}

impl Rfc3339 for Timestamp {
    fn to_rfc3339(&self) -> String {
        format_utc(*self, "+00:00")
    }

    fn to_rfc3339_z(&self) -> String {
        format_utc(*self, "Z")
    }
}

/// The current time as [`Rfc3339::to_rfc3339`] writes it.
pub fn now_rfc3339() -> String {
    Timestamp::now().to_rfc3339()
}

/// Serde `serialize_with` for a [`Timestamp`] field, as [`Rfc3339::to_rfc3339_z`].
pub fn serialize_rfc3339_z<S: serde::Serializer>(ts: &Timestamp, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&ts.to_rfc3339_z())
}

fn format_utc(ts: Timestamp, utc: &str) -> String {
    let dt = Offset::UTC.to_datetime(ts);
    let year = dt.year();
    let year = if (0..=9999).contains(&year) { format!("{year:04}") } else { format!("{year:+05}") };
    let nanos = dt.subsec_nanosecond();
    let fraction = if nanos == 0 {
        String::new()
    } else if nanos % 1_000_000 == 0 {
        format!(".{:03}", nanos / 1_000_000)
    } else if nanos % 1_000 == 0 {
        format!(".{:06}", nanos / 1_000)
    } else {
        format!(".{nanos:09}")
    };
    format!("{year}-{:02}-{:02}T{:02}:{:02}:{:02}{fraction}{utc}", dt.month(), dt.day(), dt.hour(), dt.minute(), dt.second())
}

/// Parse an RFC 3339 timestamp with offset (`Z`, `+00:00`, `-05:00`).
/// Accepts everything chrono's `parse_from_rfc3339` did, except fractions
/// longer than nine digits, plus the ISO 8601 forms jiff also reads.
pub fn parse_rfc3339(s: &str) -> Result<Timestamp, jiff::Error> {
    s.parse()
}

/// `n` days of 24 hours. Panics on overflow, like `n * 86400` seconds would.
pub fn days(n: i64) -> Duration {
    Duration::from_hours(n * 24)
}

/// `n` weeks of 7 × 24 hours. Panics on overflow.
pub fn weeks(n: i64) -> Duration {
    days(n * 7)
}

/// `n` days, or `None` when that overflows.
pub fn try_days(n: i64) -> Option<Duration> {
    n.checked_mul(24).and_then(Duration::try_from_hours)
}

/// `n` weeks, or `None` when that overflows.
pub fn try_weeks(n: i64) -> Option<Duration> {
    n.checked_mul(7).and_then(try_days)
}

/// Whole days in `d`, truncated toward zero.
pub fn whole_days(d: Duration) -> i64 {
    d.as_secs() / 86_400
}

/// The system time zone: `TZ` when set, else `/etc/localtime`.
pub fn local_tz() -> TimeZone {
    TimeZone::system()
}

/// Today's date in the system time zone.
pub fn local_today() -> Date {
    local_date(Timestamp::now())
}

/// The calendar date of `ts` in the system time zone.
pub fn local_date(ts: Timestamp) -> Date {
    local_tz().to_datetime(ts).date()
}

/// The first instant of `date` in the system time zone: midnight, or the
/// first time that exists when a DST change skips midnight, and the first of
/// the two when it repeats midnight.
pub fn local_day_start(date: Date) -> Result<ZonedDateTime, jiff::Error> {
    date.to_zoned_datetime(local_tz())
}

/// The UTC instant at `date` and the given wall-clock time, for fixtures and fixed boundaries.
pub fn utc(date: Date, hour: i8, minute: i8, second: i8) -> Timestamp {
    Offset::UTC.to_timestamp(date.at(hour, minute, second, 0)).unwrap_or(Timestamp::MIN)
}

/// `start` plus `span`: days and weeks are calendar days in the system time
/// zone, so a DST change in between keeps the time of day; hours are elapsed
/// time. `None` when the result is out of range.
pub fn add_local_span(start: Timestamp, span: Span) -> Option<Timestamp> {
    start.to_zoned_datetime(local_tz()).checked_add(span).ok().map(|end| end.timestamp())
}

const TRY_DATES: &str = "Try YYYY-MM-DD, RFC3339, 'now', 'today', 'in 3 days', '3 days ago', '+2w', '-1d', 'next monday'.";

/// Parse a human-friendly date/time expression into a UTC instant.
///
/// Supported examples:
/// - RFC3339: 2025-12-31T15:04:05Z, with or without zone (local naive -> local tz)
/// - Date only: 2025-12-31
/// - Keywords: now, today, tomorrow, yesterday, next week
/// - Weekday phrases: "next monday", "this friday", "by fri", "fri"
/// - Offsets: "+3d", "+2w", "-1d", "in 3 days", "3 days ago", "+1bd", "next business day"
///
/// Whatever names a day means its start ([`local_day_start`]).
pub fn parse_human_datetime_to_utc(s: &str) -> Result<Timestamp, String> {
    let raw = s.trim();
    let lower = raw.to_lowercase();

    // RFC3339 with timezone
    if let Ok(dt) = parse_rfc3339(raw) {
        return Ok(dt);
    }

    // Naive local datetime
    if let Some(dt) = parse_local_naive_datetime_to_utc(raw) {
        return Ok(dt);
    }

    if lower == "now" {
        return Ok(Timestamp::now());
    }

    if let Some(start) = parse_human_date(&lower, local_today()).and_then(|date| local_day_start(date).ok()) {
        return Ok(start.timestamp());
    }

    Err(format!("Invalid date/time: '{s}'. {TRY_DATES}"))
}

/// The calendar date that `s` (lower case) names on `today`: a plain date, a
/// keyword, a weekday phrase, or an offset in days, weeks or business days.
/// `None` when it names no date or one out of range.
fn parse_human_date(s: &str, today: Date) -> Option<Date> {
    if let Ok(date) = Date::strptime("%Y-%m-%d", s) {
        return Some(date);
    }
    match s {
        "today" => return Some(today),
        "tomorrow" => return Some(today + days(1)),
        "yesterday" => return Some(today - days(1)),
        "next week" | "nextweek" => return Some(today + weeks(1)),
        _ => {}
    }
    if let Some(date) = parse_weekday_phrases(s, today).or_else(|| parse_next_week_named(s, today)) {
        return Some(date);
    }
    if let Some(offset) = parse_signed_simple_offset(s).or_else(|| parse_in_offset(s)).or_else(|| parse_ago_offset(s).map(|off| -off)) {
        return today.checked_add(offset).ok();
    }
    add_business_days(today, parse_business_days_offset(s)?)
}

/// The last instant of `date` in the system time zone.
fn local_day_end(date: Date) -> Result<Timestamp, jiff::Error> {
    local_day_start(date.tomorrow()?)?.timestamp().checked_sub(Duration::from_nanos(1))
}

/// Parse since/until window, both ends included. Defaults: until=now, since=30 days before until.
/// An `until` that names a day counts that day in full.
/// For both, "14d" and "-14d" mean "14 days ago".
pub fn parse_since_until(since: Option<&str>, until: Option<&str>) -> Result<(Timestamp, Timestamp), String> {
    let now = Timestamp::now();
    let since = since.map(|s| parse_since(s.trim(), now)).transpose()?;

    // The end, and the start 30 days before it. Calendar days, so a day as
    // `until` gives 30 whole days across a clock change too.
    let (end, default_start) = match until {
        None => (now, Some(now - days(30))),
        Some(u) => match parse_until_date(u, local_date(now))? {
            Some(date) => (
                local_day_end(date).map_err(|_| format!("Invalid --until value: '{u}' is out of range"))?,
                date.checked_sub(days(29)).and_then(local_day_start).ok().map(|start| start.timestamp()),
            ),
            None => {
                let end = parse_human_datetime_to_utc(u).map_err(|_| format!("Invalid --until value: '{u}'. {TRY_DATES}"))?;
                (end, add_local_span(end, Span::new().days(-30)))
            }
        },
    };
    let start = since
        .or(default_start)
        .ok_or_else(|| format!("Invalid --until value: the 30 days before '{}' are out of range; give --since as well", until.unwrap_or_default()))?;

    if start > end {
        let local = |ts: Timestamp| ts.to_zoned_datetime(local_tz()).strftime("%Y-%m-%d %H:%M:%S %:z");
        let now_note = if until.is_none() { "now, " } else { "" };
        return Err(format!("--since ({}) is later than --until ({now_note}{})", local(start), local(end)));
    }
    Ok((start, end))
}

/// The day `until` names, `None` when it names none. A signed offset keeps its
/// direction; only one that starts with its number counts back.
fn parse_until_date(until: &str, today: Date) -> Result<Option<Date>, String> {
    let text = until.trim().to_lowercase();
    if text.starts_with(|c: char| c.is_ascii_digit()) && is_bare_offset(&text) {
        let date = parse_human_date(&format!("{text} ago"), today);
        return date.map(Some).ok_or_else(|| format!("Invalid --until offset: '{until}' is out of range"));
    }
    Ok(parse_human_date(&text, today))
}

/// The start of the window. An offset counts back with a minus sign, a plus
/// sign or none.
fn parse_since(s: &str, now: Timestamp) -> Result<Timestamp, String> {
    let lower = s.to_lowercase();
    let offset = lower.strip_prefix('-').filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit())).unwrap_or(&lower);
    if !is_bare_offset(offset) {
        return parse_human_datetime_to_utc(s).map_err(|_| format!("Invalid --since value: '{s}'"));
    }
    // Interpret bare offsets for convenience: "14d" => now - 14 days
    let base = parse_unsigned_days_or_weeks(offset)
        .and_then(|off| now.checked_sub(off).ok())
        .ok_or_else(|| format!("Invalid --since offset: '{s}' is out of range"))?;
    // Snap bare offsets to the start of the resulting local day so whole-day ranges include early activity
    Ok(local_day_start(local_date(base)).map_or(base, |start| start.timestamp()))
}

/// Parse a compact duration expression like `14d` or `2w` into a `Duration`.
/// Returns `None` when the input is empty or cannot be interpreted.
pub fn parse_duration_like(input: &str) -> Option<Duration> {
    let raw = input.trim();
    if raw.is_empty() {
        return None;
    }
    parse_unsigned_days_or_weeks(&raw.to_lowercase())
}

/// [`parse_duration_like`] that also reads hours (`12h`, `12 hours`), for
/// spans counted from a moment rather than from a day.
pub fn parse_time_span(input: &str) -> Option<Duration> {
    let raw = input.trim().to_lowercase();
    if let Some(count) = ["hours", "hour", "h"].iter().find_map(|unit| raw.strip_suffix(unit)) {
        return Duration::try_from_hours(count.trim_end().parse().ok()?);
    }
    parse_duration_like(&raw)
}

/// Reads a count of days or weeks as a duration; `None` when out of range.
type DurationOf = fn(i64) -> Option<Duration>;

/// The unit a whole word (lower case) names. `weekdays` and `decades` name none.
fn parse_day_or_week_unit(word: &str) -> Option<DurationOf> {
    match word {
        "d" | "day" | "days" => Some(try_days),
        "w" | "week" | "weeks" => Some(try_weeks),
        _ => None,
    }
}

/// `<count> <unit>`: "7 days", "3 w".
fn split_spaced_offset(s: &str) -> Option<(i64, DurationOf)> {
    let (count, unit) = s.trim().split_once(char::is_whitespace)?;
    Some((count.parse().ok()?, parse_day_or_week_unit(unit.trim_start())?))
}

/// `<count>d`, `<count>w` or `<count> <unit>`: "14d", "2w", "7 days".
fn split_offset(s: &str) -> Option<(i64, DurationOf)> {
    let compact = |suffix: &str| Some((s.strip_suffix(suffix)?.parse().ok()?, parse_day_or_week_unit(suffix)?));
    compact("d").or_else(|| compact("w")).or_else(|| split_spaced_offset(s))
}

fn is_bare_offset(s: &str) -> bool {
    split_offset(s).is_some()
}

/// `None` also for an out-of-range count, never a panic.
fn parse_unsigned_days_or_weeks(s: &str) -> Option<Duration> {
    let (count, duration_of) = split_offset(s)?;
    duration_of(count)
}

/// Upper bound for sprint durations (ten years), so a configured value can
/// never overflow date arithmetic.
pub const MAX_SPRINT_DURATION_DAYS: i64 = 3650;

#[derive(Clone, Copy)]
enum SprintDurationUnit {
    Hours,
    Days,
    Weeks,
}

/// Strict `<count><unit>` / `<count> <unit>` grammar shared by sprint
/// durations. Units: h/hour(s) (only when `allow_hours`), d/day(s), w/week(s).
/// The span keeps its unit, for [`add_local_span`].
fn parse_sprint_duration(input: &str, allow_hours: bool, allow_zero: bool) -> Result<Span, String> {
    let raw = input.trim().to_lowercase();
    let units = if allow_hours { "h (hours), d (days) or w (weeks), e.g. 12h, 3d or 2w" } else { "d (days) or w (weeks), e.g. 14d or 2w" };
    let invalid = || format!("'{}' is not a duration; use a whole number with {}", input.trim(), units);
    let split = raw.find(|c: char| !c.is_ascii_digit()).ok_or_else(invalid)?;
    let (digits, unit) = raw.split_at(split);
    if digits.is_empty() {
        return Err(invalid());
    }
    let unit = match unit.trim() {
        "h" | "hour" | "hours" if allow_hours => SprintDurationUnit::Hours,
        "d" | "day" | "days" => SprintDurationUnit::Days,
        "w" | "week" | "weeks" => SprintDurationUnit::Weeks,
        _ => return Err(invalid()),
    };
    let max_hours = MAX_SPRINT_DURATION_DAYS * 24;
    let count: i64 = digits.parse().map_err(|_| format!("'{}' is longer than the {} day maximum", input.trim(), MAX_SPRINT_DURATION_DAYS))?;
    let hours = match unit {
        SprintDurationUnit::Hours => Some(count),
        SprintDurationUnit::Days => count.checked_mul(24),
        SprintDurationUnit::Weeks => count.checked_mul(24 * 7),
    };
    match hours {
        Some(0) if !allow_zero => Err(format!("'{}' must be longer than zero; use a whole number with {}", input.trim(), units)),
        Some(hours) if hours <= max_hours => Ok(match unit {
            SprintDurationUnit::Hours => Span::new().hours(count),
            SprintDurationUnit::Days => Span::new().days(count),
            SprintDurationUnit::Weeks => Span::new().weeks(count),
        }),
        _ => Err(format!("'{}' is longer than the {} day maximum", input.trim(), MAX_SPRINT_DURATION_DAYS)),
    }
}

/// Validate a sprint plan length (`sprints.defaults.length`, `--length`):
/// a positive number of days or weeks, at most ten years.
pub fn parse_sprint_length(input: &str) -> Result<Span, String> {
    parse_sprint_duration(input, false, false)
}

/// The whole days in a saved sprint length. Reads everything
/// [`parse_sprint_length`] accepts, and what older sprint files hold that it
/// refuses today: a length over the maximum, `+2w` or `0d`.
pub fn saved_sprint_length_days(input: &str) -> Option<i64> {
    match parse_sprint_length(input) {
        Ok(length) => Some(i64::from(length.get_weeks()) * 7 + i64::from(length.get_days())),
        Err(_) => parse_duration_like(input).map(whole_days),
    }
}

/// Validate a sprint overdue grace period (`sprints.defaults.overdue_after`,
/// `--overdue-after`): zero or more hours, days or weeks, at most ten years.
pub fn parse_sprint_overdue_after(input: &str) -> Result<Span, String> {
    parse_sprint_duration(input, true, true)
}

fn parse_weekday_name(name: &str) -> Option<Weekday> {
    match name.to_lowercase().as_str() {
        "mon" | "monday" => Some(Weekday::Monday),
        "tue" | "tues" | "tuesday" => Some(Weekday::Tuesday),
        "wed" | "weds" | "wednesday" => Some(Weekday::Wednesday),
        "thu" | "thur" | "thurs" | "thursday" => Some(Weekday::Thursday),
        "fri" | "friday" => Some(Weekday::Friday),
        "sat" | "saturday" => Some(Weekday::Saturday),
        "sun" | "sunday" => Some(Weekday::Sunday),
        _ => None,
    }
}

/// The first `target` weekday after `today`, a week later when `today` is that day.
fn next_occurrence(today: Date, target: Weekday) -> Date {
    let today_num = i64::from(today.weekday().to_monday_zero_offset());
    let target_num = i64::from(target.to_monday_zero_offset());
    let diff = (target_num - today_num).rem_euclid(7);
    let days_ahead = if diff == 0 { 7 } else { diff };
    today + days(days_ahead)
}

/// On the named day itself, `this` and `by` mean today; `next` and a bare
/// weekday mean a week later.
fn parse_weekday_phrases(s: &str, today: Date) -> Option<Date> {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("this ").or_else(|| t.strip_prefix("by ")) {
        let wd = parse_weekday_name(rest.trim())?;
        return Some(if today.weekday() == wd { today } else { next_occurrence(today, wd) });
    }
    let wd = parse_weekday_name(t.strip_prefix("next ").unwrap_or(t).trim())?;
    Some(next_occurrence(today, wd))
}

fn parse_next_week_named(s: &str, today: Date) -> Option<Date> {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("next week ")
        && let Some(wd) = parse_weekday_name(rest.trim())
    {
        let mon_this = today - days(i64::from(today.weekday().to_monday_zero_offset()));
        let mon_next = mon_this + weeks(1);
        return Some(mon_next + days(i64::from(wd.to_monday_zero_offset())));
    }
    None
}

/// Public probe: does this string look like a naive local datetime?
pub fn parse_naive_local_datetime_to_utc(s: &str) -> Option<Timestamp> {
    parse_local_naive_datetime_to_utc(s)
}

/// A local time that a clock change repeats means the first of the two; one it
/// skips moves forward by the length of the gap, as in [`local_day_start`].
fn parse_local_naive_datetime_to_utc(s: &str) -> Option<Timestamp> {
    let fmts = ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M"];
    for fmt in fmts {
        if let Ok(ndt) = jiff::civil::DateTime::strptime(fmt, s)
            && let Ok(dt) = local_tz().to_ambiguous_timestamp(ndt).compatible()
        {
            return Some(dt);
        }
    }
    None
}

fn parse_signed_simple_offset(s: &str) -> Option<Duration> {
    let t = s.trim_start();
    if let Some(rest) = t.strip_prefix('-') {
        return parse_unsigned_days_or_weeks(rest).map(|offset| -offset);
    }
    parse_unsigned_days_or_weeks(t.strip_prefix('+')?)
}

fn parse_in_offset(s: &str) -> Option<Duration> {
    let (count, duration_of) = split_spaced_offset(s.trim().strip_prefix("in ")?)?;
    duration_of(count)
}

fn parse_ago_offset(s: &str) -> Option<Duration> {
    // "3 days ago", "2w ago"
    let t = s.trim();
    if let Some(rest) = t.strip_suffix(" ago")
        && let Some(d) = parse_unsigned_days_or_weeks(rest.trim())
    {
        return Some(d);
    }
    None
}

fn parse_business_days_offset(s: &str) -> Option<i64> {
    let t = s.trim_start();
    if let Some(rest) = t.strip_prefix('+') {
        if let Some(rest2) = rest.strip_suffix("bd")
            && let Ok(n) = rest2.parse::<i64>()
        {
            return Some(n);
        }
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if let [count, "business"] | [count, "business", "day" | "days"] = parts[..] {
            return count.parse().ok();
        }
    }
    if s.eq_ignore_ascii_case("next business day") {
        return Some(1);
    }
    None
}

/// `None` when the date is out of range.
fn add_business_days(mut date: Date, mut remaining: i64) -> Option<Date> {
    while remaining > 0 {
        date = date.tomorrow().ok()?;
        if !matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday) {
            remaining -= 1;
        }
    }
    Some(date)
}

/// A stored due value in its natural granularity: a bare calendar date or a
/// full instant. Date-only values keep their date identity so bucketing and
/// sorting never depend on local-midnight resolution (which does not exist
/// for every date in every timezone).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoredDue {
    Date(Date),
    Instant(Timestamp),
}

impl StoredDue {
    /// The local calendar date this due falls on.
    pub fn local_date(self) -> Date {
        match self {
            StoredDue::Date(date) => date,
            StoredDue::Instant(instant) => local_date(instant),
        }
    }
}

/// Parse a stored due value: RFC3339 (any offset), naive local datetime, or
/// date-only. Returns `None` for anything the storage layer would not have
/// written.
pub fn parse_stored_due(raw: &str) -> Option<StoredDue> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = parse_rfc3339(trimmed) {
        return Some(StoredDue::Instant(dt));
    }
    if let Some(dt) = parse_naive_local_datetime_to_utc(trimmed) {
        return Some(StoredDue::Instant(dt));
    }
    if let Ok(date) = Date::strptime("%Y-%m-%d", trimmed) {
        return Some(StoredDue::Date(date));
    }
    None
}

/// Parse a stored value into a sortable instant: RFC3339 (any offset), naive
/// local datetime, or date-only mapped to the start of that day
/// ([`local_day_start`]).
pub fn parse_stored_datetime_to_utc(raw: &str) -> Option<Timestamp> {
    match parse_stored_due(raw) {
        Some(StoredDue::Instant(instant)) => Some(instant),
        Some(StoredDue::Date(date)) => local_day_start(date).ok().map(|start| start.timestamp()),
        None => None,
    }
}

/// A non-blank `raw` read as [`parse_human_datetime_to_utc`] does; blank or
/// unreadable text gives `None`.
pub fn parse_optional_datetime(raw: &str) -> Option<Timestamp> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    parse_human_datetime_to_utc(trimmed).ok()
}

/// The milliseconds in environment variable `var`, or `default` when it is
/// unset, not a number or zero. Lets tests shorten waits and poll intervals.
pub fn env_millis(var: &str, default: std::time::Duration) -> std::time::Duration {
    std::env::var(var).ok().and_then(|raw| raw.trim().parse::<u64>().ok()).filter(|ms| *ms > 0).map(std::time::Duration::from_millis).unwrap_or(default)
}

#[cfg(test)]
mod human_datetime_tests {
    use super::*;

    #[test]
    fn offsets_out_of_range_are_errors() {
        for huge in ["+99999999999999999w", "-99999999999999999 days", "in 9999999 weeks", "99999999d ago", "+99999999bd"] {
            assert!(parse_human_datetime_to_utc(huge).is_err(), "{huge}");
        }
        assert_eq!(parse_human_datetime_to_utc("3 days ago").map(local_date), Ok(local_today() - days(3)));
        assert_eq!(parse_human_datetime_to_utc("+2w").map(local_date), Ok(local_today() + weeks(2)));
        assert_eq!(parse_human_datetime_to_utc("-1d").map(local_date), Ok(local_today() - days(1)));
    }

    /// DEV-1881: whatever names a day includes all of it as `until`.
    #[test]
    fn until_a_day_ends_with_that_day() {
        let until = |text: &str| parse_since_until(Some("2020-01-01"), Some(text)).map(|(_, end)| end);
        let last_instant = |date: Date| local_day_start(date + days(1)).map(|next| next.timestamp() - Duration::from_nanos(1)).map_err(|err| err.to_string());
        let today = local_today();
        for (text, date) in
            [("2025-12-10", jiff::civil::date(2025, 12, 10)), (" Today ", today), ("yesterday", today - days(1)), ("3 days ago", today - days(3))]
        {
            assert_eq!(until(text), last_instant(date), "{text:?}");
        }
        assert_eq!(until("2025-12-10T00:00:00Z"), Ok(utc(jiff::civil::date(2025, 12, 10), 0, 0, 0)));
        assert_eq!(until("2025-12-10 00:00"), local_day_start(jiff::civil::date(2025, 12, 10)).map(|start| start.timestamp()).map_err(|err| err.to_string()));
        assert!(until("now").is_ok_and(|end| end <= Timestamp::now()));
        assert!(until("2 hours ago").is_err(), "offsets in hours are not read");
    }

    /// DEV-1963: `until` alone covers the 30 days up to its end.
    #[test]
    fn until_alone_starts_thirty_days_before_it() {
        let last_instant = |date: Date| local_day_end(date).map_err(|err| err.to_string());
        let day = jiff::civil::date(2025, 7, 1);
        assert_eq!(parse_since_until(None, Some("2025-07-01")), Ok((local_day_start(day - days(29)).unwrap().timestamp(), last_instant(day).unwrap())));
        let noon = utc(day, 12, 0, 0);
        assert_eq!(parse_since_until(None, Some("2025-07-01T12:00:00Z")).map(|(_, end)| end), Ok(noon));
        assert_eq!(parse_since_until(None, Some("2025-07-01T12:00:00Z")).ok().map(|(start, _)| start), add_local_span(noon, Span::new().days(-30)));

        let (start, end) = parse_since_until(None, None).unwrap();
        assert_eq!(end.duration_since(start), days(30));

        for early in ["-9999-01-10", "-009999-01-10T00:00:00Z"] {
            let err = parse_since_until(None, Some(early)).unwrap_err();
            assert!(err.contains("--until") && err.contains(early), "{err}");
        }
    }

    /// DEV-2092: a bare offset as `until` is the day that long ago, in full.
    #[test]
    fn until_a_bare_offset_is_the_day_that_long_ago() {
        let today = local_today();
        for (bare, signed, date) in [
            ("14d", "-14d", today - days(14)),
            (" 2W ", "-2w", today - weeks(2)),
            ("3 days", "-3 days", today - days(3)),
            ("1 week", "1 week ago", today - weeks(1)),
            ("0d", "today", today),
        ] {
            let window = parse_since_until(None, Some(bare));
            assert_eq!(window, Ok((local_day_start(date - days(29)).unwrap().timestamp(), local_day_end(date).unwrap())), "{bare:?}");
            assert_eq!(window, parse_since_until(None, Some(signed)), "{bare:?} and {signed:?}");
        }
        let between = (local_day_start(today - days(30)).unwrap().timestamp(), local_day_end(today - days(14)).unwrap());
        assert_eq!(parse_since_until(Some("30d"), Some("14d")), Ok(between));
        assert!(parse_since_until(Some("7d"), Some("14d")).is_err_and(|err| err.contains("is later than --until")));
        assert_eq!(parse_since_until(None, Some("+2w")).map(|(_, end)| end), Ok(local_day_end(today + weeks(2)).unwrap()));
        assert!(parse_human_datetime_to_utc("14d").is_err(), "elsewhere a bare offset names no day");
    }

    /// DEV-2132: a minus sign counts back for `since` too.
    #[test]
    fn since_a_bare_or_minus_offset_starts_with_the_day_that_long_ago() {
        let today = local_today();
        let day_start = |date: Date| Ok(local_day_start(date).unwrap().timestamp());
        let since = |text: &str| parse_since_until(Some(text), Some("+9w")).map(|(start, _)| start);
        for (text, date) in [
            ("14d", today - days(14)),
            ("+14d", today - days(14)),
            ("-14d", today - days(14)),
            (" -2W ", today - weeks(2)),
            ("-14 days", today - days(14)),
            ("-1 week", today - weeks(1)),
            ("-0d", today),
            ("3 days ago", today - days(3)),
            ("yesterday", today - days(1)),
            ("2025-07-01", jiff::civil::date(2025, 7, 1)),
        ] {
            assert_eq!(since(text), day_start(date), "{text:?}");
        }
        assert_eq!(parse_since_until(Some("-30d"), Some("-14d")), parse_since_until(Some("30d"), Some("14d")));
        assert!(parse_since_until(Some("-7d"), Some("-14d")).is_err_and(|err| err.contains("is later than --until")));
        for huge in ["-99999999999d", "-99999999d", "-9223372036854775807w"] {
            assert_eq!(since(huge), Err(format!("Invalid --since offset: '{huge}' is out of range")));
        }
        assert_eq!(since("-foo"), Err("Invalid --since value: '-foo'".to_string()));
    }

    #[test]
    fn until_that_names_no_time_is_an_error_naming_the_option() {
        for bad in ["foo", "99999999999d", "99999999d", "9223372036854775807w", "99999999999999999999d", "-99999999999d", "+3000000d"] {
            let err = parse_since_until(None, Some(bad)).unwrap_err();
            assert!(err.contains("Invalid --until") && err.contains(&format!("'{bad}'")), "{err}");
        }
    }

    #[test]
    fn since_later_than_until_names_both_options_and_dates() {
        let err = parse_since_until(Some("2025-07-10"), Some("2025-07-01")).unwrap_err();
        for part in ["--since", "2025-07-10 00:00:00", "--until", "2025-07-01 23:59:59"] {
            assert!(err.contains(part), "{part}: {err}");
        }
        let err = parse_since_until(Some("tomorrow"), None).unwrap_err();
        assert!(err.contains("--since") && err.contains("--until (now, "), "{err}");
    }

    #[test]
    fn weekday_phrases_on_the_named_day_and_on_another_day() {
        let friday = jiff::civil::date(2026, 12, 25);
        let wednesday = friday - days(2);
        for (phrase, on_friday) in [("this friday", friday), ("by fri", friday), ("next friday", friday + weeks(1)), ("fri", friday + weeks(1))] {
            assert_eq!(parse_weekday_phrases(phrase, friday), Some(on_friday), "{phrase} on a Friday");
            assert_eq!(parse_weekday_phrases(phrase, wednesday), Some(friday), "{phrase} on a Wednesday");
        }
        assert_eq!(parse_weekday_phrases("this week", friday), None);
    }

    /// DEV-2141: a unit is a whole word, not any word that starts like one.
    #[test]
    fn offsets_read_whole_unit_words_only() {
        let since = |text: &str| parse_since_until(Some(text), Some("+9w"));
        for word in ["weekdays", "weekday", "weekend", "decades", "dozen", "dayz", "businessdays", "businessfoo"] {
            for text in [format!("in 3 {word}"), format!("+3 {word}"), format!("-3 {word}"), format!("3 {word} ago")] {
                let err = parse_human_datetime_to_utc(&text).unwrap_err();
                assert!(err.starts_with(&format!("Invalid date/time: '{text}'")), "{err}");
            }
            let bare = format!("3 {word}");
            assert_eq!(parse_duration_like(&bare), None, "{bare:?}");
            assert_eq!(parse_time_span(&bare), None, "{bare:?}");
            assert_eq!(since(&bare), Err(format!("Invalid --since value: '{bare}'")));
            let err = parse_since_until(None, Some(&bare)).unwrap_err();
            assert!(err.starts_with(&format!("Invalid --until value: '{bare}'")), "{err}");
        }
        assert!(parse_human_datetime_to_utc("+3 business weeks").is_err());

        let today = local_today();
        let day = |text: &str| parse_human_datetime_to_utc(text).map(local_date);
        for (units, length) in [(["d", "day", "days", "D", "Days"], days(3)), (["w", "week", "weeks", "W", "WEEKS"], weeks(3))] {
            for unit in units {
                assert_eq!(day(&format!("in 3 {unit}")), Ok(today + length), "in 3 {unit}");
                assert_eq!(day(&format!("+3 {unit}")), Ok(today + length), "+3 {unit}");
                assert_eq!(day(&format!("-3 {unit}")), Ok(today - length), "-3 {unit}");
                assert_eq!(day(&format!("3 {unit} ago")), Ok(today - length), "3 {unit} ago");
                let bare = format!("3 {unit}");
                assert_eq!(parse_duration_like(&bare), Some(length), "{bare}");
                assert_eq!(since(&bare).map(|(start, _)| local_date(start)), Ok(today - length), "{bare}");
            }
        }
        for text in ["+3bd", "+3 business days", "+3 Business Day"] {
            assert_eq!(day(text).ok(), add_business_days(today, 3), "{text}");
        }
        for text in ["+1 business day", "next business day"] {
            assert_eq!(day(text).ok(), add_business_days(today, 1), "{text}");
        }
    }
}

#[cfg(test)]
mod sprint_duration_tests {
    use super::*;

    #[test]
    fn sprint_length_accepts_days_and_weeks_only() {
        assert_eq!(parse_sprint_length("2w").map(Span::fieldwise), Ok(Span::new().weeks(2).fieldwise()));
        assert_eq!(parse_sprint_length(" 14D ").map(Span::fieldwise), Ok(Span::new().days(14).fieldwise()));
        assert_eq!(parse_sprint_length("3 weeks").map(Span::fieldwise), Ok(Span::new().weeks(3).fieldwise()));
        assert_eq!(parse_sprint_length("1 day").map(Span::fieldwise), Ok(Span::new().days(1).fieldwise()));
        assert_eq!(parse_sprint_length("520w").map(Span::fieldwise), Ok(Span::new().weeks(520).fieldwise()));
        for invalid in ["", "12h", "0d", "-2w", "+2w", "2", "w", "2 dogs", "2.5w", "1y", "3651d"] {
            assert!(parse_sprint_length(invalid).is_err(), "{invalid:?} should be rejected");
        }
    }

    #[test]
    fn sprint_overdue_after_accepts_hours_and_zero() {
        assert_eq!(parse_sprint_overdue_after("12h").map(Span::fieldwise), Ok(Span::new().hours(12).fieldwise()));
        assert_eq!(parse_sprint_overdue_after("0d").map(Span::fieldwise), Ok(Span::new().fieldwise()));
        assert_eq!(parse_sprint_overdue_after("2 hours").map(Span::fieldwise), Ok(Span::new().hours(2).fieldwise()));
        assert_eq!(parse_sprint_overdue_after("87600h").map(Span::fieldwise), Ok(Span::new().hours(87600).fieldwise()));
        for invalid in ["87601h", "soon", "-1d", "99999999999999999999h"] {
            assert!(parse_sprint_overdue_after(invalid).is_err(), "{invalid:?} should be rejected");
        }
    }

    #[test]
    fn duration_like_treats_out_of_range_counts_as_unparseable() {
        assert_eq!(parse_duration_like("9223372036854775807w"), None);
        assert_eq!(parse_duration_like("9223372036854775807 days"), None);
        assert_eq!(parse_duration_like("2w"), Some(weeks(2)));
    }

    #[test]
    fn time_spans_read_hours_and_plain_durations_do_not() {
        for span in ["12h", "12 h", "12 hours", " 12H "] {
            assert_eq!(parse_time_span(span), Some(Duration::from_hours(12)), "{span:?}");
            assert_eq!(parse_duration_like(span), None, "{span:?}");
        }
        assert_eq!(parse_time_span("2w"), Some(weeks(2)));
        for unreadable in ["", "h", "soon", "1.5h", "9223372036854775807h", "9223372036854775807w"] {
            assert_eq!(parse_time_span(unreadable), None, "{unreadable:?}");
        }
    }
}

#[cfg(test)]
mod rfc3339_tests {
    use super::*;

    fn at(nanos: i32) -> Timestamp {
        utc(jiff::civil::date(2026, 11, 17), 18, 13, 11) + Duration::new(0, nanos)
    }

    /// Task files written before the move to jiff (DEV-669) and after it carry the same bytes.
    #[test]
    fn writes_the_shapes_chrono_wrote() {
        assert_eq!(at(0).to_rfc3339(), "2026-11-17T18:13:11+00:00");
        assert_eq!(at(120_000_000).to_rfc3339(), "2026-11-17T18:13:11.120+00:00");
        assert_eq!(at(123_456_000).to_rfc3339(), "2026-11-17T18:13:11.123456+00:00");
        assert_eq!(at(123_456_789).to_rfc3339(), "2026-11-17T18:13:11.123456789+00:00");
        assert_eq!(at(1).to_rfc3339(), "2026-11-17T18:13:11.000000001+00:00");
        assert_eq!(at(0).to_rfc3339_z(), "2026-11-17T18:13:11Z");
        assert_eq!(at(5_000_000).to_rfc3339_z(), "2026-11-17T18:13:11.005Z");
        assert_eq!(utc(jiff::civil::date(33, 1, 2), 3, 4, 5).to_rfc3339(), "0033-01-02T03:04:05+00:00");
    }

    #[test]
    fn reads_what_it_writes_and_offset_forms() {
        for nanos in [0, 120_000_000, 123_456_000, 123_456_789] {
            assert_eq!(parse_rfc3339(&at(nanos).to_rfc3339()).ok(), Some(at(nanos)));
            assert_eq!(parse_rfc3339(&at(nanos).to_rfc3339_z()).ok(), Some(at(nanos)));
        }
        assert_eq!(parse_rfc3339("2026-11-17T13:13:11-05:00").ok(), Some(at(0)));
        assert_eq!(parse_rfc3339("2026-11-17t18:13:11z").ok(), Some(at(0)));
        assert!(parse_rfc3339("2026-11-17").is_err());
        assert!(parse_rfc3339("2026-11-17T18:13:11").is_err());
    }
}

#[cfg(test)]
mod stored_due_tests {
    use super::*;

    #[test]
    fn stored_datetime_parses_rfc3339_naive_and_date_only() {
        assert!(parse_stored_datetime_to_utc("2026-06-15T10:00:00Z").is_some());
        assert!(parse_stored_datetime_to_utc("2026-06-15T10:00:00+02:00").is_some());
        assert!(parse_stored_datetime_to_utc("2026-06-15").is_some());
        assert!(parse_stored_datetime_to_utc("2026-06-15 10:00").is_some());
        assert!(parse_stored_datetime_to_utc("today").is_none());
        assert!(parse_stored_datetime_to_utc("").is_none());
        assert!(parse_stored_datetime_to_utc("not a date").is_none());
    }

    #[test]
    fn date_only_due_keeps_identity_and_sort_instant_resolves() {
        let date = jiff::civil::date(2026, 11, 1); // US DST fall-back day
        assert_eq!(parse_stored_due("2026-11-01"), Some(StoredDue::Date(date)));
        // The sortable instant resolves even where midnight is ambiguous and
        // maps back onto the same local date.
        let instant = parse_stored_datetime_to_utc("2026-11-01").expect("date-only must resolve to a sortable instant");
        assert_eq!(local_date(instant), date);
    }
}
