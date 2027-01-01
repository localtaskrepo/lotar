//! `lotar verify`: one read-only gate over a repository's tasks and source
//! (DEV-138). It validates the configuration, checks the relationships and
//! reports TODO comments the scanner would turn into tasks, and never writes
//! tasks, source, configuration, the Git index, stash or config.
//!
//! The working-tree mode reads the files on disk. The staged mode reads the
//! Git index instead: it copies the staged task files (and HEAD's, as the
//! baseline), the staged source files and the ignore files into a temporary
//! directory outside the repository and runs the same checks there, so a
//! partially staged file is judged by what the commit will hold.

use crate::config::resolution::default_priority_is_set;
use crate::config::unknown_keys::unknown_keys;
use crate::config::validation::errors::{ValidationError, ValidationResult};
use crate::config::validation::sync_mapping::validate_sync_mappings;
use crate::config::validation::{ConfigValidator, ValidationSeverity};
use crate::services::waiting_filter;
use crate::storage::TaskId;
use crate::storage::identity::TaskLookupError;
use crate::utils::project::workspace_prefixes;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The code of a file the scanner read only in part: valid source it can't
/// tell from a literal, so not something a commit has to fix.
const PARTLY_READ: &str = "partly_read";

/// The code of a file the scanner could not read, such as one in Latin-1.
const UNREAD: &str = "unread";

/// The files the scanner reads its ignore patterns from, in any folder.
const IGNORE_FILES: [&str; 3] = [".lotarignore", ".gitignore", ".ignore"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyMode {
    WorkingTree,
    Staged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyCheck {
    Git,
    Config,
    Relationships,
    Scan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifySeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyFinding {
    pub check: VerifyCheck,
    pub severity: VerifySeverity,
    pub code: String,
    /// Where: a config scope, task IDs, or `path:line` relative to the repository.
    pub location: String,
    pub message: String,
    /// Staged mode: HEAD has the same finding, so this commit didn't cause it.
    pub pre_existing: bool,
    /// Fails the run: an error, or a warning with `--strict`, that isn't
    /// pre-existing. A partly read file never does.
    pub blocking: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyReport {
    pub mode: VerifyMode,
    pub strict: bool,
    pub passed: bool,
    pub errors: usize,
    pub warnings: usize,
    pub blocking: usize,
    pub findings: Vec<VerifyFinding>,
}

/// Verify the tasks directory `tasks_dir` and the repository around it.
/// `Err` means the checks could not run (exit 2), not that they found problems.
pub fn verify(tasks_dir: &Path, mode: VerifyMode, strict: bool) -> Result<VerifyReport, String> {
    if !tasks_dir.is_dir() {
        return Err(format!("Tasks directory not found: {}", tasks_dir.display()));
    }
    let mut findings = match mode {
        VerifyMode::WorkingTree => {
            let source_root = crate::workspace::code_dir(tasks_dir).unwrap_or_else(|| PathBuf::from("."));
            let mut findings = task_findings(tasks_dir)?;
            findings.extend(scan_findings(tasks_dir, &workspace_prefixes(tasks_dir), &source_root, &source_root, None)?);
            findings
        }
        VerifyMode::Staged => staged_findings(tasks_dir)?,
    };
    for finding in &mut findings {
        finding.blocking =
            !finding.pre_existing && (finding.severity == VerifySeverity::Error || (strict && ![PARTLY_READ, UNREAD].contains(&finding.code.as_str())));
    }
    findings.sort_by(|a, b| (a.check, a.severity, &a.location, &a.code, &a.message).cmp(&(b.check, b.severity, &b.location, &b.code, &b.message)));
    let errors = findings.iter().filter(|f| f.severity == VerifySeverity::Error).count();
    let blocking = findings.iter().filter(|f| f.blocking).count();
    Ok(VerifyReport { mode, strict, passed: blocking == 0, errors, warnings: findings.len() - errors, blocking, findings })
}

fn finding(check: VerifyCheck, severity: VerifySeverity, code: &str, location: impl Into<String>, message: impl Into<String>) -> VerifyFinding {
    VerifyFinding { check, severity, code: code.into(), location: location.into(), message: message.into(), pre_existing: false, blocking: false }
}

/// Configuration and relationship findings of one tasks directory.
fn task_findings(tasks_dir: &Path) -> Result<Vec<VerifyFinding>, String> {
    let mut findings = config_findings(tasks_dir)?;
    findings.extend(relationship_findings(tasks_dir)?);
    Ok(findings)
}

/// What `lotar config validate` checks, for the global scope and every project.
fn config_findings(tasks_dir: &Path) -> Result<Vec<VerifyFinding>, String> {
    let mut findings = Vec::new();
    let error = |location: &str, code: &str, message: String| finding(VerifyCheck::Config, VerifySeverity::Error, code, location, message);
    let add = |findings: &mut Vec<VerifyFinding>, location: &str, result: ValidationResult| {
        for issue in result.errors.iter().chain(&result.warnings) {
            findings.push(config_issue(location, issue));
        }
    };
    let validator = ConfigValidator::new(tasks_dir);

    let global_path = crate::utils::paths::global_config_path(tasks_dir);
    let global = match std::fs::read_to_string(&global_path) {
        Ok(content) => match crate::config::normalization::parse_global_from_yaml_str(&content) {
            Ok(config) => {
                findings.extend(unknown_key_findings("global", &content, true));
                Some(config)
            }
            Err(e) => {
                findings.push(error("global", "unparsable", format!("Cannot parse {}: {e}", global_path.display())));
                None
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(crate::config::types::GlobalConfig::default()),
        Err(e) => {
            findings.push(error("global", "unreadable", format!("Cannot read {}: {e}", global_path.display())));
            None
        }
    };
    if let Some(global) = global {
        add(&mut findings, "global", validator.validate_global_config(&global));
    }
    match crate::config::persistence::load_home_config() {
        Ok(home) => add(&mut findings, "home", validator.validate_global_dirs(&home)),
        Err(crate::config::types::ConfigError::ParseError(detail)) => {
            findings.push(error("home", "unparsable", format!("Invalid home config: {detail}")));
        }
        Err(crate::config::types::ConfigError::Io(detail)) => {
            findings.push(error("home", "unreadable", format!("Can't read home config (~/.lotar): {detail}")));
        }
        _ => {}
    }
    let mut reported_filter = None;
    let resolved = match crate::config::resolution::load_and_merge_configs(Some(tasks_dir)) {
        Ok(resolved) => {
            add(&mut findings, "global", validator.validate_resolved_config(&resolved, || default_priority_is_set(tasks_dir, None)));
            let filter = waiting_filter::validate(&resolved, None, tasks_dir);
            // Reported once, not again for each project that inherits it.
            reported_filter = filter.has_errors().then(|| resolved.notifications_waiting_filter.clone()).flatten();
            add(&mut findings, "global", filter);
            Some(resolved)
        }
        Err(e) => {
            findings.push(error("global", "unresolvable", format!("Cannot resolve the configuration: {e}")));
            None
        }
    };
    automation_findings(&mut findings, tasks_dir, None);

    let projects = crate::storage::transaction::MultiFileTransaction::project_prefixes(tasks_dir).map_err(|e| e.to_string())?;
    for project in projects {
        let path = crate::utils::paths::project_config_path(tasks_dir, &project);
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Remotes of the global config sync this project too.
                if let Some(resolved) = resolved.as_ref() {
                    add(&mut findings, &project, validate_sync_mappings(resolved));
                    if reported_filter.is_none() {
                        add(&mut findings, &project, waiting_filter::validate(resolved, Some(&project), tasks_dir));
                    }
                }
                continue;
            }
            Err(e) => {
                findings.push(error(&project, "unreadable", format!("Cannot read {}: {e}", path.display())));
                continue;
            }
        };
        match crate::config::normalization::parse_project_from_yaml_str(&project, &content) {
            Ok(config) => {
                findings.extend(unknown_key_findings(&project, &content, false));
                add(&mut findings, &project, validator.validate_project_config(&config));
                add(&mut findings, &project, validator.check_prefix_conflicts_for_existing(&project));
            }
            Err(e) => {
                findings.push(error(&project, "unparsable", format!("Cannot parse {}: {e}", path.display())));
                continue;
            }
        }
        if let Some(resolved) = resolved.as_ref() {
            match crate::config::resolution::get_project_config(resolved, &project, tasks_dir) {
                Ok(project_resolved) => {
                    add(&mut findings, &project, validator.validate_resolved_config(&project_resolved, || default_priority_is_set(tasks_dir, Some(&project))));
                    add(&mut findings, &project, validate_sync_mappings(&project_resolved));
                    if reported_filter.is_none() || project_resolved.notifications_waiting_filter != reported_filter {
                        add(&mut findings, &project, waiting_filter::validate(&project_resolved, Some(&project), tasks_dir));
                    }
                }
                Err(e) => findings.push(error(&project, "unresolvable", format!("Cannot resolve the project configuration: {e}"))),
            }
        }
        automation_findings(&mut findings, tasks_dir, Some(&project));
    }
    Ok(findings)
}

fn automation_findings(findings: &mut Vec<VerifyFinding>, tasks_dir: &Path, project: Option<&str>) {
    let location = project.unwrap_or("global");
    match crate::services::automation_service::AutomationService::validate_scope(tasks_dir, project) {
        Ok(None) => {}
        Ok(Some(result)) => {
            for issue in result.errors.iter().chain(&result.warnings) {
                let mut item = config_issue(location, issue);
                item.code = format!("automation_{}", item.code);
                findings.push(item);
            }
        }
        Err(e) => findings.push(finding(
            VerifyCheck::Config,
            VerifySeverity::Error,
            "automation_unreadable",
            location,
            format!("Cannot read the automation rules: {e}"),
        )),
    }
}

/// The keys of a config file lotar doesn't read (DEV-2028).
fn unknown_key_findings(location: &str, content: &str, is_global: bool) -> impl Iterator<Item = VerifyFinding> {
    unknown_keys(content, is_global).into_iter().map(move |key| config_issue(location, &key.into()))
}

fn config_issue(location: &str, issue: &ValidationError) -> VerifyFinding {
    let severity = if issue.severity == ValidationSeverity::Error { VerifySeverity::Error } else { VerifySeverity::Warning };
    let message = match &issue.field {
        Some(field) => format!("{field}: {}", issue.message),
        None => issue.message.clone(),
    };
    finding(VerifyCheck::Config, severity, if severity == VerifySeverity::Error { "invalid" } else { "questionable" }, location, message)
}

/// `lotar task relationships check`: errors block, repairable mirrors warn,
/// and an incomplete inventory (missing, unreadable or ambiguous tasks) blocks.
/// A check that can't run (an unreadable config, DEV-1056) blocks as a
/// finding, so the config check's own findings still show.
fn relationship_findings(tasks_dir: &Path) -> Result<Vec<VerifyFinding>, String> {
    let storage = crate::storage::manager::Storage::try_open(tasks_dir).ok_or("Tasks directory does not exist")?;
    let report = match crate::services::relationships::check(&storage, None) {
        Ok(report) => report,
        Err(e) => {
            return Ok(vec![finding(
                VerifyCheck::Relationships,
                VerifySeverity::Error,
                "unavailable",
                "",
                format!("The relationship check could not run: {e}"),
            )]);
        }
    };
    let mut findings: Vec<VerifyFinding> = report
        .issues
        .into_iter()
        .map(|issue| {
            let severity = if issue.severity == "error" { VerifySeverity::Error } else { VerifySeverity::Warning };
            finding(VerifyCheck::Relationships, severity, &issue.code, issue.tasks.join(" "), issue.message)
        })
        .collect();
    if !report.complete {
        findings.push(finding(
            VerifyCheck::Relationships,
            VerifySeverity::Error,
            "incomplete",
            "",
            "The relationship check is incomplete: a linked task is missing, or a task file is unreadable or ambiguous",
        ));
    }
    Ok(findings)
}

/// TODO comments in the source files under `scan_root` (or only `files`,
/// relative to it): one without a task key would become a new task in
/// `lotar scan`, and a key of a local project should name an existing task.
/// Both are warnings; `--strict` makes them block. A file read only in part
/// or not at all is a warning that never blocks. Keys of `projects` count
/// whatever their prefix looks like.
fn scan_findings(tasks_dir: &Path, projects: &[String], scan_root: &Path, display_root: &Path, files: Option<&[String]>) -> Result<Vec<VerifyFinding>, String> {
    if files.is_some_and(<[String]>::is_empty) {
        return Ok(Vec::new());
    }
    let manager = crate::config::manager::ConfigManager::new_manager_with_tasks_dir_readonly(tasks_dir).ok();
    let scan_cfg = match manager.as_ref() {
        Some(manager) => {
            let default_project = manager.get_resolved_config().default_project.clone();
            crate::utils::scan::scan_config_from_manager(manager, (!default_project.is_empty()).then_some(default_project.as_str()))
        }
        None => crate::utils::scan::ScanConfigSnapshot::cli_fallback(),
    };
    let words = crate::utils::scan::merge_signal_words(&scan_cfg.signal_words, &scan_cfg.issue_type_words);
    let mut scanner = crate::scanner::Scanner::new(scan_root.to_path_buf())
        .with_issue_type_words(&scan_cfg.issue_type_words)
        .with_projects(projects)
        .with_ticket_detection(scan_cfg.ticket_patterns.as_deref(), scan_cfg.enable_ticket_words);
    if !words.is_empty() {
        scanner = scanner.with_signal_words(&words);
    }
    let canonical_tasks = tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf());
    let storage = crate::storage::manager::Storage::try_open(tasks_dir).ok_or("Tasks directory does not exist")?;
    let wanted: Option<HashSet<&str>> = files.map(|files| files.iter().map(String::as_str).collect());
    let mut findings = Vec::new();
    // The path shown for a source file, or `None` for one that isn't checked.
    let checked = |path: &Path| -> Option<String> {
        if path.canonicalize().is_ok_and(|path| path.starts_with(&canonical_tasks)) {
            return None;
        }
        let relative = path.strip_prefix(display_root).unwrap_or(path).to_string_lossy().replace('\\', "/");
        wanted.as_ref().is_none_or(|wanted| wanted.contains(relative.as_str())).then_some(relative)
    };
    for entry in scanner.scan() {
        let Some(relative) = checked(&entry.file_path) else { continue };
        let location = format!("{relative}:{}", entry.line_number);
        if entry.uuid.is_empty() {
            findings.push(finding(
                VerifyCheck::Scan,
                VerifySeverity::Warning,
                "untracked_todo",
                location,
                format!("No task key; `lotar scan` would create a task: {}", entry.title),
            ));
            continue;
        }
        let Ok(id) = TaskId::parse(&entry.uuid) else { continue };
        if !tasks_dir.join(&id.project).is_dir() {
            continue;
        }
        if let Err(TaskLookupError::NotFound(_)) = storage.resolve_task_location(&id.canonical()) {
            findings.push(finding(VerifyCheck::Scan, VerifySeverity::Warning, "unknown_task", location, format!("{} names no existing task", id.canonical())));
        }
    }
    for partial in scanner.partial_files() {
        let (Some(relative), Some(line)) = (checked(&partial.file_path), partial.lines.first()) else { continue };
        findings.push(finding(
            VerifyCheck::Scan,
            VerifySeverity::Warning,
            PARTLY_READ,
            format!("{relative}:{line}"),
            format!("Read only in part, a TODO in the rest may be missing; reading stopped at line {}", partial.stops()),
        ));
    }
    for unread in scanner.unread_files() {
        let Some(relative) = checked(&unread.file_path) else { continue };
        findings.push(finding(
            VerifyCheck::Scan,
            VerifySeverity::Warning,
            UNREAD,
            relative,
            format!("Could not be read, its TODOs are missing: {}", unread.reason),
        ));
    }
    Ok(findings)
}

/// Staged mode: the index's tasks and changed source files, with the
/// findings HEAD already has marked pre-existing.
fn staged_findings(tasks_dir: &Path) -> Result<Vec<VerifyFinding>, String> {
    // In a worktree that uses its main checkout's tasks folder, the index is
    // the worktree's, where that folder has the same relative path.
    let own_code = crate::workspace::worktree_code_dir(tasks_dir);
    let git = Git::for_path(own_code.as_deref().unwrap_or(tasks_dir))?;
    let tasks_rel = match (&own_code, tasks_dir.file_name()) {
        (Some(code), Some(name)) => {
            let (code, name) = (git.relative(code)?, name.to_string_lossy());
            if code.is_empty() { name.into_owned() } else { format!("{code}/{name}") }
        }
        _ => git.relative(tasks_dir)?,
    };
    let index = git.index_entries()?;
    let head = git.head_entries()?;
    let snapshot = TempDir::new()?;

    let mut findings = Vec::new();
    let unmerged: Vec<&String> = index.iter().filter(|(_, entry)| entry.stage != 0).map(|(path, _)| path).collect();
    for path in &unmerged {
        findings.push(finding(VerifyCheck::Git, VerifySeverity::Error, "unmerged", path.as_str(), "Unresolved merge conflict in the index"));
    }

    let staged_tasks = snapshot.path().join("index").join(".tasks");
    let head_tasks = snapshot.path().join("head").join(".tasks");
    let sources = snapshot.path().join("source");
    let in_tasks = |path: &str| tasks_rel.is_empty() || path == tasks_rel || path.starts_with(&format!("{tasks_rel}/"));
    let task_file = |path: &str| in_tasks(path) && (path.ends_with(".yml") || path.ends_with(".yaml"));

    let staged_task_blobs: Vec<(PathBuf, String)> = index
        .iter()
        .filter(|(path, entry)| entry.stage == 0 && entry.is_file() && task_file(path))
        .map(|(path, entry)| (staged_tasks.join(strip_dir(path, &tasks_rel)), entry.sha.clone()))
        .collect();
    let head_task_blobs: Vec<(PathBuf, String)> = head
        .iter()
        .filter(|(path, entry)| entry.is_file() && task_file(path))
        .map(|(path, entry)| (head_tasks.join(strip_dir(path, &tasks_rel)), entry.sha.clone()))
        .collect();
    // As in the working tree, the scan covers the folder that holds the tasks
    // directory. Where that lies outside the repository (a linked tasks
    // directory), the index has no source of it.
    let source_dir = own_code.as_deref().or_else(|| tasks_dir.parent()).filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let scope = git.relative(source_dir).ok();
    let in_scope = |path: &str| scope.as_ref().is_some_and(|scope| scope.is_empty() || path.starts_with(&format!("{scope}/")));
    let changed_sources: Vec<String> = index
        .iter()
        .filter(|(path, entry)| {
            entry.stage == 0 && entry.is_file() && in_scope(path) && !in_tasks(path) && head.get(*path).is_none_or(|old| old.sha != entry.sha)
        })
        .map(|(path, _)| path.clone())
        .collect();
    // Every ignore file of the index, changed or not, above the scope too.
    let ignore_files =
        index.iter().filter(|(path, entry)| entry.stage == 0 && entry.is_file() && IGNORE_FILES.contains(&path.rsplit('/').next().unwrap_or(path)));
    let source_blobs: Vec<(PathBuf, String)> =
        changed_sources.iter().map(|path| (path, &index[path])).chain(ignore_files).map(|(path, entry)| (sources.join(path), entry.sha.clone())).collect();

    std::fs::create_dir_all(&staged_tasks).map_err(|e| format!("Cannot create the snapshot: {e}"))?;
    std::fs::create_dir_all(&head_tasks).map_err(|e| format!("Cannot create the snapshot: {e}"))?;
    std::fs::create_dir_all(&sources).map_err(|e| format!("Cannot create the snapshot: {e}"))?;
    git.write_blobs(staged_task_blobs.iter().chain(&head_task_blobs).chain(&source_blobs))?;

    if !changed_sources.is_empty() {
        git.write_excludes(source_dir, &sources.join(".git")).map_err(|e| format!("Cannot write the snapshot: {e}"))?;
    }

    // Messages that name a file name it in the real tasks directory, so HEAD's
    // and the index's copies compare equal and nobody sees the snapshot path.
    let mut staged = task_findings(&staged_tasks)?;
    for item in &mut staged {
        item.message = unsnapshot(&item.message, &staged_tasks, tasks_dir);
    }
    let baseline: HashSet<(VerifyCheck, String, String, String)> = if head.is_empty() {
        HashSet::new()
    } else {
        task_findings(&head_tasks)?.into_iter().map(|f| (f.check, f.code, f.location, unsnapshot(&f.message, &head_tasks, tasks_dir))).collect()
    };
    for item in &mut staged {
        item.pre_existing = baseline.contains(&(item.check, item.code.clone(), item.location.clone(), item.message.clone()));
    }
    findings.extend(staged);
    // A comment's key counts too when its project's tickets aren't staged.
    let projects = [workspace_prefixes(&staged_tasks), workspace_prefixes(tasks_dir)].concat();
    let scan_root = scope.filter(|scope| !scope.is_empty()).map_or_else(|| sources.clone(), |scope| sources.join(scope));
    findings.extend(scan_findings(&staged_tasks, &projects, &scan_root, &sources, Some(&changed_sources))?);
    Ok(findings)
}

/// `message` with the snapshot directory `snapshot` (also as resolved, which
/// differs where the temp dir is a symlink) replaced by `real`.
fn unsnapshot(message: &str, snapshot: &Path, real: &Path) -> String {
    let real = real.to_string_lossy();
    let mut message = message.to_string();
    let resolved = snapshot.canonicalize().ok();
    for path in resolved.iter().map(PathBuf::as_path).chain([snapshot]) {
        message = message.replace(path.to_string_lossy().as_ref(), &real);
    }
    message
}

fn strip_dir<'a>(path: &'a str, dir: &str) -> &'a str {
    if dir.is_empty() { path } else { path.strip_prefix(dir).map_or(path, |rest| rest.trim_start_matches('/')) }
}

struct IndexEntry {
    mode: String,
    sha: String,
    stage: u8,
}

impl IndexEntry {
    /// Regular and executable files; symlinks and submodules hold no task or source text.
    fn is_file(&self) -> bool {
        self.mode == "100644" || self.mode == "100755"
    }
}

/// Read-only Git plumbing. Optional locks are off, so no command refreshes
/// or rewrites the index.
struct Git {
    root: PathBuf,
}

impl Git {
    fn for_path(path: &Path) -> Result<Self, String> {
        let probe = Self { root: path.to_path_buf() };
        let top = probe.run(&["rev-parse", "--show-toplevel"]).map_err(|e| format!("--staged needs the tasks directory in a Git repository: {e}"))?;
        let top = String::from_utf8_lossy(&top).trim().to_string();
        Ok(Self { root: PathBuf::from(top) })
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        command.arg("-C").arg(&self.root).args(args).env("GIT_OPTIONAL_LOCKS", "0");
        command
    }

    fn run(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let output = crate::utils::spawn::output(&mut self.command(args)).map_err(|e| format!("Cannot run git: {e}"))?;
        if !output.status.success() {
            return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim()));
        }
        Ok(output.stdout)
    }

    /// `path` relative to the repository root, `/`-separated; empty for the root.
    fn relative(&self, path: &Path) -> Result<String, String> {
        let root = self.root.canonicalize().map_err(|e| format!("Cannot resolve {}: {e}", self.root.display()))?;
        let path = path.canonicalize().map_err(|e| format!("Cannot resolve {}: {e}", path.display()))?;
        let relative = path.strip_prefix(&root).map_err(|_| format!("{} is outside the Git repository {}", path.display(), root.display()))?;
        Ok(relative.to_string_lossy().replace('\\', "/"))
    }

    fn index_entries(&self) -> Result<BTreeMap<String, IndexEntry>, String> {
        let mut entries = BTreeMap::new();
        for record in self.run(&["ls-files", "--stage", "-z"])?.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let record = String::from_utf8_lossy(record);
            let (meta, path) = record.split_once('\t').ok_or_else(|| format!("Unexpected git ls-files output: {record}"))?;
            let mut parts = meta.split(' ');
            let (Some(mode), Some(sha), Some(stage)) = (parts.next(), parts.next(), parts.next()) else {
                return Err(format!("Unexpected git ls-files output: {record}"));
            };
            let stage: u8 = stage.parse().map_err(|_| format!("Unexpected git ls-files stage: {record}"))?;
            // A conflicted path lists stages 1 to 3; one entry is enough.
            entries.entry(path.to_string()).or_insert(IndexEntry { mode: mode.into(), sha: sha.into(), stage });
        }
        Ok(entries)
    }

    /// HEAD's files; empty before the first commit.
    fn head_entries(&self) -> Result<BTreeMap<String, IndexEntry>, String> {
        if self.run(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).is_err() {
            return Ok(BTreeMap::new());
        }
        let mut entries = BTreeMap::new();
        for record in self.run(&["ls-tree", "-r", "-z", "--full-tree", "HEAD"])?.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let record = String::from_utf8_lossy(record);
            let (meta, path) = record.split_once('\t').ok_or_else(|| format!("Unexpected git ls-tree output: {record}"))?;
            let mut parts = meta.split(' ');
            let (Some(mode), Some(_kind), Some(sha)) = (parts.next(), parts.next(), parts.next()) else {
                return Err(format!("Unexpected git ls-tree output: {record}"));
            };
            entries.insert(path.to_string(), IndexEntry { mode: mode.into(), sha: sha.into(), stage: 0 });
        }
        Ok(entries)
    }

    /// Make `git_dir` a bare-bones Git directory with this repository's own
    /// excludes: `info/exclude` and the global excludes file as seen from
    /// `source_dir`. The scanner follows those, and any `.gitignore`, only
    /// inside a repository. Excludes that can't be read are left out, as in
    /// `lotar scan`.
    fn write_excludes(&self, source_dir: &Path, git_dir: &Path) -> std::io::Result<()> {
        for dir in ["info", "objects", "refs"] {
            std::fs::create_dir_all(git_dir.join(dir))?;
        }
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n")?;
        let info = self.run(&["rev-parse", "--git-path", "info/exclude"]).ok();
        if let Some(patterns) = info.and_then(|path| std::fs::read(self.root.join(String::from_utf8_lossy(&path).trim())).ok()) {
            std::fs::write(git_dir.join("info").join("exclude"), patterns)?;
        }
        if let Ok(Some(path)) = crate::utils::git::excludes_file(source_dir) {
            let path = std::path::absolute(path)?.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
            std::fs::write(git_dir.join("config"), format!("[core]\n\texcludesFile = \"{path}\"\n"))?;
        }
        Ok(())
    }

    /// Write each blob to its path, all through one `git cat-file --batch`.
    fn write_blobs<'a>(&self, blobs: impl Iterator<Item = &'a (PathBuf, String)>) -> Result<(), String> {
        let blobs: Vec<&(PathBuf, String)> = blobs.collect();
        if blobs.is_empty() {
            return Ok(());
        }
        let mut child = crate::utils::spawn::spawn(self.command(&["cat-file", "--batch"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()))
            .map_err(|e| format!("Cannot run git cat-file: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("git cat-file has no stdin")?;
        let request: String = blobs.iter().map(|(_, sha)| format!("{sha}\n")).collect();
        let writer = std::thread::spawn(move || stdin.write_all(request.as_bytes()));
        let mut stdout = BufReader::new(child.stdout.take().ok_or("git cat-file has no stdout")?);
        let result = (|| {
            for (path, sha) in &blobs {
                let mut header = String::new();
                stdout.read_line(&mut header).map_err(|e| format!("Cannot read git cat-file: {e}"))?;
                let size: usize = match header.trim_end().split(' ').collect::<Vec<_>>().as_slice() {
                    [_, "blob", size] => size.parse().map_err(|_| format!("Unexpected git cat-file header: {header}"))?,
                    _ => return Err(format!("Cannot read blob {sha} for {}: {}", path.display(), header.trim_end())),
                };
                let mut content = vec![0; size + 1];
                stdout.read_exact(&mut content).map_err(|e| format!("Cannot read git cat-file: {e}"))?;
                content.truncate(size);
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| format!("Cannot create the snapshot: {e}"))?;
                }
                std::fs::write(path, content).map_err(|e| format!("Cannot write the snapshot: {e}"))?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = child.kill();
        }
        let _ = writer.join();
        let _ = child.wait();
        result
    }
}

/// A private directory under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self, String> {
        let base = std::env::temp_dir();
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
        for attempt in 0..16 {
            let path = base.join(format!("lotar-verify-{}-{nanos}-{attempt}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("Cannot create a snapshot directory in {}: {e}", base.display())),
            }
        }
        Err(format!("Cannot create a snapshot directory in {}", base.display()))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
