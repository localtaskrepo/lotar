use super::*;
use serde_json::{Value, json};

const UTC: TimeZone = TimeZone::UTC;

fn ms(at: &str) -> i64 {
    parse_ms(at).expect("timestamp")
}

/// A task as the list query returns it; `done` sets its runtime state with the done states Done and WontDo.
fn task(fields: &Value, done: bool) -> TaskDTO {
    let mut value = json!({
        "id": "P-1", "title": "T", "status": "Todo", "priority": "Medium", "task_type": "Feature",
        "created": "2026-01-01T00:00:00Z", "modified": "2026-01-01T00:00:00Z",
        "task_state": {"is_done": done, "done_states": ["Done", "WontDo"], "due_bucket": null, "calendar_day": "2026-02-01"},
    });
    for (key, field) in fields.as_object().expect("object") {
        value[key] = field.clone();
    }
    serde_json::from_value(value).expect("task dto")
}

fn moves(list: &[(&str, &str, &str)]) -> Value {
    Value::Array(list.iter().map(|(at, old, new)| json!({"at": at, "actor": "ana", "changes": [{"field": "status", "old": old, "new": new}]})).collect())
}

fn agents() -> HashSet<String> {
    ["claude", "triage"].map(String::from).into()
}

/// Projects whose first configured status is Todo.
/// Each project starts at Todo, waits in Blocked and HelpNeeded and drops work in Dropped; Bug is its bug type.
fn todo_first(projects: &[&str]) -> HashMap<String, ProjectRoles> {
    let statuses = ProjectRoles {
        initial: Some("Todo".to_string()),
        waiting: vec!["Blocked".to_string(), "HelpNeeded".to_string()],
        wont_do: vec!["Dropped".to_string()],
        bug_types: vec![TaskType::from("Bug")],
        ..Default::default()
    };
    projects.iter().map(|project| (project.to_string(), statuses.clone())).collect()
}

#[test]
fn period_parses_presets_and_custom_days() {
    assert_eq!(InsightsPeriod::parse(None, None, None), Ok(InsightsPeriod::Days(30)));
    assert_eq!(InsightsPeriod::parse(Some("all"), None, None), Ok(InsightsPeriod::All));
    assert!(InsightsPeriod::parse(Some("5d"), None, None).is_err());
    assert!(InsightsPeriod::parse(None, Some("2026-01-02"), None).is_err());
    assert!(InsightsPeriod::parse(None, Some("2026-01-02"), Some("2026-01-01")).is_err());
    assert!(InsightsPeriod::parse(None, Some("2026-1-2"), Some("2026-01-03")).is_err());
    assert!(InsightsPeriod::parse(None, Some("20260101"), Some("20260102")).is_err(), "compact days");
    assert!(InsightsPeriod::parse(None, Some(""), Some("")).is_err(), "empty days");
    assert!(InsightsPeriod::parse(Some(""), None, None).is_err(), "empty period");
    assert_eq!(
        InsightsPeriod::parse(Some("custom"), Some("2026-01-02"), Some("2026-01-03")),
        Ok(InsightsPeriod::Custom { from: "2026-01-02".parse().unwrap(), to: "2026-01-03".parse().unwrap() })
    );
}

/// DEV-1875: only the types a project lists are bugs, whatever their names say; case is ignored.
#[test]
fn bug_types_come_from_the_config_not_their_names() {
    let types = |id: &str, task_type: &str| task(&json!({"id": id, "task_type": task_type}), false);
    let tasks = [types("P-1", "bug"), types("P-2", "Defect"), types("Q-1", "Fehler"), types("Q-2", "Bug"), types("R-1", "Bug")];
    let mut configured = todo_first(&["P", "R"]);
    configured.insert("Q".to_string(), ProjectRoles { bug_types: vec![TaskType::from("fehler")], ..Default::default() });
    configured.insert("R".to_string(), ProjectRoles::default());
    let answer = compute(&tasks, &InsightsPeriod::Days(30), &UTC, ms("2026-01-10T00:00:00Z"), &configured, &agents());
    assert_eq!(answer.bug_types, ["bug", "Fehler"]);
    assert_eq!(answer.current.bugs_reported, 2);
    let bugs: Vec<&str> = answer.open.iter().filter(|row| row.bug).map(|row| row.id.as_str()).collect();
    assert_eq!(bugs, ["P-1", "Q-1"]);
}

#[test]
fn timeline_finds_start_done_and_reopening() {
    let dto = task(
        &json!({"status": "Done", "history": moves(&[
            ("2026-01-02T00:00:00Z", "Todo", "InProgress"),
            ("2026-01-03T00:00:00Z", "InProgress", "Done"),
            ("2026-01-04T00:00:00Z", "Done", "InProgress"),
            ("2026-01-06T00:00:00Z", "InProgress", "Done"),
        ])}),
        true,
    );
    let timeline = build_timeline(&dto, &[], &HashSet::new());
    assert_eq!(timeline.started_at, Some(ms("2026-01-02T00:00:00Z")));
    assert_eq!(timeline.done_at, Some(ms("2026-01-06T00:00:00Z")), "the final done stretch");
    assert_eq!(timeline.reopened_at, vec![ms("2026-01-04T00:00:00Z")]);
    assert_eq!(cycle_days(&timeline), Some(4.0));
    assert_eq!(lead_days(&timeline), Some(5.0));
}

#[test]
fn created_into_an_active_status_starts_at_creation() {
    let dto = task(&json!({"status": "InProgress"}), false);
    let timeline = build_timeline(&dto, &["todo".to_string()], &HashSet::new());
    assert_eq!(timeline.started_at, Some(ms("2026-01-01T00:00:00Z")));
    assert!(timeline.in_progress);
    // Without a known starting status nothing counts as started.
    assert_eq!(build_timeline(&dto, &[], &HashSet::new()).started_at, None);
}

#[test]
fn starting_status_is_the_most_common_first_old_status() {
    let a = task(&json!({"id": "P-1", "history": moves(&[("2026-01-02T00:00:00Z", "Backlog", "Doing")])}), false);
    let b = task(&json!({"id": "P-2", "history": moves(&[("2026-01-02T00:00:00Z", "back-log", "Doing")])}), false);
    let c = task(&json!({"id": "P-3", "history": moves(&[("2026-01-02T00:00:00Z", "Todo", "Doing")])}), false);
    let inferred = infer_initial_statuses(&[&a, &b, &c]);
    assert_eq!(inferred.get("P").map(String::as_str), Some("backlog"));
}

#[test]
fn due_dates_hold_to_the_end_of_the_local_day() {
    let la = TimeZone::get("America/Los_Angeles").expect("tz");
    // Done 2026-01-10 at 23:00 in Los Angeles (07:00 UTC the next day).
    let dto = task(&json!({"status": "Done", "due_date": "2026-01-10", "history": moves(&[("2026-01-11T07:00:00Z", "Todo", "Done")])}), true);
    let timeline = build_timeline(&dto, &[], &HashSet::new());
    assert_eq!(met_due_date(&timeline, &la), Some(true));
    assert_eq!(met_due_date(&timeline, &UTC), Some(false));
}

#[test]
fn buckets_follow_days_weeks_from_monday_and_months() {
    let now = ms("2026-02-04T12:00:00Z"); // a Wednesday
    let days = period_range(&InsightsPeriod::Days(7), now, &UTC, &[]);
    let list = buckets_for(days, unit_for(days), &UTC);
    assert_eq!(unit_for(days), "day");
    assert_eq!(list.len(), 8);
    assert!(list[0].partial && !list[1].partial && list[7].partial);

    let month = period_range(&InsightsPeriod::Days(30), now, &UTC, &[]);
    let weeks = buckets_for(month, unit_for(month), &UTC);
    assert_eq!(unit_for(month), "week");
    assert_eq!(weeks[0].start, ms("2026-01-05T00:00:00Z"), "the Monday on or before the start");
    assert!(weeks.windows(2).all(|pair| pair[0].end == pair[1].start && pair[1].end - pair[1].start == 7 * DAY_MS));

    let year = period_range(&InsightsPeriod::Days(365), now, &UTC, &[]);
    let months = buckets_for(year, unit_for(year), &UTC);
    assert_eq!(months.len(), 13);
    assert_eq!(months[0].start, ms("2025-02-01T00:00:00Z"));

    let custom = period_range(&InsightsPeriod::Custom { from: "2026-01-01".parse().unwrap(), to: "2026-01-02".parse().unwrap() }, now, &UTC, &[]);
    assert_eq!(custom, InsightsRange { start: ms("2026-01-01T00:00:00Z"), end: ms("2026-01-03T00:00:00Z") });
}

#[test]
fn percentiles_interpolate() {
    assert_eq!(percentile(&[], 50.0), None);
    assert_eq!(percentile(&[4.0, 1.0, 2.0, 3.0], 50.0), Some(2.5));
    assert_eq!(stable_percentile(&[1.0, 2.0, 3.0, 4.0], 85.0), None);
}

#[test]
fn compute_counts_the_period_and_the_one_before() {
    let now = ms("2026-02-01T00:00:00Z");
    let tasks = vec![
        // Done in the period: two days in Todo, three in InProgress; a bug, due in time.
        task(
            &json!({"id": "P-1", "status": "Done", "task_type": "Bug", "assignee": "ana", "created": "2026-01-20T00:00:00Z", "due_date": "2026-01-30",
                "history": moves(&[("2026-01-22T00:00:00Z", "Todo", "InProgress"), ("2026-01-25T00:00:00Z", "InProgress", "Done")])}),
            true,
        ),
        // Done in the previous period.
        task(
            &json!({"id": "P-2", "status": "Done", "created": "2025-12-01T00:00:00Z",
                "history": moves(&[("2025-12-20T00:00:00Z", "Todo", "Done")])}),
            true,
        ),
        // Open, in progress since January 28.
        task(
            &json!({"id": "P-3", "status": "InProgress", "created": "2026-01-10T00:00:00Z", "comments": [{"date": "2026-01-29T00:00:00Z", "author": "bo", "text": "hi"}],
                "history": moves(&[("2026-01-28T00:00:00Z", "Todo", "InProgress")])}),
            false,
        ),
    ];
    let answer = compute(&tasks, &InsightsPeriod::Days(30), &UTC, now, &todo_first(&["P"]), &agents());
    assert_eq!(answer.total, 3);
    assert_eq!(answer.range, InsightsRange { start: ms("2026-01-02T00:00:00Z"), end: now });
    assert_eq!(answer.previous, Some(InsightsRange { start: ms("2025-12-03T00:00:00Z"), end: ms("2026-01-02T00:00:00Z") }));
    assert_eq!((answer.current.created, answer.current.completed, answer.current.bugs_fixed, answer.current.on_time), (2, 1, 1, 1));
    assert_eq!(answer.current.cycle_p50, Some(3.0));
    assert_eq!(answer.current.lead_p50, Some(5.0));
    let previous = answer.previous_stats.expect("previous");
    assert_eq!((previous.created, previous.completed), (0, 1));

    assert_eq!(answer.open.len(), 1);
    assert_eq!(answer.open[0].started_at, Some(ms("2026-01-28T00:00:00Z")));
    assert_eq!(answer.completed.len(), 1);
    assert_eq!(answer.completed[0].cycle_days, Some(3.0));
    assert_eq!(answer.bug_types, vec!["Bug".to_string()]);

    assert_eq!(answer.series.completed.iter().sum::<usize>(), 1);
    assert_eq!(answer.series.created.iter().sum::<usize>(), 2);
    assert_eq!(answer.series.open.last(), Some(&1));
    assert_eq!(answer.completed_by.assignee[0].key, "ana");
    assert_eq!(answer.cycle_histogram, vec![0, 0, 1, 0, 0, 0, 0]);

    let times: Vec<(&str, f64)> = answer.time_in_status.iter().map(|entry| (entry.status.as_str(), entry.days)).collect();
    assert_eq!(times, vec![("InProgress", 3.0), ("Todo", 2.0)]);
    let activity: Vec<(&str, usize)> = answer.activity.iter().map(|entry| (entry.key.as_str(), entry.count)).collect();
    assert_eq!(activity, vec![("ana", 3), ("bo", 1)]);

    let all = compute(&tasks, &InsightsPeriod::All, &UTC, now, &todo_first(&["P"]), &agents());
    assert_eq!(all.range.start, ms("2025-12-01T00:00:00Z"), "from the earliest creation");
    assert!(all.previous.is_none() && all.previous_stats.is_none());
}

#[test]
fn durations_fall_into_readable_bins() {
    assert_eq!(duration_histogram(&[0.5, 2.0, 2.5, 10.0, 200.0]), vec![1, 2, 0, 1, 0, 0, 1]);
}

#[test]
fn open_work_counts_at_each_bucket_end() {
    let day = DAY_MS;
    let t0 = ms("2026-01-01T00:00:00Z");
    let buckets = [InsightsBucket { start: t0, end: t0 + 2 * day, partial: false }, InsightsBucket { start: t0 + 2 * day, end: t0 + 4 * day, partial: false }];
    let open = task(&json!({"id": "P-1"}), false);
    let done =
        task(&json!({"id": "P-2", "created": "2026-01-02T00:00:00Z", "status": "Done", "history": moves(&[("2026-01-04T00:00:00Z", "Todo", "Done")])}), true);
    let late = task(&json!({"id": "P-3", "created": "2026-01-04T00:00:00Z"}), false);
    let timelines = [build_timeline(&open, &[], &HashSet::new()), build_timeline(&done, &[], &HashSet::new()), build_timeline(&late, &[], &HashSet::new())];
    assert_eq!(open_at_bucket_ends(&timelines, &buckets, t0 + 10 * day, |_| true), vec![2, 2]);
}

/// DEV-1864: past days show whether the ticket was closed then, not whether it is now.
#[test]
fn open_work_over_time_replays_reopened_tickets() {
    let now = ms("2026-12-25T12:00:00Z");
    let period = InsightsPeriod::Custom { from: "2026-12-13".parse().unwrap(), to: "2026-12-25".parse().unwrap() };
    let answer = |status: &str, done: bool, list: &[(&str, &str, &str)]| {
        let bug = task(&json!({"status": status, "task_type": "Bug", "created": "2026-12-10T00:00:00Z", "history": moves(list)}), done);
        compute(&[bug], &period, &UTC, now, &todo_first(&["P"]), &agents())
    };
    // One value per day from 13 to 25 December.
    let check = |case: &str, answer: &InsightsResponse, expected: [usize; 13]| {
        assert_eq!(answer.series.open, expected, "open: {case}");
        assert_eq!(answer.series.open_bugs, expected, "open bugs: {case}");
    };

    let reopened = answer("Todo", false, &[("2026-12-15T10:00:00Z", "Todo", "Done"), ("2026-12-23T10:00:00Z", "Done", "Todo")]);
    check("reopened", &reopened, [1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1]);
    assert_eq!((reopened.current.completed, reopened.current.lead_p50, reopened.current.cycle_p50), (0, None, None));
    assert_eq!(reopened.current.reopened, 1);

    let done_again = answer(
        "Done",
        true,
        &[("2026-12-15T10:00:00Z", "Todo", "Done"), ("2026-12-18T10:00:00Z", "Done", "InProgress"), ("2026-12-21T00:00:00Z", "InProgress", "Done")],
    );
    check("done again", &done_again, [1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0]);
    assert_eq!((done_again.current.completed, done_again.current.lead_p50, done_again.current.cycle_p50), (1, Some(11.0), Some(2.0 + 14.0 / 24.0)));
    assert_eq!(done_again.series.completed, [0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);

    let done_to_done = answer("WontDo", true, &[("2026-12-15T10:00:00Z", "Todo", "Done"), ("2026-12-20T10:00:00Z", "Done", "WontDo")]);
    check("between done statuses", &done_to_done, [1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);

    let created_done = answer("Todo", false, &[("2026-12-23T10:00:00Z", "Done", "Todo")]);
    check("created done, then reopened", &created_done, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1]);

    check("no history, done", &answer("Done", true, &[]), [0; 13]);
    check("no history, open", &answer("Todo", false, &[]), [1; 13]);
    // A status edited by hand after the last recorded move: the current one counts from that move on.
    check("edited by hand", &answer("Todo", false, &[("2026-12-15T10:00:00Z", "Todo", "Done")]), [1; 13]);
}

#[test]
fn activity_counts_history_and_comments_once_per_actor() {
    let range = InsightsRange { start: ms("2026-01-01T00:00:00Z"), end: ms("2026-01-11T00:00:00Z") };
    let moved = task(
        &json!({"id": "P-1", "history": [
            {"at": "2026-01-02T00:00:00Z", "actor": "ana", "changes": [{"field": "status", "old": "Todo", "new": "InProgress"}]},
            {"at": "2026-01-20T00:00:00Z", "actor": "ben", "changes": [{"field": "status", "old": "InProgress", "new": "Done"}]},
        ]}),
        false,
    );
    // An older file's comment marker counts once, through the comment.
    let commented = task(
        &json!({"id": "P-2",
            "history": [{"at": "2026-01-03T00:00:00Z", "actor": null, "changes": [{"field": "comment_added"}]}],
            "comments": [{"date": "2026-01-03T00:00:00Z", "text": "x"}],
        }),
        false,
    );
    let timelines = [build_timeline(&moved, &[], &HashSet::new()), build_timeline(&commented, &[], &HashSet::new())];
    let counts: Vec<(String, usize)> = activity_by_actor(&timelines, range).into_iter().map(|entry| (entry.key, entry.count)).collect();
    assert_eq!(counts, vec![(String::new(), 1), ("ana".to_string(), 1)]);
}

#[test]
fn time_in_status_averages_over_the_tasks_that_visited_it() {
    let range = InsightsRange { start: ms("2026-01-01T00:00:00Z"), end: ms("2026-02-01T00:00:00Z") };
    let a = task(
        &json!({"id": "P-1", "status": "Done", "history": moves(&[
            ("2026-01-03T00:00:00Z", "Todo", "InProgress"),
            ("2026-01-05T00:00:00Z", "InProgress", "Done"),
        ])}),
        true,
    );
    let b = task(&json!({"id": "P-2", "status": "Done", "history": moves(&[("2026-01-02T00:00:00Z", "Todo", "Done")])}), true);
    let timelines = [build_timeline(&a, &[], &HashSet::new()), build_timeline(&b, &[], &HashSet::new())];
    let rows: Vec<(String, f64, f64)> = time_in_status(&timelines, range).into_iter().map(|row| (row.status, row.days, row.share)).collect();
    // Todo: 2 days (P-1) + 1 day (P-2) over the two tasks in it; InProgress: 2 days over the one task in it (DEV-1466:
    // not over both completed tasks).
    assert_eq!(rows, vec![("InProgress".to_string(), 2.0, 0.5), ("Todo".to_string(), 1.5, 1.0)]);
}

#[test]
fn open_rows_carry_the_due_bucket_and_a_start_only_for_work_in_progress() {
    let back = task(
        &json!({"id": "P-2", "due_date": "2026-01-10", "tags": [], "history": moves(&[
            ("2026-01-02T00:00:00Z", "Todo", "InProgress"),
            ("2026-01-03T00:00:00Z", "InProgress", "Todo"),
        ])}),
        false,
    );
    let working = task(&json!({"id": "P-3", "status": "InProgress", "modified": "2026-01-05T00:00:00Z", "due_date": "2026-01-20"}), false);
    let answer = compute(&[back, working], &InsightsPeriod::Days(30), &UTC, ms("2026-02-01T00:00:00Z"), &todo_first(&["P"]), &agents());
    let row = |id: &str| answer.open.iter().find(|row| row.id == id).expect("open row");
    assert_eq!(row("P-2").started_at, None, "moved back to the starting status");
    assert_eq!(row("P-3").started_at, Some(ms("2026-01-01T00:00:00Z")));
    assert_eq!(row("P-3").due_bucket, Some(crate::api_types::TaskDueBucketDTO::Overdue));
    assert_eq!(row("P-3").created, Some(ms("2026-01-01T00:00:00Z")));
    assert_eq!(answer.stale_open, 2, "neither changed since 2026-01-18");
    let json = serde_json::to_value(row("P-2")).expect("json");
    assert!(json.get("tags").is_none() && json.get("task_state").is_none(), "{json}");
}

#[test]
fn every_project_without_history_starts_at_its_configured_first_status() {
    // Created InProgress, never moved: started at creation in each project, also when both are listed together.
    let a = task(&json!({"id": "A-1", "status": "InProgress"}), false);
    let b = task(&json!({"id": "B-1", "status": "InProgress"}), false);
    let answer = compute(&[a, b], &InsightsPeriod::Days(30), &UTC, ms("2026-01-10T00:00:00Z"), &todo_first(&["A", "B"]), &agents());
    for row in &answer.open {
        assert_eq!(row.started_at, Some(ms("2026-01-01T00:00:00Z")), "{}", row.id);
    }
}

#[test]
fn waiting_statuses_come_from_the_config_not_their_names() {
    // DEV-1482: Q waits in NeedsAnswer; its Blocked is a status like any other, and P's help_needed spelling matches.
    let custom = task(&json!({"id": "Q-1", "status": "NeedsAnswer"}), false);
    let named_blocked = task(&json!({"id": "Q-2", "status": "Blocked"}), false);
    let spelled = task(&json!({"id": "P-1", "status": "help_needed"}), false);
    let mut configured = todo_first(&["P"]);
    configured.insert("Q".to_string(), ProjectRoles { initial: Some("Todo".to_string()), waiting: vec!["NeedsAnswer".to_string()], ..Default::default() });
    let answer = compute(&[custom, named_blocked, spelled], &InsightsPeriod::Days(30), &UTC, ms("2026-01-10T00:00:00Z"), &configured, &agents());
    let waiting = |id: &str| answer.open.iter().find(|row| row.id == id).expect("open row").waiting;
    assert!(waiting("Q-1"));
    assert!(!waiting("Q-2"), "Blocked isn't in Q's waiting statuses");
    assert!(waiting("P-1"));
}

#[test]
fn waiting_work_is_neither_in_progress_nor_a_start() {
    // DEV-1466: Blocked after work started; HelpNeeded from creation; Blocked before work started.
    let after_start = task(
        &json!({"id": "P-1", "status": "Blocked", "history": moves(&[
            ("2026-01-02T00:00:00Z", "Todo", "InProgress"),
            ("2026-01-03T00:00:00Z", "InProgress", "Blocked"),
        ])}),
        false,
    );
    let created_waiting = task(&json!({"id": "P-2", "status": "HelpNeeded"}), false);
    let before_start = task(&json!({"id": "P-3", "status": "Blocked", "history": moves(&[("2026-01-02T00:00:00Z", "Todo", "Blocked")])}), false);
    let answer =
        compute(&[after_start, created_waiting, before_start], &InsightsPeriod::Days(30), &UTC, ms("2026-01-10T00:00:00Z"), &todo_first(&["P"]), &agents());
    for row in &answer.open {
        assert!(row.waiting, "{}", row.id);
        assert_eq!(row.started_at, None, "{} is not in progress", row.id);
    }
    let json = serde_json::to_value(&answer.open[0]).expect("json");
    assert_eq!(json["waiting"], json!(true));
}

#[test]
fn cycle_time_starts_at_the_first_active_status() {
    let todo = ["todo".to_string()];
    let waiting: HashSet<String> = ["blocked", "helpneeded"].map(String::from).into();
    // Created Blocked, then Todo, then InProgress: the start is the InProgress move, not Blocked→Todo.
    let created_blocked = task(
        &json!({"id": "P-1", "status": "Done", "history": moves(&[
            ("2026-01-02T00:00:00Z", "Blocked", "Todo"),
            ("2026-01-04T00:00:00Z", "Todo", "InProgress"),
            ("2026-01-05T00:00:00Z", "InProgress", "Done"),
        ])}),
        true,
    );
    assert_eq!(build_timeline(&created_blocked, &todo, &waiting).started_at, Some(ms("2026-01-04T00:00:00Z")));
    // Created InProgress, first change InProgress→Done: started at creation.
    let created_active = task(&json!({"id": "P-2", "status": "Done", "history": moves(&[("2026-01-03T00:00:00Z", "InProgress", "Done")])}), true);
    let timeline = build_timeline(&created_active, &todo, &waiting);
    assert_eq!(timeline.started_at, Some(ms("2026-01-01T00:00:00Z")));
    assert_eq!(cycle_days(&timeline), Some(2.0));
    // A move into HelpNeeded starts nothing; the later InProgress does.
    let asked_first = task(
        &json!({"id": "P-3", "status": "Done", "history": moves(&[
            ("2026-01-02T00:00:00Z", "Todo", "HelpNeeded"),
            ("2026-01-06T00:00:00Z", "HelpNeeded", "InProgress"),
            ("2026-01-07T00:00:00Z", "InProgress", "Done"),
        ])}),
        true,
    );
    assert_eq!(build_timeline(&asked_first, &todo, &waiting).started_at, Some(ms("2026-01-06T00:00:00Z")));
}

#[test]
fn completion_goes_to_whoever_made_the_done_move() {
    let now = ms("2026-02-01T00:00:00Z");
    let closed = |id: &str, assignee: &str, closer: &str| {
        task(
            &json!({"id": id, "status": "Done", "assignee": assignee, "history": [
                {"at": "2026-01-10T00:00:00Z", "actor": "mallox", "changes": [{"field": "status", "old": "Todo", "new": "InProgress"}]},
                {"at": "2026-01-12T00:00:00Z", "actor": closer, "changes": [{"field": "status", "old": "InProgress", "new": "Done"}]},
                {"at": "2026-01-13T00:00:00Z", "actor": "triage", "changes": [{"field": "assignee", "old": assignee, "new": "@merge"}]},
            ]}),
            true,
        )
    };
    let mut tasks = vec![closed("P-1", "mallox", "automation"), closed("P-2", "@merge", "claude"), closed("P-3", "ana", "mallox")];
    tasks.push(task(&json!({"id": "P-4", "assignee": "@fix", "status": "InProgress"}), false));
    let answer = compute(&tasks, &InsightsPeriod::Days(30), &UTC, now, &todo_first(&["P"]), &agents());
    let closers: Vec<(&str, Option<&str>)> = answer.completed.iter().map(|row| (row.id.as_str(), row.closed_by.as_deref())).collect();
    assert_eq!(closers, vec![("P-1", Some("automation")), ("P-2", Some("claude")), ("P-3", Some("mallox"))]);
    let groups: Vec<(&str, usize)> = answer.completed_by.closer.iter().map(|group| (group.key.as_str(), group.count)).collect();
    assert_eq!(groups, vec![("automation", 1), ("claude", 1), ("mallox", 1)]);

    let kind = |name: &str| answer.actor_kinds.get(name).copied();
    assert_eq!(kind("mallox"), Some(InsightsActorKind::Human));
    assert_eq!(kind("ana"), Some(InsightsActorKind::Human));
    assert_eq!(kind("claude"), Some(InsightsActorKind::Agent));
    assert_eq!(kind("triage"), Some(InsightsActorKind::Agent), "a configured agent profile");
    assert_eq!(kind("automation"), Some(InsightsActorKind::Automation));
    assert_eq!(kind("@merge"), Some(InsightsActorKind::Queue));
    assert_eq!(kind("@fix"), Some(InsightsActorKind::Queue), "an open task's assignee");
    assert_eq!(actor_kind("LoTaR", &agents()), InsightsActorKind::Automation);
}

/// DEV-2158: one name per person, in the spelling of `members`, else of the ticket listed first; `@fix` is no person.
#[test]
fn a_person_counts_once_whatever_the_letter_case() {
    let now = ms("2026-02-01T00:00:00Z");
    let closed = |id: &str, person: &str| {
        let moved = json!({"at": "2026-01-12T00:00:00Z", "actor": person, "changes": [{"field": "status", "old": "Todo", "new": "Done"}]});
        task(&json!({"id": id, "status": "Done", "assignee": person, "history": [moved]}), true)
    };
    let open = |id: &str, person: &str| task(&json!({"id": id, "assignee": person}), false);
    let tasks =
        [open("P-1", "BOB"), closed("P-2", "bob"), closed("P-3", "Bob"), open("P-4", "AMY"), closed("P-5", "amy"), open("P-6", "@fix"), open("P-7", "fix")];
    let mut configured = todo_first(&["A", "P"]);
    configured.get_mut("A").expect("A").members = vec!["Bob".to_string()];
    configured.get_mut("P").expect("P").members = vec!["bob".to_string()];
    let answer = compute(&tasks, &InsightsPeriod::Days(30), &UTC, now, &configured, &agents());

    let open: Vec<Option<&str>> = answer.open.iter().map(|row| row.assignee.as_deref()).collect();
    assert_eq!(open, [Some("Bob"), Some("AMY"), Some("@fix"), Some("fix")]);
    let counts = |groups: &[InsightsGroup]| groups.iter().map(|group| (group.key.clone(), group.count)).collect::<Vec<_>>();
    let expected = [("Bob".to_string(), 2), ("AMY".to_string(), 1)];
    assert_eq!(counts(&answer.completed_by.assignee), expected);
    assert_eq!(counts(&answer.completed_by.closer), expected);
    assert_eq!(answer.activity.iter().map(|entry| (entry.key.clone(), entry.count)).collect::<Vec<_>>(), expected);
    assert!(answer.completed.iter().all(|row| row.assignee == row.closed_by));
    assert_eq!(answer.actor_kinds.keys().collect::<Vec<_>>(), ["@fix", "AMY", "Bob", "fix"]);
}

/// DEV-2184: a status, priority, type or tag in the spelling of the first project that lists it, else of the ticket
/// listed first.
#[test]
fn a_value_counts_once_whatever_the_letter_case() {
    let now = ms("2026-02-01T00:00:00Z");
    let moved = moves(&[("2026-01-12T00:00:00Z", "Todo", "Done")]);
    let row = |id: &str, value: &str, tags: &[&str], done: bool| {
        let status = if done { "Done" } else { value };
        let history = if done { moved.clone() } else { json!([]) };
        task(&json!({"id": id, "status": status, "priority": value, "task_type": value, "tags": tags, "history": history}), done)
    };
    let tasks = [
        row("P-1", "ÄRGER", &["INFRA", "infra", "Ui"], false),
        row("P-2", "ärger", &["infra", "ui"], false),
        row("P-3", "ÄRGER", &[], true),
        row("P-4", "ärger", &[], true),
    ];
    let mut configured = todo_first(&["A", "P"]);
    let listed = configured.get_mut("A").expect("A");
    listed.statuses = vec!["Ärger".to_string()];
    listed.priorities = vec!["Ärger".to_string()];
    listed.types = vec!["Ärger".to_string()];
    listed.tags = vec!["Infra".to_string()];
    configured.get_mut("P").expect("P").tags = vec!["infra".to_string()];
    let answer = compute(&tasks, &InsightsPeriod::Days(30), &UTC, now, &configured, &agents());

    assert_eq!(answer.open.len(), 2);
    for row in &answer.open {
        assert_eq!((row.status.as_str(), row.priority.as_str(), row.task_type.as_str()), ("Ärger", "Ärger", "Ärger"));
        assert_eq!(row.tags, ["Infra", "Ui"]);
    }
    for groups in [&answer.completed_by.priority, &answer.completed_by.task_type] {
        assert_eq!(groups.iter().map(|group| (group.key.as_str(), group.count)).collect::<Vec<_>>(), [("Ärger", 2)]);
    }
}

#[test]
fn wont_do_is_closed_but_not_completed() {
    let now = ms("2026-02-01T00:00:00Z");
    let done = task(
        &json!({"id": "P-1", "status": "Done", "due_date": "2026-01-30", "history": moves(&[
            ("2026-01-10T00:00:00Z", "Todo", "InProgress"),
            ("2026-01-12T00:00:00Z", "InProgress", "Done"),
        ])}),
        true,
    );
    let dropped = task(
        &json!({"id": "P-2", "status": "Dropped", "due_date": "2026-01-01", "history": moves(&[
            ("2026-01-10T00:00:00Z", "Todo", "InProgress"),
            ("2026-01-20T00:00:00Z", "InProgress", "Dropped"),
        ])}),
        true,
    );
    // Without `issue.wont_do_states` every done status is completed work (DEV-1856).
    let unset = HashMap::from([("P".to_string(), ProjectRoles { initial: Some("Todo".to_string()), ..Default::default() })]);
    let answer = compute(&[done.clone(), dropped.clone()], &InsightsPeriod::Days(30), &UTC, now, &unset, &agents());
    assert_eq!((answer.current.completed, answer.current.wont_do), (2, 0));

    let answer = compute(&[done, dropped], &InsightsPeriod::Days(30), &UTC, now, &todo_first(&["P"]), &agents());
    assert_eq!((answer.current.completed, answer.current.wont_do), (1, 1));
    assert_eq!((answer.current.with_due, answer.current.on_time), (1, 1), "the dropped ticket's due date doesn't count");
    assert_eq!(answer.current.cycle_p50, Some(2.0));
    assert_eq!(answer.current.lead_p50, Some(11.0));
    assert_eq!(answer.completed.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), vec!["P-1"]);
    assert_eq!(answer.series.completed.iter().sum::<usize>(), 1);
    assert_eq!(answer.completed_by.task_type[0].count, 1);
    assert_eq!(answer.time_in_status.iter().find(|row| row.status == "InProgress").map(|row| row.days), Some(2.0));
    assert!(answer.open.is_empty(), "won't do still closes the ticket");
    assert_eq!(answer.series.open.last(), Some(&0));
}

#[test]
fn due_buckets_and_the_day_end_follow_the_request_zone() {
    // 03:00 UTC on Feb 1 is still Jan 31 at UTC-5 (DEV-1467: the bucket used the server's day).
    let now = ms("2026-02-01T03:00:00Z");
    let minus_five = TimeZone::fixed(jiff::tz::offset(-5));
    let due = |id: &str, at: &str| task(&json!({"id": id, "due_date": at}), false);
    let tasks = [due("P-1", "2026-01-31"), due("P-2", "2026-02-01T02:00:00Z"), due("P-3", "2026-01-30"), due("P-4", "2026-02-07"), due("P-5", "2026-02-08")];
    let bucket_of = |answer: &InsightsResponse, id: &str| answer.open.iter().find(|row| row.id == id).expect("open row").due_bucket;
    let west = compute(&tasks, &InsightsPeriod::Days(30), &minus_five, now, &todo_first(&["P"]), &agents());
    assert_eq!(bucket_of(&west, "P-1"), Some(TaskDueBucketDTO::Today), "a date-only due on the zone's today");
    assert_eq!(bucket_of(&west, "P-2"), Some(TaskDueBucketDTO::Today), "a timestamp due on the zone's today");
    assert_eq!(bucket_of(&west, "P-3"), Some(TaskDueBucketDTO::Overdue));
    assert_eq!(bucket_of(&west, "P-4"), Some(TaskDueBucketDTO::Soon), "seven days out");
    assert_eq!(bucket_of(&west, "P-5"), Some(TaskDueBucketDTO::Later));
    assert_eq!(west.day_end, ms("2026-02-01T05:00:00Z"), "midnight at UTC-5");
    let utc = compute(&tasks, &InsightsPeriod::Days(30), &UTC, now, &todo_first(&["P"]), &agents());
    assert_eq!(bucket_of(&utc, "P-1"), Some(TaskDueBucketDTO::Overdue));
    assert_eq!(bucket_of(&utc, "P-2"), Some(TaskDueBucketDTO::Today));
    assert_eq!(utc.day_end, ms("2026-02-02T00:00:00Z"));
}

#[test]
fn an_unparsable_creation_time_is_sent_as_null() {
    let broken = task(&json!({"created": "not a time"}), false);
    let answer = compute(&[broken], &InsightsPeriod::Days(30), &UTC, ms("2026-02-01T00:00:00Z"), &todo_first(&["P"]), &agents());
    assert_eq!(answer.open[0].created, None);
    assert!(serde_json::to_value(&answer.open[0]).expect("json")["created"].is_null());
}

#[test]
fn waiting_rows_say_since_when_they_wait() {
    let blocked = task(
        &json!({"id": "P-1", "status": "HelpNeeded", "history": moves(&[
            ("2026-01-02T00:00:00Z", "Todo", "Blocked"),
            ("2026-01-03T00:00:00Z", "Blocked", "InProgress"),
            ("2026-01-05T00:00:00Z", "InProgress", "Blocked"),
            ("2026-01-06T00:00:00Z", "Blocked", "HelpNeeded"),
        ])}),
        false,
    );
    let created_waiting = task(&json!({"id": "P-2", "status": "Blocked"}), false);
    let working = task(&json!({"id": "P-3", "status": "InProgress"}), false);
    let answer = compute(&[blocked, created_waiting, working], &InsightsPeriod::Days(30), &UTC, ms("2026-02-01T00:00:00Z"), &todo_first(&["P"]), &agents());
    let since = |id: &str| answer.open.iter().find(|row| row.id == id).expect("open row").waiting_since;
    assert_eq!(since("P-1"), Some(ms("2026-01-05T00:00:00Z")), "the last move into waiting; Blocked to HelpNeeded keeps waiting");
    assert_eq!(since("P-2"), Some(ms("2026-01-01T00:00:00Z")), "created waiting");
    assert_eq!(since("P-3"), None);
}

#[test]
fn flow_efficiency_is_active_time_over_lead_time() {
    // P-1: 4 days lead, 1 day InProgress before a 2-day block, then 1 more day active.
    let first = task(
        &json!({"id": "P-1", "status": "Done", "history": moves(&[
            ("2026-01-01T00:00:00Z", "Todo", "InProgress"),
            ("2026-01-02T00:00:00Z", "InProgress", "Blocked"),
            ("2026-01-04T00:00:00Z", "Blocked", "InProgress"),
            ("2026-01-05T00:00:00Z", "InProgress", "Done"),
        ])}),
        true,
    );
    // P-2: 4 days lead, waits 2 days in Todo, then 2 days InProgress.
    let second = task(
        &json!({"id": "P-2", "status": "Done", "history": moves(&[
            ("2026-01-03T00:00:00Z", "Todo", "InProgress"),
            ("2026-01-05T00:00:00Z", "InProgress", "Done"),
        ])}),
        true,
    );
    let answer = compute(&[first, second], &InsightsPeriod::Days(30), &UTC, ms("2026-01-20T00:00:00Z"), &todo_first(&["P"]), &agents());
    assert_eq!(answer.current.flow_efficiency, Some(0.5), "4 active days over 8 lead days");
    let none = compute(&[], &InsightsPeriod::Days(30), &UTC, ms("2026-01-20T00:00:00Z"), &todo_first(&["P"]), &agents());
    assert_eq!(none.current.flow_efficiency, None);
}
