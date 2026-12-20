//! Task reference tool schemas, single and bulk.

use super::*;

/// Reference kinds accepted by the reference tools.
fn reference_kinds() -> Vec<String> {
    ["link", "file", "code", "jira", "github", "attachment"].map(String::from).to_vec()
}

pub(super) fn make_task_reference_add_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "task_reference_add",
        "description": "Attach a reference to a task. kind must be one of: link, file, code, jira, github, attachment. For link, value is a URL. For file, value is a repo-relative file path (never an attachments-store blob). For code, value is a code reference like src/lib.rs#10-12. For attachment, value is a stored attachments blob name. Returns {task, changed}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "project": {"type": ["string", "null"]},
                "kind": {"type": "string"},
                "value": {"type": "string"}
            },
            "required": ["id", "kind", "value"],
            "additionalProperties": false
        }
    });

    let mut field_hints = enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]);
    insert_field_hint(&mut field_hints, "kind", Some(&reference_kinds()), false);
    attach_field_hints(&mut tool, field_hints);
    tool
}

pub(super) fn make_task_reference_remove_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "task_reference_remove",
        "description": "Detach a reference from a task. kind must be one of: link, file, code, jira, github, attachment. value should match the stored reference string. Returns {task, changed}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "project": {"type": ["string", "null"]},
                "kind": {"type": "string"},
                "value": {"type": "string"}
            },
            "required": ["id", "kind", "value"],
            "additionalProperties": false
        }
    });

    let mut field_hints = enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]);
    insert_field_hint(&mut field_hints, "kind", Some(&reference_kinds()), false);
    attach_field_hints(&mut tool, field_hints);
    tool
}

pub(super) fn make_task_bulk_reference_add_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "task_bulk_reference_add",
        "description": "Attach the same reference to multiple tasks. Returns {updated, failed}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "ids": {"type": "array", "items": {"type": "string"}},
                "project": {"type": ["string", "null"]},
                "kind": {"type": "string"},
                "value": {"type": "string"},
                "stop_on_error": {"type": ["boolean", "null"]}
            },
            "required": ["ids", "kind", "value"],
            "additionalProperties": false
        }
    });

    let mut field_hints = enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]);
    insert_field_hint(&mut field_hints, "kind", Some(&reference_kinds()), false);
    attach_field_hints(&mut tool, field_hints);
    tool
}

pub(super) fn make_task_bulk_reference_remove_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "task_bulk_reference_remove",
        "description": "Detach the same reference from multiple tasks. Returns {updated, failed}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "ids": {"type": "array", "items": {"type": "string"}},
                "project": {"type": ["string", "null"]},
                "kind": {"type": "string"},
                "value": {"type": "string"},
                "stop_on_error": {"type": ["boolean", "null"]}
            },
            "required": ["ids", "kind", "value"],
            "additionalProperties": false
        }
    });

    let mut field_hints = enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]);
    insert_field_hint(&mut field_hints, "kind", Some(&reference_kinds()), false);
    attach_field_hints(&mut tool, field_hints);
    tool
}
