//! Push: create or update remote issues from local tasks.

use super::*;

/// `push_tags` limits a push to tasks with one of those tags (DEV-182); none set selects every task.
fn carries_push_tag(remote: &SyncRemoteConfig, task: &TaskDTO) -> bool {
    remote.push_tags.is_empty() || task.tags.iter().any(|tag| remote.push_tags.iter().any(|wanted| eq_letters(wanted.trim(), tag.trim())))
}

/// The entry of a task whose issue got `fields`, but whose status or state
/// change the remote refused (DEV-1912).
fn state_failure_entry(task: &TaskDTO, reference: String, fields: Vec<String>, message: String) -> SyncReportEntry {
    make_entry_with_fields(SyncEntryStatus::Failed, Some(task.id.clone()), Some(reference), Some(task.title.clone()), fields, Some(message))
}

/// Records a task the remote's answer stopped before anything was saved.
/// `action` is what the push was doing with its issue.
fn fail_task(
    remote: &SyncRemoteConfig,
    task: &TaskDTO,
    reference: Option<&str>,
    action: &str,
    err: &LoTaRError,
    failures: &mut Vec<String>,
    recorder: &mut SyncReportRecorder,
) {
    let label = provider_display_name(remote.provider);
    let issue = reference.map_or_else(|| format!("issue for {}", task.id), |reference| format!("issue {reference}"));
    failures.push(format!("Failed to {action} {label} {issue}: {err}"));
    let message = format!("Failed to {action} {label} issue: {err}");
    recorder.record(
        SyncEntryStatus::Failed,
        make_entry(SyncEntryStatus::Failed, Some(task.id.clone()), reference.map(str::to_string), Some(task.title.clone()), Some(message)),
    );
}

/// Records a task that was deleted, archived or moved since the push began.
fn skip_gone(task: &TaskDTO, gone: &Gone, recorder: &mut SyncReportRecorder) {
    let reason = match gone {
        Gone::Deleted => "Local task is deleted; skipped".to_string(),
        Gone::Archived => "Local task is archived; skipped".to_string(),
        Gone::Moved(id) => format!("Local task was moved to {id}; skipped"),
    };
    let entry = make_entry(SyncEntryStatus::Skipped, Some(task.id.clone()), None, Some(task.title.clone()), Some(reason));
    recorder.record(SyncEntryStatus::Skipped, entry);
}

/// The payload for one task. A rate limit (or a redirect to another server, see
/// [`SyncClient::rate_limit`]) during its lookups is an error: the
/// payload would lack what they were for, and the push stops there. The error
/// then stands for the warnings those lookups gave.
fn build_payload(
    remote: &SyncRemoteConfig,
    task: &TaskDTO,
    op: SyncOperation,
    client: Option<&SyncClient>,
    lookup: &mut LookupCache,
    warnings: &mut Vec<String>,
) -> LoTaRResult<PushPayload> {
    let warned = warnings.len();
    if remote.provider == SyncProvider::Jira {
        ensure_jira_issue_types(lookup, client, remote, warnings);
    }
    let payload = PushPayload::build(remote, task, op, client, lookup, warnings);
    if let Some(limit) = client.and_then(SyncClient::rate_limit) {
        warnings.truncate(warned);
        return Err(limit);
    }
    Ok(payload)
}

pub(super) fn perform_push(target: SyncTarget<'_>, project: Option<&str>, client: Option<&SyncClient>, sinks: SyncSinks<'_>) -> LoTaRResult<()> {
    let SyncTarget { resolver, remote, task_id, dry_run } = target;
    let SyncSinks { recorder, warnings, journal } = sinks;
    if remote.provider == SyncProvider::Github && remote.repo.as_deref().unwrap_or("").trim().is_empty() {
        return Err(LoTaRError::ValidationError("GitHub remote must define repo".to_string()));
    }

    // Finding each task's file lists the project's folders once, not once per task (DEV-2145).
    let _files = crate::storage::layout::TaskFilesMemo::open();
    let storage = Storage::new(&resolver.path.clone());
    let tasks = if let Some(task_id) = task_id {
        let trimmed = task_id.trim();
        if trimmed.is_empty() {
            return Err(LoTaRError::ValidationError("Task id cannot be empty".to_string()));
        }
        let task = TaskService::get(&storage, trimmed, project)?;
        vec![(trimmed.to_string(), task)]
    } else {
        let filter = TaskListFilter { project: project.map(|p| p.to_string()), ..Default::default() };
        TaskService::list(&storage, &filter)
    };

    let mut failures = Vec::new();
    let mut lookup = LookupCache::default();
    let mut selected = HashSet::new();
    let label = provider_display_name(remote.provider);

    for UnlinkedIssue { task_id, reference, err } in &journal.unlinked {
        let hint = match gone_meanwhile(&resolver.path, task_id) {
            Some(Gone::Deleted) => "the task is deleted; restore it and push again".to_string(),
            Some(Gone::Archived) => "the task is archived; unarchive it and push again".to_string(),
            Some(Gone::Moved(_)) | None => format!("{err}; fix this and push again"),
        };
        failures.push(format!("{label} issue {reference} is not linked to {task_id} yet: {hint}"));
        let message = format!("{label} issue created, but not linked yet: {hint}");
        recorder.record(SyncEntryStatus::Failed, make_entry(SyncEntryStatus::Failed, Some(task_id.clone()), Some(reference.clone()), None, Some(message)));
        // Without its reference the task looks like one that has no issue.
        selected.insert(task_id.clone());
    }

    for (_id, task) in tasks {
        // Sending more while limited can get an integration banned.
        if client.is_some_and(|client| client.rate_limit().is_some()) {
            break;
        }
        // A project push doesn't look at an untagged task's file again; it may be gone by now.
        if task_id.is_none() && !carries_push_tag(remote, &task) {
            continue;
        }
        if task_id.is_none()
            && let Some(gone) = gone_meanwhile(&resolver.path, &task.id)
        {
            skip_gone(&task, &gone, recorder);
            continue;
        }
        let prefix_of =
            |id: &str| crate::storage::operations::StorageOperations::get_project_for_task(id).ok_or_else(|| LoTaRError::InvalidTaskId(id.to_string()));
        let mut read_again = |id: &str| {
            let id = canonical_sync_task_id(&resolver.path, &prefix_of(id)?, id)?;
            if !selected.insert(id.clone()) {
                return Ok(None);
            }
            let task = TaskService::get_without_progress(&storage, &id, None)?;
            Ok(Some((prefix_of(&task.id)?, task)))
        };
        // Send it as it is by now.
        let (prefix, task) = match read_again(&task.id) {
            Ok(Some(read)) => read,
            Ok(None) => continue,
            Err(err) if task_id.is_some() => return Err(err),
            Err(err) => {
                fail_task(remote, &task, None, "push", &err, &mut failures, recorder);
                continue;
            }
        };
        if !carries_push_tag(remote, &task) {
            // A project push leaves untagged tasks out silently; a named task says why.
            if task_id.is_some() {
                let message = format!("Not tagged for push (push_tags: {})", remote.push_tags.join(", "));
                recorder.record(
                    SyncEntryStatus::Skipped,
                    make_entry(SyncEntryStatus::Skipped, Some(task.id.clone()), None, Some(task.title.clone()), Some(message)),
                );
            }
            continue;
        }
        let skipped = |recorder: &mut SyncReportRecorder, reference: &str, message: &str| {
            recorder.record(
                SyncEntryStatus::Skipped,
                make_entry(SyncEntryStatus::Skipped, Some(task.id.clone()), Some(reference.to_string()), Some(task.title.clone()), Some(message.to_string())),
            );
        };
        let state = match determine_reference_state(remote, &task) {
            // The push links the task to an issue an interrupted run created before it selects tasks; a dry run doesn't.
            ReferenceState::None if dry_run && client.is_some() => journal
                .links
                .iter()
                .find(|link| link.current_task(&resolver.path).as_deref() == Some(task.id.as_str()))
                .and_then(|link| link.reference.clone())
                .map_or(ReferenceState::None, ReferenceState::Matching),
            state => state,
        };
        match state {
            ReferenceState::Matching(reference) => {
                let mut payload = match build_payload(remote, &task, SyncOperation::Update, client, &mut lookup, warnings) {
                    Ok(payload) => payload,
                    Err(limit) => {
                        fail_task(remote, &task, Some(&reference), "update", &limit, &mut failures, recorder);
                        continue;
                    }
                };
                let mut changed_fields = payload.field_names();
                if payload.is_empty() {
                    skipped(recorder, &reference, "No changes to push");
                    continue;
                }
                let would_update = |recorder: &mut SyncReportRecorder, reference: String, fields: Vec<String>| {
                    let message = Some("Dry run: would update".to_string());
                    recorder.record(
                        SyncEntryStatus::Updated,
                        make_entry_with_fields(SyncEntryStatus::Updated, Some(task.id.clone()), Some(reference), Some(task.title.clone()), fields, message),
                    );
                };
                if dry_run && client.is_none() {
                    would_update(recorder, reference, changed_fields);
                    continue;
                }
                let client = require_sync_client(client)?;
                let target = match PushTarget::for_reference(remote, &reference) {
                    Ok(target) => target,
                    Err(err) if task_id.is_some() => return Err(err),
                    Err(err) => {
                        fail_task(remote, &task, Some(&reference), "update", &err, &mut failures, recorder);
                        continue;
                    }
                };
                let config = crate::config::resolution::config_for_project(&resolver.path, Some(&prefix)).ok();
                let replaceable = replaceable_labels(remote, &task, config.as_ref());
                match payload.diff_against_remote(client, &target, &changed_fields, replaceable.as_ref()) {
                    Ok(fields) => changed_fields = fields,
                    Err(err) if client.rate_limit().is_some() => {
                        fail_task(remote, &task, Some(&reference), "read", &err, &mut failures, recorder);
                        continue;
                    }
                    Err(err) => {
                        warnings.push(format!("{} issue {} fetch failed; skipping diff: {}", label, reference, err));
                        // Sent unseen, these labels would remove the issue's others.
                        if replaceable.is_some() && payload.drop_labels() {
                            warnings.push(format!("{} issue {}: labels not pushed, to keep the ones it has", label, reference));
                            changed_fields = payload.field_names();
                        }
                        if let PushPayload::Github(github) = &mut payload
                            && github.drop_assignees()
                        {
                            warnings.push(format!("{} issue {}: assignees not pushed, to keep the ones it has", label, reference));
                            changed_fields = payload.field_names();
                        }
                    }
                }
                if payload.is_empty() {
                    skipped(recorder, &reference, "No changes to push");
                    continue;
                }
                if dry_run {
                    would_update(recorder, reference, changed_fields);
                    continue;
                }
                if let Err(err) = payload.send_update(client, &target) {
                    fail_task(remote, &task, Some(&reference), "update", &err, &mut failures, recorder);
                    continue;
                }
                if let Err((field, err)) = payload.apply_remote_state(client, &target, false) {
                    changed_fields.retain(|name| name != field);
                    let done = if changed_fields.is_empty() { "not changed" } else { "updated" };
                    let message = format!("{reference} {done}, {field} not set: {err}");
                    failures.push(message.clone());
                    recorder.record(SyncEntryStatus::Failed, state_failure_entry(&task, reference, changed_fields, message));
                    continue;
                }
                recorder.record(
                    SyncEntryStatus::Updated,
                    make_entry_with_fields(SyncEntryStatus::Updated, Some(task.id.clone()), Some(reference), Some(task.title.clone()), changed_fields, None),
                );
            }
            ReferenceState::ProviderOnly(reference) => {
                skipped(recorder, &reference, "Reference does not match remote");
            }
            ReferenceState::None => {
                if dry_run {
                    let payload = match build_payload(remote, &task, SyncOperation::Create, client, &mut lookup, warnings) {
                        Ok(payload) => payload,
                        Err(limit) => {
                            fail_task(remote, &task, None, "create", &limit, &mut failures, recorder);
                            continue;
                        }
                    };
                    let message = format_field_list(&payload.field_names()).map(|fields| format!("Dry run: would create {}", fields));
                    recorder.record(
                        SyncEntryStatus::Created,
                        make_entry(
                            SyncEntryStatus::Created,
                            Some(task.id.clone()),
                            None,
                            Some(task.title.clone()),
                            message.or_else(|| Some("Dry run".to_string())),
                        ),
                    );
                    continue;
                }
                let client = require_sync_client(client)?;
                let mut storage = Storage::new(&resolver.path.clone());
                let payload = match build_payload(remote, &task, SyncOperation::Create, Some(client), &mut lookup, warnings) {
                    Ok(payload) => payload,
                    Err(limit) => {
                        fail_task(remote, &task, None, "create", &limit, &mut failures, recorder);
                        continue;
                    }
                };
                let destination = create_destination(remote)?;
                // The lookups above take time: check last that the issue can be linked,
                // as its create can't be repeated.
                if task_id.is_none()
                    && let Some(gone) = gone_meanwhile(&resolver.path, &task.id)
                {
                    skip_gone(&task, &gone, recorder);
                    continue;
                }
                let linkable = TaskService::get_without_progress(&storage, &task.id, Some(&prefix)).and_then(|_| ensure_linkable(resolver, &task.id));
                match linkable {
                    Ok(()) => {}
                    Err(err) if task_id.is_some() => return Err(err),
                    Err(err) => {
                        fail_task(remote, &task, None, "create", &err, &mut failures, recorder);
                        continue;
                    }
                }
                // Journal order is the recovery contract: begin before the
                // non-idempotent create, save_result once the remote identity is
                // known, attach the local reference, then finish.
                let pending =
                    journal.begin(PendingLink { scope: pending_scope(remote, client), project: prefix, task_id: Some(task.id.clone()), reference: None })?;
                let (reference, target) = match payload.create(client, destination) {
                    Ok(created) => created,
                    Err(failure) if failure.refused() => {
                        fail_task(remote, &task, None, "create", &failure.error, &mut failures, recorder);
                        journal.withdraw(pending)?;
                        continue;
                    }
                    Err(RequestError { error: err, .. }) => {
                        failures.push(format!("Failed to create {} issue for {}: {}; {}", label, task.id, err, journal.indeterminate()));
                        recorder.record(
                            SyncEntryStatus::Failed,
                            make_entry(
                                SyncEntryStatus::Failed,
                                Some(task.id.clone()),
                                None,
                                Some(task.title.clone()),
                                Some(format!("Failed to create {} issue: {}", label, err)),
                            ),
                        );
                        continue;
                    }
                };
                journal.links[pending].reference = Some(reference.clone());
                journal.save_result(pending)?;
                if let Err(err) = attach_sync_reference(&mut storage, &task.id, provider_label(&remote.provider), &reference) {
                    failures.push(format!("Failed to attach {} reference for {}: {}", label, task.id, err));
                    recorder.record(
                        SyncEntryStatus::Failed,
                        make_entry(
                            SyncEntryStatus::Failed,
                            Some(task.id.clone()),
                            Some(reference.clone()),
                            Some(task.title.clone()),
                            Some(format!("Failed to attach {} reference: {}", label, err)),
                        ),
                    );
                    continue;
                }
                journal.finish(pending, resolver)?;
                if let Err((field, err)) = payload.apply_remote_state(client, &target, true) {
                    let mut fields = payload.field_names();
                    fields.retain(|name| name != field);
                    let message = format!("{reference} created, {field} not set: {err}");
                    failures.push(message.clone());
                    recorder.record(SyncEntryStatus::Failed, state_failure_entry(&task, reference, fields, message));
                    continue;
                }
                recorder.record(
                    SyncEntryStatus::Created,
                    make_entry(
                        SyncEntryStatus::Created,
                        Some(task.id.clone()),
                        Some(reference),
                        Some(task.title.clone()),
                        format_field_list(&payload.field_names()).map(|fields| format!("Created fields: {}", fields)),
                    ),
                );
            }
        }
    }

    // The failure that stopped the push comes first: only the first few are shown.
    if client.is_some_and(|client| client.rate_limit().is_some()) && !failures.is_empty() {
        failures.rotate_right(1);
    }
    append_failure_warnings(&failures, warnings);
    Ok(())
}

pub(super) fn provider_display_name(provider: SyncProvider) -> &'static str {
    match provider {
        SyncProvider::Jira => "Jira",
        SyncProvider::Github => "GitHub",
    }
}

pub(super) fn require_sync_client(client: Option<&SyncClient>) -> LoTaRResult<&SyncClient> {
    client.ok_or_else(|| LoTaRError::ValidationError("Auth profile is required for sync operations".to_string()))
}

/// Remote container new issues are created in (Jira project key or GitHub repo).
pub(super) fn create_destination(remote: &SyncRemoteConfig) -> LoTaRResult<&str> {
    match remote.provider {
        SyncProvider::Jira => remote.project.as_deref().ok_or_else(|| LoTaRError::ValidationError("Jira remote must define project".to_string())),
        SyncProvider::Github => remote.repo.as_deref().ok_or_else(|| LoTaRError::ValidationError("GitHub remote must define repo".to_string())),
    }
}

/// Remote issue addressed by a sync reference.
pub(super) enum PushTarget {
    Jira { key: String },
    Github { repo: String, number: u64 },
}

impl PushTarget {
    pub(super) fn for_reference(remote: &SyncRemoteConfig, reference: &str) -> LoTaRResult<Self> {
        match remote.provider {
            SyncProvider::Jira => Ok(PushTarget::Jira { key: reference.to_string() }),
            SyncProvider::Github => parse_github_reference(reference, remote.repo.as_deref())
                .map(|(repo, number)| PushTarget::Github { repo, number })
                .ok_or_else(|| LoTaRError::ValidationError(format!("Invalid GitHub reference '{}'", reference))),
        }
    }
}

/// Remote lookups made once per push and reused for every task.
#[derive(Default)]
pub(super) struct LookupCache {
    pub(super) issue_types: Option<Vec<String>>,
    /// Account IDs by lowercase name or email; `None` when no single account matches.
    pub(super) user_cache: HashMap<String, Option<String>>,
    /// GitHub milestones as (title, number), or why listing them failed.
    pub(super) github_milestones: Option<Result<Vec<(String, u64)>, String>>,
    /// Jira project version names, or why listing them failed.
    pub(super) jira_versions: Option<Result<Vec<String>, String>>,
    /// The `schema` of each Jira field by field ID, or why listing them failed.
    pub(super) jira_fields: Option<Result<HashMap<String, JsonValue>, String>>,
}

/// The pushed labels plus the issue's current ones that are not `replaceable`.
fn with_kept_labels(mut pushed: Vec<String>, current: Option<FieldValue>, replaceable: &HashSet<String>) -> Vec<String> {
    let current = current.map(|labels| labels.to_list_value()).unwrap_or_default();
    pushed.extend(current.into_iter().filter(|label| !replaceable.contains(&label.to_lowercase())));
    dedupe_list(pushed)
}

/// Provider payload for one push; the orchestration in `perform_push` is
/// shared and these adapters only translate to provider requests (DEV-117).
pub(super) enum PushPayload {
    Jira(JiraIssuePayload),
    Github(GithubIssuePayload),
}

impl PushPayload {
    pub(super) fn build(
        remote: &SyncRemoteConfig,
        task: &TaskDTO,
        op: SyncOperation,
        client: Option<&SyncClient>,
        lookup: &mut LookupCache,
        warnings: &mut Vec<String>,
    ) -> Self {
        match remote.provider {
            SyncProvider::Jira => PushPayload::Jira(build_jira_payload(remote, task, op, client, lookup, warnings)),
            SyncProvider::Github => PushPayload::Github(build_github_payload(remote, task, op, client, lookup, warnings)),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        match self {
            PushPayload::Jira(payload) => payload.is_empty(),
            PushPayload::Github(payload) => payload.is_empty(true),
        }
    }

    pub(super) fn field_names(&self) -> Vec<String> {
        match self {
            PushPayload::Jira(payload) => jira_payload_field_names(payload),
            PushPayload::Github(payload) => github_payload_field_names(payload),
        }
    }

    /// Drop fields that already match the remote issue; returns the fields
    /// still to push. With `replaceable`, pushed labels replace only those and
    /// the issue's other labels stay. So do a GitHub issue's other assignees.
    pub(super) fn diff_against_remote(
        &mut self,
        client: &SyncClient,
        target: &PushTarget,
        changed_fields: &[String],
        replaceable: Option<&HashSet<String>>,
    ) -> LoTaRResult<Vec<String>> {
        match (self, target) {
            (PushPayload::Jira(payload), PushTarget::Jira { key }) => {
                let issue = jira_fetch_issue(client, key, changed_fields)?;
                if let (Some(replaceable), Some(JsonValue::Array(labels))) = (replaceable, payload.fields.get_mut("labels")) {
                    let pushed = labels.iter().filter_map(|label| label.as_str().map(str::to_string)).collect();
                    let merged = with_kept_labels(pushed, read_jira_field(&issue, "labels"), replaceable);
                    *labels = merged.into_iter().map(JsonValue::String).collect();
                }
                Ok(filter_jira_payload_against_issue(&issue, payload))
            }
            (PushPayload::Github(payload), PushTarget::Github { repo, number }) => {
                let issue = github_fetch_issue(client, repo, *number)?;
                if let Some(replaceable) = replaceable
                    && payload.labels_explicit
                {
                    payload.labels = with_kept_labels(std::mem::take(&mut payload.labels), read_github_field(&issue, "labels"), replaceable);
                }
                payload.keep_assignees(&issue);
                Ok(filter_github_payload_against_issue(&issue, payload))
            }
            _ => unreachable!("payload and target are built for the same provider"),
        }
    }

    /// Leave the labels out of the push; returns whether there were any.
    fn drop_labels(&mut self) -> bool {
        match self {
            PushPayload::Jira(payload) => payload.fields.remove("labels").is_some(),
            PushPayload::Github(payload) => {
                payload.labels.clear();
                std::mem::take(&mut payload.labels_explicit)
            }
        }
    }

    pub(super) fn send_update(&self, client: &SyncClient, target: &PushTarget) -> LoTaRResult<()> {
        match (self, target) {
            // A status-only Jira change is applied by the transition alone.
            (PushPayload::Jira(payload), PushTarget::Jira { key }) => {
                if payload.fields.is_empty() {
                    Ok(())
                } else {
                    jira_update_issue(client, key, payload)
                }
            }
            (PushPayload::Github(payload), PushTarget::Github { repo, number }) => github_update_issue(client, repo, *number, payload),
            _ => unreachable!("payload and target are built for the same provider"),
        }
    }

    /// Create the remote issue; returns the canonical reference and target.
    pub(super) fn create(&self, client: &SyncClient, destination: &str) -> Result<(String, PushTarget), RequestError> {
        match self {
            PushPayload::Jira(payload) => {
                let key = jira_create_issue(client, destination, payload)?;
                let reference = normalize_jira_reference(&key).unwrap_or(key);
                Ok((reference.clone(), PushTarget::Jira { key: reference }))
            }
            PushPayload::Github(payload) => {
                let number = github_create_issue(client, destination, payload)?;
                let reference = format!("{}#{}", normalize_github_repo(destination), number);
                Ok((reference, PushTarget::Github { repo: destination.to_string(), number }))
            }
        }
    }

    /// Workflow state that needs a separate request after the main write:
    /// Jira status transitions (update and create) and closing a newly
    /// created GitHub issue. An error names the remote field left unset.
    pub(super) fn apply_remote_state(&self, client: &SyncClient, target: &PushTarget, created: bool) -> Result<(), (&'static str, LoTaRError)> {
        match (self, target) {
            (PushPayload::Jira(payload), PushTarget::Jira { key }) => match payload.desired_status.as_deref() {
                Some(status) => jira_transition_issue(client, key, status).map_err(|err| ("status", err)),
                None => Ok(()),
            },
            (PushPayload::Github(payload), PushTarget::Github { repo, number }) => {
                if !created || payload.state.as_deref() != Some("closed") {
                    return Ok(());
                }
                let close_payload = GithubIssuePayload { state: payload.state.clone(), state_reason: payload.state_reason.clone(), ..Default::default() };
                github_update_issue(client, repo, *number, &close_payload).map_err(|err| ("state", err))
            }
            _ => unreachable!("payload and target are built for the same provider"),
        }
    }
}
