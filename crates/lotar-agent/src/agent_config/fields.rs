//! The agent section's rows of the config field catalog (DEV-1506), moved
//! out of lotar-core's: what `config set` writes, the dotted spellings,
//! and the `config inspect` labels of the `agent:` keys and `agents`.

use std::collections::BTreeMap;

use lotar_core::config::field_kinds::ValueCheck::{Parse, With};
use lotar_core::config::field_kinds::*;
use lotar_core::config::fields::{ConfigFieldMeta, field};
use lotar_core::config::types::{ConfigError, ProjectConfig};

use super::AgentConfigExt;
use super::types::{
    AgentDiskGateConfig, AgentInstructionsConfig, AgentMemoryGateConfig, AgentPlannerConfig, AgentProfileConfig, AgentProviderGateConfig,
    AgentProviderHealthConfig, AgentRunnerKind, AgentWorktreeConfigOverride, validate_agent_planner, validate_cleanup_path,
};

/// The rows, each group after the core field it follows in listings.
pub(super) const FIELDS: &[(&str, &[ConfigFieldMeta])] = &[("sync_write_reports", AGENT_FIELDS), ("remotes", PROFILE_FIELDS)];

/// A project's `agent.worktree.<key>` setter: `Some` stores the key, `None`
/// removes it, and the section once its last key goes.
macro_rules! worktree_key {
    ($field:ident) => {
        Slot::With(|config, value| set_worktree_key(config, |worktree| &mut worktree.$field, value))
    };
}

fn set_worktree_key<P>(config: &mut ProjectConfig, slot: fn(&mut AgentWorktreeConfigOverride) -> &mut Option<P>, value: Option<P>) {
    let agent = config.agent_mut();
    match value {
        Some(value) => *slot(agent.agent_worktree.get_or_insert_with(Default::default)) = Some(value),
        None => {
            if let Some(worktree) = agent.agent_worktree.as_mut() {
                *slot(worktree) = None;
                if *worktree == AgentWorktreeConfigOverride::default() {
                    agent.agent_worktree = None;
                }
            }
        }
    }
}

/// An `agent.worktree` flag.
const fn worktree_flag(global: fn(&mut lotar_core::config::types::GlobalConfig) -> &mut bool, project: Slot<bool>) -> Setter<bool, bool> {
    Setter::new(bool_flag).global(global).project(Unset::BlankOrInherit, Some, project)
}

/// A whole-number limit of a queue gate (`agent.memory_gate.<key>`, DEV-1578);
/// blank is the default.
macro_rules! limit {
    ($section:ident $path:literal: $config:ty, $key:ident) => {
        field(concat!(stringify!($section), "_", stringify!($key)))
            .global()
            .aliases(&[concat!($path, ".", stringify!($key))])
            .source(concat!($path, ".", stringify!($key)))
            .by_file()
            .set(&Setter::global_only(|field, value| whole_number(field, value, <$config>::default().$key), |g| &mut g.agent_mut().$section.$key))
            .check(Parse)
    };
}

fn whole_number<T: std::str::FromStr>(field: &str, value: &str, default: T) -> Result<T, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(default);
    }
    trimmed.parse().map_err(|_| ConfigError::ParseError(format!("{field} must be a whole number in range, got '{trimmed}'")))
}

/// `agent.memory_gate.enabled`; blank follows the system (on on macOS).
fn optional_flag(field: &str, value: &str) -> Result<Option<bool>, ConfigError> {
    if value.trim().is_empty() { Ok(None) } else { bool_flag(field, value).map(Some) }
}

/// The planner entries as a YAML/JSON mapping of provider to entry, checked
/// as at load; blank removes them all.
fn planner(_field: &str, value: &str) -> Result<BTreeMap<String, AgentPlannerConfig>, ConfigError> {
    if value.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let entries = serde_yaml_ng::from_str(value).map_err(|err| ConfigError::ParseError(format!("Invalid planner value: {err}")))?;
    validate_agent_planner(&entries).map_err(ConfigError::ParseError)?;
    Ok(entries)
}

fn inline_instructions(field: &str, value: &str) -> Result<Option<AgentInstructionsConfig>, ConfigError> {
    Ok(trimmed_optional_text(field, value)?.map(AgentInstructionsConfig::Inline))
}

fn instructions_file(field: &str, value: &str) -> Result<Option<AgentInstructionsConfig>, ConfigError> {
    Ok(trimmed_optional_text(field, value)?.map(|file| AgentInstructionsConfig::File { file }))
}

/// Agent job limit (DEV-153): a whole number; 0 pauses new jobs, empty (or
/// `inherit` in a project) means no limit of its own.
fn max_parallel_jobs(field: &str, value: &str) -> Result<Option<usize>, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inherit") || trimmed.eq_ignore_ascii_case("unlimited") {
        return Ok(None);
    }
    trimmed
        .parse::<usize>()
        .map(Some)
        .map_err(|_| ConfigError::ParseError(format!("{field} must be a whole number (0 pauses new jobs), or empty for no limit")))
}

/// `agent_worktree_cleanup_paths`: relative paths inside the worktree, as a
/// YAML list or comma-separated.
fn cleanup_paths(field: &str, value: &str) -> Result<Vec<String>, ConfigError> {
    let paths = csv_paths(field, value)?;
    for path in &paths {
        validate_cleanup_path(path).map_err(ConfigError::ParseError)?;
    }
    Ok(paths)
}

/// Agent profiles as a YAML/JSON mapping of name to profile (a runner name
/// or a detailed profile). Names must work as `@name` assignees.
fn agents(_field: &str, value: &str) -> Result<indexmap::IndexMap<String, AgentProfileConfig>, ConfigError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(indexmap::IndexMap::new());
    }
    let profiles: indexmap::IndexMap<String, AgentProfileConfig> =
        serde_yaml_ng::from_str(trimmed).map_err(|err| ConfigError::ParseError(format!("Invalid agents value: {}", err)))?;
    for (name, profile) in &profiles {
        let valid_name = !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !valid_name {
            return Err(ConfigError::ParseError(format!("Invalid agent name '{name}': use letters, digits, '-', '_' or '.'")));
        }
        let runner = profile.to_detail().runner;
        // No runner: one from extends may give it; resolved validation names
        // `agents.<name>` when none does (DEV-1369).
        if runner.is_empty() {
            continue;
        }
        if runner.parse::<AgentRunnerKind>().is_err() {
            return Err(ConfigError::ParseError(format!("Agent '{name}' has unsupported runner '{runner}'. Expected {}", AgentRunnerKind::NAMES.join(", "))));
        }
    }
    Ok(profiles)
}

const AGENT_FIELDS: &[ConfigFieldMeta] = &[
    field("agent_context_enabled")
        .both()
        .aliases(&["agent.context_enabled"])
        .source("agent.context_enabled")
        .set(&flag(|g| &mut g.agent_mut().agent_context_enabled, |p| &mut p.agent_mut().agent_context_enabled))
        .check(With(check_bool)),
    field("agent_context_extension")
        .both()
        .aliases(&["agent.context_extension"])
        .source("agent.context_extension")
        .set(&Setter::new(required_text).global(|g| &mut g.agent_mut().agent_context_extension).project(
            Unset::BlankOrInherit,
            Some,
            Slot::Top(|p| &mut p.agent_mut().agent_context_extension),
        ))
        .check(With(check_not_blank)),
    field("agent_logs_dir").both().aliases(&["agent.logs_dir"]).source("agent.logs_dir").by_file().set(
        &Setter::new(trimmed_optional_text).global(|g| &mut g.agent_mut().agent_logs_dir).project(
            Unset::BlankOrInherit,
            same,
            Slot::Top(|p| &mut p.agent_mut().agent_logs_dir),
        ),
    ),
    field("agent_instructions").both().aliases(&["agent.instructions"]).source("agent.instructions").set(
        &Setter::new(inline_instructions).global(|g| &mut g.agent_mut().agent_instructions).project(
            Unset::BlankOrInherit,
            same,
            Slot::Top(|p| &mut p.agent_mut().agent_instructions),
        ),
    ),
    field("agent_instructions_file").both().set(&Setter::new(instructions_file).global(|g| &mut g.agent_mut().agent_instructions).project(
        Unset::BlankOrInherit,
        same,
        Slot::Top(|p| &mut p.agent_mut().agent_instructions),
    )),
    field("agent_worktree_enabled")
        .both()
        .source("agent.worktree.enabled")
        .set(&worktree_flag(|g| &mut g.agent_mut().agent_worktree.enabled, worktree_key!(enabled)))
        .check(With(check_optional_bool)),
    field("agent_worktree_dir")
        .both()
        .source("agent.worktree.dir")
        .set(&Setter::new(trimmed_optional_text).global(|g| &mut g.agent_mut().agent_worktree.dir).project(Unset::BlankOrInherit, same, worktree_key!(dir))),
    field("agent_worktree_build_root").both().source("agent.worktree.build_root").set(
        &Setter::new(trimmed_optional_text).global(|g| &mut g.agent_mut().agent_worktree.build_root).project(
            Unset::BlankOrInherit,
            same,
            worktree_key!(build_root),
        ),
    ),
    field("agent_worktree_branch_prefix").both().source("agent.worktree.branch_prefix").set(
        &Setter::new(required_text).global(|g| &mut g.agent_mut().agent_worktree.branch_prefix).project(
            Unset::BlankOrInherit,
            Some,
            worktree_key!(branch_prefix),
        ),
    ),
    field("agent_worktree_max_parallel_jobs")
        .both()
        .source("agent.worktree.max_parallel_jobs")
        .set(&Setter::new(max_parallel_jobs).global(|g| &mut g.agent_mut().agent_worktree.max_parallel_jobs).project(
            Unset::Never,
            same,
            worktree_key!(max_parallel_jobs),
        ))
        .check(Parse),
    field("agent_worktree_cleanup_on_done")
        .both()
        .source("agent.worktree.cleanup_on_done")
        .set(&worktree_flag(|g| &mut g.agent_mut().agent_worktree.cleanup_on_done, worktree_key!(cleanup_on_done)))
        .check(With(check_optional_bool)),
    field("agent_worktree_cleanup_on_failure")
        .both()
        .source("agent.worktree.cleanup_on_failure")
        .set(&worktree_flag(|g| &mut g.agent_mut().agent_worktree.cleanup_on_failure, worktree_key!(cleanup_on_failure)))
        .check(With(check_optional_bool)),
    field("agent_worktree_cleanup_on_cancel")
        .both()
        .source("agent.worktree.cleanup_on_cancel")
        .set(&worktree_flag(|g| &mut g.agent_mut().agent_worktree.cleanup_on_cancel, worktree_key!(cleanup_on_cancel)))
        .check(With(check_optional_bool)),
    field("agent_worktree_cleanup_delete_branches")
        .both()
        .source("agent.worktree.cleanup_delete_branches")
        .set(&worktree_flag(|g| &mut g.agent_mut().agent_worktree.cleanup_delete_branches, worktree_key!(cleanup_delete_branches)))
        .check(With(check_optional_bool)),
    field("agent_worktree_cleanup_ignored_files")
        .both()
        .source("agent.worktree.cleanup_ignored_files")
        .set(&worktree_flag(|g| &mut g.agent_mut().agent_worktree.cleanup_ignored_files, worktree_key!(cleanup_ignored_files)))
        .check(With(check_optional_bool)),
    field("agent_worktree_cleanup_paths")
        .both()
        .source("agent.worktree.cleanup_paths")
        .set(&Setter::new(cleanup_paths).global(|g| &mut g.agent_mut().agent_worktree.cleanup_paths).project(
            Unset::Never,
            non_empty,
            worktree_key!(cleanup_paths),
        ))
        .check(Parse),
    field("agent_worktree_waiting_run")
        .both()
        .source("agent.worktree.waiting_run")
        .set(&Setter::new(csv).global(|g| &mut g.agent_mut().agent_worktree.waiting_run).project(Unset::Never, non_empty, worktree_key!(waiting_run))),
    field("agent_worktree").aliases(&["agent.worktree"]),
    field("agent_merge").aliases(&["agent.merge"]),
    field("agent_memory_gate").aliases(&["agent.memory_gate"]).source("agent.memory_gate").by_file(),
    field("agent_memory_gate_enabled")
        .global()
        .aliases(&["agent.memory_gate.enabled"])
        .source("agent.memory_gate.enabled")
        .by_file()
        .set(&Setter::global_only(optional_flag, |g| &mut g.agent_mut().agent_memory_gate.enabled))
        .check(Parse),
    limit!(agent_memory_gate "agent.memory_gate": AgentMemoryGateConfig, max_swap_percent),
    limit!(agent_memory_gate "agent.memory_gate": AgentMemoryGateConfig, warn_min_free_percent),
    limit!(agent_memory_gate "agent.memory_gate": AgentMemoryGateConfig, max_load_per_core),
    limit!(agent_memory_gate "agent.memory_gate": AgentMemoryGateConfig, settle_seconds),
    field("agent_disk_gate").aliases(&["agent.disk_gate"]).source("agent.disk_gate").by_file(),
    limit!(agent_disk_gate "agent.disk_gate": AgentDiskGateConfig, min_free_gb),
    limit!(agent_disk_gate "agent.disk_gate": AgentDiskGateConfig, idle_hours),
    limit!(agent_disk_gate "agent.disk_gate": AgentDiskGateConfig, clean_below_gb),
    field("agent_stall").aliases(&["agent.stall"]).source("agent.stall").by_file(),
    field("agent_provider_gate").aliases(&["agent.provider_gate"]).source("agent.provider_gate").by_file(),
    limit!(agent_provider_gate "agent.provider_gate": AgentProviderGateConfig, max_parallel_jobs),
    limit!(agent_provider_gate "agent.provider_gate": AgentProviderGateConfig, max_used_percent),
    limit!(agent_provider_gate "agent.provider_gate": AgentProviderGateConfig, reserve_window_hours),
    field("agent_provider_health").aliases(&["agent.provider_health"]).source("agent.provider_health").by_file(),
    limit!(agent_provider_health "agent.provider_health": AgentProviderHealthConfig, failures),
    limit!(agent_provider_health "agent.provider_health": AgentProviderHealthConfig, window),
    limit!(agent_provider_health "agent.provider_health": AgentProviderHealthConfig, hold),
    field("agent_anomaly").aliases(&["agent.anomaly"]).source("agent.anomaly").by_file(),
    field("agent_planner")
        .global()
        .aliases(&["agent.planner"])
        .source("agent.planner")
        .by_file()
        .set(&Setter::global_only(planner, |g| &mut g.agent_mut().agent_planner))
        .check(Parse),
    field("agent_job_history").aliases(&["agent.job_history"]).source("agent.job_history").by_file(),
    field("agent_job_limits").aliases(&["agent.job_limits"]).source("agent.job_limits").by_file(),
    field("agent_model_prices").aliases(&["agent.model_prices"]),
    field("agent_providers").aliases(&["agent.providers"]),
    field("agent_models").aliases(&["agent.models"]),
    field("agent_hosts").aliases(&["agent.hosts"]),
];

const PROFILE_FIELDS: &[ConfigFieldMeta] = &[
    // A project profile may extend a global one (DEV-1369).
    field("agents")
        .both()
        .resolved()
        .set(
            &Setter::new(agents)
                .global(|g| &mut g.agent_mut().agents)
                .project(Unset::Never, non_empty, Slot::Top(|p| &mut p.agent_mut().agents))
                .not_clearable(),
        )
        .check(Parse),
];
