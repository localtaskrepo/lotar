//! Moved tasks (DEV-183).
//!
//! Moving a task to another project gives it a new ID there and turns the
//! old file into a small *stub*: a soft-deleted task whose `moved_to` names
//! the new ID. The stub keeps the old number reserved (task numbers come
//! from the files on disk, there is no counter) and lets every old reference
//! (relationships, sprint lists, links in text, URLs, commit messages)
//! resolve at run time instead of being rewritten when the task moves.
//!
//! The moved task lists its earlier IDs in `moved_from`, which covers the
//! other direction: finding history, commits and code comments that still
//! use an old ID.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::storage::identity::{TaskId, has_exact_child_dir};

/// Longest chain of moves followed before giving up (guards against loops
/// written by hand).
pub const MAX_MOVE_HOPS: usize = 32;

/// Why an old ID could not be followed to a current task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveError {
    /// The chain ends at an ID that no longer exists (the moved task was
    /// permanently deleted, or the target was moved away by hand).
    Broken { from: String, missing: String },
    /// The chain revisits an ID or exceeds [`MAX_MOVE_HOPS`].
    Loop { from: String },
}

impl fmt::Display for MoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MoveError::Broken { from, missing } => write!(f, "Task '{from}' was moved to '{missing}', which no longer exists"),
            MoveError::Loop { from } => write!(f, "Task '{from}' has a loop or an overly long chain of moves; fix the moved_to fields by hand"),
        }
    }
}

impl std::error::Error for MoveError {}

/// The `moved_to` of a stored task file, when it is a move stub. Cheap for
/// ordinary task files: the YAML is only parsed when it mentions the key.
pub fn stub_target(file: &Path) -> Option<String> {
    stub_target_in(&std::fs::read_to_string(file).ok()?)
}

/// [`stub_target`] for the text of a task file.
pub fn stub_target_in(content: &str) -> Option<String> {
    if !content.contains("moved_to") {
        return None;
    }
    crate::storage::task::parse_task_yaml_tolerant(content)?.moved_to.map(|id| id.trim().to_string()).filter(|id| !id.is_empty())
}

/// Find the task `raw` names today: its project typed in any letter case
/// ([`TaskId::as_stored`]), then through any move stubs. `Ok(None)` when
/// `raw` already is that task's ID (or is unknown, malformed or ambiguous:
/// the caller's own lookup reports those). `Ok(Some(id))` is the canonical
/// ID of the task a respelled or moved ID leads to.
pub fn follow(root: &Path, raw: &str) -> Result<Option<String>, MoveError> {
    follow_inner(root, raw, None)
}

/// What a move lookup read (DEV-815). Its answer holds while each part
/// reads the same ([`trace_holds`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveRead {
    /// A task file, by content hash (`None`: no file there).
    File(PathBuf, Option<blake3::Hash>),
    /// The files a search of the project's folders found for an ID, none
    /// included.
    Folders(TaskId, Vec<PathBuf>),
    /// The stored spelling of an ID its own project folder doesn't hold.
    Spelling(TaskId, Option<TaskId>),
}

/// The reads one move lookup made.
pub type MoveTrace = Vec<MoveRead>;

/// Whether everything a move lookup read in `root` still reads the same:
/// a stub written or changed since, also in a nested folder, fails it.
pub fn trace_holds(root: &Path, trace: &MoveTrace) -> bool {
    trace.iter().all(|read| match read {
        MoveRead::File(path, hash) => std::fs::read(path).ok().map(|bytes| blake3::hash(&bytes)) == *hash,
        MoveRead::Folders(id, files) => located_files(root, id) == *files,
        MoveRead::Spelling(id, stored) => id.as_stored(root) == *stored,
    })
}

fn located_files(root: &Path, id: &TaskId) -> Vec<PathBuf> {
    id.locate(root).into_iter().map(|location| location.file).collect()
}

/// [`current_id`], with the files it read to find it.
pub fn current_id_traced(root: &Path, raw: &str) -> (String, MoveTrace) {
    let mut trace = MoveTrace::new();
    let current = match follow_inner(root, raw, Some(&mut trace)) {
        Ok(Some(id)) => id,
        _ => TaskId::parse(raw.trim()).map(|id| id.canonical()).unwrap_or_else(|_| raw.trim().to_string()),
    };
    (current, trace)
}

fn follow_inner(root: &Path, raw: &str, mut trace: Option<&mut MoveTrace>) -> Result<Option<String>, MoveError> {
    let Ok(start) = TaskId::parse(raw.trim()) else {
        return Ok(None);
    };
    let start = start.canonical();
    let mut current = start.clone();
    let mut seen = vec![current.clone()];
    let mut moved = false;
    let found = |current: String| (current != start).then_some(current);
    loop {
        // Fast path: almost every task sits at `<project>/<number>.yml`, so
        // check that file before walking the project's folders.
        let parsed = TaskId::parse(&current).expect("canonical IDs parse");
        let direct = root.join(&parsed.project).join(format!("{}.yml", parsed.number));
        let file = if direct.is_file() && has_exact_child_dir(root, &parsed.project) {
            direct
        } else {
            let files = located_files(root, &parsed);
            let stored = if files.is_empty() { parsed.as_stored(root) } else { None };
            if let Some(trace) = trace.as_deref_mut() {
                trace.push(MoveRead::Folders(parsed.clone(), files.clone()));
                if files.is_empty() {
                    trace.push(MoveRead::Spelling(parsed, stored.clone()));
                }
            }
            if let Some(stored) = stored {
                current = stored.canonical();
                continue;
            }
            match <[PathBuf; 1]>::try_from(files) {
                Ok([file]) => file,
                Err(files) if files.is_empty() && moved => {
                    return Err(MoveError::Broken { from: start, missing: current });
                }
                Err(_) => return Ok(found(current)),
            }
        };
        let content = std::fs::read(&file).ok();
        let next = content.as_deref().and_then(|bytes| std::str::from_utf8(bytes).ok().and_then(stub_target_in));
        if let Some(trace) = trace.as_deref_mut() {
            trace.push(MoveRead::File(file, content.as_deref().map(blake3::hash)));
        }
        let Some(next) = next else {
            return Ok(found(current));
        };
        let next = match TaskId::parse(&next) {
            Ok(parsed) => parsed.canonical(),
            Err(_) => {
                return Err(MoveError::Broken { from: start, missing: next });
            }
        };
        if seen.contains(&next) || seen.len() > MAX_MOVE_HOPS {
            return Err(MoveError::Loop { from: start });
        }
        seen.push(next.clone());
        current = next;
        moved = true;
    }
}

/// The ID a reference means today: the task [`follow`] finds, or the
/// reference itself (canonicalized when it parses) when it is that task's
/// ID already or the chain cannot be followed.
pub fn current_id(root: &Path, raw: &str) -> String {
    match follow(root, raw) {
        Ok(Some(id)) => id,
        _ => TaskId::parse(raw.trim()).map(|id| id.canonical()).unwrap_or_else(|_| raw.trim().to_string()),
    }
}

/// Resolve many references against one tasks root, reading each stored ID
/// at most once. Meant for one request or command: create it, use it, drop it.
#[derive(Debug, Clone)]
pub struct MoveResolver<'a> {
    root: Cow<'a, Path>,
    cache: RefCell<HashMap<String, String>>,
}

impl<'a> MoveResolver<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self { root: Cow::Borrowed(root), cache: RefCell::new(HashMap::new()) }
    }

    /// A resolver that keeps its own copy of `root`.
    pub fn owned(root: PathBuf) -> MoveResolver<'static> {
        MoveResolver { root: Cow::Owned(root), cache: RefCell::new(HashMap::new()) }
    }

    /// See [`current_id`].
    pub fn current(&self, raw: &str) -> String {
        if let Some(hit) = self.cache.borrow().get(raw) {
            return hit.clone();
        }
        let resolved = current_id(&self.root, raw);
        self.cache.borrow_mut().insert(raw.to_string(), resolved.clone());
        resolved
    }

    /// Whether two references mean the same task today (padded spellings,
    /// letter case and moves included). Unparseable references match nothing.
    pub fn same(&self, a: &str, b: &str) -> bool {
        if TaskId::parse(a.trim()).is_err() || TaskId::parse(b.trim()).is_err() {
            return false;
        }
        self.current(a) == self.current(b)
    }
}

/// Show relationship references under the current IDs of moved tasks.
/// Spellings that resolve to the same task collapse into one entry.
pub fn current_relationships(moves: &MoveResolver, relationships: &mut crate::types::TaskRelationships) {
    let list = |values: &mut Vec<String>| {
        let mut seen = Vec::new();
        for value in values.drain(..) {
            let current = moves.current(&value);
            let shown = if TaskId::parse(value.trim()).is_ok() { current } else { value };
            if !seen.contains(&shown) {
                seen.push(shown);
            }
        }
        *values = seen;
    };
    list(&mut relationships.depends_on);
    list(&mut relationships.blocks);
    list(&mut relationships.related);
    list(&mut relationships.children);
    list(&mut relationships.fixes);
    for single in [&mut relationships.parent, &mut relationships.duplicate_of] {
        if let Some(value) = single.as_mut()
            && TaskId::parse(value.trim()).is_ok()
        {
            *value = moves.current(value);
        }
    }
}

/// [`current_relationships`] for a list's page, fast on a large project:
/// each linked ID is read at most once, those in `live` (canonical IDs of
/// tasks a scan of `root` just found there) not at all, and the project's
/// folders are listed once however many linked tickets are archived.
pub fn current_relationships_in_list<'r>(
    root: &Path,
    live: impl IntoIterator<Item = String>,
    page: impl IntoIterator<Item = &'r mut crate::types::TaskRelationships>,
) {
    let _files = crate::storage::layout::TaskFilesMemo::open();
    let moves = MoveResolver { root: Cow::Borrowed(root), cache: RefCell::new(live.into_iter().map(|id| (id.clone(), id)).collect()) };
    for relationships in page {
        current_relationships(&moves, relationships);
    }
}

/// Give the IDs in `relationships` the letter case their tickets are stored
/// under, each ticket once per kind. Unknown IDs and those of other repos
/// (`<repo>:<ID>`) stay as they are, and so does an old ID of a moved ticket.
pub fn spell_as_stored(root: &Path, relationships: &mut crate::types::TaskRelationships) {
    let stored = |raw: &str| TaskId::parse(raw.trim()).ok()?.as_stored(root).map(|id| id.canonical());
    let crate::types::TaskRelationships { depends_on, blocks, related, parent, children, fixes, duplicate_of, extra: _ } = relationships;
    for ids in [depends_on, blocks, related, children, fixes] {
        for index in (0..ids.len()).rev() {
            if let Some(id) = stored(&ids[index]) {
                if ids.contains(&id) {
                    ids.remove(index);
                } else {
                    ids[index] = id;
                }
            }
        }
    }
    for id in [parent, duplicate_of].into_iter().flatten() {
        if let Some(stored) = stored(id) {
            *id = stored;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(root: &Path, rel: &str, body: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    fn stub(to: &str) -> String {
        format!("title: Moved\ncreated: '2026-10-29T00:00:00Z'\ndeleted_at: '2026-10-29T00:00:00Z'\nmoved_to: {to}\n")
    }

    const TASK: &str = "title: Live\ncreated: '2026-10-29T00:00:00Z'\n";

    #[test]
    fn follows_chains_and_leaves_ordinary_ids_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "DEV/12.yml", &stub("WEB-40"));
        write(root, "WEB/40.yml", &stub("OPS-3"));
        write(root, "OPS/3.yml", TASK);
        write(root, "DEV/1.yml", TASK);

        assert_eq!(follow(root, "DEV-12").unwrap(), Some("OPS-3".into()));
        assert_eq!(follow(root, "DEV-012").unwrap(), Some("OPS-3".into()));
        assert_eq!(follow(root, "WEB-40").unwrap(), Some("OPS-3".into()));
        assert_eq!(follow(root, "OPS-3").unwrap(), None);
        assert_eq!(follow(root, "DEV-1").unwrap(), None);
        assert_eq!(follow(root, "DEV-99").unwrap(), None);
        assert_eq!(follow(root, "not an id").unwrap(), None);
        assert_eq!(current_id(root, "DEV-12"), "OPS-3");
        assert_eq!(current_id(root, "DEV-01"), "DEV-1");

        let resolver = MoveResolver::new(root);
        assert!(resolver.same("DEV-12", "OPS-3"));
        assert!(resolver.same("WEB-40", "DEV-12"));
        assert!(!resolver.same("DEV-1", "OPS-3"));
        assert!(!resolver.same("", ""));
    }

    #[test]
    fn finds_a_project_typed_in_any_case() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "DEV/1.yml", TASK);
        write(root, "DEV/@archive/2.yml", TASK);
        write(root, "DEV/12.yml", &stub("ops-3"));
        write(root, "OPS/3.yml", TASK);

        assert_eq!(follow(root, "dev-1").unwrap(), Some("DEV-1".into()));
        assert_eq!(follow(root, "Dev-001").unwrap(), Some("DEV-1".into()));
        assert_eq!(follow(root, "dev-2").unwrap(), Some("DEV-2".into()));
        assert_eq!(follow(root, "dev-12").unwrap(), Some("OPS-3".into()));
        assert_eq!(follow(root, "DEV-12").unwrap(), Some("OPS-3".into()));
        assert_eq!(follow(root, "dev-99").unwrap(), None);
        assert_eq!(current_id(root, "dev-99"), "dev-99");
        assert!(MoveResolver::new(root).same("dev-12", "OPS-3"));

        // A cached answer goes stale when the ticket turns up in another case.
        let (current, trace) = current_id_traced(root, "dev-99");
        assert_eq!(current, "dev-99");
        assert!(trace_holds(root, &trace));
        write(root, "DEV/99.yml", TASK);
        assert!(!trace_holds(root, &trace));
        let (current, trace) = current_id_traced(root, "dev-99");
        assert_eq!(current, "DEV-99");
        assert!(trace_holds(root, &trace));
    }

    #[test]
    fn a_project_spelled_as_typed_wins_over_another_case() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "DEV/1.yml", TASK);
        write(root, "DEV/2.yml", TASK);
        write(root, "dev/1.yml", TASK);
        if fs::read_dir(root).unwrap().count() == 1 {
            return; // This disk keeps one folder for both names.
        }
        assert_eq!(follow(root, "dev-1").unwrap(), None);
        assert_eq!(follow(root, "DEV-1").unwrap(), None);
        // Only DEV has a 2, but `dev` is a project of its own.
        assert_eq!(follow(root, "dev-2").unwrap(), None);
        // Neither is spelled this way: one has a 2, both have a 1.
        assert_eq!(follow(root, "Dev-2").unwrap(), Some("DEV-2".into()));
        assert_eq!(follow(root, "Dev-1").unwrap(), None);
    }

    #[test]
    fn reports_broken_chains_and_loops() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "DEV/12.yml", &stub("WEB-40"));
        assert_eq!(follow(root, "DEV-12"), Err(MoveError::Broken { from: "DEV-12".into(), missing: "WEB-40".into() }));
        // A broken chain still names the old ID rather than guessing.
        assert_eq!(current_id(root, "DEV-12"), "DEV-12");

        write(root, "A/1.yml", &stub("B-1"));
        write(root, "B/1.yml", &stub("A-1"));
        assert_eq!(follow(root, "A-1"), Err(MoveError::Loop { from: "A-1".into() }));
    }
}
