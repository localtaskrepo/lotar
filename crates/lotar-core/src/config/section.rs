//! A config section another crate owns (DEV-1506): lotar-agent's `agent:`
//! keys and `agents` profiles. Core keeps each layer's section as an opaque
//! value and asks the registered [`ConfigSection`] to parse, merge, validate
//! and label it. Its values serialize under their flat keys inside the
//! config they belong to, so canonical YAML, `config inspect` labels and the
//! config API read them like core's own fields.
//!
//! Without a registered section (core and lotar-tasks used on their own),
//! each layer keeps the section's keys as they were written ([`RawSection`]):
//! they load and save unchanged, layers merge them key by key, and the names
//! under `agents` are the assignable `@name`s.

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Debug;
use std::sync::OnceLock;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_yaml_ng::{Mapping, Value};

use crate::config::env_overrides::EnvOverrideDefinition;
use crate::config::fields::ConfigFieldMeta;
use crate::config::resolution::LayerKeys;
use crate::config::types::GlobalConfig;
use crate::config::unknown_keys::Shape;
use crate::config::validation::errors::ValidationError;

/// One layer's or the resolved section value, its type known to its section only.
pub trait SectionValue: Any + Send + Sync + Debug {
    fn clone_box(&self) -> Box<dyn SectionValue>;
    fn eq_value(&self, other: &dyn SectionValue) -> bool;
    /// The value's flat keys, as they serialize inside the config.
    fn to_yaml(&self) -> Value;
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

impl<T: Any + Send + Sync + Debug + Clone + PartialEq + Serialize> SectionValue for T {
    fn clone_box(&self) -> Box<dyn SectionValue> {
        Box::new(self.clone())
    }

    fn eq_value(&self, other: &dyn SectionValue) -> bool {
        other.as_any().downcast_ref::<T>().is_some_and(|other| self == other)
    }

    fn to_yaml(&self) -> Value {
        serde_yaml_ng::to_value(self).unwrap_or(Value::Null)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// What core asks of the section's owner. Values passed in are the ones its
/// own methods made: the global, project or resolved value.
pub trait ConfigSection: Send + Sync {
    /// A global layer's value when the file sets none of the section's keys.
    fn default_global(&self) -> Box<dyn SectionValue>;
    /// A project layer's value when the file sets none of the section's keys.
    fn default_project(&self) -> Box<dyn SectionValue>;
    /// A global layer's value from its flat keys (other keys are ignored).
    fn parse_global(&self, fields: Value) -> Result<Box<dyn SectionValue>, String>;
    /// A project layer's value from its flat keys (other keys are ignored).
    fn parse_project(&self, fields: Value) -> Result<Box<dyn SectionValue>, String>;
    /// The resolved value of merged global layers.
    fn resolve(&self, global: &dyn SectionValue) -> Box<dyn SectionValue>;
    /// Merge a global `layer` over `base`; the fields in `keys` win even at their default.
    fn merge_global(&self, base: &mut dyn SectionValue, layer: &dyn SectionValue, keys: &LayerKeys);
    /// Overlay a higher global layer (home, env) onto a resolved value.
    fn overlay_resolved(&self, resolved: &mut dyn SectionValue, layer: &dyn SectionValue, keys: &LayerKeys);
    /// Apply a project layer's overrides to a resolved value.
    fn apply_project(&self, resolved: &mut dyn SectionValue, project: &dyn SectionValue);
    /// Replace names in a global layer's value with entries of the layer's `repos` map.
    fn resolve_repo_names(&self, layer: &mut dyn SectionValue, repos: &BTreeMap<String, String>);
    /// A resolved value that can't work fails the config load.
    fn validate_load(&self, resolved: &dyn SectionValue) -> Result<(), String>;
    /// Problems `config validate` reports.
    fn validation_errors(&self, resolved: &dyn SectionValue) -> Vec<ValidationError>;
    /// Whether `name` (without the leading `@`) is assignable in a resolved value.
    fn is_agent(&self, resolved: &dyn SectionValue, name: &str) -> bool;
    /// The section's rows of the field catalog, each group after the core
    /// field it names, so listings keep their order.
    fn fields(&self) -> &'static [(&'static str, &'static [ConfigFieldMeta])];
    /// Dotted keys of canonical global YAML, in the order they are written.
    fn global_layout(&self) -> &'static [&'static str];
    /// Dotted keys of canonical project YAML, in the order they are written.
    fn project_layout(&self) -> &'static [&'static str];
    /// The flat fields a global or project file's keys are read into, and
    /// which keys their values may hold (DEV-2028).
    fn file_fields(&self, is_global: bool) -> Vec<(&'static str, Shape)>;
    /// Last key segments of maps holding user-defined names, not config paths.
    fn name_maps(&self) -> &'static [&'static str];
    /// Struct fields whose keys a layer sets one by one: (flat field, dotted path).
    fn keyed_fields(&self) -> &'static [(&'static str, &'static str)];
    /// Fields only the user's own layers (home, env) set; repository and
    /// instance files' values are dropped.
    fn user_only_fields(&self) -> &'static [&'static str];
    /// Fields describing the instance's own repository, which a folder the
    /// instance serves doesn't take from it.
    fn own_settings(&self) -> &'static [&'static str];
    /// Dotted keys that belong in the instance's `config.yml`, not the home
    /// config (`lotar config validate` points them out).
    fn instance_settings(&self) -> &'static [&'static str];
    /// Environment variables that set the section's fields.
    fn env_overrides(&self) -> &'static [EnvOverrideDefinition];
    /// `config inspect` labels of entries merged by name (`agents.<name>`).
    /// `file_of` names the global-scope file whose value passes the test;
    /// `project` is the project file's value in project scope.
    fn by_name_labels(&self, resolved: &dyn SectionValue, project: Option<&dyn SectionValue>, file_of: &FileOf<'_>, labels: &mut HashMap<String, String>);
}

/// Names the global-scope file whose section value passes a test.
pub type FileOf<'a> = dyn Fn(&dyn Fn(&dyn SectionValue) -> bool) -> &'static str + 'a;

static SECTION: OnceLock<&'static dyn ConfigSection> = OnceLock::new();

/// The section's keys as written, kept when no section is registered: the
/// top-level keys starting with `agent` (`agent:`, `agents`, flat `agent_*`).
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[serde(transparent)]
pub struct RawSection(pub Mapping);

impl RawSection {
    fn from_fields(fields: Mapping) -> Self {
        Self(fields.into_iter().filter(|(key, _)| key.as_str().is_some_and(|key| key.starts_with("agent"))).collect())
    }

    fn of(value: &dyn SectionValue) -> Option<&Self> {
        value.as_any().downcast_ref()
    }

    /// Merge `layer` over this one: mappings key by key, other values replaced.
    fn merge(&mut self, layer: &Self) {
        fn merge_into(base: &mut Mapping, layer: &Mapping) {
            for (key, value) in layer {
                match (base.get_mut(key), value) {
                    (Some(Value::Mapping(base)), Value::Mapping(layer)) => merge_into(base, layer),
                    _ => {
                        base.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        merge_into(&mut self.0, &layer.0);
    }

    fn merge_value(base: &mut dyn SectionValue, layer: &dyn SectionValue) {
        if let (Some(base), Some(layer)) = (base.as_any_mut().downcast_mut::<Self>(), Self::of(layer)) {
            base.merge(layer);
        }
    }

    fn is_agent(&self, name: &str) -> bool {
        self.0.get("agents").and_then(Value::as_mapping).is_some_and(|agents| agents.contains_key(name))
    }
}

fn raw_default() -> Option<Box<dyn SectionValue>> {
    Some(Box::new(RawSection::default()))
}

/// Register the section; later calls keep the first one.
pub fn register(section: &'static dyn ConfigSection) {
    let _ = SECTION.set(section);
}

/// The registered section, if any.
pub fn section() -> Option<&'static dyn ConfigSection> {
    SECTION.get().copied()
}

/// The section value in `slot`, `T::default()` put there first when it holds
/// none of type `T`.
pub fn value_mut<T: SectionValue + Default>(slot: &mut Option<Box<dyn SectionValue>>) -> &mut T {
    if !slot.as_ref().is_some_and(|value| value.as_any().is::<T>()) {
        *slot = Some(Box::new(T::default()));
    }
    slot.as_mut().and_then(|value| value.as_any_mut().downcast_mut::<T>()).expect("the slot holds a T: set just above")
}

/// The section value in `slot`, when it is a `T`.
pub fn value_ref<T: SectionValue>(slot: &Option<Box<dyn SectionValue>>) -> Option<&T> {
    slot.as_ref().and_then(|value| value.as_any().downcast_ref::<T>())
}

macro_rules! section_slot {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        pub struct $name(pub Option<Box<dyn SectionValue>>);

        impl Clone for $name {
            fn clone(&self) -> Self {
                Self(self.0.as_ref().map(|value| value.clone_box()))
            }
        }

        impl Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match &self.0 {
                    Some(value) => value.fmt(f),
                    None => f.write_str("None"),
                }
            }
        }

        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                match (&self.0, &other.0) {
                    (Some(left), Some(right)) => left.eq_value(right.as_ref()),
                    (None, None) => true,
                    _ => false,
                }
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                match self.0.as_ref().map(|value| value.to_yaml()) {
                    Some(value @ Value::Mapping(_)) => value.serialize(serializer),
                    _ => Mapping::new().serialize(serializer),
                }
            }
        }

        impl $name {
            /// The section's flat keys (empty without a section).
            pub fn to_mapping(&self) -> Mapping {
                match self.0.as_ref().map(|value| value.to_yaml()) {
                    Some(Value::Mapping(map)) => map,
                    _ => Mapping::new(),
                }
            }
        }
    };
}

section_slot!(
    /// A global layer's section, flattened into [`GlobalConfig`].
    GlobalSection
);
section_slot!(
    /// A project layer's section, flattened into [`ProjectConfig`].
    ProjectSection
);
section_slot!(
    /// The resolved section, flattened into [`ResolvedConfig`].
    ResolvedSection
);

impl Default for GlobalSection {
    fn default() -> Self {
        Self(section().map_or_else(raw_default, |section| Some(section.default_global())))
    }
}

impl Default for ProjectSection {
    fn default() -> Self {
        Self(section().map_or_else(raw_default, |section| Some(section.default_project())))
    }
}

impl<'de> Deserialize<'de> for GlobalSection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields = Mapping::deserialize(deserializer)?;
        match section() {
            Some(section) => section.parse_global(Value::Mapping(fields)).map(|value| Self(Some(value))).map_err(D::Error::custom),
            None => Ok(Self(Some(Box::new(RawSection::from_fields(fields))))),
        }
    }
}

impl<'de> Deserialize<'de> for ProjectSection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields = Mapping::deserialize(deserializer)?;
        match section() {
            Some(section) => section.parse_project(Value::Mapping(fields)).map(|value| Self(Some(value))).map_err(D::Error::custom),
            None => Ok(Self(Some(Box::new(RawSection::from_fields(fields))))),
        }
    }
}

impl GlobalSection {
    /// Set `fields` back to their default (a layer that may not set them).
    pub fn reset_fields(&mut self, fields: &[&str]) {
        let Some(section) = section() else { return };
        let mut map = self.to_mapping();
        let defaults = match section.default_global().to_yaml() {
            Value::Mapping(map) => map,
            _ => Mapping::new(),
        };
        let mut changed = false;
        for field in fields {
            let key = Value::String((*field).to_string());
            let next = defaults.get(&key).cloned();
            if map.get(&key) != next.as_ref() {
                changed = true;
                match next {
                    Some(value) => map.insert(key, value),
                    None => map.remove(&key),
                };
            }
        }
        if changed && let Ok(value) = section.parse_global(Value::Mapping(map)) {
            self.0 = Some(value);
        }
    }
}

impl Default for ResolvedSection {
    fn default() -> Self {
        Self::from_global(&GlobalSection::default())
    }
}

impl ResolvedSection {
    /// The resolved value of merged global layers.
    pub fn from_global(global: &GlobalSection) -> Self {
        Self(match (section(), &global.0) {
            (Some(section), Some(value)) => Some(section.resolve(value.as_ref())),
            (None, Some(value)) => Some(value.clone_box()),
            _ => None,
        })
    }
}

/// Merge a global layer's value over `base` (see [`ConfigSection::merge_global`]).
pub(crate) fn merge_global(base: &mut GlobalSection, layer: &GlobalSection, keys: &LayerKeys) {
    let (Some(base), Some(layer)) = (base.0.as_mut(), layer.0.as_ref()) else { return };
    match section() {
        Some(section) => section.merge_global(base.as_mut(), layer.as_ref(), keys),
        None => RawSection::merge_value(base.as_mut(), layer.as_ref()),
    }
}

/// Overlay a global layer's value onto a resolved one.
pub(crate) fn overlay_resolved(resolved: &mut ResolvedSection, layer: &GlobalSection, keys: &LayerKeys) {
    let (Some(resolved), Some(layer)) = (resolved.0.as_mut(), layer.0.as_ref()) else { return };
    match section() {
        Some(section) => section.overlay_resolved(resolved.as_mut(), layer.as_ref(), keys),
        None => RawSection::merge_value(resolved.as_mut(), layer.as_ref()),
    }
}

/// Apply a project layer's value to a resolved one.
pub(crate) fn apply_project(resolved: &mut ResolvedSection, project: &ProjectSection) {
    let (Some(resolved), Some(project)) = (resolved.0.as_mut(), project.0.as_ref()) else { return };
    match section() {
        Some(section) => section.apply_project(resolved.as_mut(), project.as_ref()),
        None => RawSection::merge_value(resolved.as_mut(), project.as_ref()),
    }
}

/// Replace `repos` names in a global layer's value (see [`ConfigSection::resolve_repo_names`]).
pub(crate) fn resolve_repo_names(config: &mut GlobalConfig) {
    if let (Some(section), Some(value)) = (section(), config.agent_section.0.as_mut()) {
        section.resolve_repo_names(value.as_mut(), &config.repos);
    }
}

/// A resolved value that can't work fails the load.
pub(crate) fn validate_load(resolved: &ResolvedSection) -> Result<(), String> {
    match (section(), resolved.0.as_ref()) {
        (Some(section), Some(value)) => section.validate_load(value.as_ref()),
        _ => Ok(()),
    }
}

/// Problems `config validate` reports for the section.
pub(crate) fn validation_errors(resolved: &ResolvedSection) -> Vec<ValidationError> {
    match (section(), resolved.0.as_ref()) {
        (Some(section), Some(value)) => section.validation_errors(value.as_ref()),
        _ => Vec::new(),
    }
}

/// Whether `name` is assignable in a resolved value (see [`ConfigSection::is_agent`]).
pub(crate) fn is_agent(resolved: &ResolvedSection, name: &str) -> bool {
    match (section(), resolved.0.as_deref()) {
        (Some(section), Some(value)) => section.is_agent(value, name),
        (None, Some(value)) => RawSection::of(value).is_some_and(|raw| raw.is_agent(name)),
        _ => false,
    }
}

/// A list the registered section adds to, empty without one.
pub(crate) fn section_list<T: ?Sized>(list: impl Fn(&'static dyn ConfigSection) -> &'static [&'static T]) -> &'static [&'static T] {
    section().map_or(&[], list)
}

#[cfg(test)]
mod tests {
    use crate::config::normalization::{parse_global_from_yaml_str, parse_project_from_yaml_str, to_canonical_global_yaml, to_canonical_project_yaml};
    use crate::config::resolution::{merge_global_config, preview_project_resolved};
    use crate::config::types::ResolvedConfig;
    use crate::utils::member::normalize_member_value;

    const GLOBAL: &str = "agent:\n  worktree:\n    enabled: true\nagents:\n  bot: codex\n";

    /// DEV-1506 review: without a registered section, core keeps the
    /// section's keys and the `@name`s of its profiles.
    #[test]
    fn unregistered_section_round_trips_and_keeps_profile_names() {
        let global = parse_global_from_yaml_str(GLOBAL).expect("parses");
        assert_eq!(to_canonical_global_yaml(&global), GLOBAL);

        let resolved = ResolvedConfig::from_global(global);
        assert!(resolved.is_agent("bot"));
        assert!(!resolved.is_agent("carol"));
        assert_eq!(normalize_member_value("@bot", |name| resolved.is_agent(name)), "@bot");
    }

    #[test]
    fn unregistered_section_merges_layers_and_project_overrides() {
        let mut global = parse_global_from_yaml_str(GLOBAL).expect("parses");
        merge_global_config(&mut global, parse_global_from_yaml_str("agents:\n  helper: claude\n").expect("parses"));
        let project_yaml = "agent:\n  worktree:\n    enabled: false\n";
        let project = parse_project_from_yaml_str("DEV", project_yaml).expect("parses");
        assert_eq!(to_canonical_project_yaml(&project), format!("project:\n  name: DEV\n{project_yaml}"));

        let resolved = preview_project_resolved(&global, &project);
        assert!(resolved.is_agent("bot") && resolved.is_agent("helper"));
        assert_eq!(
            resolved.agent_section.to_mapping().get("agent"),
            serde_yaml_ng::from_str::<serde_yaml_ng::Value>("worktree:\n  enabled: false\n").ok().as_ref()
        );
    }
}
