use crate::cli::TaskArchiveArgs;
use crate::cli::handlers::selection::select_ids;
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::errors::LoTaRResult;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::task_list::TaskQueryInput;
use crate::workspace::TasksDirectoryResolver;

/// `lotar task archive` / `unarchive` (DEV-4): move tasks into the project's
/// `@archive` folder, where they are read-only, or bring them back. Tasks
/// come from IDs, a `--select` query, or both.
pub(crate) fn execute(
    args: &TaskArchiveArgs,
    archive: bool,
    project: Option<&str>,
    resolver: &TasksDirectoryResolver,
    renderer: &OutputRenderer,
) -> LoTaRResult<()> {
    let verb = if archive { "archive" } else { "unarchive" };
    let mut ctx = TaskCommandContext::new(resolver, project, args.ids.first().map(String::as_str))?;

    let mut ids: Vec<String> = Vec::new();
    for raw in &args.ids {
        ids.push(ctx.resolve_full_task_id(raw, project)?);
    }
    // A blank query would select every task (DEV-282), e.g. an unset
    // `--select "$QUERY"` in a script.
    if args.select.as_deref().is_some_and(|q| q.trim().is_empty()) {
        return Err("--select is empty: give a query, or name the tasks by ID".into());
    }
    if let Some(select) = args.select.as_deref() {
        // Unarchive looks inside the archive; the query can still widen it.
        let mut search = String::new();
        if !archive {
            search.push_str("archived=yes ");
        }
        if let Some(prefix) = project {
            search.push_str(&format!("project={} ", ctx.project_prefix_for(Some(prefix))));
        }
        search.push_str(select);
        ids.extend(select_ids(TaskQueryInput::default(), &search, &ctx.storage, &ctx.config, resolver, renderer)?);
    } else if ids.is_empty() {
        return Err(format!("Name the tasks to {verb}: task IDs, or --select '<query>' (e.g. --select 'status:done -recent:30d')").into());
    }
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(id.clone()));

    let mut changed = Vec::new();
    let mut unchanged = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    // One listing of the workspace and of each project for all tickets (DEV-1565).
    let _roots = crate::storage::locator::TaskRootsMemo::open();
    let _files = crate::storage::layout::TaskFilesMemo::open();
    for id in &ids {
        if args.dry_run {
            match crate::services::task_service::TaskService::read_for_archive(&ctx.storage, id, None) {
                Ok((_, _, task)) if task.archived != archive => changed.push(id.clone()),
                Ok(_) => unchanged.push(id.clone()),
                Err(error) => failed.push((id.clone(), error.to_string())),
            }
            continue;
        }
        match crate::services::instance_writes::archive(&mut ctx.storage, id, None, archive, &|note| renderer.log_info(note)) {
            Ok(receipt) if receipt.changed => changed.push(id.clone()),
            Ok(_) => unchanged.push(id.clone()),
            Err(error) => failed.push((id.clone(), error.to_string())),
        }
    }

    let done = if archive { "Archived" } else { "Unarchived" };
    let state = if archive { "archived" } else { "not archived" };
    match renderer.format {
        OutputFormat::Json => {
            renderer.emit_json(&serde_json::json!({
                "status": if failed.is_empty() { "ok" } else { "error" },
                "action": format!("task.{verb}"),
                "dry_run": args.dry_run,
                "changed": changed,
                "unchanged": unchanged,
                "failed": failed
                    .iter()
                    .map(|(id, error)| serde_json::json!({"id": id, "error": error}))
                    .collect::<Vec<_>>(),
            }));
        }
        _ => {
            if ids.is_empty() {
                renderer.emit_info(format_args!("No tasks match; nothing to {verb}."));
            }
            for id in &changed {
                if args.dry_run {
                    renderer.emit_info(format_args!("DRY RUN: Would {verb} {id}"));
                } else {
                    renderer.emit_success(format_args!("{done} {id}"));
                }
            }
            for id in &unchanged {
                renderer.emit_info(format_args!("{id} is already {state}"));
            }
            for (id, error) in &failed {
                renderer.emit_error(format_args!("Cannot {verb} {id}: {error}"));
            }
        }
    }
    if failed.is_empty() { Ok(()) } else { Err(format!("{} task(s) could not be {verb}d", failed.len()).into()) }
}
