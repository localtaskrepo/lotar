use crate::cli::args::task::CommentAskArgs;
use crate::cli::handlers::CommandHandler;
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::mutation::{LoadedTask, load_task};
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::instance_writes;
use crate::services::task_questions::{AddedComment, AnswerInput, CommentRequest, DraftedQuestion, OPTION_SET_FIELDS, QuestionBackground, background_date};
use crate::services::task_reviews::parse_finding;
use crate::services::task_service::TaskService;
use crate::types::{CommentQuestion, CommentReport, CommentReview, OptionSet, QuestionOption, TaskComment};
use crate::utils::time;
use crate::workspace::TasksDirectoryResolver;
use serde_json::{Map, Value};

const COMMENT_PREVIEW_EXPLANATION: &str = "comments append to the task log with the current UTC timestamp; dry-run skips persistence";
const COMMENT_LIST_EXPLANATION: &str = "Displays stored comments in chronological order; use --dry-run with text to preview an addition.";

/// Handler for adding or listing task comments
pub struct CommentHandler;

pub struct CommentArgs {
    pub task_id: String,
    pub text: Option<String>,
    pub explicit_project: Option<String>,
    pub dry_run: bool,
    pub explain: bool,
    pub ask: CommentAskArgs,
    /// A hand-off report stored with the new comment (DEV-490).
    pub report: Option<CommentReport>,
}

impl CommentArgs {
    pub fn new(task_id: String, text: Option<String>, explicit_project: Option<String>, dry_run: bool, explain: bool) -> Self {
        Self { task_id, text, explicit_project, dry_run, explain, ask: CommentAskArgs::default(), report: None }
    }

    pub fn with_ask(mut self, ask: CommentAskArgs) -> Self {
        self.ask = ask;
        self
    }

    pub fn with_report(mut self, report: Option<CommentReport>) -> Self {
        self.report = report;
        self
    }
}

/// What `lotar comment` writes: plain text, a question, an answer or a
/// review, or a change to an existing comment (DEV-809).
enum CommentKind {
    Plain(String),
    /// `background` is the comment text, saved as its own comment before the question (DEV-2338).
    Question {
        prompt: String,
        question: CommentQuestion,
        background: Option<String>,
    },
    Answer(AnswerInput),
    Review {
        summary: Option<String>,
        review: CommentReview,
    },
    Edit {
        target: String,
        text: String,
    },
    Delete(String),
    Restore(String),
}

impl CommentKind {
    /// `None` lists the comments.
    fn from_args(text: Option<String>, ask: CommentAskArgs) -> LoTaRResult<Option<Self>> {
        if let Some(target) = ask.edit {
            let text = text.ok_or("--edit needs the new text (as the comment text, -m or -F)")?;
            return Ok(Some(Self::Edit { target, text }));
        }
        for (flag, target) in [("--delete", &ask.delete), ("--restore", &ask.restore)] {
            if target.is_some() && text.is_some() {
                return Err(format!("{flag} takes the comment's number or date; leave out the comment text").into());
            }
        }
        if let Some(target) = ask.delete {
            return Ok(Some(Self::Delete(target)));
        }
        if let Some(target) = ask.restore {
            return Ok(Some(Self::Restore(target)));
        }
        if let Some(prompt) = ask.question {
            let question = question_from_args(&ask.options, &ask.sets, ask.recommend, ask.multiple, !ask.no_other)?;
            return Ok(Some(Self::Question { prompt, question, background: text }));
        }
        if let Some(verdict) = ask.review {
            let blocking = ask.blockers.iter().map(|raw| parse_finding(raw, true));
            let findings = ask.findings.iter().map(|raw| parse_finding(raw, false)).chain(blocking).collect();
            return Ok(Some(Self::Review { summary: text, review: CommentReview { verdict, commit: ask.commit, findings, extra: Default::default() } }));
        }
        if let Some(keys) = ask.answer {
            let choice = keys.split(',').map(str::trim).filter(|key| !key.is_empty()).map(str::to_string).collect();
            return Ok(Some(Self::Answer(AnswerInput { to: ask.to, choice, note: text, via: ask.via, relayed_by: ask.relayed_by })));
        }
        Ok(text.map(Self::Plain))
    }
}

/// The question that `--option` and `--set` describe.
fn question_from_args(options: &[String], sets: &[String], recommended: Option<String>, multiple: bool, other: bool) -> LoTaRResult<CommentQuestion> {
    let mut parsed: Vec<QuestionOption> = Vec::new();
    for raw in options {
        let (key, label) = raw.split_once(':').ok_or_else(|| format!("--option '{raw}' needs the form \"<key>: <label>\""))?;
        parsed.push(QuestionOption { key: key.trim().to_string(), label: label.trim().to_string(), set: None, extra: Default::default() });
    }
    for raw in sets {
        let invalid = || format!("--set '{raw}' needs the form \"<key>:<field>=<value>\"");
        let (key, assignment) = raw.split_once(':').ok_or_else(invalid)?;
        let (field, value) = assignment.split_once('=').ok_or_else(invalid)?;
        let (key, field, value) = (key.trim(), field.trim(), value.trim().to_string());
        let option = parsed.iter_mut().find(|option| option.key == key).ok_or_else(|| format!("--set '{raw}': no --option has the key '{key}'"))?;
        let set = option.set.get_or_insert_with(OptionSet::default);
        match field {
            "status" => set.status = Some(value),
            "assignee" => set.assignee = Some(value),
            "reporter" => set.reporter = Some(value),
            "priority" => set.priority = Some(value),
            "type" => set.task_type = Some(value),
            "due_date" | "due" => set.due_date = Some(value),
            "effort" => set.effort = Some(value),
            "tags" | "tag" => set.tags = Some(crate::utils::tags::split_tag_list(&value).map(str::to_string).collect()),
            other => return Err(format!("--set '{raw}': an option cannot set '{other}' (fields: {})", OPTION_SET_FIELDS.join(", ")).into()),
        }
    }
    Ok(CommentQuestion { options: parsed, recommended, multiple, other, extra: Default::default() })
}

impl CommandHandler for CommentHandler {
    type Args = CommentArgs;
    type Result = LoTaRResult<()>;

    fn execute(args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        let CommentArgs { task_id, text, explicit_project, dry_run, explain, mut ask, mut report } = args;
        let include_deleted = ask.deleted;

        let project_hint = explicit_project.as_deref().or(project);
        renderer.log_info(format_args!("comment: begin task_id={} explicit_project={:?}", task_id, project_hint));

        if ask.review.is_some()
            && let Some(value) = &mut report
        {
            if value.commits.len() > 1 || value.commits.iter().any(|commit| commit.what.is_some()) {
                return Err("A review takes one --commit hash without a description".into());
            }
            ask.commit = value.commits.pop().map(|commit| commit.hash);
            if value.is_empty() {
                report = None;
            }
        }
        let blank_given = text.as_deref().is_some_and(|given| given.trim().is_empty());
        let comment = CommentKind::from_args(text.filter(|_| !blank_given), ask)?;
        // A blank text was meant as a comment, not as a request to list them (DEV-1652)
        // or to ask without a background.
        let asks = matches!(comment, Some(CommentKind::Question { .. }));
        let blank_comment = blank_given && (comment.is_none() || asks) && !include_deleted;
        // A report goes with a plain comment, whose text is the prose summary.
        if report.is_some() && !blank_comment {
            match &comment {
                Some(CommentKind::Plain(_) | CommentKind::Question { background: Some(_), .. }) => {}
                Some(CommentKind::Question { .. }) => {
                    return Err("--commit, --dropped, --check and --next need a text next to --question (TEXT, -m or -F): it is saved with them as a comment before the question".into());
                }
                _ => {
                    return Err("A report comment needs its text, the prose summary, and goes without --answer, --review, --edit, --delete or --restore".into());
                }
            }
        }
        if include_deleted && comment.is_some() {
            return Err("--deleted lists the comments; leave out the comment text".into());
        }

        let mut ctx = if comment.is_some() {
            TaskCommandContext::new(resolver, project_hint, Some(task_id.as_str()))?
        } else {
            TaskCommandContext::new_read_only(resolver, project_hint, Some(task_id.as_str()))?
        };

        let LoadedTask { full_id, project_prefix, task } = load_task(&mut ctx, &task_id, project_hint)?;

        renderer.log_debug(format_args!(
            "comment: resolved task={} project={}",
            full_id,
            if project_prefix.trim().is_empty() { "-" } else { project_prefix.as_str() }
        ));

        if blank_comment {
            let without = if asks { "ask the question alone" } else { "list the comments" };
            return Err(format!("The comment on {full_id} was not saved: its text is empty. Leave the text out to {without}.").into());
        }

        let resolved_project = ctx
            .resolved_project_name()
            .map(|value| value.to_string())
            .or_else(|| if project_prefix.trim().is_empty() { None } else { Some(project_prefix.clone()) });

        match comment {
            Some(CommentKind::Plain(body)) => {
                let add_inputs = CommentAddInputs { project: resolved_project.clone(), task, text: body, report, dry_run, explain };
                handle_add_comment(&mut ctx, renderer, &full_id, add_inputs)
            }
            Some(
                CommentKind::Question { background: None, .. }
                | CommentKind::Answer(_)
                | CommentKind::Review { .. }
                | CommentKind::Edit { .. }
                | CommentKind::Delete(_)
                | CommentKind::Restore(_),
            ) if dry_run => Err("--dry-run does not apply to --question without a text, --answer, --review, --edit, --delete or --restore".into()),
            Some(CommentKind::Edit { target, text }) => {
                let index = resolve_comment_target(&task.comments, &target)?;
                let text = text.trim();
                if text.is_empty() {
                    return Err("--edit needs the new text".into());
                }
                let receipt = change_comment(&mut ctx, renderer, &full_id, index, instance_writes::CommentChange::Edit(text))?;
                render_comment_change(renderer, &full_id, resolved_project.as_deref(), &receipt, index, CommentChange::Edit);
                Ok(())
            }
            Some(CommentKind::Delete(target)) => {
                let index = resolve_comment_target(&task.comments, &target)?;
                let receipt = change_comment(&mut ctx, renderer, &full_id, index, instance_writes::CommentChange::Delete)?;
                render_comment_change(renderer, &full_id, resolved_project.as_deref(), &receipt, index, CommentChange::Delete);
                Ok(())
            }
            Some(CommentKind::Restore(target)) => {
                let index = resolve_comment_target(&task.comments, &target)?;
                let receipt = change_comment(&mut ctx, renderer, &full_id, index, instance_writes::CommentChange::Restore)?;
                render_comment_change(renderer, &full_id, resolved_project.as_deref(), &receipt, index, CommentChange::Restore);
                Ok(())
            }
            Some(CommentKind::Question { prompt, question, background }) => {
                let project = resolved_project.as_deref();
                let background = background.map(|text| QuestionBackground { text, report });
                let with_background = background.is_some();
                if dry_run {
                    match TaskService::preview_question(&ctx.storage, &full_id, &task, &prompt, question, background)? {
                        DraftedQuestion::New(comments) => {
                            render_question_preview(renderer, &full_id, project, &comments, live_count(&task.comments) + comments.len(), explain);
                        }
                        DraftedQuestion::AlreadyOpen(open) => {
                            render_identical_question(renderer, &full_id, project, &open, live_count(&task.comments), with_background);
                        }
                    }
                    return Ok(());
                }
                let asked = add_comment(&mut ctx, renderer, &full_id, CommentRequest::Question { prompt, question, background })?;
                if let Some(open) = asked.identical_open.as_deref() {
                    render_identical_question(renderer, &full_id, project, open, live_count(&asked.dto.comments), with_background);
                    return Ok(());
                }
                if with_background {
                    return render_question_with_background(renderer, &full_id, project, &asked.dto);
                }
                render_last_comment(renderer, &full_id, resolved_project.as_deref(), &asked.dto, |comment| comment.question.is_some())
            }
            Some(CommentKind::Answer(answer)) => {
                let dto = add_comment(&mut ctx, renderer, &full_id, CommentRequest::Answer(answer))?.dto;
                render_last_comment(renderer, &full_id, resolved_project.as_deref(), &dto, |comment| comment.answer.is_some())
            }
            Some(CommentKind::Review { summary, review }) => {
                let dto = add_comment(&mut ctx, renderer, &full_id, CommentRequest::Review { summary, review })?.dto;
                render_last_comment(renderer, &full_id, resolved_project.as_deref(), &dto, |comment| comment.review.is_some())
            }
            None => {
                render_comment_list(renderer, &full_id, resolved_project.as_deref(), &task, include_deleted, explain);
                Ok(())
            }
        }
    }
}

struct CommentAddInputs {
    project: Option<String>,
    task: crate::storage::task::Task,
    text: String,
    report: Option<CommentReport>,
    dry_run: bool,
    explain: bool,
}

fn handle_add_comment(ctx: &mut TaskCommandContext, renderer: &OutputRenderer, full_id: &str, inputs: CommentAddInputs) -> LoTaRResult<()> {
    renderer.log_debug("comment: preparing new comment entry");
    if inputs.dry_run {
        let timestamp = time::now_rfc3339();
        let prefix = crate::storage::TaskId::parse(full_id).ok().map(|parsed| parsed.project);
        let author = crate::utils::identity::resolve_current_user_for_project(Some(ctx.storage.root_path.as_path()), prefix.as_deref());
        let text = crate::services::task_service::strip_author_prefix(&inputs.text, author.as_deref())?.to_string();
        let report = inputs.report.map(crate::services::task_service::normalize_report).transpose()?.flatten();
        let entry = TaskComment { report: report.map(Box::new), ..TaskComment::new(timestamp, author, text) };
        render_comment_preview(renderer, full_id, inputs.project.as_deref(), &entry, live_count(&inputs.task.comments) + 1, inputs.explain);
        return Ok(());
    }

    let dto = add_comment(ctx, renderer, full_id, CommentRequest::Plain { text: inputs.text, report: inputs.report })?.dto;
    renderer.log_info("comment: comment persisted");

    let entry = dto.comments.last().ok_or("comment was not stored")?;
    render_comment_success(renderer, full_id, inputs.project.as_deref(), entry, live_count(&dto.comments));
    Ok(())
}

/// Add the comment, through the running instance when one serves the folder (DEV-1030).
fn add_comment(ctx: &mut TaskCommandContext, renderer: &OutputRenderer, full_id: &str, request: CommentRequest) -> LoTaRResult<AddedComment> {
    crate::services::instance_writes::comment(&mut ctx.storage, full_id, request, &|note| renderer.log_info(note))
}

/// Edit, delete or restore a comment, through the running instance when one serves the folder (DEV-1171).
fn change_comment(
    ctx: &mut TaskCommandContext,
    renderer: &OutputRenderer,
    full_id: &str,
    index: usize,
    change: instance_writes::CommentChange<'_>,
) -> LoTaRResult<crate::services::task_service::TaskUpdateReceipt> {
    instance_writes::change_comment(&mut ctx.storage, full_id, index, change, &|note| renderer.log_info(note))
}

/// Report the newest comment of the kind just added: rules the answer's
/// field changes fire may have commented after it.
fn render_last_comment(
    renderer: &OutputRenderer,
    task_id: &str,
    project: Option<&str>,
    dto: &crate::api_types::TaskDTO,
    kind: impl Fn(&TaskComment) -> bool,
) -> LoTaRResult<()> {
    let entry = dto.comments.iter().rev().find(|comment| kind(comment)).ok_or("comment was not stored")?;
    render_comment_success(renderer, task_id, project, entry, live_count(&dto.comments));
    Ok(())
}

/// Report the background and the question after it, known by their dates, so
/// a rule's own question after them is not taken for it.
fn render_question_with_background(renderer: &OutputRenderer, task_id: &str, project: Option<&str>, dto: &crate::api_types::TaskDTO) -> LoTaRResult<()> {
    let index = dto
        .comments
        .windows(2)
        .rposition(|pair| pair[0].question.is_none() && pair[1].question.is_some() && background_date(&pair[1].date).as_ref() == Some(&pair[0].date))
        .ok_or("comment was not stored")?;
    let total = live_count(&dto.comments);
    match renderer.format {
        OutputFormat::Json => {
            let payload = question_payload("success", task_id, project, &dto.comments[index], &dto.comments[index + 1], total);
            renderer.emit_json(&Value::Object(payload));
        }
        _ => renderer.emit_success(format_args!("Comment #{} and question #{} added to {task_id} ({total} total)", index + 1, index + 2)),
    }
    Ok(())
}

/// `added_comment` is the question, as when it is asked alone.
fn question_payload(status: &str, task_id: &str, project: Option<&str>, background: &TaskComment, question: &TaskComment, total: usize) -> Map<String, Value> {
    let mut payload = build_comment_payload(status, "task.comment", task_id, total);
    payload.insert("background_comment".to_string(), comment_to_json(background));
    payload.insert("added_comment".to_string(), comment_to_json(question));
    insert_project(&mut payload, project);
    payload
}

fn render_question_preview(renderer: &OutputRenderer, task_id: &str, project: Option<&str>, comments: &[TaskComment], total_after: usize, explain: bool) {
    let [background, question] = comments else { return };
    match renderer.format {
        OutputFormat::Json => {
            let mut payload = question_payload("preview", task_id, project, background, question, total_after);
            insert_explain(&mut payload, explain.then_some(COMMENT_PREVIEW_EXPLANATION));
            renderer.emit_json(&Value::Object(payload));
        }
        _ => {
            renderer.emit_info(format_args!("DRY RUN: Would add a comment and a question to {task_id} ({total_after} total)"));
            renderer.emit_info(format_args!("Comment: {}", background.text));
            for line in background.report.as_deref().into_iter().flat_map(report_lines) {
                renderer.emit_info(format_args!("  {line}"));
            }
            renderer.emit_info(format_args!("Question: {}", question.text));
            if explain {
                renderer.emit_info(COMMENT_PREVIEW_EXPLANATION);
            }
        }
    }
}

/// The question was already open: nothing was written (DEV-949), also not
/// the text given with it.
fn render_identical_question(renderer: &OutputRenderer, task_id: &str, project: Option<&str>, open: &str, total: usize, with_background: bool) {
    match renderer.format {
        OutputFormat::Json => {
            let mut payload = build_comment_payload("skipped", "task.comment", task_id, total);
            payload.insert("open_question".to_string(), Value::String(open.to_string()));
            insert_project(&mut payload, project);
            renderer.emit_json(&Value::Object(payload));
        }
        _ => {
            let text = if with_background { "; the comment text was not saved either: send it without --question to add it" } else { "" };
            renderer.emit_info(format_args!("Not posted: {task_id} has this question open since {open}{text}"));
        }
    }
}

fn render_comment_preview(renderer: &OutputRenderer, task_id: &str, project: Option<&str>, comment: &TaskComment, total_after: usize, explain: bool) {
    match renderer.format {
        OutputFormat::Json => {
            let mut payload = build_comment_payload("preview", "task.comment", task_id, total_after);
            payload.insert("added_comment".to_string(), comment_to_json(comment));
            insert_project(&mut payload, project);
            insert_explain(&mut payload, explain.then_some(COMMENT_PREVIEW_EXPLANATION));
            renderer.emit_json(&Value::Object(payload));
        }
        _ => {
            renderer.emit_info(format_args!("DRY RUN: Would add comment to {} ({} total)", task_id, total_after));
            if explain {
                renderer.emit_info(COMMENT_PREVIEW_EXPLANATION);
            }
        }
    }
}

fn render_comment_success(renderer: &OutputRenderer, task_id: &str, project: Option<&str>, comment: &TaskComment, total: usize) {
    match renderer.format {
        OutputFormat::Json => {
            let mut payload = build_comment_payload("success", "task.comment", task_id, total);
            payload.insert("added_comment".to_string(), comment_to_json(comment));
            insert_project(&mut payload, project);
            renderer.emit_json(&Value::Object(payload));
        }
        _ => {
            renderer.emit_success(format_args!("Comment added to {} ({} total)", task_id, total));
        }
    }
}

/// The comments a list shows: deleted ones only with `--deleted` (DEV-809),
/// each with its stored index, so numbers don't shift.
fn listed_comments(comments: &[TaskComment], include_deleted: bool) -> Vec<(usize, &TaskComment)> {
    comments.iter().enumerate().filter(|(_, comment)| include_deleted || !comment.is_deleted()).collect()
}

fn live_count(comments: &[TaskComment]) -> usize {
    crate::types::live_comments(comments).count()
}

fn render_comment_list(
    renderer: &OutputRenderer,
    task_id: &str,
    project: Option<&str>,
    task: &crate::storage::task::Task,
    include_deleted: bool,
    explain: bool,
) {
    let listed = listed_comments(&task.comments, include_deleted);
    match renderer.format {
        OutputFormat::Json => {
            let items: Vec<_> = listed.iter().map(|(index, comment)| numbered_comment_json(*index, comment)).collect();
            let mut payload = build_comment_payload("ok", "task.comment.list", task_id, items.len());
            payload.insert("items".to_string(), Value::Array(items));
            insert_project(&mut payload, project);
            insert_explain(&mut payload, explain.then_some(COMMENT_LIST_EXPLANATION));
            renderer.emit_json(&Value::Object(payload));
        }
        _ => {
            if listed.is_empty() {
                renderer.emit_success(format_args!("No comments for {}.", task_id));
            } else {
                let open = crate::types::open_questions(&task.comments);
                for (index, c) in listed {
                    let author = c.author.as_deref().map(|author| format!("{author}: ")).unwrap_or_default();
                    let marker = comment_marker(c, open.contains(&index));
                    renderer.emit_raw_stdout(format_args!("#{}  {}  {marker}{author}{}", index + 1, c.date, c.text));
                    if let Some(report) = &c.report {
                        for line in report_lines(report) {
                            renderer.emit_raw_stdout(format_args!("    {line}"));
                        }
                    }
                }
            }
            if explain {
                renderer.emit_info(COMMENT_LIST_EXPLANATION);
            }
        }
    }
}

/// The comment `target` names: its number as listed (1-based) or its
/// date, exact or a unique start of it.
fn resolve_comment_target(comments: &[TaskComment], target: &str) -> LoTaRResult<usize> {
    let target = target.trim();
    if let Ok(number) = target.parse::<usize>() {
        return match number {
            1.. if number <= comments.len() => Ok(number - 1),
            _ => Err(format!("No comment #{number}: the ticket has {} comments (lotar comment <ID> --deleted lists them all)", comments.len()).into()),
        };
    }
    if target.is_empty() {
        return Err("Give the comment's number (as listed) or its date".into());
    }
    if let Some(index) = comments.iter().position(|comment| comment.date == target) {
        return Ok(index);
    }
    let mut matches = comments.iter().enumerate().filter(|(_, comment)| comment.date.starts_with(target));
    match (matches.next(), matches.next()) {
        (Some((index, _)), None) => Ok(index),
        (Some(_), Some(_)) => Err(format!("Several comments were written at '{target}'; give the full date or the number").into()),
        (None, _) => Err(format!("No comment was written at '{target}'").into()),
    }
}

#[derive(Clone, Copy)]
enum CommentChange {
    Edit,
    Delete,
    Restore,
}

fn render_comment_change(
    renderer: &OutputRenderer,
    task_id: &str,
    project: Option<&str>,
    receipt: &crate::services::task_service::TaskUpdateReceipt,
    index: usize,
    change: CommentChange,
) {
    let (action, done, unchanged) = match change {
        CommentChange::Edit => ("task.comment.edit", "updated", "already has this text"),
        CommentChange::Delete => ("task.comment.delete", "deleted", "is deleted already"),
        CommentChange::Restore => ("task.comment.restore", "restored", "is not deleted"),
    };
    let number = index + 1;
    match renderer.format {
        OutputFormat::Json => {
            let mut payload = build_comment_payload(if receipt.changed { "success" } else { "unchanged" }, action, task_id, live_count(&receipt.dto.comments));
            payload.insert("index".to_string(), Value::from(number));
            if let Some(comment) = receipt.dto.comments.get(index) {
                payload.insert("comment".to_string(), comment_to_json(comment));
            }
            insert_project(&mut payload, project);
            renderer.emit_json(&Value::Object(payload));
        }
        _ if receipt.changed => renderer.emit_success(format_args!("Comment #{number} {done} on {task_id}")),
        _ => renderer.emit_info(format_args!("Comment #{number} on {task_id} {unchanged}; nothing changed")),
    }
}

fn build_comment_payload(status: &str, action: &str, task_id: &str, count: usize) -> Map<String, Value> {
    let mut payload = Map::with_capacity(4);
    payload.insert("status".to_string(), Value::String(status.to_string()));
    payload.insert("action".to_string(), Value::String(action.to_string()));
    payload.insert("task_id".to_string(), Value::String(task_id.to_string()));
    payload.insert("comments".to_string(), Value::from(count));
    payload
}

/// The text-mode label before a comment: an open question or a review's verdict.
pub(crate) fn comment_marker(comment: &TaskComment, open_question: bool) -> String {
    if comment.is_deleted() {
        return "[deleted] ".to_string();
    }
    if open_question {
        return "[open question] ".to_string();
    }
    comment.review.as_ref().map(|review| format!("[review: {}] ", review.verdict)).unwrap_or_default()
}

fn comment_to_json(comment: &TaskComment) -> Value {
    serde_json::to_value(comment).unwrap_or_else(|_| serde_json::json!({ "date": comment.date, "text": comment.text }))
}

/// A listed comment with `number`, its 1-based stored position (DEV-828):
/// the `#N` that `--edit/--delete/--restore` take, which counting the
/// items gets wrong once a comment above is deleted.
pub(crate) fn numbered_comment_json(index: usize, comment: &TaskComment) -> Value {
    let mut value = comment_to_json(comment);
    if let Value::Object(map) = &mut value {
        map.insert("number".to_string(), Value::from(index + 1));
    }
    value
}

/// A report as text lines, e.g. "check npm test: not run (no browser)", so a
/// missing "not run" shows next to the checks that ran.
pub fn report_lines(report: &CommentReport) -> Vec<String> {
    let mut lines = Vec::new();
    for commit in &report.commits {
        lines.push(match &commit.what {
            Some(what) => format!("commit {}: {what}", commit.hash),
            None => format!("commit {}", commit.hash),
        });
    }
    for commit in &report.dropped {
        lines.push(match &commit.what {
            Some(why) => format!("dropped {}: {why}", commit.hash),
            None => format!("dropped {}", commit.hash),
        });
    }
    for check in &report.checks {
        let result = check.result.replace('_', " ");
        lines.push(match &check.reason {
            Some(reason) => format!("check {}: {result} ({reason})", check.command),
            None => format!("check {}: {result}", check.command),
        });
    }
    if let Some(next) = &report.next {
        lines.push(format!("next: {next}"));
    }
    lines
}

fn insert_project(payload: &mut Map<String, Value>, project: Option<&str>) {
    let trimmed = project.and_then(|candidate| {
        let value = candidate.trim();
        if value.is_empty() { None } else { Some(value) }
    });
    insert_optional_string(payload, "project", trimmed);
}

fn insert_explain(payload: &mut Map<String, Value>, explain: Option<&str>) {
    insert_optional_string(payload, "explain", explain);
}

fn insert_optional_string(payload: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(content) = value {
        payload.insert(key.to_string(), Value::String(content.to_string()));
    }
}

/// The comment text from one of `-F <file>` (`-F -` reads stdin), `-m` or
/// the positional text (a lone `-` reads stdin too, DEV-776), else piped
/// stdin. More than one of them is refused, so none is dropped (DEV-791).
/// An unreadable file is an error with its path (DEV-282: it used to fall back to listing comments
/// with exit 0). Piped stdin is only read when data shows up promptly, so
/// listing comments never hangs on a pipe that stays open with nothing in
/// it (agents, CI, `ssh -T`). `None` when no text was given, which a silent or
/// blank pipe without `-F -` counts as; a blank text given explicitly is
/// returned, so the caller can refuse it (DEV-1652).
pub fn resolve_comment_text(file: Option<String>, message: Option<String>, text: Option<String>) -> LoTaRResult<Option<String>> {
    use std::io::Read;
    let trim = |s: String| s.trim_end_matches(['\n', '\r']).to_string();
    let given: Vec<&str> =
        [(file.is_some(), "-F"), (message.is_some(), "-m"), (text.is_some(), "TEXT")].into_iter().filter_map(|(set, name)| set.then_some(name)).collect();
    if given.len() > 1 {
        return Err(format!(
            "Give the comment once, not with {}: only one of them would be saved. Hint: use one of -m <text>, -F <file>, -F - (stdin), or TEXT (a lone - reads stdin).",
            given.join(" and ")
        ).into());
    }
    let (file, text) = match (file, text) {
        (None, Some(text)) if text == "-" => (Some(text), None),
        other => other,
    };
    if let Some(path) = file {
        if path == "-" {
            let mut buffer = String::new();
            std::io::stdin().read_to_string(&mut buffer).map_err(|e| format!("Failed to read the comment from stdin: {e}"))?;
            return Ok(Some(trim(buffer)));
        }
        return std::fs::read_to_string(&path).map(|content| Some(trim(content))).map_err(|e| format!("Failed to read --file '{path}': {e}").into());
    }
    Ok(message.or(text).or_else(|| read_piped_stdin().map(trim).filter(|piped| !piped.trim().is_empty())))
}

/// Stdin when it is a file or a pipe that delivers data within a moment;
/// `None` for a terminal or a silent pipe.
fn read_piped_stdin() -> Option<String> {
    use std::io::{IsTerminal, Read};
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let fd = stdin.as_raw_fd();
        let ready = |timeout_ms: i32| {
            let mut poll = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            // SAFETY: poll on our own stdin descriptor.
            unsafe { libc::poll(&mut poll, 1, timeout_ms) > 0 }
        };
        if !ready(200) {
            return None;
        }
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        let mut handle = stdin.lock();
        loop {
            match handle.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
            }
            // Stop when the writer goes quiet without closing the pipe.
            if !ready(500) {
                break;
            }
        }
        Some(String::from_utf8_lossy(&out).into_owned())
    }
    #[cfg(not(unix))]
    {
        let mut buffer = String::new();
        stdin.lock().read_to_string(&mut buffer).ok()?;
        Some(buffer)
    }
}
