//! Release tool schemas.

use super::*;

const RELEASE_REFERENCE: &str = "Release id (3), or '#3', a version ('0.15.0', 'v0.15.0') or a label.";
const RELEASE_LABEL: &str = "A name no other release has, in any case; not an ID, a version or 'none'.";

pub(super) fn make_release_list_tool() -> Value {
    json!({
        "name": "release_list",
        "description": "List releases in version order, each with its state (planned or released), planned_date, released_at, overdue flag and task counts (task_count, done_count, open_count; archived tasks count, deleted ones don't).",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
    })
}

pub(super) fn make_release_get_tool() -> Value {
    json!({
        "name": "release_get",
        "description": "Fetch a release with its tasks, archived ones too (archived: true), and history.",
        "inputSchema": {
            "type": "object",
            "properties": {"release": {"type": ["string", "integer"], "description": RELEASE_REFERENCE}},
            "required": ["release"],
            "additionalProperties": false
        }
    })
}

pub(super) fn make_release_create_tool() -> Value {
    json!({
        "name": "release_create",
        "description": "Create a release for a version. The version is stored without a leading 'v' and must be unique.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "version": {"type": "string", "description": "Version such as 0.15.0 or v0.15.0."},
                "label": {"type": ["string", "null"], "description": RELEASE_LABEL},
                "notes": {"type": ["string", "null"]},
                "planned_date": {"type": ["string", "null"], "description": "Planned release day, YYYY-MM-DD."},
                "released_at": {"type": ["string", "null"], "description": "For a release already out: RFC 3339 or YYYY-MM-DD."}
            },
            "required": ["version"],
            "additionalProperties": false
        }
    })
}

pub(super) fn make_release_update_tool() -> Value {
    json!({
        "name": "release_update",
        "description": "Change a release. Fields left out or null stay as they are; an empty string clears label, notes, planned_date or released_at.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "release": {"type": ["string", "integer"], "description": RELEASE_REFERENCE},
                "version": {"type": ["string", "null"]},
                "label": {"type": ["string", "null"], "description": RELEASE_LABEL},
                "notes": {"type": ["string", "null"]},
                "planned_date": {"type": ["string", "null"], "description": "YYYY-MM-DD; empty clears."},
                "released_at": {"type": ["string", "null"], "description": "RFC 3339 or YYYY-MM-DD; empty marks it planned again."}
            },
            "required": ["release"],
            "additionalProperties": false
        }
    })
}

pub(super) fn make_release_delete_tool() -> Value {
    json!({
        "name": "release_delete",
        "description": "Delete a release and take it off its tasks. Returns the tasks it was removed from.",
        "inputSchema": {
            "type": "object",
            "properties": {"release": {"type": ["string", "integer"], "description": RELEASE_REFERENCE}},
            "required": ["release"],
            "additionalProperties": false
        }
    })
}

pub(super) fn make_release_assign_tool(name: &str, description: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "release": {"type": ["string", "integer"], "description": RELEASE_REFERENCE},
                "tasks": {
                    "oneOf": [
                        {"type": "string"},
                        {"type": "array", "items": {"type": "string"}}
                    ]
                },
                "query": {
                    "type": ["string", "null"],
                    "description": "Also act on the tasks this search selects, in the web search-box syntax (same as task_list query), e.g. 'status:done release:none'. tasks may be omitted when query is given."
                }
            },
            "required": ["release"],
            "additionalProperties": false
        }
    })
}

pub(super) fn make_release_mark_tool(name: &str, description: &str) -> Value {
    let mut properties = serde_json::Map::new();
    properties.insert("release".into(), json!({"type": ["string", "integer"], "description": RELEASE_REFERENCE}));
    if name == "release_release" {
        properties.insert(
            "at".into(),
            json!({"type": ["string", "null"], "description": "When it was released; defaults to now, or to the stored date when it is already released."}),
        );
    }
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": properties, "required": ["release"], "additionalProperties": false}
    })
}

pub(super) fn make_release_backlog_tool() -> Value {
    json!({
        "name": "release_backlog",
        "description": "Open tasks that are in no release. Paginated like task_list (cursor, limit, hasMore, nextCursor).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "project": {"type": ["string", "null"]},
                "query": {"type": ["string", "null"], "description": "Narrow it with the web search-box syntax, e.g. 'type:bug'."},
                "limit": {"type": ["number", "null"], "minimum": 1, "maximum": 200, "description": "Defaults to 50."},
                "cursor": {"type": ["string", "number", "null"], "description": "0-based offset from nextCursor."}
            },
            "additionalProperties": false
        }
    })
}
