//! The field changes between two versions of a task, for `lotar changelog`
//! and `lotar task diff --fields` (DEV-1657).

use crate::storage::task::Task;
use serde_json::{Value, json};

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
        Self { field: "deleted", old: Value::Bool(true), new: Value::Null }
    }
}

/// The changed fields from `prev` to `cur`, in the order both commands list
/// them. A soft deletion or its undoing comes first (DEV-1666).
pub fn field_changes(prev: &Task, cur: &Task) -> Vec<FieldChange> {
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
        ("description", json!(prev.description), json!(cur.description)),
        ("relationships", json!(prev.relationships), json!(cur.relationships)),
        ("custom_fields", json!(prev.custom_fields), json!(cur.custom_fields)),
        ("sprints", json!(prev.sprints), json!(cur.sprints)),
        ("releases", json!(prev.releases), json!(cur.releases)),
    ]);
    deletion.into_iter().chain(fields).collect()
}

/// The changed comments and references, which only the changelog lists.
pub fn attached_changes(prev: &Task, cur: &Task) -> Vec<FieldChange> {
    changes([("comments", json!(prev.comments), json!(cur.comments)), ("references", json!(prev.references), json!(cur.references))])
}

fn changes<const N: usize>(fields: [(&'static str, Value, Value); N]) -> Vec<FieldChange> {
    fields.into_iter().filter(|(_, old, new)| old != new).map(|(field, old, new)| FieldChange { field, old, new }).collect()
}
