//! Sprint tool schemas.

use super::*;

pub(super) fn make_sprint_list_tool() -> Value {
    json!({
        "name": "sprint_list",
        "description": "List sprints. Pagination uses 0-based cursor offsets.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "limit": {"type": ["number", "null"], "minimum": 1, "maximum": 200, "description": "Max sprints per page (1-200). Defaults to 50."},
                "cursor": {"type": ["string", "number", "null"], "description": "Opaque cursor returned via nextCursor."},
                "offset": {"type": ["number", "null"], "description": "Alias for cursor (0-based)."},
                "include_integrity": {"type": ["boolean", "null"], "description": "When true (default), include missing_sprints/integrity diagnostics."}
            },
            "additionalProperties": false
        }
    })
}

pub(super) fn make_sprint_get_tool() -> Value {
    json!({
        "name": "sprint_get",
        "description": "Fetch one sprint by id or keyword (sprint_id preferred for ids) and return its computed list item.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sprint": {"type": ["string", "integer", "null"], "description": "Sprint reference like '#1', a numeric id, or keyword (next/previous/active)."},
                "sprint_id": {"type": ["integer", "null"], "minimum": 1, "description": "Numeric sprint identifier."}
            },
            "additionalProperties": false
        }
    })
}

pub(super) fn make_sprint_create_tool() -> Value {
    json!({
        "name": "sprint_create",
        "description": "Create a sprint. Defaults may be applied unless skip_defaults=true.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "label": {"type": ["string", "null"]},
                "goal": {"type": ["string", "null"]},
                "plan_length": {"type": ["string", "null"], "description": "Days or weeks, e.g. 10d or 2w."},
                "ends_at": {"type": ["string", "null"], "description": "YYYY-MM-DD, an RFC3339 timestamp, or relative (tomorrow, +2w), which is saved as a timestamp."},
                "starts_at": {"type": ["string", "null"], "description": "YYYY-MM-DD, an RFC3339 timestamp, or relative (tomorrow, +2w), which is saved as a timestamp."},
                "capacity_points": {"type": ["integer", "null"], "minimum": 0},
                "capacity_hours": {"type": ["integer", "null"], "minimum": 0},
                "overdue_after": {"type": ["string", "null"], "description": "Hours, days or weeks, e.g. 12h or 1d."},
                "notes": {"type": ["string", "null"]},
                "skip_defaults": {"type": "boolean", "description": "Omit for false; null is not supported by the shared request DTO."}
            },
            "additionalProperties": false
        }
    })
}

pub(super) fn make_sprint_update_tool() -> Value {
    json!({
        "name": "sprint_update",
        "description": "Update a sprint. Fields left out stay as they are. null clears capacity_points, capacity_hours, actual_started_at and actual_closed_at, and leaves every other field unchanged. An empty string clears a text or date field: label, goal, plan_length, starts_at, ends_at, overdue_after, notes, actual_started_at or actual_closed_at.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sprint": {"type": ["string", "integer", "null"], "description": "Sprint reference like '#1', a numeric id, or keyword (next/previous/active)."},
                "sprint_id": {"type": ["integer", "null"], "minimum": 1, "description": "Numeric sprint id (preferred)."},
                "label": {"type": ["string", "null"]},
                "goal": {"type": ["string", "null"]},
                "plan_length": {"type": ["string", "null"], "description": "Days or weeks, e.g. 10d or 2w."},
                "ends_at": {"type": ["string", "null"], "description": "YYYY-MM-DD, an RFC3339 timestamp, or relative (tomorrow, +2w), which is saved as a timestamp."},
                "starts_at": {"type": ["string", "null"], "description": "YYYY-MM-DD, an RFC3339 timestamp, or relative (tomorrow, +2w), which is saved as a timestamp."},
                "capacity_points": {"type": ["integer", "null"], "minimum": 0, "description": "Integer sets; null clears; omit leaves unchanged."},
                "capacity_hours": {"type": ["integer", "null"], "minimum": 0, "description": "Integer sets; null clears; omit leaves unchanged."},
                "overdue_after": {"type": ["string", "null"], "description": "Hours, days or weeks, e.g. 12h or 1d."},
                "notes": {"type": ["string", "null"]},
                "actual_started_at": {"type": ["string", "null"], "description": "YYYY-MM-DD, an RFC3339 timestamp, or relative (yesterday, 3 days ago), which is saved as a timestamp; null clears."},
                "actual_closed_at": {"type": ["string", "null"], "description": "YYYY-MM-DD, an RFC3339 timestamp, or relative (yesterday, 3 days ago), which is saved as a timestamp; null clears."}
            },
            "additionalProperties": false
        }
    })
}

pub(super) fn make_sprint_summary_tool() -> Value {
    json!({
        "name": "sprint_summary",
        "description": "Compute sprint summary metrics for a sprint.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sprint": {"type": ["string", "integer", "null"], "description": "Sprint reference like '#1', a numeric id, or keyword (next/previous/active)."},
                "sprint_id": {"type": ["integer", "null"], "minimum": 1}
            },
            "additionalProperties": false
        }
    })
}

pub(super) fn make_sprint_burndown_tool() -> Value {
    json!({
        "name": "sprint_burndown",
        "description": "Compute sprint burndown series for a sprint.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sprint": {"type": ["string", "integer", "null"], "description": "Sprint reference like '#1', a numeric id, or keyword (next/previous/active)."},
                "sprint_id": {"type": ["integer", "null"], "minimum": 1}
            },
            "additionalProperties": false
        }
    })
}

pub(super) fn make_sprint_velocity_tool() -> Value {
    json!({
        "name": "sprint_velocity",
        "description": "Compute velocity across recent sprints.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "include_active": {"type": ["boolean", "null"]},
                "limit": {"type": ["integer", "null"], "minimum": 1, "description": "Positive window size (default 6)."},
                "metric": {"type": ["string", "null"], "description": "tasks | points | hours"}
            },
            "additionalProperties": false
        }
    })
}

pub(super) fn make_sprint_add_tool() -> Value {
    json!({
        "name": "sprint_add",
        "description": "Attach one or more tasks to a sprint. When sprint is omitted the active sprint is assumed when unambiguous. Set allow_closed=true to override closed sprint guardrails and cleanup_missing=true to drop references to deleted sprint files before assigning.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sprint": {
                    "type": ["string", "integer", "null"],
                    "description": "Sprint reference like '#1', a numeric id, or keyword (next/previous/active)."
                },
                "sprint_id": {
                    "type": ["integer", "null"],
                    "minimum": 1,
                    "description": "Numeric sprint identifier. Prefer this over 'sprint' when your host struggles with union schemas."
                },
                "query": {
                    "type": ["string", "null"],
                    "description": "Also act on the tasks this search selects, in the web search-box syntax (same as `lotar list` and task_list query), e.g. 'status:todo tag:ui'. tasks may be omitted when query is given."
                },
                "tasks": {
                    "oneOf": [
                        {"type": "string"},
                        {"type": "array", "items": {"type": "string"}}
                    ]
                },
                "allow_closed": {"type": ["boolean", "null"]},
                "cleanup_missing": {"type": ["boolean", "null"]},
                "force_single": {
                    "type": ["boolean", "null"],
                    "description": "Move the tasks: take them out of their other open sprints instead of only adding. Closed sprints keep them unless allow_closed=true."
                },
                "force": {
                    "type": ["boolean", "null"],
                    "description": "Alias for force_single."
                }
            },
            "additionalProperties": false
        }
    })
}

pub(super) fn make_sprint_remove_tool() -> Value {
    json!({
        "name": "sprint_remove",
        "description": "Detach sprint membership from one or more tasks. When sprint is omitted the active sprint is assumed when unambiguous. Set cleanup_missing=true to prune orphaned sprint references before removing memberships.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sprint": {
                    "type": ["string", "integer", "null"],
                    "description": "Sprint reference like '#1', a numeric id, or keyword (next/previous/active)."
                },
                "sprint_id": {
                    "type": ["integer", "null"],
                    "minimum": 1,
                    "description": "Numeric sprint identifier. Prefer this over 'sprint' when your host struggles with union schemas."
                },
                "query": {
                    "type": ["string", "null"],
                    "description": "Also act on the tasks this search selects, in the web search-box syntax (same as `lotar list` and task_list query), e.g. 'status:todo tag:ui'. tasks may be omitted when query is given."
                },
                "tasks": {
                    "oneOf": [
                        {"type": "string"},
                        {"type": "array", "items": {"type": "string"}}
                    ]
                },
                "cleanup_missing": {"type": ["boolean", "null"]}
            },
            "additionalProperties": false
        }
    })
}

pub(super) fn make_sprint_delete_tool() -> Value {
    json!({
        "name": "sprint_delete",
        "description": "Delete a sprint by id. This takes its tasks out of it for good; the tasks themselves stay unchanged. Set cleanup_missing=true to also remove deleted sprints from the legacy sprints field in task files.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sprint": {
                    "type": ["string", "integer", "null"],
                    "description": "Sprint reference like '#1' or a numeric id. Keywords are refused."
                },
                "sprint_id": {
                    "type": ["integer", "null"],
                    "minimum": 1,
                    "description": "Numeric sprint identifier. Prefer this over 'sprint' when your host struggles with union schemas."
                },
                "cleanup_missing": {"type": ["boolean", "null"]}
            },
            "additionalProperties": false
        }
    })
}

pub(super) fn make_sprint_backlog_tool(enum_hints: Option<&EnumHints>) -> Value {
    let description = "List tasks without sprint assignments, in manual backlog order unless query sets sort_by. Filters: project, status, tag, assignee, and query (the web search-box syntax, same as task_list query, e.g. 'prio:high has:tag area=billing'). Pass cleanup_missing=true to strip references to deleted sprint files before listing.".to_string();

    let mut properties = JsonMap::new();
    properties.insert("project".into(), json!({"type": ["string", "null"]}));
    properties.insert("status".into(), multi_value_string_schema());
    properties.insert("tag".into(), multi_value_string_schema());
    properties.insert("assignee".into(), json!({"type": ["string", "null"]}));
    properties.insert(
        "query".into(),
        json!({
            "type": ["string", "null"],
            "description": "Filters and search text in the web search-box syntax (same as task_list query)."
        }),
    );
    properties.insert("limit".into(), json!({"type": ["number", "null"], "minimum": 1, "maximum": 100}));
    properties.insert("cleanup_missing".into(), json!({"type": ["boolean", "null"]}));
    properties.insert(
        "cursor".into(),
        json!({
            "type": ["string", "number", "null"],
            "description": "Opaque cursor string returned via nextCursor. Use null/omit for the first page."
        }),
    );
    properties.insert(
        "offset".into(),
        json!({
            "type": ["number", "null"],
            "description": "Alias for cursor (0-based)."
        }),
    );

    let mut tool = json!({
        "name": "sprint_backlog",
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": Value::Object(properties),
            "additionalProperties": false
        }
    });

    attach_field_hints(
        &mut tool,
        enum_field_hints(
            enum_hints,
            &[("project", Hint::Projects, false), ("status", Hint::Statuses, true), ("tag", Hint::Tags, true), ("assignee", Hint::Members, false)],
        ),
    );

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects, Hint::Statuses, Hint::Tags, Hint::Members]);

    tool
}

pub(super) fn make_sprint_reorder_tool() -> Value {
    json!({
        "name": "sprint_reorder",
        "description": "Move one task before or after another in the same container. Omit sprint (or pass null) for backlog; positive sprint selects that sprint. Exactly one of before/after is required. Does not change membership or task content.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "task": {"type": "string"},
                "sprint": {"type": ["integer", "null"], "minimum": 1, "maximum": 4294967295u64},
                "before": {"type": "string"},
                "after": {"type": "string"},
                "allow_closed": {"type": "boolean", "default": false}
            },
            "required": ["task"],
            "additionalProperties": false
        }
    })
}
