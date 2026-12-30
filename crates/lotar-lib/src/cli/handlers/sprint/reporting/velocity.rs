use crate::errors::LoTaRResult;
use crate::utils::time;
use jiff::Timestamp;
use std::path::Path;

use crate::cli::args::sprint::SprintVelocityArgs;
use crate::cli::handlers::sprint::shared::truncate;
use crate::config::resolution::load_and_merge_configs;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::sprint_service::SprintService;
use crate::services::sprint_velocity::{DEFAULT_VELOCITY_WINDOW, VelocityComputation, VelocityOptions, compute_velocity};
use crate::storage::manager::Storage;

use super::helpers::{format_percentage, format_velocity_value, metric_label, sprint_id_digits};

pub(crate) fn handle_velocity(velocity_args: &SprintVelocityArgs, tasks_root: &Path, renderer: &OutputRenderer) -> LoTaRResult<()> {
    let limit = match velocity_args.limit {
        Some(0) => return Err("--limit must be greater than zero".into()),
        Some(value) => value,
        None => DEFAULT_VELOCITY_WINDOW,
    };

    let storage = Storage::try_open(tasks_root).ok_or_else(|| "No sprints found. Create one before running velocity.".to_string())?;

    // The done lookup skips a config it cannot read, so report that here.
    load_and_merge_configs(Some(tasks_root))?;

    let records = SprintService::list(&storage)?;
    let had_records = !records.is_empty();

    let options = VelocityOptions { limit, include_active: velocity_args.include_active, metric: velocity_args.metric };

    let computation = compute_velocity(&storage, &records, &options, Timestamp::now());

    match renderer.format {
        OutputFormat::Json => {
            let payload = computation.to_payload(velocity_args.include_active);
            renderer.emit_json(&payload);
        }
        _ => render_velocity_text(renderer, &computation, had_records),
    }

    Ok(())
}

/// The header and the rows share one format, so their columns line up.
fn table_row(id_width: usize, [id, label, closed, committed, completed, done, capacity, relative]: [&str; 8]) -> String {
    format!("{id:>id_width$} {label:<20} {closed:<11} {committed:>10} {completed:>10} {done:>7} {capacity:>9} {relative}")
}

fn render_velocity_text(renderer: &OutputRenderer, computation: &VelocityComputation, had_records: bool) {
    if computation.entries.is_empty() && !had_records {
        renderer.emit_success("No sprints found.");
        return;
    }

    let metric = metric_label(computation.metric);
    renderer.emit_success(format_args!(
        "Sprint velocity ({} metric, showing {} of {} sprint{}).",
        metric,
        computation.entries.len(),
        computation.total_matching,
        if computation.total_matching == 1 { "" } else { "s" }
    ));
    let digits = sprint_id_digits(computation.entries.iter().map(|entry| entry.sprint_id));
    let id_width = digits + 1;
    renderer.emit_raw_stdout(table_row(id_width, ["ID", "Label", "Closed", "Committed", "Completed", "% Done", "Capacity", "Relative"]));
    renderer.emit_raw_stdout("-".repeat(87 + id_width));

    for entry in &computation.entries {
        let label = entry.summary.label.clone().unwrap_or_else(|| format!("Sprint {}", entry.sprint_id));
        let closed_display = entry.actual_end.or(entry.end).map(|dt| time::local_date(dt).to_string()).unwrap_or_else(|| "-".to_string());
        let committed_display = format_velocity_value(computation.metric, entry.committed);
        let completed_display = format_velocity_value(computation.metric, entry.completed);
        let percentage_display = format_percentage(entry.completion_ratio);
        let capacity_display = entry.capacity.map(|cap| format_velocity_value(computation.metric, cap)).unwrap_or_else(|| "-".to_string());
        renderer.emit_raw_stdout(table_row(
            id_width,
            [
                &format!("#{:>digits$}", entry.sprint_id),
                &truncate(&label, 20),
                &closed_display,
                &committed_display,
                &completed_display,
                &percentage_display,
                &capacity_display,
                &entry.relative,
            ],
        ));
    }

    if let Some(avg_velocity) = computation.average_velocity {
        renderer.emit_raw_stdout(format_args!("Average completed: {} {}", format_velocity_value(computation.metric, avg_velocity), metric));
    }

    if let Some(avg_ratio) = computation.average_completion_ratio {
        renderer.emit_raw_stdout(format_args!("Average completion ratio: {}", format_percentage(Some(avg_ratio))));
    }

    if computation.truncated {
        renderer.emit_warning("Velocity window truncated by --limit; rerun with a larger limit for additional history.");
    }

    if computation.skipped_active {
        renderer.emit_info("Active or overdue sprints omitted; re-run with --include-active to include them.");
    }

    for entry in &computation.entries {
        if entry.summary.has_warnings && !entry.warnings.is_empty() {
            for warning in &entry.warnings {
                renderer.emit_warning(format_args!("Sprint #{}: {}", entry.sprint_id, warning.message));
            }
        }
    }
}
