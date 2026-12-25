//! Task relationship graph, check, mutation and repair payloads.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::{TaskDTO, TaskStateDTO};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipKind {
    Dependency,
    Hierarchy,
    Related,
    Fixes,
    Duplicate,
}

impl RelationshipKind {
    pub const ALL: [RelationshipKind; 5] = [Self::Dependency, Self::Hierarchy, Self::Related, Self::Fixes, Self::Duplicate];

    /// The serde name, as REST and MCP spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Dependency => "dependency",
            Self::Hierarchy => "hierarchy",
            Self::Related => "related",
            Self::Fixes => "fixes",
            Self::Duplicate => "duplicate",
        }
    }
}

/// Mutation vocabulary is relative to the addressed source task. Graph edge
/// kinds remain canonical and deliberately do not encode storage direction.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipField {
    DependsOn,
    Blocks,
    Related,
    Fixes,
    Parent,
    Children,
    DuplicateOf,
}

impl RelationshipField {
    pub const ALL: [RelationshipField; 7] = [Self::DependsOn, Self::Blocks, Self::Related, Self::Fixes, Self::Parent, Self::Children, Self::DuplicateOf];

    /// The serde name, as REST and MCP spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::DependsOn => "depends_on",
            Self::Blocks => "blocks",
            Self::Related => "related",
            Self::Fixes => "fixes",
            Self::Parent => "parent",
            Self::Children => "children",
            Self::DuplicateOf => "duplicate_of",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipOperation {
    Add,
    Remove,
    ChangeKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RelationshipGraphRequest {
    pub project: Option<String>,
    pub task_id: Option<String>,
    pub depth: Option<usize>,
    pub max_nodes: Option<usize>,
    pub relationship_kinds: Option<Vec<RelationshipKind>>,
    pub include_isolated: Option<bool>,
    #[serde(default)]
    pub filters: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipTaskSummary {
    pub id: String,
    pub title: String,
    pub status: crate::types::TaskStatus,
    pub priority: crate::types::Priority,
    pub task_type: crate::types::TaskType,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task_state: Option<TaskStateDTO>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reporter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub assignee: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort: Option<String>,
    pub tags: Vec<String>,
    pub sprints: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub due_date: Option<String>,
    pub created: String,
    pub modified: String,
    pub custom_fields: crate::types::CustomFields,
}

impl From<&TaskDTO> for RelationshipTaskSummary {
    fn from(task: &TaskDTO) -> Self {
        Self {
            id: task.id.clone(),
            title: task.title.clone(),
            status: task.status.clone(),
            priority: task.priority.clone(),
            task_type: task.task_type.clone(),
            task_state: task.task_state.clone(),
            reporter: task.reporter.clone(),
            assignee: task.assignee.clone(),
            effort: task.effort.clone(),
            tags: task.tags.clone(),
            sprints: task.sprints.clone(),
            due_date: task.due_date.clone(),
            created: task.created.clone(),
            modified: task.modified.clone(),
            custom_fields: task.custom_fields.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipNode {
    pub id: String,
    pub title: Option<String>,
    pub status: Option<String>,
    pub project: String,
    /// active, external (read-only sibling workspace), deleted, missing,
    /// ambiguous, or unreadable. No filesystem paths are exposed.
    pub state: String,
    pub is_done: bool,
    pub matches_filter: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task: Option<RelationshipTaskSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipProvenance {
    pub task_id: String,
    pub field: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipEdge {
    pub source: String,
    pub target: String,
    pub kind: RelationshipKind,
    pub provenance: Vec<RelationshipProvenance>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipIssue {
    pub id: String,
    pub code: String,
    pub severity: String,
    pub message: String,
    pub tasks: Vec<String>,
    pub repairable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipGraphResponse {
    pub nodes: Vec<RelationshipNode>,
    pub edges: Vec<RelationshipEdge>,
    pub issues: Vec<RelationshipIssue>,
    pub revision: String,
    pub complete: bool,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipCheckResponse {
    pub issues: Vec<RelationshipIssue>,
    pub revision: String,
    pub complete: bool,
}

/// A task in another repo's LoTaR (DEV-386), read now: its status, title
/// and link, or why it is unresolved.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CrossRepoTaskDTO {
    /// `repo:ID` with the canonical ID; the request's value when unresolved.
    pub reference: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub status: Option<String>,
    /// Done by the other repo's done-state policy.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub done: Option<bool>,
    /// The other repo's web link (its `server.public_url`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub url: Option<String>,
    /// Why the reference does not resolve now.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub unresolved: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipMutationRequest {
    pub source: String,
    pub target: String,
    pub kind: RelationshipField,
    pub operation: RelationshipOperation,
    pub from_kind: Option<RelationshipField>,
    pub expected_current: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipMutationResponse {
    pub changed: bool,
    pub changed_tasks: Vec<String>,
    pub revision: String,
}

/// Several links of one task, added all or none (DEV-1597).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipAddRequest {
    pub source: String,
    pub links: Vec<RelationshipLink>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipLink {
    pub kind: RelationshipField,
    pub target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipAddResponse {
    pub changed: bool,
    pub changed_tasks: Vec<String>,
    pub revision: String,
    /// The requested links in order, each once.
    pub links: Vec<RelationshipLinkResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipLinkResult {
    pub kind: RelationshipField,
    /// The target as stored: its current ID, or `repo:ID`.
    pub target: String,
    /// False when the link existed already.
    pub added: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct RelationshipRepairRequest {
    pub project: Option<String>,
    #[serde(default)]
    pub issue_ids: Vec<String>,
    #[serde(default)]
    pub apply: bool,
    pub revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationshipRepairResponse {
    pub applied: bool,
    pub changed_tasks: Vec<String>,
    pub revision: String,
    pub issues: Vec<RelationshipIssue>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relationship_names_match_serde() {
        for kind in RelationshipKind::ALL {
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.name());
        }
        for field in RelationshipField::ALL {
            assert_eq!(serde_json::to_value(field).unwrap(), field.name());
        }
    }
}
