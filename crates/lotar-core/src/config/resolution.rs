use crate::config::operations::{apply_field_to_global_config, canonicalize_field_name, validate_field_value};
use crate::config::types::*;
use crate::utils::project::{find_project, resolve_project_input};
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

/// What a [`ReadOnce`] has read so far.
#[derive(Default)]
struct Reads {
    scopes: usize,
    keys: HashMap<PathBuf, String>,
    fingerprints: HashMap<(PathBuf, Option<String>), String>,
}

thread_local! {
    static READS: std::cell::RefCell<Reads> = std::cell::RefCell::default();
}

/// While it lives, this thread checks each folder's config files for a
/// change once and answers later lookups from the cache without reading
/// them: a queue overview resolves the configuration several times for each
/// queued ticket, and each lookup read and hashed every config file
/// (DEV-1600). For showing state only; a config written through this process
/// in the scope is still seen. Scopes nest: the outermost one ends it.
#[must_use]
pub struct ReadOnce(std::marker::PhantomData<*const ()>);

pub fn read_once() -> ReadOnce {
    READS.with_borrow_mut(|reads| reads.scopes += 1);
    ReadOnce(std::marker::PhantomData)
}

impl Drop for ReadOnce {
    fn drop(&mut self) {
        READS.with_borrow_mut(|reads| {
            reads.scopes -= 1;
            if reads.scopes == 0 {
                *reads = Reads::default();
            }
        });
    }
}

/// The value a [`ReadOnce`] scope holds, else a new one, kept if a scope is open.
fn once<K: Clone>(key: &K, held: impl Fn(&Reads, &K) -> Option<String>, keep: impl FnOnce(&mut Reads, K, String), read: impl FnOnce() -> String) -> String {
    if let Some(value) = READS.with_borrow(|reads| held(reads, key)) {
        return value;
    }
    let value = read();
    READS.with_borrow_mut(|reads| {
        if reads.scopes > 0 {
            keep(reads, key.clone(), value.clone());
        }
    });
    value
}

/// How often the config files were read to check them for a change, for
/// tests of what reads them (DEV-1600).
#[cfg(any(test, feature = "test-support"))]
pub static FINGERPRINT_READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How often a merged configuration was validated, for tests of what makes
/// it again (DEV-1600).
#[cfg(any(test, feature = "test-support"))]
pub static VALIDATIONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Fingerprint of every file the resolution chain reads.
fn config_fingerprint(tasks_dir: Option<&Path>, project: Option<&str>) -> String {
    let Some(dir) = tasks_dir else {
        return read_config_fingerprint(None, project);
    };
    let key = (dir.to_path_buf(), project.map(str::to_string));
    once(
        &key,
        |reads, key| reads.fingerprints.get(key).cloned(),
        |reads, key, value| drop(reads.fingerprints.insert(key, value)),
        || read_config_fingerprint(tasks_dir, project),
    )
}

fn read_config_fingerprint(tasks_dir: Option<&Path>, project: Option<&str>) -> String {
    #[cfg(any(test, feature = "test-support"))]
    FINGERPRINT_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
    /// The default project as given: a prefix or a full name, which only a
    /// tasks directory can resolve (DEV-1701).
    project_name: Option<String>,
}

fn config_cache() -> &'static RwLock<HashMap<String, CachedConfig>> {
    CONFIG_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn cli_override_state() -> &'static RwLock<Option<CliOverrideLayer>> {
    CLI_OVERRIDE_LAYER.get_or_init(|| RwLock::new(None))
}

fn cache_key_for(tasks_dir: Option<&Path>) -> String {
    let Some(dir) = tasks_dir else {
        return read_cache_key(None);
    };
    once(&dir.to_path_buf(), |reads, key| reads.keys.get(key).cloned(), |reads, key, value| drop(reads.keys.insert(key, value)), || read_cache_key(tasks_dir))
}

fn read_cache_key(tasks_dir: Option<&Path>) -> String {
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
    // The cache key names the `--config` values: a scope of this thread makes it again.
    READS.with_borrow_mut(|reads| {
        reads.keys.clear();
        reads.fingerprints.clear();
    });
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

/// Set the `--config` layer. No tasks directory is known yet, so a default
/// project is checked later, by [`check_cli_default_project`].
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
        // Other processes must find it too, so nothing reads it from here (DEV-1706).
        if canonical == "instance" {
            return Err(ConfigError::ParseError(
                "'instance' counts only in the tasks folder's own config.yml: set it with lotar config set instance <path> --global".to_string(),
            ));
        }
        if let Some(existing) = normalized.get(&canonical)
            && existing != raw_value.trim()
        {
            return Err(ConfigError::ParseError(format!("Conflicting values for config override '{}': '{}' vs '{}'", canonical, existing, raw_value.trim())));
        }
        if canonical == "default_project" && raw_value.trim().is_empty() {
            return Err(ConfigError::ParseError("Project name cannot be empty".to_string()));
        }
        normalized.insert(canonical, raw_value.trim().to_string());
    }

    let mut overlay = GlobalConfig::default();
    for (key, value) in &normalized {
        if key != "default_project" {
            validate_field_value(key, value)?;
        }
        apply_field_to_global_config(&mut overlay, key, value)?;
    }

    let signature = normalized.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("|");

    // Presence-aware port provenance: the normalized map key is the
    // authority (already validated by validate_field_value above), so a
    // `--config server.port=8080` equal to the built-in default stays
    // distinguishable from "not requested".
    let port_override = normalized.get("server_port").and_then(|value| value.parse::<u16>().ok());

    let keys = LayerKeys::from_fields(normalized.keys().cloned());
    let project_name = normalized.remove("default_project");
    set_cli_override_layer(Some(CliOverrideLayer { config: overlay, keys, signature, port_override, project_name }));

    Ok(())
}

/// The default project `--config` gives must name an existing project or be
/// usable as a prefix.
pub fn check_cli_default_project(tasks_dir: &Path) -> Result<(), ConfigError> {
    match active_cli_project_name() {
        Some(name) if find_project(&name, tasks_dir).is_none() => validate_field_value("default_project", &name),
        _ => Ok(()),
    }
}

/// The default project as `--config` gives it: a prefix or a full name.
pub fn active_cli_project_name() -> Option<String> {
    active_cli_override_layer().and_then(|layer| layer.project_name)
}

/// The default project as `--config`, else the environment, gives it, when
/// that is what makes `prefix` the default project.
pub fn override_project_name_for(prefix: &str, tasks_dir: &Path) -> Option<String> {
    active_cli_project_name().or_else(crate::config::env_overrides::env_project_name).filter(|name| resolve_project_input(name, tasks_dir) == prefix)
}

/// Put the `--config` layer on top. In a workspace, its default project is the
/// one `--project` finds there, never another that shares the generated prefix.
pub fn apply_cli_overrides(resolved: &mut ResolvedConfig, tasks_dir: Option<&Path>) {
    if let Some(mut layer) = active_cli_override_layer() {
        if let (Some(name), Some(tasks_dir)) = (&layer.project_name, tasks_dir) {
            layer.config.default_project = resolve_project_input(name, tasks_dir);
        }
        overlay_global_into_resolved_with(resolved, layer.config, &layer.keys);
        // server_port is applied by presence, not by differs-from-default:
        // the merge-by-value overlay would silently drop an explicit
        // `--config server.port=8080` over a lower layer's 9999.
        if let Some(port) = layer.port_override {
            resolved.server_port = port;
        }
    }
}

/// The active `--config` layer: its values and the fields it sets.
pub(crate) fn active_cli_layer() -> Option<(GlobalConfig, LayerKeys)> {
    active_cli_override_layer().map(|layer| (layer.config, layer.keys))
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
    apply_cli_overrides(&mut resolved, None);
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
    apply_cli_overrides(&mut resolved, None);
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

/// A registered section's values that can't work (DEV-901, DEV-1369) fail
/// the config load.
pub fn validate_resolved_section(config: &ResolvedConfig) -> Result<(), ConfigError> {
    #[cfg(any(test, feature = "test-support"))]
    VALIDATIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    crate::config::section::validate_load(&config.agent_section).map_err(ConfigError::PolicyError)
}

pub fn load_and_merge_configs(tasks_dir: Option<&Path>) -> Result<ResolvedConfig, ConfigError> {
    // Fast path: return from cache if the config files are unchanged. Entries
    // were validated when inserted, and the key names the environment and
    // `--config` layers: validating each hit again took most of a long
    // queue's overview (DEV-1600).
    let key = cache_key_for(tasks_dir);
    let fingerprint = config_fingerprint(tasks_dir, None);
    if let Ok(guard) = config_cache().read()
        && let Some(cached) = guard.get(&key)
        && cached.fingerprint == fingerprint
    {
        return Ok(cached.resolved.clone());
    }

    let resolved = load_merged_global_chain(tasks_dir);

    // DEV-21 read-time enforcement: a hand-edited explicit done policy that
    // is empty or references unknown statuses fails closed here (show,
    // inspect, and every runtime classification) instead of silently
    // classifying nothing as terminal. Repair flows through the full
    // candidate pipeline, which loads raw configs and revalidates.
    validate_effective_done_policy(&resolved)?;
    validate_resolved_section(&resolved)?;
    if let Ok(mut guard) = config_cache().write() {
        guard.insert(key, CachedConfig { resolved: resolved.clone(), fingerprint });
    }
    Ok(resolved)
}

/// The config files of `root` merged over the defaults, below env and CLI:
/// repository over home, and for a folder an instance serves repository over
/// instance over home (DEV-1031). Repository and instance files' values of
/// the section's user-only fields (`agent.hosts`, DEV-901) are dropped. A
/// file that doesn't load is skipped with a warning (DEV-2035).
fn file_layers(root: &Path) -> GlobalConfig {
    let mut config = GlobalConfig::default();
    let home_lowest = crate::config::instance::home_lowest(root);
    let load_home = || crate::config::persistence::load_home_config();

    // Home config (~/.lotar): below the instance and the repository in a served folder
    if home_lowest && let Ok(home_config) = load_home() {
        merge_global_config_with(&mut config, home_config, &home_layer_keys());
    }

    // Instance config: the hub's `.tasks/config.yml`, for a folder it serves from another folder
    match crate::config::instance::layer_config(root) {
        Some(Ok(mut instance_config)) => {
            // As for the repository's config below: hosts are the user's.
            let keys = without_user_only(&mut instance_config, crate::config::instance::layer_keys(root));
            merge_global_config_with(&mut config, instance_config, &keys);
        }
        Some(Err(err)) => {
            let folder = crate::config::instance::layer_root(root).unwrap_or_default();
            crate::config::persistence::warn_ignored_config("Instance config", &crate::utils::paths::global_config_path(&folder), &err);
        }
        None => {}
    }

    // Global config (.tasks/config.yml or custom dir)
    let global_path = crate::utils::paths::global_config_path(root);
    match crate::config::persistence::load_global_config(Some(root)) {
        Ok(mut global_config) => {
            // A host's ssh target and wake command are the user's to set (DEV-901).
            // Over home and instance, a value the repository sets wins even when it is the default.
            let keys = if home_lowest { LayerKeys::from_file(&global_path) } else { LayerKeys::default() };
            let keys = without_user_only(&mut global_config, keys);
            merge_global_config_with(&mut config, global_config, &keys);
        }
        Err(err) => crate::config::persistence::warn_ignored_config("Global config", &global_path, &err),
    }

    // Home config (~/.lotar) - above the repository's, outside a served folder
    if !home_lowest && let Ok(home_config) = load_home() {
        merge_global_config_with(&mut config, home_config, &home_layer_keys());
    }
    config
}

/// `config` and its `keys` without the section's user-only fields, for a
/// repository or instance file.
fn without_user_only(config: &mut GlobalConfig, keys: LayerKeys) -> LayerKeys {
    let fields = crate::config::section::section_list(|section| section.user_only_fields());
    config.agent_section.reset_fields(fields);
    fields.iter().fold(keys, |keys, field| keys.without(field))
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
    let env_snapshot = crate::config::env_overrides::capture_env_override_snapshot_in(&root);
    let env_keys = env_layer_keys(&env_snapshot);
    merge_global_config_with(&mut config, env_snapshot.global, &env_keys);

    let mut resolved = ResolvedConfig::from_global(config);
    apply_cli_overrides(&mut resolved, Some(&root));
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

/// `default.project` of the merged chain, empty when no layer sets it. Not
/// validated: a config with another invalid setting still names its project.
pub(crate) fn merged_default_project(tasks_dir: &Path) -> String {
    load_merged_global_chain(Some(tasks_dir)).default_project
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
    apply_cli_overrides(&mut resolved, None);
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
    // A parse error names the file itself; a read error needs `place`.
    let check = |result: Result<_, ConfigError>, what: &str, place: &str| match result {
        Ok(_) | Err(ConfigError::FileNotFound(_)) => Ok(()),
        Err(ConfigError::ParseError(detail)) => Err(ConfigError::ParseError(format!("Invalid {what}: {detail}"))),
        Err(ConfigError::Io(err)) => {
            let detail = format!("Can't read {what}{place}: {err}. Rerun outside the agent's sandbox or fix the file's permissions");
            Err(ConfigError::Io(std::io::Error::new(err.kind(), detail)))
        }
        Err(err) => Err(ConfigError::ParseError(format!("Invalid {what}: {err}"))),
    };
    check(crate::config::persistence::load_global_config(Some(tasks_dir)), "global config", " (.tasks/config.yml)")?;
    if let Some(instance) = crate::config::instance::layer_config(tasks_dir) {
        check(instance, "instance config", "")?;
    }
    if crate::config::persistence::home_config_honored() {
        check(crate::config::persistence::load_home_config(), "home config", " (~/.lotar)")?;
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
        let Ok(value) = crate::utils::yaml::from_str::<serde_yaml_ng::Value>(&content) else {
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
    /// when any of their flat sub-fields is (a section's keyed fields).
    pub fn has(&self, field: &str) -> bool {
        if self.0.contains(field) {
            return true;
        }
        keyed_path(field).is_some() && self.0.iter().any(|key| key.strip_prefix(field).is_some_and(|rest| rest.starts_with('_')))
    }
}

/// The dotted path of a section field whose keys a layer sets one by one.
fn keyed_path(flat: &str) -> Option<&'static str> {
    let section = crate::config::section::section()?;
    section.keyed_fields().iter().find(|(field, _)| *field == flat).map(|(_, path)| *path)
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
            if let Some(path) = keyed_path(flat) {
                collect_layer_keys(child, path, keys);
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

/// Whether any layer sets `default.priority`, also to the built-in value: a
/// resolved config holds one either way (DEV-1978).
pub fn default_priority_is_set(tasks_dir: &Path, project: Option<&str>) -> bool {
    const FIELD: &str = "default_priority";
    let in_project = || {
        let config = crate::config::persistence::load_project_config_from_dir(project?, tasks_dir).ok()?;
        config.default_priority
    };
    LayerKeys::from_file(&crate::utils::paths::global_config_path(tasks_dir)).has(FIELD)
        || in_project().is_some()
        || home_layer_keys().has(FIELD)
        || crate::config::instance::layer_keys(tasks_dir).has(FIELD)
        || env_layer_keys(&crate::config::env_overrides::capture_env_override_snapshot_in(tasks_dir)).has(FIELD)
        || active_cli_layer().is_some_and(|(_, keys)| keys.has(FIELD))
}

/// How a layer's field replaces the value below it (DEV-1211): one rule per
/// kind of field, so a new field is one name in a list, not a hand-written
/// `if` in each merge. `$layer` is moved from field by field.
macro_rules! take_fields {
    // A global layer's value wins when the layer set the key (`LayerKeys`)
    // or it differs from the built-in default (DEV-265).
    (set_or_changed $target:ident <- $layer:ident, $keys:ident, $defaults:ident: $($field:ident),+ $(,)?) => {$(
        if $keys.has(stringify!($field)) || $layer.$field != $defaults.$field {
            $target.$field = $layer.$field;
        }
    )+};
    // The same for list fields, comparing their values.
    (set_or_changed_values $target:ident <- $layer:ident, $keys:ident, $defaults:ident: $($field:ident),+ $(,)?) => {$(
        if $keys.has(stringify!($field)) || $layer.$field.values != $defaults.$field.values {
            $target.$field = $layer.$field;
        }
    )+};
    // An optional value wins when present; absence keeps the value below.
    (present $target:ident <- $layer:ident: $($field:ident),+ $(,)?) => {$(
        if $layer.$field.is_some() {
            $target.$field = $layer.$field;
        }
    )+};
    // A list or map wins whole when not empty.
    (non_empty $target:ident <- $layer:ident: $($field:ident),+ $(,)?) => {$(
        if !$layer.$field.is_empty() {
            $target.$field = $layer.$field;
        }
    )+};
    // A map merges per entry: the layer wins for the entries it names.
    (extend $target:ident <- $layer:ident: $($field:ident),+ $(,)?) => {$(
        $target.$field.extend($layer.$field);
    )+};
    // A project layer's `Some` wins (`ProjectConfig` fields are all optional).
    (some $target:ident <- $layer:ident: $($field:ident),+ $(,)?) => {$(
        if let Some(value) = $layer.$field {
            $target.$field = value;
        }
    )+};
    // A project layer's map merges per entry over the one below.
    (some_extend $target:ident <- $layer:ident: $($field:ident),+ $(,)?) => {$(
        if let Some(entries) = $layer.$field {
            $target.$field.extend(entries);
        }
    )+};
    // A project layer's text wins unless blank.
    (some_non_blank $target:ident <- $layer:ident: $($field:ident),+ $(,)?) => {$(
        if let Some(text) = $layer.$field
            && !text.trim().is_empty()
        {
            $target.$field = text.into();
        }
    )+};
    // A project layer's branch alias map wins whole unless empty, its tokens lowercased.
    (some_lowercase_keys $target:ident <- $layer:ident: $($field:ident),+ $(,)?) => {$(
        if let Some(map) = $layer.$field
            && !map.is_empty()
        {
            $target.$field = map.into_iter().map(|(token, value)| (token.to_lowercase(), value)).collect();
        }
    )+};
}

/// The global-layer fields both [`merge_global_config_with`] and
/// [`overlay_global_into_resolved_with`] merge the same way into a field of
/// the same name. The fields whose target differs (`ui_*`, `sprints`,
/// `auth_profiles`, the section) each merge does itself.
macro_rules! merge_global_layer {
    ($target:ident <- $layer:ident, $keys:ident, $defaults:ident) => {
        take_fields!(set_or_changed $target <- $layer, $keys, $defaults:
            server_port, default_project, strict_members, auto_populate_members, auto_set_reporter,
            auto_reciprocal_relationships, auto_link_mentions, auto_assign_on_status, auto_codeowners_assign,
            auto_tags_from_path, auto_branch_infer_type, auto_branch_infer_status, auto_branch_infer_priority,
            auto_identity, auto_identity_git, default_priority, default_status, ui_custom_fields_from,
            attachments_dir, attachments_max_upload_mb, sync_reports_dir, sync_write_reports,
            scan_signal_words, scan_strip_attributes, scan_enable_ticket_words, scan_enable_mentions,
        );
        take_fields!(set_or_changed_values $target <- $layer, $keys, $defaults: issue_states, issue_types, issue_priorities, tags, custom_fields);
        // issue.done_states is presence-based: an explicit override wins even
        // when it equals the base value, and absence keeps the base setting.
        take_fields!(present $target <- $layer:
            issue_done_states, issue_waiting_states, issue_blocked_states, issue_work_states, issue_merging_states, issue_review_states, issue_wont_do_states, issue_bug_types, review_states, notifications_waiting_filter, default_assignee, default_reporter, server_public_url, scan_ticket_patterns,
        );
        take_fields!(non_empty $target <- $layer: default_tags, members, branch_type_aliases, branch_status_aliases, branch_priority_aliases);
        // Tag and field properties and remotes merge per entry.
        take_fields!(extend $target <- $layer: tag_properties, custom_field_properties, remotes);
    };
}

/// The `sprints` section merges key by key: a layer that sets one key leaves
/// the others to the layers below (DEV-1703).
fn merge_sprints(defaults: &mut SprintDefaultsConfig, notifications: &mut SprintNotificationsConfig, layer: SprintConfig, keys: &LayerKeys) {
    let built_in = SprintConfig::default();
    macro_rules! take {
        ($($target:ident.$field:ident: $flat:literal),+ $(,)?) => {$(
            if keys.has($flat) || layer.$target.$field != built_in.$target.$field {
                $target.$field = layer.$target.$field;
            }
        )+};
    }
    take!(
        defaults.capacity_points: "sprints_defaults_capacity_points",
        defaults.capacity_hours: "sprints_defaults_capacity_hours",
        defaults.length: "sprints_defaults_length",
        defaults.overdue_after: "sprints_defaults_overdue_after",
        notifications.enabled: "sprints_notifications_enabled",
    );
}

/// Merge a lower-precedence-aware layer: a field is taken from
/// `override_config` when it differs from the built-in default.
pub fn merge_global_config(base: &mut GlobalConfig, override_config: GlobalConfig) {
    merge_global_config_with(base, override_config, &LayerKeys::default());
}

/// Like [`merge_global_config`], but a field the layer explicitly set
/// (listed in `keys`) wins even when it equals the built-in default
/// (DEV-265: `LOTAR_AUTO_SET_REPORTER=true` over a global `false`).
pub fn merge_global_config_with(base: &mut GlobalConfig, layer: GlobalConfig, keys: &LayerKeys) {
    let defaults = GlobalConfig::default();
    crate::config::section::merge_global(&mut base.agent_section, &layer.agent_section, keys);
    take_fields!(present base <- layer: ui_theme, ui_name, ui_logo, ui_logo_dark, ui_icon, ui_theme_file);
    merge_sprints(&mut base.sprints.defaults, &mut base.sprints.notifications, layer.sprints, keys);
    take_fields!(extend base <- layer: auth_profiles);
    merge_global_layer!(base <- layer, keys, defaults);
}

/// Overlay fields from a GlobalConfig onto a ResolvedConfig using the same
/// override semantics as [`merge_global_config_with`]: non-default values win,
/// and so do the fields listed in `keys`. This is used when applying
/// higher-priority scopes (home, env) after project-specific values.
pub fn overlay_global_into_resolved_with(resolved: &mut ResolvedConfig, layer: GlobalConfig, keys: &LayerKeys) {
    let defaults = GlobalConfig::default();
    let ui = &mut resolved.ui;
    let ui_layer = crate::config::types::UiSettings {
        theme: layer.ui_theme,
        name: layer.ui_name,
        logo: layer.ui_logo,
        logo_dark: layer.ui_logo_dark,
        icon: layer.ui_icon,
        theme_file: layer.ui_theme_file,
    };
    take_fields!(present ui <- ui_layer: theme, name, logo, logo_dark, icon, theme_file);
    merge_sprints(&mut resolved.sprint_defaults, &mut resolved.sprint_notifications, layer.sprints, keys);
    crate::config::section::overlay_resolved(&mut resolved.agent_section, &layer.agent_section, keys);
    merge_global_layer!(resolved <- layer, keys, defaults);
}

/// What the config files alone say: defaults -> global -> home, in a served
/// folder defaults -> home -> instance -> global, and the project's over them.
fn resolve_file_layers(tasks_dir: &Path, project_config: ProjectConfig) -> ResolvedConfig {
    let mut resolved = ResolvedConfig::from_global(file_layers(tasks_dir));
    apply_project_config_overrides(&mut resolved, project_config);
    resolved
}

/// Takes the defaults of a new ticket that the caller's job may not choose
/// from the config files, without its variables and `--config` (DEV-2521).
/// The allowed values come along: the first is the default where none is set.
pub fn pin_guarded_defaults(config: &mut ResolvedConfig, tasks_dir: &Path, project: &str) -> Result<(), ConfigError> {
    use crate::utils::job_identity::pins_default;
    if !["status", "priority", "type", "assignee", "tags"].into_iter().any(pins_default) {
        return Ok(());
    }
    let files = resolve_file_layers(tasks_dir, crate::config::persistence::load_project_config_from_dir(project, tasks_dir)?);
    if pins_default("status") {
        config.default_status = files.default_status;
        config.issue_states = files.issue_states;
    }
    if pins_default("priority") {
        config.default_priority = files.default_priority;
        config.issue_priorities = files.issue_priorities;
    }
    if pins_default("type") {
        config.issue_types = files.issue_types;
    }
    if pins_default("assignee") {
        config.default_assignee = files.default_assignee;
    }
    if pins_default("tags") {
        config.default_tags = files.default_tags;
    }
    Ok(())
}

/// What a project with `project_config`, saved or not yet, resolves to in
/// `tasks_dir`. Neither validated nor cached.
pub fn resolve_project_layers(tasks_dir: &Path, project_config: ProjectConfig) -> ResolvedConfig {
    // Precedence: CLI > env > project > home > global > defaults (in a served
    // folder: project > global > instance > home). Env names
    // the current process (an agent job, CI), so it outranks the shared
    // project file (DEV-404).

    // 1) and 2) The config files
    let mut resolved = resolve_file_layers(tasks_dir, project_config);

    // 3) Overlay environment variables (higher than project/home/global)
    let env_snapshot = crate::config::env_overrides::capture_env_override_snapshot_in(tasks_dir);
    let env_keys = env_layer_keys(&env_snapshot);
    overlay_global_into_resolved_with(&mut resolved, env_snapshot.global, &env_keys);
    apply_cli_overrides(&mut resolved, Some(tasks_dir));
    resolved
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
        return Ok(cached.resolved.clone());
    }

    let project_config = crate::config::persistence::load_project_config_from_dir(project_name, tasks_dir)?;
    let resolved = resolve_project_layers(tasks_dir, project_config);

    // DEV-21 read-time enforcement for the project-resolved chain (show/
    // inspect effective views use this path directly). Invalid explicit
    // policies fail closed instead of caching an unclassifiable policy.
    validate_effective_done_policy(&resolved)?;
    validate_resolved_section(&resolved)?;

    if let Ok(mut guard) = config_cache().write() {
        // Hard cap: bounded memory even if many legitimate projects are queried.
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(cache_key, CachedConfig { resolved: resolved.clone(), fingerprint });
    }
    Ok(resolved)
}

/// The upload limit a merged config uses: the built-in one when a config file
/// holds a number the setting doesn't accept, never unlimited (DEV-2461).
fn effective_upload_limit(configured: i64) -> i64 {
    if crate::config::field_kinds::is_upload_limit(configured) { configured } else { GlobalConfig::default().attachments_max_upload_mb }
}

pub(crate) fn apply_project_config_overrides(resolved: &mut ResolvedConfig, project: ProjectConfig) {
    take_fields!(some resolved <- project:
        issue_states, issue_types, issue_priorities, tags, default_tags, members, strict_members,
        auto_populate_members, auto_set_reporter, auto_reciprocal_relationships, auto_link_mentions,
        auto_assign_on_status, auto_codeowners_assign, auto_tags_from_path, auto_branch_infer_type,
        auto_branch_infer_status, auto_branch_infer_priority, auto_identity, auto_identity_git, default_priority,
        custom_fields, ui_custom_fields_from, attachments_dir, attachments_max_upload_mb, scan_signal_words,
        scan_enable_ticket_words, scan_enable_mentions, scan_strip_attributes, sync_write_reports,
    );
    // An omitted project issue.done_states inherits the effective explicit
    // global list; Some(...) overrides it, including an explicit pin that
    // happens to equal the global value.
    take_fields!(present resolved <- project:
        issue_done_states, issue_waiting_states, issue_blocked_states, issue_work_states, issue_merging_states, issue_review_states, issue_wont_do_states, issue_bug_types, review_states, notifications_waiting_filter, default_assignee, default_reporter, default_status, scan_ticket_patterns,
    );
    take_fields!(some_extend resolved <- project: tag_properties, custom_field_properties);
    take_fields!(some_non_blank resolved <- project: sync_reports_dir);
    take_fields!(some_lowercase_keys resolved <- project: branch_type_aliases, branch_status_aliases, branch_priority_aliases);
    take_fields!(extend resolved <- project: remotes);
    // Never inherit review authority, and fail closed for invalid programmatic overrides.
    resolved.review_reviewers =
        project.review_reviewers.as_deref().and_then(|values| crate::config::types::normalize_review_reviewers(values).ok()).unwrap_or_default();
    crate::config::section::apply_project(&mut resolved.agent_section, &project.agent_section);
    resolved.attachments_max_upload_mb = effective_upload_limit(resolved.attachments_max_upload_mb);
}

/// Invalidate the cached resolved configuration for a specific tasks_dir.
/// Removes both the base entry and all per-project entries for that root.
pub fn invalidate_config_cache_for(tasks_dir: Option<&Path>) {
    let prefix = format!("{}|", cache_root_for(tasks_dir));
    if let Ok(mut guard) = config_cache().write() {
        guard.retain(|key, _| !key.starts_with(&prefix));
    }
    // A scope of this thread reads the written files again.
    READS.with_borrow_mut(|reads| reads.fingerprints.clear());
}

impl ResolvedConfig {
    pub fn from_global(global: GlobalConfig) -> Self {
        Self {
            server_port: global.server_port,
            server_public_url: global.server_public_url,
            default_project: global.default_project,
            issue_states: global.issue_states,
            issue_done_states: global.issue_done_states,
            issue_waiting_states: global.issue_waiting_states,
            issue_blocked_states: global.issue_blocked_states,
            issue_work_states: global.issue_work_states,
            issue_merging_states: global.issue_merging_states,
            issue_review_states: global.issue_review_states,
            issue_wont_do_states: global.issue_wont_do_states,
            issue_types: global.issue_types,
            issue_bug_types: global.issue_bug_types,
            review_states: global.review_states,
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
            notifications_waiting_filter: global.notifications_waiting_filter,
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
            attachments_max_upload_mb: effective_upload_limit(global.attachments_max_upload_mb),
            sync_reports_dir: global.sync_reports_dir,
            sync_write_reports: global.sync_write_reports,
            agent_section: crate::config::section::ResolvedSection::from_global(&global.agent_section),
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

#[cfg(any(test, feature = "test-support"))]
#[path = "merge_golden_tests.rs"]
pub(crate) mod merge_golden_tests;
