use crate::config::types::*;
use crate::config::validation::errors::ValidationResult;
use crate::types::TaskStatus;
use serde::de::DeserializeOwned;
use serde_yaml_ng;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
/// Parse an explicit `issue.done_states` list: non-empty, duplicate-free
/// (case-insensitive), every entry a valid task status. An empty request is
/// handled by the caller as "unset/inherit", never as an empty list.
pub(crate) fn parse_done_states_value(value: &str) -> Result<Vec<TaskStatus>, ConfigError> {
    let values = parse_token_list::<TaskStatus>(value, "task status")?;
    if values.is_empty() {
        return Err(ConfigError::ParseError(
            "issue_done_states must list at least one terminal status; leave it unset to use the inferred completion policy".to_string(),
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for status in &values {
        if !seen.insert(status.as_str().to_ascii_lowercase()) {
            return Err(ConfigError::ParseError(format!("Duplicate done state '{}' in issue_done_states", status.as_str())));
        }
    }
    Ok(values)
}

pub(crate) fn parse_token_list<T>(value: &str, label: &str) -> Result<Vec<T>, ConfigError>
where
    T: std::str::FromStr + DeserializeOwned,
    T::Err: std::fmt::Display,
{
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    if let Ok(list) = serde_yaml_ng::from_str::<Vec<T>>(trimmed) {
        return Ok(list);
    }

    value
        .split(',')
        .map(|part| part.trim())
        .map(|token| {
            if token.is_empty() {
                Err(ConfigError::ParseError(format!("{} entries cannot be empty.", label)))
            } else {
                token.parse::<T>().map_err(|err| ConfigError::ParseError(format!("Invalid {} '{}': {}", label, token, err)))
            }
        })
        .collect()
}

/// Repository names to paths (DEV-386), as a YAML/JSON mapping. Names
/// prefix cross-repo task IDs (`lotar:DEV-374`).
pub(crate) fn parse_repos(value: &str) -> Result<BTreeMap<String, String>, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(BTreeMap::new());
    }
    let repos = serde_yaml_ng::from_str::<BTreeMap<String, String>>(trimmed).map_err(|err| ConfigError::ParseError(format!("Invalid repos value: {}", err)))?;
    if let Some(name) = repos.keys().find(|name| !crate::config::types::is_repo_name(name)) {
        return Err(ConfigError::ParseError(format!("Invalid repo name '{name}': use letters, digits, '.', '_' or '-', starting with a letter or digit")));
    }
    Ok(repos)
}

/// `server.serve` (DEV-997): `all`, or registered `repos` names as a YAML
/// list or comma-separated. `[]` keeps an explicit empty list, which turns
/// off a home value; an empty value removes the key.
pub(crate) fn parse_serve_folders(value: &str) -> Result<Option<ServeFolders>, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.eq_ignore_ascii_case("all") {
        return Ok(Some(ServeFolders::All(ServeAll::All)));
    }
    let names = parse_simple_csv(trimmed);
    if let Some(name) = names.iter().find(|name| !crate::config::types::is_repo_name(name)) {
        return Err(ConfigError::ParseError(format!("Invalid repo name '{name}' in server.serve: use `all` or names registered under `repos`")));
    }
    Ok(Some(ServeFolders::Names(names)))
}

pub(crate) fn parse_sync_remotes(value: &str) -> Result<BTreeMap<String, SyncRemoteConfig>, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(BTreeMap::new());
    }

    serde_yaml_ng::from_str::<BTreeMap<String, SyncRemoteConfig>>(trimmed).map_err(|err| ConfigError::ParseError(format!("Invalid remotes value: {}", err)))
}

/// Agent profiles as a YAML/JSON mapping of name to profile (a runner name
/// or a detailed profile). Names must work as `@name` assignees.
pub(crate) fn parse_agent_profiles(value: &str) -> Result<indexmap::IndexMap<String, crate::config::types::AgentProfileConfig>, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(indexmap::IndexMap::new());
    }
    let profiles: indexmap::IndexMap<String, crate::config::types::AgentProfileConfig> =
        serde_yaml_ng::from_str(trimmed).map_err(|err| ConfigError::ParseError(format!("Invalid agents value: {}", err)))?;
    for (name, profile) in &profiles {
        let valid_name = !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !valid_name {
            return Err(ConfigError::ParseError(format!("Invalid agent name '{name}': use letters, digits, '-', '_' or '.'")));
        }
        let runner = profile.to_detail().runner;
        // No runner: one from extends may give it; resolved validation names
        // `agents.<name>` when none does (DEV-1369).
        if runner.is_empty() {
            continue;
        }
        if runner.parse::<crate::config::types::AgentRunnerKind>().is_err() {
            return Err(ConfigError::ParseError(format!(
                "Agent '{name}' has unsupported runner '{runner}'. Expected {}",
                crate::config::types::AgentRunnerKind::NAMES.join(", ")
            )));
        }
    }
    Ok(profiles)
}

pub(crate) fn parse_bool_flag(value: &str, field: &str) -> Result<bool, ConfigError> {
    let normalized = value.trim().to_lowercase();
    match normalized.as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(ConfigError::ParseError(format!("{} must be 'true' or 'false', got '{}'", field, other))),
    }
}

pub(crate) fn parse_optional_bool_flag(value: &str, field: &str) -> Result<Option<bool>, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inherit") { Ok(None) } else { parse_bool_flag(trimmed, field).map(Some) }
}

/// Agent job limit (DEV-153): a whole number; 0 pauses new jobs, empty (or
/// `inherit` in a project) means no limit of its own.
pub(crate) fn parse_max_parallel_jobs(value: &str, field: &str) -> Result<Option<usize>, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inherit") || trimmed.eq_ignore_ascii_case("unlimited") {
        return Ok(None);
    }
    trimmed
        .parse::<usize>()
        .map(Some)
        .map_err(|_| ConfigError::ParseError(format!("{field} must be a whole number (0 pauses new jobs), or empty for no limit")))
}

pub(crate) fn parse_custom_fields_from(value: &str) -> Result<CustomFieldsFrom, ConfigError> {
    CustomFieldsFrom::parse(value).ok_or_else(|| {
        ConfigError::ParseError(format!("ui_custom_fields_from must be one of: {} (got '{}')", CUSTOM_FIELDS_FROM_VALUES.join(", "), value.trim()))
    })
}

pub(crate) fn parse_optional_string(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inherit") { None } else { Some(trimmed.to_string()) }
}

/// `server.public_url` is empty (unset) or an http(s) address without
/// query or fragment, since `/task/<ID>` is appended to it.
pub(crate) fn validate_public_url(value: &str) -> Result<(), ConfigError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(());
    }
    crate::config::types::public_url_problem(value).map_or(Ok(()), |problem| Err(ConfigError::ParseError(problem)))
}

pub(crate) fn parse_review_reviewers(value: &str) -> Result<Vec<String>, ConfigError> {
    let trimmed = value.trim();
    let values = if trimmed.starts_with('[') || trimmed.starts_with('{') {
        serde_yaml_ng::from_str::<Vec<String>>(trimmed).map_err(|error| ConfigError::ParseError(format!("Invalid review.reviewers list: {error}")))?
    } else {
        value.split(',').map(str::to_string).collect()
    };
    crate::config::types::normalize_review_reviewers(&values)
}

/// `agent_worktree_cleanup_paths`: relative paths inside the worktree, as a
/// YAML list or comma-separated.
pub(crate) fn parse_cleanup_paths(value: &str) -> Result<Vec<String>, ConfigError> {
    let paths = parse_simple_csv(value);
    for path in &paths {
        crate::config::types::validate_cleanup_path(path).map_err(ConfigError::ParseError)?;
    }
    Ok(paths)
}

pub(crate) fn parse_simple_csv(value: &str) -> Vec<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    if let Ok(mut list) = serde_yaml_ng::from_str::<Vec<String>>(trimmed) {
        for entry in &mut list {
            *entry = entry.trim().to_string();
        }
        list.retain(|entry| !entry.is_empty());
        return list;
    }

    value.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| s.to_string()).collect()
}

/// Tag properties for `config set tag_properties` (DEV-20): a YAML/JSON map
/// (`{ui: {color: "#0ea5e9"}}`) or colour shorthand (`ui=#0ea5e9, backend=teal`).
/// Empty means none. Colours must be valid; names must be unique ignoring case.
pub fn parse_tag_properties(value: &str) -> Result<std::collections::BTreeMap<String, TagProperties>, ConfigError> {
    use std::collections::BTreeMap;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(BTreeMap::new());
    }
    let parsed: BTreeMap<String, TagProperties> = match serde_yaml_ng::from_str::<BTreeMap<String, TagProperties>>(trimmed) {
        Ok(map) => map,
        Err(_) if !trimmed.starts_with('{') => {
            let mut map = BTreeMap::new();
            for part in trimmed.split([',', ';', '\n']) {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let (name, color) =
                    part.split_once('=').ok_or_else(|| ConfigError::ParseError(format!("Tag colour '{part}' must be written as name=colour")))?;
                map.insert(name.trim().to_string(), TagProperties { color: Some(color.trim().to_string()), ..TagProperties::default() });
            }
            map
        }
        Err(_) => {
            return Err(ConfigError::ParseError("Tag properties must map tag names to properties, e.g. {ui: {color: \"#0ea5e9\"}}".into()));
        }
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = BTreeMap::new();
    for (name, mut props) in parsed {
        let name = name.trim().to_string();
        if name.is_empty() || name == "*" {
            return Err(ConfigError::ParseError("Tag properties need a tag name".into()));
        }
        if !seen.insert(name.to_lowercase()) {
            return Err(ConfigError::ParseError(format!("Tag '{name}' has properties more than once")));
        }
        if let Some(color) = props.color.as_mut() {
            *color = color.trim().to_string();
            if color.is_empty() {
                props.color = None;
            } else if !is_valid_tag_color(color) {
                return Err(ConfigError::ParseError(format!(
                    "Tag '{name}' has an unknown colour '{color}': use #rgb, #rrggbb or one of {}",
                    TAG_COLOR_NAMES.join(", ")
                )));
            }
        }
        if !props.is_empty() {
            out.insert(name, props);
        }
    }
    Ok(out)
}

/// Field properties for `config set custom_field_properties` (DEV-373): a
/// YAML/JSON map (`{affects: {type: version}}`) or type shorthand
/// (`affects=version, fixed_in=version`). Empty means none. Types must be
/// known; names must be unique ignoring case and not built-in fields.
pub fn parse_custom_field_properties(value: &str) -> Result<BTreeMap<String, CustomFieldProperties>, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(BTreeMap::new());
    }
    let parsed: BTreeMap<String, CustomFieldProperties> = match serde_yaml_ng::from_str::<BTreeMap<String, CustomFieldProperties>>(trimmed) {
        Ok(map) => map,
        Err(_) if !trimmed.starts_with('{') => {
            let mut map = BTreeMap::new();
            for part in trimmed.split([',', ';', '\n']) {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let (name, kind) = part.split_once('=').ok_or_else(|| ConfigError::ParseError(format!("Field type '{part}' must be written as name=type")))?;
                map.insert(name.trim().to_string(), CustomFieldProperties { field_type: Some(kind.trim().to_string()), ..CustomFieldProperties::default() });
            }
            map
        }
        Err(_) => {
            return Err(ConfigError::ParseError("Field properties must map field names to properties, e.g. {affects: {type: version}}".into()));
        }
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = BTreeMap::new();
    for (name, mut props) in parsed {
        let name = name.trim().to_string();
        if name.is_empty() || name == "*" {
            return Err(ConfigError::ParseError("Field properties need a field name".into()));
        }
        if let Some(canonical) = crate::utils::fields::is_reserved_field(&name) {
            return Err(ConfigError::ParseError(format!("Custom field '{name}' collides with built-in field '{canonical}'. Choose a different name.")));
        }
        if !seen.insert(name.to_lowercase()) {
            return Err(ConfigError::ParseError(format!("Field '{name}' has properties more than once")));
        }
        if let Some(kind) = props.field_type.as_mut() {
            *kind = kind.trim().to_ascii_lowercase();
            if kind.is_empty() {
                props.field_type = None;
            } else if CustomFieldType::parse(kind).is_none() {
                return Err(ConfigError::ParseError(format!("Field '{name}' has an unknown type '{kind}': use one of {}", CUSTOM_FIELD_TYPES.join(", "))));
            }
        }
        if !props.is_empty() {
            out.insert(name, props);
        }
    }
    Ok(out)
}

pub(crate) fn parse_alias_map<T>(value: &str, label: &str) -> Result<BTreeMap<String, T>, ConfigError>
where
    T: std::str::FromStr + DeserializeOwned,
    T::Err: std::fmt::Display,
{
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(BTreeMap::new());
    }

    fn insert_alias<T>(target: &mut BTreeMap<String, T>, raw_key: &str, value: T, label: &str) -> Result<(), ConfigError> {
        let canonical = raw_key.trim().to_ascii_lowercase();
        if canonical.is_empty() {
            return Err(ConfigError::ParseError(format!("{} alias cannot be empty", label)));
        }
        if target.contains_key(&canonical) {
            return Err(ConfigError::ParseError(format!("Duplicate {} alias '{}' detected", label, raw_key.trim())));
        }
        target.insert(canonical, value);
        Ok(())
    }

    if let Ok(map) = serde_yaml_ng::from_str::<BTreeMap<String, T>>(trimmed) {
        let mut out = BTreeMap::new();
        for (key, value) in map.into_iter() {
            insert_alias(&mut out, &key, value, label)?;
        }
        return Ok(out);
    }

    if let Ok(map) = serde_yaml_ng::from_str::<BTreeMap<String, String>>(trimmed) {
        let mut out = BTreeMap::new();
        for (k, raw) in map.into_iter() {
            let parsed = raw.parse::<T>().map_err(|err| ConfigError::ParseError(format!("Invalid {} '{}': {}", label, raw, err)))?;
            insert_alias(&mut out, &k, parsed, label)?;
        }
        return Ok(out);
    }

    let mut out = BTreeMap::new();
    for entry in trimmed.split([',', ';', '\n']) {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let (alias, target) = entry
            .split_once('=')
            .or_else(|| entry.split_once(':'))
            .ok_or_else(|| ConfigError::ParseError(format!("Alias entry '{}' must use '=' or ':' to separate alias and value", entry)))?;
        let parsed = target.trim().parse::<T>().map_err(|err| ConfigError::ParseError(format!("Invalid {} '{}': {}", label, target.trim(), err)))?;
        insert_alias(&mut out, alias, parsed, label)?;
    }

    if out.is_empty() {
        return Err(ConfigError::ParseError(format!("Unable to parse alias map for {}", label)));
    }

    Ok(out)
}

/// Explicit server-port intent for a global config save.
///
/// The canonical serializer only emits `server.port` when the value differs
/// from the built-in default, which would silently drop an explicit pin for
/// the default port on every rewrite. The intent decides whether the key is
/// kept: pin-preserving by default (unrelated mutations), forced when this
/// save is itself an explicit port request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerPortSaveIntent {
    /// Emit `server.port` iff the existing file on disk already sets it:
    /// unrelated mutations and round-trips preserve an explicit pin, while
    /// fresh/implicit configs never gain the key.
    PreserveExisting,
    /// This save is an explicit port request (e.g. `config set
    /// server.port 8080`): always emit the key, even for the default value.
    ExplicitPin,
}

/// Save global configuration to tasks_dir/config.yml
pub fn save_global_config(tasks_dir: &Path, config: &GlobalConfig) -> Result<(), ConfigError> {
    save_global_config_with_port(tasks_dir, config, ServerPortSaveIntent::PreserveExisting)
}

/// Save global configuration with explicit server-port intent.
///
/// Callers are expected to have loaded (and, in the candidate pipeline,
/// validated) the existing configuration before writing: a present but
/// malformed config file blocks those paths before this save runs, so the
/// `PreserveExisting` presence read below only ever sees a file that
/// parse-verified callers already accepted.
pub fn save_global_config_with_port(tasks_dir: &Path, config: &GlobalConfig, port_intent: ServerPortSaveIntent) -> Result<(), ConfigError> {
    write_global_config(tasks_dir, config, port_intent, true)
}

/// Replace the global config file with canonical YAML of `config`, dropping
/// its comments and unknown keys (`config init --force`).
pub fn overwrite_global_config(tasks_dir: &Path, config: &GlobalConfig) -> Result<(), ConfigError> {
    write_global_config(tasks_dir, config, ServerPortSaveIntent::PreserveExisting, false)
}

fn write_global_config(tasks_dir: &Path, config: &GlobalConfig, port_intent: ServerPortSaveIntent, patch: bool) -> Result<(), ConfigError> {
    let config_path = crate::utils::paths::global_config_path(tasks_dir);

    // Ensure the tasks directory exists
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent).map_err(|e| ConfigError::IoError(format!("Failed to create tasks directory: {}", e)))?;
    }

    let explicit_server_port = match port_intent {
        ServerPortSaveIntent::ExplicitPin => true,
        ServerPortSaveIntent::PreserveExisting => crate::config::persistence::config_file_server_port(&config_path, "global config").ok().flatten().is_some(),
    };

    // Patch the file the user wrote; canonical nested format otherwise (DEV-811).
    let existing = if patch { fs::read_to_string(&config_path).ok() } else { None };
    let config_yaml = crate::config::normalization::to_global_yaml_preserving(
        existing.as_deref(),
        config,
        crate::config::normalization::GlobalYamlOptions { explicit_server_port },
    );

    // Agent profiles are command sources (DEV-259): the hook keeps a
    // trusted workspace trusted across LoTaR's own config writes.
    crate::config::write_hook::write(tasks_dir, || crate::storage::safety::atomic_write_file(&config_path, &config_yaml))
        .map_err(|e| ConfigError::IoError(format!("Failed to write global config: {}", e)))?;

    // Invalidate cache for this tasks_dir
    crate::config::resolution::invalidate_config_cache_for(Some(tasks_dir));
    crate::utils::identity::invalidate_identity_cache(Some(tasks_dir));

    Ok(())
}

/// Save updated project configuration to tasks_dir/{project}/config.yml
pub fn save_project_config(tasks_dir: &Path, project_prefix: &str, config: &ProjectConfig) -> Result<(), ConfigError> {
    write_project_config(tasks_dir, project_prefix, config, true)
}

/// Replace the project's config file with canonical YAML of `config`,
/// dropping its comments and unknown keys (`config init --force`).
pub fn overwrite_project_config(tasks_dir: &Path, project_prefix: &str, config: &ProjectConfig) -> Result<(), ConfigError> {
    write_project_config(tasks_dir, project_prefix, config, false)
}

fn write_project_config(tasks_dir: &Path, project_prefix: &str, config: &ProjectConfig, patch: bool) -> Result<(), ConfigError> {
    if let Err(e) = crate::storage::safety::validate_project_prefix(project_prefix) {
        return Err(ConfigError::IoError(e));
    }
    let project_dir = crate::utils::paths::project_dir(tasks_dir, project_prefix);
    let config_path = crate::utils::paths::project_config_path(tasks_dir, project_prefix);

    // Ensure the project directory exists
    fs::create_dir_all(&project_dir).map_err(|e| ConfigError::IoError(format!("Failed to create project directory: {}", e)))?;

    let config_yaml =
        if patch { preserving_project_yaml(tasks_dir, project_prefix, config) } else { crate::config::normalization::to_canonical_project_yaml(config) };

    crate::config::write_hook::write(tasks_dir, || crate::storage::safety::atomic_write_file(&config_path, &config_yaml))
        .map_err(|e| ConfigError::IoError(format!("Failed to write project config: {}", e)))?;

    // Invalidate cache for this tasks_dir
    crate::config::resolution::invalidate_config_cache_for(Some(tasks_dir));
    crate::utils::identity::invalidate_identity_cache(Some(tasks_dir));

    Ok(())
}

/// The YAML a write of `config` puts in the project's config file: the file
/// on disk with only the changed keys patched in, so hand-written comments and
/// formatting survive (DEV-407, DEV-811).
pub fn preserving_project_yaml(tasks_dir: &Path, project_prefix: &str, config: &ProjectConfig) -> String {
    let existing = fs::read_to_string(crate::utils::paths::project_config_path(tasks_dir, project_prefix)).ok();
    crate::config::normalization::to_project_yaml_preserving(project_prefix, existing.as_deref(), config)
}

/// Compute the project config that auto-population would write, without
/// writing it. Returns `None` when no member changes are needed; otherwise the
/// updated config (for the caller to persist or stage transactionally, DEV-55)
/// and the effective member list.
pub fn plan_auto_populated_project_config(
    tasks_dir: &Path,
    project_prefix: &str,
    base_members: &[String],
    new_members: &[String],
) -> Result<Option<(crate::config::types::ProjectConfig, Vec<String>)>, ConfigError> {
    if new_members.is_empty() {
        return Ok(None);
    }

    let mut project_config = crate::config::persistence::load_project_config_from_dir(project_prefix, tasks_dir)?;

    let mut effective: Vec<String> = if let Some(existing) = project_config.members.clone() {
        existing
    } else {
        base_members.iter().map(|value| value.trim().to_string()).filter(|value| !value.is_empty()).collect()
    };

    let mut changed = false;
    for candidate in new_members {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            continue;
        }
        let already_present = effective.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed));
        if !already_present {
            effective.push(trimmed.to_string());
            changed = true;
        }
    }

    if !changed {
        return Ok(None);
    }

    effective.sort_by_key(|a| a.to_ascii_lowercase());
    project_config.members = Some(effective.clone());
    Ok(Some((project_config, effective)))
}

/// Update a specific field in global or project configuration.
///
/// Compatibility wrapper: builds one validated candidate through the shared
/// DEV-71 pipeline (schema, config, resolved, and real-task validation before
/// a single atomic write). Dotted canonical field names are accepted. See
/// [`crate::config::candidate`].
pub fn update_config_field(tasks_dir: &Path, field: &str, value: &str, project_prefix: Option<&str>) -> Result<ValidationResult, ConfigError> {
    let scope = match project_prefix {
        Some(prefix) => crate::config::candidate::ConfigScope::Project(prefix.to_string()),
        None => crate::config::candidate::ConfigScope::Global,
    };
    let result = crate::config::candidate::apply_config_set(
        tasks_dir,
        &scope,
        &crate::config::candidate::ConfigSetRequest { entries: vec![(field.to_string(), value.to_string())], force: false, dry_run: false },
    )?;
    Ok(result.validation)
}

/// Apply a field update to GlobalConfig, through the setter its
/// [`crate::config::fields::CONFIG_FIELDS`] row names.
pub fn apply_field_to_global_config(config: &mut GlobalConfig, field: &str, value: &str) -> Result<(), ConfigError> {
    setter(field)
        .and_then(|setter| setter.set_global(config, field, value))
        .unwrap_or_else(|| Err(ConfigError::ParseError(format!("Unknown global config field: {}", field))))
}

/// Apply a field update to ProjectConfig, through the field's setter.
pub fn apply_field_to_project_config(config: &mut ProjectConfig, field: &str, value: &str) -> Result<(), ConfigError> {
    setter(field)
        .and_then(|setter| setter.set_project(config, field, value))
        .unwrap_or_else(|| Err(ConfigError::ParseError(format!("Unknown project config field: {}", field))))
}

fn setter(field: &str) -> Option<&'static dyn crate::config::field_kinds::FieldSetter> {
    crate::config::fields::lookup(field).and_then(|meta| meta.setter)
}

/// Valid canonical field names for the given scope (see [`crate::config::fields`]).
pub fn valid_fields(is_global: bool) -> &'static [&'static str] {
    crate::config::fields::settable_fields(is_global)
}

/// Validate that a (canonical flat) field name is valid for the given scope.
pub fn validate_field_name(field: &str, is_global: bool) -> Result<(), ConfigError> {
    let valid_fields = valid_fields(is_global);
    if !valid_fields.contains(&field) {
        let scope = if is_global { "global" } else { "project" };
        return Err(ConfigError::ParseError(format!("Invalid {} config field: '{}'. Valid fields: {}", scope, field, valid_fields.join(", "))));
    }
    Ok(())
}

/// Canonicalize a config-set field name for the given scope (DEV-71).
///
/// Shipped flat names pass through unchanged. Documented dotted canonical
/// names resolve through the alias catalog in [`crate::config::fields`], including
/// the exceptions (`default.strict_members` -> `strict_members`,
/// `issue.tags` -> `tags`). Unknown names and aliases whose target is not
/// settable in the requested scope are rejected.
pub fn canonicalize_field_name(field: &str, is_global: bool) -> Result<String, ConfigError> {
    let trimmed = field.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::ParseError("Config field name cannot be empty".to_string()));
    }
    let valid_fields = valid_fields(is_global);
    if valid_fields.contains(&trimmed) {
        return Ok(trimmed.to_string());
    }
    if let Some(flat) = crate::config::fields::flat_for_alias(trimmed) {
        if valid_fields.contains(&flat) {
            return Ok(flat.to_string());
        }
        let scope = if is_global { "global" } else { "project" };
        return Err(ConfigError::ParseError(format!("Canonical field '{}' maps to '{}' which is not settable for {} configurations", trimmed, flat, scope)));
    }
    if let Some(hint) = retired_field_hint(trimmed) {
        return Err(ConfigError::ParseError(hint));
    }
    let scope = if is_global { "global" } else { "project" };
    Err(ConfigError::ParseError(format!(
        "Invalid {} config field: '{}'. Valid flat fields: {} (dotted canonical aliases such as 'default.priority' or 'issue.states' are also accepted)",
        scope,
        trimmed,
        valid_fields.join(", ")
    )))
}

/// Explain settings that were removed, instead of listing every valid field.
fn retired_field_hint(field: &str) -> Option<String> {
    let lower = field.to_ascii_lowercase();
    if lower.starts_with("agent_on_") || lower.starts_with("agent.automation") {
        return Some(format!(
            "'{field}' was removed: agent job status changes and reassignment are automation rules now. \
             Add a rule with on.job_started / job_completed / job_failed / job_cancelled to \
             automation.yml (see `lotar help automation`)."
        ));
    }
    None
}

/// If `field` (flat or dotted) canonicalizes to a global-only field, return
/// its canonical name. Used to auto-promote `config set server.port 9000` and
/// friends to the global scope without requiring `--global`.
pub fn is_global_only_field_name(field: &str) -> Option<String> {
    let canonical = canonicalize_field_name(field, true).ok()?;
    if valid_fields(false).contains(&canonical.as_str()) { None } else { Some(canonical) }
}

/// Validate that a field value is valid for the given field, with the check
/// its [`crate::config::fields::CONFIG_FIELDS`] row names. Fields without a
/// check accept any value.
pub fn validate_field_value(field: &str, value: &str) -> Result<(), ConfigError> {
    use crate::config::field_kinds::ValueCheck;
    let Some(meta) = crate::config::fields::lookup(field) else {
        return Ok(());
    };
    match (meta.check, meta.setter) {
        (ValueCheck::With(check), _) => check(field, value),
        (ValueCheck::Parse, Some(setter)) => setter.parse_only(field, value),
        _ => Ok(()),
    }
}

/// Clear a specific field in a project configuration (remove the override).
///
/// Field-precise: clearing a nested agent setting (for example
/// `agent_worktree_dir`) clears only that subfield and preserves sibling
/// settings; emptied sections are pruned instead of leaving empty shells.
/// Unknown fields, and overrides that can't be removed, are rejected.
pub fn clear_project_override_field(config: &mut ProjectConfig, field: &str) -> Result<(), ConfigError> {
    setter(field).and_then(|setter| setter.clear_project(config)).ok_or_else(|| ConfigError::ParseError(format!("Unknown project config field: {}", field)))
}

/// Clear a specific override in a project configuration and save it.
///
/// Compatibility wrapper routed through the shared DEV-71 candidate pipeline
/// (validation before a single atomic write).
pub fn clear_project_field(tasks_dir: &Path, project_prefix: &str, field: &str) -> Result<(), ConfigError> {
    let scope = crate::config::candidate::ConfigScope::Project(project_prefix.to_string());
    crate::config::candidate::apply_config_set(
        tasks_dir,
        &scope,
        &crate::config::candidate::ConfigSetRequest { entries: vec![(field.to_string(), String::new())], force: false, dry_run: false },
    )?;
    Ok(())
}

#[cfg(test)]
#[path = "set_golden_tests.rs"]
mod set_golden_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Priority, TaskType};

    #[test]
    fn clearing_default_priority_uses_none() {
        let mut config = ProjectConfig::new("demo".to_string());
        config.default_priority = Some(Priority::from("Existing"));

        apply_field_to_project_config(&mut config, "default_priority", " ").expect("should allow clearing values");

        assert!(config.default_priority.is_none());
    }

    #[test]
    fn setting_custom_default_priority_preserves_token() {
        let mut config = ProjectConfig::new("demo".to_string());

        apply_field_to_project_config(&mut config, "default_priority", "🔥 Hot").expect("custom priority should be accepted");

        let stored = config.default_priority.expect("priority should be set").as_str().to_string();
        assert_eq!(stored, "🔥 Hot");
    }

    #[test]
    fn clearing_default_status_uses_none() {
        let mut config = ProjectConfig::new("demo".to_string());
        config.default_status = Some(TaskStatus::from("Todo"));

        apply_field_to_project_config(&mut config, "default_status", "").expect("should allow clearing default status");

        assert!(config.default_status.is_none());
    }

    #[test]
    fn parse_alias_map_accepts_mixed_delimiters() {
        let raw = "feat=Feature; bug : Bug\nchore=Chore";
        let parsed = parse_alias_map::<TaskType>(raw, "branch type alias").expect("alias map should parse");
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed.get("feat").unwrap().to_string(), "Feature");
        assert_eq!(parsed.get("bug").unwrap().to_string(), "Bug");
        assert_eq!(parsed.get("chore").unwrap().to_string(), "Chore");
    }

    #[test]
    fn parse_alias_map_normalizes_keys_to_lowercase() {
        let raw_yaml = r#"{ Feat: Feature, BUGFIX: Bug }"#;
        let parsed = parse_alias_map::<TaskType>(raw_yaml, "branch type alias").expect("alias map should parse");
        assert!(parsed.contains_key("feat"));
        assert!(parsed.contains_key("bugfix"));
    }

    #[test]
    fn parse_alias_map_rejects_duplicate_aliases() {
        let raw = "feat=Feature,FEAT=Bug";
        let err = parse_alias_map::<TaskType>(raw, "branch type alias").expect_err("duplicate aliases should error");
        assert!(format!("{}", err).contains("Duplicate branch type alias"));
    }

    #[test]
    fn parse_alias_map_rejects_empty_alias_keys() {
        let err = parse_alias_map::<TaskType>("=Feature", "branch type alias").expect_err("empty alias should error");
        assert!(format!("{}", err).contains("alias cannot be empty"));
    }

    #[test]
    fn custom_issue_states_are_trimmed_and_preserved() {
        let mut config = ProjectConfig::new("demo".to_string());

        apply_field_to_project_config(&mut config, "issue_states", "Queued, In QA").expect("custom states should be accepted");

        let states = config.issue_states.expect("states should be set").values.into_iter().map(|status| status.as_str().to_string()).collect::<Vec<_>>();
        assert_eq!(states, vec!["Queued", "In QA"]);
    }

    #[test]
    fn issue_states_empty_entries_error() {
        let mut config = ProjectConfig::new("demo".to_string());

        let err = apply_field_to_project_config(&mut config, "issue_states", "Todo, , Done").expect_err("should reject empty entries");

        assert!(format!("{}", err).contains("entries cannot be empty"));
    }

    #[test]
    fn validation_allows_clearing_optional_fields() {
        assert!(validate_field_value("default_priority", "").is_ok());
        assert!(validate_field_value("default_status", "").is_ok());
    }
}
