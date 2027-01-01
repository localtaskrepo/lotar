//! The agent config section (DEV-1506): the `agent:` keys and `agents`
//! profiles of each config layer. lotar-core keeps them as an opaque section
//! value; [`register`] tells core how to parse, merge, validate and label
//! them. Read them through [`AgentConfigExt`]: `config.agent().agent_worktree`.

mod fields;
mod section;
pub mod types;

#[cfg(test)]
mod fields_tests;
#[cfg(test)]
mod golden_tests;
#[cfg(test)]
mod instance_tests;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use indexmap::IndexMap;
use lotar_core::config::section::{value_mut, value_ref};
use lotar_core::config::types::{GlobalConfig, ProjectConfig, ResolvedConfig};
use serde::{Deserialize, Serialize};

pub use section::register;
use types::*;

/// A global layer's agent keys, under their flat config names.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentGlobal {
    #[serde(default = "default_true")]
    pub agent_context_enabled: bool,
    /// Extension for context files stored alongside tickets (e.g. ".context").
    #[serde(default = "default_agent_context_extension")]
    pub agent_context_extension: String,
    /// Optional directory for verbose agent debug logs. When set, logs are written
    /// to this directory. Supports relative (to workspace) or absolute paths.
    /// If unset, no debug logs are written.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_logs_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_instructions: Option<AgentInstructionsConfig>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub agents: IndexMap<String, AgentProfileConfig>,
    #[serde(default)]
    pub agent_worktree: AgentWorktreeConfig,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_merge: Option<AgentMergeConfig>,
    #[serde(default)]
    pub agent_memory_gate: AgentMemoryGateConfig,
    #[serde(default)]
    pub agent_disk_gate: AgentDiskGateConfig,
    #[serde(default)]
    pub agent_stall: AgentStallConfig,
    #[serde(default)]
    pub agent_provider_gate: AgentProviderGateConfig,
    #[serde(default)]
    pub agent_provider_health: AgentProviderHealthConfig,
    /// `agent.anomaly` (DEV-1478): when agent work runs away.
    #[serde(default)]
    pub agent_anomaly: AgentAnomalyConfig,
    /// `agent.planner` (DEV-1457): budget-paced starts per provider.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_planner: BTreeMap<String, AgentPlannerConfig>,
    #[serde(default)]
    pub agent_job_history: AgentJobHistoryConfig,
    /// `agent.job_limits` (DEV-2516): what an agent job may change.
    #[serde(default)]
    pub agent_job_limits: AgentJobLimitsConfig,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_model_prices: BTreeMap<String, AgentModelPrice>,
    /// `agent.providers` (DEV-1208): providers lotar recognizes besides,
    /// or instead of, its built-in ones.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_providers: BTreeMap<String, AgentProviderConfig>,
    /// `agent.models` (DEV-1368): model names a profile's `model` and its
    /// `usage_fallback` entries may use instead of a model ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_models: BTreeMap<String, AgentModelName>,
    /// `agent.hosts` (DEV-901), read from the user's own layers only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_hosts: BTreeMap<String, AgentHostConfig>,
}

impl Default for AgentGlobal {
    fn default() -> Self {
        Self {
            agent_context_enabled: true,
            agent_context_extension: default_agent_context_extension(),
            agent_logs_dir: None,
            agent_instructions: None,
            agents: IndexMap::new(),
            agent_worktree: AgentWorktreeConfig::default(),
            agent_merge: None,
            agent_memory_gate: AgentMemoryGateConfig::default(),
            agent_disk_gate: AgentDiskGateConfig::default(),
            agent_stall: AgentStallConfig::default(),
            agent_provider_gate: AgentProviderGateConfig::default(),
            agent_provider_health: AgentProviderHealthConfig::default(),
            agent_anomaly: AgentAnomalyConfig::default(),
            agent_planner: BTreeMap::new(),
            agent_job_history: AgentJobHistoryConfig::default(),
            agent_job_limits: AgentJobLimitsConfig::default(),
            agent_model_prices: BTreeMap::new(),
            agent_providers: BTreeMap::new(),
            agent_models: BTreeMap::new(),
            agent_hosts: BTreeMap::new(),
        }
    }
}

/// A project layer's agent overrides, under their flat config names.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentProject {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_context_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_context_extension: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_logs_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_instructions: Option<AgentInstructionsConfig>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agents: Option<IndexMap<String, AgentProfileConfig>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_worktree: Option<AgentWorktreeConfigOverride>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_merge: Option<AgentMergeConfig>,
    /// Replaces the global `agent.job_limits` as a whole.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_job_limits: Option<AgentJobLimitsConfig>,
}

/// The resolved agent settings, under their flat config names.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AgentResolved {
    pub agent_context_enabled: bool,
    pub agent_context_extension: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_logs_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_instructions: Option<AgentInstructionsConfig>,
    /// In config order: the web UI lists profiles as written (DEV-768).
    /// Assignable profiles, `extends` resolved, abstract ones left out (DEV-1369).
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub agent_profiles: IndexMap<String, AgentProfileDetail>,
    /// Every profile as its config file writes it, abstract ones included,
    /// also keys written at their default (DEV-1376).
    #[serde(skip_serializing_if = "IndexMap::is_empty", serialize_with = "serialize_written_profiles")]
    pub agent_profiles_written: IndexMap<String, AgentProfileDetail>,
    pub agent_worktree: AgentWorktreeConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_merge: Option<AgentMergeConfig>,
    pub agent_memory_gate: AgentMemoryGateConfig,
    pub agent_disk_gate: AgentDiskGateConfig,
    pub agent_stall: AgentStallConfig,
    pub agent_provider_gate: AgentProviderGateConfig,
    pub agent_provider_health: AgentProviderHealthConfig,
    /// `agent.anomaly` (DEV-1478): when agent work runs away.
    pub agent_anomaly: AgentAnomalyConfig,
    /// `agent.planner` (DEV-1457): budget-paced starts per provider.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_planner: BTreeMap<String, AgentPlannerConfig>,
    pub agent_job_history: AgentJobHistoryConfig,
    /// `agent.job_limits` (DEV-2516): what an agent job may change.
    pub agent_job_limits: AgentJobLimitsConfig,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_model_prices: BTreeMap<String, AgentModelPrice>,
    /// `agent.providers` (DEV-1208): providers lotar recognizes besides,
    /// or instead of, its built-in ones.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_providers: BTreeMap<String, AgentProviderConfig>,
    /// `agent.models` (DEV-1368): model names a profile's `model` and its
    /// `usage_fallback` entries may use instead of a model ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_models: BTreeMap<String, AgentModelName>,
    /// `agent.hosts` (DEV-901), read from the user's own layers only.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_hosts: BTreeMap<String, AgentHostConfig>,
}

impl AgentResolved {
    /// The resolved value of merged global layers.
    pub fn from_global(global: AgentGlobal) -> Self {
        let agent_profiles_written: IndexMap<_, _> = global.agents.iter().map(|(name, profile)| (name.clone(), profile.to_detail())).collect();
        Self {
            agent_context_enabled: global.agent_context_enabled,
            agent_context_extension: global.agent_context_extension,
            agent_logs_dir: global.agent_logs_dir,
            agent_instructions: global.agent_instructions,
            agent_profiles: resolve_agent_profiles(&agent_profiles_written),
            agent_profiles_written,
            agent_worktree: global.agent_worktree,
            agent_merge: global.agent_merge,
            agent_memory_gate: global.agent_memory_gate,
            agent_disk_gate: global.agent_disk_gate,
            agent_stall: global.agent_stall,
            agent_provider_gate: global.agent_provider_gate,
            agent_provider_health: global.agent_provider_health,
            agent_anomaly: global.agent_anomaly,
            agent_planner: global.agent_planner,
            agent_job_history: global.agent_job_history,
            agent_job_limits: global.agent_job_limits,
            agent_model_prices: global.agent_model_prices,
            agent_providers: global.agent_providers,
            agent_models: global.agent_models,
            agent_hosts: global.agent_hosts,
        }
    }

    /// `model` for a job on `runner`, through `agent.models` and the
    /// environment (DEV-1368).
    pub fn resolve_model(&self, model: &str, runner: &str) -> ResolvedModel {
        resolve_model_with(&self.agent_models, model, runner, |var| std::env::var(var).ok())
    }

    /// `agent.models` as jobs resolve it (DEV-1368): a name its
    /// `LOTAR_MODEL_<NAME>` variable overrides is that model ID, for every
    /// runner. `config show` and the config API show this.
    pub fn effective_agent_models(&self) -> BTreeMap<String, AgentModelName> {
        self.agent_models
            .iter()
            .map(|(name, model)| (name.clone(), model_env_override(name).map_or_else(|| model.clone(), |(_, id)| AgentModelName::Id(id))))
            .collect()
    }
}

impl Default for AgentResolved {
    fn default() -> Self {
        Self::from_global(AgentGlobal::default())
    }
}

static DEFAULT_GLOBAL: LazyLock<AgentGlobal> = LazyLock::new(AgentGlobal::default);
static DEFAULT_PROJECT: LazyLock<AgentProject> = LazyLock::new(AgentProject::default);
static DEFAULT_RESOLVED: LazyLock<AgentResolved> = LazyLock::new(AgentResolved::default);

/// The agent section of a config layer or of the resolved config.
pub trait AgentConfigExt {
    type Section;
    /// The section; its defaults when the config holds none (no section registered).
    fn agent(&self) -> &Self::Section;
    /// The section to change; its defaults put in first when the config holds none.
    fn agent_mut(&mut self) -> &mut Self::Section;
}

impl AgentConfigExt for GlobalConfig {
    type Section = AgentGlobal;

    fn agent(&self) -> &AgentGlobal {
        value_ref(&self.agent_section.0).unwrap_or(&DEFAULT_GLOBAL)
    }

    fn agent_mut(&mut self) -> &mut AgentGlobal {
        value_mut(&mut self.agent_section.0)
    }
}

impl AgentConfigExt for ProjectConfig {
    type Section = AgentProject;

    fn agent(&self) -> &AgentProject {
        value_ref(&self.agent_section.0).unwrap_or(&DEFAULT_PROJECT)
    }

    fn agent_mut(&mut self) -> &mut AgentProject {
        value_mut(&mut self.agent_section.0)
    }
}

impl AgentConfigExt for ResolvedConfig {
    type Section = AgentResolved;

    fn agent(&self) -> &AgentResolved {
        value_ref(&self.agent_section.0).unwrap_or(&DEFAULT_RESOLVED)
    }

    fn agent_mut(&mut self) -> &mut AgentResolved {
        value_mut(&mut self.agent_section.0)
    }
}
