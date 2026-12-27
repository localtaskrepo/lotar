use crate::cli::args::task::HistoryField;
use crate::errors::LoTaRResult;
use crate::output::OutputRenderer;
use crate::services::git_history::GitHistory;
use crate::services::task_field_diff::{FieldChange, archive_change, field_changes, moved_from_change, moved_to_change};
use crate::storage::TaskId;
use crate::storage::identity::aliases_match;
use crate::storage::layout::{RelativeTask, parse_relative};
use crate::storage::moves::MAX_MOVE_HOPS;
use crate::storage::task::Task;
use crate::utils::project::project_folder;
use crate::utils::time::Rfc3339;
use crate::workspace::TasksDirectoryResolver;
use std::path::PathBuf;

pub fn handle_history(id: &str, limit: usize, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let context = resolve_task_file(id, project, resolver)?;
    let id = &context.id;

    let commits = GitHistory::list_commits_for_task(&context.repo_root, &resolver.path, &context.file_repo_path)?;
    let limited = commits.into_iter().take(limit).collect::<Vec<_>>();
    match renderer.format {
        crate::output::OutputFormat::Json => {
            let items: Vec<_> = limited
                .iter()
                .map(|c| {
                    serde_json::json!({
                        "commit": c.commit,
                        "author": c.author,
                        "email": c.email,
                        "date": c.date.to_rfc3339(),
                        "message": c.message,
                    })
                })
                .collect();
            let obj = serde_json::json!({
                "status": "ok",
                "action": "task.history",
                "id": id,
                "project": context.project_prefix,
                "count": items.len(),
                "items": items
            });
            renderer.emit_json(&obj);
        }
        _ => {
            if limited.is_empty() {
                renderer.emit_success("No history for this task.");
            } else {
                for c in &limited {
                    renderer.emit_raw_stdout(format_args!("{}  {} <{}>  {}", c.date.to_rfc3339(), c.author, c.email, c.commit));
                    if !c.message.is_empty() {
                        renderer.emit_raw_stdout(format_args!("    {}", c.message));
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn handle_history_by_field(
    field: &HistoryField,
    id: &str,
    limit: usize,
    project: Option<&str>,
    resolver: &TasksDirectoryResolver,
    renderer: &OutputRenderer,
) -> LoTaRResult<()> {
    let context = resolve_task_file(id, project, resolver)?;
    let id = &context.id;

    let commits = GitHistory::list_commits_for_task(&context.repo_root, &resolver.path, &context.file_repo_path)?;

    #[derive(Clone)]
    struct TaskSnapshot {
        status: Option<crate::types::TaskStatus>,
        priority: Option<crate::types::Priority>,
        assignee: Option<String>,
        tags: Vec<String>,
    }

    let mut snapshots: Vec<(String, TaskSnapshot)> = Vec::with_capacity(commits.len());
    for c in &commits {
        if let Ok(content) = GitHistory::show_file_at(&context.repo_root, &c.commit, &c.path)
            && let Ok(task) = serde_yaml_ng::from_str::<crate::storage::task::Task>(&content)
        {
            snapshots
                .push((c.commit.clone(), TaskSnapshot { status: Some(task.status), priority: Some(task.priority), assignee: task.assignee, tags: task.tags }));
        }
    }

    let mut changes: Vec<serde_json::Value> = Vec::new();
    for w in snapshots.windows(2) {
        let (commit_new, snap_new) = &w[0];
        let (_commit_old, snap_old) = &w[1];
        match field {
            HistoryField::Status => {
                if snap_new.status != snap_old.status {
                    changes.push(serde_json::json!({
                        "field": "status",
                        "new": snap_new.status.as_ref().map(|s| s.to_string()),
                        "old": snap_old.status.as_ref().map(|s| s.to_string()),
                        "commit": commit_new,
                    }));
                }
            }
            HistoryField::Priority => {
                if snap_new.priority != snap_old.priority {
                    changes.push(serde_json::json!({
                        "field": "priority",
                        "new": snap_new.priority.as_ref().map(|s| s.to_string()),
                        "old": snap_old.priority.as_ref().map(|s| s.to_string()),
                        "commit": commit_new,
                    }));
                }
            }
            HistoryField::Assignee => {
                if snap_new.assignee != snap_old.assignee {
                    changes.push(serde_json::json!({
                        "field": "assignee",
                        "new": snap_new.assignee,
                        "old": snap_old.assignee,
                        "commit": commit_new,
                    }));
                }
            }
            HistoryField::Tags => {
                if snap_new.tags != snap_old.tags {
                    changes.push(serde_json::json!({
                        "field": "tags",
                        "new": snap_new.tags,
                        "old": snap_old.tags,
                        "commit": commit_new,
                    }));
                }
            }
        }
    }

    let limited: Vec<_> = changes.into_iter().take(limit).collect();
    match renderer.format {
        crate::output::OutputFormat::Json => {
            let obj = serde_json::json!({
                "status": "ok",
                "action": "task.history_field",
                "field": match field {
                    HistoryField::Status => "status",
                    HistoryField::Priority => "priority",
                    HistoryField::Assignee => "assignee",
                    HistoryField::Tags => "tags",
                },
                "id": id,
                "project": context.project_prefix,
                "count": limited.len(),
                "items": limited,
            });
            renderer.emit_json(&obj);
        }
        _ => {
            if limited.is_empty() {
                renderer.emit_success("No changes detected for the selected field.");
            } else {
                for ch in &limited {
                    renderer.emit_raw_stdout(format_args!("{}", ch));
                }
            }
        }
    }
    Ok(())
}

pub fn handle_diff(
    id: &str,
    commit: Option<String>,
    fields: bool,
    project: Option<&str>,
    resolver: &TasksDirectoryResolver,
    renderer: &OutputRenderer,
) -> LoTaRResult<()> {
    let context = resolve_task_file(id, project, resolver)?;
    let id = &context.id;

    let commits = GitHistory::list_commits_for_task(&context.repo_root, &resolver.path, &context.file_repo_path)?;
    let commit_sha =
        if let Some(c) = commit { c } else { commits.first().map(|c| c.commit.clone()).ok_or_else(|| "No commits for this task file".to_string())? };

    let full_sha = GitHistory::resolve_commit(&context.repo_root, &commit_sha)?;

    if fields {
        let index = commits.iter().position(|c| c.commit == full_sha).ok_or_else(|| {
            format!("Commit '{commit_sha}' is not in the history of {id} (merge commits are left out). `lotar task history {id}` lists its commits.")
        })?;
        let current = TaskVersion::read(&context, &commits[index].commit, commits[index].path.clone())?;
        // The parent commit has the version before, also where the list lost
        // it: archiving a short ticket adds too much history for git to see
        // one file. After a move the ID is new, and the next entry (the list
        // is newest first) has the ticket under its earlier one.
        let prev = TaskVersion::before(&context, &full_sha, &current)
            .or_else(|| commits.get(index + 1).and_then(|older| TaskVersion::read(&context, &older.commit, older.path.clone()).ok()));

        let mut deltas = serde_json::Map::new();
        for change in prev.iter().flat_map(|prev| version_changes(prev, &current)) {
            deltas.insert(change.field.to_string(), serde_json::json!({"old": change.old, "new": change.new}));
        }
        let structured_available = current.task.is_some() && prev.is_some_and(|prev| prev.task.is_some());
        let result = serde_json::Value::Object(deltas);
        match renderer.format {
            crate::output::OutputFormat::Json => {
                let obj = serde_json::json!({
                    "status": "ok",
                    "action": "task.diff",
                    "mode": "fields",
                    "id": id,
                    "project": context.project_prefix,
                    "commit": commit_sha,
                    "diff": result
                });
                renderer.emit_json(&obj);
            }
            _ => {
                if !structured_available {
                    renderer.emit_raw_stdout(result.to_string());
                    return Ok(());
                }

                if let Some(map) = result.as_object() {
                    if map.is_empty() {
                        renderer.emit_success("No field-level changes detected between these commits.");
                        return Ok(());
                    }

                    renderer.emit_info(format_args!("Field differences for {} @ {}:", id, commit_sha));

                    let mut entries: Vec<_> = map.iter().collect();
                    entries.sort_by(|a, b| a.0.cmp(b.0));
                    for (field, change) in entries {
                        if let Some(obj) = change.as_object() {
                            let old = obj.get("old").unwrap_or(&serde_json::Value::Null);
                            let new = obj.get("new").unwrap_or(&serde_json::Value::Null);
                            renderer.emit_raw_stdout(format_args!("{}:", field));
                            renderer.emit_raw_stdout(format_args!("  - old: {}", format_diff_value(old)));
                            renderer.emit_raw_stdout(format_args!("  + new: {}", format_diff_value(new)));
                        }
                    }
                } else {
                    renderer.emit_raw_stdout(result.to_string());
                }
            }
        }
    } else {
        let path =
            GitHistory::path_at_commit(&context.repo_root, &commits, &full_sha, &context.file_repo_path)?.ok_or_else(|| not_in_commit(id, &commit_sha))?;
        let patch = GitHistory::show_file_diff(&context.repo_root, &full_sha, &path)?;
        match renderer.format {
            crate::output::OutputFormat::Json => {
                let obj = serde_json::json!({
                    "status": "ok",
                    "action": "task.diff",
                    "id": id,
                    "project": context.project_prefix,
                    "commit": commit_sha,
                    "patch": patch
                });
                renderer.emit_json(&obj);
            }
            _ => renderer.emit_raw_stdout(&patch),
        }
    }
    Ok(())
}

/// The ticket's file in one commit.
struct TaskVersion {
    /// `None` for a path that isn't a task file's.
    file: Option<RelativeTask>,
    /// `None` when the file can't be read as a task.
    task: Option<Task>,
}

impl TaskVersion {
    fn id(&self) -> Option<String> {
        self.file.as_ref().map(RelativeTask::id)
    }

    /// The task with the ID of `version` in the parent of `commit`.
    fn before(context: &TaskFileContext, commit: &str, version: &Self) -> Option<Self> {
        let parent = format!("{commit}^");
        let id = TaskId::parse(&version.id()?).ok()?;
        let path = GitHistory::task_path_at_commit(&context.repo_root, &context.tasks_rel, &parent, &id).ok()??;
        Self::read(context, &parent, path).ok()
    }

    /// The task in the file at `path`. A redirect left by a move leads to the
    /// file the commit has under the new ID, if it has one.
    fn read(context: &TaskFileContext, commit: &str, mut path: PathBuf) -> Result<Self, String> {
        let mut hops = 0;
        loop {
            let task: Option<Task> = serde_yaml_ng::from_str(&GitHistory::show_file_at(&context.repo_root, commit, &path)?).ok();
            let target = task.as_ref().and_then(|task| TaskId::parse(task.moved_to.as_deref()?.trim()).ok());
            if let Some(target) = target.filter(|_| hops < MAX_MOVE_HOPS)
                && let Some(next) = GitHistory::task_path_at_commit(&context.repo_root, &context.tasks_rel, commit, &target)?
            {
                hops += 1;
                path = next;
                continue;
            }
            return Ok(Self { file: path.strip_prefix(&context.tasks_rel).ok().and_then(parse_relative), task });
        }
    }
}

/// What `lotar task diff --fields` lists: the changelog's entries for a move
/// and the archive, then the changed fields.
fn version_changes(prev: &TaskVersion, cur: &TaskVersion) -> Vec<FieldChange> {
    let archived = match (&prev.file, &cur.file) {
        (Some(prev), Some(cur)) => archive_change(prev.archived, cur.archived),
        _ => None,
    };
    let (Some(prev_task), Some(cur_task)) = (&prev.task, &cur.task) else {
        return archived.into_iter().collect();
    };
    // A redirect has none of the ticket's fields.
    if cur_task.moved_to.is_some() {
        return moved_to_change(Some(prev_task), cur_task).into_iter().collect();
    }
    // After several moves in one commit, the ID it had in the older one.
    let prev_id = prev.id().filter(|id| cur.id().is_some_and(|cur_id| cur_id != *id));
    let moved = prev_id
        .and_then(|prev_id| cur_task.moved_from.iter().rev().find(|id| aliases_match(id, &prev_id)))
        .map(|id| FieldChange::moved_from(id))
        .or_else(|| moved_from_change(prev_task, cur_task));
    let fields = if prev_task.moved_to.is_some() { Vec::new() } else { field_changes(prev_task, cur_task) };
    moved.into_iter().chain(archived).chain(fields).collect()
}

fn format_diff_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "none".to_string(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => {
            if s.is_empty() {
                "''".to_string()
            } else {
                s.to_string()
            }
        }
        serde_json::Value::Array(items) => {
            if items.is_empty() {
                "[]".to_string()
            } else {
                let mut buffer = String::from("[");
                for (idx, item) in items.iter().enumerate() {
                    if idx > 0 {
                        buffer.push_str(", ");
                    }
                    buffer.push_str(&format_diff_value(item));
                }
                buffer.push(']');
                buffer
            }
        }
        serde_json::Value::Object(_) => serde_json::to_string(value).unwrap_or_else(|_| "{...}".to_string()),
    }
}

pub fn handle_at(id: &str, commit: &str, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let context = resolve_task_file(id, project, resolver)?;
    let id = &context.id;

    let commits = GitHistory::list_commits_for_task(&context.repo_root, &resolver.path, &context.file_repo_path)?;
    let full_sha = GitHistory::resolve_commit(&context.repo_root, commit)?;
    let path = GitHistory::path_at_commit(&context.repo_root, &commits, &full_sha, &context.file_repo_path)?.ok_or_else(|| not_in_commit(id, commit))?;
    let content = GitHistory::show_file_at(&context.repo_root, &full_sha, &path)?;
    match renderer.format {
        crate::output::OutputFormat::Json => {
            let obj = serde_json::json!({
                "status": "ok",
                "action": "task.at",
                "id": id,
                "project": context.project_prefix,
                "commit": commit,
                "content": content
            });
            renderer.emit_json(&obj);
        }
        _ => renderer.emit_raw_stdout(&content),
    }
    Ok(())
}

fn not_in_commit(id: &str, commit: &str) -> String {
    format!("{id} does not exist in commit '{commit}': it was added later or on another branch. `lotar task history {id}` lists its commits.")
}

struct TaskFileContext {
    /// The ID the ticket has today, as its project folder spells it.
    id: String,
    project_prefix: String,
    repo_root: PathBuf,
    tasks_rel: PathBuf,
    file_repo_path: PathBuf,
}

fn resolve_task_file(id: &str, project: Option<&str>, resolver: &TasksDirectoryResolver) -> LoTaRResult<TaskFileContext> {
    // git compares paths with case, also where the disk does not (DEV-1925).
    let spelled = TaskId::parse(id).ok().and_then(|typed| Some(TaskId { project: project_folder(&typed.project, &resolver.path)?, ..typed }.canonical()));
    let id = crate::cli::project::ProjectResolver::new(resolver)?.get_full_task_id(spelled.as_deref().unwrap_or(id), project)?;
    let proj_prefix = crate::storage::operations::StorageOperations::get_project_for_task(&id).ok_or_else(|| format!("Task '{id}' not found"))?;
    let file_rel = crate::storage::operations::StorageOperations::get_file_path_for_id(&resolver.path.join(&proj_prefix), &id)
        .ok_or_else(|| format!("Task '{id}' not found"))?;

    let (repo_root, tasks_rel) = crate::utils::git::tasks_repository(&resolver.path).ok_or_else(|| "Not in a git repository".to_string())?;
    let file_rel_to_repo = tasks_rel.join(file_rel.strip_prefix(&resolver.path).unwrap_or(&file_rel));

    Ok(TaskFileContext { id, project_prefix: proj_prefix, repo_root, tasks_rel, file_repo_path: file_rel_to_repo })
}
