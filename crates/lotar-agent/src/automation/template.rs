use crate::api_types::TaskDTO;
use crate::hooks::{RELEASE_VARIABLES, SPRINT_VARIABLES};
use crate::services::automation_service::AutomationJobContext;
use std::collections::{BTreeMap, HashMap};

/// The variables of a ticket, under `ticket.` and `previous.`. The tests
/// compare these tables with what a [`TemplateContext`] provides, and events
/// with values of their own take the names from here (DEV-2382).
const TASK_VARIABLES: [&str; 14] = [
    "id",
    "title",
    "status",
    "priority",
    "type",
    "assignee",
    "reporter",
    "description",
    "due_date",
    "effort",
    "tags",
    "open_questions",
    "relationships.parent",
    "relationships.duplicate_of",
];
/// The lists of a ticket with the fields of their items.
const TASK_LISTS: [(&str, &[&str]); 11] = [
    ("tags", &[]),
    ("acceptance_criteria", &[]),
    ("sprints", &[]),
    ("releases", &[]),
    ("relationships.depends_on", &[]),
    ("relationships.blocks", &[]),
    ("relationships.related", &[]),
    ("relationships.children", &[]),
    ("relationships.fixes", &[]),
    ("comments", &["text", "date", "author"]),
    ("references", &["code", "link", "file", "attachment", "jira", "github"]),
];
const COMMENT_VARIABLES: [&str; 6] = ["comment.text", "comment.author", "comment.choice", "comment.note", "comment.review", "comment.commit"];
const AGENT_VARIABLES: [&str; 11] = [
    "agent.job_id",
    "agent.runner",
    "agent.profile",
    "agent.worktree_path",
    "agent.worktree_branch",
    "agent.provider",
    "agent.usage",
    "agent.cost_usd",
    "agent.input_tokens",
    "agent.output_tokens",
    "agent.turns",
];
const UNBLOCKED_VARIABLES: [&str; 2] = ["unblocked.by", "unblocked.ids"];
const UNBLOCKED_LIST: (&str, &[&str]) = ("unblocked.by", &["id", "title", "status"]);
pub(crate) const PLAN_VARIABLES: [&str; 7] = ["plan.provider", "plan.drift", "plan.projected", "plan.used", "plan.end", "plan.reset", "plan.waiting"];
pub(crate) const STALL_VARIABLES: [&str; 5] = ["stall.since", "stall.minutes", "stall.running", "stall.queued", "stall.waits"];
pub(crate) const ANOMALY_VARIABLES: [&str; 5] = ["anomaly.kind", "anomaly.subject", "anomaly.count", "anomaly.usual", "anomaly.text"];
/// The prefixes a ticket's variables stand under.
pub(crate) const TASK_PREFIXES: [&str; 2] = ["ticket", "previous"];

/// Every plain variable an event can give a rule.
pub(crate) fn variable_names() -> impl Iterator<Item = String> {
    let events: [&[&str]; 8] = [
        &COMMENT_VARIABLES,
        &AGENT_VARIABLES,
        &UNBLOCKED_VARIABLES,
        &SPRINT_VARIABLES,
        &RELEASE_VARIABLES,
        &PLAN_VARIABLES,
        &STALL_VARIABLES,
        &ANOMALY_VARIABLES,
    ];
    let of_task = TASK_PREFIXES.into_iter().flat_map(|prefix| TASK_VARIABLES.map(|name| format!("{prefix}.{name}")));
    of_task.chain(events.into_iter().flatten().map(ToString::to_string))
}

/// Every list an event can give a rule, with the fields of its items.
pub(crate) fn list_names() -> impl Iterator<Item = (String, &'static [&'static str])> {
    let of_task = TASK_PREFIXES.into_iter().flat_map(|prefix| TASK_LISTS.map(|(name, fields)| (format!("{prefix}.{name}"), fields)));
    of_task.chain([(UNBLOCKED_LIST.0.to_string(), UNBLOCKED_LIST.1)])
}

/// A list variable as written, such as `ticket.comments[-1].text`.
pub(crate) struct ListKey<'a> {
    pub(crate) list: &'a str,
    pub(crate) selector: &'a str,
    pub(crate) field: Option<&'a str>,
}

/// What a [`ListKey`]'s selector picks.
pub(crate) enum Selection {
    All,
    Item(i64),
}

impl<'a> ListKey<'a> {
    pub(crate) fn parse(key: &'a str) -> Option<Self> {
        let (list, rest) = key.split_once('[')?;
        let (selector, rest) = rest.split_once(']')?;
        let field = if rest.is_empty() { None } else { Some(rest.strip_prefix('.')?) };
        Some(Self { list, selector: selector.trim(), field })
    }

    /// `None` for a selector that is neither `*` nor a number.
    pub(crate) fn selection(&self) -> Option<Selection> {
        if self.selector == "*" { Some(Selection::All) } else { self.selector.parse().ok().map(Selection::Item) }
    }
}

/// Context for expanding `${{...}}` template variables in automation config strings.
///
/// Scalars are looked up by key (`ticket.title`). Lists support a selector:
/// `ticket.tags[*]` joins all items with ", ", `ticket.comments[-1].text`
/// picks one item (negative indexes count from the end) and an optional
/// `.field` reads a field of each item (`ticket.references[*].link`).
#[derive(Default)]
pub struct TemplateContext {
    vars: HashMap<String, String>,
    lists: HashMap<String, Vec<ListItem>>,
    /// Custom fields per prefix (`ticket`, `previous`), looked up in any case.
    custom_fields: HashMap<String, BTreeMap<String, String>>,
}

/// A prerequisite of an `unblocked` ticket: a local task or, as `repo:ID`,
/// one in another repo (DEV-388).
#[derive(Debug, Clone, PartialEq)]
pub struct Prerequisite {
    pub id: String,
    pub title: String,
    pub status: String,
}

impl From<&TaskDTO> for Prerequisite {
    fn from(task: &TaskDTO) -> Self {
        Self { id: task.id.clone(), title: task.title.clone(), status: task.status.to_string() }
    }
}

impl From<crate::services::external_tasks::ExternalTask> for Prerequisite {
    fn from(task: crate::services::external_tasks::ExternalTask) -> Self {
        Self { id: task.reference, title: task.title, status: task.status }
    }
}

/// One list item: its plain value plus named fields (references, comments).
#[derive(Default, Clone)]
struct ListItem {
    value: String,
    fields: HashMap<&'static str, String>,
}

impl ListItem {
    fn plain(value: impl Into<String>) -> Self {
        Self { value: value.into(), fields: HashMap::new() }
    }
}

impl TemplateContext {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build context from a task (ticket fields).
    pub fn from_task(task: &TaskDTO) -> Self {
        let mut ctx = Self::new();
        ctx.populate_task_fields("ticket", task);
        ctx
    }

    /// Add previous field values (for updated/assigned events).
    pub fn with_previous(mut self, previous: Option<&TaskDTO>) -> Self {
        let Some(prev) = previous else {
            return self;
        };
        self.populate_task_fields("previous", prev);
        self
    }

    /// Populate template variables for a task under the given prefix.
    fn populate_task_fields(&mut self, prefix: &str, task: &TaskDTO) {
        self.set(&format!("{prefix}.id"), &task.id);
        self.set(&format!("{prefix}.title"), &task.title);
        self.set(&format!("{prefix}.status"), &task.status.to_string());
        self.set(&format!("{prefix}.priority"), &task.priority.to_string());
        self.set(&format!("{prefix}.type"), &task.task_type.to_string());
        if let Some(ref v) = task.assignee {
            self.set(&format!("{prefix}.assignee"), v);
        }
        if let Some(ref v) = task.reporter {
            self.set(&format!("{prefix}.reporter"), v);
        }
        if let Some(ref v) = task.description {
            self.set(&format!("{prefix}.description"), v);
        }
        if let Some(ref v) = task.due_date {
            self.set(&format!("{prefix}.due_date"), v);
        }
        if let Some(ref v) = task.effort {
            self.set(&format!("{prefix}.effort"), v);
        }
        if !task.tags.is_empty() {
            self.set(&format!("{prefix}.tags"), &task.tags.join(","));
        }
        self.set(&format!("{prefix}.open_questions"), &crate::types::open_questions(&task.comments).len().to_string());
        let custom_fields = task.custom_fields.iter().map(|(key, value)| (key.clone(), custom_field_to_string(value))).collect();
        self.custom_fields.insert(prefix.to_string(), custom_fields);

        let plain = |values: &[String]| values.iter().cloned().map(ListItem::plain).collect();
        self.lists.insert(format!("{prefix}.tags"), plain(&task.tags));
        self.lists.insert(format!("{prefix}.acceptance_criteria"), plain(&task.acceptance_criteria));
        self.lists.insert(format!("{prefix}.sprints"), task.sprints.iter().map(|id| ListItem::plain(id.to_string())).collect());
        self.lists.insert(format!("{prefix}.releases"), task.releases.iter().map(|id| ListItem::plain(id.to_string())).collect());
        let relationships = &task.relationships;
        for (name, values) in [
            ("depends_on", &relationships.depends_on),
            ("blocks", &relationships.blocks),
            ("related", &relationships.related),
            ("children", &relationships.children),
            ("fixes", &relationships.fixes),
        ] {
            self.lists.insert(format!("{prefix}.relationships.{name}"), plain(values));
        }
        if let Some(ref parent) = relationships.parent {
            self.set(&format!("{prefix}.relationships.parent"), parent);
        }
        if let Some(ref duplicate) = relationships.duplicate_of {
            self.set(&format!("{prefix}.relationships.duplicate_of"), duplicate);
        }
        self.lists.insert(
            format!("{prefix}.comments"),
            task.comments
                .iter()
                .filter(|comment| !comment.is_deleted())
                .map(|comment| {
                    let mut fields = HashMap::from([("text", comment.text.clone()), ("date", comment.date.clone())]);
                    if let Some(ref author) = comment.author {
                        fields.insert("author", author.clone());
                    }
                    ListItem { value: comment.text.clone(), fields }
                })
                .collect(),
        );
        self.lists.insert(
            format!("{prefix}.references"),
            task.references
                .iter()
                .map(|reference| {
                    let fields: HashMap<&'static str, String> = [
                        ("code", &reference.code),
                        ("link", &reference.link),
                        ("file", &reference.file),
                        ("attachment", &reference.attachment),
                        ("jira", &reference.jira),
                        ("github", &reference.github),
                    ]
                    .into_iter()
                    .filter_map(|(name, value)| value.clone().map(|value| (name, value)))
                    .collect();
                    let value = ["code", "link", "file", "attachment", "jira", "github"].iter().find_map(|name| fields.get(name).cloned()).unwrap_or_default();
                    ListItem { value, fields }
                })
                .collect(),
        );
    }

    /// The value for `key`: a scalar, or a list selection such as
    /// `ticket.references[*].link` or `ticket.comments[-1].text`.
    fn lookup(&self, key: &str) -> Option<String> {
        if let Some(value) = self.vars.get(key) {
            return Some(value.clone());
        }
        if let Some((prefix, name)) = key.split_once(".field:") {
            return crate::utils::custom_fields::find_value(self.custom_fields.get(prefix)?, name).cloned();
        }
        let key = ListKey::parse(key)?;
        let list = self.lists.get(key.list)?;
        let read = |item: &ListItem| match key.field {
            None => Some(item.value.clone()),
            Some(name) => item.fields.get(name).cloned(),
        };
        let index = match key.selection()? {
            Selection::All => return Some(list.iter().filter_map(read).collect::<Vec<_>>().join(", ")),
            Selection::Item(index) => index,
        };
        let position = if index < 0 { list.len().checked_sub(index.unsigned_abs() as usize)? } else { index as usize };
        list.get(position).and_then(read)
    }

    /// Add agent/job context variables.
    pub fn with_job(mut self, job: Option<&AutomationJobContext>) -> Self {
        let Some(job) = job else {
            return self;
        };
        self.set("agent.job_id", &job.job_id);
        self.set("agent.runner", &job.runner);
        if let Some(ref v) = job.agent {
            self.set("agent.profile", v);
        }
        if let Some(ref v) = job.worktree_path {
            self.set("agent.worktree_path", v);
        }
        if let Some(ref v) = job.worktree_branch {
            self.set("agent.worktree_branch", v);
        }
        if let Some(ref v) = job.provider {
            self.set("agent.provider", v);
        }
        if let Some(ref usage) = job.usage {
            self.set("agent.usage", &usage.describe());
            if let Some(cost) = usage.cost_usd {
                self.set("agent.cost_usd", &format!("{cost:.4}"));
            }
            if let Some(tokens) = usage.input_tokens {
                self.set("agent.input_tokens", &tokens.to_string());
            }
            if let Some(tokens) = usage.output_tokens {
                self.set("agent.output_tokens", &tokens.to_string());
            }
            if let Some(turns) = usage.turns {
                self.set("agent.turns", &turns.to_string());
            }
        }
        self
    }

    /// Add the comment that triggered a `commented` event.
    pub fn with_comment(mut self, comment: Option<&crate::types::TaskComment>) -> Self {
        let Some(comment) = comment else {
            return self;
        };
        self.set("comment.text", &comment.text);
        if let Some(ref author) = comment.author {
            self.set("comment.author", author);
        }
        if let Some(ref answer) = comment.answer {
            self.set("comment.choice", &answer.choice.join(", "));
            if let Some(ref note) = answer.note {
                self.set("comment.note", note);
            }
        }
        if let Some(ref review) = comment.review {
            self.set("comment.review", &review.verdict);
            if let Some(ref commit) = review.commit {
                self.set("comment.commit", commit);
            }
        }
        self
    }

    /// Add the prerequisites an `unblocked` ticket waited for (DEV-385):
    /// `unblocked.by` reads "DEV-1 (Title), DEV-2 (Title)", `unblocked.ids`
    /// "DEV-1,DEV-2", and `unblocked.by[*].title` picks a field.
    pub fn with_unblocked(mut self, prerequisites: &[Prerequisite]) -> Self {
        if prerequisites.is_empty() {
            return self;
        }
        let items: Vec<ListItem> = prerequisites
            .iter()
            .map(|task| ListItem {
                value: format!("{} ({})", task.id, task.title),
                fields: HashMap::from([("id", task.id.clone()), ("title", task.title.clone()), ("status", task.status.clone())]),
            })
            .collect();
        self.set("unblocked.by", &items.iter().map(|item| item.value.as_str()).collect::<Vec<_>>().join(", "));
        self.set("unblocked.ids", &prerequisites.iter().map(|task| task.id.as_str()).collect::<Vec<_>>().join(","));
        self.lists.insert("unblocked.by".to_string(), items);
        self
    }

    /// Add one variable (for example `lotar.bin` in agent instructions).
    pub fn with_var(mut self, key: &str, value: &str) -> Self {
        self.set(key, value);
        self
    }

    fn set(&mut self, key: &str, value: &str) {
        self.vars.insert(key.to_string(), value.to_string());
    }

    /// Expand all `${{key}}` placeholders in `input`. Unknown keys expand to empty string.
    pub fn expand(&self, input: &str) -> String {
        self.expand_inner(input)
    }

    /// Expand a short-form `run` script without putting values into the
    /// script text (DEV-258). Each placeholder becomes a reference to an
    /// environment variable (`LOTAR_TEMPLATE_1`, ...) returned alongside the
    /// script, so the shell only ever sees values as data, never as code.
    ///
    /// The reference depends on the quoting at the placeholder:
    /// unquoted `"${V}"` (one word), inside double quotes `${V}`, and inside
    /// single quotes `${V}` left literal for a nested shell (`sh -c '...'`)
    /// to expand. Quoting values instead could not work: a value spliced
    /// into a quoted or nested script is parsed again as code.
    pub fn expand_for_shell(&self, input: &str) -> ShellExpansion {
        Self::expand_shell_with(input, |key| self.lookup(key))
    }

    fn expand_shell_with(input: &str, mut lookup: impl FnMut(&str) -> Option<String>) -> ShellExpansion {
        #[derive(Clone, Copy, PartialEq)]
        enum Quote {
            None,
            Single,
            Double,
        }
        let mut script = String::with_capacity(input.len());
        let mut env: Vec<(String, String)> = Vec::new();
        let mut keys: Vec<String> = Vec::new();
        let mut quote = Quote::None;
        let mut rest = input;
        while let Some(ch) = rest.chars().next() {
            if rest.starts_with("${{")
                && let Some(end) = rest[3..].find("}}")
            {
                let key = rest[3..3 + end].trim().to_string();
                rest = &rest[3 + end + 2..];
                let Some(value) = lookup(&key) else {
                    continue; // Unknown key → empty string
                };
                let index = match keys.iter().position(|k| *k == key) {
                    Some(index) => index,
                    None => {
                        keys.push(key);
                        env.push((format!("LOTAR_TEMPLATE_{}", keys.len()), value));
                        keys.len() - 1
                    }
                };
                let name = &env[index].0;
                match quote {
                    Quote::None => {
                        script.push_str("\"${");
                        script.push_str(name);
                        script.push_str("}\"");
                    }
                    Quote::Single | Quote::Double => {
                        script.push_str("${");
                        script.push_str(name);
                        script.push('}');
                    }
                }
                continue;
            }
            script.push(ch);
            rest = &rest[ch.len_utf8()..];
            match (quote, ch) {
                (Quote::None, '\'') => quote = Quote::Single,
                (Quote::None, '"') => quote = Quote::Double,
                (Quote::Single, '\'') | (Quote::Double, '"') => quote = Quote::None,
                (Quote::None | Quote::Double, '\\') => {
                    // A backslash escapes the next character.
                    if let Some(next) = rest.chars().next() {
                        script.push(next);
                        rest = &rest[next.len_utf8()..];
                    }
                }
                _ => {}
            }
        }
        ShellExpansion { script, env }
    }

    /// Preview expansion (DEV-118): like `expand`, but placeholders that only
    /// exist during a real event (`previous.*`, `comment.*`, `agent.*`,
    /// `unblocked.*`) and
    /// are not in this context stay literal and are reported in `unresolved`
    /// instead of silently expanding to an empty string.
    pub fn expand_preview(&self, input: &str, unresolved: &mut Vec<String>) -> String {
        let mut result = String::with_capacity(input.len());
        let mut rest = input;
        while let Some(start) = rest.find("${{") {
            result.push_str(&rest[..start]);
            let after_open = &rest[start + 3..];
            let Some(end) = after_open.find("}}") else {
                result.push_str("${{");
                rest = after_open;
                continue;
            };
            let key = after_open[..end].trim();
            if let Some(value) = self.lookup(key) {
                result.push_str(&value);
            } else if is_event_only_key(key) {
                result.push_str(&rest[start..start + 3 + end + 2]);
                if !unresolved.iter().any(|k| k == key) {
                    unresolved.push(key.to_string());
                }
            }
            rest = &after_open[end + 2..];
        }
        result.push_str(rest);
        result
    }

    /// Like [`Self::expand`], but `${{ticket.*}}` placeholders stay as they
    /// are: a queued job's prompt fills them in with [`Self::expand_ticket_only`]
    /// when it starts, from the ticket as it is then (DEV-843).
    pub fn expand_keeping_ticket(&self, input: &str) -> String {
        replace_placeholders(input, |key, placeholder| if is_ticket_key(key) { Some(placeholder.to_string()) } else { self.lookup(key) })
    }

    /// Fill in only the `${{ticket.*}}` placeholders; any other stays as
    /// written. Used on a job's prompt when it starts (DEV-843).
    pub fn expand_ticket_only(&self, input: &str) -> String {
        replace_placeholders(input, |key, placeholder| if is_ticket_key(key) { self.lookup(key) } else { Some(placeholder.to_string()) })
    }

    fn expand_inner(&self, input: &str) -> String {
        replace_placeholders(input, |key, _| self.lookup(key))
    }
}

/// The variables [`TemplateContext::expand`] looks up in `input`.
pub(crate) fn variables_in(input: &str) -> Vec<String> {
    let mut keys = Vec::new();
    replace_placeholders(input, |key, _| {
        keys.push(key.to_string());
        None
    });
    keys
}

/// The variables [`TemplateContext::expand_for_shell`] looks up in `script`.
pub(crate) fn variables_in_shell(script: &str) -> Vec<String> {
    let mut keys = Vec::new();
    TemplateContext::expand_shell_with(script, |key| {
        keys.push(key.to_string());
        None
    });
    keys
}

fn is_ticket_key(key: &str) -> bool {
    key.starts_with("ticket.")
}

/// Replace each `${{key}}` in `input` with what `value` returns for the
/// trimmed key and the whole placeholder; `None` drops the placeholder.
fn replace_placeholders(input: &str, mut value: impl FnMut(&str, &str) -> Option<String>) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("${{") {
        result.push_str(&rest[..start]);
        let after_open = &rest[start + 3..];
        if let Some(end) = after_open.find("}}") {
            let key = after_open[..end].trim();
            if let Some(value) = value(key, &rest[start..start + 3 + end + 2]) {
                result.push_str(&value);
            }
            rest = &after_open[end + 2..];
        } else {
            // No closing `}}` — output the literal `${{` and move on
            result.push_str("${{");
            rest = after_open;
        }
    }
    result.push_str(rest);
    result
}

/// A short-form `run` script plus the environment variables its template
/// placeholders refer to (see [`TemplateContext::expand_for_shell`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellExpansion {
    pub script: String,
    pub env: Vec<(String, String)>,
}

fn custom_field_to_string(value: &crate::types::CustomFieldValue) -> String {
    match value {
        serde_yaml_ng::Value::String(v) => v.clone(),
        serde_yaml_ng::Value::Bool(v) => v.to_string(),
        serde_yaml_ng::Value::Number(v) => v.to_string(),
        serde_yaml_ng::Value::Null => String::new(),
        other => serde_yaml_ng::to_string(other).unwrap_or_default().trim().to_string(),
    }
}

/// Template keys provided by the triggering event rather than the task.
fn is_event_only_key(key: &str) -> bool {
    ["previous.", "comment.", "agent.", "unblocked.", "sprint.", "release.", "plan.", "stall.", "anomaly."].iter().any(|prefix| key.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task_with_lists() -> TaskDTO {
        serde_json::from_value(serde_json::json!({
            "id": "WEB-7",
            "title": "Lists",
            "status": "Todo",
            "priority": "Medium",
            "task_type": "Feature",
            "created": "now",
            "modified": "now",
            "tags": ["ui", "agents"],
            "acceptance_criteria": ["Shows the cost", "Works offline"],
            "relationships": { "depends_on": ["WEB-1", "WEB-2"], "parent": "WEB-0" },
            "comments": [
                { "date": "2026-10-01", "text": "First" },
                { "date": "2026-10-02", "author": "mallox", "text": "Latest note" }
            ],
            "references": [
                { "link": "https://example.com/spec" },
                { "code": "src/app.rs#L10" },
                { "link": "https://example.com/design" }
            ],
            "sprints": [3]
        }))
        .expect("task json")
    }

    #[test]
    fn lists_expand_with_selectors() {
        let ctx = TemplateContext::from_task(&task_with_lists());
        assert_eq!(ctx.expand("${{ticket.tags[*]}}"), "ui, agents");
        assert_eq!(ctx.expand("${{ticket.tags[0]}}"), "ui");
        assert_eq!(ctx.expand("${{ticket.tags}}"), "ui,agents", "scalar form unchanged");
        assert_eq!(ctx.expand("${{ticket.references[*].link}}"), "https://example.com/spec, https://example.com/design");
        assert_eq!(ctx.expand("${{ticket.references[*]}}"), "https://example.com/spec, src/app.rs#L10, https://example.com/design");
        assert_eq!(ctx.expand("${{ticket.references[1].code}}"), "src/app.rs#L10");
        assert_eq!(ctx.expand("${{ticket.comments[-1].text}}"), "Latest note");
        assert_eq!(ctx.expand("${{ticket.comments[-1].date}}"), "2026-10-02");
        assert_eq!(ctx.expand("${{ticket.comments[-1].author}}"), "mallox");
        assert_eq!(ctx.expand("${{ticket.comments[0].author}}"), "");
        assert_eq!(ctx.expand("${{ticket.relationships.depends_on[*]}}"), "WEB-1, WEB-2");
        assert_eq!(ctx.expand("${{ticket.relationships.parent}}"), "WEB-0");
        assert_eq!(ctx.expand("${{ticket.acceptance_criteria[*]}}"), "Shows the cost, Works offline");
        assert_eq!(ctx.expand("${{ticket.sprints[*]}}"), "3");
        // Out of range, unknown fields and malformed selectors expand to nothing.
        assert_eq!(ctx.expand("[${{ticket.tags[5]}}]"), "[]");
        assert_eq!(ctx.expand("[${{ticket.comments[-9].text}}]"), "[]");
        assert_eq!(ctx.expand("[${{ticket.references[0].nope}}]"), "[]");
        assert_eq!(ctx.expand("[${{ticket.tags[x]}}]"), "[]");
        // Shell expansion passes the joined value as one variable.
        let shell = ctx.expand_for_shell("echo ${{ticket.tags[*]}}");
        assert_eq!(shell.script, "echo \"${LOTAR_TEMPLATE_1}\"");
        assert_eq!(shell.env, vec![("LOTAR_TEMPLATE_1".to_string(), "ui, agents".to_string())]);
    }

    #[test]
    fn job_usage_is_available_to_templates() {
        let job = AutomationJobContext {
            job_id: "job-1".to_string(),
            runner: "claude".to_string(),
            agent: Some("implement".to_string()),
            worktree_path: None,
            worktree_branch: None,
            usage: Some(crate::api_types::AgentJobUsage {
                input_tokens: Some(1200),
                output_tokens: Some(300),
                cost_usd: Some(0.0123),
                turns: Some(3),
                ..Default::default()
            }),
            assignee_at_start: None,
            error: None,
            provider: None,
            pause: None,
        };
        let ctx = TemplateContext::new().with_job(Some(&job));
        assert_eq!(ctx.expand("${{agent.cost_usd}} / ${{agent.input_tokens}} / ${{agent.output_tokens}} / ${{agent.turns}}"), "0.0123 / 1200 / 300 / 3");
        assert_eq!(ctx.expand("${{agent.usage}}"), "1,200 tokens in, 300 out · $0.0123 · 3 turns");
    }

    /// DEV-2382: the names rule files are checked against are the ones the expansion knows.
    #[test]
    fn the_name_tables_match_what_the_expansion_provides() {
        use std::collections::BTreeSet;
        let mut task = serde_json::to_value(task_with_lists()).unwrap();
        for field in ["assignee", "reporter", "description", "due_date", "effort"] {
            task[field] = "x".into();
        }
        task["relationships"]["duplicate_of"] = "WEB-9".into();
        let reference = ["code", "link", "file", "attachment", "jira", "github"].map(|name| (name.to_string(), serde_json::Value::from("x")));
        task["references"] = vec![serde_json::Value::Object(reference.into_iter().collect())].into();
        let task: TaskDTO = serde_json::from_value(task).unwrap();
        let job = AutomationJobContext {
            job_id: "job-1".to_string(),
            runner: "claude".to_string(),
            agent: Some("fix".to_string()),
            worktree_path: Some("/w".to_string()),
            worktree_branch: Some("b".to_string()),
            usage: Some(crate::api_types::AgentJobUsage {
                input_tokens: Some(1),
                output_tokens: Some(1),
                cost_usd: Some(1.0),
                turns: Some(1),
                ..Default::default()
            }),
            assignee_at_start: Some("x".to_string()),
            error: Some("x".to_string()),
            provider: Some("claude".to_string()),
            pause: Some("disk".to_string()),
        };
        let comment: crate::types::TaskComment = serde_json::from_value(serde_json::json!({
            "date": "2026-10-01", "author": "ann", "text": "x",
            "answer": { "to": "1", "choice": ["a"], "note": "n" },
            "review": { "verdict": "pass", "commit": "abc" }
        }))
        .unwrap();
        let prerequisite = Prerequisite { id: "WEB-1".to_string(), title: "One".to_string(), status: "Done".to_string() };
        let ctx =
            TemplateContext::from_task(&task).with_previous(Some(&task)).with_job(Some(&job)).with_comment(Some(&comment)).with_unblocked(&[prerequisite]);

        // The events with values of their own take their names from the tables.
        let own = |name: &String| ["sprint.", "release.", "plan.", "stall.", "anomaly."].iter().any(|prefix| name.starts_with(prefix));
        let known: BTreeSet<String> = variable_names().filter(|name| !own(name)).collect();
        assert_eq!(known, ctx.vars.keys().cloned().collect());

        let known: BTreeMap<String, BTreeSet<&str>> = list_names().map(|(name, fields)| (name, fields.iter().copied().collect())).collect();
        let provided = ctx.lists.iter().map(|(name, items)| (name.clone(), items.iter().flat_map(|item| item.fields.keys().copied()).collect()));
        assert_eq!(known, provided.collect());
    }

    #[test]
    fn a_preview_keeps_every_event_value_unexpanded() {
        let ctx = TemplateContext::from_task(&task_with_lists());
        for name in variable_names().filter(|name| !name.starts_with("ticket.")) {
            let mut unresolved = Vec::new();
            let text = format!("${{{{{name}}}}}");
            assert_eq!(ctx.expand_preview(&text, &mut unresolved), text);
            assert_eq!(unresolved, [name]);
        }
    }

    #[test]
    fn expand_basic_variables() {
        let mut ctx = TemplateContext::new();
        ctx.set("ticket.id", "PROJ-1");
        ctx.set("ticket.title", "Fix bug");
        assert_eq!(ctx.expand("Working on ${{ticket.id}}: ${{ticket.title}}"), "Working on PROJ-1: Fix bug");
    }

    /// DEV-843, DEV-845: event values fill in when the rule fires, ticket
    /// values when the job starts; a filled-in value isn't expanded again.
    #[test]
    fn a_queued_job_prompt_fills_ticket_values_when_the_job_starts() {
        let mut ctx = TemplateContext::new();
        ctx.set("ticket.id", "PROJ-1");
        ctx.set("ticket.title", "first");
        ctx.set("comment.text", "see ${{agent.job_id}} and ${{ticket.title}}");
        let queued = ctx.expand_keeping_ticket("Commit \"${{ticket.id}} ${{ ticket.title }}\": ${{comment.text}} ${{unknown}}${{ticket.id");
        assert_eq!(queued, "Commit \"${{ticket.id}} ${{ ticket.title }}\": see ${{agent.job_id}} and ${{ticket.title}} ${{ticket.id");
        let mut now = TemplateContext::new();
        now.set("ticket.id", "PROJ-1");
        now.set("ticket.title", "Real ${{ticket.id}} title");
        assert_eq!(
            now.expand_ticket_only(&queued),
            "Commit \"PROJ-1 Real ${{ticket.id}} title\": see ${{agent.job_id}} and Real ${{ticket.id}} title ${{ticket.id"
        );
        assert_eq!(now.expand_ticket_only("Keep ${{agent.job_id}}"), "Keep ${{agent.job_id}}");
    }

    #[test]
    fn expand_unknown_variable_to_empty() {
        let ctx = TemplateContext::new();
        assert_eq!(ctx.expand("before ${{unknown.var}} after"), "before  after");
    }

    #[test]
    fn expand_no_placeholders() {
        let ctx = TemplateContext::new();
        assert_eq!(ctx.expand("plain text"), "plain text");
    }

    #[test]
    fn expand_unclosed_placeholder() {
        let ctx = TemplateContext::new();
        assert_eq!(ctx.expand("text ${{ no close"), "text ${{ no close");
    }

    #[test]
    fn expand_whitespace_in_key() {
        let mut ctx = TemplateContext::new();
        ctx.set("ticket.id", "PROJ-1");
        assert_eq!(ctx.expand("${{ ticket.id }}"), "PROJ-1");
    }

    #[test]
    fn expand_multiple_same_variable() {
        let mut ctx = TemplateContext::new();
        ctx.set("ticket.id", "X-1");
        assert_eq!(ctx.expand("${{ticket.id}} and ${{ticket.id}}"), "X-1 and X-1");
    }

    #[test]
    fn shell_expansion_never_puts_values_in_the_script() {
        let mut ctx = TemplateContext::new();
        ctx.set("ticket.title", "Hello $(touch INJECTED) '; echo x #");
        ctx.set("ticket.id", "X-1");
        let unquoted = ctx.expand_for_shell("echo ${{ticket.title}} ${{ticket.id}} ${{ticket.title}}");
        assert_eq!(unquoted.script, "echo \"${LOTAR_TEMPLATE_1}\" \"${LOTAR_TEMPLATE_2}\" \"${LOTAR_TEMPLATE_1}\"");
        assert_eq!(unquoted.env.len(), 2, "one variable per distinct key");
        assert!(!unquoted.script.contains("touch"));

        let double = ctx.expand_for_shell("echo \"New: ${{ticket.title}}\"");
        assert_eq!(double.script, "echo \"New: ${LOTAR_TEMPLATE_1}\"");

        let nested = ctx.expand_for_shell("sh -c 'echo New task: ${{ticket.title}} >> log'");
        assert_eq!(nested.script, "sh -c 'echo New task: ${LOTAR_TEMPLATE_1} >> log'");

        let escaped = ctx.expand_for_shell("echo \\' ${{ticket.id}}");
        assert_eq!(escaped.script, "echo \\' \"${LOTAR_TEMPLATE_1}\"");
    }

    #[test]
    fn shell_expansion_unknown_keys_stay_empty() {
        let ctx = TemplateContext::new();
        let shell = ctx.expand_for_shell("echo ${{unknown}}");
        assert_eq!(shell.script, "echo ");
        assert!(shell.env.is_empty());
    }
}
