//! Task tool schemas: create, get, update, list, delete, archive, move and bulk update.

use super::*;

/// Which tags a task takes, for the parameter descriptions.
const TAG_VALUES: &str = "Where the project's issue.tags lists tags without the wildcard *, a tag outside the list is refused unless the task already has it.";

/// What a reporter or assignee takes, for the parameter descriptions.
pub(super) const PERSON_VALUES: &str = "A username, an email address, @me, @<agent profile>, or a name lotar already knows (such as one in the project's members); anything else is refused, also none and unassigned.";

/// What a due date may be, for the tool descriptions.
pub(super) const DUE_DATE_VALUES: &str = "A date (2026-12-24), a date with a time (2026-12-24T18:00:00+01:00, or 2026-12-24 18:00 in local time), or a relative date saved as the date it means (tomorrow, +3d, in 2 weeks, next monday, +1bd). Anything else is refused.";

pub(super) fn make_task_create_tool(enum_hints: Option<&EnumHints>) -> Value {
    let description = "Create and persist a task. Enum values (status/priority/type) are validated against the target project's configuration. Any missing priority/type/status fall back to project defaults; an explicit status is stored atomically with creation. reporter/assignee accept '@me'. relationships should follow the TaskRelationships shape (e.g. blocks/relates). Returns the saved task JSON with defaults applied.".to_string();

    let mut properties = JsonMap::new();
    properties.insert("title".into(), json!({"type": "string"}));
    properties.insert("description".into(), json!({"type": ["string", "null"]}));
    properties.insert(
        "project".into(),
        json!({"type": ["string", "null"], "description": "A project's prefix, in any letter case, or its name. A name no project has is refused, unless the folder has no project yet."}),
    );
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
    properties.insert("reporter".into(), json!({"type": ["string", "null"], "description": PERSON_VALUES}));
    properties.insert("assignee".into(), json!({"type": ["string", "null"], "description": PERSON_VALUES}));
    properties.insert("due_date".into(), json!({"type": ["string", "null"], "description": DUE_DATE_VALUES}));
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
    properties.insert("tags".into(), json!({"type": "array", "items": {"type": "string"}, "description": TAG_VALUES}));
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
            "description": "Report a problem once: a stable key for it (for example 'worktrees:lotar'). The newest ticket of the project with this key decides: open gets a comment (only a finding_seen date when the description is unchanged), one in issue.wont_do_states suppresses the report, Done gets a new related ticket, none gets a new ticket. The result adds finding: {created, state (new|recurred|open|suppressed|bundled), id}."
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

pub(super) fn make_task_get_tool(enum_hints: Option<&EnumHints>) -> Value {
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

pub(super) fn make_task_timeline_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut tool = json!({
        "name": "task_timeline",
        "description": "What happened on a task, oldest first: field changes, comments, lotar's status notes from the ticket's event log (outside git), commits of the task file and agent jobs (profile, model, status, times, usage and summary), including jobs of earlier server runs from the saved job logs. Read it to learn what earlier agents said and did. With threads=true each job also carries its whole thread (agent replies, tool calls, prompts). last=N returns only the newest N entries. Also works for a soft-deleted task. Returns {task_id, entries}; each entry has a kind: change, comment, event, commit or job.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "project": {"type": ["string", "null"]},
                "threads": {
                    "type": ["boolean", "null"],
                    "description": "Include each agent job's whole thread. Defaults to false."
                },
                "last": {
                    "type": ["integer", "null"],
                    "minimum": 1,
                    "description": "Return only the newest N entries of any kind, each in full, still oldest first. Defaults to all."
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

/// The patch keys that change the stored description without replacing it (DEV-1553).
fn insert_description_edits(patch_properties: &mut JsonMap<String, Value>) {
    patch_properties.insert(
        "description_append".into(),
        json!({
            "type": ["string", "null"],
            "description": "Adds the text to the end of the stored description after a blank line; not together with description."
        }),
    );
    for (key, action) in [("description_check", "Ticks"), ("description_uncheck", "Clears")] {
        patch_properties.insert(
            key.into(),
            json!({
                "type": ["array", "null"],
                "items": {"type": ["string", "integer"]},
                "description": format!("{action} checkboxes of the stored description, each named by its number from 1 or by part of its text that matches only one. If any can't be told, nothing changes and the error lists the boxes. Not together with description.")
            }),
        );
    }
}

pub(super) fn make_task_update_tool(enum_hints: Option<&EnumHints>) -> Value {
    let description = "Patch an existing task. Provide fields inside patch. Tri-state semantics: omitted properties stay unchanged, null clears (where clearing is allowed), and a value sets. status/priority/type are validated against the task's project configuration; their null means no-op. reporter/assignee accept '@me' and clear with null or empty string. tags/acceptance_criteria replace the list (null or [] clears). relationships and custom_fields replace the whole value (null or empty clears).".to_string();

    let mut patch_properties = JsonMap::new();
    patch_properties.insert("title".into(), json!({"type": ["string", "null"], "description": "null is treated as omitted."}));
    patch_properties.insert("description".into(), json!({"type": ["string", "null"], "description": "null or empty string clears."}));
    insert_description_edits(&mut patch_properties);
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
    patch_properties.insert("reporter".into(), json!({"type": ["string", "null"], "description": format!("{PERSON_VALUES} null or empty string clears.")}));
    patch_properties.insert("assignee".into(), json!({"type": ["string", "null"], "description": format!("{PERSON_VALUES} null or empty string clears.")}));
    patch_properties.insert("due_date".into(), json!({"type": ["string", "null"], "description": format!("{DUE_DATE_VALUES} null or empty string clears.")}));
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
            "description": format!("Replaces the list; null or [] clears. {TAG_VALUES}")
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

pub(super) fn make_task_delete_tool(enum_hints: Option<&EnumHints>) -> Value {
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

pub(super) fn make_task_restore_tool(enum_hints: Option<&EnumHints>) -> Value {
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

pub(super) fn make_task_archive_tool(enum_hints: Option<&EnumHints>, archive: bool) -> Value {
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

pub(super) fn make_task_move_tool(enum_hints: Option<&EnumHints>) -> Value {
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
                "reporter": {"type": ["string", "null"], "description": PERSON_VALUES},
                "assignee": {"type": ["string", "null"], "description": PERSON_VALUES},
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

pub(super) fn make_task_list_tool(enum_hints: Option<&EnumHints>) -> Value {
    let description = "List tasks using optional filters. deletion selects the deletion view: active (default) excludes soft-deleted tasks, deleted returns only soft-deleted tasks, all returns both. archived (no|yes|all) includes tasks archived with task_archive; the default leaves them out. status/priority/type accept a single string, comma-separated string, or array and are validated via project config (invalid values error). assignee accepts '@me'. tags can be provided as tag (single) or tags (multi). query takes the web search-box syntax (filters plus search text, as in `lotar list`; a leading minus excludes a filter, e.g. -status:done). search requires every word to match (any order) across id, title, subtitle, description, acceptance criteria, tags, references and comments; \"quoted phrases\" match together, -word excludes, title:/desc:/comment: (also id, subtitle, criteria, tag, ref) limit a term to one field, /regex/ is a case-insensitive regular expression, and small typos are tolerated in words that no searched task contains. custom_fields filters require string or array-of-string values. sprints filters by numeric sprint ids. due (today|soon|later|overdue; overdue excludes terminal tasks under the task's project issue.done_states policy), due_within (N days from today), recent (Nd or Nw, modified within), needs (CSV of effort,due), has (CSV of attachment,image,link,tag,question,sprint,waiting,bug,open,on_hold) and effort_min/effort_max (inclusive effort bounds) are smart filters; has waiting matches a task whose status its own project lists in issue.waiting_states, has bug one whose type its own project lists in issue.bug_types, has open one whose status its own project does not count as done (issue.done_states), has on_hold one whose status it lists in issue.waiting_states or issue.blocked_states. assignee also accepts 'none', 'unassigned' or '__none__' for unassigned tasks. sort_by orders globally (builtins: priority, status, effort, due-date, created, modified, assignee, type, project, id, relevance (best search match first); or custom:<name> / field:<name>); order is asc|desc. Default: modified desc with natural task ID ascending tiebreak (A-2 before A-10). Invalid explicit filter/sort values error instead of being dropped.\n\nPAGINATION: Results are paginated over that deterministic global order. Default page size is 50 (max 200). The response includes `total`, `count`, `cursor`, `limit`, `hasMore`, and `nextCursor`. When `hasMore` is true, call the tool again with `cursor: <nextCursor>` (or `offset`) to fetch the next page. The `message` field summarizes what is shown vs. total. Do NOT assume the first response contains every matching task — always check `hasMore`/`total` before reasoning about completeness.".to_string();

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
            "description": "Filter by releases: 'none', a release id ('3' or '#3'), an exact version, a label, or a version range ('0.15', '>=0.15 <0.16'). Any of several values matches."
        }),
    );
    properties.insert(
        "parent".into(),
        json!({
            "type": ["array", "string", "null"],
            "items": {"type": "string"},
            "description": "Keep the children of any of these tasks: tasks whose parent is one of them, or that one lists in its children. <repo>:<ID> names a ticket in a registered repo. IDs in any letter case; one that names no task finds nothing. In query, -parent:<ID> leaves them out. Accepts one ID, a CSV string or an array."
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
            "items": {"type": "string", "enum": ["attachment", "image", "link", "tag", "question", "sprint", "waiting", "bug", "open", "on_hold"]},
            "description": "Smart filter: keep only tasks with an attachment, an image attachment, a link, at least one tag, an unanswered question comment, membership in any sprint, a status the task's own project lists in issue.waiting_states, a type it lists in issue.bug_types, a status it does not count as done (open), or a status it lists in issue.waiting_states or issue.blocked_states (on_hold) (attachment, image, link, tag, question, sprint, waiting, bug, open, on_hold; all listed kinds must be present). Accepts CSV string or array. Blank explicit values are errors."
        }),
    );
    properties.insert(
        "agent".into(),
        json!({
            "type": ["string", "array", "null"],
            "items": {"type": "string", "enum": lotar_agent::AgentJobState::NAMES},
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

pub(super) fn make_task_bulk_update_tool(enum_hints: Option<&EnumHints>) -> Value {
    let mut patch_properties = JsonMap::new();
    patch_properties.insert("title".into(), json!({"type": ["string", "null"]}));
    patch_properties.insert("description".into(), json!({"type": ["string", "null"], "description": "null or empty string clears."}));
    insert_description_edits(&mut patch_properties);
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
    patch_properties.insert("reporter".into(), json!({"type": ["string", "null"], "description": format!("{PERSON_VALUES} null or empty string clears.")}));
    patch_properties.insert("assignee".into(), json!({"type": ["string", "null"], "description": format!("{PERSON_VALUES} null or empty string clears.")}));
    patch_properties.insert("due_date".into(), json!({"type": ["string", "null"], "description": format!("{DUE_DATE_VALUES} null or empty string clears.")}));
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
            "description": format!("Replaces the list; null or [] clears. {TAG_VALUES}")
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
