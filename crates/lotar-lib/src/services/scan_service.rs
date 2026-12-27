use crate::api_types::{ScanEntry, ScanPartialFile, ScanRequest, ScanResponse, ScanSummary, TaskCreate};
use crate::cli::validation::CliValidator;
use crate::config::manager::ConfigManager;
use crate::config::types::ResolvedConfig;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::scanner;
use crate::services::task_service::TaskService;
use crate::storage::manager::Storage;
use crate::types::{CustomFields, custom_value_string};
use crate::utils::paths::repo_relative_display;
use crate::utils::scan::{
    InlineAttrs, ScanConfigSnapshot, configured_line_scanner, merge_signal_words, parse_inline_attributes, refresh_code_reference, replace_line_contents,
    scan_config_from_manager, strip_bracket_attributes, validate_source_write, write_source,
};
use crate::utils::time;
use crate::workspace::TasksDirectoryResolver;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(crate) const STATUS_CREATED: &str = "created";
pub(crate) const STATUS_UPDATED: &str = "updated";
pub(crate) const STATUS_SKIPPED: &str = "skipped";
pub(crate) const STATUS_FAILED: &str = "failed";

const ACTION_CREATE: &str = "create";
const ACTION_REFRESH: &str = "refresh";
const ACTION_SKIP: &str = "skip";

pub(crate) const EXTERNAL_KEY: &str = "External ticket mention: no local task";

/// Whether a finding can become a ticket, judged before anything is written,
/// so the CLI and REST scans refuse the same lines, previewed or applied.
pub(crate) struct FindingCheck<'a> {
    pub(crate) line_scanner: &'a scanner::Scanner,
    pub(crate) strip_attributes: bool,
    tasks_root: &'a Path,
    project: String,
    config: Result<ResolvedConfig, String>,
}

impl<'a> FindingCheck<'a> {
    pub(crate) fn new(line_scanner: &'a scanner::Scanner, tasks_root: &'a Path, project: &str, strip_attributes: bool) -> Self {
        let project = crate::utils::project::resolve_project_input(project, tasks_root);
        let config = TaskService::resolve_config_for_mutation(tasks_root, &project).map_err(|err| err.to_string());
        Self { line_scanner, strip_attributes, tasks_root, project, config }
    }

    /// The line and the comment on it that scan may read and edit.
    pub(crate) fn comment<'c>(&self, path: &Path, contents: &'c str, line_number: usize) -> Result<(&'c str, &'c str), String> {
        let line = contents.lines().nth(line_number - 1).ok_or("Source line disappeared")?;
        let range = self.line_scanner.matched_source_comment_range(path, contents, line_number).ok_or("Cannot establish a safe scan comment boundary")?;
        Ok((line, &line[range]))
    }

    /// The comment's attributes, valid for the project and in stored form.
    /// Without a `type`, a signal word that names one of the project's issue
    /// types gives it (DEV-1948).
    pub(crate) fn attributes(&self, path: &Path, contents: &str, line_number: usize, comment: &str) -> Result<InlineAttrs, String> {
        self.line_scanner
            .suggest_source_insertion(path, contents, line_number, "SCAN-NEW", self.strip_attributes)
            .ok_or("Cannot safely insert a task key into source")?;
        let config = self.config.as_ref().map_err(Clone::clone)?;
        let mut attrs = self.validated(parse_inline_attributes(comment), config).map_err(|err| err.to_string())?;
        if attrs.task_type.is_none()
            && let Some(word) = self.line_scanner.signal_word(comment).map(str::to_lowercase)
        {
            attrs.task_type = config.issue_types.values.iter().find(|name| name.as_str().to_lowercase() == word).map(ToString::to_string);
        }
        Ok(attrs)
    }

    fn validated(&self, mut attrs: InlineAttrs, config: &ResolvedConfig) -> LoTaRResult<InlineAttrs> {
        let validator = CliValidator::new(config).with_people(self.tasks_root, Some(&self.project), None);
        if let Some(priority) = &attrs.priority {
            validator.validate_priority(priority)?;
        }
        if let Some(task_type) = &attrs.task_type {
            validator.validate_task_type(task_type)?;
        }
        if let Some(effort) = &mut attrs.effort {
            validator.validate_effort(effort).map_err(|err| format!("Effort '{effort}': {err}"))?;
            *effort = crate::utils::effort::parse_effort(effort)?.canonical;
        }
        if let Some(due) = &mut attrs.due {
            *due = validator.parse_due_date(due)?;
        }
        for tag in &mut attrs.tags {
            *tag = validator.validate_tag(tag)?;
        }
        for (name, value) in &attrs.fields {
            validator.validate_custom_field(name, value).map_err(|err| format!("Attribute '{name}': {err}"))?;
        }
        if let Some(assignee) = &mut attrs.assignee {
            if config.auto_populate_members {
                *assignee = validator.validate_assignee_allow_unknown(assignee)?;
            } else {
                *assignee = validator.validate_assignee(assignee)?;
                // `@me` passes the check above whoever it is.
                let mut probe = crate::storage::task::Task::new(self.tasks_root.to_path_buf(), String::new(), crate::types::Priority::from(""));
                probe.assignee = crate::utils::identity::resolve_me_alias_for_project(assignee, Some(self.tasks_root), Some(&self.project));
                validator.ensure_task_membership(&probe)?;
            }
        }
        Ok(attrs)
    }
}

/// Whether a key in a comment names a task here, under its current ID.
/// Unknown keys belong to another tracker.
pub(crate) fn local_task_exists(tasks_root: &Path, key: &str) -> bool {
    let current = crate::storage::moves::current_id(tasks_root, key);
    crate::storage::TaskId::parse(&current).is_ok_and(|id| Storage::try_open(tasks_root).and_then(|storage| storage.get(&current, &id.project)).is_some())
}

pub struct ScanService;

impl ScanService {
    pub fn run(resolver: &TasksDirectoryResolver, request: ScanRequest) -> LoTaRResult<ScanResponse> {
        // Tasks from comments don't take the developer's branch or folder
        // as their type, priority, status or tags (DEV-287).
        let _no_inference = crate::utils::task_intel::InferencePaused::new();
        Self::run_with_source_writer(resolver, request, write_source)
    }

    fn run_with_source_writer(
        resolver: &TasksDirectoryResolver,
        request: ScanRequest,
        mut source_writer: impl FnMut(&Path, &str, &str) -> Result<(), String>,
    ) -> LoTaRResult<ScanResponse> {
        let dry_run = request.dry_run;
        let mut warnings = Vec::new();
        let mut info = Vec::new();
        let mut summary = ScanSummary::default();

        let default_root = resolver.path.parent().map(|p| p.to_path_buf()).or_else(crate::project::get_project_path).unwrap_or_else(|| PathBuf::from("."));
        let reanchor = request.reanchor;
        // DEV-119: anchor pruning only covers explicitly requested paths;
        // a request without paths covers the whole workspace.
        let anchor_scope: Vec<PathBuf> = request.paths.iter().map(PathBuf::from).collect();
        let roots: Vec<PathBuf> = if request.paths.is_empty() { vec![default_root] } else { request.paths.into_iter().map(PathBuf::from).collect() };

        for root in &roots {
            if !root.exists() {
                return Err(LoTaRError::ValidationError(format!("Path '{}' does not exist", root.display())));
            }
        }

        let project_hint = request.project.as_ref().and_then(|value| {
            let trimmed = value.trim();
            if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
        });
        let project_name = project_hint.clone().unwrap_or_else(|| crate::project::get_effective_project_name(resolver));

        let scan_config = resolve_scan_config(resolver, project_hint.as_deref());

        let strip_attributes = request.strip_attributes.unwrap_or(scan_config.strip_attributes);

        let final_words = merge_signal_words(&scan_config.signal_words, &scan_config.issue_type_words);

        let mut all_results = Vec::new();
        let mut all_mentions = Vec::new();
        let mut partial_files = Vec::new();
        for root in roots {
            let mut scan = scanner::Scanner::new(root)
                .with_include_ext(&request.include)
                .with_exclude_ext(&request.exclude)
                .with_modified_only(request.modified_only)
                .with_mention_tracking(scan_config.enable_mentions);

            if !final_words.is_empty() {
                scan = scan.with_signal_words(&final_words);
            }

            scan = scan
                .with_issue_type_words(&scan_config.issue_type_words)
                .with_ticket_detection(scan_config.ticket_patterns.as_deref(), scan_config.enable_ticket_words);
            let (results, mentions) = scan.scan_with_mentions();
            all_results.extend(results);
            all_mentions.extend(mentions);
            partial_files.extend(
                scan.partial_files().iter().map(|partial| ScanPartialFile { file: repo_relative_display(&partial.file_path), lines: partial.lines.clone() }),
            );
        }
        partial_files.sort_by(|a, b| a.file.cmp(&b.file));
        partial_files.dedup();

        all_results.sort_by(|a, b| a.file_path.cmp(&b.file_path).then(a.line_number.cmp(&b.line_number)));
        all_mentions.sort_by(|a, b| a.file_path.cmp(&b.file_path).then(a.line_number.cmp(&b.line_number)));

        let line_scanner =
            configured_line_scanner(scan_config.ticket_patterns.as_deref(), scan_config.enable_ticket_words, &final_words, &scan_config.issue_type_words);

        let check = FindingCheck::new(&line_scanner, &resolver.path, &project_name, strip_attributes);

        let target_keys = build_target_keys(&request.targets);

        let mut entries = Vec::new();
        let mut storage = if dry_run { None } else { Some(Storage::new(&resolver.path.clone())) };

        for entry in all_results {
            let rel_path = repo_relative_display(&entry.file_path);
            let key = target_key(&rel_path, entry.line_number);
            if !target_keys.is_empty() && !target_keys.contains(&key) {
                continue;
            }

            let read = std::fs::read_to_string(&entry.file_path).map_err(|err| err.to_string()).and_then(|source| {
                check
                    .comment(&entry.file_path, &source, entry.line_number)
                    .map(|(line, comment)| (line.to_string(), comment.to_string()))
                    .map(|(line, comment)| (source, line, comment))
            });
            let (source, original_line, comment) = match read {
                Ok(read) => read,
                Err(err) => {
                    let scan_entry = ScanEntry {
                        status: STATUS_FAILED.to_string(),
                        action: ACTION_SKIP.to_string(),
                        file: rel_path.clone(),
                        line: entry.line_number,
                        title: entry.title.clone(),
                        annotation: entry.annotation.clone(),
                        code_reference: format!("{}#{}", rel_path, entry.line_number),
                        existing_key: None,
                        task_id: None,
                        original_line: None,
                        updated_line: None,
                        message: Some(err),
                    };
                    summary.failed += 1;
                    entries.push(scan_entry);
                    continue;
                }
            };
            let existing_key = line_scanner.extract_ticket_key_from_line(&comment);
            let external = existing_key.as_deref().is_some_and(|key| !local_task_exists(&resolver.path, key));
            let action = if existing_key.is_none() {
                ACTION_CREATE
            } else if scan_config.enable_mentions && !external {
                ACTION_REFRESH
            } else {
                ACTION_SKIP
            };

            let skip_reason = if external { EXTERNAL_KEY } else { "No changes" };

            if dry_run {
                let (status, message, updated_line) = match action {
                    ACTION_CREATE => match check.attributes(&entry.file_path, &source, entry.line_number, &comment) {
                        Ok(_) => {
                            let placeholder_id = format!("{}-NEW", project_name);
                            let proposed =
                                line_scanner.suggest_source_insertion(&entry.file_path, &source, entry.line_number, &placeholder_id, strip_attributes);
                            (STATUS_CREATED, Some("Dry run: would create task".to_string()), proposed)
                        }
                        Err(reason) => (STATUS_FAILED, Some(reason), None),
                    },
                    ACTION_REFRESH => (STATUS_UPDATED, Some("Dry run: would refresh reference".to_string()), None),
                    _ => (STATUS_SKIPPED, Some(skip_reason.to_string()), None),
                };

                let scan_entry = ScanEntry {
                    status: status.to_string(),
                    action: action.to_string(),
                    file: rel_path.clone(),
                    line: entry.line_number,
                    title: entry.title.clone(),
                    annotation: entry.annotation.clone(),
                    code_reference: format!("{}#{}", rel_path, entry.line_number),
                    existing_key: existing_key.clone(),
                    task_id: None,
                    original_line: Some(original_line.clone()),
                    updated_line,
                    message,
                };
                update_summary(&mut summary, status);
                entries.push(scan_entry);
                continue;
            }

            let status_result = match action {
                ACTION_CREATE => {
                    let mut task_id = None;
                    let mut updated_line = None;

                    let title = coerce_entry_title(&entry.title, &rel_path, entry.line_number);
                    let prepared = (|| {
                        let contents = std::fs::read_to_string(&entry.file_path).map_err(|e| e.to_string())?;
                        if contents != source {
                            return Err("Source changed while scanning".to_string());
                        }
                        let attrs = check.attributes(&entry.file_path, &source, entry.line_number, &comment)?;
                        validate_source_write(&entry.file_path)?;
                        Ok(attrs)
                    })();
                    let created = match prepared.map_err(LoTaRError::ValidationError).and_then(|inline_attrs| {
                        let task_create = TaskCreate {
                            title,
                            project: Some(project_name.clone()),
                            status: None,
                            priority: inline_attrs.priority,
                            task_type: inline_attrs.task_type,
                            reporter: None,
                            assignee: inline_attrs.assignee,
                            due_date: inline_attrs.due,
                            effort: inline_attrs.effort,
                            description: None,
                            tags: inline_attrs.tags,
                            acceptance_criteria: Vec::new(),
                            relationships: None,
                            custom_fields: build_custom_fields(inline_attrs.fields),
                            sprints: Vec::new(),
                            releases: Vec::new(),
                        };
                        storage
                            .as_mut()
                            .ok_or_else(|| LoTaRError::ValidationError("Storage unavailable".to_string()))
                            .and_then(|storage| TaskService::create(storage, task_create))
                    }) {
                        Ok(task) => {
                            task_id = Some(task.id.clone());
                            Ok(task.id)
                        }
                        Err(err) => Err(err),
                    };

                    match created {
                        Ok(created_id) => {
                            let code_ref = format!("{}#{}", rel_path, entry.line_number);
                            let applied = (|| -> Result<(), String> {
                                let storage = storage.as_mut().ok_or("Storage unavailable")?;
                                update_task_code_reference(storage, &created_id, &code_ref, &scanner::KeyMentions::default()).map_err(|e| e.to_string())?;

                                let proposed =
                                    line_scanner.suggest_source_insertion(&entry.file_path, &source, entry.line_number, &created_id, strip_attributes);

                                let next_line = proposed.ok_or("Cannot safely insert task key")?;
                                replace_line(&entry.file_path, &source, entry.line_number, &next_line, &mut source_writer)?;
                                updated_line = Some(next_line);
                                Ok(())
                            })();
                            match applied {
                                Ok(()) => (STATUS_CREATED, task_id, updated_line, None),
                                Err(error) => {
                                    let project = created_id.rsplit_once('-').map(|(p, _)| p).unwrap_or("");
                                    let rollback = storage
                                        .as_mut()
                                        .ok_or_else(|| LoTaRError::ValidationError("Storage unavailable".to_string()))
                                        .and_then(|storage| storage.delete(&created_id, project));
                                    match rollback {
                                        Ok(true) => (STATUS_FAILED, None, None, Some(error)),
                                        result => (STATUS_FAILED, task_id, None, Some(format!("{error}; rollback of {created_id} failed: {result:?}"))),
                                    }
                                }
                            }
                        }
                        Err(err) => (STATUS_FAILED, task_id, None, Some(err.to_string())),
                    }
                }
                ACTION_REFRESH => {
                    if let Some(task_id) = existing_key.as_deref() {
                        let code_ref = format!("{}#{}", rel_path, entry.line_number);
                        let mentions = line_scanner.key_mentions(&entry.file_path, &source, task_id);
                        let updated = storage
                            .as_mut()
                            .ok_or_else(|| LoTaRError::ValidationError("Storage unavailable".to_string()))
                            .and_then(|storage| update_task_code_reference(storage, task_id, &code_ref, &mentions));
                        match updated {
                            Ok(_) => (STATUS_UPDATED, Some(task_id.to_string()), None, None),
                            Err(err) => (STATUS_FAILED, Some(task_id.to_string()), None, Some(err.to_string())),
                        }
                    } else {
                        (STATUS_SKIPPED, None, None, Some("No existing key".to_string()))
                    }
                }
                _ => (STATUS_SKIPPED, None, None, Some(skip_reason.to_string())),
            };

            let (status, task_id, updated_line, message) = status_result;

            let scan_entry = ScanEntry {
                status: status.to_string(),
                action: action.to_string(),
                file: rel_path.clone(),
                line: entry.line_number,
                title: entry.title.clone(),
                annotation: entry.annotation.clone(),
                code_reference: format!("{}#{}", rel_path, entry.line_number),
                existing_key: existing_key.clone(),
                task_id,
                original_line: Some(original_line.clone()),
                updated_line,
                message,
            };
            update_summary(&mut summary, status);
            entries.push(scan_entry);
        }

        // Safe known-ticket mention path: bare known-ID comment mentions never
        // create tasks and never edit source; they only anchor existing tasks.
        // Runs after the entry loop so tasks created in this run are anchored too.
        for mention in all_mentions {
            let rel_path = repo_relative_display(&mention.file_path);
            let key = target_key(&rel_path, mention.line_number);
            if !target_keys.is_empty() && !target_keys.contains(&key) {
                continue;
            }
            let task_id = mention.uuid.clone();
            let original_line = std::fs::read_to_string(&mention.file_path)
                .ok()
                .and_then(|contents| contents.lines().nth(mention.line_number - 1).map(|line| line.to_string()))
                .unwrap_or_default();
            let scan_entry = ScanEntry {
                status: String::new(),
                action: ACTION_REFRESH.to_string(),
                file: rel_path.clone(),
                line: mention.line_number,
                title: mention.title.clone(),
                annotation: mention.annotation.clone(),
                code_reference: format!("{}#{}", rel_path, mention.line_number),
                existing_key: Some(task_id.clone()),
                task_id: None,
                original_line: Some(original_line),
                updated_line: None,
                message: None,
            };

            // Unknown or external ticket mentions do not imply a local task exists.
            if !local_task_exists(&resolver.path, &task_id) {
                let scan_entry =
                    ScanEntry { status: STATUS_SKIPPED.to_string(), action: ACTION_SKIP.to_string(), message: Some(EXTERNAL_KEY.to_string()), ..scan_entry };
                update_summary(&mut summary, STATUS_SKIPPED);
                entries.push(scan_entry);
                continue;
            }

            if dry_run {
                let scan_entry = ScanEntry {
                    status: STATUS_UPDATED.to_string(),
                    task_id: Some(task_id.clone()),
                    message: Some("Dry run: would refresh reference".to_string()),
                    ..scan_entry
                };
                update_summary(&mut summary, STATUS_UPDATED);
                entries.push(scan_entry);
                continue;
            }

            // Only live mentions are anchored; source may have changed since discovery.
            let live = std::fs::read_to_string(&mention.file_path)
                .map(|contents| line_scanner.key_mentions(&mention.file_path, &contents, &task_id))
                .unwrap_or_default();
            if !live.read.contains(&mention.line_number) {
                let scan_entry = ScanEntry {
                    status: STATUS_SKIPPED.to_string(),
                    action: ACTION_SKIP.to_string(),
                    message: Some("Mention is no longer live".to_string()),
                    ..scan_entry
                };
                update_summary(&mut summary, STATUS_SKIPPED);
                entries.push(scan_entry);
                continue;
            }

            let code_ref = format!("{}#{}", rel_path, mention.line_number);
            let updated = storage
                .as_mut()
                .ok_or_else(|| LoTaRError::ValidationError("Storage unavailable".to_string()))
                .and_then(|storage| update_task_code_reference(storage, &task_id, &code_ref, &live));
            let (status, task_id, message) = match updated {
                Ok(_) => (STATUS_UPDATED, Some(task_id.clone()), None),
                Err(err) => (STATUS_FAILED, Some(task_id.clone()), Some(err.to_string())),
            };
            let scan_entry = ScanEntry { status: status.to_string(), task_id, message, ..scan_entry };
            update_summary(&mut summary, status);
            entries.push(scan_entry);
        }

        // `reanchor` is an explicit opt-in: relocate drifted anchors and
        // remove dead ones within the requested paths. Without it the REST
        // scan only refreshes anchors at the findings it processed.
        if reanchor {
            use crate::services::scan_anchor_service::{AnchorPassOptions, DEFAULT_RELOCATION_WINDOW, run_anchor_pass};
            let mut anchor_storage = Storage::new(&resolver.path.clone());
            let repo_root = crate::utils::git::find_repo_root(&resolver.path);
            // Tasks may exist by now: the response still lists them.
            match run_anchor_pass(
                &mut anchor_storage,
                &line_scanner,
                repo_root.as_deref(),
                &AnchorPassOptions { scope: &anchor_scope, prune_dead: true, dry_run, window: DEFAULT_RELOCATION_WINDOW },
                |_| Ok(()),
            ) {
                Ok(report) => info.extend(report.messages(dry_run)),
                Err(err) => warnings.push(format!("Anchor maintenance failed: {err}")),
            }
        }

        let status = if summary.failed > 0 || !warnings.is_empty() { "partial" } else { "ok" };

        Ok(ScanResponse { status: status.to_string(), dry_run, project: Some(project_name), summary, warnings, info, partial_files, entries })
    }
}

pub(crate) fn update_summary(summary: &mut ScanSummary, status: &str) {
    match status {
        STATUS_CREATED => summary.created += 1,
        STATUS_UPDATED => summary.updated += 1,
        STATUS_SKIPPED => summary.skipped += 1,
        STATUS_FAILED => summary.failed += 1,
        _ => {}
    }
}

fn resolve_scan_config(resolver: &TasksDirectoryResolver, project: Option<&str>) -> ScanConfigSnapshot {
    match ConfigManager::new_manager_with_tasks_dir_readonly(resolver.path.as_path()).ok() {
        Some(manager) => scan_config_from_manager(&manager, project),
        // API fallback: scanner defaults with mention tracking on and
        // attribute stripping forced on.
        None => ScanConfigSnapshot::service_fallback(),
    }
}

fn build_custom_fields(fields: Vec<(String, String)>) -> Option<CustomFields> {
    if fields.is_empty() {
        return None;
    }
    let mut custom: CustomFields = CustomFields::new();
    for (key, value) in fields {
        custom.insert(key, custom_value_string(value));
    }
    Some(custom)
}

fn replace_line(
    path: &Path,
    contents: &str,
    line_number: usize,
    new_line: &str,
    source_writer: &mut impl FnMut(&Path, &str, &str) -> Result<(), String>,
) -> Result<(), String> {
    let updated = replace_line_contents(contents, line_number, new_line)
        .ok_or_else(|| format!("Line {} is out of range (max {})", line_number, contents.lines().count()))?;
    source_writer(path, contents, &updated).map_err(|e| format!("Failed to write {}: {}", path.display(), e))?;
    Ok(())
}

pub(crate) fn update_task_code_reference(storage: &mut Storage, task_id: &str, code_ref: &str, mentions: &scanner::KeyMentions) -> LoTaRResult<bool> {
    // A comment naming an old ID anchors the task it became (DEV-183).
    let current = crate::storage::moves::current_id(&storage.root_path, task_id);
    let task_id = current.as_str();
    let derived = crate::storage::TaskId::parse(task_id).map_err(|err| LoTaRError::InvalidTaskId(format!("{task_id}: {err}")))?.project;

    // Preserve lookup errors without publishing the possibly stale lookup result.
    storage.get(task_id, &derived).ok_or_else(|| LoTaRError::TaskNotFound(task_id.to_string()))?;

    let outcome = storage.mutate_task(task_id, |fresh| {
        let changed = refresh_code_reference(&mut fresh.references, code_ref, mentions, &fresh.history);
        if changed {
            fresh.modified = time::now_rfc3339();
        }
        Ok(changed)
    })?;
    Ok(outcome.changed)
}

/// The title of a ticket made from a finding, for the CLI and REST: the
/// comment's text without its `[key=value]` blocks (they set the ticket's
/// fields), or the finding's place when no text is left.
pub(crate) fn coerce_entry_title(title: &str, rel_path: &str, line: usize) -> String {
    let stripped = strip_bracket_attributes(title);
    let text = if stripped == title {
        title.trim().to_string()
    } else {
        // A title that lost a block gets single spaces throughout.
        stripped.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    if text.is_empty() { format!("TODO in {}:{}", rel_path, line) } else { text }
}

fn normalize_target_path(value: &str) -> String {
    value.trim().replace('\\', "/")
}

fn target_key(file: &str, line: usize) -> String {
    format!("{}:{}", normalize_target_path(file), line)
}

fn build_target_keys(targets: &[crate::api_types::ScanTarget]) -> HashSet<String> {
    targets.iter().map(|target| target_key(&target.file, target.line)).collect()
}

#[cfg(test)]
mod scan_service_tests {
    use super::ScanService;
    use crate::api_types::{ScanRequest, ScanTarget};
    use crate::storage::manager::Storage;
    use crate::workspace::TasksDirectoryResolver;
    use std::path::PathBuf;

    #[test]
    fn source_changed_after_prepare_rolls_back_only_losing_task() {
        let temp = tempfile::tempdir().unwrap();
        let tasks_dir = temp.path().join(".tasks");
        std::fs::create_dir(&tasks_dir).unwrap();
        let source = temp.path().join("main.rs");
        std::fs::write(&source, "// TODO: contested source\n").unwrap();
        let resolver = TasksDirectoryResolver::resolve(Some(tasks_dir.to_str().unwrap()), None).unwrap();
        let request = ScanRequest {
            paths: vec![source.display().to_string()],
            include: vec![],
            exclude: vec![],
            project: Some("SAFE".into()),
            dry_run: false,
            strip_attributes: None,
            reanchor: false,
            modified_only: false,
            targets: vec![],
        };
        let mut winner_id = String::new();
        let response = ScanService::run_with_source_writer(&resolver, request, |path, expected, updated| {
            crate::utils::scan::write_source_with_prepared(path, expected, updated, || {
                // Deterministic editor hook: replacement is fully prepared, but
                // the compare/rename critical section has not started yet.
                let mut storage = crate::storage::manager::Storage::new(&tasks_dir);
                let task = crate::storage::task::Task::new(tasks_dir.clone(), "winning task".into(), crate::types::Priority::new("medium"));
                winner_id = storage.add(&task, "SAFE", None).map_err(|error| error.to_string())?;
                std::fs::write(path, format!("// TODO ({winner_id}): competing editor\n")).map_err(|error| error.to_string())
            })
        })
        .unwrap();
        assert_eq!(response.summary.created, 0);
        assert_eq!(response.summary.failed, 1);
        assert!(response.entries[0].task_id.is_none());
        assert!(response.entries[0].message.as_deref().unwrap().contains("Source changed while scanning"));
        assert_eq!(std::fs::read_to_string(&source).unwrap(), format!("// TODO ({winner_id}): competing editor\n"));
        let tasks = crate::storage::manager::Storage::new(&tasks_dir).search(&Default::default());
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].0, winner_id);
        assert_eq!(tasks[0].1.title, "winning task");
        assert!(!std::fs::read_dir(temp.path()).unwrap().any(|entry| { entry.unwrap().file_name().to_string_lossy().starts_with(".lotar-scan-") }));
    }

    struct BareMentionFixture {
        temp: tempfile::TempDir,
        resolver: TasksDirectoryResolver,
        file_path: PathBuf,
        original: String,
    }

    impl BareMentionFixture {
        fn new(source_line: &str) -> Self {
            let temp = tempfile::tempdir().expect("tempdir");
            let tasks_dir = temp.path().join(".tasks");
            std::fs::create_dir(&tasks_dir).expect("create tasks dir");
            let src_dir = temp.path().join("src");
            std::fs::create_dir_all(&src_dir).expect("create src dir");
            let file_path = src_dir.join("lib.rs");
            let original = format!("{source_line}\n");
            std::fs::write(&file_path, &original).expect("write file");
            let resolver = TasksDirectoryResolver::resolve(Some(tasks_dir.to_str().unwrap()), None).expect("resolve tasks dir");
            Self { temp, resolver, file_path, original }
        }

        fn tasks_dir(&self) -> PathBuf {
            self.temp.path().join(".tasks")
        }

        fn create_task(&self, project: &str) -> String {
            let mut storage = Storage::new(&self.tasks_dir());
            let task = crate::storage::task::Task::new(self.tasks_dir(), "existing task".into(), crate::types::Priority::new("medium"));
            storage.add(&task, project, None).expect("add task")
        }

        fn request(&self, dry_run: bool) -> ScanRequest {
            ScanRequest {
                paths: vec![self.temp.path().to_string_lossy().to_string()],
                include: Vec::new(),
                exclude: Vec::new(),
                project: Some("SAFE".into()),
                dry_run,
                strip_attributes: None,
                reanchor: false,
                modified_only: false,
                targets: Vec::<ScanTarget>::new(),
            }
        }
    }

    /// DEV-119: REST `reanchor` runs the shared anchor pass only on request,
    /// limited to the requested paths, and reports through `info`.
    #[test]
    fn scan_service_reanchor_prunes_dead_anchors_within_paths_only() {
        let fixture = BareMentionFixture::new("// SAFE-1 bare mention without signal word");
        fixture.create_task("SAFE");
        let root = fixture.temp.path();
        let live = format!("{}#1", fixture.file_path.display());
        let dead_inside = format!("{}#2", root.join("src/gone.rs").display());
        let dead_outside = format!("{}#3", root.join("other/gone.rs").display());
        let mut storage = Storage::new(&fixture.tasks_dir());
        let mut task = storage.get("SAFE-1", "SAFE").unwrap();
        task.references = [&live, &dead_inside, &dead_outside]
            .into_iter()
            .map(|code| crate::types::ReferenceEntry { code: Some(code.clone()), ..Default::default() })
            .collect();
        storage.edit("SAFE-1", &task).unwrap();
        let codes =
            || -> Vec<String> { Storage::new(&fixture.tasks_dir()).get("SAFE-1", "SAFE").unwrap().references.into_iter().filter_map(|r| r.code).collect() };
        let src_request =
            |dry_run: bool, reanchor: bool| ScanRequest { paths: vec![root.join("src").to_string_lossy().to_string()], reanchor, ..fixture.request(dry_run) };

        // Without the flag nothing is pruned.
        let response = ScanService::run(&fixture.resolver, src_request(false, false)).unwrap();
        assert!(response.info.is_empty(), "{:?}", response.info);
        assert_eq!(codes().len(), 3);

        // Dry run reports and writes nothing.
        let response = ScanService::run(&fixture.resolver, src_request(true, true)).unwrap();
        assert_eq!(response.info, vec![format!("Would remove dead anchor {dead_inside} from SAFE-1.")]);
        assert_eq!(codes().len(), 3);

        let response = ScanService::run(&fixture.resolver, src_request(false, true)).unwrap();
        assert_eq!(response.info, vec![format!("Removed dead anchor {dead_inside} from SAFE-1.")]);
        assert_eq!(codes(), vec![live.clone(), dead_outside.clone()]);
    }

    #[test]
    fn scan_service_refreshes_reference_for_bare_known_mention() {
        let fixture = BareMentionFixture::new("// SAFE-1 bare mention without signal word");
        let task_id = fixture.create_task("SAFE");
        assert_eq!(task_id, "SAFE-1");

        let response = ScanService::run(&fixture.resolver, fixture.request(false)).unwrap();
        assert_eq!(response.summary.created, 0);
        assert_eq!(response.summary.updated, 1);
        assert_eq!(response.entries.len(), 1);
        let entry = &response.entries[0];
        assert_eq!(entry.action, "refresh");
        assert_eq!(entry.existing_key.as_deref(), Some("SAFE-1"));
        assert_eq!(entry.task_id.as_deref(), Some("SAFE-1"));
        assert!(entry.code_reference.ends_with("src/lib.rs#1"));

        // Mention tracking never rewrites source text.
        assert_eq!(std::fs::read_to_string(&fixture.file_path).unwrap(), fixture.original);

        let storage = Storage::new(&fixture.tasks_dir());
        let task = storage.get("SAFE-1", "SAFE").expect("task exists");
        assert!(
            task.references.iter().any(|r| r.code.as_deref().is_some_and(|c| c.ends_with("src/lib.rs#1"))),
            "expected code anchor for bare mention: {:?}",
            task.references
        );
    }

    #[test]
    fn scan_service_bare_mentions_never_create_unknown_tasks() {
        let fixture = BareMentionFixture::new("// OTHER-9 external ticket mention");
        fixture.create_task("SAFE");

        let response = ScanService::run(&fixture.resolver, fixture.request(false)).unwrap();
        assert_eq!(response.summary.created, 0);
        assert_eq!(response.summary.failed, 0);
        assert_eq!(response.entries.len(), 1);
        let entry = &response.entries[0];
        assert_eq!(entry.action, "skip");
        assert_eq!(entry.existing_key.as_deref(), Some("OTHER-9"));

        assert!(!fixture.tasks_dir().join("OTHER").exists());
        assert_eq!(std::fs::read_to_string(&fixture.file_path).unwrap(), fixture.original);
    }

    #[test]
    fn scan_service_skips_bare_mentions_when_mentions_disabled() {
        let fixture = BareMentionFixture::new("// SAFE-1 bare mention while disabled");
        let task_id = fixture.create_task("SAFE");
        assert_eq!(task_id, "SAFE-1");
        std::fs::write(fixture.tasks_dir().join("SAFE").join("config.yml"), "scan_enable_mentions: false\n").expect("write project config");

        let response = ScanService::run(&fixture.resolver, fixture.request(false)).unwrap();
        assert_eq!(response.summary.created, 0);
        assert_eq!(response.summary.updated, 0);
        assert!(response.entries.is_empty());

        let storage = Storage::new(&fixture.tasks_dir());
        let task = storage.get("SAFE-1", "SAFE").expect("task exists");
        assert!(task.references.is_empty(), "mentions disabled must not anchor: {:?}", task.references);
    }

    #[test]
    fn scan_service_mixed_signal_and_bare_mentions_are_idempotent() {
        let fixture = BareMentionFixture::new("// TODO (SAFE-1): signal\n// SAFE-1 bare mention");
        fixture.create_task("SAFE");
        ScanService::run(&fixture.resolver, fixture.request(false)).unwrap();
        let task_path = fixture.tasks_dir().join("SAFE/1.yml");
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
        for path in [&task_path, &fixture.file_path] {
            std::fs::File::options().write(true).open(path).unwrap().set_modified(old).unwrap();
        }
        let before = std::fs::read(&task_path).unwrap();
        for _ in 0..3 {
            ScanService::run(&fixture.resolver, fixture.request(false)).unwrap();
            let task = Storage::new(&fixture.tasks_dir()).get("SAFE-1", "SAFE").unwrap();
            assert_eq!(task.references.len(), 2, "unchanged scan grew anchors");
            assert_eq!(std::fs::read(&task_path).unwrap(), before);
            assert_eq!(std::fs::metadata(&task_path).unwrap().modified().unwrap(), old);
            assert_eq!(std::fs::read_to_string(&fixture.file_path).unwrap(), fixture.original);
            assert_eq!(std::fs::metadata(&fixture.file_path).unwrap().modified().unwrap(), old);
        }
        let moved = "// TODO (SAFE-1): signal\n\nlet fake = \"(SAFE-1)\";\n// SAFE-1 bare mention\n";
        std::fs::write(&fixture.file_path, moved).unwrap();
        ScanService::run(&fixture.resolver, fixture.request(false)).unwrap();
        let task = Storage::new(&fixture.tasks_dir()).get("SAFE-1", "SAFE").unwrap();
        assert_eq!(task.references.len(), 2, "relocation duplicated an existing live anchor");
        assert!(task.references[0].code.as_deref().unwrap().ends_with("src/lib.rs#1"));
        assert!(task.references[1].code.as_deref().unwrap().ends_with("src/lib.rs#4"));
        assert_eq!(std::fs::read_to_string(&fixture.file_path).unwrap(), moved);
    }

    #[test]
    fn scan_service_bare_mention_dry_run_preserves_task_and_source() {
        let fixture = BareMentionFixture::new("// SAFE-1 bare mention");
        fixture.create_task("SAFE");
        let task_path = fixture.tasks_dir().join("SAFE/1.yml");
        let before = std::fs::read(&task_path).unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
        for path in [&task_path, &fixture.file_path] {
            std::fs::File::options().write(true).open(path).unwrap().set_modified(old).unwrap();
        }
        let response = ScanService::run(&fixture.resolver, fixture.request(true)).unwrap();
        assert!(response.dry_run);
        assert_eq!(response.summary.created, 0);
        assert_eq!(response.summary.updated, 1);
        assert_eq!(std::fs::read(&task_path).unwrap(), before);
        assert_eq!(std::fs::metadata(&task_path).unwrap().modified().unwrap(), old);
        assert_eq!(std::fs::read_to_string(&fixture.file_path).unwrap(), fixture.original);
        assert_eq!(std::fs::metadata(&fixture.file_path).unwrap().modified().unwrap(), old);
    }

    #[test]
    fn scan_service_dry_run_reports_create_action() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo_path = temp.path();
        let tasks_dir = repo_path.join(".tasks");
        std::fs::create_dir_all(&tasks_dir).expect("create tasks dir");
        let src_dir = repo_path.join("src");
        std::fs::create_dir_all(&src_dir).expect("create src dir");
        let file_path = src_dir.join("lib.rs");
        std::fs::write(&file_path, "// TODO: Add retry logic\n").expect("write file");

        let resolver = TasksDirectoryResolver::resolve(Some(tasks_dir.to_str().unwrap()), None).expect("resolve tasks dir");

        let request = ScanRequest {
            paths: vec![repo_path.to_string_lossy().to_string()],
            include: Vec::new(),
            exclude: Vec::new(),
            project: None,
            dry_run: true,
            strip_attributes: None,
            reanchor: false,
            modified_only: false,
            targets: Vec::<ScanTarget>::new(),
        };

        let response = ScanService::run(&resolver, request).expect("scan run");
        assert_eq!(response.summary.created, 1);
        assert_eq!(response.entries.len(), 1);
        let entry = &response.entries[0];
        assert_eq!(entry.action, "create");
        assert!(entry.code_reference.contains("src/lib.rs#1"));
    }
}

#[cfg(test)]
mod reference_mutation_tests {
    use super::ScanService;
    use crate::api_types::ScanRequest;
    use crate::cli::ScanArgs;
    use crate::cli::handlers::{CommandHandler, ScanHandler};
    use crate::output::{LogLevel, OutputFormat, OutputRenderer};
    use crate::storage::manager::Storage;
    use crate::storage::operations::before_task_write;
    use crate::storage::task::Task;
    use crate::types::{Priority, ReferenceEntry, TaskComment, custom_value_string};
    use crate::workspace::TasksDirectoryResolver;
    use std::cell::{Cell, RefCell};
    use std::fs;
    use std::rc::Rc;

    #[derive(Clone, Copy)]
    enum Surface {
        Cli,
        Service,
    }

    fn run(surface: Surface, resolver: &TasksDirectoryResolver, source: &std::path::Path) {
        let paths = vec![source.to_string_lossy().to_string()];
        match surface {
            Surface::Cli => {
                ScanHandler::execute(
                    ScanArgs {
                        paths,
                        include: Vec::new(),
                        exclude: Vec::new(),
                        detailed: false,
                        context: 0,
                        dry_run: false,
                        strip_attributes: None,
                        reanchor: false,
                        modified_only: false,
                    },
                    Some("SAFE"),
                    resolver,
                    &OutputRenderer::new(OutputFormat::Json, LogLevel::Error),
                )
                .unwrap();
            }
            Surface::Service => {
                let response = ScanService::run(resolver, ScanRequest { paths, project: Some("SAFE".into()), ..Default::default() }).unwrap();
                assert_eq!(response.summary.failed, 0);
                assert_eq!(response.entries.len(), 1);
                assert_eq!(response.entries[0].task_id.as_deref(), Some("SAFE-1"));
                assert_eq!(response.summary.created + response.summary.updated, 1);
            }
        }
    }

    fn preserves_concurrent_edits(surface: Surface, source: &str, create: bool) {
        for already_anchored in [false, true] {
            // A private parent prevents lookup from discovering sibling test workspaces.
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("workspace");
            let tasks = root.join(".tasks");
            fs::create_dir_all(&tasks).unwrap();
            fs::write(tasks.join("config.yml"), "default:\n  project: SAFE\n  reporter: tester\nauto:\n  identity: false\n").unwrap();
            let source_path = root.join("main.rs");
            fs::write(&source_path, source).unwrap();
            let resolver = TasksDirectoryResolver::resolve(Some(tasks.to_str().unwrap()), None).unwrap();
            if !create {
                let mut storage = Storage::new(&tasks);
                let task = Task::new(tasks.clone(), "existing task".into(), Priority::new("medium"));
                assert_eq!(storage.add(&task, "SAFE", None).unwrap(), "SAFE-1");
            }

            let edited = Rc::new(Cell::new(false));
            let was_edited = Rc::clone(&edited);
            let committed_bytes = Rc::new(RefCell::new(None));
            let editor_bytes = Rc::clone(&committed_bytes);
            let editor_tasks = tasks.clone();
            let desired_anchor = format!("{}#1", source_path.display());
            let _guard = before_task_write::install(&tasks, "SAFE-1", move || {
                let mut editor = Storage::new(&editor_tasks);
                editor
                    .mutate_task("SAFE-1", |fresh| {
                        fresh.comments.push(TaskComment::new("2026-10-20T00:00:00Z".into(), None, "concurrent comment".into()));
                        fresh.references.push(ReferenceEntry { code: Some("other.rs#7".into()), ..Default::default() });
                        if already_anchored {
                            fresh.references.push(ReferenceEntry { code: Some(desired_anchor), ..Default::default() });
                        }
                        fresh.modified = "2000-01-01T00:00:00Z".into();
                        fresh.custom_fields.insert("severity".into(), custom_value_string("high"));
                        fresh.extra_fields.insert("user_meta".into(), serde_yaml_ng::from_str("nested: {enabled: true, labels: [one, two]}").unwrap());
                        Ok(true)
                    })
                    .unwrap();
                let task_path = editor_tasks.join("SAFE/1.yml");
                let formatted = format!("# Concurrent editor formatting\n{}", fs::read_to_string(&task_path).unwrap());
                fs::write(&task_path, formatted).unwrap();
                *editor_bytes.borrow_mut() = Some(fs::read(&task_path).unwrap());
                was_edited.set(true);
            });

            run(surface, &resolver, &source_path);
            assert!(edited.get(), "concurrent editor was not exercised");
            let updated = Storage::new(&tasks).get("SAFE-1", "SAFE").unwrap();
            if already_anchored {
                assert_eq!(updated.modified, "2000-01-01T00:00:00Z");
                assert_eq!(fs::read(tasks.join("SAFE/1.yml")).unwrap(), *committed_bytes.borrow().as_ref().unwrap());
            } else {
                assert_ne!(updated.modified, "2000-01-01T00:00:00Z");
            }
            assert_eq!(updated.comments.len(), 1, "concurrent comment was lost");
            assert_eq!(updated.comments[0].text, "concurrent comment");
            assert_eq!(updated.custom_fields.get("severity"), Some(&custom_value_string("high")));
            assert_eq!(updated.extra_fields.get("user_meta"), Some(&serde_yaml_ng::from_str("nested: {enabled: true, labels: [one, two]}").unwrap()));
            assert_eq!(updated.references.len(), 2, "concurrent reference was lost");
            assert!(updated.references.iter().any(|r| r.code.as_deref() == Some("other.rs#7")));
            assert!(updated.references.iter().any(|r| { r.code.as_deref().is_some_and(|code| code.ends_with("main.rs#1")) }));
            let expected_source = if create { "// TODO (SAFE-1): create task\n" } else { source };
            assert_eq!(fs::read_to_string(&source_path).unwrap(), expected_source);

            // An unchanged repeat must preserve user formatting and both file mtimes.
            let task_path = tasks.join("SAFE/1.yml");
            let formatted = format!("# User-owned formatting\n{}user_layout: {{flag: 'yes'}}\n", fs::read_to_string(&task_path).unwrap());
            fs::write(&task_path, &formatted).unwrap();
            let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
            for path in [&task_path, &source_path] {
                fs::File::options().write(true).open(path).unwrap().set_modified(old).unwrap();
            }
            run(surface, &resolver, &source_path);
            assert_eq!(fs::read_to_string(&task_path).unwrap(), formatted);
            assert_eq!(fs::read_to_string(&source_path).unwrap(), expected_source);
            for path in [&task_path, &source_path] {
                assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), old);
            }
        }
    }

    #[test]
    fn cli_create_preserves_concurrent_edits() {
        preserves_concurrent_edits(Surface::Cli, "// TODO: create task\n", true);
    }

    #[test]
    fn cli_known_todo_preserves_concurrent_edits() {
        preserves_concurrent_edits(Surface::Cli, "// TODO (SAFE-1): existing task\n", false);
    }

    #[test]
    fn cli_bare_mention_preserves_concurrent_edits() {
        preserves_concurrent_edits(Surface::Cli, "// SAFE-1 bare mention\n", false);
    }

    #[test]
    fn service_create_preserves_concurrent_edits() {
        preserves_concurrent_edits(Surface::Service, "// TODO: create task\n", true);
    }

    #[test]
    fn service_known_todo_preserves_concurrent_edits() {
        preserves_concurrent_edits(Surface::Service, "// TODO (SAFE-1): existing task\n", false);
    }

    #[test]
    fn service_bare_mention_preserves_concurrent_edits() {
        preserves_concurrent_edits(Surface::Service, "// SAFE-1 bare mention\n", false);
    }
}
