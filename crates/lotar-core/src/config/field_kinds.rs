//! How `config set` reads, checks and clears each kind of field (DEV-1509).
//!
//! A row of [`crate::config::fields::CONFIG_FIELDS`] names its kind with
//! `.set(...)` and its value check with `.check(...)`. The kind picks the
//! parser; the row only says where the value lives in `GlobalConfig` and
//! `ProjectConfig`. A project override parses like the global value: the kind
//! says which values remove the override instead, and how a parsed value
//! becomes one.

use crate::config::operations::{
    parse_agent_profiles, parse_alias_map, parse_bool_flag, parse_cleanup_paths, parse_custom_field_properties, parse_custom_fields_from,
    parse_done_states_value, parse_max_parallel_jobs, parse_optional_bool_flag, parse_optional_string, parse_repos, parse_review_reviewers,
    parse_serve_folders, parse_simple_csv, parse_sync_remotes, parse_tag_properties, parse_token_list, validate_public_url,
};
use crate::config::types::*;
use crate::types::{Priority, TaskStatus, TaskType};
use crate::utils::project::{RESERVED_PREFIX_MESSAGE, generate_project_prefix, is_reserved_project_prefix};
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
    /// A key under `agent.worktree`; the section goes once its last key does.
    Worktree(fn(&mut AgentWorktreeConfigOverride) -> &mut Option<P>),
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
            (Slot::Worktree(slot), Some(next)) => *slot(config.agent_worktree.get_or_insert_with(Default::default)) = Some(next),
            (Slot::Worktree(slot), None) => clear_worktree_key(config, *slot),
            (Slot::Plain(slot), Some(next)) => *slot(config) = next,
            (Slot::Plain(_), None) => {}
        }
        Some(Ok(()))
    }

    fn clear_project(&self, config: &mut ProjectConfig) -> Option<()> {
        let side = self.project.as_ref().filter(|_| self.clearable)?;
        match side.slot {
            Slot::Top(slot) => *slot(config) = None,
            Slot::Worktree(slot) => clear_worktree_key(config, slot),
            // Always there: nothing to remove.
            Slot::Plain(_) => {}
        }
        Some(())
    }

    fn parse_only(&self, field: &str, value: &str) -> Result<(), ConfigError> {
        (self.parse)(field, value).map(drop)
    }
}

/// Remove one `agent.worktree` key, and the section once it is empty.
fn clear_worktree_key<P>(config: &mut ProjectConfig, slot: fn(&mut AgentWorktreeConfigOverride) -> &mut Option<P>) {
    if let Some(worktree) = config.agent_worktree.as_mut() {
        *slot(worktree) = None;
        if *worktree == AgentWorktreeConfigOverride::default() {
            config.agent_worktree = None;
        }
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

/// An `agent.worktree` flag.
pub const fn worktree_flag(
    global: fn(&mut GlobalConfig) -> &mut bool,
    project: fn(&mut AgentWorktreeConfigOverride) -> &mut Option<bool>,
) -> Setter<bool, bool> {
    Setter::new(bool_flag).global(global).project(Unset::BlankOrInherit, Some, Slot::Worktree(project))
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

pub fn csv(_field: &str, value: &str) -> Result<Vec<String>, ConfigError> {
    Ok(parse_simple_csv(value))
}

/// A list; empty unsets it.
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
    value.parse::<u16>().map_err(|_| ConfigError::ParseError(format!("Invalid port number: {}", value)))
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

pub fn statuses(_field: &str, value: &str) -> Result<ConfigurableField<TaskStatus>, ConfigError> {
    Ok(ConfigurableField { values: parse_token_list(value, "task status")? })
}

pub fn types(_field: &str, value: &str) -> Result<ConfigurableField<TaskType>, ConfigError> {
    Ok(ConfigurableField { values: parse_token_list(value, "task type")? })
}

pub fn priorities(_field: &str, value: &str) -> Result<ConfigurableField<Priority>, ConfigError> {
    Ok(ConfigurableField { values: parse_token_list(value, "priority")? })
}

/// `issue.done_states`: blank unsets the list (the inferred policy applies).
pub fn done_states(_field: &str, value: &str) -> Result<Option<ConfigurableField<TaskStatus>>, ConfigError> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(ConfigurableField { values: parse_done_states_value(value)? }))
}

pub fn string_list(_field: &str, value: &str) -> Result<StringConfigField, ConfigError> {
    Ok(StringConfigField { values: parse_simple_csv(value) })
}

/// Custom field names, none of them a built-in field.
pub fn custom_field_names(_field: &str, value: &str) -> Result<StringConfigField, ConfigError> {
    let values = parse_simple_csv(value);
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
    trimmed.parse::<i64>().map_err(|_| ConfigError::ParseError(format!("{} must be an integer (MiB), got '{}'", field, trimmed)))
}

/// Inline instructions; blank unsets them.
pub fn inline_instructions(field: &str, value: &str) -> Result<Option<AgentInstructionsConfig>, ConfigError> {
    Ok(trimmed_optional_text(field, value)?.map(AgentInstructionsConfig::Inline))
}

/// An instructions file; blank unsets it.
pub fn instructions_file(field: &str, value: &str) -> Result<Option<AgentInstructionsConfig>, ConfigError> {
    Ok(trimmed_optional_text(field, value)?.map(|file| AgentInstructionsConfig::File { file }))
}

pub fn max_parallel_jobs(field: &str, value: &str) -> Result<Option<usize>, ConfigError> {
    parse_max_parallel_jobs(value, field)
}

pub fn cleanup_paths(_field: &str, value: &str) -> Result<Vec<String>, ConfigError> {
    parse_cleanup_paths(value)
}

pub fn remotes(_field: &str, value: &str) -> Result<BTreeMap<String, SyncRemoteConfig>, ConfigError> {
    parse_sync_remotes(value)
}

pub fn agents(_field: &str, value: &str) -> Result<indexmap::IndexMap<String, AgentProfileConfig>, ConfigError> {
    parse_agent_profiles(value)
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
    trimmed.parse::<u32>().map(Some).map_err(|err| ConfigError::ParseError(format!("Invalid sprint capacity {unit} '{}': {}", value, err)))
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

/// Comma-separated values of at most `MAX` characters each.
pub fn check_values_within<const MAX: usize>(_field: &str, value: &str) -> Result<(), ConfigError> {
    match value.split(',').map(str::trim).find(|part| part.len() > MAX) {
        Some(part) => Err(ConfigError::ParseError(format!("Value '{}' is too long (max {MAX} chars)", part))),
        None => Ok(()),
    }
}

/// Comma-separated members of at most 100 characters each.
pub fn check_members(_field: &str, value: &str) -> Result<(), ConfigError> {
    match value.split(',').map(str::trim).find(|part| part.len() > 100) {
        Some(member) => Err(ConfigError::ParseError(format!("Member '{}' is too long (max 100 chars)", member))),
        None => Ok(()),
    }
}

/// A directory: not blank, at most `MAX` characters.
pub fn check_dir_within<const MAX: usize>(field: &str, value: &str) -> Result<(), ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::ParseError(format!("{field} cannot be empty")));
    }
    if trimmed.len() > MAX {
        return Err(ConfigError::ParseError(format!("{field} is too long")));
    }
    Ok(())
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

pub fn check_project_prefix(_field: &str, value: &str) -> Result<(), ConfigError> {
    if is_reserved_project_prefix(value) {
        return Err(ConfigError::ParseError(RESERVED_PREFIX_MESSAGE.to_string()));
    }
    if !value.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
        return Err(ConfigError::ParseError("Project prefix can only contain alphanumeric characters, hyphens, and underscores".to_string()));
    }
    if value.len() > 20 {
        return Err(ConfigError::ParseError("Project prefix cannot be longer than 20 characters".to_string()));
    }
    Ok(())
}

/// -1 (unlimited), 0 (off) or a positive whole number of MiB, or blank.
pub fn check_upload_limit(field: &str, value: &str) -> Result<(), ConfigError> {
    if upload_limit_mb(field, value)? < -1 {
        return Err(ConfigError::ParseError(format!("{field} must be -1 (unlimited), 0 (disabled), or a positive integer")));
    }
    Ok(())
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
    trimmed.parse::<u32>().map(drop).map_err(|err| ConfigError::ParseError(format!("Invalid sprint capacity value '{}': {}", value, err)))
}

/// Empty clears the default; anything else must use the sprint grammar
/// (DEV-111). Already-saved values are only warned about on read.
pub fn check_sprint_length(_field: &str, value: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() {
        return Ok(());
    }
    crate::utils::time::parse_sprint_length(value).map(drop).map_err(|err| ConfigError::ParseError(format!("Invalid sprint length: {err}")))
}

pub fn check_sprint_overdue_after(_field: &str, value: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() {
        return Ok(());
    }
    crate::utils::time::parse_sprint_overdue_after(value)
        .map(drop)
        .map_err(|err| ConfigError::ParseError(format!("Invalid sprint overdue grace period: {err}")))
}
