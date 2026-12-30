//! Question and answer comments (DEV-488).
//!
//! A question comment carries options; an answer comment points to the
//! question by its `date` and records the chosen keys. Answering applies the
//! chosen options' `set:` like an automation `set:`, as an update by the
//! answerer. Options never run commands or start agents directly: their text
//! comes from whoever asked.

use crate::api_types::TaskDTO;
use crate::config::types::ResolvedConfig;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::task_service::{CommentContext, Pushed, TaskService, TaskUpdateContext};
use crate::services::task_validation as validation;
use crate::storage::manager::Storage;
use crate::types::{CommentAnswer, CommentQuestion, CommentReport, OptionSet, TaskComment};
use crate::utils::time;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

/// The fields an option's `set:` accepts.
pub const OPTION_SET_FIELDS: &[&str] = &["status", "assignee", "reporter", "priority", "type", "due_date", "effort", "tags"];

/// An answer as a caller gives it: `to` defaults to the last open question.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnswerInput {
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default, deserialize_with = "crate::api_types::deserialize_string_or_vec")]
    pub choice: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
    /// Where a relayed answer came from (DEV-1444).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// Who relayed the answer (DEV-1444).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relayed_by: Option<String>,
}

/// The background a question is asked with: a plain comment saved right
/// before the question, in the same write (DEV-2338).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionBackground {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<CommentReport>,
}

/// A comment as REST and MCP take it: `text`, plus `question` to ask,
/// `answer` to answer (`text` is then the note) or `review` to report a
/// review (`text` is then the summary, DEV-489).
#[derive(Debug, Clone)]
pub enum CommentRequest {
    Plain { text: String, report: Option<CommentReport> },
    Question { prompt: String, question: CommentQuestion, background: Option<QuestionBackground> },
    Answer(AnswerInput),
    Review { summary: Option<String>, review: crate::types::CommentReview },
}

impl CommentRequest {
    /// Read `text`, `question`, `answer` and `review` from a request body.
    pub fn from_json(body: &serde_json::Value) -> Result<Self, String> {
        let text = body.get("text").and_then(serde_json::Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_string);
        let present = |key: &str| body.get(key).is_some_and(|value| !value.is_null());
        if present("background") && !present("question") {
            return Err("a background goes with a question".to_string());
        }
        if present("report") {
            if present("question") || present("answer") || present("review") {
                return Err("a report goes with a plain comment, not with a question, answer or review".to_string());
            }
            let report: CommentReport = serde_json::from_value(body["report"].clone()).map_err(|err| format!("Invalid report: {err}"))?;
            let text = text.ok_or("Missing text: the report's prose summary")?;
            return Ok(Self::Plain { text, report: Some(report) });
        }
        if present("review") {
            if present("question") || present("answer") || present("report") {
                return Err("a review comment cannot ask or answer".to_string());
            }
            let review = serde_json::from_value(body["review"].clone()).map_err(|err| format!("Invalid review: {err}"))?;
            return Ok(Self::Review { summary: text, review });
        }
        match (present("question"), present("answer")) {
            (true, true) => Err("a comment cannot ask and answer at once".to_string()),
            (true, false) => {
                let question: CommentQuestion = serde_json::from_value(body["question"].clone()).map_err(|err| format!("Invalid question: {err}"))?;
                let prompt = text.ok_or("Missing text: the question itself")?;
                let background = match body.get("background").filter(|value| !value.is_null()) {
                    Some(value) => Some(serde_json::from_value(value.clone()).map_err(|err| format!("Invalid background: {err}"))?),
                    None => None,
                };
                Ok(Self::Question { prompt, question, background })
            }
            (false, true) => {
                let mut answer: AnswerInput = serde_json::from_value(body["answer"].clone()).map_err(|err| format!("Invalid answer: {err}"))?;
                if answer.note.is_none() {
                    answer.note = text;
                }
                Ok(Self::Answer(answer))
            }
            (false, false) => text.map(|text| Self::Plain { text, report: None }).ok_or_else(|| "Missing text".to_string()),
        }
    }
}

impl CommentRequest {
    /// The request body [`Self::from_json`] reads back: a CLI or MCP process
    /// sends its comment to the running instance with it (DEV-1030).
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Self::Plain { text, report } => serde_json::json!({"text": text, "report": report}),
            Self::Question { prompt, question, background } => {
                let mut body = serde_json::json!({"text": prompt, "question": question});
                // Left out when there is none: an older instance refuses the field.
                if let Some(background) = background {
                    body["background"] = serde_json::json!(background);
                }
                body
            }
            Self::Answer(answer) => serde_json::json!({"answer": answer}),
            Self::Review { summary, review } => serde_json::json!({"text": summary, "review": review}),
        }
    }
}

/// The task after a comment request, and whether it was written.
#[derive(Debug, Clone)]
pub struct AddedComment {
    pub dto: TaskDTO,
    /// The date of the open question this one repeats: nothing was
    /// written (DEV-949).
    pub identical_open: Option<String>,
}

impl AddedComment {
    pub fn added(dto: TaskDTO) -> Self {
        Self { dto, identical_open: None }
    }
}

impl TaskService {
    /// Add a plain, question, answer or review comment.
    pub fn add_comment_request(storage: &mut Storage, id: &str, request: CommentRequest) -> LoTaRResult<AddedComment> {
        match request {
            CommentRequest::Plain { text, report } => {
                Self::add_comment_with_context(storage, id, &text, CommentContext { report, ..CommentContext::default() }).map(AddedComment::added)
            }
            CommentRequest::Question { prompt, question, background } => {
                Self::ask_with_background(storage, id, &prompt, question, background, CommentContext::default())
            }
            CommentRequest::Answer(answer) => Self::answer_question(storage, id, &answer).map(AddedComment::added),
            CommentRequest::Review { summary, review } => Self::add_review(storage, id, summary.as_deref(), review).map(AddedComment::added),
        }
    }

    /// Add a question comment with the author and `on.commented` dispatch of
    /// `context`, as an automation rule asks (DEV-852): `prompt` is the
    /// question; the stored text adds the options in prose. A question with
    /// the text and option keys of one still open on the task writes nothing
    /// (DEV-949).
    pub fn ask_question_with_context(
        storage: &mut Storage,
        id: &str,
        prompt: &str,
        question: CommentQuestion,
        context: CommentContext,
    ) -> LoTaRResult<AddedComment> {
        Self::ask_with_background(storage, id, prompt, question, None, context)
    }

    /// Ask a question, with `background` saved as its own comment before it:
    /// one write, so both are saved or neither (DEV-2338).
    fn ask_with_background(
        storage: &mut Storage,
        id: &str,
        prompt: &str,
        question: CommentQuestion,
        background: Option<QuestionBackground>,
        context: CommentContext,
    ) -> LoTaRResult<AddedComment> {
        let fire_commented = context.fire_commented;
        let draft = QuestionDraft::new(storage, id, prompt, question, background)?;
        let mut identical_open = None;
        let pushed = Self::push_comment_unless(storage, id, context, |task, now, actor| {
            Ok(match draft.comments(task, now, actor)? {
                DraftedQuestion::New(comments) => comments,
                DraftedQuestion::AlreadyOpen(date) => {
                    identical_open = Some(date);
                    Vec::new()
                }
            })
        })?;
        Ok(match pushed {
            Pushed::Added(pushed) => AddedComment::added(Self::finish_comment(storage, *pushed, fire_commented)),
            Pushed::Kept(dto) => AddedComment { dto: *dto, identical_open },
        })
    }

    /// The comments [`CommentRequest::Question`] would add to `task`, checked
    /// as when asking; nothing is written.
    pub fn preview_question(
        storage: &Storage,
        id: &str,
        task: &crate::Task,
        prompt: &str,
        question: CommentQuestion,
        background: Option<QuestionBackground>,
    ) -> LoTaRResult<DraftedQuestion> {
        let draft = QuestionDraft::new(storage, id, prompt, question, background)?;
        let actor = crate::utils::identity::resolve_current_user_for_project(Some(&storage.root_path), Some(&draft.project));
        draft.comments(task, time::now_rfc3339(), actor)
    }

    /// Publish the answer and option fields together, then fire comment rules.
    pub fn answer_question(storage: &mut Storage, id: &str, input: &AnswerInput) -> LoTaRResult<TaskDTO> {
        let context = TaskUpdateContext { question_answer: Some(input.clone()), ..Default::default() };
        let receipt = Self::update_with_receipt(storage, id, Default::default(), context)?;
        let mut dto = receipt.dto;
        let comment = dto
            .comments
            .iter()
            .rev()
            .find(|comment| comment.answer.is_some())
            .cloned()
            .ok_or_else(|| LoTaRError::ValidationError("the answer was not stored".into()))?;
        let project = crate::storage::TaskId::parse(&dto.id).map_err(|err| LoTaRError::InvalidTaskId(err.to_string()))?.project;
        let config = Self::resolve_config_for_project(&storage.root_path, &project);
        // The comment rules compare links as they are stored.
        if let Some(stored) = storage.get(&dto.id, &project) {
            dto.relationships = stored.relationships;
        }
        Ok(Self::finish_comment(storage, super::task_service::PushedComment { dto, comments: vec![comment], config, project, stored: true }, true))
    }
}

/// What asking a question adds to a task.
#[derive(Debug)]
pub enum DraftedQuestion {
    /// The background, when given, then the question.
    New(Vec<TaskComment>),
    /// Nothing: this question is open already, asked at this date (DEV-949).
    AlreadyOpen(String),
}

/// The date of the background saved with the question of `question_date`:
/// just before it, since a comment is edited, deleted and answered by its date.
pub fn background_date(question_date: &str) -> Option<String> {
    let at = time::parse_rfc3339(question_date).ok()?;
    let before = at.checked_sub(jiff::SignedDuration::from_micros(1)).ok()?;
    Some(time::Rfc3339::to_rfc3339(&before))
}

/// A question to ask, checked as far as possible without its task.
struct QuestionDraft {
    prompt: String,
    question: CommentQuestion,
    background: Option<QuestionBackground>,
    config: ResolvedConfig,
    project: String,
    root: std::path::PathBuf,
}

impl QuestionDraft {
    fn new(storage: &Storage, id: &str, prompt: &str, question: CommentQuestion, background: Option<QuestionBackground>) -> LoTaRResult<Self> {
        let prompt = prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(LoTaRError::ValidationError("the question needs its text".to_string()));
        }
        let project = crate::storage::TaskId::parse(id).map(|parsed| parsed.project).map_err(|err| LoTaRError::InvalidTaskId(format!("{id}: {err}")))?;
        let root = storage.root_path.clone();
        let config = crate::config::resolution::config_for_project(&root, Some(&project)).map_err(|e| LoTaRError::ValidationError(e.to_string()))?;
        let question = validate_question(question, &config)?;
        let background = match background {
            Some(given) if given.text.trim().is_empty() => {
                return Err(LoTaRError::ValidationError("the question's background needs its text".to_string()));
            }
            Some(QuestionBackground { text, report }) => {
                let report = report.map(crate::services::task_service::normalize_report).transpose()?.flatten();
                Some(QuestionBackground { text, report })
            }
            None => None,
        };
        Ok(Self { prompt, question, background, config, project, root })
    }

    fn comments(self, task: &crate::Task, now: String, actor: Option<String>) -> LoTaRResult<DraftedQuestion> {
        let Self { prompt, question, background, config, project, root } = self;
        for option in &question.options {
            if let Some(mut set) = option.set.clone() {
                // `@me` is whoever answers: the answer checks it.
                for person in [&mut set.assignee, &mut set.reporter] {
                    person.take_if(|name| crate::utils::member::is_builtin_directive(name));
                }
                check_option_people(&option.key, &set, &people_of(task, &config, &root, &project))?;
            }
        }
        let prompt = crate::services::task_service::strip_author_prefix(&prompt, actor.as_deref())?;
        if let Some(open) = identical_open_question(&task.comments, prompt, &question) {
            return Ok(DraftedQuestion::AlreadyOpen(open.date.clone()));
        }
        let mut comments = Vec::new();
        if let Some(QuestionBackground { text, report }) = background {
            let text = crate::services::task_service::strip_author_prefix(&text, actor.as_deref())?.to_string();
            let date = background_date(&now).ok_or_else(|| LoTaRError::ValidationError(format!("invalid comment date '{now}'")))?;
            comments.push(TaskComment { report: report.map(Box::new), ..TaskComment::new(date, actor.clone(), text) });
        }
        let text = question_text(prompt, &question);
        comments.push(TaskComment { question: Some(Box::new(question)), ..TaskComment::new(now, actor, text) });
        Ok(DraftedQuestion::New(comments))
    }
}

/// Called with the update transaction's locks held, against its current task.
pub(crate) fn prepare_answer(
    storage: &Storage,
    id: &str,
    task: &crate::Task,
    config: &ResolvedConfig,
    input: &AnswerInput,
) -> LoTaRResult<(TaskComment, crate::api_types::TaskUpdate)> {
    let question = find_question(&task.comments, input.to.as_deref())?;
    let spec = question.question.as_ref().ok_or_else(|| LoTaRError::ValidationError("that comment is not a question".into()))?;
    let answer = resolve_answer(question, spec, input)?;
    let patch = if let Some(set) = merged_set(spec, &answer.choice) {
        validate_option_set("answer", &set, config)?;
        let project = crate::storage::TaskId::parse(id).map(|parsed| parsed.project).unwrap_or_default();
        check_option_people("answer", &set, &people_of(task, config, &storage.root_path, &project))?;
        let current = TaskService::to_dto(id, task.clone(), None, config, Timestamp::now());
        crate::hooks::get().option_set_patch(storage, &current, config, &set)?
    } else {
        Default::default()
    };
    let project = crate::storage::TaskId::parse(id).map_err(|err| LoTaRError::InvalidTaskId(err.to_string()))?.project;
    let actor = crate::utils::identity::resolve_current_user_for_project(Some(&storage.root_path), Some(&project));
    let mut comment = TaskComment::new(time::now_rfc3339(), actor, answer_text(spec, &answer));
    comment.answer = Some(Box::new(answer));
    Ok((comment, patch))
}

/// Check a question before it is asked and return it normalized: trimmed
/// keys and labels, no empty `set:`, and the recommended key spelled as its
/// option.
pub fn validate_question(mut question: CommentQuestion, config: &ResolvedConfig) -> LoTaRResult<CommentQuestion> {
    let invalid = |message: String| Err(LoTaRError::ValidationError(message));
    if let Some(key) = question.extra.keys().next() {
        return invalid(format!("unknown question field '{key}' (expected options, recommended, multiple, other)"));
    }
    if question.options.is_empty() {
        return invalid("a question needs at least one option".to_string());
    }
    let mut seen: Vec<String> = Vec::new();
    for option in &mut question.options {
        option.key = option.key.trim().to_string();
        option.label = option.label.trim().to_string();
        let key = option.key.clone();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return invalid(format!("option key '{key}' must be letters, digits, '-' or '_'"));
        }
        if seen.iter().any(|other| other.eq_ignore_ascii_case(&key)) {
            return invalid(format!("option key '{key}' is used twice"));
        }
        seen.push(key.clone());
        if option.label.is_empty() {
            return invalid(format!("option '{key}' needs a label"));
        }
        if let Some(field) = option.extra.keys().next() {
            return invalid(format!("unknown field '{field}' in option '{key}' (expected key, label, set)"));
        }
        if let Some(set) = option.set.as_ref() {
            validate_option_set(&key, set, config)?;
            if set.fields().is_empty() {
                option.set = None;
            }
        }
    }
    if let Some(recommended) = question.recommended.as_deref().map(str::trim) {
        match question.options.iter().find(|option| option.key.eq_ignore_ascii_case(recommended)) {
            Some(option) => question.recommended = Some(option.key.clone()),
            None => return invalid(format!("recommended '{recommended}' is not one of the options ({})", seen.join(", "))),
        }
    }
    Ok(question)
}

fn people_of<'a>(task: &'a crate::Task, config: &'a ResolvedConfig, tasks_dir: &'a std::path::Path, project: &'a str) -> validation::PersonCheck<'a> {
    validation::PersonCheck { config, tasks_dir: Some(tasks_dir), project: Some(project), on_ticket: [task.assignee.as_deref(), task.reporter.as_deref()] }
}

/// The people an option sets, checked apart from its other fields: they
/// depend on the ticket, which a rule's question doesn't have yet.
fn check_option_people(key: &str, set: &OptionSet, people: &validation::PersonCheck<'_>) -> LoTaRResult<()> {
    people.check_both(set.assignee.as_deref(), set.reporter.as_deref()).map_err(|err| match err {
        LoTaRError::ValidationError(message) => LoTaRError::ValidationError(format!("option '{key}': {message}")),
        other => other,
    })
}

fn validate_option_set(key: &str, set: &OptionSet, config: &ResolvedConfig) -> LoTaRResult<()> {
    let invalid = |message: String| LoTaRError::ValidationError(format!("option '{key}': {message}"));
    let reason = |err: LoTaRError| match err {
        LoTaRError::ValidationError(message) => invalid(message),
        other => invalid(other.to_string()),
    };
    if let Some(field) = set.extra.keys().next() {
        return Err(invalid(format!("set: cannot change '{field}' (an option may set {})", OPTION_SET_FIELDS.join(", "))));
    }
    if let Some(status) = set.status.as_deref() {
        validation::parse_status(status, config).map_err(reason)?;
    }
    if let Some(priority) = set.priority.as_deref() {
        validation::parse_priority(priority, config).map_err(reason)?;
    }
    if let Some(task_type) = set.task_type.as_deref() {
        validation::parse_task_type(task_type, config).map_err(reason)?;
    }
    if let Some(due_date) = set.due_date.as_deref() {
        validation::resolve_due_date(due_date, None).map_err(reason)?;
    }
    if let Some(effort) = set.effort.as_deref().filter(|effort| !effort.trim().is_empty()) {
        crate::utils::effort::parse_effort(effort).map_err(|err| invalid(format!("effort: {err}")))?;
    }
    // Blank tags are dropped when the set is applied, so `tags=` clears them.
    for tag in set.tags.iter().flatten().filter(|tag| !tag.trim().is_empty()) {
        validation::validate_tag(tag, config).map_err(invalid)?;
    }
    Ok(())
}

/// The question comment `to` names (its `date`, or a unique start of it),
/// else the last open question.
fn find_question<'a>(comments: &'a [TaskComment], to: Option<&str>) -> LoTaRResult<&'a TaskComment> {
    let Some(to) = to.map(str::trim).filter(|to| !to.is_empty()) else {
        return crate::types::open_questions(comments)
            .last()
            .map(|&index| &comments[index])
            .ok_or_else(|| LoTaRError::ValidationError("the ticket has no open question".to_string()));
    };
    let found = match comments.iter().find(|comment| comment.question.is_some() && comment.date == to) {
        Some(exact) => exact,
        None => {
            let mut matches = comments.iter().filter(|comment| comment.question.is_some() && comment.date.starts_with(to));
            match (matches.next(), matches.next()) {
                (Some(question), None) => question,
                (Some(_), Some(_)) => return Err(LoTaRError::ValidationError(format!("several questions were asked at '{to}'; give the full date"))),
                (None, _) => return Err(LoTaRError::ValidationError(format!("no question was asked at '{to}'"))),
            }
        }
    };
    if found.is_deleted() {
        return Err(LoTaRError::ValidationError(format!("the question asked at {} was withdrawn (deleted)", found.date)));
    }
    if crate::types::live_answer(comments, &found.date).is_some() {
        return Err(LoTaRError::ValidationError(format!("the question asked at {} is answered already", found.date)));
    }
    Ok(found)
}

fn resolve_answer(question: &TaskComment, spec: &CommentQuestion, input: &AnswerInput) -> LoTaRResult<CommentAnswer> {
    let invalid = |message: String| Err(LoTaRError::ValidationError(message));
    let keys: Vec<&str> = spec.options.iter().map(|option| option.key.as_str()).collect();
    let mut choice: Vec<String> = Vec::new();
    for raw in input.choice.iter().flat_map(|value| value.split(',')).map(str::trim).filter(|value| !value.is_empty()) {
        let Some(key) = keys.iter().find(|key| key.eq_ignore_ascii_case(raw)) else {
            return invalid(format!("'{raw}' is not an option of this question ({})", keys.join(", ")));
        };
        if !choice.iter().any(|chosen| chosen == key) {
            choice.push((*key).to_string());
        }
    }
    let note = input.note.as_deref().map(str::trim).filter(|note| !note.is_empty()).map(str::to_string);
    if choice.len() > 1 && !spec.multiple {
        return invalid("this question takes one option".to_string());
    }
    if choice.is_empty() {
        if note.is_none() {
            return invalid(format!("choose one of {} or answer in words", keys.join(", ")));
        }
        if !spec.other {
            return invalid(format!("this question takes one of its options ({})", keys.join(", ")));
        }
    }
    let trimmed = |value: &Option<String>| value.as_deref().map(str::trim).filter(|value| !value.is_empty()).map(str::to_string);
    Ok(CommentAnswer { to: question.date.clone(), choice, note, via: trimmed(&input.via), relayed_by: trimmed(&input.relayed_by), extra: Default::default() })
}

/// The chosen options' `set:` blocks merged in the order of the question's
/// options: their tags joined, else a later option's field wins. Applying the
/// set drops blank and repeated tags.
fn merged_set(spec: &CommentQuestion, choice: &[String]) -> Option<OptionSet> {
    let mut merged: Option<OptionSet> = None;
    for option in spec.options.iter().filter(|option| choice.contains(&option.key)) {
        let Some(set) = option.set.as_ref() else {
            continue;
        };
        let target = merged.get_or_insert_with(OptionSet::default);
        let overlay = set.clone();
        target.status = overlay.status.or(target.status.take());
        target.assignee = overlay.assignee.or(target.assignee.take());
        target.reporter = overlay.reporter.or(target.reporter.take());
        target.priority = overlay.priority.or(target.priority.take());
        target.task_type = overlay.task_type.or(target.task_type.take());
        target.due_date = overlay.due_date.or(target.due_date.take());
        target.effort = overlay.effort.or(target.effort.take());
        if let Some(tags) = overlay.tags {
            target.tags.get_or_insert_default().extend(tags);
        }
    }
    merged
}

/// The open question asking `prompt` with the option keys of `question`,
/// in any order (DEV-949). Labels, `set:` and the recommendation may differ.
pub fn identical_open_question<'a>(comments: &'a [TaskComment], prompt: &str, question: &CommentQuestion) -> Option<&'a TaskComment> {
    fn keys(spec: &CommentQuestion) -> Vec<&str> {
        let mut keys: Vec<&str> = spec.options.iter().map(|option| option.key.as_str()).collect();
        keys.sort_unstable();
        keys
    }
    crate::types::open_questions(comments).into_iter().map(|index| &comments[index]).find(|open| {
        open.question.as_ref().is_some_and(|spec| {
            let asked = open.text.strip_suffix(question_text("", spec).as_str()).unwrap_or(&open.text);
            asked.trim() == prompt.trim() && keys(spec) == keys(question)
        })
    })
}

/// The question in prose: the prompt, then one line per option, so readers
/// that do not know question comments see everything.
pub fn question_text(prompt: &str, question: &CommentQuestion) -> String {
    let mut text = format!("{}\n\nOptions:", prompt.trim_end());
    for option in &question.options {
        let recommended = if question.recommended.as_deref() == Some(option.key.as_str()) { " (recommended)" } else { "" };
        text.push_str(&format!("\n- {}: {}{recommended}", option.key, option.label));
    }
    if question.multiple {
        text.push_str("\n\nSeveral options may be chosen.");
    }
    text
}

/// Put `text` in place of the prose of the comment at `index`, keeping what
/// the text says of the data stored with it: a question's options, the chosen
/// options and source of an answer, a review's verdict and findings (DEV-1686).
/// The stored data wins over a copy of it in `text`.
pub(crate) fn apply_comment_edit(comments: &mut [TaskComment], index: usize, text: &str) -> LoTaRResult<()> {
    let comment = &comments[index];
    if let Some(spec) = comment.question.as_ref() {
        let prompt = without_options(text, spec).trim();
        if prompt.is_empty() {
            return Err(LoTaRError::ValidationError("the question needs its text".to_string()));
        }
        comments[index].text = question_text(prompt, spec);
    } else if let Some(answer) = comment.answer.as_ref() {
        let asked = comments.iter().find(|other| other.date == answer.to).and_then(|other| other.question.clone());
        let spec = asked
            .unwrap_or_else(|| Box::new(CommentQuestion { options: Vec::new(), recommended: None, multiple: false, other: true, extra: Default::default() }));
        let mut answer = CommentAnswer::clone(answer);
        let mut note = text.trim();
        if let Some(relay) = answer.relay_label() {
            note = note.strip_suffix(format!("({relay})").as_str()).unwrap_or(note).trim_end();
        }
        if !answer.choice.is_empty() {
            let chosen = answer_text(&spec, &CommentAnswer { note: None, via: None, relayed_by: None, ..answer.clone() });
            note = match note.strip_prefix(chosen.as_str()) {
                Some(rest) if rest.is_empty() || rest.starts_with(['\n', '\r']) => rest.trim_start(),
                _ => note,
            };
        } else if note.is_empty() {
            return Err(LoTaRError::ValidationError("the answer needs its text".to_string()));
        }
        answer.note = Some(note.to_string()).filter(|note| !note.is_empty());
        comments[index].text = answer_text(&spec, &answer);
        comments[index].answer = Some(Box::new(answer));
    } else if let Some(review) = comment.review.as_ref() {
        comments[index].text = super::task_reviews::edited_review_text(text, review);
    } else {
        comments[index].text = text.to_string();
    }
    Ok(())
}

/// `text` without the options list at its end, also one whose labels or
/// marks differ from the stored options'. A list with another key is not
/// the question's and stays.
fn without_options<'a>(text: &'a str, spec: &CommentQuestion) -> &'a str {
    let text = text.trim_end();
    if let Some(prompt) = text.strip_suffix(question_text("", spec).trim_start()) {
        return prompt;
    }
    let is_option = |line: &str| {
        line.strip_prefix("- ").and_then(|line| line.split_once(':')).is_some_and(|(key, _)| spec.options.iter().any(|option| option.key == key.trim()))
    };
    let mut end = text.len();
    let mut listed = false;
    for line in text.split_inclusive('\n').rev() {
        end -= line.len();
        match line.trim() {
            "Options:" if listed => return &text[..end],
            "" | "Several options may be chosen." => {}
            line if is_option(line) => listed = true,
            _ => break,
        }
    }
    text
}

/// The answer in prose: the chosen options with their labels, the
/// answerer's note, then where a relayed answer came from (DEV-1444).
pub fn answer_text(question: &CommentQuestion, answer: &CommentAnswer) -> String {
    let chosen: Vec<String> = answer
        .choice
        .iter()
        .map(|key| match question.options.iter().find(|option| &option.key == key) {
            Some(option) => format!("{key} ({})", option.label),
            None => key.clone(),
        })
        .collect();
    let text = match (chosen.is_empty(), answer.note.as_deref()) {
        (false, Some(note)) => format!("Answer: {}\n\n{note}", chosen.join(", ")),
        (false, None) => format!("Answer: {}", chosen.join(", ")),
        (true, note) => note.unwrap_or_default().to_string(),
    };
    match answer.relay_label() {
        Some(relay) => format!("{text}\n\n({relay})"),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::QuestionOption;

    fn option(key: &str, label: &str) -> QuestionOption {
        QuestionOption { key: key.into(), label: label.into(), set: None, extra: Default::default() }
    }

    fn question(options: Vec<QuestionOption>) -> CommentQuestion {
        CommentQuestion { options, recommended: None, multiple: false, other: true, extra: Default::default() }
    }

    fn config() -> ResolvedConfig {
        ResolvedConfig::from_global(crate::config::types::GlobalConfig::default())
    }

    #[test]
    fn a_comment_request_reads_back_from_its_json() {
        let mut spec = question(vec![option("a", "Keep it"), option("b", "Drop it")]);
        spec.recommended = Some("b".into());
        let report = CommentReport { next: Some("merge".into()), ..Default::default() };
        let requests = [
            CommentRequest::Plain { text: "done".into(), report: None },
            CommentRequest::Plain { text: "done".into(), report: Some(report.clone()) },
            CommentRequest::Question { prompt: "Which one?".into(), question: spec.clone(), background: None },
            CommentRequest::Question {
                prompt: "Which one?".into(),
                question: spec,
                background: Some(QuestionBackground { text: "Both work".into(), report: Some(report) }),
            },
            CommentRequest::Answer(AnswerInput {
                to: Some("2026-12-07T10:00:00Z".into()),
                choice: vec!["a".into()],
                note: Some("why".into()),
                ..Default::default()
            }),
            CommentRequest::Answer(AnswerInput {
                choice: vec!["a".into()],
                via: Some("INBOX-3696".into()),
                relayed_by: Some("staff".into()),
                ..Default::default()
            }),
        ];
        for request in requests {
            let body = request.to_json();
            assert_eq!(CommentRequest::from_json(&body).expect("reads back").to_json(), body);
        }
    }

    #[test]
    fn a_relayed_answer_names_its_source_and_relayer() {
        let spec = question(vec![option("a", "Keep it"), option("b", "Drop it")]);
        let comment = TaskComment::new("2026-12-17T10:00:00Z".into(), None, "q".into());
        let input = AnswerInput { choice: vec!["a".into()], via: Some(" INBOX-3696 ".into()), relayed_by: Some("staff".into()), ..Default::default() };
        let relayed = resolve_answer(&comment, &spec, &input).unwrap();
        assert_eq!(relayed.via.as_deref(), Some("INBOX-3696"));
        assert_eq!(answer_text(&spec, &relayed), "Answer: a (Keep it)\n\n(Relayed by staff from INBOX-3696)");

        let from_only = AnswerInput { note: Some("Go".into()), via: Some("INBOX-1".into()), relayed_by: Some(" ".into()), ..Default::default() };
        let from_only = resolve_answer(&comment, &spec, &from_only).unwrap();
        assert_eq!(from_only.relayed_by, None);
        assert_eq!(answer_text(&spec, &from_only), "Go\n\n(Relayed from INBOX-1)");

        let own = resolve_answer(&comment, &spec, &AnswerInput { choice: vec!["b".into()], ..Default::default() }).unwrap();
        assert_eq!(own.relay_label(), None);
        assert_eq!(answer_text(&spec, &own), "Answer: b (Drop it)");
    }

    #[test]
    fn question_text_lists_the_options() {
        let mut spec = question(vec![option("a", "Keep it"), option("b", "Drop it")]);
        spec.recommended = Some("b".into());
        assert_eq!(question_text("Which one?", &spec), "Which one?\n\nOptions:\n- a: Keep it\n- b: Drop it (recommended)");
    }

    #[test]
    fn an_edited_question_keeps_its_stored_options_once() {
        let mut spec = question(vec![option("a", "Red"), option("b", "Blue")]);
        spec.recommended = Some("b".into());
        spec.multiple = true;
        let expected = question_text("Which colour?", &spec);
        let mut comment = TaskComment::new("2026-12-23T10:00:00Z".into(), None, question_text("Which color?", &spec));
        comment.question = Some(Box::new(spec));
        let mut comments = vec![comment];
        for text in [
            "Which colour?",
            expected.as_str(),
            "Which colour?\n\nOptions:\n- a: Crimson\n- b: Blue",
            "Which colour?\r\n\r\nOptions:\r\n- a: Red\r\n- b: Blue (recommended)\r\n",
        ] {
            apply_comment_edit(&mut comments, 0, text).unwrap();
            assert_eq!(comments[0].text, expected, "{text:?}");
        }
        assert!(apply_comment_edit(&mut comments, 0, "Options:\n- a: Red\n- b: Blue").is_err(), "a question needs its text");

        let other = "Which colour?\n\nOptions:\n- a: Red\n- c: Green";
        apply_comment_edit(&mut comments, 0, other).unwrap();
        assert!(comments[0].text.starts_with(&format!("{other}\n\nOptions:\n- a: Red\n- b: Blue")), "{}", comments[0].text);
    }

    #[test]
    fn an_edited_answer_keeps_its_choice_and_source() {
        let spec = question(vec![option("a", "Red"), option("b", "Blue")]);
        let mut asked = TaskComment::new("2026-12-23T10:00:00Z".into(), None, question_text("Which color?", &spec));
        asked.question = Some(Box::new(spec.clone()));
        let input = AnswerInput { choice: vec!["a".into()], note: Some("teh dark one".into()), via: Some("INBOX-1".into()), ..Default::default() };
        let stored = resolve_answer(&asked, &spec, &input).unwrap();
        let mut answer = TaskComment::new("2026-12-23T11:00:00Z".into(), None, answer_text(&spec, &stored));
        answer.answer = Some(Box::new(stored));
        let mut comments = vec![asked, answer];
        let expected = "Answer: a (Red)\n\nthe dark one\n\n(Relayed from INBOX-1)";
        for text in ["the dark one", expected] {
            apply_comment_edit(&mut comments, 1, text).unwrap();
            assert_eq!(comments[1].text, expected);
            assert_eq!(comments[1].answer.as_ref().unwrap().note.as_deref(), Some("the dark one"));
        }
        apply_comment_edit(&mut comments, 1, "Answer: a (Red)").unwrap();
        assert_eq!(comments[1].text, "Answer: a (Red)\n\n(Relayed from INBOX-1)");
        assert_eq!(comments[1].answer.as_ref().unwrap().note, None);

        comments[1].answer.as_mut().unwrap().choice.clear();
        assert!(apply_comment_edit(&mut comments, 1, "(Relayed from INBOX-1)").is_err(), "an answer in words needs them");
    }

    #[test]
    fn validation_refuses_unknown_set_fields_and_bad_values() {
        let mut bad = option("a", "Run it");
        let mut set = OptionSet::default();
        set.extra.insert("run".into(), serde_yaml_ng::Value::String("rm -rf /".into()));
        bad.set = Some(set);
        let err = validate_question(question(vec![bad]), &config()).unwrap_err().to_string();
        assert!(err.contains("cannot change 'run'"), "{err}");

        let mut bad_status = option("a", "Close");
        bad_status.set = Some(OptionSet { status: Some("Nope".into()), ..OptionSet::default() });
        assert!(validate_question(question(vec![bad_status]), &config()).is_err());

        let mut spec = question(vec![option("a", "A"), option("A", "B")]);
        assert!(validate_question(spec.clone(), &config()).unwrap_err().to_string().contains("twice"));
        spec.options.pop();
        spec.recommended = Some("x".into());
        assert!(validate_question(spec, &config()).is_err());
        assert!(validate_question(question(Vec::new()), &config()).is_err());
    }

    #[test]
    fn answers_match_keys_and_respect_multiple_and_other() {
        let mut spec = question(vec![option("yes", "Yes"), option("no", "No")]);
        let comment = TaskComment::new("2026-11-13T10:00:00Z".into(), None, "q".into());
        let answer = |choice: &[&str], note: Option<&str>| AnswerInput {
            to: None,
            choice: choice.iter().map(|c| c.to_string()).collect(),
            note: note.map(str::to_string),
            ..Default::default()
        };

        let yes = resolve_answer(&comment, &spec, &answer(&["YES"], None)).unwrap();
        assert_eq!(yes.choice, vec!["yes"]);
        assert_eq!(yes.to, "2026-11-13T10:00:00Z");
        assert_eq!(answer_text(&spec, &yes), "Answer: yes (Yes)");
        assert!(resolve_answer(&comment, &spec, &answer(&["yes", "no"], None)).is_err());
        assert!(resolve_answer(&comment, &spec, &answer(&["maybe"], None)).is_err());
        assert!(resolve_answer(&comment, &spec, &answer(&[], None)).is_err());
        let other = resolve_answer(&comment, &spec, &answer(&[], Some("Ask me next week"))).unwrap();
        assert_eq!(answer_text(&spec, &other), "Ask me next week");

        spec.multiple = true;
        assert_eq!(resolve_answer(&comment, &spec, &answer(&["no,yes"], None)).unwrap().choice, vec!["no", "yes"]);
        spec.other = false;
        assert!(resolve_answer(&comment, &spec, &answer(&[], Some("words"))).is_err());
    }

    #[test]
    fn the_last_open_question_is_the_default_target() {
        let mut first = TaskComment::new("2026-11-13T10:00:00Z".into(), None, "first".into());
        first.question = Some(Box::new(question(vec![option("a", "A")])));
        let mut second = first.clone();
        second.date = "2026-11-13T11:00:00Z".into();
        let mut answer = TaskComment::new("2026-11-13T12:00:00Z".into(), None, "Answer: a".into());
        answer.answer = Some(Box::new(CommentAnswer {
            to: second.date.clone(),
            choice: vec!["a".into()],
            note: None,
            via: None,
            relayed_by: None,
            extra: Default::default(),
        }));
        let comments = vec![first, second, answer];
        assert_eq!(crate::types::open_questions(&comments), vec![0]);
        assert_eq!(find_question(&comments, None).unwrap().date, "2026-11-13T10:00:00Z");
        assert_eq!(find_question(&comments, Some("2026-11-13T10")).unwrap().date, "2026-11-13T10:00:00Z");
        assert!(find_question(&comments, Some("2026-11-13T1")).is_err());
        assert!(find_question(&comments, Some("2026-11-13T11:00:00Z")).unwrap_err().to_string().contains("answered already"));
    }

    #[test]
    fn only_an_open_question_with_the_same_text_and_keys_is_identical() {
        let spec = question(vec![option("fix", "Retry"), option("wontdo", "WontDo")]);
        let mut open = TaskComment::new("2026-11-29T10:00:00Z".into(), None, question_text("Retry or WontDo?", &spec));
        open.question = Some(Box::new(spec.clone()));
        let comments = vec![open.clone()];
        let relabeled = question(vec![option("wontdo", "Close it"), option("fix", "Fix")]);
        assert_eq!(identical_open_question(&comments, "Retry or WontDo? ", &relabeled).map(|c| c.date.as_str()), Some("2026-11-29T10:00:00Z"));
        assert!(identical_open_question(&comments, "Retry or close?", &spec).is_none());
        assert!(identical_open_question(&comments, "Retry or WontDo?", &question(vec![option("fix", "Retry")])).is_none());

        let mut answer = TaskComment::new("2026-11-29T11:00:00Z".into(), None, "Answer: fix".into());
        answer.answer = Some(Box::new(CommentAnswer {
            to: open.date.clone(),
            choice: vec!["fix".into()],
            note: None,
            via: None,
            relayed_by: None,
            extra: Default::default(),
        }));
        assert!(identical_open_question(&[open.clone(), answer], "Retry or WontDo?", &spec).is_none());
        let mut withdrawn = open;
        withdrawn.deleted_at = Some("2026-11-29T12:00:00Z".into());
        assert!(identical_open_question(&[withdrawn], "Retry or WontDo?", &spec).is_none());
    }
}
