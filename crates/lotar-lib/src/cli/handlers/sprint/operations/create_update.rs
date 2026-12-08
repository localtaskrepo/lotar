use std::path::Path;

use crate::api_types::{SprintCreateRequest, SprintCreateResponse, SprintUpdateRequest, SprintUpdateResponse};
use crate::cli::args::sprint::{SprintCreateArgs, SprintUpdateArgs};
use crate::cli::handlers::sprint::shared::sprint_error;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::output::OutputRenderer;
use crate::services::instance_writes;
use crate::services::sprint_service::{SprintMetadataPatch, SprintRecord, SprintService, sprint_from_create_request};
use crate::storage::manager::Storage;
use crate::storage::sprint::SprintCanonicalizationWarning;

use super::support::{SprintOperationKind, render_operation_response};

pub(crate) fn handle_create(create_args: &SprintCreateArgs, tasks_root: &Path, renderer: &OutputRenderer) -> Result<(), String> {
    let mut storage = Storage::new(tasks_root);

    let resolved_config = crate::config::resolution::load_and_merge_configs(Some(tasks_root)).map_err(|err| err.to_string())?;

    let request = create_request(create_args);
    let defaults = if create_args.no_defaults { None } else { Some(&resolved_config.sprint_defaults) };

    let warnings_enabled = resolved_config.sprint_notifications.enabled;

    let fail = |err: LoTaRError| format!("Failed to create sprint: {}", err);
    let body = serde_json::to_value(&request).map_err(|err| err.to_string())?;
    let (record, warnings, applied_defaults) = match instance_writes::send(tasks_root, None, &|note| renderer.log_info(note), "/api/sprints/create", &body) {
        Some(answer) => {
            let response: SprintCreateResponse = answer.and_then(instance_writes::data).map_err(fail)?;
            (written_record(&storage, response.sprint.id).map_err(fail)?, canonical_warnings(&response.warnings), response.applied_defaults)
        }
        None => {
            let outcome = SprintService::create(&mut storage, sprint_from_create_request(&request), defaults).map_err(fail)?;
            (outcome.record, outcome.warnings, outcome.applied_defaults)
        }
    };

    render_operation_response(SprintOperationKind::Create, record, warnings, applied_defaults, renderer, warnings_enabled, &resolved_config);

    Ok(())
}

pub(crate) fn handle_update(update_args: &SprintUpdateArgs, tasks_root: &Path, renderer: &OutputRenderer) -> Result<(), String> {
    if !update_args.has_mutations() {
        return Err("No updates provided; specify fields to mutate.".to_string());
    }

    let mut storage = Storage::new(tasks_root);

    let resolved_config = crate::config::resolution::load_and_merge_configs(Some(tasks_root)).map_err(|err| err.to_string())?;

    let sprint_id = update_args.resolved_sprint_id();

    let request = SprintUpdateRequest {
        sprint: sprint_id,
        label: update_args.label.clone(),
        goal: update_args.goal.clone(),
        plan_length: update_args.plan_length.clone(),
        ends_at: update_args.ends_at.clone(),
        starts_at: update_args.starts_at.clone(),
        capacity_points: update_args.capacity_points.map(Some),
        capacity_hours: update_args.capacity_hours.map(Some),
        overdue_after: update_args.overdue_after.clone(),
        notes: update_args.notes.clone(),
        actual_started_at: update_args.actual_started_at.clone().map(Some),
        actual_closed_at: update_args.actual_closed_at.clone().map(Some),
    };

    let warnings_enabled = resolved_config.sprint_notifications.enabled;

    let fail = |err: LoTaRError| match sprint_error(err) {
        err @ LoTaRError::SprintNotFound(_) => err.to_string(),
        other => format!("Failed to update sprint: {}", other),
    };
    let (record, warnings, applied_defaults) = match update_through_instance(&storage, &request, renderer) {
        Some(answer) => {
            let (record, warnings) = answer.map_err(fail)?;
            (record, warnings, Vec::new())
        }
        None => {
            let outcome = SprintService::update_with_patch(&mut storage, sprint_id, &SprintMetadataPatch::from_request(&request)).map_err(fail)?;
            (outcome.record, outcome.warnings, outcome.applied_defaults)
        }
    };

    render_operation_response(SprintOperationKind::Update, record, warnings, applied_defaults, renderer, warnings_enabled, &resolved_config);

    Ok(())
}

/// A sprint update sent to the running instance, when one serves the folder
/// (DEV-1171): the sprint as the instance wrote it, and the warnings it named.
/// `None`: no instance answers.
pub(super) fn update_through_instance(
    storage: &Storage,
    request: &SprintUpdateRequest,
    renderer: &OutputRenderer,
) -> Option<LoTaRResult<(SprintRecord, Vec<SprintCanonicalizationWarning>)>> {
    let body = match serde_json::to_value(request) {
        Ok(body) => body,
        Err(err) => return Some(Err(LoTaRError::SerializationError(err.to_string()))),
    };
    let answer = instance_writes::send(&storage.root_path, None, &|note| renderer.log_info(note), "/api/sprints/update", &body)?;
    Some(
        answer
            .and_then(instance_writes::data)
            .map_err(sprint_error)
            .and_then(|response: SprintUpdateResponse| Ok((written_record(storage, response.sprint.id)?, canonical_warnings(&response.warnings)))),
    )
}

/// The sprint as the instance wrote it.
fn written_record(storage: &Storage, id: u32) -> LoTaRResult<SprintRecord> {
    SprintService::get(storage, id)
}

/// The warnings the instance names, as the service here returns them.
fn canonical_warnings(messages: &[String]) -> Vec<SprintCanonicalizationWarning> {
    let known = [SprintCanonicalizationWarning::LengthDiscardedInFavorOfEndsAt];
    messages.iter().filter_map(|message| known.iter().find(|warning| warning.message() == message).cloned()).collect()
}

fn create_request(create_args: &SprintCreateArgs) -> SprintCreateRequest {
    SprintCreateRequest {
        label: create_args.label.clone(),
        goal: create_args.goal.clone(),
        plan_length: create_args.plan_length.clone(),
        ends_at: create_args.ends_at.clone(),
        starts_at: create_args.starts_at.clone(),
        capacity_points: create_args.capacity_points,
        capacity_hours: create_args.capacity_hours,
        overdue_after: create_args.overdue_after.clone(),
        notes: create_args.notes.clone(),
        skip_defaults: create_args.no_defaults,
    }
}
