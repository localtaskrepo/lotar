use crate::config::field_kinds::{UPLOAD_LIMIT_VALUES, is_upload_limit};
use crate::config::resolution::LayerKeys;
use crate::config::types::{GlobalConfig, ProjectConfig, ResolvedConfig, StringConfigField, SyncAuthProfile, SyncProvider, SyncRemoteConfig};
use crate::config::validation::conflicts::PrefixConflictDetector;
use crate::config::validation::errors::{ValidationError, ValidationResult};
use crate::types::{Priority, eq_letters};
use std::collections::HashSet;
use std::path::Path;

pub struct ConfigValidator {
    tasks_dir: std::path::PathBuf,
}

const LONG_PREFIX_WARNING_THRESHOLD: usize = 12;

/// The status role lists of a global, project or resolved config, with their
/// field names (DEV-1480, DEV-1482, DEV-1495, DEV-1856, DEV-2551).
macro_rules! status_role_lists {
    ($config:expr) => {
        [
            ("issue_waiting_states", &$config.issue_waiting_states),
            ("issue_blocked_states", &$config.issue_blocked_states),
            ("issue_work_states", &$config.issue_work_states),
            ("issue_merging_states", &$config.issue_merging_states),
            ("issue_review_states", &$config.issue_review_states),
            ("issue_wont_do_states", &$config.issue_wont_do_states),
            ("review_states", &$config.review_states),
        ]
    };
}

impl ConfigValidator {
    pub fn new(tasks_dir: &Path) -> Self {
        Self { tasks_dir: tasks_dir.to_path_buf() }
    }

    pub fn validate_project_config(&self, config: &ProjectConfig) -> ValidationResult {
        let mut result = ValidationResult::new();
        if let Some(properties) = &config.tag_properties {
            self.validate_tag_properties(properties, config.tags.as_ref(), &mut result);
        }
        if let Some(properties) = &config.custom_field_properties {
            self.validate_custom_field_properties(properties, config.custom_fields.as_ref(), &mut result);
        }

        // Validate project name
        self.validate_project_name(&config.project_name, &mut result);
        if let Some(reviewers) = &config.review_reviewers
            && let Err(error) = crate::config::types::normalize_review_reviewers(reviewers)
        {
            result.add_error(ValidationError::error(Some("review.reviewers".to_string()), error.to_string()));
        }

        // Note: Project prefix validation is done separately as it's not stored in ProjectConfig

        if let Some(states) = &config.issue_states {
            if states.values.is_empty() {
                result.add_error(
                    ValidationError::error(Some("issue_states".to_string()), "Issue states override cannot be empty".to_string())
                        .with_fix("Remove the override to inherit global statuses or add at least one state".to_string()),
                );
            } else {
                self.warn_on_duplicate_values("issue_states", states.values.iter().map(|v| v.as_str()), &mut result);
            }
        }

        // An explicit done-states override must be non-empty; the subset
        // check runs against the project's own states when both are set and
        // otherwise defers to resolved-config validation.
        self.validate_issue_done_states_optional(config.issue_done_states.as_ref(), config.issue_states.as_ref(), &mut result);
        if let Some(states) = &config.issue_states {
            for (field, list) in status_role_lists!(config) {
                if let Some(list) = list {
                    self.validate_issue_status_list(field, list, states, &mut result);
                }
            }
        }

        if let Some(types) = &config.issue_types {
            if types.values.is_empty() {
                result.add_error(
                    ValidationError::error(Some("issue_types".to_string()), "Issue types override cannot be empty".to_string())
                        .with_fix("Remove the override to inherit global types or add at least one type".to_string()),
                );
            } else {
                self.warn_on_duplicate_values("issue_types", types.values.iter().map(|v| v.as_str()), &mut result);
            }
            self.validate_issue_bug_types(config.issue_bug_types.as_ref(), types, &mut result);
        }

        if let Some(priorities) = &config.issue_priorities {
            if priorities.values.is_empty() {
                result.add_error(
                    ValidationError::error(Some("issue_priorities".to_string()), "Issue priorities override cannot be empty".to_string())
                        .with_fix("Remove the override to inherit global priorities or add at least one priority".to_string()),
                );
            } else {
                self.warn_on_duplicate_values("issue_priorities", priorities.values.iter().map(|v| v.as_str()), &mut result);
            }
        }

        // Validate that defaults exist in their respective lists
        self.validate_defaults_consistency(config, &mut result);

        // Validate enum values
        self.validate_enum_fields(config, &mut result);

        // Validate field formats
        self.validate_field_formats(config, &mut result);
        self.warn_on_dir_settings(config.attachments_dir.as_deref(), config.sync_reports_dir.as_deref(), &mut result);

        // Validate scan.ticket_patterns (if present)
        if let Some(patterns) = &config.scan_ticket_patterns {
            self.validate_ticket_patterns(patterns, &mut result);
        }

        if config.strict_members.unwrap_or(false)
            && let Some(members) = &config.members
            && !Self::members_list_has_entries(members)
        {
            result.add_error(
                ValidationError::error(Some("members".to_string()), "strict_members is enabled but no members are configured".to_string())
                    .with_fix("Add at least one member entry or disable strict_members".to_string()),
            );
        }

        if let (Some(default_tags), Some(tags)) = (&config.default_tags, &config.tags) {
            self.validate_default_tags_subset("default_tags", default_tags, tags, "issue.tags", &mut result);
        }

        if let (Some(aliases), Some(states)) = (&config.branch_status_aliases, &config.issue_states) {
            self.validate_alias_targets(
                "branch_status_aliases",
                "issue_states",
                aliases,
                &states.values,
                |alias, allowed| alias.eq_ignore_case(allowed.as_str()),
                &mut result,
            );
        }

        if let (Some(aliases), Some(types)) = (&config.branch_type_aliases, &config.issue_types) {
            self.validate_alias_targets(
                "branch_type_aliases",
                "issue_types",
                aliases,
                &types.values,
                |alias, allowed| alias.eq_ignore_case(allowed.as_str()),
                &mut result,
            );
        }

        if let (Some(aliases), Some(priorities)) = (&config.branch_priority_aliases, &config.issue_priorities) {
            self.validate_alias_targets(
                "branch_priority_aliases",
                "issue_priorities",
                aliases,
                &priorities.values,
                |alias, allowed| alias.eq_ignore_case(allowed.as_str()),
                &mut result,
            );
        }

        self.validate_remote_config(&config.remotes, &config.auth_profiles, "project", &mut result);
        result.merge(self.validate_upload_limit(config.attachments_max_upload_mb));

        result
    }

    /// `server.trusted_services` of a global or home config (DEV-2528).
    pub fn validate_trusted_services(&self, config: &GlobalConfig) -> ValidationResult {
        let mut result = ValidationResult::new();
        for (name, service) in config.server_trusted_services.iter().flatten() {
            let mut problem = |key: &str, text: &str| {
                result.add_error(ValidationError::error(Some(format!("server.trusted_services.{name}.{key}")), text.to_string()));
            };
            if !service.key_file.starts_with("~/") && !std::path::Path::new(&service.key_file).is_absolute() {
                problem("key_file", "Name the service's key file by an absolute path or one that starts with ~/");
            }
            if service.users.iter().all(|user| user.trim().is_empty()) {
                problem("users", "List the names the service proves; without one it proves nobody");
            }
        }
        result
    }

    pub fn validate_global_config(&self, config: &GlobalConfig) -> ValidationResult {
        let mut result = ValidationResult::new();
        self.validate_tag_properties(&config.tag_properties, Some(&config.tags), &mut result);
        self.validate_custom_field_properties(&config.custom_field_properties, Some(&config.custom_fields), &mut result);

        // Validate server port
        if config.server_port < 1024 {
            result.add_error(
                ValidationError::warning(Some("server_port".to_string()), format!("Port {} may require elevated privileges", config.server_port))
                    .with_fix("Consider using a port >= 1024".to_string()),
            );
        }

        // Note: u16 max value is 65535, so no need to check config.server_port > 65535

        if let Some(problem) = config.server_public_url.as_deref().and_then(crate::config::types::public_url_problem) {
            result.add_error(ValidationError::error(Some("server_public_url".to_string()), problem));
        }

        result.merge(self.validate_trusted_services(config));

        for name in config.repos.keys().filter(|name| !crate::config::types::is_repo_name(name)) {
            result.add_error(ValidationError::error(
                Some("repos".to_string()),
                format!("Invalid repo name '{name}': use letters, digits, '.', '_' or '-', starting with a letter or digit"),
            ));
        }

        // Validate default prefix
        if !config.default_project.is_empty() {
            self.validate_prefix(&config.default_project, &mut result);
        }

        self.warn_on_duplicate_values("issue_states", config.issue_states.values.iter().map(|v| v.as_str()), &mut result);
        self.validate_issue_done_states(config.issue_done_states.as_ref(), &config.issue_states, &mut result);
        for (field, list) in status_role_lists!(config) {
            if let Some(list) = list {
                self.validate_issue_status_list(field, list, &config.issue_states, &mut result);
            }
        }
        self.warn_on_duplicate_values("issue_types", config.issue_types.values.iter().map(|v| v.as_str()), &mut result);
        self.validate_issue_bug_types(config.issue_bug_types.as_ref(), &config.issue_types, &mut result);
        self.warn_on_duplicate_values("issue_priorities", config.issue_priorities.values.iter().map(|v| v.as_str()), &mut result);
        self.warn_on_duplicate_values("default_tags", config.default_tags.iter().map(|v| v.as_str()), &mut result);
        self.warn_on_duplicate_values("scan_signal_words", config.scan_signal_words.iter().map(|v| v.as_str()), &mut result);
        self.warn_on_duplicate_values("tags", config.tags.values.iter().map(|v| v.as_str()), &mut result);
        self.warn_on_duplicate_values("custom_fields", config.custom_fields.values.iter().map(|v| v.as_str()), &mut result);

        if config.strict_members && !Self::members_list_has_entries(&config.members) {
            result.add_error(
                ValidationError::error(Some("members".to_string()), "strict_members is enabled globally but no members are configured".to_string())
                    .with_fix("Add entries under members or disable strict_members".to_string()),
            );
        }

        self.validate_default_tags_subset("default_tags", &config.default_tags, &config.tags, "issue.tags", &mut result);

        // Validate that lists are not empty
        if config.issue_states.values.is_empty() {
            result.add_error(
                ValidationError::error(Some("issue_states".to_string()), "Issue states list cannot be empty".to_string())
                    .with_fix("Add at least one status like 'todo', 'in_progress', 'done'".to_string()),
            );
        }

        if config.issue_types.values.is_empty() {
            result.add_error(
                ValidationError::error(Some("issue_types".to_string()), "Issue types list cannot be empty".to_string())
                    .with_fix("Add at least one type like 'feature', 'bug', 'chore'".to_string()),
            );
        }

        if config.issue_priorities.values.is_empty() {
            result.add_error(
                ValidationError::error(Some("issue_priorities".to_string()), "Issue priorities list cannot be empty".to_string())
                    .with_fix("Add at least one priority like 'low', 'medium', 'high'".to_string()),
            );
        }

        self.validate_remote_config(&config.remotes, &config.auth_profiles, "global", &mut result);

        // Validate default values exist in lists
        if let Some(default_status) = &config.default_status
            && !config.issue_states.values.iter().any(|state| state.eq_ignore_case(default_status.as_str()))
        {
            result.add_error(
                ValidationError::warning(Some("default_status".to_string()), format!("Default status '{}' not found in issue_states list", default_status))
                    .with_fix("Add the status to issue_states or choose a different default".to_string()),
            );
        }

        let default_is_set = || LayerKeys::from_file(&crate::utils::paths::global_config_path(&self.tasks_dir)).has("default_priority");
        if Self::lacks_configured_default(&config.issue_priorities.values, &config.default_priority, default_is_set) {
            result.add_error(
                ValidationError::warning(
                    Some("default_priority".to_string()),
                    format!("Default priority '{}' not found in issue_priorities list", config.default_priority),
                )
                .with_fix("Add the priority to issue_priorities or choose a different default".to_string()),
            );
        }

        self.validate_alias_targets(
            "branch_status_aliases",
            "issue_states",
            &config.branch_status_aliases,
            &config.issue_states.values,
            |alias, allowed| alias.eq_ignore_case(allowed.as_str()),
            &mut result,
        );
        self.validate_alias_targets(
            "branch_type_aliases",
            "issue_types",
            &config.branch_type_aliases,
            &config.issue_types.values,
            |alias, allowed| alias.eq_ignore_case(allowed.as_str()),
            &mut result,
        );
        self.validate_alias_targets(
            "branch_priority_aliases",
            "issue_priorities",
            &config.branch_priority_aliases,
            &config.issue_priorities.values,
            |alias, allowed| alias.eq_ignore_case(allowed.as_str()),
            &mut result,
        );

        // Validate scan.ticket_patterns (if present)
        if let Some(patterns) = &config.scan_ticket_patterns {
            self.warn_on_duplicate_values("scan.ticket_patterns", patterns.iter().map(|v| v.as_str()), &mut result);
            self.validate_ticket_patterns(patterns, &mut result);
        }

        result.merge(self.validate_global_dirs(config));
        result.merge(self.validate_upload_limit(Some(config.attachments_max_upload_mb)));

        // Sprint default durations (DEV-111): new values are rejected when
        // set; an already-saved malformed value stays readable and only warns.
        let defaults = &config.sprints.defaults;
        for (field, value, parse) in [
            ("sprints.defaults.length", defaults.length.as_deref(), crate::utils::time::parse_sprint_length as fn(&str) -> Result<_, String>),
            ("sprints.defaults.overdue_after", defaults.overdue_after.as_deref(), crate::utils::time::parse_sprint_overdue_after),
        ] {
            if let Some(raw) = value.filter(|raw| !raw.trim().is_empty())
                && let Err(err) = parse(raw)
            {
                result.add_error(
                    ValidationError::warning(Some(field.to_string()), err)
                        .with_fix(format!("Set a valid value or clear it: lotar config set {} \"\" --global", field.replace('.', "_"))),
                );
            }
        }

        result
    }

    /// The folder settings alone, also for the home config, which gets no
    /// other field check.
    pub fn validate_global_dirs(&self, config: &GlobalConfig) -> ValidationResult {
        let mut result = ValidationResult::new();
        self.warn_on_dir_settings(Some(&config.attachments_dir), Some(&config.sync_reports_dir), &mut result);
        result
    }

    /// The upload limit a config file sets, also for the home config. A value
    /// the setting doesn't accept still loads, as the built-in limit (DEV-2461).
    pub fn validate_upload_limit(&self, limit: Option<i64>) -> ValidationResult {
        let mut result = ValidationResult::new();
        if let Some(limit) = limit.filter(|limit| !is_upload_limit(*limit)) {
            let default = GlobalConfig::default().attachments_max_upload_mb;
            let message = format!("{UPLOAD_LIMIT_VALUES}, got '{limit}'; the default of {default} MiB applies instead");
            result.add_error(ValidationError::error(Some("attachments.max_upload_mb".to_string()), message));
        }
        result
    }

    /// New values are refused when set; a saved one still loads and only
    /// warns (DEV-1969).
    fn warn_on_dir_settings(&self, attachments: Option<&str>, reports: Option<&str>, result: &mut ValidationResult) {
        for (field, value) in [("attachments_dir", attachments), ("sync_reports_dir", reports)] {
            if let Some(problem) = value.and_then(crate::utils::paths::dir_setting_problem) {
                result.add_error(ValidationError::warning(Some(field.to_string()), problem.to_string()));
            }
        }
    }

    /// Whether `priorities` lacks a default some config sets. The built-in
    /// default is nobody's mistake (DEV-1981): `is_set` tells it from the same
    /// value in a config.
    fn lacks_configured_default(priorities: &[Priority], default: &Priority, is_set: impl FnOnce() -> bool) -> bool {
        !priorities.iter().any(|priority| priority.eq_ignore_case(default.as_str())) && (*default != GlobalConfig::default().default_priority || is_set())
    }

    /// `default_priority_is_set` tells whether a config sets `default.priority`,
    /// as [`crate::config::resolution::default_priority_is_set`] does for the
    /// saved ones; asked only when the answer matters.
    pub fn validate_resolved_config(&self, config: &ResolvedConfig, default_priority_is_set: impl FnOnce() -> bool) -> ValidationResult {
        let mut result = ValidationResult::new();

        // This validates the final resolved configuration for consistency
        // Similar validations as global config but for the resolved state

        self.validate_issue_done_states(config.issue_done_states.as_ref(), &config.issue_states, &mut result);
        for (field, list) in status_role_lists!(config) {
            if let Some(list) = list {
                self.validate_issue_status_list(field, list, &config.issue_states, &mut result);
            }
        }

        self.validate_issue_bug_types(config.issue_bug_types.as_ref(), &config.issue_types, &mut result);

        if !config.issue_states.values.is_empty()
            && let Some(default_status) = config.default_status.as_ref()
            && !config.issue_states.values.iter().any(|state| state.eq_ignore_case(default_status.as_str()))
        {
            result.add_error(
                ValidationError::warning(Some("default_status".to_string()), "Resolved default status not found in resolved issue states".to_string())
                    .with_fix("Add the status to issue.states or adjust default_status".to_string()),
            );
        }

        if !config.issue_priorities.values.is_empty()
            && Self::lacks_configured_default(&config.issue_priorities.values, &config.default_priority, default_priority_is_set)
        {
            result.add_error(
                ValidationError::warning(Some("default_priority".to_string()), "Resolved default priority not found in resolved issue priorities".to_string())
                    .with_fix("Add the priority to issue.priorities or pick a different default".to_string()),
            );
        }

        if config.strict_members && !Self::members_list_has_entries(&config.members) {
            result.add_error(
                ValidationError::error(Some("members".to_string()), "strict_members is enabled but no members remain after resolution".to_string())
                    .with_fix("Add entries under members or disable strict_members".to_string()),
            );
        }

        for error in crate::config::section::validation_errors(&config.agent_section) {
            result.add_error(error);
        }

        self.validate_default_tags_subset("default_tags", &config.default_tags, &config.tags, "issue.tags", &mut result);

        self.validate_alias_targets(
            "branch_status_aliases",
            "issue_states",
            &config.branch_status_aliases,
            &config.issue_states.values,
            |alias, allowed| alias.eq_ignore_case(allowed.as_str()),
            &mut result,
        );
        self.validate_alias_targets(
            "branch_type_aliases",
            "issue_types",
            &config.branch_type_aliases,
            &config.issue_types.values,
            |alias, allowed| alias.eq_ignore_case(allowed.as_str()),
            &mut result,
        );
        self.validate_alias_targets(
            "branch_priority_aliases",
            "issue_priorities",
            &config.branch_priority_aliases,
            &config.issue_priorities.values,
            |alias, allowed| alias.eq_ignore_case(allowed.as_str()),
            &mut result,
        );

        result
    }

    /// Warn when the existing project `prefix` is easily confused with another
    /// project's prefix.
    pub fn check_prefix_conflicts_for_existing(&self, prefix: &str) -> ValidationResult {
        match PrefixConflictDetector::new(&self.tasks_dir) {
            Ok(detector) => detector.check_conflicts(prefix),
            Err(e) => {
                let mut result = ValidationResult::new();
                result.add_error(ValidationError::warning(None, format!("Could not check for prefix conflicts: {}", e)));
                result
            }
        }
    }

    fn validate_project_name(&self, name: &str, result: &mut ValidationResult) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            result.add_error(ValidationError::error(Some("project_name".to_string()), "Project name cannot be empty".to_string()));
        }

        if trimmed.len() > 100 {
            result.add_error(
                ValidationError::warning(Some("project_name".to_string()), "Project name is very long (>100 characters)".to_string())
                    .with_fix("Consider using a shorter, more descriptive name".to_string()),
            );
        }
    }

    fn validate_prefix(&self, prefix: &str, result: &mut ValidationResult) {
        if let Err(message) = crate::storage::safety::validate_project_prefix(prefix) {
            result.add_error(
                ValidationError::error(Some("default_project".to_string()), message)
                    .with_fix("Use only letters, numbers, underscores, and hyphens, starting with a letter or number".to_string()),
            );
            return;
        }

        if prefix.chars().count() > LONG_PREFIX_WARNING_THRESHOLD {
            result.add_error(
                ValidationError::warning(Some("default_project".to_string()), "Prefix is quite long, shorter prefixes are more practical".to_string())
                    .with_fix("Consider using a 2-4 character prefix".to_string()),
            );
        }
    }

    /// Validate an explicit `issue.done_states` list against the effective
    /// `issue_states`: it must be non-empty and every entry must exist in the
    /// status list (case-insensitive). `None` keeps the inferred policy and
    /// is always valid.
    fn validate_issue_done_states(
        &self,
        done: Option<&crate::config::types::ConfigurableField<crate::types::TaskStatus>>,
        states: &crate::config::types::ConfigurableField<crate::types::TaskStatus>,
        result: &mut ValidationResult,
    ) {
        let Some(done) = done else {
            return;
        };
        if done.values.is_empty() {
            result.add_error(
                ValidationError::error(Some("issue_done_states".to_string()), "issue_done_states cannot be empty".to_string())
                    .with_fix("List at least one terminal status or remove issue.done_states to use the inferred completion policy".to_string()),
            );
            return;
        }
        self.warn_on_duplicate_values("issue_done_states", done.values.iter().map(|v| v.as_str()), result);
        let invalid: Vec<String> = done
            .values
            .iter()
            .filter(|value| !states.values.iter().any(|state| state.eq_ignore_case(value.as_str())))
            .map(|value| value.as_str().to_string())
            .collect();
        if !invalid.is_empty() {
            result.add_error(
                ValidationError::error(
                    Some("issue_done_states".to_string()),
                    format!("issue_done_states contains values not present in issue_states: {}", invalid.join(", ")),
                )
                .with_fix("Add the statuses to issue_states or remove them from issue_done_states".to_string()),
            );
        }
    }

    /// A status role list (`issue.waiting_states`, `issue.blocked_states`,
    /// DEV-1480, DEV-1482; `issue.work_states`, `issue.merging_states`,
    /// `issue.review_states`, DEV-1495; `issue.wont_do_states`, DEV-1856; `review.states`, DEV-2551): every entry must be in the effective `issue_states`; an empty list is a valid "none".
    fn validate_issue_status_list(
        &self,
        field: &str,
        list: &crate::config::types::ConfigurableField<crate::types::TaskStatus>,
        states: &crate::config::types::ConfigurableField<crate::types::TaskStatus>,
        result: &mut ValidationResult,
    ) {
        self.warn_on_duplicate_values(field, list.values.iter().map(|v| v.as_str()), result);
        let invalid: Vec<String> = list
            .values
            .iter()
            .filter(|value| !states.values.iter().any(|state| state.eq_ignore_case(value.as_str())))
            .map(|value| value.as_str().to_string())
            .collect();
        if !invalid.is_empty() {
            result.add_error(
                ValidationError::error(Some(field.to_string()), format!("{field} contains values not present in issue_states: {}", invalid.join(", ")))
                    .with_fix(format!("Add the statuses to issue_states or remove them from {field}")),
            );
        }
    }

    /// `issue.bug_types` (DEV-1875): every entry must be in the effective
    /// `issue_types`; an empty list is a valid "none", unset is always valid.
    fn validate_issue_bug_types(
        &self,
        bugs: Option<&crate::config::types::ConfigurableField<crate::types::TaskType>>,
        types: &crate::config::types::ConfigurableField<crate::types::TaskType>,
        result: &mut ValidationResult,
    ) {
        let Some(bugs) = bugs else {
            return;
        };
        self.warn_on_duplicate_values("issue_bug_types", bugs.values.iter().map(|v| v.as_str()), result);
        let invalid: Vec<&str> =
            bugs.values.iter().map(|value| value.as_str()).filter(|value| !types.values.iter().any(|known| known.eq_ignore_case(value))).collect();
        if !invalid.is_empty() {
            result.add_error(
                ValidationError::error(
                    Some("issue_bug_types".to_string()),
                    format!("issue_bug_types contains values not present in issue_types: {}", invalid.join(", ")),
                )
                .with_fix("Add the types to issue_types or remove them from issue_bug_types".to_string()),
            );
        }
    }

    /// Project-override variant of [`Self::validate_issue_done_states`]:
    /// the states list may itself be an unset override, in which case only
    /// the non-empty check applies (the subset is enforced after resolution).
    fn validate_issue_done_states_optional(
        &self,
        done: Option<&crate::config::types::ConfigurableField<crate::types::TaskStatus>>,
        states: Option<&crate::config::types::ConfigurableField<crate::types::TaskStatus>>,
        result: &mut ValidationResult,
    ) {
        let Some(done) = done else {
            return;
        };
        match states {
            Some(states) => self.validate_issue_done_states(Some(done), states, result),
            None => {
                if done.values.is_empty() {
                    result.add_error(
                        ValidationError::error(Some("issue_done_states".to_string()), "Issue done states override cannot be empty".to_string())
                            .with_fix("Remove the override to inherit the global policy or add at least one terminal status".to_string()),
                    );
                } else {
                    self.warn_on_duplicate_values("issue_done_states", done.values.iter().map(|v| v.as_str()), result);
                }
            }
        }
    }

    fn validate_defaults_consistency(&self, config: &ProjectConfig, result: &mut ValidationResult) {
        // Check if default status exists in issue states
        if let (Some(default_status), Some(issue_states)) = (&config.default_status, &config.issue_states)
            && !issue_states.values.iter().any(|state| state.eq_ignore_case(default_status.as_str()))
        {
            result.add_error(
                ValidationError::warning(Some("default_status".to_string()), format!("Default status '{}' not found in issue_states", default_status))
                    .with_fix("Add the status to issue_states or remove default_status".to_string()),
            );
        }

        // Check if default priority exists in issue priorities
        if let (Some(default_priority), Some(issue_priorities)) = (&config.default_priority, &config.issue_priorities)
            && !issue_priorities.values.iter().any(|priority| priority.eq_ignore_case(default_priority.as_str()))
        {
            result.add_error(
                ValidationError::warning(
                    Some("default_priority".to_string()),
                    format!("Default priority '{}' not found in issue_priorities", default_priority),
                )
                .with_fix("Add the priority to issue_priorities or remove default_priority".to_string()),
            );
        }
    }

    fn validate_enum_fields(&self, _config: &ProjectConfig, _result: &mut ValidationResult) {
        // The enum validation is handled by serde deserialization
        // This is here for future custom enum validation if needed
    }

    fn validate_field_formats(&self, config: &ProjectConfig, result: &mut ValidationResult) {
        // Validate assignee email format if present
        if let Some(assignee) = &config.default_assignee
            && !assignee.is_empty()
            && !self.is_valid_email_or_username(assignee)
        {
            result.add_error(
                ValidationError::warning(Some("default_assignee".to_string()), "Assignee format doesn't look like an email or @username".to_string())
                    .with_fix("Use email format (user@domain.com) or @username format".to_string()),
            );
        }

        if let Some(reporter) = &config.default_reporter
            && !reporter.is_empty()
            && !self.is_valid_email_or_username(reporter)
        {
            result.add_error(
                ValidationError::warning(Some("default_reporter".to_string()), "Reporter format doesn't look like an email or @username".to_string())
                    .with_fix("Use email format (user@domain.com) or @username format".to_string()),
            );
        }

        if let Some(tags) = &config.default_tags {
            self.warn_on_duplicate_values("default_tags", tags.iter().map(|v| v.as_str()), result);
        }

        if let Some(signal_words) = &config.scan_signal_words {
            self.warn_on_duplicate_values("scan_signal_words", signal_words.iter().map(|v| v.as_str()), result);
        }

        if let Some(patterns) = &config.scan_ticket_patterns {
            self.warn_on_duplicate_values("scan.ticket_patterns", patterns.iter().map(|v| v.as_str()), result);
        }

        if let Some(tags) = &config.tags {
            self.warn_on_duplicate_values("tags", tags.values.iter().map(|v| v.as_str()), result);
        }

        if let Some(custom_fields) = &config.custom_fields {
            self.warn_on_duplicate_values("custom_fields", custom_fields.values.iter().map(|v| v.as_str()), result);
        }
    }

    fn validate_ticket_patterns(&self, patterns: &[String], result: &mut ValidationResult) {
        // Errors for invalid regex, warnings for overlapping/ambiguous patterns
        let mut compiled: Vec<(String, regex::Regex)> = Vec::new();
        for (i, p) in patterns.iter().enumerate() {
            match regex::Regex::new(p) {
                Ok(r) => compiled.push((p.clone(), r)),
                Err(e) => result.add_error(
                    ValidationError::error(Some(format!("scan.ticket_patterns[{}]", i)), format!("Invalid regex: {}", e))
                        .with_fix("Ensure the pattern is a valid Rust regex".to_string()),
                ),
            }
        }

        // Check for ambiguous overlaps by testing representative samples
        // Heuristic: if two patterns can both match the same simple key formats, warn
        let samples = vec!["DEMO-123", "ABC_99", "[ticket=DEMO-1]", "feat/PROJ-42", "#123"];
        for s in samples {
            let matches: Vec<&str> = compiled.iter().filter(|(_, re)| re.is_match(s)).map(|(p, _)| p.as_str()).collect();
            if matches.len() > 1 {
                result.add_error(
                    ValidationError::warning(
                        Some("scan.ticket_patterns".to_string()),
                        format!("Multiple patterns match sample '{}': {}", s, matches.join(", ")),
                    )
                    .with_fix("Consider making patterns mutually exclusive or ordering them".to_string()),
                );
            }
        }
    }

    fn validate_remote_config(
        &self,
        remotes: &std::collections::BTreeMap<String, SyncRemoteConfig>,
        auth_profiles: &std::collections::BTreeMap<String, SyncAuthProfile>,
        scope: &str,
        result: &mut ValidationResult,
    ) {
        if remotes.is_empty() && auth_profiles.is_empty() {
            return;
        }

        if !auth_profiles.is_empty() {
            let message = match scope {
                "project" => "auth_profiles should live in home config and are ignored in project configs",
                _ => "auth_profiles should live in home config (avoid committing secrets)",
            };
            result.add_error(ValidationError::warning(Some("auth_profiles".to_string()), message.to_string()));
        }

        for (name, remote) in remotes {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                result.add_error(ValidationError::error(Some("remotes".to_string()), "Remote name cannot be empty".to_string()));
                continue;
            }

            match remote.provider {
                SyncProvider::Jira => {
                    let missing = remote.project.as_ref().map(|v| v.trim().is_empty()).unwrap_or(true);
                    if missing {
                        result.add_error(ValidationError::warning(
                            Some(format!("remotes.{trimmed}.project")),
                            "Jira remotes should set a project key".to_string(),
                        ));
                    }
                }
                SyncProvider::Github => {
                    let repo = remote.repo.as_ref().map(|v| v.trim()).unwrap_or("");
                    if repo.is_empty() {
                        result.add_error(ValidationError::warning(
                            Some(format!("remotes.{trimmed}.repo")),
                            "GitHub remotes should set repo as owner/repo".to_string(),
                        ));
                    } else if !repo.contains('/') {
                        result.add_error(ValidationError::warning(
                            Some(format!("remotes.{trimmed}.repo")),
                            "GitHub repo should look like owner/repo".to_string(),
                        ));
                    }
                    // Mappings to fields GitHub pushes can't write were
                    // silently ignored (DEV-286).
                    for (local, mapping) in &remote.mapping {
                        let target = match mapping {
                            crate::config::types::SyncFieldMapping::Simple(field) => field.clone(),
                            crate::config::types::SyncFieldMapping::Detailed(detail) => detail.field.clone().unwrap_or_else(|| local.clone()),
                        };
                        let target = target.trim().to_ascii_lowercase();
                        if !target.is_empty() && !crate::config::types::GITHUB_PUSH_FIELDS.contains(&target.as_str()) {
                            result.add_error(ValidationError::warning(
                                Some(format!("remotes.{trimmed}.mapping.{local}")),
                                format!(
                                    "GitHub field '{target}' is pulled but never pushed; pushable fields: {}",
                                    crate::config::types::GITHUB_PUSH_FIELDS.join(", ")
                                ),
                            ));
                        }
                    }
                }
            }
        }
    }

    fn is_valid_email_or_username(&self, value: &str) -> bool {
        // Simple validation for email or @username format
        if let Some(stripped) = value.strip_prefix('@') {
            return value.len() > 1 && stripped.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-');
        }

        // Basic email validation
        value.contains('@') && value.contains('.') && value.len() > 5
    }

    fn warn_on_duplicate_values<'a, I>(&self, field: &str, values: I, result: &mut ValidationResult)
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut seen = HashSet::new();
        for raw in values {
            let value = raw.trim();
            if value.is_empty() || value == "*" {
                continue;
            }
            let key = value.to_lowercase();
            if !seen.insert(key) {
                result.add_error(
                    ValidationError::warning(Some(field.to_string()), format!("Duplicate value '{}' found in {}", value, field))
                        .with_fix("Remove duplicate entries to avoid ambiguity".to_string()),
                );
                break;
            }
        }
    }

    fn members_list_has_entries(values: &[String]) -> bool {
        values.iter().any(|value| !value.trim().is_empty())
    }

    fn validate_default_tags_subset(
        &self,
        field_name: &str,
        defaults: &[String],
        allowed: &StringConfigField,
        allowed_field_label: &str,
        result: &mut ValidationResult,
    ) {
        if defaults.is_empty() || allowed.has_wildcard() {
            return;
        }

        let mut invalid = Vec::new();
        for tag in defaults {
            let trimmed = tag.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !allowed.values.iter().any(|candidate| eq_letters(candidate, trimmed)) {
                invalid.push(trimmed.to_string());
            }
        }

        if !invalid.is_empty() {
            result.add_error(
                ValidationError::error(
                    Some(field_name.to_string()),
                    format!("{} contains values not present in {}: {}", field_name, allowed_field_label, invalid.join(", ")),
                )
                .with_fix(format!("Add the missing values to {} or remove them from {}", allowed_field_label, field_name)),
            );
        }
    }

    /// Tag properties (DEV-20): unknown colours are ignored by the UI, and
    /// properties of a tag a fixed list does not allow never show.
    /// Field properties (DEV-373): an unknown type is read as text, and
    /// properties of a field a fixed list does not allow never apply.
    fn validate_custom_field_properties(
        &self,
        properties: &std::collections::BTreeMap<String, crate::config::types::CustomFieldProperties>,
        fields: Option<&StringConfigField>,
        result: &mut ValidationResult,
    ) {
        for (name, props) in properties {
            if let Some(kind) = &props.field_type
                && crate::config::types::CustomFieldType::parse(kind).is_none()
            {
                result.add_error(
                    ValidationError::warning(
                        Some("custom_field_properties".to_string()),
                        format!("Field '{name}' has an unknown type '{kind}'; it holds text"),
                    )
                    .with_fix(format!("Use one of {}", crate::config::types::CUSTOM_FIELD_TYPES.join(", "))),
                );
            }
            if let Some(fields) = fields
                && !fields.has_wildcard()
                && !fields.values.iter().any(|field| eq_letters(field, name))
            {
                result.add_error(
                    ValidationError::warning(Some("custom_field_properties".to_string()), format!("Field '{name}' has properties but is not in custom.fields"))
                        .with_fix(format!("Add '{name}' to custom.fields or remove its properties")),
                );
            }
        }
    }

    fn validate_tag_properties(
        &self,
        properties: &std::collections::BTreeMap<String, crate::config::types::TagProperties>,
        tags: Option<&StringConfigField>,
        result: &mut ValidationResult,
    ) {
        for (name, props) in properties {
            if let Some(color) = &props.color
                && !crate::config::types::is_valid_tag_color(color)
            {
                result.add_error(
                    ValidationError::warning(Some("tag_properties".to_string()), format!("Tag '{name}' has an unknown colour '{color}'; it is ignored"))
                        .with_fix(format!("Use #rgb, #rrggbb or one of {}", crate::config::types::TAG_COLOR_NAMES.join(", "))),
                );
            }
            if let Some(tags) = tags
                && !tags.has_wildcard()
                && !tags.values.iter().any(|tag| eq_letters(tag, name))
            {
                result.add_error(
                    ValidationError::warning(Some("tag_properties".to_string()), format!("Tag '{name}' has properties but is not in the tag list"))
                        .with_fix(format!("Add '{name}' to issue.tags or remove its properties")),
                );
            }
        }
    }

    fn validate_alias_targets<T, F>(
        &self,
        alias_field: &str,
        allowed_field: &str,
        aliases: &std::collections::BTreeMap<String, T>,
        allowed: &[T],
        mut equals: F,
        result: &mut ValidationResult,
    ) where
        T: std::fmt::Display,
        F: FnMut(&T, &T) -> bool,
    {
        if aliases.is_empty() || allowed.is_empty() {
            return;
        }

        for (alias, target) in aliases {
            if allowed.iter().any(|candidate| equals(target, candidate)) {
                continue;
            }
            result.add_error(
                ValidationError::error(
                    Some(alias_field.to_string()),
                    format!("Alias '{}' maps to '{}' which is not present in {}", alias, target, allowed_field),
                )
                .with_fix(format!("Add '{}' to {} or change the alias target", target, allowed_field)),
            );
        }
    }
}
