//! The one reader of task create and update bodies, for REST and MCP alike
//! (DEV-1185). Rules every surface shares:
//!
//! - A key the payload does not know is an error, naming the key.
//! - A non-null `type` wins over its alias `task_type`; `type: null` lets the
//!   alias apply. `due_date` wins over its alias `due`. In `custom_fields` a
//!   key wins over the same key in the legacy `fields`.
//! - A value of the wrong JSON type is an error, never silently dropped.
//!
//! Enum values stay raw strings: the service validates them against the
//! task's project and names the allowed values when one does not fit.

use serde_json::Value;

use super::{TaskCreate, TaskUpdate};
use crate::types::{CustomFields, TaskRelationships, custom_value_from_json, custom_value_string};

/// Keys [`TaskCreate::from_json`] reads.
pub const TASK_CREATE_KEYS: &[&str] = &[
    "title",
    "project",
    "status",
    "priority",
    "type",
    "task_type",
    "reporter",
    "assignee",
    "due_date",
    "due",
    "effort",
    "description",
    "tags",
    "acceptance_criteria",
    "relationships",
    "custom_fields",
    "fields",
    "sprints",
    "releases",
];

/// Keys [`TaskUpdate::from_json`] reads.
pub const TASK_UPDATE_KEYS: &[&str] = &[
    "title",
    "status",
    "priority",
    "type",
    "task_type",
    "reporter",
    "assignee",
    "due_date",
    "due",
    "effort",
    "description",
    "tags",
    "acceptance_criteria",
    "relationships",
    "custom_fields",
    "fields",
    "sprints",
    "releases",
];

impl TaskCreate {
    /// Read a creation body. `extra_keys` are keys the caller reads itself
    /// (such as `finding`); any other unknown key is an error.
    pub fn from_json(body: &Value, extra_keys: &[&str]) -> Result<Self, String> {
        reject_unknown_keys(body, TASK_CREATE_KEYS, extra_keys)?;
        let title = body
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .ok_or_else(|| "Missing required field: title".to_string())?
            .to_string();
        let custom_fields = custom_fields(body)?.filter(|fields| !fields.is_empty());
        Ok(TaskCreate {
            title,
            project: string(body, "project")?,
            status: string(body, "status")?,
            priority: string(body, "priority")?,
            task_type: task_type(body)?,
            reporter: string(body, "reporter")?,
            assignee: string(body, "assignee")?,
            due_date: string(body, "due_date")?.or(string(body, "due")?),
            effort: string(body, "effort")?,
            description: string(body, "description")?,
            tags: string_list(body, "tags")?.unwrap_or_default(),
            acceptance_criteria: string_list(body, "acceptance_criteria")?.unwrap_or_default(),
            relationships: relationships(body)?.filter(|rel| !rel.is_empty()),
            custom_fields,
            sprints: id_list(body, "sprints")?.unwrap_or_default(),
            releases: id_list(body, "releases")?.unwrap_or_default(),
        })
    }
}

impl TaskUpdate {
    /// Read a patch. Omitted keys stay unchanged, `null` clears where clearing
    /// is allowed (`title`, `status`, `priority` and the type treat it as
    /// omitted). `extra_keys` are keys the caller reads itself (such as `id`
    /// and `expected_modified`); any other unknown key is an error.
    pub fn from_json(body: &Value, extra_keys: &[&str]) -> Result<Self, String> {
        reject_unknown_keys(body, TASK_UPDATE_KEYS, extra_keys)?;
        let custom_fields = match body.get("custom_fields") {
            Some(Value::Null) => Some(CustomFields::new()),
            Some(_) => custom_fields(body)?,
            None => legacy_fields(body)?,
        };
        Ok(TaskUpdate {
            title: string(body, "title")?,
            status: string(body, "status")?,
            priority: string(body, "priority")?,
            task_type: task_type(body)?,
            reporter: clearable(body, &["reporter"])?,
            assignee: clearable(body, &["assignee"])?,
            due_date: clearable(body, &["due_date", "due"])?,
            effort: clearable(body, &["effort"])?,
            description: clearable(body, &["description"])?,
            tags: string_list(body, "tags")?,
            acceptance_criteria: string_list(body, "acceptance_criteria")?,
            relationships: relationships(body)?,
            custom_fields,
            sprints: id_list(body, "sprints")?,
            releases: id_list(body, "releases")?,
        })
    }
}

/// Refuse a body that is no object or names a field outside `known` and `extra`.
pub fn reject_unknown_keys(body: &Value, known: &[&str], extra: &[&str]) -> Result<(), String> {
    let Some(map) = body.as_object() else {
        return Err("Expected a JSON object".to_string());
    };
    match map.keys().find(|key| !known.contains(&key.as_str()) && !extra.contains(&key.as_str())) {
        Some(unknown) => {
            let fields = known.iter().chain(extra).copied().collect::<Vec<_>>().join(", ");
            Err(format!("Unknown field '{unknown}'. Fields: {fields}"))
        }
        None => Ok(()),
    }
}

/// A string; `null` or absent is `None`.
fn string(body: &Value, key: &str) -> Result<Option<String>, String> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("Invalid {key} payload")),
    }
}

/// A non-null `type` wins over `task_type`.
fn task_type(body: &Value) -> Result<Option<String>, String> {
    let canonical = string(body, "type")?;
    let alias = string(body, "task_type")?;
    Ok(canonical.or(alias))
}

/// The first of `keys` present: `null` clears (empty string), a string sets.
fn clearable(body: &Value, keys: &[&str]) -> Result<Option<String>, String> {
    for key in keys {
        match body.get(*key) {
            None => continue,
            Some(Value::Null) => return Ok(Some(String::new())),
            Some(Value::String(s)) => return Ok(Some(s.clone())),
            Some(_) => return Err(format!("Invalid {key} payload")),
        }
    }
    Ok(None)
}

/// A list of strings; `null` clears.
fn string_list(body: &Value, key: &str) -> Result<Option<Vec<String>>, String> {
    match body.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(Vec::new())),
        Some(Value::Array(items)) => {
            items.iter().map(|item| item.as_str().map(str::to_string).ok_or_else(|| format!("Invalid {key} payload"))).collect::<Result<_, _>>().map(Some)
        }
        Some(_) => Err(format!("Invalid {key} payload")),
    }
}

/// A list of positive numeric ids (`sprints`, `releases`); `null` clears.
fn id_list(body: &Value, key: &str) -> Result<Option<Vec<u32>>, String> {
    let invalid = || format!("{key} must be an array of positive integers");
    match body.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(Vec::new())),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| item.as_u64().and_then(|id| u32::try_from(id).ok()).filter(|id| *id > 0).ok_or_else(invalid))
            .collect::<Result<_, _>>()
            .map(Some),
        Some(_) => Err(invalid()),
    }
}

/// `null` clears.
fn relationships(body: &Value) -> Result<Option<TaskRelationships>, String> {
    match body.get("relationships") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(TaskRelationships::default())),
        Some(value) => serde_json::from_value::<TaskRelationships>(value.clone()).map(Some).map_err(|e| format!("Invalid relationships payload: {e}")),
    }
}

/// `custom_fields` over the legacy `fields`, key by key.
fn custom_fields(body: &Value) -> Result<Option<CustomFields>, String> {
    let merged = legacy_fields(body)?;
    match body.get("custom_fields") {
        None | Some(Value::Null) => Ok(merged),
        Some(Value::Object(obj)) => {
            let mut map = merged.unwrap_or_default();
            for (key, value) in obj {
                map.insert(key.clone(), custom_value_from_json(value));
            }
            Ok(Some(map))
        }
        Some(_) => Err("custom_fields must be an object or null".into()),
    }
}

/// The legacy `fields`: an object, or an array of `key=value` strings.
fn legacy_fields(body: &Value) -> Result<Option<CustomFields>, String> {
    let entries: Vec<(String, String)> = match body.get("fields") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_string))).collect(),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let entry = item.as_str().ok_or_else(|| "fields entries must be key=value strings".to_string())?;
                let (k, v) = entry.split_once('=').ok_or_else(|| format!("Invalid key=value entry: {entry}"))?;
                out.push((k.trim().to_string(), v.trim().to_string()));
            }
            out
        }
        Some(_) => return Err("fields must be an object or an array of key=value strings".to_string()),
    };
    Ok(Some(entries.into_iter().map(|(k, v)| (k, custom_value_string(v))).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn type_wins_over_task_type_and_null_lets_the_alias_apply() {
        let create = TaskCreate::from_json(&json!({"title": "t", "type": "Bug", "task_type": "Feature"}), &[]).unwrap();
        assert_eq!(create.task_type.as_deref(), Some("Bug"));
        let update = TaskUpdate::from_json(&json!({"type": null, "task_type": "Feature"}), &[]).unwrap();
        assert_eq!(update.task_type.as_deref(), Some("Feature"));
    }

    #[test]
    fn unknown_keys_are_errors_unless_the_caller_reads_them() {
        let error = TaskUpdate::from_json(&json!({"tittle": "x"}), &[]).unwrap_err();
        assert!(error.starts_with("Unknown field 'tittle'"), "{error}");
        assert!(TaskUpdate::from_json(&json!({"id": "A-1", "title": "x"}), &["id"]).is_ok());
        assert!(TaskCreate::from_json(&json!({"title": "x", "finding": "k"}), &[]).is_err());
        assert!(TaskCreate::from_json(&json!({"title": "x", "finding": "k"}), &["finding"]).is_ok());
    }

    #[test]
    fn update_clears_with_null_and_reads_the_aliases() {
        let update = TaskUpdate::from_json(&json!({"assignee": null, "due": "2030-01-02", "fields": ["team=core"], "custom_fields": null}), &[]).unwrap();
        assert_eq!(update.assignee.as_deref(), Some(""));
        assert_eq!(update.due_date.as_deref(), Some("2030-01-02"));
        assert_eq!(update.custom_fields, Some(CustomFields::new()), "custom_fields: null clears, over fields");
        let update = TaskUpdate::from_json(&json!({"fields": {"team": "core"}}), &[]).unwrap();
        assert_eq!(update.custom_fields.unwrap().len(), 1);
    }

    #[test]
    fn wrong_value_types_are_errors() {
        assert!(TaskUpdate::from_json(&json!({"tags": ["a", 5]}), &[]).is_err());
        assert!(TaskUpdate::from_json(&json!({"sprints": [0]}), &[]).is_err());
        assert!(TaskCreate::from_json(&json!({"title": "x", "type": 3}), &[]).is_err());
        assert!(TaskCreate::from_json(&json!({"title": "  "}), &[]).is_err());
        assert!(TaskUpdate::from_json(&json!([]), &[]).is_err());
    }
}
