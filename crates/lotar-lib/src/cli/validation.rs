use crate::config::AgentConfigExt;
use crate::config::types::ResolvedConfig;
use crate::errors::LoTaRResult;
use crate::storage::task::Task;
use crate::types::{Priority, TaskStatus, TaskType};
use crate::utils::time;
use crate::utils::time::Rfc3339;

/// Configuration-aware validation for CLI inputs
pub struct CliValidator<'a> {
    config: &'a ResolvedConfig,
}

impl<'a> CliValidator<'a> {
    pub fn new(config: &'a ResolvedConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &ResolvedConfig {
        self.config
    }

    /// Validate status against project configuration (case-insensitive, returns canonical form)
    pub fn validate_status(&self, status: &str) -> LoTaRResult<TaskStatus> {
        TaskStatus::parse_with_config(status, self.config).map_err(Into::into)
    }

    /// Validate task type against project configuration (case-insensitive, returns canonical form)
    pub fn validate_task_type(&self, task_type: &str) -> LoTaRResult<TaskType> {
        TaskType::parse_with_config(task_type, self.config).map_err(Into::into)
    }

    /// Validate priority against project configuration (case-insensitive, returns canonical form)
    pub fn validate_priority(&self, priority: &str) -> LoTaRResult<Priority> {
        Priority::parse_with_config(priority, self.config).map_err(Into::into)
    }

    /// Validate tag against project configuration
    pub fn validate_tag(&self, tag: &str) -> LoTaRResult<String> {
        let normalized = tag.trim();
        if normalized.is_empty() {
            return Err("Tag cannot be empty or whitespace".into());
        }

        if self.config.tags.has_wildcard() {
            // Any tag is allowed
            Ok(normalized.to_string())
        } else if self.config.tags.values.contains(&normalized.to_string()) {
            Ok(normalized.to_string())
        } else {
            let suggestion = crate::services::task_validation::find_closest_match(normalized, &self.config.tags.values);
            let suggestion_text = match suggestion {
                Some(s) => format!(" Did you mean '{}'?", s),
                None => String::new(),
            };

            Err(format!("Tag '{}' is not allowed in this project. Valid tags: {}.{}", normalized, self.config.tags.values.join(", "), suggestion_text).into())
        }
    }

    /// Validate custom field name against project configuration
    pub fn validate_custom_field_name(&self, field_name: &str) -> LoTaRResult<String> {
        crate::services::task_validation::validate_custom_field_name(field_name, self.config).map_err(Into::into)
    }

    /// Validate a custom field key-value pair: the name against the project's
    /// fields, the value against the field's type (DEV-373).
    pub fn validate_custom_field(&self, field_name: &str, field_value: &str) -> LoTaRResult<(String, crate::types::CustomFieldValue)> {
        let validated_name = self.validate_custom_field_name(field_name)?;
        let value =
            crate::services::task_validation::normalize_custom_field_value(&validated_name, &crate::types::custom_value_string(field_value), self.config)?;
        Ok((validated_name, value))
    }

    /// Validate assignee format (basic email validation) and enforce configured members
    pub fn validate_assignee(&self, assignee: &str) -> LoTaRResult<String> {
        self.validate_member_value("Assignee", assignee, false)
    }

    /// Validate assignee but allow values not yet registered as members.
    pub fn validate_assignee_allow_unknown(&self, assignee: &str) -> LoTaRResult<String> {
        self.validate_member_value("Assignee", assignee, true)
    }

    /// Validate reporter format (basic email validation) and enforce configured members
    pub fn validate_reporter(&self, reporter: &str) -> LoTaRResult<String> {
        self.validate_member_value("Reporter", reporter, false)
    }

    /// Validate reporter but allow values not yet registered as members.
    pub fn validate_reporter_allow_unknown(&self, reporter: &str) -> LoTaRResult<String> {
        self.validate_member_value("Reporter", reporter, true)
    }

    /// Parse and validate due date/time. Normalizes to RFC3339 (UTC) string.
    ///
    /// Supported:
    /// - Absolute date: YYYY-MM-DD (interpreted as local midnight, converted to UTC)
    /// - RFC3339 datetime: 2025-12-31T15:04:05Z or with offset
    /// - Local naive datetime: "YYYY-MM-DD HH:MM[:SS]" or "YYYY-MM-DDTHH:MM[:SS]" (assumed local tz)
    /// - Keywords: today, tomorrow, next week, next <weekday>
    /// - Shortcuts: in Nd/Nw, +/-Nd/+/-Nw, +Nbd (business days), next business day,
    ///   this/by <weekday>, <weekday>, next week <weekday>
    ///
    /// Date-like inputs normalize to a local YYYY-MM-DD string; datetime-like
    /// inputs normalize to RFC3339. Parsing itself is delegated to
    /// [`crate::utils::time::parse_human_datetime_to_utc`].
    pub fn parse_due_date(&self, due_date: &str) -> LoTaRResult<String> {
        let s_raw = due_date.trim();

        let invalid = || {
            format!(
                "Invalid date format: '{}'. Try one of: YYYY-MM-DD, RFC3339 (2025-12-31T15:04:05Z), 'in 3 days', '+3d', '+2w', '+1bd', 'next business day', 'next monday', 'this friday', 'by fri', 'next week monday'",
                due_date
            )
        };

        // Datetime-like forms normalize to RFC3339 (UTC)
        let datetime_like = time::parse_rfc3339(s_raw).is_ok() || crate::utils::time::parse_naive_local_datetime_to_utc(s_raw).is_some();

        crate::utils::time::parse_human_datetime_to_utc(s_raw)
            .map(|dt| if datetime_like { dt.to_rfc3339() } else { time::local_date(dt).strftime("%Y-%m-%d").to_string() })
            .map_err(|_| invalid().into())
    }

    /// Validate effort estimate format
    pub fn validate_effort(&self, effort: &str) -> LoTaRResult<String> {
        // Accept both time and points units as valid effort formats.
        let t = effort.trim().to_lowercase();
        match crate::utils::effort::parse_effort(&t) {
            Ok(_) => Ok(effort.to_string()),
            Err(_) => {
                Err("Invalid effort format. Use a number followed by a valid unit (h, d, w, m, pt, points, etc.), e.g., 2h, 1.5d, 1w, 5pt, 3points".into())
            }
        }
    }

    pub fn ensure_task_membership(&self, task: &Task) -> LoTaRResult<()> {
        if !self.config.strict_members {
            return Ok(());
        }

        let allowed = self.normalized_members();
        if allowed.is_empty() {
            return Err(Self::strict_members_misconfiguration_error().into());
        }

        self.enforce_member_value("Reporter", task.reporter.as_deref(), &allowed)?;
        self.enforce_member_value("Assignee", task.assignee.as_deref(), &allowed)?;
        Ok(())
    }

    fn enforce_member_for_value(&self, field_label: &str, value: &str) -> LoTaRResult<()> {
        if !self.config.strict_members {
            return Ok(());
        }

        let allowed = self.normalized_members();
        if allowed.is_empty() {
            return Err(Self::strict_members_misconfiguration_error().into());
        }

        self.enforce_member_value(field_label, Some(value), &allowed)
    }

    fn validate_member_value(&self, field_label: &str, raw_value: &str, allow_unknown: bool) -> LoTaRResult<String> {
        use crate::utils::member::{is_builtin_directive, is_email_like, is_valid_username, normalize_member_value};

        let trimmed = raw_value.trim();

        if trimmed.is_empty() {
            return Err(format!("{} cannot be empty or whitespace", field_label).into());
        }

        // Built-in directives (@me) are returned as-is.
        if is_builtin_directive(trimmed) {
            return Ok(trimmed.to_string());
        }

        // @-prefixed: validate the name portion, then normalize.
        if let Some(username) = trimmed.strip_prefix('@') {
            if username.is_empty() || !is_valid_username(username) {
                return Err("Invalid username format. Usernames can only contain letters, numbers, underscore, dash, and period.".into());
            }
            if self.config.agent().agent_profiles_written.get(username).is_some_and(|profile| profile.is_abstract) {
                return Err(format!("'@{username}' is an abstract agent profile: assign a profile that extends it").into());
            }
            // Normalize: strip @ for non-directive / non-agent values.
            let result = normalize_member_value(trimmed, |name| self.config.is_agent(name));
            if !allow_unknown {
                self.enforce_member_for_value(field_label, &result)?;
            }
            return Ok(result);
        }

        // Email addresses pass through unchanged.
        if is_email_like(trimmed) {
            if !allow_unknown {
                self.enforce_member_for_value(field_label, trimmed)?;
            }
            return Ok(trimmed.to_string());
        }

        // Bare usernames (no @ prefix, no email @).
        if is_valid_username(trimmed) {
            if !allow_unknown {
                self.enforce_member_for_value(field_label, trimmed)?;
            }
            return Ok(trimmed.to_string());
        }

        Err(format!("{} must be a username, email address, or @directive", field_label).into())
    }

    fn enforce_member_value(&self, field_label: &str, value: Option<&str>, allowed: &[String]) -> LoTaRResult<()> {
        let Some(raw) = value else {
            return Ok(());
        };

        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(());
        }

        let norm_val = crate::utils::member::member_for_comparison(trimmed);
        let permitted = allowed.iter().any(|candidate| crate::utils::member::member_for_comparison(candidate) == norm_val);

        if permitted {
            return Ok(());
        }

        let preview = self.member_preview(allowed);
        Err(format!("{} '{}' is not in configured members. Allowed members: {}.", field_label, trimmed, preview).into())
    }

    fn normalized_members(&self) -> Vec<String> {
        self.config.members.iter().map(|member| member.trim().to_string()).filter(|member| !member.is_empty()).collect()
    }

    fn member_preview(&self, allowed: &[String]) -> String {
        if allowed.is_empty() {
            return String::new();
        }
        if allowed.len() <= 10 {
            allowed.join(", ")
        } else {
            let head = allowed.iter().take(10).map(String::as_str).collect::<Vec<_>>().join(", ");
            format!("{} ... (+{} more)", head, allowed.len() - 10)
        }
    }

    fn strict_members_misconfiguration_error() -> String {
        "Strict members are enabled but no members are configured. Add entries under members or disable strict_members.".to_string()
    }
}

// inline tests moved to tests/cli_validation_unit_test.rs
