//! Jira REST calls plus Jira-specific values: ADF text, user account ids,
//! issue types and transitions.

use super::*;

pub(super) fn jira_query_for_remote(remote: &SyncRemoteConfig) -> LoTaRResult<String> {
    let jql = if let Some(filter) = remote.filter.as_deref() {
        let trimmed = filter.trim();
        if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
    } else {
        None
    }
    .or_else(|| {
        remote.project.as_ref().and_then(|project| {
            let trimmed = project.trim();
            // Quoted, because Jira reserves words that can be project keys, such as DATE (DEV-1990).
            let escaped = trimmed.replace('\\', r"\\").replace('"', r#"\""#);
            if trimmed.is_empty() { None } else { Some(format!("project = \"{escaped}\"")) }
        })
    })
    .ok_or_else(|| LoTaRError::ValidationError("Jira remote requires filter or project".to_string()))?;
    Ok(jql)
}

pub(super) fn jira_validate_query(client: &SyncClient, jql: &str) -> LoTaRResult<()> {
    let url = format!("{}/rest/api/3/search/jql", client.auth.api_base);
    let req = client.agent.get(&url).query("jql", jql).query("maxResults", "1").query("fields", "summary").force_send_body();
    let _ = send_json_request(client, req, None)?;
    Ok(())
}

pub(super) fn jira_fetch_project(client: &SyncClient, key: &str) -> LoTaRResult<JsonValue> {
    let url = format!("{}/rest/api/3/project/{}", client.auth.api_base, key);
    let req = client.agent.get(&url).force_send_body();
    send_json_request(client, req, None)
}

pub(super) fn jira_search_issues(client: &SyncClient, remote: &SyncRemoteConfig) -> LoTaRResult<Vec<JsonValue>> {
    let jql = jira_query_for_remote(remote)?;
    // Bulk pulls read the same fields as single-task pulls, mapped custom
    // fields included (DEV-262).
    let fields = jira_pull_field_names(remote).join(",");

    // /rest/api/3/search/jql pages with nextPageToken/isLast; it has no
    // `total` and ignores `startAt` (DEV-262: pulls stopped after 50).
    let mut issues = Vec::new();
    let mut next_page: Option<String> = None;
    let mut seen_tokens = HashSet::new();
    loop {
        let url = format!("{}/rest/api/3/search/jql", client.auth.api_base);
        let mut req = client.agent.get(&url).query("jql", &jql).query("maxResults", "100").query("fields", &fields);
        if let Some(token) = next_page.as_deref() {
            req = req.query("nextPageToken", token);
        }
        let payload = send_json_request(client, req.force_send_body(), None)?;
        let batch = payload.get("issues").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let batch_empty = batch.is_empty();
        issues.extend(batch);
        let is_last = payload.get("isLast").and_then(|v| v.as_bool()).unwrap_or(true);
        next_page = payload.get("nextPageToken").and_then(|v| v.as_str()).filter(|token| !token.is_empty()).map(str::to_string);
        match next_page.as_ref() {
            Some(token) if !is_last && !batch_empty && seen_tokens.insert(token.clone()) => {}
            _ => break,
        }
    }
    Ok(issues)
}

pub(super) fn jira_fetch_issue(client: &SyncClient, key: &str, fields: &[String]) -> LoTaRResult<JsonValue> {
    let url = format!("{}/rest/api/3/issue/{}", client.auth.api_base, key);
    let mut req = client.agent.get(&url);
    if !fields.is_empty() {
        req = req.query("fields", fields.join(","));
    }
    send_json_request(client, req.force_send_body(), None)
}

pub(super) fn jira_create_issue(client: &SyncClient, project: &str, payload: &JiraIssuePayload) -> Result<String, RequestError> {
    let mut fields = payload.fields.clone();
    if !fields.contains_key("project") {
        fields.insert("project".to_string(), json!({"key": project}));
    }
    let url = format!("{}/rest/api/3/issue", client.auth.api_base);
    let req = client.agent.post(&url);
    let mut body = JsonMap::new();
    body.insert("fields".to_string(), JsonValue::Object(fields));
    let response = send_request(client, req, Some(JsonValue::Object(body)))?;
    response
        .get("key")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| LoTaRError::SerializationError("Missing Jira issue key".to_string()).into())
}

pub(super) fn jira_update_issue(client: &SyncClient, key: &str, payload: &JiraIssuePayload) -> LoTaRResult<()> {
    let url = format!("{}/rest/api/3/issue/{}", client.auth.api_base, key);
    let req = client.agent.put(&url);
    let mut body = JsonMap::new();
    body.insert("fields".to_string(), JsonValue::Object(payload.fields.clone()));
    send_json_request(client, req, Some(JsonValue::Object(body)))?;
    Ok(())
}

fn transition_name(transition: &JsonValue) -> Option<&str> {
    transition.get("name").and_then(|v| v.as_str())
}

/// The status a transition leads to.
fn transition_target(transition: &JsonValue) -> Option<&str> {
    transition.pointer("/to/name").and_then(|v| v.as_str())
}

/// Move an issue to `status`, the Jira status name a pull reads too. A
/// transition's own name only counts between several that lead there, or when
/// none does (mappings that list transition names).
pub(super) fn jira_transition_issue(client: &SyncClient, key: &str, status: &str) -> LoTaRResult<()> {
    let url = format!("{}/rest/api/3/issue/{}/transitions", client.auth.api_base, key);
    let req = client.agent.get(&url).force_send_body();
    let payload = send_json_request(client, req, None)?;
    let transitions = payload.get("transitions").and_then(|v| v.as_array()).map(Vec::as_slice).unwrap_or_default();
    let matches = |name: Option<&str>| name.is_some_and(|name| eq_letters(name, status));

    let desired = transitions
        .iter()
        .find(|transition| matches(transition_target(transition)) && matches(transition_name(transition)))
        .or_else(|| transitions.iter().find(|transition| matches(transition_target(transition))))
        .or_else(|| transitions.iter().find(|transition| matches(transition_name(transition))));

    let Some(transition) = desired else {
        // Jira lists no transition to the status an issue is already in, such
        // as a new issue's first status.
        let current = jira_fetch_issue(client, key, &["status".to_string()]).ok().and_then(|issue| read_jira_field(&issue, "status"));
        if let Some(limit) = client.rate_limit() {
            return Err(limit);
        }
        if current.is_some_and(|current| field_values_match(&current, &FieldValue::String(status.to_string()))) {
            return Ok(());
        }
        let mut available: Vec<&str> = Vec::new();
        for name in transitions.iter().filter_map(|transition| transition_target(transition).or_else(|| transition_name(transition))) {
            if !available.contains(&name) {
                available.push(name);
            }
        }
        let available = if available.is_empty() { "none".to_string() } else { available.join(", ") };
        return Err(LoTaRError::ValidationError(format!("No Jira transition leads to status '{status}'; available from here: {available}")));
    };
    let transition_id = transition.get("id").and_then(|v| v.as_str()).ok_or_else(|| LoTaRError::SerializationError("Missing transition id".to_string()))?;

    let req = client.agent.post(&url);
    let body = json!({"transition": {"id": transition_id}});
    send_json_request(client, req, Some(body))?;
    Ok(())
}

pub(super) fn jira_adf_to_text(value: &JsonValue) -> String {
    super::adf::adf_to_text(value)
}

pub(super) fn jira_text_to_adf(text: &str) -> JsonValue {
    super::adf::text_to_adf(text)
}

/// Whether a field value is a document in Jira's own text format.
pub(super) fn is_jira_document(value: &JsonValue) -> bool {
    value.get("type").and_then(|v| v.as_str()) == Some("doc")
}

pub(super) fn jira_user_value(
    value: &str,
    field: &str,
    client: Option<&SyncClient>,
    lookup: &mut LookupCache,
    warnings: &mut Vec<String>,
) -> Option<JsonValue> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(account_id) = normalize_jira_account_id(trimmed) {
        return Some(json!({"accountId": account_id}));
    }

    if client.is_none() {
        // A dry run without a client only lists the field's name.
        return Some(JsonValue::Null);
    }

    if let Some(account_id) = lookup_jira_account_id(trimmed, client, lookup, warnings) {
        return Some(json!({"accountId": account_id}));
    }

    warn_once(warnings, format!("Skipping Jira {} assignment; value '{}' is not an accountId", field, trimmed));
    None
}

pub(super) fn lookup_jira_account_id(value: &str, client: Option<&SyncClient>, lookup: &mut LookupCache, warnings: &mut Vec<String>) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }

    let key = trimmed.to_lowercase();
    if let Some(known) = lookup.user_cache.get(&key) {
        return known.clone();
    }

    let client = client?;
    match jira_search_users(client, trimmed) {
        Ok(users) => {
            // Exact display name or email only: Jira's user search is fuzzy,
            // and taking its first hit could assign someone else (DEV-262).
            let exact: Vec<&JiraUser> = users
                .iter()
                .filter(|user| {
                    user.display_name.as_deref().is_some_and(|name| eq_letters(name.trim(), trimmed))
                        || user.email.as_deref().is_some_and(|email| eq_letters(email.trim(), trimmed))
                })
                .collect();
            let account_id = match exact.as_slice() {
                [only] => Some(only.account_id.clone()),
                [] => None,
                _ => {
                    warn_once(warnings, format!("Jira user '{}' is ambiguous ({} accounts match); use an accountId", trimmed, exact.len()));
                    None
                }
            };
            lookup.user_cache.insert(key, account_id.clone());
            account_id
        }
        // Not kept: the next task's push tries again.
        Err(err) => {
            warn_once(warnings, format!("Failed to resolve Jira user '{}': {}", trimmed, err));
            None
        }
    }
}

pub(super) struct JiraUser {
    pub(super) account_id: String,
    pub(super) display_name: Option<String>,
    pub(super) email: Option<String>,
}

pub(super) fn jira_search_users(client: &SyncClient, query: &str) -> LoTaRResult<Vec<JiraUser>> {
    let url = format!("{}/rest/api/3/user/search", client.auth.api_base);
    let req = client.agent.get(&url).query("query", query).query("maxResults", "20").force_send_body();
    let payload = send_json_request(client, req, None)?;
    let text = |entry: &JsonValue, key: &str| entry.get(key).and_then(|v| v.as_str()).map(str::to_string);
    Ok(payload
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| {
            Some(JiraUser { account_id: text(entry, "accountId")?, display_name: text(entry, "displayName"), email: text(entry, "emailAddress") })
        })
        .collect())
}

pub(super) fn normalize_jira_account_id(value: &str) -> Option<String> {
    let value = value.trim();
    if let Some(id) = value.strip_prefix("accountId:") {
        let id = id.trim();
        return (!id.is_empty()).then(|| id.to_owned());
    }

    // Long single-word names also need a user search. Only infer these two ID forms.
    let compact = value.len() == 24 && value.bytes().all(|b| b.is_ascii_alphanumeric()) && value.bytes().any(|b| b.is_ascii_digit());
    let scoped = value.split_once(':').is_some_and(|(prefix, rest)| !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit()) && !rest.is_empty());
    (compact || scoped).then(|| value.to_owned())
}

pub(super) fn resolve_jira_issue_type(value: &str, lookup: &LookupCache, warnings: &mut Vec<String>) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return trimmed.to_string();
    }
    let Some(types) = lookup.issue_types.as_ref() else {
        return trimmed.to_string();
    };
    if let Some(found) = types.iter().find(|candidate| eq_letters(candidate, trimmed)) {
        return found.clone();
    }

    let fallback = types.iter().find(|candidate| candidate.eq_ignore_ascii_case("Task")).cloned().or_else(|| types.first().cloned());
    if let Some(fallback) = fallback {
        warn_once(warnings, format!("Jira issue type '{}' not found; falling back to '{}'", trimmed, fallback));
        return fallback;
    }

    trimmed.to_string()
}

pub(super) fn ensure_jira_issue_types(lookup: &mut LookupCache, client: Option<&SyncClient>, remote: &SyncRemoteConfig, warnings: &mut Vec<String>) {
    if lookup.issue_types.is_some() {
        return;
    }
    let Some(client) = client else {
        return;
    };
    let Some(project) = remote.project.as_deref().map(str::trim).filter(|value| !value.is_empty()) else {
        return;
    };

    match jira_fetch_issue_types(client, project) {
        Ok(types) => lookup.issue_types = Some(types),
        Err(err) => warn_once(warnings, format!("Failed to load Jira issue types for '{}': {}", project, err)),
    }
}

pub(super) fn jira_fetch_issue_types(client: &SyncClient, project: &str) -> LoTaRResult<Vec<String>> {
    let project_id = jira_resolve_project_id(client, project)?;
    let url = format!("{}/rest/api/3/issuetype/project", client.auth.api_base);
    let req = client.agent.get(&url).query("projectId", &project_id).force_send_body();
    let payload = send_json_request(client, req, None)?;
    let entries = payload.as_array().cloned().unwrap_or_default();
    let mut types: Vec<String> = entries.iter().filter_map(|entry| entry.get("name").and_then(|v| v.as_str())).map(|value| value.to_string()).collect();
    types.sort();
    types.dedup();
    if types.is_empty() {
        return Err(LoTaRError::ValidationError(format!("No issue types returned for Jira project '{}'", project)));
    }
    Ok(types)
}

/// The project's spelling of version `name`, listing the project's versions
/// once per push. A leading `v` is ignored on both sides, so version `0.15.0`
/// finds `v0.15.0`; a name the project lacks is sent as is and Jira rejects it.
pub(super) fn resolve_jira_version(client: &SyncClient, project: &str, name: &str, lookup: &mut LookupCache, warnings: &mut Vec<String>) -> String {
    let versions = lookup.jira_versions.get_or_insert_with(|| {
        jira_list_versions(client, project).map_err(|err| {
            let message = format!("Failed to list Jira versions in {project}: {err}");
            warnings.push(message.clone());
            message
        })
    });
    let Ok(versions) = versions else {
        return name.to_string();
    };
    let wanted = without_version_prefix(name);
    versions
        .iter()
        .find(|version| version.trim() == name.trim())
        .or_else(|| versions.iter().find(|version| eq_letters(without_version_prefix(version), wanted)))
        .cloned()
        .unwrap_or_else(|| name.to_string())
}

pub(super) fn jira_list_versions(client: &SyncClient, project: &str) -> LoTaRResult<Vec<String>> {
    let url = format!("{}/rest/api/3/project/{}/versions", client.auth.api_base, project.trim());
    let req = client.agent.get(&url).force_send_body();
    let payload = send_json_request(client, req, None)?;
    Ok(payload.as_array().into_iter().flatten().filter_map(|entry| entry.get("name").and_then(|v| v.as_str())).map(str::to_string).collect())
}

pub(super) fn jira_resolve_project_id(client: &SyncClient, project: &str) -> LoTaRResult<String> {
    let trimmed = project.trim();
    if trimmed.is_empty() {
        return Err(LoTaRError::ValidationError("Jira project key is required".to_string()));
    }
    let url = format!("{}/rest/api/3/project/{}", client.auth.api_base, trimmed);
    let req = client.agent.get(&url).force_send_body();
    let payload = send_json_request(client, req, None)?;
    payload
        .get("id")
        .and_then(|v| v.as_str())
        .map(|value| value.to_string())
        .ok_or_else(|| LoTaRError::SerializationError(format!("Missing Jira project id for '{}'", trimmed)))
}

/// What a push can write to a Jira field, as the site describes the field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JiraFieldKind {
    Text,
    /// Text of several lines, which Jira takes as a document.
    Paragraphs,
    Date,
    /// A date and time, which Jira returns with a UTC offset of its own.
    DateTime,
    Number,
    Select,
    MultiSelect,
    /// A list of plain words, such as a custom labels field.
    Words,
}

impl JiraFieldKind {
    fn from_schema(schema: &JsonValue) -> Result<Self, String> {
        let text = |key: &str| schema.get(key).and_then(|v| v.as_str()).unwrap_or_default();
        match (text("type"), text("items")) {
            ("string", _) if text("custom").ends_with(":textarea") || text("system") == "environment" => Ok(Self::Paragraphs),
            ("string", _) => Ok(Self::Text),
            // Jira gives the epic link no type; it takes the epic's key.
            ("any", _) if text("custom").ends_with(":gh-epic-link") => Ok(Self::Text),
            ("date", _) => Ok(Self::Date),
            ("datetime", _) => Ok(Self::DateTime),
            ("number", _) => Ok(Self::Number),
            ("option", _) => Ok(Self::Select),
            ("array", "option") => Ok(Self::MultiSelect),
            ("array", "string") => Ok(Self::Words),
            ("", _) => Err("Jira does not say what kind of field it is".to_string()),
            ("array", items) => Err(format!("LoTaR can't write a list of kind '{items}'")),
            (kind, _) => Err(format!("LoTaR can't write a field of kind '{kind}'")),
        }
    }

    pub(super) fn is_list(self) -> bool {
        matches!(self, Self::MultiSelect | Self::Words)
    }

    /// The JSON Jira takes for `value`, or why the value doesn't fit.
    pub(super) fn to_json(self, value: &FieldValue) -> Result<JsonValue, String> {
        if self.is_list() {
            let names = dedupe_list(value.to_list_value()).into_iter();
            return Ok(names.map(|name| if self == Self::MultiSelect { json!({"value": name}) } else { JsonValue::String(name) }).collect());
        }
        let text = match value {
            FieldValue::String(text) => text.clone(),
            FieldValue::List(_) => {
                let mut items = value.to_list_value();
                if items.len() > 1 {
                    return Err(format!("it takes one value, not {}", items.len()));
                }
                items.pop().unwrap_or_default()
            }
        };
        match self {
            Self::Text => return Ok(JsonValue::String(text)),
            Self::Paragraphs => return Ok(jira_text_to_adf(&text)),
            _ => {}
        }
        let text = text.trim();
        if text.is_empty() {
            return Ok(JsonValue::Null);
        }
        match self {
            Self::Number => parse_json_number(text).ok_or_else(|| format!("'{text}' is not a number")),
            Self::Select => Ok(json!({"value": text})),
            _ => Ok(JsonValue::String(text.to_string())),
        }
    }
}

fn parse_json_number(text: &str) -> Option<JsonValue> {
    if let Ok(whole) = text.parse::<i64>() {
        return Some(json!(whole));
    }
    text.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(JsonValue::Number)
}

/// The kind of a Jira field, listing the site's fields once per push; an
/// error says why a push can't write it.
pub(super) fn jira_field_kind(client: &SyncClient, field: &str, lookup: &mut LookupCache) -> Result<JiraFieldKind, String> {
    let fields =
        lookup.jira_fields.get_or_insert_with(|| jira_list_fields(client).map_err(|err| format!("listing the Jira fields to find its kind failed: {err}")));
    match fields {
        Ok(fields) => fields.get(field).ok_or_else(|| "Jira does not list it among its fields".to_string()).and_then(JiraFieldKind::from_schema),
        Err(message) => Err(message.clone()),
    }
}

fn jira_list_fields(client: &SyncClient) -> LoTaRResult<HashMap<String, JsonValue>> {
    let url = format!("{}/rest/api/3/field", client.auth.api_base);
    let payload = send_json_request(client, client.agent.get(&url).force_send_body(), None)?;
    let entries = payload.as_array().ok_or_else(|| LoTaRError::SerializationError("Jira did not return a list of fields".to_string()))?;
    Ok(entries.iter().filter_map(|entry| Some((entry.get("id")?.as_str()?.to_string(), entry.get("schema").cloned().unwrap_or_default()))).collect())
}
