//! Canonical task identity and location resolution (DEV-56).
//!
//! A task ID is `<PROJECT>-<NUMBER>` where the numeric suffix is the FINAL
//! dash-separated segment. The project prefix may itself contain dashes
//! (`ABC-OPS-12` -> project `ABC-OPS`, number `12`), may start with a digit,
//! and may contain Unicode letters; its grammar is exactly
//! [`crate::storage::safety::is_valid_project_prefix`]. Parsing and [`resolve`]
//! take a prefix in its exact case; an ID someone typed first goes through
//! [`crate::storage::moves::follow`], which finds `ABC-1` for `abc-1`.
//!
//! Leading zeros in the numeric suffix are a deliberate padded-alias spelling:
//! `TP-001` and `TP-1` denote the same task file `TP/1.yml`. Malformed IDs
//! (empty, no dash, non-numeric suffix, `+`-prefixed numbers, traversal, or a
//! number that overflows `u64`) fail closed.
//!
//! Resolution searches the primary tasks root plus sibling workspace roots
//! (see [`crate::storage::locator::StorageLocator::candidate_task_roots`]) and
//! fails closed when the same ID exists in more than one location: an
//! ambiguous identity is never silently mapped to an arbitrary task.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::errors::LoTaRResult;
use crate::storage::locator::StorageLocator;
use crate::storage::safety::is_valid_project_prefix;

/// A canonically parsed task ID: validated project prefix plus numeric value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TaskId {
    /// Exact-case project prefix (a valid folder name under a tasks root).
    pub project: String,
    /// Canonical numeric value; `TP-001` and `TP-1` both yield `1`.
    pub number: u64,
}

/// Why a task ID string is not canonically parseable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskIdError {
    Empty,
    MissingNumericSuffix,
    InvalidPrefix(String),
    InvalidNumericSuffix(String),
    NumericOverflow(String),
}

impl fmt::Display for TaskIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TaskIdError::Empty => write!(f, "task ID is empty"),
            TaskIdError::MissingNumericSuffix => {
                write!(f, "expected PROJECT-NUMBER with a final numeric suffix")
            }
            TaskIdError::InvalidPrefix(prefix) => write!(
                f,
                "project prefix '{prefix}' is invalid: must be 1-64 alphanumeric (or '_'/'-') \
                 characters without path separators"
            ),
            TaskIdError::InvalidNumericSuffix(suffix) => write!(f, "numeric suffix '{suffix}' is invalid: expected decimal digits only"),
            TaskIdError::NumericOverflow(suffix) => {
                write!(f, "numeric suffix '{suffix}' overflows the supported range")
            }
        }
    }
}

impl std::error::Error for TaskIdError {}

/// Natural task ID order: project prefix, then the numeric suffix by value
/// (`A-2` before `A-10`, padding ignored), then the exact spelling. An ID
/// without a numeric suffix is compared as a whole, as its own prefix.
/// Total and overflow-free, so it is safe for sorting any ID strings.
pub fn compare_task_ids(a: &str, b: &str) -> std::cmp::Ordering {
    fn split(id: &str) -> (&str, Option<&str>) {
        match id.rsplit_once('-') {
            Some((prefix, suffix)) if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) => {
                let digits = suffix.trim_start_matches('0');
                (prefix, Some(digits))
            }
            _ => (id, None),
        }
    }
    let (prefix_a, number_a) = split(a);
    let (prefix_b, number_b) = split(b);
    prefix_a
        .cmp(prefix_b)
        .then_with(|| match (number_a, number_b) {
            (Some(x), Some(y)) => x.len().cmp(&y.len()).then_with(|| x.cmp(y)),
            (x, y) => x.is_some().cmp(&y.is_some()),
        })
        .then_with(|| a.cmp(b))
}

impl TaskId {
    /// Parse a task ID canonically: the FINAL dash-separated segment must be
    /// the numeric suffix and the remaining prefix must be a valid project
    /// prefix. Parsing performs no trimming, folding, or normalization beyond
    /// collapsing padded numeric spellings to their numeric value.
    pub fn parse(input: &str) -> Result<Self, TaskIdError> {
        Self::split(input).map(|(project, number)| Self { project: project.to_string(), number })
    }

    /// The project of the ID `input`, `None` if [`Self::parse`] refuses it: for a list of thousands, without a copy.
    pub fn project_of(input: &str) -> Option<&str> {
        Self::split(input).ok().map(|(project, _)| project)
    }

    fn split(input: &str) -> Result<(&str, u64), TaskIdError> {
        if input.is_empty() {
            return Err(TaskIdError::Empty);
        }
        let (prefix, suffix) = input.rsplit_once('-').ok_or(TaskIdError::MissingNumericSuffix)?;
        if !is_valid_project_prefix(prefix) {
            return Err(TaskIdError::InvalidPrefix(prefix.to_string()));
        }
        if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
            return Err(TaskIdError::InvalidNumericSuffix(suffix.to_string()));
        }
        let number = suffix.parse::<u64>().map_err(|_| TaskIdError::NumericOverflow(suffix.to_string()))?;
        Ok((prefix, number))
    }

    /// Canonical spelling: unpadded number, exact-case prefix.
    pub fn canonical(&self) -> String {
        format!("{}-{}", self.project, self.number)
    }

    /// Every stored file for this ID: `<root>/<project>/**/<number>.yml`,
    /// archive included (see [`crate::storage::layout`]). Candidates are the
    /// provided root plus sibling workspace roots, in the sorted order of
    /// [`StorageLocator::candidate_task_roots`] (no priority: a single match
    /// is required for resolution). Multiple results mean the same ID is
    /// stored more than once (two roots, or two folders of one project) and
    /// identity is ambiguous.
    pub fn locate(&self, root: &Path) -> Vec<TaskLocation> {
        let mut out = Vec::new();
        for candidate in StorageLocator::candidate_task_roots(root) {
            // Exact-case folder only: case-insensitive filesystems would
            // otherwise find DEMO-1 as `demo-1` too (DEV-269).
            if !has_exact_child_dir(&candidate, &self.project) {
                continue;
            }
            for file in crate::storage::layout::find(&candidate.join(&self.project), self.number) {
                out.push(TaskLocation { root: candidate.clone(), id: self.clone(), file: file.path, archived: file.archived });
            }
        }
        out
    }

    /// The same ticket, with the project prefix in any letter case.
    pub fn same_in_any_case(&self, other: &Self) -> bool {
        self.number == other.number && self.project.to_lowercase() == other.project.to_lowercase()
    }

    /// This ID under each project folder [`Self::locate`] searches whose name
    /// differs from the prefix only in letter case, or not at all.
    pub fn in_any_case(&self, root: &Path) -> Vec<Self> {
        let mut out: Vec<Self> = StorageLocator::candidate_task_roots(root)
            .iter()
            .flat_map(|candidate| crate::utils::store_folders::project_dirs(candidate))
            .map(|(project, _)| Self { project, number: self.number })
            .filter(|id| id.same_in_any_case(self))
            .collect();
        out.sort_by(|a, b| a.project.cmp(&b.project));
        out.dedup();
        out
    }

    /// The stored ID this one means when its prefix is typed in another
    /// letter case. `None` when a project is spelled exactly this way (it
    /// wins, with or without this ticket), or when no ticket, or more than
    /// one, matches.
    pub fn as_stored(&self, root: &Path) -> Option<Self> {
        let mut spellings = self.in_any_case(root);
        if spellings.contains(self) {
            return None;
        }
        spellings.retain(|id| !id.locate(root).is_empty());
        if spellings.len() == 1 { spellings.pop() } else { None }
    }
}

/// Whether `parent` holds a directory named exactly `name` (by listing, so
/// a case-insensitive filesystem cannot match another spelling).
pub(crate) fn has_exact_child_dir(parent: &Path, name: &str) -> bool {
    let direct = parent.join(name);
    if !direct.is_dir() {
        return false;
    }
    match std::fs::read_dir(parent) {
        Ok(entries) => entries.flatten().any(|entry| entry.file_name().to_str() == Some(name)),
        Err(_) => true,
    }
}

/// Canonical alias equality: both spellings must be canonically parseable
/// and denote the same ticket (`TP-001` == `TP-1`). Anything unparseable
/// matches nothing, so unrelated or malformed identifiers fail closed.
pub fn aliases_match(a: &str, b: &str) -> bool {
    match (TaskId::parse(a.trim()), TaskId::parse(b.trim())) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical())
    }
}

/// Where a task file actually lives: which tasks root, which project folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskLocation {
    /// Canonical tasks root holding the task (`<workspace>/.tasks`).
    pub root: PathBuf,
    /// Parsed identity of the task.
    pub id: TaskId,
    /// Absolute path of the task YAML file.
    pub file: PathBuf,
    /// The file is in the project's `@archive` folder (DEV-4).
    pub archived: bool,
}

impl TaskLocation {
    pub fn full_id(&self) -> String {
        self.id.canonical()
    }

    /// True when this location's tasks root is `root` (canonical comparison).
    pub fn is_in_root(&self, root: &Path) -> bool {
        let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        self.root == canonical
    }
}

/// Error resolving a task identifier to exactly one storage location.
#[derive(Debug)]
pub enum TaskLookupError {
    /// The identifier is not canonically parseable.
    Invalid(TaskIdError),
    /// No candidate root holds the task.
    NotFound(String),
    /// More than one root/project holds this identifier; picking one would
    /// risk mutating the wrong task, so resolution fails closed instead.
    Ambiguous { request: String, matches: Vec<TaskLocation> },
}

impl fmt::Display for TaskLookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TaskLookupError::Invalid(err) => write!(f, "Invalid task ID: {err}"),
            TaskLookupError::NotFound(request) => {
                write!(f, "Task '{request}' not found in any workspace tasks root")
            }
            TaskLookupError::Ambiguous { request, matches } => {
                write!(
                    f,
                    "Task '{}' matches multiple storage locations: {}; refusing to pick one arbitrarily",
                    request,
                    matches.iter().map(|location| format!("{} ({})", location.file.display(), location.full_id())).collect::<Vec<_>>().join("; ")
                )
            }
        }
    }
}

impl std::error::Error for TaskLookupError {}

impl From<TaskIdError> for TaskLookupError {
    fn from(err: TaskIdError) -> Self {
        TaskLookupError::Invalid(err)
    }
}

/// Resolve a full task ID to its single storage location across the primary
/// and sibling workspace roots.
pub fn resolve(root: &Path, raw: &str) -> Result<TaskLocation, TaskLookupError> {
    let id = TaskId::parse(raw)?;
    single(id.locate(root), raw)
}

/// Which project's ticket a bare number may name.
#[derive(Debug, Clone, Copy)]
pub enum NumberScope<'a> {
    /// That project's only (`--project`).
    Only(&'a str),
    /// That project's first, else the only ticket with the number.
    Prefer(&'a str),
}

/// Whether `raw` is a ticket number without its project.
pub fn is_bare_number(raw: &str) -> bool {
    !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit())
}

/// The ID a bare number names (DEV-1668), after any move. Archived and
/// soft-deleted tickets count; a number several projects use, none of them
/// preferred, is refused with their IDs.
pub fn resolve_number(root: &Path, raw: &str, scope: NumberScope) -> LoTaRResult<String> {
    if !is_bare_number(raw) {
        return Err(TaskLookupError::Invalid(TaskIdError::InvalidNumericSuffix(raw.to_string())).to_string().into());
    }
    let number = raw.parse::<u64>().map_err(|_| TaskLookupError::Invalid(TaskIdError::NumericOverflow(raw.to_string())).to_string())?;
    let current = |id: &TaskId| crate::storage::moves::current_id(root, &id.canonical());

    let (NumberScope::Only(project) | NumberScope::Prefer(project)) = scope;
    let preferred = TaskId { project: project.to_string(), number };
    if !preferred.locate(root).is_empty() {
        return Ok(current(&preferred));
    }
    if matches!(scope, NumberScope::Only(_)) {
        return Err(format!("Task '{preferred}' not found").into());
    }

    let mut ids = Vec::new();
    for candidate in StorageLocator::candidate_task_roots(root) {
        for (project, dir) in crate::utils::filesystem::list_visible_subdirs(&candidate) {
            if is_valid_project_prefix(&project) && !crate::storage::layout::find(&dir, number).is_empty() {
                ids.push(current(&TaskId { project, number }));
            }
        }
    }
    ids.sort_by(|a, b| compare_task_ids(a, b));
    ids.dedup();
    match ids.as_slice() {
        [] => Err(format!("Task '{raw}' not found").into()),
        [id] => Ok(id.clone()),
        _ => Err(format!("Task '{raw}' is not in project {project}, and several others have that number: {}; use the full ID", ids.join(", ")).into()),
    }
}

fn single(mut matches: Vec<TaskLocation>, request: &str) -> Result<TaskLocation, TaskLookupError> {
    match matches.len() {
        1 => Ok(matches.swap_remove(0)),
        0 => Err(TaskLookupError::NotFound(request.to_string())),
        _ => Err(TaskLookupError::Ambiguous { request: request.to_string(), matches }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_aliases_match_their_canonical_ticket() {
        assert!(aliases_match("TP-1", "TP-1"));
        assert!(aliases_match("TP-001", "TP-1"));
        assert!(aliases_match("TP-1", "TP-001"));
        assert!(aliases_match("ABC-OPS-012", "ABC-OPS-12"));
    }

    #[test]
    fn different_tickets_and_malformed_values_never_match() {
        assert!(!aliases_match("TP-1", "TP-2"));
        assert!(!aliases_match("TP-1", "DEV-1"));
        assert!(!aliases_match("abc", "TP-1"));
        assert!(!aliases_match("", "TP-1"));
        assert!(!aliases_match("TP-+1", "TP-1"));
        assert!(!aliases_match("TP-1-extra", "TP-1"));
    }

    #[test]
    fn parse_simple_uppercase_id() {
        let id = TaskId::parse("TP-1").unwrap();
        assert_eq!(id.project, "TP");
        assert_eq!(id.number, 1);
        assert_eq!(id.canonical(), "TP-1");
    }

    #[test]
    fn parse_hyphenated_prefix_uses_final_numeric_suffix() {
        let id = TaskId::parse("ABC-OPS-12").unwrap();
        assert_eq!(id.project, "ABC-OPS");
        assert_eq!(id.number, 12);
        assert_eq!(id.canonical(), "ABC-OPS-12");
    }

    #[test]
    fn parse_multi_hyphen_prefix_with_numeric_tail_segment() {
        // The final segment is numeric, so the prefix keeps earlier numerics.
        let id = TaskId::parse("ABC-OPS-12-3").unwrap();
        assert_eq!(id.project, "ABC-OPS-12");
        assert_eq!(id.number, 3);
    }

    #[test]
    fn parse_digit_leading_prefix() {
        let id = TaskId::parse("42-7").unwrap();
        assert_eq!(id.project, "42");
        assert_eq!(id.number, 7);
    }

    #[test]
    fn parse_lowercase_and_unicode_prefixes_exact_case() {
        let lower = TaskId::parse("dev-ops-4").unwrap();
        assert_eq!(lower.project, "dev-ops");
        assert_eq!(lower.canonical(), "dev-ops-4");

        let unicode = TaskId::parse("ÜBER-2").unwrap();
        assert_eq!(unicode.project, "ÜBER");
    }

    #[test]
    fn parse_padded_alias_collapses_to_number() {
        let id = TaskId::parse("TP-001").unwrap();
        assert_eq!(id.number, 1);
        assert_eq!(id.canonical(), "TP-1");
        assert_eq!(TaskId::parse("TP-001"), TaskId::parse("TP-1"));
    }

    #[test]
    fn parse_accepts_underscore_in_prefix() {
        let id = TaskId::parse("My_Project-2").unwrap();
        assert_eq!(id.project, "My_Project");
    }

    #[test]
    fn parse_rejects_empty_and_separatorless_ids() {
        assert_eq!(TaskId::parse(""), Err(TaskIdError::Empty));
        assert_eq!(TaskId::parse("TP123"), Err(TaskIdError::MissingNumericSuffix));
    }

    #[test]
    fn parse_rejects_malformed_suffixes() {
        for bad in [
            "TP-ABC", "TP-", "TP--", "TP-1x", "TP-x1", "TP-1.5", "TP-1 2", "TP- 1", "TP-1 ", "TP-１", // fullwidth digit is not ASCII
        ] {
            assert!(matches!(TaskId::parse(bad), Err(TaskIdError::InvalidNumericSuffix(_))), "expected numeric-suffix rejection for {bad:?}");
        }
    }

    #[test]
    fn parse_rejects_plus_digit_suffix() {
        assert!(matches!(TaskId::parse("TP-+12"), Err(TaskIdError::InvalidNumericSuffix(_))));
        assert!(matches!(TaskId::parse("TP-12+"), Err(TaskIdError::InvalidNumericSuffix(_))));
    }

    #[test]
    fn parse_rejects_traversal_and_unsafe_prefixes() {
        for bad in ["../evil-1", "..-1", ".-1", "a/b-1", "a\\b-1", "/tmp/abs-1", "@sprints-1", ".hidden-1", "-flag-1", "a b-1", "a..b-1"] {
            assert!(matches!(TaskId::parse(bad), Err(TaskIdError::InvalidPrefix(_))), "expected prefix rejection for {bad:?}");
        }
    }

    #[test]
    fn parse_rejects_numeric_overflow() {
        assert!(matches!(TaskId::parse("TP-99999999999999999999999"), Err(TaskIdError::NumericOverflow(_))));
        assert_eq!(TaskId::parse("TP-18446744073709551615").unwrap().number, u64::MAX);
    }

    #[test]
    fn parse_rejects_overlong_prefix() {
        let long = "A".repeat(65);
        assert!(matches!(TaskId::parse(&format!("{long}-1")), Err(TaskIdError::InvalidPrefix(_))));
        let max = format!("{}-1", "A".repeat(64));
        assert!(TaskId::parse(&max).is_ok());
    }

    #[test]
    fn parse_no_case_folding_between_ids() {
        let upper = TaskId::parse("ABC-OPS-12").unwrap();
        let lower = TaskId::parse("abc-ops-12").unwrap();
        assert_ne!(upper.project, lower.project);
        assert_ne!(upper, lower);
    }

    #[test]
    fn a_number_names_the_preferred_projects_ticket_else_the_only_one() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(".tasks");
        for file in ["TP/1.yml", "OPS/1.yml", "OPS/2.yml", "OPS/@archive/3.yml", "OPS/4.yml", "WEB/4.yml"] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x: 1\n").unwrap();
        }
        let prefer = |raw| resolve_number(&root, raw, NumberScope::Prefer("TP")).map_err(|error| error.to_string());
        assert_eq!(prefer("1").unwrap(), "TP-1");
        assert_eq!(prefer("002").unwrap(), "OPS-2");
        assert_eq!(prefer("3").unwrap(), "OPS-3");
        assert!(prefer("4").unwrap_err().contains("OPS-4, WEB-4"));
        assert_eq!(prefer("5").unwrap_err(), "Task '5' not found");
        assert!(prefer("abc").unwrap_err().contains("Invalid task ID"));
        assert!(prefer("99999999999999999999999").unwrap_err().contains("overflows"));

        let only = |raw| resolve_number(&root, raw, NumberScope::Only("TP")).map_err(|error| error.to_string());
        assert_eq!(only("1").unwrap(), "TP-1");
        assert_eq!(only("2").unwrap_err(), "Task 'TP-2' not found");
    }
}

#[cfg(test)]
mod natural_order_tests {
    use super::compare_task_ids;

    #[test]
    fn task_ids_sort_by_prefix_then_number() {
        let mut ids = vec!["B-1", "A-10", "A-2", "A-002", "A-1", "AB-3", "A", "A-x", "A-99999999999999999999999"];
        ids.sort_by(|a, b| compare_task_ids(a, b));
        assert_eq!(ids, vec!["A", "A-1", "A-002", "A-2", "A-10", "A-99999999999999999999999", "A-x", "AB-3", "B-1",]);
    }
}
