use crate::cli::handlers::CommandHandler;
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::task_field_diff::{FieldChange, attached_changes, field_changes};
use crate::utils::resolve_project_input;
use crate::workspace::TasksDirectoryResolver;
use serde_json::Value;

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
            if let Some((repo_root, tasks_rel)) = crate::utils::git::tasks_repository(&resolver.path) {
                // Resolve project scoping
                let project_filter: Option<String> = if global {
                    None
                } else {
                    Some(if let Some(p) = project {
                        resolve_project_input(p, resolver.path.as_path())
                    } else {
                        crate::project::get_effective_project_name(resolver)
                    })
                };

                // Gather changed task files. `-z`: git quotes paths with
                // spaces or non-ASCII letters otherwise (DEV-1657).
                let mut changed_files: Vec<std::path::PathBuf> = if let Some(ref_base) = &since {
                    let range = format!("{ref_base}..HEAD");
                    let mut cmd = crate::utils::git::git_command(&repo_root);
                    cmd.args(["diff", "--name-only", "-z", &range, "--"]);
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
                        .args(["status", "--porcelain", "-z", "--untracked-files=all"])
                        .output()
                        .map_err(|e| format!("Failed to run git: {e}"))?;
                    if !output.status.success() {
                        return Err(format!("git status failed: {}", String::from_utf8_lossy(&output.stderr).trim()).into());
                    }
                    crate::utils::git::parse_status(&output.stdout).into_iter().map(|entry| entry.path).collect()
                };
                let scope = project_filter.map_or_else(|| tasks_rel.clone(), |project| tasks_rel.join(project));
                changed_files.retain(|path| path.starts_with(&scope));

                // For each changed file, compute field-level deltas
                #[derive(Clone, Debug)]
                struct Item {
                    id: String,
                    project: String,
                    file: String,
                    changes: Vec<FieldChange>,
                }

                let mut items: Vec<Item> = Vec::new();
                for rel_path in changed_files {
                    if rel_path.extension().and_then(|e| e.to_str()) != Some("yml") {
                        continue;
                    }
                    // Resolve ID from .tasks/<PROJECT>/[folders/]<NUM>.yml
                    let Some(task_path) = rel_path.strip_prefix(&tasks_rel).ok().and_then(crate::storage::layout::parse_relative) else {
                        continue;
                    };
                    let id = task_path.id();
                    let project = task_path.project.clone();

                    // Load snapshots with tolerant fallback for mixed-case enums in YAML
                    let load_yaml_as_task = |content: &str| -> Option<crate::storage::task::Task> { crate::storage::task::parse_task_yaml_tolerant(content) };

                    // Current content (right side)
                    let current_content: Option<String> = if since.is_some() {
                        // Right = HEAD version
                        crate::services::git_history::GitHistory::show_file_at(&repo_root, "HEAD", &rel_path).ok()
                    } else {
                        // Working tree absolute path
                        let abs = repo_root.join(&rel_path);
                        std::fs::read_to_string(abs).ok()
                    };

                    // Base content (left side)
                    let base_content: Option<String> = if let Some(ref_base) = &since {
                        crate::services::git_history::GitHistory::show_file_at(&repo_root, ref_base, &rel_path).ok()
                    } else {
                        // HEAD version
                        crate::services::git_history::GitHistory::show_file_at(&repo_root, "HEAD", &rel_path).ok()
                    };

                    let cur_task = current_content.as_deref().and_then(load_yaml_as_task);
                    let base_task = base_content.as_deref().and_then(load_yaml_as_task);

                    let deltas = match (cur_task.as_ref(), base_task.as_ref()) {
                        (Some(cur), Some(prev)) => {
                            let mut changes = field_changes(prev, cur);
                            changes.extend(attached_changes(prev, cur));
                            changes
                        }
                        (Some(cur), None) => {
                            let mut changes = vec![FieldChange { field: "created", old: Value::Null, new: Value::from(cur.title.as_str()) }];
                            changes.extend(cur.deleted_at.is_some().then(FieldChange::deleted));
                            changes
                        }
                        (None, Some(_)) => vec![FieldChange::deleted()],
                        (None, None) => continue,
                    };

                    if !deltas.is_empty() {
                        items.push(Item { id, project, file: rel_path.to_string_lossy().to_string(), changes: deltas });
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

/// One change in the text output. Long values are a short note, so a ticket
/// stays on one line; `--format json` has them in full.
fn change_text(change: &FieldChange) -> String {
    let FieldChange { field, old, new } = change;
    let too_long = |value: &Value| value.is_object() && value.to_string().chars().count() > MAX_OBJECT_TEXT;
    match (*field, old, new) {
        ("comments" | "references", Value::Array(old), Value::Array(new)) if new.len() > old.len() => format!("{field}: +{}", new.len() - old.len()),
        ("comments" | "references", Value::Array(old), Value::Array(new)) if new.len() < old.len() => format!("{field}: -{}", old.len() - new.len()),
        ("description" | "comments" | "references", _, _) => format!("{field}: changed"),
        _ if too_long(old) || too_long(new) => format!("{field}: changed"),
        (_, Value::Null, new) => format!("{field}: ∅ → {new}"),
        (_, old, Value::Null) => format!("{field}: {old} → ∅"),
        _ => format!("{field}: {old} → {new}"),
    }
}
