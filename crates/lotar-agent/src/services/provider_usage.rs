//! Each provider's newest usage-limit reading (DEV-862): how much of a
//! window (Claude's five-hour or weekly limit) is used and when it resets,
//! as the agents of lotar's jobs report it. Kept machine-wide in
//! `usage.json` next to the agent queue, so every repository's server
//! writes the same file and scripts read it with `lotar usage`.
//!
//! Readings come from claude-agent-acp's `_claude/rateLimit` (harnessmux
//! `Usage.rate_limit`), from a job paused on a usage limit, and from the
//! usage reader the provider registry names for a provider (DEV-1208):
//! Antigravity's `agy usage --json` (DEV-1032), or Codex's own session
//! files (its `token_count` events carry its windows' used percent, DEV-987),
//! and from T3 Code's provider logs, where each Claude turn's
//! `rate_limit_event` carries its windows' used share (DEV-1524).

use crate::errors::AgentResult;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::config::types::{AgentProfileDetail, AgentUsageReader};
use crate::services::jsonl;
use crate::services::provider_registry::{ProviderRegistry, ProviderSpec, UsageSource as Source};

/// An unchanged reading rewrites the file at most this often: Claude sends
/// one with every usage update.
const UNCHANGED_REWRITE: Duration = Duration::from_secs(60);

/// A reading's provider, account and window.
type Key = (String, Option<String>, Option<String>);

/// One window's newest reading.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageReading {
    pub provider: String,
    pub account: Option<String>,
    /// The window as the agent names it (`five_hour`, `seven_day`, …);
    /// `None` when a paused job's text names none.
    pub window: Option<String>,
    /// `allowed`, `allowed_warning` or `rejected`.
    pub status: String,
    /// How much of the window is used, 0 to 100; `None` when the agent says
    /// only the status.
    pub used_percent: Option<f64>,
    /// RFC 3339 UTC time when the window resets.
    pub resets_at: Option<String>,
    /// RFC 3339 UTC time when lotar got the reading.
    pub read_at: String,
    /// The job whose agent reported it.
    pub job_id: Option<String>,
}

impl UsageReading {
    /// A job agent's report of a window (`_claude/rateLimit`).
    pub fn from_rate_limit(source: &Source, limit: &harnessmux::RateLimit, job_id: &str, now: Timestamp) -> Self {
        Self {
            provider: source.provider.clone(),
            account: source.account.clone(),
            window: limit.window.clone(),
            status: limit.status.clone(),
            used_percent: limit.utilization.map(|share| (share * 1000.0).round() / 10.0),
            resets_at: limit.resets_at.clone(),
            read_at: now.to_string(),
            job_id: Some(job_id.to_string()),
        }
    }

    /// A job paused on a usage limit: the window is used up until
    /// `resets_at`. The window is the one `line` names, if it names one.
    pub fn rejected(source: &Source, line: &str, resets_at: Option<Timestamp>, job_id: &str, now: Timestamp) -> Self {
        let lower = line.to_lowercase();
        let window = if lower.contains("5-hour") || lower.contains("five-hour") {
            Some("five_hour".to_string())
        } else if lower.contains("weekly") {
            Some("seven_day".to_string())
        } else {
            None
        };
        Self {
            provider: source.provider.clone(),
            account: source.account.clone(),
            window,
            status: "rejected".to_string(),
            used_percent: None,
            resets_at: resets_at.map(|at| at.to_string()),
            read_at: now.to_string(),
            job_id: Some(job_id.to_string()),
        }
    }

    /// The reading as `GET /api/usage` returns it.
    pub fn to_api(&self) -> crate::api_types::ProviderUsageReading {
        crate::api_types::ProviderUsageReading {
            provider: self.provider.clone(),
            account: self.account.clone(),
            window: self.window.clone(),
            status: self.status.clone(),
            used_percent: self.used_percent,
            resets_at: self.resets_at.clone(),
            read_at: self.read_at.clone(),
            job_id: self.job_id.clone(),
        }
    }

    fn key(&self) -> Key {
        (self.provider.clone(), self.account.clone(), self.window.clone())
    }

    /// The same reading but for when it was read and by which job.
    fn same_values(&self, other: &Self) -> bool {
        self.status == other.status && self.used_percent == other.used_percent && self.resets_at == other.resets_at
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct UsageFile {
    #[serde(default)]
    readings: Vec<UsageReading>,
}

/// `usage.json` in lotar's machine-wide state directory, next to the agent
/// queue.
pub fn file_path() -> PathBuf {
    crate::services::state_dir::machine().join("usage.json")
}

/// The saved readings by provider, account and window, after the session
/// readers of `registry`'s providers ran; none when there is no file yet.
pub fn readings(registry: &ProviderRegistry) -> AgentResult<Vec<UsageReading>> {
    refresh_sessions(registry);
    readings_in(&file_path())
}

/// Codex's newest session file is read at most this often.
const CODEX_REFRESH: Duration = Duration::from_secs(60);
/// The end of a session file read for its last `token_count` event.
const CODEX_TAIL: u64 = 256 * 1024;

static CODEX_READ: LazyLock<Mutex<HashMap<(PathBuf, PathBuf), Instant>>> = LazyLock::new(Default::default);

/// Record the newest window readings of each provider whose usage reader is
/// `codex_sessions` (Codex), from its session files under its `account_env`
/// folder (`CODEX_HOME`, else `~/.<provider>`): every run, in a job or not,
/// writes its windows' used percent there. With `LOTAR_AGENT_QUEUE_DIR` set
/// (an isolated state folder) only an explicitly set folder is read.
pub fn refresh_sessions(registry: &ProviderRegistry) {
    for spec in registry.providers().iter().filter(|spec| spec.usage_reader == AgentUsageReader::CodexSessions) {
        refresh_codex_sessions(spec);
    }
    refresh_t3_logs(registry);
}

/// The window readings in T3 Code's provider logs
/// (`<T3CODE_HOME>/userdata/logs/provider/events.*.log`, `T3CODE_HOME`
/// defaulting to `~/.t3`), at most once a minute: T3 Code runs Claude for
/// its threads and lotar's `t3` jobs, whose runner reports no windows. With
/// `LOTAR_AGENT_QUEUE_DIR` set only an explicitly set `T3CODE_HOME` is read.
fn refresh_t3_logs(registry: &ProviderRegistry) {
    let home = match std::env::var_os("T3CODE_HOME").filter(|home| !home.is_empty()) {
        Some(home) => PathBuf::from(home),
        None if crate::services::agent_env::is_set(crate::services::agent_env::QUEUE_DIR) => return,
        None => match dirs::home_dir() {
            Some(home) => home.join(".t3"),
            None => return,
        },
    };
    let logs = home.join("userdata/logs/provider");
    let key = (logs.clone(), file_path());
    if let Ok(mut read) = CODEX_READ.lock() {
        if read.get(&key).is_some_and(|at| at.elapsed() < CODEX_REFRESH) {
            return;
        }
        read.insert(key, Instant::now());
    }
    for reading in t3_readings(&logs, registry) {
        record(reading);
    }
}

/// How many of the newest T3 Code provider logs are searched for a reading.
const T3_LOGS: usize = 8;
/// The end of a provider log read for its last `rate_limit_event`: tool
/// output between turns makes these logs grow fast.
const T3_TAIL: u64 = 1024 * 1024;

/// Each provider's and window's newest reading in the `rate_limit_event`s
/// of the [`T3_LOGS`] newest provider logs.
fn t3_readings(logs: &std::path::Path, registry: &ProviderRegistry) -> Vec<UsageReading> {
    let mut files: Vec<_> = std::fs::read_dir(logs)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.file_name().to_str().is_some_and(|name| name.starts_with("events.") && name.ends_with(".log")))
                .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
                .collect()
        })
        .unwrap_or_default();
    files.sort_unstable_by(|a, b| b.cmp(a));
    let mut newest: HashMap<(String, Option<String>), (Timestamp, UsageReading)> = HashMap::new();
    for tail in files.iter().take(T3_LOGS).filter_map(|(_, file)| read_tail(file, T3_TAIL)) {
        for reading in tail.lines().filter_map(|line| t3_event(line, registry)).flatten() {
            let Ok(read_at) = reading.read_at.parse::<Timestamp>() else {
                continue;
            };
            let key = (reading.provider.clone(), reading.window.clone());
            if newest.get(&key).is_none_or(|(newer, _)| read_at > *newer) {
                newest.insert(key, (read_at, reading));
            }
        }
    }
    let mut readings: Vec<UsageReading> = newest.into_values().map(|(_, reading)| reading).collect();
    readings.sort_by_key(UsageReading::key);
    readings
}

/// A provider log line's window readings, when it is a `rate_limit_event`
/// with `unifiedWindows` (`"seven_day":{"utilization":0.59,"resetsAt":…}`).
/// The line is `[<time>] <tag>: <json>`; the reading's time is the event's
/// `written_at`, its provider the one the T3 Code instance id names.
fn t3_event(line: &str, registry: &ProviderRegistry) -> Option<Vec<UsageReading>> {
    if !line.contains("\"rate_limit_event\"") {
        return None;
    }
    let record: serde_json::Value = serde_json::from_str(&line[line.find('{')?..]).ok()?;
    let payload = record.pointer("/event/payload")?;
    if payload.get("type")?.as_str()? != "rate_limit_event" {
        return None;
    }
    let windows = payload.pointer("/rate_limit_info/unifiedWindows")?.as_object()?;
    let read_at = payload.get("written_at")?.as_str()?.parse::<Timestamp>().ok()?;
    let provider = registry.t3_agent(record.get("provider")?.as_str()?);
    let readings: Vec<UsageReading> = windows
        .iter()
        .filter_map(|(name, window)| {
            let used = window.get("utilization")?.as_f64()?;
            let resets_at = window.get("resetsAt").and_then(serde_json::Value::as_i64).and_then(|at| Timestamp::from_second(at).ok());
            Some(UsageReading {
                provider: provider.clone(),
                account: None,
                window: Some(name.clone()),
                status: window.get("status").and_then(serde_json::Value::as_str).unwrap_or("allowed").to_string(),
                used_percent: Some((used * 1000.0).round() / 10.0),
                resets_at: resets_at.map(|at| at.to_string()),
                read_at: read_at.to_string(),
                job_id: None,
            })
        })
        .collect();
    (!readings.is_empty()).then_some(readings)
}

fn refresh_codex_sessions(spec: &ProviderSpec) {
    let set = spec.account_env.as_deref().and_then(std::env::var_os).filter(|home| !home.is_empty());
    let home = match set {
        Some(home) => PathBuf::from(home),
        None if crate::services::agent_env::is_set(crate::services::agent_env::QUEUE_DIR) => return,
        None => match dirs::home_dir() {
            Some(home) => home.join(format!(".{}", spec.name)),
            None => return,
        },
    };
    let key = (home.clone(), file_path());
    if let Ok(mut read) = CODEX_READ.lock() {
        if read.get(&key).is_some_and(|at| at.elapsed() < CODEX_REFRESH) {
            return;
        }
        read.insert(key, Instant::now());
    }
    for reading in codex_readings(&home, &spec.name) {
        record(reading);
    }
}

/// Each window's newest reading in the `token_count` events of Codex's
/// recent session files: a newer event or session without a window (just
/// started, only its `session_meta`, or one window only) must not hide
/// another's reading of it (DEV-987).
fn codex_readings(home: &std::path::Path, provider: &str) -> Vec<UsageReading> {
    let mut newest: HashMap<Option<String>, (Timestamp, UsageReading)> = HashMap::new();
    for tail in recent_sessions(&home.join("sessions")).iter().filter_map(|file| read_tail(file, CODEX_TAIL)) {
        for reading in tail.lines().filter_map(|line| codex_event(line, provider)).flatten() {
            let Ok(read_at) = reading.read_at.parse::<Timestamp>() else {
                continue;
            };
            if newest.get(&reading.window).is_none_or(|(newer, _)| read_at > *newer) {
                newest.insert(reading.window.clone(), (read_at, reading));
            }
        }
    }
    let mut readings: Vec<UsageReading> = newest.into_values().map(|(_, reading)| reading).collect();
    readings.sort_by(|a, b| a.window.cmp(&b.window));
    readings
}

/// How many of the newest session files are searched for a reading.
const CODEX_SESSIONS: usize = 8;

/// The [`CODEX_SESSIONS`] newest `rollout-*.jsonl` files in the two newest
/// `YYYY/MM/DD` folders, newest first.
fn recent_sessions(sessions: &std::path::Path) -> Vec<PathBuf> {
    let dirs_of = |dir: &std::path::Path| -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> =
            std::fs::read_dir(dir).map(|entries| entries.flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect()).unwrap_or_default();
        dirs.sort_unstable_by(|a, b| b.cmp(a));
        dirs
    };
    let days = dirs_of(sessions).iter().flat_map(|year| dirs_of(year)).flat_map(|month| dirs_of(&month)).take(2).collect::<Vec<_>>();
    let mut files: Vec<_> = days
        .iter()
        .filter_map(|day| std::fs::read_dir(day).ok())
        .flat_map(|entries| entries.flatten())
        .filter(|entry| entry.file_name().to_str().is_some_and(|name| name.starts_with("rollout-") && name.ends_with(".jsonl")))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    files.sort_unstable_by(|a, b| b.cmp(a));
    files.into_iter().take(CODEX_SESSIONS).map(|(_, path)| path).collect()
}

fn read_tail(path: &std::path::Path, size: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(size))).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// A session line's window readings, when it is a `token_count` event
/// with rate limits.
fn codex_event(line: &str, provider: &str) -> Option<Vec<UsageReading>> {
    if !line.contains("\"token_count\"") {
        return None;
    }
    let event: serde_json::Value = serde_json::from_str(line).ok()?;
    let payload = event.get("payload")?;
    if payload.get("type")?.as_str()? != "token_count" {
        return None;
    }
    let limits = payload.get("rate_limits").filter(|limits| limits.is_object())?;
    let read_at = event.get("timestamp")?.as_str()?.parse::<Timestamp>().ok()?;
    let readings: Vec<UsageReading> = ["primary", "secondary"].iter().filter_map(|name| codex_window(limits.get(*name)?, read_at, provider)).collect();
    (!readings.is_empty()).then_some(readings)
}

fn codex_window(window: &serde_json::Value, read_at: Timestamp, provider: &str) -> Option<UsageReading> {
    let used = window.get("used_percent")?.as_f64()?;
    let minutes = window.get("window_minutes").and_then(serde_json::Value::as_i64);
    let name = match minutes {
        Some(300) => "five_hour".to_string(),
        Some(10080) => "seven_day".to_string(),
        Some(minutes) => format!("{minutes}_minutes"),
        None => return None,
    };
    let resets_at = window.get("resets_at").and_then(serde_json::Value::as_i64).and_then(|at| Timestamp::from_second(at).ok()).or_else(|| {
        window.get("resets_in_seconds").and_then(serde_json::Value::as_i64).and_then(|secs| read_at.checked_add(jiff::SignedDuration::from_secs(secs)).ok())
    });
    Some(UsageReading {
        provider: provider.to_string(),
        account: None,
        window: Some(name),
        status: if used >= 100.0 { "rejected" } else { "allowed" }.to_string(),
        used_percent: Some(used),
        resets_at: resets_at.map(|at| at.to_string()),
        read_at: read_at.to_string(),
        job_id: None,
    })
}

fn readings_in(path: &std::path::Path) -> AgentResult<Vec<UsageReading>> {
    let mut readings = load(path)?.readings;
    readings.sort_by_key(UsageReading::key);
    Ok(readings)
}

fn load(path: &std::path::Path) -> AgentResult<UsageFile> {
    match std::fs::read_to_string(path) {
        Ok(content) if content.trim().is_empty() => Ok(UsageFile::default()),
        Ok(content) => serde_json::from_str(&content).map_err(|err| format!("{} is not a usage file: {err}", path.display()).into()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(UsageFile::default()),
        Err(err) => Err(format!("Cannot read {}: {err}", path.display()).into()),
    }
}

/// What this process wrote last per window, and when.
static WRITTEN: LazyLock<Mutex<HashMap<Key, (UsageReading, Instant)>>> = LazyLock::new(Default::default);
static WARNED: AtomicBool = AtomicBool::new(false);

/// Save `reading` as its window's newest. A failure warns once per process
/// and leaves the job alone.
pub fn record(reading: UsageReading) {
    let key = reading.key();
    if let Ok(written) = WRITTEN.lock()
        && let Some((last, at)) = written.get(&key)
        && last.same_values(&reading)
        && at.elapsed() < UNCHANGED_REWRITE
    {
        return;
    }
    match save(&file_path(), &reading) {
        Ok(changed) => {
            let provider = reading.provider.clone();
            if let Ok(mut written) = WRITTEN.lock() {
                written.insert(key, (reading, Instant::now()));
            }
            // A new reading re-plans the provider's budget (DEV-1457).
            if changed {
                crate::services::budget_planner::on_reading(&provider);
            }
        }
        Err(err) if !WARNED.swap(true, Ordering::Relaxed) => {
            crate::output::OutputRenderer::new(crate::output::OutputFormat::Text, crate::output::LogLevel::Warn)
                .log_warn(format_args!("Could not save the {} usage reading: {err}", reading.provider));
        }
        Err(_) => {}
    }
}

/// Whether the reading is new to the history.
fn save(path: &std::path::Path, reading: &UsageReading) -> AgentResult<bool> {
    let dir = path.parent().map(std::path::Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&dir).map_err(|err| format!("Cannot create {}: {err}", dir.display()))?;
    let _lock = crate::storage::safety::acquire_storage_lock_within(&dir, "usage", Duration::from_secs(5)).map_err(|err| err.to_string())?;
    let mut file = load(path)?;
    let newer = |old: &UsageReading| match (old.read_at.parse::<Timestamp>(), reading.read_at.parse::<Timestamp>()) {
        (Ok(old), Ok(new)) => new >= old,
        _ => true,
    };
    let changed = match file.readings.iter_mut().find(|old| old.key() == reading.key()) {
        Some(old) if newer(old) => {
            let changed = reading.changed_from(old);
            *old = reading.clone();
            changed
        }
        Some(_) => return Ok(false),
        None => {
            file.readings.push(reading.clone());
            true
        }
    };
    let json = serde_json::to_string_pretty(&file).map_err(|err| err.to_string())?;
    crate::storage::safety::atomic_write_file(path, &json).map_err(|err| format!("Cannot write {}: {err}", path.display()))?;
    if changed {
        append_history(&dir.join(HISTORY_FILE), reading)?;
    }
    Ok(changed)
}

/// Every distinct reading, one JSON line each, next to `usage.json`
/// (DEV-1456): the history a planner paces starts by.
pub const HISTORY_FILE: &str = "usage-readings.jsonl";

/// A reset this much later or earlier than the last one is a new window;
/// less is the same window read again (Codex's `resets_in_seconds` drifts).
const NEW_WINDOW: jiff::SignedDuration = jiff::SignedDuration::from_mins(10);

impl UsageReading {
    /// Whether this reading belongs in the history after `last`: a new
    /// whole percent, a new status or a new window.
    fn changed_from(&self, last: &Self) -> bool {
        let whole = |reading: &Self| reading.used_percent.map(|used| used.floor() as i64);
        let reset = |reading: &Self| reading.resets_at.as_deref().and_then(|at| at.parse::<Timestamp>().ok());
        let new_window = match (reset(self), reset(last)) {
            (Some(new), Some(old)) => new.duration_since(old).abs() > NEW_WINDOW,
            (new, old) => new.is_some() != old.is_some(),
        };
        whole(self) != whole(last) || self.status != last.status || new_window
    }
}

/// `usage-readings.jsonl` in lotar's state directory, next to `usage.json`.
pub fn history_path() -> PathBuf {
    crate::services::state_dir::machine().join(HISTORY_FILE)
}

fn append_history(path: &std::path::Path, reading: &UsageReading) -> AgentResult<()> {
    let line = serde_json::to_string(reading).map_err(|err| err.to_string())?;
    jsonl::append(path, true, &line).map_err(|err| format!("Cannot write {}: {err}", path.display()).into())
}

/// The stored readings, oldest first: only `provider`'s when given, only
/// those read at or after `since`. No file yet is no readings; a line that
/// isn't a reading (a write cut short) is skipped.
pub fn history(registry: &ProviderRegistry, provider: Option<&str>, since: Option<Timestamp>) -> AgentResult<Vec<UsageReading>> {
    refresh_sessions(registry);
    history_in(&history_path(), provider, since)
}

fn history_in(path: &std::path::Path, provider: Option<&str>, since: Option<Timestamp>) -> AgentResult<Vec<UsageReading>> {
    let read = std::fs::File::open(path).and_then(|file| jsonl::lines(std::io::BufReader::new(file)).collect::<Result<Vec<_>, _>>());
    let lines = match read {
        Ok(lines) => lines,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("Cannot read {}: {err}", path.display()).into()),
    };
    Ok(lines
        .iter()
        .filter_map(|line| serde_json::from_str::<UsageReading>(line).ok())
        .filter(|reading| provider.is_none_or(|provider| reading.provider.eq_ignore_ascii_case(provider)))
        .filter(|reading| since.is_none_or(|since| reading.read_at.parse::<Timestamp>().is_ok_and(|at| at >= since)))
        .collect())
}

/// Timeout for querying `agy usage --json`.
const AGY_USAGE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Deserialize)]
struct AgyUsageEnvelope {
    #[serde(default)]
    status: String,
    #[serde(default)]
    command: Option<AgyUsageCommand>,
}

#[derive(Deserialize)]
struct AgyUsageCommand {
    #[serde(default)]
    data: Option<AgyUsageData>,
}

#[derive(Deserialize)]
struct AgyUsageData {
    #[serde(default)]
    groups: Vec<AgyUsageGroup>,
}

#[derive(Deserialize)]
struct AgyUsageGroup {
    #[serde(default)]
    name: String,
    #[serde(default)]
    buckets: Vec<AgyUsageBucket>,
}

#[derive(Deserialize)]
struct AgyUsageBucket {
    #[serde(default)]
    id: String,
    #[serde(default)]
    window: String,
    #[serde(default)]
    remaining_fraction: Option<f64>,
    #[serde(default)]
    reset_time: Option<String>,
}

/// Parses `agy usage --json` stdout into [`UsageReading`] entries. Gemini buckets are recorded under
/// the source's provider (`antigravity`) and third-party (`3p-*`, Claude/GPT) buckets under `third_party`
/// (`antigravity-3p`) so they never hold each other.
pub fn parse_antigravity_usage(raw: &str, source: &Source, third_party: &str, job_id: Option<&str>, now: Timestamp) -> AgentResult<Vec<UsageReading>> {
    let envelope: AgyUsageEnvelope = serde_json::from_str(raw.trim()).map_err(|err| format!("invalid agy usage JSON: {err}"))?;
    if !envelope.status.is_empty() && !envelope.status.eq_ignore_ascii_case("SUCCESS") {
        return Err(format!("agy usage returned status {}", envelope.status).into());
    }
    let groups = envelope.command.and_then(|cmd| cmd.data).map(|data| data.groups).unwrap_or_default();
    let mut readings = Vec::new();
    for group in groups {
        let is_gemini = group.name.to_ascii_lowercase().contains("gemini");
        for bucket in group.buckets {
            let Some(raw_remaining) = bucket.remaining_fraction.filter(|value| value.is_finite()) else {
                continue;
            };
            let remaining = raw_remaining.clamp(0.0, 1.0);
            let used_percent = ((1.0 - remaining) * 1000.0).round() / 10.0;
            let resets_at =
                bucket.reset_time.as_deref().and_then(|raw| raw.trim().parse::<Timestamp>().ok()).filter(|ts| ts.as_second() > 0).map(|ts| ts.to_string());
            let gemini_bucket = is_gemini || bucket.id.starts_with("gemini-");
            if !gemini_bucket && remaining >= 1.0 && resets_at.is_none() {
                continue;
            }
            let provider = if gemini_bucket { source.provider.clone() } else { third_party.to_string() };
            let window = match (bucket.window.as_str(), bucket.id.as_str()) {
                ("5h", _) | (_, "gemini-5h" | "3p-5h") => "five_hour".to_string(),
                ("weekly", _) | (_, "gemini-weekly" | "3p-weekly") => "seven_day".to_string(),
                (_, id) if !id.is_empty() => id.to_string(),
                (window, _) if !window.is_empty() => window.to_string(),
                _ => continue,
            };
            let status = if remaining <= 0.0 || used_percent >= 100.0 {
                "rejected"
            } else if used_percent >= 90.0 {
                "allowed_warning"
            } else {
                "allowed"
            };
            readings.push(UsageReading {
                provider,
                account: source.account.clone(),
                window: Some(window),
                status: status.to_string(),
                used_percent: Some(used_percent),
                resets_at,
                read_at: now.to_string(),
                job_id: job_id.map(str::to_string),
            });
        }
    }
    Ok(readings)
}

/// The latest reset time among `rejected` readings for `provider` (the job's own model group), ignoring
/// other model groups and non-rejected `allowed_warning` windows.
pub fn antigravity_rejected_reset(readings: &[UsageReading], provider: &str) -> Option<Timestamp> {
    readings
        .iter()
        .filter(|reading| reading.provider == provider && reading.status == "rejected")
        .filter_map(|reading| reading.resets_at.as_deref().and_then(|at| at.parse::<Timestamp>().ok()))
        .max()
}

fn find_agy_program(profile_command: Option<&str>) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("LOTAR_AGY_BIN") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    if let Some(command) = profile_command.map(str::trim).filter(|c| !c.is_empty()) {
        let name = std::path::Path::new(command).file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if name == "agy" || name == "agy.exe" {
            return Some(PathBuf::from(command));
        }
        // A profile overriding `command` with something else (e.g. a replay/fake test binary) shouldn't hit real `agy`.
        return None;
    }
    harnessmux::paths::find_program("agy", &["~/.local/bin".to_string()])
}

/// Runs `<agy> usage --json` with a bounded timeout and parses the quota buckets.
pub fn probe_antigravity_usage(
    program: &std::path::Path,
    source: &Source,
    third_party: &str,
    job_id: Option<&str>,
    now: Timestamp,
) -> AgentResult<Vec<UsageReading>> {
    let mut usage = std::process::Command::new(program);
    usage.args(["usage", "--json"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = crate::utils::spawn::spawn(&mut usage).map_err(|err| format!("starting {} usage --json: {err}", program.display()))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let read_stream = |pipe: Option<std::process::ChildStdout>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = std::io::Read::read_to_end(&mut pipe, &mut out);
            }
            out
        })
    };
    let read_err = |pipe: Option<std::process::ChildStderr>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = std::io::Read::read_to_end(&mut pipe, &mut out);
            }
            out
        })
    };
    let out_handle = read_stream(stdout);
    let err_handle = read_err(stderr);
    let deadline = Instant::now() + AGY_USAGE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{} usage --json timed out after {}s", program.display(), AGY_USAGE_TIMEOUT.as_secs()).into());
            }
            Err(err) => return Err(format!("waiting for {} usage --json: {err}", program.display()).into()),
        }
    };
    let stdout = String::from_utf8_lossy(&out_handle.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err_handle.join().unwrap_or_default()).into_owned();
    if !status.success() {
        let detail = if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() };
        return Err(format!("{} usage --json exited with {status}: {detail}", program.display()).into());
    }
    parse_antigravity_usage(&stdout, source, third_party, job_id, now)
}

/// The usage limit `agy usage --json`'s third-party buckets count under for
/// `spec`: its first usage group, else `<provider>-3p`.
pub fn agy_group(spec: &ProviderSpec) -> String {
    spec.usage_groups.keys().next().cloned().unwrap_or_else(|| format!("{}-3p", spec.name))
}

/// Queries `agy usage --json` for a job on a provider whose usage reader is
/// `agy` (Antigravity) and records its quota readings in `usage.json`.
/// Failures are ignored so quota probing never breaks a job. Returns the recorded readings.
pub fn record_agy_usage(registry: &ProviderRegistry, source: &Source, profile: &AgentProfileDetail, job_id: &str) -> Vec<UsageReading> {
    let Some(spec) = registry.of_usage(&source.provider).filter(|spec| spec.usage_reader == AgentUsageReader::Agy) else {
        return Vec::new();
    };
    let Some(program) = find_agy_program(profile.command.as_deref()) else {
        return Vec::new();
    };
    let source = Source { provider: spec.name.clone(), account: source.account.clone() };
    let Ok(readings) = probe_antigravity_usage(&program, &source, &agy_group(spec), Some(job_id), Timestamp::now()) else {
        return Vec::new();
    };
    for reading in &readings {
        record(reading.clone());
    }
    readings
}

/// Refreshes the readings of each provider whose usage reader is `agy`
/// (Antigravity) on demand (for `lotar usage --refresh`). Returns `Ok(0)`
/// when `agy` is not installed.
pub fn refresh_agy_usage(registry: &ProviderRegistry) -> AgentResult<usize> {
    let Some(program) = find_agy_program(None) else {
        return Ok(0);
    };
    let mut count = 0;
    for spec in registry.providers().iter().filter(|spec| spec.usage_reader == AgentUsageReader::Agy) {
        let source = Source { provider: spec.name.clone(), account: None };
        let readings = probe_antigravity_usage(&program, &source, &agy_group(spec), None, Timestamp::now())?;
        count += readings.len();
        for reading in readings {
            save(&file_path(), &reading)?;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_session_windows_become_readings() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("sessions/2026/12/02");
        std::fs::create_dir_all(&day).unwrap();
        let event = r#"{"timestamp":"2026-12-02T05:50:00.000Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"primary":{"used_percent":12.0,"window_minutes":300,"resets_at":1796200200},"secondary":{"used_percent":100.0,"window_minutes":10080,"resets_in_seconds":3600}}}}"#;
        let other = r#"{"timestamp":"2026-12-02T05:51:00.000Z","type":"event_msg","payload":{"type":"agent_message","message":"done"}}"#;
        std::fs::write(day.join("rollout-2026-12-02T05-00-00-a.jsonl"), format!("{event}\n{other}\n")).unwrap();

        let readings = codex_readings(dir.path(), "codex");
        assert_eq!(readings.len(), 2);
        assert_eq!((readings[0].window.as_deref(), readings[0].used_percent, readings[0].status.as_str()), (Some("five_hour"), Some(12.0), "allowed"));
        assert_eq!(readings[0].resets_at.as_deref(), Some("2026-12-02T08:30:00Z"));
        assert_eq!((readings[1].window.as_deref(), readings[1].status.as_str()), (Some("seven_day"), "rejected"));
        assert_eq!(readings[1].resets_at.as_deref(), Some("2026-12-02T06:50:00Z"));
        assert!(readings.iter().all(|reading| reading.provider == "codex" && reading.read_at == "2026-12-02T05:50:00Z"));
    }

    /// DEV-1524: T3 Code's provider logs carry each Claude turn's windows;
    /// the newest per window wins, across logs, under lotar's provider name.
    #[test]
    fn dev1524_t3_provider_logs_give_claude_its_windows() {
        let dir = tempfile::tempdir().unwrap();
        let event = |at: &str, used: f64| {
            format!(
                r#"[{at}] NTIVE: {{"provider":"claudeAgent","kind":"protocol","event":{{"direction":"incoming","stage":"decoded","payload":{{"type":"rate_limit_event","rate_limit_info":{{"status":"allowed","resetsAt":1797955200,"rateLimitType":"seven_day","unifiedWindows":{{"seven_day":{{"utilization":{used},"resetsAt":1797955200,"status":"allowed"}}}}}},"written_at":"{at}"}}}}}}"#
            )
        };
        let other = r#"[2026-12-21T08:58:00.000Z] NTIVE: {"provider":"claudeAgent","event":{"payload":{"type":"assistant","text":"\"rate_limit_event\""}}}"#;
        std::fs::write(dir.path().join("events.a.log"), format!("{}\n{other}\n", event("2026-12-21T08:57:02.223Z", 0.59))).unwrap();
        std::fs::write(dir.path().join("events.b.log"), format!("{}\n", event("2026-12-21T07:00:00.000Z", 0.55))).unwrap();
        std::fs::write(dir.path().join("other.log"), event("2026-12-21T09:00:00.000Z", 0.9)).unwrap();

        let readings = t3_readings(dir.path(), &ProviderRegistry::builtin());
        assert_eq!(readings.len(), 1, "{readings:?}");
        let reading = &readings[0];
        assert_eq!((reading.provider.as_str(), reading.window.as_deref(), reading.used_percent), ("claude", Some("seven_day"), Some(59.0)));
        assert_eq!(reading.read_at, "2026-12-21T08:57:02.223Z");
        assert_eq!(reading.resets_at.as_deref(), Some("2026-12-22T16:00:00Z"));
        assert_eq!(reading.status, "allowed");
    }

    /// DEV-987 review #17: a newer session with only its `session_meta`
    /// doesn't hide another session's fresh reading.
    #[test]
    fn dev987_a_newer_session_without_a_reading_hides_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let yesterday = dir.path().join("sessions/2026/12/01");
        let today = dir.path().join("sessions/2026/12/02");
        std::fs::create_dir_all(&yesterday).unwrap();
        std::fs::create_dir_all(&today).unwrap();
        let event = |at: &str, used: f64| {
            format!(
                r#"{{"timestamp":"{at}","type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"secondary":{{"used_percent":{used},"window_minutes":10080,"resets_in_seconds":3600}}}}}}}}"#
            )
        };
        std::fs::write(yesterday.join("rollout-2026-12-01T20-00-00-a.jsonl"), format!("{}\n", event("2026-12-01T20:00:00.000Z", 40.0))).unwrap();
        std::fs::write(today.join("rollout-2026-12-02T05-00-00-b.jsonl"), format!("{}\n", event("2026-12-02T05:50:00.000Z", 92.0))).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let meta = r#"{"timestamp":"2026-12-02T05:55:00.000Z","type":"session_meta","payload":{"id":"c"}}"#;
        std::fs::write(today.join("rollout-2026-12-02T05-55-00-c.jsonl"), format!("{meta}\n")).unwrap();

        let readings = codex_readings(dir.path(), "codex");
        assert_eq!(readings.len(), 1, "{readings:?}");
        assert_eq!((readings[0].used_percent, readings[0].read_at.as_str()), (Some(92.0), "2026-12-02T05:50:00Z"));
    }

    /// DEV-987 review #33: a newer event with only the five-hour window
    /// doesn't hide an older event's weekly reading, in one session or two.
    #[test]
    fn dev987_each_window_keeps_its_newest_reading() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("sessions/2026/12/02");
        std::fs::create_dir_all(&day).unwrap();
        let event = |at: &str, window: &str| {
            format!(r#"{{"timestamp":"{at}","type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"primary":{window}}}}}}}"#)
        };
        let weekly = |used: f64| format!(r#"{{"used_percent":{used},"window_minutes":10080,"resets_in_seconds":86400}}"#);
        let five_hour = r#"{"used_percent":4.0,"window_minutes":300,"resets_in_seconds":3600}"#;
        let one = format!("{}\n{}\n", event("2026-12-02T05:00:00.000Z", &weekly(40.0)), event("2026-12-02T05:50:00.000Z", &weekly(92.0)));
        std::fs::write(day.join("rollout-2026-12-02T05-00-00-a.jsonl"), format!("{one}{}\n", event("2026-12-02T05:52:00.000Z", five_hour))).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(day.join("rollout-2026-12-02T05-53-00-b.jsonl"), format!("{}\n", event("2026-12-02T05:54:00.000Z", five_hour))).unwrap();

        let readings = codex_readings(dir.path(), "codex");
        let windows: Vec<_> = readings.iter().map(|r| (r.window.as_deref().unwrap_or("-"), r.used_percent, r.read_at.as_str())).collect();
        assert_eq!(windows, [("five_hour", Some(4.0), "2026-12-02T05:54:00Z"), ("seven_day", Some(92.0), "2026-12-02T05:50:00Z")]);
    }

    /// DEV-1456: the history keeps a reading only when its whole percent,
    /// status or window changes, and filters by provider and time.
    #[test]
    fn dev1456_history_keeps_only_changed_readings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.json");
        let reading = |provider: &str, used: f64, resets_at: &str, read_at: &str| UsageReading {
            provider: provider.to_string(),
            account: None,
            window: Some("seven_day".to_string()),
            status: "allowed".to_string(),
            used_percent: Some(used),
            resets_at: Some(resets_at.to_string()),
            read_at: read_at.to_string(),
            job_id: None,
        };
        let week = "2026-12-20T00:00:00Z";
        for stored in [
            reading("codex", 40.0, week, "2026-12-18T10:00:00Z"),
            reading("codex", 40.6, "2026-12-20T00:00:03Z", "2026-12-18T10:05:00Z"),
            reading("codex", 41.0, week, "2026-12-18T10:10:00Z"),
            reading("codex", 41.0, "2026-12-27T00:00:00Z", "2026-12-20T00:01:00Z"),
            reading("antigravity", 5.0, week, "2026-12-18T11:00:00Z"),
            reading("codex", 39.0, week, "2026-12-18T09:00:00Z"),
        ] {
            save(&path, &stored).unwrap();
        }
        let history_file = dir.path().join(HISTORY_FILE);
        let codex: Vec<_> = history_in(&history_file, Some("codex"), None).unwrap().into_iter().map(|r| (r.used_percent, r.read_at)).collect();
        assert_eq!(
            codex,
            [(Some(40.0), "2026-12-18T10:00:00Z".into()), (Some(41.0), "2026-12-18T10:10:00Z".into()), (Some(41.0), "2026-12-20T00:01:00Z".into())],
            "a fraction and a drifting reset add nothing; an older reading is ignored"
        );
        let since = "2026-12-18T10:30:00Z".parse().ok();
        let recent: Vec<_> = history_in(&history_file, None, since).unwrap().into_iter().map(|r| r.provider).collect();
        assert_eq!(recent, ["codex", "antigravity"]);
        let mut cut = std::fs::read(&history_file).unwrap();
        cut.extend_from_slice(b"{\"provider\":\"caf\xc3");
        std::fs::write(&history_file, cut).unwrap();
        assert_eq!(history_in(&history_file, None, None).unwrap().len(), 4, "a line cut inside a character is skipped");
        append_history(&history_file, &reading("codex", 50.0, week, "2026-12-20T00:02:00Z")).unwrap();
        assert_eq!(history_in(&history_file, None, None).unwrap().len(), 5, "the next reading starts its own line");
        assert!(history_in(&dir.path().join("none.jsonl"), None, None).unwrap().is_empty());
    }

    fn profile(runner: &str, provider: Option<&str>, env: &[(&str, &str)]) -> AgentProfileDetail {
        AgentProfileDetail {
            runner: runner.to_string(),
            provider: provider.map(str::to_string),
            env: env.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect(),
            ..AgentProfileDetail::default()
        }
    }

    #[test]
    fn provider_and_account_follow_the_runner_and_profile() {
        let source = |runner, provider, env: &[(&str, &str)]| Source::of(&ProviderRegistry::builtin(), &profile(runner, provider, env));
        assert_eq!(source("claude", None, &[]), Source { provider: "claude".into(), account: None });
        assert_eq!(source("codex", None, &[("CODEX_HOME", "/w/codex")]), Source { provider: "codex".into(), account: Some("/w/codex".into()) });
        assert_eq!(source("t3", Some("claudeAgent"), &[("CLAUDE_CONFIG_DIR", "/w/c")]).account.as_deref(), Some("/w/c"));
        assert_eq!(source("t3", Some("claudeAgent"), &[]).provider, "claude");
        assert_eq!(source("t3", Some("codex"), &[]).provider, "codex");
        assert_eq!(source("t3", Some("antigravity"), &[]).provider, "antigravity");
        assert_eq!(source("antigravity", None, &[]).provider, "antigravity");
        assert_eq!(source("agy", None, &[]).provider, "antigravity");
        let mut agy_claude = profile("antigravity", None, &[]);
        agy_claude.model = Some("claude-opus-5-5-high".into());
        assert_eq!(Source::of(&ProviderRegistry::builtin(), &agy_claude).provider, "antigravity-3p");
        let mut agy_gemini = profile("antigravity", None, &[]);
        agy_gemini.model = Some("gemini-4-neon-high".into());
        assert_eq!(Source::of(&ProviderRegistry::builtin(), &agy_gemini).provider, "antigravity");
        let mut t3_agy_claude = profile("t3", Some("antigravity"), &[]);
        t3_agy_claude.model = Some("claude-sonnet-5-5".into());
        assert_eq!(Source::of(&ProviderRegistry::builtin(), &t3_agy_claude).provider, "antigravity-3p");
        assert_eq!(source("t3", None, &[]).provider, "t3");
        // Another provider's variable is not this one's account.
        assert_eq!(source("claude", None, &[("CODEX_HOME", "/w/codex")]).account, None);
        // A runner's provider setting applies only to t3.
        assert_eq!(source("codex", Some("claudeAgent"), &[]).provider, "codex");
    }

    #[test]
    fn readings_from_a_rate_limit_and_from_a_pause() {
        let source = Source { provider: "claude".into(), account: None };
        let now: Timestamp = "2026-11-25T12:00:00Z".parse().unwrap();
        let limit = harnessmux::RateLimit {
            status: "allowed_warning".into(),
            window: Some("seven_day".into()),
            resets_at: Some("2026-12-01T16:00:00.000Z".into()),
            utilization: Some(0.26),
        };
        let reading = UsageReading::from_rate_limit(&source, &limit, "job-1", now);
        assert_eq!(reading.used_percent, Some(26.0));
        assert_eq!(
            (reading.window.as_deref(), reading.status.as_str(), reading.read_at.as_str()),
            (Some("seven_day"), "allowed_warning", "2026-11-25T12:00:00Z")
        );
        let reset: Timestamp = "2026-11-25T17:00:00Z".parse().unwrap();
        let paused = UsageReading::rejected(&source, "You've hit your 5-hour limit · resets 6pm", Some(reset), "job-2", now);
        assert_eq!(
            (paused.window.as_deref(), paused.status.as_str(), paused.resets_at.as_deref()),
            (Some("five_hour"), "rejected", Some("2026-11-25T17:00:00Z"))
        );
        assert_eq!(UsageReading::rejected(&source, "You've hit your weekly limit", None, "j", now).window.as_deref(), Some("seven_day"));
        assert_eq!(UsageReading::rejected(&source, "You've hit your usage limit.", None, "j", now).window, None);
    }

    #[test]
    fn dev1096_claude_sends_the_used_share_under_unified_windows() {
        let source = Source { provider: "claude".into(), account: None };
        let now: Timestamp = "2026-12-06T12:00:00Z".parse().unwrap();
        let info = serde_json::json!({
            "status": "allowed",
            "rateLimitType": "seven_day",
            "resetsAt": 1_796_745_600,
            "unifiedWindows": {"seven_day": {"utilization": 0.35, "resetsAt": 1_796_745_600, "status": "allowed"}}
        });
        let limit = harnessmux::failure::rate_limit(&info).expect("a rate limit");
        let reading = UsageReading::from_rate_limit(&source, &limit, "job-1", now);
        assert_eq!((reading.window.as_deref(), reading.used_percent), (Some("seven_day"), Some(35.0)));
    }

    #[test]
    fn the_newest_reading_per_window_wins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.json");
        let reading = |window: &str, status: &str, read_at: &str| UsageReading {
            provider: "claude".into(),
            account: None,
            window: Some(window.into()),
            status: status.into(),
            used_percent: None,
            resets_at: None,
            read_at: read_at.into(),
            job_id: None,
        };
        save(&path, &reading("five_hour", "allowed", "2026-11-25T12:00:00Z")).unwrap();
        save(&path, &reading("seven_day", "allowed_warning", "2026-11-25T12:00:00Z")).unwrap();
        save(&path, &reading("five_hour", "rejected", "2026-11-25T13:00:00Z")).unwrap();
        // An older reading (another server's, late) doesn't replace a newer one.
        save(&path, &reading("five_hour", "allowed", "2026-11-25T12:30:00Z")).unwrap();
        let saved = readings_in(&path).unwrap();
        let statuses: Vec<_> = saved.iter().map(|r| (r.window.clone().unwrap_or_default(), r.status.clone())).collect();
        assert_eq!(statuses, [("five_hour".to_string(), "rejected".to_string()), ("seven_day".to_string(), "allowed_warning".to_string())]);
        std::fs::write(&path, "not json").unwrap();
        assert!(readings_in(&path).is_err_and(|err| err.to_string().contains("usage.json")));
    }

    #[test]
    fn parses_agy_usage_json_into_five_hour_and_weekly_readings() {
        let raw = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.9885688424110413, "reset_time": "2026-12-10T20:20:12Z"},
                                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.05, "reset_time": "2026-12-04T01:20:12Z"}
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"},
                                {"id": "3p-5h", "window": "5h", "remaining_fraction": 0.0, "reset_time": "2026-12-04T02:00:00Z"}
                            ]
                        }
                    ]
                }
            }
        }"#;
        let source = Source { provider: "antigravity".into(), account: None };
        let now: Timestamp = "2026-12-03T20:30:00Z".parse().unwrap();
        let readings = parse_antigravity_usage(raw, &source, "antigravity-3p", Some("job-9"), now).unwrap();
        assert_eq!(readings.len(), 3, "unused 3p-weekly is skipped, active 3p-5h is kept: {readings:?}");
        assert_eq!(
            (
                readings[0].provider.as_str(),
                readings[0].window.as_deref(),
                readings[0].used_percent,
                readings[0].status.as_str(),
                readings[0].resets_at.as_deref()
            ),
            ("antigravity", Some("seven_day"), Some(1.1), "allowed", Some("2026-12-10T20:20:12Z"))
        );
        assert_eq!(
            (
                readings[1].provider.as_str(),
                readings[1].window.as_deref(),
                readings[1].used_percent,
                readings[1].status.as_str(),
                readings[1].resets_at.as_deref()
            ),
            ("antigravity", Some("five_hour"), Some(95.0), "allowed_warning", Some("2026-12-04T01:20:12Z"))
        );
        assert_eq!(
            (
                readings[2].provider.as_str(),
                readings[2].window.as_deref(),
                readings[2].used_percent,
                readings[2].status.as_str(),
                readings[2].resets_at.as_deref()
            ),
            ("antigravity-3p", Some("five_hour"), Some(100.0), "rejected", Some("2026-12-04T02:00:00Z"))
        );
    }

    #[test]
    fn parses_agy_usage_json_skips_buckets_missing_remaining_fraction() {
        let raw = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {"id": "gemini-weekly", "window": "weekly", "reset_time": "2026-12-10T20:20:12Z"},
                                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.75, "reset_time": "2026-12-04T01:20:12Z"}
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {"id": "3p-5h", "window": "5h", "remaining_fraction": null, "reset_time": "2026-12-04T02:00:00Z"}
                            ]
                        }
                    ]
                }
            }
        }"#;
        let source = Source { provider: "antigravity".into(), account: None };
        let now: Timestamp = "2026-12-03T20:30:00Z".parse().unwrap();
        let readings = parse_antigravity_usage(raw, &source, "antigravity-3p", None, now).unwrap();
        assert_eq!(readings.len(), 1, "{readings:?}");
        assert_eq!((readings[0].provider.as_str(), readings[0].window.as_deref(), readings[0].used_percent), ("antigravity", Some("five_hour"), Some(25.0)));
    }

    /// DEV-1208: a provider in `agent.providers` picks its usage reader;
    /// the readings carry its name and its usage group's.
    #[test]
    fn a_configured_provider_picks_its_usage_reader() {
        use crate::config::types::AgentProviderConfig;
        use std::collections::BTreeMap;
        let overrides = BTreeMap::from([
            (
                "opencode".to_string(),
                AgentProviderConfig { usage_reader: Some(AgentUsageReader::CodexSessions), account_env: Some("OPENCODE_HOME".into()), ..Default::default() },
            ),
            (
                "gravity".to_string(),
                AgentProviderConfig {
                    usage_reader: Some(AgentUsageReader::Agy),
                    usage_groups: Some(BTreeMap::from([("gravity-others".to_string(), vec!["*claude*".to_string()])])),
                    ..Default::default()
                },
            ),
        ]);
        let registry = ProviderRegistry::with_overrides(&overrides);
        let reading = |reader| registry.providers().iter().filter(|spec| spec.usage_reader == reader).map(|spec| spec.name.as_str()).collect::<Vec<_>>();
        assert_eq!(reading(AgentUsageReader::CodexSessions), ["codex", "opencode"]);
        assert_eq!(reading(AgentUsageReader::Agy), ["antigravity", "gravity"]);
        assert_eq!(reading(AgentUsageReader::Agent), ["claude"]);

        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("sessions/2026/12/02");
        std::fs::create_dir_all(&day).unwrap();
        let event = r#"{"timestamp":"2026-12-02T05:50:00.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":12.0,"window_minutes":300}}}}"#;
        std::fs::write(day.join("rollout-2026-12-02T05-00-00-a.jsonl"), format!("{event}\n")).unwrap();
        let readings = codex_readings(dir.path(), "opencode");
        assert_eq!(readings.iter().map(|reading| reading.provider.as_str()).collect::<Vec<_>>(), ["opencode"]);

        let mut profile = profile("gravity", None, &[]);
        profile.model = Some("claude-sonnet-5-5".into());
        let source = Source::of(&registry, &profile);
        assert_eq!(source.provider, "gravity-others");
        let spec = registry.of_usage(&source.provider).unwrap();
        assert_eq!((spec.name.as_str(), agy_group(spec).as_str()), ("gravity", "gravity-others"));
        let raw = r#"{"status": "SUCCESS", "command": {"name": "usage", "data": {"groups": [
            {"name": "Gemini Models", "buckets": [{"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.75, "reset_time": "2026-12-04T01:20:12Z"}]},
            {"name": "Claude and GPT models", "buckets": [{"id": "3p-5h", "window": "5h", "remaining_fraction": 0.5, "reset_time": "2026-12-04T02:00:00Z"}]}
        ]}}}"#;
        let named = Source { provider: spec.name.clone(), account: None };
        let readings = parse_antigravity_usage(raw, &named, &agy_group(spec), None, "2026-12-03T20:30:00Z".parse().unwrap()).unwrap();
        assert_eq!(readings.iter().map(|reading| reading.provider.as_str()).collect::<Vec<_>>(), ["gravity", "gravity-others"]);
    }

    /// DEV-1208: a provider T3 Code knows under another instance id keeps its
    /// name and login from the profile to its usage readings.
    #[test]
    fn a_t3_instance_id_round_trips_to_its_provider() {
        use crate::config::types::AgentProviderConfig;
        use std::collections::BTreeMap;
        let overrides = BTreeMap::from([(
            "opencode".to_string(),
            AgentProviderConfig { t3_instance: Some("team-east".into()), account_env: Some("OPENCODE_HOME".into()), ..Default::default() },
        )]);
        let registry = ProviderRegistry::with_overrides(&overrides);
        let instance = registry.t3_instance("opencode".to_string());
        assert_eq!(instance, "team-east");
        assert_eq!(registry.canonical(&instance), "opencode");
        assert_eq!(registry.t3_agent(&instance), "opencode");
        assert_eq!(registry.usage_provider(&instance, None), "opencode");
        let source = Source::of(&registry, &profile("t3", Some(&instance), &[("OPENCODE_HOME", "/w/east")]));
        assert_eq!(source, Source { provider: "opencode".into(), account: Some("/w/east".into()) });
    }

    #[test]
    fn antigravity_rejected_reset_picks_latest_rejected_in_jobs_group() {
        let reading = |provider: &str, window: &str, status: &str, used: f64, resets_at: &str| UsageReading {
            provider: provider.into(),
            account: None,
            window: Some(window.into()),
            status: status.into(),
            used_percent: Some(used),
            resets_at: Some(resets_at.into()),
            read_at: "2026-12-03T20:00:00Z".into(),
            job_id: None,
        };
        let readings = vec![
            reading("antigravity", "seven_day", "allowed_warning", 91.0, "2026-12-03T21:00:00Z"),
            reading("antigravity", "five_hour", "rejected", 100.0, "2026-12-04T00:00:00Z"),
            reading("antigravity-3p", "five_hour", "rejected", 100.0, "2026-12-04T02:00:00Z"),
        ];
        assert_eq!(antigravity_rejected_reset(&readings, "antigravity"), Some("2026-12-04T00:00:00Z".parse().unwrap()));
        assert_eq!(antigravity_rejected_reset(&readings, "antigravity-3p"), Some("2026-12-04T02:00:00Z".parse().unwrap()));

        let both_rejected = vec![
            reading("antigravity", "five_hour", "rejected", 100.0, "2026-12-04T00:00:00Z"),
            reading("antigravity", "seven_day", "rejected", 100.0, "2026-12-07T00:00:00Z"),
        ];
        assert_eq!(antigravity_rejected_reset(&both_rejected, "antigravity"), Some("2026-12-07T00:00:00Z".parse().unwrap()));
    }
}
