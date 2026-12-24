mod assignment;
mod operations;
mod reporting;
mod shared;

pub(crate) use assignment::select_task_ids;

use crate::cli::args::sprint::{SprintAction, SprintArgs};
use crate::cli::handlers::{CommandHandler, emit_subcommand_overview};
use crate::errors::LoTaRResult;
use crate::output::OutputRenderer;
use crate::workspace::TasksDirectoryResolver;

pub struct SprintHandler;

impl CommandHandler for SprintHandler {
    type Args = SprintArgs;
    type Result = LoTaRResult<()>;

    fn execute(args: Self::Args, project: Option<&str>, resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        let tasks_root = resolver.path.clone();
        let Some(action) = args.action else {
            emit_subcommand_overview(renderer, &["sprint"]);
            return Ok(());
        };

        match action {
            SprintAction::Order(mut args) => {
                let ids = [Some(&mut args.task), args.before.as_mut(), args.after.as_mut()];
                let mut projects = crate::cli::project::ProjectResolver::new(resolver)?;
                for id in ids.into_iter().flatten() {
                    projects.resolve_numbers(std::slice::from_mut(id), project)?;
                }
                let storage = crate::storage::manager::Storage { root_path: tasks_root };
                let sprint = match args.sprint.as_deref() {
                    None => None,
                    Some(reference) => {
                        let records = crate::services::sprint_service::SprintService::list(&storage)?;
                        Some(crate::services::sprint_assignment::resolve_sprint_id(&records, Some(reference))?)
                    }
                };
                let request =
                    crate::api_types::TaskOrderRequest { task: args.task, sprint, before: args.before, after: args.after, allow_closed: args.allow_closed };
                let body = serde_json::to_value(&request).map_err(|error| error.to_string())?;
                let response: crate::api_types::TaskOrderResponse =
                    crate::services::instance_writes::forward(&storage.root_path, None, &|note| renderer.log_info(note), "/api/sprints/order", &body, || {
                        crate::services::task_order::reorder(&storage, &request)
                    })?;
                if matches!(renderer.format, crate::output::OutputFormat::Json) {
                    renderer.emit_json(&response);
                } else {
                    renderer.emit_success(if response.changed { "Task order updated" } else { "Task order unchanged" });
                }
                Ok(())
            }
            SprintAction::Create(create_args) => operations::handle_create(&create_args, &tasks_root, renderer),
            SprintAction::Update(update_args) => operations::handle_update(&update_args, &tasks_root, renderer),
            SprintAction::Start(start_args) => operations::handle_start(&start_args, &tasks_root, renderer),
            SprintAction::Close(close_args) => operations::handle_close(&close_args, &tasks_root, renderer),
            SprintAction::List(list_args) => reporting::handle_list(&list_args, &tasks_root, renderer),
            SprintAction::Calendar(calendar_args) => reporting::handle_calendar(&calendar_args, &tasks_root, renderer),
            SprintAction::Velocity(velocity_args) => reporting::handle_velocity(&velocity_args, &tasks_root, renderer),
            SprintAction::Show(show_args) => reporting::handle_show(&show_args, &tasks_root, renderer),
            SprintAction::Review(review_args) => reporting::handle_review(&review_args, &tasks_root, renderer),
            SprintAction::Stats(stats_args) => reporting::handle_stats(&stats_args, &tasks_root, renderer),
            SprintAction::Summary(summary_args) => reporting::handle_summary(&summary_args, &tasks_root, renderer),
            SprintAction::Burndown(burndown_args) => reporting::handle_burndown(&burndown_args, &tasks_root, renderer),
            SprintAction::CleanupRefs(cleanup_args) => reporting::handle_cleanup_refs(&cleanup_args, &tasks_root, renderer),
            SprintAction::Normalize(normalize_args) => operations::handle_normalize(&normalize_args, &tasks_root, renderer),
            SprintAction::Add(add_args) => assignment::handle_add(&add_args, project, &tasks_root, renderer),
            SprintAction::Move(move_args) => assignment::handle_move(&move_args, project, &tasks_root, renderer),
            SprintAction::Remove(remove_args) => assignment::handle_remove(&remove_args, project, &tasks_root, renderer),
            SprintAction::Delete(delete_args) => operations::handle_delete(&delete_args, &tasks_root, renderer),
            SprintAction::Backlog(backlog_args) => assignment::handle_backlog(&backlog_args, &tasks_root, renderer),
        }
    }
}
