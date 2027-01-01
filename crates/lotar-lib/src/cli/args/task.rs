use crate::types::ReferenceKind;
use clap::{Args, Subcommand, ValueEnum};
use serde::Deserialize;
use serde::de::{Deserializer, Error as DeError};
use serde_json::Value as JsonValue;
use std::collections::BTreeSet;

use super::common::parse_key_value;
use crate::utils::tags::split_tag_list;

pub(super) fn parse_positive_usize(s: &str) -> Result<usize, String> {
    let parsed: usize = s.parse().map_err(|_| format!("Invalid number: '{}'", s))?;
    if parsed == 0 {
        return Err("Value must be >= 1".to_string());
    }
    Ok(parsed)
}

/// Available fields for sorting tasks
#[derive(Clone, Debug, ValueEnum, Deserialize)]
pub enum SortField {
    Priority,
    DueDate,
    Created,
    Modified,
    Status,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum, Deserialize)]
pub enum RelationshipKind {
    #[value(alias = "depends_on")]
    DependsOn,
    Blocks,
    Related,
    Parent,
    Children,
    Fixes,
    #[value(alias = "duplicate_of")]
    DuplicateOf,
}

impl RelationshipKind {
    pub fn as_kebab(self) -> &'static str {
        match self {
            RelationshipKind::DependsOn => "depends-on",
            RelationshipKind::Blocks => "blocks",
            RelationshipKind::Related => "related",
            RelationshipKind::Parent => "parent",
            RelationshipKind::Children => "children",
            RelationshipKind::Fixes => "fixes",
            RelationshipKind::DuplicateOf => "duplicate-of",
        }
    }

    pub fn as_snake(self) -> &'static str {
        match self {
            RelationshipKind::DependsOn => "depends_on",
            RelationshipKind::Blocks => "blocks",
            RelationshipKind::Related => "related",
            RelationshipKind::Parent => "parent",
            RelationshipKind::Children => "children",
            RelationshipKind::Fixes => "fixes",
            RelationshipKind::DuplicateOf => "duplicate_of",
        }
    }
}

// Custom deserializer for fields: support {k:v}, ["k=v"], [["k","v"]]

fn deserialize_kv_pairs<'de, D>(deserializer: D) -> Result<Vec<(String, String)>, D::Error>
where
    D: Deserializer<'de>,
{
    let v: JsonValue = JsonValue::deserialize(deserializer)?;
    match v {
        JsonValue::Object(map) => Ok(map.into_iter().map(|(k, v)| (k, v.as_str().unwrap_or(&v.to_string()).to_string())).collect()),
        JsonValue::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                match item {
                    JsonValue::String(s) => {
                        if let Some((k, val)) = s.split_once('=') {
                            out.push((k.trim().to_string(), val.trim().to_string()));
                        } else {
                            return Err(DeError::custom(format!("Invalid key=value entry: {}", s)));
                        }
                    }
                    JsonValue::Array(two) if two.len() == 2 => {
                        let k = two[0].as_str().ok_or_else(|| DeError::custom("Expected [key, value] with strings"))?;
                        let val = two[1].as_str().ok_or_else(|| DeError::custom("Expected [key, value] with strings"))?;
                        out.push((k.to_string(), val.to_string()));
                    }
                    JsonValue::Object(o) => {
                        if o.len() != 1 {
                            return Err(DeError::custom("Object must contain exactly one key for pair"));
                        }
                        if let Some((k, v)) = o.into_iter().next() {
                            out.push((k, v.as_str().unwrap_or(&v.to_string()).to_string()));
                        } else {
                            return Err(DeError::custom("Object must contain exactly one key for pair"));
                        }
                    }
                    other => {
                        return Err(DeError::custom(format!("Unsupported fields entry type: {}", other)));
                    }
                }
            }
            Ok(out)
        }
        JsonValue::Null => Ok(Vec::new()),
        other => Err(DeError::custom(format!("Expected object or array for fields, got {}", other))),
    }
}

/// Relationships `add` stores in the write that creates the task, so the
/// `created` rules see them. IDs as `lotar task relationships add` takes
/// them: `DEV-12`, `12` in the task's project, `lotar:DEV-374` (or
/// `DEV-374`, when one registered repo has that project and this one doesn't)
/// for a task in another repo (depends-on, related and parent only).
#[derive(Args, Deserialize, Debug, Default)]
#[command(next_help_heading = "Relationships")]
pub struct AddRelationshipArgs {
    /// A task this one waits for (repeatable or comma-separated)
    #[arg(long, value_name = "ID")]
    #[serde(default)]
    pub depends_on: Vec<String>,

    /// A task this one blocks (repeatable or comma-separated)
    #[arg(long, value_name = "ID")]
    #[serde(default)]
    pub blocks: Vec<String>,

    /// A related task (repeatable or comma-separated)
    #[arg(long, value_name = "ID")]
    #[serde(default)]
    pub related: Vec<String>,

    /// The parent task
    #[arg(long, value_name = "ID", value_parser = parse_one_id)]
    #[serde(default)]
    pub parent: Option<String>,

    /// A task this one fixes (repeatable or comma-separated)
    #[arg(long, value_name = "ID")]
    #[serde(default)]
    pub fixes: Vec<String>,

    /// The task this one duplicates
    #[arg(long, value_name = "ID", value_parser = parse_one_id)]
    #[serde(default)]
    pub duplicate_of: Option<String>,
}

impl AddRelationshipArgs {
    /// Each ID of the comma lists as a value of its own.
    pub fn split_lists(mut self) -> Self {
        for ids in [&mut self.depends_on, &mut self.blocks, &mut self.related, &mut self.fixes] {
            *ids = split_ids(ids);
        }
        self
    }
}

/// The ticket IDs of values that may each be a comma list. A value without any
/// ID stays as given, so that it is refused like any other invalid ID.
pub fn split_ids(values: &[String]) -> Vec<String> {
    let mut ids = Vec::new();
    for value in values {
        let before = ids.len();
        ids.extend(split_tag_list(value).map(str::to_string));
        if ids.len() == before {
            ids.push(value.clone());
        }
    }
    ids
}

fn parse_one_id(value: &str) -> Result<String, String> {
    if value.contains(',') { Err("takes one ticket, not a list".into()) } else { Ok(value.to_string()) }
}

#[derive(Args, Deserialize, Debug)]
pub struct AddArgs {
    /// Task title
    pub title: String,

    /// Task type
    #[arg(long = "type", short = 't')]
    #[serde(alias = "type")]
    pub task_type: Option<String>,

    /// Priority level
    #[arg(long, short = 'P')]
    pub priority: Option<String>,

    /// Initial status (validated against project config)
    #[arg(long)]
    pub status: Option<String>,

    /// Reporter (username, email, or @directive like @me)
    #[arg(long, short = 'R')]
    pub reporter: Option<String>,

    /// Assignee (username, email, or @directive like @me)
    #[arg(long, short = 'a', alias = "assign")]
    pub assignee: Option<String>,

    /// Effort estimate (e.g., 2d, 5h, 1w)
    #[arg(long, short = 'E')]
    pub effort: Option<String>,

    /// Due date (YYYY-MM-DD or relative like 'tomorrow' or '-1d')
    #[arg(long, short = 'd')]
    #[serde(alias = "due_date")]
    pub due: Option<String>,

    /// Task description; `-` reads it from stdin
    #[arg(long, short = 'D', alias = "desc", allow_hyphen_values = true)]
    pub description: Option<String>,

    /// Tags (repeatable or comma-separated)
    #[arg(long = "tag", short = 'i')]
    #[serde(default)]
    pub tags: Vec<String>,

    /// Arbitrary properties (format: key=value)
    #[arg(long = "field", short = 'F', value_parser = parse_key_value)]
    #[serde(default, deserialize_with = "deserialize_kv_pairs")]
    pub fields: Vec<(String, String)>,

    /// Report a problem once: a stable key for it. An open ticket with the
    /// key gets a comment instead, one in `issue.wont_do_states` suppresses
    /// the report, a done one gets a new related ticket
    #[arg(long, value_name = "KEY")]
    #[serde(default)]
    pub finding: Option<String>,

    /// With --finding and no open ticket for the key: add the report to the
    /// project's open ticket of this bundle created today (for example
    /// `health`), or start one
    #[arg(long, value_name = "NAME", requires = "finding")]
    #[serde(default)]
    pub bundle: Option<String>,

    /// Preview without writing
    #[arg(long, short = 'n')]
    #[serde(default)]
    pub dry_run: bool,

    /// Explain defaults and choices
    #[arg(long, short = 'e')]
    #[serde(default)]
    pub explain: bool,

    /// Links stored with the new task (DEV-494)
    #[command(flatten)]
    #[serde(flatten)]
    pub relationships: AddRelationshipArgs,
}

/// Question and answer comments (DEV-488), review comments (DEV-489), and
/// editing, deleting and restoring a comment (DEV-809).
#[derive(Args, Debug, Clone, Default)]
pub struct CommentAskArgs {
    /// Ask this question; the owner answers by choosing an --option. A comment text given with it is saved as its own comment before the question, with --commit, --dropped, --check and --next.
    #[arg(long, value_name = "QUESTION", conflicts_with = "answer")]
    pub question: Option<String>,
    /// An option of the --question as "<key>: <label>" (repeatable)
    #[arg(long = "option", value_name = "KEY: LABEL", requires = "question")]
    pub options: Vec<String>,
    /// A field an option sets when chosen, as "<key>:<field>=<value>" (repeatable); fields: status, assignee, reporter, priority, type, due_date, effort, tags
    #[arg(long = "set", value_name = "KEY:FIELD=VALUE", requires = "question")]
    pub sets: Vec<String>,
    /// The option key the question recommends
    #[arg(long, value_name = "KEY", requires = "question")]
    pub recommend: Option<String>,
    /// Several options may be chosen
    #[arg(long, requires = "question")]
    pub multiple: bool,
    /// Only the options are answers, no free text
    #[arg(long = "no-other", requires = "question")]
    pub no_other: bool,
    /// Answer a question with option keys (comma-separated); without a key, the comment text is a free-text answer. The comment text is a note.
    #[arg(long, value_name = "KEYS", num_args = 0..=1, default_missing_value = "")]
    pub answer: Option<String>,
    /// The question to answer: its date (or a unique start of it); default: the last open question
    #[arg(long, value_name = "DATE", requires = "answer")]
    pub to: Option<String>,
    /// The --answer is relayed: where the answerer gave it, e.g. an inbox ticket or thread (DEV-1444)
    #[arg(long, value_name = "SOURCE", requires = "answer")]
    pub via: Option<String>,
    /// The --answer is relayed: who passed it on, e.g. the agent posting it (DEV-1444)
    #[arg(long = "relayed-by", value_name = "NAME", requires = "answer")]
    pub relayed_by: Option<String>,
    /// Report a review's verdict: pass or block (DEV-489). The comment text is the summary.
    #[arg(long, value_name = "VERDICT", value_parser = ["pass", "block"], conflicts_with_all = ["question", "answer"])]
    pub review: Option<String>,
    /// The commit the --review looked at
    #[arg(skip)]
    pub commit: Option<String>,
    /// A finding of the --review as "[<file>[:<line>]: ]<summary>" (repeatable)
    #[arg(long = "finding", value_name = "FINDING", requires = "review")]
    pub findings: Vec<String>,
    /// A blocking finding of the --review, written as --finding (repeatable)
    #[arg(long = "blocker", value_name = "FINDING", requires = "review")]
    pub blockers: Vec<String>,
    /// Replace the text of comment N (1-based, as listed) or of the comment with this date; the comment text is the new text
    #[arg(long, value_name = "N|DATE", conflicts_with_all = ["question", "answer", "review", "delete", "restore", "deleted"])]
    pub edit: Option<String>,
    /// Delete comment N or the comment with this date (DEV-809). It stays in the file and history and can be restored; a deleted question is withdrawn.
    #[arg(long, value_name = "N|DATE", conflicts_with_all = ["question", "answer", "review", "restore", "deleted"])]
    pub delete: Option<String>,
    /// Restore deleted comment N or the deleted comment with this date
    #[arg(long, value_name = "N|DATE", conflicts_with_all = ["question", "answer", "review", "deleted"])]
    pub restore: Option<String>,
    /// List deleted comments too, marked [deleted]
    #[arg(long)]
    pub deleted: bool,
}

#[derive(Subcommand)]
pub enum TaskAction {
    /// View or update effort for a task
    Effort(TaskEffortArgs),

    /// Add a new task
    Add(TaskAddArgs),
    /// List tasks (with optional filters)
    List(TaskSearchArgs),
    /// Show one or more tasks with all their details
    #[command(alias = "view")]
    Show(TaskShowArgs),
    /// Edit an existing task
    #[command(alias = "update")]
    Edit(TaskEditArgs),
    /// Change task status
    Status(TaskStatusArgs),
    /// Change task priority
    Priority {
        /// Task ID (with or without project prefix)
        id: String,
        /// New priority (must be valid for project). If omitted, shows current priority.
        priority: Option<String>,
    },
    /// Change task assignee
    Assignee {
        /// Task ID (with or without project prefix)
        id: String,
        /// New assignee; an empty value clears it. If omitted, shows current assignee.
        assignee: Option<String>,
    },
    /// Change task due date
    DueDate {
        /// Task ID (with or without project prefix)
        id: String,
        /// New due date (YYYY-MM-DD or relative like 'tomorrow' or '-1d'). If omitted, shows current due date.
        due_date: Option<String>,
    },
    /// Show relationships for a task
    Relationships(TaskRelationshipsArgs),
    /// Delete a task
    Delete(TaskDeleteArgs),

    /// Restore a soft-deleted task
    Restore(TaskRestoreArgs),

    /// Move tasks into the project's @archive folder (read-only until unarchived)
    Archive(TaskArchiveArgs),

    /// Move archived tasks back out of @archive
    Unarchive(TaskArchiveArgs),

    /// Move tasks to another project; old IDs keep working as redirects
    Move(TaskMoveArgs),

    /// Give one copy of a task number stored twice the next free number
    Renumber(TaskRenumberArgs),

    /// Show git history for a task file (read-only)
    History {
        /// Task ID (with or without project prefix)
        id: String,
        /// Limit number of commits
        #[arg(long, short = 'L', default_value = "20", value_parser = parse_positive_usize)]
        limit: usize,
    },

    /// Show what happened on a task: changes, comments, commits and agent jobs, oldest first
    Timeline {
        /// Task ID (with or without project prefix)
        id: String,
        /// Include each agent job's whole thread
        #[arg(long)]
        threads: bool,
        /// Print only the newest N events of any kind, each in full
        #[arg(long, value_name = "N", value_parser = parse_positive_usize)]
        last: Option<usize>,
    },

    /// Show per-field change history derived from git snapshots
    #[command(alias = "history-field")]
    HistoryByField {
        /// Field to trace (status|priority|assignee|tags)
        #[arg(value_enum)]
        field: HistoryField,
        /// Task ID (with or without project prefix)
        id: String,
        /// Limit number of changes (default 20)
        #[arg(long, short = 'L', default_value = "20", value_parser = parse_positive_usize)]
        limit: usize,
    },

    /// Show raw diff patch for the latest or given commit touching the task
    Diff {
        /// Task ID (with or without project prefix)
        id: String,
        /// Specific commit SHA to show (default: latest for this file)
        #[arg(long)]
        commit: Option<String>,
        /// Show structured field-level diff instead of raw patch
        #[arg(long, default_value_t = false)]
        fields: bool,
    },

    /// Show the file snapshot at a specific commit
    At {
        /// Task ID (with or without project prefix)
        id: String,
        /// Commit SHA (or ref) to load
        commit: String,
    },

    /// Add or list comments for a task
    Comment {
        /// Task ID (with or without project prefix)
        id: String,
        /// Comment text (optional if using -m or -F)
        text: Option<String>,
        /// Comment message (useful for shell-safe multi-word input)
        #[arg(short = 'm', long = "message", allow_hyphen_values = true)]
        message: Option<String>,
        /// Read comment text from file
        #[arg(short = 'F', long = "file")]
        file: Option<String>,
        /// Preview the comment without saving
        #[arg(long, short = 'n')]
        dry_run: bool,
        /// Explain how comments are persisted
        #[arg(long, short = 'e')]
        explain: bool,
        #[command(flatten)]
        ask: CommentAskArgs,
        #[command(flatten)]
        report: CommentReportArgs,
    },

    /// List, add or remove references for a task
    #[command(alias = "references")]
    Reference(TaskReferenceArgs),
}

/// A hand-off report on a new comment (DEV-490); the text stays the summary.
#[derive(Args, Deserialize, Debug, Default)]
pub struct CommentReportArgs {
    /// A commit of the hand-off: "<sha>: <what it is>" (repeatable)
    #[arg(long = "commit", value_name = "SHA[: WHAT]", value_parser = parse_report_commit)]
    pub commits: Vec<crate::types::ReportCommit>,
    /// A commit dropped on purpose, e.g. one a review blocked: "<sha>: <why>" (repeatable).
    /// Whether the ticket's work is on main skips it.
    #[arg(long = "dropped", value_name = "SHA[: WHY]", value_parser = parse_report_commit)]
    pub dropped: Vec<crate::types::ReportCommit>,
    /// A check and its result: "<command>=passed|failed|not_run[: reason]" (repeatable).
    /// `pass`, `fail` and `not run` work too, and so does a colon before the exact result.
    #[arg(long = "check", value_name = "CMD=RESULT[: REASON]", value_parser = parse_report_check)]
    pub checks: Vec<crate::types::ReportCheck>,
    /// The next step (repeatable; several are saved as one text, joined with "; ")
    #[arg(long = "next", value_name = "STEP", allow_hyphen_values = true)]
    pub next: Vec<String>,
}

impl CommentReportArgs {
    pub fn into_report(self) -> Option<crate::types::CommentReport> {
        let steps: Vec<&str> = self.next.iter().map(|step| step.trim()).filter(|step| !step.is_empty()).collect();
        let next = Some(steps.join("; ")).filter(|next| !next.is_empty());
        let report = crate::types::CommentReport { commits: self.commits, dropped: self.dropped, checks: self.checks, next, extra: Default::default() };
        if report.is_empty() { None } else { Some(report) }
    }
}

fn parse_report_commit(s: &str) -> Result<crate::types::ReportCommit, String> {
    let (hash, what) = match s.split_once(':') {
        Some((hash, what)) => (hash, Some(what.trim().to_string()).filter(|w| !w.is_empty())),
        None => (s, None),
    };
    let hash = hash.trim();
    if hash.len() < 4 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("'{hash}' is not a commit hash; use \"<sha>: <what>\""));
    }
    Ok(crate::types::ReportCommit { hash: hash.to_string(), what, extra: Default::default() })
}

/// The command may hold `=` itself (`FOO=1 npm test=passed`), so the
/// result is the last `=` followed by a known result. The exact form
/// `<result>[: reason]` goes first, so a reason that holds a loosely worded
/// result (`x=passed: with --on=fail set`) stays a reason. Only without any
/// `=<result>` is a colon before the result read (DEV-2320).
fn parse_report_check(s: &str) -> Result<crate::types::ReportCheck, String> {
    let after_equals = [exact_check_result, loose_check_result].into_iter().find_map(|parse_result| {
        s.rmatch_indices('=').find_map(|(index, _)| {
            let command = s[..index].trim();
            parse_result(&s[index + 1..]).filter(|_| !command.is_empty()).map(|(result, reason)| (command, result, reason))
        })
    });
    if let Some((command, result, reason)) = after_equals.or_else(|| colon_check_result(s)) {
        let reason = Some(reason.trim().to_string()).filter(|r| !r.is_empty());
        return Ok(crate::types::ReportCheck { command: command.to_string(), result: result.to_string(), reason, extra: Default::default() });
    }
    Err(format!("'{s}' needs \"<command>=passed|failed|not_run[: reason]\""))
}

/// `<command>: <result>[: reason]` with the result spelled exactly. Two results
/// after colons could each be the one meant, so they give none.
fn colon_check_result(s: &str) -> Option<(&str, &'static str, &str)> {
    let mut found = s.match_indices(':').filter_map(|(index, _)| {
        let (word, reason) = s[index + 1..].split_once(':').unwrap_or((&s[index + 1..], ""));
        let result = crate::types::REPORT_CHECK_RESULTS.into_iter().find(|result| *result == word.trim())?;
        Some((s[..index].trim(), result, reason))
    });
    let only = found.next().filter(|(command, ..)| !command.is_empty())?;
    found.next().is_none().then_some(only)
}

/// `<result>[: reason]`, split into the stored result and the reason.
fn exact_check_result(text: &str) -> Option<(&'static str, &str)> {
    let (word, reason) = text.split_once(':').unwrap_or((text, ""));
    let word = word.trim().to_ascii_lowercase().replace('-', "_");
    crate::types::REPORT_CHECK_RESULTS.into_iter().find(|result| *result == word).map(|result| (result, reason))
}

/// A result as agents word it, `pass`, `fail` or `not run` too, with any text
/// after the whole word as the reason (DEV-1626).
fn loose_check_result(text: &str) -> Option<(&'static str, &str)> {
    const WORDS: [(&str, &str); 7] = [
        ("passed", "passed"),
        ("pass", "passed"),
        ("failed", "failed"),
        ("fail", "failed"),
        ("not_run", "not_run"),
        ("not-run", "not_run"),
        ("not run", "not_run"),
    ];
    let text = text.trim_start();
    WORDS.into_iter().find_map(|(word, result)| {
        let rest = text.get(word.len()..).filter(|_| text[..word.len()].eq_ignore_ascii_case(word))?;
        if rest.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '=')) {
            return None;
        }
        let rest = rest.strip_prefix('.').unwrap_or(rest).trim_start();
        Some((result, rest.strip_prefix([':', ';', ',']).unwrap_or(rest)))
    })
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskReferenceArgs {
    #[command(subcommand)]
    pub action: TaskReferenceAction,
}

#[derive(Subcommand, Deserialize, Debug)]
pub enum TaskReferenceAction {
    /// List a task's references, attachments with the path of their file
    List(TaskReferenceListArgs),
    /// Attach a reference to a task
    Add(TaskReferenceAddArgs),
    /// Detach a reference from a task
    Remove(TaskReferenceRemoveArgs),
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskReferenceListArgs {
    /// Task ID (with or without project prefix)
    pub id: String,
    /// Only references of this kind (repeatable, or comma-separated)
    #[arg(long = "kind", value_enum, ignore_case = true, value_delimiter = ',')]
    #[serde(default)]
    pub kinds: Vec<TaskReferenceKind>,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskReferenceKind {
    Link,
    File,
    Code,
    Attachment,
    Jira,
    Github,
}

impl TaskReferenceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::File => "file",
            Self::Code => "code",
            Self::Attachment => "attachment",
            Self::Jira => "jira",
            Self::Github => "github",
        }
    }
}

impl From<ReferenceKind> for TaskReferenceKind {
    fn from(kind: ReferenceKind) -> Self {
        match kind {
            ReferenceKind::Link => Self::Link,
            ReferenceKind::File => Self::File,
            ReferenceKind::Code => Self::Code,
            ReferenceKind::Attachment => Self::Attachment,
            ReferenceKind::Jira => Self::Jira,
            ReferenceKind::Github => Self::Github,
        }
    }
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskReferenceAddArgs {
    #[command(subcommand)]
    pub kind: TaskReferenceKindAdd,
}

#[derive(Subcommand, Deserialize, Debug)]
pub enum TaskReferenceKindAdd {
    /// Add a link reference (URL)
    Link {
        /// Task ID (with or without project prefix)
        id: String,
        /// The link's URL
        url: String,
    },
    /// Add a file reference (repo-relative path)
    File {
        /// Task ID (with or without project prefix)
        id: String,
        /// File path relative to the repository
        path: String,
    },
    /// Add a managed attachment reference (stored attachments blob name)
    Attachment {
        /// Task ID (with or without project prefix)
        id: String,
        /// Stored name of the attachment
        name: String,
    },
    /// Upload local files into the attachments store and attach them
    Upload {
        /// Task ID (with or without project prefix)
        id: String,
        /// Local files, attached in this order; if one can't be uploaded, none is
        #[arg(required = true, value_name = "FILE")]
        paths: Vec<String>,
        /// Stored name of an attachment the upload replaces: the upload takes its place and it is detached (repeatable; one file only)
        #[arg(long = "replace", value_name = "STORED_NAME")]
        #[serde(default)]
        replace: Vec<String>,
    },
    /// Add a code reference (e.g. src/lib.rs#10-12)
    Code {
        /// Task ID (with or without project prefix)
        id: String,
        /// File and lines, as PATH#LINE or PATH#LINE-LINE
        code: String,
    },
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskReferenceRemoveArgs {
    #[command(subcommand)]
    pub kind: TaskReferenceKindRemove,
}

#[derive(Subcommand, Deserialize, Debug)]
pub enum TaskReferenceKindRemove {
    /// Remove a link reference (URL)
    Link {
        /// Task ID (with or without project prefix)
        id: String,
        /// The link's URL
        url: String,
    },
    /// Remove a file reference (repo-relative path)
    File {
        /// Task ID (with or without project prefix)
        id: String,
        /// File path relative to the repository
        path: String,
    },
    /// Remove a managed attachment reference (stored attachments blob name)
    Attachment {
        /// Task ID (with or without project prefix)
        id: String,
        /// Stored name of the attachment
        name: String,
    },
    /// Remove a code reference (e.g. src/lib.rs#10-12)
    Code {
        /// Task ID (with or without project prefix)
        id: String,
        /// File and lines, as PATH#LINE or PATH#LINE-LINE
        code: String,
    },
}

#[derive(Args, Deserialize, Debug)]
#[command(args_conflicts_with_subcommands = true, arg_required_else_help = true)]
pub struct TaskRelationshipsArgs {
    /// Task ID (with or without project prefix)
    #[arg(value_parser = crate::cli::command_tip::parse_relationships_id)]
    pub id: Option<String>,

    /// Filter by relationship kind (repeat to include multiple)
    #[arg(long = "kind", value_enum, ignore_case = true, requires = "id")]
    #[serde(default)]
    pub kinds: Vec<RelationshipKind>,

    #[command(subcommand)]
    pub action: Option<TaskRelationshipsAction>,
}

#[derive(Subcommand, Deserialize, Debug)]
pub enum TaskRelationshipsAction {
    /// Check relationship integrity without changing files
    Check,
    /// Preview conservative repairs, or apply a revision-guarded preview
    Repair {
        /// Write the repairs; needs the preview's --expected-revision and the same --project and --issue-id
        #[arg(long, conflicts_with = "dry_run", requires = "expected_revision")]
        apply: bool,
        /// Preview the repairs without writing (default)
        #[arg(long, conflicts_with = "apply")]
        dry_run: bool,
        /// Revision the preview printed; --apply is refused when the tasks changed since
        #[arg(long, requires = "apply")]
        expected_revision: Option<String>,
        /// Select exact diagnostic IDs; omitted repairs all safe findings
        #[arg(long = "issue-id")]
        #[serde(default)]
        issue_ids: Vec<String>,
    },
    /// Read a bounded canonical relationship graph
    Graph {
        /// Task the graph starts from; omitted shows the whole project
        #[arg(long)]
        root: Option<String>,
        /// Links to follow from the root or the matching tasks (0-8)
        #[arg(long, default_value_t = 3)]
        depth: usize,
        /// Most tasks the graph holds; the result says when it was cut
        #[arg(long, default_value_t = 200, value_parser = parse_positive_usize)]
        max_nodes: usize,
        /// Canonical edge kinds (repeat); omitted includes every kind
        #[arg(long = "relationship-kind", value_parser = ["dependency", "hierarchy", "related", "fixes", "duplicate"])]
        #[serde(default)]
        relationship_kinds: Vec<String>,
        /// Whether to include tasks without links
        #[arg(long, action = clap::ArgAction::Set)]
        include_isolated: Option<bool>,
        /// Only tasks matching this query, in the web search syntax (e.g. 'status:todo tag:ui')
        #[arg(long = "filter", value_name = "QUERY", allow_hyphen_values = true)]
        #[serde(default)]
        filter: Vec<String>,
    },
    /// Add relationships relative to the source task, including their
    /// reciprocals: targets of one --kind, or link flags of any kinds.
    /// Several links are stored all or none
    Add {
        /// The task whose relationships change (with or without project prefix)
        id: String,
        /// Tasks to link with --kind (repeatable or comma-separated)
        #[arg(value_name = "TARGET")]
        #[serde(default)]
        targets: Vec<String>,
        /// Kind of the links to every TARGET
        #[arg(long, value_enum, ignore_case = true, required_unless_present = "AddRelationshipArgs")]
        kind: Option<RelationshipKind>,
        /// The parent or duplicate a single link replaces
        #[arg(long)]
        expected_current: Option<String>,
        #[command(flatten)]
        #[serde(default)]
        links: AddRelationshipArgs,
    },
    /// Remove a relationship and its reciprocal where applicable
    Remove {
        /// The task whose relationships change (with or without project prefix)
        id: String,
        /// The task at the other end
        target: String,
        /// Kind of the relationship to remove
        #[arg(long, value_enum, ignore_case = true)]
        kind: RelationshipKind,
    },
    /// Change a relationship field relative to the same source and target tasks
    Move {
        /// The task whose relationships change (with or without project prefix)
        id: String,
        /// The task at the other end
        target: String,
        /// Current kind of the relationship
        #[arg(long, value_enum, ignore_case = true)]
        from: RelationshipKind,
        /// New kind of the relationship
        #[arg(long, value_enum, ignore_case = true)]
        to: RelationshipKind,
        /// The parent or duplicate the change replaces
        #[arg(long)]
        expected_current: Option<String>,
    },
}

#[derive(Args, Debug)]
pub struct TaskEffortArgs {
    /// Task ID (with or without project prefix)
    pub id: String,
    /// New effort value (e.g., 2d, 5h, 1w). If omitted, shows current effort.
    pub effort: Option<String>,
    /// Clear effort value
    #[arg(long, conflicts_with = "effort")]
    pub clear: bool,
    /// Preview changes without saving
    #[arg(long)]
    pub dry_run: bool,
    /// Explain normalization and parsing
    #[arg(long)]
    pub explain: bool,
}

#[derive(Clone, Debug, ValueEnum)]
pub enum HistoryField {
    Status,
    Priority,
    Assignee,
    Tags,
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskAddArgs {
    /// Task title
    pub title: String,

    /// Task type
    #[arg(long = "type", short = 't')]
    #[serde(alias = "type")]
    pub task_type: Option<String>,

    /// Priority level
    #[arg(long, short = 'P')]
    pub priority: Option<String>,

    /// Initial status (validated against project config)
    #[arg(long)]
    pub status: Option<String>,

    /// Reporter (username, email, or @directive like @me)
    #[arg(long, short = 'R')]
    pub reporter: Option<String>,

    /// Assignee (username, email, or @directive like @me)
    #[arg(long, short = 'a', alias = "assign")]
    pub assignee: Option<String>,

    /// Effort estimate (e.g., 2d, 5h, 1w)
    #[arg(long, short = 'E')]
    pub effort: Option<String>,

    /// Due date (YYYY-MM-DD or relative like 'tomorrow' or '-1d')
    #[arg(long, short = 'd')]
    #[serde(alias = "due_date")]
    pub due: Option<String>,

    /// Task description; `-` reads it from stdin
    #[arg(long, short = 'D', alias = "desc", allow_hyphen_values = true)]
    pub description: Option<String>,

    /// Tags (repeatable or comma-separated)
    #[arg(long = "tag", short = 'i')]
    #[serde(default)]
    pub tags: Vec<String>,

    /// Custom fields
    #[arg(long = "field", short = 'F', value_parser = parse_key_value)]
    #[serde(default, deserialize_with = "deserialize_kv_pairs")]
    pub fields: Vec<(String, String)>,

    /// Report a problem once (see `lotar add --finding`)
    #[arg(long, value_name = "KEY")]
    #[serde(default)]
    pub finding: Option<String>,

    /// Add the finding to today's bundle (see `lotar add --bundle`)
    #[arg(long, value_name = "NAME", requires = "finding")]
    #[serde(default)]
    pub bundle: Option<String>,

    /// Links stored with the new task (DEV-494)
    #[command(flatten)]
    #[serde(flatten)]
    pub relationships: AddRelationshipArgs,
}

#[derive(Args, Debug)]
pub struct TaskShowArgs {
    /// Task IDs, with or without project prefix (repeatable or comma-separated)
    #[arg(required = true, value_name = "ID")]
    pub ids: Vec<String>,
    /// Each comment as one line, cut at 200 characters, and no history
    /// (DEV-884): the form agents read a ticket in. With --last, the newest N
    /// comments stay in full. More than 5 attachments are one line, and more
    /// than 5 attachment links in a text print as their captions; a line then
    /// names the commands for the names and the exact text
    #[arg(long, conflicts_with = "comment")]
    pub brief: bool,
    /// Print only these comments (the `#N` of `lotar show`) in full, as in 3,5-7.
    /// A range may run past the last comment: it fails only when it holds none.
    /// Takes one ID, without --brief or --last. More than 5 attachment links in
    /// a comment print as their captions, as with --brief
    #[arg(long, value_name = "N[,N-M...]", value_parser = parse_comment_numbers, conflicts_with = "last")]
    pub comment: Option<CommentNumbers>,
    /// Print only the newest N comments in full, of each ID; with --brief, the
    /// rest of the ticket too. More than 5 attachment links in a comment print
    /// as their captions, as with --brief
    #[arg(long, value_name = "N", value_parser = parse_positive_usize)]
    pub last: Option<usize>,
    /// Print only the title and the field lines (status, assignee, tags, dates,
    /// custom fields ...) and how many checkboxes of the description are ticked.
    /// With names, as in `--fields status,assignee`, only the title and those
    /// fields, one line each, also without a value: names of the printed lines or
    /// JSON keys, or a custom field. Takes several IDs;
    /// `lotar list 'id:DEV-1,DEV-2'` prints one line each
    // Only `=` binds a value: after a space the word could be an ID, so it
    // lands in `ids` and `lotar show` tells them apart (DEV-2532).
    #[arg(long, value_name = "NAMES", num_args = 0..=1, require_equals = true, conflicts_with_all = ["brief", "comment", "last"])]
    pub fields: Option<Vec<String>>,
    /// Print only the title and the whole description, as stored, for example
    /// to check its `## Done when` list. Takes several IDs, without --fields,
    /// --brief, --comment or --last
    #[arg(long, conflicts_with_all = ["fields", "brief", "comment", "last"])]
    pub description: bool,
}

/// The comments `lotar show --comment` names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommentNumbers {
    /// One plain number, whose JSON is the comment itself.
    One(usize),
    /// A list or range. Each number of `alone` must exist; a range, first to
    /// last number, needs only one comment in it (DEV-1723).
    Several { alone: BTreeSet<usize>, ranges: BTreeSet<(usize, usize)> },
}

/// The most numbers one range may span; a longer one is taken for a typo.
const COMMENT_RANGE_MAX: usize = 1000;

fn parse_comment_numbers(s: &str) -> Result<CommentNumbers, String> {
    let number = |raw: &str| raw.trim().parse::<usize>().map_err(|_| format!("'{}' is not a comment number; use a list such as 3,5-7", raw.trim()));
    if !s.contains([',', '-']) {
        return number(s).map(CommentNumbers::One);
    }
    let (mut alone, mut ranges) = (BTreeSet::new(), BTreeSet::new());
    for part in s.split(',') {
        let Some((first, last)) = part.split_once('-') else {
            alone.insert(number(part)?);
            continue;
        };
        let (first, last) = (number(first)?, number(last)?);
        if first > last {
            return Err(format!("range {first}-{last} runs backwards; use {last}-{first}"));
        }
        if last - first >= COMMENT_RANGE_MAX {
            return Err(format!("range {first}-{last} is longer than {COMMENT_RANGE_MAX} comments"));
        }
        ranges.insert((first, last));
    }
    Ok(CommentNumbers::Several { alone, ranges })
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskEditArgs {
    /// Task ID to edit
    #[arg(required_unless_present = "select")]
    #[serde(default)]
    pub id: Option<String>,

    /// Also edit every task matching this query, e.g. 'tag:web status:todo'
    #[arg(long, value_name = "QUERY", allow_hyphen_values = true)]
    #[serde(default)]
    pub select: Option<String>,

    /// New title
    #[arg(long, short = 'T', allow_hyphen_values = true)]
    pub title: Option<String>,

    /// New type
    #[arg(long = "type", short = 't')]
    #[serde(alias = "type")]
    pub task_type: Option<String>,

    /// New priority
    #[arg(long, short = 'P')]
    pub priority: Option<String>,

    /// New reporter; an empty value clears it
    #[arg(long, short = 'R')]
    pub reporter: Option<String>,

    /// New assignee; an empty value clears it
    #[arg(long, short = 'a')]
    pub assignee: Option<String>,

    /// New effort estimate; an empty value clears it
    #[arg(long, short = 'E')]
    pub effort: Option<String>,

    /// New due date; an empty value clears it
    #[arg(long, short = 'd')]
    #[serde(alias = "due_date")]
    pub due: Option<String>,

    /// New description; `-` reads it from stdin
    #[arg(long, short = 'D', allow_hyphen_values = true, conflicts_with_all = ["append", "check", "uncheck"])]
    pub description: Option<String>,

    /// Add text to the end of the description, after a blank line; `-` reads it from stdin
    #[arg(long, value_name = "TEXT", allow_hyphen_values = true)]
    #[serde(default)]
    pub append: Option<String>,

    /// Tick a checkbox of the description, by its number or part of its text (can be used multiple times)
    #[arg(long, value_name = "TEXT|N", allow_hyphen_values = true)]
    #[serde(default)]
    pub check: Vec<String>,

    /// Clear a checkbox of the description, named like --check (can be used multiple times)
    #[arg(long, value_name = "TEXT|N", allow_hyphen_values = true)]
    #[serde(default)]
    pub uncheck: Vec<String>,

    /// Add tags (repeatable or comma-separated)
    #[arg(long = "tag", short = 'i')]
    #[serde(default, alias = "tags")]
    pub tags: Vec<String>,

    /// Remove tags (repeatable or comma-separated); a tag saved with its comma goes first
    #[arg(long = "untag", value_name = "TAG")]
    #[serde(default)]
    pub untag: Vec<String>,

    /// Set a custom field (key=value); key= drops it
    #[arg(long = "field", short = 'F', value_parser = parse_key_value)]
    #[serde(default, deserialize_with = "deserialize_kv_pairs")]
    pub fields: Vec<(String, String)>,

    /// Preview changes without saving
    #[arg(long, short = 'n')]
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskStatusArgs {
    /// Task ID
    pub id: String,

    /// New status
    #[arg(required_unless_present = "assignee")]
    pub status: Option<String>,

    /// Set the assignee together with the status; an empty value clears it
    #[arg(long, short = 'a', value_name = "HANDLE")]
    #[serde(default)]
    pub assignee: Option<String>,
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskSearchArgs {
    /// Search text and filters in the web search-box syntax, e.g.
    /// `status:todo,done priority:high has:tag owner:alice "login redirect"`;
    /// `id:DEV-1,DEV-2` prints one line with status and assignee per ticket
    #[arg(num_args = 0..)]
    #[serde(default, deserialize_with = "crate::api_types::deserialize_string_or_vec")]
    pub query: Vec<String>,

    /// List this folder and every repo registered in the `repos` setting as one result
    #[arg(long = "all-repos")]
    #[serde(default)]
    pub all_repos: bool,

    /// Excluded filters from the query (`-status:done`), routed here by the
    /// argument preprocessor so Clap does not read them as short flags.
    #[arg(long = "query-term", hide = true, allow_hyphen_values = true)]
    #[serde(default)]
    pub query_terms: Vec<String>,

    /// Arguments such as `-quarter=Q1 merge`, routed here by the argument
    /// preprocessor: an excluded custom field, or `-q` with its query.
    #[arg(long = "q-argument", hide = true, allow_hyphen_values = true)]
    #[serde(skip)]
    pub q_arguments: Vec<String>,

    /// Same as the query, for those who look for a flag (repeatable):
    /// `--search 'login -status:done'`
    #[arg(long, short = 'q', value_name = "QUERY", allow_hyphen_values = true)]
    #[serde(default)]
    pub search: Vec<String>,

    /// Filter by assignee (@me for current user, none for unassigned)
    #[arg(long, short = 'a')]
    pub assignee: Option<String>,

    /// Filter by status (repeatable or comma-separated)
    #[arg(long, short = 's')]
    #[serde(default)]
    pub status: Vec<String>,

    /// Filter by priority (repeatable or comma-separated)
    #[arg(long, short = 'P')]
    #[serde(default)]
    pub priority: Vec<String>,

    /// Filter by type (repeatable or comma-separated)
    #[arg(long = "type", short = 't')]
    #[serde(default, alias = "type")]
    pub task_type: Vec<String>,

    /// Filter by tag (can be used multiple times)
    #[arg(long, short = 'i')]
    #[serde(default, alias = "tags")]
    pub tag: Vec<String>,

    // Help lists the parser's builtin keys (DEV-1222).
    #[arg(long, short = 'S', help = format!("Sort tasks by key ({}, or field:<name>)", crate::services::task_query::SortKey::names("|")))]
    pub sort_by: Option<String>,

    /// Reverse sort order
    #[arg(long, short = 'R')]
    #[serde(default)]
    pub reverse: bool,

    /// Page size (number of results to show)
    #[arg(
        long = "page-size",
        short = 'L',
        default_value = "20",
        aliases = ["limit", "per-page"],
        value_parser = parse_positive_usize
    )]
    #[serde(alias = "limit", alias = "page_size", alias = "per_page")]
    pub page_size: usize,

    /// Offset into the result set (0-based)
    #[arg(long)]
    #[serde(default)]
    pub offset: Option<usize>,

    /// Page number (1-based). Conflicts with --offset.
    #[arg(
        long,
        conflicts_with = "offset",
        value_parser = parse_positive_usize
    )]
    pub page: Option<usize>,

    /// Due date bucket: today, soon (next 7 days), later, or overdue (not done)
    #[arg(long, value_name = "BUCKET")]
    pub due: Option<String>,

    /// Due from today through N days ahead, inclusive
    #[arg(long = "due-within", value_name = "DAYS")]
    pub due_within: Option<u32>,

    /// Recently modified: 7d
    #[arg(long, value_name = "WINDOW")]
    pub recent: Option<String>,

    /// Missing fields, repeatable or comma-separated: effort, due
    #[arg(long, value_name = "FIELDS")]
    #[serde(default)]
    pub needs: Vec<String>,

    /// Carries every listed kind, repeatable or comma-separated: attachment, image, link, tag, question (an open question), sprint (in any sprint), waiting (a status its project lists in issue.waiting_states), bug (a type its project lists in issue.bug_types), open (a status its project does not count as done), on_hold (a status its project lists in issue.waiting_states or issue.blocked_states)
    #[arg(long, value_name = "KINDS")]
    #[serde(default)]
    pub has: Vec<String>,

    /// In a sprint (any of the listed ids, repeatable)
    #[arg(long, alias = "sprints", value_name = "ID", value_delimiter = ',')]
    #[serde(default)]
    pub sprint: Vec<u32>,

    /// Minimum effort (accepts effort format e.g., 2h, 1d, or points number)
    #[arg(long = "effort-min")]
    pub effort_min: Option<String>,

    /// Maximum effort (accepts effort format e.g., 2h, 1d, or points number)
    #[arg(long = "effort-max")]
    pub effort_max: Option<String>,

    /// Show only soft-deleted tasks
    #[arg(long, conflicts_with = "include_deleted")]
    #[serde(default)]
    pub deleted: bool,

    /// Include soft-deleted tasks alongside active ones
    #[arg(long)]
    #[serde(default)]
    pub include_deleted: bool,

    /// Show task descriptions in text output
    #[arg(long)]
    #[serde(default)]
    pub details: bool,

    /// Show where the search text matched under each task: field or comment number, and a one-line excerpt
    #[arg(long)]
    #[serde(default)]
    pub matches: bool,

    /// Add totals of a field over every matching task: effort, a declared numeric custom field, or field:<name> for any other (repeatable)
    #[arg(long = "sum", value_name = "FIELD")]
    #[serde(default)]
    pub sum: Vec<String>,
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskDeleteArgs {
    /// Task ID to delete
    pub id: String,

    /// Confirm deletion without prompt (does not imply --hard)
    #[arg(long, short = 'y', alias = "yes")]
    #[serde(default)]
    pub force: bool,

    /// Physically remove the task file (default is a soft delete)
    #[arg(long)]
    #[serde(default)]
    pub hard: bool,

    /// Preview deletion without removing the file
    #[arg(long)]
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskArchiveArgs {
    /// Task IDs (with or without project prefix)
    #[serde(default)]
    pub ids: Vec<String>,

    /// Also act on every task matching this query, e.g. 'status:done -recent:30d'
    #[arg(long, value_name = "QUERY", allow_hyphen_values = true)]
    #[serde(default)]
    pub select: Option<String>,

    /// Preview without moving any file
    #[arg(long, short = 'n')]
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskRenumberArgs {
    /// The duplicated task ID (with or without project prefix)
    pub id: String,

    /// The copy to renumber; `lotar show <ID>` lists the files
    #[arg(long, value_name = "PATH")]
    #[serde(default)]
    pub file: Option<std::path::PathBuf>,

    /// Preview without moving any file
    #[arg(long, short = 'n')]
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskMoveArgs {
    /// Task IDs (with or without project prefix)
    #[serde(default)]
    pub ids: Vec<String>,

    /// Project to move the tasks to
    #[arg(long, value_name = "PROJECT")]
    #[serde(default)]
    pub to: Option<String>,

    /// The task file was already moved by hand to this ID: only write the
    /// redirect from the old ID (one ID, no --to)
    #[arg(long, value_name = "NEW_ID", conflicts_with_all = ["to", "select"])]
    #[serde(default)]
    pub record: Option<String>,

    /// Also move every task matching this query, e.g. 'tag:web status:todo'
    #[arg(long, value_name = "QUERY", allow_hyphen_values = true)]
    #[serde(default)]
    pub select: Option<String>,

    /// Status in the target project (default: keep it when the target has
    /// it, else the target's default status)
    #[arg(long)]
    #[serde(default)]
    pub status: Option<String>,

    /// Type in the target project (same fallback as --status)
    #[arg(long = "type")]
    #[serde(default, rename = "type")]
    pub task_type: Option<String>,

    /// Priority in the target project (same fallback as --status)
    #[arg(long)]
    #[serde(default)]
    pub priority: Option<String>,

    /// New reporter; an empty value clears it
    #[arg(long)]
    #[serde(default)]
    pub reporter: Option<String>,

    /// New assignee; an empty value clears it
    #[arg(long)]
    #[serde(default)]
    pub assignee: Option<String>,

    /// Set a custom field for the target project (key=value); key= drops it
    #[arg(long = "field", short = 'F', value_parser = parse_key_value)]
    #[serde(default, deserialize_with = "deserialize_kv_pairs")]
    pub fields: Vec<(String, String)>,

    /// Preview the new ID and value changes without moving anything
    #[arg(long, short = 'n')]
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Args, Deserialize, Debug)]
pub struct TaskRestoreArgs {
    /// Task ID to restore (with or without project prefix)
    pub id: String,

    /// Preview restore without saving
    #[arg(long, short = 'n')]
    #[serde(default)]
    pub dry_run: bool,
}
