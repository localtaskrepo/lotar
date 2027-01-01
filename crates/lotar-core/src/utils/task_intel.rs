use crate::config::types::ResolvedConfig;
use crate::types::{Priority, TaskStatus, TaskType};
use crate::utils::job_identity::guards_field;

struct BranchContext {
    branch_lower: String,
    first_segment: String,
    primary_token: String,
}

static WORKSPACE_ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

thread_local! {
    static INFERENCE_PAUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The tasks directory this process works on. Branch inference reads the
/// branch of that repository, not of whatever directory the process was
/// started in (DEV-287: `--tasks-dir` and `lotar serve` used the cwd).
pub fn set_workspace_root(tasks_dir: &std::path::Path) {
    let _ = WORKSPACE_ROOT.set(tasks_dir.to_path_buf());
}

/// While alive, branch and path inference is off on this thread. Sync
/// pulls and scans hold one: remote issues and source comments carry their
/// own data, not the developer's current branch or folder (DEV-287).
pub struct InferencePaused {
    previous: bool,
}

impl InferencePaused {
    pub fn new() -> Self {
        Self { previous: INFERENCE_PAUSED.with(|paused| paused.replace(true)) }
    }
}

impl Default for InferencePaused {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for InferencePaused {
    fn drop(&mut self) {
        INFERENCE_PAUSED.with(|paused| paused.set(self.previous));
    }
}

fn inference_paused() -> bool {
    INFERENCE_PAUSED.with(|paused| paused.get())
}

impl BranchContext {
    fn detect() -> Option<Self> {
        if inference_paused() {
            return None;
        }
        let repo_root = match WORKSPACE_ROOT.get() {
            Some(tasks_dir) => crate::workspace::code_repo_root(tasks_dir)?,
            None => crate::utils::git::find_repo_root(&std::env::current_dir().ok()?)?,
        };
        let branch = crate::utils::git::read_current_branch(&repo_root)?;
        let branch_lower = branch.to_lowercase();
        let first_segment = branch_lower.split('/').next().unwrap_or(&branch_lower).to_string();
        let primary_token = first_segment.split(['-', '_']).next().unwrap_or(&first_segment).to_string();
        Some(Self { branch_lower, first_segment, primary_token })
    }
}

fn alias_lookup<T: Clone>(map: &std::collections::BTreeMap<String, T>, candidate: &str) -> Option<T> {
    if map.is_empty() {
        return None;
    }
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(v) = map.get(trimmed) {
        return Some(v.clone());
    }
    let needle = trimmed.to_ascii_lowercase();
    map.iter()
        .find(|(key, _)| key.trim().eq_ignore_ascii_case(trimmed))
        .map(|(_, value)| value.clone())
        .or_else(|| map.iter().find(|(key, _)| key.trim().to_ascii_lowercase() == needle).map(|(_, value)| value.clone()))
}

fn alias_prefix_match<T: Clone>(map: &std::collections::BTreeMap<String, T>, branch_lower: &str) -> Option<T> {
    if map.is_empty() {
        return None;
    }
    for (key, value) in map.iter() {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        for sep in ['-', '_', '/'] {
            let mut pattern = lower.clone();
            pattern.push(sep);
            if branch_lower.starts_with(&pattern) {
                return Some(value.clone());
            }
        }
        if branch_lower == lower {
            return Some(value.clone());
        }
    }
    None
}

/// The configured alias the branch matches: by its first segment, that
/// segment's first word, or as a prefix.
fn branch_alias<T: Clone>(map: &std::collections::BTreeMap<String, T>, ctx: &BranchContext) -> Option<T> {
    alias_lookup(map, &ctx.first_segment).or_else(|| alias_lookup(map, &ctx.primary_token)).or_else(|| alias_prefix_match(map, &ctx.branch_lower))
}

/// The type of a ticket created without one, for the CLI, REST and MCP alike:
/// the branch's, else the project's default (DEV-1715).
pub fn default_task_type_for_new(config: &ResolvedConfig) -> TaskType {
    infer_task_type_from_branch(config).or_else(|| config.effective_default_task_type()).unwrap_or_else(|| TaskType::from("Feature"))
}

pub fn infer_task_type_from_branch(config: &ResolvedConfig) -> Option<TaskType> {
    if !config.auto_branch_infer_type || guards_field("type") {
        return None;
    }
    let ctx = BranchContext::detect()?;

    if let Some(alias) = branch_alias(&config.branch_type_aliases, &ctx) {
        // A global alias may name a type this project doesn't have.
        return TaskType::parse_with_config(alias.as_str(), config).ok();
    }

    for tt in &config.issue_types.values {
        let name_lower = tt.as_str().to_ascii_lowercase();
        if name_lower == ctx.first_segment
            || name_lower == ctx.primary_token
            || ctx.branch_lower.starts_with(&(name_lower.clone() + "-"))
            || ctx.branch_lower.starts_with(&(name_lower.clone() + "_"))
            || ctx.branch_lower.starts_with(&(name_lower + "/"))
        {
            return Some(tt.clone());
        }
    }

    match ctx.primary_token.as_str() {
        "feat" | "feature" => TaskType::parse_with_config("Feature", config).ok(),
        "fix" | "bugfix" | "hotfix" => TaskType::parse_with_config("Bug", config).ok(),
        "chore" | "docs" | "refactor" | "test" | "perf" => TaskType::parse_with_config("Chore", config).ok(),
        _ => None,
    }
}

/// The priority the branch's alias names, in the project's spelling. A global
/// alias may name one this project doesn't have: it is ignored (DEV-2195).
pub fn infer_priority_from_branch(config: &ResolvedConfig) -> Option<Priority> {
    if !config.auto_branch_infer_priority || guards_field("priority") {
        return None;
    }
    let alias = branch_alias(&config.branch_priority_aliases, &BranchContext::detect()?)?;
    Priority::parse_with_config(alias.as_str(), config).ok()
}

/// As [`infer_priority_from_branch`], for the status.
pub fn infer_status_from_branch(config: &ResolvedConfig) -> Option<TaskStatus> {
    if !config.auto_branch_infer_status || guards_field("status") {
        return None;
    }
    let alias = branch_alias(&config.branch_status_aliases, &BranchContext::detect()?)?;
    TaskStatus::parse_with_config(alias.as_str(), config).ok()
}

/// The tag the current folder suggests, when the project allows it: nobody
/// typed it, so one that isn't allowed is left out (DEV-1679).
pub fn auto_tag_from_path(config: &ResolvedConfig) -> Option<String> {
    if !config.auto_tags_from_path || inference_paused() || guards_field("tags") {
        return None;
    }
    let label = crate::utils::workspace_labels::derive_path_label_from(&cwd_below_code_root()?)?;
    (config.tags.has_wildcard() || config.tags.values.contains(&label)).then_some(label)
}

/// The current folder's path below the workspace's repository, or without one
/// below the folder that holds the tasks. `None` when it lies elsewhere. The
/// folders above say nothing about the ticket (DEV-2423).
fn cwd_below_code_root() -> Option<std::path::PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let root = match WORKSPACE_ROOT.get() {
        Some(tasks_dir) => crate::workspace::code_repo_root(tasks_dir).or_else(|| crate::workspace::code_dir(tasks_dir))?,
        None => crate::utils::git::find_repo_root(&cwd)?,
    };
    let root = root.canonicalize().unwrap_or(root);
    cwd.canonicalize().unwrap_or(cwd).strip_prefix(root).ok().map(std::path::Path::to_path_buf)
}
