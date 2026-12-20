use crate::types::{Priority, TaskStatus, TaskType};
use indexmap::IndexMap;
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AgentToolsConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disallowed: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AgentMcpConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// Connect LoTaR's own MCP server (`lotar mcp`, bound to the job's tasks
    /// directory) so the agent reads and updates its ticket through tools.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lotar: bool,
}

/// What an agent run may do without asking (DEV-199). harnessmux maps the
/// level onto each agent's own mode (DEV-503).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AgentPermissions {
    /// Read and plan only; no edits or commands that change anything.
    ReadOnly,
    /// Edit files and run commands in the job's working directory. The
    /// default.
    #[default]
    Workspace,
    /// Approve everything, without sandboxing. Only for isolated machines.
    Full,
}

/// Which agent session a job runs in (DEV-368, DEV-503).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AgentSession {
    /// A new session. The default.
    #[default]
    New,
    /// The next turn of the ticket's session of the same agent profile (the
    /// harnessmux session `<ticket>-<profile>`), else of the ticket's newest
    /// session, when it exists and runs the same agent; otherwise a new
    /// session.
    Continue,
    /// A new session, like `new`. For a reviewer that must not check its own
    /// work.
    Fresh,
}

impl AgentSession {
    /// The names the CLI and config accept.
    pub const NAMES: [&'static str; 3] = ["new", "continue", "fresh"];
}

impl std::str::FromStr for AgentSession {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "new" => Ok(Self::New),
            "continue" => Ok(Self::Continue),
            "fresh" => Ok(Self::Fresh),
            other => Err(format!("unknown session '{other}' (expected {})", Self::NAMES.join(", "))),
        }
    }
}

/// What a job does when its agent asks for permission (DEV-503).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AgentPermissionPolicy {
    Deny,
    /// Allow reads, deny the rest. The default for `read-only`.
    AllowReads,
    /// The default for `workspace` and `full`, whose agent modes already limit
    /// what the agent asks for.
    Allow,
    /// Show the request as a question in the job view and wait for an answer.
    Ask,
}

/// What an agent profile runs: the harnessmux agent of the same name, or
/// `command`, a program of the profile's own (DEV-503).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRunnerKind {
    Codex,
    Claude,
    Copilot,
    Gemini,
    Cursor,
    Amp,
    Droid,
    Opencode,
    Kilo,
    Antigravity,
    /// T3 Code threads, through T3's CLI.
    T3,
    Command,
}

impl AgentRunnerKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Copilot => "copilot",
            Self::Gemini => "gemini",
            Self::Cursor => "cursor",
            Self::Amp => "amp",
            Self::Droid => "droid",
            Self::Opencode => "opencode",
            Self::Kilo => "kilo",
            Self::Antigravity => "antigravity",
            Self::T3 => "t3",
            Self::Command => "command",
        }
    }

    /// Every runner a profile may name.
    pub const ALL: [AgentRunnerKind; 12] = [
        Self::Claude,
        Self::Codex,
        Self::Copilot,
        Self::Gemini,
        Self::Cursor,
        Self::Amp,
        Self::Droid,
        Self::Opencode,
        Self::Kilo,
        Self::Antigravity,
        Self::T3,
        Self::Command,
    ];

    /// The names of [`Self::ALL`], in the same order.
    pub const NAMES: [&'static str; Self::ALL.len()] = {
        let mut names = [""; Self::ALL.len()];
        let mut index = 0;
        while index < names.len() {
            names[index] = Self::ALL[index].as_str();
            index += 1;
        }
        names
    };
}

impl std::str::FromStr for AgentRunnerKind {
    type Err = ();

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_lowercase().as_str() {
            "codex" => Ok(Self::Codex),
            "claude" => Ok(Self::Claude),
            "copilot" => Ok(Self::Copilot),
            "gemini" => Ok(Self::Gemini),
            "cursor" | "cursor-agent" => Ok(Self::Cursor),
            "amp" => Ok(Self::Amp),
            "droid" => Ok(Self::Droid),
            "opencode" => Ok(Self::Opencode),
            "kilo" | "kilocode" => Ok(Self::Kilo),
            "antigravity" | "agy" => Ok(Self::Antigravity),
            "t3" | "t3code" => Ok(Self::T3),
            "command" => Ok(Self::Command),
            _ => Err(()),
        }
    }
}

/// Where a profile's jobs start in the queue (DEV-1243).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentQueuePlace {
    /// By priority, then kind, then arrival.
    #[default]
    Normal,
    /// Before every job of a profile not `first`, also across the machine's
    /// tasks folders at the provider gate.
    First,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUsageFallback {
    /// A t3 profile's T3 Code provider instance; a headless profile's
    /// runner, which `runner` names too (DEV-1085).
    #[serde(alias = "runner")]
    pub provider: String,
    pub model: String,
}

/// A profile's `usage_fallback`: one entry, or an ordered list a held or
/// full provider's job tries in turn (DEV-1085). Written back as it was read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentUsageFallbacks {
    One(AgentUsageFallback),
    List(Vec<AgentUsageFallback>),
}

impl AgentUsageFallbacks {
    pub fn entries(&self) -> &[AgentUsageFallback] {
        match self {
            Self::One(entry) => std::slice::from_ref(entry),
            Self::List(entries) => entries,
        }
    }

    pub fn entries_mut(&mut self) -> &mut [AgentUsageFallback] {
        match self {
            Self::One(entry) => std::slice::from_mut(entry),
            Self::List(entries) => entries,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AgentProfileDetail {
    /// Required, unless `extends` gives it or the profile is `abstract`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub runner: String,
    /// The profile whose keys this one takes where it doesn't write them
    /// (DEV-1369). Each key this profile writes replaces the parent's whole.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub extends: Option<String>,
    /// Only a parent for `extends`: no job runs on it and it can't be assigned.
    #[serde(rename = "abstract", skip_serializing_if = "std::ops::Not::not", default)]
    pub is_abstract: bool,
    /// What the profile is for, shown under its name in the assignee picker
    /// and matched by its search (DEV-768).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub description: Option<String>,
    /// Defaults to `workspace` when omitted.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub permissions: Option<AgentPermissions>,
    /// Model as the agent lists it (for example `sonnet`, `gpt-5.5`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub model: Option<String>,
    /// Reasoning effort: low, medium, high, xhigh or max (any value for
    /// `command`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort: Option<String>,
    /// Provider the model runs on. Only the t3 runner uses it: a T3 Code
    /// provider instance id such as `claudeAgent` or `codex`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub provider: Option<String>,
    /// Providers and models, in order, for a job whose provider is held or
    /// has no free `agent.provider_gate` slot (DEV-986, DEV-1085).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub usage_fallback: Option<AgentUsageFallbacks>,
    /// Providers whose own fixes this profile must not review (DEV-1368):
    /// when the ticket's `fix_provider` is one of them, a job on this
    /// profile skips the profile's provider and the `usage_fallback`
    /// entries on it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub avoid_author: Vec<String>,
    /// The quota function the profile's jobs spend their provider's limit
    /// for, such as `research` (DEV-1010): a hold set for that function
    /// (`lotar agent queue hold claude --function research`) holds them and
    /// no other job. Unset: no function hold applies to them.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub quota_function: Option<String>,
    /// `first`: the profile's jobs start before every other job in their
    /// queue and take the next free `agent.provider_gate` slot on the
    /// machine before any other folder's waiting job (DEV-1243).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub queue: Option<AgentQueuePlace>,
    /// `true`: the profile's jobs add almost no CPU here (an agent that
    /// reads and edits a ticket, such as inbox triage), so the memory gate's
    /// CPU load hold and the load supervisor don't hold them; memory, swap
    /// and disk still do (DEV-1266). Never for a merge job.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub light: bool,
    /// `continue` runs the job in the ticket's session of this profile.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub session: Option<AgentSession>,
    /// A `continue` job resumes the session only when its last turn ended at
    /// most this many minutes ago, else it starts a new one with a handoff
    /// (DEV-603): the agent's prompt cache has expired by then. Default 55;
    /// 0 never resumes.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub continue_within_minutes: Option<u64>,
    /// How many of the ticket's newest recent-context entries (prompts and
    /// replies) the job's prompt carries, each cut (DEV-620). Default 2.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub context_entries: Option<usize>,
    /// The prompt carries the ticket's history as before DEV-620: every
    /// stored recent-context entry, uncut, and no comments. Wins over
    /// `context_entries`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub full_history: Option<bool>,
    /// The T3 Code thread's title, with the ticket's `${{...}}` templates
    /// filled in when the job starts (`t3` runner, DEV-619). Unset or empty:
    /// `<ID> <title>`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub thread_name: Option<String>,
    /// What the job does when the agent asks for permission.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub on_permission: Option<AgentPermissionPolicy>,
    /// The job's turn is cancelled and the job fails once the cost the agent
    /// reports passes this (DEV-511).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub max_budget_usd: Option<f64>,
    /// A job whose agent sends nothing (no event, no output line) for this
    /// many seconds fails as stalled, so `job_failed` rules decide (DEV-682).
    /// Unset or 0: no limit. A question waiting for an answer doesn't count.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub stall_timeout_seconds: Option<u64>,
    /// A job that runs longer than this many minutes fails, so `job_failed`
    /// rules decide (DEV-1207). Unset or 0: no limit. Time the load
    /// supervisor paused the job or a question waited doesn't count.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub max_runtime_minutes: Option<u64>,
    /// The agent's own ACP config options, id to value (`harnessmux
    /// capabilities <agent>` lists them), set after `model` and `effort`: for
    /// values outside low..max such as Codex's `reasoning_effort: ultra`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "scalar_map")]
    pub options: BTreeMap<String, String>,
    /// The program of a `command` runner. For the other runners it replaces
    /// the harnessmux agent's command (DEV-512).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub command: Option<String>,
    /// The program's arguments; without `command`, they go after the harnessmux
    /// agent's command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tools: Option<AgentToolsConfig>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub mcp: Option<AgentMcpConfig>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub instructions: Option<AgentInstructionsConfig>,
    /// A host of `agent.hosts` (DEV-901) the profile's jobs may run on when
    /// this machine has no free slot. Only T3 profiles; never command or merge.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub host: Option<String>,
    /// The keys the config file writes (DEV-1369).
    #[serde(skip)]
    pub written_keys: WrittenKeys,
}

/// The keys a profile's config file writes, in its order, also those at
/// their default (`light: false`, `args: []`, `env: {}`): each replaces the
/// parent's under `extends` and is written back by `config set` (DEV-1369).
/// Not part of the profile's value: two profiles that differ only here are
/// equal.
#[derive(Debug, Clone, Default)]
pub struct WrittenKeys(pub Vec<String>);

impl PartialEq for WrittenKeys {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// Each profile as its file writes it, keys at their default included (DEV-1376).
fn serialize_written_profiles<S: serde::Serializer>(profiles: &IndexMap<String, AgentProfileDetail>, serializer: S) -> Result<S::Ok, S::Error> {
    use serde::ser::{Error, SerializeMap};
    let mut map = serializer.serialize_map(Some(profiles.len()))?;
    for (name, profile) in profiles {
        map.serialize_entry(name, &profile.written_mapping().map_err(S::Error::custom)?)?;
    }
    map.end()
}

impl AgentProfileDetail {
    /// The profile as its file writes it, in the file's order: the keys it
    /// sets, also those [`WrittenKeys`] holds at their default, which
    /// serializing leaves out.
    pub fn written_mapping(&self) -> Result<serde_yaml_ng::Mapping, serde_yaml_ng::Error> {
        use serde_yaml_ng::Value;
        let Value::Mapping(mut keys) = serde_yaml_ng::to_value(self)? else {
            return Ok(serde_yaml_ng::Mapping::new());
        };
        let mut written = serde_yaml_ng::Mapping::new();
        for key in &self.written_keys.0 {
            let value = match (keys.remove(key.as_str()), key.as_str()) {
                (Some(value), _) => value,
                (None, "abstract" | "light") => Value::Bool(false),
                (None, "args") => Value::Sequence(Vec::new()),
                (None, "env" | "options") => Value::Mapping(serde_yaml_ng::Mapping::new()),
                (None, _) => continue,
            };
            written.insert(Value::String(key.clone()), value);
        }
        written.extend(keys);
        Ok(written)
    }
}

/// The profile `name` with its `extends` chain resolved (DEV-1369): each
/// top-level key the child writes wins whole, the rest comes from the parent.
/// `abstract` is not inherited; `extends` is gone from the result.
pub fn resolve_agent_profile(written: &IndexMap<String, AgentProfileDetail>, name: &str) -> Result<AgentProfileDetail, String> {
    let mut chain = vec![name.to_string()];
    let mut profile = written.get(name).ok_or_else(|| format!("agents.{name}: no such profile"))?;
    let mut layers = vec![profile];
    while let Some(parent) = profile.extends.as_deref().map(str::trim) {
        if chain.iter().any(|seen| seen == parent) {
            chain.push(parent.to_string());
            return Err(format!("agents.{name}.extends: a cycle: {}", chain.join(" -> ")));
        }
        let child = chain.last().cloned().unwrap_or_default();
        profile = written.get(parent).ok_or_else(|| format!("agents.{child}.extends: '{parent}' is not an agent profile"))?;
        chain.push(parent.to_string());
        layers.push(profile);
    }
    let mut merged = serde_yaml_ng::Mapping::new();
    for layer in layers.iter().rev() {
        merged.extend(layer.written_mapping().map_err(|err| format!("agents.{name}: {err}"))?);
    }
    merged.remove("extends");
    merged.remove("abstract");
    let mut resolved: AgentProfileDetail = serde_yaml_ng::from_value(serde_yaml_ng::Value::Mapping(merged)).map_err(|err| format!("agents.{name}: {err}"))?;
    resolved.is_abstract = written.get(name).is_some_and(|profile| profile.is_abstract);
    Ok(resolved)
}

/// The assignable profiles (DEV-1369): every written profile but the abstract
/// ones, `extends` resolved. One that doesn't resolve stays as written, for
/// [`validate_agent_profile_inheritance`] to refuse.
pub fn resolve_agent_profiles(written: &IndexMap<String, AgentProfileDetail>) -> IndexMap<String, AgentProfileDetail> {
    written
        .iter()
        .filter(|(_, profile)| !profile.is_abstract)
        .map(|(name, profile)| (name.clone(), resolve_agent_profile(written, name).unwrap_or_else(|_| profile.clone())))
        .collect()
}

/// The first problem with the profiles' `extends` (DEV-1369): a cycle, an
/// unknown parent, or a profile that runs without a runner.
pub fn validate_agent_profile_inheritance(written: &IndexMap<String, AgentProfileDetail>) -> Result<(), String> {
    for name in written.keys() {
        let resolved = resolve_agent_profile(written, name)?;
        if !resolved.is_abstract && resolved.runner.trim().is_empty() {
            return Err(format!("agents.{name}: no runner, written or from extends"));
        }
    }
    Ok(())
}

/// A map whose values may be written as YAML scalars (`fast: true`, `level: 2`);
/// they are kept as the strings ACP options take.
fn scalar_map<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Scalar {
        Text(String),
        Flag(bool),
        Number(serde_json::Number),
    }
    let map = BTreeMap::<String, Scalar>::deserialize(deserializer)?;
    Ok(map
        .into_iter()
        .map(|(key, value)| {
            let value = match value {
                Scalar::Text(text) => text,
                Scalar::Flag(flag) => flag.to_string(),
                Scalar::Number(number) => number.to_string(),
            };
            (key, value)
        })
        .collect())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum AgentInstructionsConfig {
    Inline(String),
    File { file: String },
}

/// A runner name, or a detailed profile that remembers the keys it was
/// written with (DEV-1369).
#[derive(Debug, Clone, PartialEq)]
pub enum AgentProfileConfig {
    Runner(String),
    Detailed(Box<AgentProfileDetail>),
}

impl Serialize for AgentProfileConfig {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Runner(runner) => serializer.serialize_str(runner),
            Self::Detailed(detail) => detail.written_mapping().map_err(serde::ser::Error::custom)?.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for AgentProfileConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        match serde_yaml_ng::Value::deserialize(deserializer)? {
            serde_yaml_ng::Value::String(runner) => Ok(Self::Runner(runner)),
            value @ serde_yaml_ng::Value::Mapping(_) => {
                let keys = value.as_mapping().map(|keys| keys.keys().filter_map(|key| key.as_str().map(str::to_string)).collect()).unwrap_or_default();
                let mut detail: AgentProfileDetail = serde_yaml_ng::from_value(value).map_err(D::Error::custom)?;
                detail.written_keys = WrittenKeys(keys);
                Ok(Self::Detailed(Box::new(detail)))
            }
            _ => Err(D::Error::custom("an agent profile is a runner name or a mapping")),
        }
    }
}

impl AgentProfileConfig {
    pub fn to_detail(&self) -> AgentProfileDetail {
        match self {
            AgentProfileConfig::Runner(runner) => AgentProfileDetail { runner: runner.clone(), ..Default::default() },
            AgentProfileConfig::Detailed(detail) => (**detail).clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentWorktreeConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub dir: Option<String>,
    /// A folder for the job worktrees' build output (DEV-762), such as a
    /// volume Time Machine skips: a worktree's `target/` is a symlink to
    /// `<build_root>/<repo>/<ticket>`. Unset, `target/` stays in the worktree.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub build_root: Option<String>,
    #[serde(default = "default_agent_worktree_branch_prefix")]
    pub branch_prefix: String,
    /// Maximum number of agent jobs that can run in parallel.
    /// When set, new jobs are queued if the limit is reached.
    /// None means unlimited.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub max_parallel_jobs: Option<usize>,
    /// Automatically remove the worktree when the ticket is in a done state
    /// after a successful job.
    #[serde(default)]
    pub cleanup_on_done: bool,
    /// Remove the worktree after a failed job.
    #[serde(default)]
    pub cleanup_on_failure: bool,
    /// Remove the worktree after a cancelled job.
    #[serde(default)]
    pub cleanup_on_cancel: bool,
    /// Delete the worktree branch when cleanup runs.
    #[serde(default)]
    pub cleanup_delete_branches: bool,
    /// Let cleanup remove a worktree that still holds git-ignored files
    /// (build and test output, which `git worktree remove` deletes anyway).
    /// Untracked and modified files always keep the worktree. When false,
    /// any ignored file keeps it too.
    #[serde(default = "default_true")]
    pub cleanup_ignored_files: bool,
    /// Paths, relative to the worktree, deleted when a job ends and no
    /// other job runs in its worktree (build output such as `target`).
    /// Only paths git ignores are deleted; the worktree stays.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub cleanup_paths: Vec<String>,
    /// A command, program first, that LoTaR runs in a ticket's worktrees
    /// when a job ends with the ticket HelpNeeded or Blocked, or a job is
    /// held back for open prerequisites (DEV-712), such as
    /// `[cargo, clean, --workspace]`. From a repository's config it needs
    /// `lotar trust`.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub waiting_run: Vec<String>,
}

/// lotar's own merge in a merge job (DEV-605): it rebases the ticket's
/// branch onto the main checkout's branch, runs `checks`, fast-forwards and
/// pushes, and starts the merge agent only for what needs judgment. Without
/// it the merge agent merges. A project's section replaces the global one.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AgentMergeConfig {
    /// Commands run in the ticket's worktree after the rebase, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
    /// Runs before the checks when the rebase changed a lockfile or the
    /// worktree is new.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub install: Option<String>,
    /// Push the main checkout's branch once the work landed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub push: bool,
    /// Runs in the main checkout after landing a ticket with a finding key;
    /// its output must no longer list `[<key>]`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub finding_check: Option<String>,
    /// Run the checks on GitHub Actions instead of on this machine (lotar
    /// DEV-1079): without it, or when GitHub can't be used, they run here.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ci: Option<AgentMergeCiConfig>,
    /// The cores of the machine's check lock the checks take (lotar
    /// DEV-1078): runs whose shares fit run side by side. Unset: all of
    /// them, one check run at a time.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub check_cores: Option<usize>,
}

/// `agent.merge.ci`: the merge pushes the rebased branch to
/// `merge/<ticket>` on the main branch's remote, waits for `workflow`'s run
/// on that commit, and lands it only when the run passed. CI's checks take no
/// share of the machine's check lock.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AgentMergeCiConfig {
    /// The workflow file the push to `merge/**` runs, such as `ci.yml`.
    pub workflow: String,
    /// The checks of `agent.merge.checks` the workflow runs; the others
    /// still run here, under the check lock. Empty: all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<String>,
    /// Minutes to wait for the run before the merge hands off. Default 120.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub timeout_minutes: Option<u64>,
    /// The GitHub CLI to run. Default `gh`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub gh: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AgentWorktreeConfigOverride {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub build_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub branch_prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub max_parallel_jobs: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub cleanup_on_done: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub cleanup_on_failure: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub cleanup_on_cancel: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub cleanup_delete_branches: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub cleanup_ignored_files: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub cleanup_paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub waiting_run: Option<Vec<String>>,
}

impl Default for AgentWorktreeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            dir: None,
            build_root: None,
            branch_prefix: default_agent_worktree_branch_prefix(),
            max_parallel_jobs: None,
            cleanup_on_done: false,
            cleanup_on_failure: false,
            cleanup_on_cancel: false,
            cleanup_delete_branches: false,
            cleanup_ignored_files: true,
            cleanup_paths: Vec::new(),
            waiting_run: Vec::new(),
        }
    }
}

/// When the agent queue holds new jobs because the machine is short of
/// memory (DEV-623) or its CPU load is high (DEV-978): `agent.memory_gate`
/// in the global config.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentMemoryGateConfig {
    /// Unset: on on macOS, off elsewhere.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub enabled: Option<bool>,
    /// Swap use, in percent of the swap total, from which new jobs wait while
    /// little memory is free (DEV-819).
    #[serde(default = "default_memory_gate_max_swap_percent")]
    pub max_swap_percent: u8,
    /// Free memory, in percent of RAM, under which macOS memory pressure
    /// warn holds new jobs (DEV-1416); critical holds at any free memory.
    #[serde(default = "default_memory_gate_warn_min_free_percent")]
    pub warn_min_free_percent: u8,
    /// The 5-minute load average, per CPU core, over which new jobs wait
    /// (DEV-978); 0 turns the load reading off.
    #[serde(default = "default_memory_gate_max_load_per_core")]
    pub max_load_per_core: u8,
    /// How long memory has to stay normal before held jobs start.
    #[serde(default = "default_memory_gate_settle_seconds")]
    pub settle_seconds: u64,
}

impl Default for AgentMemoryGateConfig {
    fn default() -> Self {
        Self {
            enabled: None,
            max_swap_percent: default_memory_gate_max_swap_percent(),
            warn_min_free_percent: default_memory_gate_warn_min_free_percent(),
            max_load_per_core: default_memory_gate_max_load_per_core(),
            settle_seconds: default_memory_gate_settle_seconds(),
        }
    }
}

impl AgentMemoryGateConfig {
    /// Whether the gate reads memory on this system.
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(cfg!(target_os = "macos"))
    }
}

const fn default_memory_gate_max_swap_percent() -> u8 {
    85
}

const fn default_memory_gate_warn_min_free_percent() -> u8 {
    30
}

const fn default_memory_gate_max_load_per_core() -> u8 {
    4
}

const fn default_memory_gate_settle_seconds() -> u64 {
    120
}

/// When the agent queue holds new jobs because the disk is nearly full
/// (DEV-837): `agent.disk_gate` in the global config. Applies to jobs that
/// run in job worktrees.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentDiskGateConfig {
    /// Free space, in GB, on the volume of the job worktrees (the build
    /// root's when set) under which new jobs wait. 0 turns the gate off.
    #[serde(default = "default_disk_gate_min_free_gb")]
    pub min_free_gb: u64,
    /// Under the floor, the cargo build profiles of worktrees with no
    /// running job and no build or commit for this long are removed first.
    #[serde(default = "default_disk_gate_idle_hours")]
    pub idle_hours: u64,
    /// Free space, in GB, under which those idle build profiles are removed
    /// without holding jobs (DEV-1083), so a low floor still cleans before
    /// the disk nears full. 0, or under the floor: the floor.
    #[serde(default)]
    pub clean_below_gb: u64,
}

impl Default for AgentDiskGateConfig {
    fn default() -> Self {
        Self { min_free_gb: default_disk_gate_min_free_gb(), idle_hours: default_disk_gate_idle_hours(), clean_below_gb: 0 }
    }
}

const fn default_disk_gate_min_free_gb() -> u64 {
    60
}

const fn default_disk_gate_idle_hours() -> u64 {
    6
}

/// When the agent queue counts as stalled (DEV-1479): `agent.stall` in the
/// global config. Work that could start waits while fewer than `running`
/// jobs run, for `minutes`: `lotar serve` fires `queue_stall`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentStallConfig {
    /// Fewer jobs than this running while work could start is a stall; 0
    /// turns detection off. A lower `agent.worktree.max_parallel_jobs` wins.
    #[serde(default = "default_stall_running")]
    pub running: usize,
    /// How long the condition holds before it is a stall.
    #[serde(default = "default_stall_minutes")]
    pub minutes: u64,
}

impl Default for AgentStallConfig {
    fn default() -> Self {
        Self { running: default_stall_running(), minutes: default_stall_minutes() }
    }
}

const fn default_stall_running() -> usize {
    2
}

const fn default_stall_minutes() -> u64 {
    30
}

/// How the agent queue paces each provider's jobs (DEV-987):
/// `agent.provider_gate` in the global config. A provider is `claude`,
/// `codex`, or the runner's name for the others.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentProviderGateConfig {
    /// Jobs that run on one provider at once, counted across every tasks
    /// folder on this machine. 0 turns the limit off.
    #[serde(default = "default_provider_gate_max_parallel_jobs")]
    pub max_parallel_jobs: usize,
    /// A provider whose newest usage reading (`lotar usage`) is at or over
    /// this share of a window, in percent, starts no new job until the
    /// window resets. 0 turns the hold off.
    #[serde(default = "default_provider_gate_max_used_percent")]
    pub max_used_percent: u8,
    /// Within this many hours of a window's reset, `max_used_percent`
    /// holds nothing: only 100% or a rejection does (DEV-1403). 0: the
    /// reserve holds whatever the reset time.
    #[serde(default)]
    pub reserve_window_hours: u32,
}

impl Default for AgentProviderGateConfig {
    fn default() -> Self {
        Self {
            max_parallel_jobs: default_provider_gate_max_parallel_jobs(),
            max_used_percent: default_provider_gate_max_used_percent(),
            reserve_window_hours: 0,
        }
    }
}

const fn default_provider_gate_max_parallel_jobs() -> usize {
    3
}

const fn default_provider_gate_max_used_percent() -> u8 {
    90
}

/// When the agent queue holds a provider whose jobs fail to start or fail
/// fast (DEV-1382): `agent.provider_health` in the global config. Its jobs
/// with a `usage_fallback` run there meanwhile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentProviderHealthConfig {
    /// Failures on one provider within `window` that hold it. 0 turns the
    /// hold off.
    #[serde(default = "default_provider_health_failures")]
    pub failures: usize,
    /// Minutes in which `failures` count.
    #[serde(default = "default_provider_health_window")]
    pub window: u64,
    /// Minutes the first hold lasts; each failed probe doubles it, to at
    /// most 6 hours.
    #[serde(default = "default_provider_health_hold")]
    pub hold: u64,
}

impl Default for AgentProviderHealthConfig {
    fn default() -> Self {
        Self { failures: default_provider_health_failures(), window: default_provider_health_window(), hold: default_provider_health_hold() }
    }
}

/// When agent work runs away (DEV-1478): `agent.anomaly` in the global
/// config. A profile loops when its runs in the last hour reach `loop_runs`
/// and exceed `loop_factor` times its usual hourly rate; a ticket runs away
/// at `ticket_jobs` jobs in 24 hours. `0` turns a check off.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentAnomalyConfig {
    #[serde(default = "default_anomaly_loop_runs")]
    pub loop_runs: usize,
    #[serde(default = "default_anomaly_loop_factor")]
    pub loop_factor: f64,
    #[serde(default = "default_anomaly_ticket_jobs")]
    pub ticket_jobs: usize,
}

impl Default for AgentAnomalyConfig {
    fn default() -> Self {
        Self { loop_runs: default_anomaly_loop_runs(), loop_factor: default_anomaly_loop_factor(), ticket_jobs: default_anomaly_ticket_jobs() }
    }
}

const fn default_anomaly_loop_runs() -> usize {
    10
}

const fn default_anomaly_loop_factor() -> f64 {
    3.0
}

const fn default_anomaly_ticket_jobs() -> usize {
    6
}

/// `agent.planner.<provider>` (DEV-1457): the budget planner starts the
/// provider's waiting tickets at the pace its usage window allows.
///
/// Read leniently: an unknown key or a value of the wrong type is kept as a
/// problem that [`validate_agent_planner`] refuses at load with the key named,
/// instead of failing the parse, which would drop the whole map unnoticed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(from = "serde_yaml_ng::Value")]
pub struct AgentPlannerConfig {
    /// The tickets the planner starts: a `lotar list` query, run in each
    /// folder of the instance. Missing, the load refuses the entry.
    pub eligible: String,
    /// What starts a ticket. Missing, the load refuses the entry.
    pub start: AgentPlannerStart,
    /// Points of the window kept free, except within a day of the reset.
    pub reserve: f64,
    /// The usage window the budget paces (`seven_day`, `five_hour`, …).
    pub window: String,
    /// Queries whose tickets start before the others, in this order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub first: Vec<String>,
    /// List-price dollars per 1% of the window; unset, fitted from the jobs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dollars_per_percent: Option<f64>,
    /// Keys that are unknown or of the wrong type, as the end of the message
    /// after `agent.planner.<provider>`, such as `.reserve: wrong type`.
    #[serde(skip)]
    pub problems: Vec<String>,
}

impl Default for AgentPlannerConfig {
    fn default() -> Self {
        Self {
            eligible: String::new(),
            start: AgentPlannerStart::default(),
            reserve: default_planner_reserve(),
            window: default_planner_window(),
            first: Vec::new(),
            dollars_per_percent: None,
            problems: Vec::new(),
        }
    }
}

impl From<serde_yaml_ng::Value> for AgentPlannerConfig {
    fn from(value: serde_yaml_ng::Value) -> Self {
        use serde_yaml_ng::Value;
        let mut config = Self::default();
        let Value::Mapping(map) = value else {
            config.problems.push(": must be a mapping".to_string());
            return config;
        };
        for (key, value) in map {
            let name = key.as_str().unwrap_or("?").to_string();
            let mut bad = || config.problems.push(format!(".{name}: wrong type"));
            match name.as_str() {
                "eligible" => match value.as_str() {
                    Some(text) => config.eligible = text.to_string(),
                    None => bad(),
                },
                "reserve" => match value.as_f64() {
                    Some(number) => config.reserve = number,
                    None => bad(),
                },
                "window" => match value.as_str() {
                    Some(text) => config.window = text.to_string(),
                    None => bad(),
                },
                "dollars_per_percent" => match value {
                    Value::Null => {}
                    value => match value.as_f64() {
                        Some(number) => config.dollars_per_percent = Some(number),
                        None => bad(),
                    },
                },
                "first" => match serde_yaml_ng::from_value::<Vec<String>>(value) {
                    Ok(queries) => config.first = queries,
                    Err(_) => bad(),
                },
                "start" => match value {
                    Value::Mapping(start) => {
                        for (key, value) in start {
                            let field = key.as_str().unwrap_or("?").to_string();
                            let text = match value {
                                Value::Null => None,
                                Value::String(text) => Some(text),
                                _ => {
                                    config.problems.push(format!(".start.{field}: wrong type"));
                                    continue;
                                }
                            };
                            match field.as_str() {
                                "tag" => config.start.tag = text,
                                "assign" => config.start.assign = text,
                                _ => config.problems.push(format!(".start.{field}: unknown key")),
                            }
                        }
                    }
                    _ => bad(),
                },
                _ => config.problems.push(format!(".{name}: unknown key")),
            }
        }
        config
    }
}

/// How the planner starts a ticket: a tag a start rule reacts to, an
/// assignee, or both.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct AgentPlannerStart {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assign: Option<String>,
}

fn default_planner_reserve() -> f64 {
    5.0
}

fn default_planner_window() -> String {
    "seven_day".to_string()
}

/// Refuses an `agent.planner` entry that cannot plan: an empty query, no
/// start action, a reserve outside 0 to 100, a cost that isn't positive.
pub fn validate_agent_planner(planner: &BTreeMap<String, AgentPlannerConfig>) -> Result<(), String> {
    for (provider, entry) in planner {
        if let Some(problem) = entry.problems.first() {
            return Err(format!("agent.planner.{provider}{problem}"));
        }
        let field = |detail: &str| format!("agent.planner.{provider}: {detail}");
        if entry.eligible.trim().is_empty() {
            return Err(field("eligible is empty"));
        }
        let set = |value: &Option<String>| value.as_deref().is_some_and(|value| !value.trim().is_empty());
        if !set(&entry.start.tag) && !set(&entry.start.assign) {
            return Err(field("start needs a tag or an assign"));
        }
        if !(0.0..100.0).contains(&entry.reserve) {
            return Err(field("reserve must be from 0 to under 100"));
        }
        if entry.window.trim().is_empty() {
            return Err(field("window is empty"));
        }
        if entry.dollars_per_percent.is_some_and(|dollars| dollars.is_nan() || dollars <= 0.0) {
            return Err(field("dollars_per_percent must be over 0"));
        }
        if entry.first.iter().any(|query| query.trim().is_empty()) {
            return Err(field("first has an empty query"));
        }
    }
    Ok(())
}

const fn default_provider_health_failures() -> usize {
    3
}

const fn default_provider_health_window() -> u64 {
    30
}

const fn default_provider_health_hold() -> u64 {
    60
}

/// A second machine agent jobs run on over ssh (DEV-901): `agent.hosts.<name>`
/// in the user's home config. A profile with `host: <name>` runs its jobs
/// there when this machine has no free slot.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentHostConfig {
    /// The ssh destination, such as `dyson` or `user@host`.
    pub ssh: String,
    /// The host's T3 environment (id or label), as `t3 environment list` shows it.
    pub t3_environment: String,
    /// Jobs that may run on the host at once.
    #[serde(default = "default_host_max_jobs")]
    pub max_jobs: usize,
    /// When jobs may run there, `HH:MM-HH:MM` in `timezone`. Unset: always.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub hours: Option<String>,
    /// An IANA time zone such as `America/Los_Angeles`. Unset: this machine's.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub timezone: Option<String>,
    /// A shell command that wakes the host, run at most once per 10 minutes
    /// while work waits for it within `hours`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub wake: Option<String>,
    /// The repositories whose jobs may run there (DEV-977): names of the home
    /// config's `repos`, or paths. Unset: any repository's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<String>,
}

const fn default_host_max_jobs() -> usize {
    1
}

/// `hours` of an agent host as minutes after midnight. `end` before `start`
/// is a window past midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostHours {
    pub start: u16,
    pub end: u16,
}

impl HostHours {
    pub fn parse(text: &str) -> Result<Self, String> {
        let minutes = |part: &str| -> Option<u16> {
            let (h, m) = part.trim().split_once(':')?;
            if h.len() != 2 || m.len() != 2 {
                return None;
            }
            let (h, m) = (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?);
            (m < 60 && h * 60 + m <= 24 * 60).then_some(h * 60 + m)
        };
        let invalid = || format!("hours '{text}' is not HH:MM-HH:MM");
        let (start, end) = text.split_once('-').ok_or_else(invalid)?;
        let (start, end) = (minutes(start).ok_or_else(invalid)?, minutes(end).ok_or_else(invalid)?);
        if start == end {
            return Err(format!("hours '{text}' is an empty window"));
        }
        Ok(Self { start, end })
    }
}

impl AgentHostConfig {
    /// The host's time zone; an unknown name is an error.
    pub fn time_zone(&self) -> Result<jiff::tz::TimeZone, String> {
        match self.timezone.as_deref().map(str::trim).filter(|zone| !zone.is_empty()) {
            Some(name) => jiff::tz::TimeZone::get(name).map_err(|_| format!("timezone '{name}' is not a known time zone")),
            None => Ok(jiff::tz::TimeZone::system()),
        }
    }

    pub fn host_hours(&self) -> Result<Option<HostHours>, String> {
        self.hours.as_deref().map(str::trim).filter(|hours| !hours.is_empty()).map(HostHours::parse).transpose()
    }
}

/// A host `repos` entry that is a path rather than a `repos` name (DEV-977).
fn is_repo_path(entry: &str) -> bool {
    entry.starts_with('~') || entry.contains('/')
}

/// Replaces the `repos` names in `config`'s hosts with their paths from its
/// own `repos` map (DEV-977), so a host's list holds paths only. Names that
/// aren't there stay, for [`validate_agent_hosts`] to refuse.
pub fn resolve_host_repos(config: &mut GlobalConfig) {
    for host in config.agent_hosts.values_mut() {
        for entry in &mut host.repos {
            if let Some(path) = config.repos.get(entry.trim()) {
                entry.clone_from(path);
            }
        }
    }
}

/// Refuses `agent.hosts` and profile `host`s that cannot work (DEV-901): a
/// bad `hours` or `timezone`, a `repos` name the home config doesn't list
/// (DEV-977), a profile naming an unknown host, or `host` on a merge profile
/// or on a runner other than `t3`, `claude` and `codex` (DEV-911).
pub fn validate_agent_hosts(hosts: &BTreeMap<String, AgentHostConfig>, profiles: &IndexMap<String, AgentProfileDetail>) -> Result<(), String> {
    for (name, host) in hosts {
        let field = |detail: String| format!("agent.hosts.{name}: {detail}");
        if host.ssh.trim().is_empty() {
            return Err(field("ssh is empty".into()));
        }
        if host.t3_environment.trim().is_empty() {
            return Err(field("t3_environment is empty".into()));
        }
        host.host_hours().map_err(field)?;
        host.time_zone().map_err(field)?;
        if let Some(name) = host.repos.iter().find(|entry| !is_repo_path(entry.trim())) {
            return Err(field(format!("repos: '{name}' is not in repos")));
        }
    }
    for (profile, detail) in profiles {
        let Some(host) = detail.host.as_deref().map(str::trim).filter(|host| !host.is_empty()) else {
            continue;
        };
        let field = |detail: String| format!("agents.{profile}.host: {detail}");
        if !hosts.contains_key(host) {
            return Err(field(format!("'{host}' is not in agent.hosts")));
        }
        if profile.eq_ignore_ascii_case("merge") {
            return Err(field("a merge job runs on this machine".into()));
        }
        if !matches!(detail.runner.parse(), Ok(AgentRunnerKind::T3 | AgentRunnerKind::Claude | AgentRunnerKind::Codex)) {
            return Err(field(format!("only t3, claude and codex profiles run on a host, this one runs {}", detail.runner.trim())));
        }
    }
    Ok(())
}

/// USD per million tokens for a model in `agent.model_prices`. A job is priced only when all four rates are set.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AgentModelPrice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<f64>,
}

impl AgentModelPrice {
    pub fn cost(self, input: u64, cache_read: u64, cache_write: u64, output: u64) -> Option<f64> {
        let rates = [self.input?, self.cache_read?, self.cache_write?, self.output?];
        if rates.into_iter().any(|rate| !rate.is_finite() || rate < 0.0) {
            return None;
        }
        let tokens = [input, cache_read, cache_write, output];
        let cost = rates.into_iter().zip(tokens).map(|(rate, count)| count as f64 * rate).sum::<f64>() / 1_000_000.0;
        cost.is_finite().then_some(cost)
    }
}

/// One provider in `agent.providers` (DEV-1208): how lotar recognizes it
/// and reads its usage. A name lotar knows (`claude`, `codex`,
/// `antigravity`) keeps its built-in values for the fields left unset;
/// another name adds a provider. Name patterns are lowercase with `*` for
/// any text: `*claude*` contains, `gpt*` starts with, `agy` is exact.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentProviderConfig {
    /// Runner, T3 Code instance and provider names that mean this provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aliases: Option<Vec<String>>,
    /// Model names this provider makes, for a job whose profile names a
    /// model but no provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    /// The environment variable a profile sets to run on another login
    /// (`CLAUDE_CONFIG_DIR`): usage limits count per value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_env: Option<String>,
    /// The id T3 Code gives this provider's instance (`claudeAgent`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t3_instance: Option<String>,
    /// The agent reports uncached input apart from the cache reads and
    /// writes, so lotar adds them up for the prompt's size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_cache_tokens: Option<bool>,
    /// Its T3 Code threads read the worktree's `.claude/settings.local.json`,
    /// where lotar writes a profile's `tools.disallowed` and `env`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_settings: Option<bool>,
    /// Usage limits of their own for some models: the limit's name and the
    /// model patterns it counts (Antigravity's `antigravity-3p`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_groups: Option<BTreeMap<String, Vec<String>>>,
    /// Where lotar reads this provider's usage limits besides the limits its
    /// jobs' agents report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_reader: Option<AgentUsageReader>,
}

/// A source of a provider's usage limits beyond what its jobs' agents report
/// (DEV-1208).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentUsageReader {
    /// Only what its jobs' agents report.
    Agent,
    /// `agy usage --json` after each job and on `lotar usage --refresh`:
    /// its Gemini buckets count under the provider, the others under its
    /// first usage group (`<provider>-3p` when it has none).
    Agy,
    /// The `token_count` events in the session files under the provider's
    /// `account_env` folder (else `~/.<provider>`), on each read.
    CodexSessions,
}

/// A model name in `agent.models` (DEV-1368): one model ID, or one per
/// runner (`claude`, `codex`, `antigravity`, `t3`, ...) with `default` for
/// the others, where a runner spells the model its own way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentModelName {
    Id(String),
    PerRunner(BTreeMap<String, String>),
}

/// Where a job's effective model came from (DEV-1368).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSource {
    /// Not a name in `agent.models`: the value is the model ID.
    Literal,
    /// `agent.models.<name>`.
    Config { name: String },
    /// `LOTAR_MODEL_<NAME>`, which wins over `agent.models.<name>`.
    Env { name: String, var: String },
}

/// A model value resolved through `agent.models` (DEV-1368).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModel {
    pub id: String,
    pub source: ModelSource,
}

impl ResolvedModel {
    /// The name, when the value was one.
    pub fn name(&self) -> Option<&str> {
        match &self.source {
            ModelSource::Literal => None,
            ModelSource::Config { name } | ModelSource::Env { name, .. } => Some(name),
        }
    }

    /// `agent.models` or the env variable, when the value was a name.
    pub fn source_label(&self) -> Option<String> {
        match &self.source {
            ModelSource::Literal => None,
            ModelSource::Config { .. } => Some("agent.models".to_string()),
            ModelSource::Env { var, .. } => Some(var.clone()),
        }
    }
}

/// The variable that overrides `agent.models.<name>`: `LOTAR_MODEL_` and
/// the name upper-cased, other characters than letters and digits as `_`.
pub fn model_env_var(name: &str) -> String {
    let upper: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
    format!("LOTAR_MODEL_{upper}")
}

/// The `LOTAR_MODEL_<NAME>` variable that overrides the model name `name`,
/// and its model ID, when it is set and not blank (DEV-1368).
pub fn model_env_override(name: &str) -> Option<(String, String)> {
    let var = model_env_var(name);
    let id = std::env::var(&var).ok().map(|value| value.trim().to_string()).filter(|value| !value.is_empty())?;
    Some((var, id))
}

/// Resolve `model` for a job on `runner` through `models` (DEV-1368): a
/// name's env override (read with `env`) wins, then its runner's entry,
/// then its `default`; a value that names no model is the model ID.
pub fn resolve_model_with(models: &BTreeMap<String, AgentModelName>, model: &str, runner: &str, env: impl Fn(&str) -> Option<String>) -> ResolvedModel {
    let literal = || ResolvedModel { id: model.to_string(), source: ModelSource::Literal };
    let Some(entry) = models.get(model) else {
        return literal();
    };
    let name = model.to_string();
    let var = model_env_var(model);
    if let Some(id) = env(&var).map(|value| value.trim().to_string()).filter(|value| !value.is_empty()) {
        return ResolvedModel { id, source: ModelSource::Env { name, var } };
    }
    // `agy` is `antigravity`, `t3code` is `t3`: the entry for the runner
    // the job runs on, however its config spells it.
    let runner = runner.parse::<AgentRunnerKind>().map_or_else(|()| runner.trim().to_ascii_lowercase(), |kind| kind.as_str().to_string());
    let id = match entry {
        AgentModelName::Id(id) => Some(id.trim()),
        AgentModelName::PerRunner(by_runner) => by_runner.get(&runner).or_else(|| by_runner.get("default")).map(|id| id.trim()),
    };
    match id.filter(|id| !id.is_empty()) {
        Some(id) => ResolvedModel { id: id.to_string(), source: ModelSource::Config { name } },
        None => literal(),
    }
}

impl ResolvedConfig {
    /// `model` for a job on `runner`, through `agent.models` and the
    /// environment (DEV-1368).
    pub fn resolve_model(&self, model: &str, runner: &str) -> ResolvedModel {
        resolve_model_with(&self.agent_models, model, runner, |var| std::env::var(var).ok())
    }

    /// `agent.models` as jobs resolve it (DEV-1368): a name its
    /// `LOTAR_MODEL_<NAME>` variable overrides is that model ID, for every
    /// runner. `config show` and the config API show this.
    pub fn effective_agent_models(&self) -> BTreeMap<String, AgentModelName> {
        self.agent_models
            .iter()
            .map(|(name, model)| (name.clone(), model_env_override(name).map_or_else(|| model.clone(), |(_, id)| AgentModelName::Id(id))))
            .collect()
    }
}

/// How long job logs are kept (DEV-693): `agent.job_history` in the global
/// config. Jobs of open tickets and running jobs are always kept.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentJobHistoryConfig {
    /// Days a job log is kept after it was last written.
    #[serde(default = "default_job_history_keep_days")]
    pub keep_days: u32,
    /// MiB the job logs of a folder may take; over it, the oldest removable
    /// logs go first, also younger ones. 0: no size limit.
    #[serde(default = "default_job_history_max_mb")]
    pub max_mb: u64,
}

impl Default for AgentJobHistoryConfig {
    fn default() -> Self {
        Self { keep_days: default_job_history_keep_days(), max_mb: default_job_history_max_mb() }
    }
}

const fn default_job_history_keep_days() -> u32 {
    14
}

const fn default_job_history_max_mb() -> u64 {
    100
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
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub issue_types: Option<ConfigurableField<TaskType>>,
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

    // Agent context + profiles (project-level override)
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_context_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_context_extension: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_logs_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_instructions: Option<AgentInstructionsConfig>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agents: Option<IndexMap<String, AgentProfileConfig>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_worktree: Option<AgentWorktreeConfigOverride>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_merge: Option<AgentMergeConfig>,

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
            issue_types: None,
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
            agent_context_enabled: None,
            agent_context_extension: None,
            agent_logs_dir: None,
            agent_instructions: None,
            agents: None,
            agent_worktree: None,
            agent_merge: None,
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
    #[serde(default = "default_issue_types")]
    pub issue_types: ConfigurableField<TaskType>,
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

    // Agent context + profiles
    #[serde(default = "default_true")]
    pub agent_context_enabled: bool,
    /// Extension for context files stored alongside tickets (e.g. ".context").
    #[serde(default = "default_agent_context_extension")]
    pub agent_context_extension: String,
    /// Optional directory for verbose agent debug logs. When set, logs are written
    /// to this directory. Supports relative (to workspace) or absolute paths.
    /// If unset, no debug logs are written.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_logs_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_instructions: Option<AgentInstructionsConfig>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub agents: IndexMap<String, AgentProfileConfig>,
    #[serde(default)]
    pub agent_worktree: AgentWorktreeConfig,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_merge: Option<AgentMergeConfig>,
    #[serde(default)]
    pub agent_memory_gate: AgentMemoryGateConfig,
    #[serde(default)]
    pub agent_disk_gate: AgentDiskGateConfig,
    #[serde(default)]
    pub agent_stall: AgentStallConfig,
    #[serde(default)]
    pub agent_provider_gate: AgentProviderGateConfig,
    #[serde(default)]
    pub agent_provider_health: AgentProviderHealthConfig,
    /// `agent.anomaly` (DEV-1478): when agent work runs away.
    #[serde(default)]
    pub agent_anomaly: AgentAnomalyConfig,
    /// `agent.planner` (DEV-1457): budget-paced starts per provider.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_planner: BTreeMap<String, AgentPlannerConfig>,
    #[serde(default)]
    pub agent_job_history: AgentJobHistoryConfig,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_model_prices: BTreeMap<String, AgentModelPrice>,
    /// `agent.providers` (DEV-1208): providers lotar recognizes besides,
    /// or instead of, its built-in ones.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_providers: BTreeMap<String, AgentProviderConfig>,
    /// `agent.models` (DEV-1368): model names a profile's `model` and its
    /// `usage_fallback` entries may use instead of a model ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_models: BTreeMap<String, AgentModelName>,
    /// `agent.hosts` (DEV-901), read from the user's own layers only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_hosts: BTreeMap<String, AgentHostConfig>,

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
    pub issue_types: ConfigurableField<TaskType>,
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

    pub agent_context_enabled: bool,
    pub agent_context_extension: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_logs_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_instructions: Option<AgentInstructionsConfig>,
    /// In config order: the web UI lists profiles as written (DEV-768).
    /// Assignable profiles, `extends` resolved, abstract ones left out (DEV-1369).
    #[serde(skip_serializing_if = "IndexMap::is_empty", default)]
    pub agent_profiles: IndexMap<String, AgentProfileDetail>,
    /// Every profile as its config file writes it, abstract ones included,
    /// also keys written at their default (DEV-1376).
    #[serde(skip_serializing_if = "IndexMap::is_empty", default, serialize_with = "serialize_written_profiles")]
    pub agent_profiles_written: IndexMap<String, AgentProfileDetail>,
    pub agent_worktree: AgentWorktreeConfig,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_merge: Option<AgentMergeConfig>,
    #[serde(default)]
    pub agent_memory_gate: AgentMemoryGateConfig,
    #[serde(default)]
    pub agent_disk_gate: AgentDiskGateConfig,
    #[serde(default)]
    pub agent_stall: AgentStallConfig,
    #[serde(default)]
    pub agent_provider_gate: AgentProviderGateConfig,
    #[serde(default)]
    pub agent_provider_health: AgentProviderHealthConfig,
    /// `agent.anomaly` (DEV-1478): when agent work runs away.
    #[serde(default)]
    pub agent_anomaly: AgentAnomalyConfig,
    /// `agent.planner` (DEV-1457): budget-paced starts per provider.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_planner: BTreeMap<String, AgentPlannerConfig>,
    #[serde(default)]
    pub agent_job_history: AgentJobHistoryConfig,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_model_prices: BTreeMap<String, AgentModelPrice>,
    /// `agent.providers` (DEV-1208): providers lotar recognizes besides,
    /// or instead of, its built-in ones.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_providers: BTreeMap<String, AgentProviderConfig>,
    /// `agent.models` (DEV-1368): model names a profile's `model` and its
    /// `usage_fallback` entries may use instead of a model ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_models: BTreeMap<String, AgentModelName>,
    /// `agent.hosts` (DEV-901), read from the user's own layers only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_hosts: BTreeMap<String, AgentHostConfig>,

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
    /// Whether `name` (without the leading `@`) is a configured agent profile.
    pub fn is_agent(&self, name: &str) -> bool {
        self.agent_profiles.contains_key(name)
    }

    /// The type of a custom field, by name ignoring case (DEV-373); fields
    /// without one hold text.
    pub fn custom_field_type(&self, name: &str) -> CustomFieldType {
        let name = name.trim();
        self.custom_field_properties.iter().find(|(field, _)| field.eq_ignore_ascii_case(name)).map(|(_, props)| props.kind()).unwrap_or_default()
    }

    /// The task's web link when `server.public_url` is set: the same link
    /// the web UI's "copy link" builds (DEV-332).
    pub fn task_url(&self, id: &str) -> Option<String> {
        let base = self.server_public_url.as_deref().filter(|base| public_url_problem(base).is_none())?;
        Some(format!("{}/task/{}", base.trim_end_matches('/'), id))
    }

    pub fn effective_default_status(&self) -> Option<TaskStatus> {
        if self.issue_states.values.is_empty() {
            return None;
        }

        if let Some(explicit) = &self.default_status
            && self.issue_states.values.contains(explicit)
        {
            return Some(explicit.clone());
        }

        Some(self.issue_states.values[0].clone())
    }

    pub fn effective_default_priority(&self) -> Option<Priority> {
        if self.issue_priorities.values.is_empty() {
            return None;
        }

        let configured = self.default_priority.clone();
        if self.issue_priorities.values.iter().any(|value| value.eq_ignore_case(configured.as_str())) {
            return Some(configured);
        }

        Some(self.issue_priorities.values[0].clone())
    }

    pub fn effective_default_task_type(&self) -> Option<TaskType> {
        if self.issue_types.values.is_empty() {
            return None;
        }

        Some(self.issue_types.values[0].clone())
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

/// An `agent.worktree.cleanup_paths` entry names a path inside the worktree:
/// relative, without `..`, and not git's own metadata.
pub fn validate_cleanup_path(path: &str) -> Result<(), String> {
    let mut components = std::path::Path::new(path).components().peekable();
    if components.peek().is_none() {
        return Err("agent.worktree.cleanup_paths entries cannot be empty".to_string());
    }
    for component in components {
        match component {
            std::path::Component::Normal(name) if name != ".git" => {}
            _ => {
                return Err(format!("agent.worktree.cleanup_paths entry '{path}' must be a path inside the worktree, like `target`, without `..` or `.git`"));
            }
        }
    }
    Ok(())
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
    IoError(String),
    ParseError(String),
    FileNotFound(String),
    /// An effective configuration value is invalid at read time (DEV-21:
    /// hand-edited explicit completion policy). Fail-closed signal: callers
    /// must not silently fall back to another policy for these errors.
    PolicyError(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::IoError(msg) => write!(f, "IO Error: {}", msg),
            ConfigError::ParseError(msg) => write!(f, "Parse Error: {}", msg),
            ConfigError::FileNotFound(msg) => write!(f, "Config file not found: {}", msg),
            ConfigError::PolicyError(msg) => write!(f, "Invalid configuration policy: {}", msg),
        }
    }
}

impl std::error::Error for ConfigError {}

// Default value functions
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

fn default_agent_worktree_branch_prefix() -> String {
    "agent/".to_string()
}

fn default_agent_context_extension() -> String {
    ".context".to_string()
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            server_port: default_port(),
            server_public_url: None,
            server_serve: None,
            default_project: default_project_name(),
            issue_states: default_issue_states(),
            issue_done_states: None,
            issue_types: default_issue_types(),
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
            agent_context_enabled: true,
            agent_context_extension: default_agent_context_extension(),
            agent_logs_dir: None,
            agent_instructions: None,
            agents: IndexMap::new(),
            agent_worktree: AgentWorktreeConfig::default(),
            agent_merge: None,
            agent_memory_gate: AgentMemoryGateConfig::default(),
            agent_disk_gate: AgentDiskGateConfig::default(),
            agent_stall: AgentStallConfig::default(),
            agent_provider_gate: AgentProviderGateConfig::default(),
            agent_provider_health: AgentProviderHealthConfig::default(),
            agent_anomaly: AgentAnomalyConfig::default(),
            agent_planner: BTreeMap::new(),
            agent_job_history: AgentJobHistoryConfig::default(),
            agent_model_prices: BTreeMap::new(),
            agent_providers: BTreeMap::new(),
            agent_models: BTreeMap::new(),
            agent_hosts: BTreeMap::new(),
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
