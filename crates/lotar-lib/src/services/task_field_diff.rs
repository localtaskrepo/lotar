//! The field changes between two versions of a task, for `lotar changelog`
//! and `lotar task diff --fields` (DEV-1657).

use crate::storage::task::Task;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// One field whose value differs.
#[derive(Clone, Debug)]
pub struct FieldChange {
    pub field: &'static str,
    pub old: Value,
    pub new: Value,
}

impl FieldChange {
    /// A removed task file, or a soft-deleted task.
    pub fn deleted() -> Self {
        Self { field: "deleted", old: Value::Null, new: Value::Bool(true) }
    }

    /// A move, on the new ID; `id` is the one it had before.
    pub fn moved_from(id: &str) -> Self {
        Self { field: "moved_from", old: Value::Null, new: Value::from(id) }
    }
}

/// Whether the file moved into or out of the archive.
pub fn archive_change(was_archived: bool, is_archived: bool) -> Option<FieldChange> {
    let field = match (was_archived, is_archived) {
        (false, true) => "archived",
        (true, false) => "unarchived",
        _ => return None,
    };
    Some(FieldChange { field, old: Value::Null, new: Value::Bool(true) })
}

/// The new ID on the redirect a move leaves behind, when it is new or another
/// one than before.
pub fn moved_to_change(prev: Option<&Task>, cur: &Task) -> Option<FieldChange> {
    let old = prev.and_then(|prev| prev.moved_to.as_deref());
    let new = cur.moved_to.as_deref()?;
    (old != Some(new)).then(|| FieldChange { field: "moved_to", old: json!(old), new: Value::from(new) })
}

/// The newest earlier ID that `prev` didn't have yet.
pub fn moved_from_change(prev: &Task, cur: &Task) -> Option<FieldChange> {
    cur.moved_from.iter().rev().find(|id| !prev.moved_from.contains(id)).map(|id| FieldChange::moved_from(id))
}

/// The changed fields from `prev` to `cur`, in the order both commands list
/// them. A soft deletion or its undoing comes first (DEV-1666).
pub fn field_changes(prev: &Task, cur: &Task) -> Vec<FieldChange> {
    // Every field is named, so a new one doesn't compile until someone decides
    // here whether it is compared (DEV-1916).
    let Task {
        title: _,
        status: _,
        priority: _,
        task_type: _,
        assignee: _,
        reporter: _,
        due_date: _,
        effort: _,
        tags: _,
        subtitle: _,
        description: _,
        acceptance_criteria: _,
        relationships: _,
        custom_fields: _,
        sprints: _,
        releases: _,
        extra_fields: _,
        deleted_at: _,
        // Listed by `attached_changes`.
        comments: _,
        references: _,
        // Listed by `moved_to_change`, `moved_from_change` and `archive_change`.
        moved_to: _,
        moved_from: _,
        archived: _,
        // Left out: lotar's own bookkeeping, not a change to the ticket.
        created: _,
        modified: _,
        history: _,
        fix_provider: _,
    } = cur;
    let deletion = match (&prev.deleted_at, &cur.deleted_at) {
        (None, Some(_)) => Some(FieldChange::deleted()),
        (Some(_), None) => Some(FieldChange { field: "restored", old: Value::Null, new: Value::Bool(true) }),
        _ => None,
    };
    let fields = changes([
        ("title", json!(prev.title), json!(cur.title)),
        ("status", json!(prev.status.to_string()), json!(cur.status.to_string())),
        ("priority", json!(prev.priority.to_string()), json!(cur.priority.to_string())),
        ("task_type", json!(prev.task_type.to_string()), json!(cur.task_type.to_string())),
        ("assignee", json!(prev.assignee), json!(cur.assignee)),
        ("reporter", json!(prev.reporter), json!(cur.reporter)),
        ("due_date", json!(prev.due_date), json!(cur.due_date)),
        ("effort", json!(prev.effort), json!(cur.effort)),
        ("tags", json!(prev.tags), json!(cur.tags)),
        ("subtitle", json!(prev.subtitle), json!(cur.subtitle)),
        ("description", json!(prev.description), json!(cur.description)),
        ("acceptance_criteria", json!(prev.acceptance_criteria), json!(cur.acceptance_criteria)),
        ("relationships", json!(prev.relationships), json!(cur.relationships)),
        ("custom_fields", yaml_map(&prev.custom_fields), yaml_map(&cur.custom_fields)),
        ("sprints", json!(prev.sprints), json!(cur.sprints)),
        ("releases", json!(prev.releases), json!(cur.releases)),
        ("extra_fields", yaml_map(&prev.extra_fields), yaml_map(&cur.extra_fields)),
    ]);
    deletion.into_iter().chain(fields).collect()
}

/// The changed comments and references, which only the changelog lists.
pub fn attached_changes(prev: &Task, cur: &Task) -> Vec<FieldChange> {
    changes([("comments", json!(prev.comments), json!(cur.comments)), ("references", json!(prev.references), json!(cur.references))])
}

/// The map as JSON. A value JSON can't hold, such as a map with a list as a
/// key, becomes its YAML text.
fn yaml_map(map: &BTreeMap<String, serde_yaml_ng::Value>) -> Value {
    let value = |value| serde_json::to_value(value).unwrap_or_else(|_| Value::String(serde_yaml_ng::to_string(value).unwrap_or_default()));
    map.iter().map(|(key, item)| (key.clone(), value(item))).collect()
}

fn changes<const N: usize>(fields: [(&'static str, Value, Value); N]) -> Vec<FieldChange> {
    fields.into_iter().filter(|(_, old, new)| old != new).map(|(field, old, new)| FieldChange { field, old, new }).collect()
}
