//! Field mapping rules between local tasks and remote issues, in both
//! directions.

use super::*;

pub(super) fn map_issue_to_local_fields(
    provider: SyncProvider,
    remote: &SyncRemoteConfig,
    issue: &JsonValue,
    existing: Option<&TaskDTO>,
    config: Option<&crate::config::types::ResolvedConfig>,
    is_datetime: &mut dyn FnMut(&str) -> bool,
    warnings: &mut Vec<String>,
) -> LocalFieldValues {
    let mut out = LocalFieldValues::default();

    // Labels that stand for a type, priority or status are not tags.
    let consumed_labels = scalar_field_labels_where(remote, config, |_, _| true);

    for (local_key, mapping) in &remote.mapping {
        let mut detail = normalize_mapping_detail(local_key, mapping);
        // Of all labels, only one that stands for a value of this field sets
        // it; without one the task keeps its value (DEV-1758).
        if has_configured_names(local_key) && maps_to_labels(local_key, &detail) {
            let names = config.map(|config| unmapped_names(config, local_key, &detail)).unwrap_or_default();
            detail.values.extend(names.into_iter().map(|name| (name.clone(), name)));
            if detail.values.is_empty() {
                continue;
            }
        }
        let remote_field = detail.field.clone().unwrap_or_else(|| local_key.to_string());
        let remote_value = read_remote_value(provider, issue, &remote_field);
        let raw = issue.get("fields").and_then(|fields| fields.get(remote_field.as_str())).filter(|value| provider == SyncProvider::Jira && !value.is_null());
        if remote_value.is_none() && raw.is_some() {
            // Not empty, so `when_empty` must not clear the local value.
            let message = format!("Jira field '{remote_field}' holds a kind of value LoTaR can't read; '{local_key}' was left as it is");
            if !warnings.contains(&message) {
                warnings.push(message);
            }
            continue;
        }
        let existing_value = existing.and_then(|task| local_value_for_field(task, local_key));

        // When mapping tags from labels, filter out consumed label values
        let remote_value = if local_key == "tags" && matches!(remote_field.to_ascii_lowercase().as_str(), "labels") && !consumed_labels.is_empty() {
            remote_value.map(|v| filter_consumed_labels(v, &consumed_labels))
        } else {
            remote_value
        };

        // An issue can have several assignees, the field holds one: that person
        // stays while the issue has them, else the first one counts (DEV-2125).
        let remote_value = match remote_value {
            Some(FieldValue::List(people)) if provider == SyncProvider::Github && is_person_field(local_key) && !people.is_empty() => {
                let current = existing_value.clone().and_then(|value| map_local_value(&detail, value).to_string_value());
                if current.is_some_and(|current| people.iter().any(|person| eq_letters(person, &current))) {
                    continue;
                }
                people.into_iter().next().map(FieldValue::String)
            }
            other => other,
        };

        let preferred = if local_key == "status" { preferred_statuses(config) } else { Vec::new() };
        let mapped = apply_mapping_for_pull(local_key, &detail, remote_value, existing_value.as_ref(), &preferred);
        if let Some(value) = mapped {
            // A local `5.0` or `5` stays as written while Jira has that number.
            if raw.is_some_and(JsonValue::is_number) && existing_value.as_ref().is_some_and(|existing| same_number(existing, &value)) {
                continue;
            }
            // So does a date and time while Jira has that moment. Asking for
            // the field's kind can take a request, so it comes last.
            if raw.is_some()
                && existing_value.as_ref().is_some_and(|existing| {
                    let sent = map_local_value(&detail, existing.clone());
                    *existing != value && same_moment(&sent, &value)
                })
                && is_datetime(&remote_field)
            {
                continue;
            }
            let is_text = match provider {
                SyncProvider::Jira => is_jira_text_field(local_key, &remote_field, raw.unwrap_or(&JsonValue::Null), &detail),
                SyncProvider::Github => matches!(remote_field.to_ascii_lowercase().as_str(), "title" | "body" | "description"),
            };
            let value = match &existing_value {
                Some(existing) if !is_text => with_local_spelling(value, existing),
                _ => value,
            };
            apply_local_value(&mut out, local_key, value);
        }
    }
    out
}

/// Pulled names as the task spells them: another letter case is no change, as
/// on a push. The task keeps all its items that are the same name, once each.
fn with_local_spelling(value: FieldValue, existing: &FieldValue) -> FieldValue {
    let existing = existing.to_list_value();
    let held = |name: &str| existing.iter().filter(|item| eq_letters(item, name.trim())).cloned().collect::<Vec<_>>();
    match value {
        FieldValue::String(name) => FieldValue::String(held(&name).into_iter().next().unwrap_or(name)),
        FieldValue::List(names) => {
            let mut out: Vec<String> = Vec::new();
            for name in names {
                let held = held(&name);
                for item in if held.is_empty() { vec![name] } else { held } {
                    if !out.contains(&item) {
                        out.push(item);
                    }
                }
            }
            FieldValue::List(out)
        }
    }
}

fn is_person_field(local_key: &str) -> bool {
    matches!(local_key, "assignee" | "reporter")
}

/// Whether a mapping reads and writes the issue's labels.
fn maps_to_labels(local_key: &str, detail: &SyncFieldMappingDetail) -> bool {
    detail.field.as_deref().unwrap_or(local_key).eq_ignore_ascii_case("labels")
}

/// Lower-case labels that the `values` of scalar fields (type, priority,
/// status) mapped to `labels` stand for. With `config`, also the configured
/// names that `values` leaves out: a push sends those as they are.
fn scalar_field_labels_where(
    remote: &SyncRemoteConfig,
    config: Option<&crate::config::types::ResolvedConfig>,
    include: impl Fn(&str, &SyncFieldMappingDetail) -> bool,
) -> HashSet<String> {
    let mut labels = HashSet::new();
    for (local_key, mapping) in &remote.mapping {
        let detail = normalize_mapping_detail(local_key, mapping);
        if is_scalar_local_field(local_key) && maps_to_labels(local_key, &detail) && include(local_key, &detail) {
            labels.extend(detail.values.values().map(|label| label.to_lowercase()));
            if let Some(config) = config {
                labels.extend(unmapped_names(config, local_key, &detail).into_iter().map(|name| name.to_lowercase()));
            }
        }
    }
    labels
}

/// The configured names that stand for themselves as labels, because `values`
/// leaves them out. None with `set`: it sends its own label, never the task's value.
fn unmapped_names(config: &crate::config::types::ResolvedConfig, local_key: &str, detail: &SyncFieldMappingDetail) -> Vec<String> {
    if detail.set.is_some() {
        return Vec::new();
    }
    configured_names(config, local_key).into_iter().filter(|name| lookup_mapping_value(&detail.values, name).is_none()).collect()
}

/// Whether the project's config lists the values of this field.
fn has_configured_names(local_key: &str) -> bool {
    matches!(local_key, "status" | "task_type" | "type" | "priority")
}

/// The values the project allows for a status, type or priority.
fn configured_names(config: &crate::config::types::ResolvedConfig, local_key: &str) -> Vec<String> {
    match local_key {
        "status" => config.issue_states.values.iter().map(ToString::to_string).collect(),
        "task_type" | "type" => config.issue_types.values.iter().map(ToString::to_string).collect(),
        "priority" => config.issue_priorities.values.iter().map(ToString::to_string).collect(),
        _ => Vec::new(),
    }
}

/// A label push replaces the issue's whole list. Only tags, or without a tags
/// mapping to `labels` a custom field, hold that whole list. When an update
/// sends neither, the issue's own labels must stay: returns the labels that
/// the pushed scalar fields may replace (DEV-1738, DEV-1742, DEV-1752).
pub(super) fn replaceable_labels(remote: &SyncRemoteConfig, task: &TaskDTO, config: Option<&crate::config::types::ResolvedConfig>) -> Option<HashSet<String>> {
    let pushed = |local_key: &str, detail: &SyncFieldMappingDetail| {
        apply_mapping_for_push(true, local_value_for_field(task, local_key), detail, SyncOperation::Update).is_some()
    };
    let list_fields: Vec<_> = remote
        .mapping
        .iter()
        .map(|(local_key, mapping)| (local_key.as_str(), normalize_mapping_detail(local_key, mapping)))
        .filter(|(local_key, detail)| !is_scalar_local_field(local_key) && maps_to_labels(local_key, detail))
        .collect();
    let has_tags = list_fields.iter().any(|(local_key, _)| *local_key == "tags");
    let list_pushed = list_fields.iter().any(|(local_key, detail)| (!has_tags || *local_key == "tags") && pushed(local_key, detail));
    (!list_pushed).then(|| scalar_field_labels_where(remote, config, pushed))
}

/// When several local statuses map to one remote value and the task has
/// none of them yet, the project's default status wins, then the order of
/// `issue.states` (DEV-1500).
fn preferred_statuses(config: Option<&crate::config::types::ResolvedConfig>) -> Vec<String> {
    let Some(config) = config else {
        return Vec::new();
    };
    config.default_status.iter().chain(config.issue_states.values.iter()).map(|status| status.to_string()).collect()
}

pub(super) fn filter_consumed_labels(value: FieldValue, consumed: &HashSet<String>) -> FieldValue {
    match value {
        FieldValue::List(values) => FieldValue::List(values.into_iter().filter(|v| !consumed.contains(&v.to_lowercase())).collect()),
        other => other,
    }
}

pub(super) fn default_title_from_issue(provider: SyncProvider, issue: &JsonValue) -> Option<String> {
    match provider {
        SyncProvider::Jira => issue.get("fields").and_then(|v| v.get("summary")).and_then(|v| v.as_str()).map(|s| s.to_string()),
        SyncProvider::Github => issue.get("title").and_then(|v| v.as_str()).map(|s| s.to_string()),
    }
}

pub(super) fn apply_local_value(out: &mut LocalFieldValues, key: &str, value: FieldValue) {
    match key {
        "title" => out.title = value.to_string_value(),
        "description" => out.description = field_value_to_string_allow_empty(&value),
        "status" => {
            if let Some(value) = value.to_string_value() {
                out.status = Some(TaskStatus::from(value));
            }
        }
        "task_type" | "type" => {
            if let Some(value) = value.to_string_value() {
                out.task_type = Some(TaskType::from(value));
            }
        }
        "priority" => {
            if let Some(value) = value.to_string_value() {
                out.priority = Some(Priority::from(value));
            }
        }
        "assignee" => out.assignee = field_value_to_string_allow_empty(&value),
        "reporter" => out.reporter = field_value_to_string_allow_empty(&value),
        "tags" => {
            out.tags = Some(dedupe_list(value.to_list_value()));
        }
        other => {
            let mut map = out.custom_fields.take().unwrap_or_default();
            if value.is_empty() {
                map.insert(other.to_string(), custom_value_null());
            } else {
                map.insert(other.to_string(), custom_value_from_field(value));
            }
            out.custom_fields = Some(map);
        }
    }
}

pub(super) fn field_value_to_string_allow_empty(value: &FieldValue) -> Option<String> {
    match value {
        FieldValue::String(raw) => Some(raw.clone()),
        FieldValue::List(values) => values.iter().find(|v| !v.trim().is_empty()).map(|v| v.trim().to_string()),
    }
}

pub(super) fn normalize_mapping_detail(local_key: &str, mapping: &SyncFieldMapping) -> SyncFieldMappingDetail {
    match mapping {
        SyncFieldMapping::Simple(field) => SyncFieldMappingDetail { field: Some(field.clone()), ..Default::default() },
        SyncFieldMapping::Detailed(detail) => {
            let mut out = detail.clone();
            if out.field.is_none() {
                out.field = Some(local_key.to_string());
            }
            out
        }
    }
}

pub(super) fn apply_mapping_for_pull(
    local_key: &str,
    detail: &SyncFieldMappingDetail,
    remote_value: Option<FieldValue>,
    existing_value: Option<&FieldValue>,
    preferred: &[String],
) -> Option<FieldValue> {
    let empty = remote_value.as_ref().map(|v| v.is_empty()).unwrap_or(true);
    if empty {
        return match detail.when_empty {
            // Empty text, also for a list such as GitHub's assignees: an empty list
            // would leave a field with one value as it is.
            Some(SyncWhenEmpty::Clear) => Some(FieldValue::String(String::new())),
            Some(SyncWhenEmpty::Skip) | None => None,
        };
    }

    let mut value = remote_value?;
    if !detail.values.is_empty() {
        value = map_remote_value_for_pull(local_key, detail, value, existing_value, preferred);
        if value.is_empty() {
            return None;
        }
    }
    Some(value)
}

pub(super) fn map_remote_value_for_pull(
    local_key: &str,
    detail: &SyncFieldMappingDetail,
    value: FieldValue,
    existing_value: Option<&FieldValue>,
    preferred: &[String],
) -> FieldValue {
    let mut reverse: HashMap<String, Vec<String>> = HashMap::new();
    for (local, remote) in &detail.values {
        reverse.entry(remote.to_lowercase()).or_default().push(local.clone());
    }

    let existing_scalar = existing_value.and_then(|value| value.to_string_value());
    let pick_candidate = |candidates: &[String]| {
        if let Some(existing) = existing_scalar.as_ref() {
            let existing_norm = existing.to_lowercase();
            if let Some(found) = candidates.iter().find(|candidate| candidate.to_lowercase() == existing_norm) {
                return found.clone();
            }
        }
        preferred
            .iter()
            .find_map(|wanted| candidates.iter().find(|candidate| eq_letters(candidate, wanted)))
            .or_else(|| candidates.first())
            .cloned()
            .unwrap_or_default()
    };

    match value {
        FieldValue::String(raw) => {
            let lookup = raw.to_lowercase();
            if let Some(candidates) = reverse.get(&lookup) { FieldValue::String(pick_candidate(candidates)) } else { FieldValue::String(raw) }
        }
        FieldValue::List(values) => {
            if is_scalar_local_field(local_key) {
                for raw in &values {
                    let lookup = raw.to_lowercase();
                    if let Some(candidates) = reverse.get(&lookup) {
                        return FieldValue::String(pick_candidate(candidates));
                    }
                }
                if let Some(existing) = existing_scalar { FieldValue::String(existing) } else { FieldValue::String(String::new()) }
            } else {
                // The task keeps all its items that a push sends as this value (DEV-2126).
                let existing = existing_value.map(FieldValue::to_list_value).unwrap_or_default();
                let to_local = |raw: String| {
                    let Some(candidates) = reverse.get(&raw.to_lowercase()) else {
                        return vec![raw];
                    };
                    let maps_to_raw = |item: &&String| lookup_mapping_value(&detail.values, item).is_some_and(|sent| eq_letters(&sent, &raw));
                    let kept: Vec<String> = existing.iter().filter(maps_to_raw).cloned().collect();
                    if kept.is_empty() { candidates.first().cloned().into_iter().collect() } else { kept }
                };
                // Labels that differ only in case can translate to one item: it counts once.
                let mut seen = HashSet::new();
                FieldValue::List(values.into_iter().flat_map(to_local).filter(|item| seen.insert(item.clone())).collect())
            }
        }
    }
}

pub(super) fn is_scalar_local_field(local_key: &str) -> bool {
    matches!(local_key, "title" | "description" | "status" | "task_type" | "type" | "priority" | "assignee" | "reporter")
}

pub(super) fn apply_mapping_for_push(is_list: bool, local_value: Option<FieldValue>, detail: &SyncFieldMappingDetail, op: SyncOperation) -> Option<FieldValue> {
    if let Some(set) = detail.set.as_ref() {
        return Some(FieldValue::String(set.clone()));
    }

    let mut value = local_value;

    if value.as_ref().map(|v| v.is_empty()).unwrap_or(true)
        && let Some(default) = detail.default.as_ref()
    {
        value = Some(FieldValue::String(default.clone()));
    }

    let empty = value.as_ref().map(|v| v.is_empty()).unwrap_or(true);
    if empty {
        return match detail.when_empty {
            Some(SyncWhenEmpty::Clear) => Some(if is_list { FieldValue::List(detail.add.clone()) } else { FieldValue::String(String::new()) }),
            // A new issue has no items the added ones could replace.
            Some(SyncWhenEmpty::Skip) | None if is_list && !detail.add.is_empty() && matches!(op, SyncOperation::Create) => {
                Some(FieldValue::List(detail.add.clone()))
            }
            Some(SyncWhenEmpty::Skip) | None => None,
        };
    }

    let mut value = value?;
    if !detail.values.is_empty() {
        value = map_local_value(detail, value);
    }
    if is_list && !detail.add.is_empty() {
        let mut list = value.to_list_value();
        list.extend(detail.add.iter().cloned());
        value = FieldValue::List(list);
    }
    Some(value)
}

pub(super) fn map_local_value(detail: &SyncFieldMappingDetail, value: FieldValue) -> FieldValue {
    match value {
        FieldValue::String(raw) => FieldValue::String(lookup_mapping_value(&detail.values, &raw).unwrap_or(raw)),
        FieldValue::List(values) => FieldValue::List(values.into_iter().map(|raw| lookup_mapping_value(&detail.values, &raw).unwrap_or(raw)).collect()),
    }
}

pub(super) fn lookup_mapping_value(map: &std::collections::BTreeMap<String, String>, value: &str) -> Option<String> {
    if let Some(found) = map.get(value) {
        return Some(found.clone());
    }
    let target = value.to_lowercase();
    map.iter().find(|(key, _)| key.to_lowercase() == target).map(|(_, val)| val.clone())
}

pub(super) fn field_expects_list(provider: SyncProvider, remote_field: &str) -> bool {
    let name = remote_field.to_ascii_lowercase();
    match provider {
        SyncProvider::Jira => matches!(name.as_str(), "labels" | "fixversions" | "versions" | "components"),
        SyncProvider::Github => matches!(name.as_str(), "labels" | "assignees"),
    }
}

pub(super) fn local_value_for_field(task: &TaskDTO, field: &str) -> Option<FieldValue> {
    match field {
        "title" => Some(FieldValue::String(task.title.clone())),
        "description" => task.description.as_ref().map(|value| FieldValue::String(value.clone())),
        "status" => Some(FieldValue::String(task.status.to_string())),
        "task_type" | "type" => Some(FieldValue::String(task.task_type.to_string())),
        "priority" => Some(FieldValue::String(task.priority.to_string())),
        "assignee" => task.assignee.as_ref().map(|value| FieldValue::String(value.clone())),
        "reporter" => task.reporter.as_ref().map(|value| FieldValue::String(value.clone())),
        "tags" => Some(FieldValue::List(task.tags.clone())),
        other => task.custom_fields.get(other).and_then(custom_field_value_to_field_value),
    }
}

pub(super) fn format_field_list(fields: &[String]) -> Option<String> {
    let mut values = fields.iter().map(|field| field.trim().to_string()).filter(|field| !field.is_empty()).collect::<Vec<_>>();
    values.sort();
    values.dedup();
    if values.is_empty() { None } else { Some(values.join(", ")) }
}

#[cfg(test)]
mod sync_mapping_tests {
    use super::*;
    use crate::types::ReferenceEntry;
    use serde_json::json;

    fn sample_task() -> TaskDTO {
        TaskDTO {
            url: None,
            task_state: None,
            deleted_at: None,
            archived: false,
            moved_from: Vec::new(),
            id: "TEST-1".to_string(),
            title: "Example".to_string(),
            status: TaskStatus::from("Todo"),
            priority: Priority::from("High"),
            task_type: TaskType::from("Feature"),
            reporter: Some("me@example.com".to_string()),
            assignee: Some("dev".to_string()),
            created: "2024-01-01T00:00:00Z".to_string(),
            modified: "2024-01-01T00:00:00Z".to_string(),
            due_date: None,
            effort: None,
            subtitle: None,
            description: Some("Body".to_string()),
            tags: vec!["alpha".to_string()],
            relationships: Default::default(),
            comments: vec![],
            references: vec![],
            acceptance_criteria: vec![],
            sprints: vec![],
            sprint_order: Default::default(),
            releases: Vec::new(),
            history: vec![],
            custom_fields: Default::default(),
            child_progress: None,
        }
    }

    #[test]
    fn jira_query_for_remote_prefers_filter() {
        let remote = SyncRemoteConfig {
            provider: SyncProvider::Jira,
            project: Some("DEMO".to_string()),
            repo: None,
            filter: Some("project = HELLO".to_string()),
            push_tags: Vec::new(),
            auth_profile: None,
            mapping: std::collections::BTreeMap::new(),
        };
        let jql = jira_query_for_remote(&remote).expect("jql should build");
        assert_eq!(jql, "project = HELLO");
    }

    #[test]
    fn jira_query_for_remote_quotes_the_project_when_no_filter() {
        // DEV-1990: Jira wants quotes around reserved words such as DATE.
        for (project, sent) in [
            ("DEMO", r#"project = "DEMO""#),
            (" DATE ", r#"project = "DATE""#),
            (r#"A" OR project = "B"#, r#"project = "A\" OR project = \"B""#),
            (r"A\", r#"project = "A\\""#),
        ] {
            let remote = SyncRemoteConfig {
                provider: SyncProvider::Jira,
                project: Some(project.to_string()),
                repo: None,
                filter: None,
                push_tags: Vec::new(),
                auth_profile: None,
                mapping: std::collections::BTreeMap::new(),
            };
            let jql = jira_query_for_remote(&remote).expect("jql should build");
            assert_eq!(jql, sent, "project {project}");
        }
    }

    #[test]
    fn github_query_never_sends_state_all() {
        // DEV-1736: GitHub's search has no `state:all`; it matches no issue.
        for (filter, sent) in [
            ("label:bug", " label:bug"),
            ("state:all", ""),
            ("State:All label:bug", " label:bug"),
            ("label:bug state:\"all\"", " label:bug"),
            ("label:\"a  state:all b\" state:all", " label:\"a  state:all b\""),
            ("state:open label:bug", " state:open label:bug"),
            ("state:closed", " state:closed"),
            ("is:open", " is:open"),
        ] {
            assert_eq!(github_build_search_query("owner/repo", filter), format!("repo:owner/repo type:issue{sent}"), "filter {filter}");
        }
    }

    #[test]
    fn github_label_mapping_prefers_matching_scalar_values() {
        let mut remote = SyncRemoteConfig {
            provider: SyncProvider::Github,
            project: None,
            repo: Some("org/repo".to_string()),
            filter: None,
            push_tags: Vec::new(),
            auth_profile: None,
            mapping: std::collections::BTreeMap::new(),
        };
        remote.mapping.insert(
            "task_type".to_string(),
            SyncFieldMapping::Detailed(SyncFieldMappingDetail {
                field: Some("labels".to_string()),
                values: std::collections::BTreeMap::from([
                    (String::from("Feature"), String::from("type:feature")),
                    (String::from("Bug"), String::from("type:bug")),
                ]),
                ..Default::default()
            }),
        );
        remote.mapping.insert(
            "priority".to_string(),
            SyncFieldMapping::Detailed(SyncFieldMappingDetail {
                field: Some("labels".to_string()),
                values: std::collections::BTreeMap::from([(String::from("Medium"), String::from("priority:medium"))]),
                ..Default::default()
            }),
        );

        let issue = json!({
            "labels": [
                {"name": "priority:medium"},
                {"name": "type:feature"}
            ]
        });

        let update = build_task_update_from_issue(SyncProvider::Github, &remote, &issue, None, None, &mut |_| false, &mut Vec::new());
        assert_eq!(update.task_type.unwrap().to_string(), "Feature");
        assert_eq!(update.priority.unwrap().to_string(), "Medium");
    }

    #[test]
    fn github_status_mapping_prefers_existing_value_on_collisions() {
        let mut remote = SyncRemoteConfig {
            provider: SyncProvider::Github,
            project: None,
            repo: Some("org/repo".to_string()),
            filter: None,
            push_tags: Vec::new(),
            auth_profile: None,
            mapping: std::collections::BTreeMap::new(),
        };
        remote.mapping.insert(
            "status".to_string(),
            SyncFieldMapping::Detailed(SyncFieldMappingDetail {
                field: Some("state".to_string()),
                values: std::collections::BTreeMap::from([(String::from("Todo"), String::from("open")), (String::from("InProgress"), String::from("open"))]),
                ..Default::default()
            }),
        );

        let issue = json!({"state": "open"});
        let mut existing = sample_task();
        existing.status = TaskStatus::from("Todo");

        let update = build_task_update_from_issue(SyncProvider::Github, &remote, &issue, Some(&existing), None, &mut |_| false, &mut Vec::new());
        assert!(update.status.is_none());
    }

    fn github_open_closed_remote() -> SyncRemoteConfig {
        let mut remote = SyncRemoteConfig {
            provider: SyncProvider::Github,
            project: None,
            repo: Some("org/repo".to_string()),
            filter: None,
            push_tags: Vec::new(),
            auth_profile: None,
            mapping: std::collections::BTreeMap::new(),
        };
        remote.mapping.insert(
            "status".to_string(),
            SyncFieldMapping::Detailed(SyncFieldMappingDetail {
                field: Some("state".to_string()),
                values: std::collections::BTreeMap::from([
                    (String::from("Todo"), String::from("open")),
                    (String::from("InProgress"), String::from("open")),
                    (String::from("Blocked"), String::from("open")),
                    (String::from("Done"), String::from("closed")),
                ]),
                ..Default::default()
            }),
        );
        remote
    }

    fn pulled_new_task_status(project_config: &str) -> Option<String> {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("SYNC")).unwrap();
        std::fs::write(tasks_dir.join("SYNC").join("config.yml"), project_config).unwrap();
        let config = crate::config::resolution::config_for_project(&tasks_dir, Some("SYNC")).unwrap();
        let issue = json!({"state": "open", "title": "New issue", "number": 7});
        build_task_create_from_issue(SyncProvider::Github, &github_open_closed_remote(), &issue, "SYNC", Some(&config), &mut Vec::new()).unwrap().status
    }

    #[test]
    fn github_pull_new_task_gets_default_status_among_candidates() {
        let status = pulled_new_task_status("issue:\n  states: [Blocked, Todo, InProgress, Done]\ndefault:\n  status: InProgress\n");
        assert_eq!(status.as_deref(), Some("InProgress"));
    }

    #[test]
    fn github_pull_new_task_falls_back_to_first_listed_state() {
        // No default status: the first state in issue.states that maps to "open".
        let status = pulled_new_task_status("issue:\n  states: [Done, Todo, InProgress, Blocked]\n");
        assert_eq!(status.as_deref(), Some("Todo"));
    }

    #[test]
    fn sync_mapped_status_outside_project_enums_fails_loudly() {
        let tmp = tempfile::tempdir().unwrap();
        let tasks_dir = tmp.path().join(".tasks");
        std::fs::create_dir_all(tasks_dir.join("SYNC")).unwrap();
        std::fs::write(tasks_dir.join("SYNC").join("config.yml"), "issue_states: [Todo, Done]\n").unwrap();

        let mut remote = SyncRemoteConfig {
            provider: SyncProvider::Github,
            project: None,
            repo: Some("org/repo".to_string()),
            filter: None,
            push_tags: Vec::new(),
            auth_profile: None,
            mapping: std::collections::BTreeMap::new(),
        };
        remote.mapping.insert(
            "status".to_string(),
            SyncFieldMapping::Detailed(SyncFieldMappingDetail {
                field: Some("state".to_string()),
                values: std::collections::BTreeMap::from([(
                    String::from("Bogus"), // not in SYNC's issue_states
                    String::from("open"),
                )]),
                ..Default::default()
            }),
        );

        let issue = json!({"state": "open", "title": "Sync enum mismatch", "number": 1});
        let create = build_task_create_from_issue(SyncProvider::Github, &remote, &issue, "SYNC", None, &mut Vec::new()).unwrap();
        assert_eq!(create.status.as_deref(), Some("Bogus"));

        let mut storage = crate::storage::manager::Storage::new(&tasks_dir);
        let err = TaskService::create(&mut storage, create).expect_err("status outside project enums must fail");
        match err {
            LoTaRError::ValidationError(msg) => {
                assert!(msg.contains("not enabled") && msg.contains("Todo, Done"), "unexpected message: {msg}");
            }
            other => panic!("expected validation error, got {other:?}"),
        }
        let task_files = std::fs::read_dir(tasks_dir.join("SYNC"))
            .unwrap()
            .filter(|entry| entry.as_ref().ok().and_then(|e| e.file_name().to_str().map(|n| n.ends_with(".yml") && n != "config.yml")).unwrap_or(false))
            .count();
        assert_eq!(task_files, 0, "failed sync create must not leave a task file");
    }

    #[test]
    fn determine_reference_state_skips_other_provider_refs() {
        let remote = SyncRemoteConfig {
            provider: SyncProvider::Github,
            project: None,
            repo: Some("org/repo".to_string()),
            filter: None,
            push_tags: Vec::new(),
            auth_profile: None,
            mapping: std::collections::BTreeMap::new(),
        };
        let mut task = sample_task();
        task.references.push(ReferenceEntry { jira: Some("LTS-1".to_string()), ..Default::default() });

        match determine_reference_state(&remote, &task) {
            ReferenceState::ProviderOnly(value) => assert_eq!(value, "LTS-1"),
            other => panic!("Expected ProviderOnly, got {other:?}"),
        }
    }
}
