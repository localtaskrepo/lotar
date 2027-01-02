use crate::config::operations::apply_field_to_global_config;
use crate::config::types::{ConfigError, GlobalConfig, ResolvedConfig};
use crate::utils::project::resolve_project_input;
use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct EnvOverrideDefinition {
    pub key: &'static str,
    pub field: &'static str,
    pub env_vars: &'static [&'static str],
}

pub const fn def(key: &'static str, field: &'static str, env_vars: &'static [&'static str]) -> EnvOverrideDefinition {
    EnvOverrideDefinition { key, field, env_vars }
}

pub const ENV_OVERRIDE_DEFINITIONS: &[EnvOverrideDefinition] = &[
    def("server_port", "server_port", &["LOTAR_PORT", "LOTAR_SERVER_PORT"]),
    def("default_project", "default_project", &["LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"]),
    def("default_assignee", "default_assignee", &["LOTAR_DEFAULT_ASSIGNEE"]),
    def("default_reporter", "default_reporter", &["LOTAR_DEFAULT_REPORTER"]),
    def("default_tags", "default_tags", &["LOTAR_DEFAULT_TAGS"]),
    def("members", "members", &["LOTAR_MEMBERS"]),
    def("strict_members", "strict_members", &["LOTAR_STRICT_MEMBERS"]),
    def("auto_populate_members", "auto_populate_members", &["LOTAR_AUTO_POPULATE_MEMBERS"]),
    def("default_priority", "default_priority", &["LOTAR_DEFAULT_PRIORITY"]),
    def("default_status", "default_status", &["LOTAR_DEFAULT_STATUS"]),
    def("issue_states", "issue_states", &["LOTAR_ISSUE_STATES"]),
    def("issue_done_states", "issue_done_states", &["LOTAR_ISSUE_DONE_STATES"]),
    def("issue_waiting_states", "issue_waiting_states", &["LOTAR_ISSUE_WAITING_STATES"]),
    def("issue_blocked_states", "issue_blocked_states", &["LOTAR_ISSUE_BLOCKED_STATES"]),
    def("issue_work_states", "issue_work_states", &["LOTAR_ISSUE_WORK_STATES"]),
    def("issue_merging_states", "issue_merging_states", &["LOTAR_ISSUE_MERGING_STATES"]),
    def("issue_review_states", "issue_review_states", &["LOTAR_ISSUE_REVIEW_STATES"]),
    def("issue_wont_do_states", "issue_wont_do_states", &["LOTAR_ISSUE_WONT_DO_STATES"]),
    def("issue_types", "issue_types", &["LOTAR_ISSUE_TYPES"]),
    def("issue_bug_types", "issue_bug_types", &["LOTAR_ISSUE_BUG_TYPES"]),
    def("review_states", "review_states", &["LOTAR_REVIEW_STATES"]),
    def("issue_priorities", "issue_priorities", &["LOTAR_ISSUE_PRIORITIES"]),
    def("issue_tags", "tags", &["LOTAR_ISSUE_TAGS"]),
    def("notifications_waiting_filter", "notifications_waiting_filter", &["LOTAR_NOTIFICATIONS_WAITING_FILTER"]),
    def("custom_fields", "custom_fields", &["LOTAR_CUSTOM_FIELDS"]),
    def("scan_signal_words", "scan_signal_words", &["LOTAR_SCAN_SIGNAL_WORDS"]),
    def("scan_ticket_patterns", "scan_ticket_patterns", &["LOTAR_SCAN_TICKET_PATTERNS"]),
    def("scan_enable_ticket_words", "scan_enable_ticket_words", &["LOTAR_SCAN_ENABLE_TICKET_WORDS"]),
    def("scan_enable_mentions", "scan_enable_mentions", &["LOTAR_SCAN_ENABLE_MENTIONS"]),
    def("scan_strip_attributes", "scan_strip_attributes", &["LOTAR_SCAN_STRIP_ATTRIBUTES"]),
    def("auto_set_reporter", "auto_set_reporter", &["LOTAR_AUTO_SET_REPORTER"]),
    def("auto_reciprocal_relationships", "auto_reciprocal_relationships", &["LOTAR_AUTO_RECIPROCAL_RELATIONSHIPS"]),
    def("auto_link_mentions", "auto_link_mentions", &["LOTAR_AUTO_LINK_MENTIONS"]),
    def("auto_assign_on_status", "auto_assign_on_status", &["LOTAR_AUTO_ASSIGN_ON_STATUS"]),
    def("auto_codeowners_assign", "auto_codeowners_assign", &["LOTAR_AUTO_CODEOWNERS_ASSIGN"]),
    def("auto_tags_from_path", "auto_tags_from_path", &["LOTAR_AUTO_TAGS_FROM_PATH"]),
    def("auto_branch_infer_type", "auto_branch_infer_type", &["LOTAR_AUTO_BRANCH_INFER_TYPE"]),
    def("auto_branch_infer_status", "auto_branch_infer_status", &["LOTAR_AUTO_BRANCH_INFER_STATUS"]),
    def("auto_branch_infer_priority", "auto_branch_infer_priority", &["LOTAR_AUTO_BRANCH_INFER_PRIORITY"]),
    def("auto_identity", "auto_identity", &["LOTAR_AUTO_IDENTITY"]),
    def("auto_identity_git", "auto_identity_git", &["LOTAR_AUTO_IDENTITY_GIT"]),
    def("attachments_dir", "attachments_dir", &["LOTAR_ATTACHMENTS_DIR"]),
    def("attachments_max_upload_mb", "attachments_max_upload_mb", &["LOTAR_ATTACHMENTS_MAX_UPLOAD_MB"]),
    def("sync_reports_dir", "sync_reports_dir", &["LOTAR_SYNC_REPORTS_DIR"]),
    def("sync_write_reports", "sync_write_reports", &["LOTAR_SYNC_WRITE_REPORTS"]),
    def("branch_type_aliases", "branch_type_aliases", &["LOTAR_BRANCH_TYPE_ALIASES"]),
    def("branch_status_aliases", "branch_status_aliases", &["LOTAR_BRANCH_STATUS_ALIASES"]),
    def("branch_priority_aliases", "branch_priority_aliases", &["LOTAR_BRANCH_PRIORITY_ALIASES"]),
    def("sprints_defaults_capacity_points", "sprints_defaults_capacity_points", &["LOTAR_SPRINTS_DEFAULT_CAPACITY_POINTS"]),
    def("sprints_defaults_capacity_hours", "sprints_defaults_capacity_hours", &["LOTAR_SPRINTS_DEFAULT_CAPACITY_HOURS"]),
    def("sprints_defaults_length", "sprints_defaults_length", &["LOTAR_SPRINTS_DEFAULT_LENGTH"]),
    def("sprints_defaults_overdue_after", "sprints_defaults_overdue_after", &["LOTAR_SPRINTS_DEFAULT_OVERDUE_AFTER"]),
    def("sprints_notifications_enabled", "sprints_notifications_enabled", &["LOTAR_SPRINTS_NOTIFICATIONS_ENABLED"]),
    def("web_ui_path", "web_ui_path", &["LOTAR_WEB_UI_PATH"]),
];

/// The core definitions, then the registered section's (DEV-1506).
pub fn env_override_definitions() -> impl Iterator<Item = &'static EnvOverrideDefinition> {
    ENV_OVERRIDE_DEFINITIONS.iter().chain(crate::config::section::section().map_or(&[][..], |section| section.env_overrides()))
}

#[derive(Debug)]
pub struct EnvOverrideSnapshot {
    pub global: GlobalConfig,
    pub resolved: ResolvedConfig,
    pub report: EnvOverrideReport,
}

impl EnvOverrideSnapshot {
    pub fn applied_keys(&self) -> &HashSet<&'static str> {
        &self.report.applied_keys
    }

    /// Canonical flat config fields set by environment variables.
    pub fn applied_fields(&self) -> &HashSet<&'static str> {
        &self.report.applied_fields
    }
}

#[derive(Debug, Default, Clone)]
pub struct EnvOverrideReport {
    pub applied_keys: HashSet<&'static str>,
    pub applied_fields: HashSet<&'static str>,
    pub errors: Vec<EnvOverrideError>,
}

#[derive(Debug, Clone)]
pub struct EnvOverrideError {
    pub key: &'static str,
    pub env_var: &'static str,
    /// What the variable is set to.
    pub value: String,
    /// Why it can't be read, with the accepted values.
    pub message: String,
}

impl std::fmt::Display for EnvOverrideError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}='{}' is ignored: {}", self.env_var, self.value, self.message)
    }
}

pub fn capture_env_override_snapshot() -> EnvOverrideSnapshot {
    let mut global = GlobalConfig::default();
    let report = apply_env_overrides(&mut global);
    let resolved = ResolvedConfig::from_global(global.clone());
    EnvOverrideSnapshot { global, resolved, report }
}

/// [`capture_env_override_snapshot`] for a workspace: the default project may be
/// a full name, so it is the prefix that name has there, never another
/// project's that shares the generated one (DEV-1694).
pub fn capture_env_override_snapshot_in(tasks_dir: &Path) -> EnvOverrideSnapshot {
    let mut snapshot = capture_env_override_snapshot();
    if let Some(name) = env_project_name() {
        let prefix = resolve_project_input(&name, tasks_dir);
        snapshot.global.default_project.clone_from(&prefix);
        snapshot.resolved.default_project = prefix;
    }
    snapshot
}

/// The variable that decides a setting, with its value: the first one set. A
/// blank project variable counts as not set (DEV-2029).
fn deciding_variable(definition: &EnvOverrideDefinition) -> Option<(&'static str, Result<String, OsString>)> {
    definition.env_vars.iter().find_map(|name| match std::env::var(name) {
        Ok(value) if definition.key == "default_project" && value.trim().is_empty() => None,
        Ok(value) => Some((*name, Ok(value))),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(value)) => Some((*name, Err(value))),
    })
}

/// The default project as the environment gives it: a prefix or a full name.
pub fn env_project_name() -> Option<String> {
    env_text("default_project").map(|(_, name)| name.trim().to_string())
}

/// The variable that sets the core setting `key`, with its text.
pub(crate) fn env_text(key: &str) -> Option<(&'static str, String)> {
    let definition = ENV_OVERRIDE_DEFINITIONS.iter().find(|definition| definition.key == key)?;
    let (variable, value) = deciding_variable(definition)?;
    Some((variable, value.ok()?))
}

pub fn apply_env_overrides(config: &mut GlobalConfig) -> EnvOverrideReport {
    let mut report = EnvOverrideReport::default();

    for definition in env_override_definitions() {
        let Some((env_var, value)) = deciding_variable(definition) else { continue };
        let (value, message) = match value {
            Ok(value) => match apply_field_to_global_config(config, definition.field, &value) {
                Ok(()) => {
                    report.applied_keys.insert(definition.key);
                    report.applied_fields.insert(definition.field);
                    continue;
                }
                Err(ConfigError::ParseError(message)) => (value, message),
                Err(other) => (value, other.to_string()),
            },
            Err(raw) => (raw.to_string_lossy().into_owned(), "it contains invalid UTF-8".to_string()),
        };
        report.errors.push(EnvOverrideError { key: definition.key, env_var, value, message });
    }

    report
}

pub fn env_signature() -> String {
    let mut names = BTreeSet::new();
    for definition in env_override_definitions() {
        for env_name in definition.env_vars {
            names.insert(*env_name);
        }
    }

    names
        .into_iter()
        .map(|name| {
            let value = std::env::var(name).unwrap_or_default();
            format!("{name}={value}")
        })
        .collect::<Vec<_>>()
        .join("|")
}
