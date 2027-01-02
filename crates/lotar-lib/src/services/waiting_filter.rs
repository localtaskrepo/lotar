//! `notifications.waiting_filter` (DEV-2571): which waiting tickets are announced, as a query in the language of
//! `lotar list`. Only the notifications read it.

use super::filter_hints::{OPERATOR_ADVICE, PARENTHESES_PROBLEM, declared_fields, filter_advice};
use crate::config::candidate::ConfigScope;
use crate::config::operations::canonicalize_field_name;
use crate::config::persistence::load_project_config_from_dir;
use crate::config::resolution::{config_for_project, get_project_config};
use crate::config::types::ResolvedConfig;
use crate::config::validation::errors::{ValidationError, ValidationResult};
use crate::services::task_list::{TaskQuery, TaskQueryInput};
use crate::storage::transaction::MultiFileTransaction;
use crate::utils::search_syntax::{self, empty_filters, has_parenthesized_filter, operator_between_filters, undeclared_fields, unknown_keys};
use std::path::Path;

const FIELD: &str = "notifications.waiting_filter";

/// The filter in effect; a blank one is none.
pub fn configured(config: &ResolvedConfig) -> Option<&str> {
    config.notifications_waiting_filter.as_deref().map(str::trim).filter(|text| !text.is_empty())
}

/// The query `text` stands for among the tickets of `project`, whose configuration is `config`; else what is wrong with
/// it. Stricter than `lotar list`: a word that looks like a filter, an
/// operator or a group but is none would keep every ticket quiet.
pub fn resolve(text: &str, config: &ResolvedConfig, project: Option<&str>, tasks_root: &Path) -> Result<TaskQuery, String> {
    let declared = declared_fields(&[config]);
    if let Some(unknown) = unknown_keys(text, &declared).first() {
        return Err(format!("\"{}:\" is no filter. {}", unknown.key, filter_advice(unknown)));
    }
    if let Some(filter) = empty_filters(text).first() {
        return Err(format!("\"{}:\" has no value. Write the value right after the colon.", filter.key));
    }
    if let Some(unknown) = undeclared_fields(text, &declared).first() {
        return Err(format!("\"{}\" is no filter and no field in custom.fields. {}", unknown.key, filter_advice(unknown)));
    }
    if has_parenthesized_filter(text) {
        return Err(format!("{PARENTHESES_PROBLEM} {OPERATOR_ADVICE}"));
    }
    if let Some(operator) = operator_between_filters(text) {
        return Err(format!("\"{operator}\" between filters is search text. {OPERATOR_ADVICE}"));
    }
    let mut input = TaskQueryInput::default();
    input.add_search(&search_syntax::parse(text)).map_err(|err| err.to_string())?;
    input.require_project(tasks_root)?;
    input.project = input.project.or_else(|| project.map(str::to_string));
    input.resolve(config, tasks_root).map_err(|err| err.to_string())
}

/// What `config validate` and `verify` say about the filter of `project`, or of the global configuration.
pub fn validate(config: &ResolvedConfig, project: Option<&str>, tasks_root: &Path) -> ValidationResult {
    let mut result = ValidationResult::new();
    let Some(text) = configured(config) else {
        return result;
    };
    let in_effect = |_: &str, config: &ResolvedConfig| configured(config) == Some(text);
    if let Some(message) = problem(text, config, project, tasks_root, in_effect) {
        result.add_error(ValidationError::error(Some(FIELD.to_string()), message));
    }
    result
}

/// What `config set` warns about when `entries` set the filter in `scope` to one that can't be used. It reads the saved
/// configuration with the new filter put in, so a dry run gets the same answer as the write.
pub fn set_warning<'a>(mut entries: impl Iterator<Item = (&'a str, &'a str)>, scope: &ConfigScope, tasks_root: &Path) -> Option<ValidationError> {
    let is_global = matches!(scope, ConfigScope::Global);
    let (_, value) = entries.find(|(field, _)| canonicalize_field_name(field, is_global).is_ok_and(|name| name == "notifications_waiting_filter"))?;
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    let project = match scope {
        ConfigScope::Global => None,
        ConfigScope::Project(prefix) => Some(prefix.as_str()),
    };
    let config = config_for_project(tasks_root, project).ok()?;
    let inherits = |project: &str, _: &ResolvedConfig| {
        load_project_config_from_dir(project, tasks_root)
            .is_ok_and(|config| config.notifications_waiting_filter.as_deref().is_none_or(|own| own.trim() == text))
    };
    problem(text, &config, project, tasks_root, inherits).map(|message| ValidationError::warning(Some(FIELD.to_string()), message))
}

/// Why `text` can't be used. The global filter may name a status or field that only projects have: it is fine when it
/// works in one that `uses` it.
fn problem(text: &str, config: &ResolvedConfig, project: Option<&str>, tasks_root: &Path, uses: impl Fn(&str, &ResolvedConfig) -> bool) -> Option<String> {
    let problem = resolve(text, config, project, tasks_root).err()?;
    let works_in = |project: &String| {
        get_project_config(config, project, tasks_root).is_ok_and(|config| uses(project, &config) && resolve(text, &config, Some(project), tasks_root).is_ok())
    };
    if project.is_none() && MultiFileTransaction::project_prefixes(tasks_root).unwrap_or_default().iter().any(works_in) {
        return None;
    }
    Some(format!("'{text}' can't be used, so every ticket that starts waiting is announced: {problem}"))
}
