use crate::utils::time;
use crate::utils::time::Rfc3339;
use jiff::Timestamp;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::config::types::SprintDefaultsConfig;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::storage::manager::Storage;
use crate::storage::sprint::{Sprint, SprintActual, SprintCanonicalizationWarning, SprintCapacity, SprintPlan};
use crate::storage::task::Task;

#[derive(Debug, Clone, PartialEq)]
pub struct SprintRecord {
    pub id: u32,
    pub sprint: Sprint,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SprintOperationOutcome {
    pub record: SprintRecord,
    pub warnings: Vec<SprintCanonicalizationWarning>,
    pub applied_defaults: Vec<String>,
    /// Whether the operation persisted new bytes. No-op updates leave the
    /// stored file untouched (DEV-102).
    pub changed: bool,
}

/// Tri-state metadata patch for sprint updates (DEV-102).
///
/// `None` leaves a field untouched, `Some(None)` clears it, and
/// `Some(Some(value))` sets it. Patches are applied to a record loaded
/// fresh under the sprints lock, so a metadata edit cannot overwrite a
/// concurrent membership change staged from a stale snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SprintMetadataPatch {
    pub label: Option<Option<String>>,
    pub goal: Option<Option<String>>,
    pub plan_length: Option<Option<String>>,
    pub ends_at: Option<Option<String>>,
    pub starts_at: Option<Option<String>>,
    pub overdue_after: Option<Option<String>>,
    pub notes: Option<Option<String>>,
    pub capacity_points: Option<Option<u32>>,
    pub capacity_hours: Option<Option<u32>>,
    pub actual_started_at: Option<Option<String>>,
    pub actual_closed_at: Option<Option<String>>,
}

fn clean_patch_text(value: Option<String>) -> Option<String> {
    value.and_then(|text| {
        let trimmed = text.trim();
        if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
    })
}

/// Check a date about to be saved (DEV-1590). An absolute date stays as
/// given; a relative or keyword one becomes the timestamp it means now, so
/// the sprint does not move with every read.
fn check_date(field: &str, value: &mut Option<String>) -> LoTaRResult<()> {
    let Some(text) = value.as_deref().map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(());
    };
    let instant = time::parse_human_datetime_to_utc(text).map_err(|err| LoTaRError::ValidationError(format!("{field}: {err}")))?;
    if time::parse_stored_due(text).is_none() {
        *value = Some(instant.to_rfc3339());
    }
    Ok(())
}

/// Check a length or grace period about to be saved, by the rules of the
/// configured defaults (DEV-111).
fn check_duration(field: &str, value: Option<&str>, parse: fn(&str) -> Result<jiff::Span, String>) -> LoTaRResult<()> {
    match value.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => parse(text).map(|_| ()).map_err(|err| LoTaRError::ValidationError(format!("{field}: {err}"))),
        None => Ok(()),
    }
}

/// Refuse an end at or before its start. A side that is missing or, in an
/// older file, unreadable is not compared.
fn check_order(start: (&str, Option<&str>), end: (&str, Option<&str>)) -> LoTaRResult<()> {
    let (Some(start_text), Some(end_text)) = (start.1, end.1) else {
        return Ok(());
    };
    match (time::parse_optional_datetime(start_text), time::parse_optional_datetime(end_text)) {
        (Some(starts), Some(ends)) if ends <= starts => {
            Err(LoTaRError::ValidationError(format!("{}: '{end_text}' must be after {} '{start_text}'", end.0, start.0)))
        }
        _ => Ok(()),
    }
}

fn check_plan_order(sprint: &Sprint) -> LoTaRResult<()> {
    let plan = sprint.plan.as_ref();
    check_order(("starts_at", plan.and_then(|plan| plan.starts_at.as_deref())), ("ends_at", plan.and_then(|plan| plan.ends_at.as_deref())))
}

fn check_actual_order(sprint: &Sprint) -> LoTaRResult<()> {
    let actual = sprint.actual.as_ref();
    check_order(
        ("actual_started_at", actual.and_then(|actual| actual.started_at.as_deref())),
        ("actual_closed_at", actual.and_then(|actual| actual.closed_at.as_deref())),
    )
}

/// Check every date and duration of a sprint about to be created, before the
/// configured defaults are added: a bad default only warns (DEV-1970).
fn check_new_sprint(sprint: &mut Sprint) -> LoTaRResult<()> {
    if let Some(plan) = sprint.plan.as_mut() {
        check_date("starts_at", &mut plan.starts_at)?;
        check_date("ends_at", &mut plan.ends_at)?;
        check_duration("plan_length", plan.length.as_deref(), time::parse_sprint_length)?;
        check_duration("overdue_after", plan.overdue_after.as_deref(), time::parse_sprint_overdue_after)?;
    }
    if let Some(actual) = sprint.actual.as_mut() {
        check_date("actual_started_at", &mut actual.started_at)?;
        check_date("actual_closed_at", &mut actual.closed_at)?;
    }
    check_plan_order(sprint)?;
    check_actual_order(sprint)
}

impl SprintMetadataPatch {
    /// The patch with its dates and durations checked and relative dates
    /// resolved. Fields it leaves alone are not looked at, so a sprint with
    /// an old unreadable value can still be edited.
    fn checked(&self) -> LoTaRResult<Self> {
        let mut patch = self.clone();
        for (field, value) in [
            ("starts_at", &mut patch.starts_at),
            ("ends_at", &mut patch.ends_at),
            ("actual_started_at", &mut patch.actual_started_at),
            ("actual_closed_at", &mut patch.actual_closed_at),
        ] {
            if let Some(value) = value {
                check_date(field, value)?;
            }
        }
        check_duration("plan_length", self.plan_length.as_ref().and_then(Option::as_deref), time::parse_sprint_length)?;
        check_duration("overdue_after", self.overdue_after.as_ref().and_then(Option::as_deref), time::parse_sprint_overdue_after)?;
        Ok(patch)
    }

    /// Check the start and end this patch sets against each other, in
    /// `target`, the sprint it was applied to.
    fn check_order_in(&self, target: &Sprint) -> LoTaRResult<()> {
        if self.starts_at.is_some() || self.ends_at.is_some() {
            check_plan_order(target)?;
        }
        if self.actual_started_at.is_some() || self.actual_closed_at.is_some() {
            check_actual_order(target)?;
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Build the patch from a REST/MCP update request. Request text fields
    /// are single-tier options where an empty string clears the field.
    pub fn from_request(body: &crate::api_types::SprintUpdateRequest) -> Self {
        Self {
            label: body.label.clone().map(Some),
            goal: body.goal.clone().map(Some),
            plan_length: body.plan_length.clone().map(Some),
            ends_at: body.ends_at.clone().map(Some),
            starts_at: body.starts_at.clone().map(Some),
            overdue_after: body.overdue_after.clone().map(Some),
            notes: body.notes.clone().map(Some),
            capacity_points: body.capacity_points,
            capacity_hours: body.capacity_hours,
            actual_started_at: body.actual_started_at.clone(),
            actual_closed_at: body.actual_closed_at.clone(),
        }
    }

    /// Apply the patch to a sprint in place with the field semantics the
    /// REST, MCP, and CLI update entry points share: set, clear, and prune
    /// newly emptied `plan`/`actual` sections.
    pub fn apply_to(&self, target: &mut Sprint) {
        if let Some(value) = self.label.clone() {
            let plan = target.plan.get_or_insert_with(SprintPlan::default);
            plan.label = clean_patch_text(value);
        }
        if let Some(value) = self.goal.clone() {
            let plan = target.plan.get_or_insert_with(SprintPlan::default);
            plan.goal = clean_patch_text(value);
        }
        if let Some(value) = self.plan_length.clone() {
            let plan = target.plan.get_or_insert_with(SprintPlan::default);
            plan.length = clean_patch_text(value);
        }
        if let Some(value) = self.ends_at.clone() {
            let plan = target.plan.get_or_insert_with(SprintPlan::default);
            plan.ends_at = clean_patch_text(value);
        }
        if let Some(value) = self.starts_at.clone() {
            let plan = target.plan.get_or_insert_with(SprintPlan::default);
            plan.starts_at = clean_patch_text(value);
        }
        if let Some(value) = self.overdue_after.clone() {
            let plan = target.plan.get_or_insert_with(SprintPlan::default);
            plan.overdue_after = clean_patch_text(value);
        }
        if let Some(value) = self.notes.clone() {
            let plan = target.plan.get_or_insert_with(SprintPlan::default);
            plan.notes = clean_patch_text(value);
        }

        if let Some(value) = self.capacity_points {
            match value {
                Some(points) => {
                    let plan = target.plan.get_or_insert_with(SprintPlan::default);
                    plan.capacity.get_or_insert_with(SprintCapacity::default).points = Some(points);
                }
                None => {
                    if let Some(plan) = target.plan.as_mut()
                        && let Some(capacity) = plan.capacity.as_mut()
                    {
                        capacity.points = None;
                        if capacity.points.is_none() && capacity.hours.is_none() {
                            plan.capacity = None;
                        }
                    }
                }
            }
        }
        if let Some(value) = self.capacity_hours {
            match value {
                Some(hours) => {
                    let plan = target.plan.get_or_insert_with(SprintPlan::default);
                    plan.capacity.get_or_insert_with(SprintCapacity::default).hours = Some(hours);
                }
                None => {
                    if let Some(plan) = target.plan.as_mut()
                        && let Some(capacity) = plan.capacity.as_mut()
                    {
                        capacity.hours = None;
                        if capacity.points.is_none() && capacity.hours.is_none() {
                            plan.capacity = None;
                        }
                    }
                }
            }
        }

        if let Some(value) = self.actual_started_at.clone() {
            match value {
                Some(text) => {
                    let actual = target.actual.get_or_insert_with(SprintActual::default);
                    actual.started_at = clean_patch_text(Some(text));
                }
                None => {
                    if let Some(actual) = target.actual.as_mut() {
                        actual.started_at = None;
                    }
                }
            }
        }
        if let Some(value) = self.actual_closed_at.clone() {
            match value {
                Some(text) => {
                    let actual = target.actual.get_or_insert_with(SprintActual::default);
                    actual.closed_at = clean_patch_text(Some(text));
                }
                None => {
                    if let Some(actual) = target.actual.as_mut() {
                        actual.closed_at = None;
                    }
                }
            }
        }

        let should_clear_actual = matches!(
            target.actual.as_ref(),
            Some(actual) if actual.started_at.is_none() && actual.closed_at.is_none()
        );
        if should_clear_actual {
            target.actual = None;
        }

        if let Some(plan) = target.plan.as_ref()
            && !plan.has_values()
        {
            target.plan = None;
        }
    }
}

/// What `sprint normalize` finds in one stored sprint file.
#[derive(Debug, Clone, PartialEq)]
pub struct SprintNormalization {
    /// Whether the stored bytes differ from the canonical YAML.
    pub changed: bool,
    pub warnings: Vec<SprintCanonicalizationWarning>,
}

pub struct SprintService;

impl SprintService {
    pub fn list(storage: &Storage) -> LoTaRResult<Vec<SprintRecord>> {
        let dir = Sprint::dir(&storage.root_path);
        if !dir.exists() {
            return Ok(Vec::new());
        }

        let mut records = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if !entry.path().is_file()
                || entry.path().file_stem().and_then(|stem| stem.to_str()).and_then(|stem| stem.parse::<u32>().ok()).is_none()
                || !matches!(entry.path().extension().and_then(|ext| ext.to_str()), Some("yml" | "yaml"))
            {
                continue;
            }
            let loaded = match Self::load_entry(&entry.path()) {
                Ok(loaded) => loaded,
                Err(e) => {
                    crate::storage::safety::warn_corrupt_once(&entry.path(), &e.to_string());
                    continue;
                }
            };
            let (id, mut sprint) = loaded;
            let _ = sprint.canonicalize();
            records.push(SprintRecord { id, sprint });
        }
        records.sort_by_key(|record| record.id);
        Ok(records)
    }

    pub fn get(storage: &Storage, id: u32) -> LoTaRResult<SprintRecord> {
        let path = Sprint::path_for_id(&storage.root_path, id);
        if !path.exists() {
            return Err(LoTaRError::SprintNotFound(id));
        }
        let (loaded_id, mut sprint) = Self::load_entry(&path)?;
        let _ = sprint.canonicalize();
        Ok(SprintRecord { id: loaded_id, sprint })
    }

    pub fn create(storage: &mut Storage, mut sprint: Sprint, defaults: Option<&SprintDefaultsConfig>) -> LoTaRResult<SprintOperationOutcome> {
        check_new_sprint(&mut sprint)?;
        let (applied_defaults, mut warnings) = defaults.map(|defaults| apply_sprint_defaults(&mut sprint, defaults)).unwrap_or_default();
        warnings.extend(sprint.canonicalize());
        let now = time::now_rfc3339();
        if sprint.created.is_none() {
            sprint.created = Some(now.clone());
        }
        sprint.modified = Some(now);
        let dir = Sprint::dir(&storage.root_path);
        fs::create_dir_all(&dir)?;
        let next_id = crate::storage::safety::with_storage_lock(&dir, crate::storage::safety::sprint_lock_name(), || -> LoTaRResult<u32> {
            let id = Self::next_identifier(&dir)?;
            Self::write_sprint(&dir, id, &sprint)?;
            Ok(id)
        })?;
        Ok(SprintOperationOutcome { record: SprintRecord { id: next_id, sprint }, warnings, applied_defaults, changed: true })
    }

    /// Replace the whole record as given, unchecked. Edits of dates and
    /// other metadata go through [`Self::update_with_patch`].
    pub fn update(storage: &mut Storage, id: u32, sprint: Sprint) -> LoTaRResult<SprintOperationOutcome> {
        let dir = Sprint::dir(&storage.root_path);
        if !dir.exists() {
            return Err(LoTaRError::SprintNotFound(id));
        }
        let mut before = None;
        let outcome = crate::storage::safety::with_storage_lock(&dir, crate::storage::safety::sprint_lock_name(), || {
            let path = dir.join(format!("{}.yml", id));
            if !path.exists() {
                return Err(LoTaRError::SprintNotFound(id));
            }
            let (_, current) = Self::load_entry(&path)?;
            let mut baseline = current;
            let _ = baseline.canonicalize();
            let mut candidate = sprint;
            let warnings = candidate.canonicalize();
            if candidate == baseline {
                return Ok(SprintOperationOutcome { record: SprintRecord { id, sprint: candidate }, warnings, applied_defaults: Vec::new(), changed: false });
            }
            before = Some(baseline);
            let (sprint, serialized) = Self::stamp_for_write(candidate)?;
            crate::storage::safety::atomic_write_file(&path, &serialized).map_err(LoTaRError::from)?;
            Ok(SprintOperationOutcome { record: SprintRecord { id, sprint }, warnings, applied_defaults: Vec::new(), changed: true })
        })?;
        Self::fire_lifecycle_events(storage, before.as_ref(), &outcome.record);
        Ok(outcome)
    }

    /// Apply a metadata patch to the sprint loaded fresh under the sprints
    /// lock and persist it only when the effective record changes. A no-op
    /// patch leaves the stored bytes, mtime, and `modified` stamp exactly as
    /// they were and does not canonicalize legacy on-disk spellings.
    pub fn update_with_patch(storage: &mut Storage, id: u32, patch: &SprintMetadataPatch) -> LoTaRResult<SprintOperationOutcome> {
        let dir = Sprint::dir(&storage.root_path);
        if !dir.exists() {
            return Err(LoTaRError::SprintNotFound(id));
        }
        let mut before = None;
        let outcome = crate::storage::safety::with_storage_lock(&dir, crate::storage::safety::sprint_lock_name(), || {
            let path = dir.join(format!("{}.yml", id));
            if !path.exists() {
                return Err(LoTaRError::SprintNotFound(id));
            }
            let patch = patch.checked()?;
            let (_, current) = Self::load_entry(&path)?;
            // Mirror read canonicalization first so only conflicts the
            // patch itself introduces surface as warnings, matching the
            // previous get-then-update flow.
            let mut baseline = current;
            let _ = baseline.canonicalize();
            let mut candidate = baseline.clone();
            patch.apply_to(&mut candidate);
            patch.check_order_in(&candidate)?;
            let warnings = candidate.canonicalize();
            if candidate == baseline {
                return Ok(SprintOperationOutcome { record: SprintRecord { id, sprint: baseline }, warnings, applied_defaults: Vec::new(), changed: false });
            }
            let (sprint, serialized) = Self::stamp_for_write(candidate)?;
            crate::storage::safety::atomic_write_file(&path, &serialized).map_err(LoTaRError::from)?;
            before = Some(baseline);
            Ok(SprintOperationOutcome { record: SprintRecord { id, sprint }, warnings, applied_defaults: Vec::new(), changed: true })
        })?;
        Self::fire_lifecycle_events(storage, before.as_ref(), &outcome.record);
        Ok(outcome)
    }

    /// Whether the stored sprint file is canonical YAML. Writes nothing and
    /// takes no lock.
    pub fn check_normalized(storage: &Storage, id: u32) -> LoTaRResult<SprintNormalization> {
        Self::canonical_form(&Sprint::path_for_id(&storage.root_path, id), id).map(|(result, _)| result)
    }

    /// Rewrite the stored sprint file as canonical YAML, read and saved under
    /// the sprints lock (DEV-1557). `modified` stays as it was: the content
    /// means the same.
    pub fn normalize(storage: &mut Storage, id: u32) -> LoTaRResult<SprintNormalization> {
        let dir = Sprint::dir(&storage.root_path);
        if !dir.exists() {
            return Err(LoTaRError::SprintNotFound(id));
        }
        crate::storage::safety::with_storage_lock(&dir, crate::storage::safety::sprint_lock_name(), || {
            let path = Sprint::path_for_id(&storage.root_path, id);
            let (result, canonical) = Self::canonical_form(&path, id)?;
            if result.changed {
                crate::storage::safety::atomic_write_file(&path, &canonical).map_err(|err| format!("Failed to write {}: {}", path.display(), err))?;
            }
            Ok(result)
        })
    }

    fn canonical_form(path: &Path, id: u32) -> LoTaRResult<(SprintNormalization, String)> {
        let original = match fs::read_to_string(path) {
            Ok(original) => original,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(LoTaRError::SprintNotFound(id)),
            Err(err) => return Err(format!("Failed to read {}: {}", path.display(), err).into()),
        };
        let mut sprint: Sprint = crate::utils::yaml::from_str(&original).map_err(|err| format!("Failed to parse sprint #{}: {}", id, err))?;
        let warnings = sprint.canonicalize();
        let canonical = sprint.to_yaml().map_err(|err| format!("Failed to serialize sprint #{}: {}", id, err))?;
        Ok((SprintNormalization { changed: canonical != original, warnings }, canonical))
    }

    /// Fire `sprint_started` / `sprint_closed` on each ticket of a sprint
    /// whose `actual.started_at` / `closed_at` this write set (DEV-1038).
    /// Deleted and archived tickets are skipped.
    fn fire_lifecycle_events(storage: &mut Storage, before: Option<&Sprint>, after: &SprintRecord) {
        let Some(before) = before else {
            return;
        };
        let stamp =
            |sprint: &Sprint, closed: bool| sprint.actual.as_ref().and_then(|actual| if closed { actual.closed_at.clone() } else { actual.started_at.clone() });
        let events: Vec<crate::hooks::TaskEvent> = [(false, crate::hooks::TaskEvent::SprintStarted), (true, crate::hooks::TaskEvent::SprintClosed)]
            .into_iter()
            .filter(|(closed, _)| stamp(before, *closed).is_none() && stamp(&after.sprint, *closed).is_some())
            .map(|(_, event)| event)
            .collect();
        if events.is_empty() {
            return;
        }
        let [sprint_id, sprint_label, sprint_started_at, sprint_closed_at] = crate::hooks::SPRINT_VARIABLES;
        let vars = [
            (sprint_id, after.id.to_string()),
            (sprint_label, after.sprint.plan.as_ref().and_then(|plan| plan.label.clone()).unwrap_or_default()),
            (sprint_started_at, stamp(&after.sprint, false).unwrap_or_default()),
            (sprint_closed_at, stamp(&after.sprint, true).unwrap_or_default()),
        ];
        let tickets: Vec<String> = Self::load_tasks_for_record(storage, after).into_iter().filter(|(_, task)| !task.archived).map(|(id, _)| id).collect();
        for event in events {
            for id in &tickets {
                if let Ok(task) = crate::services::task_service::TaskService::get(storage, id, None) {
                    crate::hooks::fire_task_event(storage, event, &task, None, &vars);
                }
            }
        }
    }

    /// Canonicalize and serialize a sprint for an update without writing it,
    /// so coordinated transactions can stage the exact bytes (DEV-55).
    fn prepare_update(mut sprint: Sprint) -> LoTaRResult<(Sprint, Vec<SprintCanonicalizationWarning>, String)> {
        let warnings = sprint.canonicalize();
        let now = time::now_rfc3339();
        sprint.modified = Some(now.clone());
        if sprint.created.is_none() {
            sprint.created = Some(now);
        }
        let serialized = sprint.to_yaml()?;
        Ok((sprint, warnings, serialized))
    }

    /// Stamp write timestamps onto a canonicalized candidate that is already
    /// known to differ from the stored record.
    fn stamp_for_write(mut sprint: Sprint) -> LoTaRResult<(Sprint, String)> {
        let now = time::now_rfc3339();
        sprint.modified = Some(now.clone());
        if sprint.created.is_none() {
            sprint.created = Some(now);
        }
        let serialized = sprint.to_yaml()?;
        Ok((sprint, serialized))
    }

    /// Stage a sprint update inside a coordinated transaction. The caller must
    /// hold the transaction (which owns the sprints lock) for the staging and
    /// commit; this never takes storage locks itself. Snapshots that match
    /// the stored record are skipped so only genuine changes are staged.
    pub(crate) fn stage_update(
        txn: &mut crate::storage::transaction::MultiFileTransaction,
        root: &std::path::Path,
        id: u32,
        sprint: Sprint,
    ) -> LoTaRResult<()> {
        let path = Sprint::path_for_id(root, id);
        if !path.exists() {
            return Err(LoTaRError::SprintNotFound(id));
        }
        if let Ok((_, current)) = Self::load_entry(&path) {
            let mut baseline = current;
            let _ = baseline.canonicalize();
            let mut candidate = sprint.clone();
            let _ = candidate.canonicalize();
            if candidate == baseline {
                return Ok(());
            }
        }
        let (_, _, serialized) = Self::prepare_update(sprint)?;
        txn.stage(&path, serialized)
    }

    /// Drop a task from every sprint that lists it, returning those sprint
    /// IDs. Used by hard delete: a later task that reuses the number must not
    /// inherit the memberships (DEV-270).
    pub fn remove_task_memberships(storage: &mut Storage, task_id: &str) -> LoTaRResult<Vec<u32>> {
        let dir = Sprint::dir(&storage.root_path);
        if !dir.exists() {
            return Ok(Vec::new());
        }
        crate::storage::safety::with_storage_lock(&dir, crate::storage::safety::sprint_lock_name(), || -> LoTaRResult<Vec<u32>> {
            let mut changed = Vec::new();
            for entry in fs::read_dir(&dir)? {
                let path = entry?.path();
                if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("yml") {
                    continue;
                }
                let Ok((id, mut sprint)) = Self::load_entry(&path) else {
                    continue;
                };
                let before = sprint.tasks.len();
                sprint.tasks.retain(|item| !crate::storage::identity::aliases_match(item.id.trim(), task_id));
                if sprint.tasks.len() == before {
                    continue;
                }
                let (_, serialized) = Self::stamp_for_write(sprint)?;
                let expected = crate::own_writes::Expected::one(&storage.root_path, &path, Some(serialized.as_bytes()));
                crate::storage::safety::atomic_write_file(&path, &serialized).map_err(LoTaRError::from)?;
                expected.done();
                changed.push(id);
            }
            changed.sort_unstable();
            Ok(changed)
        })
    }

    /// Delete a sprint, then check (and with `cleanup_missing` remove) task
    /// references to sprints that no longer exist. The one sprint delete of
    /// REST, MCP and the CLI (DEV-1185). An unknown sprint is
    /// `SprintNotFound`; a failed check after the sprint file is gone is
    /// `SprintCleanupFailed` (DEV-1253).
    pub fn delete_with_cleanup(storage: &mut Storage, id: u32, cleanup_missing: bool) -> LoTaRResult<crate::api_types::SprintDeleteResponse> {
        let existing = Self::get(storage, id)?;
        if !Self::delete(storage, id)? {
            return Err(LoTaRError::SprintNotFound(id));
        }
        let integrity = Self::list(storage)
            .and_then(|mut records| crate::services::sprint_integrity::check_missing_sprints(storage, &mut records, cleanup_missing, Some(id)))
            .map_err(|source| LoTaRError::SprintCleanupFailed { sprint: id, source: Box::new(source) })?;
        let cleanup = integrity.cleanup.as_ref();
        Ok(crate::api_types::SprintDeleteResponse {
            status: "ok".to_string(),
            deleted: true,
            sprint_id: id,
            sprint_label: existing.sprint.plan.as_ref().and_then(|plan| plan.label.clone()),
            removed_references: cleanup.map_or(0, |outcome| outcome.removed_references),
            updated_tasks: cleanup.map_or(0, |outcome| outcome.updated_tasks),
            integrity: integrity.diagnostics(),
        })
    }

    pub fn delete(storage: &mut Storage, id: u32) -> LoTaRResult<bool> {
        let dir = Sprint::dir(&storage.root_path);
        crate::storage::safety::with_storage_lock(&dir, crate::storage::safety::sprint_lock_name(), || -> LoTaRResult<bool> {
            let path = dir.join(format!("{}.yml", id));
            if !path.exists() {
                return Ok(false);
            }
            fs::remove_file(path)?;
            Ok(true)
        })
    }

    pub fn load_tasks_for_record(storage: &Storage, record: &SprintRecord) -> Vec<(String, Task)> {
        let mut tasks = Vec::new();
        let moves = crate::storage::moves::MoveResolver::new(&storage.root_path);
        let mut seen = std::collections::HashSet::new();
        for entry in &record.sprint.tasks {
            if entry.id.trim().is_empty() {
                continue;
            }
            // A sprint may still list a moved task under its old ID (DEV-183),
            // possibly next to the new one: count the task once, as it is now.
            let current = moves.current(&entry.id);
            if !seen.insert(current.clone()) {
                continue;
            }
            let task_id = current.as_str();
            let project = crate::storage::TaskId::parse(task_id).map(|parsed| parsed.project).unwrap_or_default();
            if project.is_empty() {
                continue;
            }
            if let Some(task) = storage.get(task_id, &project) {
                // Sprint analytics are active-only (DEV-92): tombstones keep
                // their sprint memberships on disk but do not count toward
                // workload, progress, or ordering.
                if task.deleted_at.is_some() {
                    continue;
                }
                tasks.push((task_id.to_string(), task));
            }
        }
        tasks
    }

    fn next_identifier(dir: &Path) -> LoTaRResult<u32> {
        let mut max_id = 0u32;
        if dir.exists() {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                if let Some(stem) = entry.path().file_stem().and_then(|s| s.to_str())
                    && let Ok(parsed) = stem.parse::<u32>()
                {
                    max_id = max_id.max(parsed);
                }
            }
        }
        Ok(max_id.saturating_add(1))
    }

    fn load_entry(path: &Path) -> LoTaRResult<(u32, Sprint)> {
        let stem = path.file_stem().and_then(|s| s.to_str()).ok_or_else(|| LoTaRError::SerializationError("Invalid sprint filename".into()))?;
        let id: u32 = stem.parse().map_err(|_| LoTaRError::SerializationError("Invalid sprint identifier".into()))?;
        let contents = fs::read_to_string(path)?;
        let sprint: Sprint = crate::utils::yaml::from_str(&contents)?;
        Ok((id, sprint))
    }

    fn write_sprint(dir: &Path, id: u32, sprint: &Sprint) -> LoTaRResult<()> {
        fs::create_dir_all(dir)?;
        let serialized = sprint.to_yaml()?;
        let path = dir.join(format!("{}.yml", id));
        crate::storage::safety::atomic_write_file(&path, &serialized)?;
        Ok(())
    }
}

/// Fill the unset fields of a new sprint: the names of the defaults applied,
/// and a warning for each length or grace period its parser refuses, which
/// stays unset (DEV-1970).
fn apply_sprint_defaults(sprint: &mut Sprint, defaults: &SprintDefaultsConfig) -> (Vec<String>, Vec<SprintCanonicalizationWarning>) {
    let mut applied = BTreeSet::new();
    let mut warnings = Vec::new();
    let plan = sprint.plan.get_or_insert_with(SprintPlan::default);

    if let Some(points) = defaults.capacity_points {
        let capacity = plan.capacity.get_or_insert_with(SprintCapacity::default);
        if capacity.points.is_none() {
            capacity.points = Some(points);
            applied.insert("capacity_points".to_string());
        }
    }

    if let Some(hours) = defaults.capacity_hours {
        let capacity = plan.capacity.get_or_insert_with(SprintCapacity::default);
        if capacity.hours.is_none() {
            capacity.hours = Some(hours);
            applied.insert("capacity_hours".to_string());
        }
    }

    for (key, slot, default, parse) in [
        ("length", &mut plan.length, &defaults.length, time::parse_sprint_length as fn(&str) -> Result<jiff::Span, String>),
        ("overdue_after", &mut plan.overdue_after, &defaults.overdue_after, time::parse_sprint_overdue_after),
    ] {
        let Some(value) = default.as_ref().filter(|value| slot.is_none() && !value.trim().is_empty()) else {
            continue;
        };
        match parse(value) {
            Ok(_) => {
                *slot = Some(value.clone());
                applied.insert(key.to_string());
            }
            Err(reason) => warnings.push(SprintCanonicalizationWarning::default_not_applied(key, &reason)),
        }
    }

    (applied.into_iter().collect(), warnings)
}

// -- Request and response mapping shared by the REST API, MCP and CLI --------

/// Build a new sprint from a create request. Text fields are trimmed and
/// dropped when blank; notes keep their formatting. The plan is omitted
/// when nothing was provided.
pub fn sprint_from_create_request(payload: &crate::api_types::SprintCreateRequest) -> Sprint {
    let mut plan = SprintPlan::default();

    if let Some(label) = clean_opt_string(payload.label.clone()) {
        plan.label = Some(label);
    }
    if let Some(goal) = clean_opt_string(payload.goal.clone()) {
        plan.goal = Some(goal);
    }
    if let Some(length) = clean_opt_string(payload.plan_length.clone()) {
        plan.length = Some(length);
    }
    if let Some(ends_at) = clean_opt_string(payload.ends_at.clone()) {
        plan.ends_at = Some(ends_at);
    }
    if let Some(starts_at) = clean_opt_string(payload.starts_at.clone()) {
        plan.starts_at = Some(starts_at);
    }
    if let Some(points) = payload.capacity_points {
        plan.capacity.get_or_insert_with(SprintCapacity::default).points = Some(points);
    }
    if let Some(hours) = payload.capacity_hours {
        plan.capacity.get_or_insert_with(SprintCapacity::default).hours = Some(hours);
    }
    if let Some(overdue_after) = clean_opt_string(payload.overdue_after.clone()) {
        plan.overdue_after = Some(overdue_after);
    }
    if let Some(notes) = payload.notes.clone().filter(|value| !value.trim().is_empty()) {
        plan.notes = Some(notes);
    }

    let mut sprint = Sprint::default();
    if plan_has_values(&plan) {
        sprint.plan = Some(plan);
    }
    sprint
}

/// List view of a stored sprint, with its lifecycle derived at `reference`.
pub fn sprint_record_to_list_item(record: &SprintRecord, reference: Timestamp) -> crate::api_types::SprintListItem {
    let lifecycle = crate::services::sprint_status::derive_status(&record.sprint, reference);
    let plan = record.sprint.plan.as_ref();
    let capacity = plan.and_then(|plan| plan.capacity.as_ref());
    crate::api_types::SprintListItem {
        id: record.id,
        folder: None,
        label: record.sprint.plan.as_ref().and_then(|plan| plan.label.clone()),
        display_name: crate::services::sprint_assignment::sprint_display_name(record),
        created: record.sprint.created.clone(),
        modified: record.sprint.modified.clone(),
        state: lifecycle.state.as_str().to_string(),
        planned_start: lifecycle.planned_start.map(|dt| dt.to_rfc3339()),
        planned_end: lifecycle.planned_end.map(|dt| dt.to_rfc3339()),
        actual_start: lifecycle.actual_start.map(|dt| dt.to_rfc3339()),
        actual_end: lifecycle.actual_end.map(|dt| dt.to_rfc3339()),
        computed_end: lifecycle.computed_end.map(|dt| dt.to_rfc3339()),
        dates: lifecycle.dates,
        goal: plan.and_then(|plan| plan.goal.clone()),
        plan_length: plan.and_then(|plan| plan.length.clone()),
        overdue_after: plan.and_then(|plan| plan.overdue_after.clone()),
        notes: plan.and_then(|plan| plan.notes.clone()),
        capacity_points: capacity.and_then(|capacity| capacity.points),
        capacity_hours: capacity.and_then(|capacity| capacity.hours),
        warnings: lifecycle.warnings.iter().map(|warning| warning.message()).collect(),
    }
}

fn plan_has_values(plan: &SprintPlan) -> bool {
    plan.label.is_some()
        || plan.goal.is_some()
        || plan.length.is_some()
        || plan.ends_at.is_some()
        || plan.starts_at.is_some()
        || plan.capacity.is_some()
        || plan.overdue_after.is_some()
        || plan.notes.is_some()
}

fn clean_opt_string(input: Option<String>) -> Option<String> {
    input.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
    })
}

#[cfg(test)]
mod request_mapping_tests {
    use super::*;
    use crate::api_types::SprintCreateRequest;

    #[test]
    fn create_request_trims_fields_keeps_notes_and_drops_blanks() {
        let sprint = sprint_from_create_request(&SprintCreateRequest {
            label: Some("  Sprint 7 ".into()),
            goal: Some("   ".into()),
            capacity_hours: Some(30),
            notes: Some("  - indented note\n".into()),
            ..SprintCreateRequest::default()
        });
        let plan = sprint.plan.expect("plan");
        assert_eq!(plan.label.as_deref(), Some("Sprint 7"));
        assert_eq!(plan.goal, None);
        assert_eq!(plan.notes.as_deref(), Some("  - indented note\n"));
        let capacity = plan.capacity.expect("capacity");
        assert_eq!((capacity.points, capacity.hours), (None, Some(30)));

        let blank = sprint_from_create_request(&SprintCreateRequest { notes: Some(" \n".into()), ..SprintCreateRequest::default() });
        assert!(blank.plan.is_none());
    }
}
