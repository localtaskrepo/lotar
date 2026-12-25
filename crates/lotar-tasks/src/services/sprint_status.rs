use crate::api_types::SprintDates;
use crate::storage::sprint::Sprint;
use crate::utils::time;
use jiff::civil::Date;
use jiff::{Span, Timestamp};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SprintLifecycleState {
    Pending,
    Active,
    Overdue,
    Complete,
}

impl SprintLifecycleState {
    pub fn as_str(&self) -> &'static str {
        match self {
            SprintLifecycleState::Pending => "pending",
            SprintLifecycleState::Active => "active",
            SprintLifecycleState::Overdue => "overdue",
            SprintLifecycleState::Complete => "complete",
        }
    }

    /// True while a sprint is running (Active) or past its end without
    /// completion (Overdue) — the "in flight" predicate used by default-sprint
    /// resolution, velocity windows, and lifecycle helpers.
    pub fn is_active_or_overdue(&self) -> bool {
        matches!(self, SprintLifecycleState::Active | SprintLifecycleState::Overdue)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SprintStatusWarning {
    UnparseableTimestamp { field: &'static str, value: String },
    UnparseableLength { field: &'static str, value: String },
}

impl SprintStatusWarning {
    pub fn code(&self) -> &'static str {
        match self {
            SprintStatusWarning::UnparseableTimestamp { .. } => "unparseable_timestamp",
            SprintStatusWarning::UnparseableLength { .. } => "unparseable_length",
        }
    }

    pub fn message(&self) -> String {
        match self {
            SprintStatusWarning::UnparseableTimestamp { field, value } => {
                format!("{} has an invalid timestamp ('{}').", field, value)
            }
            SprintStatusWarning::UnparseableLength { field, value } => {
                format!("{} has an invalid duration ('{}').", field, value)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SprintLifecycleStatus {
    pub state: SprintLifecycleState,
    pub planned_start: Option<Timestamp>,
    pub planned_end: Option<Timestamp>,
    pub actual_start: Option<Timestamp>,
    pub actual_end: Option<Timestamp>,
    pub computed_end: Option<Timestamp>,
    /// Which of these were given as a date without a time.
    pub dates: SprintDates,
    /// When the sprint turns overdue: `computed_end` plus `plan.overdue_after`.
    pub overdue_at: Option<Timestamp>,
    pub warnings: Vec<SprintStatusWarning>,
}

impl SprintLifecycleStatus {
    pub fn label(&self) -> &'static str {
        self.state.as_str()
    }
}

pub fn derive_status(sprint: &Sprint, now: Timestamp) -> SprintLifecycleStatus {
    let mut warnings = Vec::new();
    let plan = sprint.plan.as_ref();
    let actual = sprint.actual.as_ref();

    let planned_start = parse_timestamp("plan.starts_at", plan.and_then(|p| p.starts_at.as_ref()), &mut warnings);
    let planned_end = parse_timestamp("plan.ends_at", plan.and_then(|p| p.ends_at.as_ref()), &mut warnings);
    let actual_start = parse_timestamp("actual.started_at", actual.and_then(|a| a.started_at.as_ref()), &mut warnings);
    let actual_end = parse_timestamp("actual.closed_at", actual.and_then(|a| a.closed_at.as_ref()), &mut warnings);
    let length = parse_length("plan.length", plan.and_then(|p| p.length.as_ref()), &mut warnings);
    // Grace period after the end before the sprint counts as overdue
    // (DEV-154). Unreadable legacy values warn and give no grace.
    let grace = plan
        .and_then(|p| p.overdue_after.as_ref())
        .and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            match time::parse_sprint_overdue_after(trimmed) {
                Ok(duration) => Some(duration),
                Err(_) => {
                    warnings.push(SprintStatusWarning::UnparseableLength { field: "plan.overdue_after", value: raw.clone() });
                    None
                }
            }
        })
        .unwrap_or_default();

    let computed_end = if let Some(end) = planned_end {
        Some(end)
    } else if let (Some(start), Some(length)) = (actual_start.or(planned_start), length) {
        // Checked: a legacy out-of-range length must not panic status reads.
        time::add_local_span(start, length)
    } else {
        None
    };

    let overdue_at = computed_end.map(|end| time::add_local_span(end, grace).unwrap_or(end));

    let state = if actual_end.is_some() {
        SprintLifecycleState::Complete
    } else if let Some(overdue_at) = overdue_at {
        if now > overdue_at {
            SprintLifecycleState::Overdue
        } else if actual_start.is_some() {
            SprintLifecycleState::Active
        } else {
            SprintLifecycleState::Pending
        }
    } else if actual_start.is_some() {
        SprintLifecycleState::Active
    } else {
        SprintLifecycleState::Pending
    };

    let mut status = SprintLifecycleStatus {
        state,
        planned_start,
        planned_end,
        actual_start,
        actual_end,
        computed_end,
        dates: SprintDates::default(),
        overdue_at,
        warnings,
    };
    status.dates = plain_dates(sprint, &status, length);
    status
}

/// The sprint's times that were given as a date without a time. The end its
/// length gives is one when the start it counts from is.
fn plain_dates(sprint: &Sprint, status: &SprintLifecycleStatus, length: Option<Span>) -> SprintDates {
    let plan = sprint.plan.as_ref();
    let actual = sprint.actual.as_ref();
    let given = |value: Option<&String>| {
        value.and_then(|raw| time::parse_stored_due(raw)).and_then(|stored| match stored {
            time::StoredDue::Date(date) => Some(date),
            time::StoredDue::Instant(_) => None,
        })
    };
    let planned_start = given(plan.and_then(|p| p.starts_at.as_ref()));
    let planned_end = given(plan.and_then(|p| p.ends_at.as_ref()));
    let actual_start = given(actual.and_then(|a| a.started_at.as_ref()));
    let actual_end = given(actual.and_then(|a| a.closed_at.as_ref()));
    // The same order as `computed_end` in `derive_status`.
    let computed_end = if status.planned_end.is_some() {
        planned_end
    } else {
        let start = if status.actual_start.is_some() { actual_start } else { planned_start };
        start.zip(length).and_then(|(start, length)| start.checked_add(length).ok())
    };
    let text = |date: Option<Date>| date.map(|date| date.to_string());
    SprintDates {
        planned_start: text(planned_start),
        planned_end: text(planned_end),
        actual_start: text(actual_start),
        actual_end: text(actual_end),
        computed_end: text(computed_end),
    }
}

fn parse_timestamp(field: &'static str, value: Option<&String>, warnings: &mut Vec<SprintStatusWarning>) -> Option<Timestamp> {
    value.and_then(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        match time::parse_human_datetime_to_utc(trimmed) {
            Ok(dt) => Some(dt),
            Err(_) => {
                warnings.push(SprintStatusWarning::UnparseableTimestamp { field, value: raw.clone() });
                None
            }
        }
    })
}

fn parse_length(field: &'static str, value: Option<&String>, warnings: &mut Vec<SprintStatusWarning>) -> Option<Span> {
    value.and_then(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        match time::parse_duration_like(trimmed) {
            // Whole days: the lenient grammar has no hours.
            Some(duration) => Span::new().try_days(time::whole_days(duration)).ok(),
            None => {
                warnings.push(SprintStatusWarning::UnparseableLength { field, value: raw.clone() });
                None
            }
        }
    })
}
