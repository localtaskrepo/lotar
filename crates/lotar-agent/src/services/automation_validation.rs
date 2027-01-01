use crate::automation::types::{
    AutomationAction, AutomationComment, AutomationConditionGroup, AutomationFieldCondition, AutomationFile, AutomationNotify, AutomationRunAction,
};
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

/// What the values in a rule are checked against.
struct KnownValues<'a> {
    config: &'a ResolvedConfig,
    /// Whether a project the rules run for lists a status, priority or type `config` doesn't.
    listed_by_project: &'a dyn Fn(CheckedField, &str) -> bool,
}

impl KnownValues<'_> {
    fn has(&self, field: CheckedField, value: &str) -> bool {
        is_configured(self.config, field, value) || (self.listed_by_project)(field, value)
    }
}

/// Whether `config` lists `value` as a status, priority or type.
pub(crate) fn is_configured(config: &ResolvedConfig, field: CheckedField, value: &str) -> bool {
    match field {
        CheckedField::Status => TaskStatus::parse_with_config(value, config).is_ok(),
        CheckedField::Priority => Priority::parse_with_config(value, config).is_ok(),
        CheckedField::Type => TaskType::parse_with_config(value, config).is_ok(),
        _ => false,
    }
}

/// The problems in rule conditions, each with the rules that have it (DEV-2533).
#[derive(Default)]
struct ConditionProblems(Vec<(ValidationError, Vec<String>)>);

impl ConditionProblems {
    fn add(&mut self, rule: &str, found: ValidationResult) {
        let mut own = ValidationResult::new();
        own.merge(found);
        for problem in own.errors.into_iter().chain(own.warnings) {
            match self.0.iter_mut().find(|(known, _)| *known == problem) {
                Some((_, rules)) => rules.push(format!("'{rule}'")),
                None => self.0.push((problem, vec![format!("'{rule}'")])),
            }
        }
    }

    fn report(self, result: &mut ValidationResult) {
        const NAMED: usize = 3;
        for (mut problem, rules) in self.0 {
            let names = match rules.as_slice() {
                [rule] => format!("Rule {rule}"),
                rules if rules.len() <= NAMED => format!("Rules {}", rules.join(", ")),
                rules => format!("Rules {} and {} more", rules[..NAMED].join(", "), rules.len() - NAMED),
            };
            problem.message = format!("{names}: {}", problem.message);
            result.add_error(problem);
        }
    }
}

/// Check the rules of a scope against its `config`. `listed_by_project` says
/// whether a project the rules also run for lists a value `config` doesn't.
pub(crate) fn validate_rules(file: &AutomationFile, config: &ResolvedConfig, listed_by_project: &dyn Fn(CheckedField, &str) -> bool) -> ValidationResult {
    let mut result = ValidationResult::new();
    let known = KnownValues { config, listed_by_project };
    let mut conditions = ConditionProblems::default();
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
            let mut found = ValidationResult::new();
            validate_condition_group(group, &known, &mut found);
            conditions.add(&name, found);
        }
        for (event, action) in rule.on.by_event() {
            validate_action(action, (&name, event), &known, &mut result);
        }
        // Before an update is saved (DEV-955): `refuse` there and only there.
        let updating = rule.on.updating.as_ref();
        if updating.is_none() && has_actor_condition(rule) {
            result.add_error(ValidationError::warning(
                Some("automation".to_string()),
                format!("Rule '{name}': an actor or actor_verified condition never matches without an updating hook. For a custom field named actor, write field:actor."),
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
    conditions.report(&mut result);
    result
}

fn validate_condition_group(group: &AutomationConditionGroup, known: &KnownValues, result: &mut ValidationResult) {
    if let Some(all) = group.all.as_ref() {
        for entry in all {
            validate_condition_group(entry, known, result);
        }
    }
    if let Some(any) = group.any.as_ref() {
        for entry in any {
            validate_condition_group(entry, known, result);
        }
    }
    if let Some(not) = group.not.as_ref() {
        validate_condition_group(not, known, result);
    }
    if let Some(now) = group.current.as_ref() {
        if now.changes.is_some() {
            result.add_error(ValidationError::warning(
                Some("automation".to_string()),
                "Automation condition puts changes inside current; it never matches, since current looks at the task as it is now.".to_string(),
            ));
        }
        validate_condition_group(now, known, result);
    }
    if let Some(changes) = group.changes.as_ref() {
        for (field, change) in changes {
            if let Some(from) = change.from.as_ref() {
                validate_condition_value(field, from, known, result);
            }
            if let Some(to) = change.to.as_ref() {
                validate_condition_value(field, to, known, result);
            }
        }
    }
    if let Some(error) = group.job.as_ref().and_then(|job| job.error.as_ref()) {
        validate_condition_value("job.error", error, known, result);
    }
    if let Some(status) = group.job.as_ref().and_then(|job| job.status.as_ref()) {
        validate_condition_value("status", status, known, result);
    }
    if let Some(actor) = group.actor.as_ref() {
        validate_condition_value("actor", actor, known, result);
    }
    for (field, condition) in group.fields.iter() {
        validate_condition_value(field, condition, known, result);
    }
    for (field, condition) in group.custom_fields.iter() {
        validate_condition_value(&format!("custom_fields.{}", field), condition, known, result);
    }
}

fn validate_condition_value(field: &str, condition: &AutomationFieldCondition, known: &KnownValues, result: &mut ValidationResult) {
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
                validate_condition_value(field, &AutomationFieldCondition::Scalar(value.clone()), known, result);
            }
        }
        return;
    };
    let listed = match field.to_lowercase().as_str() {
        "status" => Some(CheckedField::Status),
        "priority" => Some(CheckedField::Priority),
        "type" | "task_type" => Some(CheckedField::Type),
        "assignee" if target.eq_ignore_ascii_case("@agent") && known.config.agent().agent_profiles.is_empty() => {
            result.add_error(ValidationError::warning(
                Some("automation".to_string()),
                "Automation uses @agent but no agent profiles are configured.".to_string(),
            ));
            None
        }
        _ => None,
    };
    if let Some(listed) = listed
        && !known.has(listed, target)
    {
        let message = format!("Automation condition references unknown {} '{target}'.", listed.label());
        result.add_error(ValidationError::warning(Some("automation".to_string()), message));
    }
}

fn validate_action(action: &AutomationAction, (rule, event): (&str, &str), known: &KnownValues, result: &mut ValidationResult) {
    let config = known.config;
    if let Some(set) = action.set.as_ref() {
        let plan = SetPlan::parse(set, config, str::to_string);
        for (field, value) in plan.rejected {
            if field.is_left_to_run(&value) || (known.listed_by_project)(field, &value) {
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
            let message = format!("Rule '{rule}' ({event}): Automation action sets {problem} {} '{value}'.", field.label());
            result.add_error(ValidationError::warning(Some("automation".to_string()), message));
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

    if let Some((title, body)) = action.notify.as_ref().map(AutomationNotify::parts)
        && title.trim().is_empty()
        && body.trim().is_empty()
    {
        result.add_error(ValidationError::error(Some("automation".to_string()), format!("Rule '{rule}' ({event}): notify needs a text, a title or a body.")));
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
        validate_rules(&file, &ResolvedConfig::from_global(GlobalConfig::default()), &|_, _| false)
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
            validate_rules(&file, &config, &|_, _| false).warnings.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")
        };
        assert!(warnings("set: { assignee: '@base' }").contains("unknown agent profile '@base'"));
        assert!(warnings("tell_agent: { message: hi, agent: base }").contains("unknown agent profile 'base'"));
        assert!(!warnings("set: { assignee: '@fix' }").contains("unknown agent profile"));
        assert!(!warnings("set: { assignee: '${{task.reporter}}' }").contains("unknown agent profile"));
    }

    #[test]
    fn checks_notify() {
        let problems = |notify: &str| {
            let result = validate(&format!("automation:\n  rules:\n    - name: Tell\n      on:\n        updated:\n          notify: {notify}\n"));
            let texts = |errors: &[ValidationError]| errors.iter().map(ToString::to_string).collect::<String>();
            (texts(&result.errors), texts(&result.warnings))
        };
        for good in ["'${{ticket.title}}'", "{ title: Done }", "{ body: Done }", "{ title: '${{ticket.id}}', body: Done }"] {
            assert_eq!(problems(good), (String::new(), String::new()), "{good}");
        }
        for empty in ["' '", "{}", "{ title: '', body: ' ' }"] {
            assert!(problems(empty).0.contains("Rule 'Tell' (updated): notify needs a text, a title or a body"), "{empty}");
        }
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
