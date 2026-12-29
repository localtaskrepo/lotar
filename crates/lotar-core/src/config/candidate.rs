//! One validated candidate per config-set operation (DEV-71).
//!
//! Every mutation path (CLI `config set`, REST/MCP `ConfigService::set`, and
//! the `update_config_field` compatibility wrapper) builds a single candidate
//! here: field names are canonicalized through the shared dotted-to-flat table,
//! all requested entries are applied, schema,
//! config, resolved, and real-task validations run against a
//! precedence-faithful in-memory resolution snapshot, and exactly one atomic
//! write persists the result. The pipeline runs once without a lock, and again
//! under the config's storage lock when there is something to write, so the
//! candidate builds on what the file holds then (DEV-2258). Dry runs omit the
//! second run. Rejected changes leave the target file bytes untouched,
//! create no configuration artifacts, and never bootstrap storage.
//! A candidate identical to the ORIGINAL RAW configuration (DEV-102) is an
//! effective no-op: the write, cache invalidation, and any caller-visible
//! "updated" signal are suppressed, while the full validation contract —
//! invalid values, malformed current configuration, task conflicts, and the
//! force boundary — still applies unchanged. Equality is judged on the raw
//! override structs, not the resolved view: creating an explicit override
//! equal to an inherited default is a genuine provenance change.

// Per-field flags (`crate::config::fields`): only `resolved_relevant` fields
// need per-project revalidation after a global change, and only
// `task_conflict` fields can invalidate existing tasks.
use crate::config::fields::{is_resolved_relevant, is_task_conflict_field};
use crate::config::operations::{
    apply_field_to_global_config, apply_field_to_project_config, canonicalize_field_name, clear_project_override_field, validate_field_value,
};
use crate::config::resolution;
use crate::config::types::{ConfigError, GlobalConfig, ProjectConfig, ResolvedConfig};
use crate::config::validation::ConfigValidator;
use crate::config::validation::errors::{ValidationError, ValidationResult};
use crate::storage::task::Task;
use crate::types::enum_token_eq;
use crate::utils::file_version::{read_if_exists, version_of};
use crate::utils::project::{find_project, resolve_project_input};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Scope a config-set operation applies to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigScope {
    Global,
    Project(String),
}

impl ConfigScope {
    fn path(&self, tasks_dir: &Path) -> PathBuf {
        match self {
            ConfigScope::Global => crate::utils::paths::global_config_path(tasks_dir),
            ConfigScope::Project(prefix) => crate::utils::paths::project_config_path(tasks_dir, prefix),
        }
    }

    /// The version of this scope's config file, for
    /// [`ConfigSetRequest::expected_version`]. Read it before the config: a
    /// change in between then refuses the save, and doesn't get lost.
    pub fn version(&self, tasks_dir: &Path) -> std::io::Result<String> {
        Ok(version_of(read_if_exists(&self.path(tasks_dir))?.as_deref()))
    }
}

/// A config-set request: raw field names and values in any order.
pub struct ConfigSetRequest {
    pub entries: Vec<(String, String)>,
    /// CLI-only escape hatch: allows applying despite task-compatibility
    /// conflicts. Schema errors, malformed configuration files, and failed
    /// task enumeration are never force-escapable.
    pub force: bool,
    /// Run the full validation pipeline and skip only the write.
    pub dry_run: bool,
    /// The [`ConfigScope::version`] the caller read: another file by now
    /// refuses the request (DEV-2271).
    pub expected_version: Option<String>,
}

/// Outcome of an applied (or dry-run) candidate.
pub struct ConfigSetResult {
    /// Whether the configuration file was written: always false for dry
    /// runs and for candidates identical to the stored raw configuration
    /// (DEV-102 no-ops skip the write, cache invalidation, and events).
    pub updated: bool,
    /// Validation feedback for the after-state (warnings may include forced
    /// task conflicts; pre-existing issues are surfaced, not hidden).
    pub validation: ValidationResult,
    /// Canonical (flat) names of the fields this request covers.
    pub normalized_fields: Vec<String>,
    /// The version of the config file after this request.
    pub version: String,
}

/// Canonicalize request entries and reject ambiguous duplicates.
///
/// Multiple spellings that map to the same canonical field (for example
/// `tags` and `issue.tags`) are accepted when they carry the identical value
/// and rejected deterministically when their values differ, regardless of
/// input order.
pub fn canonicalize_entries(entries: &[(String, String)], is_global: bool) -> Result<Vec<(String, String)>, ConfigError> {
    let mut canonical: Vec<(String, String)> = Vec::new();
    for (raw_name, raw_value) in entries {
        let canonical_field =
            canonicalize_field_name(raw_name, is_global).map_err(|e| ConfigError::ParseError(format!("Invalid config entry '{}': {}", raw_name.trim(), e)))?;
        match canonical.iter_mut().find(|(field, _)| *field == canonical_field) {
            Some((_, existing)) if existing != raw_value => {
                // Report the pair sorted so the message is identical
                // regardless of input order.
                let (first, second) =
                    if existing.trim() <= raw_value.trim() { (existing.trim(), raw_value.trim()) } else { (raw_value.trim(), existing.trim()) };
                return Err(ConfigError::ParseError(format!(
                    "Conflicting duplicate entries for configuration field '{}' ('{}' vs '{}'); supply a single value",
                    canonical_field, first, second
                )));
            }
            Some(_) => {}
            None => canonical.push((canonical_field, raw_value.clone())),
        }
    }
    canonical.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(canonical)
}

/// Build, validate, and (unless dry-running) atomically save one candidate.
/// Changes made at the same time all stay; of the same field, the last one.
pub fn apply_config_set(tasks_dir: &Path, scope: &ConfigScope, request: &ConfigSetRequest) -> Result<ConfigSetResult, ConfigError> {
    // Without the lock first: a dry run, a rejected change and one that
    // changes nothing leave no lock file and wait for nobody.
    let preview = run_config_set(tasks_dir, scope, request, false)?;
    if request.dry_run || !preview.updated {
        return Ok(ConfigSetResult { updated: false, ..preview });
    }
    crate::config::lock::with_config_lock(tasks_dir, scope, || run_config_set(tasks_dir, scope, request, true))
}

/// Read, validate and, with `write`, save. Without it, `updated` says
/// whether the write would change the file.
fn run_config_set(tasks_dir: &Path, scope: &ConfigScope, request: &ConfigSetRequest, write: bool) -> Result<ConfigSetResult, ConfigError> {
    let is_global = matches!(scope, ConfigScope::Global);
    // Before anything is read or validated: the caller's values are stale, whatever the file holds now.
    let version = scope.version(tasks_dir)?;
    if request.expected_version.as_ref().is_some_and(|expected| *expected != version) {
        let name = if is_global { "global" } else { "project" };
        return Err(ConfigError::Conflict(format!("The {name} config changed since it was loaded; nothing was saved. Load it again and repeat your change")));
    }
    let canonical = canonicalize_entries(&request.entries, is_global)?;
    if canonical.is_empty() {
        return Ok(ConfigSetResult { updated: false, validation: ValidationResult::new(), normalized_fields: Vec::new(), version });
    }

    validate_raw_entries(tasks_dir, &canonical, is_global)?;

    let validator = ConfigValidator::new(tasks_dir);
    let global_base = load_global_base(tasks_dir)?;

    let mut validation = ValidationResult::new();
    let mut conflicts: Vec<String> = Vec::new();

    let updated = match scope {
        ConfigScope::Global => {
            // A request for the default sets it, also to the built-in value.
            let default_is_set = || canonical.iter().any(|(field, _)| field == "default_priority") || resolution::default_priority_is_set(tasks_dir, None);
            let mut candidate = global_base.clone();
            for (field, value) in &canonical {
                apply_field_to_global_config(&mut candidate, field, value)?;
                // The setter only shortens a name; here it finds its project as
                // `--project` does, never one that shares the prefix (DEV-1698).
                if field == "default_project" {
                    candidate.default_project = resolve_project_input(value.trim(), tasks_dir);
                }
            }
            block_newly_introduced_errors(&validator.validate_global_config(&global_base), &validator.validate_global_config(&candidate), "global")?;

            let before_resolved = resolution::preview_base_resolved(&global_base);
            let after_resolved = resolution::preview_base_resolved(&candidate);
            block_newly_introduced_errors(
                &validator.validate_resolved_config(&before_resolved, default_is_set),
                &validator.validate_resolved_config(&after_resolved, default_is_set),
                "resolved global",
            )?;
            validation.merge(validator.validate_global_config(&candidate));
            validation.merge(validator.validate_resolved_config(&after_resolved, default_is_set));

            let changed: Vec<&str> = canonical.iter().map(|(field, _)| field.as_str()).filter(|field| is_resolved_relevant(field)).collect();
            if !changed.is_empty() {
                // Enumerate real projects fail-closed: a malformed project
                // config or task file must block the change rather than
                // silently shrinking the affected set.
                let mut projects = crate::utils::filesystem::list_visible_subdirs(tasks_dir);
                projects.sort_by(|a, b| a.0.cmp(&b.0));
                for (prefix, dir) in projects {
                    let project_cfg = load_project_base(tasks_dir, &prefix)?;
                    let affected: Vec<&str> = changed.iter().copied().filter(|field| !project_overrides_field(&project_cfg, field)).collect();
                    if affected.is_empty() {
                        continue;
                    }
                    let before = resolution::preview_project_resolved(&global_base, &project_cfg);
                    let after = resolution::preview_project_resolved(&candidate, &project_cfg);
                    block_newly_introduced_errors(
                        &validator.validate_resolved_config(&before, default_is_set),
                        &validator.validate_resolved_config(&after, default_is_set),
                        &format!("resolved project '{}'", prefix),
                    )?;
                    collect_task_conflicts(&before, &after, &affected, &dir, &prefix, &mut conflicts)?;
                }
            }

            // An explicit server.port request in this mutation pins the
            // port even when the value equals the built-in default, so the
            // canonical serializer must emit the key; unrelated mutations
            // preserve any existing pin via the save adapter's default.
            let port_requested = canonical.iter().any(|(field, _)| field == "server_port");
            let port_intent = if port_requested {
                crate::config::operations::ServerPortSaveIntent::ExplicitPin
            } else {
                crate::config::operations::ServerPortSaveIntent::PreserveExisting
            };

            // DEV-102 no-op boundary: the write is skipped only when the
            // stored file already exists, the complete candidate equals the
            // original RAW global config, and any explicit port request
            // re-pins a port the file already carries. A pin request
            // without a stored pin is a genuine provenance change even for
            // the built-in default value (the serializer would emit the
            // key); a missing file means the save itself is the change
            // (bootstrap/creation semantics, e.g. project creation).
            let global_path = crate::utils::paths::global_config_path(tasks_dir);
            let port_pin_missing =
                port_requested && crate::config::persistence::config_file_server_port(&global_path, "global config").ok().flatten().is_none();
            let changed = !global_path.exists() || candidate != global_base || port_pin_missing;

            report_conflicts(request, &conflicts, &mut validation)?;
            if changed && write {
                save_global(tasks_dir, &candidate, port_intent)?;
            }
            changed
        }
        ConfigScope::Project(prefix) => {
            let project_base = load_project_base(tasks_dir, prefix)?;
            let mut candidate = project_base.clone();
            for (field, value) in &canonical {
                if value.trim().is_empty() {
                    clear_project_override_field(&mut candidate, field)?;
                } else {
                    apply_field_to_project_config(&mut candidate, field, value)?;
                }
            }
            block_newly_introduced_errors(
                &validator.validate_project_config(&project_base),
                &validator.validate_project_config(&candidate),
                &format!("project '{}'", prefix),
            )?;

            // The candidate's own value, as the saved one may be cleared here.
            let default_is_set = || candidate.default_priority.is_some() || resolution::default_priority_is_set(tasks_dir, None);
            let before = resolution::preview_project_resolved(&global_base, &project_base);
            let after = resolution::preview_project_resolved(&global_base, &candidate);
            block_newly_introduced_errors(
                &validator.validate_resolved_config(&before, default_is_set),
                &validator.validate_resolved_config(&after, default_is_set),
                &format!("resolved project '{}'", prefix),
            )?;
            validation.merge(validator.validate_project_config(&candidate));
            validation.merge(validator.validate_resolved_config(&after, default_is_set));

            let changed: Vec<&str> = canonical.iter().map(|(field, _)| field.as_str()).filter(|field| is_resolved_relevant(field)).collect();
            if !changed.is_empty() {
                collect_task_conflicts(&before, &after, &changed, &tasks_dir.join(prefix), prefix, &mut conflicts)?;
            }

            // DEV-102 no-op boundary: skip the write only when the stored
            // project config already exists and the complete candidate
            // equals the original RAW override layer. A missing file means
            // creation semantics (the write is the change); an explicit
            // override equal to an inherited default differs from `None`
            // and is therefore a genuine provenance change.
            let changed = !crate::utils::paths::project_config_path(tasks_dir, prefix).exists() || candidate != project_base;
            report_conflicts(request, &conflicts, &mut validation)?;
            if changed && write {
                save_project(tasks_dir, prefix, &candidate)?;
            }
            changed
        }
    };

    let version = if updated && write { scope.version(tasks_dir)? } else { version };
    let normalized_fields = canonical.into_iter().map(|(field, _)| field).collect();
    Ok(ConfigSetResult { updated, validation, normalized_fields, version })
}

/// Enforce the conflict/force boundary. It runs identically for a no-op
/// (DEV-102): only the write, and with it the cache invalidation inside the
/// save adapters, is skipped when nothing changed, so stored bytes and mtime
/// are preserved and callers see `updated: false`.
fn report_conflicts(request: &ConfigSetRequest, conflicts: &[String], validation: &mut ValidationResult) -> Result<(), ConfigError> {
    if conflicts.is_empty() {
        return Ok(());
    }
    if !request.force {
        return Err(ConfigError::ParseError(format!(
            "Configuration change blocked due to task conflicts:\n  - {}\nUse --force to apply anyway (schema and malformed-file errors still block), or fix the conflicting tasks first.",
            conflicts.join("\n  - ")
        )));
    }
    validation.warnings.extend(conflicts.iter().map(|conflict| ValidationError::warning(None, conflict.clone())));
    Ok(())
}

fn save_global(tasks_dir: &Path, candidate: &GlobalConfig, port_intent: crate::config::operations::ServerPortSaveIntent) -> Result<(), ConfigError> {
    crate::config::operations::save_global_config_with_port(tasks_dir, candidate, port_intent)
}

fn save_project(tasks_dir: &Path, prefix: &str, candidate: &ProjectConfig) -> Result<(), ConfigError> {
    crate::config::operations::save_project_config(tasks_dir, prefix, candidate)
}

fn malformed(what: &str, path: &Path, err: &ConfigError) -> ConfigError {
    ConfigError::ParseError(match err {
        ConfigError::Io(_) => format!("Malformed {what} at {} (required for validation): {err}", path.display()),
        // A parse error names the file itself.
        _ => format!("Malformed {what} (required for validation): {err}"),
    })
}

/// Fail-closed loads of the configuration being modified or consulted.
/// A missing file is a legitimate default base; a malformed file must block.
fn load_global_base(tasks_dir: &Path) -> Result<GlobalConfig, ConfigError> {
    let path = crate::utils::paths::global_config_path(tasks_dir);
    if path.exists() {
        crate::config::persistence::load_global_config(Some(tasks_dir)).map_err(|e| malformed("global config", &path, &e))
    } else {
        Ok(GlobalConfig::default())
    }
}

fn load_project_base(tasks_dir: &Path, prefix: &str) -> Result<ProjectConfig, ConfigError> {
    let path = crate::utils::paths::project_config_path(tasks_dir, prefix);
    if path.exists() {
        crate::config::persistence::load_project_config_from_dir(prefix, tasks_dir).map_err(|e| malformed(&format!("config for project '{prefix}'"), &path, &e))
    } else {
        Ok(ProjectConfig::new(prefix.to_string()))
    }
}

/// Schema-validate the RAW value strings of canonicalized entries.
///
/// Shared by the candidate pipeline and `ConfigService::set` so the CLI and
/// REST/MCP enforce the exact same invalid-value contract BEFORE any rewrite
/// (including the dedup-to-clear conversion): a malformed value can never
/// normalize its way into an accepted clear. Schema errors are never
/// force-escapable. Project-scope empty values express "clear this override"
/// and skip value schema checks — empties reach validation only where the
/// field's validator accepts them as clears. A default project that names an
/// existing project is valid as it is, also when the name is no valid prefix.
pub fn validate_raw_entries(tasks_dir: &Path, canonical: &[(String, String)], is_global: bool) -> Result<(), ConfigError> {
    for (field, value) in canonical {
        if !is_global && value.trim().is_empty() {
            continue;
        }
        if field == "default_project" && find_project(value.trim(), tasks_dir).is_some() {
            continue;
        }
        validate_field_value(field, value).map_err(|e| ConfigError::ParseError(format!("Invalid value for '{}': {}", field, e)))?;
    }
    Ok(())
}

/// Block only on errors the candidate newly introduces: pre-existing errors in
/// an already-broken configuration must not make every unrelated update fail.
fn block_newly_introduced_errors(before: &ValidationResult, after: &ValidationResult, label: &str) -> Result<(), ConfigError> {
    let before_keys: HashSet<String> = before.errors.iter().map(|e| e.to_string()).collect();
    let introduced: Vec<String> = after.errors.iter().filter(|e| !before_keys.contains(&e.to_string())).map(|e| e.to_string()).collect();
    if introduced.is_empty() {
        Ok(())
    } else {
        Err(ConfigError::ParseError(format!("Validation failed for {} configuration:\n{}", label, introduced.join("\n"))))
    }
}

/// Whether a project-level config overrides the given canonical field (and
/// therefore shields the project from a global change of that field).
fn project_overrides_field(cfg: &ProjectConfig, field: &str) -> bool {
    match field {
        "issue_states" => cfg.issue_states.is_some(),
        "issue_done_states" => cfg.issue_done_states.is_some(),
        "issue_waiting_states" => cfg.issue_waiting_states.is_some(),
        "issue_blocked_states" => cfg.issue_blocked_states.is_some(),
        "issue_work_states" => cfg.issue_work_states.is_some(),
        "issue_merging_states" => cfg.issue_merging_states.is_some(),
        "issue_review_states" => cfg.issue_review_states.is_some(),
        "issue_wont_do_states" => cfg.issue_wont_do_states.is_some(),
        "issue_types" => cfg.issue_types.is_some(),
        "issue_bug_types" => cfg.issue_bug_types.is_some(),
        "issue_priorities" => cfg.issue_priorities.is_some(),
        "tags" => cfg.tags.is_some(),
        "custom_fields" => cfg.custom_fields.is_some(),
        "default_tags" => cfg.default_tags.is_some(),
        "default_assignee" => cfg.default_assignee.is_some(),
        "default_reporter" => cfg.default_reporter.is_some(),
        "default_priority" => cfg.default_priority.is_some(),
        "default_status" => cfg.default_status.is_some(),
        "members" => cfg.members.is_some(),
        "strict_members" => cfg.strict_members.is_some(),
        "branch_type_aliases" => cfg.branch_type_aliases.is_some(),
        "branch_status_aliases" => cfg.branch_status_aliases.is_some(),
        "tag_properties" => cfg.tag_properties.is_some(),
        "custom_field_properties" => cfg.custom_field_properties.is_some(),
        "branch_priority_aliases" => cfg.branch_priority_aliases.is_some(),
        _ => false,
    }
}

/// Compare per-task enum membership before/after the candidate and record
/// newly invalid tasks. Tasks already invalid under the current resolution
/// are preserved, not blocking; malformed task files fail closed.
fn collect_task_conflicts(
    before: &ResolvedConfig,
    after: &ResolvedConfig,
    fields: &[&str],
    project_dir: &Path,
    prefix: &str,
    conflicts: &mut Vec<String>,
) -> Result<(), ConfigError> {
    let needs_tasks = fields.iter().any(|field| {
        is_task_conflict_field(field)
            && match *field {
                "issue_states" => !status_lists_equal(&before.issue_states.values, &after.issue_states.values),
                "issue_types" => !type_lists_equal(&before.issue_types.values, &after.issue_types.values),
                "issue_priorities" => !priority_lists_equal(&before.issue_priorities.values, &after.issue_priorities.values),
                _ => false,
            }
    });
    if !needs_tasks {
        return Ok(());
    }

    let tasks = enumerate_project_tasks(project_dir, prefix)?;
    for (id, task) in tasks {
        for field in fields {
            if !is_task_conflict_field(field) {
                continue;
            }
            let (was_valid, now_valid, kind, value) = match *field {
                "issue_states" => (
                    before.issue_states.values.iter().any(|s| enum_token_eq(s.as_str(), task.status.as_str())),
                    after.issue_states.values.iter().any(|s| enum_token_eq(s.as_str(), task.status.as_str())),
                    "status",
                    task.status.as_str().to_string(),
                ),
                "issue_types" => (
                    before.issue_types.values.iter().any(|t| enum_token_eq(t.as_str(), task.task_type.as_str())),
                    after.issue_types.values.iter().any(|t| enum_token_eq(t.as_str(), task.task_type.as_str())),
                    "type",
                    task.task_type.as_str().to_string(),
                ),
                "issue_priorities" => (
                    before.issue_priorities.values.iter().any(|p| enum_token_eq(p.as_str(), task.priority.as_str())),
                    after.issue_priorities.values.iter().any(|p| enum_token_eq(p.as_str(), task.priority.as_str())),
                    "priority",
                    task.priority.as_str().to_string(),
                ),
                _ => continue,
            };
            if was_valid && !now_valid {
                conflicts.push(format!("Task {} has {} '{}' which is not in the new {} list", id, kind, value, field));
            }
        }
    }
    Ok(())
}

fn status_lists_equal(a: &[crate::types::TaskStatus], b: &[crate::types::TaskStatus]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| enum_token_eq(x.as_str(), y.as_str()))
}

fn type_lists_equal(a: &[crate::types::TaskType], b: &[crate::types::TaskType]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| enum_token_eq(x.as_str(), y.as_str()))
}

fn priority_lists_equal(a: &[crate::types::Priority], b: &[crate::types::Priority]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| enum_token_eq(x.as_str(), y.as_str()))
}

/// Enumerate a project's active tasks fail-closed. Non-numeric YAML files are
/// ignored (matching search semantics); numeric-stem files must be readable
/// and parseable or validation cannot claim the task set was inspected.
fn enumerate_project_tasks(project_dir: &Path, prefix: &str) -> Result<Vec<(String, Task)>, ConfigError> {
    if !project_dir.is_dir() {
        return Ok(Vec::new());
    }
    // Nested folders count; archived and deleted tasks do not, so old values
    // only they keep never block a config change (unarchive and restore
    // re-validate). A malformed file blocks, deleted or not.
    let files: Vec<PathBuf> =
        crate::storage::layout::task_files(project_dir, crate::storage::layout::ArchiveFilter::Exclude).into_iter().map(|file| file.path).collect();
    let mut tasks = Vec::new();
    for path in files {
        let numeric = crate::utils::filesystem::file_numeric_stem(&path).unwrap_or_default();
        let content = std::fs::read_to_string(&path)
            .map_err(|e| ConfigError::io(&format!("Failed to read task file {} during conflict validation", path.display()), &e))?;
        let task: Task = crate::utils::yaml::from_str(&content)
            .map_err(|e| ConfigError::ParseError(format!("Malformed task file {} during conflict validation: {}", path.display(), e)))?;
        if task.deleted_at.is_none() {
            tasks.push((format!("{}-{}", prefix, numeric), task));
        }
    }
    Ok(tasks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalize_accepts_flat_and_dotted_including_exceptions() {
        assert_eq!(canonicalize_field_name("issue_states", false).unwrap(), "issue_states");
        assert_eq!(canonicalize_field_name("issue.states", false).unwrap(), "issue_states");
        assert_eq!(canonicalize_field_name("default.strict_members", false).unwrap(), "strict_members");
        assert_eq!(canonicalize_field_name("issue.tags", true).unwrap(), "tags");
        assert_eq!(canonicalize_field_name("server.port", true).unwrap(), "server_port");
    }

    #[test]
    fn canonicalize_rejects_scope_mismatches_and_unknowns() {
        // Maps to a real global field, but not settable for projects.
        assert!(canonicalize_field_name("server.port", false).is_err());
        // Unknown name in both scopes.
        assert!(canonicalize_field_name("not_a_field", true).is_err());
        assert!(canonicalize_field_name("", true).is_err());
    }

    #[test]
    fn collision_detection_is_order_independent() {
        let a = vec![("tags".to_string(), "a".to_string()), ("issue.tags".to_string(), "b".to_string())];
        let b = vec![("issue.tags".to_string(), "b".to_string()), ("tags".to_string(), "a".to_string())];
        let err_a = canonicalize_entries(&a, true).unwrap_err().to_string();
        let err_b = canonicalize_entries(&b, true).unwrap_err().to_string();
        assert!(err_a.contains("Conflicting duplicate entries"), "{err_a}");
        assert_eq!(err_a, err_b, "deterministic regardless of input order");
    }

    #[test]
    fn identical_canonical_duplicates_dedup() {
        let entries = vec![("tags".to_string(), "a,b".to_string()), ("issue.tags".to_string(), "a,b".to_string())];
        let canon = canonicalize_entries(&entries, true).unwrap();
        assert_eq!(canon, vec![("tags".to_string(), "a,b".to_string())]);
    }

    #[test]
    fn entries_are_sorted_deterministically() {
        let entries =
            vec![("members".to_string(), "x".to_string()), ("default.assignee".to_string(), "y".to_string()), ("attachments_dir".to_string(), "z".to_string())];
        let canon = canonicalize_entries(&entries, true).unwrap();
        let fields: Vec<&str> = canon.iter().map(|(f, _)| f.as_str()).collect();
        assert_eq!(fields, vec!["attachments_dir", "default_assignee", "members"]);
    }
}
