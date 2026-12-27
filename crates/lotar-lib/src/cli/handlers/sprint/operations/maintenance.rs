use crate::errors::LoTaRResult;
use std::io::{self, IsTerminal, Write};
use std::path::Path;

use crate::cli::args::sprint::SprintDeleteArgs;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::sprint_assignment;
use crate::services::sprint_service::SprintService;
use crate::storage::manager::Storage;
use serde::Serialize;

use super::super::shared::{SprintAssignmentIntegrityPayload, build_assignment_integrity, emit_cleanup_summary, emit_missing_report, reports_from_diagnostics};
use crate::api_types::{SprintDeleteRequest, SprintDeleteResponse};
use crate::errors::LoTaRError;

pub(crate) fn handle_delete(delete_args: &SprintDeleteArgs, tasks_root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let mut storage = Storage::new(tasks_root);

    let sprint_id = delete_args.resolved_sprint_id();
    let existing = SprintService::get(&storage, sprint_id).map_err(|err| format!("Sprint #{} not found: {}", sprint_id, err))?;
    let display_name = sprint_assignment::sprint_display_name(&existing);
    let sprint_label = existing.sprint.plan.as_ref().and_then(|plan| plan.label.clone());

    // The sprint file holds the memberships, so count them before it is gone.
    let task_count = match SprintService::load_tasks_for_record(&storage, &existing).len() {
        0 => None,
        1 => Some("1 task".to_string()),
        count => Some(format!("{count} tasks")),
    };

    if !delete_args.force {
        if matches!(renderer.format, OutputFormat::Json) || !io::stdin().is_terminal() {
            return Err("Sprint deletion requires --force with JSON output or non-interactive input.".into());
        }

        let effect = task_count.as_ref().map(|count| format!(" This takes {count} out of it.")).unwrap_or_default();
        print!("Are you sure you want to delete sprint '{display_name}'?{effect} (y/N): ");
        let _ = io::stdout().flush();

        let mut input = String::new();
        io::stdin().read_line(&mut input).map_err(|err| format!("Failed to read confirmation. Aborting: {err}"))?;
        let input = input.trim().to_lowercase();
        if input != "y" && input != "yes" {
            renderer.emit_warning("Deletion cancelled.");
            return Ok(());
        }
    }

    let request = SprintDeleteRequest { sprint: sprint_id, cleanup_missing: delete_args.cleanup_missing };
    let body = serde_json::to_value(&request).map_err(|err| err.to_string())?;
    let answer = match crate::services::instance_writes::send(tasks_root, None, &|note| renderer.log_info(note), "/api/sprints/delete", &body) {
        Some(answer) => answer.and_then(crate::services::instance_writes::data),
        None => SprintService::delete_with_cleanup(&mut storage, sprint_id, delete_args.cleanup_missing),
    };
    let response: SprintDeleteResponse = answer.map_err(|err| match err {
        LoTaRError::SprintNotFound(_) => format!("Sprint #{} not found.", sprint_id),
        err @ LoTaRError::SprintCleanupFailed { .. } => err.to_string(),
        err => format!("Failed to delete sprint: {}", err),
    })?;
    let (after, cleanup) = reports_from_diagnostics(response.integrity.as_ref());
    let cleanup_outcome = cleanup.as_ref();

    match renderer.format {
        OutputFormat::Json => {
            let payload = SprintDeleteResponsePayload {
                status: "ok",
                deleted: true,
                sprint_id,
                sprint_label,
                removed_references: cleanup_outcome.map(|outcome| outcome.removed_references).unwrap_or(0),
                updated_tasks: cleanup_outcome.map(|outcome| outcome.updated_tasks).unwrap_or(0),
                integrity: build_assignment_integrity(&after, &after, cleanup_outcome),
            };
            renderer.emit_json(&payload);
        }
        _ => {
            let effect = task_count.map(|count| format!(" Took {count} out of it.")).unwrap_or_default();
            renderer.emit_success(format_args!("Deleted {display_name}.{effect}"));
            if let Some(outcome) = cleanup_outcome {
                emit_cleanup_summary(renderer, outcome, "deleting the sprint");
            } else {
                emit_missing_report(renderer, &after, "deleting the sprint");
            }
        }
    }

    Ok(())
}

#[derive(Debug, Serialize)]
struct SprintDeleteResponsePayload {
    status: &'static str,
    deleted: bool,
    sprint_id: u32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    sprint_label: Option<String>,
    removed_references: usize,
    updated_tasks: usize,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    integrity: Option<SprintAssignmentIntegrityPayload>,
}
