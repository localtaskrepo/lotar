use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::reference_service::{ReferenceMutationOutcome, ReferenceService};
use crate::storage::layout::ArchiveFilter;
use crate::storage::manager::Storage;
use crate::storage::task::Task;
use crate::storage::{DeletionFilter, TaskFilter};
use crate::types::ReferenceEntry;
use crate::utils::time;
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub struct AttachmentService;

/// Result of [`AttachmentService::upload_and_attach`].
pub struct UploadOutcome {
    /// Stored blob name in the attachments store.
    pub stored: String,
    /// The attach mutation; `changed` is false when already attached.
    pub attach: ReferenceMutationOutcome,
    pub metadata_removed: bool,
    pub warnings: Vec<String>,
}

/// One file to upload.
pub struct UploadFile {
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// One file of an [`UploadSetOutcome`].
pub struct StoredUpload {
    /// The name the task references the file by.
    pub stored: String,
    /// False when the task already had this attachment.
    pub attached: bool,
    pub metadata_removed: bool,
    pub warnings: Vec<String>,
}

/// Result of [`AttachmentService::upload_all_and_attach`].
pub struct UploadSetOutcome {
    /// The files in the order given.
    pub files: Vec<StoredUpload>,
    /// The one mutation that attached them all; `changed` is false when
    /// every file was already attached.
    pub attach: ReferenceMutationOutcome,
}

/// Why an upload did not attach.
#[derive(Debug)]
pub enum UploadFailure {
    /// Refused by configuration (disabled or too large): a client error.
    Rejected(String),
    /// Writing the blob failed: a server error.
    Store(String),
    /// Resolving the store, locking, or attaching failed.
    Failed(LoTaRError),
}

impl std::fmt::Display for UploadFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UploadFailure::Rejected(msg) | UploadFailure::Store(msg) => f.write_str(msg),
            UploadFailure::Failed(err) => write!(f, "{err}"),
        }
    }
}

impl AttachmentService {
    pub fn compute_attachments_root(tasks_dir: &Path, config: &crate::config::types::ResolvedConfig) -> LoTaRResult<PathBuf> {
        crate::utils::paths::dir_setting_path(tasks_dir, "attachments_dir", &config.attachments_dir).map_err(LoTaRError::ValidationError)
    }

    pub fn resolve_attachments_root(tasks_dir: &Path, config: &crate::config::types::ResolvedConfig) -> LoTaRResult<PathBuf> {
        let root = Self::compute_attachments_root(tasks_dir, config)?;
        fs::create_dir_all(&root)?;
        Ok(root)
    }

    /// Store `bytes` under `root`, deduplicated by content hash. Returns the
    /// stored filename and whether this call created the file (false when an
    /// identical file already existed), so callers can clean up orphaned
    /// writes without deleting content other tasks still reference.
    pub fn store_bytes(root: &Path, original_filename: &str, bytes: &[u8]) -> LoTaRResult<(String, bool)> {
        fs::create_dir_all(root)?;

        let safe_original = sanitize_original_filename(original_filename);
        let (stem, ext) = split_stem_ext(&safe_original);

        let hash = blake3::hash(bytes);
        let hash_hex = hash.to_hex().to_string();
        let hash_tag = &hash_hex[..32];

        // Prefer dedupe: if a file with this hash already exists, reuse it.
        let existing = fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let name = path.file_name().and_then(OsStr::to_str)?.to_string();
                let (tag, form) = stored_hash(&name)?;
                (tag == hash_tag && path.is_file()).then_some((form, path, name))
            })
            .max_by_key(|(form, ..)| *form);

        // A blob with this hash is reused. One cut short by an earlier
        // failed write is put right first: its name says what it must hold
        // (DEV-271).
        if let Some((_, path, name)) = existing {
            let intact = fs::metadata(&path).is_ok_and(|meta| meta.len() == bytes.len() as u64);
            if !intact {
                crate::storage::safety::atomic_write_bytes(&path, bytes)?;
                crate::services::attachment_previews::forget_index(root);
            }
            return Ok((name, false));
        }

        let filename = stored_name(&stem, ext.as_deref(), hash_tag);
        let target = root.join(&filename);
        if target.exists() {
            return Ok((filename, false));
        }
        // Temp file, fsync, rename: a failed or interrupted write never
        // leaves a partial blob under the final name (DEV-271).
        crate::storage::safety::atomic_write_bytes(&target, bytes)?;
        crate::services::attachment_previews::forget_index(root);
        Ok((filename, true))
    }

    /// Remove a stored attachment file this process just created. Only safe
    /// for files reported as newly created by [`Self::store_bytes`]; deduped
    /// pre-existing content must be preserved.
    pub fn remove_created_file(root: &Path, stored_name: &str) {
        let sanitized = sanitize_original_filename(stored_name);
        let _ = fs::remove_file(root.join(sanitized));
    }

    /// Acquire the cross-process coordination lock for one attachments
    /// store (root), backed by the same fs2 advisory locking as the task
    /// storage locks (`.attachments-store.lock` inside the store directory,
    /// bounded 2s contention retry, fail closed).
    ///
    /// Upload handlers hold it across `store_bytes` (dedup/create), the
    /// reference attach, and failure cleanup; remove handlers hold it across
    /// detach, reference re-check, and blob deletion — always in
    /// store-lock -> task-lock order. A concurrent upload can never
    /// dedupe-and-attach a blob that a failing request is still rolling
    /// back, and a concurrent remove cannot delete a blob that an in-flight
    /// attach is about to reference. Works across API processes because the
    /// lock lives on the filesystem, not in process memory.
    ///
    /// The store directory is created if absent (idempotent; `store_bytes`
    /// requires it too) so the lock target always exists; the lock file
    /// itself is never removed.
    pub fn lock_store(root: &Path) -> LoTaRResult<AttachmentStoreGuard> {
        fs::create_dir_all(root)?;
        let file = crate::storage::safety::acquire_storage_lock(root, "attachments-store").map_err(|err| LoTaRError::ValidationError(err.to_string()))?;
        #[cfg(test)]
        STORE_LOCKS_HELD.with(|cell| cell.set(cell.get() + 1));
        Ok(AttachmentStoreGuard { _file: file })
    }

    /// Test-only count of attachment store locks currently held on this
    /// thread. `ReferenceService::dispatch_post_commit` asserts it is zero
    /// so reference automation provably runs only after store locks drop.
    #[cfg(test)]
    pub fn store_locks_held() -> usize {
        STORE_LOCKS_HELD.with(|cell| cell.get())
    }

    /// Detach a MANAGED attachment reference (typed `attachment` entry).
    /// Returns whether this task actually carried the reference so callers
    /// can gate blob cleanup on typed membership: a task that never held
    /// the managed reference (or only holds a same-named repository `file`
    /// entry) must never trigger store reclamation. Repository `file`
    /// entries are never touched by this call.
    pub fn detach_managed_reference(storage: &mut Storage, task_id: &str, stored_name: &str) -> LoTaRResult<ReferenceMutationOutcome> {
        let task_id = &ReferenceService::current_task_id(storage, task_id)?;
        let name = Self::validate_managed_name(stored_name)?.to_string();

        // Reference-only detach: works for missing/stale blobs (idempotent
        // changed=false); blob cleanup stays with the caller, gated on the
        // typed-membership signal in the returned outcome.
        ReferenceService::commit_reference_change(storage, task_id, "attachment", false, move |task, changed_values| {
            let before_len = task.references.len();
            task.references.retain(|r| r.attachment.as_deref() != Some(name.as_str()));
            if task.references.len() == before_len {
                return false;
            }
            changed_values.push(name.clone());
            true
        })
    }

    /// Managed attachment values are bare store leaf names. Reject path
    /// shapes (separators, `.`/`..`, absolute prefixes) so a managed value
    /// can never be smuggled in as a path into — or out of — the store.
    pub fn validate_managed_name(stored: &str) -> LoTaRResult<&str> {
        let trimmed = stored.trim();
        if trimmed.is_empty() {
            return Err(LoTaRError::ValidationError("Missing attachment name".to_string()));
        }
        if trimmed.len() > 4096 {
            return Err(LoTaRError::ValidationError("Attachment name is too long (max 4096 characters)".to_string()));
        }
        let path = Path::new(trimmed);
        if trimmed.contains(['/', '\\']) || path.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(LoTaRError::ValidationError("Attachment reference must be a stored file name, not a path".to_string()));
        }
        Ok(trimmed)
    }

    /// The content hash in a stored name, lowercase; see [`stored_hash`].
    pub fn extract_hash_tag(file_rel: &str) -> Option<String> {
        stored_hash(file_rel).map(|(hash, _)| hash)
    }

    /// Whether a task still uses the stored file `stored_name` of the store
    /// `store_root`: by a MANAGED `attachment` entry, or by a link or picture
    /// to `attachment:<name>` in its description or a comment (DEV-2264).
    /// Names with the same content hash share one file (DEV-1439); a name
    /// without a hash is compared as it is. Repository `file` entries never
    /// keep a blob alive, and neither do uses by tasks that resolve to a
    /// different project-configured store: content-hash names are only unique
    /// within one store, so a blob re-created in another store must not block
    /// reclamation here (and vice versa). Tasks sharing one configured store
    /// root still protect each other. Soft-deleted tombstones COUNT (DEV-92):
    /// their blobs must survive until the task is hard-deleted or restored
    /// and the use removed. Archived tasks count too (DEV-1874), and so do
    /// deleted comments, which can be restored. Any resolution failure
    /// (unparseable id, ambiguous location, config or store error) counts
    /// conservatively as a use so a blob is never deleted on uncertain
    /// grounds.
    pub fn is_attachment_referenced(storage: &Storage, store_root: &Path, stored_name: &str) -> bool {
        let stored_name = stored_name.trim();
        let hash = Self::extract_hash_tag(stored_name);
        let is_target = |name: &str| match &hash {
            Some(hash) => Self::extract_hash_tag(name).as_ref() == Some(hash),
            None => name.trim() == stored_name,
        };
        let store_canonical = store_root.canonicalize().unwrap_or_else(|_| store_root.to_path_buf());
        let all = storage.search(&TaskFilter { deletion: DeletionFilter::All, archived: ArchiveFilter::All, ..Default::default() });
        for (id, task) in all {
            let has_match = task.references.iter().filter_map(|reference| reference.attachment.as_deref()).any(is_target)
                || task_texts(&task).any(|text| links_attachment(text, is_target));
            if !has_match {
                continue;
            }
            // Which store does this task's attachment belong to? Failures
            // conservatively count as referencing THIS store's blob.
            let Ok(parsed) = crate::storage::TaskId::parse(&id) else {
                return true;
            };
            let Ok(location) = storage.resolve_task_location(&id) else {
                return true;
            };
            let Ok(cfg) = crate::config::resolution::config_for_project(&location.root, Some(&parsed.project)) else {
                return true;
            };
            let Ok(root) = Self::resolve_attachments_root(&location.root, &cfg) else {
                return true;
            };
            let canonical = root.canonicalize().unwrap_or(root);
            if canonical == store_canonical {
                return true;
            }
        }
        false
    }

    pub fn delete_all_by_hash(root: &Path, hash_tag: &str) -> usize {
        if hash_tag.len() != 32 || !hash_tag.bytes().all(|b: u8| b.is_ascii_hexdigit()) {
            return 0;
        }
        let hash_tag = hash_tag.to_ascii_lowercase();
        let mut deleted = 0;
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let tag = path.file_name().and_then(OsStr::to_str).and_then(Self::extract_hash_tag);
                if tag.as_ref() == Some(&hash_tag) && fs::remove_file(&path).is_ok() {
                    deleted += 1;
                }
            }
        }
        deleted
    }

    pub fn download_filename(stored_filename: &str) -> String {
        // `stored_filename` is expected to be a leaf like `name.<hash>.ext`.
        // This strips the hash suffix and keeps the original extension.
        let raw = stored_filename.trim();
        if raw.is_empty() {
            return "attachment".to_string();
        }

        let (stem, ext) = match raw.rsplit_once('.') {
            Some((left, right)) if !left.is_empty() && !right.is_empty() => {
                let looks_like_hash = right.len() == 32 && right.bytes().all(|b: u8| b.is_ascii_hexdigit());
                if looks_like_hash {
                    // `name.<hash>` (no extension)
                    (raw, None)
                } else {
                    // `name.<hash>.ext` or `name-hash.ext`
                    (left, Some(right))
                }
            }
            _ => (raw, None),
        };

        let display_stem = strip_hash_suffix(stem).unwrap_or(stem);
        let display_stem = if display_stem.trim().is_empty() { "attachment" } else { display_stem };

        match ext {
            Some(ext) => format!("{}.{}", display_stem, ext),
            None => display_stem.to_string(),
        }
    }

    /// Refuse an upload of `size` bytes that `attachments.max_upload_mb`
    /// doesn't allow.
    pub fn check_upload_size(config: &crate::config::types::ResolvedConfig, size: usize) -> Result<(), UploadFailure> {
        match config.attachments_max_upload_mb {
            0 => Err(UploadFailure::Rejected("Attachment uploads are disabled by configuration".to_string())),
            n if n > 0 && size as i128 > i128::from(n) * 1024 * 1024 => {
                Err(UploadFailure::Rejected(format!("Attachment too large: {size} bytes (max {n} MiB)")))
            }
            _ => Ok(()),
        }
    }

    /// Store `bytes` as an attachment of `task_id` and attach it: the REST
    /// upload route's form of [`Self::upload_all_and_attach`].
    pub fn upload_and_attach(
        tasks_root: &Path,
        config: &crate::config::types::ResolvedConfig,
        task_id: &str,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<UploadOutcome, UploadFailure> {
        let UploadSetOutcome { files, attach } =
            Self::upload_all_and_attach(tasks_root, config, task_id, vec![UploadFile { filename: filename.to_string(), bytes }])?;
        let file = files.into_iter().next().ok_or_else(|| UploadFailure::Rejected("No file to upload".to_string()))?;
        Ok(UploadOutcome { stored: file.stored, attach, metadata_removed: file.metadata_removed, warnings: file.warnings })
    }

    /// Store `files` as attachments of `task_id` and attach them in the order
    /// given, with one write of the task: the shared upload path behind the
    /// REST upload route and `lotar task reference add upload` (DEV-224,
    /// DEV-1598). Enforces `attachments.max_upload_mb` on every file before
    /// storing any, strips photo metadata (DEV-216), deduplicates by content,
    /// and removes the blobs this call created when storing or attaching
    /// fails. The caller checks that the task exists in `tasks_root` first,
    /// so a refused target never leaves an orphaned file.
    pub fn upload_all_and_attach(
        tasks_root: &Path,
        config: &crate::config::types::ResolvedConfig,
        task_id: &str,
        mut files: Vec<UploadFile>,
    ) -> Result<UploadSetOutcome, UploadFailure> {
        for file in &files {
            Self::check_upload_size(config, file.bytes.len())?;
        }

        let mut prepared = Vec::with_capacity(files.len());
        for file in &mut files {
            // Photos carry GPS position, device serials and capture times, and
            // attachments end up in git: strip that before storing (DEV-216).
            // Only container bytes change; pixels are never re-encoded.
            let filename = file.filename.as_str();
            let mut warnings = Vec::new();
            let extension = filename.rsplit_once('.').map(|(_, ext)| ext.trim().to_ascii_lowercase()).unwrap_or_default();
            if crate::services::task_query::IMAGE_EXTENSIONS.contains(&extension.as_str())
                && crate::services::attachment_metadata::sniff_image_format(&file.bytes).is_none()
            {
                warnings.push(format!("{} is named like an image but does not contain one; it was attached as is and will have no preview", filename.trim()));
            }
            let clean = crate::services::attachment_metadata::strip_metadata(&file.bytes);
            let metadata_removed = clean.is_some();
            if let Some(clean) = clean {
                file.bytes = clean;
            }
            prepared.push((metadata_removed, warnings));
        }

        let root = Self::resolve_attachments_root(tasks_root, config).map_err(UploadFailure::Failed)?;

        // Serialize blob create/dedup + attach + failure cleanup for this
        // store ACROSS PROCESSES: a concurrent upload of identical content
        // must never dedupe-and-attach a blob this call might still roll
        // back. Lock order is store-lock -> task-lock (see lock_store). The
        // guard drops with this block, before any post-commit hook runs.
        let (attach, names) = {
            let _store_guard = Self::lock_store(&root).map_err(UploadFailure::Failed)?;
            let mut created_blobs = Vec::new();
            let result = Self::store_all_and_attach(tasks_root, &root, task_id, &files, &mut created_blobs);
            // A failure here is a write/lock error: remove the files this call
            // created, still under the store lock. Deduped pre-existing
            // content stays.
            if result.is_err() {
                for blob in &created_blobs {
                    Self::remove_created_file(&root, blob);
                }
            }
            result?
        };

        // `previous` is absent when nothing changed: `task` is the state before.
        let before = attach.previous.as_ref().unwrap_or(&attach.task);
        let mut known: std::collections::HashSet<String> = before.references.iter().filter_map(|r| r.attachment.clone()).collect();
        let files = names
            .into_iter()
            .zip(prepared)
            .map(|(stored, (metadata_removed, warnings))| StoredUpload { attached: known.insert(stored.clone()), stored, metadata_removed, warnings })
            .collect();
        Ok(UploadSetOutcome { files, attach })
    }

    /// Store each file and attach them all; returns the names they are
    /// referenced by. Blobs this call created are added to `created_blobs`,
    /// also when it fails. The caller holds the store lock.
    fn store_all_and_attach(
        tasks_root: &Path,
        root: &Path,
        task_id: &str,
        files: &[UploadFile],
        created_blobs: &mut Vec<String>,
    ) -> Result<(ReferenceMutationOutcome, Vec<String>), UploadFailure> {
        let mut names = Vec::with_capacity(files.len());
        for file in files {
            let (blob, created) = Self::store_bytes(root, &file.filename, &file.bytes).map_err(|e| UploadFailure::Store(e.to_string()))?;
            // Content already stored under another name keeps the requested
            // name as its own reference to the same blob (DEV-1439).
            names.push(Self::alias_for(&blob, &file.filename));
            if created {
                created_blobs.push(blob);
            }
        }

        upload_fault::park_after_store_if_armed();

        if upload_fault::take_fail_next_attach() {
            return Err(UploadFailure::Failed(LoTaRError::ValidationError("injected attach failure".to_string())));
        }
        let mut storage = Storage::new(tasks_root);
        let attach = Self::attach_managed_references(&mut storage, task_id, &names).map_err(UploadFailure::Failed)?;
        Ok((attach, names))
    }

    /// The name to reference an upload of `filename` by, given the `blob`
    /// its content is stored in: the blob's own name when it shows the same
    /// file name, else `filename` with the blob's hash. Such an alias has no
    /// file of its own; it resolves to the blob by hash (DEV-1439).
    pub fn alias_for(blob: &str, filename: &str) -> String {
        let Some(hash) = Self::extract_hash_tag(blob) else {
            return blob.to_string();
        };
        let (stem, ext) = split_stem_ext(&sanitize_original_filename(filename));
        let requested = stored_name(&stem, ext.as_deref(), &hash);
        if Self::download_filename(&requested) == Self::download_filename(blob) { blob.to_string() } else { requested }
    }

    /// The file holding a stored attachment: the file of that name, else, for
    /// a name another upload of the same content gave (DEV-1439), the blob
    /// with the same content hash.
    pub fn find_stored_file(root: &Path, stored_name: &str) -> Option<PathBuf> {
        let exact = root.join(stored_name);
        if exact.is_file() {
            return Some(exact);
        }
        if stored_name.contains(['/', '\\']) {
            return None;
        }
        crate::services::attachment_previews::find_by_hash(root, &Self::extract_hash_tag(stored_name)?)
    }

    /// Attach a MANAGED attachment reference (typed `attachment` entry
    /// holding the stored blob name). Dedup is exact-string over the typed
    /// key: a repository `file` entry with the same text never counts as
    /// membership and is never conflated with the managed reference.
    pub fn attach_managed_reference(storage: &mut Storage, task_id: &str, stored_name: &str) -> LoTaRResult<ReferenceMutationOutcome> {
        Self::attach_managed_references(storage, task_id, &[stored_name.to_string()])
    }

    /// [`Self::attach_managed_reference`] for several names in one write of
    /// the task, with one history entry; names already attached are skipped.
    fn attach_managed_references(storage: &mut Storage, task_id: &str, stored_names: &[String]) -> LoTaRResult<ReferenceMutationOutcome> {
        let task_id = &ReferenceService::current_task_id(storage, task_id)?;
        let names = stored_names.iter().map(|name| Self::validate_managed_name(name).map(str::to_string)).collect::<LoTaRResult<Vec<_>>>()?;

        ReferenceService::commit_reference_change(storage, task_id, "attachment", true, move |task, changed_values| {
            for name in names {
                if task.references.iter().any(|r| r.attachment.as_deref() == Some(name.as_str())) {
                    continue;
                }
                task.references.push(ReferenceEntry { attachment: Some(name.clone()), ..Default::default() });
                changed_values.push(name);
            }
            !changed_values.is_empty()
        })
    }

    /// Retire the managed attachments `retired` in favour of `current`, which
    /// is already attached (DEV-1285): `current` moves into the slot of the
    /// first retired attachment, so a replaced cover image stays the cover,
    /// and the retired references are detached. Like a detach, the retired
    /// blobs stay in the store. A retired name equal to `current` is kept.
    pub fn replace_managed_references(storage: &mut Storage, task_id: &str, current: &str, retired: &[String]) -> LoTaRResult<ReferenceMutationOutcome> {
        let task_id = &ReferenceService::current_task_id(storage, task_id)?;
        let current = Self::validate_managed_name(current)?.to_string();
        let mut retired_names = Vec::new();
        for name in retired {
            let name = Self::validate_managed_name(name)?.to_string();
            if name != current && !retired_names.contains(&name) {
                retired_names.push(name);
            }
        }

        ReferenceService::commit_reference_change(storage, task_id, "attachment", false, move |task, changed_values| {
            let is_retired = |r: &ReferenceEntry| r.attachment.as_ref().is_some_and(|name| retired_names.contains(name));
            if !task.references.iter().any(is_retired) {
                return false;
            }
            let replacement = task
                .references
                .iter()
                .position(|r| r.attachment.as_deref() == Some(current.as_str()))
                .map(|index| task.references.remove(index))
                .unwrap_or_else(|| ReferenceEntry { attachment: Some(current.clone()), ..Default::default() });
            let slot = task.references.iter().position(is_retired).unwrap_or(task.references.len());
            task.references.insert(slot, replacement);
            task.references.retain(|r| {
                let retire = is_retired(r);
                if retire && let Some(name) = &r.attachment {
                    changed_values.push(name.clone());
                }
                !retire
            });
            true
        })
    }

    /// Put a task's managed attachments in a new order (the first image is
    /// the card cover). `order` must list every attachment of the task
    /// exactly once; links and other references keep their positions, and
    /// attachments fill the slots attachments held before.
    pub fn reorder_attachments(storage: &mut Storage, task_id: &str, order: &[String]) -> LoTaRResult<ReferenceMutationOutcome> {
        let task_id = &ReferenceService::current_task_id(storage, task_id)?;
        let canonical = ReferenceService::parse_task_id(task_id)?.canonical();
        crate::services::task_service::TaskService::ensure_local_task(storage, task_id)?;
        let root_path = storage.root_path.clone();
        let order: Vec<String> = order.iter().map(|name| name.trim().to_string()).collect();
        let guard_id = canonical.clone();
        let outcome = storage.mutate_task(&canonical, move |task| {
            crate::services::task_service::TaskService::ensure_not_deleted(task, &guard_id)?;
            let current: Vec<String> = task.references.iter().filter_map(|r| r.attachment.clone()).collect();
            let mut expected = current.clone();
            expected.sort();
            let mut requested = order.clone();
            requested.sort();
            if expected != requested {
                return Err(LoTaRError::ValidationError("Attachment order must list each of the task's attachments exactly once".to_string()));
            }
            if current == order {
                return Ok(false);
            }
            let mut next = order.iter();
            for reference in task.references.iter_mut() {
                if reference.attachment.is_some() {
                    reference.attachment = next.next().cloned();
                }
            }
            let now = time::now_rfc3339();
            task.history.push(crate::types::TaskChangeLogEntry {
                extra: Default::default(),
                at: now.clone(),
                actor: crate::utils::identity::resolve_current_user(Some(root_path.as_path())),
                changes: vec![crate::types::TaskChange { field: "attachments_reordered".into(), old: Some(current.join(", ")), new: Some(order.join(", ")) }],
            });
            task.modified = now;
            Ok(true)
        })?;
        use crate::services::task_service::TaskService;
        let previous = outcome.previous().map(|before| TaskService::dto_from_task(storage, &canonical, before.clone()));
        let task = TaskService::with_current_links(storage, TaskService::dto_from_task(storage, &canonical, outcome.after.clone()));
        Ok(ReferenceMutationOutcome { task, changed: outcome.changed, previous })
    }

    pub fn resolve_attachment_path(root: &Path, rel_path: &str) -> Result<PathBuf, String> {
        Self::resolve_attachment_path_typed(root, rel_path).map_err(|e| e.to_string())
    }

    /// Typed variant of [`Self::resolve_attachment_path`] (DEV-58): REST
    /// routes classify the failure by variant instead of matching on
    /// message text. `Invalid` keeps the path-safety validation guards a
    /// client error, `Missing` means no stored blob exists under the root,
    /// and `RootUnavailable` is a server-side store-resolution failure.
    /// The string-returning wrapper above stays for CLI/MCP callers and
    /// produces identical messages.
    pub fn resolve_attachment_path_typed(root: &Path, rel_path: &str) -> Result<PathBuf, AttachmentPathError> {
        let rel = Path::new(rel_path);
        if rel_path.trim().is_empty() {
            return Err(AttachmentPathError::Invalid("Missing path"));
        }
        if rel.is_absolute() {
            return Err(AttachmentPathError::Invalid("Invalid attachment path"));
        }
        if rel.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(AttachmentPathError::Invalid("Invalid attachment path"));
        }

        let root_canon = fs::canonicalize(root).map_err(|e| AttachmentPathError::RootUnavailable(e.to_string()))?;
        let joined = Self::find_stored_file(root, rel_path).unwrap_or_else(|| root.join(rel));
        let joined_canon = fs::canonicalize(&joined).map_err(|_| AttachmentPathError::Missing)?;
        if !joined_canon.starts_with(&root_canon) {
            return Err(AttachmentPathError::Invalid("Invalid attachment path"));
        }
        Ok(joined_canon)
    }
}

/// Typed resolution failure for a stored attachment path (DEV-58). Display
/// strings match the legacy string errors exactly.
#[derive(Debug)]
pub enum AttachmentPathError {
    /// Path-syntax or safety-guard rejection (client fault).
    Invalid(&'static str),
    /// No stored blob exists under the attachments root.
    Missing,
    /// The attachments root itself could not be resolved (server fault).
    RootUnavailable(String),
}

impl std::fmt::Display for AttachmentPathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AttachmentPathError::Invalid(msg) => f.write_str(msg),
            AttachmentPathError::Missing => f.write_str("Attachment not found"),
            AttachmentPathError::RootUnavailable(msg) => f.write_str(msg),
        }
    }
}

/// The Markdown texts of a task that can show an attachment.
fn task_texts(task: &Task) -> impl Iterator<Item = &str> {
    let comments = task.comments.iter().flat_map(|comment| {
        let note = comment.answer.as_ref().and_then(|answer| answer.note.as_deref());
        std::iter::once(comment.text.as_str()).chain(note)
    });
    task.description.as_deref().into_iter().chain(comments)
}

/// The Markdown syntax in which attachment links are looked for.
const LINK_SYNTAX: Options = Options::ENABLE_TABLES.union(Options::ENABLE_FOOTNOTES);

/// `text` with each `[caption](attachment:<name>)`, picture or not, as
/// `[caption]`, and how many there were; `None` for `keep` links or fewer
/// (DEV-2478). A name in code, prose or a link definition stays.
pub fn shorten_attachment_links(text: &str, keep: usize) -> Option<(String, usize)> {
    if text.matches("attachment:").count() <= keep {
        return None;
    }
    // What to leave out, and the links and pictures the event is in: where the
    // caption ends so far, and whether to shorten it.
    let mut cuts = Vec::new();
    let mut open: Vec<(usize, bool)> = Vec::new();
    let mut count = 0;
    for (event, range) in Parser::new_ext(text, LINK_SYNTAX).into_offset_iter() {
        match event {
            Event::Start(Tag::Link { link_type, dest_url, .. } | Tag::Image { link_type, dest_url, .. }) => {
                let caption = range.start + if text[range.start..].starts_with('!') { 2 } else { 1 };
                open.push((caption, link_type == LinkType::Inline && dest_url.starts_with("attachment:")));
                continue;
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                if let Some((caption_end, true)) = open.pop()
                    && let Some(bracket) = text[caption_end..range.end].find(']')
                {
                    count += 1;
                    if text[range.start..].starts_with('!') {
                        cuts.push(range.start..range.start + 1);
                    }
                    cuts.push(caption_end + bracket + 1..range.end);
                }
            }
            _ => {}
        }
        if let Some((caption_end, _)) = open.last_mut() {
            *caption_end = range.end.max(*caption_end);
        }
    }
    if count <= keep {
        return None;
    }
    cuts.sort_unstable_by_key(|cut| cut.start);
    let mut short = String::with_capacity(text.len());
    let mut from = 0;
    for cut in cuts {
        short.push_str(&text[from..cut.start]);
        from = cut.end;
    }
    short.push_str(&text[from..]);
    Some((short, count))
}

/// Whether `text` has a Markdown link or picture to `attachment:<name>` with
/// a name `is_target` accepts. As in the web UI, a name in prose or code is
/// no link.
fn links_attachment(text: &str, is_target: impl Fn(&str) -> bool) -> bool {
    // Most texts link nothing; don't parse those.
    text.contains("attachment")
        && Parser::new_ext(text, LINK_SYNTAX).any(|event| match event {
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => dest_url.strip_prefix("attachment:").is_some_and(&is_target),
            _ => false,
        })
}

fn strip_hash_suffix(stem: &str) -> Option<&str> {
    // Supports both legacy `name-<32hex>` and new `name.<32hex>` formats.
    // Stored attachment names are sanitized to ASCII, so byte slicing is safe.
    if stem.len() < 33 {
        return None;
    }
    let bytes = stem.as_bytes();
    let delim = bytes[stem.len() - 33];
    if delim != b'-' && delim != b'.' {
        return None;
    }

    let hash = &stem[stem.len() - 32..];
    if !hash.bytes().all(|b: u8| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(&stem[..stem.len() - 33])
}

/// Store name for a file with this stem, extension and content hash.
fn stored_name(stem: &str, ext: Option<&str>, hash_tag: &str) -> String {
    let base_stem = if stem.is_empty() { "file" } else { stem };
    let mut filename = format!("{}.{}", truncate_component(base_stem, 80), hash_tag);
    if let Some(ext) = ext {
        filename.push('.');
        filename.push_str(&truncate_component(ext, 10));
    }
    filename
}

/// How a stored name carries its content hash. When several files hold the same
/// content, the greatest form is the one to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum StoredForm {
    /// `name.<hash>`: the uploaded name had no extension.
    NoExtension,
    /// `name-<hash>.ext`, from older versions.
    Dash,
    /// `name.<hash>.ext`
    Dot,
}

/// The content hash in a stored name, lowercase, and the form it is in.
pub(crate) fn stored_hash(file_rel: &str) -> Option<(String, StoredForm)> {
    let leaf = Path::new(file_rel).file_name().and_then(OsStr::to_str).unwrap_or("").trim();
    let is_hash = |tag: &str| tag.len() == 32 && tag.bytes().all(|b| b.is_ascii_hexdigit());

    if let Some((_, tag)) = leaf.rsplit_once('.')
        && is_hash(tag)
    {
        return Some((tag.to_ascii_lowercase(), StoredForm::NoExtension));
    }

    let stem = match leaf.rsplit_once('.') {
        Some((left, right)) if !left.is_empty() && !right.is_empty() => left,
        _ => leaf,
    };
    [('.', StoredForm::Dot), ('-', StoredForm::Dash)].into_iter().find_map(|(separator, form)| {
        let (_, tag) = stem.rsplit_once(separator)?;
        is_hash(tag).then(|| (tag.to_ascii_lowercase(), form))
    })
}

fn sanitize_original_filename(input: &str) -> String {
    let leaf = Path::new(input).file_name().and_then(OsStr::to_str).unwrap_or("");
    let trimmed = leaf.trim();
    if trimmed.is_empty() {
        return "file".to_string();
    }

    let mut out = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch.is_whitespace() {
            out.push('-');
        }
    }

    let out = out.trim_matches('-').trim_end_matches('.');
    // Nothing usable is left before the extension (`画面.png`): keep the
    // extension under the fallback name. A dotfile (`.gitignore`) has no
    // extension; its name is what follows the dot (DEV-2419).
    let is_dotfile = trimmed.trim_end_matches('.').rfind('.') == Some(0);
    if !is_dotfile
        && let Some((stem, ext)) = out.rsplit_once('.')
        && stem.chars().all(|ch| matches!(ch, '.' | '-'))
    {
        return format!("file.{ext}");
    }

    let out = out.trim_matches('.').to_string();
    if out.is_empty() { "file".to_string() } else { out }
}

fn split_stem_ext(filename: &str) -> (String, Option<String>) {
    let path = Path::new(filename);
    let stem = path.file_stem().and_then(OsStr::to_str).unwrap_or("").to_string();
    let ext = path.extension().and_then(OsStr::to_str).map(|s| s.to_ascii_lowercase());
    (stem, ext)
}

fn truncate_component(value: &str, max_len: usize) -> String {
    if value.chars().count() <= max_len {
        return value.to_string();
    }
    value.chars().take(max_len).collect::<String>()
}

/// Guard for the per-store attachments coordination lock. Dropping it
/// releases the underlying fs2 lock; the lock file itself stays behind.
pub struct AttachmentStoreGuard {
    _file: crate::storage::safety::StorageLock,
}

impl Drop for AttachmentStoreGuard {
    fn drop(&mut self) {
        #[cfg(test)]
        STORE_LOCKS_HELD.with(|cell| cell.set(cell.get().saturating_sub(1)));
    }
}

// Test-only count of attachment store locks currently held on this thread.
// ReferenceService::dispatch_post_commit asserts it is zero so reference
// automation provably runs only after store locks drop.
#[cfg(test)]
thread_local! {
    static STORE_LOCKS_HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Fault injection for tests of the upload store/attach/cleanup sequence.
/// Thread-local, like the DEV-55 transaction fault hooks: production code
/// paths can never trigger it. lotar-lib's unit tests inject these faults,
/// and `cfg(test)` doesn't reach across crates (DEV-634), so the checks are
/// always compiled and the setters are public and hidden.
#[doc(hidden)]
pub mod upload_fault {
    use std::cell::{Cell, RefCell};
    use std::sync::mpsc::{Receiver, Sender};

    thread_local! {
        static FAIL_NEXT_ATTACH: Cell<bool> = const { Cell::new(false) };
        static PARK_AFTER_STORE: RefCell<Option<(Sender<()>, Receiver<()>)>> =
            const { RefCell::new(None) };
    }

    /// Make the next attach on this thread fail after the blob was stored.
    pub fn fail_next_attach() {
        FAIL_NEXT_ATTACH.with(|cell| cell.set(true));
    }

    pub(crate) fn take_fail_next_attach() -> bool {
        FAIL_NEXT_ATTACH.with(|cell| cell.replace(false))
    }

    /// Park the next store->attach transition on this thread: signal
    /// `stored` once the blob exists, then block until `release`.
    pub fn arm_park_after_store(stored: Sender<()>, release: Receiver<()>) {
        PARK_AFTER_STORE.with(|slot| *slot.borrow_mut() = Some((stored, release)));
    }

    pub(crate) fn park_after_store_if_armed() {
        PARK_AFTER_STORE.with(|slot| {
            if let Some((stored, release)) = slot.borrow_mut().take() {
                let _ = stored.send(());
                // Bounded by the test, which always sends release or drops
                // the sender (recv then errors and the park ends).
                let _ = release.recv();
            }
        });
    }
}
