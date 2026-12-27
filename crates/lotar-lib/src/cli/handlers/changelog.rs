use crate::cli::handlers::CommandHandler;
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::task_field_diff::{FieldChange, attached_changes, field_changes};
use crate::storage::identity::aliases_match;
use crate::storage::layout::{RelativeTask, parse_relative};
use crate::storage::task::{Task, parse_task_yaml_tolerant};
use crate::utils::project::existing_project;
use crate::workspace::TasksDirectoryResolver;
use serde_json::Value;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Longest relationships or custom fields (as JSON) the text output shows in full.
const MAX_OBJECT_TEXT: usize = 80;

/// Arguments of `lotar changelog`.
pub struct ChangelogArgs {
    /// Compare since this git ref; `None` compares the working tree with HEAD.
    pub since: Option<String>,
    /// Span all projects instead of the current one.
    pub global: bool,
}

/// Handler for `lotar changelog`: the task changes in git, per task and field.
pub struct ChangelogHandler;

impl CommandHandler for ChangelogHandler {
    type Args = ChangelogArgs;
    type Result = LoTaRResult<()>;

    fn execute(args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        let ChangelogArgs { since, global } = args;
        renderer.log_info("BEGIN CHANGELOG");
        let outcome = (|| -> LoTaRResult<()> {
            let named = project.filter(|_| !global).map(|name| (name, existing_project(name, &resolver.path)));
            if let Some((repo_root, tasks_rel)) = crate::utils::git::tasks_repository(&resolver.path) {
                // Gather changed task files. `-z`: git quotes paths with
                // spaces or non-ASCII letters otherwise (DEV-1657).
                // `--no-renames`: both paths of a moved file (DEV-1785).
                let changed_files: Vec<PathBuf> = if let Some(ref_base) = &since {
                    let range = format!("{ref_base}..HEAD");
                    let mut cmd = crate::utils::git::git_command(&repo_root);
                    cmd.args(["diff", "--name-only", "--no-renames", "-z", &range, "--"]);
                    // Git refuses an empty pathspec: the tasks directory is
                    // the repository root then.
                    if !tasks_rel.as_os_str().is_empty() {
                        cmd.arg(&tasks_rel);
                    }
                    let output = cmd.output().map_err(|e| format!("Failed to run git: {e}"))?;
                    // A ref git doesn't know is an error, not "no changes"
                    // (DEV-283).
                    if !output.status.success() {
                        return Err(format!("git diff {range} failed: {}", String::from_utf8_lossy(&output.stderr).trim()).into());
                    }
                    String::from_utf8_lossy(&output.stdout).split('\0').filter(|path| !path.is_empty()).map(Into::into).collect()
                } else {
                    // Working tree and staged changes. New project folders
                    // list their files, not just `?? .tasks/NEW/` (DEV-283).
                    let output = crate::utils::git::git_command(&repo_root)
                        .args(["status", "--porcelain", "-z", "--no-renames", "--untracked-files=all"])
                        .output()
                        .map_err(|e| format!("Failed to run git: {e}"))?;
                    if !output.status.success() {
                        return Err(format!("git status failed: {}", String::from_utf8_lossy(&output.stderr).trim()).into());
                    }
                    crate::utils::git::parse_status(&output.stdout).into_iter().map(|entry| entry.path).collect()
                };
                // `.tasks/<PROJECT>/[folders/]<NUM>.yml`, every project: a
                // moved ticket's other side may be out of scope.
                let changed: Vec<(PathBuf, RelativeTask)> = changed_files
                    .into_iter()
                    .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("yml"))
                    .filter_map(|path| {
                        let task = parse_relative(path.strip_prefix(&tasks_rel).ok()?)?;
                        Some((path, task))
                    })
                    .collect();

                let project_filter = match named {
                    // A deleted project still has its changes.
                    Some((name, found)) => Some(found.or_else(|unknown| {
                        changed.iter().find(|(_, task)| task.project.eq_ignore_ascii_case(name)).map(|(_, task)| task.project.clone()).ok_or(unknown)
                    })?),
                    None if global => None,
                    None => crate::project::default_project_scope(resolver),
                };
                let scope = project_filter.map_or_else(|| tasks_rel.clone(), |project| tasks_rel.join(project));

                // `None`: no file there. A file that can't be read is a
                // version without a task (DEV-2032).
                let version = |path: &Path, file: &RelativeTask, task: Option<Task>| Version { file: path.to_path_buf(), archived: file.archived, task };
                let read_commit = |commit: &str, path: &Path, file: &RelativeTask| {
                    let content = crate::services::git_history::GitHistory::show_file_at(&repo_root, commit, path).ok()?;
                    Some(version(path, file, parse_task_yaml_tolerant(&content)))
                };
                let read_base = |path: &Path, file: &RelativeTask| read_commit(since.as_deref().unwrap_or("HEAD"), path, file);
                let read_current = |path: &Path, file: &RelativeTask| match since {
                    Some(_) => read_commit("HEAD", path, file),
                    None => match std::fs::read_to_string(repo_root.join(path)) {
                        Ok(content) => Some(version(path, file, parse_task_yaml_tolerant(&content))),
                        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::IsADirectory) => None,
                        Err(_) => Some(version(path, file, None)),
                    },
                };

                let in_scope = changed.iter().filter(|(path, _)| path.starts_with(&scope));
                let tickets = pair_moved_files(in_scope.map(|(path, task)| ChangedTicket {
                    id: task.id(),
                    project: task.project.clone(),
                    base: read_base(path, task),
                    current: read_current(path, task),
                }));
                let earlier = |id: &str| -> EarlierId {
                    let mut files = changed.iter().filter(|(_, task)| aliases_match(&task.id(), id)).peekable();
                    if files.peek().is_none() {
                        return EarlierId::Unchanged;
                    }
                    files.find_map(|(path, task)| read_base(path, task)).map_or(EarlierId::New, |version| EarlierId::Existed(Box::new(version)))
                };

                struct Item {
                    id: String,
                    project: String,
                    file: String,
                    changes: Vec<FieldChange>,
                }

                let mut items: Vec<Item> = Vec::new();
                for ticket in tickets {
                    let changes = ticket_changes(&ticket, &earlier);
                    let Some(version) = ticket.current.or(ticket.base) else { continue };
                    if !changes.is_empty() {
                        items.push(Item { id: ticket.id, project: ticket.project, file: version.file.to_string_lossy().to_string(), changes });
                    }
                }

                // Sort stable by id for determinism
                items.sort_by(|a, b| crate::storage::compare_task_ids(&a.id, &b.id));

                match renderer.format {
                    OutputFormat::Json => {
                        let items_json: Vec<_> = items
                            .iter()
                            .map(|it| {
                                serde_json::json!({
                                    "id": it.id,
                                    "project": it.project,
                                    "file": it.file,
                                    "changes": it.changes.iter().map(|d| serde_json::json!({
                                        "field": d.field,
                                        "old": d.old,
                                        "new": d.new,
                                    })).collect::<Vec<_>>()
                                })
                            })
                            .collect();
                        renderer.emit_raw_stdout(
                            serde_json::json!({
                                "status": "ok",
                                "action": "changelog",
                                "mode": if since.is_some() { "range" } else { "working" },
                                "count": items_json.len(),
                                "items": items_json
                            })
                            .to_string(),
                        );
                    }
                    _ => {
                        if items.is_empty() {
                            renderer.emit_success("No task changes.");
                        } else {
                            for it in &items {
                                let parts: Vec<String> = it.changes.iter().map(change_text).collect();
                                renderer.emit_raw_stdout(format_args!("{}  {}", it.id, parts.join("; ")));
                            }
                        }
                    }
                }
                renderer.log_info("END CHANGELOG status=ok");
                Ok(())
            } else {
                if let Some((_, found)) = named {
                    found?;
                }
                renderer.emit_warning("Not a git repository. No changelog.");
                renderer.log_info("END CHANGELOG status=ok");
                Ok(())
            }
        })();
        match outcome {
            Ok(()) => Ok(()),
            Err(message) => {
                renderer.emit_error(&message);
                renderer.log_info("END CHANGELOG status=err");
                Err(message)
            }
        }
    }
}

/// A ticket file on one side of the comparison.
struct Version {
    file: PathBuf,
    archived: bool,
    /// `None` when the file is there but holds no readable ticket, such as
    /// one with merge conflict markers.
    task: Option<Task>,
}

impl Version {
    /// The new ID, when the file is the redirect a move leaves behind.
    fn moved_to(&self) -> Option<&str> {
        self.task.as_ref()?.moved_to.as_deref()
    }
}

/// A ticket ID with changed files: before and after, `None` when there is no file.
struct ChangedTicket {
    id: String,
    project: String,
    base: Option<Version>,
    current: Option<Version>,
}

/// What the range says about an ID that a moved ticket had earlier.
enum EarlierId {
    /// No changed file: the move, or its old half, is not in the range.
    Unchanged,
    /// Its files are new in the range.
    New,
    Existed(Box<Version>),
}

/// Join a removed and an added file of one ID: archiving a ticket, or putting
/// it in another folder, moves its file (DEV-1785).
fn pair_moved_files(files: impl Iterator<Item = ChangedTicket>) -> Vec<ChangedTicket> {
    let (removed, mut tickets): (Vec<_>, Vec<_>) = files.partition(|file| file.current.is_none());
    let mut added: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, ticket) in tickets.iter().enumerate().rev().filter(|(_, ticket)| ticket.base.is_none()) {
        added.entry(ticket.id.clone()).or_default().push(index);
    }
    for file in removed {
        // Neither side has the file.
        if file.base.is_none() {
            continue;
        }
        match added.get_mut(&file.id).and_then(Vec::pop) {
            Some(index) => tickets[index].base = file.base,
            None => tickets.push(file),
        }
    }
    tickets
}

/// The changes to list for a ticket. `earlier` looks up an ID the ticket had
/// before a move.
fn ticket_changes(ticket: &ChangedTicket, earlier: &dyn Fn(&str) -> EarlierId) -> Vec<FieldChange> {
    let set = |field, value: Value| FieldChange { field, old: Value::Null, new: value };
    let base = ticket.base.as_ref();
    let Some(current) = &ticket.current else {
        return base.map(|_| FieldChange::deleted()).into_iter().chain(unreadable_change(base, None)).collect();
    };
    // Only what the file's place says is known.
    let Some(task) = &current.task else {
        return archive_change(base, current).into_iter().chain(unreadable_change(base, Some(current))).collect();
    };

    // A redirect has none of the ticket's fields; they are on the new ID.
    if let Some(target) = current.moved_to()
        && base.and_then(Version::moved_to) != Some(target)
    {
        let old = base.and_then(Version::moved_to).map_or(Value::Null, Value::from);
        let moved = FieldChange { field: "moved_to", old, new: Value::from(target) };
        return std::iter::once(moved).chain(unreadable_change(base, Some(current))).collect();
    }

    let moved_from = &task.moved_from;
    let ticket_base = base.filter(|base| base.moved_to().is_none() || current.moved_to().is_some() || moved_from.is_empty());
    let mut changes = Vec::new();
    let mut origin = None;
    if let Some(base) = ticket_base {
        let gained = base.task.as_ref().and_then(|base| moved_from.iter().rev().find(|id| !base.moved_from.contains(id)));
        changes.extend(gained.map(|id| set("moved_from", Value::from(id.as_str()))));
    } else {
        // The ID is new in the range, or was a redirect: compare with the
        // ticket under the ID it had at the start of the range.
        let mut is_new = base.is_none();
        let mut from = moved_from.last();
        for id in moved_from.iter().rev() {
            match earlier(id) {
                EarlierId::New => {}
                EarlierId::Unchanged => {
                    is_new = false;
                    break;
                }
                EarlierId::Existed(version) => {
                    is_new = false;
                    if version.moved_to().is_none() {
                        from = Some(id);
                        origin = Some(version);
                    }
                    break;
                }
            }
        }
        changes.extend(is_new.then(|| set("created", Value::from(task.title.as_str()))));
        changes.extend(from.map(|id| set("moved_from", Value::from(id.as_str()))));
    }

    let previous = ticket_base.or(origin.as_deref());
    changes.extend(archive_change(previous, current));
    match previous.map(|previous| &previous.task) {
        Some(Some(previous)) => {
            changes.extend(field_changes(previous, task));
            changes.extend(attached_changes(previous, task));
        }
        Some(None) => changes.extend(unreadable_change(previous, Some(current))),
        None => changes.extend(task.deleted_at.is_some().then(FieldChange::deleted)),
    }
    changes
}

/// Whether the file moved into or out of the archive.
fn archive_change(previous: Option<&Version>, current: &Version) -> Option<FieldChange> {
    let field = match (previous.is_some_and(|previous| previous.archived), current.archived) {
        (false, true) => "archived",
        (true, false) => "unarchived",
        _ => return None,
    };
    Some(FieldChange { field, old: Value::Null, new: Value::Bool(true) })
}

/// The sides on which the ticket's file is there but can't be read: `true`
/// for each, `None` when there is no such side.
fn unreadable_change(previous: Option<&Version>, current: Option<&Version>) -> Option<FieldChange> {
    let side = |version: Option<&Version>| if version.is_some_and(|version| version.task.is_none()) { Value::Bool(true) } else { Value::Null };
    let (old, new) = (side(previous), side(current));
    (!old.is_null() || !new.is_null()).then_some(FieldChange { field: "unreadable", old, new })
}

/// One change in the text output. Long values are a short note, so a ticket
/// stays on one line; `--format json` has them in full.
fn change_text(change: &FieldChange) -> String {
    let FieldChange { field, old, new } = change;
    let too_long = |value: &Value| value.is_object() && value.to_string().chars().count() > MAX_OBJECT_TEXT;
    match (*field, old, new) {
        ("comments" | "references", Value::Array(old), Value::Array(new)) if new.len() > old.len() => format!("{field}: +{}", new.len() - old.len()),
        ("comments" | "references", Value::Array(old), Value::Array(new)) if new.len() < old.len() => format!("{field}: -{}", old.len() - new.len()),
        ("description" | "acceptance_criteria" | "comments" | "references", _, _) => format!("{field}: changed"),
        _ if too_long(old) || too_long(new) => format!("{field}: changed"),
        (_, Value::Null, new) => format!("{field}: ∅ → {new}"),
        (_, old, Value::Null) => format!("{field}: {old} → ∅"),
        _ => format!("{field}: {old} → {new}"),
    }
}
