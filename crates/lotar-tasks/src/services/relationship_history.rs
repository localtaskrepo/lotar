use crate::types::{TaskChange, TaskRelationships};
use std::collections::BTreeMap;

pub(crate) fn change(before: &TaskRelationships, after: &TaskRelationships) -> Option<TaskChange> {
    let old = display("removed", &difference(before, after));
    let new = display("added", &difference(after, before));
    (old.is_some() || new.is_some()).then_some(TaskChange { field: "relationships".into(), old, new })
}

fn display(label: &str, relationships: &TaskRelationships) -> Option<String> {
    if relationships.is_empty() {
        return None;
    }
    match serde_json::to_string(relationships) {
        Ok(json) => Some(format!("{label}: {json}")),
        // User-owned relationship extensions can have non-string YAML keys.
        Err(_) => serde_yaml_ng::to_string(relationships).ok().map(|yaml| format!("{label}:\n{}", yaml.trim_end())),
    }
}

fn difference(left: &TaskRelationships, right: &TaskRelationships) -> TaskRelationships {
    TaskRelationships {
        depends_on: list_difference(&left.depends_on, &right.depends_on),
        blocks: list_difference(&left.blocks, &right.blocks),
        related: list_difference(&left.related, &right.related),
        parent: left.parent.as_ref().filter(|value| Some(*value) != right.parent.as_ref()).cloned(),
        children: list_difference(&left.children, &right.children),
        fixes: list_difference(&left.fixes, &right.fixes),
        duplicate_of: left.duplicate_of.as_ref().filter(|value| Some(*value) != right.duplicate_of.as_ref()).cloned(),
        extra: left.extra.iter().filter(|(key, value)| right.extra.get(*key) != Some(*value)).map(|(key, value)| (key.clone(), value.clone())).collect(),
    }
}

fn list_difference(left: &[String], right: &[String]) -> Vec<String> {
    if left == right {
        return Vec::new();
    }
    // Repair can remove one occurrence of an otherwise retained ID.
    let mut remaining = BTreeMap::new();
    for id in right {
        *remaining.entry(id).or_insert(0) += 1;
    }
    left.iter()
        .filter(|id| match remaining.get_mut(id) {
            Some(count) if *count > 0 => {
                *count -= 1;
                false
            }
            _ => true,
        })
        .cloned()
        .collect()
}

/// Convert a legacy snapshot pair when there is an addition or removal to
/// record. Keep unrecognized payloads and changes that only recorded order.
pub(crate) fn compact_legacy_change(entry: &TaskChange) -> Option<TaskChange> {
    if entry.field != "relationships" {
        return None;
    }
    let before = serde_json::from_str(entry.old.as_deref()?).ok()?;
    let after = serde_json::from_str(entry.new.as_deref()?).ok()?;
    change(&before, &after)
}
