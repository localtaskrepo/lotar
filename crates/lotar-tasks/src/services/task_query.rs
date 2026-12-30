//! Shared task query executor and field accessor (DEV-57).
//!
//! One strict, deterministic post-storage pipeline for task listing, used by
//! every interface through `services::task_list` (DEV-230): smart filters
//! (`due`, `due_within`, `recent`, `needs`, `has`, effort bounds), sorting
//! (`sort_by` builtins plus `custom:<name>` / `field:<name>`), `order`, and
//! the canonical-ID ascending tiebreak.
//!
//! Contract:
//! - Default order: `modified` descending, ties broken by natural task ID
//!   order ascending (`A-2` before `A-10`; the tiebreak never flips with `order`).
//! - Explicit invalid enum values (`order`, `sort_by`, `due`, `recent`,
//!   `needs`, `sprints`, config enums) are errors; nothing fails open.
//! - Due smart filters bucket by the task's local calendar date computed
//!   from a injectable clock so boundaries stay DST-safe; `soon` covers
//!   `(today, today+7]`, `later` is strictly after `today+7`, `overdue` is
//!   strictly before today.
//! - Stored due dates are parsed as RFC3339, naive local datetimes, or
//!   date-only (local midnight) — the persisted formats. Human keywords
//!   ("today", "+3d") are intentionally NOT re-evaluated at query time.
//! - `recent=<N>d|<N>w` compares parsed `modified` instants against
//!   `now - N days` (inclusive lower bound).

use crate::api_types::TaskDTO;
use crate::storage::task_row::References;
use crate::types::ReferenceKind;
use crate::utils::text_search::{SearchQuery, Searchable, fold};
use crate::utils::time;
use crate::utils::time::{parse_stored_datetime_to_utc, parse_stored_due};
use jiff::Timestamp;
use jiff::civil::Date;
use std::cmp::Ordering;
use std::collections::BTreeSet;

/// Builtin sort keys (the CLI `--sort-by` vocabulary).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Priority,
    Status,
    Effort,
    DueDate,
    Created,
    Modified,
    Assignee,
    Reporter,
    Title,
    Type,
    Project,
    Id,
    Tags,
    Sprints,
    /// Releases in version order (DEV-393); tasks in no release first.
    Releases,
    /// Best text match first for the current search; without a search it
    /// falls back to the default order (modified desc). DEV-167.
    Relevance,
}

impl SortKey {
    /// Every builtin key. The parser accepts these names (plus aliases), and
    /// `--sort-by` help and its error list them from here (DEV-1222).
    pub const ALL: [SortKey; 16] = [
        SortKey::Priority,
        SortKey::Status,
        SortKey::Effort,
        SortKey::DueDate,
        SortKey::Created,
        SortKey::Modified,
        SortKey::Assignee,
        SortKey::Reporter,
        SortKey::Title,
        SortKey::Type,
        SortKey::Project,
        SortKey::Id,
        SortKey::Tags,
        SortKey::Sprints,
        SortKey::Releases,
        SortKey::Relevance,
    ];

    pub fn name(self) -> &'static str {
        match self {
            SortKey::Priority => "priority",
            SortKey::Status => "status",
            SortKey::Effort => "effort",
            SortKey::DueDate => "due-date",
            SortKey::Created => "created",
            SortKey::Modified => "modified",
            SortKey::Assignee => "assignee",
            SortKey::Reporter => "reporter",
            SortKey::Title => "title",
            SortKey::Type => "type",
            SortKey::Project => "project",
            SortKey::Id => "id",
            SortKey::Tags => "tags",
            SortKey::Sprints => "sprints",
            SortKey::Releases => "releases",
            SortKey::Relevance => "relevance",
        }
    }

    /// The builtin names, joined with `separator`.
    pub fn names(separator: &str) -> String {
        Self::ALL.map(SortKey::name).join(separator)
    }
}

/// Resolved sort specification: a builtin key or a custom field name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SortSpec {
    Builtin(SortKey),
    Custom(String),
    /// A version custom field (DEV-373), in version order; tasks without a
    /// readable version come first.
    Version(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortOrder {
    Asc,
    Desc,
}

impl SortOrder {
    pub fn is_desc(self) -> bool {
        matches!(self, SortOrder::Desc)
    }

    /// Turn an ascending comparison into this order.
    fn direct(self, ascending: Ordering) -> Ordering {
        if self.is_desc() { ascending.reverse() } else { ascending }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DueFilter {
    Today,
    Soon,
    Later,
    Overdue,
}

/// `recent`: changed within the last N days (DEV-3), measured from the
/// task's `modified` time. `-recent:30d` leaves those out: not changed for
/// 30 days.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecentFilter {
    pub days: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NeedsFlag {
    Due,
    Effort,
}

/// `has` smart filter: tasks carrying a kind of reference (DEV-216).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HasFlag {
    /// Any managed attachment.
    Attachment,
    /// An image attachment (by extension).
    Image,
    /// A link reference.
    Link,
    /// At least one tag (DEV-228).
    Tag,
    /// A question comment no answer points to (DEV-488).
    Question,
    /// Membership in at least one sprint (DEV-1367); `-has:sprint` is the sprint backlog.
    Sprint,
    /// A status the task's own project lists in `issue.waiting_states`
    /// (DEV-1488). It needs each project's configuration, so the task list
    /// applies it ([`crate::services::task_list`]), not [`apply_smart_filters`].
    Waiting,
    /// A type the task's own project lists in `issue.bug_types` (unset, `Bug`; DEV-1891).
    Bug,
    /// A status the task's own project does not count as done (DEV-1894).
    Open,
    /// A status the task's own project lists in `issue.waiting_states` or
    /// `issue.blocked_states`: what Insights counts as waiting (DEV-1894).
    OnHold,
}

/// Strict `agent` CSV parser (DEV-1292): each entry one of `states`, what
/// the task hooks name ([`crate::hooks::TaskHooks::work_states`]).
pub fn parse_agent(raw: &str, states: &[&'static str]) -> Result<BTreeSet<&'static str>, String> {
    let expected = states.join(", ");
    if raw.trim().is_empty() {
        return Err(format!("Invalid agent: must not be blank (omit the parameter or supply {expected})"));
    }
    raw.split(',')
        .map(|token| {
            let token = token.trim().to_ascii_lowercase();
            states.iter().copied().find(|state| *state == token).ok_or_else(|| {
                if token.is_empty() {
                    format!("Invalid agent: empty entry (expected CSV of {expected})")
                } else {
                    format!("Invalid agent entry: '{token}' (expected {expected})")
                }
            })
        })
        .collect()
}

/// Extensions treated as images by the `has:image` filter and the web UI.
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "svg", "avif", "bmp", "ico", "heic", "heif", "tif", "tiff"];

/// Advertised `soon` window in days (docs/help + openapi vocabulary).
pub const SOON_WINDOW_DAYS: i64 = 7;

#[derive(Clone, Debug)]
pub struct TaskQueryOptions {
    pub sort: SortSpec,
    pub order: SortOrder,
    pub due: Option<DueFilter>,
    pub recent: Option<RecentFilter>,
    pub needs: BTreeSet<NeedsFlag>,
    pub has: BTreeSet<HasFlag>,
    /// Due from today through today + N days, inclusive (CLI `--due-soon`).
    pub due_within_days: Option<u32>,
    /// Inclusive effort bounds; tasks without a comparable effort never match.
    pub effort_min: Option<crate::utils::effort::EffortParsed>,
    pub effort_max: Option<crate::utils::effort::EffortParsed>,
    /// The free-text search, used to order by relevance.
    pub search: Option<SearchQuery>,
    /// Configured priority and status order for sorting by them.
    pub ranks: SortRanks,
}

/// Configured value order for `priority` and `status` sorts (DEV-234):
/// ascending follows the configuration (Low before High, Todo before Done),
/// so the default descending order lists the highest priority first.
/// Values the configuration does not list sort after the listed ones, by name.
#[derive(Clone, Debug, Default)]
pub struct SortRanks {
    pub priority: Vec<String>,
    pub status: Vec<String>,
    /// Release IDs in version order, for sorting by release.
    pub releases: Vec<u32>,
}

fn compare_ranked(order: &[String], a: &str, b: &str) -> Ordering {
    let rank = |value: &str| {
        let key = crate::types::canonical_key(value);
        order.iter().position(|known| crate::types::canonical_key(known) == key).unwrap_or(order.len())
    };
    rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
}

impl TaskQueryOptions {
    /// Apply this order to results already filtered across workspaces.
    pub fn order_results<T: TaskSortFields + Searchable>(&self, tasks: &mut [(String, T)]) {
        order_rows(tasks, pair, self);
    }

    /// Order the tasks of another folder too: its priorities and statuses
    /// rank after the known ones, and a field is a version field when any
    /// folder declares it as one.
    pub(super) fn add_folder(&mut self, other: &Self) {
        for (known, added) in [(&mut self.ranks.priority, &other.ranks.priority), (&mut self.ranks.status, &other.ranks.status)] {
            for value in added {
                let key = crate::types::canonical_key(value);
                if !known.iter().any(|known| crate::types::canonical_key(known) == key) {
                    known.push(value.clone());
                }
            }
        }
        if matches!(other.sort, SortSpec::Version(_)) {
            self.sort = other.sort.clone();
        }
    }
}

impl Default for TaskQueryOptions {
    fn default() -> Self {
        Self {
            sort: SortSpec::Builtin(SortKey::Modified),
            order: SortOrder::Desc,
            due: None,
            recent: None,
            needs: BTreeSet::new(),
            has: BTreeSet::new(),
            due_within_days: None,
            effort_min: None,
            effort_max: None,
            search: None,
            ranks: SortRanks::default(),
        }
    }
}

fn parse_builtin_sort_key(lower: &str) -> Option<SortKey> {
    let canonical = match lower {
        "due" => "due-date",
        "release" => "releases",
        "best-match" => "relevance",
        other => other,
    };
    SortKey::ALL.into_iter().find(|key| key.name() == canonical)
}

/// Strict `sort_by` parser shared by REST and MCP: builtin keys plus the
/// `custom:<name>` form and the CLI `field:<name>` alias (case-insensitive
/// prefix; the field name keeps its original spelling for lookups).
pub fn parse_sort_by(raw: &str) -> Result<SortSpec, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("sort_by must not be empty".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    for prefix in ["custom:", "field:"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let name = rest.trim();
            if name.is_empty() {
                return Err(format!("sort_by prefix '{prefix}' requires a field name (sort_by='{raw}')"));
            }
            // Keep the original spelling for case-insensitive field lookup.
            let original = &trimmed[trimmed.len() - name.len()..];
            return Ok(SortSpec::Custom(original.to_string()));
        }
    }
    if let Some(key) = parse_builtin_sort_key(&lower) {
        return Ok(SortSpec::Builtin(key));
    }
    Err(format!("Invalid sort_by: '{raw}' (expected a builtin key ({}), custom:<name>, or field:<name>)", SortKey::names(", ")))
}

pub fn parse_order(raw: &str) -> Result<SortOrder, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "asc" => Ok(SortOrder::Asc),
        "desc" => Ok(SortOrder::Desc),
        other => Err(format!("Invalid order: '{other}' (expected asc or desc)")),
    }
}

pub fn parse_due(raw: &str) -> Result<DueFilter, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "today" => Ok(DueFilter::Today),
        "soon" => Ok(DueFilter::Soon),
        "later" => Ok(DueFilter::Later),
        "overdue" => Ok(DueFilter::Overdue),
        other => Err(format!("Invalid due: '{other}' (expected today, soon, later, or overdue)")),
    }
}

/// An age in days or weeks (`14d`, `2w`, also a bare `0`), as days. `None` for
/// anything else, a negative or overflowing number included.
pub fn parse_age_days(raw: &str) -> Option<u32> {
    let value = raw.trim().to_ascii_lowercase();
    if value == "0" {
        return Some(0);
    }
    let (number, unit_days) = value.strip_suffix('d').map(|n| (n, 1)).or_else(|| value.strip_suffix('w').map(|n| (n, 7)))?;
    number.parse::<u32>().ok()?.checked_mul(unit_days)
}

/// `recent`: a positive number of days or weeks, `14d` or `2w`.
pub fn parse_recent(raw: &str) -> Result<RecentFilter, String> {
    match parse_age_days(raw) {
        Some(days) if days > 0 => Ok(RecentFilter { days }),
        _ => Err(format!("Invalid recent: '{}' (expected days or weeks, e.g. 7d, 30d, 2w)", raw.trim().to_ascii_lowercase())),
    }
}

/// `due_within`: a whole number of days (0 means due today).
pub fn parse_due_within(raw: &str) -> Result<u32, String> {
    raw.trim().parse::<u32>().map_err(|_| format!("Invalid due_within: '{}' (expected a number of days)", raw.trim()))
}

/// `effort_min` / `effort_max`: an effort such as `2h`, `1d 4h` or `5pt`.
pub fn parse_effort_bound(name: &str, raw: &str) -> Result<crate::utils::effort::EffortParsed, String> {
    crate::utils::effort::parse_effort_bound(raw).map_err(|e| format!("Invalid {name}: {e}"))
}

/// Strict `needs` CSV parser: every non-blank token must be `effort` or
/// `due`; blank tokens inside a non-blank value are rejected.
pub fn parse_needs(raw: &str) -> Result<BTreeSet<NeedsFlag>, String> {
    let mut out = BTreeSet::new();
    if raw.trim().is_empty() {
        return Err("Invalid needs: must not be blank (omit the parameter or supply effort, due)".to_string());
    }
    for token in raw.split(',') {
        let token = token.trim();
        match token.to_ascii_lowercase().as_str() {
            "effort" => {
                out.insert(NeedsFlag::Effort);
            }
            "due" => {
                out.insert(NeedsFlag::Due);
            }
            "" => {
                return Err("Invalid needs: empty entry (expected CSV of effort, due)".to_string());
            }
            other => {
                return Err(format!("Invalid needs entry: '{other}' (expected effort or due)"));
            }
        }
    }
    Ok(out)
}

/// Strict `has` CSV parser: attachment, image, link, tag, question, sprint, waiting, bug, open or on_hold.
pub fn parse_has(raw: &str) -> Result<BTreeSet<HasFlag>, String> {
    if raw.trim().is_empty() {
        return Err(
            "Invalid has: must not be blank (omit the parameter or supply attachment, image, link, tag, question, sprint, waiting, bug, open, on_hold)"
                .to_string(),
        );
    }
    let mut out = BTreeSet::new();
    for token in raw.split(',') {
        let flag = match token.trim().to_ascii_lowercase().as_str() {
            "attachment" | "attachments" | "file" | "files" => HasFlag::Attachment,
            "image" | "images" => HasFlag::Image,
            "link" | "links" => HasFlag::Link,
            "tag" | "tags" => HasFlag::Tag,
            "question" | "questions" => HasFlag::Question,
            "sprint" | "sprints" => HasFlag::Sprint,
            "waiting" => HasFlag::Waiting,
            "bug" | "bugs" => HasFlag::Bug,
            "open" => HasFlag::Open,
            "on_hold" => HasFlag::OnHold,
            "" => {
                return Err(
                    "Invalid has: empty entry (expected CSV of attachment, image, link, tag, question, sprint, waiting, bug, open, on_hold)".to_string()
                );
            }
            other => {
                return Err(format!("Invalid has entry: '{other}' (expected attachment, image, link, tag, question, sprint, waiting, bug, open or on_hold)"));
            }
        };
        out.insert(flag);
    }
    Ok(out)
}

/// Field accessor for the shared comparator.
pub trait TaskSortFields {
    fn title_str(&self) -> &str;
    fn status_str(&self) -> String;
    fn priority_str(&self) -> String;
    fn type_str(&self) -> String;
    fn assignee(&self) -> Option<&str>;
    fn reporter(&self) -> Option<&str>;
    /// Tags in stored order; the comparator array-lexes them as stored
    /// (no normalization, no reordering).
    fn tags(&self) -> &[String];
    /// Sprint memberships, ascending (deterministic numeric vec-lex key).
    fn sprints(&self) -> Vec<u32>;
    /// Release memberships.
    fn releases(&self) -> &[u32];
    fn due_date(&self) -> Option<&str>;
    fn effort(&self) -> Option<&str>;
    fn created(&self) -> &str;
    fn modified(&self) -> &str;
    fn custom_field_value(&self, name: &str) -> Option<String>;
    /// The lowest version a version field holds, if any is readable.
    fn custom_field_version(&self, name: &str) -> Option<crate::utils::version::Version>;
}

impl TaskSortFields for TaskDTO {
    fn title_str(&self) -> &str {
        self.title.as_str()
    }
    fn status_str(&self) -> String {
        self.status.to_string()
    }
    fn priority_str(&self) -> String {
        self.priority.to_string()
    }
    fn type_str(&self) -> String {
        self.task_type.to_string()
    }
    fn assignee(&self) -> Option<&str> {
        self.assignee.as_deref()
    }
    fn reporter(&self) -> Option<&str> {
        self.reporter.as_deref()
    }
    fn tags(&self) -> &[String] {
        self.tags.as_slice()
    }
    fn sprints(&self) -> Vec<u32> {
        let mut ids = self.sprints.clone();
        ids.sort_unstable();
        ids
    }
    fn releases(&self) -> &[u32] {
        self.releases.as_slice()
    }
    fn due_date(&self) -> Option<&str> {
        self.due_date.as_deref()
    }
    fn effort(&self) -> Option<&str> {
        self.effort.as_deref()
    }
    fn created(&self) -> &str {
        self.created.as_str()
    }
    fn modified(&self) -> &str {
        self.modified.as_str()
    }
    fn custom_field_value(&self, name: &str) -> Option<String> {
        crate::utils::custom_fields::extract_value_strings(&self.custom_fields, name).and_then(|values| values.into_iter().next())
    }
    fn custom_field_version(&self, name: &str) -> Option<crate::utils::version::Version> {
        let value = crate::utils::custom_fields::find_value(&self.custom_fields, name)?;
        crate::utils::version::value_versions(value).into_iter().min_by(crate::utils::version::Version::sort_cmp)
    }
}

impl<T: std::ops::Deref<Target = crate::storage::task_row::TaskRow>, E> TaskSortFields for crate::services::task_service::TaskView<T, E> {
    fn title_str(&self) -> &str {
        self.title()
    }
    fn status_str(&self) -> String {
        self.status().to_string()
    }
    fn priority_str(&self) -> String {
        self.priority().to_string()
    }
    fn type_str(&self) -> String {
        self.task_type().to_string()
    }
    fn assignee(&self) -> Option<&str> {
        self.assignee()
    }
    fn reporter(&self) -> Option<&str> {
        self.reporter()
    }
    fn tags(&self) -> &[String] {
        self.tags()
    }
    fn sprints(&self) -> Vec<u32> {
        let mut ids = self.sprints.clone();
        ids.sort_unstable();
        ids
    }
    fn releases(&self) -> &[u32] {
        self.task.releases.as_slice()
    }
    fn due_date(&self) -> Option<&str> {
        self.due_date()
    }
    fn effort(&self) -> Option<&str> {
        self.task.effort.as_deref()
    }
    fn created(&self) -> &str {
        self.task.created.as_str()
    }
    fn modified(&self) -> &str {
        self.modified()
    }
    fn custom_field_value(&self, name: &str) -> Option<String> {
        crate::utils::custom_fields::extract_value_strings(&self.task.custom_fields, name).and_then(|values| values.into_iter().next())
    }
    fn custom_field_version(&self, name: &str) -> Option<crate::utils::version::Version> {
        let value = crate::utils::custom_fields::find_value(&self.task.custom_fields, name)?;
        crate::utils::version::value_versions(value).into_iter().min_by(crate::utils::version::Version::sort_cmp)
    }
}

/// Read-only view of a task for shared filtering and ordering (DEV-1391):
/// implemented for both [`TaskDTO`] and [`crate::services::task_service::TaskView`].
pub trait TaskQueryView: TaskSortFields + Searchable + crate::utils::custom_fields::TaskFilterSource {
    fn is_done(&self) -> bool;
    fn is_waiting(&self) -> bool;
    fn is_bug(&self) -> bool;
    fn is_on_hold(&self) -> bool;
    fn deleted_at(&self) -> Option<&str>;
    fn is_archived(&self) -> bool;
    fn status_ref(&self) -> &crate::types::TaskStatus;
    fn priority_ref(&self) -> &crate::types::Priority;
    fn task_type_ref(&self) -> &crate::types::TaskType;
    fn references(&self) -> References<'_>;
    /// Whether a question comment waits for an answer.
    fn has_open_question(&self) -> bool;
    fn sprint_ids(&self) -> &[u32];
    fn parent_ref(&self) -> Option<&str>;
}

impl TaskQueryView for TaskDTO {
    fn is_done(&self) -> bool {
        self.task_state.as_ref().is_some_and(|state| state.is_done)
    }
    fn is_waiting(&self) -> bool {
        self.task_state.as_ref().is_some_and(|state| state.is_waiting)
    }
    fn is_bug(&self) -> bool {
        self.task_state.as_ref().is_some_and(|state| state.is_bug)
    }
    fn is_on_hold(&self) -> bool {
        self.task_state.as_ref().is_some_and(|state| state.is_on_hold)
    }
    fn deleted_at(&self) -> Option<&str> {
        self.deleted_at.as_deref()
    }
    fn is_archived(&self) -> bool {
        self.archived
    }
    fn status_ref(&self) -> &crate::types::TaskStatus {
        &self.status
    }
    fn priority_ref(&self) -> &crate::types::Priority {
        &self.priority
    }
    fn task_type_ref(&self) -> &crate::types::TaskType {
        &self.task_type
    }
    fn references(&self) -> References<'_> {
        References::Whole(&self.references)
    }
    fn has_open_question(&self) -> bool {
        !crate::types::open_questions(&self.comments).is_empty()
    }
    fn sprint_ids(&self) -> &[u32] {
        &self.sprints
    }
    fn parent_ref(&self) -> Option<&str> {
        self.relationships.parent.as_deref()
    }
}

impl<T: std::ops::Deref<Target = crate::storage::task_row::TaskRow>, E> TaskQueryView for crate::services::task_service::TaskView<T, E> {
    fn is_done(&self) -> bool {
        self.task_state.is_done
    }
    fn is_waiting(&self) -> bool {
        self.task_state.is_waiting
    }
    fn is_bug(&self) -> bool {
        self.task_state.is_bug
    }
    fn is_on_hold(&self) -> bool {
        self.task_state.is_on_hold
    }
    fn deleted_at(&self) -> Option<&str> {
        self.task.deleted_at.as_deref()
    }
    fn is_archived(&self) -> bool {
        self.archived
    }
    fn status_ref(&self) -> &crate::types::TaskStatus {
        self.status()
    }
    fn priority_ref(&self) -> &crate::types::Priority {
        self.priority()
    }
    fn task_type_ref(&self) -> &crate::types::TaskType {
        self.task_type()
    }
    fn references(&self) -> References<'_> {
        References::Row(&self.task.references)
    }
    fn has_open_question(&self) -> bool {
        self.task.open_question.is_some()
    }
    fn sprint_ids(&self) -> &[u32] {
        &self.sprints
    }
    fn parent_ref(&self) -> Option<&str> {
        self.task.relationships.parent.as_deref()
    }
}

/// The local calendar date an instant falls on.
fn local_date_of(instant: Timestamp) -> Date {
    time::local_date(instant)
}

/// Local "today" for a clock value.
pub fn today_local(now: Timestamp) -> Date {
    local_date_of(now)
}

/// Inclusive lower bound for `recent=<N>d`; the earliest moment when that is
/// out of range.
pub fn recent_cutoff(now: Timestamp, filter: RecentFilter) -> Timestamp {
    now.checked_sub(time::days(i64::from(filter.days))).unwrap_or(Timestamp::MIN)
}

/// Pure, DST-safe date-bucket test (calendar arithmetic only).
fn due_bucket_matches(due_local: Date, today: Date, filter: DueFilter) -> bool {
    let soon_end = today + time::days(SOON_WINDOW_DAYS);
    match filter {
        DueFilter::Today => due_local == today,
        DueFilter::Soon => due_local > today && due_local <= soon_end,
        DueFilter::Later => due_local > soon_end,
        DueFilter::Overdue => due_local < today,
    }
}

fn task_matches_due<T: TaskQueryView>(task: &T, filter: DueFilter, today: Date) -> bool {
    // DEV-21: only the Overdue bucket excludes terminal tasks ("completed
    // work is not overdue work"). Today/Soon/Later keep matching done
    // tasks. The bucket itself is recomputed here from the raw due value
    // and the injected clock, never trusted from a TaskDTO snapshot.
    if filter == DueFilter::Overdue && task.is_done() {
        return false;
    }
    due_raw_matches_bucket(task.due_date(), filter, today)
}

/// Shared predicate: does a stored due value fall in the requested bucket?
/// Date-only values bucket directly on their calendar date; instants on the
/// local date they fall on. Missing/unparseable values match nothing.
pub fn due_raw_matches_bucket(raw: Option<&str>, filter: DueFilter, today: Date) -> bool {
    let Some(due) = raw.and_then(parse_stored_due) else {
        return false;
    };
    due_bucket_matches(due.local_date(), today, filter)
}

/// Shared predicate for window filters (`--due-soon[=days]`): the due falls
/// on today or any of the next `days` calendar days (inclusive on both
/// ends, matching the documented "due within N days" wording).
pub fn due_raw_within_window(raw: Option<&str>, today: Date, days: i64) -> bool {
    let Some(due) = raw.and_then(parse_stored_due) else {
        return false;
    };
    let date = due.local_date();
    // A window past the last date there is has no end.
    date >= today && today.checked_add(time::days(days)).map_or(true, |end| date <= end)
}

fn task_matches_recent<T: TaskQueryView>(task: &T, cutoff: Timestamp) -> bool {
    let Some(modified) = time::parse_rfc3339(task.modified()).ok() else {
        return false;
    };
    modified >= cutoff
}

fn task_matches_needs<T: TaskQueryView>(task: &T, needs: &BTreeSet<NeedsFlag>) -> bool {
    for flag in needs {
        let missing = match flag {
            NeedsFlag::Effort => task.effort().unwrap_or("").trim().is_empty(),
            NeedsFlag::Due => task.due_date().unwrap_or("").trim().is_empty(),
        };
        if !missing {
            return false;
        }
    }
    true
}

/// Whether a file name has an image extension, so Markdown shows it as a picture.
pub fn is_image_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| IMAGE_EXTENSIONS.iter().any(|known| known.eq_ignore_ascii_case(ext)))
}

fn task_matches_has<T: TaskQueryView>(task: &T, has: &BTreeSet<HasFlag>) -> bool {
    has.iter().all(|flag| match flag {
        HasFlag::Tag => !task.tags().is_empty(),
        HasFlag::Attachment => task.references().values().any(|(kind, _)| kind == ReferenceKind::Attachment),
        HasFlag::Image => task.references().values().any(|(kind, name)| kind == ReferenceKind::Attachment && is_image_name(name)),
        HasFlag::Link => task.references().values().any(|(kind, _)| kind == ReferenceKind::Link),
        HasFlag::Question => task.has_open_question(),
        HasFlag::Sprint => !task.sprint_ids().is_empty(),
        // Checked against each project's configuration by the task list.
        HasFlag::Waiting => true,
        HasFlag::Bug => task.is_bug(),
        HasFlag::Open => !task.is_done(),
        HasFlag::OnHold => task.is_on_hold(),
    })
}

/// Apply the smart filters (`due`, `recent`, `needs`, `has`) in place.
pub fn apply_smart_filters<T: TaskQueryView>(tasks: &mut Vec<(String, T)>, options: &TaskQueryOptions, now: Timestamp) {
    if options.due.is_none()
        && options.due_within_days.is_none()
        && options.recent.is_none()
        && options.needs.is_empty()
        && options.has.is_empty()
        && options.effort_min.is_none()
        && options.effort_max.is_none()
    {
        return;
    }
    let today = today_local(now);
    let cutoff = options.recent.map(|filter| recent_cutoff(now, filter));
    tasks.retain(|(_, task)| {
        options.due.is_none_or(|filter| task_matches_due(task, filter, today))
            && options.due_within_days.is_none_or(|days| due_raw_within_window(task.due_date(), today, i64::from(days)))
            && cutoff.is_none_or(|cutoff| task_matches_recent(task, cutoff))
            && task_matches_needs(task, &options.needs)
            && task_matches_has(task, &options.has)
            && task_matches_effort(task, options)
    });
}

/// Inclusive effort bounds. A task without an effort, or with one of the
/// other kind (time vs points), does not match a bound.
fn task_matches_effort<T: TaskQueryView>(task: &T, options: &TaskQueryOptions) -> bool {
    if options.effort_min.is_none() && options.effort_max.is_none() {
        return true;
    }
    let Some(effort) = task.effort().and_then(|raw| crate::utils::effort::parse_effort(raw).ok()) else {
        return false;
    };
    options.effort_min.as_ref().is_none_or(|min| effort.total_cmp_ge(min)) && options.effort_max.as_ref().is_none_or(|max| effort.total_cmp_le(max))
}

/// Compare in the requested order, with missing values last in both (DEV-1814).
fn compare_missing_last<V>(a: Option<V>, b: Option<V>, order: SortOrder, compare: impl Fn(&V, &V) -> Ordering) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => order.direct(compare(&x, &y)),
        (a, b) => a.is_none().cmp(&b.is_none()),
    }
}

/// Points before hours, each by value (DEV-2418). An unparseable effort counts as missing.
fn compare_effort(a: Option<&str>, b: Option<&str>, order: SortOrder) -> Ordering {
    use crate::utils::effort::{EffortKind, parse_effort};
    let rank = |raw: Option<&str>| {
        raw.and_then(|s| parse_effort(s).ok()).map(|effort| match effort.kind {
            EffortKind::Points(points) => (0, points),
            EffortKind::TimeHours(hours) => (1, hours),
        })
    };
    compare_missing_last(rank(a), rank(b), order, |x, y| x.partial_cmp(y).unwrap_or(Ordering::Equal))
}

/// An unparseable due date counts as missing.
fn compare_optional_due(a: Option<&str>, b: Option<&str>, order: SortOrder) -> Ordering {
    let parse = |raw: Option<&str>| raw.and_then(parse_stored_datetime_to_utc);
    compare_missing_last(parse(a), parse(b), order, Ord::cmp)
}

fn compare_parsed_instant(a: &str, b: &str) -> Ordering {
    let parse = |raw: &str| time::parse_rfc3339(raw).ok();
    match (parse(a), parse(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}

/// A task's releases as positions in version order, earliest first.
fn release_positions(order: &[u32], releases: &[u32]) -> Vec<usize> {
    let mut positions: Vec<usize> = releases.iter().map(|id| order.iter().position(|known| known == id).unwrap_or(order.len())).collect();
    positions.sort_unstable();
    positions
}

fn project_prefix_of(id: &str) -> String {
    crate::storage::TaskId::parse(id).map(|parsed| parsed.project).unwrap_or_default()
}

/// Missing values first, then blank ones, numbers by value and other text
/// (DEV-1931).
fn compare_custom_values(a: Option<&str>, b: Option<&str>) -> Ordering {
    let number = |value: Option<&str>| value.and_then(crate::utils::custom_fields::finite_number);
    if let (Some(x), Some(y)) = (number(a), number(b)) {
        return x.partial_cmp(&y).unwrap_or(Ordering::Equal);
    }
    let group = |value: Option<&str>| match value {
        None => 0,
        Some(text) if text.trim().is_empty() => 1,
        Some(_) if number(value).is_some() => 2,
        Some(_) => 3,
    };
    group(a).cmp(&group(b)).then_with(|| a.cmp(&b))
}

/// Compare two tasks by the resolved sort spec, in the requested order.
fn compare_by_spec<T: TaskSortFields + ?Sized>(id_a: &str, a: &T, id_b: &str, b: &T, spec: &SortSpec, order: SortOrder, ranks: &SortRanks) -> Ordering {
    let ascending = match spec {
        SortSpec::Builtin(key) => match key {
            SortKey::Priority => compare_ranked(&ranks.priority, &a.priority_str(), &b.priority_str()),
            SortKey::Status => compare_ranked(&ranks.status, &a.status_str(), &b.status_str()),
            SortKey::Effort => return compare_effort(a.effort(), b.effort(), order),
            SortKey::DueDate => return compare_optional_due(a.due_date(), b.due_date(), order),
            SortKey::Created => compare_parsed_instant(a.created(), b.created()),
            SortKey::Modified => compare_parsed_instant(a.modified(), b.modified()),
            SortKey::Assignee => a.assignee().cmp(&b.assignee()),
            SortKey::Reporter => a.reporter().cmp(&b.reporter()),
            SortKey::Title => fold(a.title_str()).cmp(&fold(b.title_str())),
            SortKey::Tags => a.tags().to_vec().cmp(&b.tags().to_vec()),
            SortKey::Sprints => a.sprints().cmp(&b.sprints()),
            SortKey::Releases => release_positions(&ranks.releases, a.releases()).cmp(&release_positions(&ranks.releases, b.releases())),
            SortKey::Type => a.type_str().cmp(&b.type_str()),
            SortKey::Project => project_prefix_of(id_a).cmp(&project_prefix_of(id_b)),
            SortKey::Id => crate::storage::compare_task_ids(id_a, id_b),
            // Needs the search query; see `sort_by_relevance`.
            SortKey::Relevance => Ordering::Equal,
        },
        SortSpec::Custom(name) => compare_custom_values(a.custom_field_value(name).as_deref(), b.custom_field_value(name).as_deref()),
        SortSpec::Version(name) => match (a.custom_field_version(name), b.custom_field_version(name)) {
            (Some(va), Some(vb)) => va.sort_cmp(&vb),
            (a, b) => a.is_some().cmp(&b.is_some()),
        },
    };
    order.direct(ascending)
}

/// Sort tasks by the spec and order with the canonical-ID ascending
/// tiebreak. The tiebreak never flips with the requested order.
pub fn sort_tasks<T: TaskSortFields>(tasks: &mut [(String, T)], spec: &SortSpec, order: SortOrder) {
    sort_tasks_ranked(tasks, spec, order, &SortRanks::default());
}

/// [`sort_tasks`] with the configured priority and status order.
pub fn sort_tasks_ranked<T: TaskSortFields>(tasks: &mut [(String, T)], spec: &SortSpec, order: SortOrder, ranks: &SortRanks) {
    sort_rows_ranked(tasks, pair, spec, order, ranks);
}

/// The ID and task of a row that may carry more, such as the folder it came from.
type RowTask<R, T> = fn(&R) -> (&str, &T);

fn pair<T>(row: &(String, T)) -> (&str, &T) {
    (&row.0, &row.1)
}

fn sort_rows_ranked<R, T: TaskSortFields>(rows: &mut [R], task: RowTask<R, T>, spec: &SortSpec, order: SortOrder, ranks: &SortRanks) {
    rows.sort_by(|a, b| {
        let ((id_a, a), (id_b, b)) = (task(a), task(b));
        let primary = compare_by_spec(id_a, a, id_b, b, spec, order, ranks);
        if primary == Ordering::Equal { crate::storage::compare_task_ids(id_a, id_b) } else { primary }
    });
}

/// Full executor: smart filters, then global ordering. Returns the filtered
/// and ordered task list; pagination stays a caller concern.
pub fn apply<T: TaskQueryView>(tasks: &mut Vec<(String, T)>, options: &TaskQueryOptions, now: Timestamp) {
    apply_smart_filters(tasks, options, now);
    order_rows(tasks, pair, options);
}

pub(super) fn order_rows<R, T: TaskSortFields + Searchable>(rows: &mut [R], task: RowTask<R, T>, options: &TaskQueryOptions) {
    if options.sort == SortSpec::Builtin(SortKey::Relevance) {
        sort_by_relevance(rows, task, options.search.as_ref(), options.order);
    } else {
        sort_rows_ranked(rows, task, &options.sort, options.order, &options.ranks);
        exact_id_first(rows, task, options.search.as_ref());
    }
}

/// Put the task whose ID is the whole search first in any non-relevance
/// order, so `lotar list DEV-5` leads with DEV-5 and not with tickets that
/// mention it (DEV-529). The sort is stable: the others keep their order.
fn exact_id_first<R, T: Searchable>(rows: &mut [R], task: RowTask<R, T>, search: Option<&SearchQuery>) {
    if let Some(query) = search {
        rows.sort_by_key(|row| {
            let (id, task) = task(row);
            !query.is_exact_id(&task.search_document(id))
        });
    }
}

/// Order by search relevance: descending puts the best match first. Ties,
/// and every task when there is no search, fall back to the default order
/// (modified desc, then canonical ID asc), which the stable sort by score keeps.
fn sort_by_relevance<R, T: TaskSortFields + Searchable>(rows: &mut [R], task: RowTask<R, T>, search: Option<&SearchQuery>, order: SortOrder) {
    rows.sort_by(|a, b| {
        let ((id_a, a), (id_b, b)) = (task(a), task(b));
        compare_parsed_instant(b.modified(), a.modified()).then_with(|| crate::storage::compare_task_ids(id_a, id_b))
    });
    if let Some(query) = search.filter(|query| !query.is_empty()) {
        rows.sort_by_cached_key(|row| {
            let (id, task) = task(row);
            let score = i64::from(query.score(&task.search_document(id)).unwrap_or(0));
            if order.is_desc() { -score } else { score }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TaskComment;
    use crate::utils::time::Rfc3339;

    #[test]
    fn parse_agent_reads_a_csv_of_states() {
        let states = &["running", "queued", "waiting", "paused"];
        assert_eq!(parse_agent(" Running, queued ,running", states), Ok(BTreeSet::from(["running", "queued"])));
        assert_eq!(parse_agent("waiting,paused", states), Ok(BTreeSet::from(["waiting", "paused"])));
        assert!(parse_agent(" ", states).is_err_and(|e| e.contains("must not be blank")));
        assert!(parse_agent("running,,queued", states).is_err_and(|e| e.contains("empty entry")));
        assert_eq!(parse_agent("busy", states), Err("Invalid agent entry: 'busy' (expected running, queued, waiting, paused)".to_string()));
        assert!(parse_agent("running", &[]).is_err_and(|e| e.contains("'running'")), "without hooks no state is known");
    }

    #[test]
    fn parse_sort_by_accepts_builtins_and_prefixes() {
        assert_eq!(parse_sort_by("modified"), Ok(SortSpec::Builtin(SortKey::Modified)));
        assert_eq!(parse_sort_by(" Due-Date "), Ok(SortSpec::Builtin(SortKey::DueDate)));
        assert_eq!(parse_sort_by("due"), Ok(SortSpec::Builtin(SortKey::DueDate)));
        assert_eq!(parse_sort_by("effort"), Ok(SortSpec::Builtin(SortKey::Effort)));
        assert_eq!(parse_sort_by("custom:MyField"), Ok(SortSpec::Custom("MyField".to_string())));
        assert_eq!(parse_sort_by("FIELD:other"), Ok(SortSpec::Custom("other".to_string())));
    }

    /// A new `SortKey` breaks this match until it is listed here, and then
    /// fails the test until `SortKey::ALL` holds it at that index (DEV-1278).
    #[test]
    fn sort_key_all_lists_every_variant_in_order() {
        macro_rules! check_all {
            ($($variant:ident => $index:literal,)*) => {
                fn index_in_all(key: SortKey) -> usize {
                    match key {
                        $(SortKey::$variant => $index,)*
                    }
                }
                let variants = [$(SortKey::$variant,)*];
                assert_eq!(SortKey::ALL.len(), variants.len());
                for key in variants {
                    assert_eq!(SortKey::ALL[index_in_all(key)], key);
                }
            };
        }
        check_all! {
            Priority => 0,
            Status => 1,
            Effort => 2,
            DueDate => 3,
            Created => 4,
            Modified => 5,
            Assignee => 6,
            Reporter => 7,
            Title => 8,
            Type => 9,
            Project => 10,
            Id => 11,
            Tags => 12,
            Sprints => 13,
            Releases => 14,
            Relevance => 15,
        }
    }

    #[test]
    fn parse_sort_by_accepts_every_listed_key_and_alias() {
        for key in SortKey::ALL {
            assert_eq!(parse_sort_by(key.name()), Ok(SortSpec::Builtin(key)));
        }
        assert_eq!(parse_sort_by("release"), Ok(SortSpec::Builtin(SortKey::Releases)));
        assert_eq!(parse_sort_by("best-match"), Ok(SortSpec::Builtin(SortKey::Relevance)));
        assert!(parse_sort_by("nope").unwrap_err().contains("sprints, releases, relevance"));
    }

    #[test]
    fn parse_sort_by_rejects_bare_unknown_and_empty_prefix() {
        assert!(parse_sort_by("nope").is_err());
        assert!(parse_sort_by("custom:").is_err());
        assert!(parse_sort_by("").is_err());
    }

    #[test]
    fn parse_order_due_recent_needs_strict() {
        assert_eq!(parse_order("ASC"), Ok(SortOrder::Asc));
        assert_eq!(parse_order("desc"), Ok(SortOrder::Desc));
        assert!(parse_order("descending").is_err());
        assert_eq!(parse_due("TODAY"), Ok(DueFilter::Today));
        assert!(parse_due("tomorrow").is_err());
        assert_eq!(parse_recent("7d"), Ok(RecentFilter { days: 7 }));
        assert_eq!(parse_recent("30D"), Ok(RecentFilter { days: 30 }));
        assert_eq!(parse_recent("2w"), Ok(RecentFilter { days: 14 }));
        for bad in ["0d", "7", "7h", "-1d", "d"] {
            assert!(parse_recent(bad).is_err(), "{bad}");
        }
        for (raw, days) in [("0", Some(0)), ("0w", Some(0)), (" 2W ", Some(14)), ("-1d", None), ("4294967295w", None), ("7", None)] {
            assert_eq!(parse_age_days(raw), days, "{raw}");
        }
        let needs = parse_needs("effort,due").unwrap();
        assert!(needs.contains(&NeedsFlag::Effort) && needs.contains(&NeedsFlag::Due));
        assert!(parse_needs("effort,size").is_err());
        let has = parse_has("image, link").unwrap();
        assert!(has.contains(&HasFlag::Image) && has.contains(&HasFlag::Link));
        assert!(parse_has("").is_err() && parse_has("image,").is_err() && parse_has("pdf").is_err());
        assert!(parse_needs("effort,,due").is_err());
        assert!(parse_needs("").is_err(), "blank needs must be an explicit error");
    }

    #[test]
    fn due_buckets_cover_boundaries_without_overlap() {
        let today = jiff::civil::date(2026, 3, 8); // US DST spring-forward day
        let mk = |y, m, d| jiff::civil::date(y, m, d);
        assert!(due_bucket_matches(mk(2026, 3, 7), today, DueFilter::Overdue));
        assert!(due_bucket_matches(today, today, DueFilter::Today));
        assert!(due_bucket_matches(mk(2026, 3, 9), today, DueFilter::Soon));
        assert!(due_bucket_matches(mk(2026, 3, 15), today, DueFilter::Soon));
        assert!(due_bucket_matches(mk(2026, 3, 16), today, DueFilter::Later));
        // No overlaps: each boundary date matches exactly one bucket.
        for offset in -2..=10 {
            let d = today + time::days(offset);
            let matched: Vec<DueFilter> =
                [DueFilter::Today, DueFilter::Soon, DueFilter::Later, DueFilter::Overdue].into_iter().filter(|f| due_bucket_matches(d, today, *f)).collect();
            assert_eq!(matched.len(), 1, "date {d} matched {matched:?}");
        }
    }

    #[test]
    fn due_bucket_predicates_cover_window_and_overdue() {
        let today = jiff::civil::date(2026, 6, 10);
        let due = |d: i64| Some((today + time::days(d)).strftime("%Y-%m-%d").to_string());
        // Overdue bucket: strictly before today.
        assert!(due_raw_matches_bucket(due(-1).as_deref(), DueFilter::Overdue, today));
        assert!(!due_raw_matches_bucket(due(0).as_deref(), DueFilter::Overdue, today));
        // Window predicate (CLI --due-soon): inclusive today..=today+N.
        assert!(due_raw_within_window(due(0).as_deref(), today, 3));
        assert!(due_raw_within_window(due(3).as_deref(), today, 3));
        assert!(!due_raw_within_window(due(4).as_deref(), today, 3));
        assert!(!due_raw_within_window(None, today, 3));
        assert!(!due_raw_matches_bucket(None, DueFilter::Today, today));
    }

    fn dto(id: &str, modified: &str) -> crate::api_types::TaskDTO {
        crate::api_types::TaskDTO {
            url: None,
            task_state: None,
            deleted_at: None,
            archived: false,
            moved_from: Vec::new(),
            id: id.to_string(),
            title: format!("task {id}"),
            status: crate::types::TaskStatus::from("Todo"),
            priority: crate::types::Priority::from("Medium"),
            task_type: crate::types::TaskType::from("task"),
            reporter: None,
            assignee: None,
            created: "2026-01-01T00:00:00Z".to_string(),
            modified: modified.to_string(),
            due_date: None,
            effort: None,
            subtitle: None,
            description: None,
            tags: Vec::new(),
            relationships: crate::types::TaskRelationships::default(),
            comments: Vec::new(),
            references: Vec::new(),
            acceptance_criteria: Vec::new(),
            sprints: Vec::new(),
            sprint_order: Default::default(),
            releases: Vec::new(),
            history: Vec::new(),
            custom_fields: crate::types::CustomFields::new(),
            child_progress: None,
        }
    }

    #[test]
    fn sort_tasks_orders_custom_values_with_id_tiebreak() {
        let with_value = |id: &str, value: &str, modified: &str| {
            let mut t = dto(id, modified);
            t.custom_fields.insert("size".to_string(), crate::types::custom_value_string(value));
            t
        };
        let mut tasks = vec![
            ("B-2".to_string(), with_value("B-2", "large", "2026-01-01T00:00:00Z")),
            ("A-10".to_string(), dto("A-10", "2026-01-01T00:00:00Z")),
            ("A-2".to_string(), with_value("A-2", "small", "2026-01-01T00:00:00Z")),
            ("C-1".to_string(), dto("C-1", "2026-01-01T00:00:00Z")),
        ];
        sort_tasks(&mut tasks, &SortSpec::Custom("size".to_string()), SortOrder::Asc);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        // Missing custom values sort first (empty-string semantics, CLI
        // parity); equal values tie on natural ID order asc.
        assert_eq!(ids, vec!["A-10", "C-1", "B-2", "A-2"]);

        sort_tasks(&mut tasks, &SortSpec::Custom("size".to_string()), SortOrder::Desc);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        // Desc flips the primary order only; the tiebreak stays ID asc.
        assert_eq!(ids, vec!["A-2", "B-2", "A-10", "C-1"]);
    }

    /// The cases the web UI comparator is checked against too (DEV-390).
    #[test]
    fn sort_tasks_orders_version_fields_like_the_shared_cases() {
        #[derive(serde::Deserialize)]
        struct Cases {
            field: String,
            tasks: Vec<serde_json::Map<String, serde_json::Value>>,
            asc: Vec<String>,
            desc: Vec<String>,
        }
        let cases: Cases = serde_json::from_str(include_str!("../../tests/fixtures/version_sort_cases.json")).unwrap();
        let mut tasks: Vec<(String, TaskDTO)> = cases
            .tasks
            .into_iter()
            .map(|mut fields| {
                let id = fields.remove("id").and_then(|id| id.as_str().map(str::to_string)).unwrap();
                let mut task = dto(&id, "2026-01-01T00:00:00Z");
                for (name, value) in fields {
                    task.custom_fields.insert(name, serde_json::from_value(value).unwrap());
                }
                (id, task)
            })
            .collect();
        let spec = SortSpec::Version(cases.field);
        sort_tasks(&mut tasks, &spec, SortOrder::Asc);
        assert_eq!(tasks.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(), cases.asc);
        sort_tasks(&mut tasks, &spec, SortOrder::Desc);
        assert_eq!(tasks.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(), cases.desc);
    }

    /// Number fields, titles and efforts, also checked by the web UI comparator (DEV-1931).
    #[test]
    fn sort_tasks_orders_custom_fields_titles_and_efforts_like_the_shared_cases() {
        #[derive(serde::Deserialize)]
        struct Case {
            name: String,
            sort_by: String,
            tasks: Vec<CaseTask>,
            asc: Vec<String>,
            desc: Vec<String>,
        }
        #[derive(serde::Deserialize)]
        struct CaseTask {
            id: String,
            #[serde(default)]
            title: String,
            effort: Option<String>,
            #[serde(default)]
            custom_fields: crate::types::CustomFields,
        }
        let cases: Vec<Case> = serde_json::from_str(include_str!("../../tests/fixtures/sort_cases.json")).unwrap();
        for case in cases {
            let spec = parse_sort_by(&case.sort_by).unwrap();
            let mut tasks: Vec<(String, TaskDTO)> = case
                .tasks
                .into_iter()
                .map(|row| {
                    let mut task = dto(&row.id, "2026-01-01T00:00:00Z");
                    task.title = row.title;
                    task.effort = row.effort;
                    task.custom_fields = row.custom_fields;
                    (row.id, task)
                })
                .collect();
            for (order, expected) in [(SortOrder::Asc, &case.asc), (SortOrder::Desc, &case.desc)] {
                // The result must not depend on the order the tasks were read in.
                for shift in 0..tasks.len() {
                    let mut read = tasks.clone();
                    read.rotate_left(shift);
                    sort_tasks(&mut read, &spec, order);
                    assert_eq!(&read.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(), expected, "{} {order:?}, read from {shift}", case.name);
                }
                tasks.reverse();
            }
        }
    }

    /// Rust's sort panics on a circular comparison, but only in lists of more than 20 (DEV-2418).
    #[test]
    fn long_lists_of_hours_and_points_sort_by_kind_then_value() {
        const COUNT: usize = 64;
        // Points on even IDs, hours on odd ones, each amount on two tickets.
        let amount = |n: usize| n / 2 % 16 + 1;
        let tasks: Vec<(String, TaskDTO)> = (0..COUNT)
            .map(|n| {
                let id = format!("A-{n}");
                let mut task = dto(&id, "2026-01-01T00:00:00Z");
                task.effort = Some(format!("{}{}", amount(n), if n % 2 == 0 { "pt" } else { "h" }));
                (id, task)
            })
            .collect();
        for order in [SortOrder::Asc, SortOrder::Desc] {
            let mut expected: Vec<usize> = (0..COUNT).collect();
            expected.sort_by_key(|&n| {
                let rank = (n % 2 * COUNT + amount(n)).cast_signed();
                (if order.is_desc() { -rank } else { rank }, n)
            });
            let expected: Vec<String> = expected.into_iter().map(|n| format!("A-{n}")).collect();
            // Odd steps visit each ticket once.
            for step in (1..COUNT).step_by(2) {
                let mut read: Vec<_> = (0..COUNT).map(|at| tasks[at * step % COUNT].clone()).collect();
                sort_tasks(&mut read, &SortSpec::Builtin(SortKey::Effort), order);
                assert_eq!(read.into_iter().map(|(id, _)| id).collect::<Vec<_>>(), expected, "{order:?}, read in steps of {step}");
            }
        }
    }

    #[test]
    fn sort_tasks_modified_desc_is_default_shape() {
        let mut tasks = vec![
            ("A-1".to_string(), dto("A-1", "2026-01-01T00:00:00Z")),
            ("B-1".to_string(), dto("B-1", "2026-03-01T00:00:00Z")),
            ("C-1".to_string(), dto("C-1", "2026-02-01T00:00:00Z")),
        ];
        sort_tasks(&mut tasks, &SortSpec::Builtin(SortKey::Modified), SortOrder::Desc);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["B-1", "C-1", "A-1"]);
    }

    #[test]
    fn modified_offsets_sort_chronologically_not_lexically() {
        let mut tasks = vec![
            (
                "A-1".to_string(),
                dto("A-1", "2026-06-15T23:00:00+02:00"), // 21:00Z
            ),
            ("B-1".to_string(), dto("B-1", "2026-06-15T22:00:00Z")),
        ];
        sort_tasks(&mut tasks, &SortSpec::Builtin(SortKey::Modified), SortOrder::Asc);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["A-1", "B-1"]);
    }

    #[test]
    fn sort_tasks_orders_tags_and_sprints_vec_lex_with_empty_first() {
        let with_tags = |id: &str, tags: &[&str], modified: &str| {
            let mut t = dto(id, modified);
            t.tags = tags.iter().map(|s| s.to_string()).collect();
            t
        };
        let with_sprints = |id: &str, sprints: &[u32], modified: &str| {
            let mut t = dto(id, modified);
            t.sprints = sprints.to_vec();
            t
        };
        let mut tasks = vec![
            ("A-1".to_string(), with_tags("A-1", &["alpha"], "2026-01-01T00:00:00Z")),
            ("B-1".to_string(), with_tags("B-1", &[], "2026-01-01T00:00:00Z")),
            ("C-1".to_string(), with_tags("C-1", &["alpha", "beta"], "2026-01-01T00:00:00Z")),
        ];
        sort_tasks(&mut tasks, &SortSpec::Builtin(SortKey::Tags), SortOrder::Asc);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        // Empty vec first; then array-lex ([alpha] < [alpha, beta]).
        assert_eq!(ids, vec!["B-1", "A-1", "C-1"]);
        sort_tasks(&mut tasks, &SortSpec::Builtin(SortKey::Tags), SortOrder::Desc);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["C-1", "A-1", "B-1"]);

        let mut tasks = vec![
            ("A-1".to_string(), with_sprints("A-1", &[9], "2026-01-01T00:00:00Z")),
            ("B-1".to_string(), with_sprints("B-1", &[], "2026-01-01T00:00:00Z")),
            ("C-1".to_string(), with_sprints("C-1", &[2, 3], "2026-01-01T00:00:00Z")),
        ];
        sort_tasks(&mut tasks, &SortSpec::Builtin(SortKey::Sprints), SortOrder::Asc);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        // Numeric vec-lex: [] < [2,3] < [9].
        assert_eq!(ids, vec!["B-1", "C-1", "A-1"]);
    }

    #[test]
    fn sort_tasks_reporter_and_title_follow_scalar_and_option_semantics() {
        let with = |id: &str, title: &str, reporter: Option<&str>, modified: &str| {
            let mut t = dto(id, modified);
            t.title = title.to_string();
            t.reporter = reporter.map(str::to_string);
            t
        };
        let mut tasks = vec![
            ("A-1".to_string(), with("A-1", "Beta", Some("zoe"), "2026-01-01T00:00:00Z")),
            ("B-1".to_string(), with("B-1", "alpha", None, "2026-01-01T00:00:00Z")),
        ];
        sort_tasks(&mut tasks, &SortSpec::Builtin(SortKey::Title), SortOrder::Asc);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["B-1", "A-1"], "letter case does not matter");

        sort_tasks(&mut tasks, &SortSpec::Builtin(SortKey::Reporter), SortOrder::Asc);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["B-1", "A-1"], "None reporter sorts first asc, like assignee");
    }

    #[test]
    fn smart_filters_match_needs_and_recent_boundaries() {
        let now = time::parse_rfc3339("2026-06-15T12:00:00Z").unwrap();
        let cutoff = recent_cutoff(now, RecentFilter { days: 7 });
        let t_exact = dto("A-1", cutoff.to_rfc3339().as_str());
        let t_older = dto("B-1", (cutoff - jiff::SignedDuration::from_secs(1)).to_rfc3339().as_str());
        let mut needs_both = dto("C-1", now.to_rfc3339().as_str());
        needs_both.effort = None;
        needs_both.due_date = None;
        let mut tasks = vec![("A-1".to_string(), t_exact), ("B-1".to_string(), t_older), ("C-1".to_string(), needs_both)];
        let options = TaskQueryOptions {
            recent: Some(RecentFilter { days: 7 }),
            needs: [NeedsFlag::Effort, NeedsFlag::Due].into_iter().collect(),
            ..TaskQueryOptions::default()
        };
        apply_smart_filters(&mut tasks, &options, now);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        // Exact cutoff is included (>=), one second older is excluded; needs
        // requires blank effort AND blank due, which the fixture has.
        assert_eq!(ids, vec!["A-1", "C-1"]);
    }

    #[test]
    fn has_sprint_keeps_tasks_in_any_sprint() {
        // DEV-1367: `-has:sprint` selects the sprint backlog
        let has = parse_has("sprint").unwrap();
        assert!(has.contains(&HasFlag::Sprint));
        assert_eq!(parse_has("Sprints").unwrap(), has);
        let now = Timestamp::now();
        let mut planned = dto("A-1", now.to_rfc3339().as_str());
        planned.sprints = vec![7];
        let backlog = dto("B-1", now.to_rfc3339().as_str());
        let mut tasks = vec![("A-1".to_string(), planned), ("B-1".to_string(), backlog)];
        let options = TaskQueryOptions { has, ..TaskQueryOptions::default() };
        apply_smart_filters(&mut tasks, &options, now);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["A-1"]);
    }

    #[test]
    fn has_tag_keeps_tasks_with_any_tag() {
        // DEV-228
        let has = parse_has("tag").unwrap();
        assert!(has.contains(&HasFlag::Tag));
        assert_eq!(parse_has("Tags").unwrap(), has);
        let now = Timestamp::now();
        let mut tagged = dto("A-1", now.to_rfc3339().as_str());
        tagged.tags = vec!["ui".to_string()];
        let untagged = dto("B-1", now.to_rfc3339().as_str());
        let mut tasks = vec![("A-1".to_string(), tagged), ("B-1".to_string(), untagged)];
        let options = TaskQueryOptions { has, ..TaskQueryOptions::default() };
        apply_smart_filters(&mut tasks, &options, now);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["A-1"]);
    }

    #[test]
    fn has_question_keeps_tasks_with_an_open_question() {
        // DEV-488
        let has = parse_has("question").unwrap();
        let now = Timestamp::now();
        let mut asked = TaskComment::new("2026-11-13T10:00:00Z".into(), None, "Which?".into());
        asked.question =
            Some(Box::new(crate::types::CommentQuestion { options: Vec::new(), recommended: None, multiple: false, other: true, extra: Default::default() }));
        let mut open = dto("A-1", now.to_rfc3339().as_str());
        open.comments = vec![asked.clone()];
        let mut answered = dto("B-1", now.to_rfc3339().as_str());
        let mut answer = TaskComment::new("2026-11-13T11:00:00Z".into(), None, "Yes".into());
        answer.answer = Some(Box::new(crate::types::CommentAnswer {
            to: asked.date.clone(),
            choice: Vec::new(),
            note: Some("Yes".into()),
            via: None,
            relayed_by: None,
            extra: Default::default(),
        }));
        answered.comments = vec![asked, answer];
        let mut tasks = vec![("A-1".to_string(), open), ("B-1".to_string(), answered)];
        let options = TaskQueryOptions { has, ..TaskQueryOptions::default() };
        apply_smart_filters(&mut tasks, &options, now);
        let ids: Vec<&str> = tasks.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["A-1"]);
    }
}
