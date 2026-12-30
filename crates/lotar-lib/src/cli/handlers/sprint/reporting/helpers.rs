use crate::services::sprint_metrics::SprintBurndownMetric;
use crate::services::sprint_service::SprintRecord;
use crate::services::sprint_status::{self, SprintLifecycleState};
use jiff::Timestamp;

pub(crate) fn format_percentage(value: Option<f64>) -> String {
    match value {
        Some(val) if val.is_finite() => format!("{:.1}%", val * 100.0),
        _ => "n/a".to_string(),
    }
}

pub(crate) fn format_float(value: f64) -> String {
    if !value.is_finite() {
        return "n/a".to_string();
    }
    if (value - value.round()).abs() < 0.05 { format!("{:.0}", value) } else { format!("{:.1}", value) }
}

pub(crate) fn format_velocity_value(metric: SprintBurndownMetric, value: f64) -> String {
    match metric {
        SprintBurndownMetric::Tasks => format!("{:.0}", value.round()),
        SprintBurndownMetric::Points | SprintBurndownMetric::Hours => format_float(value),
    }
}

/// Digits the id column of a sprint table needs for `ids`; at least three, so short ids keep their layout.
pub(crate) fn sprint_id_digits(ids: impl Iterator<Item = u32>) -> usize {
    ids.map(|id| id.to_string().len()).fold(3, usize::max)
}

pub(crate) fn metric_label(metric: SprintBurndownMetric) -> &'static str {
    match metric {
        SprintBurndownMetric::Tasks => "tasks",
        SprintBurndownMetric::Points => "points",
        SprintBurndownMetric::Hours => "hours",
    }
}

pub(crate) fn select_sprint_id_for_review(records: &[SprintRecord]) -> Option<u32> {
    if records.is_empty() {
        return None;
    }

    let now = Timestamp::now();
    let mut completed = Vec::new();
    let mut active = Vec::new();
    let mut pending = Vec::new();

    for record in records {
        let lifecycle = sprint_status::derive_status(&record.sprint, now);
        match lifecycle.state {
            SprintLifecycleState::Complete => {
                let reference = lifecycle.actual_end.or(lifecycle.computed_end).unwrap_or(now);
                completed.push((reference, record.id));
            }
            SprintLifecycleState::Active | SprintLifecycleState::Overdue => {
                let reference = lifecycle.actual_start.or(lifecycle.planned_start).unwrap_or(now);
                active.push((reference, record.id));
            }
            SprintLifecycleState::Pending => pending.push(record.id),
        }
    }

    if let Some((_, id)) = completed.into_iter().max_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1))) {
        return Some(id);
    }

    if let Some((_, id)) = active.into_iter().max_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1))) {
        return Some(id);
    }

    pending.into_iter().max()
}
