//! How `config set` reads, checks and clears each kind of field (DEV-1509).
//!
//! A row of [`crate::config::fields::config_fields()`] names its kind with
//! `.set(...)` and its value check with `.check(...)`. The kind picks the
//! parser; the row only says where the value lives in `GlobalConfig` and
//! `ProjectConfig`. A project override parses like the global value: the kind
//! says which values remove the override instead, and how a parsed value
//! becomes one.

use crate::config::operations::{
    parse_alias_map, parse_bool_flag, parse_custom_field_properties, parse_custom_fields_from, parse_done_states_value, parse_name_list,
    parse_optional_bool_flag, parse_optional_string, parse_repos, parse_review_reviewers, parse_serve_folders, parse_simple_csv, parse_status_list_value,
    parse_sync_remotes, parse_tag_properties, parse_token_list, parse_type_list_value, validate_public_url,
};
use crate::config::types::*;
use crate::storage::safety::validate_project_prefix;
use crate::types::{Priority, TaskStatus, TaskType};
use crate::utils::project::generate_project_prefix;
use std::collections::BTreeMap;

/// Reads a value (`field`, `value`).
pub type Parse<T> = fn(&str, &str) -> Result<T, ConfigError>;
/// Checks a raw value before `config set` applies it (`field`, `value`).
pub type Check = fn(&str, &str) -> Result<(), ConfigError>;

/// A field's setter with its value types erased, so one table holds them all.
pub trait FieldSetter: Sync {
    /// Parse and store a global value; `None` when the field is not global.
    fn set_global(&self, config: &mut GlobalConfig, field: &str, value: &str) -> Option<Result<(), ConfigError>>;
    /// Parse and store a project override; `None` when the field is global only.
    fn set_project(&self, config: &mut ProjectConfig, field: &str, value: &str) -> Option<Result<(), ConfigError>>;
    /// Remove a project override; `None` when it can't be removed.
    fn clear_project(&self, config: &mut ProjectConfig) -> Option<()>;
    /// Parse the value as a global one and drop it ([`ValueCheck::Parse`]).
    fn parse_only(&self, field: &str, value: &str) -> Result<(), ConfigError>;
}

/// How `config set` checks a raw value before applying it.
#[derive(Clone, Copy)]
pub enum ValueCheck {
    /// Any value; the setter may still reject it.
    None,
    /// The field's own parser accepts it.
    Parse,
    /// A check of its own.
    With(Check),
}

/// The values that remove a project override before it is parsed.
#[derive(Clone, Copy)]
pub enum Unset {
    Never,
    Blank,
    BlankOrInherit,
}

impl Unset {
    fn applies(self, value: &str) -> bool {
        let trimmed = value.trim();
        match self {
            Unset::Never => false,
            Unset::Blank => trimmed.is_empty(),
            Unset::BlankOrInherit => trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inherit"),
        }
    }
}

/// Where a project override lives.
pub enum Slot<P: 'static> {
    /// A top-level optional override.
    Top(fn(&mut ProjectConfig) -> &mut Option<P>),
    /// A setter of its own: `Some` stores the override, `None` removes it
    /// (a key inside a registered section, DEV-1506).
    With(fn(&mut ProjectConfig, Option<P>)),
    /// A value that is always there (`project_name`, `remotes`).
    Plain(fn(&mut ProjectConfig) -> &mut P),
}

struct ProjectSide<G: 'static, P: 'static> {
    unset: Unset,
    /// The override a parsed value becomes; `None` removes it.
    into: fn(G) -> Option<P>,
    slot: Slot<P>,
}

/// A field that parses to `G` globally and is stored as `Option<P>` in a project.
pub struct Setter<G: 'static, P: 'static> {
    parse: Parse<G>,
    global: Option<fn(&mut GlobalConfig) -> &mut G>,
    project: Option<ProjectSide<G, P>>,
    clearable: bool,
}

impl<G, P> Setter<G, P> {
    pub const fn new(parse: Parse<G>) -> Self {
        Self { parse, global: None, project: None, clearable: true }
    }

    pub const fn global(self, slot: fn(&mut GlobalConfig) -> &mut G) -> Self {
        Self { global: Some(slot), ..self }
    }

    /// A project override of a parsed value, removed by the `unset` values.
    pub const fn project(self, unset: Unset, into: fn(G) -> Option<P>, slot: Slot<P>) -> Self {
        Self { project: Some(ProjectSide { unset, into, slot }), ..self }
    }

    /// A blank project value is refused instead of removing the override.
    pub const fn not_clearable(self) -> Self {
        Self { clearable: false, ..self }
    }
}

impl<G> Setter<G, ()> {
    /// A field `config set` writes in the global config only.
    pub const fn global_only(parse: Parse<G>, slot: fn(&mut GlobalConfig) -> &mut G) -> Self {
        Self::new(parse).global(slot)
    }
}

impl<G, P> FieldSetter for Setter<G, P> {
    fn set_global(&self, config: &mut GlobalConfig, field: &str, value: &str) -> Option<Result<(), ConfigError>> {
        let slot = self.global?;
        Some((self.parse)(field, value).map(|parsed| *slot(config) = parsed))
    }

    fn set_project(&self, config: &mut ProjectConfig, field: &str, value: &str) -> Option<Result<(), ConfigError>> {
        let side = self.project.as_ref()?;
        let next = if side.unset.applies(value) {
            None
        } else {
            match (self.parse)(field, value) {
                Ok(parsed) => (side.into)(parsed),
                Err(err) => return Some(Err(err)),
            }
        };
        match (&side.slot, next) {
            (Slot::Top(slot), next) => *slot(config) = next,
            (Slot::With(set), next) => set(config, next),
            (Slot::Plain(slot), Some(next)) => *slot(config) = next,
            (Slot::Plain(_), None) => {}
        }
        Some(Ok(()))
    }

    fn clear_project(&self, config: &mut ProjectConfig) -> Option<()> {
        let side = self.project.as_ref().filter(|_| self.clearable)?;
        match side.slot {
            Slot::Top(slot) => *slot(config) = None,
            Slot::With(set) => set(config, None),
            // Always there: nothing to remove.
            Slot::Plain(_) => {}
        }
        Some(())
    }

    fn parse_only(&self, field: &str, value: &str) -> Result<(), ConfigError> {
        (self.parse)(field, value).map(drop)
    }
}

// Kinds shared by several fields.

/// `true` or `false`; a project's blank or `inherit` removes its override.
pub const fn flag(global: fn(&mut GlobalConfig) -> &mut bool, project: fn(&mut ProjectConfig) -> &mut Option<bool>) -> Setter<bool, bool> {
    Setter::new(bool_flag).global(global).project(Unset::BlankOrInherit, Some, Slot::Top(project))
}

/// A global-only `true` or `false`.
pub const fn global_flag(global: fn(&mut GlobalConfig) -> &mut bool) -> Setter<bool, ()> {
    Setter::global_only(bool_flag, global)
}

/// A list (YAML or comma-separated); an empty project list removes the override.
pub const fn list(
    global: fn(&mut GlobalConfig) -> &mut Vec<String>,
    project: fn(&mut ProjectConfig) -> &mut Option<Vec<String>>,
) -> Setter<Vec<String>, Vec<String>> {
    Setter::new(csv).global(global).project(Unset::Never, non_empty, Slot::Top(project))
}

/// A global-only optional text: trimmed, blank or `inherit` unsets it.
pub const fn global_text(global: fn(&mut GlobalConfig) -> &mut Option<String>) -> Setter<Option<String>, ()> {
    Setter::global_only(optional_text, global)
}

/// A UI branding value (`ui_theme`, `ui_name`, ...), checked by its field.
pub const fn branding(global: fn(&mut GlobalConfig) -> &mut Option<String>) -> Setter<Option<String>, ()> {
    Setter::global_only(branding_value, global)
}

/// A status, type or priority list.
pub const fn token_list<T: std::str::FromStr + serde::de::DeserializeOwned + 'static>(
    parse: Parse<ConfigurableField<T>>,
    global: fn(&mut GlobalConfig) -> &mut ConfigurableField<T>,
    project: fn(&mut ProjectConfig) -> &mut Option<ConfigurableField<T>>,
) -> Setter<ConfigurableField<T>, ConfigurableField<T>> {
    Setter::new(parse).global(global).project(Unset::Never, Some, Slot::Top(project))
}

/// A branch alias map; a blank project value removes the override.
pub const fn alias_map<T: 'static>(
    parse: Parse<BTreeMap<String, T>>,
    global: fn(&mut GlobalConfig) -> &mut BTreeMap<String, T>,
    project: fn(&mut ProjectConfig) -> &mut Option<BTreeMap<String, T>>,
) -> Setter<BTreeMap<String, T>, BTreeMap<String, T>> {
    Setter::new(parse).global(global).project(Unset::Blank, Some, Slot::Top(project))
}

/// A project override that is the parsed value itself (`Option` already).
pub fn same<T>(value: Option<T>) -> Option<T> {
    value
}

/// A project override unless the parsed list or map is empty.
pub fn non_empty<T: IsEmpty>(value: T) -> Option<T> {
    (!value.is_empty()).then_some(value)
}

pub trait IsEmpty {
    fn is_empty(&self) -> bool;
}

impl<T> IsEmpty for Vec<T> {
    fn is_empty(&self) -> bool {
        Vec::is_empty(self)
    }
}

impl<K, V> IsEmpty for BTreeMap<K, V> {
    fn is_empty(&self) -> bool {
        BTreeMap::is_empty(self)
    }
}

impl<K, V> IsEmpty for indexmap::IndexMap<K, V> {
    fn is_empty(&self) -> bool {
        indexmap::IndexMap::is_empty(self)
    }
}

// Parsers, one per kind of value.

pub fn bool_flag(field: &str, value: &str) -> Result<bool, ConfigError> {
    parse_bool_flag(value, field)
}

/// A list of names.
pub fn csv(field: &str, value: &str) -> Result<Vec<String>, ConfigError> {
    parse_name_list(value, field)
}

/// A list of paths, which may start with a bracket.
pub fn csv_paths(_field: &str, value: &str) -> Result<Vec<String>, ConfigError> {
    Ok(parse_simple_csv(value))
}

/// A list of patterns, which may start with a bracket; empty unsets it.
pub fn csv_optional(_field: &str, value: &str) -> Result<Option<Vec<String>>, ConfigError> {
    Ok(Some(parse_simple_csv(value)).filter(|entries| !entries.is_empty()))
}

/// The value as given.
pub fn raw_text(_field: &str, value: &str) -> Result<String, ConfigError> {
    Ok(value.to_string())
}

/// The value as given; empty unsets it.
pub fn raw_optional_text(_field: &str, value: &str) -> Result<Option<String>, ConfigError> {
    Ok((!value.is_empty()).then(|| value.to_string()))
}

pub fn trimmed_text(_field: &str, value: &str) -> Result<String, ConfigError> {
    Ok(value.trim().to_string())
}

/// A directory, trimmed. Environment variables are set through this parser
/// without the field's check, so it holds the `..` rule too.
pub fn dir_text(field: &str, value: &str) -> Result<String, ConfigError> {
    match crate::utils::paths::dir_setting_problem(value) {
        Some(problem) => Err(ConfigError::ParseError(format!("{field}: {problem}"))),
        None => trimmed_text(field, value),
    }
}

/// Trimmed; blank unsets it.
pub fn trimmed_optional_text(_field: &str, value: &str) -> Result<Option<String>, ConfigError> {
    let trimmed = value.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
}

/// Trimmed; blank or `inherit` unsets it.
pub fn optional_text(_field: &str, value: &str) -> Result<Option<String>, ConfigError> {
    Ok(parse_optional_string(value))
}

/// Trimmed, and not blank.
pub fn required_text(field: &str, value: &str) -> Result<String, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::ParseError(format!("{field} cannot be empty")));
    }
    Ok(trimmed.to_string())
}

fn branding_value(field: &str, value: &str) -> Result<Option<String>, ConfigError> {
    crate::config::branding::validate_ui_field(field, value).map_err(ConfigError::ParseError)?;
    Ok(parse_optional_string(value))
}

pub fn theme_file(_field: &str, value: &str) -> Result<Option<String>, ConfigError> {
    crate::config::branding::validate_theme_file_path(value).map_err(ConfigError::ParseError)?;
    Ok(parse_optional_string(value))
}

pub fn port(_field: &str, value: &str) -> Result<u16, ConfigError> {
    value.parse::<u16>().map_err(|_| ConfigError::ParseError(format!("Invalid port number '{}': use a whole number from 1 to 65535", value)))
}

pub fn public_url(_field: &str, value: &str) -> Result<Option<String>, ConfigError> {
    validate_public_url(value)?;
    Ok(parse_optional_string(value).map(|url| url.trim_end_matches('/').to_string()))
}

pub fn serve_folders(_field: &str, value: &str) -> Result<Option<ServeFolders>, ConfigError> {
    parse_serve_folders(value)
}

/// A project name or prefix, stored as the prefix.
pub fn project_prefix(_field: &str, value: &str) -> Result<String, ConfigError> {
    Ok(generate_project_prefix(value))
}

pub fn priority(_field: &str, value: &str) -> Result<Priority, ConfigError> {
    value.parse::<Priority>().map_err(|err| ConfigError::ParseError(format!("Invalid priority '{}': {}", value, err)))
}

/// A status; blank unsets it.
pub fn optional_status(_field: &str, value: &str) -> Result<Option<TaskStatus>, ConfigError> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    value.parse::<TaskStatus>().map(Some).map_err(|err| ConfigError::ParseError(format!("Invalid status '{}': {}", value, err)))
}

pub fn statuses(field: &str, value: &str) -> Result<ConfigurableField<TaskStatus>, ConfigError> {
    Ok(ConfigurableField { values: parse_token_list(value, field, "task status")? })
}

pub fn types(field: &str, value: &str) -> Result<ConfigurableField<TaskType>, ConfigError> {
    Ok(ConfigurableField { values: parse_token_list(value, field, "task type")? })
}

/// `issue.bug_types` (DEV-1875): blank unsets the list, `[]` means none.
pub fn bug_types(field: &str, value: &str) -> Result<Option<ConfigurableField<TaskType>>, ConfigError> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(ConfigurableField { values: parse_type_list_value(value, field)? }))
}

pub fn priorities(field: &str, value: &str) -> Result<ConfigurableField<Priority>, ConfigError> {
    Ok(ConfigurableField { values: parse_token_list(value, field, "priority")? })
}

/// `issue.done_states`: blank unsets the list (the inferred policy applies).
pub fn done_states(_field: &str, value: &str) -> Result<Option<ConfigurableField<TaskStatus>>, ConfigError> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(ConfigurableField { values: parse_done_states_value(value)? }))
}

/// A status role list: `issue.waiting_states` (DEV-1480),
/// `issue.blocked_states` (DEV-1482), `issue.work_states`,
/// `issue.merging_states`, `issue.review_states` (DEV-1495),
/// `issue.wont_do_states` (DEV-1856) and `review.states` (DEV-2551). Blank
/// unsets the list (a project inherits the global one; unset everywhere turns
/// the role off, or for `review.states` leaves the built-in statuses).
pub fn status_list(field: &str, value: &str) -> Result<Option<ConfigurableField<TaskStatus>>, ConfigError> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(ConfigurableField { values: parse_status_list_value(value, field)? }))
}

pub fn string_list(field: &str, value: &str) -> Result<StringConfigField, ConfigError> {
    Ok(StringConfigField { values: parse_name_list(value, field)? })
}

/// Custom field names, none of them a built-in field.
pub fn custom_field_names(field: &str, value: &str) -> Result<StringConfigField, ConfigError> {
    let values = parse_name_list(value, field)?;
    for name in &values {
        if let Some(canonical) = crate::utils::fields::is_reserved_field(name) {
            return Err(ConfigError::ParseError(format!("Custom field '{}' collides with built-in field '{}'. Choose a different name.", name, canonical)));
        }
    }
    Ok(StringConfigField { values })
}

pub fn tag_properties(_field: &str, value: &str) -> Result<BTreeMap<String, TagProperties>, ConfigError> {
    parse_tag_properties(value)
}

pub fn custom_field_properties(_field: &str, value: &str) -> Result<BTreeMap<String, CustomFieldProperties>, ConfigError> {
    parse_custom_field_properties(value)
}

/// Blank is the default.
pub fn custom_fields_from(_field: &str, value: &str) -> Result<CustomFieldsFrom, ConfigError> {
    if value.trim().is_empty() { Ok(CustomFieldsFrom::default()) } else { parse_custom_fields_from(value) }
}

pub fn type_aliases(_field: &str, value: &str) -> Result<BTreeMap<String, TaskType>, ConfigError> {
    parse_alias_map(value, "branch type alias")
}

pub fn status_aliases(_field: &str, value: &str) -> Result<BTreeMap<String, TaskStatus>, ConfigError> {
    parse_alias_map(value, "branch status alias")
}

pub fn priority_aliases(_field: &str, value: &str) -> Result<BTreeMap<String, Priority>, ConfigError> {
    parse_alias_map(value, "branch priority alias")
}

/// Whole MiB; blank is the default.
pub fn upload_limit_mb(field: &str, value: &str) -> Result<i64, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(GlobalConfig::default().attachments_max_upload_mb);
    }
    let limit = trimmed.parse::<i64>().map_err(|_| ConfigError::ParseError(format!("{} must be an integer (MiB), got '{}'", field, trimmed)))?;
    if is_upload_limit(limit) { Ok(limit) } else { Err(ConfigError::ParseError(format!("{field} {UPLOAD_LIMIT_VALUES}"))) }
}

/// What `attachments.max_upload_mb` accepts, after its name in a message.
pub(crate) const UPLOAD_LIMIT_VALUES: &str = "must be -1 (unlimited), 0 (disabled), or a positive integer";

/// Whether `attachments.max_upload_mb` accepts `limit`.
pub(crate) fn is_upload_limit(limit: i64) -> bool {
    limit >= -1
}

pub fn remotes(_field: &str, value: &str) -> Result<BTreeMap<String, SyncRemoteConfig>, ConfigError> {
    parse_sync_remotes(value)
}

pub fn repos(_field: &str, value: &str) -> Result<BTreeMap<String, String>, ConfigError> {
    parse_repos(value)
}

pub fn reviewers(_field: &str, value: &str) -> Result<Vec<String>, ConfigError> {
    parse_review_reviewers(value)
}

/// Whole sprint capacity points; blank unsets them.
pub fn capacity_points(_field: &str, value: &str) -> Result<Option<u32>, ConfigError> {
    capacity(value, "points")
}

/// Whole sprint capacity hours; blank unsets them.
pub fn capacity_hours(_field: &str, value: &str) -> Result<Option<u32>, ConfigError> {
    capacity(value, "hours")
}

fn capacity(value: &str, unit: &str) -> Result<Option<u32>, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<u32>()
        .map(Some)
        .map_err(|_| ConfigError::ParseError(format!("Invalid sprint capacity {unit} '{value}': use a whole number from 0 to {}", u32::MAX)))
}

// Checks `config set` runs on the raw value before applying it.

/// Strictly `true` or `false`.
pub fn check_bool(field: &str, value: &str) -> Result<(), ConfigError> {
    parse_bool_flag(value, field).map(drop)
}

/// `true` or `false`, or blank.
pub fn check_bool_unless_blank(field: &str, value: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() { Ok(()) } else { check_bool(field, value) }
}

/// `true`, `false`, blank or `inherit`.
pub fn check_optional_bool(field: &str, value: &str) -> Result<(), ConfigError> {
    parse_optional_bool_flag(value, field).map(drop)
}

pub fn check_not_blank(field: &str, value: &str) -> Result<(), ConfigError> {
    required_text(field, value).map(drop)
}

/// At most 100 characters.
pub fn check_name_length(field: &str, value: &str) -> Result<(), ConfigError> {
    if value.len() > 100 {
        return Err(ConfigError::ParseError(format!("{} cannot be longer than 100 characters", field)));
    }
    Ok(())
}

/// Values (a list or comma-separated) of at most `MAX` characters each.
pub fn check_values_within<const MAX: usize>(_field: &str, value: &str) -> Result<(), ConfigError> {
    match parse_simple_csv(value).iter().find(|part| part.len() > MAX) {
        Some(part) => Err(ConfigError::ParseError(format!("Value '{}' is too long (max {MAX} chars)", part))),
        None => Ok(()),
    }
}

/// Members (a list or comma-separated) of at most 100 characters each.
pub fn check_members(_field: &str, value: &str) -> Result<(), ConfigError> {
    match parse_simple_csv(value).iter().find(|part| part.len() > 100) {
        Some(member) => Err(ConfigError::ParseError(format!("Member '{}' is too long (max 100 chars)", member))),
        None => Ok(()),
    }
}

/// A directory: not blank, at most `MAX` characters, no `..` in a relative path.
pub fn check_dir_within<const MAX: usize>(field: &str, value: &str) -> Result<(), ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::ParseError(format!("{field} cannot be empty")));
    }
    if trimmed.len() > MAX {
        return Err(ConfigError::ParseError(format!("{field} is too long")));
    }
    dir_text(field, value).map(drop)
}

pub fn check_reviewers(_field: &str, value: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() { Ok(()) } else { parse_review_reviewers(value).map(drop) }
}

pub fn check_port(field: &str, value: &str) -> Result<(), ConfigError> {
    if port(field, value)? == 0 {
        return Err(ConfigError::ParseError("Port number must be between 1 and 65535".to_string()));
    }
    Ok(())
}

pub fn check_priority(field: &str, value: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() { Ok(()) } else { priority(field, value).map(drop) }
}

/// A prefix a project can have, or blank.
pub fn check_project_prefix(_field: &str, value: &str) -> Result<(), ConfigError> {
    if value.is_empty() { Ok(()) } else { validate_project_prefix(value).map_err(ConfigError::ParseError) }
}

/// `config`, `scanned` or `both`, or blank or `inherit`.
pub fn check_custom_fields_from(_field: &str, value: &str) -> Result<(), ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inherit") { Ok(()) } else { parse_custom_fields_from(value).map(drop) }
}

pub fn check_sprint_capacity(_field: &str, value: &str) -> Result<(), ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    trimmed
        .parse::<u32>()
        .map(drop)
        .map_err(|_| ConfigError::ParseError(format!("Invalid sprint capacity value '{value}': use a whole number from 0 to {}", u32::MAX)))
}

/// Empty clears the default; anything else must use the sprint grammar
/// (DEV-111). A value already in a config file is not read through this: it
/// loads, and `sprint create` leaves it out (DEV-1970).
pub fn sprint_length(field: &str, value: &str) -> Result<Option<String>, ConfigError> {
    let text = trimmed_optional_text(field, value)?;
    if let Some(text) = &text {
        crate::utils::time::parse_sprint_length(text).map_err(|err| ConfigError::ParseError(format!("Invalid sprint length: {err}")))?;
    }
    Ok(text)
}

pub fn sprint_overdue_after(field: &str, value: &str) -> Result<Option<String>, ConfigError> {
    let text = trimmed_optional_text(field, value)?;
    if let Some(text) = &text {
        crate::utils::time::parse_sprint_overdue_after(text).map_err(|err| ConfigError::ParseError(format!("Invalid sprint overdue grace period: {err}")))?;
    }
    Ok(text)
}
