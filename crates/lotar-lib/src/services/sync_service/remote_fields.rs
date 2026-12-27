//! Reading field values out of Jira and GitHub issue JSON.

use super::*;

pub(super) fn read_remote_value(provider: SyncProvider, issue: &JsonValue, field: &str) -> Option<FieldValue> {
    match provider {
        SyncProvider::Jira => read_jira_field(issue, field),
        SyncProvider::Github => read_github_field(issue, field),
    }
}

pub(super) fn jira_pull_field_names(remote: &SyncRemoteConfig) -> Vec<String> {
    let mut fields = vec![
        "summary".to_string(),
        "description".to_string(),
        "status".to_string(),
        "issuetype".to_string(),
        "priority".to_string(),
        "assignee".to_string(),
        "reporter".to_string(),
        "labels".to_string(),
    ];
    for (local_key, mapping) in &remote.mapping {
        let detail = normalize_mapping_detail(local_key, mapping);
        let remote_field = detail.field.clone().unwrap_or_else(|| local_key.to_string());
        fields.push(remote_field);
    }
    fields.sort();
    fields.dedup();
    fields
}

pub(super) fn jira_payload_field_value(field: &str, value: &JsonValue) -> Option<FieldValue> {
    let field_lower = field.to_ascii_lowercase();
    match field_lower.as_str() {
        "summary" => value.as_str().map(|text| FieldValue::String(text.to_string())),
        "description" => match value {
            JsonValue::String(text) => Some(FieldValue::String(text.clone())),
            _ => Some(FieldValue::String(jira_adf_to_text(value))),
        },
        "issuetype" | "priority" => value.get("name").and_then(|v| v.as_str()).map(|text| FieldValue::String(text.to_string())),
        "assignee" | "reporter" => value
            .get("accountId")
            .or_else(|| value.get("name"))
            .or_else(|| value.get("emailAddress"))
            .or_else(|| value.get("displayName"))
            .and_then(|v| v.as_str())
            .map(|text| FieldValue::String(text.to_string())),
        "labels" => json_array_to_list(value),
        "fixversions" | "versions" => jira_versions_to_list(value),
        _ => read_jira_value(value),
    }
}

pub(super) fn read_jira_field(issue: &JsonValue, field: &str) -> Option<FieldValue> {
    let fields = issue.get("fields")?;
    let field_lower = field.to_ascii_lowercase();
    match field_lower.as_str() {
        "summary" => fields.get("summary").and_then(|v| v.as_str()).map(|v| FieldValue::String(v.to_string())),
        "description" => {
            let value = fields.get("description")?;
            let text = match value {
                JsonValue::String(s) => s.clone(),
                JsonValue::Object(_) => jira_adf_to_text(value),
                _ => String::new(),
            };
            Some(FieldValue::String(text))
        }
        "status" => fields.get("status").and_then(|v| v.get("name")).and_then(|v| v.as_str()).map(|v| FieldValue::String(v.to_string())),
        "issuetype" => fields.get("issuetype").and_then(|v| v.get("name")).and_then(|v| v.as_str()).map(|v| FieldValue::String(v.to_string())),
        "priority" => fields.get("priority").and_then(|v| v.get("name")).and_then(|v| v.as_str()).map(|v| FieldValue::String(v.to_string())),
        "assignee" => jira_user_to_string(fields.get("assignee")),
        "reporter" => jira_user_to_string(fields.get("reporter")),
        "labels" => fields.get("labels").and_then(json_array_to_list),
        "fixversions" | "versions" => fields.get(field).and_then(jira_versions_to_list),
        _ => read_jira_value(fields.get(field)?),
    }
}

pub(super) fn jira_user_to_string(value: Option<&JsonValue>) -> Option<FieldValue> {
    let user = value?;
    let value = user
        .get("emailAddress")
        .and_then(|v| v.as_str())
        .or_else(|| user.get("displayName").and_then(|v| v.as_str()))
        .or_else(|| user.get("accountId").and_then(|v| v.as_str()))
        .map(|v| v.to_string())?;
    Some(FieldValue::String(value))
}

pub(super) fn read_github_field(issue: &JsonValue, field: &str) -> Option<FieldValue> {
    let field_lower = field.to_ascii_lowercase();
    match field_lower.as_str() {
        "title" => issue.get("title").and_then(|v| v.as_str()).map(|v| FieldValue::String(v.to_string())),
        // GitHub returns an empty body as null.
        "body" | "description" => issue.get("body").map(|v| FieldValue::String(v.as_str().unwrap_or_default().to_string())),
        "state" | "status" => issue.get("state").and_then(|v| v.as_str()).map(|v| FieldValue::String(v.to_string())),
        "labels" => issue.get("labels").and_then(github_labels_to_list),
        "assignees" => issue.get("assignees").and_then(github_assignees_to_list),
        "milestone" => issue.get("milestone").and_then(|v| v.get("title")).and_then(|v| v.as_str()).map(|v| FieldValue::String(v.to_string())),
        _ => read_generic_field(issue.get(field)),
    }
}

/// Text, a document, a number, a select option, a component, or a list of
/// those. `None` for null and for a value that holds something else.
fn read_jira_value(value: &JsonValue) -> Option<FieldValue> {
    let scalar = |value: &JsonValue| match value {
        JsonValue::Number(number) => Some(plain_number(number)),
        // An option of a cascading select holds a second one; its first alone is only half the value.
        JsonValue::Object(object) if object.contains_key("child") => None,
        JsonValue::Object(object) => ["value", "name"].iter().find_map(|key| object.get(*key)?.as_str()).map(str::to_string),
        _ => read_generic_field(Some(value))?.to_string_value(),
    };
    match value {
        JsonValue::String(_) => read_generic_field(Some(value)),
        _ if is_jira_document(value) => {
            let text = jira_adf_to_text(value);
            // Without text, only paragraphs of blanks are empty: an image or attachment is a value.
            let holds_only = |node: &JsonValue, kinds: &[&str]| {
                let mut children = node.get("content").and_then(|v| v.as_array()).into_iter().flatten();
                children.all(|child| child.get("type").and_then(|v| v.as_str()).is_some_and(|kind| kinds.contains(&kind)))
            };
            let mut blocks = value.get("content").and_then(|v| v.as_array()).into_iter().flatten();
            let is_readable = !text.is_empty() || holds_only(value, &["paragraph"]) && blocks.all(|block| holds_only(block, &["text", "hardBreak"]));
            is_readable.then_some(FieldValue::String(text))
        }
        JsonValue::Array(items) => items.iter().filter(|item| !item.is_null()).map(scalar).collect::<Option<Vec<_>>>().map(FieldValue::List),
        _ => scalar(value).map(FieldValue::String),
    }
}

/// Jira returns whole numbers as `5.0`.
fn plain_number(number: &serde_json::Number) -> String {
    match number.as_f64() {
        Some(value) if value.fract() == 0.0 && value.abs() < 1e15 => format!("{value:.0}"),
        _ => number.to_string(),
    }
}

pub(super) fn read_generic_field(value: Option<&JsonValue>) -> Option<FieldValue> {
    match value? {
        JsonValue::String(s) => Some(FieldValue::String(s.clone())),
        JsonValue::Number(n) => Some(FieldValue::String(n.to_string())),
        JsonValue::Bool(b) => Some(FieldValue::String(b.to_string())),
        JsonValue::Array(values) => Some(FieldValue::List(values.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())),
        _ => None,
    }
}

/// Jira sends versions as objects (`{"id": "10001", "name": "0.15.0"}`);
/// the name is the version.
pub(super) fn jira_versions_to_list(value: &JsonValue) -> Option<FieldValue> {
    let list = value.as_array()?;
    Some(FieldValue::List(list.iter().filter_map(|item| item.get("name").and_then(|v| v.as_str())).map(|name| name.to_string()).collect()))
}

pub(super) fn github_labels_to_list(value: &JsonValue) -> Option<FieldValue> {
    let list = value.as_array()?;
    let mut out = Vec::new();
    for item in list {
        if let Some(name) = item.as_str() {
            out.push(name.to_string());
        } else if let Some(name) = item.get("name").and_then(|v| v.as_str()) {
            out.push(name.to_string());
        }
    }
    Some(FieldValue::List(out))
}

pub(super) fn github_assignees_to_list(value: &JsonValue) -> Option<FieldValue> {
    let list = value.as_array()?;
    let mut out = Vec::new();
    for item in list {
        if let Some(login) = item.get("login").and_then(|v| v.as_str()) {
            out.push(login.to_string());
        }
    }
    Some(FieldValue::List(out))
}

pub(super) fn json_array_to_list(value: &JsonValue) -> Option<FieldValue> {
    let list = value.as_array()?;
    let mut out = Vec::new();
    for item in list {
        if let Some(text) = item.as_str() {
            out.push(text.to_string());
        }
    }
    Some(FieldValue::List(out))
}
