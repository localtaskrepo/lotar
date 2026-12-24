//! Golden test over every config field for writing config back and
//! labelling its sources (DEV-1510): the canonical global and project YAML,
//! and the `config inspect` label of every field from each layer. The
//! expected output was recorded from the hand-written writers and label
//! matches before they moved to the field table, so a changed key, order or
//! label shows up as a diff here.
//!
//! Regenerate after an intended change:
//! `LOTAR_UPDATE_GOLDEN=1 cargo nextest run -p lotar-core canonical_golden`.
//! A registered section's keys come from its [`GoldenExtras`] (DEV-1506).

use super::*;
use crate::config::env_overrides::env_override_definitions;
use crate::config::fields::config_fields;
use crate::config::golden::GoldenExtras;
#[cfg(test)]
use crate::config::golden::NoExtras;
use crate::config::normalization::{GlobalYamlOptions, to_canonical_global_yaml_with, to_canonical_project_yaml};
use crate::config::resolution::merge_golden_tests::{global_layer, patched, project_layer};
use crate::config::resolution::{merge_global_config_with, overlay_global_into_resolved_with};
use std::collections::BTreeMap;
use std::fmt::Write as _;

#[cfg(test)]
const GOLDEN_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/config_canonical_golden.txt");

fn all_keys() -> LayerKeys {
    LayerKeys::from_fields(config_fields().iter().map(|meta| meta.flat))
}

/// The keys of every other field, so a layer sets some and leaves the rest.
fn half_keys() -> LayerKeys {
    LayerKeys::from_fields(config_fields().iter().step_by(2).map(|meta| meta.flat))
}

fn merged(layers: &[(GlobalConfig, LayerKeys)]) -> GlobalConfig {
    let mut base = GlobalConfig::default();
    for (layer, keys) in layers {
        merge_global_config_with(&mut base, layer.clone(), keys);
    }
    base
}

fn yaml_scenarios(out: &mut String, extras: &dyn GoldenExtras) {
    let mut global = |name: &str, cfg: GlobalConfig, explicit_server_port: bool| {
        let _ = write!(out, "## global yaml: {name}\n{}\n", to_canonical_global_yaml_with(&cfg, GlobalYamlOptions { explicit_server_port }));
    };
    global("defaults", GlobalConfig::default(), false);
    global("defaults, port pinned", GlobalConfig::default(), true);
    global("every field set", global_layer(1, extras), false);
    global("every field set, port pinned", global_layer(2, extras), true);
    let layer = global_layer(1, extras);
    let properties_only =
        GlobalConfig { tag_properties: layer.tag_properties, custom_field_properties: layer.custom_field_properties, ..GlobalConfig::default() };
    global("properties without their lists", properties_only, false);
    let blank_project = GlobalConfig { default_project: String::new(), strict_members: true, ..GlobalConfig::default() };
    global("blank default project", blank_project, false);

    let mut project = |name: &str, cfg: ProjectConfig| {
        let _ = write!(out, "## project yaml: {name}\n{}\n", to_canonical_project_yaml(&cfg));
    };
    project("empty", ProjectConfig::new("PRJ".into()));
    project("blank name", ProjectConfig::new("  ".into()));
    project("every field set", project_layer(3, extras));
    let mut properties_only = ProjectConfig::new("PRJ".into());
    properties_only.tag_properties = project_layer(3, extras).tag_properties;
    properties_only.custom_field_properties = project_layer(3, extras).custom_field_properties;
    project("properties without their lists", properties_only);
    let mut worktree_key = patched(&ProjectConfig::new("PRJ".into()), extras.one_project_key());
    worktree_key.auto_identity = Some(false);
    worktree_key.auto_populate_members = Some(true);
    project("one worktree key and two auto keys", worktree_key);
}

fn env_keys() -> HashSet<&'static str> {
    env_override_definitions().map(|definition| definition.key).collect()
}

fn write_labels(out: &mut String, name: &str, labels: HashMap<String, String>) {
    let _ = writeln!(out, "## {name}");
    for (path, label) in labels.into_iter().collect::<BTreeMap<_, _>>() {
        let _ = writeln!(out, "{path}: {label}");
    }
    out.push('\n');
}

struct Scenario {
    global: Option<GlobalConfig>,
    home: Option<GlobalConfig>,
    instance: Option<GlobalConfig>,
    home_lowest: bool,
    keys: FileKeys,
    /// Env sets every key it can, to this layer's values.
    env: Option<GlobalConfig>,
    port_explicit: bool,
}

impl Scenario {
    fn new() -> Self {
        Self { global: None, home: None, instance: None, home_lowest: false, keys: FileKeys::default(), env: None, port_explicit: false }
    }

    /// The resolved config of the files in their order.
    fn files_resolved(&self) -> ResolvedConfig {
        let layer = |cfg: &Option<GlobalConfig>, keys: &LayerKeys| cfg.clone().map(|cfg| (cfg, keys.clone()));
        let order = if self.home_lowest {
            [layer(&self.home, &self.keys.home), layer(&self.instance, &self.keys.instance), layer(&self.global, &self.keys.global)]
        } else {
            [layer(&self.instance, &self.keys.instance), layer(&self.global, &self.keys.global), layer(&self.home, &self.keys.home)]
        };
        ResolvedConfig::from_global(merged(&order.into_iter().flatten().collect::<Vec<_>>()))
    }

    /// `resolved` with env over it.
    fn with_env(&self, mut resolved: ResolvedConfig) -> ResolvedConfig {
        if let Some(env) = &self.env {
            overlay_global_into_resolved_with(&mut resolved, env.clone(), &all_keys());
        }
        resolved
    }

    fn env_resolved(&self) -> ResolvedConfig {
        ResolvedConfig::from_global(self.env.clone().unwrap_or_default())
    }

    fn env_applied(&self) -> HashSet<&'static str> {
        if self.env.is_some() { env_keys() } else { HashSet::new() }
    }

    fn global_labels(&self) -> HashMap<String, String> {
        let resolved = self.with_env(self.files_resolved());
        let (env_resolved, env_applied) = (self.env_resolved(), self.env_applied());
        let layers = Layers { global: &self.global, home: &self.home, instance: &self.instance, home_lowest: self.home_lowest, tasks_dir: None };
        let keys = FileKeys { home: self.keys.home.clone(), global: self.keys.global.clone(), instance: self.keys.instance.clone(), read: self.keys.read };
        global_labels(&GlobalScopeContext {
            base_config: &resolved,
            layers,
            env_resolved: &env_resolved,
            env_applied: &env_applied,
            global_port_explicit: self.port_explicit,
            keys,
            cli: None,
        })
    }

    fn project_labels(&self, project: Option<&ProjectConfig>) -> HashMap<String, String> {
        let base = self.with_env(self.files_resolved());
        let mut resolved_project = self.files_resolved();
        if let Some(project) = project {
            crate::config::resolution::apply_project_config_overrides(&mut resolved_project, project.clone());
        }
        let resolved_project = self.with_env(resolved_project);
        let (env_resolved, env_applied) = (self.env_resolved(), self.env_applied());
        let layers = Layers { global: &self.global, home: &self.home, instance: &self.instance, home_lowest: self.home_lowest, tasks_dir: None };
        let keys = FileKeys { home: self.keys.home.clone(), global: self.keys.global.clone(), instance: self.keys.instance.clone(), read: self.keys.read };
        let context = GlobalScopeContext {
            base_config: &base,
            layers,
            env_resolved: &env_resolved,
            env_applied: &env_applied,
            global_port_explicit: self.port_explicit,
            keys,
            cli: None,
        };
        project_labels(&resolved_project, project, &context)
    }
}

fn label_scenarios(out: &mut String, extras: &dyn GoldenExtras) {
    write_labels(out, "global labels: defaults", Scenario::new().global_labels());

    let global_only = Scenario { global: Some(global_layer(1, extras)), ..Scenario::new() };
    write_labels(out, "global labels: global file, keys unread", global_only.global_labels());

    let global_keys =
        Scenario { global: Some(global_layer(1, extras)), keys: FileKeys { global: all_keys(), read: true, ..FileKeys::default() }, ..Scenario::new() };
    write_labels(out, "global labels: global file sets every key", global_keys.global_labels());

    let defaults_set = Scenario {
        global: Some(GlobalConfig::default()),
        keys: FileKeys { global: all_keys(), read: true, ..FileKeys::default() },
        port_explicit: true,
        ..Scenario::new()
    };
    write_labels(out, "global labels: global file sets every key to its default", defaults_set.global_labels());

    let home_over_global = Scenario {
        global: Some(global_layer(1, extras)),
        home: Some(global_layer(2, extras)),
        keys: FileKeys { home: half_keys(), global: all_keys(), read: true, ..FileKeys::default() },
        ..Scenario::new()
    };
    write_labels(out, "global labels: home sets half the keys over global", home_over_global.global_labels());

    let served = Scenario {
        global: Some(global_layer(1, extras)),
        home: Some(global_layer(2, extras)),
        instance: Some(global_layer(3, extras)),
        home_lowest: true,
        keys: FileKeys { home: all_keys(), global: half_keys(), instance: all_keys(), read: true },
        ..Scenario::new()
    };
    write_labels(out, "global labels: served folder, global sets half the keys", served.global_labels());

    let served_instance_only = Scenario {
        home: Some(global_layer(2, extras)),
        instance: Some(global_layer(3, extras)),
        home_lowest: true,
        keys: FileKeys { home: all_keys(), instance: half_keys(), read: true, ..FileKeys::default() },
        ..Scenario::new()
    };
    write_labels(out, "global labels: served folder, instance sets half the keys", served_instance_only.global_labels());

    let env = Scenario {
        global: Some(global_layer(1, extras)),
        env: Some(global_layer(4, extras)),
        keys: FileKeys { global: all_keys(), read: true, ..FileKeys::default() },
        ..Scenario::new()
    };
    write_labels(out, "global labels: env over global", env.global_labels());

    write_labels(out, "project labels: no project file", global_keys.project_labels(None));
    write_labels(out, "project labels: empty project over global", global_keys.project_labels(Some(&ProjectConfig::new("PRJ".into()))));
    write_labels(out, "project labels: project sets every key over global", global_keys.project_labels(Some(&project_layer(3, extras))));
    write_labels(out, "project labels: project sets every key over defaults", Scenario::new().project_labels(Some(&project_layer(3, extras))));
    let mut some_keys = patched(&ProjectConfig::new("PRJ".into()), extras.one_project_key());
    some_keys.auto_identity = Some(false);
    some_keys.auto_codeowners_assign = Some(false);
    some_keys.tags = Some(project_layer(3, extras).tags.unwrap_or_else(crate::config::types::StringConfigField::new_wildcard));
    write_labels(out, "project labels: project sets a worktree key, two auto keys and tags over global", global_keys.project_labels(Some(&some_keys)));
    write_labels(out, "project labels: env over a project that sets every key", env.project_labels(Some(&project_layer(3, extras))));
}

/// The YAML and label scenarios' output, as the golden file holds it.
pub(crate) fn output(extras: &dyn GoldenExtras) -> String {
    let mut actual = String::new();
    yaml_scenarios(&mut actual, extras);
    label_scenarios(&mut actual, extras);
    format!("{}\n", actual.trim_end())
}

#[test]
fn canonical_yaml_and_labels_match_the_golden_output() {
    crate::config::golden::compare(GOLDEN_PATH, &output(&NoExtras));
}
