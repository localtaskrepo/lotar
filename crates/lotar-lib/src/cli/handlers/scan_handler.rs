use crate::api_types::ScanSummary;
use crate::cli::ScanArgs;
use crate::cli::handlers::AddHandler;
use crate::cli::handlers::CommandHandler;
use crate::cli::handlers::task::context::TaskCommandContext;
use crate::errors::LoTaRResult;
use crate::output::OutputRenderer;
use crate::project;
use crate::scanner;
use crate::services::scan_anchor_service::{AnchorPassOptions, AnchorWriter, DEFAULT_RELOCATION_WINDOW, moved_message, run_anchor_pass};
use crate::services::scan_service::{
    EXTERNAL_KEY, FindingCheck, STATUS_CREATED, STATUS_FAILED, STATUS_SKIPPED, local_task_exists, refresh_status, update_summary,
};
use crate::utils::paths::scanned_file_display;
use crate::utils::scan::{
    ScanConfigSnapshot, configured_line_scanner, merge_signal_words, replace_line_contents, scan_config_from_manager, validate_source_write, write_source,
};
use crate::workspace::TasksDirectoryResolver;
use std::path::PathBuf;

/// One finding's result, as `--format json` lists it.
struct FindingOutcome {
    status: &'static str,
    task_id: Option<String>,
    message: Option<String>,
}

/// What every finding of one run shares.
struct FindingRun<'a> {
    resolver: &'a TasksDirectoryResolver,
    renderer: &'a OutputRenderer,
    args: &'a ScanArgs,
    check: FindingCheck<'a>,
    /// Passed to the created task; `None` lets `add` choose.
    project: Option<&'a str>,
    /// The key a dry run shows.
    preview_id: String,
    enable_mentions: bool,
}

impl FindingRun<'_> {
    /// Create or refresh the task of one finding. An error concerns this
    /// line only and leaves neither a task nor a changed source.
    fn apply(&self, writer: &mut AnchorWriter, entry: &scanner::Reference) -> Result<FindingOutcome, String> {
        let json = matches!(self.renderer.format, crate::output::OutputFormat::Json);
        let contents = std::fs::read_to_string(&entry.file_path).map_err(|err| err.to_string())?;
        let (line, comment) = self.check.comment(entry, &contents)?;
        if let Some(key) = self.check.line_scanner.extract_ticket_key_from_line(comment) {
            // A keyed finding gets no patch; --detailed still shows
            // its one header plus the matched comment (DEV-1279).
            if self.args.detailed && !json {
                self.renderer.emit_raw_stdout(format_args!("  📄 {}:{}\n      {}", entry.file_path.display(), entry.line_number, line));
            }
            return self.refresh(writer, entry, &contents, key);
        }

        let attrs = self.check.attributes(entry, &contents, comment)?;
        if self.args.dry_run {
            let (new_line, _) = self.keyed_source(entry, &contents, &self.preview_id)?;
            if !json {
                self.renderer.emit_raw_stdout(self.patch(entry, &contents, &new_line));
            }
            return Ok(FindingOutcome { status: STATUS_CREATED, task_id: None, message: Some("Dry run: would create task".to_string()) });
        }

        validate_source_write(&entry.file_path)?;
        let rel = scanned_file_display(&entry.file_path, &self.resolver.path);
        let add_args = crate::cli::AddArgs {
            // Same title as the REST scan, never an empty one (DEV-285).
            title: crate::services::scan_service::coerce_entry_title(&entry.title, &rel, entry.line_number),
            task_type: attrs.task_type,
            priority: attrs.priority,
            status: None,
            reporter: None,
            assignee: attrs.assignee,
            effort: attrs.effort,
            due: attrs.due,
            description: None,
            tags: attrs.tags,
            fields: attrs.fields,
            finding: None,
            bundle: None,
            relationships: Default::default(),
            dry_run: false,
            explain: false,
        };
        let task_id = AddHandler::execute(add_args, self.project, self.resolver, self.renderer).map_err(|err| err.to_string())?;
        let new_line = self.link_source(writer, entry, &contents, &task_id).map_err(|err| rollback_created_task(self.resolver, &task_id, err))?;
        if !json {
            self.renderer.emit_raw_stdout(self.patch(entry, &contents, &new_line));
        }
        Ok(FindingOutcome { status: STATUS_CREATED, task_id: Some(task_id), message: None })
    }

    /// Reference the source line from the new task, then write the task's
    /// key into it. Returns the new line.
    fn link_source(&self, writer: &mut AnchorWriter, entry: &scanner::Reference, contents: &str, task_id: &str) -> Result<String, String> {
        writer.refresh(self.check.line_scanner, &entry.file_path, contents, task_id, entry.line_number).map_err(|err| err.to_string())?;
        let (new_line, updated) = self.keyed_source(entry, contents, task_id)?;
        write_source(&entry.file_path, contents, &updated).map_err(|err| format!("Failed to write {}: {err}", entry.file_path.display()))?;
        Ok(new_line)
    }

    /// The finding's line with `task_id` after the signal word, and the whole
    /// source with that line.
    fn keyed_source(&self, entry: &scanner::Reference, contents: &str, task_id: &str) -> Result<(String, String), String> {
        let new_line =
            self.check.line_scanner.suggest_source_insertion(entry, contents, task_id, self.check.strip_attributes).ok_or("Cannot safely insert task key")?;
        let updated = replace_line_contents(contents, entry.line_number, &new_line).ok_or("Source line disappeared")?;
        Ok((new_line, updated))
    }

    /// Movement/relocation resilience: the task of an existing key keeps a
    /// code reference for this file and line.
    fn refresh(&self, writer: &mut AnchorWriter, entry: &scanner::Reference, contents: &str, key: String) -> Result<FindingOutcome, String> {
        let skipped = |reason: &str| Ok(FindingOutcome { status: STATUS_SKIPPED, task_id: None, message: Some(reason.to_string()) });
        if !local_task_exists(&self.resolver.path, &key) {
            return skipped(EXTERNAL_KEY);
        }
        if !self.enable_mentions {
            return skipped("No changes");
        }
        let (task_id, refresh) = writer.refresh(self.check.line_scanner, &entry.file_path, contents, &key, entry.line_number).map_err(|err| err.to_string())?;
        for (old, new) in &refresh.moved {
            self.renderer.emit_info(moved_message(self.args.dry_run, &task_id, old, new));
        }
        let (status, message) = refresh_status(refresh.changed, self.args.dry_run);
        Ok(FindingOutcome { status, task_id: Some(key), message })
    }

    fn patch(&self, entry: &scanner::Reference, contents: &str, new_line: &str) -> String {
        let context = if self.args.detailed { self.args.context } else { 0 };
        format_patch(&entry.file_path, entry.line_number, &contents.lines().collect::<Vec<_>>(), new_line, context)
    }
}

/// Handler for scan command
pub struct ScanHandler;

impl CommandHandler for ScanHandler {
    type Args = ScanArgs;
    type Result = LoTaRResult<()>;

    fn execute(args: Self::Args, _project: Option<&str>, _resolver: &TasksDirectoryResolver, renderer: &OutputRenderer) -> Self::Result {
        renderer.log_info("scan: begin");
        // Tasks from comments don't take the developer's branch or folder
        // as their type, priority, status or tags (DEV-287).
        let _no_inference = crate::utils::task_intel::InferencePaused::new();
        let default_root = project::get_project_path().unwrap_or_else(|| PathBuf::from("."));
        let roots: Vec<PathBuf> = if args.paths.is_empty() { vec![default_root] } else { args.paths.iter().map(PathBuf::from).collect() };

        // DEV-119: anchor maintenance only touches anchors under explicitly
        // scanned paths; a scan without paths covers the whole workspace.
        let anchor_scope: Vec<PathBuf> = if args.paths.is_empty() { Vec::new() } else { roots.clone() };

        // Validate all roots exist
        for root in &roots {
            if !root.exists() {
                return Err(format!("Path '{}' does not exist", root.display()).into());
            }
        }

        if !matches!(renderer.format, crate::output::OutputFormat::Json) {
            if roots.len() == 1 {
                renderer.emit_info(format_args!("Scanning {} for TODO comments...", roots[0].display()));
            } else {
                let joined = roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", ");
                renderer.emit_info(format_args!("Scanning multiple paths: {}", joined));
            }
        }

        // Resolve effective project early for config purposes (so project overrides apply)
        let mut project_resolver = crate::cli::project::ProjectResolver::new(_resolver).map_err(|e| format!("Failed to initialize project resolver: {}", e))?;
        // A dry run must not save a detected default project.
        let resolved_project =
            if args.dry_run && _project.is_none() { Ok(project_resolver.preview_default_project()) } else { project_resolver.resolve_project("", _project) };
        let effective_project = resolved_project.as_ref().ok().filter(|project| !project.is_empty()).cloned();

        // Load config (global or project-specific) to obtain scan settings.
        // When no configuration can be read at all, fall back to scanner
        // defaults with mention tracking left enabled (CLI behavior).
        let scan_cfg = match crate::config::manager::ConfigManager::new_manager_with_tasks_dir_readonly(_resolver.path.as_path()).ok() {
            Some(mgr) => scan_config_from_manager(&mgr, effective_project.as_deref()),
            None => ScanConfigSnapshot::cli_fallback(),
        };
        let final_words = merge_signal_words(&scan_cfg.signal_words, &scan_cfg.issue_type_words);
        let projects = crate::utils::project::workspace_prefixes(&_resolver.path);
        let line_scanner =
            configured_line_scanner(&projects, scan_cfg.ticket_patterns.as_deref(), scan_cfg.enable_ticket_words, &final_words, &scan_cfg.issue_type_words);

        let mut all_results = Vec::new();
        let mut all_mentions = Vec::new();
        let mut partial_files = Vec::new();
        let mut unread_files = Vec::new();
        for root in roots {
            renderer.log_debug(format_args!("scan: scanning path={}", root.display()));
            let mut scanner = scanner::Scanner::new(root)
                .with_include_ext(&args.include)
                .with_exclude_ext(&args.exclude)
                .with_modified_only(args.modified_only)
                .with_mention_tracking(scan_cfg.enable_mentions);
            if !final_words.is_empty() {
                scanner = scanner.with_signal_words(&final_words);
            }
            scanner = scanner
                .with_issue_type_words(&scan_cfg.issue_type_words)
                .with_projects(&projects)
                .with_ticket_detection(scan_cfg.ticket_patterns.as_deref(), scan_cfg.enable_ticket_words);
            let (mut results, mut mentions) = scanner.scan_with_mentions();
            all_results.append(&mut results);
            all_mentions.append(&mut mentions);
            partial_files.extend_from_slice(scanner.partial_files());
            unread_files.extend_from_slice(scanner.unread_files());
        }
        partial_files.sort_by(|a, b| a.file_path.cmp(&b.file_path));
        partial_files.dedup();
        unread_files.sort_by(|a, b| a.file_path.cmp(&b.file_path));
        unread_files.dedup();

        // Ensure deterministic ordering across roots
        all_results.sort_by(|a, b| a.file_path.cmp(&b.file_path).then(a.line_number.cmp(&b.line_number)));
        all_mentions.sort_by(|a, b| a.file_path.cmp(&b.file_path).then(a.line_number.cmp(&b.line_number)));

        let json = matches!(renderer.format, crate::output::OutputFormat::Json);
        let mut findings: Vec<serde_json::Value> = Vec::new();
        let mut summary = ScanSummary::default();
        let mut writer = AnchorWriter::new(&_resolver.path, args.dry_run);
        if all_results.is_empty() {
            if !json {
                renderer.emit_success("No TODO comments found.");
            }
        } else {
            renderer.emit_info(format_args!("Found {} TODO comment(s):", all_results.len()));
            resolved_project?;

            // Resolve config to decide attribute stripping policy if not overridden
            let cfg_strip = if let Some(p) = effective_project.as_deref() {
                project_resolver.get_project_config(p).map_err(|e| format!("Failed to resolve project config: {}", e))?.scan_strip_attributes
            } else {
                project_resolver.get_config().scan_strip_attributes
            };
            let project = effective_project.clone().unwrap_or_else(|| crate::project::get_effective_project_name(_resolver));
            let run = FindingRun {
                resolver: _resolver,
                renderer,
                args: &args,
                check: FindingCheck::new(&line_scanner, &_resolver.path, &project, args.strip_attributes.unwrap_or(cfg_strip)),
                // As given: `add` records the name of a project it starts.
                project: _project.or(effective_project.as_deref()),
                preview_id: format!("{project}-NEW"),
                enable_mentions: scan_cfg.enable_mentions,
            };
            // A failed line is reported and the run goes on: earlier lines
            // already have their tasks (DEV-1628).
            for entry in &all_results {
                let outcome = run.apply(&mut writer, entry).unwrap_or_else(|reason| {
                    if !json {
                        renderer.emit_error(format_args!("{}:{}: {reason}", entry.file_path.display(), entry.line_number));
                    }
                    FindingOutcome { status: STATUS_FAILED, task_id: None, message: Some(reason) }
                });
                update_summary(&mut summary, outcome.status);
                findings.push(serde_json::json!({
                    "file": scanned_file_display(&entry.file_path, &_resolver.path),
                    "line": entry.line_number,
                    "title": entry.title,
                    "key": (!entry.uuid.is_empty()).then_some(&entry.uuid),
                    "annotation": entry.annotation,
                    "status": outcome.status,
                    "task_id": outcome.task_id,
                    "message": outcome.message,
                }));
            }
        }

        // Do not mutate existing tasks before new source edits are done. A
        // scan without findings still relocates the anchors of existing tasks.
        let mut warnings = Vec::new();
        if let Err(err) = Self::reanchor_with_before_apply(_resolver, renderer, &mut writer, &anchor_scope, args.reanchor, |_| Ok(())) {
            warnings.push(format!("Anchor maintenance failed: {err}"));
        }
        if !args.dry_run && summary.created > 0 && !json {
            renderer.emit_success(format_args!("Applied {} update(s).", summary.created));
        }

        // Safe known-ticket mention path: bare known-ID comment mentions never
        // create tasks and never edit source; they only anchor existing tasks.
        // Runs after the create loop so tasks created in this run are anchored too.
        if scan_cfg.enable_mentions && !all_mentions.is_empty() {
            warnings.extend(Self::refresh_bare_mentions(_resolver, renderer, &mut writer, &line_scanner, &all_mentions));
        }

        let failed = summary.failed;
        // An envelope like the other commands (DEV-283).
        if json {
            renderer.emit_json(&serde_json::json!({
                "status": if failed > 0 || !warnings.is_empty() { "partial" } else { "ok" },
                "dry_run": args.dry_run,
                "count": findings.len(),
                "summary": summary,
                "findings": findings,
                "warnings": warnings,
                "partial_files": partial_files.iter().map(|partial| serde_json::json!({ "file": scanned_file_display(&partial.file_path, &_resolver.path), "lines": partial.lines })).collect::<Vec<_>>(),
                "unread_files": unread_files.iter().map(|unread| serde_json::json!({ "file": scanned_file_display(&unread.file_path, &_resolver.path), "reason": unread.reason })).collect::<Vec<_>>(),
            }));
        } else {
            for warning in &warnings {
                renderer.emit_warning(warning);
            }
            let hint = if args.detailed { "" } else { " (--detailed lists them)" };
            if !partial_files.is_empty() {
                if args.detailed {
                    for partial in &partial_files {
                        renderer.emit_raw_stdout(format_args!("  {}:{}", partial.file_path.display(), partial.stops()));
                    }
                }
                renderer.emit_info(format_args!("{} file(s) read only in part, a TODO in the rest may be missing{hint}.", partial_files.len()));
            }
            if !unread_files.is_empty() {
                if args.detailed {
                    for unread in &unread_files {
                        renderer.emit_raw_stdout(format_args!("  {}: {}", unread.file_path.display(), unread.reason));
                    }
                }
                renderer.emit_info(format_args!("{} file(s) could not be read, their TODOs are missing{hint}.", unread_files.len()));
            }
        }
        if failed > 0 {
            return Err(format!("{failed} of {} TODO comment(s) failed; the rest of the scan ran.", all_results.len()).into());
        }
        if !warnings.is_empty() {
            return Err(format!("{} reference update(s) failed; the rest of the scan ran.", warnings.len()).into());
        }
        Ok(())
    }
}

fn rollback_created_task(resolver: &TasksDirectoryResolver, task_id: &str, error: String) -> String {
    let result = task_id.rsplit_once('-').ok_or_else(|| "Invalid created task ID".to_string()).and_then(|(project, _)| {
        crate::storage::manager::Storage::new(&resolver.path.clone())
            .delete(task_id, project)
            .map_err(|e| e.to_string())
            .and_then(|deleted| if deleted { Ok(()) } else { Err("Created task was not removed".to_string()) })
    });
    match result {
        Ok(()) => error,
        Err(rollback) => format!("{error}; rollback of {task_id} failed: {rollback}"),
    }
}

// custom_fields-based source_refs helper removed; we now use Task.references with code anchors

/// A finding's patch: `📄 path:line`, then diff style the `context` lines
/// around it (`  ` prefix), the old line (`- `) and the new one (`+ `).
/// Context belongs to its finding, not a header of its own (DEV-1222).
fn format_patch(path: &std::path::Path, line_number: usize, lines: &[&str], new_line: &str, context: usize) -> String {
    use std::fmt::Write as _;
    let mut patch = format!("  📄 {}:{}", path.display(), line_number);
    let first = line_number.saturating_sub(context).max(1);
    let last = (line_number + context).min(lines.len());
    for (index, text) in lines.iter().enumerate().take(last).skip(first - 1) {
        if index + 1 == line_number {
            let _ = write!(patch, "\n    - {text}\n    + {new_line}");
        } else {
            let _ = write!(patch, "\n      {text}");
        }
    }
    patch
}

impl ScanHandler {
    /// Anchor bare known-ticket mentions: comment lines carrying an existing
    /// ticket key without a signal word. Never creates tasks (unknown or
    /// external keys are skipped) and never edits source text. Returns the
    /// mentions that failed.
    fn refresh_bare_mentions(
        resolver: &TasksDirectoryResolver,
        renderer: &OutputRenderer,
        writer: &mut AnchorWriter,
        line_scanner: &scanner::Scanner,
        mentions: &[scanner::Reference],
    ) -> Vec<String> {
        let mut anchored = 0usize;
        let mut failures = Vec::new();
        for entry in mentions {
            let task_id = entry.uuid.as_str();
            // Unknown or external ticket mentions do not imply a local task exists.
            if !local_task_exists(&resolver.path, task_id) {
                continue;
            }
            let Ok(contents) = std::fs::read_to_string(&entry.file_path) else {
                continue;
            };
            if !line_scanner.key_mentions(&entry.file_path, &contents, task_id).read.contains(&entry.line_number) {
                // Source changed since discovery; only live mentions are anchored.
                continue;
            }
            match writer.refresh(line_scanner, &entry.file_path, &contents, task_id, entry.line_number) {
                Ok((task_id, refresh)) => {
                    for (old, new) in &refresh.moved {
                        renderer.emit_info(moved_message(writer.dry_run(), &task_id, old, new));
                    }
                    anchored += usize::from(refresh.changed && refresh.moved.is_empty());
                }
                Err(err) => failures.push(format!("{}:{}: {err}", entry.file_path.display(), entry.line_number)),
            }
        }
        if anchored > 0 {
            renderer.emit_info(format_args!("{} {anchored} bare mention(s).", if writer.dry_run() { "Would anchor" } else { "Anchored" }));
        }
        failures
    }

    /// Anchor maintenance after a scan (DEV-119): relocation runs on every
    /// scan, `prune_dead` (`--reanchor`) additionally removes dead anchors.
    /// `before_apply` fires after planning and immediately before each task
    /// write: the callback can simulate a concurrent editor landing between
    /// the search snapshot and the updated references.
    fn reanchor_with_before_apply(
        resolver: &crate::workspace::TasksDirectoryResolver,
        renderer: &crate::output::OutputRenderer,
        writer: &mut AnchorWriter,
        scope: &[PathBuf],
        prune_dead: bool,
        before_apply: impl FnMut(&str) -> LoTaRResult<()>,
    ) -> LoTaRResult<()> {
        let ctx = match TaskCommandContext::for_reading(resolver, None, None) {
            Ok(ctx) => ctx,
            Err(_) => return Ok(()),
        };
        // Listed again: the scan may have started a project.
        let projects = crate::utils::project::workspace_prefixes(&resolver.path);
        let line_scanner = configured_line_scanner(&projects, ctx.config.scan_ticket_patterns.as_deref(), ctx.config.scan_enable_ticket_words, &[], &[]);
        // From outside any repository, the references of the paths given in the
        // tasks' repository count from its root (DEV-2392).
        let tasks_repo = || {
            let root = std::fs::canonicalize(crate::workspace::code_repo_root(&resolver.path)?).ok()?;
            let holds = |path: &PathBuf| std::fs::canonicalize(path).is_ok_and(|path| path.starts_with(&root));
            (!scope.is_empty() && scope.iter().all(holds)).then_some(root)
        };
        let repo_root = std::env::current_dir().ok().and_then(|cwd| crate::utils::git::find_repo_root(&cwd)).or_else(tasks_repo);
        let report = run_anchor_pass(
            writer,
            &line_scanner,
            repo_root.as_deref(),
            &AnchorPassOptions { scope, prune_dead, window: DEFAULT_RELOCATION_WINDOW },
            before_apply,
        )?;
        for message in report.messages(writer.dry_run()) {
            renderer.emit_info(format_args!("{}", message));
        }
        Ok(())
    }
}

#[cfg(test)]
mod reanchor_tests {
    use super::{AnchorWriter, ScanHandler};
    use crate::errors::LoTaRResult;
    use crate::output::{LogLevel, OutputFormat, OutputRenderer};
    use crate::types::ReferenceEntry;
    use crate::workspace::TasksDirectoryResolver;
    use std::path::PathBuf;

    struct ReanchorFixture {
        temp: tempfile::TempDir,
        resolver: TasksDirectoryResolver,
        task_id: String,
    }

    impl ReanchorFixture {
        /// Task SAFE-1 anchored at `main.rs#1` while the key now lives on a
        /// later line, so the re-anchor pass must relocate the anchor.
        fn new(source: &str) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let tasks_dir = temp.path().join(".tasks");
            std::fs::create_dir(&tasks_dir).unwrap();
            std::fs::write(temp.path().join("main.rs"), source).unwrap();
            let resolver = TasksDirectoryResolver::resolve(Some(tasks_dir.to_str().unwrap()), None).unwrap();
            let mut storage = crate::storage::manager::Storage::new(&tasks_dir);
            let task = crate::storage::task::Task::new(tasks_dir.clone(), "reanchor target".into(), crate::types::Priority::new("medium"));
            let task_id = storage.add(&task, "SAFE", None).unwrap();
            let mut task = storage.get(&task_id, "SAFE").unwrap();
            task.references = vec![ReferenceEntry { code: Some("main.rs#1".into()), ..Default::default() }];
            storage.edit(&task_id, &task).unwrap();
            Self { temp, resolver, task_id }
        }

        fn tasks_dir(&self) -> PathBuf {
            self.temp.path().join(".tasks")
        }

        fn run<F>(&self, before_apply: F) -> LoTaRResult<()>
        where
            F: FnMut(&str) -> LoTaRResult<()>,
        {
            let original_cwd = std::env::current_dir().unwrap();
            std::env::set_current_dir(self.temp.path()).unwrap();
            let renderer = OutputRenderer::new(OutputFormat::Text, LogLevel::Error);
            let mut writer = AnchorWriter::new(&self.tasks_dir(), false);
            let result = ScanHandler::reanchor_with_before_apply(&self.resolver, &renderer, &mut writer, &[], false, before_apply);
            std::env::set_current_dir(&original_cwd).unwrap();
            result
        }
    }

    #[test]
    fn reanchor_preserves_concurrent_task_edits() {
        let fixture = ReanchorFixture::new("// filler\n// filler two\n// SAFE-1: moved\n");
        let tasks_dir = fixture.tasks_dir();
        fixture
            .run(|task_id| {
                // Deterministic concurrent editor: lands between the search
                // snapshot and the task write, adding a comment, a code
                // reference, and a custom field that must all survive.
                let mut storage = crate::storage::manager::Storage::new(&tasks_dir);
                let mut fresh = storage.get(task_id, "SAFE").ok_or("task missing")?;
                fresh.comments.push(crate::types::TaskComment::new("2026-10-13T00:00:00Z".into(), None, "concurrent note".into()));
                fresh.references.push(ReferenceEntry { code: Some("other.rs#7".into()), ..Default::default() });
                fresh.custom_fields.insert("severity".into(), crate::types::custom_value_string("high"));
                storage.edit(task_id, &fresh)?;
                Ok(())
            })
            .unwrap();

        let verify = crate::storage::manager::Storage::new(&fixture.tasks_dir());
        let updated = verify.get(&fixture.task_id, "SAFE").unwrap();
        assert!(updated.references.iter().any(|r| r.code.as_deref() == Some("main.rs#3")), "re-anchor did not relocate: {:?}", updated.references);
        assert!(updated.references.iter().any(|r| r.code.as_deref() == Some("other.rs#7")), "concurrent reference lost: {:?}", updated.references);
        assert!(updated.comments.iter().any(|c| c.text == "concurrent note"), "concurrent comment lost: {:?}", updated.comments);
        assert!(updated.custom_fields.contains_key("severity"), "concurrent custom field lost: {:?}", updated.custom_fields);
    }

    #[test]
    fn reanchor_without_changes_never_rewrites_task_files() {
        let fixture = ReanchorFixture::new("// SAFE-1: still here\n");
        let task_path = fixture.tasks_dir().join("SAFE/1.yml");
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
        std::fs::File::options().write(true).open(&task_path).unwrap().set_modified(old).unwrap();
        let before = std::fs::read(&task_path).unwrap();
        fixture.run(|_| Err("no-op re-anchor must not apply any task write".into())).unwrap();
        assert_eq!(std::fs::read(&task_path).unwrap(), before);
        assert_eq!(std::fs::metadata(&task_path).unwrap().modified().unwrap(), old);
    }
}
