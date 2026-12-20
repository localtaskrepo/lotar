//! The providers lotar knows (DEV-1208): which runner, T3 Code instance or
//! model name belongs to which provider, the login variable its usage limits
//! count by, how it reports tokens and where its usage limits are read.
//! Built in for Claude, Codex and Antigravity; `agent.providers` in a
//! folder's config changes or adds entries for that folder's jobs.

use crate::config::AgentConfigExt;
use std::collections::BTreeMap;

use crate::config::types::{AgentProfileDetail, AgentProviderConfig, AgentUsageReader, ResolvedConfig};

/// One provider, with every field set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSpec {
    pub name: String,
    pub aliases: Vec<String>,
    pub models: Vec<String>,
    pub account_env: Option<String>,
    pub t3_instance: Option<String>,
    pub split_cache_tokens: bool,
    pub claude_settings: bool,
    pub usage_groups: BTreeMap<String, Vec<String>>,
    pub usage_reader: AgentUsageReader,
}

impl ProviderSpec {
    fn named(name: &str) -> Self {
        Self {
            name: name.to_string(),
            aliases: vec![name.to_ascii_lowercase()],
            models: Vec::new(),
            account_env: None,
            t3_instance: None,
            split_cache_tokens: false,
            claude_settings: false,
            usage_groups: BTreeMap::new(),
            usage_reader: AgentUsageReader::Agent,
        }
    }

    fn apply(&mut self, config: &AgentProviderConfig) {
        if let Some(aliases) = &config.aliases {
            self.aliases.clone_from(aliases);
        }
        if let Some(models) = &config.models {
            self.models.clone_from(models);
        }
        if let Some(var) = &config.account_env {
            self.account_env = Some(var.clone()).filter(|var| !var.trim().is_empty());
        }
        if let Some(instance) = &config.t3_instance {
            self.t3_instance = Some(instance.clone()).filter(|instance| !instance.trim().is_empty());
        }
        if let Some(split) = config.split_cache_tokens {
            self.split_cache_tokens = split;
        }
        if let Some(reads) = config.claude_settings {
            self.claude_settings = reads;
        }
        if let Some(groups) = &config.usage_groups {
            self.usage_groups.clone_from(groups);
        }
        if let Some(reader) = config.usage_reader {
            self.usage_reader = reader;
        }
    }

    fn is_called(&self, name: &str) -> bool {
        let name = name.trim().to_ascii_lowercase();
        self.name.eq_ignore_ascii_case(&name)
            || self.t3_instance.as_deref().is_some_and(|instance| instance.trim().eq_ignore_ascii_case(&name))
            || self.aliases.iter().any(|alias| matches(alias, &name))
    }
}

/// The providers in the order they are matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRegistry {
    providers: Vec<ProviderSpec>,
}

impl ProviderRegistry {
    /// The built-in providers, as lotar recognized them by name before
    /// `agent.providers` existed.
    pub fn builtin() -> Self {
        let strings = |names: &[&str]| names.iter().map(|name| (*name).to_string()).collect::<Vec<_>>();
        let claude = ProviderSpec {
            aliases: strings(&["*claude*"]),
            models: strings(&["*claude*", "*opus*", "*sonnet*", "*haiku*", "*fable*"]),
            account_env: Some("CLAUDE_CONFIG_DIR".to_string()),
            t3_instance: Some("claudeAgent".to_string()),
            split_cache_tokens: true,
            claude_settings: true,
            ..ProviderSpec::named("claude")
        };
        let codex = ProviderSpec {
            aliases: strings(&["*codex*"]),
            models: strings(&["gpt*", "*codex*"]),
            account_env: Some("CODEX_HOME".to_string()),
            split_cache_tokens: true,
            usage_reader: AgentUsageReader::CodexSessions,
            ..ProviderSpec::named("codex")
        };
        let antigravity = ProviderSpec {
            aliases: strings(&["*antigravity*", "agy"]),
            split_cache_tokens: true,
            usage_groups: BTreeMap::from([("antigravity-3p".to_string(), strings(&["*claude*", "gpt*", "*-gpt*"]))]),
            usage_reader: AgentUsageReader::Agy,
            ..ProviderSpec::named("antigravity")
        };
        Self { providers: vec![claude, codex, antigravity] }
    }

    /// The built-in providers with `agent.providers` applied: a built-in
    /// name keeps the fields an entry leaves unset, a new name follows them.
    pub fn with_overrides(overrides: &BTreeMap<String, AgentProviderConfig>) -> Self {
        let mut registry = Self::builtin();
        for (name, config) in overrides {
            match registry.providers.iter_mut().find(|spec| spec.name.eq_ignore_ascii_case(name)) {
                Some(spec) => spec.apply(config),
                None => {
                    let mut spec = ProviderSpec::named(name);
                    spec.apply(config);
                    registry.providers.push(spec);
                }
            }
        }
        registry
    }

    /// The registry of a resolved config: its `agent.providers`.
    pub fn of(config: &ResolvedConfig) -> Self {
        Self::with_overrides(&config.agent().agent_providers)
    }

    /// The registry of a tasks folder (`None`: the current folder's), as its
    /// config says now; the built-in one plus the user's own layers when
    /// the config can't be read.
    pub fn for_tasks_dir(tasks_dir: Option<&std::path::Path>) -> Self {
        let config = crate::config::resolution::load_and_merge_configs(tasks_dir).unwrap_or_else(|_| crate::config::resolution::own_layers_config());
        Self::of(&config)
    }

    /// Every provider, in the order they are matched.
    pub fn providers(&self) -> &[ProviderSpec] {
        &self.providers
    }

    /// The provider of this exact name.
    pub fn get(&self, name: &str) -> Option<&ProviderSpec> {
        self.providers.iter().find(|spec| spec.name == name)
    }

    /// The provider a runner, provider or T3 Code instance name means.
    pub fn find(&self, name: &str) -> Option<&ProviderSpec> {
        self.providers.iter().find(|spec| spec.is_called(name))
    }

    /// lotar's name for a provider: a T3 Code instance id (`claudeAgent`)
    /// becomes its provider's (`claude`), another name stays.
    pub fn canonical<'a>(&'a self, provider: &'a str) -> &'a str {
        self.providers
            .iter()
            .find(|spec| spec.t3_instance.as_deref().is_some_and(|instance| instance.eq_ignore_ascii_case(provider.trim())))
            .map_or(provider, |spec| spec.name.as_str())
    }

    /// The T3 Code instance a provider name means (`claude` is
    /// `claudeAgent`, DEV-966); another name as it is.
    pub fn t3_instance(&self, provider: String) -> String {
        self.providers.iter().find(|spec| spec.name.eq_ignore_ascii_case(&provider)).and_then(|spec| spec.t3_instance.clone()).unwrap_or(provider)
    }

    /// The provider a T3 Code instance id names, else the id lowercased.
    pub fn t3_agent(&self, instance: &str) -> String {
        self.find(instance).map_or_else(|| instance.trim().to_ascii_lowercase(), |spec| spec.name.clone())
    }

    /// The provider whose usage limits `usage` names: a provider, or one of
    /// its usage groups.
    pub fn of_usage(&self, usage: &str) -> Option<&ProviderSpec> {
        self.find(usage).or_else(|| self.providers.iter().find(|spec| spec.usage_groups.keys().any(|group| group.eq_ignore_ascii_case(usage.trim()))))
    }

    /// The provider that makes a model, by its name.
    pub fn model_maker(&self, model: &str) -> Option<&str> {
        let model = model.trim().to_ascii_lowercase();
        self.providers.iter().find(|spec| spec.models.iter().any(|pattern| matches(pattern, &model))).map(|spec| spec.name.as_str())
    }

    /// The provider whose usage limits a job on `name` and `model` counts
    /// against: a usage group when the model is in one, else the provider,
    /// else `name` lowercased.
    pub fn usage_provider(&self, name: &str, model: Option<&str>) -> String {
        let Some(spec) = self.find(name) else {
            return name.trim().to_ascii_lowercase();
        };
        let model = model.map(|model| model.trim().to_ascii_lowercase()).filter(|model| !model.is_empty());
        let group = model.and_then(|model| spec.usage_groups.iter().find(|(_, patterns)| patterns.iter().any(|pattern| matches(pattern, &model))));
        group.map_or_else(|| spec.name.clone(), |(group, _)| group.clone())
    }

    /// The variable a profile sets to run `provider` (a provider or one of
    /// its usage groups) on another login.
    pub fn account_env(&self, provider: &str) -> Option<&str> {
        self.of_usage(provider).and_then(|spec| spec.account_env.as_deref())
    }

    /// Whether `agent` reports uncached input apart from cache reads and
    /// writes (DEV-1006, DEV-1465).
    pub fn splits_cache_tokens(&self, agent: &str) -> bool {
        self.get(agent).is_some_and(|spec| spec.split_cache_tokens)
    }

    /// Whether T3 Code threads of `provider` read `.claude/settings.local.json`.
    pub fn reads_claude_settings(&self, provider: &str) -> bool {
        self.find(provider).is_some_and(|spec| spec.claude_settings)
    }
}

/// A lowercase pattern where `*` stands for any text, against a lowercase name.
fn matches(pattern: &str, name: &str) -> bool {
    let pattern = pattern.trim().to_ascii_lowercase();
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let middle: Vec<&str> = parts.collect();
    let Some((last, middle)) = middle.split_last() else {
        return rest.is_empty();
    };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// Who a reading is for: the provider and its login.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UsageSource {
    /// `claude`, `codex`, or the runner's name for the others (`t3` when a
    /// T3 Code profile names no provider).
    pub provider: String,
    /// The profile's `CLAUDE_CONFIG_DIR` or `CODEX_HOME`, `None` for the
    /// default login.
    pub account: Option<String>,
}

impl UsageSource {
    /// The provider and account a job of `profile` runs on.
    pub fn of(registry: &ProviderRegistry, profile: &AgentProfileDetail) -> Self {
        let runner = profile.runner.trim().to_ascii_lowercase();
        let named = if runner == "t3" { profile.provider.as_deref().map(str::to_ascii_lowercase) } else { None };
        let provider = registry.usage_provider(named.as_deref().unwrap_or(&runner), profile.model.as_deref());
        let account_var = registry.account_env(&provider);
        let account = account_var.and_then(|var| profile.env.get(var)).map(|value| value.trim().to_string()).filter(|value| !value.is_empty());
        Self { provider, account }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_exact_prefix_suffix_and_contains() {
        assert!(matches("agy", "agy"));
        assert!(!matches("agy", "agya"));
        assert!(matches("gpt*", "gpt-5"));
        assert!(!matches("gpt*", "my-gpt"));
        assert!(matches("*-gpt*", "my-gpt-5"));
        assert!(matches("*claude*", "claude"));
        assert!(matches("*claude*", "anthropic-claude-x"));
        assert!(matches("a*b*c", "axxbyyc"));
        assert!(!matches("a*b*c", "axxbyy"));
    }

    /// The built-in providers answer as the name checks they replace did.
    #[test]
    fn builtin_matches_the_old_name_checks() {
        let registry = ProviderRegistry::builtin();
        assert_eq!(registry.canonical("claudeAgent"), "claude");
        assert_eq!(registry.canonical("codex"), "codex");
        assert_eq!(registry.t3_instance("Claude".to_string()), "claudeAgent");
        assert_eq!(registry.t3_instance("codex".to_string()), "codex");
        assert_eq!(registry.t3_agent("claudeAgent"), "claude");
        assert_eq!(registry.t3_agent("Codex"), "codex");
        assert_eq!(registry.t3_agent("OpenCode"), "opencode");
        assert_eq!(registry.model_maker("gpt-5.4"), Some("codex"));
        assert_eq!(registry.model_maker("Claude-Opus-5"), Some("claude"));
        assert_eq!(registry.model_maker("fable"), Some("claude"));
        assert_eq!(registry.model_maker("gemini-3-pro"), None);
        assert_eq!(registry.usage_provider("claudeAgent", None), "claude");
        assert_eq!(registry.usage_provider("agy", Some("gemini-3-pro")), "antigravity");
        assert_eq!(registry.usage_provider("antigravity", Some("claude-sonnet-4-6")), "antigravity-3p");
        assert_eq!(registry.usage_provider("antigravity", Some("openai-gpt-oss")), "antigravity-3p");
        assert_eq!(registry.usage_provider("Copilot", Some("gpt-5")), "copilot");
        assert_eq!(registry.account_env("claude"), Some("CLAUDE_CONFIG_DIR"));
        assert_eq!(registry.account_env("codex"), Some("CODEX_HOME"));
        assert_eq!(registry.account_env("antigravity-3p"), None);
        assert!(registry.splits_cache_tokens("antigravity"));
        assert!(!registry.splits_cache_tokens("copilot"));
        assert!(registry.reads_claude_settings("claudeAgent"));
        assert!(!registry.reads_claude_settings("codex"));
    }

    /// `agent.providers` changes a built-in provider's set fields and adds new ones.
    #[test]
    fn overrides_change_builtin_fields_and_add_providers() {
        let overrides = BTreeMap::from([
            ("claude".to_string(), AgentProviderConfig { models: Some(vec!["*mythos*".to_string()]), ..Default::default() }),
            (
                "opencode".to_string(),
                AgentProviderConfig {
                    aliases: Some(vec!["*opencode*".to_string()]),
                    models: Some(vec!["kimi*".to_string()]),
                    account_env: Some("OPENCODE_HOME".to_string()),
                    split_cache_tokens: Some(true),
                    ..Default::default()
                },
            ),
        ]);
        let registry = ProviderRegistry::with_overrides(&overrides);
        assert_eq!(registry.model_maker("mythos-1"), Some("claude"));
        assert_eq!(registry.model_maker("opus"), None, "the entry's models replace the built-in ones");
        assert_eq!(registry.account_env("claude"), Some("CLAUDE_CONFIG_DIR"), "unset fields keep the built-in value");
        assert_eq!(registry.model_maker("kimi-k3"), Some("opencode"));
        assert_eq!(registry.usage_provider("OpenCode-cli", None), "opencode");
        assert_eq!(registry.account_env("opencode"), Some("OPENCODE_HOME"));
        assert!(registry.splits_cache_tokens("opencode"));
    }

    /// Two folders served by one process each read their own `agent.providers`.
    #[test]
    fn each_folder_reads_its_own_providers() {
        let dir = tempfile::tempdir().unwrap();
        let folder = |name: &str, instance: &str| {
            let tasks_dir = dir.path().join(name).join(".tasks");
            std::fs::create_dir_all(&tasks_dir).unwrap();
            let yaml = format!("agent:\n  providers:\n    opencode:\n      t3_instance: {instance}\n      account_env: OPENCODE_HOME\n");
            std::fs::write(tasks_dir.join("config.yml"), yaml).unwrap();
            tasks_dir
        };
        let (east, west) = (folder("east", "team-east"), folder("west", "team-west"));
        let east = ProviderRegistry::for_tasks_dir(Some(&east));
        let west = ProviderRegistry::for_tasks_dir(Some(&west));
        assert_eq!(east.canonical("team-east"), "opencode");
        assert_eq!(east.canonical("team-west"), "team-west");
        assert_eq!(west.canonical("team-west"), "opencode");
        assert_eq!(west.canonical("team-east"), "team-east");
        assert_eq!(east.t3_instance("opencode".to_string()), "team-east");
        assert_eq!(west.t3_instance("opencode".to_string()), "team-west");
    }
}
