use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use crate::config::types::ResolvedConfig;
use crate::storage::task::Task as StoredTask;
use crate::utils::effort::{self, EffortKind};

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

pub fn determine_blocked_statuses_from_config(config: &ResolvedConfig) -> HashSet<String> {
    let mut blocked = HashSet::new();

    for status in &config.issue_states.values {
        let lowered = status.as_str().to_ascii_lowercase();
        if lowered.contains("block") {
            blocked.insert(lowered);
        }
    }

    for (alias, status) in &config.branch_status_aliases {
        if alias.to_ascii_lowercase().contains("block") {
            blocked.insert(status.as_str().to_ascii_lowercase());
        }
        let lowered = status.as_str().to_ascii_lowercase();
        if lowered.contains("block") {
            blocked.insert(lowered);
        }
    }

    blocked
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

pub fn compute_velocity_totals(tasks: &[(String, StoredTask)], done_sets: &crate::services::completion::TaskDoneSets) -> VelocityTotals {
    let mut totals = VelocityTotals::default();

    for (id, task) in tasks.iter() {
        totals.total_tasks += 1;
        let is_done = done_sets.is_done(id, &task.status);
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
