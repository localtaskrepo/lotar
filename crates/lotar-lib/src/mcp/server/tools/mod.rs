//! MCP tool definitions: one JSON schema per tool, grouped per domain like `handlers/`.

use serde_json::{Map as JsonMap, Value, json};

use super::hints::{EnumHints, attach_field_hints, insert_custom_field_types, insert_field_hint};

mod agent;
mod comments;
mod config;
mod projects;
mod references;
mod relationships;
mod releases;
mod sprints;
mod sync;
mod tasks;
mod whoami;

use agent::*;
use comments::*;
use config::*;
use projects::*;
use references::*;
use relationships::*;
use releases::*;
use sprints::*;
use sync::*;
use tasks::*;
use whoami::*;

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

/// Tools that write task files or put tasks into a sprint or release; they accept `force_archived` (DEV-4).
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
    "sprint_add",
    "release_add",
    "release_move",
    "release_remove",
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
        make_relationship_graph_tool(),
        make_relationship_check_tool(),
        make_relationship_mutate_tool(),
        make_relationship_repair_tool(),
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
        make_sprint_reorder_tool(),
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
        make_release_mark_tool(
            "release_release",
            "Mark a release as released, at `at` (RFC 3339 or YYYY-MM-DD; defaults to now). Without `at`, a release already out keeps its date.",
        ),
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

fn multi_value_string_schema() -> Value {
    json!({
        "oneOf": [
            {"type": "string"},
            {"type": "array", "items": {"type": "string"}},
            {"type": "null"}
        ]
    })
}
