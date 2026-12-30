//! Shared anchor maintenance for `lotar scan` and `POST /api/scan/run` (DEV-119).
//!
//! A code anchor is a `path#line` reference that scan stores on a task when a
//! comment mentions the task's ID. This pass keeps anchors pointing at live
//! mentions:
//!
//! - Relocation (always on in CLI scans): an anchor whose line no longer
//!   mentions the ID moves to the nearest mention in the same file, following
//!   simple git renames.
//! - A file the scanner read only in part: an anchor whose mention may be in
//!   the unread rest is neither moved nor removed (DEV-1898).
//! - A file scan can't read (no permission, not UTF-8): its anchors stay
//!   (DEV-2041).
//! - A path that names a file in more than one repository: the first file that
//!   mentions the ID counts, and only a scan of all these places removes the
//!   anchor (DEV-2396).
//! - Pruning (opt-in `reanchor`): an anchor whose file is gone, or whose file
//!   no longer mentions the ID anywhere, is removed. Anchors at live mentions,
//!   in any file, are kept, and links, repository files, attachments and
//!   Jira/GitHub references are never touched.
//! - Code references a person attached on purpose (ranges, path-only, or any
//!   reference with a `reference_added` history record) are never moved or
//!   removed; only scan-managed `path#N` anchors are maintained.
//!
//! When scan targets specific paths, only anchors under those paths are
//! considered, so a narrow scan never edits tasks anchored elsewhere.

use crate::errors::{LoTaRError, LoTaRResult};
use crate::scanner::{KeyMentions, Scanner, read_source};
use crate::storage::manager::Storage;
use crate::storage::task::Task;
use crate::storage::{TaskFilter, TaskId, moves};
use crate::types::ReferenceEntry;
use crate::utils::paths::{ScanRoots, without_dots};
use crate::utils::scan::{CodeReferenceRefresh, dedupe_code_references, is_user_attached, refresh_code_reference, split_code_reference};
use crate::utils::time;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Default distance (in lines) preferred when relocating an anchor.
pub const DEFAULT_RELOCATION_WINDOW: usize = 7;

pub struct AnchorPassOptions<'a> {
    /// Scanned roots; empty means the whole workspace.
    pub scope: &'a [PathBuf],
    /// Remove anchors whose file is gone or no longer mentions the ID.
    pub prune_dead: bool,
    pub window: usize,
}

/// Changes the anchors of tasks. A dry run keeps the changed tasks here
/// instead of writing them, so each later step of the run judges what a real
/// run would find (DEV-2010).
pub struct AnchorWriter<'a> {
    storage: Storage,
    roots: &'a ScanRoots,
    /// The tasks a dry run would have changed; `None` writes for real.
    planned: Option<HashMap<String, Task>>,
}

impl<'a> AnchorWriter<'a> {
    pub fn new(tasks_root: &Path, roots: &'a ScanRoots, dry_run: bool) -> Self {
        Self { storage: Storage::open_read_only(tasks_root), roots, planned: dry_run.then(HashMap::new) }
    }

    pub fn dry_run(&self) -> bool {
        self.planned.is_some()
    }

    /// Movement/relocation resilience: the task `key` names keeps a code
    /// reference for the comment at `line`. Returns the task's current ID and
    /// what changed.
    pub fn refresh(&mut self, line_scanner: &Scanner, path: &Path, contents: &str, key: &str, line: usize) -> LoTaRResult<(String, CodeReferenceRefresh)> {
        // A comment naming an old ID anchors the task it became (DEV-183).
        let task_id = moves::current_id(&self.storage.root_path, key);
        let task = self.task(&task_id)?;
        let mut mentions = line_scanner.key_mentions(path, contents, key);
        // Comments naming the task's other IDs keep their anchors too.
        for other in std::iter::once(&task_id).chain(&task.moved_from).filter(|other| *other != key) {
            mentions.merge(line_scanner.key_mentions(path, contents, other));
        }
        let code_ref = format!("{}#{line}", self.roots.display(path));
        let mut refresh = CodeReferenceRefresh::default();
        self.mutate(&task_id, |fresh| {
            refresh = refresh_code_reference(&mut fresh.references, &code_ref, &mentions, &fresh.history);
            refresh.changed
        })?;
        Ok((task_id, refresh))
    }

    fn task(&self, task_id: &str) -> LoTaRResult<Task> {
        if let Some(task) = self.planned.as_ref().and_then(|planned| planned.get(task_id)) {
            return Ok(task.clone());
        }
        let project = TaskId::parse(task_id).map_err(|err| LoTaRError::InvalidTaskId(format!("{task_id}: {err}")))?.project;
        self.storage.get(task_id, &project).ok_or_else(|| LoTaRError::TaskNotFound(task_id.to_string()))
    }

    fn tasks(&self) -> Vec<(String, Task)> {
        let mut tasks = self.storage.search(&TaskFilter::default());
        if let Some(planned) = &self.planned {
            for (task_id, task) in &mut tasks {
                if let Some(changed) = planned.get(task_id) {
                    *task = changed.clone();
                }
            }
        }
        tasks
    }

    /// Apply `change`, which returns whether it changed the task, to the
    /// task's freshest state.
    fn mutate(&mut self, task_id: &str, change: impl FnOnce(&mut Task) -> bool) -> LoTaRResult<bool> {
        if self.dry_run() {
            let mut task = self.task(task_id)?;
            let changed = change(&mut task);
            if let Some(planned) = self.planned.as_mut().filter(|_| changed) {
                planned.insert(task_id.to_string(), task);
            }
            return Ok(changed);
        }
        let outcome = self.storage.mutate_task(task_id, |fresh| {
            let changed = change(fresh);
            if changed {
                fresh.modified = time::now_rfc3339();
            }
            Ok(changed)
        })?;
        Ok(outcome.changed)
    }
}

/// How a scan tells that a task's reference moved, or would in a dry run.
pub fn moved_message(dry_run: bool, task_id: &str, old: &str, new: &str) -> String {
    format!("{} reference of {task_id}: {old} → {new}", if dry_run { "Would move" } else { "Moved" })
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct AnchorPassReport {
    /// Tasks whose anchors were (or, in a dry run, would be) changed.
    pub updated_tasks: usize,
    /// (task id, old anchor -> new anchor)
    pub relocated: Vec<(String, String, String)>,
    /// (task id, removed anchor)
    pub pruned: Vec<(String, String)>,
}

impl AnchorPassReport {
    /// One line per moved or removed anchor, for CLI output and REST `info`.
    pub fn messages(&self, dry_run: bool) -> Vec<String> {
        let prune_verb = if dry_run { "Would remove dead anchor" } else { "Removed dead anchor" };
        let moved = self.relocated.iter().map(|(task, old, new)| moved_message(dry_run, task, old, new));
        moved.chain(self.pruned.iter().map(|(task, anchor)| format!("{prune_verb} {anchor} from {task}."))).collect()
    }
}

enum AnchorChange {
    Move(String),
    Remove,
}

/// Run the anchor pass over every task. `before_apply` fires after planning
/// and right before each task write (a test seam for concurrent editors).
pub fn run_anchor_pass(
    writer: &mut AnchorWriter<'_>,
    line_scanner: &Scanner,
    options: &AnchorPassOptions<'_>,
    mut before_apply: impl FnMut(&str) -> LoTaRResult<()>,
) -> LoTaRResult<AnchorPassReport> {
    let mut report = AnchorPassReport::default();
    let tasks = writer.tasks();
    if tasks.is_empty() {
        return Ok(report);
    }
    let roots = writer.roots;
    let renames = Renames::read(roots.roots());
    let scope: Vec<PathBuf> = options.scope.iter().map(|root| std::fs::canonicalize(root).unwrap_or_else(|_| root.clone())).collect();

    for (task_id, task) in tasks {
        // Plan from the snapshot; all source I/O happens here. The plan is
        // applied to the freshest task state under the task lock so
        // concurrent comments, references, custom fields and extensions
        // survive.
        let mut plan: Vec<(String, AnchorChange)> = Vec::new();
        for reference in &task.references {
            let Some(code_ref) = reference.code.clone() else {
                continue;
            };
            if plan.iter().any(|(old, _)| *old == code_ref) {
                continue;
            }
            // Only scan-managed anchors are maintained; references a person
            // attached on purpose are never moved or removed (DEV-119).
            if is_user_attached(&task.history, &code_ref) {
                continue;
            }
            let (path_str, orig_line) = parse_code_ref(&code_ref);
            if path_str.is_empty() {
                continue;
            }
            let in_scope = |path: &Path| scope.is_empty() || is_under_any(path, &scope);
            let candidates = roots.candidates(&path_str);
            let mut files: Vec<PathBuf> = candidates.iter().filter(|file| may_exist(file)).cloned().collect();
            files.extend(renames.targets(&path_str));
            if !files.iter().chain(candidates.iter().filter(|_| files.is_empty())).any(|file| in_scope(file)) {
                continue;
            }
            let holds = |file: &Path| anchor_file(line_scanner, file, &task_id, &task.moved_from);
            let (file, mentions) = match files.iter().map(|file| (file, holds(file))).find(|(_, held)| !matches!(held, Held::Nothing)) {
                Some((file, Held::Comments(mentions))) if in_scope(file) => (file, mentions),
                Some(_) => continue,
                None => {
                    let elsewhere = || roots.named_elsewhere(&path_str).filter(|file| may_exist(file));
                    if options.prune_dead
                        && roots.places(&path_str).iter().chain(files.first()).all(|file| in_scope(file))
                        && elsewhere().is_none_or(|file| matches!(holds(&file), Held::Nothing))
                    {
                        plan.push((code_ref, AnchorChange::Remove));
                    }
                    continue;
                }
            };
            let candidates = &mentions.read;
            let rel = roots.display(file);
            if let Some(line) = orig_line
                && candidates.contains(&line)
            {
                // Still live; only normalize the spelling.
                let canonical = format!("{}#{}", rel, line);
                if canonical != code_ref {
                    plan.push((code_ref, AnchorChange::Move(canonical)));
                }
                continue;
            }
            let best = match orig_line {
                Some(line) if !mentions.unread.is_empty() => mentions.free_target(line, |candidate| {
                    let anchor = format!("{rel}#{candidate}");
                    task.references.iter().any(|other| other.code.as_deref() == Some(&anchor))
                        || plan.iter().any(|(_, change)| matches!(change, AnchorChange::Move(new) if *new == anchor))
                }),
                Some(line) => candidates
                    .iter()
                    .copied()
                    .filter(|candidate| candidate.abs_diff(line) <= options.window)
                    .min_by_key(|candidate| candidate.abs_diff(line))
                    .or_else(|| candidates.iter().copied().min_by_key(|candidate| candidate.abs_diff(line))),
                None => candidates.first().copied(),
            };
            if let Some(line) = best {
                let moved = format!("{}#{}", rel, line);
                if moved != code_ref {
                    plan.push((code_ref, AnchorChange::Move(moved)));
                }
            }
        }

        if plan.is_empty() {
            continue;
        }
        for (old, change) in &plan {
            match change {
                AnchorChange::Move(new) => {
                    report.relocated.push((task_id.clone(), old.clone(), new.clone()));
                }
                AnchorChange::Remove => report.pruned.push((task_id.clone(), old.clone())),
            }
        }
        before_apply(&task_id).map_err(|error| LoTaRError::ValidationError(error.to_string()))?;
        if writer.mutate(&task_id, |fresh| apply_plan(&mut fresh.references, &plan))? {
            report.updated_tasks += 1;
        }
    }
    Ok(report)
}

/// Apply planned changes only where the old anchor is still present in the
/// fresh state: references a concurrent editor added, changed or removed are
/// left exactly as written. A removed anchor drops the whole entry when it
/// carries nothing else, otherwise only its `code` value.
fn apply_plan(references: &mut Vec<ReferenceEntry>, plan: &[(String, AnchorChange)]) -> bool {
    let mut changed = false;
    let mut kept = Vec::with_capacity(references.len());
    for mut reference in references.drain(..) {
        let change = reference.code.as_deref().and_then(|code| plan.iter().find(|(old, _)| old == code)).map(|(_, change)| change);
        match change {
            Some(AnchorChange::Move(new)) => {
                reference.code = Some(new.clone());
                changed = true;
            }
            Some(AnchorChange::Remove) => {
                changed = true;
                reference.code = None;
                if reference == ReferenceEntry::default() {
                    continue;
                }
            }
            None => {}
        }
        kept.push(reference);
    }
    // A move onto an anchor the task already has (after a rename, the
    // per-entry refresh records the new path first) would leave the same
    // code reference twice; keep one (DEV-285).
    if dedupe_code_references(&mut kept) {
        changed = true;
    }
    *references = kept;
    changed
}

fn is_under_any(path: &Path, roots: &[PathBuf]) -> bool {
    let normalized = std::fs::canonicalize(path)
        .ok()
        .or_else(|| {
            let parent = std::fs::canonicalize(path.parent()?).ok()?;
            Some(parent.join(path.file_name()?))
        })
        .unwrap_or_else(|| path.to_path_buf());
    roots.iter().any(|root| normalized.starts_with(root))
}

pub(crate) fn parse_code_ref(code: &str) -> (String, Option<usize>) {
    let (path, Some(anchor)) = split_code_reference(code) else {
        return (code.to_string(), None);
    };
    let digits: String = anchor.chars().skip_while(|ch| !ch.is_ascii_digit()).take_while(|ch| ch.is_ascii_digit()).collect();
    (path.to_string(), digits.parse::<usize>().ok())
}

/// A file in a folder without access may still be there.
fn may_exist(file: &Path) -> bool {
    file.try_exists().unwrap_or_else(|err| err.kind() == std::io::ErrorKind::PermissionDenied)
}

/// What a file holds of a task that an anchor may belong to.
enum Held {
    Nothing,
    /// The scanner can't tell: the file or the part with the ID is unread.
    Unknown,
    Comments(KeyMentions),
}

fn anchor_file(line_scanner: &Scanner, file: &Path, task_id: &str, moved_from: &[String]) -> Held {
    // Unreadable files are left alone rather than treated as dead.
    let Ok(content) = read_source(file) else {
        return Held::Unknown;
    };
    // Comments written before the task moved project still name an old ID
    // (DEV-183); they anchor the task as well.
    let mut mentions = line_scanner.key_mentions(file, &content, task_id);
    for old in moved_from {
        mentions.merge(line_scanner.key_mentions(file, &content, old));
    }
    match (mentions.read.is_empty(), mentions.unread.is_empty()) {
        (true, true) => Held::Nothing,
        (true, false) => Held::Unknown,
        (false, _) => Held::Comments(mentions),
    }
}

/// The renames git reports in each repository, by its real path.
struct Renames(Vec<(PathBuf, HashMap<PathBuf, PathBuf>)>);

impl Renames {
    fn read(roots: &[PathBuf]) -> Self {
        Self(roots.iter().map(|root| (std::fs::canonicalize(root).unwrap_or_else(|_| root.clone()), git_rename_map(root))).collect())
    }

    /// The existing files that the path of a reference was renamed to.
    fn targets(&self, reference: &str) -> Vec<PathBuf> {
        let named = self.0.iter().map(|(root, _)| without_dots(&root.join(reference)));
        let renamed = |old: PathBuf| self.0.iter().filter_map(move |(root, renamed)| Some(root.join(renamed.get(old.strip_prefix(root).ok()?)?)));
        named.flat_map(renamed).filter(|file| file.exists()).collect()
    }
}

/// Best-effort map of renamed paths from `git status`.
fn git_rename_map(repo_root: &Path) -> HashMap<PathBuf, PathBuf> {
    let Ok(output) = crate::utils::git::git_command(repo_root).args(["status", "--porcelain", "-z"]).output() else {
        return HashMap::new();
    };
    if !output.status.success() {
        return HashMap::new();
    }
    crate::utils::git::parse_status(&output.stdout).into_iter().filter_map(|entry| Some((entry.renamed_from?, entry.path))).collect()
}
