use crate::config::env_overrides::{capture_env_override_snapshot, capture_env_override_snapshot_in};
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
    crate::config::fields::config_fields()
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
    /// The `--config` layer, above env.
    cli: Option<(GlobalConfig, LayerKeys)>,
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
    cli: Option<Value>,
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
            cli: context.cli.as_ref().map(|(config, _)| to_value(config)),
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

/// `--config` set the field and the value took effect: a blank one leaves some
/// fields to the layers below.
fn cli_sets(context: &GlobalScopeContext<'_>, values: &LayerValues, resolved: &Value, meta: &ConfigFieldMeta) -> bool {
    let (Some((_, keys)), Some(cli)) = (&context.cli, &values.cli) else { return false };
    let blank = |value: &Value| value.as_sequence().is_some_and(Vec::is_empty) || value.as_mapping().is_some_and(serde_yaml_ng::Mapping::is_empty);
    let value = meta.value_in(cli);
    keys.has(meta.flat) && (value.is_some_and(|value| !blank(value)) || value == meta.value_in(resolved))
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
    let snapshot = layers.tasks_dir.map_or_else(capture_env_override_snapshot, capture_env_override_snapshot_in);
    let keys = FileKeys::read(layers);
    global_labels(&GlobalScopeContext {
        base_config: resolved,
        layers,
        env_resolved: &snapshot.resolved,
        env_applied: snapshot.applied_keys(),
        global_port_explicit,
        keys,
        cli: crate::config::resolution::active_cli_layer(),
    })
}

fn global_labels(context: &GlobalScopeContext<'_>) -> HashMap<String, String> {
    let values = LayerValues::new(context);
    let mut labels = HashMap::new();
    populate_source_labels(&mut labels, |entry| global_label(context, &values, entry).to_string());
    section_labels(&mut labels, context.base_config, None, context);
    labels
}

/// A registered section's entries merged by name (`agents.<name>`), each
/// credited to the file that defines it (DEV-1303, DEV-1506) or to `--config`.
fn section_labels(labels: &mut HashMap<String, String>, resolved: &ResolvedConfig, project: Option<&ProjectConfig>, context: &GlobalScopeContext<'_>) {
    let (Some(section), Some(value)) = (crate::config::section::section(), resolved.agent_section.0.as_deref()) else { return };
    let file_of = |defines: &dyn Fn(&dyn crate::config::section::SectionValue) -> bool| {
        let defines = |cfg: &GlobalConfig| cfg.agent_section.0.as_deref().is_some_and(defines);
        if context.cli.as_ref().is_some_and(|(config, _)| defines(config)) { "cli" } else { defining_layer(context.layers, defines) }
    };
    section.by_name_labels(value, project.and_then(|cfg| cfg.agent_section.0.as_deref()), &file_of, labels);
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

/// A setting [`ResolvedConfig`] doesn't hold, because only the folder that
/// sets it uses it, with the source it is credited to.
pub struct FolderSetting {
    pub flat: &'static str,
    pub path: &'static str,
    pub value: Value,
    pub source: &'static str,
}

/// The [`FolderSetting`]s in effect in `layers` (DEV-1704): the highest layer
/// that sets one wins, and `repos` merge by name as [`crate::config::instance::repos`]
/// does, credited to the highest layer that adds one.
pub fn folder_settings(layers: Layers<'_>) -> Vec<FolderSetting> {
    let env = layers.tasks_dir.map_or_else(capture_env_override_snapshot, capture_env_override_snapshot_in).global;
    let cli = crate::config::resolution::active_cli_layer().map(|(config, _)| to_value(&config));
    let file = |config: &Option<GlobalConfig>| config.as_ref().map(to_value);
    // Of the instance only `repos` count here, in a linked worktree those of
    // its main checkout's (DEV-1728).
    let instance = match layers.tasks_dir {
        Some(dir) => crate::config::instance::registry_root(dir).and_then(|root| crate::config::persistence::load_global_config(Some(&root)).ok()),
        None => layers.instance.clone(),
    };
    // Lowest first. The folder's own file wins over home, also where home
    // outranks it for other settings.
    let sources = [("home", file(layers.home)), ("instance", file(&instance)), ("global", file(layers.global)), ("env", Some(to_value(&env))), ("cli", cli)];
    let set_by = |flat: &'static str, skipped: &'static [&'static str]| {
        sources.iter().filter(move |(source, _)| !skipped.contains(source)).filter_map(move |(source, config)| {
            let value = config.as_ref()?.get(flat).filter(|value| !value.is_null())?;
            Some((*source, value.clone()))
        })
    };
    let mut settings = Vec::new();
    // `instance` counts in the folder's own config.yml only.
    for (flat, path, skipped) in
        [("server_serve", "server.serve", &["instance"][..]), ("web_ui_path", "web_ui_path", &["instance"]), ("instance", "instance", &["instance", "home"])]
    {
        settings.extend(set_by(flat, skipped).next_back().map(|(source, value)| FolderSetting { flat, path, value, source }));
    }
    let repos = set_by("repos", &[]).reduce(|(_, mut merged), (source, added)| {
        if let (Value::Mapping(merged), Value::Mapping(added)) = (&mut merged, added) {
            merged.extend(added);
        }
        (source, merged)
    });
    settings.extend(repos.map(|(source, value)| FolderSetting { flat: "repos", path: "repos", value, source }));
    settings
}

/// The value of the [`FolderSetting`] `flat` in `tasks_dir`, as `config show`
/// prints it, so what uses the setting agrees with it (DEV-1705).
pub fn folder_setting(tasks_dir: &std::path::Path, flat: &str) -> Option<Value> {
    use crate::config::{instance, persistence};
    let layers = Layers {
        global: &persistence::load_global_config(Some(tasks_dir)).ok(),
        home: &persistence::load_home_config().ok(),
        instance: &instance::layer_config(tasks_dir).and_then(Result::ok),
        home_lowest: instance::home_lowest(tasks_dir),
        tasks_dir: Some(tasks_dir),
    };
    folder_settings(layers).into_iter().find(|setting| setting.flat == flat).map(|setting| setting.value)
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
    let snapshot = layers.tasks_dir.map_or_else(capture_env_override_snapshot, capture_env_override_snapshot_in);
    let keys = FileKeys::read(layers);
    let context = GlobalScopeContext {
        base_config,
        layers,
        env_resolved: &snapshot.resolved,
        env_applied: snapshot.applied_keys(),
        global_port_explicit,
        keys,
        cli: crate::config::resolution::active_cli_layer(),
    };
    project_labels(resolved_project, project_cfg, &context)
}

fn project_labels(resolved_project: &ResolvedConfig, project_cfg: Option<&ProjectConfig>, context: &GlobalScopeContext<'_>) -> HashMap<String, String> {
    let values = LayerValues::new(context);
    let project = ProjectValues { resolved: resolved_value(resolved_project), file: project_cfg.map_or(Value::Null, to_value) };
    let mut labels = HashMap::new();
    populate_source_labels(&mut labels, |entry| project_label(context, &values, &project, entry));
    section_labels(&mut labels, resolved_project, project_cfg, context);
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
    // The `--config` override layer outranks env.
    if cli_sets(context, values, &values.resolved, meta) {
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
    if cli_sets(context, values, &project.resolved, meta) {
        return "cli".to_string();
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

#[cfg(any(test, feature = "test-support"))]
#[path = "canonical_golden_tests.rs"]
pub(crate) mod canonical_golden_tests;
