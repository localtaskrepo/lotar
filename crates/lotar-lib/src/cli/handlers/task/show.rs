//! `lotar show <id>...` (DEV-18): tasks with everything on them.

use crate::api_types::TaskDTO;
use crate::cli::args::task::split_ids;
use crate::cli::args::{CommentNumbers, TaskShowArgs};
use crate::cli::handlers::comment::numbered_comment_json;
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::cli::handlers::task::elsewhere::ReadTarget;
use crate::cli::handlers::task::mutation::load_task_including_deleted;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::attachment_service::shorten_attachment_links;
use crate::services::description_edit::count_checkboxes;
use crate::types::TaskComment;
use crate::workspace::TasksDirectoryResolver;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

/// How long a comment's line in `--brief` may get (DEV-884).
const BRIEF_COMMENT_CHARS: usize = 200;

/// What `--fields` prints (DEV-2484): the JSON key and the label of each line.
/// Both can name the field (DEV-2532).
const FIELDS: [(&str, &str); 19] = [
    ("id", "ID"),
    ("url", "URL"),
    ("title", "Title"),
    ("status", "Status"),
    ("priority", "Priority"),
    ("task_type", "Type"),
    ("deleted_at", "Deleted"),
    ("archived", "Archived"),
    ("assignee", "Assignee"),
    ("reporter", "Reporter"),
    ("due_date", "Due"),
    ("effort", "Effort"),
    ("tags", "Tags"),
    ("sprints", "Sprints"),
    ("releases", "Releases"),
    ("created", "Created"),
    ("modified", "Modified"),
    (CUSTOM_FIELDS, "Custom fields"),
    (CHECKBOXES, "Checkboxes"),
];
const CUSTOM_FIELDS: &str = "custom_fields";
const CHECKBOXES: &str = "checkboxes";

/// What agents ask `--fields` for that it never prints, and what does.
const PRINTED_ELSEWHERE: [(&str, &str); 3] = [
    ("description", "lotar show <ID> --description"),
    ("comments", "lotar show <ID> --brief, --comment <N> or --last <N>"),
    ("relationships", "lotar task relationships <ID>"),
];

/// A field named with `--fields`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Field {
    BuiltIn { key: &'static str, label: &'static str },
    Custom(String),
}

/// How many attachments `--brief`, `--last` and `--comment` name in full, in
/// the references and in each text; more are shortened (DEV-2478).
const NAMED_ATTACHMENTS: usize = 5;

pub fn handle_show(args: &TaskShowArgs, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let view = View { brief: args.brief, last: args.last, fields: None, description: args.description };
    let (ids, names) = ids_and_field_names(args)?;
    let [id] = ids.as_slice() else {
        if args.comment.is_some() {
            return Err("--comment reads the comments of one ticket; name only one".into());
        }
        return show_several(&ids, names.as_deref(), view, project, resolver, renderer);
    };
    let found = Found::load(id, project, resolver)?;
    let fields = names.map(|names| named_fields(&names, std::slice::from_ref(&found))).transpose()?;
    let view = View { fields: fields.as_deref(), ..view };
    match (&args.comment, args.last) {
        (Some(CommentNumbers::One(number)), _) => show_comment(&found, *number, renderer),
        (Some(CommentNumbers::Several { alone, ranges }), _) => show_listed(&found, alone, ranges, renderer),
        (None, Some(last)) if !view.brief => {
            let newest = found.newest(last);
            print_comments(&found, &newest, &[], renderer);
            if newest.is_empty() {
                renderer.emit_info(format_args!("No comments for {}.", found.task.id));
            }
            Ok(())
        }
        (None, _) => {
            match renderer.format {
                OutputFormat::Json => renderer.emit_json(&found.json(view)?),
                OutputFormat::Text => found.print_text(view, renderer),
            }
            Ok(())
        }
    }
}

/// The ticket IDs and, with `--fields`, the field names: those given as its value
/// (`--fields=status`) and every other word that is no ID (DEV-2532).
fn ids_and_field_names(args: &TaskShowArgs) -> LoTaRResult<(Vec<String>, Option<Vec<String>>)> {
    let words = split_ids(&args.ids);
    let Some(values) = &args.fields else {
        return Ok((words, None));
    };
    // A blank word stays an ID, which has its own error.
    let (ids, more): (Vec<_>, Vec<_>) = words.into_iter().partition(|word| word.trim().is_empty() || looks_like_id(word));
    if ids.is_empty() {
        return Err(format!("--fields needs a ticket ID (such as AUTH-123 or 123); '{}' is none", more.join(", ")).into());
    }
    let names = values.iter().flat_map(|value| crate::utils::tags::split_tag_list(value)).map(str::to_string).chain(more).collect();
    Ok((ids, Some(names)))
}

/// `12`, `DEV-12`, `lotar:DEV-12`: a number, or a word that ends in one.
fn looks_like_id(word: &str) -> bool {
    word.rsplit(['-', ':']).next().is_some_and(crate::storage::identity::is_bare_number)
}

/// The fields `names` mean, each once: a built-in one before a custom one,
/// which one of the tickets has or its project declares. One error for all
/// names that are neither.
fn named_fields(names: &[String], tickets: &[Found]) -> LoTaRResult<Vec<Field>> {
    let mut custom: Vec<&str> = Vec::new();
    for name in tickets.iter().flat_map(|found| found.task.custom_fields.keys().chain(&found.declared)) {
        if !custom.contains(&name.as_str()) {
            custom.push(name);
        }
    }
    let mut fields = Vec::new();
    let mut unknown: Vec<&str> = Vec::new();
    for name in names {
        let built_in = FIELDS.iter().find(|(key, label)| key.eq_ignore_ascii_case(name) || label.eq_ignore_ascii_case(name));
        let field = match built_in {
            Some((key, label)) => Field::BuiltIn { key, label },
            None => match custom.iter().find(|known| *known == name).or_else(|| custom.iter().find(|known| crate::types::eq_letters(known, name))) {
                Some(known) => Field::Custom((*known).to_string()),
                None => {
                    if !unknown.contains(&name.as_str()) {
                        unknown.push(name);
                    }
                    continue;
                }
            },
        };
        if !fields.contains(&field) {
            fields.push(field);
        }
    }
    if unknown.is_empty() {
        return Ok(fields);
    }
    let mut message = format!("--fields has no field '{}'.", unknown.join("', '"));
    for (name, command) in PRINTED_ELSEWHERE {
        if unknown.iter().any(|unknown| unknown.eq_ignore_ascii_case(name)) {
            message.push_str(&format!(" For {name}: {command}."));
        }
    }
    // The label as the name where it is one word: `type`, `due`.
    let built_in = FIELDS.iter().map(|(key, label)| if label.contains(' ') { (*key).to_string() } else { label.to_ascii_lowercase() });
    let valid: Vec<String> = built_in.chain(custom.into_iter().map(str::to_string)).collect();
    message.push_str(&format!(" Valid names: {}", valid.join(", ")));
    Err(message.into())
}

/// How much of a ticket and its comments to show.
#[derive(Clone, Copy)]
struct View<'a> {
    /// Cut each comment to one line, but for the `last` ones (DEV-884).
    brief: bool,
    /// The newest comments to show in full; without `brief`, only these (DEV-1708).
    last: Option<usize>,
    /// Only the title and these fields; when empty, every field line that is
    /// set and the checkbox count (DEV-2484).
    fields: Option<&'a [Field]>,
    /// Only the title and the description (DEV-2549).
    description: bool,
}

/// The index of the `last`th newest comment, deleted ones not counted: this
/// and later ones are the newest. Past the end when there are none.
fn newest_from(comments: &[TaskComment], last: usize) -> usize {
    let live: Vec<usize> = crate::types::live_comments(comments).map(|(index, _)| index).collect();
    live.get(live.len().saturating_sub(last)).copied().unwrap_or(comments.len())
}

/// A task that was looked up, and where it was found.
struct Found {
    target: ReadTarget,
    task: TaskDTO,
    storage_root: PathBuf,
    /// The custom fields its project declares.
    declared: Vec<String>,
}

impl Found {
    fn load(id: &str, project: Option<&str>, resolver: &TasksDirectoryResolver) -> LoTaRResult<Self> {
        let target = ReadTarget::find(id, resolver)?;
        let mut ctx = TaskCommandContext::for_reading(&target.resolver, project, Some(&target.id))?;
        let loaded = load_task_including_deleted(&mut ctx, &target.id, project).map_err(|e| target.explain(e.to_string()))?;
        // Loading sets the config to that of the ticket's own project.
        let declared = ctx.config.custom_fields.get_suggestions();
        Ok(Self { task: loaded.task, storage_root: ctx.storage_root().to_path_buf(), declared, target })
    }

    fn print_text(&self, view: View, renderer: &OutputRenderer) {
        self.target.announce(renderer);
        renderer.emit_raw_stdout(render_task_text(&self.task, &self.target.resolver.path, view));
    }

    /// The newest `last` comments under the ticket's ID and title, for `--last`
    /// with several tickets (DEV-1708).
    fn print_newest(&self, last: usize, renderer: &OutputRenderer) {
        let comments = self.newest(last);
        let text = if comments.is_empty() { format!("No comments for {}.", self.task.id) } else { self.comments_text(&comments) };
        self.target.announce(renderer);
        renderer.emit_raw_stdout(format!("{}  {}\n{text}", self.task.id, self.task.title));
    }

    fn newest(&self, last: usize) -> Vec<(usize, &TaskComment)> {
        let from = newest_from(&self.task.comments, last);
        crate::types::live_comments(&self.task.comments).filter(|(index, _)| *index >= from).collect()
    }

    /// These comments in full, a blank line between them.
    fn comments_text(&self, comments: &[(usize, &TaskComment)]) -> String {
        let open = crate::types::open_questions(&self.task.comments);
        let texts: Vec<_> =
            comments.iter().map(|(index, comment)| comment_text(*index, comment, open.contains(index), Some(&self.task.id)).trim().to_string()).collect();
        texts.join("\n\n")
    }

    fn json(&self, view: View) -> LoTaRResult<Value> {
        if let Some(fields) = view.fields {
            return self.fields_json(fields);
        }
        if view.description {
            return Ok(json!({ "id": self.task.id, "title": self.task.title, "description": self.task.description }));
        }
        let View { brief, last, .. } = view;
        let mut task = self.task.clone();
        let from = newest_from(&task.comments, last.unwrap_or(0));
        if brief {
            for comment in &mut task.comments[..from] {
                comment.text = brief_line(&comment.text, BRIEF_COMMENT_CHARS);
                comment.report = None;
                comment.review = None;
            }
        }
        // Deleted comments are left out (DEV-809), so whatever reads this
        // (the inbox mirror) sees a withdrawn question as gone; the others
        // carry their stored `number` (DEV-828).
        let comments: Vec<_> = crate::types::live_comments(&task.comments)
            .filter(|(index, _)| brief || last.is_none() || *index >= from)
            .map(|(index, comment)| numbered_comment_json(index, comment))
            .collect();
        let mut value = serde_json::to_value(&task).map_err(|e| format!("Failed to serialize {}: {e}", task.id))?;
        if let Some(object) = value.as_object_mut() {
            object.insert("comments".to_string(), Value::Array(comments));
            let cost = crate::services::agent_job_service::ticket_agent_cost(&self.storage_root, &task);
            object.insert("agent_cost".to_string(), json!(cost));
            if brief {
                object.remove("history");
            }
        }
        Ok(value)
    }

    /// The task's JSON for `--fields`: its fields as in the full JSON, and
    /// `checkboxes` when the description has some. With names only the ID, the
    /// title and those, `null` where the full JSON leaves one out.
    fn fields_json(&self, named: &[Field]) -> LoTaRResult<Value> {
        let mut value = serde_json::to_value(&self.task).map_err(|e| format!("Failed to serialize {}: {e}", self.task.id))?;
        if let Some(object) = value.as_object_mut() {
            object.retain(|key, _| FIELDS.iter().any(|(field, _)| field == key));
            if let Some((done, total)) = ticked_checkboxes(&self.task) {
                object.insert("checkboxes".to_string(), json!({ "done": done, "total": total }));
            }
            if !named.is_empty() {
                return Ok(self.named_json(object, named));
            }
        }
        Ok(value)
    }

    /// The ID, the title and the `named` ones of `all` fields.
    fn named_json(&self, all: &serde_json::Map<String, Value>, named: &[Field]) -> Value {
        let value = |key: &str| all.get(key).cloned().unwrap_or(if key == "archived" { json!(false) } else { Value::Null });
        let mut shown = serde_json::Map::new();
        for key in ["id", "title"] {
            shown.insert(key.to_string(), value(key));
        }
        let mut custom = serde_json::Map::new();
        for field in named {
            match field {
                Field::BuiltIn { key, .. } if *key == CUSTOM_FIELDS => {
                    custom.extend(value(key).as_object().cloned().unwrap_or_default());
                }
                Field::BuiltIn { key, .. } => {
                    shown.insert((*key).to_string(), value(key));
                }
                Field::Custom(name) => {
                    let name = custom_field_name(&self.task, name);
                    custom.insert(name.to_string(), all.get(CUSTOM_FIELDS).and_then(|fields| fields.get(name)).cloned().unwrap_or(Value::Null));
                }
            }
        }
        if named.iter().any(|field| matches!(field, Field::Custom(_) | Field::BuiltIn { key: CUSTOM_FIELDS, .. })) {
            shown.insert(CUSTOM_FIELDS.to_string(), Value::Object(custom));
        }
        Value::Object(shown)
    }

    /// Comment `#number` and its index, unless there is none or it is deleted.
    fn comment(&self, number: usize) -> LoTaRResult<(usize, &TaskComment)> {
        let comments = &self.task.comments;
        crate::types::live_comments(comments).find(|(index, _)| index + 1 == number).ok_or_else(|| {
            let range = if comments.is_empty() { "it has no comments".to_string() } else { format!("comments are #1 to #{}", comments.len()) };
            format!("{} has no comment #{number}: {range}, deleted ones left out", self.task.id).into()
        })
    }

    /// The comments the ticket has, as in `it has comments #1 to #3, #5`.
    fn which_comments(&self) -> String {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for (index, _) in crate::types::live_comments(&self.task.comments) {
            match runs.last_mut() {
                Some((_, last)) if *last == index => *last += 1,
                _ => runs.push((index + 1, index + 1)),
            }
        }
        if runs.is_empty() {
            return "it has no comments".to_string();
        }
        let runs: Vec<_> = runs.iter().map(|(first, last)| if first == last { format!("#{first}") } else { format!("#{first} to #{last}") }).collect();
        format!("it has comments {}", runs.join(", "))
    }
}

/// Each ticket once, in the order given; one that can't be read is an error
/// after the others are printed (DEV-1554). A wrong name among the `names` of
/// `--fields` is an error before any is printed.
fn show_several(
    ids: &[String],
    names: Option<&[String]>,
    view: View,
    project: Option<&str>,
    resolver: &TasksDirectoryResolver,
    renderer: &OutputRenderer,
) -> LoTaRResult<()> {
    let mut asked = HashSet::new();
    let mut seen = HashSet::new();
    let mut tickets = Vec::new();
    let mut not_found = Vec::new();
    let mut errors = Vec::new();
    for id in ids.iter().filter(|id| asked.insert(id.as_str())) {
        match Found::load(id, project, resolver) {
            Ok(found) => {
                // `12`, `DEV-12`, `lotar:DEV-12` and a moved task's old ID can name one ticket.
                let folder = &found.target.resolver.path;
                if seen.insert((folder.canonicalize().unwrap_or_else(|_| folder.clone()), found.task.id.clone())) {
                    tickets.push(found);
                }
            }
            Err(error) => {
                not_found.push(id);
                errors.push(error);
            }
        }
    }
    // Without any ticket the custom fields are unknown, and the IDs are the error.
    let fields = names.filter(|_| !tickets.is_empty()).map(|names| named_fields(names, &tickets)).transpose()?;
    let view = View { fields: fields.as_deref(), ..view };
    match renderer.format {
        OutputFormat::Json => {
            let tasks = tickets.iter().map(|found| found.json(view)).collect::<LoTaRResult<Vec<_>>>()?;
            renderer.emit_json(&json!({ "tasks": tasks, "not_found": not_found }));
        }
        OutputFormat::Text => {
            for (index, found) in tickets.iter().enumerate() {
                if index > 0 {
                    renderer.emit_raw_stdout("");
                }
                match view.last {
                    Some(last) if !view.brief => found.print_newest(last, renderer),
                    _ => found.print_text(view, renderer),
                }
            }
        }
    }
    report(errors, renderer)
}

fn show_comment(found: &Found, number: usize, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let (index, comment) = found.comment(number)?;
    found.target.announce(renderer);
    match renderer.format {
        OutputFormat::Json => renderer.emit_json(comment),
        OutputFormat::Text => {
            let open = crate::types::open_questions(&found.task.comments).contains(&index);
            renderer.emit_raw_stdout(comment_text(index, comment, open, Some(&found.task.id)).trim());
        }
    }
    Ok(())
}

/// The comments a `--comment` list names, in number order, each once. A number
/// given `alone` that doesn't exist and a range without any comment are errors
/// after the others are printed (DEV-1554); a range that holds some leaves the
/// missing ones out, and one line says which there are (DEV-1723).
fn show_listed(found: &Found, alone: &BTreeSet<usize>, ranges: &BTreeSet<(usize, usize)>, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let live: BTreeSet<usize> = crate::types::live_comments(&found.task.comments).map(|(index, _)| index + 1).collect();
    let mut numbers: BTreeSet<usize> = alone.intersection(&live).copied().collect();
    let not_found: Vec<usize> = alone.difference(&live).copied().collect();
    let mut errors: Vec<LoTaRError> = not_found.iter().filter_map(|number| found.comment(*number).err()).collect();
    let mut left_out = false;
    for &(first, last) in ranges {
        let held: Vec<usize> = live.range(first..=last).copied().collect();
        if held.is_empty() {
            errors.push(format!("{} has no comment in {first}-{last}: {}", found.task.id, found.which_comments()).into());
            continue;
        }
        // A missing number that is also given alone has its own error.
        left_out |= (first..=last).any(|number| !live.contains(&number) && !alone.contains(&number));
        numbers.extend(held);
    }
    let comments: Vec<_> = crate::types::live_comments(&found.task.comments).filter(|(index, _)| numbers.contains(&(index + 1))).collect();
    print_comments(found, &comments, &not_found, renderer);
    if left_out {
        renderer.emit_raw_stderr(renderer.render_info(format_args!("{}: {}", found.task.id, found.which_comments())));
    }
    report(errors, renderer)
}

/// These comments in full; as text, nothing when there are none.
fn print_comments(found: &Found, comments: &[(usize, &TaskComment)], not_found: &[usize], renderer: &OutputRenderer) {
    match renderer.format {
        OutputFormat::Json => {
            let comments: Vec<_> = comments.iter().map(|(index, comment)| numbered_comment_json(*index, comment)).collect();
            renderer.emit_json(&json!({ "id": found.task.id, "comments": comments, "not_found": not_found }));
        }
        OutputFormat::Text if !comments.is_empty() => {
            found.target.announce(renderer);
            renderer.emit_raw_stdout(found.comments_text(comments));
        }
        OutputFormat::Text => {}
    }
}

/// Print all errors but the last, which the caller prints as the command's own.
fn report(mut errors: Vec<LoTaRError>, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let last = errors.pop();
    for error in &errors {
        renderer.emit_error(error);
    }
    last.map_or(Ok(()), Err)
}

/// The first line of `text`, cut at `max` characters with `…`.
pub(super) fn brief_line(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or_default().trim_end();
    let cut: String = line.chars().take(max).collect();
    let more = cut.len() < line.len() || text.trim_end().lines().nth(1).is_some();
    if more { format!("{cut}…") } else { cut }
}

/// The description or comment `text` with many attachment links cut to their
/// captions, and the line that says so; `exact` is the command that prints
/// the text as stored. `None` when it has few (DEV-2478).
fn short_text(text: &str, id: &str, exact: &str) -> Option<(String, String)> {
    let (short, count) = shorten_attachment_links(text, NAMED_ATTACHMENTS)?;
    let note = format!(
        "(Not the exact text: {count} attachment links shortened to their captions. Names and paths: {}. Exact text, for an edit: {exact})",
        list_attachments(id)
    );
    Some((short, note))
}

fn list_attachments(id: &str) -> String {
    format!("lotar task reference list {id} --kind attachment")
}

/// One comment in full: `#N`, date, marker, author and its text, then the
/// report's lines. With the ticket's ID in `short_for`, many attachment links
/// are shortened.
fn comment_text(index: usize, comment: &TaskComment, open: bool, short_for: Option<&str>) -> String {
    let short = short_for.and_then(|id| short_text(&comment.text, id, &format!("lotar show {id} --comment {} --format json", index + 1)));
    let (text, note) = short.as_ref().map_or((comment.text.as_str(), None), |(text, note)| (text, Some(note)));
    let mut lines = text.lines();
    let author = comment.author.as_deref().map(|author| format!("{author}: ")).unwrap_or_default();
    let marker = crate::cli::handlers::comment::comment_marker(comment, open);
    let mut out = format!("  #{}  {}  {marker}{author}{}\n", index + 1, comment.date, lines.next().unwrap_or_default());
    for line in lines {
        out.push_str(&format!("    {line}\n"));
    }
    if let Some(report) = &comment.report {
        for line in crate::cli::handlers::comment::report_lines(report) {
            out.push_str(&format!("    {line}\n"));
        }
    }
    if let Some(note) = note {
        out.push_str(&format!("    {note}\n"));
    }
    out
}

/// How many checkboxes of the description are ticked and how many it has;
/// `None` without any.
pub(super) fn ticked_checkboxes(task: &TaskDTO) -> Option<(usize, usize)> {
    task.description.as_deref().map(count_checkboxes).filter(|(_, total)| *total > 0)
}

/// The value of a built-in field as text, empty when it has none.
pub(super) fn field_value(task: &TaskDTO, key: &str) -> String {
    let numbers = |ids: &[u32]| ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(", ");
    let text = |value: &Option<String>| value.clone().unwrap_or_default();
    match key {
        "id" => task.id.clone(),
        "url" => text(&task.url),
        "title" => task.title.clone(),
        "status" => task.status.to_string(),
        "priority" => task.priority.to_string(),
        "task_type" => task.task_type.to_string(),
        "deleted_at" => text(&task.deleted_at),
        "archived" => if task.archived { "yes" } else { "no" }.to_string(),
        "assignee" => text(&task.assignee),
        "reporter" => text(&task.reporter),
        "due_date" => text(&task.due_date),
        "effort" => text(&task.effort),
        "tags" => task.tags.join(", "),
        "sprints" => numbers(&task.sprints),
        "releases" => numbers(&task.releases),
        "created" => task.created.clone(),
        "modified" => task.modified.clone(),
        CHECKBOXES => ticked_checkboxes(task).map(|(done, total)| format!("{done} of {total}")).unwrap_or_default(),
        _ => String::new(),
    }
}

/// The ticket's own spelling of the custom field `name`, or `name` when it has none.
fn custom_field_name<'a>(task: &'a TaskDTO, name: &'a str) -> &'a str {
    if task.custom_fields.contains_key(name) {
        return name;
    }
    task.custom_fields.keys().find(|key| crate::types::eq_letters(key, name)).map_or(name, String::as_str)
}

/// One line per custom field that is set.
fn custom_field_lines(task: &TaskDTO) -> String {
    let lines = task.custom_fields.iter().map(|(name, value)| (name, crate::types::custom_value_items(value).join(", ")));
    lines.filter(|(_, text)| !text.trim().is_empty()).map(|(name, text)| format!("{name}: {text}\n")).collect()
}

/// The ID and title line, the web link and one line per field that is set.
/// A new line here needs its key in [`FIELDS`].
fn fields_text(task: &TaskDTO) -> String {
    let mut out = format!("{}  {}\n", task.id, task.title);
    if let Some(url) = &task.url {
        out.push_str(&format!("{url}\n"));
    }
    let mut state = vec![format!("Status: {}", task.status), format!("Priority: {}", task.priority), format!("Type: {}", task.task_type)];
    if task.deleted_at.is_some() {
        state.push("Deleted".into());
    } else if task.archived {
        state.push("Archived".into());
    }
    out.push_str(&state.join("   "));
    out.push('\n');

    let lines = FIELDS.iter().skip_while(|(key, _)| *key != "assignee").take_while(|(key, _)| *key != CUSTOM_FIELDS);
    for (key, label) in lines {
        let value = field_value(task, key);
        if !value.trim().is_empty() {
            out.push_str(&format!("{label}: {value}\n"));
        }
    }
    out.push_str(&custom_field_lines(task));
    out
}

/// The ID and title line and one line per named field, in the order named; one
/// without a value is only its label. The title line has the ID and title.
fn named_fields_text(task: &TaskDTO, fields: &[Field]) -> String {
    let mut out = format!("{}  {}\n", task.id, task.title);
    for field in fields {
        let (label, value) = match field {
            Field::BuiltIn { key: "id" | "title", .. } => continue,
            Field::BuiltIn { key: CUSTOM_FIELDS, label } => {
                let lines = custom_field_lines(task);
                if !lines.is_empty() {
                    out.push_str(&lines);
                    continue;
                }
                (*label, String::new())
            }
            Field::BuiltIn { key, label } => (*label, field_value(task, key)),
            Field::Custom(name) => {
                let name = custom_field_name(task, name);
                (name, task.custom_fields.get(name).map(|value| crate::types::custom_value_items(value).join(", ")).unwrap_or_default())
            }
        };
        out.push_str(format!("{label}: {value}").trim_end());
        out.push('\n');
    }
    out
}

/// The ID and title line and the description as stored, for an exact copy:
/// not indented, no attachment links shortened.
fn description_text(task: &TaskDTO) -> String {
    let description = task.description.as_deref().filter(|description| !description.trim().is_empty());
    let text = description.map_or_else(|| format!("No description for {}.", task.id), |description| format!("\n{}", description.trim_end()));
    format!("{}  {}\n{text}", task.id, task.title)
}

/// Plain-text view of a task: header, fields, relationships, description,
/// references and comments. Empty sections are left out. A brief `view` cuts
/// each comment to one line, but for the newest ones it asks for in full, and
/// shortens many attachments; a `fields` view ends after the fields, with the
/// checkbox count, or has only the named ones; a `description` view has only that.
fn render_task_text(task: &TaskDTO, tasks_root: &std::path::Path, view: View) -> String {
    if let Some(fields) = view.fields.filter(|fields| !fields.is_empty()) {
        return named_fields_text(task, fields).trim_end().to_string();
    }
    if view.description {
        return description_text(task);
    }
    let mut out = fields_text(task);
    if view.fields.is_some() {
        if let Some((done, total)) = ticked_checkboxes(task) {
            out.push_str(&format!("Checkboxes: {done} of {total}\n"));
        }
        return out.trim_end().to_string();
    }

    let short_for = view.brief.then_some(task.id.as_str());
    let rel = &task.relationships;
    let mut links: Vec<(&str, Vec<String>)> = vec![
        ("Depends on", rel.depends_on.clone()),
        ("Blocks", rel.blocks.clone()),
        ("Parent", rel.parent.iter().cloned().collect()),
        // Listed with their status below when they could be read (DEV-1061).
        ("Children", if task.child_progress.is_some() { Vec::new() } else { rel.children.clone() }),
        ("Related", rel.related.clone()),
        ("Fixes", rel.fixes.clone()),
        ("Duplicate of", rel.duplicate_of.iter().cloned().collect()),
    ];
    links.retain(|(_, ids)| !ids.is_empty());
    if !links.is_empty() {
        out.push_str("\nRelationships\n");
        for (label, ids) in links {
            let ids: Vec<_> = ids.iter().map(|id| crate::services::external_tasks::describe(tasks_root, id)).collect();
            out.push_str(&format!("  {label}: {}\n", ids.join(", ")));
        }
    }

    if let Some(progress) = &task.child_progress {
        out.push_str(&format!("\nChildren ({} of {} done)\n", progress.done, progress.total));
        let width = progress.children.iter().map(|child| child.status.as_str().chars().count()).max().unwrap_or(0);
        let id_width = progress.children.iter().map(|child| child.id.chars().count()).max().unwrap_or(0);
        for child in &progress.children {
            // A child in another repo (DEV-1063) that cannot be read says why.
            if let Some(reason) = &child.unresolved {
                out.push_str(&format!("  {:<id_width$}  (unresolved: {reason})\n", child.id));
                continue;
            }
            let url = child.url.as_deref().map(|url| format!(" {url}")).unwrap_or_default();
            out.push_str(&format!("  {:<id_width$}  {:<width$}  {}{url}\n", child.id, child.status.as_str(), child.title));
        }
    }

    if let Some(description) = task.description.as_deref().filter(|d| !d.trim().is_empty()) {
        out.push_str("\nDescription\n");
        let short = short_for.and_then(|id| short_text(description, id, &format!("lotar show {id} --format json")));
        let (text, note) = short.as_ref().map_or((description, None), |(text, note)| (text, Some(note.as_str())));
        for line in text.lines().chain(note) {
            out.push_str(&format!("  {line}\n"));
        }
    }

    if !task.acceptance_criteria.is_empty() {
        out.push_str("\nAcceptance criteria\n");
        for item in &task.acceptance_criteria {
            out.push_str(&format!("  - {item}\n"));
        }
    }

    let attachments = task.references.iter().filter(|reference| reference.attachment.is_some()).count();
    let short_attachments = short_for.filter(|_| attachments > NAMED_ATTACHMENTS);
    let references: Vec<String> = task
        .references
        .iter()
        .filter(|reference| short_attachments.is_none() || reference.attachment.is_none())
        .filter_map(|reference| {
            [
                ("link", &reference.link),
                ("file", &reference.file),
                ("code", &reference.code),
                ("attachment", &reference.attachment),
                ("jira", &reference.jira),
                ("github", &reference.github),
            ]
            .into_iter()
            .find_map(|(kind, value)| value.as_ref().map(|value| format!("{kind}: {value}")))
        })
        .chain(short_attachments.map(|id| format!("{attachments} attachments: {}", list_attachments(id))))
        .collect();
    if !references.is_empty() {
        out.push_str("\nReferences\n");
        for reference in references {
            out.push_str(&format!("  {reference}\n"));
        }
    }

    // Deleted comments are left out (DEV-809); `#N` is the stored position,
    // which `lotar comment --edit/--delete` take.
    let live: Vec<_> = crate::types::live_comments(&task.comments).collect();
    if !live.is_empty() {
        out.push_str(&format!("\nComments ({})\n", live.len()));
        let open = crate::types::open_questions(&task.comments);
        let whole_from = if view.brief { newest_from(&task.comments, view.last.unwrap_or(0)) } else { 0 };
        for (index, comment) in live {
            if index < whole_from {
                let author = comment.author.as_deref().map(|author| format!("{author}: ")).unwrap_or_default();
                let marker = crate::cli::handlers::comment::comment_marker(comment, open.contains(&index));
                out.push_str(&format!("  #{}  {}  {marker}{author}{}\n", index + 1, comment.date, brief_line(&comment.text, BRIEF_COMMENT_CHARS)));
            } else {
                out.push_str(&comment_text(index, comment, open.contains(&index), short_for));
            }
        }
        if view.brief {
            out.push_str(&format!("  One in full: lotar show {} --comment <N>\n", task.id));
        }
    }
    out.trim_end().to_string()
}
