//! Sync tool schemas.

use super::*;

pub(super) fn make_sync_pull_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "sync_pull",
        "description": "Pull tasks from a configured sync remote. Pass task_id to sync a single task; its project prefix scopes the run when project is omitted. Returns a summary of planned changes.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "remote": {"type": "string"},
                "project": {"type": ["string", "null"]},
                "task_id": {
                    "type": ["string", "null"],
                    "description": "Sync only this task id (e.g., ABC-123); null/omit syncs the whole scope."
                },
                "auth_profile": {"type": ["string", "null"]},
                "dry_run": {"type": ["boolean", "null"]},
                "include_report": {"type": ["boolean", "null"]},
                "write_report": {"type": ["boolean", "null"]},
                "client_run_id": {"type": ["string", "null"]}
            },
            "required": ["remote"],
            "additionalProperties": false
        }
    });

    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]));
    tool
}

pub(super) fn make_sync_push_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "sync_push",
        "description": "Push tasks to a configured sync remote. Pass task_id to sync a single task; its project prefix scopes the run when project is omitted. Returns a summary of planned changes.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "remote": {"type": "string"},
                "project": {"type": ["string", "null"]},
                "task_id": {
                    "type": ["string", "null"],
                    "description": "Sync only this task id (e.g., ABC-123); null/omit syncs the whole scope."
                },
                "auth_profile": {"type": ["string", "null"]},
                "dry_run": {"type": ["boolean", "null"]},
                "include_report": {"type": ["boolean", "null"]},
                "write_report": {"type": ["boolean", "null"]},
                "client_run_id": {"type": ["string", "null"]}
            },
            "required": ["remote"],
            "additionalProperties": false
        }
    });

    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]));
    tool
}
