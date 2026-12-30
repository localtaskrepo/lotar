//! Mistakes inside a sync remote's `mapping`: a push or pull skips over them
//! without a word (DEV-2052). They depend on the project's statuses, types,
//! priorities and custom fields, so a shared remote is checked once per project.

use super::errors::{ValidationError, ValidationResult};
use crate::config::types::{ResolvedConfig, SyncFieldMapping, SyncProvider, SyncRemoteConfig};
use crate::types::eq_letters;
use crate::utils::custom_fields::{FINDING_BUNDLE_FIELD, FINDING_FIELD, FINDING_SEEN_FIELD};
use crate::utils::text_search::typo_distance;

/// The local fields a sync reads and writes, besides custom fields.
const LOCAL_FIELDS: &[&str] = &["title", "description", "status", "priority", "type", "task_type", "assignee", "reporter", "tags"];

/// The states a GitHub issue can have.
const GITHUB_STATES: &[&str] = &["open", "closed"];

/// Warnings for the mappings of every remote `config` has, inherited ones included.
pub fn validate_sync_mappings(config: &ResolvedConfig) -> ValidationResult {
    let mut result = ValidationResult::new();
    for (name, remote) in &config.remotes {
        result.merge(validate_sync_mapping(name, remote, config));
    }
    result
}

/// Warnings for one remote's mapping, in the project `config` belongs to.
pub fn validate_sync_mapping(name: &str, remote: &SyncRemoteConfig, config: &ResolvedConfig) -> ValidationResult {
    let mut result = ValidationResult::new();
    let mut warn = |path: String, message: String| result.add_error(ValidationError::warning(Some(path), message));

    for (local, mapping) in &remote.mapping {
        let path = format!("remotes.{}.mapping.{local}", name.trim());
        if let Some(message) = unknown_local_field(local, config) {
            warn(path.clone(), message);
        }
        let SyncFieldMapping::Detailed(detail) = mapping else {
            continue;
        };

        if let Some((kind, names)) = configured_names(local, config) {
            for value in detail.values.keys().filter(|value| !names.iter().any(|name| eq_letters(name, value))) {
                let hint = did_you_mean(value, names.iter().map(String::as_str));
                warn(format!("{path}.values.{value}"), format!("this project has no {kind} '{value}'{hint}"));
            }
        }

        let target = detail.field.as_deref().unwrap_or(local);
        // GitHub's `status` is another name for `state`.
        if remote.provider == SyncProvider::Github && ["state", "status"].iter().any(|state| target.eq_ignore_ascii_case(state)) {
            let mut check = |key: String, state: &str| {
                if !GITHUB_STATES.iter().any(|known| known.eq_ignore_ascii_case(state.trim())) {
                    warn(format!("{path}.{key}"), format!("a GitHub issue has no state '{state}', only 'open' and 'closed'"));
                }
            };
            for (value, state) in &detail.values {
                check(format!("values.{value}"), state);
            }
            if let Some(set) = &detail.set {
                check("set".to_string(), set);
            }
            // `values` translates a default it lists.
            if let Some(default) = detail.default.as_ref().filter(|default| !detail.values.keys().any(|value| eq_letters(value, default))) {
                check("default".to_string(), default);
            }
        }
    }
    result
}

/// What is wrong with a mapping key that names no local field. A sync matches
/// the names with their letter case. A project that allows any custom field
/// only gets a warning for a name close to a known one.
fn unknown_local_field(local: &str, config: &ResolvedConfig) -> Option<String> {
    let any_allowed = config.custom_fields.has_wildcard();
    let own = [FINDING_FIELD, FINDING_SEEN_FIELD, FINDING_BUNDLE_FIELD];
    let declared = config.custom_fields.values.iter().map(String::as_str).filter(|name| *name != "*");
    let typed = config.custom_field_properties.keys().map(String::as_str).filter(|_| any_allowed);
    let known: Vec<&str> = LOCAL_FIELDS.iter().copied().chain(declared).chain(typed).collect();
    if known.contains(&local) || own.contains(&local) {
        return None;
    }
    let hint = did_you_mean(local, known);
    if any_allowed && hint.is_empty() {
        return None;
    }
    let what = if any_allowed { "a declared custom field" } else { "a custom field of this project" };
    Some(format!("'{local}' is neither a built-in field nor {what}{hint}"))
}

/// The names the project's config lists for a status, type or priority.
fn configured_names(local: &str, config: &ResolvedConfig) -> Option<(&'static str, Vec<String>)> {
    match local {
        "status" => Some(("status", config.issue_states.values.iter().map(ToString::to_string).collect())),
        "type" | "task_type" => Some(("type", config.issue_types.values.iter().map(ToString::to_string).collect())),
        "priority" => Some(("priority", config.issue_priorities.values.iter().map(ToString::to_string).collect())),
        _ => None,
    }
}

/// `; did you mean '<name>'?` for the nearest known name, or nothing.
fn did_you_mean<'a>(name: &str, known: impl IntoIterator<Item = &'a str>) -> String {
    let nearest = known.into_iter().filter_map(|known| Some((typo_distance(name, known)?, known))).min_by_key(|(distance, _)| *distance);
    nearest.map(|(_, known)| format!("; did you mean '{known}'?")).unwrap_or_default()
}
