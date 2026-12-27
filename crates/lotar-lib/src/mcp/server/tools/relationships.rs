//! Relationship tool schemas.

use super::*;
use crate::api_types::{RelationshipField, RelationshipKind};

fn project_schema() -> Value {
    json!({"type": ["string", "null"], "description": "A project's prefix, in any letter case, or its name. One no project has is an error."})
}

pub(super) fn make_relationship_graph_tool() -> Value {
    json!({
        "name": "relationship_graph",
        "description": "Read a bounded typed relationship graph. Dependency arrows point from prerequisite to dependent. relationship_kinds selects canonical connectivity before budgeting; include_isolated=false hides isolated seeds except explicit focus, unique exact IDs and unresolved diagnostics. Omitted options retain legacy projection. Depth is undirected BFS hops (0-8), not layout columns; project-wide queries use all matching seeds with at least one boundary hop. Missing/deleted/ambiguous/unreadable nodes and global integrity issues remain explicit; complete/truncated report inventory/projection limits. Never repairs files.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "project": project_schema(),
                "task_id": {"type": ["string", "null"]},
                "depth": {"type": ["integer", "null"], "minimum": 0, "maximum": 8},
                "max_nodes": {"type": ["integer", "null"], "minimum": 1, "maximum": 500},
                "relationship_kinds": {"type": ["array", "null"], "items": {"type": "string", "enum": RelationshipKind::ALL.map(RelationshipKind::name)}},
                "include_isolated": {"type": ["boolean", "null"]},
                "filters": {"type": "object", "additionalProperties": {"type": "string"}}
            },
            "additionalProperties": false
        }
    })
}

pub(super) fn make_relationship_check_tool() -> Value {
    json!({
        "name": "relationship_check",
        "description": "Inspect relationship integrity without changing files. Returns structured issues and a diagnostic snapshot revision; incomplete inventory is never a clean result. Obtain an apply token from relationship_repair preview, not from this check revision.",
        "inputSchema": {
            "type": "object",
            "properties": {"project": project_schema()},
            "additionalProperties": false
        }
    })
}

pub(super) fn make_relationship_mutate_tool() -> Value {
    json!({
        "name": "relationship_mutate",
        "description": "Atomically add, remove, or change one relationship category and its reciprocal assertions. source is the focused task, target the linked task. change_kind requires from_kind. Occupied parent/duplicate replacement requires the expected current value. Does not replace unrelated relationships.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "source": {"type": "string"},
                "target": {"type": "string"},
                "kind": {"type": "string", "enum": RelationshipField::ALL.map(RelationshipField::name)},
                "operation": {"type": "string", "enum": ["add", "remove", "change_kind"]},
                "from_kind": {"type": ["string", "null"], "enum": RelationshipField::ALL.map(|field| Some(field.name())).into_iter().chain([None]).collect::<Vec<_>>()},
                "expected_current": {"type": ["string", "null"]}
            },
            "required": ["source", "target", "kind", "operation"],
            "additionalProperties": false
        }
    })
}

pub(super) fn make_relationship_repair_tool() -> Value {
    json!({
        "name": "relationship_repair",
        "description": "Preview conservative relationship repairs by default. Explicit apply=true requires the unchanged preview revision. Repairs only proven duplicates/aliases and unambiguous reciprocal assertions. Batch repair (omitted or empty issue_ids) also compacts legacy relationship history on writable active tasks in the local tasks root and project scope, so changed_tasks can list tasks without diagnostics; their modification time and entry timestamps/authors stay. Supplying issue_ids repairs only those diagnostics and compacts no history. Adding a mirror can restore an intentionally manually deleted side. Never guesses targets, breaks cycles, chooses parents, or restores deleted tasks.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "project": project_schema(),
                "apply": {"type": "boolean", "default": false},
                "issue_ids": {"type": "array", "items": {"type": "string"}, "description": "Exact diagnostic IDs to repair. Omitted or empty repairs all safe issues in project scope and compacts legacy relationship history. Unknown, stale, unsafe, or out-of-scope IDs are rejected."},
                "revision": {"type": ["string", "null"]}
            },
            "additionalProperties": false
        }
    })
}
