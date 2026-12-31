//! Release payloads (DEV-393).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::TaskListRow;

/// A release (DEV-393) with counts over its tickets.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReleaseListItem {
    /// Unique in its folder only.
    pub id: u32,
    /// On a hub: the served folder that holds it, as `?folder=` takes it (DEV-1575).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub folder: Option<String>,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notes: Option<String>,
    /// `YYYY-MM-DD`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planned_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub released_at: Option<String>,
    /// `planned` or `released`.
    pub state: String,
    /// Planned for a day before today and not released.
    pub overdue: bool,
    pub task_count: usize,
    pub done_count: usize,
    pub open_count: usize,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub created: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub modified: Option<String>,
}

/// A release named by ID (`3`) or by `#3`, version or label.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ReleaseSelector {
    Id(u32),
    Reference(String),
}

impl ReleaseSelector {
    pub fn as_reference(&self) -> String {
        match self {
            ReleaseSelector::Id(id) => id.to_string(),
            ReleaseSelector::Reference(value) => value.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseListResponse {
    pub status: String,
    pub total: usize,
    /// In version order.
    #[serde(default)]
    pub releases: Vec<ReleaseListItem>,
    /// On a hub: every served folder, in the order the releases are listed.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub folders: Vec<RecordFolder>,
}

/// A folder a hub serves, with its projects (DEV-1575): its sprints and releases hold these projects' tickets.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RecordFolder {
    /// Its tasks folder, as `?folder=` takes it.
    pub folder: String,
    pub projects: Vec<String>,
    /// On `/api/sprints/list`: sprint IDs its tickets name that have no sprint there.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub missing_sprints: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseGetResponse {
    pub status: String,
    pub release: ReleaseListItem,
    /// How many of the release's tickets the query selects; all of them without one.
    pub total: usize,
    /// One page of those tickets, archived ones too.
    #[serde(default)]
    pub tasks: Vec<TaskListRow>,
    #[serde(default)]
    pub history: Vec<crate::types::TaskChangeLogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ReleaseCreateRequest {
    /// `0.15.0` or `v0.15.0` (stored without the `v`).
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notes: Option<String>,
    /// `YYYY-MM-DD`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planned_date: Option<String>,
    /// RFC 3339 or `YYYY-MM-DD`; set for a release that is already out.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub released_at: Option<String>,
}

/// Fields left out stay as they are; an empty string clears one.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseUpdateRequest {
    pub release: ReleaseSelector,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub planned_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub released_at: Option<String>,
}

/// Mark a release released (at `at`, default now), reopen it, or delete it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseActionRequest {
    pub release: ReleaseSelector,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseMutationResponse {
    pub status: String,
    pub release: ReleaseListItem,
    /// False when the request changed nothing.
    pub changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseDeleteResponse {
    pub status: String,
    pub deleted: bool,
    pub release_id: u32,
    /// Tickets the release was taken off.
    #[serde(default)]
    pub removed_from: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseAssignmentRequest {
    pub release: ReleaseSelector,
    /// Only for a move: the one release the tickets leave. Without it they leave all their other releases.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub from: Option<ReleaseSelector>,
    #[serde(default)]
    pub tasks: Vec<String>,
    /// Also act on the tasks this search selects, in the web search syntax.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub query: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseAssignmentResponse {
    pub status: String,
    /// `add`, `move` or `remove`.
    pub action: String,
    pub release_id: u32,
    pub release_version: String,
    #[serde(default)]
    pub modified: Vec<String>,
    #[serde(default)]
    pub unchanged: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseBacklogResponse {
    pub status: String,
    pub total: usize,
    pub count: usize,
    pub limit: usize,
    pub offset: usize,
    /// Open tickets in no release.
    #[serde(default)]
    pub tasks: Vec<TaskListRow>,
    /// With `ids` (DEV-1365): the named tickets as list rows, wherever they
    /// stand (backlog, a release, done); `tasks` is then empty.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub named: Vec<TaskListRow>,
    /// With `ids`: the backlog index of each named ticket that is in it.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub positions: BTreeMap<String, usize>,
}
