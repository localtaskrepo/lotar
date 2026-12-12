//! Insights (DEV-91, on the server since DEV-1364): each task's timeline from its history, then the counts,
//! percentiles, series and breakdowns the Insights page shows. The page used to load every ticket with its history
//! (5 MB on standards) and compute this in the browser; the rules here are the ones it used.

use crate::api_types::{
    InsightsBucket, InsightsCompletedBy, InsightsCompletedTask, InsightsCount, InsightsGroup, InsightsOpenTask, InsightsPeriodStats, InsightsRange,
    InsightsResponse, InsightsSeries, InsightsStatusTime, TaskDTO,
};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const DAY_MS: i64 = 86_400_000;
/// Open work unchanged this long counts as stale.
const STALE_DAYS: i64 = 14;

/// The period the page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsightsPeriod {
    /// The last `n` days, ending now.
    Days(i64),
    /// From the earliest task creation (at least 30 days) to now.
    All,
    /// Local days `from` through `to`, both included.
    Custom { from: Date, to: Date },
}

impl InsightsPeriod {
    /// `period` (7d, 30d, 90d, 180d, 365d, all; default 30d), or `from` and `to` (YYYY-MM-DD).
    pub fn parse(period: Option<&str>, from: Option<&str>, to: Option<&str>) -> Result<Self, String> {
        let day = |name: &str, value: &str| {
            // jiff also reads compact days (20260101); the API takes only YYYY-MM-DD.
            let value = value.trim();
            let shaped = value.len() == 10 && value.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() });
            shaped.then(|| value.parse::<Date>().ok()).flatten().ok_or_else(|| format!("{name} '{value}' is not a YYYY-MM-DD day"))
        };
        match (from, to) {
            (Some(from), Some(to)) => {
                if period.is_some_and(|period| period.trim() != "custom") {
                    return Err("period and from/to exclude each other".into());
                }
                let (from, to) = (day("from", from)?, day("to", to)?);
                if to < from {
                    return Err(format!("to {to} is before from {from}"));
                }
                Ok(Self::Custom { from, to })
            }
            (Some(_), None) | (None, Some(_)) => Err("a custom range needs both from and to".into()),
            (None, None) => match period.map(str::trim).unwrap_or("30d") {
                "7d" => Ok(Self::Days(7)),
                "30d" => Ok(Self::Days(30)),
                "90d" => Ok(Self::Days(90)),
                "180d" => Ok(Self::Days(180)),
                "365d" => Ok(Self::Days(365)),
                "all" => Ok(Self::All),
                "custom" => Err("period custom needs from and to".into()),
                other => Err(format!("Unknown period '{other}': use 7d, 30d, 90d, 180d, 365d or all")),
            },
        }
    }
}

/// Status comparison key: case, spaces, `_` and `-` are ignored.
pub fn status_key(value: &str) -> String {
    value.chars().filter(|c| !c.is_whitespace() && *c != '_' && *c != '-').flat_map(char::to_lowercase).collect()
}

fn parse_ms(value: &str) -> Option<i64> {
    value.trim().parse::<Timestamp>().ok().map(Timestamp::as_millisecond)
}

/// Local midnight of `day` in `tz`, in ms.
fn day_start(day: Date, tz: &TimeZone) -> i64 {
    // A day starts in every zone; only dates outside jiff's range fail, and those never come from a parsed day.
    day.to_zoned_datetime(tz.clone()).map_or(0, |zoned| zoned.timestamp().as_millisecond())
}

fn local_date(at: i64, tz: &TimeZone) -> Date {
    Timestamp::from_millisecond(at).unwrap_or(Timestamp::UNIX_EPOCH).to_zoned_datetime(tz.clone()).date()
}

/// Bug-like task types (Bug, Defect, Incident, Regression, Hotfix, also plural).
pub fn is_bug_type(value: &str) -> bool {
    value
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .map(str::to_lowercase)
        .any(|word| ["bug", "defect", "incident", "regression", "hotfix"].iter().any(|bug| word == *bug || word.strip_suffix('s') == Some(bug)))
}

struct StatusChange {
    at: i64,
    old: Option<String>,
    next: Option<String>,
}

struct Timeline<'a> {
    task: &'a TaskDTO,
    created: Option<i64>,
    changes: Vec<StatusChange>,
    /// History entries and comments: time and actor.
    entries: Vec<(i64, String)>,
    done_keys: HashSet<String>,
    started_at: Option<i64>,
    done_at: Option<i64>,
    reopened_at: Vec<i64>,
    is_done: bool,
    in_progress: bool,
}

fn project_of(id: &str) -> &str {
    id.rsplit_once('-').map_or(id, |(project, _)| project)
}

fn read_history(task: &TaskDTO) -> (Vec<StatusChange>, Vec<(i64, String)>) {
    let mut changes = Vec::new();
    let mut entries = Vec::new();
    for entry in &task.history {
        let Some(at) = parse_ms(&entry.at) else { continue };
        // Older files mark each comment in history too; the comment counts below.
        if entry.changes.is_empty() || entry.changes.iter().any(|change| change.field != "comment_added") {
            entries.push((at, entry.actor.as_deref().unwrap_or("").trim().to_string()));
        }
        for change in entry.changes.iter().filter(|change| change.field == "status") {
            changes.push(StatusChange { at, old: change.old.clone(), next: change.new.clone() });
        }
    }
    for comment in &task.comments {
        if let Some(at) = parse_ms(&comment.date) {
            entries.push((at, comment.author.as_deref().unwrap_or("").trim().to_string()));
        }
    }
    changes.sort_by_key(|change| change.at);
    (changes, entries)
}

/// Each project's starting status, inferred from history: the status most tasks were in before their first recorded
/// move (ties: the alphabetically first key).
fn infer_initial_statuses(tasks: &[&TaskDTO]) -> HashMap<String, String> {
    let mut votes: HashMap<String, BTreeMap<String, usize>> = HashMap::new();
    for task in tasks {
        let mut first: Option<(i64, &str)> = None;
        for entry in &task.history {
            let Some(at) = parse_ms(&entry.at) else { continue };
            for change in entry.changes.iter().filter(|change| change.field == "status") {
                if let Some(old) = change.old.as_deref().filter(|old| !old.is_empty())
                    && first.is_none_or(|(first_at, _)| at < first_at)
                {
                    first = Some((at, old));
                }
            }
        }
        if let Some((_, old)) = first {
            *votes.entry(project_of(&task.id).to_string()).or_default().entry(status_key(old)).or_default() += 1;
        }
    }
    votes
        .into_iter()
        .filter_map(|(project, tally)| {
            // BTreeMap iterates keys in order, so the first maximum is the alphabetically first.
            let mut best: Option<(&String, usize)> = None;
            for (key, count) in &tally {
                if best.is_none_or(|(_, best_count)| *count > best_count) {
                    best = Some((key, *count));
                }
            }
            best.map(|(key, _)| (project, key.clone()))
        })
        .collect()
}

fn build_timeline<'a>(task: &'a TaskDTO, initial_status: Option<&str>) -> Timeline<'a> {
    let is_done = task.task_state.as_ref().is_some_and(|state| state.is_done);
    let done_keys: HashSet<String> = task.task_state.as_ref().map(|state| state.done_states.iter().map(|s| status_key(s)).collect()).unwrap_or_default();
    let created = parse_ms(&task.created);
    let (changes, entries) = read_history(task);
    let first = changes.first();
    let initial_key: Option<String> = match first {
        Some(first) => Some(status_key(first.old.as_deref().unwrap_or(""))).filter(|key| !key.is_empty()).or_else(|| initial_status.map(str::to_string)),
        None => initial_status.map(str::to_string),
    };
    let is_done_key = |key: &str| done_keys.contains(key);
    let is_active_key = |key: &str| !key.is_empty() && Some(key) != initial_key.as_deref() && !is_done_key(key);

    let mut started_at = None;
    let mut in_done = match first {
        Some(first) => is_done_key(&status_key(first.old.as_deref().unwrap_or(""))),
        None => is_done,
    };
    let mut done_candidate = if in_done { created } else { None };
    let mut reopened_at = Vec::new();
    for change in &changes {
        let next_key = status_key(change.next.as_deref().unwrap_or(""));
        if started_at.is_none() && is_active_key(&next_key) {
            started_at = Some(change.at);
        }
        let next_done = is_done_key(&next_key);
        if next_done && !in_done {
            done_candidate = Some(change.at);
        }
        if !next_done && in_done {
            done_candidate = None;
            reopened_at.push(change.at);
        }
        in_done = next_done;
    }
    let current_key = status_key(task.status.as_str());
    // Created straight into an active status: work started at creation.
    if started_at.is_none() && changes.is_empty() && initial_key.is_some() && is_active_key(&current_key) {
        started_at = created;
    }
    let done_at = if is_done { done_candidate.or_else(|| changes.last().map(|change| change.at)).or(created) } else { None };
    let in_progress = !is_done && started_at.is_some() && Some(current_key.as_str()) != initial_key.as_deref();
    Timeline { task, created, changes, entries, done_keys, started_at, done_at, reopened_at, is_done, in_progress }
}

fn is_bug(timeline: &Timeline) -> bool {
    is_bug_type(timeline.task.task_type.as_str())
}

fn in_range(at: Option<i64>, range: InsightsRange) -> bool {
    at.is_some_and(|at| at >= range.start && at < range.end)
}

/// Linear-interpolated percentile (p in 0..100); none for no values.
pub fn percentile(values: &[f64], p: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (p.clamp(0.0, 100.0) / 100.0) * (sorted.len() - 1) as f64;
    let (low, high) = (rank.floor() as usize, rank.ceil() as usize);
    let low_value = sorted[low];
    Some(low_value + (sorted[high] - low_value) * (rank - low as f64))
}

/// Minimum samples before a percentile is shown or used for flagging.
const MIN_PERCENTILE_SAMPLES: usize = 5;

fn stable_percentile(values: &[f64], p: f64) -> Option<f64> {
    if values.len() >= MIN_PERCENTILE_SAMPLES { percentile(values, p) } else { None }
}

fn cycle_days(timeline: &Timeline) -> Option<f64> {
    match (timeline.started_at, timeline.done_at) {
        (Some(start), Some(done)) if done >= start => Some((done - start) as f64 / DAY_MS as f64),
        _ => None,
    }
}

fn lead_days(timeline: &Timeline) -> Option<f64> {
    match (timeline.created, timeline.done_at) {
        (Some(created), Some(done)) if done >= created => Some((done - created) as f64 / DAY_MS as f64),
        _ => None,
    }
}

/// Whether a completed task met its due date (end of the due day in `tz`).
fn met_due_date(timeline: &Timeline, tz: &TimeZone) -> Option<bool> {
    let due = timeline.task.due_date.as_deref().map(str::trim).filter(|due| !due.is_empty())?;
    let done_at = timeline.done_at?;
    let deadline = match due.parse::<Date>() {
        Ok(day) if due.len() == 10 => day.tomorrow().ok().map(|next| day_start(next, tz) - 1),
        _ => parse_ms(due),
    }?;
    Some(done_at <= deadline)
}

/// The range a period covers, ending `now`.
fn period_range(period: &InsightsPeriod, now: i64, tz: &TimeZone, timelines: &[Timeline]) -> InsightsRange {
    match period {
        InsightsPeriod::Days(days) => InsightsRange { start: now - days * DAY_MS, end: now },
        InsightsPeriod::All => {
            let earliest = timelines.iter().filter_map(|timeline| timeline.created).fold(now - 30 * DAY_MS, i64::min);
            InsightsRange { start: earliest, end: now }
        }
        InsightsPeriod::Custom { from, to } => {
            let end = to.tomorrow().map_or(day_start(*to, tz) + DAY_MS, |next| day_start(next, tz));
            InsightsRange { start: day_start(*from, tz), end }
        }
    }
}

fn unit_for(range: InsightsRange) -> &'static str {
    let days = (range.end - range.start) as f64 / DAY_MS as f64;
    if days <= 14.0 {
        "day"
    } else if days <= 120.0 {
        "week"
    } else {
        "month"
    }
}

/// Chart buckets: local days up to two weeks, weeks from Monday up to ~4 months, months beyond.
fn buckets_for(range: InsightsRange, unit: &str, tz: &TimeZone) -> Vec<InsightsBucket> {
    let first_day = local_date(range.start, tz);
    let mut day = match unit {
        "day" => first_day,
        "week" => first_day.checked_sub((first_day.weekday().to_monday_zero_offset() as i64).days()).unwrap_or(first_day),
        _ => first_day.first_of_month(),
    };
    let mut buckets = Vec::new();
    let mut start = day_start(day, tz);
    while start < range.end {
        let next = match unit {
            "day" => day.checked_add(1.day()),
            "week" => day.checked_add(7.days()),
            _ => day.checked_add(1.month()),
        };
        let Ok(next) = next else { break };
        let end = day_start(next, tz);
        if end <= start {
            break;
        }
        buckets.push(InsightsBucket { start, end, partial: start < range.start || end > range.end });
        day = next;
        start = end;
    }
    buckets
}

fn count_per_bucket(times: impl Iterator<Item = Option<i64>>, buckets: &[InsightsBucket]) -> Vec<usize> {
    let mut counts = vec![0; buckets.len()];
    for at in times.flatten() {
        if let Some(index) = buckets.iter().position(|bucket| at >= bucket.start && at < bucket.end) {
            counts[index] += 1;
        }
    }
    counts
}

/// Open at the end of each bucket (or now): created before it and not done by then.
fn open_at_bucket_ends(timelines: &[Timeline], buckets: &[InsightsBucket], now: i64, keep: impl Fn(&Timeline) -> bool) -> Vec<usize> {
    buckets
        .iter()
        .map(|bucket| {
            let at = bucket.end.min(now);
            timelines.iter().filter(|t| keep(t) && t.created.is_some_and(|created| created < at) && t.done_at.is_none_or(|done| done >= at)).count()
        })
        .collect()
}

const DURATION_BIN_MAX_DAYS: [f64; 7] = [1.0, 3.0, 7.0, 14.0, 28.0, 90.0, f64::INFINITY];

fn duration_histogram(days: &[f64]) -> Vec<usize> {
    let mut bins = vec![0; DURATION_BIN_MAX_DAYS.len()];
    for value in days {
        if let Some(index) = DURATION_BIN_MAX_DAYS.iter().position(|max| value < max) {
            bins[index] += 1;
        }
    }
    bins
}

fn period_stats(timelines: &[Timeline], range: InsightsRange, tz: &TimeZone) -> InsightsPeriodStats {
    let completed: Vec<&Timeline> = timelines.iter().filter(|t| in_range(t.done_at, range)).collect();
    let created = timelines.iter().filter(|t| in_range(t.created, range));
    let lead: Vec<f64> = completed.iter().filter_map(|t| lead_days(t)).collect();
    let cycle: Vec<f64> = completed.iter().filter_map(|t| cycle_days(t)).collect();
    let due_results: Vec<bool> = completed.iter().filter_map(|t| met_due_date(t, tz)).collect();
    let bug_lead: Vec<f64> = completed.iter().filter(|t| is_bug(t)).filter_map(|t| lead_days(t)).collect();
    InsightsPeriodStats {
        created: created.clone().count(),
        completed: completed.len(),
        lead_p50: percentile(&lead, 50.0),
        cycle_p50: percentile(&cycle, 50.0),
        cycle_p85: stable_percentile(&cycle, 85.0),
        with_due: due_results.len(),
        on_time: due_results.iter().filter(|met| **met).count(),
        bugs_reported: created.filter(|t| is_bug(t)).count(),
        bugs_fixed: completed.iter().filter(|t| is_bug(t)).count(),
        bug_fix_p50: percentile(&bug_lead, 50.0),
        reopened: timelines.iter().filter(|t| t.reopened_at.iter().any(|at| in_range(Some(*at), range))).count(),
    }
}

fn groups(completed: &[&Timeline], buckets: &[InsightsBucket], key_of: impl Fn(&TaskDTO) -> String) -> Vec<InsightsGroup> {
    let mut by_key: BTreeMap<String, Vec<&Timeline>> = BTreeMap::new();
    for timeline in completed {
        by_key.entry(key_of(timeline.task)).or_default().push(timeline);
    }
    let mut list: Vec<InsightsGroup> = by_key
        .into_iter()
        .map(|(key, members)| InsightsGroup {
            count: members.len(),
            series: count_per_bucket(members.iter().map(|t| t.done_at), buckets),
            cycle_p50: percentile(&members.iter().filter_map(|t| cycle_days(t)).collect::<Vec<_>>(), 50.0),
            key,
        })
        .collect();
    list.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.key.cmp(&b.key)));
    list
}

/// Average days per completed task in each status before done, replayed from history (creation to done). Statuses
/// group case- and separator-insensitively under the first spelling met; done statuses are left out.
fn time_in_status(timelines: &[Timeline], range: InsightsRange) -> Vec<InsightsStatusTime> {
    struct Total {
        label: String,
        ms: i64,
        tasks: HashSet<String>,
        order: usize,
    }
    let mut totals: HashMap<String, Total> = HashMap::new();
    let mut completed_count = 0usize;
    for timeline in timelines {
        let (Some(created), Some(done_at)) = (timeline.created, timeline.done_at) else { continue };
        if !in_range(Some(done_at), range) {
            continue;
        }
        completed_count += 1;
        let mut status: Option<String> = match timeline.changes.first() {
            Some(first) => first.old.clone(),
            None => Some(timeline.task.status.as_str().to_string()),
        };
        let mut cursor = created;
        let mut add = |name: &Option<String>, until: i64, cursor: i64| {
            let Some(name) = name else { return };
            let key = status_key(name);
            if key.is_empty() || timeline.done_keys.contains(&key) || until <= cursor {
                return;
            }
            let order = totals.len();
            let entry = totals.entry(key).or_insert_with(|| Total { label: name.clone(), ms: 0, tasks: HashSet::new(), order });
            entry.ms += until - cursor;
            entry.tasks.insert(timeline.task.id.clone());
        };
        for change in &timeline.changes {
            if change.at > done_at {
                break;
            }
            add(&status, change.at, cursor);
            status = change.next.clone();
            cursor = change.at;
        }
        add(&status, done_at, cursor);
    }
    let mut list: Vec<(usize, InsightsStatusTime)> = totals
        .into_values()
        .map(|total| {
            (
                total.order,
                InsightsStatusTime {
                    status: total.label,
                    days: total.ms as f64 / DAY_MS as f64 / completed_count as f64,
                    share: total.tasks.len() as f64 / completed_count as f64,
                },
            )
        })
        .collect();
    list.sort_by(|a, b| b.1.days.total_cmp(&a.1.days).then(a.0.cmp(&b.0)));
    list.into_iter().map(|(_, entry)| entry).collect()
}

fn activity_by_actor(timelines: &[Timeline], range: InsightsRange) -> Vec<InsightsCount> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for timeline in timelines {
        for (at, actor) in &timeline.entries {
            if in_range(Some(*at), range) {
                *counts.entry(actor.as_str()).or_default() += 1;
            }
        }
    }
    let mut list: Vec<InsightsCount> = counts.into_iter().map(|(key, count)| InsightsCount { key: key.to_string(), count }).collect();
    list.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.key.cmp(&b.key)));
    list
}

/// Projects of `tasks`, each once.
pub fn projects_of(tasks: &[TaskDTO]) -> Vec<String> {
    let mut projects: Vec<String> = tasks.iter().map(|task| project_of(&task.id).to_string()).collect();
    projects.sort();
    projects.dedup();
    projects
}

/// Everything the Insights page shows for `tasks` (already filtered, deleted ones too when the filter asks for them).
/// `configured_initial` holds each project's first configured status, used when its history names no starting status.
pub fn compute(tasks: &[TaskDTO], period: &InsightsPeriod, tz: &TimeZone, now: i64, configured_initial: &HashMap<String, String>) -> InsightsResponse {
    let live: Vec<&TaskDTO> = tasks.iter().collect();
    let mut initial = infer_initial_statuses(&live);
    for (project, status) in configured_initial {
        initial.entry(project.clone()).or_insert_with(|| status_key(status));
    }
    let timelines: Vec<Timeline> = live.iter().map(|task| build_timeline(task, initial.get(project_of(&task.id)).map(String::as_str))).collect();

    let range = period_range(period, now, tz, &timelines);
    let previous = (!matches!(period, InsightsPeriod::All)).then(|| InsightsRange { start: 2 * range.start - range.end, end: range.start });
    let unit = unit_for(range);
    let buckets = buckets_for(range, unit, tz);

    let completed: Vec<&Timeline> = timelines.iter().filter(|t| in_range(t.done_at, range)).collect();
    let created: Vec<&Timeline> = timelines.iter().filter(|t| in_range(t.created, range)).collect();

    let mut bug_types: Vec<String> = Vec::new();
    for task in &live {
        let task_type = task.task_type.as_str();
        if is_bug_type(task_type) && !bug_types.iter().any(|known| known == task_type) {
            bug_types.push(task_type.to_string());
        }
    }

    let stale_cutoff = now - STALE_DAYS * DAY_MS;
    let stale_open = timelines.iter().filter(|t| !t.is_done && parse_ms(&t.task.modified).or(t.created).is_some_and(|at| at < stale_cutoff)).count();
    let open = timelines
        .iter()
        .filter(|t| !t.is_done)
        .map(|t| InsightsOpenTask {
            id: t.task.id.clone(),
            title: t.task.title.clone(),
            status: t.task.status.clone(),
            priority: t.task.priority.clone(),
            task_type: t.task.task_type.clone(),
            assignee: t.task.assignee.clone(),
            created: t.created.unwrap_or_default(),
            due_date: t.task.due_date.clone(),
            due_bucket: t.task.task_state.as_ref().and_then(|state| state.due_bucket),
            effort: t.task.effort.clone(),
            tags: t.task.tags.clone(),
            started_at: t.started_at.filter(|_| t.in_progress),
        })
        .collect();
    let mut completed_rows: Vec<InsightsCompletedTask> = completed
        .iter()
        .filter_map(|t| {
            Some(InsightsCompletedTask {
                id: t.task.id.clone(),
                title: t.task.title.clone(),
                assignee: t.task.assignee.clone(),
                done_at: t.done_at?,
                cycle_days: cycle_days(t),
            })
        })
        .collect();
    completed_rows.sort_by(|a, b| b.done_at.cmp(&a.done_at).then_with(|| a.id.cmp(&b.id)));

    let series = InsightsSeries {
        created: count_per_bucket(created.iter().map(|t| t.created), &buckets),
        completed: count_per_bucket(completed.iter().map(|t| t.done_at), &buckets),
        bugs_reported: count_per_bucket(created.iter().filter(|t| is_bug(t)).map(|t| t.created), &buckets),
        bugs_fixed: count_per_bucket(completed.iter().filter(|t| is_bug(t)).map(|t| t.done_at), &buckets),
        open: open_at_bucket_ends(&timelines, &buckets, now, |_| true),
        open_bugs: open_at_bucket_ends(&timelines, &buckets, now, |t| is_bug_type(t.task.task_type.as_str())),
    };
    let cycle: Vec<f64> = completed.iter().filter_map(|t| cycle_days(t)).collect();
    let text = |value: &str| value.trim().to_string();
    let server_tz = crate::utils::time::local_tz();
    let server_day_end = local_date(now, &server_tz).tomorrow().map_or(now + DAY_MS, |day| day_start(day, &server_tz));
    InsightsResponse {
        total: live.len(),
        server_day_end,
        range,
        previous,
        unit: unit.to_string(),
        open,
        stale_open,
        completed: completed_rows,
        bug_types,
        current: period_stats(&timelines, range, tz),
        previous_stats: previous.map(|previous| period_stats(&timelines, previous, tz)),
        series,
        cycle_histogram: duration_histogram(&cycle),
        completed_by: InsightsCompletedBy {
            task_type: groups(&completed, &buckets, |task| text(task.task_type.as_str())),
            priority: groups(&completed, &buckets, |task| text(task.priority.as_str())),
            assignee: groups(&completed, &buckets, |task| text(task.assignee.as_deref().unwrap_or(""))),
            project: groups(&completed, &buckets, |task| project_of(&task.id).to_string()),
        },
        time_in_status: time_in_status(&timelines, range),
        activity: activity_by_actor(&timelines, range),
        buckets,
    }
}

#[cfg(test)]
#[path = "insights_tests.rs"]
mod tests;
