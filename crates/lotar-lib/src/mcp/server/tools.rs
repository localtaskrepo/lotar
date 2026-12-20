use serde_json::{Map as JsonMap, Value, json};

use super::hints::{EnumHints, attach_field_hints, insert_custom_field_types, insert_field_hint};

fn append_hint_descriptions(tool: &mut Value, sections: &[(Vec<String>, &str)]) {
    let mut sentences = Vec::new();
    for (values, label) in sections {
        if values.is_empty() {
            continue;
        }
        sentences.push(format!("Available {}: {}.", label, values.join(", ")));
    }
    if sentences.is_empty() {
        return;
    }
    if let Value::Object(tool_obj) = tool
        && let Some(Value::String(desc)) = tool_obj.get_mut("description")
    {
        let trimmed = desc.trim_end();
        let mut new_desc = trimmed.to_string();
        if !trimmed.ends_with('.') {
            new_desc.push('.');
        }
        new_desc.push(' ');
        new_desc.push_str(&sentences.join(" "));
        *desc = new_desc;
    }
}

/// The configured value list a field hint draws from.
#[derive(Clone, Copy)]
enum Hint {
    Projects,
    Statuses,
    Priorities,
    Types,
    Members,
    Tags,
    CustomFields,
}

impl Hint {
    fn values(self, hints: &EnumHints) -> &[String] {
        match self {
            Hint::Projects => &hints.projects,
            Hint::Statuses => &hints.statuses,
            Hint::Priorities => &hints.priorities,
            Hint::Types => &hints.types,
            Hint::Members => &hints.members,
            Hint::Tags => &hints.tags,
            Hint::CustomFields => &hints.custom_fields,
        }
    }

    /// The values as the tool description lists them: a custom field with
    /// a type other than text carries it, `affects (version)` (DEV-395).
    fn described_values(self, hints: &EnumHints) -> Vec<String> {
        self.values(hints)
            .iter()
            .map(|value| match self {
                Hint::CustomFields => match hints.custom_field_types.get(value) {
                    Some(kind) => format!("{value} ({kind})"),
                    None => value.clone(),
                },
                _ => value.clone(),
            })
            .collect()
    }

    fn label(self) -> &'static str {
        match self {
            Hint::Projects => "projects",
            Hint::Statuses => "statuses",
            Hint::Priorities => "priorities",
            Hint::Types => "types",
            Hint::Members => "members",
            Hint::Tags => "tags",
            Hint::CustomFields => "custom fields",
        }
    }
}

/// Field hints for `(field, list, accepts_multiple)` entries; empty without hints.
fn enum_field_hints(enum_hints: Option<&EnumHints>, fields: &[(&str, Hint, bool)]) -> JsonMap<String, Value> {
    let mut field_hints = JsonMap::new();
    for (field, list, multiple) in fields {
        insert_field_hint(&mut field_hints, field, enum_hints.map(|h| list.values(h)), *multiple);
        if matches!(list, Hint::CustomFields) {
            insert_custom_field_types(&mut field_hints, field, enum_hints);
        }
    }
    field_hints
}

/// Append "Available <label>: ..." sentences for `lists` to the tool description.
fn describe_enum_hints(tool: &mut Value, enum_hints: Option<&EnumHints>, lists: &[Hint]) {
    if let Some(hints) = enum_hints {
        let sections: Vec<(Vec<String>, &str)> = lists.iter().map(|list| (list.described_values(hints), list.label())).collect();
        append_hint_descriptions(tool, &sections);
    }
}

/// Reference kinds accepted by the reference tools.
fn reference_kinds() -> Vec<String> {
    ["link", "file", "code", "jira", "github", "attachment"].map(String::from).to_vec()
}

/// Tools that write task files; they accept `force_archived` (DEV-4).
pub(crate) const FORCE_ARCHIVED_TOOLS: &[&str] = &[
    "task_update",
    "task_comment_add",
    "task_comment_update",
    "task_comment_delete",
    "task_comment_restore",
    "task_bulk_update",
    "task_bulk_comment_add",
    "task_bulk_reference_add",
    "task_bulk_reference_remove",
    "task_reference_add",
    "task_reference_remove",
    "task_delete",
    "task_restore",
    "task_move",
    "relationship_mutate",
    "relationship_repair",
    "sync_pull",
];

pub(super) fn build_tool_definitions(enum_hints: Option<&EnumHints>) -> Vec<Value> {
    let mut tools = all_tool_definitions(enum_hints);
    for tool in &mut tools {
        let is_writer = tool.get("name").and_then(Value::as_str).is_some_and(|name| FORCE_ARCHIVED_TOOLS.contains(&name));
        if is_writer && let Some(properties) = tool.pointer_mut("/inputSchema/properties").and_then(Value::as_object_mut) {
            properties.insert(
                "force_archived".into(),
                json!({
                    "type": ["boolean", "null"],
                    "description": "Allow changing archived tasks, which are read-only otherwise."
                }),
            );
        }
    }
    tools
}

fn all_tool_definitions(enum_hints: Option<&EnumHints>) -> Vec<Value> {
    vec![
        make_whoami_tool(),
        make_task_create_tool(enum_hints),
        make_task_get_tool(enum_hints),
        make_task_timeline_tool(enum_hints),
        make_task_update_tool(enum_hints),
        make_task_comment_add_tool(enum_hints),
        make_task_comment_update_tool(enum_hints),
        make_task_comment_delete_tool(
            "task_comment_delete",
            "Delete a task comment by 0-based index (soft, DEV-809): it stays in the file with deleted_at and a history entry, views leave it out, and a deleted question is withdrawn (no longer open, can't be answered). Deleting a deleted comment changes nothing. Returns {task, changed}.",
        ),
        make_task_comment_delete_tool(
            "task_comment_restore",
            "Restore a deleted task comment by 0-based index, with a history entry. Restoring one that isn't deleted changes nothing. Returns {task, changed}.",
        ),
        make_task_bulk_update_tool(enum_hints),
        make_task_bulk_comment_add_tool(enum_hints),
        make_task_bulk_reference_add_tool(enum_hints),
        make_task_bulk_reference_remove_tool(enum_hints),
        make_task_reference_add_tool(enum_hints),
        make_task_reference_remove_tool(enum_hints),
        make_task_delete_tool(enum_hints),
        make_task_restore_tool(enum_hints),
        make_task_archive_tool(enum_hints, true),
        make_task_archive_tool(enum_hints, false),
        make_task_move_tool(enum_hints),
        make_task_list_tool(enum_hints),
        json!({
            "name": "relationship_graph",
            "description": "Read a bounded typed relationship graph. Dependency arrows point from prerequisite to dependent. relationship_kinds selects canonical connectivity before budgeting; include_isolated=false hides isolated seeds except explicit focus, unique exact IDs and unresolved diagnostics. Omitted options retain legacy projection. Depth is undirected BFS hops (0-8), not layout columns; project-wide queries use all matching seeds with at least one boundary hop. Missing/deleted/ambiguous/unreadable nodes and global integrity issues remain explicit; complete/truncated report inventory/projection limits. Never repairs files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": ["string", "null"]},
                    "task_id": {"type": ["string", "null"]},
                    "depth": {"type": ["integer", "null"], "minimum": 0, "maximum": 8},
                    "max_nodes": {"type": ["integer", "null"], "minimum": 1, "maximum": 500},
                    "relationship_kinds": {"type": ["array", "null"], "items": {"type": "string", "enum": ["dependency", "hierarchy", "related", "fixes", "duplicate"]}},
                    "include_isolated": {"type": ["boolean", "null"]},
                    "filters": {"type": "object", "additionalProperties": {"type": "string"}}
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "relationship_check",
            "description": "Inspect relationship integrity without changing files. Returns structured issues and a diagnostic snapshot revision; incomplete inventory is never a clean result. Obtain an apply token from relationship_repair preview, not from this check revision.",
            "inputSchema": {
                "type": "object",
                "properties": {"project": {"type": ["string", "null"]}},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "relationship_mutate",
            "description": "Atomically add, remove, or change one relationship category and its reciprocal assertions. source is the focused task, target the linked task. change_kind requires from_kind. Occupied parent/duplicate replacement requires the expected current value. Does not replace unrelated relationships.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": {"type": "string"},
                    "target": {"type": "string"},
                    "kind": {"type": "string", "enum": ["depends_on", "blocks", "related", "parent", "children", "fixes", "duplicate_of"]},
                    "operation": {"type": "string", "enum": ["add", "remove", "change_kind"]},
                    "from_kind": {"type": ["string", "null"], "enum": ["depends_on", "blocks", "related", "parent", "children", "fixes", "duplicate_of", null]},
                    "expected_current": {"type": ["string", "null"]}
                },
                "required": ["source", "target", "kind", "operation"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "relationship_repair",
            "description": "Preview conservative relationship repairs by default. Explicit apply=true requires the unchanged preview revision. Repairs only proven duplicates/aliases and unambiguous reciprocal assertions. Batch repair (omitted or empty issue_ids) also compacts legacy relationship history on writable active tasks in the local tasks root and project scope, so changed_tasks can list tasks without diagnostics; their modification time and entry timestamps/authors stay. Supplying issue_ids repairs only those diagnostics and compacts no history. Adding a mirror can restore an intentionally manually deleted side. Never guesses targets, breaks cycles, chooses parents, or restores deleted tasks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": {"type": ["string", "null"]},
                    "apply": {"type": "boolean", "default": false},
                    "issue_ids": {"type": "array", "items": {"type": "string"}, "description": "Exact diagnostic IDs to repair. Omitted or empty repairs all safe issues in project scope and compacts legacy relationship history. Unknown, stale, unsafe, or out-of-scope IDs are rejected."},
                    "revision": {"type": ["string", "null"]}
                },
                "additionalProperties": false
            }
        }),
        make_sprint_list_tool(),
        make_sprint_get_tool(),
        make_sprint_create_tool(),
        make_sprint_update_tool(),
        make_sprint_summary_tool(),
        make_sprint_burndown_tool(),
        make_sprint_velocity_tool(),
        make_sprint_add_tool(),
        make_sprint_remove_tool(),
        make_sprint_delete_tool(),
        make_sprint_backlog_tool(enum_hints),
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
        }),
        make_release_list_tool(),
        make_release_get_tool(),
        make_release_create_tool(),
        make_release_update_tool(),
        make_release_delete_tool(),
        make_release_assign_tool(
            "release_add",
            "Add tasks to a release. A task can be in several releases (a fix may ship in 0.15.1 and 0.16.0); its other releases stay.",
        ),
        make_release_assign_tool("release_move", "Move tasks to a release: their other releases are replaced by this one."),
        make_release_assign_tool("release_remove", "Remove tasks from a release."),
        make_release_backlog_tool(),
        make_release_mark_tool("release_release", "Mark a release as released, at `at` (RFC 3339 or YYYY-MM-DD; defaults to now)."),
        make_release_mark_tool("release_reopen", "Mark a released release as planned again (clears released_at)."),
        make_project_list_tool(enum_hints),
        make_project_stats_tool(enum_hints),
        make_config_show_tool(enum_hints),
        make_config_set_tool(enum_hints),
        make_sync_pull_tool(enum_hints),
        make_sync_push_tool(enum_hints),
        make_schema_discover_tool(),
        make_agent_run_tool(),
        make_agent_status_tool(),
        make_agent_list_jobs_tool(),
        make_agent_cancel_tool(),
        make_agent_send_message_tool(),
    ]
}

const RELEASE_REFERENCE: &str = "Release id (3), or '#3', a version ('0.15.0', 'v0.15.0') or a label.";

fn make_release_list_tool() -> Value {
    json!({
        "name": "release_list",
        "description": "List releases in version order, each with its state (planned or released), planned_date, released_at, overdue flag and task counts (task_count, done_count, open_count).",
        "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
    })
}

fn make_release_get_tool() -> Value {
    json!({
        "name": "release_get",
        "description": "Fetch a release with its tasks and history.",
        "inputSchema": {
            "type": "object",
            "properties": {"release": {"type": ["string", "integer"], "description": RELEASE_REFERENCE}},
            "required": ["release"],
            "additionalProperties": false
        }
    })
}

fn make_release_create_tool() -> Value {
    json!({
        "name": "release_create",
        "description": "Create a release for a version. The version is stored without a leading 'v' and must be unique.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "version": {"type": "string", "description": "Version such as 0.15.0 or v0.15.0."},
                "label": {"type": ["string", "null"]},
                "notes": {"type": ["string", "null"]},
                "planned_date": {"type": ["string", "null"], "description": "Planned release day, YYYY-MM-DD."},
                "released_at": {"type": ["string", "null"], "description": "For a release already out: RFC 3339 or YYYY-MM-DD."}
            },
            "required": ["version"],
            "additionalProperties": false
        }
    })
}

fn make_release_update_tool() -> Value {
    json!({
        "name": "release_update",
        "description": "Change a release. Fields left out stay as they are; an empty string clears label, notes, planned_date or released_at.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "release": {"type": ["string", "integer"], "description": RELEASE_REFERENCE},
                "version": {"type": ["string", "null"]},
                "label": {"type": ["string", "null"]},
                "notes": {"type": ["string", "null"]},
                "planned_date": {"type": ["string", "null"], "description": "YYYY-MM-DD; empty clears."},
                "released_at": {"type": ["string", "null"], "description": "RFC 3339 or YYYY-MM-DD; empty marks it planned again."}
            },
            "required": ["release"],
            "additionalProperties": false
        }
    })
}

fn make_release_delete_tool() -> Value {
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

fn make_release_assign_tool(name: &str, description: &str) -> Value {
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

fn make_release_mark_tool(name: &str, description: &str) -> Value {
    let mut properties = serde_json::Map::new();
    properties.insert("release".into(), json!({"type": ["string", "integer"], "description": RELEASE_REFERENCE}));
    if name == "release_release" {
        properties.insert("at".into(), json!({"type": ["string", "null"], "description": "When it was released; defaults to now."}));
    }
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": properties, "required": ["release"], "additionalProperties": false}
    })
}

fn make_release_backlog_tool() -> Value {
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

fn make_task_reference_add_tool(enum_hints: Option<&EnumHints>) -> Value {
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

fn make_task_reference_remove_tool(enum_hints: Option<&EnumHints>) -> Value {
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

fn make_task_create_tool(enum_hints: Option<&EnumHints>) -> Value {
    let description = "Create and persist a task. Enum values (status/priority/type) are validated against the target project's configuration. Any missing priority/type/status fall back to project defaults; an explicit status is stored atomically with creation. reporter/assignee accept '@me'. relationships should follow the TaskRelationships shape (e.g. blocks/relates). Returns the saved task JSON with defaults applied.".to_string();

    let mut properties = JsonMap::new();
    properties.insert("title".into(), json!({"type": "string"}));
    properties.insert("description".into(), json!({"type": ["string", "null"]}));
    properties.insert("project".into(), json!({"type": ["string", "null"]}));
    properties.insert(
        "status".into(),
        json!({
            "type": ["string", "null"],
            "description": "Initial status validated against the project's issue_states."
        }),
    );
    properties.insert("priority".into(), json!({"type": ["string", "null"]}));
    properties.insert("type".into(), json!({"type": ["string", "null"]}));
    properties.insert(
        "task_type".into(),
        json!({
            "type": ["string", "null"],
            "description": "Alias for 'type'; 'type' wins when both are provided."
        }),
    );
    properties.insert("reporter".into(), json!({"type": ["string", "null"]}));
    properties.insert("assignee".into(), json!({"type": ["string", "null"]}));
    properties.insert("due_date".into(), json!({"type": ["string", "null"]}));
    properties.insert("due".into(), json!({"type": ["string", "null"], "description": "Alias for 'due_date'; 'due_date' wins when both are provided."}));
    properties.insert(
        "fields".into(),
        json!({
            "type": ["object", "array", "null"],
            "items": {"type": "string"},
            "description": "Legacy custom fields: an object or 'key=value' strings; custom_fields wins per key."
        }),
    );
    properties.insert("effort".into(), json!({"type": ["string", "null"]}));
    properties.insert("tags".into(), json!({"type": "array", "items": {"type": "string"}}));
    properties.insert(
        "acceptance_criteria".into(),
        json!({
            "type": "array",
            "items": {"type": "string"},
            "description": "Initial acceptance criteria entries."
        }),
    );
    properties.insert("relationships".into(), json!({"type": ["object", "null"]}));
    properties.insert(
        "custom_fields".into(),
        json!({
            "type": "object",
            "description": "Assign custom_fields key/value pairs defined in config. A version field takes a version string or an array of them."
        }),
    );
    properties.insert(
        "sprints".into(),
        json!({
            "type": ["array", "null"],
            "items": {"type": "integer", "minimum": 1},
            "description": "Initial sprint memberships; entries must be positive integers."
        }),
    );
    properties.insert(
        "releases".into(),
        json!({
            "type": ["array", "null"],
            "items": {"type": "integer", "minimum": 1},
            "description": "Releases the task ships in (release ids from release_list)."
        }),
    );
    properties.insert(
        "finding".into(),
        json!({
            "type": ["string", "null"],
            "description": "Report a problem once: a stable key for it (for example 'worktrees:lotar'). The newest ticket of the project with this key decides: open gets a comment (only a finding_seen date when the description is unchanged), WontDo suppresses the report, Done gets a new related ticket, none gets a new ticket. The result adds finding: {created, state (new|recurred|open|suppressed|bundled), id}."
        }),
    );
    properties.insert(
        "bundle".into(),
        json!({
            "type": ["string", "null"],
            "description": "With finding and no open ticket for the key: add the report to the project's open ticket of this bundle created today (for example 'health'), or start one. One word of letters, digits, '-' or '_'. finding.state is then bundled when it joined a ticket."
        }),
    );

    let mut tool = json!({
        "name": "task_create",
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": Value::Object(properties),
            "required": ["title"],
            "additionalProperties": false
        }
    });

    attach_field_hints(
        &mut tool,
        enum_field_hints(
            enum_hints,
            &[
                ("project", Hint::Projects, false),
                ("status", Hint::Statuses, false),
                ("priority", Hint::Priorities, false),
                ("type", Hint::Types, false),
                ("reporter", Hint::Members, false),
                ("assignee", Hint::Members, false),
                ("tags", Hint::Tags, true),
                ("custom_fields", Hint::CustomFields, false),
            ],
        ),
    );

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects, Hint::Statuses, Hint::Priorities, Hint::Types, Hint::Members, Hint::Tags, Hint::CustomFields]);

    tool
}

fn make_task_get_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "task_get",
        "description": "Fetch a task DTO by id (optionally override project prefix). Soft-deleted tasks are excluded unless include_deleted=true. Returns the canonical persisted representation (deleted_at is set for soft-deleted tasks).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "project": {"type": ["string", "null"]},
                "include_deleted": {
                    "type": ["boolean", "null"],
                    "description": "Also resolve soft-deleted tasks. Defaults to false."
                }
            },
            "required": ["id"],
            "additionalProperties": false
        }
    });

    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]));

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);

    tool
}

fn make_task_timeline_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "task_timeline",
        "description": "What happened on a task, oldest first: field changes, comments, lotar's status notes from the ticket's event log (outside git), commits of the task file and agent jobs (profile, model, status, times, usage and summary), including jobs of earlier server runs from the saved job logs. Read it to learn what earlier agents said and did. With threads=true each job also carries its whole thread (agent replies, tool calls, prompts). Returns {task_id, entries}; each entry has a kind: change, comment, event, commit or job.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "project": {"type": ["string", "null"]},
                "threads": {
                    "type": ["boolean", "null"],
                    "description": "Include each agent job's whole thread. Defaults to false."
                }
            },
            "required": ["id"],
            "additionalProperties": false
        }
    });

    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]));

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);

    tool
}

fn make_task_update_tool(enum_hints: Option<&EnumHints>) -> Value {
    let description = "Patch an existing task. Provide fields inside patch. Tri-state semantics: omitted properties stay unchanged, null clears (where clearing is allowed), and a value sets. status/priority/type are validated against the task's project configuration; their null means no-op. reporter/assignee accept '@me' and clear with null or empty string. tags/acceptance_criteria replace the list (null or [] clears). relationships and custom_fields replace the whole value (null or empty clears).".to_string();

    let mut patch_properties = JsonMap::new();
    patch_properties.insert("title".into(), json!({"type": ["string", "null"], "description": "null is treated as omitted."}));
    patch_properties.insert("description".into(), json!({"type": ["string", "null"], "description": "null or empty string clears."}));
    patch_properties.insert(
        "status".into(),
        json!({
            "type": ["string", "null"],
            "description": "Validated against the task's project issue_states; null is treated as omitted."
        }),
    );
    patch_properties.insert("priority".into(), json!({"type": ["string", "null"], "description": "null is treated as omitted."}));
    patch_properties.insert("type".into(), json!({"type": ["string", "null"], "description": "null is treated as omitted."}));
    patch_properties.insert(
        "task_type".into(),
        json!({
            "type": ["string", "null"],
            "description": "Alias for 'type'; 'type' wins when both are provided and null means omitted."
        }),
    );
    patch_properties.insert("reporter".into(), json!({"type": ["string", "null"], "description": "null or empty string clears."}));
    patch_properties.insert("assignee".into(), json!({"type": ["string", "null"], "description": "null or empty string clears."}));
    patch_properties.insert("due_date".into(), json!({"type": ["string", "null"], "description": "null or empty string clears."}));
    patch_properties.insert("due".into(), json!({"type": ["string", "null"], "description": "Alias for 'due_date'; 'due_date' wins when both are provided."}));
    patch_properties.insert(
        "fields".into(),
        json!({
            "type": ["object", "array", "null"],
            "items": {"type": "string"},
            "description": "Legacy custom fields: an object or 'key=value' strings; custom_fields wins per key."
        }),
    );
    patch_properties.insert("effort".into(), json!({"type": ["string", "null"], "description": "null or empty string clears."}));
    patch_properties.insert(
        "tags".into(),
        json!({
            "type": ["array", "null"],
            "items": {"type": "string"},
            "description": "Replaces the list; null or [] clears."
        }),
    );
    patch_properties.insert(
        "acceptance_criteria".into(),
        json!({
            "type": ["array", "null"],
            "items": {"type": "string"},
            "description": "Replaces the list; null or [] clears."
        }),
    );
    patch_properties.insert("relationships".into(), json!({"type": ["object", "null"], "description": "Replaces the map; null or {} clears."}));
    patch_properties.insert(
        "custom_fields".into(),
        json!({
            "type": ["object", "null"],
            "description": "Replaces the whole custom_fields map; null or {} clears all."
        }),
    );
    patch_properties.insert(
        "sprints".into(),
        json!({
            "type": ["array", "null"],
            "items": {"type": "integer", "minimum": 1},
            "description": "Replaces sprint memberships; null or [] clears them."
        }),
    );
    patch_properties.insert(
        "releases".into(),
        json!({
            "type": ["array", "null"],
            "items": {"type": "integer", "minimum": 1},
            "description": "Replaces release memberships (release ids); null or [] clears them."
        }),
    );

    let mut tool = json!({
        "name": "task_update",
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "patch": {
                    "type": "object",
                    "properties": Value::Object(patch_properties),
                    "additionalProperties": false
                }
            },
            "required": ["id"],
            "additionalProperties": false
        }
    });

    attach_field_hints(
        &mut tool,
        enum_field_hints(
            enum_hints,
            &[
                ("patch.status", Hint::Statuses, false),
                ("patch.priority", Hint::Priorities, false),
                ("patch.type", Hint::Types, false),
                ("patch.reporter", Hint::Members, false),
                ("patch.assignee", Hint::Members, false),
                ("patch.tags", Hint::Tags, true),
                ("patch.custom_fields", Hint::CustomFields, false),
            ],
        ),
    );

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Statuses, Hint::Priorities, Hint::Types, Hint::Members, Hint::Tags, Hint::CustomFields]);

    tool
}

fn make_task_delete_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "task_delete",
        "description": "Delete a task by id (optional project override). Default is a soft delete: the task is marked deleted_at, hidden from active views, and recoverable via task_restore. Pass hard=true to physically remove the task file; hard deletion lists retained attachment references and incoming relationships in warnings. Returns {deleted, hard, warnings}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "project": {"type": ["string", "null"]},
                "hard": {
                    "type": ["boolean", "null"],
                    "description": "Physically remove the task file instead of soft deleting. Defaults to false."
                }
            },
            "required": ["id"],
            "additionalProperties": false
        }
    });

    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]));

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);

    tool
}

fn make_task_restore_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "task_restore",
        "description": "Restore a soft-deleted task by id (optional project override). Clears deleted_at while preserving the task id and content. Returns the restored task DTO.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "project": {"type": ["string", "null"]}
            },
            "required": ["id"],
            "additionalProperties": false
        }
    });

    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]));

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);

    tool
}

fn make_task_archive_tool(enum_hints: Option<&EnumHints>, archive: bool) -> Value {
    let (name, description) = if archive {
        (
            "task_archive",
            "Archive a task by id (optional project override): its file moves into the project's @archive folder. Archived tasks are hidden from task_list unless archived is yes or all, stay findable by id, keep their status and links, and are read-only until task_unarchive (or force_archived). Returns the task DTO.",
        )
    } else {
        (
            "task_unarchive",
            "Bring an archived task back out of the project's @archive folder, by id (optional project override). Its stored values must be valid under the current project config. Returns the task DTO.",
        )
    };
    let mut tool = json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "project": {"type": ["string", "null"]}
            },
            "required": ["id"],
            "additionalProperties": false
        }
    });
    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]));
    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);
    tool
}

fn make_task_move_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "task_move",
        "description": "Move a task to another project (DEV-183). It gets the next free number there (or its old number back when it returns to a project it came from); the old ID keeps working everywhere as a redirect and is listed in the task's moved_from. status, task_type and priority default to the current value when the target project has it, else to the target's default; set them to choose. reporter/assignee (empty clears) and custom_fields (null or empty string drops a field) adjust the task for the target. dry_run previews the new ID and changes. Refused for deleted tasks, tasks with a running or queued agent job, and archived tasks unless force_archived. Returns {from, to, changes, dry_run, task}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "project": {"type": "string", "description": "Target project prefix"},
                "status": {"type": ["string", "null"]},
                "task_type": {"type": ["string", "null"]},
                "priority": {"type": ["string", "null"]},
                "reporter": {"type": ["string", "null"]},
                "assignee": {"type": ["string", "null"]},
                "custom_fields": {"type": ["object", "null"]},
                "dry_run": {"type": "boolean"}
            },
            "required": ["id", "project"],
            "additionalProperties": false
        }
    });
    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]));
    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);
    tool
}

fn make_task_list_tool(enum_hints: Option<&EnumHints>) -> Value {
    let description = "List tasks using optional filters. deletion selects the deletion view: active (default) excludes soft-deleted tasks, deleted returns only soft-deleted tasks, all returns both. archived (no|yes|all) includes tasks archived with task_archive; the default leaves them out. status/priority/type accept a single string, comma-separated string, or array and are validated via project config (invalid values error). assignee accepts '@me'. tags can be provided as tag (single) or tags (multi). query takes the web search-box syntax (filters plus search text, as in `lotar list`; a leading minus excludes a filter, e.g. -status:done). search requires every word to match (any order) across id, title, subtitle, description, acceptance criteria, tags, references and comments; \"quoted phrases\" match together, -word excludes, title:/desc:/comment: (also id, subtitle, criteria, tag, ref) limit a term to one field, /regex/ is a case-insensitive regular expression, and small typos are tolerated. custom_fields filters require string or array-of-string values. sprints filters by numeric sprint ids. due (today|soon|later|overdue; overdue excludes terminal tasks under the task's project issue.done_states policy), due_within (N days from today), recent (Nd or Nw, modified within), needs (CSV of effort,due), has (CSV of attachment,image,link,tag,question,sprint) and effort_min/effort_max (inclusive effort bounds) are smart filters. assignee also accepts '__none__' for unassigned tasks. sort_by orders globally (builtins: priority, status, effort, due-date, created, modified, assignee, type, project, id, relevance (best search match first); or custom:<name> / field:<name>); order is asc|desc. Default: modified desc with natural task ID ascending tiebreak (A-2 before A-10). Invalid explicit filter/sort values error instead of being dropped.\n\nPAGINATION: Results are paginated over that deterministic global order. Default page size is 50 (max 200). The response includes `total`, `count`, `cursor`, `limit`, `hasMore`, and `nextCursor`. When `hasMore` is true, call the tool again with `cursor: <nextCursor>` (or `offset`) to fetch the next page. The `message` field summarizes what is shown vs. total. Do NOT assume the first response contains every matching task — always check `hasMore`/`total` before reasoning about completeness.".to_string();

    let mut properties = JsonMap::new();
    properties.insert("project".into(), json!({"type": ["string", "null"]}));
    properties.insert(
        "deletion".into(),
        json!({
            "type": ["string", "null"],
            "enum": ["active", "deleted", "all", null],
            "description": "Deletion view: active (default) excludes soft-deleted tasks, deleted returns only soft-deleted tasks, all returns both."
        }),
    );
    properties.insert(
        "archived".into(),
        json!({
            "type": ["string", "null"],
            "enum": ["no", "yes", "all", null],
            "description": "Archived tasks: no (default) leaves them out, yes returns only archived tasks, all returns both."
        }),
    );
    properties.insert("status".into(), multi_value_string_schema());
    properties.insert("assignee".into(), json!({"type": ["string", "null"]}));
    properties.insert("priority".into(), multi_value_string_schema());
    properties.insert("type".into(), multi_value_string_schema());
    properties.insert("tag".into(), json!({"type": ["string", "null"]}));
    properties.insert("tags".into(), multi_value_string_schema());
    properties.insert("search".into(), json!({"type": ["string", "null"]}));
    properties.insert(
        "custom_fields".into(),
        json!({
            "type": ["object", "null"],
            "description": "Filter by custom_fields; values must be string or array-of-string. Example: {\"team\": [\"infra\"]}."
        }),
    );
    properties.insert(
        "sprints".into(),
        json!({
            // Flexible filter grammar (single value or array), but every
            // numeric form must still be a positive integer.
            "type": ["array", "string", "integer", "null"],
            "minimum": 1,
            "items": {"type": ["integer", "string"], "minimum": 1},
            "description": "Filter by sprint ids. Accepts a single number/string, or an array. Strings may be '#<id>' or '<id>'."
        }),
    );
    properties.insert(
        "releases".into(),
        json!({
            "type": ["array", "string", "null"],
            "items": {"type": "string"},
            "description": "Filter by releases: 'none', a release id ('3' or '#3'), a label, or a version or version range ('0.15', '>=0.15 <0.16'). Any of several values matches."
        }),
    );
    properties.insert(
        "limit".into(),
        json!({
            "type": ["number", "null"],
            "minimum": 1,
            "maximum": 200,
            "description": "Maximum number of tasks to return per page (1-200). Defaults to 50."
        }),
    );
    properties.insert(
        "cursor".into(),
        json!({
            // Prefer a type union over oneOf here: some MCP hosts validate with type coercion
            // enabled, which can make values like "1" satisfy *both* branches of a oneOf.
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
    properties.insert(
        "sort_by".into(),
        json!({
            "type": ["string", "null"],
            "description": "Global sort key: one of priority, status, effort, due-date, created, modified, assignee, reporter, title, type, project, id, tags, sprints, releases, or custom:<name> (alias field:<name>). Defaults to modified. tags compares the array of strings lexicographically (empty first ascending); sprints compares the ascending sprint-id list numerically (empty first ascending); releases compares the tasks' releases in version order (no release first ascending)."
        }),
    );
    properties.insert(
        "order".into(),
        json!({
            "type": ["string", "null"],
            "enum": ["asc", "desc", null],
            "description": "Sort direction. Defaults to desc. Ties always break by canonical task ID ascending."
        }),
    );
    properties.insert(
        "due".into(),
        json!({
            "type": ["string", "null"],
            "enum": ["today", "soon", "later", "overdue", null],
            "description": "Smart filter on the due date: today, soon (next 7 days excluding today), later (beyond 7 days), or overdue (before today, open tasks only — terminal tasks under the project's issue.done_states policy are never overdue; a task due today stays today even when done)."
        }),
    );
    properties.insert(
        "recent".into(),
        json!({
            "type": ["string", "null"],
            "description": "Smart filter: only tasks modified in the last N days or weeks (7d, 30d, 2w). In query, -recent:30d leaves them out (not changed for 30 days)."
        }),
    );
    properties.insert(
        "needs".into(),
        json!({
            "type": ["string", "array", "null"],
            "items": {"type": "string", "enum": ["effort", "due"]},
            "description": "Smart filter: keep only tasks missing these fields. Accepts CSV string or array; strict vocabulary: effort, due. Blank explicit values are errors."
        }),
    );
    properties.insert(
        "has".into(),
        json!({
            "type": ["string", "array", "null"],
            "items": {"type": "string", "enum": ["attachment", "image", "link", "tag", "question", "sprint"]},
            "description": "Smart filter: keep only tasks with an attachment, an image attachment, a link, at least one tag, an unanswered question comment, or membership in any sprint (attachment, image, link, tag, question, sprint; all listed kinds must be present). Accepts CSV string or array. Blank explicit values are errors."
        }),
    );
    properties.insert(
        "agent".into(),
        json!({
            "type": ["string", "array", "null"],
            "items": {"type": "string", "enum": ["running", "queued", "waiting", "paused"]},
            "description": "Keep only tasks an agent job works on in one of these states (any of them): running (also when it asks a question or is paused), queued (in the agent queue or waiting for prerequisites), waiting (a running job asks a question), paused (stopped by the load supervisor, or a paused job's retry in the queue). Without project, across all projects. In query, -agent:running leaves them out. Accepts CSV string or array."
        }),
    );
    properties.insert(
        "query".into(),
        json!({
            "type": ["string", "null"],
            "description": "Filters and search text in the web UI search-box syntax, the same as `lotar list`: e.g. 'status:todo,inprogress prio:high has:tag owner:@me area=billing \"login redirect\" -oauth'. key:value adds to a list filter, key=value replaces, field:name=value is a custom field, a version field compares with affects>=0.13 affects<0.14 or affects=^0.13, unknown key:value stays search text. Added to the other params. Malformed terms are errors."
        }),
    );
    properties.insert(
        "due_within".into(),
        json!({
            "type": ["string", "integer", "null"],
            "description": "Smart filter: tasks due from today through today + N days, inclusive (0 = due today). A whole number of days."
        }),
    );
    properties.insert(
        "effort_min".into(),
        json!({
            "type": ["string", "null"],
            "description": "Keep tasks whose effort is at least this (inclusive), e.g. 2h, 1d, 3pt. Time and points never compare with each other; tasks without an effort are left out."
        }),
    );
    properties.insert(
        "effort_max".into(),
        json!({
            "type": ["string", "null"],
            "description": "Keep tasks whose effort is at most this (inclusive), e.g. 4h, 1d, 5pt. Time and points never compare with each other; tasks without an effort are left out."
        }),
    );

    let mut tool = json!({
        "name": "task_list",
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
            &[
                ("project", Hint::Projects, false),
                ("status", Hint::Statuses, true),
                ("assignee", Hint::Members, false),
                ("priority", Hint::Priorities, true),
                ("type", Hint::Types, true),
                ("tag", Hint::Tags, false),
                ("tags", Hint::Tags, true),
                ("custom_fields", Hint::CustomFields, false),
            ],
        ),
    );

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects, Hint::Statuses, Hint::Priorities, Hint::Types, Hint::Tags, Hint::Members]);

    tool
}

fn make_whoami_tool() -> Value {
    json!({
        "name": "whoami",
        "description": "Resolve the current user identity used for '@me' (default_reporter -> git config -> system username).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "explain": {
                    "type": ["boolean", "null"],
                    "description": "When true, include detection details (sources checked, chosen value)."
                }
            },
            "additionalProperties": false
        }
    })
}

fn make_task_comment_add_tool(_enum_hints: Option<&EnumHints>) -> Value {
    json!({
        "name": "task_comment_add",
        "description": "Append a comment to a task and record a history entry. With `question`, `text` is a question the owner answers by choosing an option; with `answer`, the comment answers a question (default: the last open one) and applies the chosen options' `set`; with `review`, the comment reports a review's verdict and findings and `text` is its summary. With `report`, a plain comment carries commits, checks and its next step; reports cannot accompany question, answer or review. Returns {task}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "text": {"type": "string", "description": "The comment; with `question` the question itself, with `answer` an optional note, with `review` an optional summary."},
                "question": {
                    "type": ["object", "null"],
                    "description": "Ask a question with options.",
                    "properties": {
                        "options": {
                            "type": "array",
                            "description": "At least one option.",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "key": {"type": "string", "description": "Short key: letters, digits, '-' or '_'."},
                                    "label": {"type": "string"},
                                    "set": {
                                        "type": ["object", "null"],
                                        "description": "Fields choosing this option sets, as an automation `set:`.",
                                        "properties": {
                                            "status": {"type": "string"},
                                            "assignee": {"type": "string"},
                                            "reporter": {"type": "string"},
                                            "priority": {"type": "string"},
                                            "type": {"type": "string"},
                                            "due_date": {"type": "string"},
                                            "effort": {"type": "string"},
                                            "tags": {"type": "array", "items": {"type": "string"}}
                                        },
                                        "additionalProperties": false
                                    }
                                },
                                "required": ["key", "label"],
                                "additionalProperties": false
                            }
                        },
                        "recommended": {"type": ["string", "null"], "description": "Key of the recommended option."},
                        "multiple": {"type": ["boolean", "null"], "description": "Several options may be chosen (default false)."},
                        "other": {"type": ["boolean", "null"], "description": "A free-text answer is allowed (default true)."}
                    },
                    "required": ["options"],
                    "additionalProperties": false
                },
                "answer": {
                    "type": ["object", "null"],
                    "description": "Answer a question comment.",
                    "properties": {
                        "to": {"type": ["string", "null"], "description": "The question comment's date (or a unique start of it); default: the last open question."},
                        "choice": {"type": ["string", "array", "null"], "items": {"type": "string"}, "description": "Chosen option key(s); omit for a free-text answer in `text`."},
                        "note": {"type": ["string", "null"]},
                        "via": {"type": ["string", "null"], "description": "A relayed answer: where the answerer gave it, e.g. an inbox ticket or thread."},
                        "relayed_by": {"type": ["string", "null"], "description": "A relayed answer: who passed it on, e.g. the agent posting it."}
                    },
                    "additionalProperties": false
                },
                "review": {
                    "type": ["object", "null"],
                    "description": "Report a review: `text` is the summary.",
                    "properties": {
                        "verdict": {"type": "string", "enum": ["pass", "block"]},
                        "commit": {"type": ["string", "null"], "description": "The commit reviewed."},
                        "findings": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "summary": {"type": "string"},
                                    "file": {"type": ["string", "null"]},
                                    "line": {"type": ["integer", "null"], "minimum": 1, "description": "Line in `file`."},
                                    "blocking": {"type": "boolean", "description": "Must be fixed before the work goes on (default false); a `pass` review has none."}
                                },
                                "required": ["summary"],
                                "additionalProperties": false
                            }
                        }
                    },
                    "required": ["verdict"],
                    "additionalProperties": false
                },
                "report": {
                    "type": ["object", "null"],
                    "description": "A hand-off report with a plain comment; `text` stays the prose summary.",
                    "properties": {
                        "commits": {"type": "array", "items": {"type": "object", "properties": {"hash": {"type": "string"}, "what": {"type": "string"}}, "required": ["hash"], "additionalProperties": false}},
                        "checks": {"type": "array", "items": {"type": "object", "properties": {"command": {"type": "string"}, "result": {"type": "string", "enum": ["passed", "failed", "not_run"]}, "reason": {"type": "string", "description": "Why it failed or did not run."}}, "required": ["command", "result"], "additionalProperties": false}},
                        "next": {"type": "string", "description": "The next step."}
                    },
                    "additionalProperties": false
                }
            },
            "required": ["id"],
            "additionalProperties": false
        }
    })
}

fn make_task_comment_update_tool(_enum_hints: Option<&EnumHints>) -> Value {
    json!({
        "name": "task_comment_update",
        "description": "Update an existing task comment by 0-based index and record a history entry. Returns {task}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "index": {"type": "integer", "minimum": 0, "description": "0-based comment index."},
                "text": {"type": "string"}
            },
            "required": ["id", "index", "text"],
            "additionalProperties": false
        }
    })
}

fn make_task_comment_delete_tool(name: &str, description: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "index": {"type": "integer", "minimum": 0, "description": "0-based comment index, counting deleted comments."}
            },
            "required": ["id", "index"],
            "additionalProperties": false
        }
    })
}

fn make_task_bulk_update_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut patch_properties = JsonMap::new();
    patch_properties.insert("title".into(), json!({"type": ["string", "null"]}));
    patch_properties.insert("description".into(), json!({"type": ["string", "null"], "description": "null or empty string clears."}));
    patch_properties.insert(
        "status".into(),
        json!({
            "type": ["string", "null"],
            "description": "Validated per task against its project config; null is treated as omitted."
        }),
    );
    patch_properties.insert("priority".into(), json!({"type": ["string", "null"]}));
    patch_properties.insert("type".into(), json!({"type": ["string", "null"]}));
    patch_properties.insert(
        "task_type".into(),
        json!({"type": ["string", "null"], "description": "Alias for 'type'; 'type' wins when both are provided and null means omitted."}),
    );
    patch_properties.insert("reporter".into(), json!({"type": ["string", "null"], "description": "null or empty string clears."}));
    patch_properties.insert("assignee".into(), json!({"type": ["string", "null"], "description": "null or empty string clears."}));
    patch_properties.insert("due_date".into(), json!({"type": ["string", "null"], "description": "null or empty string clears."}));
    patch_properties.insert("due".into(), json!({"type": ["string", "null"], "description": "Alias for 'due_date'; 'due_date' wins when both are provided."}));
    patch_properties.insert(
        "fields".into(),
        json!({
            "type": ["object", "array", "null"],
            "items": {"type": "string"},
            "description": "Legacy custom fields: an object or 'key=value' strings; custom_fields wins per key."
        }),
    );
    patch_properties.insert("effort".into(), json!({"type": ["string", "null"], "description": "null or empty string clears."}));
    patch_properties.insert(
        "tags".into(),
        json!({
            "type": ["array", "null"],
            "items": {"type": "string"},
            "description": "Replaces the list; null or [] clears."
        }),
    );
    patch_properties.insert(
        "acceptance_criteria".into(),
        json!({
            "type": ["array", "null"],
            "items": {"type": "string"},
            "description": "Replaces the list; null or [] clears."
        }),
    );
    patch_properties.insert("relationships".into(), json!({"type": ["object", "null"], "description": "Replaces the map; null or {} clears."}));
    patch_properties.insert(
        "custom_fields".into(),
        json!({"type": ["object", "null"], "description": "Replaces the whole custom_fields map, so include the fields to keep. Null clears all."}),
    );
    patch_properties.insert("sprints".into(), json!({"type": ["array", "null"], "items": {"type": "integer", "minimum": 1}}));
    patch_properties.insert("releases".into(), json!({"type": ["array", "null"], "items": {"type": "integer", "minimum": 1}}));
    patch_properties.insert("task_type".into(), json!({"type": ["string", "null"], "description": "Alias for 'type'; 'type' wins when both are provided."}));

    let mut tool = json!({
        "name": "task_bulk_update",
        "description": "Patch multiple tasks in one call. Returns {updated, failed}. stop_on_error=true aborts at first failure.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "ids": {"type": "array", "items": {"type": "string"}},
                "patch": {"type": "object", "properties": Value::Object(patch_properties), "additionalProperties": false},
                "stop_on_error": {"type": ["boolean", "null"]}
            },
            "required": ["ids", "patch"],
            "additionalProperties": false
        }
    });

    attach_field_hints(
        &mut tool,
        enum_field_hints(
            enum_hints,
            &[
                ("status", Hint::Statuses, false),
                ("priority", Hint::Priorities, false),
                ("type", Hint::Types, false),
                ("reporter", Hint::Members, false),
                ("assignee", Hint::Members, false),
            ],
        ),
    );

    tool
}

fn make_task_bulk_comment_add_tool(_enum_hints: Option<&EnumHints>) -> Value {
    json!({
        "name": "task_bulk_comment_add",
        "description": "Append the same comment to multiple tasks. Returns {updated, failed}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "ids": {"type": "array", "items": {"type": "string"}},
                "text": {"type": "string"},
                "stop_on_error": {"type": ["boolean", "null"]}
            },
            "required": ["ids", "text"],
            "additionalProperties": false
        }
    })
}

fn make_task_bulk_reference_add_tool(enum_hints: Option<&EnumHints>) -> Value {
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

fn make_task_bulk_reference_remove_tool(enum_hints: Option<&EnumHints>) -> Value {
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

fn make_sprint_list_tool() -> Value {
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

fn make_sprint_get_tool() -> Value {
    json!({
        "name": "sprint_get",
        "description": "Fetch a sprint by id (sprint_id preferred) and return its computed list item.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sprint": {"type": ["string", "integer", "null"], "description": "Sprint reference like '#1' or a numeric id."},
                "sprint_id": {"type": ["integer", "null"], "minimum": 1, "description": "Numeric sprint identifier."}
            },
            "additionalProperties": false
        }
    })
}

fn make_sprint_create_tool() -> Value {
    json!({
        "name": "sprint_create",
        "description": "Create a sprint. Defaults may be applied unless skip_defaults=true.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "label": {"type": ["string", "null"]},
                "goal": {"type": ["string", "null"]},
                "plan_length": {"type": ["string", "null"]},
                "ends_at": {"type": ["string", "null"]},
                "starts_at": {"type": ["string", "null"]},
                "capacity_points": {"type": ["integer", "null"], "minimum": 0},
                "capacity_hours": {"type": ["integer", "null"], "minimum": 0},
                "overdue_after": {"type": ["string", "null"]},
                "notes": {"type": ["string", "null"]},
                "skip_defaults": {"type": "boolean", "description": "Omit for false; null is not supported by the shared request DTO."}
            },
            "additionalProperties": false
        }
    })
}

fn make_sprint_update_tool() -> Value {
    json!({
        "name": "sprint_update",
        "description": "Update a sprint. Omit fields to keep unchanged; set fields to null to clear where supported.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sprint": {"type": ["string", "integer", "null"], "description": "Sprint reference like '#1' or numeric id."},
                "sprint_id": {"type": ["integer", "null"], "minimum": 1, "description": "Numeric sprint id (preferred)."},
                "label": {"type": ["string", "null"]},
                "goal": {"type": ["string", "null"]},
                "plan_length": {"type": ["string", "null"]},
                "ends_at": {"type": ["string", "null"]},
                "starts_at": {"type": ["string", "null"]},
                "capacity_points": {"type": ["integer", "null"], "minimum": 0, "description": "Integer sets; null clears; omit leaves unchanged."},
                "capacity_hours": {"type": ["integer", "null"], "minimum": 0, "description": "Integer sets; null clears; omit leaves unchanged."},
                "overdue_after": {"type": ["string", "null"]},
                "notes": {"type": ["string", "null"]},
                "actual_started_at": {"type": ["string", "null"], "description": "RFC3339 timestamp, null clears."},
                "actual_closed_at": {"type": ["string", "null"], "description": "RFC3339 timestamp, null clears."}
            },
            "additionalProperties": false
        }
    })
}

fn make_sprint_summary_tool() -> Value {
    json!({
        "name": "sprint_summary",
        "description": "Compute sprint summary metrics for a sprint.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sprint": {"type": ["string", "integer", "null"], "description": "Sprint reference like '#1' or numeric id."},
                "sprint_id": {"type": ["integer", "null"], "minimum": 1}
            },
            "additionalProperties": false
        }
    })
}

fn make_sprint_burndown_tool() -> Value {
    json!({
        "name": "sprint_burndown",
        "description": "Compute sprint burndown series for a sprint.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sprint": {"type": ["string", "integer", "null"], "description": "Sprint reference like '#1' or numeric id."},
                "sprint_id": {"type": ["integer", "null"], "minimum": 1}
            },
            "additionalProperties": false
        }
    })
}

fn make_sprint_velocity_tool() -> Value {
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

fn make_sprint_add_tool() -> Value {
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
                    "description": "Replace existing sprint memberships instead of adding."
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

fn make_sprint_remove_tool() -> Value {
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

fn make_sprint_delete_tool() -> Value {
    json!({
        "name": "sprint_delete",
        "description": "Delete a sprint by id. Set cleanup_missing=true to drop dangling sprint references from tasks after deletion.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "sprint": {
                    "type": ["string", "null"],
                    "description": "Sprint reference like '#1'."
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

fn make_sprint_backlog_tool(enum_hints: Option<&EnumHints>) -> Value {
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

fn make_project_list_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut properties = JsonMap::new();
    properties.insert(
        "limit".into(),
        json!({
            "type": ["number", "null"],
            "minimum": 1,
            "maximum": 200,
            "description": "Maximum number of projects to return per page (1-200). Defaults to 50."
        }),
    );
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
        "name": "project_list",
        "description": "List known projects and their prefixes for the current workspace root.",
        "inputSchema": {
            "type": "object",
            "properties": Value::Object(properties),
            "additionalProperties": false
        }
    });

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);

    tool
}

fn make_project_stats_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "project_stats",
        "description": "Return aggregate counts for a project (open/done, recent modified timestamp, top tags).",
        "inputSchema": {
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"],
            "additionalProperties": false
        }
    });

    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("name", Hint::Projects, false)]));

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);

    tool
}

fn make_config_show_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "config_show",
        "description": "Show the resolved configuration (global or project scope) so callers can discover allowed enum values.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "global": {"type": ["boolean", "null"]},
                "project": {"type": ["string", "null"]}
            },
            "additionalProperties": false
        }
    });

    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]));

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);

    tool
}

fn make_config_set_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "config_set",
        "description": "Update configuration strings at the selected scope. Returns validation warnings/info alongside the outcome.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "global": {"type": ["boolean", "null"]},
                "project": {"type": ["string", "null"]},
                "values": {"type": "object", "additionalProperties": {"type": "string"}}
            },
            "required": ["values"],
            "additionalProperties": false
        }
    });

    attach_field_hints(&mut tool, enum_field_hints(enum_hints, &[("project", Hint::Projects, false)]));

    describe_enum_hints(&mut tool, enum_hints, &[Hint::Projects]);

    tool
}

fn make_sync_pull_tool(enum_hints: Option<&EnumHints>) -> Value {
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

fn make_sync_push_tool(enum_hints: Option<&EnumHints>) -> Value {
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

fn make_schema_discover_tool() -> Value {
    json!({
        "name": "schema_discover",
        "description": "Return MCP tool definitions (schemas plus hints). Provide an optional tool name to narrow the response.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "tool": {
                    "type": ["string", "null"],
                    "description": "Optional tool name to filter (case-insensitive)."
                }
            },
            "additionalProperties": false
        }
    })
}

fn multi_value_string_schema() -> Value {
    json!({
        "oneOf": [
            {"type": "string"},
            {"type": "array", "items": {"type": "string"}},
            {"type": "null"}
        ]
    })
}

fn make_agent_run_tool() -> Value {
    json!({
        "name": "agent_run",
        "description": "Start an agent job for a ticket: in the running lotar serve instance, else queued for the queue worker, so it outlives this session. The agent will execute the prompt in a worktree (if enabled). Returns job details including the job ID for status tracking.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "ticket_id": {"type": "string", "description": "The ticket ID to run the agent on (e.g. PROJ-1)"},
                "prompt": {"type": "string", "description": "Instructions for the agent"},
                "runner": {"type": ["string", "null"], "description": format!("Runner type: {}", crate::config::types::AgentRunnerKind::NAMES.join(", "))},
                "agent": {"type": ["string", "null"], "description": "Agent profile name from config"},
                "model": {"type": ["string", "null"], "description": "Model for this run, overriding the profile's (for example sonnet or gpt-5.5)"},
                "effort": {"type": ["string", "null"], "description": "Reasoning effort for this run, overriding the profile's (for example low or high)"},
                "provider": {"type": ["string", "null"], "description": "Provider for this run, overriding the profile's (t3 runner: a T3 Code provider instance such as claudeAgent or codex)"}
            },
            "required": ["ticket_id", "prompt"],
            "additionalProperties": false
        }
    })
}

fn make_agent_status_tool() -> Value {
    json!({
        "name": "agent_status",
        "description": "Get the status of an agent job by ID. Returns job details including status, exit code, last message, and timing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "The job ID to check"}
            },
            "required": ["id"],
            "additionalProperties": false
        }
    })
}

fn make_agent_list_jobs_tool() -> Value {
    json!({
        "name": "agent_list_jobs",
        "description": "List all agent jobs of the tasks folder, from every process, the queue and the job logs, with queue statistics. Jobs are sorted newest first. Returns running, queued, completed, failed, and cancelled jobs.",
        "inputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }
    })
}

fn make_agent_cancel_tool() -> Value {
    json!({
        "name": "agent_cancel",
        "description": "Cancel a running or queued agent job. Returns whether the job was cancelled.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "The job ID to cancel"}
            },
            "required": ["id"],
            "additionalProperties": false
        }
    })
}

fn make_agent_send_message_tool() -> Value {
    json!({
        "name": "agent_send_message",
        "description": "Send a follow-up message to a running agent job, as the next turn of its session. Works for a running job of every runner except `command`, which does not take messages; a job another process runs (the queue worker) gets it through its session. Returns updated job details.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "The running job ID"},
                "message": {"type": "string", "description": "The message to send to the agent"}
            },
            "required": ["id", "message"],
            "additionalProperties": false
        }
    })
}
