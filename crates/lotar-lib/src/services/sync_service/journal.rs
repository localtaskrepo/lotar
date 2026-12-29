//! Crash-safe journal of in-flight remote creations, so a retried sync never
//! creates the same remote issue twice, plus task reference attachment.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PendingScope {
    pub(super) provider: String,
    pub(super) endpoint_hash: String,
    pub(super) destination: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct PendingLink {
    pub(super) scope: PendingScope,
    pub(super) project: String,
    pub(super) task_id: Option<String>,
    pub(super) reference: Option<String>,
}

impl PendingLink {
    pub(super) fn canonicalize(&mut self, root: &Path) -> LoTaRResult<()> {
        if let Some(id) = self.task_id.as_deref() {
            self.task_id = Some(canonical_sync_task_id(root, &self.project, id)?);
        }
        self.project = canonical_sync_project(root, &self.project)?;
        Ok(())
    }

    /// The ID its task has today: a task can move to another project before it is linked.
    pub(super) fn current_task(&self, root: &Path) -> Option<String> {
        self.task_id.as_deref().map(|id| crate::storage::moves::current_id(root, id))
    }

    /// Whether a sync of `project` has to settle this entry first: the project
    /// it was made for, and the one its task is in today.
    pub(super) fn concerns(&self, root: &Path, project: &str) -> bool {
        self.project == project || self.current_task(root).is_some_and(|id| crate::storage::TaskId::parse(&id).is_ok_and(|id| id.project == project))
    }
}

// The workspace-wide lock spans snapshot reads, creation and linking, across both
// directions and remote aliases. A crashed process releases it automatically.
pub(super) struct SyncJournal {
    pub(super) path: PathBuf,
    pub(super) _lock: Option<File>,
    pub(super) links: Vec<PendingLink>,
    /// The entries a project push went on without.
    pub(super) unlinked: Vec<UnlinkedIssue>,
    pub(super) dry_run: bool,
}

/// An issue a push created, whose ticket can't take its reference now. Its
/// entry stays, for a later sync to link.
pub(super) struct UnlinkedIssue {
    pub(super) task_id: String,
    pub(super) reference: String,
    pub(super) err: LoTaRError,
}

impl SyncJournal {
    pub(super) fn open(root: &Path, dry_run: bool) -> LoTaRResult<Self> {
        let lock = if dry_run {
            None
        } else {
            // The lock is a runtime file in the tasks root: give the root its
            // runtime .gitignore first, as task and sprint locks do (DEV-1533).
            if root.join("config.yml").is_file() {
                crate::storage::manager::ensure_runtime_gitignore(root);
            }
            let file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(root.join(".sync-pending.lock"))?;
            file.try_lock_exclusive().map_err(|_| LoTaRError::ValidationError("Another sync is running in this workspace; retry after it finishes".into()))?;
            Some(file)
        };
        let path = root.join(".sync-pending.json");
        let mut links: Vec<PendingLink> = match fs::read_to_string(&path) {
            Ok(payload) => serde_json::from_str(&payload).map_err(|err| {
                LoTaRError::ValidationError(format!(
                    "Invalid sync recovery journal {}: {err}; do not delete it or retry creation before reconciling",
                    path.display()
                ))
            })?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(err.into()),
        };
        // Validate every stored identity before any scope/target filtering. An
        // unknown task must not turn into an unrelated entry that can be skipped.
        for link in &mut links {
            link.canonicalize(root).map_err(|err| {
                LoTaRError::ValidationError(format!(
                    "Invalid sync recovery identity in {}: {err}; reconcile the journal before retrying creation",
                    path.display()
                ))
            })?;
        }
        Ok(Self { path, _lock: lock, links, unlinked: Vec::new(), dry_run })
    }

    pub(super) fn save(&self) -> LoTaRResult<()> {
        if self.dry_run {
            return Err(LoTaRError::ValidationError("Dry run cannot write sync recovery state".into()));
        }
        #[cfg(test)]
        if self.links.iter().any(|link| link.task_id.is_some() && link.reference.is_some()) && FAIL_SYNC_RESULT_SAVE.replace(false) {
            return Err(std::io::Error::other("injected sync result journal failure").into());
        }
        let payload = serde_json::to_string_pretty(&self.links).map_err(|err| LoTaRError::SerializationError(err.to_string()))?;
        // The shared writer must sync its temporary file before non-destructive
        // publication. On Unix, also persist the directory entry here. Portable
        // std::fs does not provide directory fsync on Windows.
        crate::storage::safety::atomic_write_file(&self.path, &payload)?;
        #[cfg(unix)]
        File::open(self.path.parent().expect("journal has a parent"))?.sync_all()?;
        Ok(())
    }

    pub(super) fn begin(&mut self, mut link: PendingLink) -> LoTaRResult<usize> {
        let root = self.path.parent().expect("journal has a parent");
        link.canonicalize(root)?;
        let task = link.current_task(root);
        if self.links.iter().any(|pending| {
            pending.scope == link.scope
                && ((task.is_some() && pending.current_task(root) == task)
                    || (link.reference.is_some() && pending.project == link.project && pending.reference == link.reference))
        }) {
            return Err(self.indeterminate());
        }
        self.links.push(link);
        self.save()?;
        Ok(self.links.len() - 1)
    }

    /// Drops an intent whose create certainly wrote nothing (DEV-1984).
    pub(super) fn withdraw(&mut self, index: usize) -> LoTaRResult<()> {
        self.links.remove(index);
        self.save()
    }

    pub(super) fn save_result(&mut self, index: usize) -> LoTaRResult<()> {
        self.links[index].canonicalize(self.path.parent().expect("journal has a parent"))?;
        self.save().map_err(|err| {
            let link = &self.links[index];
            LoTaRError::ValidationError(format!(
                "Failed to journal returned identity task_id={:?}, reference={:?}: {err}. {}",
                link.task_id,
                link.reference,
                self.indeterminate()
            ))
        })
    }

    pub(super) fn indeterminate(&self) -> LoTaRError {
        LoTaRError::ValidationError(format!(
            "Indeterminate sync creation in {}. Creation will not be retried. Inspect the remote issues and local tasks, fill the missing task_id/reference in this journal with the verified identity, then retry the same project/remote. Remove an intent only after verifying creation did not occur.",
            self.path.display()
        ))
    }

    /// Links the issues and tasks an earlier run left unlinked, or stops at the first it can't.
    pub(super) fn reconcile(
        &mut self,
        resolver: &TasksDirectoryResolver,
        scope: &PendingScope,
        project: Option<&str>,
        task_id: Option<&str>,
        remote: &SyncRemoteConfig,
    ) -> LoTaRResult<()> {
        match self.link_known(resolver, scope, project, task_id, remote)?.into_iter().next() {
            Some(unlinked) => Err(unlinked.err),
            None => Ok(()),
        }
    }

    /// [`Self::reconcile`] for a push of a whole project: a ticket that can't
    /// be linked now, such as an archived one, doesn't hold up the others.
    pub(super) fn reconcile_for_push(
        &mut self,
        resolver: &TasksDirectoryResolver,
        scope: &PendingScope,
        project: Option<&str>,
        remote: &SyncRemoteConfig,
    ) -> LoTaRResult<()> {
        self.unlinked = self.link_known(resolver, scope, project, None, remote)?;
        Ok(())
    }

    /// Returns the entries whose ticket can't be linked. What makes an entry
    /// itself unusable is an error.
    fn link_known(
        &mut self,
        resolver: &TasksDirectoryResolver,
        scope: &PendingScope,
        project: Option<&str>,
        task_id: Option<&str>,
        remote: &SyncRemoteConfig,
    ) -> LoTaRResult<Vec<UnlinkedIssue>> {
        let project = project.map(|project| canonical_sync_project(&resolver.path, project)).transpose()?;
        let project = project.as_deref();
        let task_id = task_id
            .map(|id| {
                let prefix =
                    crate::storage::operations::StorageOperations::get_project_for_task(id.trim()).ok_or_else(|| LoTaRError::InvalidTaskId(id.to_string()))?;
                canonical_sync_task_id(&resolver.path, &prefix, id.trim())
            })
            .transpose()?
            .map(|id| crate::storage::moves::current_id(&resolver.path, &id));
        let mut storage = Storage::new(&resolver.path);
        let mut unlinked = Vec::new();
        let mut index = 0;
        while index < self.links.len() {
            let link = &self.links[index];
            let current = link.current_task(&resolver.path);
            if project.is_some_and(|project| !link.concerns(&resolver.path, project)) || (task_id.is_some() && current.is_some() && current != task_id) {
                index += 1;
                continue;
            }
            // Never reinterpret a pending identity after switching servers or repos.
            if &link.scope != scope {
                return Err(LoTaRError::ValidationError(format!(
                    "Pending sync belongs to a different remote identity; reconcile {} with its original project/remote first",
                    self.path.display()
                )));
            }
            let (Some(stored_id), Some(id), Some(reference)) = (&link.task_id, &current, &link.reference) else {
                return Err(self.indeterminate());
            };
            crate::storage::safety::validate_project_prefix(&link.project).map_err(LoTaRError::ValidationError)?;
            let canonical_prefix_matches = crate::storage::TaskId::parse(stored_id).is_ok_and(|parsed| parsed.project == link.project);
            if !canonical_prefix_matches || normalize_reference_for_remote(remote, reference).as_deref() != Some(reference) {
                return Err(LoTaRError::ValidationError("Pending sync identity does not match its project/remote".into()));
            }
            let linked = TaskService::get(&storage, id, None).and_then(|task| {
                let attached = match determine_reference_state(remote, &task) {
                    ReferenceState::None => false,
                    ReferenceState::Matching(value) if value == *reference => true,
                    _ => return Ok(false),
                };
                if !attached {
                    ensure_linkable(resolver, &task.id)?;
                }
                if !self.dry_run {
                    if !attached {
                        attach_sync_reference(&mut storage, id, &scope.provider, reference)?;
                    }
                    sync_linked_task(resolver, id)?;
                }
                Ok(true)
            });
            match linked {
                Ok(true) if self.dry_run => index += 1,
                Ok(true) => self.withdraw(index)?,
                Ok(false) => {
                    return Err(LoTaRError::ValidationError(format!(
                        "Pending sync reference conflicts with task {id}; reconcile {} manually",
                        self.path.display()
                    )));
                }
                Err(err) => {
                    unlinked.push(UnlinkedIssue { task_id: id.clone(), reference: reference.clone(), err });
                    index += 1;
                }
            }
        }
        Ok(unlinked)
    }

    pub(super) fn finish(&mut self, index: usize, resolver: &TasksDirectoryResolver) -> LoTaRResult<()> {
        // Make the link durable before forgetting its recovery identity.
        let id = self.links[index].current_task(&resolver.path).ok_or_else(|| LoTaRError::ValidationError("Pending sync has no task".into()))?;
        sync_linked_task(resolver, &id)?;
        self.withdraw(index)
    }
}

/// Writes the linked task's file through to disk.
fn sync_linked_task(resolver: &TasksDirectoryResolver, id: &str) -> LoTaRResult<()> {
    let project = crate::storage::TaskId::parse(id).map_err(|err| LoTaRError::InvalidTaskId(format!("{id}: {err}")))?.project;
    let path = sync_task_path(resolver, &project, id)?;
    OpenOptions::new().write(true).open(&path)?.sync_all()?;
    #[cfg(unix)]
    File::open(path.parent().expect("task has parent"))?.sync_all()?;
    Ok(())
}

/// Refuses a task whose file the reference can't be saved in.
pub(super) fn ensure_linkable(resolver: &TasksDirectoryResolver, id: &str) -> LoTaRResult<()> {
    let project = crate::storage::TaskId::parse(id).map_err(|err| LoTaRError::InvalidTaskId(format!("{id}: {err}")))?.project;
    crate::storage::safety::validate_project_prefix(&project).map_err(LoTaRError::ValidationError)?;
    let path = sync_task_path(resolver, &project, id)?;
    crate::storage::operations::ensure_writable(&resolver.path.join(&project), &path, id)?;
    OpenOptions::new().write(true).open(&path)?;
    if path.parent().expect("task has parent").metadata()?.permissions().readonly() {
        return Err(LoTaRError::ValidationError("Local task directory is read-only; cannot attach sync reference".into()));
    }
    Ok(())
}

/// Why a project push leaves out a task that was there when it began.
pub(super) enum Gone {
    Deleted,
    Archived,
    /// Holds the task's new ID.
    Moved(String),
}

pub(super) fn gone_meanwhile(root: &Path, id: &str) -> Option<Gone> {
    let parsed = crate::storage::TaskId::parse(id).ok()?;
    if crate::storage::layout::find(&root.join(&parsed.project), parsed.number).is_empty() {
        return Some(Gone::Deleted);
    }
    // A file that can't be read is not gone.
    match crate::storage::operations::StorageOperations::get_in_root(root, id, &parsed.project)? {
        crate::storage::task::Task { moved_to: Some(id), .. } => Some(Gone::Moved(id)),
        crate::storage::task::Task { deleted_at: Some(_), .. } => Some(Gone::Deleted),
        task => task.archived.then_some(Gone::Archived),
    }
}

pub(super) fn pending_scope(remote: &SyncRemoteConfig, client: &SyncClient) -> PendingScope {
    PendingScope {
        provider: provider_label(&remote.provider).into(),
        endpoint_hash: blake3::hash(client.auth.api_base.trim_end_matches('/').as_bytes()).to_hex().to_string(),
        destination: match remote.provider {
            SyncProvider::Github => normalize_github_repo(remote.repo.as_deref().unwrap_or("")),
            SyncProvider::Jira => remote.project.as_deref().unwrap_or("").trim().to_ascii_uppercase(),
        },
    }
}

pub(super) fn sync_task_path(resolver: &TasksDirectoryResolver, project: &str, id: &str) -> LoTaRResult<PathBuf> {
    let folders = crate::storage::locator::StorageLocator::project_folders_for_name(&resolver.path, project);
    let path = folders
        .iter()
        .find_map(|folder| crate::storage::operations::StorageOperations::get_file_path_for_id(&resolver.path.join(folder), id))
        .ok_or_else(|| LoTaRError::TaskNotFound(id.to_string()))?;
    if !path.canonicalize()?.starts_with(resolver.path.canonicalize()?) {
        return Err(LoTaRError::ValidationError("Sync task must be inside the locked tasks workspace".into()));
    }
    Ok(path)
}

pub(super) fn canonical_sync_project(root: &Path, project: &str) -> LoTaRResult<String> {
    crate::storage::safety::validate_project_prefix(project).map_err(LoTaRError::ValidationError)?;
    let path = root.join(project);
    if !path.exists() {
        return Ok(project.to_string());
    }
    let path = path.canonicalize()?;
    if path.parent() != Some(root.canonicalize()?.as_path()) || !path.is_dir() {
        return Err(LoTaRError::ValidationError("Sync project must be directly inside the locked tasks workspace".into()));
    }
    path.file_name().and_then(|name| name.to_str()).map(str::to_string).ok_or_else(|| LoTaRError::ValidationError("Invalid sync project directory".into()))
}

pub(super) fn canonical_sync_task_id(root: &Path, project: &str, id: &str) -> LoTaRResult<String> {
    use crate::storage::operations::StorageOperations;
    // Canonical ID parse (final numeric suffix; padded aliases like TP-001
    // collapse to TP-1) plus a single-root existence check: sync
    // canonicalization stays locked to the provided tasks workspace and never
    // adopts a sibling-root task.
    if StorageOperations::get_project_for_task(id).as_deref() != Some(project) || StorageOperations::get_in_root(root, id, project).is_none() {
        return Err(LoTaRError::InvalidTaskId(id.to_string()));
    }
    let project = canonical_sync_project(root, project)?;
    let path = StorageOperations::get_file_path_for_id(&root.join(&project), id).ok_or_else(|| LoTaRError::TaskNotFound(id.to_string()))?.canonicalize()?;
    // Any folder inside the project counts (DEV-4); outside it never does.
    if !path.starts_with(root.join(&project).canonicalize()?) || !path.is_file() {
        return Err(LoTaRError::ValidationError("Sync task identity crosses its project boundary".into()));
    }
    let number =
        path.file_stem().and_then(|stem| stem.to_str()).and_then(|stem| stem.parse::<u64>().ok()).ok_or_else(|| LoTaRError::InvalidTaskId(id.to_string()))?;
    let canonical = format!("{project}-{number}");
    let canonical_path =
        StorageOperations::get_file_path_for_id(&root.join(&project), &canonical).ok_or_else(|| LoTaRError::InvalidTaskId(id.to_string()))?.canonicalize()?;
    if canonical_path != path {
        return Err(LoTaRError::InvalidTaskId(id.to_string()));
    }
    Ok(canonical)
}

#[cfg(test)]
thread_local! {
    pub(super) static FAIL_SYNC_LINK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static FAIL_SYNC_RESULT_SAVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn attach_sync_reference(storage: &mut Storage, id: &str, provider: &str, reference: &str) -> LoTaRResult<(TaskDTO, bool)> {
    #[cfg(test)]
    if FAIL_SYNC_LINK.replace(false) {
        return Err(std::io::Error::other("injected sync link failure").into());
    }
    let outcome = ReferenceService::attach_platform_reference(storage, id, provider, reference)?;
    // Sync holds no attachment store locks for platform references, so
    // post-commit hooks run here with the same semantics as every other
    // surface (consistent with task creation during sync already firing
    // automation).
    ReferenceService::dispatch_post_commit(storage, &outcome);
    Ok((outcome.task, outcome.changed))
}
