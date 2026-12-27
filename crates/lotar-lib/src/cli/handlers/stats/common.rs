//! Helpers shared by the `lotar stats` subcommands: project scoping, task
//! loading, the git window for history-based stats, and list output.

use crate::errors::LoTaRResult;
use crate::utils::time::Rfc3339;
use jiff::Timestamp;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::api_types::TaskDTO;
use crate::config::resolution::config_for_project;
use crate::config::types::ResolvedConfig;
use crate::output::{OutputFormat, OutputRenderer};
use crate::services::spellings::Spellings;
use crate::storage::locator::StorageLocator;
use crate::storage::manager::Storage;
use crate::utils::custom_fields::version_field_name;
use crate::utils::filesystem::list_visible_subdirs;
use crate::utils::project::existing_project;
use crate::workspace::TasksDirectoryResolver;

/// Project a stats query covers: `None` (every project) with `--global`,
/// otherwise the explicit project, which must exist, or the workspace's default scope.
pub(crate) fn scope_project(global: bool, project: Option<&str>, resolver: &TasksDirectoryResolver) -> LoTaRResult<Option<String>> {
    if global {
        return Ok(None);
    }
    match project {
        Some(name) => Ok(Some(existing_project(name, &resolver.path)?)),
        None => Ok(crate::project::default_project_scope(resolver)),
    }
}

/// The configurations of the projects a stats query covers. With `--global`
/// the workspace's own comes first, then each project's, by name.
pub(crate) fn scope_configs(scope_project: Option<&str>, resolver: &TasksDirectoryResolver) -> LoTaRResult<Vec<ResolvedConfig>> {
    let mut configs = vec![config_for_project(&resolver.path, scope_project).map_err(|e| format!("Failed to load config: {e}"))?];
    // The counted tickets also come from the workspaces nested next to this one.
    for root in StorageLocator::candidate_task_roots(&resolver.path) {
        let mut projects: Vec<String> = list_visible_subdirs(&root).into_iter().map(|(name, _)| name).collect();
        projects.sort();
        configs.extend(
            projects.into_iter().filter(|name| scope_project.is_none_or(|scope| scope == name)).filter_map(|name| config_for_project(&root, Some(&name)).ok()),
        );
    }
    Ok(configs)
}

/// The configurations out of [`scope_configs`] whose lists apply to the
/// counted tickets: the workspace's own only when it has no project.
pub(crate) fn covered_configs(configs: &[ResolvedConfig]) -> &[ResolvedConfig] {
    if configs.len() > 1 { &configs[1..] } else { configs }
}

impl Spellings {
    /// The spellings of the covered projects' lists for `field` (`members` for
    /// the people fields), the first project's where they differ. A custom
    /// field (`field:<name>`) has no list. Projects and versions stay as written.
    pub(crate) fn configured(field: &str, scope_project: Option<&str>, resolver: &TasksDirectoryResolver) -> LoTaRResult<Self> {
        let configs = scope_configs(scope_project, resolver)?;
        let covered = covered_configs(&configs);
        let values: fn(&ResolvedConfig) -> Vec<&str> = match field {
            "status" => |config| config.issue_states.values.iter().map(|value| value.as_str()).collect(),
            "priority" => |config| config.issue_priorities.values.iter().map(|value| value.as_str()).collect(),
            "type" => |config| config.issue_types.values.iter().map(|value| value.as_str()).collect(),
            "assignee" | "reporter" => |config| config.members.iter().map(String::as_str).collect(),
            "tag" | "tags" => |config| config.tags.values.iter().map(String::as_str).collect(),
            "project" => return Ok(Self::exact()),
            _ if covered.iter().any(|config| version_field_name(field, config).is_some()) => return Ok(Self::exact()),
            _ => return Ok(Self::default()),
        };
        let mut spellings = Self::default();
        for value in covered.iter().flat_map(values) {
            spellings.of(value.to_string());
        }
        Ok(spellings)
    }
}

/// Current task snapshot for the scope (all projects when `None`).
/// Tasks in scope that match `filter`, a query in the web search syntax,
/// run as the shared task query (DEV-238). An empty filter keeps every task.
pub(crate) fn list_tasks(scope_project: Option<&str>, resolver: &TasksDirectoryResolver, filter: &str) -> LoTaRResult<Vec<(String, TaskDTO)>> {
    let base = crate::config::resolution::load_and_merge_configs(Some(resolver.path.as_path())).map_err(|e| format!("Failed to load config: {e}"))?;
    let mut input = crate::services::task_list::TaskQueryInput { project: scope_project.map(str::to_string), ..Default::default() };
    input.add_search(&crate::utils::search_syntax::parse(filter)).map_err(|e| e.cli_message())?;
    // `project:` in the filter; the scope may be a default project that doesn't exist yet.
    if input.project.as_deref() != scope_project {
        input.require_project(&resolver.path)?;
    }
    let query = input.resolve(&base, resolver.path.as_path()).map_err(|e| e.cli_message())?;
    let storage = Storage::open_read_only(&resolver.path);
    Ok(crate::services::task_list::run(&storage, &query, Timestamp::now()))
}

/// The IDs `filter` keeps, for stats that list tickets from git; `None`
/// when there is no filter.
pub(crate) fn filter_ids(
    scope_project: Option<&str>,
    resolver: &TasksDirectoryResolver,
    filter: &str,
) -> LoTaRResult<Option<std::collections::HashSet<String>>> {
    if filter.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(list_tasks(scope_project, resolver, filter)?.into_iter().map(|(id, _)| id).collect()))
}

/// Common JSON envelope fields for a stats result.
pub(crate) fn header(action: &str, global: bool, scope_project: Option<&str>) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("status".into(), json!("ok"));
    map.insert("action".into(), json!(action));
    map.insert("global".into(), json!(global));
    map.insert("project".into(), json!(scope_project));
    map
}

/// [`header`] plus the `since`/`until` window of history-based stats.
pub(crate) fn window_header(action: &str, since: Timestamp, until: Timestamp, global: bool, scope_project: Option<&str>) -> Map<String, Value> {
    let mut map = header(action, global, scope_project);
    map.insert("since".into(), json!(since.to_rfc3339()));
    map.insert("until".into(), json!(until.to_rfc3339()));
    map
}

/// The repository that holds the tasks directory, for stats computed from
/// commit history.
pub(crate) struct GitWindow {
    pub(crate) repo_root: PathBuf,
    /// The tasks directory relative to `repo_root`.
    pub(crate) tasks_rel: PathBuf,
}

/// Locate the git repository for history-based stats. For tasks outside a
/// repository this emits an empty result (`header` plus a note) and returns `None`.
pub(crate) fn git_window(resolver: &TasksDirectoryResolver, renderer: &OutputRenderer, header: Map<String, Value>) -> LoTaRResult<Option<GitWindow>> {
    const NOTE: &str = "Not in a git repository; returning empty set";
    let Some((repo_root, tasks_rel)) = crate::utils::git::tasks_repository(&resolver.path) else {
        match renderer.format {
            OutputFormat::Json => {
                let mut obj = header;
                obj.insert("items".into(), json!([]));
                obj.insert("note".into(), json!(NOTE));
                renderer.emit_json(&Value::Object(obj));
            }
            _ => renderer.emit_warning(NOTE),
        }
        return Ok(None);
    };
    Ok(Some(GitWindow { repo_root, tasks_rel }))
}

/// Counts sorted by frequency (descending), then key, limited to `limit`.
pub(crate) fn ranked_counts<N: Ord + Copy>(counts: impl IntoIterator<Item = (String, N)>, limit: usize) -> Vec<(String, N)> {
    let mut items: Vec<(String, N)> = counts.into_iter().collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    items.truncate(limit);
    items
}

/// Tally occurrences of each non-blank key.
pub(crate) fn tally<I: IntoIterator<Item = String>>(keys: I) -> HashMap<String, u64> {
    let mut counts = HashMap::new();
    for key in keys {
        if !key.trim().is_empty() {
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    counts
}

/// Emit a list result: JSON gets `header` plus `count` and `items`; text gets
/// one line per row, or `empty_message` when there are none.
pub(crate) fn emit_items<T>(
    renderer: &OutputRenderer,
    header: Map<String, Value>,
    rows: &[T],
    to_json: impl Fn(&T) -> Value,
    to_line: impl Fn(&T) -> String,
    empty_message: &str,
) {
    match renderer.format {
        OutputFormat::Json => {
            let mut obj = header;
            obj.insert("count".into(), json!(rows.len()));
            obj.insert("items".into(), Value::Array(rows.iter().map(to_json).collect()));
            renderer.emit_json(&Value::Object(obj));
        }
        _ if rows.is_empty() => renderer.emit_success(empty_message),
        _ => {
            for row in rows {
                renderer.emit_raw_stdout(format_args!("{}", to_line(row)));
            }
        }
    }
}
