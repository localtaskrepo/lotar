//! Keys of a config file that lotar doesn't read (DEV-2028). A load skips
//! them, so a config written for a newer lotar still works; `config
//! validate`, `verify` and `config normalize` name them. The known keys come
//! from what the load itself uses: the canonical layouts, the alias catalog
//! and the fields of the types the file deserializes into. Only keys are
//! reported, never a value: a config may hold credentials.

use std::collections::BTreeSet;

use serde::de::value::Error as CaptureError;
use serde::de::{Deserialize, Deserializer, Error as _, Visitor};
use serde_yaml_ng::Value;

use crate::config::fields::{alias_paths, flat_for_alias, lookup};
use crate::config::normalization::{expand_dotted_keys, layout_fields};
use crate::config::types::{
    SprintConfig, SprintDefaultsConfig, SprintNotificationsConfig, SyncAuthProfile, SyncFieldMappingDetail, SyncRemoteConfig, TrustedService,
};
use crate::config::validation::errors::ValidationError;
use crate::utils::text_search::typo_distance;

/// Which keys the mappings inside a config value may hold.
#[derive(Debug, Clone)]
pub enum Shape {
    /// Not looked into: a plain value, or a map whose keys mean nothing to lotar.
    Any,
    /// A mapping with these keys, or a list of such mappings; the keys with
    /// a shape of their own are listed after them.
    Keys(&'static [&'static str], Vec<(&'static str, Shape)>),
    /// A map from names the user chooses to values of one shape.
    Named(Box<Shape>),
}

impl Shape {
    /// The keys `T` deserializes from.
    pub fn of<T: for<'de> Deserialize<'de>>() -> Self {
        Self::Keys(struct_fields::<T>(), Vec::new())
    }

    /// Give the value at `key` a shape.
    pub fn with(mut self, key: &'static str, shape: Shape) -> Self {
        if let Self::Keys(_, nested) = &mut self {
            nested.push((key, shape));
        }
        self
    }

    pub fn named(shape: Shape) -> Self {
        Self::Named(Box::new(shape))
    }

    fn at(&self, key: &str) -> &Self {
        match self {
            Self::Keys(_, nested) => nested.iter().find(|(name, _)| *name == key).map_or(&Self::Any, |(_, shape)| shape),
            _ => &Self::Any,
        }
    }

    /// The keys it lists; none for a map of names or an unchecked value.
    pub fn keys(&self) -> &'static [&'static str] {
        if let Self::Keys(keys, _) = self { keys } else { &[] }
    }
}

/// The field names (renames and aliases included) a derived `Deserialize`
/// asks for. Empty for a type that isn't a plain struct.
fn struct_fields<T: for<'de> Deserialize<'de>>() -> &'static [&'static str] {
    struct Capture<'a>(&'a mut &'static [&'static str]);

    impl<'de> Deserializer<'de> for Capture<'_> {
        type Error = CaptureError;

        fn deserialize_struct<V: Visitor<'de>>(self, _: &'static str, fields: &'static [&'static str], _: V) -> Result<V::Value, CaptureError> {
            *self.0 = fields;
            Err(CaptureError::custom("only the field names are wanted"))
        }

        fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, CaptureError> {
            Err(CaptureError::custom("not a struct"))
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf option unit
            unit_struct newtype_struct seq tuple tuple_struct map enum identifier ignored_any
        }
    }

    let mut fields: &'static [&'static str] = &[];
    // Always an error: the capture never gives a value.
    let _ = T::deserialize(Capture(&mut fields));
    fields
}

/// A key a config file sets and lotar doesn't read there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownKey {
    /// Its full path, dotted: `agent.worktree.enabledd`.
    pub path: String,
    /// Why it has no effect, and the key it may stand for.
    pub reason: String,
}

impl From<UnknownKey> for ValidationError {
    fn from(key: UnknownKey) -> Self {
        Self::warning(Some(key.path), key.reason)
    }
}

/// The keys of a global or project config file's `content` that have no
/// effect. Empty for content that doesn't parse, which fails on its own.
pub fn unknown_keys(content: &str, is_global: bool) -> Vec<UnknownKey> {
    let Ok(Ok(root)) = crate::utils::yaml::from_str::<Value>(content).map(expand_dotted_keys) else {
        return Vec::new();
    };
    let mut check = Check { is_global, here: Known::of(is_global), elsewhere: Known::of(!is_global), found: Vec::new() };
    check.section("", &root);
    check.found
}

/// What one scope's files may hold.
struct Known {
    /// The flat fields and the shape of their values.
    fields: Vec<(&'static str, Shape)>,
    /// Each spelling of a field, flat or dotted, with its flat name.
    paths: Vec<(&'static str, &'static str)>,
}

impl Known {
    fn of(is_global: bool) -> Self {
        let mut fields: Vec<(&'static str, Shape)> = layout_fields(is_global).into_iter().map(|field| (field, core_shape(field))).collect();
        if let Some(section) = crate::config::section::section() {
            fields.extend(section.file_fields(is_global));
        }
        let loads = |flat: &str| fields.iter().any(|(field, _)| *field == flat);
        let mut paths: Vec<_> = fields.iter().map(|(flat, _)| (*flat, *flat)).collect();
        // An alias of a `config set` name (`agent.worktree.dir`) is a key
        // inside a field, which the field's shape covers.
        paths.extend(alias_paths().filter(|(_, flat)| loads(flat)));
        Self { fields, paths }
    }

    /// The shape of the field spelled `path`.
    fn field(&self, path: &str) -> Option<&Shape> {
        let (_, flat) = self.paths.iter().find(|(known, _)| *known == path)?;
        self.fields.iter().find(|(field, _)| field == flat).map(|(_, shape)| shape)
    }

    /// The keys that may follow `prefix` (empty, or a path ending in a dot).
    fn keys_after(&self, prefix: &str) -> BTreeSet<&'static str> {
        self.paths.iter().filter_map(|(path, _)| path.strip_prefix(prefix)?.split('.').next()).collect()
    }
}

/// The shape of a core field's value.
fn core_shape(field: &str) -> Shape {
    match field {
        "sprints" => {
            Shape::of::<SprintConfig>().with("defaults", Shape::of::<SprintDefaultsConfig>()).with("notifications", Shape::of::<SprintNotificationsConfig>())
        }
        "remotes" => Shape::named(Shape::of::<SyncRemoteConfig>().with("mapping", Shape::named(Shape::of::<SyncFieldMappingDetail>()))),
        "server_trusted_services" => Shape::named(Shape::of::<TrustedService>()),
        "auth_profiles" => Shape::named(Shape::of::<SyncAuthProfile>()),
        _ => Shape::Any,
    }
}

struct Check {
    is_global: bool,
    here: Known,
    elsewhere: Known,
    found: Vec<UnknownKey>,
}

impl Check {
    /// The keys of a section (`issue:`) or of the file itself.
    fn section(&mut self, prefix: &str, value: &Value) {
        for (key, value) in entries(value) {
            let path = format!("{prefix}{key}");
            let below = format!("{path}.");
            if let Some(shape) = self.here.field(&path).cloned() {
                let elsewhere = self.elsewhere.field(&path).cloned().unwrap_or(Shape::Any);
                self.value(&path, value, &shape, &elsewhere);
            } else if self.elsewhere.field(&path).is_some() {
                self.wrong_scope(path);
            } else if !self.here.keys_after(&below).is_empty() || !self.elsewhere.keys_after(&below).is_empty() {
                self.section(&below, value);
            } else if prefix.is_empty() && key.starts_with("agent") && crate::config::section::section().is_none() {
                // Kept as written for the crate that knows them (`RawSection`).
            } else {
                self.unknown(prefix, key, &self.here.keys_after(prefix));
            }
        }
    }

    /// The keys inside a field's value.
    fn value(&mut self, path: &str, value: &Value, shape: &Shape, elsewhere: &Shape) {
        if let (Value::Sequence(items), Shape::Keys(..)) = (value, shape) {
            for (index, item) in items.iter().enumerate() {
                self.value(&format!("{path}[{index}]"), item, shape, elsewhere);
            }
            return;
        }
        for (key, value) in entries(value) {
            let inner = format!("{path}.{key}");
            match shape {
                Shape::Any => return,
                Shape::Named(shape) => {
                    let elsewhere = if let Shape::Named(elsewhere) = elsewhere { elsewhere } else { &Shape::Any };
                    self.value(&inner, value, shape, elsewhere);
                }
                Shape::Keys(keys, _) if keys.contains(&key) => self.value(&inner, value, shape.at(key), elsewhere.at(key)),
                Shape::Keys(..) if elsewhere.keys().contains(&key) => self.wrong_scope(inner),
                Shape::Keys(keys, _) => self.unknown(&format!("{path}."), key, &keys.iter().copied().collect()),
            }
        }
    }

    fn wrong_scope(&mut self, path: String) {
        let reason = if self.is_global {
            "project only: it has no effect in the global config, set it in a project's config"
        } else {
            "global only: it has no effect in a project config, set it in the global config"
        };
        self.found.push(UnknownKey { path, reason: reason.to_string() });
    }

    /// `key` after `prefix` is not one of the `known` keys there.
    fn unknown(&mut self, prefix: &str, key: &str, known: &BTreeSet<&'static str>) {
        let path = format!("{prefix}{key}");
        let setting = lookup(flat_for_alias(&path).unwrap_or(&path));
        if let Some(meta) = setting
            && !(if self.is_global { meta.global } else { meta.project })
        {
            return self.wrong_scope(path);
        }
        let (what, meant) = match setting {
            Some(meta) => ("a name for `lotar config set` only, not a key of the file", meta.source.map(|(source, _)| source.to_string())),
            None => ("not a config key", closest(key, known).map(|known| format!("{prefix}{known}"))),
        };
        let hint = meant.map(|meant| format!("; did you mean '{meant}'?")).unwrap_or_default();
        self.found.push(UnknownKey { path, reason: format!("{what}, so it has no effect{hint}") });
    }
}

/// A mapping's keys and values; none for another value.
fn entries(value: &Value) -> impl Iterator<Item = (&str, &Value)> {
    value.as_mapping().into_iter().flatten().filter_map(|(key, value)| Some((key.as_str()?, value)))
}

/// The known key `key` may be a typo of, else the only one it is the start of
/// (`max_swap` for `max_swap_percent`).
fn closest(key: &str, known: &BTreeSet<&'static str>) -> Option<&'static str> {
    let typo = known.iter().filter_map(|known| Some((typo_distance(key, known)?, *known))).min();
    typo.map(|(_, known)| known).or_else(|| {
        let mut longer = known.iter().filter(|known| known.strip_prefix(key).is_some_and(|rest| rest.starts_with('_')));
        longer.next().filter(|_| longer.next().is_none()).copied()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::fields::config_fields;

    fn found(content: &str, is_global: bool) -> Vec<String> {
        unknown_keys(content, is_global).into_iter().map(|key| key.path).collect()
    }

    /// Every spelling a load applies is known; none of core's setters names a
    /// field no file key covers.
    #[test]
    fn every_loaded_spelling_is_known() {
        for is_global in [true, false] {
            let known = Known::of(is_global);
            for (path, _) in &known.paths {
                assert_eq!(found(&format!("{path}: null"), is_global), Vec::<String>::new(), "{path}");
            }
            for meta in config_fields().iter().filter(|meta| if is_global { meta.global } else { meta.project }) {
                let covered = known.field(meta.flat).is_some() || meta.source.is_some_and(|(path, _)| found(&format!("{path}: null"), is_global).is_empty());
                assert!(covered, "{} (global: {is_global})", meta.flat);
            }
        }
    }

    #[test]
    fn sections_of_an_unregistered_owner_are_left_alone() {
        assert_eq!(found("agent: { worktre: 1 }\nagents: { a: { x: 1 } }\nagentless: 1\nserver: { prot: 1 }", true), ["server.prot"]);
    }

    #[test]
    fn nested_values_are_checked_by_their_type() {
        let sync = "remotes: { a.b: { provider: github, repoo: x, mapping: { status: { feild: x }, title: name } } }\nsync.auth_profiles.me.tokn_env: X";
        assert_eq!(found(sync, false), ["remotes.a.b.repoo", "remotes.a.b.mapping.status.feild", "sync.auth_profiles.me.tokn_env"]);
        assert_eq!(found("sprints: { defaults: { lenght: 2w }, notification: {} }", true), ["sprints.defaults.lenght", "sprints.notification"]);
    }

    #[test]
    fn content_that_does_not_parse_has_no_unknown_keys() {
        for content in ["", "# nothing\n", "a: [", "- a\n", "1: 2"] {
            assert_eq!(found(content, true), Vec::<String>::new(), "{content:?}");
        }
    }
}
