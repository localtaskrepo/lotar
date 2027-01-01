//! Warns about a condition name that is neither a condition field nor a
//! custom field the scope declares (DEV-1884). Such a condition never
//! matches, so under `not:` its rule acts on the tickets it should skip.
//! The same goes for a field `changes:` can't match (DEV-1895) and for an
//! `effort` value that is none (DEV-2148).
use crate::automation::types::{AutomationConditionGroup, AutomationFieldCondition, AutomationFile};
use crate::config::persistence::existing_projects;
use crate::config::resolution::config_for_project_strict;
use crate::config::types::ResolvedConfig;
use crate::config::validation::errors::{ValidationError, ValidationResult};
use crate::services::automation_matching::{CHANGE_FIELDS, condition_fields, is_change_field, is_effort_field, prefixed_custom_field};
use crate::services::automation_service::CheckedField;
use crate::services::automation_validation::is_configured;
use crate::storage::layout::ArchiveFilter;
use crate::storage::{TaskFilter, manager::Storage};
use crate::types::eq_letters;
use crate::utils::custom_fields::{FINDING_BUNDLE_FIELD, FINDING_FIELD, FINDING_SEEN_FIELD};
use crate::utils::effort::parse_effort;
use crate::utils::fields::is_reserved_field;
use crate::utils::text_search::typo_distance;
use std::cell::{LazyCell, OnceCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Add a warning for each unknown condition name and unreadable effort of the
/// rules in `file`.
pub(crate) fn warn_conditions_that_never_match<'a>(
    scope: &LazyCell<Scope<'a>, impl FnOnce() -> Scope<'a>>,
    file: &AutomationFile,
    result: &mut ValidationResult,
) {
    for (index, rule) in file.automation.rules().iter().enumerate() {
        let mut problems = BTreeSet::new();
        if let Some(group) = rule.when.as_ref() {
            scope.check_group(group, &mut problems);
        }
        let name = rule.name.clone().unwrap_or_else(|| format!("Rule {}", index + 1));
        for problem in problems {
            result.add_error(ValidationError::warning(Some("automation".to_string()), format!("Rule '{name}': {problem}")));
        }
    }
}

/// The custom fields, statuses, priorities and types the rules of a scope can name.
pub(crate) struct Scope<'a> {
    project: Option<&'a str>,
    /// The task folders whose tickets the rules run for.
    folders: Vec<PathBuf>,
    /// The custom fields declared there, as they are spelled.
    declared: BTreeSet<String>,
    /// Any other name may be a custom field too: a project allows any, or
    /// not every project's config is known.
    open: bool,
    /// The custom fields the tickets have, in lowercase; read when needed.
    used: OnceCell<BTreeSet<String>>,
    /// The readable configs of the projects and served folders a repository's rules also run for.
    others: Vec<ResolvedConfig>,
}

impl<'a> Scope<'a> {
    /// The scope of `project`'s rules, else of the repository's, which run for every project.
    pub(crate) fn new(tasks_dir: &Path, project: Option<&'a str>, config: &ResolvedConfig) -> Self {
        let own = [FINDING_FIELD, FINDING_SEEN_FIELD, FINDING_BUNDLE_FIELD].map(str::to_string);
        let mut scope =
            Self { project, folders: vec![tasks_dir.to_path_buf()], declared: BTreeSet::from(own), open: false, used: OnceCell::new(), others: Vec::new() };
        scope.declare(config);
        if project.is_some() {
            return scope;
        }
        // The other folders of an instance run its rules too.
        let served = crate::config::instance::other_served(tasks_dir);
        let serves = crate::config::persistence::load_global_config(Some(tasks_dir)).is_ok_and(|config| config.server_serve.is_some());
        scope.open |= serves && served.is_empty();
        for folder in &served {
            scope.declare_from(folder, None);
        }
        scope.folders.extend(served);
        for folder in scope.folders.clone() {
            for prefix in existing_projects(&folder) {
                scope.declare_from(&folder, Some(&prefix));
            }
        }
        scope
    }

    fn declare_from(&mut self, tasks_dir: &Path, project: Option<&str>) {
        match config_for_project_strict(tasks_dir, project) {
            Ok(config) => {
                self.declare(&config);
                self.others.push(config);
            }
            Err(_) => self.open = true,
        }
    }

    fn declare(&mut self, config: &ResolvedConfig) {
        self.open |= config.custom_fields.has_wildcard();
        self.declared.extend(config.custom_fields.values.iter().filter(|name| *name != "*").cloned());
    }

    /// Whether a project the scope's rules also run for lists `value` as a
    /// status, priority or type (DEV-2533). A config that can't be read lists none.
    pub(crate) fn lists(&self, field: CheckedField, value: &str) -> bool {
        self.others.iter().any(|config| is_configured(config, field, value))
    }

    fn check_group(&self, group: &AutomationConditionGroup, problems: &mut BTreeSet<String>) {
        for entry in group.all.iter().flatten().chain(group.any.iter().flatten()).chain(group.not.as_deref()).chain(group.current.as_deref()) {
            self.check_group(entry, problems);
        }
        let named = |name: &str| match prefixed_custom_field(name) {
            Some(custom) => self.custom_problem(custom),
            None => self.field_problem(name),
        };
        problems.extend(group.fields.keys().filter_map(|name| named(name)));
        let changes = group.changes.iter().flat_map(|changes| changes.keys());
        problems.extend(changes.filter_map(|name| self.change_problem(name).or_else(|| named(name))));
        problems.extend(group.custom_fields.keys().filter_map(|name| self.custom_problem(name)));
        let sides = group.changes.iter().flatten().flat_map(|(name, change)| change.from.iter().chain(&change.to).map(move |side| (name, side)));
        problems.extend(group.fields.iter().chain(sides).filter(|(name, _)| is_effort_field(name)).flat_map(|(_, condition)| effort_problems(condition)));
    }

    /// What is wrong with `name` where a condition field or a custom field can stand.
    fn field_problem(&self, name: &str) -> Option<String> {
        if is_condition_field(name) || self.is_declared(name) {
            return None;
        }
        if self.open && (closest_field(name).is_none() || self.is_used(name)) {
            return None;
        }
        let names = condition_fields().chain(self.declared.iter().map(String::as_str));
        let hint = reserved_field(name).or_else(|| closest(name, names)).map(|closest| format!("; did you mean '{closest}'?")).unwrap_or_default();
        let what = if self.open {
            "not a condition field, and no ticket has a custom field of that name"
        } else {
            "neither a condition field nor a declared custom field"
        };
        Some(format!("'{name}' is {what}, so the condition never matches{hint}"))
    }

    /// What is wrong with a built-in `name` under `changes:`, which takes only some.
    fn change_problem(&self, name: &str) -> Option<String> {
        let reserved = is_reserved_field(name);
        let built_in = reserved.is_some() || is_condition_field(name);
        // `due` gets the hint `due_date` instead.
        if !built_in || is_change_field(reserved.unwrap_or(name)) || (reserved.is_none() && self.is_used_custom(name)) {
            return None;
        }
        Some(format!("changes: can't match '{name}', so the condition never matches; it takes {} and custom fields", CHANGE_FIELDS.join(", ")))
    }

    /// Whether `name` is a custom field here: declared, or allowed and on a ticket.
    fn is_used_custom(&self, name: &str) -> bool {
        self.is_declared(name) || (self.open && self.is_used(name))
    }

    /// What is wrong with `name` where only a custom field can stand.
    fn custom_problem(&self, name: &str) -> Option<String> {
        if self.is_declared(name) {
            return None;
        }
        // A project that allows any field can have one named `sprint`, but none named `tags`.
        let possible = is_condition_field(name) && is_reserved_field(name).is_none();
        let field = closest_field(name);
        if self.open && (possible || field.is_none() || self.is_used(name)) {
            return None;
        }
        let declared = if is_condition_field(name) { None } else { closest(name, self.declared.iter().map(String::as_str)) };
        let hint = match (declared, field) {
            (Some(closest), _) => format!("; did you mean '{closest}'?"),
            (None, Some(field)) => format!("; did you mean the condition field '{field}', outside custom_fields?"),
            (None, None) => String::new(),
        };
        let what = if self.open { "a custom field no ticket has" } else { "not a declared custom field" };
        Some(format!("'{name}' is {what}, so the condition never matches{hint}"))
    }

    /// Whether a ticket of the scope can have the custom field `name`.
    pub(crate) fn allows(&self, name: &str) -> bool {
        self.open || self.is_declared(name)
    }

    /// The declared custom field `name` most likely means, if any is close.
    pub(crate) fn closest_declared(&self, name: &str) -> Option<&str> {
        closest(name, self.declared.iter().map(String::as_str))
    }

    pub(crate) fn is_declared(&self, name: &str) -> bool {
        self.declared.iter().any(|declared| eq_letters(declared, name))
    }

    /// Whether a ticket of the scope, archived ones included, has the custom field `name`.
    fn is_used(&self, name: &str) -> bool {
        let used = self.used.get_or_init(|| {
            let filter = TaskFilter { project: self.project.map(str::to_string), archived: ArchiveFilter::All, ..TaskFilter::default() };
            let tasks = self.folders.iter().filter_map(|folder| Storage::try_open(folder)).flat_map(|storage| storage.search_shared(&filter));
            tasks.flat_map(|(_, task)| task.custom_fields.into_iter().map(|(name, _)| name.to_lowercase()).collect::<Vec<_>>()).collect()
        });
        used.contains(&name.to_lowercase())
    }
}

/// The values of an `effort` condition that are no effort. `contains`,
/// `starts_with` and `matches` test the stored text, so they take any.
fn effort_problems(condition: &AutomationFieldCondition) -> Vec<String> {
    let map = condition.as_map();
    let values = map.equals.into_iter().chain([map.r#in, map.any, map.all, map.none].into_iter().flatten().flatten());
    values
        .filter_map(|value| {
            let reason = parse_effort(&value).err()?;
            Some(format!("effort '{value}' can't be read ({reason}), so it never matches; use for example 2h, 1d 4h or 5pt"))
        })
        .collect()
}

fn is_condition_field(name: &str) -> bool {
    condition_fields().any(|field| field.eq_ignore_ascii_case(name))
}

/// The condition field `name` is another spelling of (`tag`, `due`, `task-type`).
fn reserved_field(name: &str) -> Option<&'static str> {
    is_reserved_field(name).filter(|canonical| is_condition_field(canonical))
}

/// The condition field `name` most likely means, if any is close.
fn closest_field(name: &str) -> Option<&'static str> {
    reserved_field(name).or_else(|| closest(name, condition_fields()))
}

fn closest<'n>(name: &str, names: impl Iterator<Item = &'n str>) -> Option<&'n str> {
    nearest(name, names).map(|(_, name)| name)
}

/// The one of `names` that `name` is likely a typo of, with the mistakes between them.
pub(crate) fn nearest<'n>(name: &str, names: impl Iterator<Item = &'n str>) -> Option<(usize, &'n str)> {
    names.filter_map(|candidate| typo_distance(name, candidate).map(|distance| (distance, candidate))).min_by_key(|(distance, _)| *distance)
}
