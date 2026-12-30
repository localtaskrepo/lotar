use crate::errors::LoTaRResult;
use jiff::Timestamp;
use std::path::Path;

use crate::cli::args::sprint::SprintCalendarArgs;
use crate::cli::handlers::sprint::shared::truncate;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::sprint_reports::{SprintCalendarContext, compute_sprint_calendar};
use crate::services::sprint_service::SprintService;
use crate::services::sprint_timing::format_calendar_window;
use crate::storage::manager::Storage;

use super::helpers::sprint_id_digits;

pub(crate) fn handle_calendar(calendar_args: &SprintCalendarArgs, tasks_root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    if let Some(limit) = calendar_args.limit
        && limit == 0
    {
        return Err("--limit must be greater than zero".into());
    }

    let storage = Storage::try_open(tasks_root).ok_or_else(|| "No sprints found. Create one before running calendar.".to_string())?;

    let records = SprintService::list(&storage)?;
    let context = compute_sprint_calendar(&records, calendar_args.include_complete, calendar_args.limit, Timestamp::now());

    match renderer.format {
        OutputFormat::Json => {
            let mut value = serde_json::to_value(&context.payload).unwrap_or_default();
            if let Some(obj) = value.as_object_mut()
                && obj.get("skipped_complete").and_then(|flag| flag.as_bool()) == Some(false)
            {
                obj.remove("skipped_complete");
            }
            renderer.emit_json(&value);
        }
        _ => render_calendar_text(renderer, &context, calendar_args.include_complete),
    }

    Ok(())
}

/// The header and the rows share one format, so their columns line up.
fn table_row(id_width: usize, [id, label, status, window, relative]: [&str; 5]) -> String {
    format!("{id:>id_width$} {label:<20} {status:<10} {window:<30} {relative}")
}

fn render_calendar_text(renderer: &OutputRenderer, context: &SprintCalendarContext, include_complete: bool) {
    if context.entries.is_empty() {
        renderer.emit_info("No sprints match the calendar filters.");
        return;
    }

    renderer.emit_success("Sprint calendar:");
    let digits = sprint_id_digits(context.entries.iter().map(|entry| entry.id));
    let id_width = digits + 1;
    renderer.emit_raw_stdout(table_row(id_width, ["ID", "Label", "Status", "Window", "Relative"]));
    renderer.emit_raw_stdout("-".repeat(76 + id_width));

    for entry in &context.entries {
        let label = entry.summary.label.clone().unwrap_or_else(|| format!("Sprint {}", entry.id));
        let status_display = if entry.summary.has_warnings { format!("{}*", entry.summary.status) } else { entry.summary.status.clone() };
        let window = format_calendar_window(entry.start, entry.end, entry.duration);
        renderer.emit_raw_stdout(table_row(
            id_width,
            [&format!("#{:>digits$}", entry.id), &truncate(&label, 20), &truncate(&status_display, 10), &truncate(&window, 30), &entry.relative],
        ));
    }

    if context.payload.truncated {
        renderer.emit_warning("Calendar view truncated by --limit; rerun without --limit for the complete schedule.");
    }
    if context.payload.skipped_complete && !include_complete {
        renderer.emit_info("Completed sprints hidden; use --include-complete to show them.");
    }

    for entry in &context.entries {
        if entry.summary.has_warnings && !entry.warnings.is_empty() {
            for warning in &entry.warnings {
                renderer.emit_warning(format_args!("Sprint #{}: {}", entry.id, warning.message));
            }
        }
    }
}
