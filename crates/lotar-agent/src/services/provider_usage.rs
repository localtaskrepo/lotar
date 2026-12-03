//! Each provider's newest usage-limit reading (DEV-862): how much of a
//! window (Claude's five-hour or weekly limit) is used and when it resets,
//! as the agents of lotar's jobs report it. Kept machine-wide in
//! `usage.json` next to the agent queue, so every repository's server
//! writes the same file and scripts read it with `lotar usage`.
//!
//! Readings come from claude-agent-acp's `_claude/rateLimit` (harnessmux
//! `Usage.rate_limit`), from Antigravity's `agy usage --json` (DEV-1032),
//! and from a job paused on a usage limit, the only reading Codex and T3
//! Code give today.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::config::types::AgentProfileDetail;

/// An unchanged reading rewrites the file at most this often: Claude sends
/// one with every usage update.
const UNCHANGED_REWRITE: Duration = Duration::from_secs(60);

/// Who a reading is for: the provider and its login.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Source {
    /// `claude`, `codex`, or the runner's name for the others (`t3` when a
    /// T3 Code profile names no provider).
    pub provider: String,
    /// The profile's `CLAUDE_CONFIG_DIR` or `CODEX_HOME`, `None` for the
    /// default login.
    pub account: Option<String>,
}

/// Whether an Antigravity model slug belongs to its third-party (Claude/GPT) quota group rather than Gemini.
pub fn is_antigravity_3p_model(model: Option<&str>) -> bool {
    let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) else {
        return false;
    };
    let lower = model.to_ascii_lowercase();
    lower.contains("claude") || lower.starts_with("gpt") || lower.contains("-gpt")
}

impl Source {
    /// The provider and account a job of `profile` runs on.
    pub fn of(profile: &AgentProfileDetail) -> Self {
        let runner = profile.runner.trim().to_ascii_lowercase();
        let named = if runner == "t3" { profile.provider.as_deref().map(str::to_ascii_lowercase) } else { None };
        let provider = match named.as_deref().unwrap_or(&runner) {
            name if name.contains("claude") => "claude".to_string(),
            name if name.contains("codex") => "codex".to_string(),
            name if name.contains("antigravity") || name == "agy" => {
                if is_antigravity_3p_model(profile.model.as_deref()) {
                    "antigravity-3p".to_string()
                } else {
                    "antigravity".to_string()
                }
            }
            name => name.to_string(),
        };
        let account_var = match provider.as_str() {
            "claude" => Some("CLAUDE_CONFIG_DIR"),
            "codex" => Some("CODEX_HOME"),
            _ => None,
        };
        let account = account_var.and_then(|var| profile.env.get(var)).map(|value| value.trim().to_string()).filter(|value| !value.is_empty());
        Self { provider, account }
    }
}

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
    crate::services::agent_queue_service::queue_base_dir().join("usage.json")
}

/// The saved readings by provider, account and window; none when there is
/// no file yet.
pub fn readings() -> Result<Vec<UsageReading>, String> {
    readings_in(&file_path())
}

fn readings_in(path: &std::path::Path) -> Result<Vec<UsageReading>, String> {
    let mut readings = load(path)?.readings;
    readings.sort_by_key(UsageReading::key);
    Ok(readings)
}

fn load(path: &std::path::Path) -> Result<UsageFile, String> {
    match std::fs::read_to_string(path) {
        Ok(content) if content.trim().is_empty() => Ok(UsageFile::default()),
        Ok(content) => serde_json::from_str(&content).map_err(|err| format!("{} is not a usage file: {err}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(UsageFile::default()),
        Err(err) => Err(format!("Cannot read {}: {err}", path.display())),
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
        Ok(()) => {
            if let Ok(mut written) = WRITTEN.lock() {
                written.insert(key, (reading, Instant::now()));
            }
        }
        Err(err) if !WARNED.swap(true, Ordering::Relaxed) => {
            crate::output::OutputRenderer::new(crate::output::OutputFormat::Text, crate::output::LogLevel::Warn)
                .log_warn(format_args!("Could not save the {} usage reading: {err}", reading.provider));
        }
        Err(_) => {}
    }
}

fn save(path: &std::path::Path, reading: &UsageReading) -> Result<(), String> {
    let dir = path.parent().map(std::path::Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&dir).map_err(|err| format!("Cannot create {}: {err}", dir.display()))?;
    let _lock = crate::storage::safety::acquire_storage_lock_within(&dir, "usage", Duration::from_secs(5)).map_err(|err| err.to_string())?;
    let mut file = load(path)?;
    let newer = |old: &UsageReading| match (old.read_at.parse::<Timestamp>(), reading.read_at.parse::<Timestamp>()) {
        (Ok(old), Ok(new)) => new >= old,
        _ => true,
    };
    match file.readings.iter_mut().find(|old| old.key() == reading.key()) {
        Some(old) if newer(old) => *old = reading.clone(),
        Some(_) => return Ok(()),
        None => file.readings.push(reading.clone()),
    }
    let json = serde_json::to_string_pretty(&file).map_err(|err| err.to_string())?;
    crate::storage::safety::atomic_write_file(path, &json).map_err(|err| format!("Cannot write {}: {err}", path.display()))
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
/// `antigravity` and third-party (`3p-*`, Claude/GPT) buckets under `antigravity-3p` so they never hold each other.
pub fn parse_antigravity_usage(raw: &str, source: &Source, job_id: Option<&str>, now: Timestamp) -> Result<Vec<UsageReading>, String> {
    let envelope: AgyUsageEnvelope = serde_json::from_str(raw.trim()).map_err(|err| format!("invalid agy usage JSON: {err}"))?;
    if !envelope.status.is_empty() && !envelope.status.eq_ignore_ascii_case("SUCCESS") {
        return Err(format!("agy usage returned status {}", envelope.status));
    }
    let base_provider = source.provider.strip_suffix("-3p").unwrap_or(&source.provider);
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
            let provider = if gemini_bucket { base_provider.to_string() } else { format!("{base_provider}-3p") };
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
pub fn probe_antigravity_usage(program: &std::path::Path, source: &Source, job_id: Option<&str>, now: Timestamp) -> Result<Vec<UsageReading>, String> {
    let mut child = std::process::Command::new(program)
        .args(["usage", "--json"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|err| format!("starting {} usage --json: {err}", program.display()))?;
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
                return Err(format!("{} usage --json timed out after {}s", program.display(), AGY_USAGE_TIMEOUT.as_secs()));
            }
            Err(err) => return Err(format!("waiting for {} usage --json: {err}", program.display())),
        }
    };
    let stdout = String::from_utf8_lossy(&out_handle.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err_handle.join().unwrap_or_default()).into_owned();
    if !status.success() {
        let detail = if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() };
        return Err(format!("{} usage --json exited with {status}: {detail}", program.display()));
    }
    parse_antigravity_usage(&stdout, source, job_id, now)
}

/// Queries `agy usage --json` for an Antigravity job and records its quota readings in `usage.json`.
/// Failures are ignored so quota probing never breaks a job. Returns the recorded readings.
pub fn record_antigravity(source: &Source, profile: &AgentProfileDetail, job_id: &str) -> Vec<UsageReading> {
    if !matches!(source.provider.as_str(), "antigravity" | "antigravity-3p") {
        return Vec::new();
    }
    let Some(program) = find_agy_program(profile.command.as_deref()) else {
        return Vec::new();
    };
    let Ok(readings) = probe_antigravity_usage(&program, source, Some(job_id), Timestamp::now()) else {
        return Vec::new();
    };
    for reading in &readings {
        record(reading.clone());
    }
    readings
}

/// Refreshes Antigravity's readings on demand (for `lotar usage --refresh`). Returns `Ok(0)` when `agy` is not installed.
pub fn refresh_antigravity() -> Result<usize, String> {
    let Some(program) = find_agy_program(None) else {
        return Ok(0);
    };
    let source = Source { provider: "antigravity".to_string(), account: None };
    let readings = probe_antigravity_usage(&program, &source, None, Timestamp::now())?;
    let count = readings.len();
    for reading in readings {
        save(&file_path(), &reading)?;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let source = |runner, provider, env: &[(&str, &str)]| Source::of(&profile(runner, provider, env));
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
        assert_eq!(Source::of(&agy_claude).provider, "antigravity-3p");
        let mut agy_gemini = profile("antigravity", None, &[]);
        agy_gemini.model = Some("gemini-4-neon-high".into());
        assert_eq!(Source::of(&agy_gemini).provider, "antigravity");
        let mut t3_agy_claude = profile("t3", Some("antigravity"), &[]);
        t3_agy_claude.model = Some("claude-sonnet-5-5".into());
        assert_eq!(Source::of(&t3_agy_claude).provider, "antigravity-3p");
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
        assert!(readings_in(&path).is_err_and(|err| err.contains("usage.json")));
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
        let readings = parse_antigravity_usage(raw, &source, Some("job-9"), now).unwrap();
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
        let readings = parse_antigravity_usage(raw, &source, None, now).unwrap();
        assert_eq!(readings.len(), 1, "{readings:?}");
        assert_eq!((readings[0].provider.as_str(), readings[0].window.as_deref(), readings[0].used_percent), ("antigravity", Some("five_hour"), Some(25.0)));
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
