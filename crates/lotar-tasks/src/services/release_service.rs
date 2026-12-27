//! Releases (DEV-393): release records under `@releases/` and the tickets
//! that belong to them.
//!
//! Releases follow sprints: numeric IDs from the file names, a create /
//! update / delete lifecycle, add / move / remove of tickets, and a backlog
//! of tickets in no release. Unlike sprint membership, a ticket's releases
//! live on the ticket (`releases: [<id>]`) and are not exclusive: a fix can
//! ship in 0.15.1 and in 0.16.0. `move` replaces a ticket's releases with
//! one; `add` keeps the others.

use crate::utils::time;
use jiff::Timestamp;
use jiff::civil::Date;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::api_types::{ReleaseListItem, TaskDTO, TaskUpdate};
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::task_service::{TaskService, TaskUpdateContext};
use crate::storage::filter::{DeletionFilter, TaskFilter};
use crate::storage::layout::ArchiveFilter;
use crate::storage::manager::Storage;
use crate::storage::release::Release;
use crate::types::{TaskChange, TaskChangeLogEntry};
use crate::utils::version::{Version, VersionReq};

const RELEASE_LOCK_NAME: &str = ".releases.lock";

#[derive(Debug, Clone, PartialEq)]
pub struct ReleaseRecord {
    pub id: u32,
    pub release: Release,
}

/// Set (`Some(Some(_))`), clear (`Some(None)`) or keep (`None`) each field.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReleasePatch {
    pub version: Option<String>,
    pub label: Option<Option<String>>,
    pub notes: Option<Option<String>>,
    pub planned_date: Option<Option<String>>,
    pub released_at: Option<Option<String>>,
}

impl ReleasePatch {
    /// From request fields where an empty string clears the field.
    pub fn from_text(version: Option<String>, label: Option<String>, notes: Option<String>, planned_date: Option<String>, released_at: Option<String>) -> Self {
        let clearable = |value: Option<String>| value.map(|text| Some(text).filter(|text| !text.trim().is_empty()));
        Self { version, label: clearable(label), notes: clearable(notes), planned_date: clearable(planned_date), released_at: clearable(released_at) }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseAssignmentAction {
    Add,
    Move,
    Remove,
}

impl ReleaseAssignmentAction {
    pub fn as_str(self) -> &'static str {
        match self {
            ReleaseAssignmentAction::Add => "add",
            ReleaseAssignmentAction::Move => "move",
            ReleaseAssignmentAction::Remove => "remove",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReleaseAssignmentOutcome {
    pub action: ReleaseAssignmentAction,
    pub record: ReleaseRecord,
    pub modified: Vec<String>,
    pub unchanged: Vec<String>,
}

/// Which releases a `release:` search term selects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReleaseFilter {
    pub ids: BTreeSet<u32>,
    /// Tickets in no release (`release:none`).
    pub none: bool,
}

impl ReleaseFilter {
    /// Resolve `release:` values: `none`, else in the order commands use an
    /// ID (`3`, `#3`), an exact version or a label, else a version range
    /// (`0.15`, `>=0.15 <0.16`), which selects every release whose version
    /// meets it. A partial version is a range, also when a release has
    /// exactly that version. A label several releases share is an error.
    pub fn resolve(values: &[String], records: &[ReleaseRecord]) -> Result<Self, String> {
        let mut filter = Self::default();
        for raw in values {
            let value = raw.trim();
            if value.is_empty() {
                continue;
            }
            if value.eq_ignore_ascii_case("none") {
                filter.none = true;
                continue;
            }
            if let Some(id) = parse_id(value) {
                filter.ids.insert(id);
                continue;
            }
            let exact = find_version(records, value);
            let named = match exact {
                Some(record) if record.release.parsed_version().is_some_and(|version| version.is_partial()) => None,
                Some(record) => Some(record),
                None => find_label(records, value).map_err(|message| format!("release:{value}: {message}"))?,
            };
            if let Some(record) = named {
                filter.ids.insert(record.id);
                continue;
            }
            let range = VersionReq::parse(value).map_err(|message| format!("release:{value}: {message}"))?;
            filter
                .ids
                .extend(records.iter().filter(|record| record.release.parsed_version().is_some_and(|version| range.matches(&version))).map(|record| record.id));
        }
        Ok(filter)
    }

    pub fn matches(&self, releases: &[u32]) -> bool {
        (self.none && releases.is_empty()) || releases.iter().any(|id| self.ids.contains(id))
    }
}

/// The release with exactly this version (`v0.15.0` is `0.15.0`).
fn find_version<'a>(records: &'a [ReleaseRecord], value: &str) -> Option<&'a ReleaseRecord> {
    let version = Version::parse(value).ok()?;
    records.iter().find(|record| record.release.version == version.as_str())
}

fn has_label(record: &ReleaseRecord, value: &str) -> bool {
    record.release.label.as_deref().is_some_and(|label| label.to_lowercase() == value.to_lowercase())
}

/// The release with this label, in any case. Files from before labels were
/// unique (DEV-1640) may share one: an error that lists them.
fn find_label<'a>(records: &'a [ReleaseRecord], value: &str) -> Result<Option<&'a ReleaseRecord>, String> {
    let named: Vec<&ReleaseRecord> = records.iter().filter(|record| has_label(record, value)).collect();
    if named.len() > 1 {
        let list: Vec<String> = named.iter().map(|record| format!("#{} ({})", record.id, record.release.version)).collect();
        return Err(format!("Several releases have the label '{value}': {}. Name one by ID or version", list.join(", ")));
    }
    Ok(named.first().copied())
}

fn parse_id(value: &str) -> Option<u32> {
    // A bare number is an ID only when it has no dot: `1` is release #1,
    // `1.0` is a version.
    let digits = value.strip_prefix('#').unwrap_or(value);
    if value.starts_with('#') || !digits.contains('.') {
        return digits.parse::<u32>().ok().filter(|id| *id > 0);
    }
    None
}

pub struct ReleaseService;

impl ReleaseService {
    /// Every release, in version order (unreadable versions last, by ID).
    pub fn list(tasks_root: &Path) -> LoTaRResult<Vec<ReleaseRecord>> {
        let dir = Release::dir(tasks_root);
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut records = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()).and_then(|stem| stem.parse::<u32>().ok()) else {
                continue;
            };
            if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("yml") {
                continue;
            }
            match Self::load(&path) {
                Ok(release) => records.push(ReleaseRecord { id, release }),
                Err(error) => crate::storage::safety::warn_corrupt_once(&path, &error.to_string()),
            }
        }
        sort_records(&mut records);
        Ok(records)
    }

    pub fn get(tasks_root: &Path, id: u32) -> LoTaRResult<ReleaseRecord> {
        let path = Release::path_for_id(tasks_root, id);
        if !path.exists() {
            return Err(LoTaRError::ReleaseNotFound(id));
        }
        Ok(ReleaseRecord { id, release: Self::load(&path)? })
    }

    /// Find a release by ID (`3`, `#3`), version (`v0.15.0` is `0.15.0`) or
    /// label, in that order.
    pub fn resolve(tasks_root: &Path, reference: &str) -> LoTaRResult<ReleaseRecord> {
        let records = Self::list(tasks_root)?;
        resolve_in(&records, reference).cloned()
    }

    /// Whether a release here has this ID, version or label, also when
    /// several share the label and [`Self::resolve`] refuses it.
    pub fn is_known(tasks_root: &Path, reference: &str) -> bool {
        let value = reference.trim();
        Self::list(tasks_root).is_ok_and(|records| resolve_in(&records, value).is_ok() || find_label(&records, value).is_err())
    }

    pub fn create(tasks_root: &Path, mut release: Release) -> LoTaRResult<ReleaseRecord> {
        release.version = normalize_version(&release.version)?;
        release.canonicalize();
        validate_dates(&release)?;
        let now = time::now_rfc3339();
        release.created = Some(now.clone());
        release.modified = Some(now);
        let dir = Release::dir(tasks_root);
        fs::create_dir_all(&dir)?;
        crate::storage::safety::with_storage_lock(&dir, RELEASE_LOCK_NAME, || {
            let records = Self::list(tasks_root)?;
            ensure_unique_version(&records, &release.version, None)?;
            ensure_free_label(&records, &release, None)?;
            // A ticket can still name a release that is gone, and `list` skips
            // a file it can't read: neither ID is free (DEV-1847).
            let used: BTreeSet<u32> = Self::members(tasks_root).into_iter().flat_map(|(_, releases)| releases).collect();
            let highest = records.iter().map(|record| record.id).max().unwrap_or(0);
            let id = (highest..=u32::MAX)
                .skip(1)
                .find(|id| !used.contains(id) && !Release::path_for_id(tasks_root, *id).exists())
                .ok_or_else(|| LoTaRError::ValidationError("No release ID is free".to_string()))?;
            crate::storage::safety::atomic_write_file(&Release::path_for_id(tasks_root, id), &release.to_yaml()?)?;
            Ok(ReleaseRecord { id, release })
        })
    }

    /// Apply a patch under the releases lock. Returns the record and whether
    /// anything changed; a no-op leaves the file untouched.
    pub fn update(tasks_root: &Path, id: u32, patch: &ReleasePatch) -> LoTaRResult<(ReleaseRecord, bool)> {
        Self::update_with(tasks_root, id, |_| patch.clone())
    }

    /// [`Self::update`] with a patch made from the stored release, under the lock.
    fn update_with(tasks_root: &Path, id: u32, patch: impl FnOnce(&Release) -> ReleasePatch) -> LoTaRResult<(ReleaseRecord, bool)> {
        let dir = Release::dir(tasks_root);
        if !Release::path_for_id(tasks_root, id).exists() {
            return Err(LoTaRError::ReleaseNotFound(id));
        }
        let mut shipped = false;
        let outcome = crate::storage::safety::with_storage_lock(&dir, RELEASE_LOCK_NAME, || -> LoTaRResult<(ReleaseRecord, bool)> {
            let current = Self::get(tasks_root, id)?.release;
            let patch = patch(&current);
            let mut next = current.clone();
            if let Some(version) = patch.version.as_deref() {
                next.version = normalize_version(version)?;
                ensure_unique_version(&Self::list(tasks_root)?, &next.version, Some(id))?;
            }
            for (target, value) in [
                (&mut next.label, &patch.label),
                (&mut next.notes, &patch.notes),
                (&mut next.planned_date, &patch.planned_date),
                (&mut next.released_at, &patch.released_at),
            ] {
                if let Some(value) = value {
                    target.clone_from(value);
                }
            }
            next.canonicalize();
            validate_dates(&next)?;
            // An unchanged label stays, also one an older lotar accepted.
            if next.label != current.label {
                ensure_free_label(&Self::list(tasks_root)?, &next, Some(id))?;
            }
            if next == current {
                return Ok((ReleaseRecord { id, release: current }, false));
            }
            let now = time::now_rfc3339();
            let changes = diff(&current, &next);
            next.history.push(TaskChangeLogEntry {
                extra: Default::default(),
                at: now.clone(),
                actor: crate::utils::identity::resolve_current_user(Some(tasks_root)),
                changes,
            });
            next.modified = Some(now);
            crate::storage::safety::atomic_write_file(&Release::path_for_id(tasks_root, id), &next.to_yaml()?)?;
            shipped = current.released_at.is_none() && next.released_at.is_some();
            Ok((ReleaseRecord { id, release: next }, true))
        })?;
        if shipped {
            Self::fire_released(tasks_root, &outcome.0);
        }
        Ok(outcome)
    }

    /// Fire `released` on each ticket of a release that just shipped
    /// (DEV-1038); deleted and archived tickets are skipped.
    fn fire_released(tasks_root: &Path, record: &ReleaseRecord) {
        let mut storage = Storage::new(tasks_root);
        let vars = [
            ("release.id", record.id.to_string()),
            ("release.version", record.release.version.clone()),
            ("release.label", record.release.label.clone().unwrap_or_default()),
            ("release.released_at", record.release.released_at.clone().unwrap_or_default()),
        ];
        for (_, task) in Self::tasks_in(&storage, record.id) {
            if !task.archived && task.deleted_at.is_none() {
                crate::hooks::fire_task_event(&mut storage, crate::hooks::TaskEvent::Released, &task, None, &vars);
            }
        }
    }

    /// Mark a release as released at `at`; without one, a release that is
    /// already out keeps its date and a planned one gets the present time.
    pub fn mark_released(tasks_root: &Path, id: u32, at: Option<String>) -> LoTaRResult<(ReleaseRecord, bool)> {
        let at = at.filter(|text| !text.trim().is_empty());
        Self::update_with(tasks_root, id, |current| {
            let at = at.or_else(|| current.released_at.clone()).unwrap_or_else(time::now_rfc3339);
            ReleasePatch { released_at: Some(Some(at)), ..ReleasePatch::default() }
        })
    }

    /// Mark a released release as planned again.
    pub fn reopen(tasks_root: &Path, id: u32) -> LoTaRResult<(ReleaseRecord, bool)> {
        Self::update(tasks_root, id, &ReleasePatch { released_at: Some(None), ..ReleasePatch::default() })
    }

    /// Delete a release and take it off its tickets, archived and deleted
    /// ones too. Returns the tickets that were in it. A ticket that can't be
    /// written keeps the release, so that a second call finishes the job.
    pub fn delete(storage: &mut Storage, id: u32) -> LoTaRResult<Vec<String>> {
        let path = Release::path_for_id(&storage.root_path, id);
        if !path.exists() {
            return Err(LoTaRError::ReleaseNotFound(id));
        }
        let mut members: Vec<String> =
            Self::members(&storage.root_path).into_iter().filter(|(_, releases)| releases.contains(&id)).map(|(task_id, _)| task_id).collect();
        members.dedup();
        for (index, task_id) in members.iter().enumerate() {
            Self::take_off(storage, task_id, id).map_err(|source| LoTaRError::PartlyChanged {
                changed: members[..index].to_vec(),
                failed: task_id.clone(),
                source: Box::new(source),
            })?;
        }
        let dir = Release::dir(&storage.root_path);
        crate::storage::safety::with_storage_lock(&dir, RELEASE_LOCK_NAME, || fs::remove_file(&path).map_err(LoTaRError::from))?;
        Ok(members)
    }

    /// Take a release off one ticket. An archived or deleted one is written
    /// directly: it needs no force, and no automation rule sees it.
    fn take_off(storage: &mut Storage, task_id: &str, id: u32) -> LoTaRResult<()> {
        let project = TaskService::updatable_location(storage, task_id)?.id.project;
        let task = TaskService::get_including_deleted(storage, task_id, None)?;
        let root = storage.root_path.clone();
        if !task.archived && task.deleted_at.is_none() {
            let releases = Self::with_release(&root, &task.releases, id, false);
            return TaskService::update_with_receipt(storage, task_id, releases_patch(releases), TaskUpdateContext::default()).map(|_| ());
        }
        TaskService::ensure_instance_config(storage)?;
        let _writable = crate::storage::operations::allow_archived_writes(true);
        storage.mutate_task(task_id, |task| {
            let releases = Self::with_release(&root, &task.releases, id, false);
            if releases == task.releases {
                return Ok(false);
            }
            let now = time::now_rfc3339();
            task.history.push(TaskChangeLogEntry {
                extra: Default::default(),
                at: now.clone(),
                actor: crate::utils::identity::resolve_current_user_for_project(Some(&root), Some(&project)),
                changes: vec![TaskChange { field: "releases".into(), old: history_value(&task.releases), new: history_value(&releases) }],
            });
            task.releases = releases;
            task.modified = now;
            Ok(true)
        })?;
        Ok(())
    }

    /// `releases` with `id` added or taken off, without the IDs of releases
    /// that are gone: an update refuses those (DEV-1847). Taking off a
    /// release that isn't in it changes nothing.
    pub fn with_release(tasks_root: &Path, releases: &[u32], id: u32, add: bool) -> Vec<u32> {
        if !add && !releases.contains(&id) {
            return releases.to_vec();
        }
        let kept = releases.iter().copied().filter(|other| *other != id && Release::path_for_id(tasks_root, *other).exists());
        kept.chain(add.then_some(id)).collect::<BTreeSet<u32>>().into_iter().collect()
    }

    /// Every ticket of this tasks folder with its releases, archived and
    /// deleted ones too, in ID order; not those of other workspace roots,
    /// which number their own releases.
    fn members(tasks_root: &Path) -> Vec<(String, Vec<u32>)> {
        let filter = TaskFilter { deletion: DeletionFilter::All, archived: ArchiveFilter::All, ..TaskFilter::default() };
        let canonical = |root: &Path| root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let own = canonical(tasks_root);
        crate::storage::search::StorageSearch::search_shared_located(tasks_root, &filter)
            .into_iter()
            .filter(|entry| !entry.task.releases.is_empty() && entry.task.moved_to.is_none() && canonical(&entry.root) == own)
            .map(|entry| (entry.id, entry.task.releases.clone()))
            .collect()
    }

    /// Add tickets to a release, move them into it (leaving their other
    /// releases), or remove them from it. A ticket that can't be changed
    /// stops the call before it changes any; a write that fails later is a
    /// [`LoTaRError::PartlyChanged`] when tickets were changed before it.
    pub fn assign(storage: &mut Storage, reference: &str, tasks: &[String], action: ReleaseAssignmentAction) -> LoTaRResult<ReleaseAssignmentOutcome> {
        // Callers show a ValidationError's bare text here: a refused lookup or
        // update keeps its "Validation error: ".
        let in_full = |error| match error {
            LoTaRError::ValidationError(_) => LoTaRError::Message(error.to_string()),
            error => error,
        };
        crate::services::sprint_assignment::ensure_tasks_chosen(tasks, false).map_err(LoTaRError::ValidationError)?;
        let record = Self::resolve(&storage.root_path, reference).map_err(in_full)?;
        // The ticket's releases after the action; `None` when it stays as it is.
        let wanted = |storage: &Storage, task_id: &str| -> LoTaRResult<Option<Vec<u32>>> {
            let task = TaskService::get_without_progress(storage, task_id, None)?;
            let releases = match action {
                ReleaseAssignmentAction::Move => vec![record.id],
                _ => Self::with_release(&storage.root_path, &task.releases, record.id, action == ReleaseAssignmentAction::Add),
            };
            Ok((releases != task.releases).then_some(releases))
        };

        // Every ticket is checked before the first write, so that a refused
        // one changes none (DEV-1721).
        let mut task_ids: Vec<String> = Vec::new();
        let mut seen = BTreeSet::new();
        for raw in tasks {
            let task_id =
                crate::services::sprint_assignment::resolve_task_identifier(storage, raw).map_err(|error| LoTaRError::ValidationError(error.to_string()))?;
            if !seen.insert(task_id.clone()) {
                continue;
            }
            if let Some(releases) = wanted(storage, &task_id).map_err(in_full)? {
                Self::ensure_exist(&storage.root_path, &releases)?;
                TaskService::ensure_updatable(storage, &task_id).map_err(in_full)?;
            }
            task_ids.push(task_id);
        }

        let mut modified: Vec<String> = Vec::new();
        let mut unchanged = Vec::new();
        for task_id in task_ids {
            // Read again: automation on an earlier ticket can change this one.
            let changed = wanted(storage, &task_id).and_then(|releases| match releases {
                Some(releases) => TaskService::update_with_receipt(storage, &task_id, releases_patch(releases), TaskUpdateContext::default()).map(|_| true),
                None => Ok(false),
            });
            match changed {
                Ok(true) => modified.push(task_id),
                Ok(false) => unchanged.push(task_id),
                Err(error) if modified.is_empty() => return Err(in_full(error)),
                Err(source) => return Err(LoTaRError::PartlyChanged { changed: modified, failed: task_id, source: Box::new(source) }),
            }
        }
        Ok(ReleaseAssignmentOutcome { action, record, modified, unchanged })
    }

    /// The tickets in a release, archived ones too.
    pub fn tasks_in(storage: &Storage, id: u32) -> Vec<(String, TaskDTO)> {
        let mut tasks = Self::tasks_in_releases(storage);
        tasks.retain(|(_, task)| task.releases.contains(&id));
        tasks
    }

    /// The tickets in any release: shipped work stays in its release when it
    /// is archived (DEV-1902), deleted tickets don't count.
    fn tasks_in_releases(storage: &Storage) -> Vec<(String, TaskDTO)> {
        let filter = crate::api_types::TaskListFilter { archived: ArchiveFilter::All, ..Default::default() };
        let mut tasks = TaskService::list(storage, &filter);
        tasks.retain(|(_, task)| !task.releases.is_empty());
        tasks
    }

    /// Open tickets in no release that a task query selects.
    pub fn backlog(
        storage: &Storage,
        input: crate::services::task_list::TaskQueryInput,
        config: &crate::config::types::ResolvedConfig,
    ) -> Result<Vec<(String, TaskDTO)>, crate::services::task_list::TaskQueryError> {
        let query = Self::backlog_input(input).resolve(config, &storage.root_path)?;
        Ok(Self::run_backlog(storage, &query))
    }

    /// [`Self::backlog`] for a query resolved from [`Self::backlog_input`].
    pub fn run_backlog(storage: &Storage, query: &crate::services::task_list::TaskQuery) -> Vec<(String, TaskDTO)> {
        let mut tasks = crate::services::task_list::run(storage, query, Timestamp::now());
        tasks.retain(|(_, task)| !task.task_state.as_ref().is_some_and(|state| state.is_done));
        tasks
    }

    /// `input` narrowed to tickets in no release.
    pub fn backlog_input(mut input: crate::services::task_list::TaskQueryInput) -> crate::services::task_list::TaskQueryInput {
        input.releases.push("none".to_string());
        input
    }

    /// The tickets named plus those a search selects, for add / move /
    /// remove over REST and MCP.
    pub fn selected_tasks(
        storage: &Storage,
        config: &crate::config::types::ResolvedConfig,
        tasks: &[String],
        query: Option<&str>,
    ) -> Result<Vec<String>, crate::services::task_list::TaskQueryError> {
        let mut selected = tasks.to_vec();
        if let Some(search) = query.filter(|search| !search.trim().is_empty()) {
            selected.extend(crate::services::task_list::select_ids(storage, config, &storage.root_path, search)?);
        }
        selected.sort();
        selected.dedup();
        Ok(selected)
    }

    /// A release's list item and its tickets, their links under current IDs.
    pub fn detail(storage: &Storage, record: &ReleaseRecord) -> (ReleaseListItem, Vec<TaskDTO>) {
        let mut tasks = Self::tasks_in(storage, record.id);
        Self::show_current_links(&storage.root_path, tasks.iter_mut().map(|(_, task)| task));
        let item = Self::list_item(record, &tasks);
        (item, tasks.into_iter().map(|(_, task)| task).collect())
    }

    /// Show the links of a page of tickets from `root` under the current IDs
    /// of moved tickets (DEV-2014). After pagination: it reads linked tickets.
    pub fn show_current_links<'a>(root: &Path, page: impl IntoIterator<Item = &'a mut TaskDTO>) {
        crate::storage::moves::current_relationships_in_list(root, [], page.into_iter().map(|task| &mut task.relationships));
    }

    /// Check that every ID names a release, for task create and update.
    pub fn ensure_exist(tasks_root: &Path, ids: &[u32]) -> LoTaRResult<()> {
        for id in ids {
            if !Release::path_for_id(tasks_root, *id).exists() {
                return Err(LoTaRError::ReleaseNotFound(*id));
            }
        }
        Ok(())
    }

    /// The list item for a release, with counts over its tickets.
    pub fn list_item(record: &ReleaseRecord, tasks: &[(String, TaskDTO)]) -> ReleaseListItem {
        let members: Vec<&TaskDTO> = tasks.iter().map(|(_, task)| task).filter(|task| task.releases.contains(&record.id)).collect();
        let done = members.iter().filter(|task| task.task_state.as_ref().is_some_and(|state| state.is_done)).count();
        let release = &record.release;
        let today = time::local_today();
        let overdue =
            !release.is_released() && release.planned_date.as_deref().and_then(|date| Date::strptime("%Y-%m-%d", date).ok()).is_some_and(|date| date < today);
        ReleaseListItem {
            id: record.id,
            folder: None,
            version: release.version.clone(),
            label: release.label.clone(),
            display_name: release.display_name(),
            notes: release.notes.clone(),
            planned_date: release.planned_date.clone(),
            released_at: release.released_at.clone(),
            state: if release.is_released() { "released" } else { "planned" }.to_string(),
            overdue,
            task_count: members.len(),
            done_count: done,
            open_count: members.len() - done,
            created: release.created.clone(),
            modified: release.modified.clone(),
        }
    }

    /// List items for every release, counted over every ticket once.
    pub fn list_items(storage: &Storage) -> LoTaRResult<Vec<ReleaseListItem>> {
        let records = Self::list(&storage.root_path)?;
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let tasks = Self::tasks_in_releases(storage);
        Ok(records.iter().map(|record| Self::list_item(record, &tasks)).collect())
    }

    fn load(path: &Path) -> LoTaRResult<Release> {
        let mut release: Release = crate::utils::yaml::from_str(&fs::read_to_string(path)?)?;
        release.canonicalize();
        Ok(release)
    }
}

pub fn resolve_in<'a>(records: &'a [ReleaseRecord], reference: &str) -> LoTaRResult<&'a ReleaseRecord> {
    let value = reference.trim();
    if value.is_empty() {
        return Err(LoTaRError::ValidationError("Name a release: its ID, version or label".to_string()));
    }
    if let Some(id) = parse_id(value) {
        return records.iter().find(|record| record.id == id).ok_or(LoTaRError::ReleaseNotFound(id));
    }
    if let Some(record) = find_version(records, value) {
        return Ok(record);
    }
    find_label(records, value)
        .map_err(LoTaRError::ValidationError)?
        .ok_or_else(|| LoTaRError::ValidationError(format!("No release '{value}': name one by ID, version or label (`lotar release list`)")))
}

/// A ticket's releases as its history shows them.
pub(crate) fn history_value(ids: &[u32]) -> Option<String> {
    (!ids.is_empty()).then(|| ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(", "))
}

fn releases_patch(releases: Vec<u32>) -> TaskUpdate {
    TaskUpdate { releases: Some(releases), ..TaskUpdate::default() }
}

fn sort_records(records: &mut [ReleaseRecord]) {
    records.sort_by(|a, b| match (a.release.parsed_version(), b.release.parsed_version()) {
        (Some(va), Some(vb)) => va.sort_cmp(&vb).then(a.id.cmp(&b.id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.id.cmp(&b.id),
    });
}

fn normalize_version(raw: &str) -> LoTaRResult<String> {
    Version::parse(raw).map(|version| version.as_str().to_string()).map_err(LoTaRError::ValidationError)
}

fn ensure_unique_version(records: &[ReleaseRecord], version: &str, except: Option<u32>) -> LoTaRResult<()> {
    match records.iter().find(|record| Some(record.id) != except && record.release.version == version) {
        Some(existing) => Err(LoTaRError::ValidationError(format!("Release #{} already has version {version}", existing.id))),
        None => Ok(()),
    }
}

/// Refuse a label that wouldn't name this release alone: another release has
/// it, or it reads as an ID, a version or `none`.
fn ensure_free_label(records: &[ReleaseRecord], release: &Release, except: Option<u32>) -> LoTaRResult<()> {
    let Some(label) = release.label.as_deref() else {
        return Ok(());
    };
    let clash = if label.eq_ignore_ascii_case("none") {
        "`release:none` finds tickets in no release".to_string()
    } else if parse_id(label).is_some() {
        "it reads as an ID".to_string()
    } else if Version::parse(label).is_ok() {
        match find_version(records, label) {
            Some(record) => format!("it reads as a version, the one of release #{}", record.id),
            None => "it reads as a version".to_string(),
        }
    } else if let Some(record) = records.iter().find(|record| Some(record.id) != except && has_label(record, label)) {
        format!("release #{} ({}) has it", record.id, record.release.version)
    } else {
        return Ok(());
    };
    Err(LoTaRError::ValidationError(format!("A release can't have the label '{label}': {clash}")))
}

fn validate_dates(release: &Release) -> LoTaRResult<()> {
    if let Some(date) = release.planned_date.as_deref()
        && Date::strptime("%Y-%m-%d", date).is_err()
    {
        return Err(LoTaRError::ValidationError(format!("planned_date '{date}' is not a date: use YYYY-MM-DD")));
    }
    if let Some(at) = release.released_at.as_deref()
        && time::parse_rfc3339(at).is_err()
        && Date::strptime("%Y-%m-%d", at).is_err()
    {
        return Err(LoTaRError::ValidationError(format!("released_at '{at}' is not a date or RFC 3339 timestamp")));
    }
    Ok(())
}

fn diff(before: &Release, after: &Release) -> Vec<TaskChange> {
    let mut changes = Vec::new();
    let mut push = |field: &str, old: Option<&String>, new: Option<&String>| {
        if old != new {
            changes.push(TaskChange { field: field.to_string(), old: old.cloned(), new: new.cloned() });
        }
    };
    push("version", Some(&before.version), Some(&after.version));
    push("label", before.label.as_ref(), after.label.as_ref());
    push("notes", before.notes.as_ref(), after.notes.as_ref());
    push("planned_date", before.planned_date.as_ref(), after.planned_date.as_ref());
    push("released_at", before.released_at.as_ref(), after.released_at.as_ref());
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: u32, version: &str, label: Option<&str>) -> ReleaseRecord {
        ReleaseRecord { id, release: Release { version: version.into(), label: label.map(str::to_string), ..Release::default() } }
    }

    #[test]
    fn filter_resolves_ids_versions_ranges_labels_and_none() {
        let records = vec![record(1, "0.14.2", None), record(2, "0.15.0", Some("Spring")), record(3, "0.15.1", None)];
        let resolve = |values: &[&str]| ReleaseFilter::resolve(&values.iter().map(|v| v.to_string()).collect::<Vec<_>>(), &records).unwrap();
        assert_eq!(resolve(&["#1"]).ids, BTreeSet::from([1]));
        assert_eq!(resolve(&["3"]).ids, BTreeSet::from([3]));
        assert_eq!(resolve(&["0.15"]).ids, BTreeSet::from([2, 3]));
        assert_eq!(resolve(&["v0.15.1"]).ids, BTreeSet::from([3]));
        assert_eq!(resolve(&[">=0.14.2 <0.15.1"]).ids, BTreeSet::from([1, 2]));
        assert_eq!(resolve(&["spring"]).ids, BTreeSet::from([2]));
        let none = resolve(&["none"]);
        assert!(none.none && none.matches(&[]) && !none.matches(&[1]));
        assert!(ReleaseFilter::resolve(&["not a version".to_string()], &records).is_err());
    }

    #[test]
    fn resolve_in_finds_by_id_version_and_label() {
        let records = vec![record(1, "0.14.2", None), record(2, "0.15.0", Some("Spring"))];
        assert_eq!(resolve_in(&records, "#2").unwrap().id, 2);
        assert_eq!(resolve_in(&records, "v0.14.2").unwrap().id, 1);
        assert_eq!(resolve_in(&records, "SPRING").unwrap().id, 2);
        assert!(matches!(resolve_in(&records, "9"), Err(LoTaRError::ReleaseNotFound(9))));
        assert!(resolve_in(&records, "0.16").is_err());
    }

    #[test]
    fn records_sort_in_version_order() {
        let mut records = vec![record(1, "0.10.0", None), record(2, "0.9.1", None), record(3, "garbage", None), record(4, "0.9.0", None)];
        sort_records(&mut records);
        assert_eq!(records.iter().map(|r| r.id).collect::<Vec<_>>(), vec![4, 2, 1, 3]);
    }
}
