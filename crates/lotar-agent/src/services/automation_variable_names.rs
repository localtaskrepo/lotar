//! Warns about a `${{...}}` name in a rule's action that no event provides
//! (DEV-2382). It becomes empty text, which in `set: { description: ... }`
//! deletes the ticket's description.
use crate::automation::template::{ListKey, TASK_PREFIXES, list_names, variable_names, variables_in, variables_in_shell};
use crate::automation::types::{AutomationAction, AutomationFile, AutomationNotify, AutomationRunAction};
use crate::config::types::ResolvedConfig;
use crate::config::validation::errors::{ValidationError, ValidationResult};
use crate::services::automation_condition_names::{Scope, nearest};
use crate::services::automation_service::{SetPlan, expand_comment, expand_tag_action};
use crate::utils::fields::is_reserved_field;
use crate::utils::text_search::typo_distance;
use std::cell::LazyCell;
use std::collections::BTreeSet;

/// Add a warning for each unknown variable of the rules in `file`.
pub(crate) fn warn_unknown_variables<'a>(
    scope: &LazyCell<Scope<'a>, impl FnOnce() -> Scope<'a>>,
    file: &AutomationFile,
    config: &ResolvedConfig,
    result: &mut ValidationResult,
) {
    for (index, rule) in file.automation.rules().iter().enumerate() {
        let name = rule.name.clone().unwrap_or_else(|| format!("Rule {}", index + 1));
        for (event, action) in rule.on.by_event() {
            for key in action_variables(action, config) {
                if let Some(problem) = problem(&key, scope) {
                    result.add_error(ValidationError::warning(Some("automation".to_string()), format!("Rule '{name}' ({event}): {problem}")));
                }
            }
        }
    }
}

/// The variables in the values of `action` that a run fills in.
fn action_variables(action: &AutomationAction, config: &ResolvedConfig) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut read = |text: &str| {
        found.extend(variables_in(text));
        String::new()
    };
    if let Some(set) = action.set.as_ref() {
        SetPlan::parse(set, config, &mut read);
    }
    for change in [&action.add, &action.remove].into_iter().flatten() {
        expand_tag_action(change, &mut read);
    }
    if let Some(comment) = action.comment.as_ref() {
        expand_comment(comment, &mut read);
    }
    if let Some((title, body)) = action.notify.as_ref().map(AutomationNotify::parts) {
        read(title);
        read(body);
    }
    let agent = action.agent.iter().flat_map(|agent| [&agent.model, &agent.effort, &agent.provider, &agent.prompt, &agent.thread_name]);
    let texts = [&action.note, &action.refuse].into_iter().chain(agent).flatten().chain(action.tell_agent.iter().map(|tell| &tell.message));
    for text in texts {
        read(text);
    }
    match action.run.as_ref() {
        Some(AutomationRunAction::Shell(script)) => found.extend(variables_in_shell(script)),
        Some(AutomationRunAction::Command(run)) => {
            for text in [&run.command].into_iter().chain(&run.args).chain(run.env.values()).chain(&run.cwd) {
                read(text);
            }
        }
        None => {}
    }
    found
}

/// What is wrong with the variable `key`, if anything.
fn problem<'a>(key: &str, scope: &LazyCell<Scope<'a>, impl FnOnce() -> Scope<'a>>) -> Option<String> {
    let (what, closest) = match key.split_once(".field:") {
        Some((prefix, name)) if TASK_PREFIXES.contains(&prefix) => {
            if scope.allows(name) {
                return None;
            }
            ("names a custom field that isn't declared", scope.closest_declared(name).map(|name| format!("{prefix}.field:{name}")))
        }
        Some((prefix, name)) => {
            let prefix = TASK_PREFIXES.into_iter().find(|known| typo_distance(prefix, known).is_some());
            (NO_VARIABLE, prefix.map(|prefix| format!("{prefix}.field:{name}")))
        }
        None if is_known(key) => return None,
        None => (NO_VARIABLE, custom_field(key, scope).or_else(|| closest_variable(key))),
    };
    let hint = closest.map(|closest| format!("; did you mean '${{{{{closest}}}}}'?")).unwrap_or_default();
    Some(format!("'${{{{{key}}}}}' {what}, so it becomes empty text{hint}"))
}

const NO_VARIABLE: &str = "is no variable any event provides";

fn is_known(key: &str) -> bool {
    if variable_names().any(|name| name == key) {
        return true;
    }
    ListKey::parse(key).is_some_and(|key| {
        key.selection().is_some() && list_names().any(|(name, fields)| name == key.list && key.field.is_none_or(|field| fields.contains(&field)))
    })
}

/// The variable `key` most likely means, if any is close.
fn closest_variable(key: &str) -> Option<String> {
    let Some(written) = ListKey::parse(key) else {
        // A list without its selector is no variable, unless it has a plain form too.
        return closest(key, variable_names()).or_else(|| closest(key, list_names().map(|(name, _)| name)).map(|list| format!("{list}[*]")));
    };
    let Some(list) = closest(written.list, list_names().map(|(name, _)| name)) else {
        // `ticket.title[0]`: a plain value takes no selector.
        return closest(written.list, variable_names()).filter(|_| written.field.is_none());
    };
    let selector = if written.selection().is_some() { written.selector } else { "*" };
    let Some(field) = written.field else {
        return Some(format!("{list}[{selector}]"));
    };
    let (_, fields) = list_names().find(|(name, _)| *name == list)?;
    let (_, field) = nearest(field, fields.iter().copied())?;
    Some(format!("{list}[{selector}].{field}"))
}

/// `ticket.area` for the declared custom field `area`.
fn custom_field<'a>(key: &str, scope: &LazyCell<Scope<'a>, impl FnOnce() -> Scope<'a>>) -> Option<String> {
    let (prefix, name) = key.split_once('.')?;
    (TASK_PREFIXES.contains(&prefix) && scope.is_declared(name)).then(|| format!("{prefix}.field:{name}"))
}

/// The one of `names` that `key` is another spelling of (`ticket.due`,
/// `ticket.parent`, `title`), else the one it is likely a typo of.
fn closest(key: &str, names: impl Iterator<Item = String>) -> Option<String> {
    let names: Vec<String> = names.collect();
    let (prefix, name) = key.split_once('.').unwrap_or((TASK_PREFIXES[0], key));
    let name = is_reserved_field(name).unwrap_or(name);
    let spelled = [format!("{prefix}.{name}"), format!("{prefix}.relationships.{name}")];
    let spelled = spelled.into_iter().find(|spelled| names.contains(spelled));
    // Two mistakes in a name of two or three letters make it another name.
    spelled.or_else(|| {
        nearest(key, names.iter().map(String::as_str)).filter(|(distance, _)| distance * 2 <= name.chars().count()).map(|(_, name)| name.to_string())
    })
}
