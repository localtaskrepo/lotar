use crate::config::types::ResolvedConfig;
use crate::types::{CustomFieldValue, CustomFields, custom_value_items};

/// The custom field that holds a ticket's finding key.
pub const FINDING_FIELD: &str = "finding";

/// The custom field with the date a finding was last reported without news.
pub const FINDING_SEEN_FIELD: &str = "finding_seen";

/// The custom field with a bundle ticket's `<bundle>:<YYYY-MM-DD>` (DEV-800).
pub const FINDING_BUNDLE_FIELD: &str = "finding_bundle";

/// Task types that can feed filter-value resolution (reserved or custom keys).
/// Implemented for `TaskDTO`, the shape every task query works on.
pub trait TaskFilterSource {
    /// Values for a reserved field ("assignee", "reporter", "type", "status",
    /// "priority", "tags"); `None` when the field is not recognized.
    fn reserved_field_values(&self, field: &str) -> Option<Vec<String>>;
    /// A custom field's value, by name ignoring case ([`find_value`]).
    fn custom_field(&self, name: &str) -> Option<&CustomFieldValue>;
}

impl TaskFilterSource for crate::api_types::TaskDTO {
    fn reserved_field_values(&self, field: &str) -> Option<Vec<String>> {
        match field {
            "assignee" => Some(vec![self.assignee.clone().unwrap_or_default()]),
            "reporter" => Some(vec![self.reporter.clone().unwrap_or_default()]),
            "type" => Some(vec![self.task_type.to_string()]),
            "status" => Some(vec![self.status.to_string()]),
            "priority" => Some(vec![self.priority.to_string()]),
            "tags" => Some(self.tags.clone()),
            _ => None,
        }
    }
    fn custom_field(&self, name: &str) -> Option<&CustomFieldValue> {
        find_value(&self.custom_fields, name)
    }
}

/// Resolve the comparison values for a reserved or custom filter key against a
/// task. Single source of truth for REST unknown-key filters, CLI search,
/// sprint selection, and stats grouping so `@`- and `field:`-handling cannot
/// drift between surfaces.
pub fn resolve_task_filter_values<T: TaskFilterSource>(id: &str, task: &T, key: &str, config: &ResolvedConfig) -> Option<Vec<String>> {
    let raw = key.trim();

    if let Some(canonical) = crate::utils::fields::is_reserved_field(raw) {
        if canonical == "project" {
            return Some(vec![crate::storage::TaskId::parse(id).map(|parsed| parsed.project).unwrap_or_default()]);
        }
        return task.reserved_field_values(canonical);
    }

    resolve_filter_name(raw, config).and_then(|name| task.custom_field(&name).map(custom_value_items))
}

/// Determine whether a `--where` key targets a custom field and return the
/// canonical field name if so.
pub fn resolve_filter_name(raw_key: &str, config: &ResolvedConfig) -> Option<String> {
    let trimmed = raw_key.trim();
    declared_name(trimmed, config).or_else(|| (!trimmed.is_empty() && config.custom_fields.has_wildcard()).then(|| trimmed.to_string()))
}

/// The custom field `raw_key` names: `field:<name>`, or the bare name of a
/// declared one. The `*` wildcard alone declares none, so a typo is caught.
pub fn declared_name(raw_key: &str, config: &ResolvedConfig) -> Option<String> {
    let trimmed = raw_key.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(idx) = trimmed.find(':') {
        let (prefix, rest) = trimmed.split_at(idx);
        if prefix.eq_ignore_ascii_case("field") {
            let name = rest.trim_start_matches(':').trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }

    // `finding` and `finding_seen` are LoTaR's own fields (DEV-317,
    // DEV-321), declared or not.
    if trimmed.eq_ignore_ascii_case(FINDING_FIELD)
        || trimmed.eq_ignore_ascii_case(FINDING_SEEN_FIELD)
        || trimmed.eq_ignore_ascii_case(FINDING_BUNDLE_FIELD)
        || config.custom_fields.values.iter().any(|value| value != "*" && value.eq_ignore_ascii_case(trimmed))
    {
        return Some(trimmed.to_string());
    }

    None
}

/// The strings a task's custom field holds, one per list item, for the
/// field with the provided name (case-insensitive lookup).
pub fn extract_value_strings<'a>(fields: impl IntoIterator<Item = (&'a String, &'a CustomFieldValue)>, name: &str) -> Option<Vec<String>> {
    find_value(fields, name).map(custom_value_items)
}

/// The number a custom field value holds, for totals and sorting: `10` and
/// `'10'` alike. `inf` and `NaN` are text.
pub fn finite_number(value: &str) -> Option<f64> {
    value.trim().parse::<f64>().ok().filter(|number| number.is_finite())
}

/// The entry for a custom field, by name ignoring case; the exact spelling
/// wins.
pub fn find_value<'a, V>(fields: impl IntoIterator<Item = (&'a String, &'a V)>, name: &str) -> Option<&'a V> {
    let mut other_case = None;
    for (key, value) in fields {
        if key == name {
            return Some(value);
        }
        if other_case.is_none() && key.eq_ignore_ascii_case(name) {
            other_case = Some(value);
        }
    }
    other_case
}

/// Set a task's custom field, under the spelling the task already has for it.
pub fn set_value(fields: &mut CustomFields, name: &str, value: CustomFieldValue) {
    let key = if fields.contains_key(name) { None } else { fields.keys().find(|key| key.eq_ignore_ascii_case(name)).cloned() };
    fields.insert(key.unwrap_or_else(|| name.to_string()), value);
}

/// The custom field name a filter or sort key names when that field holds
/// versions (DEV-373).
pub fn version_field_name(key: &str, config: &ResolvedConfig) -> Option<String> {
    if crate::utils::fields::is_reserved_field(key).is_some() {
        return None;
    }
    resolve_filter_name(key, config).filter(|name| config.custom_field_type(name) == crate::config::types::CustomFieldType::Version)
}

/// Canonicalize a custom field key for set membership checks.
pub fn canonicalize(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::{GlobalConfig, StringConfigField};
    use crate::types::{CustomFields, custom_value_string};

    fn config_with_fields(names: &[&str]) -> ResolvedConfig {
        let global =
            GlobalConfig { custom_fields: StringConfigField { values: names.iter().map(|value| value.to_string()).collect() }, ..GlobalConfig::default() };
        ResolvedConfig::from_global(global)
    }

    #[test]
    fn resolve_filter_name_accepts_prefix_and_declared_fields() {
        let config = config_with_fields(&["sprint", "release"]);
        assert_eq!(resolve_filter_name("field:sprint", &config), Some("sprint".into()));
        assert_eq!(resolve_filter_name("release", &config), Some("release".into()));
        assert_eq!(resolve_filter_name("  ", &config), None);
    }

    #[test]
    fn resolve_filter_name_uses_wildcard_when_allowed() {
        let config = config_with_fields(&["*"]);
        assert_eq!(resolve_filter_name("unknown", &config), Some("unknown".into()));
    }

    #[test]
    fn extract_value_strings_matches_case_insensitively() {
        let mut fields: CustomFields = CustomFields::new();
        fields.insert("Iteration".into(), custom_value_string("beta"));

        let direct = extract_value_strings(&fields, "Iteration").unwrap();
        assert_eq!(direct, vec!["beta".to_string()]);

        let case_insensitive = extract_value_strings(&fields, "iteration").unwrap();
        assert_eq!(case_insensitive, vec!["beta".to_string()]);
    }
}
