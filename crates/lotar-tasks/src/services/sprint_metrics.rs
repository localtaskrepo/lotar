use std::borrow::Cow;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::services::completion::{TaskDoneSets, status_at_cut, task_done_at_cut};
use crate::storage::task::Task as StoredTask;
use crate::types::TaskStatus;
use crate::utils::effort::{self, EffortKind};
use crate::utils::time;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SprintBurndownMetric {
    #[default]
    Tasks,
    Points,
    Hours,
}

impl SprintBurndownMetric {
    /// The names `--metric` accepts.
    pub const NAMES: [&'static str; 3] = ["tasks", "points", "hours"];
}

impl std::str::FromStr for SprintBurndownMetric {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "tasks" => Ok(Self::Tasks),
            "points" => Ok(Self::Points),
            "hours" => Ok(Self::Hours),
            other => Err(format!("unknown metric '{other}' (expected {})", Self::NAMES.join(", "))),
        }
    }
}

pub fn metric_label(metric: SprintBurndownMetric) -> &'static str {
    match metric {
        SprintBurndownMetric::Tasks => "tasks",
        SprintBurndownMetric::Points => "points",
        SprintBurndownMetric::Hours => "hours",
    }
}

pub fn ratio(done: f64, total: f64) -> Option<f64> {
    if total.abs() < f64::EPSILON { None } else { Some(done / total) }
}

pub fn ratio_usize(done: usize, total: usize) -> Option<f64> {
    if total == 0 { None } else { Some(done as f64 / total as f64) }
}

#[derive(Debug, Default, Clone)]
pub struct VelocityTotals {
    pub total_tasks: usize,
    pub done_tasks: usize,
    pub total_points: f64,
    pub done_points: f64,
    pub total_hours: f64,
    pub done_hours: f64,
}

/// The task as a sprint report counts it: as it was at the close of a closed
/// sprint, which later edits must not change, else as it is now.
pub(crate) fn sprint_task_view(task: &StoredTask, closed: Option<Timestamp>) -> Cow<'_, StoredTask> {
    closed.map_or(Cow::Borrowed(task), |closed| Cow::Owned(task_as_of_close(task, closed)))
}

/// Whether a [`sprint_task_view`] was done at the close, or is done now in an
/// open sprint.
pub(crate) fn counts_as_done(id: &str, view: &StoredTask, done_sets: &TaskDoneSets, closed: Option<Timestamp>) -> bool {
    match closed {
        Some(closed) => done_sets.done_set(id).is_some_and(|done| task_done_at_cut(view, done, closed)),
        None => done_sets.is_done(id, &view.status),
    }
}

/// The parts of a task the sprint reports read, as they were when its sprint
/// was closed.
fn task_as_of_close(task: &StoredTask, closed: Timestamp) -> StoredTask {
    let mut task = task.clone();
    let recorded_at = |raw: &str| time::parse_rfc3339(raw.trim()).ok();
    // The value before the first change after the close.
    let value_at_close = |field: &str| {
        let later = task.history.iter().filter(|entry| recorded_at(&entry.at).is_some_and(|at| at >= closed));
        later.flat_map(|entry| &entry.changes).find(|change| change.field == field).map(|change| change.old.clone())
    };
    let (effort, assignee) = (value_at_close("effort"), value_at_close("assignee"));
    let status = status_at_cut(&task, closed).map(TaskStatus::from);
    if let Some(effort) = effort {
        task.effort = effort;
    }
    if let Some(assignee) = assignee {
        task.assignee = assignee;
    }
    if let Some(status) = status {
        task.status = status;
    }
    // Without status history the completion estimate is `modified`.
    if recorded_at(&task.modified).is_some_and(|at| at >= closed) {
        let edits = task.history.iter().map(|entry| entry.at.as_str()).chain(task.comments.iter().map(|comment| comment.date.as_str()));
        let last_edit = edits.filter(|raw| recorded_at(raw).is_some_and(|at| at < closed)).max_by_key(|raw| recorded_at(raw));
        task.modified = last_edit.unwrap_or(&task.created).to_string();
    }
    task
}

/// `closed` is when the sprint was closed, as in [`sprint_task_view`].
pub fn compute_velocity_totals(tasks: &[(String, StoredTask)], done_sets: &TaskDoneSets, closed: Option<Timestamp>) -> VelocityTotals {
    let mut totals = VelocityTotals::default();

    for (id, task) in tasks.iter() {
        let task = sprint_task_view(task, closed);
        totals.total_tasks += 1;
        let is_done = counts_as_done(id, &task, done_sets, closed);
        if is_done {
            totals.done_tasks += 1;
        }

        if let Some(effort_str) = task.effort.as_ref()
            && let Ok(parsed) = effort::parse_effort(effort_str)
        {
            match parsed.kind {
                EffortKind::Points(points) => {
                    effort::add_capped(&mut totals.total_points, points);
                    if is_done {
                        effort::add_capped(&mut totals.done_points, points);
                    }
                }
                EffortKind::TimeHours(hours) => {
                    effort::add_capped(&mut totals.total_hours, hours);
                    if is_done {
                        effort::add_capped(&mut totals.done_hours, hours);
                    }
                }
            }
        }
    }

    totals
}
