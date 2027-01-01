//! `notifications.waiting_filter` (DEV-2571): which waiting tickets are announced, as a query in the language of
//! `lotar list`. Only the notifications read it.

use super::filter_hints::{declared_fields, filter_advice};
use crate::config::types::ResolvedConfig;
use crate::config::validation::errors::{ValidationError, ValidationResult};
use crate::services::task_list::{TaskQuery, TaskQueryInput};
use crate::utils::search_syntax::{self, empty_filters, undeclared_fields, unknown_keys};
use std::path::Path;

const FIELD: &str = "notifications.waiting_filter";

/// The filter in effect; a blank one is none.
pub fn configured(config: &ResolvedConfig) -> Option<&str> {
    config.notifications_waiting_filter.as_deref().map(str::trim).filter(|text| !text.is_empty())
}

/// The query `text` stands for among the tickets of `project`, whose configuration is `config`; else what is wrong with
/// it. Stricter than `lotar list`: a word that looks like a filter but is none would keep every ticket quiet.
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
    if let Err(problem) = resolve(text, config, project, tasks_root)
        && !(project.is_none() && works_in_a_project(text, config, tasks_root))
    {
        let message = format!("'{text}' can't be used, so every ticket that starts waiting is announced: {problem}");
        result.add_error(ValidationError::error(Some(FIELD.to_string()), message));
    }
    result
}

/// The global filter may name a status or field that only projects have.
fn works_in_a_project(text: &str, base: &ResolvedConfig, tasks_root: &Path) -> bool {
    let projects = crate::storage::transaction::MultiFileTransaction::project_prefixes(tasks_root).unwrap_or_default();
    projects.iter().any(|project| {
        crate::config::resolution::get_project_config(base, project, tasks_root)
            .is_ok_and(|config| configured(&config) == Some(text) && resolve(text, &config, Some(project), tasks_root).is_ok())
    })
}
