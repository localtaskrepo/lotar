use crate::services::sprint_service::SprintRecord;
use crate::services::sprint_status::{SprintLifecycleState, SprintLifecycleStatus};
use crate::storage::task::Task as StoredTask;
use crate::utils::time;
use jiff::SignedDuration;
use jiff::Timestamp;

#[derive(Debug, Clone, Copy, Default)]
pub struct SprintDurations {
    pub planned: Option<SignedDuration>,
    pub actual: Option<SignedDuration>,
    pub elapsed: Option<SignedDuration>,
    pub remaining: Option<SignedDuration>,
    pub overdue: Option<SignedDuration>,
}

pub fn compute_sprint_durations(record: &SprintRecord, lifecycle: &SprintLifecycleStatus, now: Timestamp) -> SprintDurations {
    let planned_duration = match (lifecycle.planned_start, lifecycle.planned_end) {
        (Some(start), Some(end)) if end > start => Some(end - start),
        _ => record.sprint.plan.as_ref().and_then(|plan| plan.length.as_ref()).and_then(|value| time::saved_sprint_length_days(value)).and_then(time::try_days),
    };

    let actual_duration = match (lifecycle.actual_start, lifecycle.actual_end) {
        (Some(start), Some(end)) if end > start => Some(end - start),
        _ => None,
    };

    let elapsed_duration = lifecycle.actual_start.and_then(|start| {
        let pivot = lifecycle.actual_end.unwrap_or(now);
        if pivot > start { Some(pivot - start) } else { None }
    });

    let (remaining_duration, overdue_duration) = if lifecycle.actual_end.is_none() {
        if let Some(end) = lifecycle.computed_end {
            if end > now {
                (Some(end - now), None)
            } else if now > end {
                (None, Some(now - end))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    SprintDurations { planned: planned_duration, actual: actual_duration, elapsed: elapsed_duration, remaining: remaining_duration, overdue: overdue_duration }
}

pub fn format_duration(duration: SignedDuration) -> String {
    let mut seconds = duration.as_secs();
    let negative = seconds < 0;
    if negative {
        seconds = -seconds;
    }

    let days = seconds / 86_400;
    let hours = (seconds % 86_400) / 3_600;
    let minutes = (seconds % 3_600) / 60;

    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{}d", days));
    }
    if hours > 0 {
        parts.push(format!("{}h", hours));
    }
    if minutes > 0 && days == 0 {
        parts.push(format!("{}m", minutes));
    }
    if parts.is_empty() {
        parts.push("0m".to_string());
    }

    let text = parts.join(" ");
    if negative { format!("-{}", text) } else { text }
}

pub fn duration_to_days(duration: SignedDuration) -> f64 {
    duration.as_secs() as f64 / 86_400.0
}

/// The sprint's actual start, else its planned one. None when neither is set
/// or readable.
pub fn resolve_calendar_start(lifecycle: &SprintLifecycleStatus) -> Option<Timestamp> {
    lifecycle.actual_start.or(lifecycle.planned_start)
}

/// The sprint's actual end, else its planned one or the one its length gives.
pub fn resolve_calendar_end(lifecycle: &SprintLifecycleStatus) -> Option<Timestamp> {
    lifecycle.actual_end.or(lifecycle.computed_end)
}

pub fn format_calendar_relative(lifecycle: &SprintLifecycleStatus, start: Option<Timestamp>, end: Option<Timestamp>, now: Timestamp) -> String {
    match lifecycle.state {
        SprintLifecycleState::Pending => {
            if let Some(start_dt) = start {
                if start_dt > now {
                    format!("starts in {}", format_duration(start_dt - now))
                } else {
                    format!("starts overdue by {}", format_duration(now - start_dt))
                }
            } else {
                "start date tbd".to_string()
            }
        }
        SprintLifecycleState::Active => {
            if let Some(end_dt) = end {
                if end_dt > now { format!("ends in {}", format_duration(end_dt - now)) } else { format!("end overdue by {}", format_duration(now - end_dt)) }
            } else {
                "in progress".to_string()
            }
        }
        SprintLifecycleState::Overdue => {
            if let Some(end_dt) = end {
                format!("overdue by {}", format_duration(now - end_dt))
            } else {
                "overdue (end tbd)".to_string()
            }
        }
        SprintLifecycleState::Complete => {
            if let Some(end_dt) = lifecycle.actual_end.or(end) {
                if end_dt <= now { format!("ended {} ago", format_duration(now - end_dt)) } else { "completed".to_string() }
            } else {
                "completed".to_string()
            }
        }
    }
}

pub fn format_calendar_window(start: Option<Timestamp>, end: Option<Timestamp>, duration: Option<SignedDuration>) -> String {
    match (start, end) {
        (Some(begin), Some(finish)) => {
            let duration_text = duration.map(format_duration).unwrap_or_else(|| "n/a".to_string());
            format!("{} -> {} ({})", format_calendar_date(begin), format_calendar_date(finish), duration_text)
        }
        (Some(begin), None) => format!("{} -> ?", format_calendar_date(begin)),
        (None, Some(finish)) => format!("? -> {}", format_calendar_date(finish)),
        (None, None) => "window pending".to_string(),
    }
}

fn format_calendar_date(value: Timestamp) -> String {
    time::local_date(value).to_string()
}

/// The time a burndown covers, and where its ideal line reaches 0.
#[derive(Debug, Clone, Copy)]
pub struct BurndownWindow {
    pub start: Timestamp,
    pub end: Timestamp,
    pub ideal_end: Timestamp,
}

/// A closed sprint's burndown ends when it was closed, an open one's on its
/// computed end or, once that has passed, now. The ideal line aims at the
/// computed end, else at the end of the window.
pub fn resolve_burndown_window(
    record: &SprintRecord,
    lifecycle: &SprintLifecycleStatus,
    tasks: &[(String, StoredTask)],
    done_sets: &crate::services::completion::TaskDoneSets,
    now: Timestamp,
) -> Result<BurndownWindow, String> {
    let task_created_min = tasks.iter().filter_map(|(_, task)| time::parse_optional_datetime(&task.created)).min();

    let start = lifecycle
        .actual_start
        .or(lifecycle.planned_start)
        .or(task_created_min)
        .ok_or_else(|| format!("Sprint #{} lacks plan/actual start timestamps and no tasks provide created times.", record.id))?;

    if let Some(closed) = lifecycle.actual_end {
        return Ok(BurndownWindow { start: start.min(closed), end: closed, ideal_end: lifecycle.computed_end.unwrap_or(closed) });
    }
    if let Some(ideal_end) = lifecycle.computed_end {
        return Ok(BurndownWindow { start, end: ideal_end.max(now).max(start), ideal_end });
    }

    // Open without any planned end: the latest ticket time.
    let latest = tasks
        .iter()
        .flat_map(|(task_id, task)| {
            let completed = done_sets.done_set(task_id).and_then(|done| crate::services::completion::current_completion_started_at(task, done));
            [time::parse_optional_datetime(&task.created), time::parse_optional_datetime(&task.modified), completed]
        })
        .flatten()
        .max()
        .ok_or_else(|| format!("Sprint #{} lacks plan/actual end timestamps and none of its tasks provide modified times.", record.id))?;
    let end = if latest <= start { start + time::days(1) } else { latest };

    Ok(BurndownWindow { start, end, ideal_end: end })
}
