use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

fn normalize_token(input: &str) -> String {
    input.trim().to_string()
}

pub fn canonical_key(input: &str) -> String {
    input.trim().to_lowercase().replace([' ', '_', '-'], "")
}

/// Equality without letter case, also of non-English letters (`Örs`, `örs`).
/// A map or set key that agrees with it is `to_lowercase`.
pub fn eq_letters(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || (!(a.is_ascii() && b.is_ascii()) && a.to_lowercase() == b.to_lowercase())
}

/// `text` in lower case, to look for a part of it. `Σ` becomes `ς` only at the
/// end of a word, so a part would end in another letter than the whole text.
pub fn lower_letters(text: &str) -> String {
    text.to_lowercase().replace('ς', "σ")
}

/// Case-, space-, underscore-, and hyphen-insensitive equality for enum-like
/// tokens (statuses, types, priorities). Shared by task parsing and config
/// candidate validation so membership checks agree on canonical spellings.
pub fn enum_token_eq(a: &str, b: &str) -> bool {
    canonical_key(a) == canonical_key(b)
}

/// A status in a set of statuses (done, waiting, blocked), to add and to look
/// up: without letter case, also of non-English letters, as
/// [`TaskStatus::eq_ignore_case`] compares.
pub fn status_key(status: &str) -> String {
    status.to_lowercase()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct TaskStatus(String);

impl TaskStatus {
    pub fn new<S: Into<String>>(value: S) -> Self {
        Self(normalize_token(&value.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }

    pub fn eq_ignore_case<S: AsRef<str>>(&self, other: S) -> bool {
        eq_letters(&self.0, other.as_ref())
    }

    pub fn parse_with_config(raw: &str, config: &crate::config::types::ResolvedConfig) -> Result<Self, String> {
        let candidate = normalize_token(raw);
        if candidate.is_empty() {
            return Err("Status cannot be empty.".to_string());
        }
        let allowed = &config.issue_states.values;
        if allowed.is_empty() {
            return Ok(TaskStatus::new(candidate));
        }
        let candidate_key = canonical_key(&candidate);
        if let Some(existing) = allowed.iter().find(|status| canonical_key(status.as_str()) == candidate_key) {
            return Ok(existing.clone());
        }
        let labels = allowed.iter().map(|status| status.as_str()).collect::<Vec<_>>().join(", ");
        Err(format!("Status '{}' is not enabled for this project. Valid statuses: {}", candidate, labels))
    }

    fn sort_key(&self) -> (usize, String) {
        const ORDER: &[&str] = &["todo", "inprogress", "verify", "needsreview", "blocked", "done", "canceled", "cancelled"];
        let key = canonical_key(self.as_str());
        let idx = ORDER.iter().position(|item| *item == key).unwrap_or(ORDER.len());
        (idx, key)
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.pad(&self.0)
    }
}

impl From<String> for TaskStatus {
    fn from(value: String) -> Self {
        TaskStatus::new(value)
    }
}

impl From<&str> for TaskStatus {
    fn from(value: &str) -> Self {
        TaskStatus::new(value)
    }
}

impl FromStr for TaskStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = normalize_token(s);
        if normalized.is_empty() { Err("Status cannot be empty.".to_string()) } else { Ok(TaskStatus(normalized)) }
    }
}

impl Ord for TaskStatus {
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

impl PartialOrd for TaskStatus {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct TaskType(String);

/// The built-in type that groups child tickets (DEV-1060).
pub const EPIC_TYPE: &str = "Epic";

/// The statuses that wait for a person's review while `review.states` is unset (DEV-2551).
pub const REVIEW_STATES: [&str; 2] = ["NeedsReview", "Review"];

/// The built-in type that counts as a bug while `issue.bug_types` is unset (DEV-1875).
pub const BUG_TYPE: &str = "Bug";

impl TaskType {
    pub fn new<S: Into<String>>(value: S) -> Self {
        Self(normalize_token(&value.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }

    pub fn eq_ignore_case<S: AsRef<str>>(&self, other: S) -> bool {
        eq_letters(&self.0, other.as_ref())
    }

    /// An Epic groups child tickets: it is planned, not worked, and lotar
    /// starts no agent job for it (DEV-1060).
    pub fn is_epic(&self) -> bool {
        self.eq_ignore_case(EPIC_TYPE)
    }

    pub fn parse_with_config(raw: &str, config: &crate::config::types::ResolvedConfig) -> Result<Self, String> {
        let candidate = normalize_token(raw);
        if candidate.is_empty() {
            return Err("Type cannot be empty.".to_string());
        }
        let allowed = &config.issue_types.values;
        if allowed.is_empty() {
            return Ok(TaskType::new(candidate));
        }
        let candidate_key = canonical_key(&candidate);
        if let Some(existing) = allowed.iter().find(|ty| canonical_key(ty.as_str()) == candidate_key) {
            return Ok(existing.clone());
        }
        let labels = allowed.iter().map(|ty| ty.as_str()).collect::<Vec<_>>().join(", ");
        Err(format!("Type '{}' is not enabled for this project. Valid types: {}", candidate, labels))
    }
}

impl fmt::Display for TaskType {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.pad(&self.0)
    }
}

impl From<String> for TaskType {
    fn from(value: String) -> Self {
        TaskType::new(value)
    }
}

impl From<&str> for TaskType {
    fn from(value: &str) -> Self {
        TaskType::new(value)
    }
}

impl FromStr for TaskType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = normalize_token(s);
        if normalized.is_empty() { Err("Type cannot be empty.".to_string()) } else { Ok(TaskType(normalized)) }
    }
}

impl Ord for TaskType {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.to_lowercase().cmp(&other.0.to_lowercase())
    }
}

impl PartialOrd for TaskType {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct Priority(String);

impl Priority {
    pub fn new<S: Into<String>>(value: S) -> Self {
        Self(normalize_token(&value.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn eq_ignore_case<S: AsRef<str>>(&self, other: S) -> bool {
        eq_letters(&self.0, other.as_ref())
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }

    pub fn parse_with_config(raw: &str, config: &crate::config::types::ResolvedConfig) -> Result<Self, String> {
        let candidate = normalize_token(raw);
        if candidate.is_empty() {
            return Err("Priority cannot be empty.".to_string());
        }
        let allowed = &config.issue_priorities.values;
        if allowed.is_empty() {
            return Ok(Priority::new(candidate));
        }
        let candidate_key = canonical_key(&candidate);
        if let Some(existing) = allowed.iter().find(|priority| canonical_key(priority.as_str()) == candidate_key) {
            return Ok(existing.clone());
        }
        if allowed.iter().any(|priority| priority.as_str() == "*") {
            return Ok(Priority::new(candidate));
        }
        let labels = allowed.iter().map(|priority| priority.as_str()).collect::<Vec<_>>().join(", ");
        Err(format!("Priority '{}' is not enabled for this project. Valid priorities: {}", candidate, labels))
    }

    fn sort_key(&self) -> (usize, String) {
        const ORDER: &[&str] = &["lowest", "low", "medium", "normal", "high", "critical", "blocker", "urgent"];
        let key = canonical_key(self.as_str());
        let idx = ORDER.iter().position(|item| *item == key).unwrap_or(ORDER.len());
        (idx, key)
    }
}

impl fmt::Display for Priority {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.pad(&self.0)
    }
}

impl From<String> for Priority {
    fn from(value: String) -> Self {
        Priority::new(value)
    }
}

impl From<&str> for Priority {
    fn from(value: &str) -> Self {
        Priority::new(value)
    }
}

impl FromStr for Priority {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = normalize_token(s);
        if normalized.is_empty() { Err("Priority cannot be empty.".to_string()) } else { Ok(Priority(normalized)) }
    }
}

impl Ord for Priority {
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

impl PartialOrd for Priority {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// inline tests moved to tests/types_priority_unit_test.rs

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct TaskRelationships {
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub depends_on: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub blocks: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub related: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub children: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub fixes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub duplicate_of: Option<String>,
    /// Keys this version does not know, kept so a newer tool's or a
    /// hand-written field survives edits (DEV-268).
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

impl TaskRelationships {
    pub fn is_empty(&self) -> bool {
        self.depends_on.is_empty()
            && self.blocks.is_empty()
            && self.related.is_empty()
            && self.parent.is_none()
            && self.children.is_empty()
            && self.fixes.is_empty()
            && self.duplicate_of.is_none()
            && self.extra.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TaskComment {
    pub date: String,
    /// Who wrote the comment: the same identity the history records as
    /// actor (DEV-327). Comments from older versions have none.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub author: Option<String>,
    pub text: String,
    /// The comment asks a question with options (DEV-488). `text` holds
    /// the question and its options in prose for readers without this.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub question: Option<Box<CommentQuestion>>,
    /// The comment answers a question (DEV-488); `text` holds the answer in
    /// prose.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub answer: Option<Box<CommentAnswer>>,
    /// The comment reports a review's verdict and findings (DEV-489);
    /// `text` holds the summary and the findings in prose.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub review: Option<Box<CommentReview>>,
    /// A hand-off report with a plain comment.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub report: Option<Box<CommentReport>>,
    /// The agent job whose agent posted the comment on its own ticket
    /// (DEV-1356): a review job's verdict counts only from its own comments.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub job: Option<String>,
    /// When the comment was deleted (DEV-809). A deleted comment stays in
    /// the file, in place, so positions don't shift and it can be
    /// restored; views leave it out, and a deleted question is withdrawn.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub deleted_at: Option<String>,
    /// Keys this version does not know, kept so a newer tool's or a
    /// hand-written field survives edits (DEV-268).
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

impl TaskComment {
    pub fn new(date: String, author: Option<String>, text: String) -> Self {
        Self { date, author, text, question: None, answer: None, review: None, report: None, job: None, deleted_at: None, extra: Default::default() }
    }

    /// Whether the comment was deleted (DEV-809).
    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }
}

/// The comments that are not deleted, with their stored indexes.
pub fn live_comments(comments: &[TaskComment]) -> impl Iterator<Item = (usize, &TaskComment)> {
    comments.iter().enumerate().filter(|(_, comment)| !comment.is_deleted())
}

/// A question the reader answers by choosing an option (DEV-488).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CommentQuestion {
    pub options: Vec<QuestionOption>,
    /// The option the asker recommends.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub recommended: Option<String>,
    /// Several options may be chosen together.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub multiple: bool,
    /// A free-text answer instead of an option is allowed.
    #[serde(skip_serializing_if = "is_true", default = "default_true")]
    pub other: bool,
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct QuestionOption {
    pub key: String,
    pub label: String,
    /// Fields that choosing this option sets on the ticket, as in an
    /// automation `set:`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub set: Option<OptionSet>,
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

/// A key without a value (`null`, `~` or nothing) reads as the empty value,
/// so it clears the field; a key left out stays `None` (DEV-2049).
fn null_as_empty<'de, D: serde::Deserializer<'de>, T: Deserialize<'de> + Default>(deserializer: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(deserializer).map(|value| Some(value.unwrap_or_default()))
}

/// The ticket fields an answer may set: a subset of automation `set:`.
/// Keys this version does not know land in `extra`; asking refuses them.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct OptionSet {
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "null_as_empty")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "null_as_empty")]
    pub assignee: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "null_as_empty")]
    pub reporter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "null_as_empty")]
    pub priority: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none", default, deserialize_with = "null_as_empty")]
    pub task_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "null_as_empty")]
    pub due_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "null_as_empty")]
    pub effort: Option<String>,
    /// Replaces the ticket's tags, as `set: tags` does.
    #[serde(skip_serializing_if = "Option::is_none", default, deserialize_with = "null_as_empty")]
    pub tags: Option<Vec<String>>,
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

impl OptionSet {
    /// The names of the fields this set changes, in a fixed order.
    pub fn fields(&self) -> Vec<&'static str> {
        [
            ("status", self.status.is_some()),
            ("assignee", self.assignee.is_some()),
            ("reporter", self.reporter.is_some()),
            ("priority", self.priority.is_some()),
            ("type", self.task_type.is_some()),
            ("due_date", self.due_date.is_some()),
            ("effort", self.effort.is_some()),
            ("tags", self.tags.is_some()),
        ]
        .into_iter()
        .filter_map(|(name, set)| set.then_some(name))
        .collect()
    }
}

/// An answer to a question comment (DEV-488).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CommentAnswer {
    /// The `date` of the question comment (comments have no ID).
    pub to: String,
    /// The chosen option keys; empty for a free-text ("other") answer.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub choice: Vec<String>,
    /// The answerer's own words, if any.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub note: Option<String>,
    /// Where a relayed answer came from, e.g. the inbox ticket or thread the
    /// answerer gave it in (DEV-1444).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub via: Option<String>,
    /// Who passed the answer on for the answerer, e.g. an agent (DEV-1444).
    /// With `via`, it marks the answer as relayed, not given here.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub relayed_by: Option<String>,
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

impl CommentAnswer {
    /// "Relayed by <who> from <source>", or the part known; `None` for an
    /// answer given here (DEV-1444).
    pub fn relay_label(&self) -> Option<String> {
        match (self.relayed_by.as_deref(), self.via.as_deref()) {
            (Some(by), Some(via)) => Some(format!("Relayed by {by} from {via}")),
            (Some(by), None) => Some(format!("Relayed by {by}")),
            (None, Some(via)) => Some(format!("Relayed from {via}")),
            (None, None) => None,
        }
    }
}

/// A review's verdicts: `pass` lets the work go on, `block` sends it back.
pub const REVIEW_VERDICTS: [&str; 2] = ["pass", "block"];

/// A review's result (DEV-489).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CommentReview {
    /// One of [`REVIEW_VERDICTS`]. Kept as text so a verdict a newer
    /// version adds still loads.
    pub verdict: String,
    /// The commit the review looked at.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub commit: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub findings: Vec<ReviewFinding>,
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ReviewFinding {
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub file: Option<String>,
    /// The line in `file`, starting at 1.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub line: Option<u32>,
    /// The finding must be fixed before the work goes on.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub blocking: bool,
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

/// Indexes of the question comments no answer points to, oldest first.
/// Deleted comments count for nothing (DEV-809): a deleted question is
/// withdrawn, and a deleted answer leaves its question open again.
pub fn open_questions(comments: &[TaskComment]) -> Vec<usize> {
    live_comments(comments)
        .filter(|(_, comment)| comment.question.is_some())
        .filter(|(_, question)| live_answer(comments, &question.date).is_none())
        .map(|(index, _)| index)
        .collect()
}

/// Index of the first comment, not deleted, that answers the question asked at
/// `asked_at`.
pub fn live_answer(comments: &[TaskComment], asked_at: &str) -> Option<usize> {
    live_comments(comments).find(|(_, comment)| comment.answer.as_ref().is_some_and(|answer| answer.to == asked_at)).map(|(index, _)| index)
}

/// The parts of a hand-off comment (DEV-490). Every part is optional, so a
/// half-filled report still loads; the UI shows what is missing.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct CommentReport {
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub commits: Vec<ReportCommit>,
    /// Commits dropped on purpose, e.g. ones a review blocked (DEV-1353):
    /// whether the ticket's work landed skips them.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub dropped: Vec<ReportCommit>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub checks: Vec<ReportCheck>,
    /// The next step, e.g. who acts and what they do.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub next: Option<String>,
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

impl CommentReport {
    pub fn is_empty(&self) -> bool {
        self.commits.is_empty() && self.dropped.is_empty() && self.checks.is_empty() && self.next.is_none() && self.extra.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct ReportCommit {
    pub hash: String,
    /// What the commit is, e.g. its subject.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub what: Option<String>,
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

/// A check's result: `passed`, `failed` or `not_run`. Kept as text so a
/// result a newer version adds still loads.
pub const REPORT_CHECK_RESULTS: [&str; 3] = ["passed", "failed", "not_run"];

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct ReportCheck {
    /// The command or check, e.g. `npm test`.
    pub command: String,
    /// One of [`REPORT_CHECK_RESULTS`].
    pub result: String,
    /// Why it failed or did not run.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reason: Option<String>,
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct TaskChange {
    pub field: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub old: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub new: Option<String>,
}

/// The relationship kinds as task files write them, in the order they are listed.
const LINK_KINDS: [&str; 7] = ["depends_on", "blocks", "related", "parent", "children", "fixes", "duplicate_of"];

/// "+ depends-on APP-2, + related APP-3" for `{"depends_on":["APP-2"],"related":["APP-3"]}`.
/// A kind this version does not know keeps its key. `None` when `json` does not hold links.
fn link_words(sign: char, json: &str) -> Option<String> {
    use serde_json::Value;
    let mut links: std::collections::BTreeMap<String, Value> = serde_json::from_str(json).ok()?;
    let known: Vec<_> = LINK_KINDS.iter().filter_map(|kind| links.remove_entry(*kind)).collect();
    let mut words = Vec::new();
    for (kind, value) in known.into_iter().chain(links) {
        let is_known = LINK_KINDS.contains(&kind.as_str());
        let items = match value {
            Value::Array(items) => items,
            value => vec![value],
        };
        let targets = items
            .into_iter()
            .map(|item| match item {
                Value::String(id) => Some(id),
                other => (!is_known).then(|| other.to_string()),
            })
            .collect::<Option<Vec<_>>>()?
            .join(", ");
        words.push(format!("{sign} {} {targets}", if is_known { kind.replace('_', "-") } else { kind }));
    }
    (!words.is_empty()).then(|| words.join(", "))
}

impl TaskChange {
    /// A recorded link change in words: "- depends-on APP-2, + blocks APP-2".
    /// `None` for other fields and for values that are not `removed: <JSON>`
    /// and `added: <JSON>`, such as older snapshots. `linkChangeText` in
    /// `view/utils/relationships.ts` says the same in the web.
    pub fn link_text(&self) -> Option<String> {
        if self.field != "relationships" {
            return None;
        }
        let removed = self.old.as_deref().map(|old| link_words('-', old.strip_prefix("removed: ")?));
        let added = self.new.as_deref().map(|new| link_words('+', new.strip_prefix("added: ")?));
        let words = [removed, added].into_iter().flatten().collect::<Option<Vec<_>>>()?;
        (!words.is_empty()).then(|| words.join(", "))
    }
}

impl std::fmt::Display for TaskChange {
    /// "status Todo → Done", "assignee → ana", "assignee ana → (cleared)", on
    /// one line whatever the values hold. A custom field (`field:<name>`) goes
    /// by its name, a link change is said in words ([`TaskChange::link_text`]).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let field = one_line(self.field.strip_prefix("field:").unwrap_or(&self.field));
        if let Some(links) = self.link_text() {
            return write!(f, "{field} {}", one_line(&links));
        }
        match (self.old.as_deref().map(one_line), self.new.as_deref().map(one_line)) {
            (Some(old), Some(new)) => write!(f, "{field} {old} → {new}"),
            (None, Some(new)) => write!(f, "{field} → {new}"),
            (Some(old), None) => write!(f, "{field} {old} → (cleared)"),
            (None, None) => write!(f, "{field}"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct TaskChangeLogEntry {
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub actor: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub changes: Vec<TaskChange>,
    /// Keys this version does not know, kept so a newer tool's or a
    /// hand-written field survives edits (DEV-268).
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

// Typed external references attached to a task/ticket.
// `code` and `file` are repository-relative paths (`code` carries a
// `#N[-M]` line anchor); `attachment` is a managed attachments-store
// blob name; `link`/`jira`/`github` are external values. The two
// file-ish kinds are distinct on purpose (DEV-61): managed blobs are
// never stored under `file` and repository files never under
// `attachment`, so kind confusion cannot cross storage roots.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct ReferenceEntry {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub attachment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub jira: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub github: Option<String>,
    /// Keys this version does not know, kept so a newer tool's or a
    /// hand-written field survives edits (DEV-268).
    #[serde(flatten, default)]
    pub extra: std::collections::BTreeMap<String, serde_yaml_ng::Value>,
}

/// Which field of a [`ReferenceEntry`] a value is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceKind {
    Link,
    Code,
    File,
    Attachment,
    Jira,
    Github,
}

impl ReferenceKind {
    /// The name the CLI, MCP and REST use, and the key in the task file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Code => "code",
            Self::File => "file",
            Self::Attachment => "attachment",
            Self::Jira => "jira",
            Self::Github => "github",
        }
    }

    /// The kind `name` means, in any letter case.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim();
        [Self::Link, Self::Code, Self::File, Self::Attachment, Self::Jira, Self::Github].into_iter().find(|kind| kind.as_str().eq_ignore_ascii_case(name))
    }
}

impl ReferenceEntry {
    /// What the entry refers to, by kind.
    pub fn values(&self) -> impl Iterator<Item = (ReferenceKind, &str)> {
        [
            (ReferenceKind::Link, &self.link),
            (ReferenceKind::Code, &self.code),
            (ReferenceKind::File, &self.file),
            (ReferenceKind::Attachment, &self.attachment),
            (ReferenceKind::Jira, &self.jira),
            (ReferenceKind::Github, &self.github),
        ]
        .into_iter()
        .filter_map(|(kind, value)| Some((kind, value.as_deref()?)))
    }
}

// Custom fields hold any YAML value.
// Sorted, so task files list fields in the same order on every write (DEV-266).
pub type CustomFields = std::collections::BTreeMap<String, serde_yaml_ng::Value>;

pub type CustomFieldValue = serde_yaml_ng::Value;

pub fn custom_value_string<S: Into<String>>(s: S) -> serde_yaml_ng::Value {
    serde_yaml_ng::Value::String(s.into())
}

/// Convert a JSON custom field value into a `CustomFieldValue` so REST/MCP payloads round-trip identically.
pub fn custom_value_from_json(value: &serde_json::Value) -> CustomFieldValue {
    serde_yaml_ng::to_value(value).unwrap_or(serde_yaml_ng::Value::Null)
}

/// The strings a custom field value holds: one for a scalar, one per item
/// for a list (DEV-391), so a list never reads as `[array]`.
pub fn custom_value_items(v: &CustomFieldValue) -> Vec<String> {
    match v {
        serde_yaml_ng::Value::Sequence(items) => items.iter().flat_map(custom_value_items).collect(),
        other => vec![custom_value_to_string(other)],
    }
}

/// Convert a custom field value to a comparable display string for sorting/filtering.
pub fn custom_value_to_string(v: &CustomFieldValue) -> String {
    match v {
        serde_yaml_ng::Value::Null => String::new(),
        serde_yaml_ng::Value::Bool(b) => b.to_string(),
        serde_yaml_ng::Value::Number(n) => n.to_string(),
        serde_yaml_ng::Value::String(s) => s.clone(),
        serde_yaml_ng::Value::Sequence(_) => "[array]".to_string(),
        serde_yaml_ng::Value::Mapping(_) => "{object}".to_string(),
        _ => "other".to_string(),
    }
}
