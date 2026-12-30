//! Field values shared by both sync directions, plus custom field and task
//! update helpers.

use super::*;

#[derive(Clone, Debug)]
pub(super) enum FieldValue {
    String(String),
    List(Vec<String>),
}

impl FieldValue {
    pub(super) fn is_empty(&self) -> bool {
        match self {
            FieldValue::String(value) => value.trim().is_empty(),
            FieldValue::List(values) => values.iter().all(|v| v.trim().is_empty()),
        }
    }

    pub(super) fn to_string_value(&self) -> Option<String> {
        match self {
            FieldValue::String(value) => {
                let trimmed = value.trim();
                if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
            }
            FieldValue::List(values) => values.iter().find(|v| !v.trim().is_empty()).map(|v| v.trim().to_string()),
        }
    }

    /// Text of several lines, without the blank lines and spaces around it. The
    /// first line keeps its indent, which can make it a code block (DEV-2364).
    pub(super) fn to_multiline_value(&self) -> Option<String> {
        let FieldValue::String(value) = self else {
            return self.to_string_value();
        };
        let text = value.trim_end();
        let blank = &text[..text.len() - text.trim_start().len()];
        let first_line = blank.rfind('\n').map_or(0, |end| end + 1);
        (!text.is_empty()).then(|| text[first_line..].to_string())
    }

    pub(super) fn to_list_value(&self) -> Vec<String> {
        match self {
            FieldValue::String(value) => {
                let trimmed = value.trim();
                if trimmed.is_empty() { Vec::new() } else { vec![trimmed.to_string()] }
            }
            FieldValue::List(values) => values.iter().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).collect(),
        }
    }
}

pub(super) fn normalize_field_values(value: &FieldValue) -> Vec<String> {
    let mut values = value.to_list_value().into_iter().map(|item| item.trim().to_ascii_lowercase()).filter(|item| !item.is_empty()).collect::<Vec<_>>();
    values.sort();
    values.dedup();
    values
}

pub(super) fn field_values_match(a: &FieldValue, b: &FieldValue) -> bool {
    normalize_field_values(a) == normalize_field_values(b)
}

/// Free text keeps its case. Line endings and blank space around the text
/// don't count, nor do line breaks in a title, which a pull puts on one line.
/// The indent of a description's first line does.
pub(super) fn text_values_match(field: &str, a: &FieldValue, b: &FieldValue) -> bool {
    let field = field.to_ascii_lowercase();
    let normalize = |value: &FieldValue| {
        let is_description = matches!(field.as_str(), "body" | "description");
        let text = if is_description { value.to_multiline_value() } else { value.to_string_value() };
        let text = text.unwrap_or_default().replace("\r\n", "\n");
        if matches!(field.as_str(), "title" | "summary") { crate::storage::task::single_line_title(text) } else { text }
    };
    normalize(a) == normalize(b)
}

/// Whether two lists hold the same items. Their order doesn't count, as a push
/// doesn't send a list for its order alone.
pub(super) fn same_items<T: PartialEq>(a: &[T], b: &[T]) -> bool {
    a.iter().all(|item| b.contains(item)) && b.iter().all(|item| a.contains(item))
}

/// Whether a pulled list holds the items the task has; a single value counts
/// as a list of one.
pub(super) fn same_custom_items(held: &CustomFieldValue, pulled: &CustomFieldValue) -> bool {
    let serde_yaml_ng::Value::Sequence(pulled) = pulled else {
        return false;
    };
    match held {
        serde_yaml_ng::Value::Sequence(held) => same_items(held, pulled),
        single => same_items(std::slice::from_ref(single), pulled),
    }
}

/// Whether two values are the same number, however it is written.
pub(super) fn same_number(a: &FieldValue, b: &FieldValue) -> bool {
    let number = |value: &FieldValue| value.to_string_value().and_then(|text| text.parse::<f64>().ok());
    number(a).is_some_and(|a| number(b) == Some(a))
}

/// Version names compare without a leading `v`, which a pull drops.
pub(super) fn version_values_match(a: &FieldValue, b: &FieldValue) -> bool {
    let unprefixed = |value: &FieldValue| FieldValue::List(value.to_list_value().iter().map(|name| without_version_prefix(name).to_string()).collect());
    field_values_match(&unprefixed(a), &unprefixed(b))
}

pub(super) fn without_version_prefix(value: &str) -> &str {
    let trimmed = value.trim();
    match trimmed.strip_prefix(['v', 'V']) {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => rest,
        _ => trimmed,
    }
}

#[derive(Default)]
pub(super) struct LocalFieldValues {
    pub(super) title: Option<String>,
    pub(super) description: Option<String>,
    pub(super) status: Option<TaskStatus>,
    pub(super) task_type: Option<TaskType>,
    pub(super) priority: Option<Priority>,
    pub(super) assignee: Option<String>,
    pub(super) reporter: Option<String>,
    pub(super) tags: Option<Vec<String>>,
    pub(super) custom_fields: Option<CustomFields>,
}

pub(super) fn dedupe_list(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for value in values {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(trimmed.to_string());
        }
    }
    out
}

pub(super) fn custom_field_value_is_null(value: &CustomFieldValue) -> bool {
    matches!(value, serde_yaml_ng::Value::Null)
}

pub(super) fn task_update_is_empty(update: &TaskUpdate) -> bool {
    update.title.is_none()
        && update.status.is_none()
        && update.priority.is_none()
        && update.task_type.is_none()
        && update.reporter.is_none()
        && update.assignee.is_none()
        && update.due_date.is_none()
        && update.effort.is_none()
        && update.description.is_none()
        && update.tags.is_none()
        && update.relationships.is_none()
        && update.custom_fields.is_none()
        && update.sprints.is_none()
}

/// The fields the update changes. An empty assignee for a task that has none is
/// no change: it only keeps the task unassigned.
pub(super) fn task_update_field_names(update: &TaskUpdate, existing: Option<&TaskDTO>) -> Vec<String> {
    let mut fields = Vec::new();
    if update.title.is_some() {
        fields.push("title".to_string());
    }
    if update.description.is_some() {
        fields.push("description".to_string());
    }
    if update.status.is_some() {
        fields.push("status".to_string());
    }
    if update.task_type.is_some() {
        fields.push("type".to_string());
    }
    if update.priority.is_some() {
        fields.push("priority".to_string());
    }
    let was_assigned = existing.is_some_and(|task| task.assignee.is_some());
    if update.assignee.as_deref().is_some_and(|assignee| was_assigned || !assignee.is_empty()) {
        fields.push("assignee".to_string());
    }
    if update.reporter.is_some() {
        fields.push("reporter".to_string());
    }
    if update.due_date.is_some() {
        fields.push("due_date".to_string());
    }
    if update.effort.is_some() {
        fields.push("effort".to_string());
    }
    if update.tags.is_some() {
        fields.push("tags".to_string());
    }
    if update.relationships.is_some() {
        fields.push("relationships".to_string());
    }
    if update.custom_fields.is_some() {
        fields.push("custom_fields".to_string());
    }
    if update.sprints.is_some() {
        fields.push("sprints".to_string());
    }
    fields
}

pub(super) fn custom_field_value_to_field_value(value: &CustomFieldValue) -> Option<FieldValue> {
    match value {
        serde_yaml_ng::Value::Null => None,
        serde_yaml_ng::Value::String(s) => Some(FieldValue::String(s.clone())),
        serde_yaml_ng::Value::Number(n) => Some(FieldValue::String(n.to_string())),
        serde_yaml_ng::Value::Bool(b) => Some(FieldValue::String(b.to_string())),
        serde_yaml_ng::Value::Sequence(items) => {
            let list = items.iter().filter_map(|item| item.as_str().map(|s| s.to_string())).collect::<Vec<_>>();
            Some(FieldValue::List(list))
        }
        _ => None,
    }
}

pub(super) fn custom_value_from_field(value: FieldValue) -> CustomFieldValue {
    match value {
        FieldValue::String(text) => crate::types::custom_value_string(text),
        FieldValue::List(values) => custom_value_list(values),
    }
}

pub(super) fn custom_value_list(values: Vec<String>) -> CustomFieldValue {
    serde_yaml_ng::Value::Sequence(values.into_iter().map(serde_yaml_ng::Value::String).collect())
}

pub(super) fn custom_value_null() -> CustomFieldValue {
    serde_yaml_ng::Value::Null
}
