use crate::automation::types::{AutomationAction, AutomationComment, AutomationConditionGroup, AutomationFieldCondition, AutomationFile, AutomationRunAction};
use crate::config::AgentConfigExt;
use crate::config::types::ResolvedConfig;
use crate::config::validation::errors::{ValidationError, ValidationResult};
use crate::services::automation_matching::{SpanOperator, has_actor_condition, is_past_moment, span_fits};
use crate::services::automation_service::{CheckedField, SetPlan};
use crate::types::{Priority, TaskStatus, TaskType};
use std::time::Duration;

pub(crate) fn parse_cooldown(value: &str) -> Option<Duration> {
    let value = value.trim();
    let unit = value.chars().last()?;
    let multiplier = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86400,
        _ => return None,
    };
    let count = value.strip_suffix(unit)?.parse::<u64>().ok()?;
    Some(Duration::from_secs(count.checked_mul(multiplier)?))
}

pub(crate) fn validate_rules(file: &AutomationFile, config: &ResolvedConfig) -> ValidationResult {
    let mut result = ValidationResult::new();
    for (index, rule) in file.automation.rules().iter().enumerate() {
        let name = rule.name.clone().unwrap_or_else(|| format!("Rule {}", index + 1));
        if let Some(cooldown) = rule.cooldown.as_deref()
            && parse_cooldown(cooldown).is_none()
        {
            result.add_error(ValidationError::error(
                Some("automation.cooldown".to_string()),
                "Cooldown must be a nonnegative integer followed by s, m, h, or d, within the supported duration range.".to_string(),
            ));
        }
        if let Some(group) = rule.when.as_ref() {
            validate_condition_group(group, config, &mut result);
        }
        // Legacy catch-all
        validate_action(rule.on.start.as_ref(), (&name, "start"), config, &mut result);
        // Ticket events
        validate_action(rule.on.created.as_ref(), (&name, "created"), config, &mut result);
        validate_action(rule.on.updated.as_ref(), (&name, "updated"), config, &mut result);
        validate_action(rule.on.assigned.as_ref(), (&name, "assigned"), config, &mut result);
        validate_action(rule.on.commented.as_ref(), (&name, "commented"), config, &mut result);
        validate_action(rule.on.sprint_changed.as_ref(), (&name, "sprint_changed"), config, &mut result);
        validate_action(rule.on.release_changed.as_ref(), (&name, "release_changed"), config, &mut result);
        validate_action(rule.on.archived.as_ref(), (&name, "archived"), config, &mut result);
        validate_action(rule.on.unarchived.as_ref(), (&name, "unarchived"), config, &mut result);
        validate_action(rule.on.deleted.as_ref(), (&name, "deleted"), config, &mut result);
        validate_action(rule.on.restored.as_ref(), (&name, "restored"), config, &mut result);
        validate_action(rule.on.moved.as_ref(), (&name, "moved"), config, &mut result);
        validate_action(rule.on.sprint_started.as_ref(), (&name, "sprint_started"), config, &mut result);
        validate_action(rule.on.sprint_closed.as_ref(), (&name, "sprint_closed"), config, &mut result);
        validate_action(rule.on.released.as_ref(), (&name, "released"), config, &mut result);
        // Job events
        validate_action(rule.on.job_started.as_ref(), (&name, "job_started"), config, &mut result);
        validate_action(rule.on.job_completed.as_ref(), (&name, "job_completed"), config, &mut result);
        validate_action(rule.on.job_failed.as_ref(), (&name, "job_failed"), config, &mut result);
        validate_action(rule.on.job_cancelled.as_ref(), (&name, "job_cancelled"), config, &mut result);
        validate_action(rule.on.job_paused.as_ref(), (&name, "job_paused"), config, &mut result);
        // Started on purpose (DEV-241)
        validate_action(rule.on.manual.as_ref(), (&name, "manual"), config, &mut result);
        validate_action(rule.on.unblocked.as_ref(), (&name, "unblocked"), config, &mut result);
        validate_action(rule.on.plan_drift.as_ref(), (&name, "plan_drift"), config, &mut result);
        validate_action(rule.on.queue_stall.as_ref(), (&name, "queue_stall"), config, &mut result);
        validate_action(rule.on.queue_moving.as_ref(), (&name, "queue_moving"), config, &mut result);
        validate_action(rule.on.agent_anomaly.as_ref(), (&name, "agent_anomaly"), config, &mut result);
        // Before an update is saved (DEV-955): `refuse` there and only there.
        validate_action(rule.on.updating.as_ref(), (&name, "updating"), config, &mut result);
        let updating = rule.on.updating.as_ref();
        if updating.is_none() && has_actor_condition(rule) {
            result.add_error(ValidationError::warning(
                Some("automation".to_string()),
                format!("Rule '{name}': an actor condition never matches without an updating hook. For a custom field named actor, write field:actor."),
            ));
        }
        if let Some(action) = updating
            && (action.refuse.is_none() || *action != (AutomationAction { refuse: action.refuse.clone(), ..AutomationAction::default() }))
        {
            result.add_error(ValidationError::error(Some("automation".to_string()), format!("Rule '{name}' (updating): its only action is refuse.")));
        }
        if rule.on.actions().any(|action| action.refuse.is_some() && !updating.is_some_and(|updating| std::ptr::eq(action, updating))) {
            result.add_error(ValidationError::error(
                Some("automation".to_string()),
                format!("Rule '{name}': refuse works only on updating, before the update is saved."),
            ));
        }
    }
    result
}

fn validate_condition_group(group: &AutomationConditionGroup, config: &ResolvedConfig, result: &mut ValidationResult) {
    if let Some(all) = group.all.as_ref() {
        for entry in all {
            validate_condition_group(entry, config, result);
        }
    }
    if let Some(any) = group.any.as_ref() {
        for entry in any {
            validate_condition_group(entry, config, result);
        }
    }
    if let Some(not) = group.not.as_ref() {
        validate_condition_group(not, config, result);
    }
    if let Some(now) = group.current.as_ref() {
        if now.changes.is_some() {
            result.add_error(ValidationError::warning(
                Some("automation".to_string()),
                "Automation condition puts changes inside current; it never matches, since current looks at the task as it is now.".to_string(),
            ));
        }
        validate_condition_group(now, config, result);
    }
    if let Some(changes) = group.changes.as_ref() {
        for (field, change) in changes {
            if let Some(from) = change.from.as_ref() {
                validate_condition_value(field, from, config, result);
            }
            if let Some(to) = change.to.as_ref() {
                validate_condition_value(field, to, config, result);
            }
        }
    }
    if let Some(error) = group.job.as_ref().and_then(|job| job.error.as_ref()) {
        validate_condition_value("job.error", error, config, result);
    }
    if let Some(status) = group.job.as_ref().and_then(|job| job.status.as_ref()) {
        validate_condition_value("status", status, config, result);
    }
    if let Some(actor) = group.actor.as_ref() {
        validate_condition_value("actor", actor, config, result);
    }
    for (field, condition) in group.fields.iter() {
        validate_condition_value(field, condition, config, result);
    }
    for (field, condition) in group.custom_fields.iter() {
        validate_condition_value(&format!("custom_fields.{}", field), condition, config, result);
    }
}

fn validate_condition_value(field: &str, condition: &AutomationFieldCondition, config: &ResolvedConfig, result: &mut ValidationResult) {
    let map = condition.as_map();
    // An invalid pattern would silently never match; say so when saving.
    if let Some(pattern) = map.matches.as_ref()
        && let Err(error) = regex::Regex::new(pattern)
    {
        let detail = error.to_string();
        let reason = detail.lines().last().unwrap_or("invalid pattern").trim();
        let reason = reason.strip_prefix("error: ").unwrap_or(reason);
        result.add_error(ValidationError::error(
            Some("automation".to_string()),
            format!("Automation condition on '{field}' has an invalid pattern '{pattern}': {reason}."),
        ));
    }
    // Time operators need a readable span (DEV-241) they can compute with (DEV-1639).
    for (operator, name, span) in [(SpanOperator::Within, "within", &map.within), (SpanOperator::OlderThan, "older_than", &map.older_than)] {
        let Some(span) = span.as_deref() else {
            continue;
        };
        let message = match span_fits(field, operator, span) {
            Some(true) => continue,
            Some(false) => format!("Automation condition on '{field}' has {name} '{span}', which is too large to compute with."),
            None if is_past_moment(field) => {
                format!("Automation condition on '{field}' has an unreadable {name} '{span}'; use a number and a unit, such as 12h, 7d or 2w.")
            }
            None => {
                format!("Automation condition on '{field}' has an unreadable {name} '{span}'; it is compared by day, so use days or weeks, such as 7d or 2w.")
            }
        };
        result.add_error(ValidationError::error(Some("automation".to_string()), message));
    }
    if let Some(range) = map.version.as_deref()
        && let Err(message) = crate::utils::version::VersionReq::parse(range)
    {
        result.add_error(ValidationError::error(
            Some("automation".to_string()),
            format!("Automation condition on '{field}' has an unreadable version range: {message}."),
        ));
    }
    if is_past_moment(field) && map.before.is_none() && map.within.is_none() && map.older_than.is_none() && map.exists.is_none() {
        result.add_error(ValidationError::error(
            Some("automation".to_string()),
            format!("Automation condition on '{field}' needs older_than, within or before, e.g. {field}: {{ older_than: 30d }}."),
        ));
        return;
    }
    let Some(target) = map.equals.as_ref() else {
        if let Some(values) = map.any.as_ref() {
            for value in values {
                validate_condition_value(field, &AutomationFieldCondition::Scalar(value.clone()), config, result);
            }
        }
        return;
    };
    match field.to_lowercase().as_str() {
        "status" if TaskStatus::parse_with_config(target, config).is_err() => {
            result.add_error(ValidationError::warning(Some("automation".to_string()), format!("Automation condition references unknown status '{}'.", target)));
        }
        "priority" if Priority::parse_with_config(target, config).is_err() => {
            result
                .add_error(ValidationError::warning(Some("automation".to_string()), format!("Automation condition references unknown priority '{}'.", target)));
        }
        "type" | "task_type" if TaskType::parse_with_config(target, config).is_err() => {
            result.add_error(ValidationError::warning(Some("automation".to_string()), format!("Automation condition references unknown type '{}'.", target)));
        }
        "assignee" if target.eq_ignore_ascii_case("@agent") && config.agent().agent_profiles.is_empty() => {
            result.add_error(ValidationError::warning(
                Some("automation".to_string()),
                "Automation uses @agent but no agent profiles are configured.".to_string(),
            ));
        }
        _ => {}
    }
}

fn validate_action(action: Option<&AutomationAction>, (rule, event): (&str, &str), config: &ResolvedConfig, result: &mut ValidationResult) {
    let Some(action) = action else {
        return;
    };
    if let Some(set) = action.set.as_ref() {
        let plan = SetPlan::parse(set, config, str::to_string);
        for (field, value) in plan.rejected {
            if field.is_left_to_run(&value) {
                continue;
            }
            if field.is_empty_required(&value) {
                let key = field.label();
                result.add_error(ValidationError::warning(
                    Some("automation".to_string()),
                    format!("Rule '{rule}' ({event}): set.{key} is empty. Every ticket has a {key}, so the rule skips it."),
                ));
                continue;
            }
            let problem = if field == CheckedField::DueDate { "unreadable" } else { "unknown" };
            result
                .add_error(ValidationError::warning(Some("automation".to_string()), format!("Automation action sets {problem} {} '{value}'.", field.label())));
        }
        // An abstract profile runs no job (DEV-1369); templates and
        // directives are left to the run.
        if let Some(name) = plan.assignee.as_deref().map(str::trim).and_then(|value| value.strip_prefix('@'))
            && config.agent().agent_profiles_written.get(name).is_some_and(|profile| profile.is_abstract)
        {
            result.add_error(ValidationError::warning(
                Some("automation".to_string()),
                format!("Automation action assigns unknown agent profile '@{name}': it is abstract, assign a profile that extends it."),
            ));
        }
    }

    if let Some(run) = action.run.as_ref() {
        let trimmed = match run {
            AutomationRunAction::Shell(value) => value.trim(),
            AutomationRunAction::Command(command) => command.command.trim(),
        };
        if trimmed.is_empty() {
            result.add_error(ValidationError::warning(Some("automation".to_string()), "Automation run command cannot be empty.".to_string()));
        }
    }

    if let Some(comment) = action.comment.as_ref() {
        for message in comment_problems(comment, config) {
            result.add_error(ValidationError::error(Some("automation".to_string()), format!("Rule '{rule}' ({event}): {message}")));
        }
    }

    if action.note.as_deref().is_some_and(|note| note.trim().is_empty()) {
        result.add_error(ValidationError::warning(Some("automation".to_string()), format!("Rule '{rule}' ({event}): the note is empty.")));
    }

    if let Some(tell) = action.tell_agent.as_ref() {
        if tell.message.trim().is_empty() {
            result.add_error(ValidationError::error(Some("automation".to_string()), "tell_agent needs a message.".to_string()));
        }
        if let Some(agent) = tell.agent.as_deref().map(|agent| agent.trim().trim_start_matches('@'))
            && !config.is_agent(agent)
        {
            result.add_error(ValidationError::warning(Some("automation".to_string()), format!("tell_agent names unknown agent profile '{agent}'.")));
        }
    }
}

/// What is wrong with a comment action's map form (DEV-852): no text,
/// or a question `lotar comment --question` would refuse.
fn comment_problems(comment: &AutomationComment, config: &ResolvedConfig) -> Vec<String> {
    let AutomationComment::Map(map) = comment else {
        return Vec::new();
    };
    let mut problems: Vec<String> = Vec::new();
    if map.text.trim().is_empty() {
        problems.push(if map.question.is_some() { "the comment's question needs its text" } else { "the comment needs its text" }.to_string());
    }
    if let Some(question) = map.question.clone()
        && let Err(err) = crate::services::task_questions::validate_question(question, config)
    {
        let message = match err {
            crate::errors::LoTaRError::ValidationError(message) => message,
            other => other.to_string(),
        };
        problems.push(format!("comment question: {message}"));
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::GlobalConfig;

    fn validate(yaml: &str) -> ValidationResult {
        let file: AutomationFile = serde_yaml_ng::from_str(yaml).unwrap();
        validate_rules(&file, &ResolvedConfig::from_global(GlobalConfig::default()))
    }

    #[test]
    fn reports_invalid_match_patterns() {
        let result = validate(
            "automation:\n  rules:\n    - when:\n        title:\n          matches: '(unclosed'\n      on:\n        updated:\n          add: { tags: [x] }\n",
        );
        assert!(result.errors.iter().any(|error| error.to_string().contains("invalid pattern '(unclosed'")), "{:?}", result.errors);
        let ok = validate(
            "automation:\n  rules:\n    - when:\n        title:\n          matches: '^\\p{L}+ \\w+$'\n      on:\n        updated:\n          add: { tags: [x] }\n",
        );
        assert!(ok.errors.is_empty(), "{:?}", ok.errors);
    }

    #[test]
    fn checks_current_conditions() {
        let result = validate(
            "automation:\n  rules:\n    - when:\n        current: { title: { matches: '(unclosed' } }\n      on:\n        updated:\n          comment: x\n",
        );
        assert!(result.errors.iter().any(|error| error.to_string().contains("invalid pattern '(unclosed'")), "{:?}", result.errors);
        let result = validate(
            "automation:\n  rules:\n    - when:\n        current: { changes: { status: { to: Done } } }\n      on:\n        updated:\n          comment: x\n",
        );
        assert!(result.warnings.iter().any(|error| error.to_string().contains("changes inside current")), "{:?}", result.warnings);
    }

    /// DEV-1914: `job.status` names a status of the project, as `status` does.
    #[test]
    fn checks_job_status_conditions() {
        let rule = |status: &str| {
            format!(
                "automation:\n  rules:\n    - when:\n        not: {{ job: {{ status: {status} }} }}\n      on:\n        job_completed:\n          comment: x\n"
            )
        };
        let result = validate(&rule("Nowhere"));
        assert!(result.warnings.iter().any(|error| error.to_string().contains("unknown status 'Nowhere'")), "{:?}", result.warnings);
        let result = validate(&rule("Done"));
        assert!(result.warnings.is_empty() && result.errors.is_empty(), "{:?} {:?}", result.warnings, result.errors);
    }

    #[test]
    fn checks_tell_agent() {
        let result = validate("automation:\n  rules:\n    - on:\n        commented:\n          tell_agent: { message: ' ', agent: nobody }\n");
        assert!(result.errors.iter().any(|error| error.to_string().contains("tell_agent needs a message")), "{:?}", result.errors);
        assert!(result.warnings.iter().any(|error| error.to_string().contains("unknown agent profile 'nobody'")), "{:?}", result.warnings);
    }

    /// DEV-1369: a rule naming an abstract profile gets the unknown-profile warning.
    #[test]
    fn warns_for_an_abstract_target() {
        let config = ResolvedConfig::from_global(
            crate::config::normalization::parse_global_from_yaml_str("agents:\n  base:\n    abstract: true\n    runner: claude\n  fix:\n    extends: base\n")
                .unwrap(),
        );
        let warnings = |action: &str| {
            let yaml = format!("automation:\n  rules:\n    - on:\n        updated:\n          {action}\n");
            let file: AutomationFile = serde_yaml_ng::from_str(&yaml).unwrap();
            validate_rules(&file, &config).warnings.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")
        };
        assert!(warnings("set: { assignee: '@base' }").contains("unknown agent profile '@base'"));
        assert!(warnings("tell_agent: { message: hi, agent: base }").contains("unknown agent profile 'base'"));
        assert!(!warnings("set: { assignee: '@fix' }").contains("unknown agent profile"));
        assert!(!warnings("set: { assignee: '${{task.reporter}}' }").contains("unknown agent profile"));
    }

    /// DEV-852: a comment's question is checked as `lotar comment
    /// --question` checks it, and the message names the rule.
    #[test]
    fn checks_comment_questions() {
        let errors = |comment: &str| {
            let yaml = format!("automation:\n  rules:\n    - name: Ask\n      on:\n        updated:\n          comment: {comment}\n");
            validate(&yaml).errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")
        };
        let ok = errors("{ text: Pick, question: { options: [{ key: a, label: 'A ${{ticket.id}}', set: { status: Done } }], recommended: A } }");
        assert!(ok.is_empty(), "{ok}");
        assert!(errors("plain text").is_empty());
        for (comment, expected) in [
            ("{ text: Pick, question: { options: [] } }", "Rule 'Ask' (updated): comment question: a question needs at least one option"),
            ("{ text: Pick, question: { options: [{ key: a, label: A }, { key: A, label: B }] } }", "option key 'A' is used twice"),
            ("{ text: Pick, question: { options: [{ key: 'a b', label: A }] } }", "option key 'a b' must be"),
            ("{ text: Pick, question: { options: [{ key: a, label: ' ' }] } }", "option 'a' needs a label"),
            ("{ text: Pick, question: { options: [{ key: a, label: A }], recommended: b } }", "recommended 'b' is not one of the options"),
            ("{ text: Pick, question: { options: [{ key: a, label: A, set: { title: x } }] } }", "set: cannot change 'title'"),
            ("{ text: Pick, question: { options: [{ key: a, label: A }], multi: true } }", "unknown question field 'multi'"),
            ("{ text: ' ', question: { options: [{ key: a, label: A }] } }", "the comment's question needs its text"),
        ] {
            let found = errors(comment);
            assert!(found.contains(expected), "{comment}: {found}");
        }
    }

    #[test]
    fn checks_version_ranges() {
        let result = validate(
            "automation:\n  rules:\n    - when:\n        custom_fields: { affects: { version: '>=soon' } }\n      on:\n        updated:\n          comment: x\n",
        );
        assert!(result.errors.iter().any(|error| error.to_string().contains("unreadable version range")), "{:?}", result.errors);
        let ok =
            validate("automation:\n  rules:\n    - when:\n        affects: { version: '>=0.13 <0.14' }\n      on:\n        updated:\n          comment: x\n");
        assert!(ok.errors.is_empty(), "{:?}", ok.errors);
    }

    /// DEV-221: Unicode classes user patterns (search, scan, validation,
    /// automation) keep after trimming the regex crate's tables.
    #[test]
    fn unicode_support_in_user_patterns() {
        let matches = |pattern: &str, text: &str| regex::Regex::new(pattern).unwrap().is_match(text);
        // Every script works with \w, \b, case folding and general categories.
        assert!(matches(r"^\w+$", "Größe"));
        assert!(matches(r"^\w+$", "задача"));
        assert!(matches(r"^\w+$", "任务"));
        assert!(matches(r"(?i)^ΑΒΓ$", "αβγ"));
        assert!(matches(r"\bfix\b", "fix ошибку"));
        assert!(matches(r"^\p{L}+$", "日本語"));
        assert!(matches(r"^\p{Lu}", "Éclair"));
        assert!(matches(r"\d", "٣"));
        // Named script and boolean properties (\p{Greek}, \p{Emoji}) are left
        // out of normal builds; test builds can't show it, because dev-only
        // dependencies turn the regex crate's full Unicode tables back on.
    }
}
