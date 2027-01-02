//! Shared project-aware mutation validation.
//!
//! Every task mutation surface (CLI, REST, MCP, sync) funnels enum and custom
//! field validation through the helpers in this module so a value is always
//! checked against the target project's resolved configuration, never against
//! an unrelated global snapshot.

use crate::config::types::{CustomFieldType, ResolvedConfig};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::types::{CustomFieldValue, CustomFields, Priority, TaskStatus, TaskType};
use crate::utils::member::{is_builtin_directive, is_email_like, is_valid_username, member_for_comparison, names_nobody};
use crate::utils::time::{self, Rfc3339};
use std::path::Path;

pub fn parse_status(raw: &str, config: &ResolvedConfig) -> LoTaRResult<TaskStatus> {
    TaskStatus::parse_with_config(raw, config).map_err(LoTaRError::ValidationError)
}

pub fn parse_priority(raw: &str, config: &ResolvedConfig) -> LoTaRResult<Priority> {
    Priority::parse_with_config(raw, config).map_err(LoTaRError::ValidationError)
}

pub fn parse_task_type(raw: &str, config: &ResolvedConfig) -> LoTaRResult<TaskType> {
    TaskType::parse_with_config(raw, config).map_err(LoTaRError::ValidationError)
}

/// The canonical form of an effort. `current` is what the ticket holds: sent
/// back unchanged it stays, also when nobody could set it today.
pub fn parse_effort(raw: &str, current: Option<&str>) -> LoTaRResult<Option<String>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    match crate::utils::effort::parse_effort(raw) {
        Ok(parsed) => Ok(Some(parsed.canonical)),
        Err(_) if current.is_some_and(|current| current.trim() == raw) => Ok(current.map(str::to_string)),
        Err(reason) => Err(LoTaRError::ValidationError(format!("Effort '{raw}' is not valid: {reason}. Use for example 2h, 1.5d, 1d 4h, 1w or 5pt."))),
    }
}

/// Check a tag against the project's `issue.tags` and return it trimmed.
pub fn validate_tag(tag: &str, config: &ResolvedConfig) -> Result<String, String> {
    let tag = tag.trim();
    if tag.is_empty() {
        return Err("Tag cannot be empty or whitespace".to_string());
    }
    let allowed = &config.tags.values;
    if config.tags.has_wildcard() || allowed.iter().any(|value| value == tag) {
        return Ok(tag.to_string());
    }
    let suggestion = find_closest_match(tag, allowed).map(|closest| format!(" Did you mean '{closest}'?")).unwrap_or_default();
    Err(format!("Tag '{tag}' is not allowed in this project. Valid tags: {}.{suggestion}", allowed.join(", ")))
}

/// Check the tags a write adds; those the task already holds pass, so a
/// ticket with a tag the project no longer lists stays editable.
pub fn check_added_tags(tags: &[String], held: &[String], config: &ResolvedConfig) -> LoTaRResult<()> {
    for tag in tags.iter().map(|tag| tag.trim()).filter(|tag| !tag.is_empty()) {
        if !held.iter().any(|held| held.trim() == tag) {
            validate_tag(tag, config).map_err(LoTaRError::ValidationError)?;
        }
    }
    Ok(())
}

const MISSING_FIELD_NAME: &str = "The custom field name is missing: every custom field needs a name.";

/// Validate a custom field name against project configuration, returning the
/// canonical configured name when recognized.
pub fn validate_custom_field_name(field_name: &str, config: &ResolvedConfig) -> Result<String, String> {
    if field_name.trim().is_empty() {
        return Err(MISSING_FIELD_NAME.to_string());
    }
    if let Some(canonical) = crate::utils::fields::is_reserved_field(field_name) {
        return Err(format!(
            "Field name '{}' collides with built-in field '{}'. Use the built-in option instead, or pick a different custom field name.",
            field_name, canonical
        ));
    }
    if config.custom_fields.has_wildcard() {
        return Ok(field_name.to_string());
    }
    if let Some(existing) = config.custom_fields.values.iter().find(|value| crate::types::eq_letters(value, field_name.trim())) {
        return Ok(existing.clone());
    }
    let suggestion = find_closest_match(field_name, &config.custom_fields.values);
    let suggestion_text = match suggestion {
        Some(s) => format!(" Did you mean '{}'?", s),
        None => String::new(),
    };
    Err(format!(
        "Custom field '{}' is not allowed in this project. Valid custom fields: {}.{}",
        field_name,
        config.custom_fields.values.join(", "),
        suggestion_text
    ))
}

/// Resolve a custom field map against project configuration.
///
/// Configured keys are canonicalized to their configured spelling; keys that
/// already exist on the task pass through unchanged so removing a field from
/// project config cannot reject an unchanged echo under replace-all patch
/// semantics; brand-new keys must be configured (or allowed by wildcard).
/// A blank name is refused, except for an unchanged echo of one the task
/// already holds. Distinct keys that canonicalize to the same configured name
/// are rejected instead of silently overwriting each other.
pub fn resolve_custom_fields(fields: &CustomFields, config: &ResolvedConfig, existing: Option<&CustomFields>) -> LoTaRResult<CustomFields> {
    let mut resolved = CustomFields::new();
    let mut sources: std::collections::HashMap<String, String> = std::collections::HashMap::new();

    for (key, value) in fields {
        if key.trim().is_empty() {
            if existing.and_then(|map| map.get(key)) != Some(value) {
                return Err(LoTaRError::ValidationError(MISSING_FIELD_NAME.to_string()));
            }
            resolved.insert(key.clone(), value.clone());
            continue;
        }
        if let Some(canonical) = crate::utils::fields::is_reserved_field(key) {
            return Err(LoTaRError::ValidationError(format!(
                "Field name '{}' collides with built-in field '{}'. Use the built-in option instead, or pick a different custom field name.",
                key, canonical
            )));
        }
        let target = match configured_field_key(key, config) {
            Some(canonical) => canonical,
            None => {
                let legacy = existing.is_some_and(|map| map.keys().any(|existing_key| crate::types::eq_letters(existing_key, key.trim())));
                if config.custom_fields.has_wildcard() || legacy {
                    key.trim().to_string()
                } else {
                    return Err(LoTaRError::ValidationError(format!(
                        "Custom field '{}' is not allowed in this project. Valid custom fields: {}.",
                        key,
                        config.custom_fields.values.join(", ")
                    )));
                }
            }
        };

        if let Some(other) = sources.get(&target)
            && other != key
        {
            return Err(LoTaRError::ValidationError(format!(
                "Custom field keys '{}' and '{}' both resolve to '{}'; use a single spelling.",
                other, key, target
            )));
        }
        sources.insert(target.clone(), key.clone());
        // An unchanged echo of a stored value passes as is, so a hand-written
        // value a typed field cannot read never blocks other edits.
        let unchanged = existing.and_then(|map| map.get(&target)).is_some_and(|stored| stored == value);
        let value = if unchanged { value.clone() } else { normalize_custom_field_value(&target, value, config).map_err(LoTaRError::ValidationError)? };
        resolved.insert(target, value);
    }

    Ok(resolved)
}

/// Check and normalise a value for a custom field's type (DEV-373): version
/// fields take versions only and store them as strings without a leading
/// `v`; text fields take anything.
pub fn normalize_custom_field_value(name: &str, value: &CustomFieldValue, config: &ResolvedConfig) -> Result<CustomFieldValue, String> {
    if value.is_null() {
        return Ok(value.clone());
    }
    match config.custom_field_type(name) {
        CustomFieldType::Version => crate::utils::version::normalize_value(name, value),
        CustomFieldType::Text => Ok(value.clone()),
    }
}

/// Read a due date as every surface takes it and return the form it is saved
/// in: `YYYY-MM-DD` for a date and for every relative form (`tomorrow`,
/// `+3d`, `next monday`, `+1bd`), RFC3339 in UTC for a date with a time (local
/// time when it names no zone).
pub fn normalize_due_date(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let has_time = time::parse_rfc3339(trimmed).is_ok() || time::parse_naive_local_datetime_to_utc(trimmed).is_some();
    time::parse_human_datetime_to_utc(trimmed)
        .map(|instant| if has_time { instant.to_rfc3339() } else { time::local_date(instant).strftime("%Y-%m-%d").to_string() })
        .map_err(|_| {
            format!(
                "Invalid date format: '{raw}'. Try one of: YYYY-MM-DD, RFC3339 (2025-12-31T15:04:05Z), 'in 3 days', '+3d', '+2w', '+1bd', 'next business day', 'next monday', 'this friday', 'by fri', 'next week monday'"
            )
        })
}

/// The due date to save for `raw`, `None` when it is blank and so clears the
/// field. `stored` is the ticket's present value: sent back unchanged it
/// passes as is, so a hand-written value nobody can read never blocks other
/// edits (as in [`resolve_custom_fields`]).
pub fn resolve_due_date(raw: &str, stored: Option<&str>) -> LoTaRResult<Option<String>> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let unchanged = stored == Some(raw);
    if unchanged && time::parse_stored_due(raw).is_some() {
        return Ok(Some(raw.to_string()));
    }
    match normalize_due_date(raw) {
        Ok(due_date) => Ok(Some(due_date)),
        Err(_) if unchanged => Ok(Some(raw.to_string())),
        Err(message) => Err(LoTaRError::ValidationError(format!("Due date validation failed: {message}"))),
    }
}

/// Refuse `raw` unless it is a username, an email address, `@me`, or an `@name`
/// (a person or an agent profile). `label` names the field in the message.
pub fn check_person_format(label: &str, raw: &str) -> Result<(), String> {
    let name = raw.trim();
    if is_builtin_directive(name) || is_email_like(name) || is_valid_username(name) || name.strip_prefix('@').is_some_and(is_valid_username) {
        return Ok(());
    }
    Err(if name.starts_with('@') {
        "Invalid username format. Usernames can only contain letters, numbers, underscore, dash, and period.".to_string()
    } else {
        format!("{label} must be a username, email address, or @directive")
    })
}

/// Refuse a word for "no one" such as `none`: saved as a name, the ticket
/// would count as assigned (DEV-1954). The message says how to clear the field.
pub fn check_names_someone(label: &str, raw: &str) -> Result<(), String> {
    if !names_nobody(raw) {
        return Ok(());
    }
    let command = if label.eq_ignore_ascii_case("reporter") { "lotar task edit <ID> --reporter \"\"" } else { "lotar assignee <ID> --clear" };
    Err(format!("'{}' means no one, it is not a name. To clear the field on a ticket, send an empty value or null; in the CLI: {command}", raw.trim()))
}

/// Which names a ticket takes as its assignee or reporter: the one check of
/// every surface (DEV-1653). `strict_members` is enforced on top of it.
#[derive(Clone, Copy)]
pub struct PersonCheck<'a> {
    pub config: &'a ResolvedConfig,
    /// Where the current user is looked up; `None` leaves their name out.
    pub tasks_dir: Option<&'a Path>,
    pub project: Option<&'a str>,
    /// The ticket's present assignee and reporter.
    pub on_ticket: [Option<&'a str>; 2],
}

impl PersonCheck<'_> {
    /// Refuse a word for "no one", unless it is what the field holds already
    /// or the name of an agent profile (`@none`). Otherwise
    /// accept a blank value (it clears the field), a well-formed name, and
    /// any name lotar already knows: on the ticket, in the project's members
    /// or defaults, or the current user's own (a git name such as "Sam
    /// Example").
    pub fn check(&self, label: &str, raw: &str) -> Result<(), String> {
        let name = raw.trim();
        if name.is_empty() {
            return Ok(());
        }
        let is_named = |known: &str| known.trim() == name || member_for_comparison(known) == name.to_lowercase();
        let [assignee, reporter] = self.on_ticket;
        let held = if label.eq_ignore_ascii_case("reporter") { reporter } else { assignee };
        if !held.is_some_and(is_named) && !name.strip_prefix('@').is_some_and(|name| self.config.is_agent(name)) {
            check_names_someone(label, name)?;
        }
        check_person_format(label, name).or_else(|refusal| {
            let known = self.on_ticket.into_iter().flatten().any(is_named)
                || self.config.members.iter().any(|member| is_named(member))
                || [&self.config.default_assignee, &self.config.default_reporter].into_iter().flatten().any(|default| is_named(default))
                || self
                    .tasks_dir
                    .is_some_and(|root| crate::utils::identity::resolve_current_user_for_project(Some(root), self.project).is_some_and(|user| is_named(&user)));
            if known { Ok(()) } else { Err(refusal) }
        })
    }

    /// Refuse `@me` when the current user can't be found: saving it would
    /// clear the field instead (DEV-1681).
    pub fn check_me(&self, raw: &str) -> Result<(), String> {
        use crate::utils::identity::{UNRESOLVED_ME, resolve_me_alias_for_project};
        match self.tasks_dir {
            Some(root) if resolve_me_alias_for_project(raw.trim(), Some(root), self.project).is_none() => Err(UNRESOLVED_ME.to_string()),
            _ => Ok(()),
        }
    }

    /// Refuse an agent job under `agent.job_limits` an assignee with `@` that
    /// names no agent profile: without its `@` it would be saved as a person
    /// (DEV-2593). The ticket's present assignee stays accepted.
    pub fn check_agent(&self, raw: &str) -> Result<(), String> {
        let name = raw.trim();
        let held = self.on_ticket[0].is_some_and(|held| member_for_comparison(held) == member_for_comparison(name));
        match name.strip_prefix('@') {
            Some(profile) if !held && !is_builtin_directive(name) && !self.config.is_agent(profile) => crate::utils::job_identity::check_unknown_agent(profile),
            _ => Ok(()),
        }
    }

    /// [`Self::check`] and [`Self::check_me`] of an assignee and a reporter
    /// about to be saved.
    pub fn check_both(&self, assignee: Option<&str>, reporter: Option<&str>) -> LoTaRResult<()> {
        for (label, value) in [("Assignee", assignee), ("Reporter", reporter)] {
            if let Some(value) = value {
                self.check(label, value)
                    .and_then(|()| self.check_me(value))
                    .and_then(|()| if label == "Assignee" { self.check_agent(value) } else { Ok(()) })
                    .map_err(|message| LoTaRError::ValidationError(format!("{label} validation failed: {message}")))?;
            }
        }
        Ok(())
    }
}

fn configured_field_key(field_name: &str, config: &ResolvedConfig) -> Option<String> {
    config.custom_fields.values.iter().find(|value| crate::types::eq_letters(value, field_name.trim())).cloned()
}

/// Find the closest match for a string in a list (edit distance).
pub fn find_closest_match(input: &str, candidates: &[String]) -> Option<String> {
    if candidates.is_empty() {
        return None;
    }

    let input_lower = input.to_lowercase();
    let mut best_match = None;
    let mut best_distance = usize::MAX;

    for candidate in candidates {
        let candidate_lower = candidate.to_lowercase();
        let distance = edit_distance(&input_lower, &candidate_lower);

        if distance < input.len() / 2 + 1 && distance < best_distance {
            best_distance = distance;
            best_match = Some(candidate.clone());
        }
    }

    best_match
}

/// Levenshtein distance between two strings.
pub fn edit_distance(s1: &str, s2: &str) -> usize {
    let len1 = s1.len();
    let len2 = s2.len();
    let mut matrix = vec![vec![0; len2 + 1]; len1 + 1];

    for (i, row) in matrix.iter_mut().enumerate().take(len1 + 1) {
        row[0] = i;
    }
    for (j, cell) in matrix[0].iter_mut().enumerate().take(len2 + 1) {
        *cell = j;
    }

    for (i, c1) in s1.chars().enumerate() {
        for (j, c2) in s2.chars().enumerate() {
            let cost = if c1 == c2 { 0 } else { 1 };
            matrix[i + 1][j + 1] = (matrix[i][j + 1] + 1).min(matrix[i + 1][j] + 1).min(matrix[i][j] + cost);
        }
    }

    matrix[len1][len2]
}
