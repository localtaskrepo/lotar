//! What the history records of custom fields: one change per field that
//! differs, named `field:<name>`, with that field's values only (DEV-2007).

use crate::types::{CustomFieldValue, CustomFields, TaskChange};
use std::collections::BTreeSet;

/// The changes from `before` to `after`, by field name. A field that is only
/// in `after` has no old value, one only in `before` no new value.
pub(crate) fn changes(before: &CustomFields, after: &CustomFields) -> Vec<TaskChange> {
    let names: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    names
        .into_iter()
        .filter_map(|name| {
            let (old, new) = (before.get(name), after.get(name));
            if old == new {
                return None;
            }
            let (mut old_text, mut new_text) = (old.map(text), new.map(text));
            // The text "3" became the number 3: quotes tell them apart.
            if old_text == new_text {
                (old_text, new_text) = (old.map(json), new.map(json));
            }
            Some(TaskChange { field: format!("field:{name}"), old: old_text, new: new_text })
        })
        .collect()
}

/// A text as it is, any other value as JSON.
fn text(value: &CustomFieldValue) -> String {
    value.as_str().map_or_else(|| json(value), str::to_string)
}

/// A value JSON can't hold, such as a map with a list as a key, is YAML.
fn json(value: &CustomFieldValue) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| serde_yaml_ng::to_string(value).unwrap_or_default().trim_end().to_string())
}
