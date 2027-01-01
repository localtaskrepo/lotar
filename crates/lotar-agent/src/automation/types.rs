use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AutomationFile {
    #[serde(default)]
    pub automation: AutomationRuleSet,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum AutomationRuleSet {
    List(Vec<AutomationRule>),
    Rules {
        rules: Vec<AutomationRule>,
        #[serde(default)]
        max_iterations: Option<u32>,
        /// Which of the instance's shared rules this file takes (DEV-1305); absent takes them all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shared: Option<SharedRules>,
    },
}

/// `shared:` of a folder's or project's automation file in a hub (DEV-1305): `false` takes none of the instance's
/// shared rules, `true` all of them, a list of names only those.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, expecting = "`shared:` takes true, false or a list of rule names")]
pub enum SharedRules {
    All(bool),
    Only(Vec<String>),
}

impl SharedRules {
    /// Whether the file takes the shared rule named `name` (a rule without a name only with `true`).
    pub fn keeps(&self, name: Option<&str>) -> bool {
        match self {
            SharedRules::All(all) => *all,
            SharedRules::Only(names) => name.is_some_and(|name| names.iter().any(|kept| kept.trim() == name.trim())),
        }
    }
}

/// Picks the form by the value's shape, a list or a `rules:` map, so an error inside a rule (an unknown key, a wrong
/// type) reaches the user with its key and line instead of serde's "did not match any variant" (DEV-974).
impl<'de> Deserialize<'de> for AutomationRuleSet {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RulesForm {
            rules: Vec<AutomationRule>,
            #[serde(default)]
            max_iterations: Option<u32>,
            /// Absent takes all shared rules; an explicit `shared: null` is an error, not "all" (DEV-1305).
            #[serde(default, deserialize_with = "present_shared")]
            shared: Option<SharedRules>,
        }

        fn present_shared<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<SharedRules>, D::Error> {
            SharedRules::deserialize(deserializer).map(Some)
        }

        struct ShapeVisitor;

        impl<'de> serde::de::Visitor<'de> for ShapeVisitor {
            type Value = AutomationRuleSet;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a list of rules or a map with `rules:`")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
                Vec::deserialize(serde::de::value::SeqAccessDeserializer::new(seq)).map(AutomationRuleSet::List)
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let RulesForm { rules, max_iterations, shared } = RulesForm::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(AutomationRuleSet::Rules { rules, max_iterations, shared })
            }
        }

        deserializer.deserialize_any(ShapeVisitor)
    }
}

impl Default for AutomationRuleSet {
    fn default() -> Self {
        AutomationRuleSet::Rules { rules: Vec::new(), max_iterations: None, shared: None }
    }
}

impl AutomationRuleSet {
    pub fn rules(&self) -> &[AutomationRule] {
        match self {
            AutomationRuleSet::List(rules) => rules,
            AutomationRuleSet::Rules { rules, .. } => rules,
        }
    }

    pub fn max_iterations(&self) -> Option<u32> {
        match self {
            AutomationRuleSet::List(_) => None,
            AutomationRuleSet::Rules { max_iterations, .. } => *max_iterations,
        }
    }

    /// The file's `shared:` (DEV-1305); `None` takes all the instance's shared rules.
    pub fn shared(&self) -> Option<&SharedRules> {
        match self {
            AutomationRuleSet::List(_) => None,
            AutomationRuleSet::Rules { shared, .. } => shared.as_ref(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Per-rule cooldown duration string (e.g. "60s", "5m").
    /// When set, the rule will not fire again on the same ticket within this duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown: Option<String>,
    /// `false` keeps the rule in the file but stops it from running
    /// (DEV-241). Absent means on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, alias = "triggers", skip_serializing_if = "Option::is_none")]
    pub when: Option<AutomationConditionGroup>,
    #[serde(default, skip_serializing_if = "AutomationRuleActions::is_empty")]
    pub on: AutomationRuleActions,
}

impl AutomationRule {
    /// Rules run unless they say `enabled: false`.
    pub fn is_enabled(&self) -> bool {
        self.enabled != Some(false)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationRuleActions {
    // Legacy catch-all: fires on any matching task change (create or update).
    // New configs should use specific event hooks below instead.
    #[serde(default, alias = "match", skip_serializing_if = "Option::is_none")]
    pub start: Option<AutomationAction>,

    // Ticket events
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<AutomationAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<AutomationAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned: Option<AutomationAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commented: Option<AutomationAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sprint_changed: Option<AutomationAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_changed: Option<AutomationAction>,

    // Whole-ticket, sprint and release events (DEV-1038)
    /// Before the ticket moves into `@archive`, while it can be written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<AutomationAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unarchived: Option<AutomationAction>,
    /// Before the ticket is deleted (soft or hard), while it can be written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted: Option<AutomationAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored: Option<AutomationAction>,
    /// After a move to another project; `previous.id` is the old ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<AutomationAction>,
    /// On each ticket of a sprint when it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sprint_started: Option<AutomationAction>,
    /// On each ticket of a sprint when it closes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sprint_closed: Option<AutomationAction>,
    /// On each ticket of a release when its `released_at` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<AutomationAction>,

    // Job events (canonical names; old names kept as serde aliases)
    #[serde(default, alias = "job_start", skip_serializing_if = "Option::is_none")]
    pub job_started: Option<AutomationAction>,
    #[serde(default, alias = "complete", alias = "job_success", alias = "success", skip_serializing_if = "Option::is_none")]
    pub job_completed: Option<AutomationAction>,
    #[serde(default, alias = "error", alias = "job_failure", alias = "failure", skip_serializing_if = "Option::is_none")]
    pub job_failed: Option<AutomationAction>,
    #[serde(default, alias = "cancel", alias = "job_cancel", skip_serializing_if = "Option::is_none")]
    pub job_cancelled: Option<AutomationAction>,
    /// A job paused instead of failing: on a provider's usage limit until
    /// the reset, or with the queue (DEV-584). Its retry runs the end rules.
    #[serde(default, alias = "pause", alias = "job_pause", skip_serializing_if = "Option::is_none")]
    pub job_paused: Option<AutomationAction>,

    /// Runs only when started on purpose: `lotar automation run` (for
    /// example from cron), the REST endpoint, or "Run now" in the web UI
    /// (DEV-241). The rule's conditions are checked against each task as it
    /// is now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual: Option<AutomationAction>,

    /// Runs on a ticket when its last open prerequisite (`depends_on`)
    /// reaches a done state (DEV-385).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unblocked: Option<AutomationAction>,

    /// Runs on a ticket the budget planner names when its forecast leaves
    /// a provider's budget: ahead uses it up before the reset, behind
    /// leaves it unspent with tickets waiting (DEV-1457). `${{plan.*}}`
    /// says which and by how much.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_drift: Option<AutomationAction>,

    /// Runs on the first ticket that could start when the agent queue has
    /// stalled for `agent.stall.minutes` (DEV-1479), once per stall.
    /// `${{stall.*}}` says since when, what runs and what waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_stall: Option<AutomationAction>,

    /// Runs on the ticket `queue_stall` ran on when that stall ends (DEV-1479).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_moving: Option<AutomationAction>,
    /// Runs on the ticket of a job whose start makes agent work run away
    /// (DEV-1478): its profile loops, or the ticket ran many jobs in 24 h.
    /// Once per profile and hour, or ticket and day. `${{anomaly.*}}` says which.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_anomaly: Option<AutomationAction>,

    /// Checks an update before it is saved (DEV-955): a matching rule's
    /// `refuse` turns the update down, from every surface alike. Its
    /// conditions see the task as the update would leave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updating: Option<AutomationAction>,
}

impl AutomationRuleActions {
    /// No event has an action: the canonical YAML leaves `on` out (DEV-1366).
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The rule's actions in the order its events are listed above.
    pub fn actions(&self) -> impl Iterator<Item = &AutomationAction> {
        self.by_event().map(|(_, action)| action)
    }

    /// Every action with the name of its event.
    pub fn by_event(&self) -> impl Iterator<Item = (&'static str, &AutomationAction)> {
        [
            ("start", &self.start),
            ("created", &self.created),
            ("updated", &self.updated),
            ("assigned", &self.assigned),
            ("commented", &self.commented),
            ("sprint_changed", &self.sprint_changed),
            ("release_changed", &self.release_changed),
            ("archived", &self.archived),
            ("unarchived", &self.unarchived),
            ("deleted", &self.deleted),
            ("restored", &self.restored),
            ("moved", &self.moved),
            ("sprint_started", &self.sprint_started),
            ("sprint_closed", &self.sprint_closed),
            ("released", &self.released),
            ("job_started", &self.job_started),
            ("job_completed", &self.job_completed),
            ("job_failed", &self.job_failed),
            ("job_cancelled", &self.job_cancelled),
            ("job_paused", &self.job_paused),
            ("manual", &self.manual),
            ("unblocked", &self.unblocked),
            ("plan_drift", &self.plan_drift),
            ("queue_stall", &self.queue_stall),
            ("queue_moving", &self.queue_moving),
            ("agent_anomaly", &self.agent_anomaly),
            ("updating", &self.updating),
        ]
        .into_iter()
        .filter_map(|(event, action)| Some((event, action.as_ref()?)))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AutomationConditionGroup {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all: Option<Vec<AutomationConditionGroup>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub any: Option<Vec<AutomationConditionGroup>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not: Option<Box<AutomationConditionGroup>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<BTreeMap<String, AutomationChangeCondition>>,
    /// Conditions on the task as it is now, whether or not the field changed
    /// in the update (DEV-298).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<Box<AutomationConditionGroup>>,
    /// Conditions on the comment of a `commented` event (DEV-383). They
    /// never match on other events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<AutomationCommentCondition>,
    /// Conditions on the agent job of a job event (DEV-617). They never
    /// match on other events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<AutomationJobCondition>,
    /// Conditions on the ticket's questions as they are now (DEV-950), on
    /// every event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub questions: Option<AutomationQuestionsCondition>,
    /// Whether the ticket's work is on the main checkout's branch
    /// (DEV-955), on every event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<AutomationWorkCondition>,
    /// Who makes the change an `updating` rule checks (DEV-2298), matched
    /// like `assignee` (`@user`, `@agent`, `@any` included). It never
    /// matches on other events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<AutomationFieldCondition>,
    /// Whether lotar knows who makes that change (DEV-2516): an agent job
    /// by its identity, or a person at a terminal or in the web UI. A name
    /// a program only sends isn't verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_verified: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_fields: BTreeMap<String, AutomationFieldCondition>,
    #[serde(flatten)]
    pub fields: BTreeMap<String, AutomationFieldCondition>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationCommentCondition {
    /// Who wrote the comment, matched like `assignee` (`@user`, `@agent`,
    /// `@any` included).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<AutomationFieldCondition>,
    /// Whether lotar knows who wrote it, as `actor_verified` says of an
    /// update (DEV-2516).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
    /// The option keys an answer comment chose (DEV-488), matched like
    /// `tags`. Comments that answer nothing have no value (`exists: false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<AutomationFieldCondition>,
    /// The verdict of a review comment (DEV-489): `pass` or `block`.
    /// Comments that review nothing have no value (`exists: false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<AutomationFieldCondition>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationJobCondition {
    /// Why a failed job failed: its last message, such as the runner's
    /// error (DEV-617). Jobs that didn't fail have no value (`exists: false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AutomationFieldCondition>,
    /// The queue pause the job opened (DEV-835): `signing`, `disk`,
    /// `auth`, `network` or `runner`. A job that opened none, also one that joined an open pause,
    /// has no value (`exists: false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause: Option<AutomationFieldCondition>,
    /// The status recorded while the job ran, which its end applies after
    /// the rules (DEV-1914). A job end with none recorded, and any other job
    /// event, has no value (`exists: false`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<AutomationFieldCondition>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationQuestionsCondition {
    /// How many question comments no answer points to, as
    /// `lotar list --has question` counts them: `open: 0` or
    /// `open: { gt: 0 }`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<AutomationCountCondition>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationWorkCondition {
    /// `false`: the ticket's agent branch or the commits of its newest
    /// hand-off comment aren't on the main checkout's branch yet. `true`:
    /// they are, or the ticket has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed: Option<bool>,
}

/// A count: a number it must equal, or bounds.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum AutomationCountCondition {
    Equals(u64),
    Range(AutomationCountRange),
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationCountRange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gt: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gte: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lt: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lte: Option<u64>,
}

impl AutomationCountCondition {
    pub fn matches(&self, count: u64) -> bool {
        match self {
            Self::Equals(expected) => count == *expected,
            Self::Range(range) => {
                range.equals.is_none_or(|bound| count == bound)
                    && range.gt.is_none_or(|bound| count > bound)
                    && range.gte.is_none_or(|bound| count >= bound)
                    && range.lt.is_none_or(|bound| count < bound)
                    && range.lte.is_none_or(|bound| count <= bound)
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationChangeCondition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<AutomationFieldCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<AutomationFieldCondition>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum AutomationFieldCondition {
    Scalar(String),
    List(Vec<String>),
    Map(Box<AutomationFieldConditionMap>),
}

/// Picks the form by the value's shape, so a misspelled key in the map form names the key instead of serde's "did
/// not match any variant" (DEV-993).
impl<'de> Deserialize<'de> for AutomationFieldCondition {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ShapeVisitor;

        impl<'de> serde::de::Visitor<'de> for ShapeVisitor {
            type Value = AutomationFieldCondition;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a string, a list of strings or a condition map")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(AutomationFieldCondition::Scalar(value.to_string()))
            }

            fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(AutomationFieldCondition::Scalar(value))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
                Vec::deserialize(serde::de::value::SeqAccessDeserializer::new(seq)).map(AutomationFieldCondition::List)
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                AutomationFieldConditionMap::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                    .map(|map| AutomationFieldCondition::Map(Box::new(map)))
            }
        }

        deserializer.deserialize_any(ShapeVisitor)
    }
}

impl PartialEq for AutomationFieldCondition {
    fn eq(&self, other: &Self) -> bool {
        // Assignee placeholders are interpreted only in scalar form by the
        // matcher. Keep their map spellings distinct rather than hiding a
        // genuine behavior change behind shorthand normalization.
        if let (Self::Scalar(value), Self::Map(_)) | (Self::Map(_), Self::Scalar(value)) = (self, other)
            && matches!(value.trim().to_ascii_lowercase().as_str(), "@any" | "@agent" | "@user")
        {
            return false;
        }
        self.as_map() == other.as_map()
    }
}

impl AutomationFieldCondition {
    pub fn as_map(&self) -> AutomationFieldConditionMap {
        match self {
            AutomationFieldCondition::Scalar(value) => AutomationFieldConditionMap { equals: Some(value.clone()), ..AutomationFieldConditionMap::default() },
            AutomationFieldCondition::List(values) => AutomationFieldConditionMap { any: Some(values.clone()), ..AutomationFieldConditionMap::default() },
            AutomationFieldCondition::Map(map) => *map.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationFieldConditionMap {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#in: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub any: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub none: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts_with: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exists: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches: Option<String>,
    /// Date is before this reference ("today", "YYYY-MM-DD")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// Date is within this duration from now ("3d", "1w")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
    /// Date is older than this duration ("30d", "2w")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_than: Option<String>,
    /// One of the field's versions meets this range (DEV-373), e.g.
    /// `">=0.13 <0.14"` or `"^1.2"`; see `utils::version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationAction {
    // `set`, `add` and `remove` are boxed: a rule holds an action per event,
    // and inline they made a rule's actions 31 KB, enough to overflow a debug
    // build's thread stack where several are copied (DEV-1479).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<Box<AutomationActionSet>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add: Option<Box<AutomationTagAction>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove: Option<Box<AutomationTagAction>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<AutomationRunAction>,
    /// A plain comment, or a question with options (DEV-852).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<AutomationComment>,
    /// A status note on the ticket's event log, kept outside git beside the
    /// job logs and shown on its timeline, not in the ticket file (DEV-1027).
    /// Takes `${{...}}` templates like `comment`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Notifies the devices that turned notifications on (DEV-2572).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<AutomationNotify>,
    /// Settings for the agent job this action starts by assigning the
    /// ticket to an agent profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AutomationAgentAction>,
    /// Tell the ticket's agent something (DEV-384): queued to its running
    /// job, else it starts the ticket's agent with the message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tell_agent: Option<AutomationTellAgentAction>,
    /// `true` archives the task, `false` brings it back (DEV-4). Runs after
    /// every other part of the action, since archived tasks are read-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<bool>,
    /// Moves the ticket's waiting agent jobs to the front of the queue once
    /// the event's own jobs are queued (DEV-2335).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<AutomationQueuePlace>,
    /// Turns the update down with this text (DEV-955); only on `updating`.
    /// Takes the same `${{...}}` templates as comments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refuse: Option<String>,
}

/// Where an action's `queue` puts the ticket's waiting jobs.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AutomationQueuePlace {
    /// First in the queue of its tasks folder.
    First,
    /// That, and before the jobs of the machine's other tasks folders.
    Machine,
}

/// How the agent job started by an action's assignment should run. Each
/// value overrides the profile's own; `prompt` replaces the default request
/// and accepts the same `${{...}}` templates as comments.
/// `tell_agent`: a message for the ticket's agent. A running job gets it as
/// its next turn; otherwise the ticket's agent profile (its assignee, else
/// `agent`, else the last agent profile it had) starts with it as the
/// prompt, as the next turn of the ticket's last session where there is one.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationTellAgentAction {
    /// Accepts the same `${{...}}` templates as comments.
    pub message: String,
    /// The profile for a ticket not assigned to one (`fix` or `@fix`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationAgentAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Provider for the job (t3 runner), like `model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// `continue` runs the job in the ticket's last T3 Code thread, `fresh`
    /// in a new thread also when that thread has unmerged work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<crate::config::types::AgentSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// The T3 Code thread's title, like the profile's `thread_name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationRunCommand {
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub ignore_failure: bool,
    #[serde(default = "default_wait")]
    pub wait: bool,
    /// How long a waited-for command may run (`30s`, `5m`, `1h`) before it
    /// is stopped; default 5 minutes (DEV-278).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<String>,
}

fn default_wait() -> bool {
    true
}

/// Reads an action written as a text or a map, picked by the value's shape, so a misspelled key in the map is named
/// instead of serde's "did not match any variant" (DEV-1586).
fn text_or_map<'de, D, M, T>(deserializer: D, text: fn(String) -> T, map: fn(M) -> T) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    M: Deserialize<'de>,
{
    struct ShapeVisitor<M, T> {
        text: fn(String) -> T,
        map: fn(M) -> T,
    }

    impl<'de, M: Deserialize<'de>, T> serde::de::Visitor<'de> for ShapeVisitor<M, T> {
        type Value = T;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a text or a map")
        }

        fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<T, E> {
            Ok((self.text)(value.to_string()))
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            M::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(self.map)
        }
    }

    deserializer.deserialize_any(ShapeVisitor { text, map })
}

/// A `comment` action: the text alone, or a map with the text and the
/// question it asks (DEV-852), the fields `lotar comment --question` writes.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(untagged)]
pub enum AutomationComment {
    Text(String),
    Map(AutomationCommentMap),
}

impl<'de> Deserialize<'de> for AutomationComment {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        text_or_map(deserializer, Self::Text, Self::Map)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct AutomationCommentMap {
    /// The comment, or the question itself; takes `${{...}}` templates.
    #[serde(default)]
    pub text: String,
    /// Options to answer with; their labels take `${{...}}` templates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<crate::types::CommentQuestion>,
}

impl From<String> for AutomationComment {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<&str> for AutomationComment {
    fn from(text: &str) -> Self {
        Self::Text(text.to_string())
    }
}

impl AutomationComment {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            Self::Map(map) => &map.text,
        }
    }

    pub fn question(&self) -> Option<&crate::types::CommentQuestion> {
        match self {
            Self::Text(_) => None,
            Self::Map(map) => map.question.as_ref(),
        }
    }
}

/// A `notify` action: the text alone, or a map with a title, a body or both. All take `${{...}}` templates.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(untagged)]
pub enum AutomationNotify {
    Text(String),
    Map(AutomationNotifyMap),
}

impl<'de> Deserialize<'de> for AutomationNotify {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        text_or_map(deserializer, Self::Text, Self::Map)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct AutomationNotifyMap {
    /// Left out: the ticket's ID and title.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// Left out: the ticket's title.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
}

impl AutomationNotify {
    /// The title and the body as written; either can be empty.
    pub fn parts(&self) -> (&str, &str) {
        match self {
            Self::Text(text) => ("", text),
            Self::Map(map) => (&map.title, &map.body),
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(untagged)]
pub enum AutomationRunAction {
    Shell(String),
    Command(AutomationRunCommand),
}

impl<'de> Deserialize<'de> for AutomationRunAction {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        text_or_map(deserializer, Self::Shell, Self::Command)
    }
}

/// A key without a value (`null`, `~` or nothing) reads as the empty value,
/// so it clears the field; a key left out stays `None` (DEV-2047).
fn null_as_empty<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Option::deserialize(deserializer).map(|value| Some(value.unwrap_or_default()))
}

/// [`null_as_empty`] for tags.
fn null_as_no_tags<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<StringOrVec>, D::Error> {
    Option::deserialize(deserializer).map(|value| Some(value.unwrap_or_else(|| StringOrVec::List(Vec::new()))))
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationActionSet {
    #[serde(default, deserialize_with = "null_as_empty", skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, deserialize_with = "null_as_empty", skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(default, deserialize_with = "null_as_empty", skip_serializing_if = "Option::is_none")]
    pub reporter: Option<String>,
    #[serde(default, deserialize_with = "null_as_empty", skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, deserialize_with = "null_as_empty", rename = "type", skip_serializing_if = "Option::is_none")]
    pub task_type: Option<String>,
    #[serde(default, deserialize_with = "null_as_empty", skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(default, deserialize_with = "null_as_empty", skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, deserialize_with = "null_as_empty", skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, deserialize_with = "null_as_empty", skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "null_as_no_tags", skip_serializing_if = "Option::is_none")]
    pub tags: Option<StringOrVec>,
    #[serde(default, deserialize_with = "null_as_no_tags", alias = "label", alias = "labels", skip_serializing_if = "Option::is_none")]
    pub labels: Option<StringOrVec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_fields: Option<BTreeMap<String, serde_yaml_ng::Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AutomationTagAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<StringOrVec>,
    #[serde(default, alias = "label", alias = "labels", skip_serializing_if = "Option::is_none")]
    pub labels: Option<StringOrVec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sprint: Option<String>,
    /// A release reference (ID, version, label) or `@next` (DEV-393).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    #[serde(default, alias = "blocked_by", skip_serializing_if = "Option::is_none")]
    pub depends_on: Option<StringOrVec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<StringOrVec>,
    #[serde(default, alias = "references", skip_serializing_if = "Option::is_none")]
    pub related: Option<StringOrVec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StringOrVec {
    Scalar(String),
    List(Vec<String>),
}

impl PartialEq for StringOrVec {
    fn eq(&self, other: &Self) -> bool {
        self.as_vec() == other.as_vec()
    }
}

impl StringOrVec {
    pub fn as_vec(&self) -> Vec<String> {
        match self {
            StringOrVec::Scalar(value) => vec![value.clone()],
            StringOrVec::List(values) => values.clone(),
        }
    }
}
#[cfg(test)]
mod size_tests {
    /// DEV-1479: a rule's actions stay small enough to copy on a debug build's stack.
    #[test]
    fn a_rules_actions_stay_under_16_kb() {
        assert!(std::mem::size_of::<super::AutomationRuleActions>() < 16 * 1024, "{}", std::mem::size_of::<super::AutomationRuleActions>());
    }
}
