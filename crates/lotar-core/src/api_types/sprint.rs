//! Sprint payloads.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SprintSelector {
    Id(u32),
    Keyword(String),
}

impl SprintSelector {
    pub fn as_reference(&self) -> String {
        match self {
            SprintSelector::Id(id) => id.to_string(),
            SprintSelector::Keyword(value) => value.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SprintAssignmentRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sprint: Option<SprintSelector>,
    #[serde(default)]
    pub tasks: Vec<String>,
    #[serde(default)]
    pub allow_closed: bool,
    #[serde(default)]
    pub cleanup_missing: bool,
    #[serde(default)]
    pub force_single: bool,
    /// Also act on the tasks this search selects, in the web search syntax
    /// (DEV-236), e.g. `status:todo tag:ui`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub query: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SprintCreateRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_length: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capacity_points: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capacity_hours: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overdue_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub skip_defaults: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintCreateResponse {
    pub status: String,
    pub sprint: SprintListItem,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub applied_defaults: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SprintUpdateRequest {
    pub sprint: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_length: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "crate::api_types::deserialize_double_option")]
    pub capacity_points: Option<Option<u32>>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "crate::api_types::deserialize_double_option")]
    pub capacity_hours: Option<Option<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overdue_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "crate::api_types::deserialize_double_option")]
    pub actual_started_at: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "crate::api_types::deserialize_double_option")]
    pub actual_closed_at: Option<Option<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintUpdateResponse {
    pub status: String,
    pub sprint: SprintListItem,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SprintReassignment {
    pub task_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub previous: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintAssignmentResponse {
    pub status: String,
    pub action: String,
    pub sprint_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sprint_label: Option<String>,
    pub modified: Vec<String>,
    pub unchanged: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub replaced: Vec<SprintReassignment>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub messages: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity: Option<SprintIntegrityDiagnostics>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SprintDeleteRequest {
    pub sprint: u32,
    #[serde(default)]
    pub cleanup_missing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintDeleteResponse {
    pub status: String,
    pub deleted: bool,
    pub sprint_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sprint_label: Option<String>,
    pub removed_references: usize,
    pub updated_tasks: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity: Option<SprintIntegrityDiagnostics>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SprintIntegrityDiagnostics {
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub missing_sprints: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tasks_with_missing: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_cleanup: Option<SprintCleanupSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SprintCleanupSummary {
    pub removed_references: usize,
    pub updated_tasks: usize,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub removed_by_sprint: Vec<SprintCleanupMetric>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub remaining_missing: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintCleanupMetric {
    pub sprint_id: u32,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintBacklogItem {
    pub id: String,
    pub title: String,
    pub status: String,
    pub priority: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub assignee: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub due_date: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintBacklogResponse {
    pub status: String,
    pub count: usize,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub tasks: Vec<SprintBacklogItem>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub missing_sprints: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity: Option<SprintIntegrityDiagnostics>,
}

/// The sprint times given as a date without a time, as `YYYY-MM-DD`. Their
/// timestamps are midnight in the server's zone, which a client in another
/// zone can't tell from a time (DEV-1799).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SprintDates {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planned_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planned_end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub actual_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub actual_end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub computed_end: Option<String>,
}

impl SprintDates {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintListItem {
    /// Unique in its folder only.
    pub id: u32,
    /// On a hub: the served folder that holds it, as `?folder=` takes it (DEV-1575).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub folder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub created: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub modified: Option<String>,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planned_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planned_end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub actual_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub actual_end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub computed_end: Option<String>,
    #[serde(skip_serializing_if = "SprintDates::is_empty", default)]
    pub dates: SprintDates,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub plan_length: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub overdue_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub capacity_points: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub capacity_hours: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SprintListResponse {
    pub status: String,
    pub total: usize,
    pub count: usize,
    pub limit: usize,
    pub offset: usize,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub sprints: Vec<SprintListItem>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub missing_sprints: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity: Option<SprintIntegrityDiagnostics>,
    /// On a hub: every served folder, in the order the sprints are listed.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub folders: Vec<super::RecordFolder>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sprint_update_request_handles_absent_closed_at() {
        let payload: SprintUpdateRequest = serde_json::from_value(json!({
            "sprint": 1
        }))
        .unwrap();
        assert!(payload.actual_closed_at.is_none());
    }

    #[test]
    fn sprint_update_request_handles_null_closed_at() {
        let payload: SprintUpdateRequest = serde_json::from_value(json!({
            "sprint": 1,
            "actual_closed_at": null
        }))
        .unwrap();
        assert!(matches!(payload.actual_closed_at, Some(None)));
    }

    #[test]
    fn sprint_update_request_handles_value_closed_at() {
        let iso = "2025-01-01T00:00:00Z";
        let payload: SprintUpdateRequest = serde_json::from_value(json!({
            "sprint": 1,
            "actual_closed_at": iso
        }))
        .unwrap();
        assert!(matches!(payload.actual_closed_at, Some(Some(ref value)) if value == iso));
    }

    #[test]
    fn sprint_update_request_handles_null_capacity_points() {
        let payload: SprintUpdateRequest = serde_json::from_value(json!({
            "sprint": 1,
            "capacity_points": null
        }))
        .unwrap();
        assert!(matches!(payload.capacity_points, Some(None)));
    }
}
