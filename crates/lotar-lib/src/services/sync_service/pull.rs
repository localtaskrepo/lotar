//! Pull: apply remote issues to local tasks.

use super::*;
use crate::services::task_edit::TaskEdit;
use crate::storage::task::single_line_title;

/// Save what [`build_task_update_from_issue`] found. The custom fields are set
/// on the task as it is stored by then, so an edit of another field made
/// during the pull stays (DEV-2336).
/// A pull saves the names and labels the remote gives, whatever they are (DEV-1653, DEV-1713).
/// The values are the remote's, not the caller's (DEV-2298).
fn save_pulled(storage: &mut Storage, id: &str, mut update: TaskUpdate) -> LoTaRResult<TaskDTO> {
    let fields = update.custom_fields.take().unwrap_or_default();
    let fields = fields.into_iter().map(|(name, value)| (name, Some(value).filter(|value| !custom_field_value_is_null(value)))).collect();
    let edit = Some(TaskEdit { fields, ..TaskEdit::default() });
    TaskService::update_with_context(storage, id, update, TaskUpdateContext { edit, any_person: true, any_tag: true, no_actor: true, ..Default::default() })
}

pub(super) fn perform_pull(target: SyncTarget<'_>, project: &str, project_name: Option<&str>, client: &SyncClient, sinks: SyncSinks<'_>) -> LoTaRResult<()> {
    let SyncTarget { resolver, remote, task_id, dry_run } = target;
    let SyncSinks { recorder, warnings, journal } = sinks;
    // Remote text mentions remote keys; never link them to local tasks that
    // happen to share the ID (DEV-286).
    let _no_mention_links = crate::services::task_service::MentionLinkingPaused::new();
    // Imported issues don't take type, priority, status or tags from the
    // local branch or folder (DEV-287).
    let _no_inference = crate::utils::task_intel::InferencePaused::new();
    if remote.provider == SyncProvider::Github && remote.repo.as_deref().unwrap_or("").trim().is_empty() {
        return Err(LoTaRError::ValidationError("GitHub remote must define repo".to_string()));
    }

    // Used to store pulled values the way task writes do.
    let config = crate::config::resolution::config_for_project(&resolver.path, Some(project)).ok();

    // Lists the site's fields at most once per pull. When that fails, the kind
    // is unknown and the pull takes Jira's text, but a rate limit stops it.
    let mut lookup = LookupCache::default();
    let mut is_datetime = |field: &str| jira_field_kind(client, field, &mut lookup) == Ok(JiraFieldKind::DateTime);

    if let Some(task_id) = task_id {
        let trimmed = task_id.trim();
        if trimmed.is_empty() {
            return Err(LoTaRError::ValidationError("Task id cannot be empty".to_string()));
        }

        let storage = Storage::new(&resolver.path.clone());
        let mut existing = TaskService::get(&storage, trimmed, Some(project))?;
        existing.id = canonical_sync_task_id(&resolver.path, project, trimmed)?;
        let trimmed = existing.id.as_str();
        let reference = match determine_reference_state(remote, &existing) {
            ReferenceState::Matching(value) => value,
            ReferenceState::ProviderOnly(_) => {
                return Err(LoTaRError::ValidationError("Task reference does not match this remote".to_string()));
            }
            ReferenceState::None => {
                let pending_reference = journal
                    .links
                    .iter()
                    .find(|link| dry_run && link.current_task(&resolver.path).as_deref() == Some(trimmed) && link.scope == pending_scope(remote, client))
                    .and_then(|link| link.reference.clone());
                pending_reference.ok_or_else(|| LoTaRError::ValidationError("Task is missing a remote reference".to_string()))?
            }
        };

        let issue = match remote.provider {
            SyncProvider::Jira => {
                let fields = jira_pull_field_names(remote);
                jira_fetch_issue(client, &reference, &fields)?
            }
            SyncProvider::Github => {
                let (repo, number) = parse_github_reference(&reference, remote.repo.as_deref())
                    .ok_or_else(|| LoTaRError::ValidationError(format!("Invalid GitHub reference '{}'", reference)))?;
                github_fetch_issue(client, &repo, number)?
            }
        };

        let update = build_task_update_from_issue(remote.provider, remote, &issue, Some(&existing), config.as_ref(), &mut is_datetime, warnings);
        if let Some(limit) = client.rate_limit() {
            return Err(limit);
        }
        if task_update_is_empty(&update) {
            recorder.record(
                SyncEntryStatus::Skipped,
                make_entry(
                    SyncEntryStatus::Skipped,
                    Some(existing.id.clone()),
                    Some(reference.clone()),
                    Some(existing.title.clone()),
                    Some("No changes to apply".to_string()),
                ),
            );
            return Ok(());
        }

        let update_fields = task_update_field_names(&update, Some(&existing));
        if dry_run {
            recorder.record(
                SyncEntryStatus::Updated,
                make_entry_with_fields(
                    SyncEntryStatus::Updated,
                    Some(existing.id.clone()),
                    Some(reference.clone()),
                    Some(existing.title.clone()),
                    update_fields.clone(),
                    Some("Dry run: would update".to_string()),
                ),
            );
            return Ok(());
        }

        let mut storage = Storage::new(&resolver.path.clone());
        if let Err(err) = save_pulled(&mut storage, &existing.id, update) {
            recorder.record(
                SyncEntryStatus::Failed,
                make_entry(
                    SyncEntryStatus::Failed,
                    Some(existing.id.clone()),
                    Some(reference.clone()),
                    Some(existing.title.clone()),
                    Some(format!("Failed to update local task: {}", err)),
                ),
            );
            return Err(LoTaRError::ValidationError(format!("Failed to update local task {}: {}", existing.id, err)));
        }

        recorder.record(
            SyncEntryStatus::Updated,
            make_entry_with_fields(
                SyncEntryStatus::Updated,
                Some(existing.id.clone()),
                Some(reference.clone()),
                Some(existing.title.clone()),
                update_fields,
                None,
            ),
        );
        return Ok(());
    }

    let issues = match remote.provider {
        SyncProvider::Jira => jira_search_issues(client, remote)?,
        SyncProvider::Github => github_list_issues(client, remote, warnings)?,
    };

    let storage = Storage::new(&resolver.path.clone());

    // Pull index includes tombstones (DEV-92) and archived tasks (DEV-1878):
    // a remote issue whose local task is deleted or archived must MATCH its
    // existing task instead of being re-imported as a duplicate. These
    // matches are then skipped below.
    let filter = TaskListFilter {
        project: Some(project.to_string()),
        deletion: crate::api_types::DeletionFilter::All,
        archived: crate::storage::layout::ArchiveFilter::All,
        ..Default::default()
    };
    // Move stubs (DEV-183) count too: an issue whose task moved to another
    // project matches the deleted stub here and is skipped, rather than being
    // imported again or synced into the other project.
    let mut tasks = TaskService::list_with_moved(&storage, &filter);
    {
        // The list just read every task; checking their IDs lists the
        // project's folders once, not once per task (DEV-2140).
        let _files = crate::storage::layout::TaskFilesMemo::open();
        let mut seen = HashSet::new();
        for (id, task) in &mut tasks {
            task.id = canonical_sync_task_id(&resolver.path, project, &task.id)?;
            // The list has an ID stored in two workspace roots twice.
            if !seen.insert(task.id.clone()) {
                return Err(match storage.resolve_task_location(&task.id) {
                    Err(ambiguous) => LoTaRError::ValidationError(ambiguous.to_string()),
                    Ok(_) => LoTaRError::InvalidTaskId(task.id.clone()),
                });
            }
            // A move that leads nowhere stops the pull before it writes (DEV-183).
            let moved_to = crate::storage::moves::follow(&resolver.path, &task.id).map_err(|err| LoTaRError::TaskNotFound(err.to_string()))?;
            // The stub has the references from before the move; the ticket may
            // have been linked since (DEV-2269).
            if let Some(current) = moved_to {
                let moved = crate::storage::TaskId::parse(&current).ok().and_then(|parsed| storage.get(&current, &parsed.project));
                let moved =
                    moved.ok_or_else(|| LoTaRError::ValidationError(format!("Task '{}' was moved to '{current}', whose file can't be read", task.id)))?;
                task.references.extend(moved.references);
            }
            id.clone_from(&task.id);
        }
    }
    let mut tasks_by_id: HashMap<String, TaskDTO> = HashMap::new();
    for (_id, task) in &tasks {
        tasks_by_id.insert(task.id.clone(), task.clone());
    }
    let mut reference_index = build_reference_index(remote, &tasks);
    if dry_run {
        for link in &journal.links {
            if link.concerns(&resolver.path, project)
                && link.scope == pending_scope(remote, client)
                && let (Some(id), Some(reference)) =
                    (if link.project == project { link.task_id.clone() } else { link.current_task(&resolver.path) }, &link.reference)
            {
                reference_index.entry(reference.clone()).or_insert(id);
            }
        }
    }

    let mut failures = Vec::new();

    let mut storage = Storage::new(&resolver.path.clone());

    for issue in issues {
        let issue_title = default_title_from_issue(remote.provider, &issue);
        let reference = match issue_reference_for_remote(remote, &issue) {
            Some(reference) => reference,
            None => {
                recorder.record(
                    SyncEntryStatus::Skipped,
                    make_entry(SyncEntryStatus::Skipped, None, None, issue_title.clone(), Some("Missing reference".to_string())),
                );
                continue;
            }
        };

        if let Some(task_id) = reference_index.get(&reference) {
            let existing = tasks_by_id.get(task_id).cloned();
            // Deleted and archived (read-only) matches are skipped, never
            // updated or re-imported (DEV-92, DEV-1878). The journal-based dry-run reference index above
            // keeps its explicit recovery semantics unchanged.
            let skipped = existing.as_ref().and_then(|task| match task {
                task if task.deleted_at.is_some() => Some("Local task is deleted; skipped"),
                task if task.archived => Some("Local task is archived; skipped"),
                _ => None,
            });
            if let Some(message) = skipped {
                recorder.record(
                    SyncEntryStatus::Skipped,
                    make_entry(
                        SyncEntryStatus::Skipped,
                        Some(task_id.clone()),
                        Some(reference.clone()),
                        existing.as_ref().map(|task| task.title.clone()),
                        Some(message.to_string()),
                    ),
                );
                continue;
            }
            let update = build_task_update_from_issue(remote.provider, remote, &issue, existing.as_ref(), config.as_ref(), &mut is_datetime, warnings);
            if let Some(limit) = client.rate_limit() {
                return Err(limit);
            }
            if task_update_is_empty(&update) {
                recorder.record(
                    SyncEntryStatus::Skipped,
                    make_entry(
                        SyncEntryStatus::Skipped,
                        Some(task_id.clone()),
                        Some(reference.clone()),
                        existing.as_ref().map(|task| task.title.clone()),
                        Some("No changes to apply".to_string()),
                    ),
                );
                continue;
            }
            let update_fields = task_update_field_names(&update, existing.as_ref());
            if dry_run {
                recorder.record(
                    SyncEntryStatus::Updated,
                    make_entry_with_fields(
                        SyncEntryStatus::Updated,
                        Some(task_id.clone()),
                        Some(reference.clone()),
                        existing.as_ref().map(|task| task.title.clone()),
                        update_fields.clone(),
                        Some("Dry run: would update".to_string()),
                    ),
                );
                continue;
            }
            if let Err(err) = save_pulled(&mut storage, task_id, update) {
                failures.push(format!("Failed to update local task {}: {}", task_id, err));
                recorder.record(
                    SyncEntryStatus::Failed,
                    make_entry(
                        SyncEntryStatus::Failed,
                        Some(task_id.clone()),
                        Some(reference.clone()),
                        existing.as_ref().map(|task| task.title.clone()),
                        Some(format!("Failed to update local task: {}", err)),
                    ),
                );
                continue;
            }
            recorder.record(
                SyncEntryStatus::Updated,
                make_entry_with_fields(
                    SyncEntryStatus::Updated,
                    Some(task_id.clone()),
                    Some(reference.clone()),
                    existing.as_ref().map(|task| task.title.clone()),
                    update_fields,
                    None,
                ),
            );
        } else {
            let create = build_task_create_from_issue(remote.provider, remote, &issue, project, config.as_ref(), warnings)?;
            if dry_run {
                recorder.record(
                    SyncEntryStatus::Created,
                    make_entry(SyncEntryStatus::Created, None, Some(reference.clone()), Some(create.title.clone()), Some("Dry run".to_string())),
                );
                continue;
            }
            crate::storage::safety::validate_project_prefix(project).map_err(LoTaRError::ValidationError)?;
            let project_path = resolver.path.join(project);
            if project_path.exists() && !project_path.canonicalize()?.starts_with(resolver.path.canonicalize()?) {
                return Err(LoTaRError::ValidationError("Sync project must be inside the locked tasks workspace".into()));
            }
            let pending = journal.begin(PendingLink {
                scope: pending_scope(remote, client),
                project: project.into(),
                task_id: None,
                reference: Some(reference.clone()),
            })?;
            let project_name = project_name.filter(|name| crate::utils::project::needs_project_name(name, project, &resolver.path)).map(str::to_string);
            let options = CreateOptions { any_person: true, any_tag: true, no_actor: true, project_name, ..CreateOptions::default() };
            let created_task = match TaskService::try_create_with(&mut storage, create, options) {
                Ok(task) => task,
                Err(CreateFailure { error, nothing_written }) => {
                    let message = format!("Failed to create local task: {error}");
                    let label = provider_display_name(remote.provider);
                    let warning = format!("Failed to create local task for {label} issue {reference}: {error}");
                    failures.push(if nothing_written { warning } else { format!("{warning}; {}", journal.indeterminate()) });
                    recorder.record(
                        SyncEntryStatus::Failed,
                        make_entry(SyncEntryStatus::Failed, None, Some(reference.clone()), issue_title.clone(), Some(message)),
                    );
                    if nothing_written {
                        journal.withdraw(pending)?;
                    }
                    continue;
                }
            };
            journal.links[pending].task_id = Some(created_task.id.clone());
            journal.save_result(pending)?;
            if let Err(err) = attach_sync_reference(&mut storage, &created_task.id, provider_label(&remote.provider), &reference) {
                failures.push(format!("Failed to attach reference for {}: {}", created_task.id, err));
                recorder.record(
                    SyncEntryStatus::Failed,
                    make_entry(
                        SyncEntryStatus::Failed,
                        Some(created_task.id.clone()),
                        Some(reference.clone()),
                        Some(created_task.title.clone()),
                        Some(format!("Failed to attach reference: {}", err)),
                    ),
                );
                continue;
            }
            journal.finish(pending, resolver)?;
            reference_index.insert(reference.clone(), created_task.id.clone());
            tasks_by_id.insert(created_task.id.clone(), created_task.clone());
            recorder.record(
                SyncEntryStatus::Created,
                make_entry(SyncEntryStatus::Created, Some(created_task.id.clone()), Some(reference.clone()), Some(created_task.title.clone()), None),
            );
        }
    }

    append_failure_warnings(&failures, warnings);
    Ok(())
}

pub(super) fn resolve_pull_project_prefix(project_prefix: Option<String>, remote: &SyncRemoteConfig, warnings: &mut Vec<String>) -> LoTaRResult<String> {
    if let Some(prefix) = project_prefix {
        return Ok(prefix);
    }

    match remote.provider {
        SyncProvider::Jira => {
            if let Some(project) = remote.project.as_ref() {
                let trimmed = project.trim();
                if !trimmed.is_empty() {
                    warnings.push(format!("Pulling without --project; using Jira project '{}' as local prefix", trimmed));
                    return Ok(trimmed.to_string());
                }
            }
        }
        SyncProvider::Github => {
            return Err(LoTaRError::ValidationError("Pull sync for GitHub requires --project or default_project".to_string()));
        }
    }

    Err(LoTaRError::ValidationError("Pull sync requires --project or default_project".to_string()))
}

/// What the issue changes on the task. `custom_fields` holds only the mapped
/// fields, null for one to remove; save it with [`save_pulled`].
pub(super) fn build_task_update_from_issue(
    provider: SyncProvider,
    remote: &SyncRemoteConfig,
    issue: &JsonValue,
    existing: Option<&TaskDTO>,
    config: Option<&crate::config::types::ResolvedConfig>,
    is_datetime: &mut dyn FnMut(&str) -> bool,
    warnings: &mut Vec<String>,
) -> TaskUpdate {
    let mut local = map_issue_to_local_fields(provider, remote, issue, existing, config, is_datetime, warnings);
    // A version field stores milestone `v0.15.0` as `0.15.0`; normalised
    // here, an unchanged remote value is no change. A value the field
    // rejects is left for the task update to report.
    if let (Some(fields), Some(config)) = (local.custom_fields.as_mut(), config) {
        for (name, value) in fields.iter_mut() {
            if let Ok(normalized) = crate::services::task_validation::normalize_custom_field_value(name, value, config) {
                *value = normalized;
            }
        }
    }
    if let (Some(fields), Some(existing)) = (local.custom_fields.as_mut(), existing) {
        for (name, value) in fields.iter_mut() {
            if let Some(held) = existing.custom_fields.get(name) {
                *value = merge_pulled_value(held, value);
            }
        }
    }
    let mut update = TaskUpdate {
        // On one line, as it is saved: unchanged, it is no change.
        title: local.title.map(single_line_title),
        status: local.status.map(|status| status.to_string()),
        priority: local.priority.map(|priority| priority.to_string()),
        task_type: local.task_type.map(|task_type| task_type.to_string()),
        reporter: local.reporter,
        assignee: local.assignee,
        due_date: None,
        effort: None,
        description: local.description,
        tags: local.tags,
        acceptance_criteria: None,
        relationships: None,
        custom_fields: local.custom_fields,
        sprints: None,
        releases: None,
    };

    if let Some(existing) = existing {
        // A cleared field is empty text; a task without the field has none.
        let same = |new: &Option<String>, old: &Option<String>| new.as_deref().unwrap_or_default() == old.as_deref().unwrap_or_default();
        if update.title.as_deref() == Some(existing.title.as_str()) {
            update.title = None;
        }
        if same(&update.description, &existing.description) {
            update.description = None;
        }
        if update.status.as_deref() == Some(existing.status.as_str()) {
            update.status = None;
        }
        if update.priority.as_deref() == Some(existing.priority.as_str()) {
            update.priority = None;
        }
        if update.task_type.as_deref() == Some(existing.task_type.as_str()) {
            update.task_type = None;
        }
        // With a new status, an empty assignee stays in the update: without it,
        // `auto.assign_on_status` would assign the task to whoever pulls.
        if same(&update.assignee, &existing.assignee) && (update.status.is_none() || existing.assignee.is_some()) {
            update.assignee = None;
        }
        if same(&update.reporter, &existing.reporter) {
            update.reporter = None;
        }
        if let Some(tags) = update.tags.as_ref()
            && field_values_match(&FieldValue::List(tags.clone()), &FieldValue::List(existing.tags.clone()))
        {
            update.tags = None;
        }
        let holds = |(name, value): (&String, &CustomFieldValue)| match existing.custom_fields.get(name) {
            Some(held) => held == value,
            None => custom_field_value_is_null(value),
        };
        if update.custom_fields.as_ref().is_some_and(|fields| fields.iter().all(holds)) {
            update.custom_fields = None;
        }
    }

    update
}

pub(super) fn build_task_create_from_issue(
    provider: SyncProvider,
    remote: &SyncRemoteConfig,
    issue: &JsonValue,
    project: &str,
    config: Option<&crate::config::types::ResolvedConfig>,
    warnings: &mut Vec<String>,
) -> LoTaRResult<TaskCreate> {
    let local = map_issue_to_local_fields(provider, remote, issue, None, config, &mut |_| false, warnings);
    let title = local.title.or_else(|| default_title_from_issue(provider, issue));
    let Some(title) = title.map(single_line_title) else {
        return Err(LoTaRError::ValidationError("Remote issue missing title".to_string()));
    };
    let create = TaskCreate {
        title,
        project: Some(project.to_string()),
        status: local.status.map(|status| status.to_string()),
        priority: local.priority.map(|priority| priority.to_string()),
        task_type: local.task_type.map(|task_type| task_type.to_string()),
        reporter: local.reporter,
        assignee: local.assignee,
        due_date: None,
        effort: None,
        description: local.description,
        tags: local.tags.unwrap_or_default(),
        acceptance_criteria: Vec::new(),
        relationships: None,
        custom_fields: local.custom_fields,
        sprints: Vec::new(),
        releases: Vec::new(),
    };
    Ok(create)
}
