//! The agent section's [`ConfigSection`] (DEV-1506): how core parses,
//! merges, validates and labels the `agent:` keys and `agents` profiles.

use std::collections::{BTreeMap, HashMap};

use indexmap::IndexMap;
use lotar_core::config::env_overrides::{EnvOverrideDefinition, def};
use lotar_core::config::fields::ConfigFieldMeta;
use lotar_core::config::resolution::LayerKeys;
use lotar_core::config::section::{ConfigSection, FileOf, SectionValue};
use lotar_core::config::unknown_keys::Shape;
use lotar_core::config::validation::errors::ValidationError;
use serde_yaml_ng::Value;

use super::types::*;
use super::{AgentGlobal, AgentProject, AgentResolved};

struct AgentSection;

/// Which keys a field's value may hold. The load already refuses an unknown
/// key in `agent.planner`, `agent.model_prices` and `agent.providers`.
fn value_shape(field: &str, is_global: bool) -> Shape {
    match field {
        "agent_instructions" => instructions_shape(),
        "agents" => Shape::named(
            Shape::of::<AgentProfileDetail>()
                .with("usage_fallback", Shape::of::<AgentUsageFallback>())
                .with("tools", Shape::of::<AgentToolsConfig>())
                .with("mcp", Shape::of::<AgentMcpConfig>())
                .with("check_sandbox", Shape::of::<AgentCheckSandbox>())
                .with("instructions", instructions_shape()),
        ),
        "agent_worktree" if is_global => Shape::of::<AgentWorktreeConfig>(),
        "agent_worktree" => Shape::of::<AgentWorktreeConfigOverride>(),
        "agent_merge" => Shape::of::<AgentMergeConfig>().with("ci", Shape::of::<AgentMergeCiConfig>()),
        "agent_memory_gate" => Shape::of::<AgentMemoryGateConfig>(),
        "agent_disk_gate" => Shape::of::<AgentDiskGateConfig>(),
        "agent_stall" => Shape::of::<AgentStallConfig>(),
        "agent_provider_gate" => Shape::of::<AgentProviderGateConfig>(),
        "agent_provider_health" => Shape::of::<AgentProviderHealthConfig>(),
        "agent_anomaly" => Shape::of::<AgentAnomalyConfig>(),
        "agent_job_limits" => Shape::of::<AgentJobLimitsConfig>(),
        "agent_job_history" => Shape::of::<AgentJobHistoryConfig>(),
        "agent_hosts" => Shape::named(Shape::of::<AgentHostConfig>()),
        _ => Shape::Any,
    }
}

/// Text, or `file: <path>` ([`AgentInstructionsConfig`]).
fn instructions_shape() -> Shape {
    Shape::Keys(&["file"], Vec::new())
}

static SECTION: AgentSection = AgentSection;

/// Register the agent section with core's config. Call it before any config
/// loads ([`crate::install_hooks`] does); later calls do nothing.
pub fn register() {
    lotar_core::config::section::register(&SECTION);
}

fn global(value: &dyn SectionValue) -> &AgentGlobal {
    value.as_any().downcast_ref().expect("core passes the section's own global value")
}

fn project(value: &dyn SectionValue) -> &AgentProject {
    value.as_any().downcast_ref().expect("core passes the section's own project value")
}

fn resolved(value: &dyn SectionValue) -> &AgentResolved {
    value.as_any().downcast_ref().expect("core passes the section's own resolved value")
}

fn resolved_mut(value: &mut dyn SectionValue) -> &mut AgentResolved {
    value.as_any_mut().downcast_mut().expect("core passes the section's own resolved value")
}

fn global_mut(value: &mut dyn SectionValue) -> &mut AgentGlobal {
    value.as_any_mut().downcast_mut().expect("core passes the section's own global value")
}

/// The fields a global layer sets the same way into a global base and a
/// resolved config: a value wins when the layer set the key or it differs
/// from the default (DEV-265), an optional one when present, maps per entry.
macro_rules! set_or_changed {
    ($target:ident <- $layer:ident, $keys:ident, $defaults:ident: $($field:ident),+) => {$(
        if $keys.has(stringify!($field)) || $layer.$field != $defaults.$field {
            $target.$field = $layer.$field;
        }
    )+};
}

macro_rules! merge_keys {
    ($target:ident <- $layer:ident, $keys:ident, $defaults:ident: $section:ident { $($key:ident),+ }) => {$(
        if $keys.has(concat!(stringify!($section), "_", stringify!($key))) || $layer.$section.$key != $defaults.$section.$key {
            $target.$section.$key = $layer.$section.$key;
        }
    )+};
}

macro_rules! merge_layer {
    ($target:ident <- $layer:ident, $keys:ident) => {
        let defaults = AgentGlobal::default();
        set_or_changed!($target <- $layer, $keys, defaults:
            agent_context_enabled, agent_context_extension, agent_stall, agent_anomaly, agent_planner, agent_job_history,
            agent_job_limits
        );
        // The queue gates merge key by key, as `config set` writes them (DEV-1578).
        merge_keys!($target <- $layer, $keys, defaults: agent_memory_gate {
            enabled, max_swap_percent, warn_min_free_percent, max_load_per_core, settle_seconds
        });
        merge_keys!($target <- $layer, $keys, defaults: agent_disk_gate { min_free_gb, idle_hours, clean_below_gb });
        merge_keys!($target <- $layer, $keys, defaults: agent_provider_gate { max_parallel_jobs, max_used_percent, reserve_window_hours });
        merge_keys!($target <- $layer, $keys, defaults: agent_provider_health { failures, window, hold });
        if $layer.agent_logs_dir.is_some() {
            $target.agent_logs_dir = $layer.agent_logs_dir;
        }
        if $layer.agent_instructions.is_some() {
            $target.agent_instructions = $layer.agent_instructions;
        }
        if $layer.agent_merge.is_some() {
            $target.agent_merge = $layer.agent_merge;
        }
        // Prices, providers and model names merge per entry.
        $target.agent_model_prices.extend($layer.agent_model_prices);
        $target.agent_providers.extend($layer.agent_providers);
        $target.agent_models.extend($layer.agent_models);
        // `agent.hosts` comes from the user's own layers; set empty, it clears them.
        if $keys.has("agent_hosts") || !$layer.agent_hosts.is_empty() {
            $target.agent_hosts = $layer.agent_hosts;
        }
        merge_worktree(&mut $target.agent_worktree, $layer.agent_worktree, $keys);
    };
}

/// `agent.worktree` merges key by key (DEV-905): a layer's section keeps
/// the lower layers' keys it doesn't set, so a home section doesn't drop a
/// repository's `build_root`.
fn merge_worktree(base: &mut AgentWorktreeConfig, layer: AgentWorktreeConfig, keys: &LayerKeys) {
    let defaults = AgentWorktreeConfig::default();
    macro_rules! take {
        ($($field:ident),+) => {$(
            if keys.has(concat!("agent_worktree_", stringify!($field))) || layer.$field != defaults.$field {
                base.$field = layer.$field;
            }
        )+};
    }
    take!(
        enabled,
        dir,
        build_root,
        branch_prefix,
        max_parallel_jobs,
        cleanup_on_done,
        cleanup_on_failure,
        cleanup_on_cancel,
        cleanup_delete_branches,
        cleanup_ignored_files,
        cleanup_paths,
        waiting_run
    );
}

fn apply_worktree_override(target: &mut AgentWorktreeConfig, layer: AgentWorktreeConfigOverride) {
    macro_rules! some {
        ($($field:ident),+) => {$(
            if let Some(value) = layer.$field {
                target.$field = value;
            }
        )+};
    }
    some!(
        enabled,
        branch_prefix,
        cleanup_on_done,
        cleanup_on_failure,
        cleanup_on_cancel,
        cleanup_delete_branches,
        cleanup_ignored_files,
        cleanup_paths,
        waiting_run
    );
    macro_rules! present {
        ($($field:ident),+) => {$(
            if layer.$field.is_some() {
                target.$field = layer.$field;
            }
        )+};
    }
    present!(dir, build_root, max_parallel_jobs);
}

/// `profiles` over the written ones by name, then resolved again.
fn add_profiles(target: &mut AgentResolved, profiles: IndexMap<String, AgentProfileConfig>) {
    for (name, profile) in profiles {
        target.agent_profiles_written.insert(name, profile.to_detail());
    }
    target.agent_profiles = resolve_agent_profiles(&target.agent_profiles_written);
}

const GLOBAL_LAYOUT: &[&str] = &[
    "agent.context_extension",
    "agent.logs_dir",
    "agent.context_enabled",
    "agent.instructions",
    "agent.worktree",
    "agent.merge",
    "agent.memory_gate",
    "agent.disk_gate",
    "agent.stall",
    "agent.provider_gate",
    "agent.provider_health",
    "agent.anomaly",
    "agent.planner",
    "agent.job_history",
    "agent.job_limits",
    "agent.model_prices",
    "agent.providers",
    "agent.models",
    "agent.hosts",
    "agents",
];

const PROJECT_LAYOUT: &[&str] = &[
    "agent.context_extension",
    "agent.logs_dir",
    "agent.context_enabled",
    "agent.instructions",
    "agent.worktree",
    "agent.merge",
    "agent.job_limits",
    "agents",
];

const ENV_OVERRIDES: &[EnvOverrideDefinition] = &[
    def("agent_context_enabled", "agent_context_enabled", &["LOTAR_AGENT_CONTEXT_ENABLED"]),
    def("agent_context_extension", "agent_context_extension", &["LOTAR_AGENT_CONTEXT_EXTENSION"]),
    def("agent_logs_dir", "agent_logs_dir", &["LOTAR_AGENT_LOGS_DIR"]),
];

impl ConfigSection for AgentSection {
    fn default_global(&self) -> Box<dyn SectionValue> {
        Box::new(AgentGlobal::default())
    }

    fn default_project(&self) -> Box<dyn SectionValue> {
        Box::new(AgentProject::default())
    }

    fn parse_global(&self, fields: Value) -> Result<Box<dyn SectionValue>, String> {
        serde_yaml_ng::from_value::<AgentGlobal>(fields).map(|value| Box::new(value) as Box<dyn SectionValue>).map_err(|err| err.to_string())
    }

    fn parse_project(&self, fields: Value) -> Result<Box<dyn SectionValue>, String> {
        serde_yaml_ng::from_value::<AgentProject>(fields).map(|value| Box::new(value) as Box<dyn SectionValue>).map_err(|err| err.to_string())
    }

    fn resolve(&self, value: &dyn SectionValue) -> Box<dyn SectionValue> {
        Box::new(AgentResolved::from_global(global(value).clone()))
    }

    fn merge_global(&self, base: &mut dyn SectionValue, layer: &dyn SectionValue, keys: &LayerKeys) {
        let base = global_mut(base);
        let layer = global(layer).clone();
        base.agents.extend(layer.agents.clone());
        merge_layer!(base <- layer, keys);
    }

    fn overlay_resolved(&self, target: &mut dyn SectionValue, layer: &dyn SectionValue, keys: &LayerKeys) {
        let target = resolved_mut(target);
        let layer = global(layer).clone();
        if !layer.agents.is_empty() {
            add_profiles(target, layer.agents.clone());
        }
        merge_layer!(target <- layer, keys);
    }

    fn apply_project(&self, target: &mut dyn SectionValue, value: &dyn SectionValue) {
        let target = resolved_mut(target);
        let layer = project(value).clone();
        if let Some(enabled) = layer.agent_context_enabled {
            target.agent_context_enabled = enabled;
        }
        if layer.agent_instructions.is_some() {
            target.agent_instructions = layer.agent_instructions;
        }
        if layer.agent_merge.is_some() {
            target.agent_merge = layer.agent_merge;
        }
        if let Some(limits) = layer.agent_job_limits {
            target.agent_job_limits = limits;
        }
        if let Some(text) = layer.agent_context_extension
            && !text.trim().is_empty()
        {
            target.agent_context_extension = text;
        }
        if let Some(text) = layer.agent_logs_dir
            && !text.trim().is_empty()
        {
            target.agent_logs_dir = Some(text);
        }
        // A project profile replaces a global one of the same name (DEV-1369).
        if let Some(profiles) = layer.agents {
            add_profiles(target, profiles);
        }
        if let Some(worktree) = layer.agent_worktree {
            apply_worktree_override(&mut target.agent_worktree, worktree);
        }
    }

    fn resolve_repo_names(&self, layer: &mut dyn SectionValue, repos: &BTreeMap<String, String>) {
        resolve_host_repos(&mut global_mut(layer).agent_hosts, repos);
    }

    fn validate_load(&self, value: &dyn SectionValue) -> Result<(), String> {
        let config = resolved(value);
        validate_agent_profile_inheritance(&config.agent_profiles_written)?;
        validate_agent_planner(&config.agent_planner)?;
        validate_agent_hosts(&config.agent_hosts, &config.agent_profiles)
    }

    fn validation_errors(&self, value: &dyn SectionValue) -> Vec<ValidationError> {
        match validate_agent_profile_inheritance(&resolved(value).agent_profiles_written) {
            Ok(()) => Vec::new(),
            Err(message) => vec![
                ValidationError::error(Some("agents".to_string()), message)
                    .with_fix("Name an existing profile in extends, break the cycle, or give the profile a runner".to_string()),
            ],
        }
    }

    fn is_agent(&self, value: &dyn SectionValue, name: &str) -> bool {
        resolved(value).agent_profiles.contains_key(name)
    }

    fn fields(&self) -> &'static [(&'static str, &'static [ConfigFieldMeta])] {
        super::fields::FIELDS
    }

    fn global_layout(&self) -> &'static [&'static str] {
        GLOBAL_LAYOUT
    }

    fn project_layout(&self) -> &'static [&'static str] {
        PROJECT_LAYOUT
    }

    fn file_fields(&self, is_global: bool) -> Vec<(&'static str, Shape)> {
        let fields = if is_global { Shape::of::<AgentGlobal>() } else { Shape::of::<AgentProject>() };
        fields.keys().iter().map(|field| (*field, value_shape(field, is_global))).collect()
    }

    fn name_maps(&self) -> &'static [&'static str] {
        &["agents", "model_prices", "agent_model_prices", "providers", "agent_providers", "models", "agent_models"]
    }

    fn keyed_fields(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("agent_worktree", "agent.worktree"),
            ("agent_memory_gate", "agent.memory_gate"),
            ("agent_disk_gate", "agent.disk_gate"),
            ("agent_provider_gate", "agent.provider_gate"),
            ("agent_provider_health", "agent.provider_health"),
        ]
    }

    fn user_only_fields(&self) -> &'static [&'static str] {
        &["agent_hosts"]
    }

    fn own_settings(&self) -> &'static [&'static str] {
        &["agent_merge"]
    }

    /// `agent.hosts` stay in the home config (DEV-901).
    fn instance_settings(&self) -> &'static [&'static str] {
        &[
            "agents",
            "agent.merge",
            "agent.worktree.max_parallel_jobs",
            "agent.provider_gate",
            "agent.provider_health",
            "agent.anomaly",
            "agent.planner",
            "agent.memory_gate",
            "agent.disk_gate",
            "agent.stall",
            "agent.job_history",
            "agent.job_limits",
        ]
    }

    fn env_overrides(&self) -> &'static [EnvOverrideDefinition] {
        ENV_OVERRIDES
    }

    fn by_name_labels(&self, value: &dyn SectionValue, project_value: Option<&dyn SectionValue>, file_of: &FileOf<'_>, labels: &mut HashMap<String, String>) {
        let config = resolved(value);
        let project_agents = project_value.map(project).and_then(|layer| layer.agents.as_ref());
        // Profiles merge by name: each is credited to the file that defines it
        // (DEV-1303); a project profile replaces a global one (DEV-1369),
        // and `--config` both.
        for name in config.agent_profiles_written.keys() {
            let file = file_of(&|layer| global(layer).agents.contains_key(name));
            let label = if file != "cli" && project_agents.is_some_and(|agents| agents.contains_key(name)) { "project" } else { file };
            labels.insert(format!("agents.{name}"), label.to_string());
        }
        // `agent_instructions_file` sets the same value under another name, so
        // the layer that holds it is credited, not the one with the key (DEV-1704).
        if config.agent_instructions.is_some() {
            let file = file_of(&|layer| global(layer).agent_instructions.is_some());
            let in_project = project_value.map(project).is_some_and(|layer| layer.agent_instructions.is_some());
            labels.insert("agent.instructions".to_string(), if file != "cli" && in_project { "project" } else { file }.to_string());
        }
        // `agent.models.<name>`: the file that defines the name, or `env
        // LOTAR_MODEL_<NAME>` when that variable overrides it (DEV-1368).
        // Global and project scope label them alike: the names are global only.
        for name in config.agent_models.keys() {
            let label = match model_env_override(name) {
                Some((var, _)) => format!("env {var}"),
                None => file_of(&|layer| global(layer).agent_models.contains_key(name)).to_string(),
            };
            labels.insert(format!("agent.models.{name}"), label);
        }
    }
}
