use crate::config::env_overrides::capture_env_override_snapshot;
use crate::config::fields::{ConfigFieldMeta, lookup};
use crate::config::resolution::LayerKeys;
use crate::config::types::{GlobalConfig, ProjectConfig, ResolvedConfig};
use serde_yaml_ng::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug)]
pub struct ConfigSourceEntry {
    pub path: &'static str,
    pub label_key: &'static str,
    pub inspect_key: &'static str,
}

static CONFIG_SOURCE_ENTRIES: LazyLock<Vec<ConfigSourceEntry>> = LazyLock::new(|| {
    crate::config::fields::CONFIG_FIELDS
        .iter()
        .filter_map(|meta| meta.source.map(|(path, label_key)| ConfigSourceEntry { path, label_key, inspect_key: meta.flat }))
        .collect()
});

/// Fields with a `config inspect` source label, derived from the field catalog.
pub fn config_source_entries() -> &'static [ConfigSourceEntry] {
    &CONFIG_SOURCE_ENTRIES
}

pub fn populate_source_labels<F>(labels: &mut HashMap<String, String>, mut resolver: F)
where
    F: FnMut(&ConfigSourceEntry) -> String,
{
    for entry in config_source_entries() {
        labels.insert(entry.path.to_string(), resolver(entry));
    }
}

fn scope_for_global_value<T>(
    resolved_value: &T,
    home_value: Option<&T>,
    global_value: Option<&T>,
    instance_value: Option<&T>,
    default_value: &T,
    home_lowest: bool,
) -> &'static str
where
    T: PartialEq,
{
    if !home_lowest && home_value.is_some_and(|value| value == resolved_value) {
        return "home";
    }

    if global_value.is_some_and(|value| value == resolved_value && value != default_value) {
        return "global";
    }

    if instance_value.is_some_and(|value| value == resolved_value && value != default_value) {
        return "instance";
    }

    // In a served folder, home ranks below the repository and the instance (DEV-1031).
    if home_lowest && home_value.is_some_and(|value| value == resolved_value) {
        return "home";
    }

    "default"
}

struct GlobalScopeContext<'a> {
    base_config: &'a ResolvedConfig,
    layers: Layers<'a>,
    env_resolved: &'a ResolvedConfig,
    env_applied: &'a HashSet<&'static str>,
    global_port_explicit: bool,
    keys: FileKeys,
}

/// The keys each config file sets.
#[derive(Default)]
struct FileKeys {
    home: LayerKeys,
    /// Keys the folder's own config file sets.
    global: LayerKeys,
    instance: LayerKeys,
    /// The folder's path is known: those key sets are read.
    read: bool,
}

impl FileKeys {
    fn read(layers: Layers<'_>) -> Self {
        let home = if layers.home.is_some() { crate::config::resolution::home_layer_keys() } else { LayerKeys::default() };
        let global = layers
            .tasks_dir
            .filter(|_| layers.global.is_some())
            .map(|root| LayerKeys::from_file(&crate::utils::paths::global_config_path(root)))
            .unwrap_or_default();
        let instance = layers.tasks_dir.filter(|_| layers.instance.is_some()).map(crate::config::instance::layer_keys).unwrap_or_default();
        Self { home, global, instance, read: layers.tasks_dir.is_some() }
    }
}

/// The configs a label compares, serialized so each field is read by its
/// table row (DEV-1510).
struct LayerValues {
    resolved: Value,
    env: Value,
    defaults: Value,
    home: Option<Value>,
    global: Option<Value>,
    instance: Option<Value>,
}

impl LayerValues {
    fn new(context: &GlobalScopeContext<'_>) -> Self {
        let layer = |cfg: &Option<GlobalConfig>| cfg.as_ref().map(to_value);
        Self {
            resolved: resolved_value(context.base_config),
            env: resolved_value(context.env_resolved),
            defaults: to_value(&GlobalConfig::default()),
            home: layer(context.layers.home),
            global: layer(context.layers.global),
            instance: layer(context.layers.instance),
        }
    }
}

fn to_value(cfg: &impl serde::Serialize) -> Value {
    serde_yaml_ng::to_value(cfg).unwrap_or(Value::Null)
}

/// A resolved config laid out like a global one: the sprint settings sit
/// under `sprints` there.
fn resolved_value(resolved: &ResolvedConfig) -> Value {
    let mut value = to_value(resolved);
    if let Value::Mapping(map) = &mut value {
        let mut sprints = serde_yaml_ng::Mapping::new();
        for (from, to) in [("sprint_defaults", "defaults"), ("sprint_notifications", "notifications")] {
            if let Some(section) = map.remove(from) {
                sprints.insert(Value::String(to.into()), section);
            }
        }
        map.insert(Value::String("sprints".into()), Value::Mapping(sprints));
    }
    value
}

/// Env set the field, and its value is the one in effect.
fn env_sets(context: &GlobalScopeContext<'_>, values: &LayerValues, resolved: &Value, meta: &ConfigFieldMeta, label_key: &str) -> bool {
    context.env_applied.contains(label_key) && meta.value_in(resolved) == meta.value_in(&values.env)
}

/// The config files a value can come from below env and CLI.
#[derive(Clone, Copy)]
pub struct Layers<'a> {
    pub global: &'a Option<GlobalConfig>,
    pub home: &'a Option<GlobalConfig>,
    /// The instance's config, for a folder an instance serves (DEV-1031).
    pub instance: &'a Option<GlobalConfig>,
    /// Home ranks below the repository and the instance: the folder is served.
    pub home_lowest: bool,
    /// The tasks folder, to credit the agent gates to the file that sets them
    /// (DEV-1303); without it, they are credited by value.
    pub tasks_dir: Option<&'a std::path::Path>,
}

pub fn build_global_source_labels(resolved: &ResolvedConfig, global_cfg: &Option<GlobalConfig>, home_cfg: &Option<GlobalConfig>) -> HashMap<String, String> {
    build_global_source_labels_with_port(resolved, Layers { global: global_cfg, home: home_cfg, instance: &None, home_lowest: false, tasks_dir: None }, false)
}

/// Like [`build_global_source_labels`], with the global config FILE's
/// explicit `server.port` presence supplied by the caller so an explicit
/// request for the built-in default port is credited to `global` instead of
/// being mislabeled `default` (which would contradict fallback eligibility).
pub fn build_global_source_labels_with_port(resolved: &ResolvedConfig, layers: Layers<'_>, global_port_explicit: bool) -> HashMap<String, String> {
    let snapshot = capture_env_override_snapshot();
    let keys = FileKeys::read(layers);
    global_labels(&GlobalScopeContext {
        base_config: resolved,
        layers,
        env_resolved: &snapshot.resolved,
        env_applied: snapshot.applied_keys(),
        global_port_explicit,
        keys,
    })
}

fn global_labels(context: &GlobalScopeContext<'_>) -> HashMap<String, String> {
    let values = LayerValues::new(context);
    let mut labels = HashMap::new();
    populate_source_labels(&mut labels, |entry| global_label(context, &values, entry).to_string());
    // Profiles merge by name: each is credited to the file that defines it (DEV-1303).
    for name in context.base_config.agent_profiles_written.keys() {
        labels.insert(format!("agents.{name}"), agent_profile_label(name, context.layers).to_string());
    }
    insert_model_labels(&mut labels, context.base_config, context.layers);
    labels
}

/// The global-scope file that defines the profile `name`.
fn agent_profile_label(name: &str, layers: Layers<'_>) -> &'static str {
    defining_layer(layers, |cfg| cfg.agents.contains_key(name))
}

/// `agent.models.<name>`: the file that defines the name, or `env
/// LOTAR_MODEL_<NAME>` when that variable overrides it (DEV-1368). Global
/// and project scope label them alike: the names are global only.
fn insert_model_labels(labels: &mut HashMap<String, String>, resolved: &ResolvedConfig, layers: Layers<'_>) {
    for name in resolved.agent_models.keys() {
        let label = match crate::config::types::model_env_override(name) {
            Some((var, _)) => format!("env {var}"),
            None => defining_layer(layers, |cfg| cfg.agent_models.contains_key(name)).to_string(),
        };
        labels.insert(format!("agent.models.{name}"), label);
    }
}

/// The file that defines a by-name entry `defines` looks for.
fn defining_layer(layers: Layers<'_>, defines: impl Fn(&GlobalConfig) -> bool) -> &'static str {
    let defines = |cfg: &Option<GlobalConfig>| cfg.as_ref().is_some_and(&defines);
    if !layers.home_lowest && defines(layers.home) {
        "home"
    } else if defines(layers.global) {
        "global"
    } else if defines(layers.instance) {
        "instance"
    } else if defines(layers.home) {
        "home"
    } else {
        "default"
    }
}

pub fn build_project_source_labels(
    resolved_project: &ResolvedConfig,
    base_config: &ResolvedConfig,
    project_cfg: Option<&ProjectConfig>,
    global_cfg: &Option<GlobalConfig>,
    home_cfg: &Option<GlobalConfig>,
) -> HashMap<String, String> {
    build_project_source_labels_with_port(
        resolved_project,
        base_config,
        project_cfg,
        Layers { global: global_cfg, home: home_cfg, instance: &None, home_lowest: false, tasks_dir: None },
        false,
    )
}

/// Like [`build_project_source_labels`], with global-file `server.port`
/// presence supplied by the caller (see
/// [`build_global_source_labels_with_port`]).
pub fn build_project_source_labels_with_port(
    resolved_project: &ResolvedConfig,
    base_config: &ResolvedConfig,
    project_cfg: Option<&ProjectConfig>,
    layers: Layers<'_>,
    global_port_explicit: bool,
) -> HashMap<String, String> {
    let snapshot = capture_env_override_snapshot();
    let keys = FileKeys::read(layers);
    let context =
        GlobalScopeContext { base_config, layers, env_resolved: &snapshot.resolved, env_applied: snapshot.applied_keys(), global_port_explicit, keys };
    project_labels(resolved_project, project_cfg, &context)
}

fn project_labels(resolved_project: &ResolvedConfig, project_cfg: Option<&ProjectConfig>, context: &GlobalScopeContext<'_>) -> HashMap<String, String> {
    let values = LayerValues::new(context);
    let project = ProjectValues { resolved: resolved_value(resolved_project), file: project_cfg.map_or(Value::Null, to_value) };
    let mut labels = HashMap::new();
    populate_source_labels(&mut labels, |entry| project_label(context, &values, &project, entry));
    // A project profile replaces a global one of the same name (DEV-1369).
    for name in resolved_project.agent_profiles_written.keys() {
        let in_project = project_cfg.and_then(|cfg| cfg.agents.as_ref()).is_some_and(|agents| agents.contains_key(name));
        let label = if in_project { "project" } else { agent_profile_label(name, context.layers) };
        labels.insert(format!("agents.{name}"), label.to_string());
    }
    insert_model_labels(&mut labels, resolved_project, context.layers);
    labels
}

pub fn collapse_label_to_scope(label: &str) -> &'static str {
    match label {
        "project" => "project",
        "global" | "instance" | "home" | "env" | "cli" => "global",
        _ => "built_in",
    }
}

fn global_label(context: &GlobalScopeContext<'_>, values: &LayerValues, entry: &ConfigSourceEntry) -> &'static str {
    let Some(meta) = lookup(entry.inspect_key) else { return "default" };
    let resolved = context.base_config;
    // The `--config` override layer outranks env.
    if meta.flat == "server_port"
        && let Some(port) = crate::config::resolution::active_cli_port_override()
        && port == resolved.server_port
    {
        return "cli";
    }
    if env_sets(context, values, &values.resolved, meta, entry.label_key) {
        return "env";
    }
    if meta.flat == "server_port" {
        return server_port_label(context);
    }
    if meta.by_file
        && let Some(label) = scope_by_presence(context, meta.flat)
    {
        return label;
    }
    fn of<'a>(meta: &ConfigFieldMeta, config: &'a Value) -> &'a Value {
        meta.value_in(config).unwrap_or(&Value::Null)
    }
    let value = |config| of(meta, config);
    // A key the home file doesn't set holds its default there: no credit (DEV-907).
    let home = values.home.as_ref().filter(|_| context.keys.home.has(meta.flat));
    scope_for_global_value(
        value(&values.resolved),
        home.map(value),
        values.global.as_ref().map(value),
        values.instance.as_ref().map(value),
        value(&values.defaults),
        context.layers.home_lowest,
    )
}

/// `server_port` is credited by layer presence, never by value: an explicit
/// request for the built-in default number credits the requesting layer, and
/// a default-valued parsed field from a file that does not set the key must
/// not steal credit.
fn server_port_label(context: &GlobalScopeContext<'_>) -> &'static str {
    let resolved = context.base_config.server_port;
    let default = GlobalConfig::default().server_port;
    let sets = |cfg: &Option<GlobalConfig>| cfg.as_ref().is_some_and(|cfg| cfg.server_port == resolved) && resolved != default;
    if context.layers.home_lowest {
        if context.global_port_explicit {
            return "global";
        }
        if sets(context.layers.instance) {
            return "instance";
        }
    }
    if crate::config::persistence::home_config_server_port().ok().flatten() == Some(resolved) {
        return "home";
    }
    if context.global_port_explicit {
        return "global";
    }
    if context.keys.home.has("server_port") && sets(context.layers.home) {
        return "home";
    }
    if sets(context.layers.global) {
        return "global";
    }
    "default"
}

/// The file that sets `key`, in resolution order: an explicit built-in value
/// is still that file's (DEV-1303). `None` without the folder's path.
fn scope_by_presence(context: &GlobalScopeContext<'_>, key: &str) -> Option<&'static str> {
    if !context.keys.read {
        return None;
    }
    let home = context.layers.home.is_some() && context.keys.home.has(key);
    let label = if !context.layers.home_lowest && home {
        "home"
    } else if context.keys.global.has(key) {
        "global"
    } else if context.keys.instance.has(key) {
        "instance"
    } else if home {
        "home"
    } else {
        "default"
    };
    Some(label)
}

/// The project's resolved config and its own file, serialized.
struct ProjectValues {
    resolved: Value,
    file: Value,
}

fn project_label(context: &GlobalScopeContext<'_>, values: &LayerValues, project: &ProjectValues, entry: &ConfigSourceEntry) -> String {
    let Some(meta) = lookup(entry.inspect_key) else { return "default".to_string() };
    // The project is the one in view.
    if meta.flat == "default_project" {
        return "project".to_string();
    }
    if !meta.project {
        return global_label(context, values, entry).to_string();
    }
    // Env outranks project config (DEV-404).
    if env_sets(context, values, &project.resolved, meta, entry.label_key) {
        return "env".to_string();
    }
    let set = meta.value_in(&project.file).is_some();
    let differs = meta.value_in(&project.resolved) != meta.value_in(&values.resolved);
    if set || differs { "project".to_string() } else { global_label(context, values, entry).to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    #[test]
    fn global_labels_read_home_layer_keys_once_per_build() {
        use crate::config::resolution::HOME_LAYER_KEY_READS;
        let resolved = ResolvedConfig::from_global(GlobalConfig::default());
        let home = Some(GlobalConfig::default());
        HOME_LAYER_KEY_READS.with(|reads| reads.set(0));
        let labels =
            build_global_source_labels_with_port(&resolved, Layers { global: &None, home: &home, instance: &None, home_lowest: false, tasks_dir: None }, false);
        assert!(labels.len() > 1, "labels for several fields: {labels:?}");
        assert_eq!(HOME_LAYER_KEY_READS.with(std::cell::Cell::get), 1);
    }

    #[test]
    fn populate_source_labels_invokes_resolver_for_each_entry() {
        let seen = RefCell::new(Vec::new());
        let mut labels = HashMap::new();

        populate_source_labels(&mut labels, |entry| {
            seen.borrow_mut().push(entry.inspect_key);
            format!("src:{}", entry.label_key)
        });

        assert_eq!(labels.len(), config_source_entries().len());
        for entry in config_source_entries() {
            let expected = format!("src:{}", entry.label_key);
            assert_eq!(labels.get(entry.path), Some(&expected));
        }

        assert_eq!(seen.into_inner().len(), config_source_entries().len());
    }

    #[test]
    fn collapse_label_to_scope_maps_labels() {
        assert_eq!(collapse_label_to_scope("project"), "project");
        assert_eq!(collapse_label_to_scope("global"), "global");
        assert_eq!(collapse_label_to_scope("home"), "global");
        assert_eq!(collapse_label_to_scope("env"), "global");
        assert_eq!(collapse_label_to_scope("cli"), "global");
        assert_eq!(collapse_label_to_scope("default"), "built_in");
        assert_eq!(collapse_label_to_scope("anything_else"), "built_in");
    }
}

#[cfg(test)]
#[path = "canonical_golden_tests.rs"]
mod canonical_golden_tests;
