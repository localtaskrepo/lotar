//! Remote issue payloads built for push, and trimming them to real changes.

use super::*;

#[derive(Default, Debug)]
pub(super) struct GithubIssuePayload {
    pub(super) title: Option<String>,
    pub(super) body: Option<String>,
    pub(super) state: Option<String>,
    /// `completed`, `not_planned` or `reopened`; sent with a state change.
    pub(super) state_reason: Option<String>,
    pub(super) labels: Vec<String>,
    pub(super) assignees: Vec<String>,
    pub(super) labels_explicit: bool,
    pub(super) assignees_explicit: bool,
    /// The `assignees` that come from a ticket's person fields, without the
    /// `add` items. A field that holds one person says nothing about the
    /// issue's other assignees (DEV-2125).
    pub(super) people: Vec<String>,
    /// A list field, or an empty one with `when_empty: clear`, decides on the
    /// issue's whole assignee list.
    pub(super) owns_assignees: bool,
    /// Milestone title to set; empty clears the milestone.
    pub(super) milestone: Option<String>,
    /// The milestone's number, which GitHub takes instead of the title.
    pub(super) milestone_number: Option<u64>,
}

impl GithubIssuePayload {
    /// Keep the issue's other assignees: a person who is not among them
    /// replaces the first, the one a pull reads.
    pub(super) fn keep_assignees(&mut self, issue: &JsonValue) {
        if !self.assignees_explicit || self.owns_assignees {
            return;
        }
        let has = |list: &[String], person: &str| list.iter().any(|other| eq_letters(other, person));
        let mut current = read_github_field(issue, "assignees").map(|assignees| assignees.to_list_value()).unwrap_or_default();
        if self.people.iter().any(|person| !has(&current, person)) && !current.is_empty() {
            current.remove(0);
        }
        self.assignees.extend(current);
        self.assignees = dedupe_list(std::mem::take(&mut self.assignees));
    }

    /// Leave out assignees that would remove the issue's others; returns whether there were any.
    pub(super) fn drop_assignees(&mut self) -> bool {
        if self.owns_assignees {
            return false;
        }
        self.assignees.clear();
        std::mem::take(&mut self.assignees_explicit)
    }

    pub(super) fn is_empty(&self, include_state: bool) -> bool {
        self.title.is_none()
            && self.body.is_none()
            && self.labels.is_empty()
            && self.assignees.is_empty()
            && !self.labels_explicit
            && !self.assignees_explicit
            && self.milestone.is_none()
            && (!include_state || self.state.is_none())
    }

    pub(super) fn to_json(&self, include_state: bool) -> JsonValue {
        let mut map = JsonMap::new();
        if let Some(title) = self.title.as_ref() {
            map.insert("title".to_string(), JsonValue::String(title.clone()));
        }
        if let Some(body) = self.body.as_ref() {
            map.insert("body".to_string(), JsonValue::String(body.clone()));
        }
        if include_state && let Some(state) = self.state.as_ref() {
            map.insert("state".to_string(), JsonValue::String(state.clone()));
            if let Some(reason) = self.state_reason.as_ref() {
                map.insert("state_reason".to_string(), JsonValue::String(reason.clone()));
            }
        }
        if self.labels_explicit || !self.labels.is_empty() {
            map.insert("labels".to_string(), JsonValue::Array(self.labels.iter().map(|label| JsonValue::String(label.clone())).collect()));
        }
        if let Some(title) = self.milestone.as_ref() {
            if title.is_empty() {
                map.insert("milestone".to_string(), JsonValue::Null);
            } else if let Some(number) = self.milestone_number {
                map.insert("milestone".to_string(), json!(number));
            }
        }
        if self.assignees_explicit || !self.assignees.is_empty() {
            map.insert("assignees".to_string(), JsonValue::Array(self.assignees.iter().map(|assignee| JsonValue::String(assignee.clone())).collect()));
        }
        JsonValue::Object(map)
    }
}

#[derive(Default, Debug)]
pub(super) struct JiraIssuePayload {
    pub(super) fields: JsonMap<String, JsonValue>,
    pub(super) desired_status: Option<String>,
    /// Fields holding free text, compared with their case; others hold names.
    pub(super) text_fields: HashSet<String>,
    /// Fields holding a date and time, compared as moments.
    pub(super) moment_fields: HashSet<String>,
}

impl JiraIssuePayload {
    pub(super) fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.desired_status.is_none()
    }
}

/// Says which list items a push leaves out because they have no text.
fn warn_unsendable_items(task: &TaskDTO, local_key: &str, detail: &SyncFieldMappingDetail, warnings: &mut Vec<String>) {
    if detail.set.is_some() || is_scalar_local_field(local_key) || local_key == "tags" {
        return;
    }
    let count = task.custom_fields.get(local_key).map_or(0, |value| unsendable_items(value).count());
    if count > 0 {
        let items = if count == 1 { "item" } else { "items" };
        warnings.push(format!("{}: {count} {items} of '{local_key}' not pushed: a nested list or map can't be sent as text", task.id));
    }
}

pub(super) fn build_jira_payload(
    remote: &SyncRemoteConfig,
    task: &TaskDTO,
    op: SyncOperation,
    client: Option<&SyncClient>,
    lookup: &mut LookupCache,
    warnings: &mut Vec<String>,
) -> JiraIssuePayload {
    let mut payload = JiraIssuePayload::default();
    for (local_key, mapping) in &remote.mapping {
        let detail = normalize_mapping_detail(local_key, mapping);
        let remote_field = detail.field.clone().unwrap_or_else(|| local_key.to_string());
        warn_unsendable_items(task, local_key, &detail, warnings);
        let value = local_value_for_field(task, local_key);
        let is_list = field_expects_list(remote.provider, &remote_field)
            || (!detail.add.is_empty() && client.is_some_and(|client| jira_field_kind(client, &remote_field, lookup).is_ok_and(JiraFieldKind::is_list)));
        let mapped = apply_mapping_for_push(is_list, value, &detail, op);
        let Some(value) = mapped else {
            continue;
        };
        if remote_field.eq_ignore_ascii_case("status") {
            payload.desired_status = value.to_string_value();
            continue;
        }
        apply_jira_field(&mut payload.fields, &task.id, &remote_field, &value, client, lookup, warnings);
        // Equal to itself: a full date and time. Other values need no field kind.
        if same_moment(&value, &value) && client.is_some_and(|client| jira_field_kind(client, &remote_field, lookup) == Ok(JiraFieldKind::DateTime)) {
            payload.moment_fields.insert(remote_field.clone());
        }
        if payload.fields.get(&remote_field).is_some_and(|sent| is_jira_text_field(local_key, &remote_field, sent, &detail)) {
            payload.text_fields.insert(remote_field);
        }
    }

    if matches!(op, SyncOperation::Create) {
        if !payload.fields.contains_key("summary") {
            payload.fields.insert("summary".to_string(), JsonValue::String(task.title.clone()));
        }
        if !payload.fields.contains_key("project")
            && let Some(project) = remote.project.as_deref()
        {
            payload.fields.insert("project".to_string(), json!({"key": project}));
        }
        if !payload.fields.contains_key("issuetype") {
            payload.fields.insert("issuetype".to_string(), json!({"name": "Task"}));
        }
    }

    // A dry run without a client sends the names as stored.
    if let (Some(client), Some(project)) = (client, remote.project.as_deref()) {
        for (field, value) in &mut payload.fields {
            if matches!(field.to_ascii_lowercase().as_str(), "fixversions" | "versions")
                && let JsonValue::Array(items) = value
            {
                for item in items {
                    if let Some(name) = item.get("name").and_then(|v| v.as_str()) {
                        let resolved = resolve_jira_version(client, project, name, lookup, warnings);
                        *item = json!({"name": resolved});
                    }
                }
            }
        }
    }

    payload
}

/// Whether this field holds free text, by the `value` Jira is sent or returns.
/// A status, person or tag, or a value translated through `values`, is a name
/// wherever it is stored.
pub(super) fn is_jira_text_field(local_key: &str, remote_field: &str, value: &JsonValue, detail: &SyncFieldMappingDetail) -> bool {
    match remote_field.to_ascii_lowercase().as_str() {
        "summary" | "description" => true,
        "issuetype" | "priority" | "assignee" | "reporter" | "labels" | "fixversions" | "versions" | "components" => false,
        _ => {
            let is_name = local_key == "tags" || (is_scalar_local_field(local_key) && !matches!(local_key, "title" | "description"));
            !is_name && detail.values.is_empty() && (value.is_string() || is_jira_document(value))
        }
    }
}

pub(super) fn build_github_payload(
    remote: &SyncRemoteConfig,
    task: &TaskDTO,
    op: SyncOperation,
    client: Option<&SyncClient>,
    lookup: &mut LookupCache,
    warnings: &mut Vec<String>,
) -> GithubIssuePayload {
    let mut payload = GithubIssuePayload::default();
    for (local_key, mapping) in &remote.mapping {
        let detail = normalize_mapping_detail(local_key, mapping);
        let remote_field = detail.field.clone().unwrap_or_else(|| local_key.to_string());
        warn_unsendable_items(task, local_key, &detail, warnings);
        let value = local_value_for_field(task, local_key);
        let mapped = apply_mapping_for_push(field_expects_list(remote.provider, &remote_field), value, &detail, op);
        let Some(value) = mapped else {
            continue;
        };
        if remote_field.eq_ignore_ascii_case("assignees") {
            let without_add = SyncFieldMappingDetail { add: Vec::new(), ..detail };
            match apply_mapping_for_push(true, local_value_for_field(task, local_key), &without_add, op) {
                Some(person) if is_scalar_local_field(local_key) && !person.is_empty() => payload.people.extend(person.to_list_value()),
                _ => payload.owns_assignees = true,
            }
        }
        apply_github_field(&mut payload, &remote_field, value);
    }

    if matches!(op, SyncOperation::Create) && payload.title.is_none() {
        payload.title = Some(task.title.clone());
    }

    payload.labels = dedupe_list(payload.labels);
    payload.assignees = dedupe_list(payload.assignees);
    // A dry run without a client keeps the title unresolved.
    if let (Some(client), Some(title), Some(repo)) = (client, payload.milestone.clone(), remote.repo.as_deref())
        && !title.is_empty()
    {
        match resolve_github_milestone(client, repo, &title, lookup) {
            Ok(number) => payload.milestone_number = Some(number),
            Err(message) => {
                warnings.push(format!("{}: {message}", task.id));
                payload.milestone = None;
            }
        }
    }
    payload
}

pub(super) fn apply_jira_field(
    fields: &mut JsonMap<String, JsonValue>,
    task_id: &str,
    field: &str,
    value: &FieldValue,
    client: Option<&SyncClient>,
    lookup: &mut LookupCache,
    warnings: &mut Vec<String>,
) {
    let field_lower = field.to_ascii_lowercase();
    match field_lower.as_str() {
        "summary" => {
            if let Some(text) = value.to_string_value() {
                fields.insert(field.to_string(), JsonValue::String(text));
            }
        }
        "description" => {
            let text = value.to_multiline_value().unwrap_or_default();
            fields.insert(field.to_string(), jira_text_to_adf(&text));
        }
        "issuetype" => {
            if let Some(text) = value.to_string_value() {
                let resolved = resolve_jira_issue_type(&text, lookup, warnings);
                fields.insert(field.to_string(), json!({"name": resolved}));
            }
        }
        "priority" => {
            if let Some(text) = value.to_string_value() {
                fields.insert(field.to_string(), json!({"name": text}));
            }
        }
        "assignee" | "reporter" => {
            if let Some(text) = value.to_string_value() {
                if let Some(payload) = jira_user_value(&text, field, client, lookup, warnings) {
                    fields.insert(field.to_string(), payload);
                }
            } else {
                fields.insert(field.to_string(), JsonValue::Null);
            }
        }
        "fixversions" | "versions" | "components" => {
            let names = dedupe_list(value.to_list_value());
            fields.insert(field.to_string(), JsonValue::Array(names.into_iter().map(|name| json!({"name": name})).collect()));
        }
        "labels" => {
            let mut list = value.to_list_value();
            list = dedupe_list(list);
            let next = JsonValue::Array(list.into_iter().map(JsonValue::String).collect());
            if let Some(existing) = fields.get(field).cloned() {
                let mut merged = match existing {
                    JsonValue::Array(items) => items.iter().filter_map(|item| item.as_str().map(|s| s.to_string())).collect::<Vec<_>>(),
                    _ => Vec::new(),
                };
                if let JsonValue::Array(next_items) = next {
                    merged.extend(next_items.into_iter().filter_map(|item| item.as_str().map(|s| s.to_string())));
                }
                fields.insert(field.to_string(), JsonValue::Array(dedupe_list(merged).into_iter().map(JsonValue::String).collect()));
            } else {
                fields.insert(field.to_string(), next);
            }
        }
        _ => {
            let Some(client) = client else {
                // A dry run without a client only lists the field's name.
                fields.insert(field.to_string(), JsonValue::Null);
                return;
            };
            let message = match jira_field_kind(client, field, lookup).map(|kind| kind.to_json(value)) {
                Ok(Ok(sent)) => {
                    fields.insert(field.to_string(), sent);
                    return;
                }
                Ok(Err(misfit)) => format!("{task_id}: Jira field '{field}' not pushed: {misfit}"),
                Err(reason) => format!("Jira field '{field}' not pushed: {reason}"),
            };
            // The kind is the same for every task: said once per push.
            warn_once(warnings, message);
        }
    }
}

/// GitHub's spelling of a mapped issue state; any other value stays as it is.
fn github_state(state: String) -> String {
    ["open", "closed"].into_iter().find(|known| known.eq_ignore_ascii_case(state.trim())).map_or(state, str::to_string)
}

#[expect(clippy::needless_pass_by_value, reason = "the caller hands this value over and does not use it afterwards")]
pub(super) fn apply_github_field(payload: &mut GithubIssuePayload, field: &str, value: FieldValue) {
    let field_lower = field.to_ascii_lowercase();
    match field_lower.as_str() {
        "title" => payload.title = value.to_string_value(),
        // An empty body clears the issue's text; `None` leaves it.
        "body" | "description" => payload.body = Some(value.to_multiline_value().unwrap_or_default()),
        "state" | "status" => payload.state = value.to_string_value().map(github_state),
        "state_reason" => payload.state_reason = value.to_string_value(),
        "labels" => {
            payload.labels_explicit = true;
            payload.labels.extend(value.to_list_value());
        }
        "assignees" => {
            payload.assignees_explicit = true;
            payload.assignees.extend(value.to_list_value());
        }
        "milestone" => payload.milestone = Some(value.to_string_value().unwrap_or_default()),
        _ => {}
    }
}

pub(super) fn jira_payload_field_names(payload: &JiraIssuePayload) -> Vec<String> {
    let mut names = payload.fields.keys().cloned().collect::<Vec<_>>();
    if payload.desired_status.is_some() {
        names.push("status".to_string());
    }
    names
}

pub(super) fn github_payload_field_names(payload: &GithubIssuePayload) -> Vec<String> {
    let mut names = Vec::new();
    if payload.title.is_some() {
        names.push("title".to_string());
    }
    if payload.body.is_some() {
        names.push("body".to_string());
    }
    if payload.state.is_some() {
        names.push("state".to_string());
    }
    if payload.labels_explicit || !payload.labels.is_empty() {
        names.push("labels".to_string());
    }
    if payload.assignees_explicit || !payload.assignees.is_empty() {
        names.push("assignees".to_string());
    }
    if payload.milestone.is_some() {
        names.push("milestone".to_string());
    }
    names
}

pub(super) fn filter_jira_payload_against_issue(issue: &JsonValue, payload: &mut JiraIssuePayload) -> Vec<String> {
    let mut changed = Vec::new();
    let mut next = JsonMap::new();
    for (field, value) in &payload.fields {
        let desired = jira_payload_field_value(field, value);
        // Users are sent as {accountId}, so compare with the issue's
        // accountId, not the email/display name a pull stores (DEV-262).
        let current = if matches!(field.to_ascii_lowercase().as_str(), "assignee" | "reporter") && value.get("accountId").is_some() {
            issue
                .get("fields")
                .and_then(|fields| fields.get(field.as_str()))
                .and_then(|user| user.get("accountId"))
                .and_then(|v| v.as_str())
                .map(|id| FieldValue::String(id.to_string()))
        } else if field.eq_ignore_ascii_case("description") || is_jira_document(value) {
            // Through ADF and back, as the pulled text goes in a push, so
            // spacing that ADF doesn't keep is no difference.
            read_jira_field(issue, field).map(|text| FieldValue::String(jira_adf_to_text(&jira_text_to_adf(&text.to_multiline_value().unwrap_or_default()))))
        } else {
            read_jira_field(issue, field)
        };
        let is_version = matches!(field.to_ascii_lowercase().as_str(), "fixversions" | "versions");
        let matches = match (desired.as_ref(), current.as_ref()) {
            (Some(desired), Some(current)) if is_version => version_values_match(desired, current),
            (Some(desired), Some(current)) if payload.moment_fields.contains(field) && same_moment(desired, current) => true,
            (Some(desired), Some(current)) if payload.text_fields.contains(field) => text_values_match(field, desired, current),
            (Some(desired), Some(current)) => field_values_match(desired, current),
            _ => false,
        };
        // Jira reads an empty field as null, not as an empty value.
        let matches = matches || [&desired, &current].into_iter().all(|side| side.as_ref().is_none_or(FieldValue::is_empty));
        if !matches {
            changed.push(field.clone());
            next.insert(field.clone(), value.clone());
        }
    }
    payload.fields = next;

    if let Some(status) = payload.desired_status.clone() {
        let desired = FieldValue::String(status.clone());
        let matches = read_jira_field(issue, "status").as_ref().map(|current| field_values_match(&desired, current)).unwrap_or(false);
        if matches {
            payload.desired_status = None;
        } else {
            changed.push("status".to_string());
        }
    }

    changed
}

pub(super) fn filter_github_payload_against_issue(issue: &JsonValue, payload: &mut GithubIssuePayload) -> Vec<String> {
    let mut changed = Vec::new();

    if let Some(title) = payload.title.clone() {
        let desired = FieldValue::String(title);
        let matches = read_github_field(issue, "title").as_ref().map(|current| text_values_match("title", &desired, current)).unwrap_or(false);
        if matches {
            payload.title = None;
        } else {
            changed.push("title".to_string());
        }
    }

    if let Some(body) = payload.body.clone() {
        let desired = FieldValue::String(body);
        let matches = read_github_field(issue, "body").as_ref().map(|current| text_values_match("body", &desired, current)).unwrap_or(false);
        if matches {
            payload.body = None;
        } else {
            changed.push("body".to_string());
        }
    }

    if let Some(state) = payload.state.clone() {
        let desired = FieldValue::String(state);
        let matches = read_github_field(issue, "state").as_ref().map(|current| field_values_match(&desired, current)).unwrap_or(false);
        if matches {
            payload.state = None;
        } else {
            changed.push("state".to_string());
        }
    }

    if payload.labels_explicit || !payload.labels.is_empty() {
        let desired = FieldValue::List(dedupe_list(payload.labels.clone()));
        let matches = read_github_field(issue, "labels").as_ref().map(|current| field_values_match(&desired, current)).unwrap_or(false);
        if matches {
            payload.labels.clear();
            payload.labels_explicit = false;
        } else {
            changed.push("labels".to_string());
        }
    }

    if payload.assignees_explicit || !payload.assignees.is_empty() {
        let desired = FieldValue::List(dedupe_list(payload.assignees.clone()));
        let matches = read_github_field(issue, "assignees").as_ref().map(|current| field_values_match(&desired, current)).unwrap_or(false);
        if matches {
            payload.assignees.clear();
            payload.assignees_explicit = false;
        } else {
            changed.push("assignees".to_string());
        }
    }

    if let Some(title) = payload.milestone.as_deref() {
        let current = issue.get("milestone").and_then(|milestone| milestone.get("number")).and_then(|v| v.as_u64());
        let matches = if title.is_empty() { current.is_none() } else { current.is_some() && current == payload.milestone_number };
        if matches {
            payload.milestone = None;
            payload.milestone_number = None;
        } else {
            changed.push("milestone".to_string());
        }
    }

    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jira_users_compare_by_account_id() {
        // DEV-262: a pull stores the display name, a push sends the
        // accountId; comparing the two re-sent the assignee on every push.
        let issue = json!({"fields": {
            "assignee": {"accountId": "557058:ada", "displayName": "Ada"},
            "description": {"type": "doc", "version": 1, "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "Line one"}, {"type": "hardBreak"}, {"type": "text", "text": "line two"}]},
                {"type": "bulletList", "content": [
                    {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "alpha"}]}]},
                ]},
            ]},
        }});
        let mut payload = JiraIssuePayload {
            fields: JsonMap::from_iter([
                ("assignee".to_string(), json!({"accountId": "557058:ada"})),
                ("description".to_string(), jira_text_to_adf(&jira_adf_to_text(&issue["fields"]["description"]))),
            ]),
            ..Default::default()
        };
        let changed = filter_jira_payload_against_issue(&issue, &mut payload);
        assert!(changed.is_empty(), "nothing changed: {changed:?}");

        let mut payload = JiraIssuePayload { fields: JsonMap::from_iter([("assignee".to_string(), json!({"accountId": "557058:bob"}))]), ..Default::default() };
        assert_eq!(filter_jira_payload_against_issue(&issue, &mut payload), vec!["assignee".to_string()]);
    }
}
