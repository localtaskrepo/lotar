use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::types::TaskChangeLogEntry;

/// Warning raised while a sprint is created or canonicalized.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SprintCanonicalizationWarning {
    /// `plan.length` was provided together with `plan.ends_at`; `plan.length` was dropped.
    LengthDiscardedInFavorOfEndsAt,
    /// A configured default can't be used, so the new sprint goes without it (DEV-1970).
    DefaultNotApplied { message: String },
}

/// How every [`SprintCanonicalizationWarning::DefaultNotApplied`] message starts.
const DEFAULT_SETTING_PREFIX: &str = "sprints.defaults.";

impl SprintCanonicalizationWarning {
    /// The default `sprints.defaults.<key>` is not applied; `reason` names its
    /// value and what is accepted.
    pub fn default_not_applied(key: &str, reason: &str) -> Self {
        Self::DefaultNotApplied { message: format!("{DEFAULT_SETTING_PREFIX}{key} is not applied: {reason}") }
    }

    /// The warning with this [`Self::message`], as a running instance sends it.
    pub fn from_message(message: &str) -> Option<Self> {
        if message.starts_with(DEFAULT_SETTING_PREFIX) {
            return Some(Self::DefaultNotApplied { message: message.to_string() });
        }
        Some(Self::LengthDiscardedInFavorOfEndsAt).filter(|warning| warning.message() == message)
    }

    /// Stable machine-readable identifier for the warning variant.
    pub fn code(&self) -> &'static str {
        match self {
            SprintCanonicalizationWarning::LengthDiscardedInFavorOfEndsAt => "length_discarded_in_favor_of_ends_at",
            SprintCanonicalizationWarning::DefaultNotApplied { .. } => "default_not_applied",
        }
    }

    /// Human-friendly explanation suitable for CLI output.
    pub fn message(&self) -> &str {
        match self {
            SprintCanonicalizationWarning::LengthDiscardedInFavorOfEndsAt => "plan.length was ignored because plan.ends_at was provided.",
            SprintCanonicalizationWarning::DefaultNotApplied { message } => message,
        }
    }
}

/// Canonical representation of a sprint file stored under `.tasks/@sprints/<id>.yml`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Sprint {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub created: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub modified: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub plan: Option<SprintPlan>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub actual: Option<SprintActual>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub tasks: Vec<SprintTaskEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub history: Vec<SprintHistoryEntry>,

    /// User-owned YAML extensions, preserved across typed edits like `Task`.
    #[serde(flatten, default, serialize_with = "serialize_extra_fields")]
    pub extra_fields: BTreeMap<String, serde_yaml_ng::Value>,
}

fn is_builtin_sprint_key(key: &str) -> bool {
    matches!(key, "created" | "modified" | "plan" | "actual" | "tasks" | "history")
}

fn serialize_extra_fields<S: serde::Serializer>(fields: &BTreeMap<String, serde_yaml_ng::Value>, serializer: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    let mut map = serializer.serialize_map(None)?;
    for (key, value) in fields {
        // Programmatic extensions must never shadow a typed field, even when
        // the typed field is omitted because it is empty.
        if !is_builtin_sprint_key(key) {
            map.serialize_entry(key, value)?;
        }
    }
    map.end()
}

impl Sprint {
    /// Apply canonicalization rules before persisting to disk.
    pub fn canonicalize(&mut self) -> Vec<SprintCanonicalizationWarning> {
        let mut warnings = Vec::new();
        if let Some(plan) = &mut self.plan {
            warnings.extend(plan.canonicalize());
            if plan.is_empty() {
                self.plan = None;
            }
        }

        if let Some(actual) = &mut self.actual {
            actual.canonicalize();
            if actual.is_empty() {
                self.actual = None;
            }
        }

        self.canonicalize_tasks();

        // Drop empty history entries to keep diffs tidy.
        self.history.retain(|entry| !entry.at.is_empty() || entry.actor.is_some() || !entry.changes.is_empty());
        self.history.iter_mut().for_each(|entry| {
            entry.changes.retain(|change| change.old.is_some() || change.new.is_some() || !change.field.is_empty());
        });
        warnings
    }

    /// Serialize the sprint into canonical YAML.
    pub fn to_yaml(&self) -> Result<String, serde_yaml_ng::Error> {
        serde_yaml_ng::to_string(self)
    }

    /// Compute the file path for a sprint ID relative to a tasks root.
    pub fn path_for_id(tasks_root: &Path, sprint_id: u32) -> PathBuf {
        Self::dir(tasks_root).join(format!("{}.yml", sprint_id))
    }

    /// Return the sprint storage directory (`.tasks/@sprints`).
    pub fn dir(tasks_root: &Path) -> PathBuf {
        let target = tasks_root.join("@sprints");
        if target.exists() {
            return target;
        }

        let legacy = tasks_root.join("sprints");
        if legacy.exists() {
            if let Some(parent) = target.parent() {
                let _ = fs::create_dir_all(parent);
            }
            match fs::rename(&legacy, &target) {
                Ok(_) => return target,
                Err(err) => {
                    eprintln!("[lotar][warn] failed to migrate legacy .tasks/sprints directory: {}", err);
                    return legacy;
                }
            }
        }

        target
    }

    fn canonicalize_tasks(&mut self) {
        if self.tasks.is_empty() {
            return;
        }

        let mut seen: HashSet<String> = HashSet::new();
        let mut deduped: Vec<SprintTaskEntry> = Vec::with_capacity(self.tasks.len());

        for mut entry in self.tasks.drain(..) {
            entry.id = entry.id.trim().to_string();
            if entry.id.is_empty() {
                continue;
            }
            if seen.insert(entry.id.clone()) {
                deduped.push(entry);
            }
        }

        for entry in &mut deduped {
            entry.order = None;
        }

        self.tasks = deduped;
    }
}

/// Backlog sequence metadata, separate from numeric sprint membership files.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BacklogOrder {
    #[serde(default)]
    pub tasks: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub modified: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub history: Vec<SprintHistoryEntry>,
    #[serde(flatten, default)]
    pub extra_fields: BTreeMap<String, serde_yaml_ng::Value>,
}

impl BacklogOrder {
    pub fn path(tasks_root: &Path) -> PathBuf {
        tasks_root.join("@sprints").join("backlog.yml")
    }

    pub fn load(tasks_root: &Path) -> crate::errors::LoTaRResult<Self> {
        match fs::read_to_string(Self::path(tasks_root)) {
            Ok(contents) => Ok(crate::utils::yaml::from_str(&contents)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SprintTaskEntry {
    pub id: String,
    pub order: Option<u32>,
    /// Keys this version does not know, kept across edits (DEV-268).
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

impl Serialize for SprintTaskEntry {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if self.order.is_none() && self.extra.is_empty() {
            return serializer.serialize_str(self.id.as_str());
        }

        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        if let Some(order) = &self.order {
            map.serialize_entry("order", order)?;
        }
        for (key, value) in &self.extra {
            if key != "id" && key != "order" {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for SprintTaskEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct EntryVisitor;

        impl<'de> Visitor<'de> for EntryVisitor {
            type Value = SprintTaskEntry;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a sprint task entry as a string or map")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(SprintTaskEntry { id: value.to_string(), ..SprintTaskEntry::default() })
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(SprintTaskEntry { id: value, ..SprintTaskEntry::default() })
            }

            fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut id: Option<String> = None;
                let mut order: Option<u32> = None;
                let mut extra = BTreeMap::new();

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "id" => {
                            if id.is_some() {
                                return Err(de::Error::duplicate_field("id"));
                            }
                            id = Some(map.next_value()?);
                        }
                        "order" => {
                            if order.is_some() {
                                return Err(de::Error::duplicate_field("order"));
                            }
                            order = Some(map.next_value()?);
                        }
                        _ => {
                            let value: serde_yaml_ng::Value = map.next_value()?;
                            extra.insert(key, value);
                        }
                    }
                }

                let id = id.ok_or_else(|| de::Error::missing_field("id"))?;
                Ok(SprintTaskEntry { id, order, extra })
            }
        }

        deserializer.deserialize_any(EntryVisitor)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SprintPlan {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub length: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ends_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub starts_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub capacity: Option<SprintCapacity>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub overdue_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notes: Option<String>,
    /// Keys this version does not know, kept across edits (DEV-268).
    #[serde(flatten, default)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

impl SprintPlan {
    pub fn canonicalize(&mut self) -> Vec<SprintCanonicalizationWarning> {
        let mut warnings = Vec::new();
        self.normalize_text_fields();
        if self.ends_at.is_some() && self.length.is_some() {
            warnings.push(SprintCanonicalizationWarning::LengthDiscardedInFavorOfEndsAt);
            self.length = None;
        }

        if let Some(capacity) = &mut self.capacity {
            capacity.canonicalize();
            if capacity.is_empty() {
                self.capacity = None;
            }
        }

        warnings
    }

    fn is_empty(&self) -> bool {
        self.label.is_none()
            && self.goal.is_none()
            && self.length.is_none()
            && self.ends_at.is_none()
            && self.starts_at.is_none()
            && self.capacity.is_none()
            && self.overdue_after.is_none()
            && self.notes.is_none()
    }

    /// Whether any plan field carries a value; empty plans are pruned on
    /// write, so update patches use this to decide pruning.
    pub fn has_values(&self) -> bool {
        !self.is_empty()
    }

    fn normalize_text_fields(&mut self) {
        Self::normalize_text(&mut self.label);
        Self::normalize_text(&mut self.goal);
        Self::normalize_text(&mut self.length);
        Self::normalize_text(&mut self.ends_at);
        Self::normalize_text(&mut self.starts_at);
        Self::normalize_text(&mut self.overdue_after);
        Self::normalize_text(&mut self.notes);
    }

    fn normalize_text(target: &mut Option<String>) {
        if let Some(value) = target.take() {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                *target = None;
            } else if trimmed.len() == value.len() {
                *target = Some(value);
            } else {
                *target = Some(trimmed.to_string());
            }
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SprintCapacity {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub points: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub hours: Option<u32>,
}

impl SprintCapacity {
    fn canonicalize(&mut self) {
        if self.points == Some(0) {
            self.points = None;
        }
        if self.hours == Some(0) {
            self.hours = None;
        }
    }

    fn is_empty(&self) -> bool {
        self.points.is_none() && self.hours.is_none()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SprintActual {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub closed_at: Option<String>,
}

impl SprintActual {
    fn canonicalize(&mut self) {
        Self::normalize_text(&mut self.started_at);
        Self::normalize_text(&mut self.closed_at);
    }

    fn is_empty(&self) -> bool {
        self.started_at.is_none() && self.closed_at.is_none()
    }

    fn normalize_text(target: &mut Option<String>) {
        if let Some(value) = target.take() {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                *target = None;
            } else if trimmed.len() == value.len() {
                *target = Some(value);
            } else {
                *target = Some(trimmed.to_string());
            }
        }
    }
}

pub type SprintHistoryEntry = TaskChangeLogEntry;
