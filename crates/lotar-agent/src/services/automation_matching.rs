use crate::api_types::TaskDTO;
use crate::automation::types::{
    AutomationCommentCondition, AutomationConditionGroup, AutomationFieldCondition, AutomationFieldConditionMap, AutomationJobCondition, AutomationRule,
};
use crate::config::AgentConfigExt;
use crate::config::types::ResolvedConfig;
use crate::storage::TaskId;
use crate::storage::moves::MoveResolver;
use crate::types::eq_letters;
use crate::utils::custom_fields::find_value;
use crate::utils::effort::same_effort;
use crate::utils::tags::normalize_tags;
use crate::utils::time;
use jiff::Timestamp;
use jiff::civil::Date;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

// ── Types ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
pub(crate) enum MatchMode {
    OnChange,
    Current,
}

#[derive(Debug, Clone)]
pub(crate) struct ChangeSet {
    fields: HashMap<String, FieldChange>,
    custom_fields: BTreeMap<String, FieldChange>,
    /// The comment of a `commented` event (DEV-383).
    comment: Option<CommentFacts>,
    /// The agent job of a job event (DEV-617).
    job: Option<JobFacts>,
    /// The update a refusal rule checks (DEV-2298).
    update: Option<UpdateFacts>,
}

#[derive(Debug, Clone)]
struct UpdateFacts {
    /// Who makes the change; `None` when that isn't known.
    actor: Option<String>,
    verified: bool,
}

#[derive(Debug, Clone)]
struct JobFacts {
    /// Why the job failed; `None` when it didn't.
    error: Option<String>,
    /// The queue pause it opened; `None` when it opened none.
    pause: Option<String>,
    /// The status recorded while it ran; `None` without one.
    status: Option<String>,
}

#[derive(Debug, Clone)]
struct CommentFacts {
    author: Option<String>,
    verified: bool,
    /// The chosen option keys of an answer comment (DEV-488); `None` when
    /// the comment answers nothing.
    choice: Option<Vec<String>>,
    /// A review comment's verdict (DEV-489).
    verdict: Option<String>,
}

#[derive(Debug, Clone)]
struct FieldChange {
    before: Option<AutomationValue>,
    after: Option<AutomationValue>,
}

#[derive(Debug, Clone, PartialEq)]
enum AutomationValue {
    String(String),
    /// An effort as it is stored: whole values compare by what they mean (DEV-2148).
    Effort(String),
    List(Vec<String>),
}

// ── ChangeSet ───────────────────────────────────────────────────────────────

impl ChangeSet {
    pub(crate) fn new(previous: Option<&TaskDTO>, current: &TaskDTO) -> Self {
        let mut fields = HashMap::new();
        let mut custom_fields = BTreeMap::new();

        let prev = previous;
        capture_change("status", prev.map(|t| t.status.to_string()), Some(current.status.to_string()), &mut fields);
        capture_change("assignee", prev.and_then(|t| t.assignee.clone()), current.assignee.clone(), &mut fields);
        capture_change("reporter", prev.and_then(|t| t.reporter.clone()), current.reporter.clone(), &mut fields);
        capture_change("priority", prev.map(|t| t.priority.to_string()), Some(current.priority.to_string()), &mut fields);
        capture_change("type", prev.map(|t| t.task_type.to_string()), Some(current.task_type.to_string()), &mut fields);
        capture_change("title", prev.map(|t| t.title.clone()), Some(current.title.clone()), &mut fields);
        capture_change("description", prev.and_then(|t| t.description.clone()), current.description.clone(), &mut fields);
        capture_change("due_date", prev.and_then(|t| t.due_date.clone()), current.due_date.clone(), &mut fields);
        capture_change("effort", prev.and_then(|t| t.effort.clone()), current.effort.clone(), &mut fields);

        let prev_tags = prev.map(|t| normalize_tags(t.tags.clone())).unwrap_or_default();
        let next_tags = normalize_tags(current.tags.clone());
        if prev.is_none() || prev_tags != next_tags {
            fields.insert(
                "tags".to_string(),
                FieldChange {
                    before: if prev.is_none() { None } else { Some(AutomationValue::List(prev_tags)) },
                    after: Some(AutomationValue::List(next_tags)),
                },
            );
        }

        let prev_custom = prev.map(|t| t.custom_fields.clone()).unwrap_or_default();
        let next_custom = current.custom_fields.clone();
        // A field whose spelling changed is still the same field.
        let mut keys: HashSet<String> = prev_custom.keys().filter(|key| find_value(&next_custom, key).is_none()).cloned().collect();
        keys.extend(next_custom.keys().cloned());
        for key in keys {
            let before = find_value(&prev_custom, &key).map(custom_value_to_value);
            let after = next_custom.get(&key).map(custom_value_to_value);
            if prev.is_none() || before != after {
                custom_fields.insert(key, FieldChange { before, after });
            }
        }

        Self { fields, custom_fields, comment: None, job: None, update: None }
    }

    pub(crate) fn empty(current: &TaskDTO) -> Self {
        Self::new(Some(current), current)
    }

    /// No field changes: `comment` was added to `current`, by its author when `verified`.
    pub(crate) fn commented(current: &TaskDTO, comment: Option<&crate::types::TaskComment>, verified: bool) -> Self {
        let facts = CommentFacts {
            author: comment.and_then(|comment| comment.author.clone()),
            verified,
            choice: comment.and_then(|comment| comment.answer.as_ref()).map(|answer| answer.choice.clone()),
            verdict: comment.and_then(|comment| comment.review.as_ref()).map(|review| review.verdict.clone()),
        };
        Self { comment: Some(facts), ..Self::empty(current) }
    }

    /// No field changes: an agent job of `current` started or ended; a
    /// failed one says why, a paused one which queue pause it opened, an
    /// ended one the status in its recorded `outcome`.
    pub(crate) fn job_event(
        current: &TaskDTO,
        job: Option<&crate::services::automation_service::AutomationJobContext>,
        outcome: Option<&crate::api_types::JobOutcome>,
    ) -> Self {
        let facts = JobFacts {
            error: job.and_then(|job| job.error.clone()),
            pause: job.and_then(|job| job.pause.clone()),
            status: outcome.and_then(|outcome| outcome.status.clone()),
        };
        Self { job: Some(facts), ..Self::empty(current) }
    }

    /// The changes of an update a refusal rule checks, made by `actor`.
    pub(crate) fn updating(previous: Option<&TaskDTO>, next: &TaskDTO, actor: Option<&str>, verified: bool) -> Self {
        Self { update: Some(UpdateFacts { actor: actor.map(str::to_string), verified }), ..Self::new(previous, next) }
    }

    fn changed_field(&self, field: &str) -> Option<&FieldChange> {
        self.fields.get(&change_key(field))
    }

    fn changed_custom_field(&self, field: &str) -> Option<&FieldChange> {
        find_value(&self.custom_fields, field)
    }
}

/// The name a [`ChangeSet`] records `field` under: conditions may use the
/// aliases `labels` and `task_type` (DEV-365).
fn change_key(field: &str) -> String {
    match field.to_lowercase().as_str() {
        "labels" => "tags".to_string(),
        "task_type" => "type".to_string(),
        other => other.to_string(),
    }
}

/// Whether a condition names the ticket's effort.
pub(crate) fn is_effort_field(field: &str) -> bool {
    change_key(field) == "effort"
}

/// Whether `changes:` can match the built-in field `field` (DEV-1895).
pub(crate) fn is_change_field(field: &str) -> bool {
    CHANGE_FIELDS.contains(&change_key(field).as_str())
}

/// The custom field `key` names where built-in fields can stand too:
/// `field:<name>`, a declared one, or any name where the project allows any.
fn custom_field_name(key: &str, config: &ResolvedConfig) -> Option<String> {
    if crate::utils::fields::is_reserved_field(key).is_some() { None } else { crate::utils::custom_fields::resolve_filter_name(key, config) }
}

/// `<name>` when `key` is written `field:<name>`, which names a custom field.
pub(crate) fn prefixed_custom_field(key: &str) -> Option<&str> {
    key.split_once(':').filter(|(prefix, _)| prefix.trim().eq_ignore_ascii_case("field")).map(|(_, name)| name.trim())
}

fn capture_change(field: &str, before: Option<String>, after: Option<String>, out: &mut HashMap<String, FieldChange>) {
    if before.is_none() && after.is_none() {
        return;
    }
    if before.as_ref().map(|v| v.trim()) == after.as_ref().map(|v| v.trim()) {
        return;
    }
    let value = if field == "effort" { AutomationValue::Effort } else { AutomationValue::String };
    out.insert(field.to_lowercase(), FieldChange { before: before.map(value), after: after.map(value) });
}

// ── Change requirements (DEV-362) ───────────────────────────────────────────

/// The fields a [`ChangeSet`] records.
pub(crate) const CHANGE_FIELDS: [&str; 10] = ["status", "assignee", "reporter", "priority", "type", "title", "description", "due_date", "effort", "tags"];

impl ChangeSet {
    /// The changes of an update that changed only `fields` and left the task
    /// as `current`. The values before the update are unknown.
    fn only(current: &TaskDTO, fields: &[String]) -> Self {
        let mut all = Self::new(None, current);
        let mut out = Self { fields: HashMap::new(), custom_fields: BTreeMap::new(), comment: None, job: None, update: None };
        for field in fields {
            let key = change_key(field);
            if let Some(change) = all.fields.remove(&key) {
                out.fields.insert(key, change);
            } else if CHANGE_FIELDS.contains(&key.as_str()) {
                out.fields.insert(key, FieldChange { before: None, after: None });
            }
            let name = prefixed_custom_field(field).unwrap_or(field);
            let change = find_value(&all.custom_fields, name).cloned().unwrap_or(FieldChange { before: None, after: None });
            out.custom_fields.insert(name.to_string(), change);
        }
        out
    }
}

/// What an update has to change for a rule to fire on a task as it is now.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum UpdateMatch {
    /// Any update with the event's own changes fires it.
    Always,
    /// An update that also changes one of these fields fires it.
    OneOf(Vec<String>),
    /// Only an update that changes all of these fields together fires it.
    Together(Vec<String>),
    Never,
}

/// How `rule` matches real updates of `current` that change at least `base`
/// (`assignee` for the assigned event), as [`MatchMode::OnChange`] judges them.
pub(crate) fn update_match(rule: &AutomationRule, current: &TaskDTO, base: &[&str], config: &ResolvedConfig, state: &MatchState) -> UpdateMatch {
    let fires = |extra: &[String]| {
        let mut fields: Vec<String> = base.iter().map(|field| field.to_string()).collect();
        fields.extend_from_slice(extra);
        matches_rule(rule, current, &ChangeSet::only(current, &fields), MatchMode::OnChange, config, state)
    };
    if fires(&[]) {
        return UpdateMatch::Always;
    }
    let mut referenced = BTreeSet::new();
    if let Some(group) = rule.when.as_ref() {
        collect_change_fields(group, &mut referenced);
    }
    let fields: Vec<String> = referenced.into_iter().filter(|field| !base.contains(&field.as_str())).collect();
    let single: Vec<String> = fields.iter().filter(|field| fires(std::slice::from_ref(*field))).cloned().collect();
    if !single.is_empty() {
        return UpdateMatch::OneOf(single);
    }
    if fields.len() < 2 || !fires(&fields) {
        return UpdateMatch::Never;
    }
    // Drop the fields the rule fires without, so only the needed ones are named.
    let mut needed = fields.clone();
    for field in &fields {
        let without: Vec<String> = needed.iter().filter(|other| *other != field).cloned().collect();
        if fires(&without) {
            needed = without;
        }
    }
    UpdateMatch::Together(needed)
}

/// The fields `rule` checks on the task as it is now with `current` (DEV-298).
pub(crate) fn current_fields(rule: &AutomationRule) -> Vec<String> {
    fn collect(group: &AutomationConditionGroup, inside: bool, out: &mut BTreeSet<String>) {
        for entry in group.all.iter().flatten().chain(group.any.iter().flatten()).chain(group.not.as_deref()) {
            collect(entry, inside, out);
        }
        if let Some(now) = group.current.as_deref() {
            collect(now, true, out);
        }
        if inside {
            out.extend(group.fields.keys().map(|field| change_key(field)));
            out.extend(group.custom_fields.keys().cloned());
        }
    }
    let mut out = BTreeSet::new();
    if let Some(group) = rule.when.as_ref() {
        collect(group, false, &mut out);
    }
    out.into_iter().collect()
}

/// Whether `rule` has a `work` condition, which asks git (DEV-955).
pub(crate) fn has_work_condition(rule: &AutomationRule) -> bool {
    fn walk(group: &AutomationConditionGroup) -> bool {
        group.work.is_some()
            || group.all.iter().flatten().chain(group.any.iter().flatten()).chain(group.not.as_deref()).chain(group.current.as_deref()).any(walk)
    }
    rule.when.as_ref().is_some_and(walk)
}

/// Whether `rule` has a condition on the comment of a `commented` event.
pub(crate) fn has_comment_condition(rule: &AutomationRule) -> bool {
    fn walk(group: &AutomationConditionGroup) -> bool {
        group.comment.is_some()
            || group.all.iter().flatten().chain(group.any.iter().flatten()).chain(group.not.as_deref()).chain(group.current.as_deref()).any(walk)
    }
    rule.when.as_ref().is_some_and(walk)
}

/// Whether `rule` has a condition on who makes the change (DEV-2298).
pub(crate) fn has_actor_condition(rule: &AutomationRule) -> bool {
    fn walk(group: &AutomationConditionGroup) -> bool {
        group.actor.is_some()
            || group.actor_verified.is_some()
            || group.all.iter().flatten().chain(group.any.iter().flatten()).chain(group.not.as_deref()).chain(group.current.as_deref()).any(walk)
    }
    rule.when.as_ref().is_some_and(walk)
}

/// Fields under `current` are left out: they need not change.
fn collect_change_fields(group: &AutomationConditionGroup, out: &mut BTreeSet<String>) {
    for entry in group.all.iter().flatten().chain(group.any.iter().flatten()) {
        collect_change_fields(entry, out);
    }
    if let Some(not) = group.not.as_ref() {
        collect_change_fields(not, out);
    }
    if let Some(changes) = group.changes.as_ref() {
        out.extend(changes.keys().map(|field| change_key(field)));
    }
    out.extend(group.fields.keys().map(|field| change_key(field)).filter(|field| CHANGE_FIELDS.contains(&field.as_str())));
    // Custom fields named at the top level (DEV-373).
    out.extend(group.fields.keys().filter(|field| is_top_level_custom(field)).cloned());
    out.extend(group.custom_fields.keys().cloned());
}

/// Whether a top-level condition key can only be a custom field.
fn is_top_level_custom(field: &str) -> bool {
    crate::utils::fields::is_reserved_field(field).is_none()
        && !matches!(field.to_lowercase().as_str(), "labels" | "task_type" | "sprint" | "sprints" | "release" | "releases" | "status_changed")
        && !RELATIONSHIP_FIELDS.contains(&field.to_lowercase().as_str())
}

// ── Rule matching ───────────────────────────────────────────────────────────

/// What conditions look at besides the task: the active sprints and the
/// releases (DEV-393).
#[derive(Debug, Clone)]
pub(crate) struct MatchState {
    pub active_sprints: Vec<u32>,
    pub releases: Vec<crate::services::release_service::ReleaseRecord>,
    /// How `work` conditions learn whether the ticket's work landed.
    pub work_landed: WorkLanded,
    /// Finds the ticket an ID in a relationship means today (DEV-2027).
    pub moves: MoveResolver<'static>,
}

/// Where a `work: { landed }` condition gets its answer (DEV-955).
#[derive(Debug, Clone)]
pub(crate) enum WorkLanded {
    /// Ask git in this tasks directory's repository.
    Ask(std::path::PathBuf),
    /// Found out before the task locks were taken, as git must not run
    /// under them (DEV-815).
    Known(Option<bool>),
}

pub(crate) fn matches_rule(
    rule: &AutomationRule,
    current: &TaskDTO,
    changes: &ChangeSet,
    mode: MatchMode,
    config: &ResolvedConfig,
    state: &MatchState,
) -> bool {
    if !rule.is_enabled() {
        return false;
    }
    let Some(group) = rule.when.as_ref() else {
        return true;
    };
    matches_group(group, current, changes, mode, config, state)
}

fn matches_group(
    group: &AutomationConditionGroup,
    current: &TaskDTO,
    changes: &ChangeSet,
    mode: MatchMode,
    config: &ResolvedConfig,
    state: &MatchState,
) -> bool {
    if let Some(all) = group.all.as_ref()
        && !all.iter().all(|entry| matches_group(entry, current, changes, mode, config, state))
    {
        return false;
    }
    if let Some(any) = group.any.as_ref()
        && !any.iter().any(|entry| matches_group(entry, current, changes, mode, config, state))
    {
        return false;
    }
    if let Some(not) = group.not.as_ref()
        && matches_group(not, current, changes, mode, config, state)
    {
        return false;
    }

    if let Some(now) = group.current.as_ref()
        && !matches_group(now, current, changes, MatchMode::Current, config, state)
    {
        return false;
    }

    if let Some(change_group) = group.changes.as_ref()
        && !matches_changes(change_group, changes, mode, config)
    {
        return false;
    }

    if let Some(comment) = group.comment.as_ref()
        && !matches_comment(comment, changes, config)
    {
        return false;
    }

    if let Some(job) = group.job.as_ref()
        && !matches_job(job, changes)
    {
        return false;
    }

    if let Some(verified) = group.actor_verified
        && changes.update.as_ref().is_none_or(|update| update.verified != verified)
    {
        return false;
    }
    if let Some(actor) = group.actor.as_ref()
        && !matches_actor(actor, changes, config)
    {
        return false;
    }

    // Counted on the task as it is now, like sprints (DEV-950).
    if let Some(open) = group.questions.as_ref().and_then(|questions| questions.open.as_ref())
        && !open.matches(crate::types::open_questions(&current.comments).len() as u64)
    {
        return false;
    }

    if !matches_field_map(&group.fields, current, changes, mode, config, state) {
        return false;
    }

    if !matches_custom_fields(&group.custom_fields, current, changes, mode) {
        return false;
    }

    // Last: it asks git (DEV-955).
    if let Some(landed) = group.work.as_ref().and_then(|work| work.landed)
        && match &state.work_landed {
            WorkLanded::Ask(tasks_dir) => crate::services::agent_job_service::ticket_work_landed(tasks_dir, config, &current.id, &current.comments),
            WorkLanded::Known(known) => *known,
        } != Some(landed)
    {
        return false;
    }

    true
}

fn matches_changes(
    group: &BTreeMap<String, crate::automation::types::AutomationChangeCondition>,
    changes: &ChangeSet,
    mode: MatchMode,
    config: &ResolvedConfig,
) -> bool {
    if matches!(mode, MatchMode::Current) {
        return false;
    }
    for (field, condition) in group {
        let custom = || custom_field_name(field, config).and_then(|name| changes.changed_custom_field(&name));
        let Some(change) = changes.changed_field(field).or_else(custom) else {
            return false;
        };
        if let Some(from) = condition.from.as_ref()
            && !matches_value_condition(from, change.before.as_ref())
        {
            return false;
        }
        if let Some(to) = condition.to.as_ref()
            && !matches_value_condition(to, change.after.as_ref())
        {
            return false;
        }
    }
    true
}

fn matches_comment(condition: &AutomationCommentCondition, changes: &ChangeSet, config: &ResolvedConfig) -> bool {
    let Some(comment) = changes.comment.as_ref() else {
        return false;
    };
    if let Some(answer_condition) = condition.answer.as_ref()
        && !matches_value_condition(answer_condition, comment.choice.clone().map(AutomationValue::List).as_ref())
    {
        return false;
    }
    if let Some(review_condition) = condition.review.as_ref()
        && !matches_value_condition(review_condition, comment.verdict.clone().map(AutomationValue::String).as_ref())
    {
        return false;
    }
    if condition.verified.is_some_and(|verified| verified != comment.verified) {
        return false;
    }
    let Some(author_condition) = condition.author.as_ref() else {
        return true;
    };
    let author = comment.author.as_deref();
    matches_assignee_placeholder_str(author_condition, author, config)
        || matches_value_condition(author_condition, author.map(|value| AutomationValue::String(value.to_string())).as_ref())
}

fn matches_actor(condition: &AutomationFieldCondition, changes: &ChangeSet, config: &ResolvedConfig) -> bool {
    let Some(update) = changes.update.as_ref() else {
        return false;
    };
    let actor = update.actor.as_deref();
    // An unknown actor is nobody, so `none: [<name>]` matches it.
    let value = actor.map_or_else(|| AutomationValue::List(Vec::new()), |actor| AutomationValue::String(actor.to_string()));
    matches_assignee_placeholder_str(condition, actor, config) || matches_value_condition(condition, Some(&value))
}

fn matches_job(condition: &AutomationJobCondition, changes: &ChangeSet) -> bool {
    let Some(job) = changes.job.as_ref() else {
        return false;
    };
    let matches = |condition: Option<&AutomationFieldCondition>, value: &Option<String>| {
        condition.is_none_or(|condition| matches_value_condition(condition, value.clone().map(AutomationValue::String).as_ref()))
    };
    matches(condition.error.as_ref(), &job.error) && matches(condition.pause.as_ref(), &job.pause) && matches(condition.status.as_ref(), &job.status)
}

fn matches_field_map(
    fields: &BTreeMap<String, AutomationFieldCondition>,
    current: &TaskDTO,
    changes: &ChangeSet,
    mode: MatchMode,
    config: &ResolvedConfig,
    state: &MatchState,
) -> bool {
    for (key, condition) in fields {
        let field_key = key.to_lowercase();
        if field_key == "assignee" {
            let map = condition.as_map();
            let assignee = if matches!(mode, MatchMode::OnChange) && map.exists.is_none() {
                let change = changes.changed_field("assignee");
                let Some(change) = change else {
                    return false;
                };
                change.after.as_ref().and_then(|value| match value {
                    AutomationValue::String(v) => Some(v.as_str()),
                    _ => None,
                })
            } else {
                current.assignee.as_deref()
            };
            if !matches_assignee_placeholder_str(condition, assignee, config) {
                let assignee_value = assignee.map(|v| AutomationValue::String(v.to_string()));
                if !matches_value_condition(condition, assignee_value.as_ref()) {
                    return false;
                }
            }
            continue;
        }

        // Moments in the task's past (DEV-241): only the time operators apply,
        // always to the task as it is now, so they also work for rules run on
        // a schedule (`on.manual`) where nothing changed.
        if let Some(moment) = past_moment(field_key.as_str(), current) {
            if !matches_past_moment(moment.as_deref(), &condition.as_map()) {
                return false;
            }
            continue;
        }

        let value = match field_key.as_str() {
            "status" => Some(AutomationValue::String(current.status.to_string())),
            "reporter" => current.reporter.clone().map(AutomationValue::String),
            "priority" => Some(AutomationValue::String(current.priority.to_string())),
            "type" | "task_type" => Some(AutomationValue::String(current.task_type.to_string())),
            "title" => Some(AutomationValue::String(current.title.clone())),
            "description" => current.description.clone().map(AutomationValue::String),
            "due_date" => current.due_date.clone().map(AutomationValue::String),
            "effort" => current.effort.clone().map(AutomationValue::Effort),
            "tags" | "labels" => Some(AutomationValue::List(normalize_tags(current.tags.clone()))),
            "sprint" | "sprints" => {
                // Sprint conditions evaluate current state (not changeset).
                if !matches_sprint_condition(condition, current, &state.active_sprints) {
                    return false;
                }
                continue;
            }
            "release" | "releases" => {
                // Release conditions evaluate current state, like sprints.
                if !matches_release_condition(condition, current, &state.releases) {
                    return false;
                }
                continue;
            }
            _ => {
                // A declared custom field may stand at the top level too
                // (DEV-373): `affects: { version: ">=0.13" }`.
                // Relationships are checked as they are now, like sprints
                // (DEV-494), unless a custom field of that name is declared.
                let declared = config.custom_fields.values.iter().any(|value| eq_letters(value, key));
                if !declared && let Some(links) = relationship_value(field_key.as_str(), current) {
                    if matches_links(condition, links, &state.moves) {
                        continue;
                    }
                    return false;
                }
                match custom_field_name(key, config) {
                    Some(name) if matches_custom_field(&name, condition, current, changes, mode) => continue,
                    _ => return false,
                }
            }
        };

        if matches!(mode, MatchMode::OnChange) {
            let change = changes.changed_field(&field_key);
            // Date conditions (before/within/older_than) evaluate the current value
            // against "now", so they don't require the field itself to have changed.
            let map = condition.as_map();
            let is_date_only = map.before.is_some() || map.within.is_some() || map.older_than.is_some();
            if change.is_none() && !is_date_only {
                return false;
            }
            let target = if is_date_only { value.as_ref() } else { change.and_then(|c| c.after.as_ref()) };
            if !matches_value_condition(condition, target) {
                return false;
            }
        } else if !matches_value_condition(condition, value.as_ref()) {
            return false;
        }
    }
    true
}

/// The relationship kinds a condition can name.
const RELATIONSHIP_FIELDS: [&str; 7] = ["depends_on", "blocks", "related", "children", "fixes", "parent", "duplicate_of"];

/// Every field a condition can name besides custom fields, aliases included
/// (DEV-1884): what [`matches_field_map`] knows.
pub(crate) fn condition_fields<'a>() -> impl Iterator<Item = &'a str> {
    let others = ["labels", "task_type", "sprint", "sprints", "release", "releases"];
    CHANGE_FIELDS.into_iter().chain(others).chain(PAST_MOMENTS).chain(RELATIONSHIP_FIELDS)
}

/// The links of a relationship kind (`depends_on`, `parent`, ...), `None`
/// for a name that is not one. A missing link is `Some(None)`.
fn relationship_value(field: &str, current: &TaskDTO) -> Option<Option<AutomationValue>> {
    let rels = &current.relationships;
    let list = |ids: &Vec<String>| Some((!ids.is_empty()).then(|| AutomationValue::List(ids.clone())));
    // A list too: its entries compare as whole IDs, a plain value as text (DEV-2037).
    let single = |id: &Option<String>| Some(id.clone().filter(|id| !id.trim().is_empty()).map(|id| AutomationValue::List(vec![id])));
    match field {
        "depends_on" => list(&rels.depends_on),
        "blocks" => list(&rels.blocks),
        "related" => list(&rels.related),
        "children" => list(&rels.children),
        "fixes" => list(&rels.fixes),
        "parent" => single(&rels.parent),
        "duplicate_of" => single(&rels.duplicate_of),
        _ => None,
    }
}

/// Compare links by the ticket they mean today: the condition and the link may
/// each name any ID a moved ticket had (DEV-2027). Text that is no whole ID,
/// such as a pattern, is compared with the ticket's current ID.
fn matches_links(condition: &AutomationFieldCondition, links: Option<AutomationValue>, moves: &MoveResolver) -> bool {
    let current = |id: String| if TaskId::parse(id.trim()).is_ok() { moves.current(&id) } else { id };
    let all_current = |ids: Vec<String>| ids.into_iter().map(current).collect::<Vec<_>>();
    let links = links.map(|links| match links {
        AutomationValue::List(ids) => AutomationValue::List(all_current(ids)),
        // `relationship_value` gives lists only.
        other => other,
    });
    let map = condition.as_map();
    let condition = AutomationFieldConditionMap {
        equals: map.equals.map(current),
        contains: map.contains.map(current),
        r#in: map.r#in.map(all_current),
        any: map.any.map(all_current),
        all: map.all.map(all_current),
        none: map.none.map(all_current),
        ..map
    };
    matches_value_condition(&AutomationFieldCondition::Map(Box::new(condition)), links.as_ref())
}

fn matches_custom_fields(fields: &BTreeMap<String, AutomationFieldCondition>, current: &TaskDTO, changes: &ChangeSet, mode: MatchMode) -> bool {
    fields.iter().all(|(key, condition)| matches_custom_field(key, condition, current, changes, mode))
}

fn matches_custom_field(key: &str, condition: &AutomationFieldCondition, current: &TaskDTO, changes: &ChangeSet, mode: MatchMode) -> bool {
    let current_value = find_value(&current.custom_fields, key).map(custom_value_to_value);
    let change_value = changes.changed_custom_field(key).and_then(|c| c.after.clone());

    let target = if matches!(mode, MatchMode::OnChange) {
        if change_value.is_none() {
            return false;
        }
        change_value.as_ref()
    } else {
        current_value.as_ref()
    };
    matches_value_condition(condition, target)
}

fn matches_sprint_condition(condition: &AutomationFieldCondition, current: &TaskDTO, active_sprint_ids: &[u32]) -> bool {
    let map = condition.as_map();

    // exists check
    if let Some(expected) = map.exists {
        let has_sprints = !current.sprints.is_empty();
        if has_sprints != expected {
            return false;
        }
    }

    // Scalar: sprint: "@active" or sprint: "3"
    if let AutomationFieldCondition::Scalar(raw) = condition {
        let trimmed = raw.trim().to_ascii_lowercase();
        if trimmed == "@active" {
            return current.sprints.iter().any(|id| active_sprint_ids.contains(id));
        }
        if let Ok(id) = trimmed.parse::<u32>() {
            return current.sprints.contains(&id);
        }
        return false;
    }

    // Map: equals: "@active" or in: ["@active", "3"]
    if let Some(eq) = map.equals.as_ref() {
        let trimmed = eq.trim().to_ascii_lowercase();
        if trimmed == "@active" {
            if !current.sprints.iter().any(|id| active_sprint_ids.contains(id)) {
                return false;
            }
        } else if let Ok(id) = trimmed.parse::<u32>() {
            if !current.sprints.contains(&id) {
                return false;
            }
        } else {
            return false;
        }
    }

    if let Some(options) = map.r#in.as_ref() {
        let matched = options.iter().any(|opt| {
            let trimmed = opt.trim().to_ascii_lowercase();
            if trimmed == "@active" {
                return current.sprints.iter().any(|id| active_sprint_ids.contains(id));
            }
            if let Ok(id) = trimmed.parse::<u32>() {
                return current.sprints.contains(&id);
            }
            false
        });
        if !matched {
            return false;
        }
    }

    true
}

/// `release: 0.15`, `release: { in: ["@next", "#3"] }`, `release: { exists:
/// false }`, `release: { version: ">=0.15" }`. A value is `@next` (the
/// first planned release in version order), `@planned`, `@released`, or a
/// `release:` search value (ID, label, version or range).
fn matches_release_condition(condition: &AutomationFieldCondition, current: &TaskDTO, releases: &[crate::services::release_service::ReleaseRecord]) -> bool {
    let selects = |raw: &str| -> bool {
        let value = raw.trim().to_ascii_lowercase();
        let mine = || releases.iter().filter(|record| current.releases.contains(&record.id));
        match value.as_str() {
            "@next" => releases.iter().find(|record| !record.release.is_released()).is_some_and(|next| current.releases.contains(&next.id)),
            "@planned" => mine().any(|record| !record.release.is_released()),
            "@released" => mine().any(|record| record.release.is_released()),
            _ => crate::services::release_service::ReleaseFilter::resolve(&[raw.to_string()], releases).is_ok_and(|filter| filter.matches(&current.releases)),
        }
    };
    if let AutomationFieldCondition::Scalar(raw) = condition {
        return selects(raw);
    }
    let map = condition.as_map();
    if let Some(expected) = map.exists
        && current.releases.is_empty() == expected
    {
        return false;
    }
    if let Some(eq) = map.equals.as_ref()
        && !selects(eq)
    {
        return false;
    }
    if let Some(options) = map.r#in.as_ref()
        && !options.iter().any(|option| selects(option))
    {
        return false;
    }
    if let Some(range) = map.version.as_ref()
        && !selects(range)
    {
        return false;
    }
    true
}

fn matches_assignee_placeholder_str(condition: &AutomationFieldCondition, assignee: Option<&str>, config: &ResolvedConfig) -> bool {
    let Some(assignee) = assignee else {
        return false;
    };
    let raw = match condition {
        AutomationFieldCondition::Scalar(value) => value.trim(),
        _ => return false,
    };
    match raw.to_ascii_lowercase().as_str() {
        "@agent" => config.agent().agent_profiles.keys().any(|name| eq_letters(assignee, &format!("@{}", name))),
        "@any" => !assignee.trim().is_empty(),
        "@user" => !config.agent().agent_profiles.keys().any(|name| eq_letters(assignee, &format!("@{}", name))),
        _ => eq_letters(assignee, raw),
    }
}

// ── Value matching ──────────────────────────────────────────────────────────

thread_local! {
    /// Compiled `matches` patterns: a manual run checks every ticket against
    /// the same few (DEV-1119).
    static PATTERNS: std::cell::RefCell<HashMap<String, Option<Regex>>> = std::cell::RefCell::new(HashMap::new());
}

/// `pattern` compiled once per thread; `None` when it is not a valid regex.
fn compiled(pattern: &str) -> Option<Regex> {
    PATTERNS.with(|patterns| patterns.borrow_mut().entry(pattern.to_string()).or_insert_with(|| Regex::new(pattern).ok()).clone())
}

fn matches_value_condition(condition: &AutomationFieldCondition, value: Option<&AutomationValue>) -> bool {
    let map = condition.as_map();
    let Some(value) = value else {
        return map.exists == Some(false);
    };

    if let Some(expected) = map.equals.as_ref()
        && !value_equals(value, expected)
    {
        return false;
    }
    if let Some(options) = map.r#in.as_ref()
        && !options.iter().any(|option| value_equals(value, option))
    {
        return false;
    }
    if let Some(sub) = map.contains.as_ref()
        && !value_contains(value, sub)
    {
        return false;
    }
    if let Some(list) = map.any.as_ref()
        && !list.iter().any(|entry| value_has(value, entry))
    {
        return false;
    }
    if let Some(list) = map.all.as_ref()
        && !list.iter().all(|entry| value_has(value, entry))
    {
        return false;
    }
    if let Some(list) = map.none.as_ref()
        && list.iter().any(|entry| value_has(value, entry))
    {
        return false;
    }
    if let Some(prefix) = map.starts_with.as_ref()
        && !value_starts_with(value, prefix)
    {
        return false;
    }
    if let Some(exists) = map.exists {
        let present = match value {
            AutomationValue::String(v) | AutomationValue::Effort(v) => !v.trim().is_empty(),
            AutomationValue::List(v) => !v.is_empty(),
        };
        if present != exists {
            return false;
        }
    }
    if let Some(pattern) = map.matches.as_ref() {
        if let Some(regex) = compiled(pattern) {
            if !value_matches_regex(value, &regex) {
                return false;
            }
        } else {
            return false;
        }
    }
    if (map.before.is_some() || map.within.is_some() || map.older_than.is_some()) && !matches_date_conditions(value, &map) {
        return false;
    }
    if let Some(range) = map.version.as_deref() {
        let Ok(range) = crate::utils::version::VersionReq::parse(range) else {
            return false;
        };
        let items: Vec<&String> = match value {
            AutomationValue::String(v) | AutomationValue::Effort(v) => vec![v],
            AutomationValue::List(values) => values.iter().collect(),
        };
        let matched = items.iter().filter_map(|raw| crate::utils::version::Version::parse(raw).ok()).any(|version| range.matches(&version));
        if !matched {
            return false;
        }
    }
    true
}

/// `text` in lower case, to look for a part of it. `Σ` becomes `ς` only at the
/// end of a word, so a part would end in another letter than the whole text.
fn lower_letters(text: &str) -> String {
    text.to_lowercase().replace('ς', "σ")
}

fn value_equals(value: &AutomationValue, expected: &str) -> bool {
    match value {
        AutomationValue::String(v) => eq_letters(v, expected.trim()),
        AutomationValue::Effort(v) => same_effort(v, expected),
        AutomationValue::List(values) => values.iter().any(|entry| eq_letters(entry, expected.trim())),
    }
}

/// An entry of `any`, `all` or `none`: part of a text, but a whole effort.
fn value_has(value: &AutomationValue, entry: &str) -> bool {
    if matches!(value, AutomationValue::Effort(_)) { value_equals(value, entry) } else { value_contains(value, entry) }
}

fn value_contains(value: &AutomationValue, expected: &str) -> bool {
    match value {
        AutomationValue::String(v) | AutomationValue::Effort(v) => lower_letters(v).contains(&lower_letters(expected)),
        AutomationValue::List(values) => values.iter().any(|entry| eq_letters(entry, expected.trim())),
    }
}

fn value_starts_with(value: &AutomationValue, prefix: &str) -> bool {
    match value {
        AutomationValue::String(v) | AutomationValue::Effort(v) => lower_letters(v).starts_with(&lower_letters(prefix)),
        AutomationValue::List(values) => values.iter().any(|entry| lower_letters(entry).starts_with(&lower_letters(prefix))),
    }
}

fn value_matches_regex(value: &AutomationValue, regex: &Regex) -> bool {
    match value {
        AutomationValue::String(v) | AutomationValue::Effort(v) => regex.is_match(v),
        AutomationValue::List(values) => values.iter().any(|entry| regex.is_match(entry)),
    }
}

// ── Date conditions ─────────────────────────────────────────────────────────

/// Resolve a date reference string to a local NaiveDate.
/// Supports keywords ("today", "tomorrow", …), "YYYY-MM-DD", RFC 3339 datetimes,
/// and offset expressions via the shared human date grammar.
fn resolve_date_reference(s: &str) -> Option<Date> {
    crate::utils::time::parse_human_datetime_to_utc(s).ok().map(time::local_date)
}

/// The fields [`past_moment`] knows.
const PAST_MOMENTS: [&str; 3] = ["created", "modified", "status_changed"];

/// Whether `field` is one [`past_moment`] knows.
pub(crate) fn is_past_moment(field: &str) -> bool {
    PAST_MOMENTS.contains(&field.to_lowercase().as_str())
}

/// Fields that name a moment in the task's past: when it was created, last
/// modified, or entered its current status (the latest status change in its
/// history, else its creation). `None` for other fields; `Some(None)` when
/// the moment is unknown.
fn past_moment(field: &str, task: &TaskDTO) -> Option<Option<String>> {
    match field {
        "created" => Some(Some(task.created.clone())),
        "modified" => Some(Some(task.modified.clone()).filter(|v| !v.is_empty())),
        "status_changed" => Some(
            task.history
                .iter()
                .filter(|entry| entry.changes.iter().any(|change| change.field == "status"))
                .map(|entry| entry.at.clone())
                .max()
                .or_else(|| Some(task.created.clone())),
        ),
        _ => None,
    }
}

/// `older_than` and `within` count back from now (`within: 7d` means in the
/// last seven days); `before` compares with a date; `exists` checks presence.
/// Other operators never match a moment.
fn matches_past_moment(value: Option<&str>, map: &AutomationFieldConditionMap) -> bool {
    let has_time_operator = map.before.is_some() || map.within.is_some() || map.older_than.is_some();
    if let Some(exists) = map.exists
        && value.is_some() != exists
    {
        return false;
    }
    if !has_time_operator {
        return map.exists.is_some() && map.equals.is_none() && map.r#in.is_none() && map.contains.is_none() && map.matches.is_none();
    }
    let Some(moment) = value.and_then(|raw| crate::utils::time::parse_human_datetime_to_utc(raw).ok()) else {
        return false;
    };
    let now = Timestamp::now();
    if let Some(reference) = map.before.as_deref() {
        let Some(date) = resolve_date_reference(reference) else {
            return false;
        };
        if time::local_date(moment) >= date {
            return false;
        }
    }
    if let Some(span) = map.within.as_deref() {
        let Some(start) = moment_before(now, span) else {
            return false;
        };
        if moment < start || moment > now {
            return false;
        }
    }
    if let Some(span) = map.older_than.as_deref() {
        let Some(cutoff) = moment_before(now, span) else {
            return false;
        };
        if moment > cutoff {
            return false;
        }
    }
    true
}

/// The moment `span` ("12h", "3d", "2w") before `now`; `None` when the span is
/// unreadable or too large to compute with (DEV-1639).
fn moment_before(now: Timestamp, span: &str) -> Option<Timestamp> {
    now.checked_sub(time::parse_time_span(span)?).ok()
}

/// Whether a condition on `field` can compute with `span`. An unreadable span
/// is `None`: fields other than the past moments are compared by day and don't
/// read hours.
pub(crate) fn span_fits(field: &str, operator: SpanOperator, span: &str) -> Option<bool> {
    if is_past_moment(field) {
        let duration = time::parse_time_span(span)?;
        return Some(Timestamp::now().checked_sub(duration).is_ok());
    }
    let duration = time::parse_duration_like(span)?;
    let today = time::local_today();
    Some(match operator {
        SpanOperator::Within => today.checked_add(duration).is_ok(),
        SpanOperator::OlderThan => today.checked_sub(duration).is_ok(),
    })
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum SpanOperator {
    Within,
    OlderThan,
}

/// Evaluate date-specific conditions (before, within, older_than) against a value.
fn matches_date_conditions(value: &AutomationValue, map: &AutomationFieldConditionMap) -> bool {
    let date_str = match value {
        AutomationValue::String(v) | AutomationValue::Effort(v) => v.as_str(),
        AutomationValue::List(_) => return false,
    };
    let Some(field_date) = resolve_date_reference(date_str) else {
        return false; // unparseable date → condition fails
    };
    let today = time::local_today();

    if let Some(ref_str) = map.before.as_ref() {
        let Some(ref_date) = resolve_date_reference(ref_str) else {
            return false;
        };
        if field_date >= ref_date {
            return false;
        }
    }

    if let Some(dur_str) = map.within.as_ref() {
        let Some(deadline) = time::parse_duration_like(dur_str).and_then(|duration| today.checked_add(duration).ok()) else {
            return false;
        };
        // "within 3d" means: field_date is between today and today+3d (inclusive)
        if field_date < today || field_date > deadline {
            return false;
        }
    }

    if let Some(dur_str) = map.older_than.as_ref() {
        let Some(cutoff) = time::parse_duration_like(dur_str).and_then(|duration| today.checked_sub(duration).ok()) else {
            return false;
        };
        if field_date > cutoff {
            return false;
        }
    }

    true
}

// ── Custom field value conversion ───────────────────────────────────────────

fn custom_value_to_value(value: &crate::types::CustomFieldValue) -> AutomationValue {
    match value {
        serde_yaml_ng::Value::String(v) => AutomationValue::String(v.clone()),
        serde_yaml_ng::Value::Sequence(list) => AutomationValue::List(list.iter().map(yaml_value_to_string).collect()),
        _ => AutomationValue::String(yaml_value_to_string(value)),
    }
}

fn yaml_value_to_string(value: &serde_yaml_ng::Value) -> String {
    match value {
        serde_yaml_ng::Value::String(v) => v.clone(),
        serde_yaml_ng::Value::Bool(v) => v.to_string(),
        serde_yaml_ng::Value::Number(v) => v.to_string(),
        serde_yaml_ng::Value::Null => "null".to_string(),
        other => serde_yaml_ng::to_string(other).unwrap_or_else(|_| format!("{other:?}")).trim().to_string(),
    }
}
