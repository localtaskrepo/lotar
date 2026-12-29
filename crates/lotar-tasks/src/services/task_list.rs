//! One task-list query for every interface (DEV-230).
//!
//! The CLI `list` command, REST `/api/tasks/list` and `/api/tasks/export`,
//! MCP `task_list` and the dependency graph all fill a [`TaskQueryInput`]
//! from their own wire format, [`TaskQueryInput::resolve`] validates it into
//! a [`TaskQuery`], and [`run`] loads, filters and orders the tasks. Each
//! interface keeps only its input mapping, pagination and output.

use crate::api_types::{TaskDTO, TaskListFilter};
use crate::config::types::ResolvedConfig;
use crate::services::parent_filter::ParentFilter;
use crate::services::task_query::{self, SortKey, SortSpec, TaskQueryOptions};
use crate::services::task_service::{ListedTask, TaskService};
use crate::storage::DeletionFilter;
use crate::storage::identity::aliases_match;
use crate::storage::layout::ArchiveFilter;
use crate::storage::manager::Storage;
use jiff::Timestamp;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

/// REST query keys with their own meaning; any other key is a field filter.
pub const KNOWN_QUERY_KEYS: &[&str] = &[
    "project",
    "status",
    "priority",
    "type",
    "tags",
    "sprints",
    "releases",
    "q",
    // The web search syntax (DEV-235), added to the other parameters.
    "query",
    "assignee",
    // Children of these tasks (DEV-1061).
    "parent",
    "order",
    "sort_by",
    "limit",
    "offset",
    "page_size",
    "per_page",
    "due",
    "due_within",
    "recent",
    "needs",
    "has",
    // Agent job states (DEV-1292).
    "agent",
    "effort_min",
    "effort_max",
    // RESERVED lifecycle property key (DEV-92): strict active|deleted|all
    // grammar, never interpreted as a custom-field filter.
    "deletion",
    // RESERVED (DEV-4): no|yes|all, whether `@archive` folders are scanned.
    "archived",
];

/// Parameter names that are not filters, with what to use instead.
const UNSUPPORTED_QUERY_KEYS: &[(&str, &str)] = &[
    ("page", "use offset and limit"),
    ("sort", "use sort_by and order"),
    ("format", "only /api/tasks/export takes format, and only csv"),
    ("cursor", "use offset and limit"),
];

/// Raw query terms, as the interface received them. Values are trimmed and
/// validated by [`TaskQueryInput::resolve`]; multi-value lists are already
/// split.
#[derive(Debug, Clone, Default)]
pub struct TaskQueryInput {
    pub project: Option<String>,
    pub status: Vec<String>,
    pub priority: Vec<String>,
    pub task_type: Vec<String>,
    pub tags: Vec<String>,
    /// Search text (all words must match, see `utils::text_search`).
    pub text: Option<String>,
    pub sprints: Vec<u32>,
    /// Release selectors (DEV-393): `none`, an ID, a label, or a version
    /// or version range.
    pub releases: Vec<String>,
    /// A member name, `@me`, or `none`, `unassigned` or `__none__` for
    /// unassigned tasks.
    pub assignee: Option<String>,
    /// Task IDs or `<repo>:<ID>`: only their children (DEV-1061, DEV-2202).
    pub parent: Vec<String>,
    /// The tasks folders `parent` is read from, in this order: whose tickets
    /// a plain ID means and whose `repos` a repo name is from. Empty: the
    /// folder queried.
    pub asked_from: Vec<PathBuf>,
    /// Other `key=value` filters: custom fields (declared, wildcard or
    /// `field:<name>`) and builtin fields such as `reporter`, matched loosely.
    pub fields: Vec<(String, String)>,
    pub deletion: DeletionFilter,
    /// Whether archived tasks are included (DEV-4).
    pub archived: ArchiveFilter,
    pub due: Option<String>,
    /// Due from today through today + N days, inclusive.
    pub due_within: Option<String>,
    pub recent: Option<String>,
    /// CSV of `effort`, `due`.
    pub needs: Option<String>,
    /// CSV of `attachment`, `image`, `link`, `tag`, `question`, `sprint`, `waiting`, `bug`, `open`, `on_hold`.
    pub has: Option<String>,
    /// CSV of agent job states: `running`, `queued`, `waiting`, `paused` (DEV-1292).
    pub agent: Option<String>,
    pub effort_min: Option<String>,
    pub effort_max: Option<String>,
    pub sort_by: Option<String>,
    pub order: Option<String>,
    /// Excluded filters (DEV-5): a task matching any of these is left out.
    /// Each holds one filter, e.g. from `-status:done`.
    pub exclude: Vec<TaskQueryInput>,
}

/// A validated query, ready for [`run`].
#[derive(Debug, Clone)]
pub struct TaskQuery {
    /// Filters applied while loading tasks.
    pub filter: TaskListFilter,
    /// Field filters matched in memory against each task.
    pub field_filters: BTreeMap<String, BTreeSet<String>>,
    /// Smart filters and ordering.
    pub options: TaskQueryOptions,
    /// The configuration enums and field names were resolved against: the
    /// requested project's, else the base configuration.
    pub config: ResolvedConfig,
    /// Tasks matching any of these are left out (DEV-5).
    pub exclude: Vec<TaskQuery>,
    /// The releases a task must be in (DEV-393).
    pub releases: Option<crate::services::release_service::ReleaseFilter>,
    /// A task must be a child of one of these (DEV-1061).
    pub parents: ParentFilter,
    /// Something must work on a task in one of these states (DEV-1292),
    /// named by [`crate::hooks::TaskHooks::work_states`].
    pub agent: BTreeSet<&'static str>,
    /// `has:waiting` (DEV-1488): a task's status must be in its own
    /// project's `issue.waiting_states`.
    pub waiting: bool,
}

/// Why a query was rejected. Interfaces map these onto their own error
/// shapes; the messages match the former per-interface ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskQueryError {
    /// A status, priority or type the configuration does not allow.
    InvalidEnum {
        /// `status`, `priority` or `type`.
        field: &'static str,
        value: String,
        message: String,
    },
    /// `@me` was requested but no identity is configured.
    UnresolvedMe,
    Invalid(String),
}

impl fmt::Display for TaskQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TaskQueryError::InvalidEnum { message, .. } => f.write_str(message),
            TaskQueryError::UnresolvedMe => f.write_str(crate::utils::identity::UNRESOLVED_ME),
            TaskQueryError::Invalid(message) => f.write_str(message),
        }
    }
}

impl TaskQueryError {
    /// The message as the CLI prints it: enum errors name the field
    /// (`Status validation failed: ...`).
    pub fn cli_message(&self) -> String {
        match self {
            TaskQueryError::InvalidEnum { field, message, .. } => {
                let label = match *field {
                    "status" => "Status",
                    "priority" => "Priority",
                    _ => "Task type",
                };
                format!("{label} validation failed: {message}")
            }
            other => other.to_string(),
        }
    }
}

impl From<String> for TaskQueryError {
    fn from(message: String) -> Self {
        TaskQueryError::Invalid(message)
    }
}

impl TaskQueryInput {
    /// Read a REST-style query map: CSV values, `q` for the search text,
    /// `query` in the web search syntax, and every key not in
    /// [`KNOWN_QUERY_KEYS`] as a field filter.
    pub fn from_params(query: &HashMap<String, String>) -> Result<Self, TaskQueryError> {
        let list = |key: &str| -> Vec<String> {
            query.get(key).map(|raw| raw.split(',').map(str::trim).filter(|part| !part.is_empty()).map(str::to_string).collect()).unwrap_or_default()
        };
        let mut fields = Vec::new();
        for (key, value) in query {
            if KNOWN_QUERY_KEYS.contains(&key.as_str()) {
                continue;
            }
            // Transport-style names a client may expect; never custom-field
            // filters, which would silently match nothing (DEV-275).
            if let Some(hint) = UNSUPPORTED_QUERY_KEYS.iter().find(|(name, _)| *name == key.as_str()).map(|(_, hint)| hint) {
                return Err(TaskQueryError::Invalid(format!("Unknown parameter '{key}': {hint}")));
            }
            for part in value.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                fields.push((key.clone(), part.to_string()));
            }
        }
        // Deterministic order regardless of the map's iteration order.
        fields.sort();
        let mut input = Self {
            project: query.get("project").cloned(),
            status: list("status"),
            priority: list("priority"),
            task_type: list("type"),
            tags: list("tags"),
            text: query.get("q").cloned(),
            sprints: parse_sprints_csv(query.get("sprints").map(String::as_str))?,
            releases: list("releases"),
            assignee: query.get("assignee").cloned(),
            parent: list("parent"),
            asked_from: Vec::new(),
            fields,
            deletion: parse_deletion(query.get("deletion").map(String::as_str))?,
            archived: query.get("archived").map(|raw| ArchiveFilter::parse(raw)).transpose()?.unwrap_or_default(),
            due: query.get("due").cloned(),
            due_within: query.get("due_within").cloned(),
            recent: query.get("recent").cloned(),
            needs: query.get("needs").cloned(),
            has: query.get("has").cloned(),
            agent: query.get("agent").cloned(),
            effort_min: query.get("effort_min").cloned(),
            effort_max: query.get("effort_max").cloned(),
            sort_by: query.get("sort_by").cloned(),
            order: query.get("order").cloned(),
            exclude: Vec::new(),
        };
        if let Some(text) = query.get("query") {
            input.add_search(&crate::utils::search_syntax::parse(text))?;
        }
        Ok(input)
    }

    /// Add a search written in the web search-box syntax (DEV-231), e.g.
    /// `status:todo,done has:tag owner:alice "login redirect"`. List filters
    /// add to what is already set; single-value filters replace it; the
    /// remaining words become the search text.
    pub fn add_search(&mut self, search: &crate::utils::search_syntax::ParsedSearch) -> Result<(), TaskQueryError> {
        if !search.errors.is_empty() {
            return Err(TaskQueryError::Invalid(search.errors.join("; ")));
        }
        let csv = |value: &str| -> Vec<String> { value.split(',').map(str::trim).filter(|part| !part.is_empty()).map(str::to_string).collect() };
        let merge = |current: &Option<String>, value: &str| match current {
            Some(existing) if !existing.trim().is_empty() => format!("{existing},{value}"),
            _ => value.to_string(),
        };
        let mut text = (!search.text.is_empty()).then(|| search.text.clone());
        for (key, value) in &search.filters {
            // `-key:value` excludes (DEV-5): one exclusion per value, so a
            // task matching any of them is left out.
            if let Some(negated) = key.strip_prefix('-') {
                for value in csv(value) {
                    let mut exclusion = TaskQueryInput::default();
                    let mut single = crate::utils::search_syntax::ParsedSearch::default();
                    single.filters.insert(negated.to_string(), value);
                    exclusion.add_search(&single)?;
                    self.exclude.push(exclusion);
                }
                continue;
            }
            match key.as_str() {
                "status" => self.status.extend(csv(value)),
                "priority" => self.priority.extend(csv(value)),
                "type" => self.task_type.extend(csv(value)),
                "tags" => self.tags.extend(csv(value)),
                "sprints" => self.sprints.extend(parse_sprints_csv(Some(value))?),
                "releases" => self.releases.extend(csv(value)),
                "project" => self.project = Some(value.clone()),
                "assignee" => self.assignee = Some(value.clone()),
                "parent" => self.parent.extend(csv(value)),
                "mine" => self.assignee = Some("@me".to_string()),
                "due" => self.due = Some(value.clone()),
                "due_within" => self.due_within = Some(value.clone()),
                "recent" => self.recent = Some(value.clone()),
                "needs" => self.needs = Some(merge(&self.needs, value)),
                "has" => self.has = Some(merge(&self.has, value)),
                "agent" => self.agent = Some(merge(&self.agent, value)),
                "effort_min" => self.effort_min = Some(value.clone()),
                "effort_max" => self.effort_max = Some(value.clone()),
                "order" => self.order = Some(value.clone()),
                "sort_by" => self.sort_by = Some(value.clone()),
                "deletion" => self.deletion = parse_deletion(Some(value))?,
                "archived" => self.archived = ArchiveFilter::parse(value)?,
                // `q=` sets the search text outright, as in the web UI.
                "q" => text = Some(value.clone()),
                _ => self.fields.extend(csv(value).into_iter().map(|v| (key.clone(), v))),
            }
        }
        if let Some(text) = text {
            self.text = Some(match self.text.take().filter(|t| !t.is_empty()) {
                Some(existing) if !search.filters.contains_key("q") => format!("{existing} {text}"),
                _ => text,
            });
        }
        Ok(())
    }

    /// Replace the project by its prefix; one that doesn't exist is an error.
    /// For the CLI: over REST such a project has an empty list (DEV-1825).
    pub fn require_project(&mut self, tasks_root: &Path) -> Result<(), String> {
        if let Some(project) = self.project.take().filter(|project| !project.trim().is_empty()) {
            self.project = Some(crate::utils::project::existing_project(&project, tasks_root)?);
        }
        Ok(())
    }

    /// Validate the input. Enums, custom field names and `@me` resolve
    /// against the requested project's configuration (else `base`), so
    /// project-only values work. Explicit invalid values are errors; nothing
    /// is silently dropped.
    pub fn resolve(self, base: &ResolvedConfig, tasks_root: &Path) -> Result<TaskQuery, TaskQueryError> {
        self.resolve_as(base, tasks_root, false)
    }

    /// [`Self::resolve`]; an `excluded` filter takes a status, priority or
    /// type its project doesn't have as written, so a shared exclusion such as
    /// `-status:wontdo` works in every project (DEV-1525, DEV-1776). It leaves
    /// out only the tasks that hold the value all the same.
    fn resolve_as(self, base: &ResolvedConfig, tasks_root: &Path, excluded: bool) -> Result<TaskQuery, TaskQueryError> {
        if let Some(text) = self.text.as_deref() {
            crate::utils::text_search::SearchQuery::validate(text)?;
        }

        let project = self.project.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(str::to_string);
        let config = query_config(project.as_deref(), base, tasks_root);

        let mut filter =
            TaskListFilter { project, tags: self.tags, sprints: self.sprints, deletion: self.deletion, archived: self.archived, ..TaskListFilter::default() };
        for raw in &self.status {
            let status = match crate::types::TaskStatus::parse_with_config(raw, &config) {
                // A status removed from the configuration still finds the
                // tasks that hold it, so they can be migrated (DEV-271).
                Err(message) if !excluded => stored_status(tasks_root, filter.project.as_deref(), raw, message),
                parsed => parsed,
            };
            filter.status.push(enum_value("status", raw, status, excluded)?);
        }
        for raw in &self.priority {
            filter.priority.push(enum_value("priority", raw, crate::types::Priority::parse_with_config(raw, &config), excluded)?);
        }
        for raw in &self.task_type {
            filter.task_type.push(enum_value("type", raw, crate::types::TaskType::parse_with_config(raw, &config), excluded)?);
        }

        if let Some(raw) = self.assignee.as_deref().map(str::trim).filter(|raw| !raw.is_empty()) {
            if crate::utils::member::is_unassigned(raw) {
                filter.assignee_none = true;
            } else {
                let name = if crate::utils::member::is_builtin_directive(raw) {
                    crate::utils::identity::resolve_current_user_for_project(Some(tasks_root), filter.project.as_deref()).ok_or(TaskQueryError::UnresolvedMe)?
                } else {
                    raw.to_string()
                };
                filter.assignee.push(crate::utils::member::normalize_member_value(&name, |n| config.is_agent(n)));
            }
        }

        // Builtin fields (`reporter`, `due_date`, ...) always match the task's
        // own value, even when the configuration allows any custom field.
        // Names are normalised, so spellings of one field (`Component`,
        // `field:COMPONENT`) share one filter whose values are ORed.
        let mut field_filters: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (key, value) in self.fields {
            let version_field = crate::utils::custom_fields::version_field_name(&key, &config);
            if version_field.is_none() && crate::utils::version::is_comparison(&value) {
                return Err(TaskQueryError::Invalid(format!("'{key}' is not a version field: only version fields compare with < and >")));
            }
            if let Some(builtin) = crate::utils::fields::is_reserved_field(&key) {
                field_filters.entry(builtin.to_string()).or_default().insert(value);
            } else if let Some(name) = version_field {
                // Version ranges (DEV-373) match in memory, like builtin fields.
                crate::utils::version::VersionReq::parse(&value).map_err(|message| TaskQueryError::Invalid(format!("Filter '{key}': {message}")))?;
                field_filters.entry(format!("field:{}", crate::utils::custom_fields::canonicalize(&name))).or_default().insert(value);
            } else if let Some(name) = crate::utils::custom_fields::resolve_filter_name(&key, &config) {
                filter.custom_fields.entry(crate::utils::custom_fields::canonicalize(&name)).or_default().push(value);
            } else {
                // Not a builtin field and not a declared custom field: it
                // can never match, so say so instead of returning nothing.
                return Err(TaskQueryError::Invalid(format!("Unknown filter '{key}': not a query parameter, a built-in field or a declared custom field")));
            }
        }

        let mut options = TaskQueryOptions { search: self.text.as_deref().map(crate::utils::text_search::SearchQuery::parse), ..TaskQueryOptions::default() };
        if let Some(raw) = self.sort_by.as_deref() {
            options.sort = match task_query::parse_sort_by(raw)? {
                SortSpec::Custom(name) => match crate::utils::custom_fields::version_field_name(&name, &config) {
                    Some(field) => SortSpec::Version(field),
                    None => SortSpec::Custom(name),
                },
                spec => spec,
            };
        }
        if let Some(raw) = self.order.as_deref() {
            options.order = task_query::parse_order(raw)?;
        }
        // Explicitly supplied blank values are errors (strict blanks):
        // callers omit empty parameters rather than sending `due=` &c.
        if let Some(raw) = self.due.as_deref() {
            options.due = Some(task_query::parse_due(raw)?);
        }
        if let Some(raw) = self.due_within.as_deref() {
            options.due_within_days = Some(task_query::parse_due_within(raw)?);
        }
        if let Some(raw) = self.recent.as_deref() {
            options.recent = Some(task_query::parse_recent(raw)?);
        }
        if let Some(raw) = self.needs.as_deref() {
            options.needs = task_query::parse_needs(raw)?;
        }
        if let Some(raw) = self.has.as_deref() {
            options.has = task_query::parse_has(raw)?;
        }
        let waiting = options.has.remove(&task_query::HasFlag::Waiting);
        if let Some(raw) = self.effort_min.as_deref() {
            options.effort_min = Some(task_query::parse_effort_bound("effort_min", raw)?);
        }
        if let Some(raw) = self.effort_max.as_deref() {
            options.effort_max = Some(task_query::parse_effort_bound("effort_max", raw)?);
        }

        options.ranks = task_query::SortRanks {
            priority: config.issue_priorities.values.iter().map(ToString::to_string).collect(),
            status: config.issue_states.values.iter().map(ToString::to_string).collect(),
            releases: if options.sort == SortSpec::Builtin(SortKey::Releases) {
                crate::services::release_service::ReleaseService::list(tasks_root).unwrap_or_default().into_iter().map(|record| record.id).collect()
            } else {
                Vec::new()
            },
        };

        // Exclusions look at every task, deleted ones included, so they can
        // remove whatever the main query found. Their values validate against
        // the requested project's configuration, as the main query's do.
        let mut exclude = Vec::with_capacity(self.exclude.len());
        for mut exclusion in self.exclude {
            exclusion.deletion = DeletionFilter::All;
            exclusion.archived = filter.archived;
            exclusion.asked_from.clone_from(&self.asked_from);
            exclude.push(exclusion.resolve_as(&config, tasks_root, true)?);
        }

        let releases = if self.releases.is_empty() {
            None
        } else {
            let records = crate::services::release_service::ReleaseService::list(tasks_root).map_err(|error| TaskQueryError::Invalid(error.to_string()))?;
            Some(crate::services::release_service::ReleaseFilter::resolve(&self.releases, &records)?)
        };

        let parents = ParentFilter::new(&self.parent, self.asked_from);
        let agent = self.agent.as_deref().map(|raw| task_query::parse_agent(raw, crate::hooks::get().work_states())).transpose()?.unwrap_or_default();
        Ok(TaskQuery { filter, field_filters, options, config, exclude, releases, parents, agent, waiting })
    }
}

impl TaskQueryInput {
    /// Drop the statuses, priorities and types that none of `folders` has from
    /// each list that also names one they have, and say which (DEV-1776). A
    /// list without a known value stays, for [`Self::resolve`] to refuse. Only
    /// for callers that show the warning to whoever wrote the query: elsewhere
    /// a search must not narrow unnoticed.
    pub fn skip_unknown_values(&mut self, folders: &[QueryFolder]) -> Option<String> {
        use crate::types::{Priority, TaskStatus, TaskType};
        if [&self.status, &self.priority, &self.task_type].iter().all(|values| values.len() < 2) {
            return None;
        }
        let configs: Vec<ResolvedConfig> = folders.iter().map(|folder| query_config(folder.project.as_deref(), &folder.config, &folder.root)).collect();
        // The configurations first: only a status none of them has is looked up in the tasks.
        let known_status = |raw: &str| {
            configs.iter().any(|config| TaskStatus::parse_with_config(raw, config).is_ok())
                || folders.iter().any(|folder| stored_status(&folder.root, folder.project.as_deref(), raw, String::new()).is_ok())
        };
        let known_priority = |raw: &str| configs.iter().any(|config| Priority::parse_with_config(raw, config).is_ok());
        let known_type = |raw: &str| configs.iter().any(|config| TaskType::parse_with_config(raw, config).is_ok());
        let place = if folders.len() == 1 { "for this project" } else { "in any listed repo" };
        let warning = |field: &str, plural: &str, skipped: Vec<String>, valid: Vec<&str>| {
            let skipped: Vec<String> = skipped.iter().map(|value| format!("'{value}'")).collect();
            format!("Skipped {field} {}: not enabled {place}. Valid {plural}: {}", skipped.join(", "), distinct(valid).join(", "))
        };

        let mut warnings = Vec::new();
        let skipped = skip_unknown(&mut self.status, known_status);
        if !skipped.is_empty() {
            let valid = configs.iter().flat_map(|config| &config.issue_states.values).map(TaskStatus::as_str).collect();
            warnings.push(warning("status", "statuses", skipped, valid));
        }
        let skipped = skip_unknown(&mut self.priority, known_priority);
        if !skipped.is_empty() {
            let valid = configs.iter().flat_map(|config| &config.issue_priorities.values).map(Priority::as_str).collect();
            warnings.push(warning("priority", "priorities", skipped, valid));
        }
        let skipped = skip_unknown(&mut self.task_type, known_type);
        if !skipped.is_empty() {
            let valid = configs.iter().flat_map(|config| &config.issue_types.values).map(TaskType::as_str).collect();
            warnings.push(warning("type", "types", skipped, valid));
        }
        (!warnings.is_empty()).then(|| warnings.join(". "))
    }
}

/// Take the values that aren't `known` out of `values`, each once; none when
/// no value is known. A blank one stays: it is an error, not a value to skip.
fn skip_unknown(values: &mut Vec<String>, known: impl Fn(&str) -> bool) -> Vec<String> {
    if values.len() < 2 {
        return Vec::new();
    }
    let (kept, skipped): (Vec<String>, Vec<String>) = values.iter().cloned().partition(|raw| raw.trim().is_empty() || known(raw));
    if kept.is_empty() {
        return Vec::new();
    }
    *values = kept;
    distinct(skipped.iter().map(|value| value.trim()).collect()).into_iter().map(str::to_string).collect()
}

/// `values` without those that repeat an earlier one in another spelling.
pub fn distinct(values: Vec<&str>) -> Vec<&str> {
    let mut seen = BTreeSet::new();
    values.into_iter().filter(|value| seen.insert(crate::types::canonical_key(value))).collect()
}

/// The configuration a query's values resolve against: its project's, else `base`.
fn query_config(project: Option<&str>, base: &ResolvedConfig, tasks_root: &Path) -> ResolvedConfig {
    match project {
        Some(prefix) => crate::config::resolution::config_for_project(tasks_root, Some(prefix)).unwrap_or_else(|_| base.clone()),
        None => base.clone(),
    }
}

/// One tasks folder of a query over several, see [`run_in_folders`].
#[derive(Clone)]
pub struct QueryFolder {
    pub root: PathBuf,
    /// The configuration its values resolve against without a `project`.
    pub config: ResolvedConfig,
    /// The queried project, as this folder names it.
    pub project: Option<String>,
}

/// A task [`run_in_folders`] found, with the index of its folder: two folders
/// may each hold a ticket of the same ID.
pub struct FolderTask<T> {
    pub folder: usize,
    pub id: String,
    pub task: T,
}

impl<T> FolderTask<T> {
    fn row(&self) -> (&str, &T) {
        (&self.id, &self.task)
    }
}

/// Query several tasks folders as one list in one order, `run` answering each
/// folder's part. A status, priority or type a folder doesn't know matches no
/// task there (DEV-1448); one that no folder knows is an error, as in a single
/// folder. An excluded one excludes only tasks that hold it. So is a query
/// every folder refuses for another reason, such as an unknown field.
pub fn run_in_folders<T: task_query::TaskSortFields + crate::utils::text_search::Searchable>(
    input: &TaskQueryInput,
    folders: &[QueryFolder],
    run: impl FnMut(usize, TaskQuery) -> Vec<(String, T)>,
) -> Result<Vec<FolderTask<T>>, TaskQueryError> {
    let (mut tasks, order) = query_in_folders(input, folders, run)?;
    if let Some(options) = order {
        task_query::order_rows(&mut tasks, FolderTask::row, &options);
    }
    Ok(tasks)
}

/// [`run_in_folders`] without the common order: each folder's tasks in the
/// order `run` gives them, one folder after the other, with the order that
/// spans them all (none when no folder took the query).
///
/// The search text is matched here, once over the tasks of every folder, not
/// by `run`: whether a word tolerates typos depends on all of them.
pub fn query_in_folders<T: crate::utils::text_search::Searchable>(
    input: &TaskQueryInput,
    folders: &[QueryFolder],
    mut run: impl FnMut(usize, TaskQuery) -> Vec<(String, T)>,
) -> Result<(Vec<FolderTask<T>>, Option<TaskQueryOptions>), TaskQueryError> {
    let status = known_values(&input.status, folders, |value| TaskQueryInput { status: vec![value], ..Default::default() })?;
    let priority = known_values(&input.priority, folders, |value| TaskQueryInput { priority: vec![value], ..Default::default() })?;
    let task_type = known_values(&input.task_type, folders, |value| TaskQueryInput { task_type: vec![value], ..Default::default() })?;
    let exclude = known_values(&input.exclude, folders, |value| TaskQueryInput { exclude: vec![value], ..Default::default() })?;
    let search = input.text.as_deref().map(crate::utils::text_search::SearchQuery::try_parse).transpose()?;
    let input = &TaskQueryInput { text: None, ..input.clone() };
    let known = status.into_iter().zip(priority).zip(task_type).zip(exclude);

    let mut tasks = Vec::new();
    let mut order: Option<TaskQueryOptions> = None;
    let mut first_error = None;
    for (index, (folder, (((status, priority), task_type), exclude))) in folders.iter().zip(known).enumerate() {
        let nothing_left = |asked: &[String], known: &[String]| !asked.is_empty() && known.is_empty();
        let no_match = nothing_left(&input.status, &status) || nothing_left(&input.priority, &priority) || nothing_left(&input.task_type, &task_type);
        let here = TaskQueryInput { project: folder.project.clone(), status, priority, task_type, exclude, ..input.clone() };
        let query = match here.resolve(&folder.config, &folder.root) {
            Ok(query) => query,
            Err(err) => {
                first_error.get_or_insert(err);
                continue;
            }
        };
        match &mut order {
            Some(order) => order.add_folder(&query.options),
            None => order = Some(query.options.clone()),
        }
        if !no_match {
            tasks.extend(run(index, query).into_iter().map(|(id, task)| FolderTask { folder: index, id, task }));
        }
    }
    if let Some(search) = &search {
        search.retain_matching(&mut tasks, |found| found.task.search_document(&found.id));
    }
    match (order, first_error) {
        (None, Some(err)) => Err(err),
        (order, _) => Ok((tasks, order.map(|order| TaskQueryOptions { search, ..order }))),
    }
}

/// Per folder, the `values` it accepts when `part` queries one alone; the
/// first folder's error for a value that no folder accepts.
fn known_values<V: Clone>(values: &[V], folders: &[QueryFolder], part: impl Fn(V) -> TaskQueryInput) -> Result<Vec<Vec<V>>, TaskQueryError> {
    let mut known = vec![Vec::new(); folders.len()];
    for value in values {
        let mut refused = Vec::new();
        for (folder, known) in folders.iter().zip(&mut known) {
            let alone = TaskQueryInput { project: folder.project.clone(), ..part(value.clone()) };
            match alone.resolve(&folder.config, &folder.root) {
                Ok(_) => known.push(value.clone()),
                Err(err) => refused.push(err),
            }
        }
        if refused.len() == folders.len()
            && let Some(err) = refused.into_iter().next()
        {
            return Err(err);
        }
    }
    Ok(known)
}

/// The spelling of `raw` as a status the base configuration lacks. A query
/// without a project spans every project, so it takes a status any project
/// configures, in that project's spelling (DEV-1355; DEV-371 asked for
/// this). A project's query takes only its own statuses (DEV-57). Either
/// takes a status no project configures any more while tasks still hold it,
/// so they can be migrated (DEV-271).
fn stored_status(tasks_root: &Path, project: Option<&str>, raw: &str, message: String) -> Result<crate::types::TaskStatus, String> {
    let wanted = raw.trim();
    if wanted.is_empty() {
        return Err(message);
    }
    let defined = crate::utils::filesystem::list_visible_subdirs(tasks_root).into_iter().find_map(|(prefix, _)| {
        let config = crate::config::resolution::config_for_project(tasks_root, Some(&prefix)).ok()?;
        config.issue_states.values.into_iter().find(|status| status.eq_ignore_case(wanted))
    });
    if let Some(status) = defined {
        return if project.is_some() { Err(message) } else { Ok(status) };
    }
    let filter = crate::storage::TaskFilter {
        project: project.map(str::to_string),
        deletion: DeletionFilter::All,
        archived: crate::storage::layout::ArchiveFilter::All,
        ..Default::default()
    };
    crate::storage::search::StorageSearch::search_shared(tasks_root, &filter)
        .into_iter()
        .map(|(_, task)| task.status.clone())
        .find(|status| status.eq_ignore_case(wanted))
        .ok_or(message)
}

/// Load, filter and order the tasks a query selects. Pagination is left to
/// the caller.
pub fn run(storage: &Storage, query: &TaskQuery, now: Timestamp) -> Vec<(String, TaskDTO)> {
    run_among(storage, query, now, |_| true)
}

/// [`run`] over the tasks `among` keeps, such as those in no sprint: search
/// words are matched against these only.
pub fn run_among(storage: &Storage, query: &TaskQuery, now: Timestamp, among: impl Fn(&ListedTask) -> bool) -> Vec<(String, TaskDTO)> {
    // The search and the epic progress scan read one key per file (DEV-1346).
    crate::storage::task_index::with_one_stat_per_file(|| TaskService::full_tasks(run_shared_among(storage, query, now, among)))
}

/// Like [`run`], keeping each cached [`crate::storage::task::Task`] behind its
/// shared [`std::sync::Arc`] instead of deep-cloning it into a [`TaskDTO`]
/// (DEV-1391). Epic `child_progress` is left to callers that emit list rows.
pub fn run_shared(storage: &Storage, query: &TaskQuery, now: Timestamp) -> Vec<(String, ListedTask)> {
    run_shared_among(storage, query, now, |_| true)
}

fn run_shared_among(storage: &Storage, query: &TaskQuery, now: Timestamp, among: impl Fn(&ListedTask) -> bool) -> Vec<(String, ListedTask)> {
    let mut tasks = TaskService::list_shared(storage, &query.filter);
    apply_release_filter(&mut tasks, query.releases.as_ref());
    query.parents.apply(storage, &mut tasks);
    apply_agent_filter(storage, &mut tasks, &query.agent);
    apply_waiting_filter(&mut tasks, query.waiting);
    apply_field_filters(&mut tasks, &query.field_filters, &query.config);
    task_query::apply_smart_filters(&mut tasks, &query.options, now);
    remove_excluded(storage, query, &mut tasks, now);
    tasks.retain(|(_, task)| among(task));
    apply_search(&mut tasks, &query.options);
    query.options.order_results(&mut tasks);
    tasks
}

/// Keep the tasks the search text matches. After every other filter: whether
/// a word tolerates typos depends on the tasks left.
pub(crate) fn apply_search<T: crate::utils::text_search::Searchable>(tasks: &mut Vec<(String, T)>, options: &TaskQueryOptions) {
    if let Some(search) = &options.search {
        search.retain_matching(tasks, |(id, task)| task.search_document(id));
    }
}

/// Keep tasks in one of the releases a `release:` term selects (DEV-393).
fn apply_release_filter<T: task_query::TaskQueryView>(tasks: &mut Vec<(String, T)>, filter: Option<&crate::services::release_service::ReleaseFilter>) {
    if let Some(filter) = filter {
        tasks.retain(|(_, task)| filter.matches(task.releases()));
    }
}

/// Keep the tasks something works on in one of `states` (DEV-1292): what
/// works on them (lotar-agent's jobs) answers through the task hooks.
pub(crate) fn apply_agent_filter<T>(storage: &Storage, tasks: &mut Vec<(String, T)>, states: &BTreeSet<&'static str>) {
    if states.is_empty() {
        return;
    }
    let tickets: Vec<String> =
        crate::hooks::get().tickets_at_work(&storage.root_path).into_iter().filter(|(_, state)| states.contains(state)).map(|(ticket, _)| ticket).collect();
    tasks.retain(|(id, _)| tickets.iter().any(|ticket| aliases_match(ticket, id)));
}

/// Keep the tasks whose status their own project lists in
/// `issue.waiting_states` (DEV-1488): a project's list replaces the global
/// one, as for the waiting count, and with no list nothing waits. The list
/// checked each status against the root it read the task from (DEV-1573).
pub(crate) fn apply_waiting_filter<T: task_query::TaskQueryView>(tasks: &mut Vec<(String, T)>, waiting: bool) {
    if waiting {
        tasks.retain(|(_, task)| task.is_waiting());
    }
}

/// Leave out tasks matching any of the query's exclusions (DEV-5).
pub fn remove_excluded<T: task_query::TaskQueryView + Clone>(storage: &Storage, query: &TaskQuery, tasks: &mut Vec<(String, T)>, now: Timestamp) {
    remove_matching(storage, &query.exclude, tasks, now);
}

/// Leave out tasks matching any of `exclusions`. Each exclusion is checked
/// against the given tasks in memory, with the same filters [`run`] applies,
/// rather than as its own workspace query (DEV-292).
pub fn remove_matching<T: task_query::TaskQueryView + Clone>(storage: &Storage, exclusions: &[TaskQuery], tasks: &mut Vec<(String, T)>, now: Timestamp) {
    if exclusions.is_empty() || tasks.is_empty() {
        return;
    }
    let mut excluded: std::collections::HashSet<String> = std::collections::HashSet::new();
    for exclusion in exclusions {
        let mut matching: Vec<(String, T)> =
            tasks.iter().filter(|(id, task)| !excluded.contains(id) && dto_matches_list_filter(storage, id, task, &exclusion.filter)).cloned().collect();
        TaskService::filter_assignees(&mut matching, &exclusion.filter);
        apply_release_filter(&mut matching, exclusion.releases.as_ref());
        exclusion.parents.apply(storage, &mut matching);
        apply_agent_filter(storage, &mut matching, &exclusion.agent);
        apply_waiting_filter(&mut matching, exclusion.waiting);
        apply_field_filters(&mut matching, &exclusion.field_filters, &exclusion.config);
        task_query::apply_smart_filters(&mut matching, &exclusion.options, now);
        remove_matching(storage, &exclusion.exclude, &mut matching, now);
        apply_search(&mut matching, &exclusion.options);
        excluded.extend(matching.into_iter().map(|(id, _)| id));
    }
    tasks.retain(|(id, _)| !excluded.contains(id));
}

/// The storage-level part of a list filter, evaluated on a task object
/// (mirrors `TaskService::list` and `StorageSearch::task_matches_filter`).
fn dto_matches_list_filter<T: task_query::TaskQueryView>(storage: &Storage, id: &str, task: &T, filter: &TaskListFilter) -> bool {
    use crate::storage::layout::ArchiveFilter;
    match filter.deletion {
        DeletionFilter::Active if task.deleted_at().is_some() => return false,
        DeletionFilter::Deleted if task.deleted_at().is_none() => return false,
        _ => {}
    }
    match filter.archived {
        ArchiveFilter::Exclude if task.is_archived() => return false,
        ArchiveFilter::Only if !task.is_archived() => return false,
        _ => {}
    }
    if let Some(project) = filter.project.as_deref() {
        let wanted = crate::utils::project::resolve_project_input(project, &storage.root_path);
        let prefix = crate::storage::TaskId::parse(id).map(|parsed| parsed.project).unwrap_or_default();
        // As given: a project of a nested workspace has no folder in this root.
        if !prefix.eq_ignore_ascii_case(&wanted) && !prefix.eq_ignore_ascii_case(project.trim()) {
            return false;
        }
    }
    // Any case: an exclusion may hold a value as the user wrote it.
    if !filter.status.is_empty() && !filter.status.iter().any(|status| status.eq_ignore_case(task.status_ref().as_str())) {
        return false;
    }
    if !filter.priority.is_empty() && !filter.priority.iter().any(|priority| priority.eq_ignore_case(task.priority_ref().as_str())) {
        return false;
    }
    if !filter.task_type.is_empty() && !filter.task_type.iter().any(|ty| ty.eq_ignore_case(task.task_type_ref().as_str())) {
        return false;
    }
    if !filter.tags.is_empty() && !filter.tags.iter().any(|wanted| task.tags().iter().any(|tag| crate::utils::fuzzy_match::tag_matches(tag, wanted))) {
        return false;
    }
    for (name, allowed) in &filter.custom_fields {
        let Some(values) = crate::utils::custom_fields::extract_value_strings(task.custom_fields(), name) else {
            return false;
        };
        if values.is_empty() || !crate::utils::fuzzy_match::fuzzy_set_match(&values, allowed) {
            return false;
        }
    }
    filter.sprints.is_empty() || task.sprint_ids().iter().any(|s| filter.sprints.contains(s))
}

/// IDs of the tasks a search in the web syntax selects, for commands that
/// act on a selection (DEV-236).
pub fn select_ids(storage: &Storage, base: &ResolvedConfig, tasks_root: &Path, search: &str) -> Result<Vec<String>, TaskQueryError> {
    Ok(select(storage, base, tasks_root, search)?.into_iter().map(|(id, _)| id).collect())
}

/// The tasks a search in the web syntax selects, read in one pass.
pub fn select(storage: &Storage, base: &ResolvedConfig, tasks_root: &Path, search: &str) -> Result<Vec<(String, TaskDTO)>, TaskQueryError> {
    Ok(run(storage, &search_query(base, tasks_root, search)?, Timestamp::now()))
}

/// The query a search in the web syntax stands for.
pub fn search_query(base: &ResolvedConfig, tasks_root: &Path, search: &str) -> Result<TaskQuery, TaskQueryError> {
    let mut input = TaskQueryInput::default();
    input.add_search(&crate::utils::search_syntax::parse(search))?;
    input.resolve(base, tasks_root)
}

/// Keep tasks whose field values loosely match every field filter. Version
/// fields match when one of their versions meets one of the ranges.
pub fn apply_field_filters<T: task_query::TaskQueryView>(tasks: &mut Vec<(String, T)>, filters: &BTreeMap<String, BTreeSet<String>>, config: &ResolvedConfig) {
    if filters.is_empty() {
        return;
    }
    let ranges: BTreeMap<&String, Vec<crate::utils::version::VersionReq>> = filters
        .iter()
        .filter(|(key, _)| crate::utils::custom_fields::version_field_name(key, config).is_some())
        .map(|(key, allowed)| (key, allowed.iter().filter_map(|raw| crate::utils::version::VersionReq::parse(raw).ok()).collect()))
        .collect();
    tasks.retain(|(id, task)| {
        filters.iter().all(|(key, allowed)| {
            if let Some(ranges) = ranges.get(key) {
                let name = key.strip_prefix("field:").unwrap_or(key);
                let versions =
                    crate::utils::custom_fields::find_value(task.custom_fields(), name).map(crate::utils::version::value_versions).unwrap_or_default();
                return versions.iter().any(|version| ranges.iter().any(|range| range.matches(version)));
            }
            let values: Vec<String> = crate::utils::custom_fields::resolve_task_filter_values(id, task, key, config)
                .unwrap_or_default()
                .into_iter()
                .filter(|value| !value.is_empty())
                .collect();
            let allowed: Vec<String> = allowed.iter().cloned().collect();
            !values.is_empty() && crate::utils::fuzzy_match::fuzzy_set_match(&values, &allowed)
        })
    });
}

/// The parsed value of an enum filter. An excluded value the configuration
/// lacks stays as written.
fn enum_value<T: for<'a> From<&'a str>>(field: &'static str, raw: &str, parsed: Result<T, String>, excluded: bool) -> Result<T, TaskQueryError> {
    match parsed {
        Err(_) if excluded && !raw.trim().is_empty() => Ok(T::from(raw)),
        parsed => parsed.map_err(|message| TaskQueryError::InvalidEnum { field, value: raw.trim().to_string(), message }),
    }
}

/// Strict `deletion` value (DEV-92): blank or absent means `active`;
/// anything other than exactly `active`, `deleted` or `all` is rejected.
pub fn parse_deletion(raw: Option<&str>) -> Result<DeletionFilter, String> {
    match raw {
        None => Ok(DeletionFilter::default()),
        Some(value) if value.trim().is_empty() => Ok(DeletionFilter::default()),
        Some("active") => Ok(DeletionFilter::Active),
        Some("deleted") => Ok(DeletionFilter::Deleted),
        Some("all") => Ok(DeletionFilter::All),
        Some(other) => Err(format!("Invalid deletion filter: '{other}' (expected active, deleted, or all)")),
    }
}

/// Strict `sprints` CSV: every entry of a non-blank value must be a positive
/// integer. Blank means no sprint filter (DEV-57).
pub fn parse_sprints_csv(raw: Option<&str>) -> Result<Vec<u32>, String> {
    let Some(value) = raw.filter(|v| !v.trim().is_empty()) else {
        return Ok(Vec::new());
    };
    value
        .split(',')
        .map(|part| {
            let part = part.trim();
            match part.parse::<u32>() {
                Ok(id) if id > 0 => Ok(id),
                _ => Err(format!("Invalid sprints entry: '{part}' (expected CSV of positive sprint ids)")),
            }
        })
        .collect()
}

/// Totals of one field over a task list (DEV-13): effort (time and points
/// kept apart) or a numeric custom field.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct FieldSum {
    /// `effort` or `field:<name>`.
    pub field: String,
    /// Custom fields: the total of the numeric values.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<f64>,
    /// Effort: total time in hours.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hours: Option<f64>,
    /// Effort: total points.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub points: Option<f64>,
    /// Tasks whose value was added.
    pub counted: usize,
    /// Tasks without a value.
    pub missing: usize,
    /// Tasks whose value is not a number (or not an effort).
    pub invalid: usize,
}

/// Sum `field` (`effort` or `field:<name>`) over `tasks`. Other builtin
/// fields are not numbers and are rejected, as is a bare custom field name.
pub fn sum_field(tasks: &[&TaskDTO], field: &str) -> Result<FieldSum, String> {
    let field = field.trim();
    if field.eq_ignore_ascii_case("effort") {
        let mut sum = FieldSum { field: "effort".to_string(), total: None, hours: Some(0.0), points: Some(0.0), counted: 0, missing: 0, invalid: 0 };
        for task in tasks {
            match task.effort.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
                None => sum.missing += 1,
                Some(raw) => match crate::utils::effort::parse_effort(raw).map(|e| e.kind) {
                    Ok(crate::utils::effort::EffortKind::TimeHours(h)) => {
                        crate::utils::effort::add_capped(sum.hours.get_or_insert_default(), h);
                        sum.counted += 1;
                    }
                    Ok(crate::utils::effort::EffortKind::Points(p)) => {
                        crate::utils::effort::add_capped(sum.points.get_or_insert_default(), p);
                        sum.counted += 1;
                    }
                    Err(_) => sum.invalid += 1,
                },
            }
        }
        return Ok(sum);
    }
    let name = field.strip_prefix("field:").ok_or_else(|| format!("Cannot sum '{field}': use effort or a numeric custom field (field:<name>)"))?;
    let mut sum = FieldSum { field: format!("field:{name}"), total: Some(0.0), hours: None, points: None, counted: 0, missing: 0, invalid: 0 };
    for task in tasks {
        let value = crate::utils::custom_fields::extract_value_strings(&task.custom_fields, name)
            .and_then(|values| values.into_iter().next())
            .filter(|v| !v.trim().is_empty());
        match value.map(|v| crate::utils::custom_fields::finite_number(&v)) {
            None => sum.missing += 1,
            Some(Some(n)) => {
                crate::utils::effort::add_capped(sum.total.get_or_insert_default(), n);
                sum.counted += 1;
            }
            Some(None) => sum.invalid += 1,
        }
    }
    Ok(sum)
}

impl FieldSum {
    /// One line for text output, e.g. `effort: 34h + 13pt over 12 task(s) (3 without)`.
    pub fn describe(&self) -> String {
        let number = |n: f64| {
            let scaled = n * 100.0;
            // A number too large to scale has no decimals to round.
            let rounded = if scaled.is_finite() { scaled.round() / 100.0 } else { n };
            if rounded.fract() == 0.0 { format!("{rounded:.0}") } else { format!("{rounded}") }
        };
        let total = match (self.total, self.hours, self.points) {
            (Some(total), _, _) => number(total),
            (None, Some(h), Some(p)) if p > 0.0 && h > 0.0 => {
                format!("{}h + {}pt", number(h), number(p))
            }
            (None, _, Some(p)) if p > 0.0 => format!("{}pt", number(p)),
            (None, Some(h), _) => format!("{}h", number(h)),
            _ => "0".to_string(),
        };
        let mut notes = Vec::new();
        if self.missing > 0 {
            notes.push(format!("{} without a value", self.missing));
        }
        if self.invalid > 0 {
            notes.push(format!("{} not a number", self.invalid));
        }
        let field = self.field.strip_prefix("field:").unwrap_or(&self.field);
        let notes = if notes.is_empty() { String::new() } else { format!(" ({})", notes.join(", ")) };
        format!("Sum of {field}: {total} over {} task(s){notes}", self.counted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn run_shared_matches_run_and_reuses_cached_arcs() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("TST");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(
            project_dir.join("1.yml"),
            "title: First task\nstatus: Todo\npriority: High\ntype: Bug\ntags:\n  - backend\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-02T00:00:00Z\ncomments:\n  - date: 2026-01-02T00:00:00Z\n    author: alice\n    text: Hello\n",
        )
        .unwrap();
        std::fs::write(
            project_dir.join("2.yml"),
            "title: Second task\nstatus: Done\npriority: Low\ntype: Task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-03T00:00:00Z\n",
        )
        .unwrap();

        let storage = Storage::open_read_only(dir.path());
        let config = ResolvedConfig::from_global(crate::config::types::GlobalConfig::default());
        let mut input = TaskQueryInput::default();
        input.add_search(&crate::utils::search_syntax::parse("-status:done")).unwrap();
        let query = input.resolve(&config, dir.path()).unwrap();
        let now = Timestamp::now();

        let owned = run(&storage, &query, now);
        let shared_a = run_shared(&storage, &query, now);
        let shared_b = run_shared(&storage, &query, now);

        assert_eq!(owned.len(), 1);
        assert_eq!(shared_a.len(), 1);
        assert_eq!(owned[0].0, shared_a[0].0);
        assert!(Arc::ptr_eq(&shared_a[0].1.task, &shared_b[0].1.task), "run_shared should share cached Arc<Task> across calls");

        let row_from_dto = serde_json::to_value(crate::api_types::TaskListRow::from_task(owned[0].1.clone(), false)).unwrap();
        let row_from_shared = serde_json::to_value(shared_a[0].1.clone().into_list_row(false)).unwrap();
        assert_eq!(row_from_shared, row_from_dto);

        let row_hist_dto = serde_json::to_value(crate::api_types::TaskListRow::from_task(owned[0].1.clone(), true)).unwrap();
        let row_hist_shared = serde_json::to_value(shared_a[0].1.clone().into_list_row(true)).unwrap();
        assert_eq!(row_hist_shared, row_hist_dto);
    }

    /// DEV-1573: `has:waiting` looked up every ticket's folder on disk, so a
    /// board over many repos never loaded. With the folders gone after the
    /// list was read, only a filter that needs no lookup still answers, and
    /// each ticket keeps the waiting statuses of the root it was read from.
    #[test]
    fn waiting_filter_reads_nothing_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".tasks");
        for (tasks, waiting) in [(root.clone(), "NeedsAnswer"), (dir.path().join("nested").join(".tasks"), "Blocked")] {
            let project = if waiting == "Blocked" { "TWO" } else { "ONE" };
            std::fs::create_dir_all(tasks.join(project)).unwrap();
            std::fs::write(tasks.join("config.yml"), format!("issue:\n  states: [Todo, NeedsAnswer, Blocked, Done]\n  waiting_states: [{waiting}]\n")).unwrap();
            for (number, status) in [(1, "NeedsAnswer"), (2, "Blocked"), (3, "Todo")] {
                std::fs::write(
                    tasks.join(project).join(format!("{number}.yml")),
                    format!("title: T\nstatus: {status}\npriority: Low\ntype: Task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"),
                )
                .unwrap();
            }
        }
        let storage = Storage::open_read_only(&root);
        let filter = TaskListFilter::default();
        let mut owned = crate::services::task_service::TaskService::list(&storage, &filter);
        let mut shared = crate::services::task_service::TaskService::list_shared(&storage, &filter);
        assert_eq!((owned.len(), shared.len()), (6, 6));
        dir.close().unwrap();

        apply_waiting_filter(&mut owned, true);
        apply_waiting_filter(&mut shared, true);

        let ids = |mut ids: Vec<String>| {
            ids.sort();
            ids
        };
        assert_eq!(ids(owned.into_iter().map(|(id, _)| id).collect()), ["ONE-1", "TWO-2"]);
        assert_eq!(ids(shared.into_iter().map(|(id, _)| id).collect()), ["ONE-1", "TWO-2"]);
    }
}
