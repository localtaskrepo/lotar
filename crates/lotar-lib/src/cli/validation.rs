use crate::config::AgentConfigExt;
use crate::config::types::ResolvedConfig;
use crate::errors::LoTaRResult;
use crate::services::task_validation::PersonCheck;
use crate::storage::task::Task;
use crate::types::{Priority, TaskStatus, TaskType};
use std::path::Path;

/// Configuration-aware validation for CLI inputs
pub struct CliValidator<'a> {
    config: &'a ResolvedConfig,
    people: PersonCheck<'a>,
}

impl<'a> CliValidator<'a> {
    pub fn new(config: &'a ResolvedConfig) -> Self {
        Self { config, people: PersonCheck { config, tasks_dir: None, project: None, on_ticket: [None, None] } }
    }

    /// Also accept the current user's own name, and the names `task` holds.
    pub fn with_people(mut self, tasks_dir: &'a Path, project: Option<&'a str>, task: Option<&'a Task>) -> Self {
        self.people.tasks_dir = Some(tasks_dir);
        self.people.project = project;
        self.people.on_ticket = [task.and_then(|task| task.assignee.as_deref()), task.and_then(|task| task.reporter.as_deref())];
        self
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
        crate::services::task_validation::validate_tag(tag, self.config).map_err(Into::into)
    }

    /// Validate each tag of a `--tag` value, a comma list (DEV-1790). A value
    /// without any tag is refused as an empty one is.
    pub fn validate_tag_list(&self, value: &str) -> LoTaRResult<Vec<String>> {
        let mut tags = crate::utils::tags::split_tag_list(value).peekable();
        if tags.peek().is_none() {
            return self.validate_tag("").map(|tag| vec![tag]);
        }
        tags.map(|tag| self.validate_tag(tag)).collect()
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

    /// Parse and validate a due date, returning the form it is saved in.
    pub fn parse_due_date(&self, due_date: &str) -> LoTaRResult<String> {
        crate::services::task_validation::normalize_due_date(due_date).map_err(Into::into)
    }

    /// Validate an effort estimate and return its canonical form
    pub fn validate_effort(&self, effort: &str) -> LoTaRResult<String> {
        // Accept both time and points units as valid effort formats.
        crate::utils::effort::parse_effort(effort).map(|parsed| parsed.canonical).map_err(|reason| {
            format!("{reason}. Use a number followed by a valid unit (h, d, w, m, pt, points, etc.), e.g., 2h, 1.5d, 1w, 5pt, 3points").into()
        })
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
        use crate::utils::member::{is_builtin_directive, normalize_member_value};

        let trimmed = raw_value.trim();
        if trimmed.is_empty() {
            return Err(format!("{} cannot be empty or whitespace", field_label).into());
        }
        // Built-in directives (@me) are returned as-is once they name someone.
        if is_builtin_directive(trimmed) {
            self.people.check_me(trimmed)?;
            return Ok(trimmed.to_string());
        }
        self.people.check(field_label, trimmed)?;
        if let Some(name) = trimmed.strip_prefix('@')
            && self.config.agent().agent_profiles_written.get(name).is_some_and(|profile| profile.is_abstract)
        {
            return Err(format!("'@{name}' is an abstract agent profile: assign a profile that extends it").into());
        }
        if field_label == "Assignee" {
            self.people.check_agent(trimmed)?;
        }
        // Normalize: strip @ for non-directive / non-agent values.
        let result = normalize_member_value(trimmed, |name| self.config.is_agent(name));
        if !allow_unknown {
            self.enforce_member_for_value(field_label, &result)?;
        }
        Ok(result)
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
        let source = self.people.tasks_dir.map(|dir| crate::config::members::outside_list_note(dir, self.people.project)).unwrap_or_default();
        Err(format!("{} '{}' is not in configured members. Allowed members: {}.{}", field_label, trimmed, preview, source).into())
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
