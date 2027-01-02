use crate::types::{Priority, TaskStatus, TaskType};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SprintDefaultsConfig {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub capacity_points: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub capacity_hours: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub length: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub overdue_after: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SprintNotificationsConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for SprintNotificationsConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SprintConfig {
    #[serde(default)]
    pub defaults: SprintDefaultsConfig,
    #[serde(default)]
    pub notifications: SprintNotificationsConfig,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SyncProvider {
    #[default]
    Jira,
    Github,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SyncWhenEmpty {
    Skip,
    Clear,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SyncFieldMappingDetail {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub set: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub when_empty: Option<SyncWhenEmpty>,
}

/// Issue fields a GitHub mapping can write; others are not sent.
pub const GITHUB_PUSH_FIELDS: &[&str] = &["title", "body", "description", "state", "status", "state_reason", "labels", "assignees", "milestone"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum SyncFieldMapping {
    Simple(String),
    Detailed(SyncFieldMappingDetail),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncRemoteConfig {
    pub provider: SyncProvider,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub filter: Option<String>,
    /// Push only tasks carrying one of these tags (case-insensitive); empty pushes every task (DEV-182).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub push_tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auth_profile: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mapping: BTreeMap<String, SyncFieldMapping>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SyncAuthProfile {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub provider: Option<SyncProvider>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub token_env: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub email_env: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub api_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SyncConfig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub remotes: BTreeMap<String, SyncRemoteConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub auth_profiles: BTreeMap<String, SyncAuthProfile>,
}

impl SyncConfig {
    pub fn is_empty(&self) -> bool {
        self.remotes.is_empty() && self.auth_profiles.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigurableField<T> {
    pub values: Vec<T>,
}

impl<T> Serialize for ConfigurableField<T>
where
    T: Serialize,
{
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.values.serialize(serializer)
    }
}

impl<'de, T> Deserialize<'de> for ConfigurableField<T>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let values = Vec::<T>::deserialize(deserializer)?;
        Ok(ConfigurableField { values })
    }
}

impl<T> ConfigurableField<T> where T: Clone + PartialEq + std::fmt::Debug + for<'de> serde::Deserialize<'de> {}

// Specialized implementation for String fields that support wildcard
// This will serialize as a direct array without the "values" wrapper
#[derive(Debug, Clone, PartialEq)]
pub struct StringConfigField {
    pub values: Vec<String>,
}

impl Serialize for StringConfigField {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.values.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for StringConfigField {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let values = Vec::<String>::deserialize(deserializer)?;
        Ok(StringConfigField { values })
    }
}

/// Properties of one tag (DEV-20). In YAML they sit in the `issue.tags` list
/// as objects, `- { name: ui, color: "#0ea5e9" }`, next to plain names;
/// loading splits them into `tag_properties` so `tags` stays a name list.
/// Unknown keys are kept, so newer properties survive older writers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TagProperties {
    /// `#rgb`, `#rrggbb`, or one of [`TAG_COLOR_NAMES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

impl TagProperties {
    pub fn is_empty(&self) -> bool {
        self.color.is_none() && self.extra.is_empty()
    }
}

/// Properties of one custom field (DEV-373). In YAML they sit in the
/// `custom.fields` list as objects, `- { name: affects, type: version }`,
/// next to plain names; loading splits them into `custom_field_properties`
/// so `custom_fields` stays a name list. Unknown keys are kept, so newer
/// properties survive older writers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CustomFieldProperties {
    /// One of [`CUSTOM_FIELD_TYPES`]; none means `text`.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub field_type: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

impl CustomFieldProperties {
    pub fn is_empty(&self) -> bool {
        self.field_type.is_none() && self.extra.is_empty()
    }

    pub fn kind(&self) -> CustomFieldType {
        self.field_type.as_deref().and_then(CustomFieldType::parse).unwrap_or_default()
    }
}

/// What a custom field holds (DEV-373).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CustomFieldType {
    /// Any value, matched as loose text.
    #[default]
    Text,
    /// Versions (`0.13.3`, `1.0.0-rc.1`, or a partial `0.13`), compared by
    /// semver precedence; see `utils::version`.
    Version,
}

/// The custom field types LoTaR understands.
pub const CUSTOM_FIELD_TYPES: &[&str] = &["text", "version"];

impl CustomFieldType {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "text" => Some(Self::Text),
            "version" => Some(Self::Version),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Version => "version",
        }
    }
}

/// Which custom fields the web UI offers in its pickers (DEV-485):
/// the ones `custom_fields` names, the ones tasks use, or both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CustomFieldsFrom {
    Config,
    Scanned,
    #[default]
    Both,
}

/// The `ui.custom_fields_from` values.
pub const CUSTOM_FIELDS_FROM_VALUES: &[&str] = &["config", "scanned", "both"];

impl CustomFieldsFrom {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "config" => Some(Self::Config),
            "scanned" => Some(Self::Scanned),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Scanned => "scanned",
            Self::Both => "both",
        }
    }
}

/// Named tag colours; the web UI maps each to a theme-friendly hex value.
pub const TAG_COLOR_NAMES: &[&str] = &[
    "red", "orange", "amber", "yellow", "lime", "green", "teal", "cyan", "sky", "blue", "indigo", "violet", "purple", "pink", "rose", "brown", "gray", "grey",
];

/// Whether `value` is a tag colour LoTaR understands.
pub fn is_valid_tag_color(value: &str) -> bool {
    let v = value.trim();
    if let Some(hex) = v.strip_prefix('#') {
        return matches!(hex.len(), 3 | 6) && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    TAG_COLOR_NAMES.contains(&v.to_ascii_lowercase().as_str())
}

impl StringConfigField {
    pub fn new_wildcard() -> Self {
        Self { values: vec!["*".to_string()] }
    }

    pub fn has_wildcard(&self) -> bool {
        self.values.contains(&"*".to_string())
    }

    pub fn get_suggestions(&self) -> Vec<String> {
        self.values.iter().filter(|v| *v != "*").cloned().collect()
    }
}

/// Equality is the no-op boundary for config mutations (DEV-102): a
/// candidate equal to the loaded raw configuration leaves the stored bytes,
/// mtime, caches, and events untouched. It compares the RAW override layer
/// (Option presence), so an explicit override equal to an inherited default
/// is a genuine provenance change, never a no-op.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectConfig {
    pub project_name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub review_reviewers: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_states: Option<ConfigurableField<TaskStatus>>,
    /// Explicit terminal states for this project. `None` inherits the
    /// effective global `issue.done_states`; when every layer is unset the
    /// completion policy infers done states from `issue_states` after
    /// project resolution. An explicit list is authoritative and must be a
    /// non-empty subset of the effective `issue_states`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_done_states: Option<ConfigurableField<TaskStatus>>,
    /// Statuses that mean a ticket waits for its assignee (DEV-1480): the
    /// web UI's "waiting for you" count and `/api/status` `waiting_count`.
    /// `None` inherits the global list; an empty list switches it off.
    /// Entries must be in the effective `issue_states`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_waiting_states: Option<ConfigurableField<TaskStatus>>,
    /// Statuses that mean a ticket waits for something other than a person,
    /// such as another ticket or a date (DEV-1482). With the waiting statuses
    /// they make `/api/status` `waiting`, Insights' waiting work and the
    /// statuses that run `agent.worktree.waiting_run`; a job held back for
    /// prerequisites sets the first. `None` inherits the global list; an
    /// empty list switches it off. Entries must be in the effective `issue_states`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_blocked_states: Option<ConfigurableField<TaskStatus>>,
    /// Statuses of a ticket an agent fixes (DEV-1495): a finding bundle in
    /// one takes new findings only through its running fix job.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_work_states: Option<ConfigurableField<TaskStatus>>,
    /// Statuses of a ticket an agent merges (DEV-1495): a job without a
    /// profile on such a ticket is a merge job. Same inheritance as
    /// `issue_waiting_states`; unset turns the role off.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_merging_states: Option<ConfigurableField<TaskStatus>>,
    /// Statuses of a ticket an agent reviews (DEV-1495): its job is a review.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_review_states: Option<ConfigurableField<TaskStatus>>,
    /// Statuses of a ticket closed without the work (DEV-1856): it is
    /// finished for its epic, and its finding isn't filed again.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_wont_do_states: Option<ConfigurableField<TaskStatus>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_types: Option<ConfigurableField<TaskType>>,
    /// Statuses in which a ticket waits for a person's review (DEV-2551): only
    /// its reporter and `review_reviewers` change its status or assignee.
    /// Unset, the built-in ones ([`crate::types::REVIEW_STATES`]); an empty list guards none.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub review_states: Option<ConfigurableField<TaskStatus>>,
    /// Types that count as bugs in the insights (DEV-1875); unset, the
    /// built-in type `Bug` does.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_bug_types: Option<ConfigurableField<TaskType>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_priorities: Option<ConfigurableField<Priority>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tags: Option<StringConfigField>,
    /// Per-tag properties (DEV-20), merged over the global ones per tag.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tag_properties: Option<BTreeMap<String, TagProperties>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default_assignee: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default_reporter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub members: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub strict_members: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_populate_members: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default_tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default_priority: Option<Priority>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default_status: Option<TaskStatus>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub custom_fields: Option<StringConfigField>,
    /// Per-field properties (DEV-373), merged over the global ones per field.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub custom_field_properties: Option<BTreeMap<String, CustomFieldProperties>>,
    /// Which custom fields the web UI offers (DEV-485).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ui_custom_fields_from: Option<CustomFieldsFrom>,
    /// Which waiting tickets are announced, as a list query; unset: all (DEV-2571).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notifications_waiting_filter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_set_reporter: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_reciprocal_relationships: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_link_mentions: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_assign_on_status: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_codeowners_assign: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_tags_from_path: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_branch_infer_type: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_branch_infer_status: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_branch_infer_priority: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_identity: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub auto_identity_git: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub scan_signal_words: Option<Vec<String>>, // case-insensitive signal words for scanner
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub scan_ticket_patterns: Option<Vec<String>>, // regex patterns to detect ticket keys
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub scan_enable_ticket_words: Option<bool>, // treat ticket keys as signal words when enabled
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub scan_enable_mentions: Option<bool>, // when true, add code references for existing keys found in source

    // Scan mutation policy (project-level override)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub scan_strip_attributes: Option<bool>,

    // Optional per-project branch alias maps
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub branch_type_aliases: Option<BTreeMap<String, TaskType>>, // token -> TaskType
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub branch_status_aliases: Option<BTreeMap<String, TaskStatus>>, // token -> TaskStatus
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub branch_priority_aliases: Option<BTreeMap<String, Priority>>, // token -> Priority

    // Attachments (project-level override)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub attachments_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub attachments_max_upload_mb: Option<i64>,

    // Sync reports (project-level override)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sync_reports_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sync_write_reports: Option<bool>,

    /// A registered section's keys (the `agent:` keys and `agents`,
    /// DEV-1506), written in their place among the others.
    #[serde(flatten)]
    pub agent_section: crate::config::section::ProjectSection,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub remotes: BTreeMap<String, SyncRemoteConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub auth_profiles: BTreeMap<String, SyncAuthProfile>,
}

impl ProjectConfig {
    pub fn new(project_name: String) -> Self {
        Self {
            project_name,
            review_reviewers: None,
            issue_states: None,
            issue_done_states: None,
            issue_waiting_states: None,
            issue_blocked_states: None,
            issue_work_states: None,
            issue_merging_states: None,
            issue_review_states: None,
            issue_wont_do_states: None,
            issue_types: None,
            issue_bug_types: None,
            review_states: None,
            issue_priorities: None,
            tags: None,
            default_assignee: None,
            default_reporter: None,
            members: None,
            strict_members: None,
            auto_populate_members: None,
            default_tags: None,
            default_priority: None,
            default_status: None,
            custom_fields: None,
            custom_field_properties: None,
            ui_custom_fields_from: None,
            notifications_waiting_filter: None,
            auto_set_reporter: None,
            auto_reciprocal_relationships: None,
            auto_link_mentions: None,
            auto_assign_on_status: None,
            auto_codeowners_assign: None,
            auto_tags_from_path: None,
            auto_branch_infer_type: None,
            auto_branch_infer_status: None,
            auto_branch_infer_priority: None,
            auto_identity: None,
            auto_identity_git: None,
            scan_signal_words: None,
            scan_ticket_patterns: None,
            scan_enable_ticket_words: None,
            scan_enable_mentions: None,
            scan_strip_attributes: None,
            branch_type_aliases: None,
            branch_status_aliases: None,
            branch_priority_aliases: None,
            tag_properties: None,

            attachments_dir: None,
            attachments_max_upload_mb: None,
            sync_reports_dir: None,
            sync_write_reports: None,
            agent_section: Default::default(),
            remotes: BTreeMap::new(),
            auth_profiles: BTreeMap::new(),
        }
    }
}

/// `repos` names (DEV-386): a letter or digit, then letters, digits, `.`, `_` or `-`.
pub fn is_repo_name(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The registered repositories whose task folders a server also serves.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ServeFolders {
    Names(Vec<String>),
    All(ServeAll),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ServeAll {
    All,
}

/// A local service whose writes lotar knows by a key file (DEV-2528).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustedService {
    /// The file with its key: an absolute path or one that starts with `~/`.
    #[serde(default)]
    pub key_file: String,
    /// The names it proves; what it writes under another one is unverified.
    #[serde(default)]
    pub users: Vec<String>,
}

/// Equality is the no-op boundary for config mutations (DEV-102); see
/// [`ProjectConfig`]. The one wrinkle is `server_port`: the deserialized
/// struct cannot distinguish an absent key from the built-in default, so
/// the candidate pipeline additionally treats an explicit port request as
/// a change while the raw file has no pin (DEV-71 `ServerPortSaveIntent`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GlobalConfig {
    #[serde(default = "default_port")]
    pub server_port: u16,
    /// The web UI's public address (`server.public_url`, DEV-332). When set,
    /// tasks carry their link `<public_url>/task/<ID>`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub server_public_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_serve: Option<ServeFolders>,
    /// Read through [`crate::config::instance::trusted_services`], never merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_trusted_services: Option<BTreeMap<String, TrustedService>>,
    #[serde(default = "default_project_name", rename = "default_project")]
    pub default_project: String,

    // Default configurations for all projects
    #[serde(default = "default_issue_states")]
    pub issue_states: ConfigurableField<TaskStatus>,
    /// Explicit global terminal states. `None` (key absent or null) keeps
    /// the legacy inferred completion policy; an explicit list is
    /// authoritative for every project that does not override it and must
    /// be a non-empty subset of `issue_states`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_done_states: Option<ConfigurableField<TaskStatus>>,
    /// Statuses that mean a ticket waits for its assignee (DEV-1480): the
    /// web UI's "waiting for you" count and `/api/status` `waiting_count`.
    /// `None` inherits the global list; an empty list switches it off.
    /// Entries must be in the effective `issue_states`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_waiting_states: Option<ConfigurableField<TaskStatus>>,
    /// Statuses that mean a ticket waits for something other than a person,
    /// such as another ticket or a date (DEV-1482). With the waiting statuses
    /// they make `/api/status` `waiting`, Insights' waiting work and the
    /// statuses that run `agent.worktree.waiting_run`; a job held back for
    /// prerequisites sets the first. `None` inherits the global list; an
    /// empty list switches it off. Entries must be in the effective `issue_states`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_blocked_states: Option<ConfigurableField<TaskStatus>>,
    /// Statuses of a ticket an agent fixes (DEV-1495): a finding bundle in
    /// one takes new findings only through its running fix job.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_work_states: Option<ConfigurableField<TaskStatus>>,
    /// Statuses of a ticket an agent merges (DEV-1495): a job without a
    /// profile on such a ticket is a merge job. Same inheritance as
    /// `issue_waiting_states`; unset turns the role off.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_merging_states: Option<ConfigurableField<TaskStatus>>,
    /// Statuses of a ticket an agent reviews (DEV-1495): its job is a review.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_review_states: Option<ConfigurableField<TaskStatus>>,
    /// Statuses of a ticket closed without the work (DEV-1856): it is
    /// finished for its epic, and its finding isn't filed again.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_wont_do_states: Option<ConfigurableField<TaskStatus>>,
    #[serde(default = "default_issue_types")]
    pub issue_types: ConfigurableField<TaskType>,
    /// Statuses in which a ticket waits for a person's review (DEV-2551): only
    /// its reporter and `review_reviewers` change its status or assignee.
    /// Unset, the built-in ones ([`crate::types::REVIEW_STATES`]); an empty list guards none.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub review_states: Option<ConfigurableField<TaskStatus>>,
    /// Types that count as bugs in the insights (DEV-1875); unset, the
    /// built-in type `Bug` does.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_bug_types: Option<ConfigurableField<TaskType>>,
    #[serde(default = "default_issue_priorities")]
    pub issue_priorities: ConfigurableField<Priority>,
    #[serde(default = "default_tags")]
    pub tags: StringConfigField,
    /// Per-tag properties (DEV-20).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tag_properties: BTreeMap<String, TagProperties>,

    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default_assignee: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default_reporter: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    #[serde(default)]
    pub strict_members: bool,
    #[serde(default = "default_true")]
    pub auto_populate_members: bool,
    #[serde(default = "default_true")]
    pub auto_set_reporter: bool,
    #[serde(default = "default_true")]
    pub auto_reciprocal_relationships: bool,
    #[serde(default = "default_true")]
    pub auto_link_mentions: bool,
    #[serde(default = "default_true")]
    pub auto_assign_on_status: bool,
    #[serde(default = "default_true")]
    pub auto_codeowners_assign: bool,
    #[serde(default = "default_true")]
    pub auto_tags_from_path: bool,
    #[serde(default = "default_true")]
    pub auto_branch_infer_type: bool,
    #[serde(default = "default_true")]
    pub auto_branch_infer_status: bool,
    #[serde(default = "default_true")]
    pub auto_branch_infer_priority: bool,
    #[serde(default = "default_priority")]
    pub default_priority: Priority,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default_status: Option<TaskStatus>,
    #[serde(default = "default_custom_fields")]
    pub custom_fields: StringConfigField,
    /// Per-field properties such as the type (DEV-373).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_field_properties: BTreeMap<String, CustomFieldProperties>,
    /// Which custom fields the web UI offers (DEV-485).
    #[serde(default)]
    pub ui_custom_fields_from: CustomFieldsFrom,
    /// Which waiting tickets are announced, as a list query; unset: all (DEV-2571).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub notifications_waiting_filter: Option<String>,
    #[serde(default = "default_scan_signal_words")]
    pub scan_signal_words: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub scan_ticket_patterns: Option<Vec<String>>,
    #[serde(default)]
    pub scan_enable_ticket_words: bool,
    #[serde(default = "default_true")]
    pub scan_enable_mentions: bool,

    #[serde(default)]
    pub sprints: SprintConfig,

    // Scan mutation policy
    #[serde(default = "default_true")]
    pub scan_strip_attributes: bool,

    // Branch alias maps (global-level)
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub branch_type_aliases: BTreeMap<String, TaskType>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub branch_status_aliases: BTreeMap<String, TaskStatus>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub branch_priority_aliases: BTreeMap<String, Priority>,

    // Automation toggles
    #[serde(default = "default_true")]
    pub auto_identity: bool,
    #[serde(default = "default_true")]
    pub auto_identity_git: bool,

    // Attachments
    #[serde(default = "default_attachments_dir")]
    pub attachments_dir: String,

    /// Maximum upload size in megabytes.
    /// - `10` (default): allow up to 10 MiB
    /// - `0`: disable uploads
    /// - `-1`: unlimited
    #[serde(default = "default_attachments_max_upload_mb")]
    pub attachments_max_upload_mb: i64,

    // Sync reports
    #[serde(default = "default_sync_reports_dir")]
    pub sync_reports_dir: String,
    #[serde(default = "default_true")]
    pub sync_write_reports: bool,

    /// A registered section's keys (the `agent:` keys and `agents`,
    /// DEV-1506), written in their place among the others.
    #[serde(flatten)]
    pub agent_section: crate::config::section::GlobalSection,

    /// Web UI branding (DEV-218): default theme, display name, and logo/icon
    /// images given as paths relative to the repository.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ui_theme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ui_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ui_logo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ui_logo_dark: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ui_icon: Option<String>,
    /// A repository skin: CSS that sets theme variables (DEV-220).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ui_theme_file: Option<String>,

    /// Optional path to a directory containing custom web UI assets.
    /// When set and the path exists, the server will serve files from this directory
    /// before falling back to the bundled UI. This allows using a custom or development UI.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub web_ui_path: Option<String>,

    /// The instance a folder no hub serves takes its shared settings from
    /// (DEV-1303): a repository or tasks folder, read from the folder's own
    /// `config.yml` only. See [`crate::config::instance::named`].
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub instance: Option<String>,

    /// Other repositories' LoTaR task folders by name, for relationships like
    /// `depends_on: [lotar:DEV-374]` (DEV-386). A path names the repository
    /// (its `.tasks` folder is used) or the tasks folder itself.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repos: BTreeMap<String, String>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub remotes: BTreeMap<String, SyncRemoteConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub auth_profiles: BTreeMap<String, SyncAuthProfile>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolvedConfig {
    /// Project-only named reviewers; empty preserves reporter-only authorization.
    pub review_reviewers: Vec<String>,
    pub server_port: u16,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub server_public_url: Option<String>,
    pub default_project: String,
    pub issue_states: ConfigurableField<TaskStatus>,
    /// Effective explicit terminal states (project override > env > home >
    /// global). `None` means no layer set them and the completion policy
    /// infers done states from `issue_states` after project resolution.
    pub issue_done_states: Option<ConfigurableField<TaskStatus>>,
    /// Effective waiting statuses (project override > env > home > global);
    /// `None` when no layer sets them: nothing counts as waiting.
    pub issue_waiting_states: Option<ConfigurableField<TaskStatus>>,
    /// Effective blocked statuses, resolved like the waiting ones (DEV-1482).
    pub issue_blocked_states: Option<ConfigurableField<TaskStatus>>,
    /// Effective workflow status roles (DEV-1495), resolved like
    /// `issue_waiting_states`; `None`: the role is off.
    pub issue_work_states: Option<ConfigurableField<TaskStatus>>,
    pub issue_merging_states: Option<ConfigurableField<TaskStatus>>,
    pub issue_review_states: Option<ConfigurableField<TaskStatus>>,
    pub issue_wont_do_states: Option<ConfigurableField<TaskStatus>>,
    pub issue_types: ConfigurableField<TaskType>,
    pub review_states: Option<ConfigurableField<TaskStatus>>,
    pub issue_bug_types: Option<ConfigurableField<TaskType>>,
    pub issue_priorities: ConfigurableField<Priority>,
    pub tags: StringConfigField,
    /// Effective per-tag properties: global, then project entries per tag.
    pub tag_properties: BTreeMap<String, TagProperties>,
    pub default_assignee: Option<String>,
    pub default_reporter: Option<String>,
    pub default_tags: Vec<String>,
    pub members: Vec<String>,
    pub strict_members: bool,
    pub auto_populate_members: bool,
    pub auto_set_reporter: bool,
    pub auto_reciprocal_relationships: bool,
    pub auto_link_mentions: bool,
    pub auto_assign_on_status: bool,
    pub auto_codeowners_assign: bool,
    pub default_priority: Priority,
    pub default_status: Option<TaskStatus>,
    pub custom_fields: StringConfigField,
    /// Effective per-field properties: global, then project entries per field.
    pub custom_field_properties: BTreeMap<String, CustomFieldProperties>,
    pub ui_custom_fields_from: CustomFieldsFrom,
    /// Which waiting tickets are announced, as a list query; unset: all (DEV-2571).
    pub notifications_waiting_filter: Option<String>,
    pub scan_signal_words: Vec<String>,
    pub scan_strip_attributes: bool,
    // Effective scanner options
    pub scan_ticket_patterns: Option<Vec<String>>, // effective patterns if configured
    pub scan_enable_ticket_words: bool,
    pub scan_enable_mentions: bool,

    pub sprint_defaults: SprintDefaultsConfig,
    pub sprint_notifications: SprintNotificationsConfig,

    // Automation toggles (effective)
    pub auto_identity: bool,
    pub auto_identity_git: bool,
    pub auto_tags_from_path: bool,
    pub auto_branch_infer_type: bool,
    pub auto_branch_infer_status: bool,
    pub auto_branch_infer_priority: bool,

    // Effective alias maps
    pub branch_type_aliases: BTreeMap<String, TaskType>,
    pub branch_status_aliases: BTreeMap<String, TaskStatus>,
    pub branch_priority_aliases: BTreeMap<String, Priority>,

    // Attachments
    pub attachments_dir: String,
    pub attachments_max_upload_mb: i64,

    // Sync reports
    pub sync_reports_dir: String,
    pub sync_write_reports: bool,

    /// A registered section's resolved keys (DEV-1506).
    #[serde(flatten)]
    pub agent_section: crate::config::section::ResolvedSection,

    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub remotes: BTreeMap<String, SyncRemoteConfig>,

    /// Web UI branding shared by everyone using the repository (DEV-218).
    #[serde(default)]
    pub ui: UiSettings,
}

/// Repository-wide web UI branding (`ui.*` in the global config).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSettings {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub theme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub logo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub logo_dark: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub theme_file: Option<String>,
}

impl ResolvedConfig {
    /// Whether `name` (without the leading `@`) is an assignable profile of
    /// the registered section, else a name under `agents`.
    pub fn is_agent(&self, name: &str) -> bool {
        crate::config::section::is_agent(&self.agent_section, name)
    }

    /// The configured statuses in which a ticket waits for its assignee
    /// (`issue.waiting_states`, DEV-1480); empty when unset.
    pub fn waiting_states(&self) -> &[TaskStatus] {
        self.issue_waiting_states.as_ref().map_or(&[], |states| &states.values)
    }

    /// The configured statuses in which a ticket waits for something other
    /// than a person (`issue.blocked_states`, DEV-1482); empty when unset.
    pub fn blocked_states(&self) -> &[TaskStatus] {
        self.issue_blocked_states.as_ref().map_or(&[], |states| &states.values)
    }

    /// Whether `status` is in `issue.work_states`, case aside (DEV-1495).
    pub fn is_work_state(&self, status: &str) -> bool {
        states_contain(self.issue_work_states.as_ref(), status)
    }

    /// Whether `status` is in `issue.merging_states`, case aside (DEV-1495).
    pub fn is_merging_state(&self, status: &str) -> bool {
        states_contain(self.issue_merging_states.as_ref(), status)
    }

    /// Whether `status` is in `issue.review_states`, case aside (DEV-1495).
    pub fn is_review_state(&self, status: &str) -> bool {
        states_contain(self.issue_review_states.as_ref(), status)
    }

    /// Whether `status` is in `issue.wont_do_states`, case aside (DEV-1856).
    pub fn is_wont_do_state(&self, status: &str) -> bool {
        states_contain(self.issue_wont_do_states.as_ref(), status)
    }

    /// Whether a ticket in `status` waits for a person's review (DEV-2551), case
    /// aside: `review.states`, unset the built-in review statuses.
    pub fn awaits_review(&self, status: &TaskStatus) -> bool {
        match &self.review_states {
            Some(_) => states_contain(self.review_states.as_ref(), status.as_str()),
            None => crate::types::REVIEW_STATES.iter().any(|state| status.eq_ignore_case(state)),
        }
    }

    /// The types that count as bugs (DEV-1875): `issue.bug_types`, unset the
    /// built-in type `Bug`.
    pub fn bug_types(&self) -> Vec<TaskType> {
        self.issue_bug_types.as_ref().map_or_else(|| vec![TaskType::from(crate::types::BUG_TYPE)], |list| list.values.clone())
    }

    /// The type of a custom field, by name ignoring case (DEV-373); fields
    /// without one hold text.
    pub fn custom_field_type(&self, name: &str) -> CustomFieldType {
        let name = name.trim();
        self.custom_field_properties.iter().find(|(field, _)| crate::types::eq_letters(field, name)).map(|(_, props)| props.kind()).unwrap_or_default()
    }

    /// The task's web link when `server.public_url` is set: the same link
    /// the web UI's "copy link" builds (DEV-332).
    pub fn task_url(&self, id: &str) -> Option<String> {
        let base = self.server_public_url.as_deref().filter(|base| public_url_problem(base).is_none())?;
        Some(format!("{}/task/{}", base.trim_end_matches('/'), id))
    }

    /// `default.status` in the spelling of `issue.states`, in any letter case,
    /// else the first state (DEV-1924).
    pub fn effective_default_status(&self) -> Option<TaskStatus> {
        let states = &self.issue_states.values;
        let configured = self.default_status.as_ref().and_then(|wanted| states.iter().find(|state| state.eq_ignore_case(wanted.as_str())));
        configured.or_else(|| states.first()).cloned()
    }

    /// `default.priority` in the spelling of `issue.priorities`, in any letter
    /// case, else the first priority (DEV-1924).
    pub fn effective_default_priority(&self) -> Option<Priority> {
        let priorities = &self.issue_priorities.values;
        let configured = priorities.iter().find(|priority| priority.eq_ignore_case(self.default_priority.as_str()));
        configured.or_else(|| priorities.first()).cloned()
    }

    /// Feature when the project allows it, else the first configured type. A
    /// template may list Epic first, and an Epic starts no agent job (DEV-1715).
    /// A new ticket's branch comes before this: `task_intel::default_task_type_for_new`.
    pub fn effective_default_task_type(&self) -> Option<TaskType> {
        let first = self.issue_types.values.first()?;
        Some(TaskType::parse_with_config("Feature", self).unwrap_or_else(|_| first.clone()))
    }
}

/// Why a `server.public_url` value cannot prefix task links, if it cannot.
pub fn public_url_problem(value: &str) -> Option<String> {
    let host = value.strip_prefix("https://").or_else(|| value.strip_prefix("http://"));
    match host {
        Some(rest) if !rest.is_empty() && !rest.starts_with('/') && !value.contains(['?', '#']) && !value.contains(char::is_whitespace) => None,
        _ => {
            Some(format!("server.public_url must be an http:// or https:// address without query or fragment, like https://lotar.example.com (got '{value}')"))
        }
    }
}

/// Review authority accepts named literals only, never identity directives or wildcards.
pub fn normalize_review_reviewers(values: &[String]) -> Result<Vec<String>, ConfigError> {
    let mut normalized = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for value in values {
        let value = value.trim();
        if value.is_empty() || value.starts_with('@') || value.contains('*') {
            return Err(ConfigError::PolicyError("review.reviewers must contain nonblank named identities, not @ directives or wildcards".to_string()));
        }
        if seen.insert(value.to_lowercase()) {
            normalized.push(value.to_string());
        }
    }
    Ok(normalized)
}

#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error),
    ParseError(String),
    FileNotFound(String),
    /// An effective configuration value is invalid at read time (DEV-21:
    /// hand-edited explicit completion policy). Fail-closed signal: callers
    /// must not silently fall back to another policy for these errors.
    PolicyError(String),
    /// The config file changed since the caller read it (`expected_version`,
    /// DEV-2271). Nothing was written.
    Conflict(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::Io(err) => write!(f, "IO Error: {}", err),
            ConfigError::ParseError(msg) => write!(f, "Parse Error: {}", msg),
            ConfigError::FileNotFound(msg) => write!(f, "Config file not found: {}", msg),
            ConfigError::PolicyError(msg) => write!(f, "Invalid configuration policy: {}", msg),
            ConfigError::Conflict(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ConfigError {
    fn from(err: std::io::Error) -> Self {
        ConfigError::Io(err)
    }
}

impl ConfigError {
    /// The error of a config parsed from `path`, naming that file. A read
    /// error stays as it is.
    pub fn in_file(self, path: &std::path::Path) -> Self {
        match self {
            ConfigError::ParseError(detail) => ConfigError::ParseError(format!("{detail} ({})", path.display())),
            ConfigError::PolicyError(detail) => ConfigError::PolicyError(format!("{detail} ({})", path.display())),
            other => other,
        }
    }

    /// `err` with what failed in front of its message; its kind stays.
    pub(crate) fn io(context: &str, err: &std::io::Error) -> Self {
        ConfigError::Io(std::io::Error::new(err.kind(), format!("{context}: {err}")))
    }
}

// Default value functions
/// Whether an optional status list holds `status`, case aside.
fn states_contain(states: Option<&ConfigurableField<TaskStatus>>, status: &str) -> bool {
    states.is_some_and(|states| states.values.iter().any(|state| state.eq_ignore_case(status)))
}

fn default_port() -> u16 {
    8080
}
fn default_project_name() -> String {
    // Don't default to "auto" - this should only be set during initial config creation
    // with actual auto-detection. Empty string means no default project is set.
    String::new()
}
fn default_priority() -> Priority {
    Priority::from("Medium")
}

fn default_issue_states() -> ConfigurableField<TaskStatus> {
    ConfigurableField { values: vec![TaskStatus::from("Todo"), TaskStatus::from("InProgress"), TaskStatus::from("NeedsReview"), TaskStatus::from("Done")] }
}

fn default_issue_types() -> ConfigurableField<TaskType> {
    ConfigurableField { values: vec![TaskType::from("Feature"), TaskType::from("Bug"), TaskType::from("Chore"), TaskType::from(crate::types::EPIC_TYPE)] }
}

fn default_issue_priorities() -> ConfigurableField<Priority> {
    ConfigurableField { values: vec![Priority::from("Low"), Priority::from("Medium"), Priority::from("High")] }
}

fn default_tags() -> StringConfigField {
    StringConfigField::new_wildcard()
}

fn default_custom_fields() -> StringConfigField {
    StringConfigField::new_wildcard()
}

fn default_scan_signal_words() -> Vec<String> {
    vec!["TODO".to_string(), "FIXME".to_string(), "HACK".to_string(), "BUG".to_string(), "NOTE".to_string()]
}

fn default_attachments_dir() -> String {
    "@attachments".to_string()
}

fn default_sync_reports_dir() -> String {
    "@reports".to_string()
}

fn default_attachments_max_upload_mb() -> i64 {
    10
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            server_port: default_port(),
            server_public_url: None,
            server_serve: None,
            server_trusted_services: None,
            default_project: default_project_name(),
            issue_states: default_issue_states(),
            issue_done_states: None,
            issue_waiting_states: None,
            issue_blocked_states: None,
            issue_work_states: None,
            issue_merging_states: None,
            issue_review_states: None,
            issue_wont_do_states: None,
            issue_types: default_issue_types(),
            issue_bug_types: None,
            review_states: None,
            issue_priorities: default_issue_priorities(),
            tags: default_tags(),
            tag_properties: BTreeMap::new(),
            default_assignee: None,
            default_reporter: None,
            default_tags: Vec::new(),
            members: Vec::new(),
            strict_members: false,
            auto_populate_members: true,
            auto_set_reporter: true,
            auto_reciprocal_relationships: true,
            auto_link_mentions: true,
            auto_assign_on_status: true,
            auto_codeowners_assign: true,
            auto_tags_from_path: true,
            auto_branch_infer_type: true,
            auto_branch_infer_status: true,
            auto_branch_infer_priority: true,
            default_priority: default_priority(),
            default_status: None,
            custom_fields: default_custom_fields(),
            custom_field_properties: BTreeMap::new(),
            ui_custom_fields_from: CustomFieldsFrom::default(),
            notifications_waiting_filter: None,
            scan_signal_words: default_scan_signal_words(),
            scan_ticket_patterns: None,
            scan_enable_ticket_words: true,
            scan_enable_mentions: true,
            sprints: SprintConfig::default(),
            // scan mutation policy
            scan_strip_attributes: true,
            branch_type_aliases: BTreeMap::new(),
            branch_status_aliases: BTreeMap::new(),
            branch_priority_aliases: BTreeMap::new(),
            auto_identity: true,
            auto_identity_git: true,
            attachments_dir: default_attachments_dir(),
            attachments_max_upload_mb: default_attachments_max_upload_mb(),
            sync_reports_dir: default_sync_reports_dir(),
            sync_write_reports: true,
            agent_section: Default::default(),
            ui_theme: None,
            ui_name: None,
            ui_logo: None,
            ui_logo_dark: None,
            ui_icon: None,
            ui_theme_file: None,
            web_ui_path: None,
            instance: None,
            repos: BTreeMap::new(),
            remotes: BTreeMap::new(),
            auth_profiles: BTreeMap::new(),
        }
    }
}

fn default_true() -> bool {
    true
}
