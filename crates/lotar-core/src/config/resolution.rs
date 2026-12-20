use crate::config::operations::{apply_field_to_global_config, canonicalize_field_name, validate_field_value};
use crate::config::types::*;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

// Simple in-process cache for resolved configuration keyed by tasks root path.
// Entries are validated against config contents so external edits (including
// preserved timestamps) invalidate them on the next lookup without reparsing
// unchanged YAML. Writes through this process also invalidate eagerly.
static CONFIG_CACHE: OnceLock<RwLock<HashMap<String, CachedConfig>>> = OnceLock::new();
static CLI_OVERRIDE_LAYER: OnceLock<RwLock<Option<CliOverrideLayer>>> = OnceLock::new();

#[derive(Clone)]
struct CachedConfig {
    resolved: ResolvedConfig,
    fingerprint: String,
}

fn file_fingerprint(path: &Path) -> String {
    match std::fs::read(path) {
        Ok(contents) => blake3::hash(&contents).to_hex().to_string(),
        Err(error) => format!("unreadable:{:?}", error.kind()),
    }
}

/// Fingerprint of every file the resolution chain reads.
fn config_fingerprint(tasks_dir: Option<&Path>, project: Option<&str>) -> String {
    let root: PathBuf = match tasks_dir {
        Some(p) => p.to_path_buf(),
        None => crate::utils::paths::tasks_root_from(Path::new(".")),
    };
    let mut parts = vec![file_fingerprint(&crate::utils::paths::global_config_path(&root))];
    if let Some(instance) = crate::config::instance::layer_root(&root) {
        parts.push(file_fingerprint(&crate::utils::paths::global_config_path(&instance)));
    }
    if crate::config::persistence::home_config_honored()
        && let Some(path) = crate::utils::paths::home_config_path()
    {
        parts.push(file_fingerprint(&path));
    } else {
        parts.push("home:ignored".to_string());
    }
    if let Some(prefix) = project
        && !prefix.trim().is_empty()
    {
        parts.push(file_fingerprint(&crate::utils::paths::project_config_path(&root, prefix)));
    }
    parts.join("|")
}

#[derive(Clone)]
struct CliOverrideLayer {
    config: GlobalConfig,
    /// Canonical fields named by `--config` (DEV-265 presence).
    keys: LayerKeys,
    signature: String,
    /// Explicitly requested server port from the normalized `--config`
    /// pairs, independent of value: a request for the built-in default
    /// (8080) is still an explicit request and must outrank lower layers.
    port_override: Option<u16>,
}

fn config_cache() -> &'static RwLock<HashMap<String, CachedConfig>> {
    CONFIG_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn cli_override_state() -> &'static RwLock<Option<CliOverrideLayer>> {
    CLI_OVERRIDE_LAYER.get_or_init(|| RwLock::new(None))
}

fn cache_key_for(tasks_dir: Option<&Path>) -> String {
    // Normalize to an absolute tasks-root path string for cache key
    let root: PathBuf = match tasks_dir {
        Some(p) => p.to_path_buf(),
        None => crate::utils::paths::tasks_root_from(Path::new(".")),
    };
    let instance = crate::config::instance::serving(&root).map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
    let root_str = root.canonicalize().unwrap_or(root).to_string_lossy().to_string();
    // Include relevant env overrides in the cache key so runtime env changes create a new entry
    let env_signature = crate::config::env_overrides::env_signature();
    let cli_signature = cli_override_signature();
    format!("{}|ENV={}|CLI={}|INSTANCE={}", root_str, env_signature, cli_signature, instance)
}

/// Share configuration freshness with consumers that cache derived values.
pub(crate) fn config_cache_signature(tasks_dir: Option<&Path>, project: Option<&str>) -> String {
    format!("{}|FILES={}", cache_key_for(tasks_dir), config_fingerprint(tasks_dir, project))
}

/// Root portion of a cache key, shared by base and per-project entries.
fn cache_root_for(tasks_dir: Option<&Path>) -> String {
    let root: PathBuf = match tasks_dir {
        Some(p) => p.to_path_buf(),
        None => crate::utils::paths::tasks_root_from(Path::new(".")),
    };
    root.canonicalize().unwrap_or(root).to_string_lossy().to_string()
}

fn cli_override_signature() -> String {
    cli_override_state().read().ok().and_then(|guard| guard.as_ref().map(|layer| layer.signature.clone())).unwrap_or_else(|| "NONE".to_string())
}

fn active_cli_override_layer() -> Option<CliOverrideLayer> {
    cli_override_state().read().ok().and_then(|guard| guard.as_ref().cloned())
}

fn clear_all_cached_configs() {
    if let Ok(mut guard) = config_cache().write() {
        guard.clear();
    }
}

fn set_cli_override_layer(layer: Option<CliOverrideLayer>) {
    if let Ok(mut guard) = cli_override_state().write() {
        *guard = layer;
    }
    clear_all_cached_configs();
}

pub fn clear_cli_overrides() {
    set_cli_override_layer(None);
}

pub fn configure_cli_overrides(pairs: &[(String, String)]) -> Result<(), ConfigError> {
    if pairs.is_empty() {
        clear_cli_overrides();
        return Ok(());
    }

    let mut normalized = BTreeMap::new();
    for (raw_key, raw_value) in pairs {
        let key = raw_key.trim();
        if key.is_empty() {
            return Err(ConfigError::ParseError("CLI config override keys cannot be empty".to_string()));
        }
        // Shared DEV-71 canonicalization: the long-only `--config` flag
        // accepts the same flat and dotted field names as `config set`
        // (including exceptions such as `default.strict_members` and
        // `issue.tags`).
        let canonical = canonicalize_field_name(key, true)?;
        if let Some(existing) = normalized.get(&canonical)
            && existing != raw_value.trim()
        {
            return Err(ConfigError::ParseError(format!("Conflicting values for config override '{}': '{}' vs '{}'", canonical, existing, raw_value.trim())));
        }
        normalized.insert(canonical, raw_value.trim().to_string());
    }

    let mut overlay = GlobalConfig::default();
    for (key, value) in &normalized {
        validate_field_value(key, value)?;
        apply_field_to_global_config(&mut overlay, key, value)?;
    }

    let signature = normalized.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("|");

    // Presence-aware port provenance: the normalized map key is the
    // authority (already validated by validate_field_value above), so a
    // `--config server.port=8080` equal to the built-in default stays
    // distinguishable from "not requested".
    let port_override = normalized.get("server_port").and_then(|value| value.parse::<u16>().ok());

    set_cli_override_layer(Some(CliOverrideLayer { config: overlay, keys: LayerKeys::from_fields(normalized.keys().cloned()), signature, port_override }));

    Ok(())
}

pub fn apply_cli_overrides(resolved: &mut ResolvedConfig) {
    if let Some(layer) = active_cli_override_layer() {
        overlay_global_into_resolved_with(resolved, layer.config, &layer.keys);
        // server_port is applied by presence, not by differs-from-default:
        // the merge-by-value overlay would silently drop an explicit
        // `--config server.port=8080` over a lower layer's 9999.
        if let Some(port) = layer.port_override {
            resolved.server_port = port;
        }
    }
}

/// The explicitly requested serve port from the active `--config` override
/// layer, if any. Presence comes from the validated normalized pairs, so it
/// is reported even when the value equals the built-in default.
pub fn active_cli_port_override() -> Option<u16> {
    active_cli_override_layer().and_then(|layer| layer.port_override)
}

pub(crate) fn active_cli_reporter_override() -> Option<String> {
    active_cli_override_layer().and_then(|layer| layer.config.default_reporter)
}

/// Presence-aware server-port layers for the documented chain (server_port
/// only; every other field keeps its existing merge semantics).
///
/// The generic merge layers apply values only when they differ from the
/// built-in default, which silently drops an explicit request for `8080`
/// from a higher layer. Consumers that must honor the documented precedence
/// for the port — generic resolution, previews, source labels, serve — use
/// this presence metadata instead of value comparisons.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ServerPortLayers {
    pub cli_override: Option<u16>,
    pub env: Option<u16>,
    pub home: Option<u16>,
    pub global: Option<u16>,
}

impl ServerPortLayers {
    /// The winning `(port, label)` by documented precedence:
    /// `--config` > env > home config > global config. `None` when no layer
    /// configured a port (built-in default territory).
    pub(crate) fn winner(&self) -> Option<(u16, &'static str)> {
        if let Some(port) = self.cli_override {
            return Some((port, "cli"));
        }
        if let Some(port) = self.env {
            return Some((port, "env"));
        }
        if let Some(port) = self.home {
            return Some((port, "home"));
        }
        if let Some(port) = self.global {
            return Some((port, "global"));
        }
        None
    }
}

/// Collect the presence-aware server-port layers. Tolerant of layer errors
/// (matching the generic chain's skip-on-error policy); `global_file` is
/// `None` for previews, whose global tier is the caller-provided candidate
/// (value overlay) rather than the on-disk file.
pub(crate) fn server_port_layers(global_file: Option<&Path>) -> ServerPortLayers {
    let snapshot = crate::config::env_overrides::capture_env_override_snapshot();
    let env = snapshot.report.applied_keys.contains("server_port").then_some(snapshot.resolved.server_port);
    let home = crate::config::persistence::home_config_server_port().ok().flatten();
    let global = global_file.and_then(|path| crate::config::persistence::config_file_server_port(path, "global config").ok().flatten());
    ServerPortLayers { cli_override: active_cli_port_override(), env, home, global }
}

/// Presence-aware server-port correction for a resolved config (server_port
/// only). Runs after the value-based merges and the CLI presence apply, and
/// never overrides an active `--config` port request.
fn apply_server_port_presence(resolved: &mut ResolvedConfig, global_file: Option<&Path>) {
    if active_cli_port_override().is_some() {
        return;
    }
    if let Some((port, _label)) = server_port_layers(global_file).winner() {
        resolved.server_port = port;
    }
}

/// Resolution preview for config-set candidate validation (DEV-71).
///
/// Computes the effective configuration exactly like the cached paths, but
/// from a caller-provided global layer (the candidate instead of the on-disk
/// file), with the real home and environment snapshots and the active CLI
/// override layer applied on top. It neither reads nor mutates the config
/// cache and never touches disk, so dry runs and rejected candidates cannot
/// poison or bootstrap anything.
pub fn preview_base_resolved(global_layer: &GlobalConfig) -> ResolvedConfig {
    let mut config = GlobalConfig::default();
    merge_global_config(&mut config, global_layer.clone());
    if let Ok(home_config) = crate::config::persistence::load_home_config() {
        merge_global_config_with(&mut config, home_config, &home_layer_keys());
    }
    let env_snapshot = crate::config::env_overrides::capture_env_override_snapshot();
    let env_keys = env_layer_keys(&env_snapshot);
    merge_global_config_with(&mut config, env_snapshot.global, &env_keys);
    let mut resolved = ResolvedConfig::from_global(config);
    apply_cli_overrides(&mut resolved);
    // Presence-aware port precedence (env > home) without re-reading the
    // candidate: the global tier here is the passed candidate layer, so a
    // default-equal candidate port keeps the value-overlay semantics.
    apply_server_port_presence(&mut resolved, None);
    resolved
}

/// Project-resolution preview for config-set candidate validation (DEV-71):
/// defaults -> candidate global layer -> home -> candidate project config ->
/// env -> CLI overrides. Same precedence as [`get_project_config`], pure
/// with respect to the cache and the filesystem.
pub fn preview_project_resolved(global_layer: &GlobalConfig, project_config: &ProjectConfig) -> ResolvedConfig {
    let mut base_global = GlobalConfig::default();
    merge_global_config(&mut base_global, global_layer.clone());
    let mut resolved = ResolvedConfig::from_global(base_global);
    if let Ok(home_config) = crate::config::persistence::load_home_config() {
        overlay_global_into_resolved_with(&mut resolved, home_config, &home_layer_keys());
    }
    apply_project_config_overrides(&mut resolved, project_config.clone());
    let env_snapshot = crate::config::env_overrides::capture_env_override_snapshot();
    let env_keys = env_layer_keys(&env_snapshot);
    overlay_global_into_resolved_with(&mut resolved, env_snapshot.global, &env_keys);
    apply_cli_overrides(&mut resolved);
    apply_server_port_presence(&mut resolved, None);
    resolved
}

/// Load and merge all configurations with proper priority order
/// Fail-closed validation of an effective explicit completion policy
/// (DEV-21). An explicit `issue.done_states` that is empty or references
/// statuses outside the effective `issue_states` is invalid on READ, not
/// only on mutation: runtime classification must never silently fall back
/// to the inferred policy (which would mark nothing terminal) or to a
/// global policy. Returns Ok for the inferred mode (`None`).
pub fn validate_effective_done_policy(config: &ResolvedConfig) -> Result<(), ConfigError> {
    use crate::config::types::ConfigError;
    let Some(done) = &config.issue_done_states else {
        return Ok(());
    };
    if done.values.is_empty() {
        return Err(ConfigError::PolicyError(
            "issue.done_states cannot be empty; remove the issue.done_states key to use the inferred completion policy, or list at least one terminal status"
                .to_string(),
        ));
    }
    let invalid: Vec<String> = done
        .values
        .iter()
        .filter(|value| !config.issue_states.values.iter().any(|state| state.eq_ignore_case(value.as_str())))
        .map(|value| value.as_str().to_string())
        .collect();
    if !invalid.is_empty() {
        return Err(ConfigError::PolicyError(format!(
            "issue.done_states contains values not present in issue_states: {}; add them to issue.states or remove them from issue.done_states",
            invalid.join(", ")
        )));
    }
    Ok(())
}

/// `agent.hosts` and the profiles' `host` (DEV-901), and a profile's
/// `extends` that doesn't resolve (DEV-1369), fail the config load.
pub fn validate_resolved_agent_hosts(config: &ResolvedConfig) -> Result<(), ConfigError> {
    crate::config::types::validate_agent_profile_inheritance(&config.agent_profiles_written).map_err(ConfigError::PolicyError)?;
    crate::config::types::validate_agent_planner(&config.agent_planner).map_err(ConfigError::PolicyError)?;
    crate::config::types::validate_agent_hosts(&config.agent_hosts, &config.agent_profiles).map_err(ConfigError::PolicyError)
}

pub fn load_and_merge_configs(tasks_dir: Option<&Path>) -> Result<ResolvedConfig, ConfigError> {
    // Fast path: return from cache if the config files are unchanged
    let key = cache_key_for(tasks_dir);
    let fingerprint = config_fingerprint(tasks_dir, None);
    if let Ok(guard) = config_cache().read()
        && let Some(cached) = guard.get(&key)
        && cached.fingerprint == fingerprint
    {
        // Cached entries were validated when inserted; re-validate anyway
        // because the environment layer is not part of the file fingerprint.
        validate_effective_done_policy(&cached.resolved)?;
        validate_resolved_agent_hosts(&cached.resolved)?;
        return Ok(cached.resolved.clone());
    }

    let resolved = load_merged_global_chain(tasks_dir);

    // DEV-21 read-time enforcement: a hand-edited explicit done policy that
    // is empty or references unknown statuses fails closed here (show,
    // inspect, and every runtime classification) instead of silently
    // classifying nothing as terminal. Repair flows through the full
    // candidate pipeline, which loads raw configs and revalidates.
    validate_effective_done_policy(&resolved)?;
    validate_resolved_agent_hosts(&resolved)?;
    if let Ok(mut guard) = config_cache().write() {
        guard.insert(key, CachedConfig { resolved: resolved.clone(), fingerprint });
    }
    Ok(resolved)
}

/// The config files of `root` merged over the defaults, below env and CLI:
/// repository over home, and for a folder an instance serves repository over
/// instance over home (DEV-1031). Repository files' `agent.hosts` are dropped
/// (DEV-901).
fn file_layers(root: &Path) -> GlobalConfig {
    let mut config = GlobalConfig::default();
    let home_lowest = crate::config::instance::home_lowest(root);
    let load_home = || crate::config::persistence::load_home_config();

    // Home config (~/.lotar): below the instance and the repository in a served folder
    if home_lowest && let Ok(home_config) = load_home() {
        merge_global_config_with(&mut config, home_config, &home_layer_keys());
    }

    // Instance config: the hub's `.tasks/config.yml`, for a folder it serves from another folder
    if let Some(Ok(mut instance_config)) = crate::config::instance::layer_config(root) {
        // As for the repository's config below: hosts are the user's.
        instance_config.agent_hosts.clear();
        let keys = crate::config::instance::layer_keys(root).without("agent_hosts");
        merge_global_config_with(&mut config, instance_config, &keys);
    }

    // Global config (.tasks/config.yml or custom dir)
    if let Ok(mut global_config) = crate::config::persistence::load_global_config(Some(root)) {
        // A host's ssh target and wake command are the user's to set (DEV-901).
        global_config.agent_hosts.clear();
        // Over home and instance, a value the repository sets wins even when it is the default.
        let keys = if home_lowest { LayerKeys::from_file(&crate::utils::paths::global_config_path(root)).without("agent_hosts") } else { LayerKeys::default() };
        merge_global_config_with(&mut config, global_config, &keys);
    }

    // Home config (~/.lotar) - above the repository's, outside a served folder
    if !home_lowest && let Ok(home_config) = load_home() {
        merge_global_config_with(&mut config, home_config, &home_layer_keys());
    }
    config
}

/// Build the merged chain (no cache): defaults -> global -> home -> env ->
/// CLI, and for a folder an instance serves defaults -> home -> instance ->
/// global -> env -> CLI (DEV-1031).
fn load_merged_global_chain(tasks_dir: Option<&Path>) -> ResolvedConfig {
    // Don't ensure global config exists for read-only operations
    // Only create it when actually needed for task operations
    let root = tasks_dir.map(Path::to_path_buf).unwrap_or_else(|| crate::utils::paths::tasks_root_from(Path::new(".")));
    let home_lowest = crate::config::instance::home_lowest(&root);
    let mut config = file_layers(&root);

    // 1. Environment variables (highest priority)
    let env_snapshot = crate::config::env_overrides::capture_env_override_snapshot();
    let env_keys = env_layer_keys(&env_snapshot);
    merge_global_config_with(&mut config, env_snapshot.global, &env_keys);

    let mut resolved = ResolvedConfig::from_global(config);
    apply_cli_overrides(&mut resolved);
    // server_port honors the documented precedence by layer presence, not
    // by differs-from-default merging: an explicit env/home request for the
    // built-in default number must still win over a lower layer's other
    // value. Every other field keeps the existing merge semantics.
    let global_file = tasks_dir
        .map(crate::utils::paths::global_config_path)
        .unwrap_or_else(|| crate::utils::paths::global_config_path(&crate::utils::paths::tasks_root_from(Path::new("."))));
    apply_server_port_presence(&mut resolved, Some(&global_file));
    if home_lowest {
        apply_served_port_order(&mut resolved, &root, &global_file);
    }
    resolved
}

/// In a served folder, a port the repository's or the instance's config
/// sets wins over the home one; env and `--config` still win (DEV-1031).
fn apply_served_port_order(resolved: &mut ResolvedConfig, root: &Path, global_file: &Path) {
    let layers = server_port_layers(Some(global_file));
    if layers.cli_override.is_some() || layers.env.is_some() {
        return;
    }
    let instance = || {
        // A folder that only names the instance doesn't take its port (DEV-1348).
        let file = crate::utils::paths::global_config_path(&crate::config::instance::hub_layer_root(root)?);
        crate::config::persistence::config_file_server_port(&file, "instance config").ok().flatten()
    };
    if let Some(port) = layers.global.or_else(instance) {
        resolved.server_port = port;
    }
}

/// The user's own layers without the repository's: defaults -> home -> env
/// -> CLI. A command set here is the user's, so it needs no `lotar trust`
/// (DEV-715).
pub fn own_layers_config() -> ResolvedConfig {
    let mut config = GlobalConfig::default();
    if let Ok(home_config) = crate::config::persistence::load_home_config() {
        merge_global_config_with(&mut config, home_config, &home_layer_keys());
    }
    let env_snapshot = crate::config::env_overrides::capture_env_override_snapshot();
    let env_keys = env_layer_keys(&env_snapshot);
    merge_global_config_with(&mut config, env_snapshot.global, &env_keys);
    let mut resolved = ResolvedConfig::from_global(config);
    apply_cli_overrides(&mut resolved);
    resolved
}

/// Resolve the effective configuration for an optional project scope.
///
/// Precedence: CLI > env > project > home > global > instance > defaults.
/// Uses the same in-process cache as [`load_and_merge_configs`]; falls back to
/// the merged base config when the project config cannot be loaded.
pub fn config_for_project(tasks_dir: &Path, project: Option<&str>) -> Result<ResolvedConfig, ConfigError> {
    let base = load_and_merge_configs(Some(tasks_dir))?;
    let Some(prefix) = project.map(str::trim).filter(|p| !p.is_empty()) else {
        return Ok(base);
    };
    match get_project_config(&base, prefix, tasks_dir) {
        Ok(resolved) => Ok(resolved),
        // An invalid explicit completion policy must fail closed: never
        // silently fall back to the base policy for this error class.
        Err(err @ crate::config::types::ConfigError::PolicyError(_)) => Err(err),
        // Legacy behavior: an unloadable project config keeps the merged
        // base policy.
        Err(_) => Ok(base),
    }
}

/// [`config_for_project`] for writes: a config file that exists but does not
/// parse is an error instead of being skipped (DEV-265: a typo used to turn
/// off status/type/priority validation for REST and MCP writes). So is one
/// lotar can't read, such as a home config an agent's sandbox denies
/// (DEV-1170): an edit without its agent profiles rewrites `@profile` values.
pub fn config_for_project_strict(tasks_dir: &Path, project: Option<&str>) -> Result<ResolvedConfig, ConfigError> {
    let check = |result: Result<_, ConfigError>, what: &str| match result {
        Ok(_) | Err(ConfigError::FileNotFound(_)) => Ok(()),
        Err(ConfigError::ParseError(detail)) => Err(ConfigError::ParseError(format!("Invalid {what}: {detail}"))),
        Err(ConfigError::IoError(detail)) => {
            Err(ConfigError::IoError(format!("Can't read {what}: {detail}. Rerun outside the agent's sandbox or fix the file's permissions")))
        }
        Err(err) => Err(ConfigError::ParseError(format!("Invalid {what}: {err}"))),
    };
    check(crate::config::persistence::load_global_config(Some(tasks_dir)), "global config (.tasks/config.yml)")?;
    if let Some(instance) = crate::config::instance::layer_config(tasks_dir) {
        check(instance, "instance config")?;
    }
    if crate::config::persistence::home_config_honored() {
        check(crate::config::persistence::load_home_config(), "home config (~/.lotar)")?;
    }
    if let Some(prefix) = project.map(str::trim).filter(|p| !p.is_empty())
        && crate::utils::paths::project_config_path(tasks_dir, prefix).exists()
    {
        crate::config::persistence::load_project_config_from_dir(prefix, tasks_dir).map_err(|err| {
            let detail = match err {
                ConfigError::ParseError(detail) => detail,
                other => other.to_string(),
            };
            ConfigError::ParseError(format!("Invalid project config for {prefix}: {detail}"))
        })?;
    }
    config_for_project(tasks_dir, project)
}

/// The canonical flat config fields a layer set explicitly (DEV-265).
#[derive(Debug, Clone, Default)]
pub struct LayerKeys(std::collections::HashSet<String>);

impl LayerKeys {
    pub fn from_fields<I, S>(fields: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self(fields.into_iter().map(Into::into).collect())
    }

    /// Keys a config file sets, from its nested, dotted or flat spellings.
    pub fn from_file(path: &Path) -> Self {
        let Ok(content) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(value) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&content) else {
            return Self::default();
        };
        let mut keys = std::collections::HashSet::new();
        collect_layer_keys(&value, "", &mut keys);
        Self(keys)
    }

    /// These keys without `field`, for a layer whose value of it is ignored.
    pub fn without(mut self, field: &str) -> Self {
        self.0.remove(field);
        self
    }

    /// Whether the layer set this field. Struct-valued fields count as set
    /// when any of their flat sub-fields is (`agent_worktree_enabled`).
    pub fn has(&self, field: &str) -> bool {
        if self.0.contains(field) {
            return true;
        }
        matches!(field, "agent_worktree" | "sprints") && self.0.iter().any(|key| key.strip_prefix(field).is_some_and(|rest| rest.starts_with('_')))
    }
}

fn collect_layer_keys(value: &serde_yaml_ng::Value, prefix: &str, keys: &mut std::collections::HashSet<String>) {
    let Some(map) = value.as_mapping() else {
        return;
    };
    for (key, child) in map {
        let Some(key) = key.as_str() else {
            continue;
        };
        let path = if prefix.is_empty() { key.to_string() } else { format!("{prefix}.{key}") };
        if let Some(flat) = crate::config::fields::flat_for_alias(&path) {
            keys.insert(flat.to_string());
            // Its keys merge one by one (DEV-905).
            if flat == "agent_worktree" {
                collect_layer_keys(child, "agent.worktree", keys);
            }
            continue;
        }
        let flat_candidate = path.replace('.', "_");
        if crate::config::fields::settable_fields(true).contains(&flat_candidate.as_str())
            || crate::config::fields::settable_fields(false).contains(&flat_candidate.as_str())
        {
            keys.insert(flat_candidate);
            continue;
        }
        collect_layer_keys(child, &path, keys);
    }
}

#[cfg(test)]
thread_local! {
    /// Calls of [`home_layer_keys`] on this thread, so a test can see a
    /// caller reads the home file once per request (DEV-1307).
    pub(crate) static HOME_LAYER_KEY_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn home_layer_keys() -> LayerKeys {
    #[cfg(test)]
    HOME_LAYER_KEY_READS.with(|reads| reads.set(reads.get() + 1));
    if !crate::config::persistence::home_config_honored() {
        return LayerKeys::default();
    }
    crate::utils::paths::home_config_path().map(|path| LayerKeys::from_file(&path)).unwrap_or_default()
}

fn env_layer_keys(snapshot: &crate::config::env_overrides::EnvOverrideSnapshot) -> LayerKeys {
    LayerKeys::from_fields(snapshot.applied_fields().iter().copied())
}

/// Merge a lower-precedence-aware layer: a field is taken from
/// `override_config` when it differs from the built-in default.
pub fn merge_global_config(base: &mut GlobalConfig, override_config: GlobalConfig) {
    merge_global_config_with(base, override_config, &LayerKeys::default());
}

/// Like [`merge_global_config`], but a field the layer explicitly set
/// (listed in `keys`) wins even when it equals the built-in default
/// (DEV-265: `LOTAR_AUTO_SET_REPORTER=true` over a global `false`).
pub fn merge_global_config_with(base: &mut GlobalConfig, override_config: GlobalConfig, keys: &LayerKeys) {
    let defaults = GlobalConfig::default();

    if keys.has("server_port") || override_config.server_port != defaults.server_port {
        base.server_port = override_config.server_port;
    }
    if keys.has("default_project") || override_config.default_project != defaults.default_project {
        base.default_project = override_config.default_project;
    }

    // For configurable fields, we do full replacement if they differ
    if keys.has("issue_states") || override_config.issue_states.values != defaults.issue_states.values {
        base.issue_states = override_config.issue_states;
    }
    // issue.done_states is presence-based: an explicit override wins even
    // when it equals the base value, and absence keeps the base setting.
    if override_config.issue_done_states.is_some() {
        base.issue_done_states = override_config.issue_done_states;
    }
    if keys.has("issue_types") || override_config.issue_types.values != defaults.issue_types.values {
        base.issue_types = override_config.issue_types;
    }
    if keys.has("issue_priorities") || override_config.issue_priorities.values != defaults.issue_priorities.values {
        base.issue_priorities = override_config.issue_priorities;
    }
    if keys.has("tags") || override_config.tags.values != defaults.tags.values {
        base.tags = override_config.tags;
    }
    // Tag properties merge per tag: a later layer wins for the tags it names.
    base.tag_properties.extend(override_config.tag_properties);

    // Optional fields
    if override_config.default_assignee.is_some() {
        base.default_assignee = override_config.default_assignee;
    }
    if override_config.default_reporter.is_some() {
        base.default_reporter = override_config.default_reporter;
    }
    if !override_config.default_tags.is_empty() {
        base.default_tags = override_config.default_tags;
    }
    if !override_config.members.is_empty() {
        base.members = override_config.members;
    }
    if keys.has("strict_members") || override_config.strict_members != defaults.strict_members {
        base.strict_members = override_config.strict_members;
    }
    if keys.has("auto_populate_members") || override_config.auto_populate_members != defaults.auto_populate_members {
        base.auto_populate_members = override_config.auto_populate_members;
    }
    if keys.has("auto_set_reporter") || override_config.auto_set_reporter != defaults.auto_set_reporter {
        base.auto_set_reporter = override_config.auto_set_reporter;
    }
    if keys.has("auto_reciprocal_relationships") || override_config.auto_reciprocal_relationships != defaults.auto_reciprocal_relationships {
        base.auto_reciprocal_relationships = override_config.auto_reciprocal_relationships;
    }
    if keys.has("auto_link_mentions") || override_config.auto_link_mentions != defaults.auto_link_mentions {
        base.auto_link_mentions = override_config.auto_link_mentions;
    }
    if keys.has("auto_assign_on_status") || override_config.auto_assign_on_status != defaults.auto_assign_on_status {
        base.auto_assign_on_status = override_config.auto_assign_on_status;
    }
    if keys.has("auto_codeowners_assign") || override_config.auto_codeowners_assign != defaults.auto_codeowners_assign {
        base.auto_codeowners_assign = override_config.auto_codeowners_assign;
    }
    if keys.has("auto_tags_from_path") || override_config.auto_tags_from_path != defaults.auto_tags_from_path {
        base.auto_tags_from_path = override_config.auto_tags_from_path;
    }
    if keys.has("auto_branch_infer_type") || override_config.auto_branch_infer_type != defaults.auto_branch_infer_type {
        base.auto_branch_infer_type = override_config.auto_branch_infer_type;
    }
    if keys.has("auto_branch_infer_status") || override_config.auto_branch_infer_status != defaults.auto_branch_infer_status {
        base.auto_branch_infer_status = override_config.auto_branch_infer_status;
    }
    if keys.has("auto_branch_infer_priority") || override_config.auto_branch_infer_priority != defaults.auto_branch_infer_priority {
        base.auto_branch_infer_priority = override_config.auto_branch_infer_priority;
    }
    if keys.has("default_priority") || override_config.default_priority != defaults.default_priority {
        base.default_priority = override_config.default_priority;
    }
    if keys.has("default_status") || override_config.default_status != defaults.default_status {
        base.default_status = override_config.default_status;
    }
    if keys.has("custom_fields") || override_config.custom_fields.values != defaults.custom_fields.values {
        base.custom_fields = override_config.custom_fields;
    }
    // Field properties merge per field: a later layer wins for the fields it names.
    base.custom_field_properties.extend(override_config.custom_field_properties);
    if keys.has("ui_custom_fields_from") || override_config.ui_custom_fields_from != defaults.ui_custom_fields_from {
        base.ui_custom_fields_from = override_config.ui_custom_fields_from;
    }

    if keys.has("attachments_dir") || override_config.attachments_dir != defaults.attachments_dir {
        base.attachments_dir = override_config.attachments_dir;
    }
    if keys.has("attachments_max_upload_mb") || override_config.attachments_max_upload_mb != defaults.attachments_max_upload_mb {
        base.attachments_max_upload_mb = override_config.attachments_max_upload_mb;
    }
    if keys.has("sync_reports_dir") || override_config.sync_reports_dir != defaults.sync_reports_dir {
        base.sync_reports_dir = override_config.sync_reports_dir;
    }
    if keys.has("sync_write_reports") || override_config.sync_write_reports != defaults.sync_write_reports {
        base.sync_write_reports = override_config.sync_write_reports;
    }
    if keys.has("agent_context_enabled") || override_config.agent_context_enabled != defaults.agent_context_enabled {
        base.agent_context_enabled = override_config.agent_context_enabled;
    }
    if keys.has("agent_context_extension") || override_config.agent_context_extension != defaults.agent_context_extension {
        base.agent_context_extension = override_config.agent_context_extension;
    }
    if override_config.agent_logs_dir.is_some() {
        base.agent_logs_dir = override_config.agent_logs_dir;
    }
    if override_config.ui_theme.is_some() {
        base.ui_theme = override_config.ui_theme;
    }
    if override_config.ui_name.is_some() {
        base.ui_name = override_config.ui_name;
    }
    if override_config.ui_logo.is_some() {
        base.ui_logo = override_config.ui_logo;
    }
    if override_config.ui_logo_dark.is_some() {
        base.ui_logo_dark = override_config.ui_logo_dark;
    }
    if override_config.ui_icon.is_some() {
        base.ui_icon = override_config.ui_icon;
    }
    if override_config.ui_theme_file.is_some() {
        base.ui_theme_file = override_config.ui_theme_file;
    }
    if override_config.server_public_url.is_some() {
        base.server_public_url = override_config.server_public_url;
    }
    if override_config.agent_instructions.is_some() {
        base.agent_instructions = override_config.agent_instructions;
    }
    if !override_config.agents.is_empty() {
        base.agents.extend(override_config.agents);
    }
    merge_agent_worktree(&mut base.agent_worktree, override_config.agent_worktree, keys);
    if override_config.agent_merge.is_some() {
        base.agent_merge = override_config.agent_merge;
    }
    if keys.has("agent_memory_gate") || override_config.agent_memory_gate != defaults.agent_memory_gate {
        base.agent_memory_gate = override_config.agent_memory_gate;
    }
    if keys.has("agent_disk_gate") || override_config.agent_disk_gate != defaults.agent_disk_gate {
        base.agent_disk_gate = override_config.agent_disk_gate;
    }
    if keys.has("agent_stall") || override_config.agent_stall != defaults.agent_stall {
        base.agent_stall = override_config.agent_stall;
    }
    if keys.has("agent_provider_gate") || override_config.agent_provider_gate != defaults.agent_provider_gate {
        base.agent_provider_gate = override_config.agent_provider_gate;
    }
    if keys.has("agent_provider_health") || override_config.agent_provider_health != defaults.agent_provider_health {
        base.agent_provider_health = override_config.agent_provider_health;
    }
    if keys.has("agent_anomaly") || override_config.agent_anomaly != defaults.agent_anomaly {
        base.agent_anomaly = override_config.agent_anomaly;
    }
    if keys.has("agent_planner") || override_config.agent_planner != defaults.agent_planner {
        base.agent_planner = override_config.agent_planner;
    }
    if keys.has("agent_job_history") || override_config.agent_job_history != defaults.agent_job_history {
        base.agent_job_history = override_config.agent_job_history;
    }
    base.agent_model_prices.extend(override_config.agent_model_prices);
    base.agent_providers.extend(override_config.agent_providers);
    base.agent_models.extend(override_config.agent_models);
    if keys.has("agent_hosts") || !override_config.agent_hosts.is_empty() {
        base.agent_hosts = override_config.agent_hosts;
    }
    if keys.has("scan_signal_words") || override_config.scan_signal_words != defaults.scan_signal_words {
        base.scan_signal_words = override_config.scan_signal_words;
    }
    if keys.has("scan_strip_attributes") || override_config.scan_strip_attributes != defaults.scan_strip_attributes {
        base.scan_strip_attributes = override_config.scan_strip_attributes;
    }
    if override_config.scan_ticket_patterns.is_some() {
        base.scan_ticket_patterns = override_config.scan_ticket_patterns;
    }
    if keys.has("scan_enable_ticket_words") || override_config.scan_enable_ticket_words != defaults.scan_enable_ticket_words {
        base.scan_enable_ticket_words = override_config.scan_enable_ticket_words;
    }
    if keys.has("scan_enable_mentions") || override_config.scan_enable_mentions != defaults.scan_enable_mentions {
        base.scan_enable_mentions = override_config.scan_enable_mentions;
    }
    if keys.has("sprints") || override_config.sprints != defaults.sprints {
        base.sprints = override_config.sprints;
    }
    if !override_config.branch_type_aliases.is_empty() {
        base.branch_type_aliases = override_config.branch_type_aliases;
    }
    if !override_config.branch_status_aliases.is_empty() {
        base.branch_status_aliases = override_config.branch_status_aliases;
    }
    if !override_config.branch_priority_aliases.is_empty() {
        base.branch_priority_aliases = override_config.branch_priority_aliases;
    }
    if keys.has("auto_identity") || override_config.auto_identity != defaults.auto_identity {
        base.auto_identity = override_config.auto_identity;
    }
    if keys.has("auto_identity_git") || override_config.auto_identity_git != defaults.auto_identity_git {
        base.auto_identity_git = override_config.auto_identity_git;
    }

    if !override_config.remotes.is_empty() {
        base.remotes.extend(override_config.remotes);
    }
    if !override_config.auth_profiles.is_empty() {
        base.auth_profiles.extend(override_config.auth_profiles);
    }
}

/// Overlay fields from a GlobalConfig onto a ResolvedConfig using the same
/// non-default override semantics as merge_global_config. This is used when
/// applying higher-priority scopes (home, env) after project-specific values.
pub fn overlay_global_into_resolved(resolved: &mut ResolvedConfig, override_config: GlobalConfig) {
    overlay_global_into_resolved_with(resolved, override_config, &LayerKeys::default());
}

/// [`overlay_global_into_resolved`] with explicitly set keys winning by
/// presence (see [`merge_global_config_with`]).
pub fn overlay_global_into_resolved_with(resolved: &mut ResolvedConfig, override_config: GlobalConfig, keys: &LayerKeys) {
    let defaults = GlobalConfig::default();

    if keys.has("server_port") || override_config.server_port != defaults.server_port {
        resolved.server_port = override_config.server_port;
    }
    if keys.has("default_project") || override_config.default_project != defaults.default_project {
        resolved.default_project = override_config.default_project;
    }

    if keys.has("issue_states") || override_config.issue_states.values != defaults.issue_states.values {
        resolved.issue_states = override_config.issue_states;
    }
    // Presence-based optional override (see merge_global_config).
    if override_config.issue_done_states.is_some() {
        resolved.issue_done_states = override_config.issue_done_states;
    }
    if keys.has("issue_types") || override_config.issue_types.values != defaults.issue_types.values {
        resolved.issue_types = override_config.issue_types;
    }
    if keys.has("issue_priorities") || override_config.issue_priorities.values != defaults.issue_priorities.values {
        resolved.issue_priorities = override_config.issue_priorities;
    }
    if keys.has("tags") || override_config.tags.values != defaults.tags.values {
        resolved.tags = override_config.tags;
    }
    resolved.tag_properties.extend(override_config.tag_properties);

    if override_config.default_assignee.is_some() {
        resolved.default_assignee = override_config.default_assignee;
    }
    if override_config.default_reporter.is_some() {
        resolved.default_reporter = override_config.default_reporter;
    }
    if !override_config.default_tags.is_empty() {
        resolved.default_tags = override_config.default_tags;
    }
    if !override_config.members.is_empty() {
        resolved.members = override_config.members;
    }
    if keys.has("strict_members") || override_config.strict_members != defaults.strict_members {
        resolved.strict_members = override_config.strict_members;
    }
    if keys.has("auto_populate_members") || override_config.auto_populate_members != defaults.auto_populate_members {
        resolved.auto_populate_members = override_config.auto_populate_members;
    }
    if keys.has("auto_set_reporter") || override_config.auto_set_reporter != defaults.auto_set_reporter {
        resolved.auto_set_reporter = override_config.auto_set_reporter;
    }
    if keys.has("auto_reciprocal_relationships") || override_config.auto_reciprocal_relationships != defaults.auto_reciprocal_relationships {
        resolved.auto_reciprocal_relationships = override_config.auto_reciprocal_relationships;
    }
    if keys.has("auto_link_mentions") || override_config.auto_link_mentions != defaults.auto_link_mentions {
        resolved.auto_link_mentions = override_config.auto_link_mentions;
    }
    if keys.has("auto_assign_on_status") || override_config.auto_assign_on_status != defaults.auto_assign_on_status {
        resolved.auto_assign_on_status = override_config.auto_assign_on_status;
    }
    if keys.has("auto_codeowners_assign") || override_config.auto_codeowners_assign != defaults.auto_codeowners_assign {
        resolved.auto_codeowners_assign = override_config.auto_codeowners_assign;
    }
    if keys.has("auto_tags_from_path") || override_config.auto_tags_from_path != defaults.auto_tags_from_path {
        resolved.auto_tags_from_path = override_config.auto_tags_from_path;
    }
    if keys.has("auto_branch_infer_type") || override_config.auto_branch_infer_type != defaults.auto_branch_infer_type {
        resolved.auto_branch_infer_type = override_config.auto_branch_infer_type;
    }
    if keys.has("auto_branch_infer_status") || override_config.auto_branch_infer_status != defaults.auto_branch_infer_status {
        resolved.auto_branch_infer_status = override_config.auto_branch_infer_status;
    }
    if keys.has("auto_branch_infer_priority") || override_config.auto_branch_infer_priority != defaults.auto_branch_infer_priority {
        resolved.auto_branch_infer_priority = override_config.auto_branch_infer_priority;
    }
    if keys.has("default_priority") || override_config.default_priority != defaults.default_priority {
        resolved.default_priority = override_config.default_priority;
    }
    if keys.has("default_status") || override_config.default_status != defaults.default_status {
        resolved.default_status = override_config.default_status;
    }
    if keys.has("custom_fields") || override_config.custom_fields.values != defaults.custom_fields.values {
        resolved.custom_fields = override_config.custom_fields;
    }
    resolved.custom_field_properties.extend(override_config.custom_field_properties);
    if keys.has("ui_custom_fields_from") || override_config.ui_custom_fields_from != defaults.ui_custom_fields_from {
        resolved.ui_custom_fields_from = override_config.ui_custom_fields_from;
    }

    if keys.has("attachments_dir") || override_config.attachments_dir != defaults.attachments_dir {
        resolved.attachments_dir = override_config.attachments_dir;
    }
    if keys.has("attachments_max_upload_mb") || override_config.attachments_max_upload_mb != defaults.attachments_max_upload_mb {
        resolved.attachments_max_upload_mb = override_config.attachments_max_upload_mb;
    }
    if keys.has("sync_reports_dir") || override_config.sync_reports_dir != defaults.sync_reports_dir {
        resolved.sync_reports_dir = override_config.sync_reports_dir;
    }
    if keys.has("sync_write_reports") || override_config.sync_write_reports != defaults.sync_write_reports {
        resolved.sync_write_reports = override_config.sync_write_reports;
    }
    if keys.has("agent_context_enabled") || override_config.agent_context_enabled != defaults.agent_context_enabled {
        resolved.agent_context_enabled = override_config.agent_context_enabled;
    }
    if keys.has("agent_context_extension") || override_config.agent_context_extension != defaults.agent_context_extension {
        resolved.agent_context_extension = override_config.agent_context_extension;
    }
    if override_config.agent_logs_dir.is_some() {
        resolved.agent_logs_dir = override_config.agent_logs_dir;
    }
    if override_config.ui_theme.is_some() {
        resolved.ui.theme = override_config.ui_theme;
    }
    if override_config.ui_name.is_some() {
        resolved.ui.name = override_config.ui_name;
    }
    if override_config.ui_logo.is_some() {
        resolved.ui.logo = override_config.ui_logo;
    }
    if override_config.ui_logo_dark.is_some() {
        resolved.ui.logo_dark = override_config.ui_logo_dark;
    }
    if override_config.ui_icon.is_some() {
        resolved.ui.icon = override_config.ui_icon;
    }
    if override_config.ui_theme_file.is_some() {
        resolved.ui.theme_file = override_config.ui_theme_file;
    }
    if override_config.server_public_url.is_some() {
        resolved.server_public_url = override_config.server_public_url;
    }
    if override_config.agent_instructions.is_some() {
        resolved.agent_instructions = override_config.agent_instructions;
    }
    if !override_config.agents.is_empty() {
        resolved.agent_profiles_written.extend(override_config.agents.into_iter().map(|(k, v)| (k, v.to_detail())));
        resolved.agent_profiles = crate::config::types::resolve_agent_profiles(&resolved.agent_profiles_written);
    }
    merge_agent_worktree(&mut resolved.agent_worktree, override_config.agent_worktree, keys);
    if override_config.agent_merge.is_some() {
        resolved.agent_merge = override_config.agent_merge;
    }
    if keys.has("agent_memory_gate") || override_config.agent_memory_gate != defaults.agent_memory_gate {
        resolved.agent_memory_gate = override_config.agent_memory_gate;
    }
    if keys.has("agent_disk_gate") || override_config.agent_disk_gate != defaults.agent_disk_gate {
        resolved.agent_disk_gate = override_config.agent_disk_gate;
    }
    if keys.has("agent_stall") || override_config.agent_stall != defaults.agent_stall {
        resolved.agent_stall = override_config.agent_stall;
    }
    if keys.has("agent_provider_gate") || override_config.agent_provider_gate != defaults.agent_provider_gate {
        resolved.agent_provider_gate = override_config.agent_provider_gate;
    }
    if keys.has("agent_provider_health") || override_config.agent_provider_health != defaults.agent_provider_health {
        resolved.agent_provider_health = override_config.agent_provider_health;
    }
    if keys.has("agent_anomaly") || override_config.agent_anomaly != defaults.agent_anomaly {
        resolved.agent_anomaly = override_config.agent_anomaly;
    }
    if keys.has("agent_planner") || override_config.agent_planner != defaults.agent_planner {
        resolved.agent_planner = override_config.agent_planner;
    }
    if keys.has("agent_job_history") || override_config.agent_job_history != defaults.agent_job_history {
        resolved.agent_job_history = override_config.agent_job_history;
    }
    resolved.agent_model_prices.extend(override_config.agent_model_prices);
    resolved.agent_providers.extend(override_config.agent_providers);
    resolved.agent_models.extend(override_config.agent_models);
    if keys.has("agent_hosts") || !override_config.agent_hosts.is_empty() {
        resolved.agent_hosts = override_config.agent_hosts;
    }
    if keys.has("scan_signal_words") || override_config.scan_signal_words != defaults.scan_signal_words {
        resolved.scan_signal_words = override_config.scan_signal_words;
    }
    if keys.has("scan_strip_attributes") || override_config.scan_strip_attributes != defaults.scan_strip_attributes {
        resolved.scan_strip_attributes = override_config.scan_strip_attributes;
    }
    if override_config.scan_ticket_patterns.is_some() {
        resolved.scan_ticket_patterns = override_config.scan_ticket_patterns;
    }
    if keys.has("scan_enable_ticket_words") || override_config.scan_enable_ticket_words != defaults.scan_enable_ticket_words {
        resolved.scan_enable_ticket_words = override_config.scan_enable_ticket_words;
    }
    if keys.has("scan_enable_mentions") || override_config.scan_enable_mentions != defaults.scan_enable_mentions {
        resolved.scan_enable_mentions = override_config.scan_enable_mentions;
    }
    if keys.has("sprints") || override_config.sprints != defaults.sprints {
        resolved.sprint_defaults = override_config.sprints.defaults;
        resolved.sprint_notifications = override_config.sprints.notifications;
    }
    if !override_config.branch_type_aliases.is_empty() {
        resolved.branch_type_aliases = override_config.branch_type_aliases;
    }
    if !override_config.branch_status_aliases.is_empty() {
        resolved.branch_status_aliases = override_config.branch_status_aliases;
    }
    if !override_config.branch_priority_aliases.is_empty() {
        resolved.branch_priority_aliases = override_config.branch_priority_aliases;
    }
    if keys.has("auto_identity") || override_config.auto_identity != defaults.auto_identity {
        resolved.auto_identity = override_config.auto_identity;
    }
    if keys.has("auto_identity_git") || override_config.auto_identity_git != defaults.auto_identity_git {
        resolved.auto_identity_git = override_config.auto_identity_git;
    }

    if !override_config.remotes.is_empty() {
        resolved.remotes.extend(override_config.remotes);
    }
}

/// Get project-specific configuration by merging with global config
pub fn get_project_config(_resolved_config: &ResolvedConfig, project_name: &str, tasks_dir: &std::path::Path) -> Result<ResolvedConfig, ConfigError> {
    // Fast path: per-project entries share the base cache map (keyed with a
    // PROJ suffix) so they are invalidated together with the base entries.
    // Only real project directories are cached — the project name arrives from
    // query parameters, and load_project_config_from_dir succeeds for
    // nonexistent paths, so caching those would grow the map without bound.
    let cacheable = tasks_dir.join(project_name).is_dir();
    let cache_key = format!("{}|PROJ={}", cache_key_for(Some(tasks_dir)), project_name);
    let fingerprint = config_fingerprint(Some(tasks_dir), Some(project_name));
    if cacheable
        && let Ok(guard) = config_cache().read()
        && let Some(cached) = guard.get(&cache_key)
        && cached.fingerprint == fingerprint
    {
        // Cached entries were validated when inserted; re-validate anyway
        // because the environment layer is not part of the file fingerprint.
        validate_effective_done_policy(&cached.resolved)?;
        validate_resolved_agent_hosts(&cached.resolved)?;
        return Ok(cached.resolved.clone());
    }

    // Precedence: CLI > env > project > home > global > defaults (in a served
    // folder: project > global > instance > home). Env names
    // the current process (an agent job, CI), so it outranks the shared
    // project file (DEV-404).

    // 1) The config files: defaults -> global -> home, in a served folder
    // defaults -> home -> instance -> global
    let mut resolved = ResolvedConfig::from_global(file_layers(tasks_dir));

    // 3) Apply project-specific config over home/global
    let project_config = crate::config::persistence::load_project_config_from_dir(project_name, tasks_dir)?;
    apply_project_config_overrides(&mut resolved, project_config);

    // 4) Overlay environment variables (higher than project/home/global)
    let env_snapshot = crate::config::env_overrides::capture_env_override_snapshot();
    let env_keys = env_layer_keys(&env_snapshot);
    overlay_global_into_resolved_with(&mut resolved, env_snapshot.global, &env_keys);
    apply_cli_overrides(&mut resolved);

    // DEV-21 read-time enforcement for the project-resolved chain (show/
    // inspect effective views use this path directly). Invalid explicit
    // policies fail closed instead of caching an unclassifiable policy.
    validate_effective_done_policy(&resolved)?;
    validate_resolved_agent_hosts(&resolved)?;

    if let Ok(mut guard) = config_cache().write() {
        // Hard cap: bounded memory even if many legitimate projects are queried.
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(cache_key, CachedConfig { resolved: resolved.clone(), fingerprint });
    }
    Ok(resolved)
}

fn apply_project_config_overrides(resolved: &mut ResolvedConfig, project_config: ProjectConfig) {
    if let Some(states) = project_config.issue_states {
        resolved.issue_states = states;
    }
    // An omitted project issue.done_states inherits the effective explicit
    // global list; Some(...) overrides it, including an explicit pin that
    // happens to equal the global value.
    if let Some(done_states) = project_config.issue_done_states {
        resolved.issue_done_states = Some(done_states);
    }
    if let Some(types) = project_config.issue_types {
        resolved.issue_types = types;
    }
    if let Some(priorities) = project_config.issue_priorities {
        resolved.issue_priorities = priorities;
    }
    if let Some(tags) = project_config.tags {
        resolved.tags = tags;
    }
    if let Some(properties) = project_config.tag_properties {
        resolved.tag_properties.extend(properties);
    }
    if let Some(default_tags) = project_config.default_tags {
        resolved.default_tags = default_tags;
    }
    if let Some(assignee) = project_config.default_assignee {
        resolved.default_assignee = Some(assignee);
    }
    if let Some(reporter) = project_config.default_reporter {
        resolved.default_reporter = Some(reporter);
    }
    if let Some(members) = project_config.members {
        resolved.members = members;
    }
    // Never inherit review authority, and fail closed for invalid programmatic overrides.
    resolved.review_reviewers =
        project_config.review_reviewers.as_deref().and_then(|values| crate::config::types::normalize_review_reviewers(values).ok()).unwrap_or_default();
    if let Some(strict_members) = project_config.strict_members {
        resolved.strict_members = strict_members;
    }
    if let Some(auto_populate) = project_config.auto_populate_members {
        resolved.auto_populate_members = auto_populate;
    }
    if let Some(auto) = project_config.auto_set_reporter {
        resolved.auto_set_reporter = auto;
    }
    if let Some(auto) = project_config.auto_reciprocal_relationships {
        resolved.auto_reciprocal_relationships = auto;
    }
    if let Some(auto) = project_config.auto_link_mentions {
        resolved.auto_link_mentions = auto;
    }
    if let Some(auto) = project_config.auto_assign_on_status {
        resolved.auto_assign_on_status = auto;
    }
    if let Some(auto) = project_config.auto_codeowners_assign {
        resolved.auto_codeowners_assign = auto;
    }
    if let Some(auto) = project_config.auto_tags_from_path {
        resolved.auto_tags_from_path = auto;
    }
    if let Some(auto) = project_config.auto_branch_infer_type {
        resolved.auto_branch_infer_type = auto;
    }
    if let Some(auto) = project_config.auto_branch_infer_status {
        resolved.auto_branch_infer_status = auto;
    }
    if let Some(auto) = project_config.auto_branch_infer_priority {
        resolved.auto_branch_infer_priority = auto;
    }
    if let Some(auto) = project_config.auto_identity {
        resolved.auto_identity = auto;
    }
    if let Some(auto) = project_config.auto_identity_git {
        resolved.auto_identity_git = auto;
    }
    if let Some(priority) = project_config.default_priority {
        resolved.default_priority = priority;
    }
    if let Some(status) = project_config.default_status {
        resolved.default_status = Some(status);
    }
    if let Some(custom_fields) = project_config.custom_fields {
        resolved.custom_fields = custom_fields;
    }
    if let Some(properties) = project_config.custom_field_properties {
        resolved.custom_field_properties.extend(properties);
    }
    if let Some(from) = project_config.ui_custom_fields_from {
        resolved.ui_custom_fields_from = from;
    }
    if let Some(attachments_dir) = project_config.attachments_dir {
        resolved.attachments_dir = attachments_dir;
    }
    if let Some(max_mb) = project_config.attachments_max_upload_mb {
        resolved.attachments_max_upload_mb = max_mb;
    }
    if let Some(scan_words) = project_config.scan_signal_words {
        resolved.scan_signal_words = scan_words;
    }
    if let Some(patterns) = project_config.scan_ticket_patterns {
        resolved.scan_ticket_patterns = Some(patterns);
    }
    if let Some(enable) = project_config.scan_enable_ticket_words {
        resolved.scan_enable_ticket_words = enable;
    }
    if let Some(enable) = project_config.scan_enable_mentions {
        resolved.scan_enable_mentions = enable;
    }
    // project-level scan.strip_attributes override
    if let Some(strip) = project_config.scan_strip_attributes {
        resolved.scan_strip_attributes = strip;
    }
    if let Some(dir) = project_config.sync_reports_dir
        && !dir.trim().is_empty()
    {
        resolved.sync_reports_dir = dir;
    }
    if let Some(enabled) = project_config.sync_write_reports {
        resolved.sync_write_reports = enabled;
    }
    if let Some(enabled) = project_config.agent_context_enabled {
        resolved.agent_context_enabled = enabled;
    }
    if let Some(ext) = project_config.agent_context_extension
        && !ext.trim().is_empty()
    {
        resolved.agent_context_extension = ext;
    }
    if let Some(dir) = project_config.agent_logs_dir
        && !dir.trim().is_empty()
    {
        resolved.agent_logs_dir = Some(dir);
    }
    if let Some(instructions) = project_config.agent_instructions {
        resolved.agent_instructions = Some(instructions);
    }
    if let Some(profiles) = project_config.agents {
        for (name, profile) in profiles {
            resolved.agent_profiles_written.insert(name, profile.to_detail());
        }
        resolved.agent_profiles = crate::config::types::resolve_agent_profiles(&resolved.agent_profiles_written);
    }
    if let Some(worktree) = project_config.agent_worktree {
        apply_agent_worktree_override(&mut resolved.agent_worktree, worktree);
    }
    if let Some(merge) = project_config.agent_merge {
        resolved.agent_merge = Some(merge);
    }
    // Overlay project-level branch alias maps (if provided)
    if let Some(m) = project_config.branch_type_aliases
        && !m.is_empty()
    {
        resolved.branch_type_aliases = m.into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect();
    }
    if let Some(m) = project_config.branch_status_aliases
        && !m.is_empty()
    {
        resolved.branch_status_aliases = m.into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect();
    }
    if let Some(m) = project_config.branch_priority_aliases
        && !m.is_empty()
    {
        resolved.branch_priority_aliases = m.into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect();
    }
    if !project_config.remotes.is_empty() {
        resolved.remotes.extend(project_config.remotes);
    }
    // Smart toggles for branch/codeowners remain global/home/env scoped for now.
}

/// `agent.worktree` merges key by key (DEV-905): a layer's section keeps
/// the lower layers' keys it doesn't set, so a home section doesn't drop a
/// repository's `build_root`.
fn merge_agent_worktree(base: &mut crate::config::types::AgentWorktreeConfig, layer: crate::config::types::AgentWorktreeConfig, keys: &LayerKeys) {
    let defaults = crate::config::types::AgentWorktreeConfig::default();
    macro_rules! take {
        ($field:ident) => {
            if keys.has(concat!("agent_worktree_", stringify!($field))) || layer.$field != defaults.$field {
                base.$field = layer.$field;
            }
        };
    }
    take!(enabled);
    take!(dir);
    take!(build_root);
    take!(branch_prefix);
    take!(max_parallel_jobs);
    take!(cleanup_on_done);
    take!(cleanup_on_failure);
    take!(cleanup_on_cancel);
    take!(cleanup_delete_branches);
    take!(cleanup_ignored_files);
    take!(cleanup_paths);
    take!(waiting_run);
}

fn apply_agent_worktree_override(target: &mut crate::config::types::AgentWorktreeConfig, override_config: crate::config::types::AgentWorktreeConfigOverride) {
    if let Some(enabled) = override_config.enabled {
        target.enabled = enabled;
    }
    if let Some(dir) = override_config.dir {
        target.dir = Some(dir);
    }
    if let Some(build_root) = override_config.build_root {
        target.build_root = Some(build_root);
    }
    if let Some(prefix) = override_config.branch_prefix {
        target.branch_prefix = prefix;
    }
    if let Some(max_jobs) = override_config.max_parallel_jobs {
        target.max_parallel_jobs = Some(max_jobs);
    }
    if let Some(cleanup_on_done) = override_config.cleanup_on_done {
        target.cleanup_on_done = cleanup_on_done;
    }
    if let Some(cleanup_on_failure) = override_config.cleanup_on_failure {
        target.cleanup_on_failure = cleanup_on_failure;
    }
    if let Some(cleanup_on_cancel) = override_config.cleanup_on_cancel {
        target.cleanup_on_cancel = cleanup_on_cancel;
    }
    if let Some(cleanup_delete_branches) = override_config.cleanup_delete_branches {
        target.cleanup_delete_branches = cleanup_delete_branches;
    }
    if let Some(cleanup_ignored_files) = override_config.cleanup_ignored_files {
        target.cleanup_ignored_files = cleanup_ignored_files;
    }
    if let Some(cleanup_paths) = override_config.cleanup_paths {
        target.cleanup_paths = cleanup_paths;
    }
    if let Some(waiting_run) = override_config.waiting_run {
        target.waiting_run = waiting_run;
    }
}

/// Invalidate the cached resolved configuration for a specific tasks_dir.
/// Removes both the base entry and all per-project entries for that root.
pub fn invalidate_config_cache_for(tasks_dir: Option<&Path>) {
    let prefix = format!("{}|", cache_root_for(tasks_dir));
    if let Ok(mut guard) = config_cache().write() {
        guard.retain(|key, _| !key.starts_with(&prefix));
    }
}

impl ResolvedConfig {
    pub fn from_global(global: GlobalConfig) -> Self {
        let agent_profiles_written: indexmap::IndexMap<_, _> = global.agents.iter().map(|(k, v)| (k.clone(), v.to_detail())).collect();
        Self {
            server_port: global.server_port,
            server_public_url: global.server_public_url,
            default_project: global.default_project,
            issue_states: global.issue_states,
            issue_done_states: global.issue_done_states,
            issue_types: global.issue_types,
            issue_priorities: global.issue_priorities,
            tags: global.tags,
            tag_properties: global.tag_properties,
            default_assignee: global.default_assignee,
            default_reporter: global.default_reporter,
            default_tags: global.default_tags,
            members: global.members,
            review_reviewers: Vec::new(),
            strict_members: global.strict_members,
            auto_populate_members: global.auto_populate_members,
            auto_set_reporter: global.auto_set_reporter,
            auto_reciprocal_relationships: global.auto_reciprocal_relationships,
            auto_link_mentions: global.auto_link_mentions,
            auto_assign_on_status: global.auto_assign_on_status,
            auto_codeowners_assign: global.auto_codeowners_assign,
            auto_tags_from_path: global.auto_tags_from_path,
            auto_branch_infer_type: global.auto_branch_infer_type,
            auto_branch_infer_status: global.auto_branch_infer_status,
            auto_branch_infer_priority: global.auto_branch_infer_priority,
            default_priority: global.default_priority,
            default_status: global.default_status,
            custom_fields: global.custom_fields,
            custom_field_properties: global.custom_field_properties,
            ui_custom_fields_from: global.ui_custom_fields_from,
            scan_signal_words: global.scan_signal_words,
            scan_strip_attributes: global.scan_strip_attributes,
            scan_ticket_patterns: global.scan_ticket_patterns,
            scan_enable_ticket_words: global.scan_enable_ticket_words,
            scan_enable_mentions: global.scan_enable_mentions,
            sprint_defaults: global.sprints.defaults,
            sprint_notifications: global.sprints.notifications,
            auto_identity: global.auto_identity,
            auto_identity_git: global.auto_identity_git,
            branch_type_aliases: global.branch_type_aliases,
            branch_status_aliases: global.branch_status_aliases,
            branch_priority_aliases: global.branch_priority_aliases,
            attachments_dir: global.attachments_dir,
            attachments_max_upload_mb: global.attachments_max_upload_mb,
            sync_reports_dir: global.sync_reports_dir,
            sync_write_reports: global.sync_write_reports,
            agent_context_enabled: global.agent_context_enabled,
            agent_context_extension: global.agent_context_extension,
            agent_logs_dir: global.agent_logs_dir,
            agent_instructions: global.agent_instructions,
            agent_profiles: crate::config::types::resolve_agent_profiles(&agent_profiles_written),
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
            agent_model_prices: global.agent_model_prices,
            agent_providers: global.agent_providers,
            agent_models: global.agent_models,
            agent_hosts: global.agent_hosts,
            remotes: global.remotes,
            ui: crate::config::types::UiSettings {
                theme: global.ui_theme,
                name: global.ui_name,
                logo: global.ui_logo,
                logo_dark: global.ui_logo_dark,
                icon: global.ui_icon,
                theme_file: global.ui_theme_file,
            },
        }
    }
}
