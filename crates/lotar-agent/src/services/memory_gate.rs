//! The agent queue starts no new job while the machine is short of memory
//! (DEV-623): macOS reports memory pressure, or swap is nearly full while
//! little memory is free. macOS keeps pages in swap long after a shortage,
//! so full swap with free memory holds nothing (DEV-819). A 5-minute load
//! average over `max_load_per_core` times the CPU cores holds too (DEV-978),
//! but not the jobs of a `light` profile (DEV-1266): they add almost no CPU.
//! The load also counts threads waiting on disk, so it holds only while the
//! CPU was at least [`CPU_HOLD_BUSY_PERCENT`] busy over the last 5 minutes
//! (DEV-1284), measured from the CPU's tick counters.
//!
//! The last reading and the hold it found are kept in one file per machine
//! in the queue directory, as the reading is the machine's (DEV-1207): the
//! queue workers, `lotar serve` and `lotar agent queue` of every tasks folder
//! see the same hold and settle time. A process saves a new reading under a
//! lock. Each hold that ended is added to a history file beside it, so the
//! hours the gate held can be counted (DEV-882).

use crate::api_types::{AgentMemoryHold, StatusGate, StatusMachine};
use crate::config::AgentConfigExt;
use crate::config::manager::ConfigManager;
use crate::config::types::AgentMemoryGateConfig;
use crate::errors::AgentResult;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How often a held queue reads memory again.
pub const HELD_RECHECK_SECS: u64 = 30;
/// How long an open gate reuses its reading.
const OPEN_RECHECK_SECS: u64 = 5;
/// A held or failed reading older than this has no process reading memory
/// again; `status` reads it itself (DEV-645).
const STALE_AFTER_SECS: u64 = 2 * HELD_RECHECK_SECS;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
/// Full swap holds only while less memory than this is free, in percent.
pub const SWAP_HOLD_FREE_PERCENT: u8 = 20;
/// The hold history keeps this many of the last holds.
const HISTORY_LIMIT: usize = 1000;
/// A load over the limit holds only while the CPU was at least this busy,
/// in percent (DEV-1284): a load of disk waits leaves the CPU idle.
pub const CPU_HOLD_BUSY_PERCENT: u8 = 80;
/// The span the gate measures CPU use over, as the 5-minute load average.
const CPU_WINDOW_SECS: i64 = 5 * 60;
/// The span the load supervisor measures CPU use over, as the 1-minute load.
pub(crate) const CPU_SUPERVISOR_WINDOW_SECS: i64 = 60;
/// CPU samples older than this are dropped.
const CPU_KEEP_SECS: i64 = CPU_WINDOW_SECS + 60;
/// A new CPU sample is kept once the newest kept one is this old.
const CPU_SAMPLE_EVERY_SECS: i64 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressure {
    Normal,
    Warn,
    Critical,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemoryReading {
    /// `None` where the system reports no pressure level (Linux).
    pub pressure: Option<Pressure>,
    pub swap_used: u64,
    pub swap_total: u64,
    /// Free memory in percent of RAM (`kern.memorystatus_level`,
    /// `MemAvailable`); `None` where unknown.
    pub free_percent: Option<u8>,
    /// The load averages and the CPU cores; `None` where unknown.
    pub load: Option<Load>,
    /// The CPU's tick counters since boot; `None` where unknown.
    pub cpu: Option<CpuTicks>,
    /// A CPU use in percent that replaces the one measured from the ticks
    /// (`LOTAR_MEMORY_READING`'s `cpu=`).
    pub cpu_busy: Option<u8>,
}

/// The CPU time of all cores since boot, in ticks: busy (user, nice,
/// system) and in all (busy and idle; Linux counts disk waits idle).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTicks {
    pub busy: u64,
    pub total: u64,
}

/// A [`CpuTicks`] reading kept in the gate state, to measure CPU use since.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct CpuSample {
    #[serde(with = "rfc3339_required")]
    at: Timestamp,
    busy: u64,
    total: u64,
}

/// How busy the CPU was over the last `secs` seconds, in percent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CpuUse {
    pub percent: f64,
    pub secs: i64,
}

impl CpuUse {
    /// `CPU 92% busy over 5 min`.
    pub fn describe(&self) -> String {
        let span = if self.secs >= 60 { format!("{} min", (self.secs + 30) / 60) } else { format!("{} s", self.secs) };
        format!("CPU {:.0}% busy over {span}", self.percent)
    }

    /// Whether a load over the limit holds with this CPU use; unknown: it does.
    pub fn is_busy(cpu: Option<Self>) -> bool {
        cpu.is_none_or(|cpu| cpu.percent >= f64::from(CPU_HOLD_BUSY_PERCENT))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Load {
    /// What the load supervisor reads (DEV-1233).
    pub one_minute: f64,
    pub five_minutes: f64,
    pub cores: usize,
}

/// What a hold is short of (DEV-1266): a CPU-only hold lets the jobs of a
/// `light` profile start. A state file from before has none: memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gate {
    #[default]
    Memory,
    Cpu,
    MemoryAndCpu,
}

impl Gate {
    /// What a job waits for, as `waiting for <this>: …` says it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Cpu => "CPU",
            Self::MemoryAndCpu => "memory and CPU",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct GateState {
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rfc3339")]
    checked_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rfc3339")]
    held_since: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rfc3339")]
    normal_since: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    /// Why the last reading failed; a failed reading holds nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// The last short-of-memory reason of a hold, kept while it settles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    held_reason: Option<String>,
    /// What the hold is short of; kept while it settles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gate: Option<Gate>,
    /// The last hold that ended, kept until the next one ends, so `lotar
    /// serve` logs it also when another process ended it (DEV-827).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_hold: Option<EndedHold>,
    /// The CPU's ticks of the last minutes, one each 15 s at most (DEV-1284).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    cpu_samples: Vec<CpuSample>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct EndedHold {
    reason: String,
    #[serde(with = "rfc3339_required")]
    since: Timestamp,
    #[serde(with = "rfc3339_required")]
    until: Timestamp,
}

mod rfc3339_required {
    use crate::utils::time::{self, Rfc3339};
    use jiff::Timestamp;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(at: &Timestamp, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&at.to_rfc3339_z())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Timestamp, D::Error> {
        time::parse_rfc3339(&String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// The state file's times as RFC 3339 text.
mod rfc3339 {
    use crate::utils::time::{self, Rfc3339};
    use jiff::Timestamp;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(at: &Option<Timestamp>, serializer: S) -> Result<S::Ok, S::Error> {
        match at {
            Some(at) => serializer.serialize_str(&at.to_rfc3339_z()),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Timestamp>, D::Error> {
        Option::<String>::deserialize(deserializer)?.map(|raw| time::parse_rfc3339(&raw).map_err(serde::de::Error::custom)).transpose()
    }
}

/// Why new jobs wait for memory, and since when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryHold {
    pub reason: String,
    pub since: Timestamp,
    pub gate: Gate,
}

impl MemoryHold {
    pub fn describe(&self) -> String {
        format!("{} (held since {})", self.reason, stamp(self.since))
    }

    /// Whether it holds a job: a CPU-only hold lets a `light` profile's
    /// jobs start (DEV-1266).
    pub fn holds(&self, light: bool) -> bool {
        !(light && self.gate == Gate::Cpu)
    }

    /// As a launch gate's hold: a CPU-only hold passes a `light` job; a
    /// held job may go to its profile's agent host (DEV-978, DEV-1266).
    pub fn launch_hold(&self) -> crate::services::launch_gate::Hold {
        crate::services::launch_gate::Hold {
            waits_for: self.gate.label().to_string(),
            description: self.describe(),
            passes_light: self.gate == Gate::Cpu,
            passes_merge: false,
            host_takes: true,
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!(self.to_api())
    }

    pub(crate) fn to_api(&self) -> AgentMemoryHold {
        AgentMemoryHold { reason: self.reason.clone(), since: stamp(self.since) }
    }
}

/// What the last reading found, for status lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GateStatus {
    pub hold: Option<MemoryHold>,
    pub error: Option<String>,
}

/// Whether new jobs for this tasks directory wait for memory. Reads memory
/// again once the machine's last reading is older than 30 s (held) or 5 s
/// (open), and decides with this folder's `agent.memory_gate` settings; the
/// other folders reuse it until then. A reading another process saved while
/// this one read wins; with the state's lock busy for 2 s, the saved state
/// answers.
pub fn check(tasks_dir: &Path) -> Option<MemoryHold> {
    let config = gate_config(tasks_dir);
    if !config.is_enabled() {
        return None;
    }
    let path = state_path();
    let fresh = |state: &GateState, now: Timestamp| {
        let recheck = if state.held_since.is_some() { HELD_RECHECK_SECS } else { OPEN_RECHECK_SECS };
        state.checked_at.is_some_and(|at| now - at < seconds(recheck))
    };
    let previous = load(&path);
    if fresh(&previous, Timestamp::now()) {
        return hold_of(&previous);
    }
    // Read outside the lock: `sysctl` may take a moment.
    let reading = read_memory(&config);
    let _ = std::fs::create_dir_all(state_dir());
    let Ok(_lock) = crate::storage::safety::acquire_storage_lock_within(&state_dir(), "memory-gate", std::time::Duration::from_secs(2)) else {
        return hold_of(&previous);
    };
    let previous = load(&path);
    let now = Timestamp::now();
    if fresh(&previous, now) {
        return hold_of(&previous);
    }
    let next = decide(&previous, reading, now, &config);
    let _ = crate::storage::safety::atomic_write_file(&path, &serde_json::to_string_pretty(&next).unwrap_or_default());
    record_if_ended(&previous, &next);
    hold_of(&next)
}

/// A hold the gate kept, from the history (DEV-882); `until` is `None` for
/// the hold in effect now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedHold {
    pub reason: String,
    pub since: Timestamp,
    pub until: Option<Timestamp>,
}

impl RecordedHold {
    pub fn to_json(&self) -> serde_json::Value {
        let seconds = self.until.map(|until| (until - self.since).as_secs());
        serde_json::json!({ "reason": self.reason, "since": stamp(self.since), "until": self.until.map(stamp), "seconds": seconds })
    }
}

/// The holds of the history, oldest first, and the one in effect now. Two
/// processes can end the same hold; it is listed once.
pub fn holds() -> Vec<RecordedHold> {
    let mut holds: Vec<RecordedHold> = Vec::new();
    let history = std::fs::read_to_string(history_path()).unwrap_or_default();
    for ended in history.lines().filter_map(|line| serde_json::from_str::<EndedHold>(line).ok()) {
        holds.retain(|hold| hold.since != ended.since);
        holds.push(RecordedHold { reason: ended.reason, since: ended.since, until: Some(ended.until) });
    }
    let state = load(&state_path());
    if let Some(since) = state.held_since.filter(|since| holds.iter().all(|hold| hold.since != *since)) {
        holds.push(RecordedHold { reason: state.short_reason(), since, until: None });
    }
    holds.sort_by_key(|hold| hold.since);
    holds
}

/// Adds the hold that ended between `previous` and `next` to the history.
fn record_if_ended(previous: &GateState, next: &GateState) {
    if let Some(ended) = next.last_hold.as_ref().filter(|ended| previous.last_hold.as_ref() != Some(*ended)) {
        record_ended(&history_path(), ended, HISTORY_LIMIT);
    }
}

/// Adds `ended` to the history, keeping the last `limit` holds ([`HISTORY_LIMIT`]).
fn record_ended(path: &Path, ended: &EndedHold, limit: usize) {
    let Ok(line) = serde_json::to_string(ended) else {
        return;
    };
    let mut lines: Vec<String> = std::fs::read_to_string(path).unwrap_or_default().lines().map(str::to_string).collect();
    lines.push(line);
    let keep = lines.split_off(lines.len().saturating_sub(limit));
    let _ = crate::storage::safety::atomic_write_file(path, &(keep.join("\n") + "\n"));
}

/// The last reading's hold and error. A held or failed reading that no
/// process read again for 60 s is replaced by a reading of its own, which
/// is not saved: only `check` moves the gate on. A hold it still finds keeps
/// its start.
pub fn status(tasks_dir: &Path) -> GateStatus {
    let config = gate_config(tasks_dir);
    if !config.is_enabled() {
        return GateStatus::default();
    }
    status_of(load(&state_path()), || read_memory(&config), Timestamp::now(), &config)
}

fn status_of(saved: GateState, read: impl FnOnce() -> AgentResult<MemoryReading>, now: Timestamp, config: &AgentMemoryGateConfig) -> GateStatus {
    let state = if is_stale(&saved, now) {
        let fresh = decide(&GateState { cpu_samples: saved.cpu_samples.clone(), ..GateState::default() }, read(), now, config);
        GateState { held_since: fresh.held_since.and(saved.held_since).or(fresh.held_since), ..fresh }
    } else {
        saved
    };
    GateStatus { hold: hold_of(&state), error: state.error }
}

/// A held or failed reading no process read again for 60 s.
fn is_stale(state: &GateState, now: Timestamp) -> bool {
    (state.held_since.is_some() || state.error.is_some()) && state.checked_at.is_none_or(|at| now - at > seconds(STALE_AFTER_SECS))
}

/// The saved gate state as `lotar serve` compares it to announce
/// `agent_queue_changed` (DEV-1005): its hold, error and whether it went
/// stale, without reading memory, so an unchanged stale hold reads the same
/// each time. `None` with the gate off.
pub fn observe(tasks_dir: &Path) -> Option<serde_json::Value> {
    if !gate_config(tasks_dir).is_enabled() {
        return None;
    }
    Some(observe_state(&load(&state_path()), Timestamp::now()))
}

fn observe_state(state: &GateState, now: Timestamp) -> serde_json::Value {
    serde_json::json!({
        "hold": hold_of(state).map(|hold| hold.to_api()),
        "error": state.error,
        "stale": is_stale(state, now),
    })
}

fn decide(previous: &GateState, reading: AgentResult<MemoryReading>, now: Timestamp, config: &AgentMemoryGateConfig) -> GateState {
    let ticks = reading.as_ref().ok().and_then(|reading| reading.cpu);
    let cpu = reading.as_ref().ok().and_then(|reading| cpu_use(reading, &previous.cpu_samples, now, CPU_WINDOW_SECS));
    let mut next = decide_hold(previous, reading, cpu, now, config);
    next.cpu_samples = next_samples(&previous.cpu_samples, ticks, now);
    next
}

/// The CPU use `reading` shows over about `window` seconds: its `cpu_busy`,
/// else the ticks since the newest of `samples` at least `window` old, else
/// since the oldest one. `None` without ticks or an earlier sample.
pub(crate) fn cpu_use_since(reading: &MemoryReading, now: Timestamp, window: i64) -> Option<CpuUse> {
    cpu_use(reading, &load(&state_path()).cpu_samples, now, window)
}

fn cpu_use(reading: &MemoryReading, samples: &[CpuSample], now: Timestamp, window: i64) -> Option<CpuUse> {
    if let Some(busy) = reading.cpu_busy {
        return Some(CpuUse { percent: f64::from(busy), secs: window });
    }
    let ticks = reading.cpu?;
    let age = |sample: &CpuSample| (now - sample.at).as_secs();
    let usable: Vec<&CpuSample> = samples.iter().filter(|sample| (1..=CPU_KEEP_SECS).contains(&age(sample)) && sample.total < ticks.total).collect();
    let since = usable.iter().filter(|sample| age(sample) >= window).max_by_key(|sample| sample.at).or_else(|| usable.iter().min_by_key(|sample| sample.at))?;
    let busy = ticks.busy.saturating_sub(since.busy) as f64;
    let total = (ticks.total - since.total) as f64;
    Some(CpuUse { percent: (busy * 100.0 / total).min(100.0), secs: age(since) })
}

/// `samples` without those too old to measure from, or from before a
/// restart, and `ticks` once the newest kept one is 15 s old.
fn next_samples(samples: &[CpuSample], ticks: Option<CpuTicks>, now: Timestamp) -> Vec<CpuSample> {
    let mut kept: Vec<CpuSample> = samples
        .iter()
        .filter(|sample| sample.at <= now && (now - sample.at).as_secs() <= CPU_KEEP_SECS && ticks.is_none_or(|ticks| sample.total <= ticks.total))
        .copied()
        .collect();
    if let Some(ticks) = ticks
        && kept.iter().map(|sample| sample.at).max().is_none_or(|newest| (now - newest).as_secs() >= CPU_SAMPLE_EVERY_SECS)
    {
        kept.push(CpuSample { at: now, busy: ticks.busy, total: ticks.total });
    }
    kept
}

fn decide_hold(previous: &GateState, reading: AgentResult<MemoryReading>, cpu: Option<CpuUse>, now: Timestamp, config: &AgentMemoryGateConfig) -> GateState {
    // A hold ends when its memory settled or a reading failed.
    let ended = |previous: &GateState| {
        previous.held_since.map(|since| EndedHold { reason: previous.short_reason(), since, until: now }).or_else(|| previous.last_hold.clone())
    };
    let reading = match reading {
        Ok(reading) => reading,
        Err(error) => return GateState { checked_at: Some(now), error: Some(error.to_string()), last_hold: ended(previous), ..GateState::default() },
    };
    if let Some((reason, gate)) = short_of_memory(&reading, cpu, config) {
        return GateState {
            checked_at: Some(now),
            held_since: previous.held_since.or(Some(now)),
            reason: Some(reason.clone()),
            held_reason: Some(reason),
            gate: Some(gate),
            last_hold: previous.last_hold.clone(),
            ..GateState::default()
        };
    }
    let Some(held_since) = previous.held_since else {
        return GateState { checked_at: Some(now), last_hold: previous.last_hold.clone(), ..GateState::default() };
    };
    let normal_since = previous.normal_since.unwrap_or(now);
    if now - normal_since >= seconds(config.settle_seconds) {
        return GateState { checked_at: Some(now), last_hold: ended(previous), ..GateState::default() };
    }
    let reason =
        format!("memory and load are normal again since {}; held jobs start after {} s of normal memory and load", stamp(normal_since), config.settle_seconds);
    GateState {
        checked_at: Some(now),
        held_since: Some(held_since),
        normal_since: Some(normal_since),
        reason: Some(reason),
        error: None,
        held_reason: previous.held_reason.clone(),
        gate: previous.gate,
        last_hold: previous.last_hold.clone(),
        cpu_samples: Vec::new(),
    }
}

impl GateState {
    /// Why memory was short; a state file from before DEV-827 has only `reason`.
    fn short_reason(&self) -> String {
        self.held_reason.clone().or_else(|| self.reason.clone()).unwrap_or_default()
    }
}

/// Writes each hold's start and end once, for `lotar serve`'s log: it reads
/// the state file that `check` keeps in whichever process, and no memory.
#[derive(Debug, Default)]
pub struct HoldLog {
    started: Option<Timestamp>,
    ended: Option<Timestamp>,
}

impl HoldLog {
    /// A hold that ended before now is not logged again; one in effect is.
    pub fn new() -> Self {
        Self { started: None, ended: load(&state_path()).last_hold.map(|hold| hold.since) }
    }

    /// The lines for what changed since the last call.
    pub fn poll(&mut self, tasks_dir: &Path) -> Vec<String> {
        if !gate_config(tasks_dir).is_enabled() {
            return Vec::new();
        }
        self.lines(&load(&state_path()))
    }

    fn lines(&mut self, state: &GateState) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(hold) = state.last_hold.as_ref().filter(|hold| self.ended != Some(hold.since)) {
            // Started and ended between two reads: both lines.
            if self.started != Some(hold.since) {
                lines.push(started_line(&hold.reason, hold.since));
            }
            lines.push(format!("[lotar] memory hold ended: {}, since {}, until {}", hold.reason, stamp(hold.since), stamp(hold.until)));
            self.started = Some(hold.since);
            self.ended = Some(hold.since);
        }
        if let Some(since) = state.held_since.filter(|since| self.started != Some(*since)) {
            lines.push(started_line(&state.short_reason(), since));
            self.started = Some(since);
        }
        lines
    }
}

fn started_line(reason: &str, since: Timestamp) -> String {
    format!("[lotar] memory hold started: {reason}, since {}", stamp(since))
}

fn short_of_memory(reading: &MemoryReading, cpu: Option<CpuUse>, config: &AgentMemoryGateConfig) -> Option<(String, Gate)> {
    let mut reasons = Vec::new();
    match reading.pressure {
        // Warn with plenty of memory free is no shortage (DEV-1416); free
        // memory that can't be read: warn holds.
        Some(Pressure::Warn) => match reading.free_percent {
            Some(free) if free >= config.warn_min_free_percent => {}
            Some(free) => {
                reasons.push(format!("macOS reports memory pressure warn with {free}% of memory free (holds under {}%)", config.warn_min_free_percent))
            }
            None => reasons.push("macOS reports memory pressure warn".to_string()),
        },
        Some(Pressure::Critical) => reasons.push("macOS reports memory pressure critical".to_string()),
        Some(Pressure::Normal) | None => {}
    }
    let limit = u128::from(config.max_swap_percent);
    let free_is_low = reading.free_percent.is_none_or(|free| free < SWAP_HOLD_FREE_PERCENT);
    if free_is_low && reading.swap_total > 0 && u128::from(reading.swap_used) * 100 > limit * u128::from(reading.swap_total) {
        let percent = (u128::from(reading.swap_used) * 100 + u128::from(reading.swap_total) / 2) / u128::from(reading.swap_total);
        let (used, total) = (reading.swap_used as f64 / GIB, reading.swap_total as f64 / GIB);
        let free = reading.free_percent.map(|free| format!(", {free}% of memory free")).unwrap_or_default();
        reasons.push(format!("swap {used:.1} of {total:.1} GB used ({percent}%, limit {limit}%{free})"));
    }
    let memory = !reasons.is_empty();
    let mut cpu_held = false;
    if let Some(load) = reading.load.filter(|load| config.max_load_per_core > 0 && load.cores > 0) {
        let limit = f64::from(config.max_load_per_core) * load.cores as f64;
        // A load of disk waits leaves the CPU idle: it holds nothing (DEV-1284).
        if load.five_minutes > limit && CpuUse::is_busy(cpu) {
            let busy = cpu.map(|cpu| format!(", {} (holds from {CPU_HOLD_BUSY_PERCENT}%)", cpu.describe())).unwrap_or_default();
            reasons.push(format!(
                "load average {:.1} over 5 minutes on {} cores (limit {} per core: {limit:.0}){busy}",
                load.five_minutes, load.cores, config.max_load_per_core
            ));
            cpu_held = true;
        }
    }
    let gate = match (memory, cpu_held) {
        (true, true) => Gate::MemoryAndCpu,
        (false, true) => Gate::Cpu,
        _ => Gate::Memory,
    };
    (!reasons.is_empty()).then(|| (reasons.join("; "), gate))
}

fn hold_of(state: &GateState) -> Option<MemoryHold> {
    Some(MemoryHold { reason: state.reason.clone()?, since: state.held_since?, gate: state.gate.unwrap_or_default() })
}

fn seconds(secs: u64) -> SignedDuration {
    SignedDuration::from_secs(i64::try_from(secs).unwrap_or(i64::MAX))
}

/// `2026-11-16T20:57:48Z`.
fn stamp(at: Timestamp) -> String {
    at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn gate_config(tasks_dir: &Path) -> AgentMemoryGateConfig {
    ConfigManager::new_manager_with_tasks_dir_readonly(tasks_dir)
        .map(|manager| manager.get_resolved_config().agent().agent_memory_gate.clone())
        .unwrap_or_default()
}

/// The queue directory, which every tasks folder's queue shares.
fn state_dir() -> PathBuf {
    crate::services::agent_queue_service::queue_dir()
}

/// The machine's gate state (DEV-1207).
fn state_path() -> PathBuf {
    state_dir().join("memory-gate.json")
}

fn history_path() -> PathBuf {
    state_dir().join("memory-gate-holds.jsonl")
}

/// Record a hold that a reading found just now.
#[cfg(test)]
pub(crate) fn hold_for_test(reason: &str) {
    gate_hold_for_test(reason, Gate::Memory);
}

/// Record a hold of `gate` that a reading found just now.
#[cfg(test)]
pub(crate) fn gate_hold_for_test(reason: &str, gate: Gate) {
    let path = state_path();
    let now = Timestamp::now();
    let state = GateState { checked_at: Some(now), held_since: Some(now), reason: Some(reason.to_string()), gate: Some(gate), ..GateState::default() };
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).ok();
    std::fs::write(&path, serde_json::to_string(&state).unwrap_or_default()).ok();
}

/// Drop the last reading, so the next [`check`] reads memory again.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn forget_reading_for_test() {
    let _ = std::fs::remove_file(state_path());
}

fn load(path: &Path) -> GateState {
    std::fs::read_to_string(path).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default()
}

/// What the load supervisor reads (DEV-1233).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LoadNow {
    pub load: Load,
    /// The limit `max_load_per_core` sets on the load.
    pub limit: f64,
    /// The CPU use over the last minute; `None` where unknown (DEV-1284).
    pub cpu: Option<CpuUse>,
    /// The memory gate's hold.
    pub hold: Option<MemoryHold>,
}

/// The load averages, the limit `max_load_per_core` sets on them, the CPU
/// use and the memory gate's hold, for the load supervisor (DEV-1233).
/// `None` with the gate off, the load reading off or a load that can't be read.
pub(crate) fn load_now(tasks_dir: &Path) -> Option<LoadNow> {
    let config = gate_config(tasks_dir);
    if !config.is_enabled() || config.max_load_per_core == 0 {
        return None;
    }
    // Unit tests never read this machine's load: their slots would follow it.
    if cfg!(test) && std::env::var_os("LOTAR_MEMORY_READING").is_none() {
        return None;
    }
    let reading = read_memory(&config).ok()?;
    let load = reading.load.filter(|load| load.cores > 0)?;
    let hold = check(tasks_dir);
    let cpu = cpu_use_since(&reading, Timestamp::now(), CPU_SUPERVISOR_WINDOW_SECS);
    Some(LoadNow { load, limit: f64::from(config.max_load_per_core) * load.cores as f64, cpu, hold })
}

/// The load now, for a merge check that failed (DEV-2312): also with the gate
/// off, as it holds no job. `None` with the load reading off
/// (`max_load_per_core: 0`) or a load that can't be read.
pub(crate) fn machine_load(tasks_dir: &Path) -> Option<Load> {
    let fake = std::env::var("LOTAR_MEMORY_READING").ok();
    // Unit tests never read this machine's load, as in `load_now`.
    if (cfg!(test) && fake.is_none()) || gate_config(tasks_dir).max_load_per_core == 0 {
        return None;
    }
    let load = match fake {
        Some(fake) => parse_fake(&fake).ok()?.load,
        None => read_load(),
    };
    load.filter(|load| load.cores > 0)
}

/// This machine's load and memory gates against their limits, for the status
/// feed (DEV-1477), without its disk and allowance: reads memory and the load now; saves nothing. A gate
/// holds when the last reading's hold does, or when the reading now would
/// hold the next job (DEV-1491): the queue reads only when it starts one.
pub fn machine(tasks_dir: &Path) -> StatusMachine {
    let config = gate_config(tasks_dir);
    if !config.is_enabled() {
        return StatusMachine::default();
    }
    let status = status(tasks_dir);
    let reading = read_memory(&config);
    let (swap_percent, load_per_core) = reading.as_ref().map_or((None, None), levels);
    let (load, memory) = machine_of(&config, reading, status.hold.as_ref(), &load(&state_path()).cpu_samples, Timestamp::now());
    StatusMachine { load, memory, swap_percent, load_per_core, ..StatusMachine::default() }
}

/// The swap in use in percent and the 5-minute load average per core, as
/// `max_swap_percent` and `max_load_per_core` limit them (DEV-1595); the swap to a tenth of a percent.
fn levels(reading: &MemoryReading) -> (Option<f64>, Option<f64>) {
    let swap = (reading.swap_total > 0).then(|| (reading.swap_used as f64 * 1000.0 / reading.swap_total as f64).round() / 10.0);
    let load = reading.load.filter(|load| load.cores > 0).map(|load| load.five_minutes / load.cores as f64);
    (swap, load)
}

fn machine_of(
    config: &AgentMemoryGateConfig,
    reading: AgentResult<MemoryReading>,
    saved: Option<&MemoryHold>,
    samples: &[CpuSample],
    now: Timestamp,
) -> (StatusGate, StatusGate) {
    // What `check` would decide from this reading; the saved hold wins (it may be settling).
    let current = reading.as_ref().ok().and_then(|reading| short_of_memory(reading, cpu_use(reading, samples, now, CPU_WINDOW_SECS), config));
    let current = current.map(|(reason, gate)| MemoryHold { reason, since: now, gate });
    let holds = |gates: [Gate; 2]| saved.filter(|hold| gates.contains(&hold.gate)).or(current.as_ref().filter(|hold| gates.contains(&hold.gate)));
    let cpu_hold = holds([Gate::Cpu, Gate::MemoryAndCpu]);
    let memory_hold = holds([Gate::Memory, Gate::MemoryAndCpu]);
    let mut memory = StatusGate {
        enabled: true,
        limit: Some(f64::from(config.warn_min_free_percent)),
        holds: memory_hold.is_some(),
        detail: memory_hold.map(|hold| hold.reason.clone()),
        ..StatusGate::default()
    };
    let load_on = config.max_load_per_core > 0;
    let mut load = StatusGate { enabled: load_on, holds: load_on && cpu_hold.is_some(), ..StatusGate::default() };
    let reading = match reading {
        Ok(reading) => reading,
        Err(error) => {
            memory.error = Some(error.to_string());
            if load_on {
                load.error = Some(error.to_string());
            }
            return (load, memory);
        }
    };
    memory.value = reading.free_percent.map(f64::from);
    if memory.detail.is_none() {
        let pressure = match reading.pressure {
            Some(Pressure::Normal) => Some("pressure normal"),
            Some(Pressure::Warn) => Some("pressure warn"),
            Some(Pressure::Critical) => Some("pressure critical"),
            None => None,
        };
        let swap = (reading.swap_total > 0).then(|| format!("swap {:.1} of {:.1} GB", reading.swap_used as f64 / GIB, reading.swap_total as f64 / GIB));
        let parts: Vec<String> = pressure.map(str::to_string).into_iter().chain(swap).collect();
        memory.detail = (!parts.is_empty()).then(|| parts.join(", "));
    }
    if load_on {
        match reading.load.filter(|load| load.cores > 0) {
            Some(read) => {
                load.value = Some(read.one_minute);
                load.limit = Some(f64::from(config.max_load_per_core) * read.cores as f64);
                load.detail = Some(cpu_hold.map(|hold| hold.reason.clone()).unwrap_or_else(|| {
                    let busy = cpu_use(&reading, samples, now, CPU_SUPERVISOR_WINDOW_SECS).map(|cpu| format!(", {}", cpu.describe())).unwrap_or_default();
                    format!("{:.1} over 5 minutes on {} cores{busy}", read.five_minutes, read.cores)
                }));
            }
            None => load.error = Some("the load can't be read on this system".to_string()),
        }
    }
    (load, memory)
}

/// `LOTAR_MEMORY_READING` replaces the system's reading, for tests:
/// `normal`, or `pressure=warn,swap=9.5/10,free=12,load=60/14,load1=80,cpu=45`
/// (swap in GB, free memory in percent, the 5-minute load average on cores,
/// the 1-minute one, else the same, the CPU busy in percent; without `free`,
/// `load` or `cpu` it is unknown).
fn read_memory(config: &AgentMemoryGateConfig) -> AgentResult<MemoryReading> {
    if let Ok(fake) = std::env::var("LOTAR_MEMORY_READING") {
        return parse_fake(&fake);
    }
    let mut reading = with_load(read_system()?, config, read_load);
    if reading.load.is_some() {
        reading.cpu = read_cpu();
    }
    Ok(reading)
}

/// The CPU's ticks since boot, summed over its cores: `host_processor_info`
/// on macOS (one counter per core, which wraps far later than the host's
/// sum), `/proc/stat` on Linux.
#[cfg(target_os = "macos")]
fn read_cpu() -> Option<CpuTicks> {
    unsafe extern "C" {
        fn mach_host_self() -> libc::mach_port_t;
        static mach_task_self_: libc::mach_port_t;
    }
    static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
    // SAFETY: `mach_host_self` takes no arguments; its port is kept for the process.
    let host = *HOST.get_or_init(|| unsafe { mach_host_self() });
    let mut cpus: libc::natural_t = 0;
    let mut info: libc::processor_info_array_t = std::ptr::null_mut();
    let mut count: libc::mach_msg_type_number_t = 0;
    // SAFETY: the kernel fills `info` with `count` integers, which are read
    // only after a success and deallocated once.
    unsafe {
        if libc::host_processor_info(host, libc::PROCESSOR_CPU_LOAD_INFO, &raw mut cpus, &raw mut info, &raw mut count) != libc::KERN_SUCCESS || info.is_null()
        {
            return None;
        }
        let values = std::slice::from_raw_parts(info, count as usize);
        let ticks = cpu_ticks_of(values);
        libc::vm_deallocate(mach_task_self_, info as libc::vm_address_t, count as usize * std::mem::size_of::<libc::integer_t>());
        ticks
    }
}

/// `host_processor_info`'s per-core user, system, idle and nice ticks.
#[cfg(any(target_os = "macos", test))]
fn cpu_ticks_of(values: &[i32]) -> Option<CpuTicks> {
    let states = 4;
    if values.is_empty() || !values.len().is_multiple_of(states) {
        return None;
    }
    let (mut busy, mut total) = (0u64, 0u64);
    for core in values.chunks_exact(states) {
        // Unsigned counters, handed over as `integer_t`.
        let [user, system, idle, nice] = [core[0], core[1], core[2], core[3]].map(|ticks| u64::from(ticks as u32));
        busy += user + system + nice;
        total += user + system + idle + nice;
    }
    (total > 0).then_some(CpuTicks { busy, total })
}

#[cfg(target_os = "linux")]
fn read_cpu() -> Option<CpuTicks> {
    parse_proc_stat(&std::fs::read_to_string("/proc/stat").ok()?)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_cpu() -> Option<CpuTicks> {
    None
}

/// `/proc/stat`'s `cpu  user nice system idle iowait irq softirq steal …`:
/// iowait counts idle, as a load of disk waits leaves the CPU free.
#[cfg(any(target_os = "linux", test))]
fn parse_proc_stat(raw: &str) -> Option<CpuTicks> {
    let line = raw.lines().find(|line| line.split_whitespace().next() == Some("cpu"))?;
    let values: Vec<u64> = line.split_whitespace().skip(1).take(8).map(|value| value.parse::<u64>().ok()).collect::<Option<_>>()?;
    let [user, nice, system, idle, iowait, rest @ ..] = values.as_slice() else {
        return None;
    };
    let busy = user + nice + system + rest.iter().sum::<u64>();
    let total = busy + idle + iowait;
    (total > 0).then_some(CpuTicks { busy, total })
}

/// Adds the load average, which `max_load_per_core: 0` doesn't read at all
/// (no `sysctl` on macOS, DEV-999).
fn with_load(mut reading: MemoryReading, config: &AgentMemoryGateConfig, read_load: impl FnOnce() -> Option<Load>) -> MemoryReading {
    if config.max_load_per_core > 0 {
        reading.load = read_load();
    }
    reading
}

/// The 1- and 5-minute load averages (`sysctl -n vm.loadavg` on macOS,
/// `/proc/loadavg` on Linux) and the cores; a load that can't be read holds nothing.
fn read_load() -> Option<Load> {
    #[cfg(target_os = "macos")]
    let raw = crate::utils::spawn::output(std::process::Command::new("/usr/sbin/sysctl").args(["-n", "vm.loadavg"]))
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())?;
    #[cfg(target_os = "linux")]
    let raw = std::fs::read_to_string("/proc/loadavg").ok()?;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let raw = String::new();
    let cores = std::thread::available_parallelism().ok()?.get();
    let (one_minute, five_minutes) = parse_loadavg(&raw)?;
    Some(Load { one_minute, five_minutes, cores })
}

/// The 1- and 5-minute averages of `{ 34.55 45.03 61.01 }` (macOS) or
/// `34.55 45.03 61.01 3/1200 4242` (Linux).
fn parse_loadavg(raw: &str) -> Option<(f64, f64)> {
    let mut averages = raw.split_whitespace().filter(|part| *part != "{").map(|part| part.parse::<f64>().ok().filter(|load| load.is_finite() && *load >= 0.0));
    Some((averages.next()??, averages.next()??))
}

#[cfg(target_os = "macos")]
fn read_system() -> AgentResult<MemoryReading> {
    let sysctl = |names: &[&str]| -> AgentResult<String> {
        let output = crate::utils::spawn::output(std::process::Command::new("/usr/sbin/sysctl").arg("-n").args(names))
            .map_err(|err| format!("sysctl did not run: {err}"))?;
        if !output.status.success() {
            return Err(format!("sysctl failed: {}", String::from_utf8_lossy(&output.stderr).trim()).into());
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let pressure_and_swap = sysctl(&["kern.memorystatus_vm_pressure_level", "vm.swapusage"])?;
    // Free memory is read on its own: a failed reading leaves it unknown
    // and keeps the pressure, so warn still holds (DEV-1416).
    let free = sysctl(&["kern.memorystatus_level"]).unwrap_or_default();
    parse_sysctl(&format!("{pressure_and_swap}\n{free}"))
}

#[cfg(target_os = "linux")]
fn read_system() -> AgentResult<MemoryReading> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").map_err(|err| format!("/proc/meminfo: {err}"))?;
    parse_meminfo(&meminfo)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_system() -> AgentResult<MemoryReading> {
    Err("lotar reads no memory state on this system".into())
}

/// `sysctl -n kern.memorystatus_vm_pressure_level vm.swapusage
/// kern.memorystatus_level`: the level (1 normal, 2 warn, 4 critical), then
/// `total = 9216.00M  used = 7894.81M  free = 1321.19M  (encrypted)`, then
/// free memory in percent; free memory missing or unreadable is unknown.
#[cfg(any(target_os = "macos", test))]
fn parse_sysctl(output: &str) -> AgentResult<MemoryReading> {
    let mut lines = output.lines().map(str::trim).filter(|line| !line.is_empty());
    let level = lines.next().ok_or("sysctl printed nothing")?;
    let pressure = match level.parse::<u32>().map_err(|_| format!("unknown memory pressure level '{level}'"))? {
        2 => Pressure::Warn,
        4 => Pressure::Critical,
        _ => Pressure::Normal,
    };
    let swap = lines.next().ok_or("sysctl printed no vm.swapusage")?;
    let size_after = |key: &str| -> AgentResult<u64> {
        let rest = swap.split_once(key).map(|(_, rest)| rest.trim_start()).ok_or_else(|| format!("vm.swapusage has no '{key}': {swap}"))?;
        parse_size(rest.split_whitespace().next().unwrap_or_default()).ok_or_else(|| format!("vm.swapusage: unreadable size after '{key}': {swap}").into())
    };
    let free_percent = lines.next().and_then(|free| free.parse::<u8>().ok()).map(|free| free.min(100));
    Ok(MemoryReading {
        pressure: Some(pressure),
        swap_used: size_after("used =")?,
        swap_total: size_after("total =")?,
        free_percent,
        load: None,
        cpu: None,
        cpu_busy: None,
    })
}

/// `9216.00M` in bytes.
#[cfg(any(target_os = "macos", test))]
fn parse_size(raw: &str) -> Option<u64> {
    let (number, unit) = raw.split_at(raw.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(raw.len()));
    let factor = match unit {
        "" | "B" => 1.0,
        "K" => 1024.0,
        "M" => 1024.0 * 1024.0,
        "G" => GIB,
        _ => return None,
    };
    let value = number.parse::<f64>().ok()?;
    let bytes = (value * factor) as u64;
    Some(bytes)
}

#[cfg(any(target_os = "linux", test))]
fn parse_meminfo(meminfo: &str) -> AgentResult<MemoryReading> {
    let kib = |key: &str| -> AgentResult<u64> {
        meminfo
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .and_then(|rest| rest.trim_start_matches(':').split_whitespace().next())
            .and_then(|value| value.parse::<u64>().ok())
            .map(|value| value * 1024)
            .ok_or_else(|| format!("/proc/meminfo has no {key}").into())
    };
    let (total, free) = (kib("SwapTotal")?, kib("SwapFree")?);
    let free_percent = match (kib("MemTotal"), kib("MemAvailable")) {
        (Ok(ram), Ok(available)) if ram > 0 => u8::try_from(u128::from(available.min(ram)) * 100 / u128::from(ram)).ok(),
        _ => None,
    };
    Ok(MemoryReading { pressure: None, swap_used: total.saturating_sub(free), swap_total: total, free_percent, load: None, cpu: None, cpu_busy: None })
}

fn parse_fake(raw: &str) -> AgentResult<MemoryReading> {
    let mut reading =
        MemoryReading { pressure: Some(Pressure::Normal), swap_used: 0, swap_total: 0, free_percent: None, load: None, cpu: None, cpu_busy: None };
    let mut one_minute = None;
    for part in raw.split(',').map(str::trim).filter(|part| !part.is_empty() && *part != "normal") {
        match part.split_once('=') {
            Some(("pressure", "normal")) => reading.pressure = Some(Pressure::Normal),
            Some(("pressure", "warn")) => reading.pressure = Some(Pressure::Warn),
            Some(("pressure", "critical")) => reading.pressure = Some(Pressure::Critical),
            Some(("swap", swap)) => {
                let gb = |value: &str| value.trim().parse::<f64>().ok().filter(|value| *value >= 0.0);
                let (used, total) = swap
                    .split_once('/')
                    .and_then(|(used, total)| Some((gb(used)?, gb(total)?)))
                    .ok_or_else(|| format!("LOTAR_MEMORY_READING: bad swap '{swap}'"))?;
                let (used, total) = ((used * GIB) as u64, (total * GIB) as u64);
                reading.swap_used = used;
                reading.swap_total = total;
            }
            Some(("free", free)) => {
                let free = free.trim().parse::<u8>().ok().filter(|free| *free <= 100).ok_or_else(|| format!("LOTAR_MEMORY_READING: bad free '{free}'"))?;
                reading.free_percent = Some(free);
            }
            Some(("load", load)) => {
                let parsed = load.split_once('/').and_then(|(average, cores)| {
                    let five_minutes = average.trim().parse::<f64>().ok().filter(|load| *load >= 0.0)?;
                    Some(Load { one_minute: five_minutes, five_minutes, cores: cores.trim().parse::<usize>().ok()? })
                });
                reading.load = Some(parsed.ok_or_else(|| format!("LOTAR_MEMORY_READING: bad load '{load}'"))?);
            }
            Some(("cpu", busy)) => {
                let busy = busy.trim().parse::<u8>().ok().filter(|busy| *busy <= 100).ok_or_else(|| format!("LOTAR_MEMORY_READING: bad cpu '{busy}'"))?;
                reading.cpu_busy = Some(busy);
            }
            Some(("load1", load)) => {
                one_minute =
                    Some(load.trim().parse::<f64>().ok().filter(|load| *load >= 0.0).ok_or_else(|| format!("LOTAR_MEMORY_READING: bad load1 '{load}'"))?);
            }
            _ => return Err(format!("LOTAR_MEMORY_READING: unknown reading '{part}'").into()),
        }
    }
    if let (Some(load), Some(one_minute)) = (reading.load.as_mut(), one_minute) {
        load.one_minute = one_minute;
    }
    Ok(reading)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> AgentMemoryGateConfig {
        AgentMemoryGateConfig { enabled: Some(true), ..AgentMemoryGateConfig::default() }
    }

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + secs).unwrap()
    }

    fn reading(fake: &str) -> AgentResult<MemoryReading> {
        parse_fake(fake)
    }

    #[test]
    fn the_machine_reads_load_and_memory_against_their_limits() {
        let config = AgentMemoryGateConfig { max_load_per_core: 2, warn_min_free_percent: 30, ..config() };
        let hold = MemoryHold { reason: "load average 20.0 over 5 minutes".to_string(), since: at(0), gate: Gate::Cpu };
        let (load, memory) = machine_of(&config, reading("free=62,swap=2/8,load=20/8,load1=24,cpu=93"), Some(&hold), &[], at(0));
        assert_eq!((load.value, load.limit, load.holds), (Some(24.0), Some(16.0), true));
        assert_eq!(load.detail.as_deref(), Some("load average 20.0 over 5 minutes"));
        assert_eq!((memory.value, memory.limit, memory.holds), (Some(62.0), Some(30.0), false));
        assert_eq!(memory.detail.as_deref(), Some("pressure normal, swap 2.0 of 8.0 GB"));

        let (load, _) = machine_of(&config, reading("load=4/8,load1=6,cpu=40"), None, &[], at(0));
        assert_eq!(load.detail.as_deref(), Some("4.0 over 5 minutes on 8 cores, CPU 40% busy over 1 min"));
        assert!(!load.holds);
    }

    #[test]
    fn the_levels_are_what_the_swap_and_load_limits_compare() {
        assert_eq!(levels(&reading("swap=2/8,load=20/8,load1=24").unwrap()), (Some(25.0), Some(2.5)));
        assert_eq!(levels(&reading("free=62").unwrap()), (None, None), "no swap, no load");
    }

    #[test]
    fn a_reading_past_its_limit_holds_without_a_saved_hold() {
        // DEV-1491: on an idle server no check saved a hold; the card must not say "Runs jobs".
        let config = AgentMemoryGateConfig { max_load_per_core: 4, warn_min_free_percent: 30, ..config() };
        let (load, memory) = machine_of(&config, reading("free=12,swap=7/8,load=60/14,load1=70,cpu=95,pressure=warn"), None, &[], at(0));
        assert_eq!((load.value, load.limit, load.holds), (Some(70.0), Some(56.0), true));
        assert!(load.detail.as_deref().is_some_and(|detail| detail.contains("load average 60.0 over 5 minutes")), "{:?}", load.detail);
        assert_eq!((memory.value, memory.limit, memory.holds), (Some(12.0), Some(30.0), true));
        assert!(memory.detail.as_deref().is_some_and(|detail| detail.contains("memory pressure warn with 12%")), "{:?}", memory.detail);

        // Load past the limit with an idle CPU holds nothing, as `check` decides.
        let (load, memory) = machine_of(&config, reading("free=62,load=60/14,load1=70,cpu=20"), None, &[], at(0));
        assert!(!load.holds && !memory.holds);
    }

    #[test]
    fn a_failed_or_switched_off_reading_shows_no_value() {
        let (load, memory) = machine_of(&config(), Err("sysctl failed".into()), None, &[], at(0));
        assert_eq!((load.error.as_deref(), load.value), (Some("sysctl failed"), None));
        assert_eq!((memory.error.as_deref(), memory.value, memory.enabled), (Some("sysctl failed"), None, true));

        let off = AgentMemoryGateConfig { max_load_per_core: 0, ..config() };
        let (load, _) = machine_of(&off, reading("free=50,load=4/8"), None, &[], at(0));
        assert_eq!((load.enabled, load.value, load.error), (false, None, None));
    }

    #[test]
    fn pressure_warn_or_critical_holds() {
        for (fake, word) in [("pressure=warn", "warn"), ("pressure=critical", "critical")] {
            let state = decide(&GateState::default(), reading(fake), at(0), &config());
            let hold = hold_of(&state).unwrap();
            assert_eq!(hold.since, at(0));
            assert_eq!(hold.reason, format!("macOS reports memory pressure {word}"));
        }
    }

    #[test]
    fn pressure_warn_holds_only_while_little_memory_is_free() {
        // On 2026-12-15 warn with 43 to 47% free held the queues for 5.5 h (DEV-1416).
        assert!(hold_of(&decide(&GateState::default(), reading("pressure=warn,free=47"), at(0), &config())).is_none());
        assert!(hold_of(&decide(&GateState::default(), reading("pressure=warn,free=30"), at(0), &config())).is_none());
        let low = decide(&GateState::default(), reading("pressure=warn,free=24"), at(0), &config());
        assert_eq!(hold_of(&low).unwrap().reason, "macOS reports memory pressure warn with 24% of memory free (holds under 30%)");
        // Critical holds at any free memory.
        let critical = decide(&GateState::default(), reading("pressure=critical,free=47"), at(0), &config());
        assert_eq!(hold_of(&critical).unwrap().reason, "macOS reports memory pressure critical");
        // The configured share wins over the default.
        let strict = AgentMemoryGateConfig { warn_min_free_percent: 50, ..config() };
        assert!(hold_of(&decide(&GateState::default(), reading("pressure=warn,free=47"), at(0), &strict)).is_some());
    }

    #[test]
    fn swap_over_the_limit_holds() {
        let state = decide(&GateState::default(), reading("swap=9.4/10"), at(0), &config());
        assert_eq!(hold_of(&state).unwrap().reason, "swap 9.4 of 10.0 GB used (94%, limit 85%)");
        // At the limit, and with no swap at all, nothing waits.
        assert!(hold_of(&decide(&GateState::default(), reading("swap=8.5/10"), at(0), &config())).is_none());
        assert!(hold_of(&decide(&GateState::default(), reading("swap=0/0"), at(0), &config())).is_none());
        // The configured share wins over the default.
        let strict = AgentMemoryGateConfig { max_swap_percent: 50, ..config() };
        assert!(hold_of(&decide(&GateState::default(), reading("swap=6/10"), at(0), &strict)).is_some());
    }

    #[test]
    fn full_swap_holds_only_while_little_memory_is_free() {
        // macOS keeps pages in swap after a shortage: full swap with free
        // memory and normal pressure holds nothing (DEV-819).
        assert!(hold_of(&decide(&GateState::default(), reading("swap=3.6/4,free=63"), at(0), &config())).is_none());
        assert!(hold_of(&decide(&GateState::default(), reading("swap=3.6/4,free=20"), at(0), &config())).is_none());
        let low = decide(&GateState::default(), reading("swap=3.6/4,free=19"), at(0), &config());
        assert_eq!(hold_of(&low).unwrap().reason, "swap 3.6 of 4.0 GB used (90%, limit 85%, 19% of memory free)");
        // A held queue whose memory is free again settles and starts.
        let settling = decide(&low, reading("swap=3.6/4,free=63"), at(30), &config());
        assert!(hold_of(&settling).unwrap().reason.starts_with("memory and load are normal again since "));
        assert!(hold_of(&decide(&settling, reading("swap=3.6/4,free=63"), at(150), &config())).is_none());
    }

    #[test]
    fn both_readings_name_both_reasons_and_keep_the_first_since() {
        let first = decide(&GateState::default(), reading("pressure=warn"), at(0), &config());
        let both = decide(&first, reading("pressure=warn,swap=9.9/10"), at(30), &config());
        let hold = hold_of(&both).unwrap();
        assert_eq!(hold.since, at(0));
        assert_eq!(hold.reason, "macOS reports memory pressure warn; swap 9.9 of 10.0 GB used (99%, limit 85%)");
    }

    #[test]
    fn a_load_average_over_the_limit_per_core_holds_and_settles() {
        // 14 cores at the default 4 per core: over 56 holds.
        let held = decide(&GateState::default(), reading("load=92.4/14"), at(0), &config());
        assert_eq!(hold_of(&held).unwrap().reason, "load average 92.4 over 5 minutes on 14 cores (limit 4 per core: 56)");
        assert!(hold_of(&decide(&GateState::default(), reading("load=56/14"), at(0), &config())).is_none());
        let settling = decide(&held, reading("load=40/14"), at(30), &config());
        assert!(hold_of(&settling).unwrap().reason.starts_with("memory and load are normal again since "));
        assert!(hold_of(&decide(&settling, reading("load=40/14"), at(150), &config())).is_none());
        // 0 turns the load reading off.
        let off = AgentMemoryGateConfig { max_load_per_core: 0, ..config() };
        assert!(hold_of(&decide(&GateState::default(), reading("load=200/14"), at(0), &off)).is_none());
    }

    /// DEV-1266: a hold says what it is short of; only a CPU-only one lets
    /// a `light` profile's jobs start, also while it settles.
    #[test]
    fn a_cpu_only_hold_lets_light_jobs_start() {
        let cpu = decide(&GateState::default(), reading("load=92.4/14"), at(0), &config());
        let hold = hold_of(&cpu).unwrap();
        assert_eq!((hold.gate, hold.gate.label()), (Gate::Cpu, "CPU"));
        assert!(!hold.holds(true) && hold.holds(false));
        let settling = hold_of(&decide(&cpu, reading("load=40/14"), at(30), &config())).unwrap();
        assert!(!settling.holds(true), "{settling:?}");
        let both = hold_of(&decide(&cpu, reading("pressure=warn,load=92.4/14"), at(30), &config())).unwrap();
        assert_eq!(both.gate.label(), "memory and CPU");
        assert!(both.holds(true));
        let memory = hold_of(&decide(&GateState::default(), reading("swap=9.4/10"), at(0), &config())).unwrap();
        assert_eq!(memory.gate.label(), "memory");
        assert!(memory.holds(true));
        // A state file from before DEV-1266 holds every job.
        let old: GateState = serde_json::from_str(r#"{"held_since":"2026-12-09T08:15:00Z","reason":"load average 70.8"}"#).unwrap();
        assert!(hold_of(&old).unwrap().holds(true));
    }

    /// DEV-1284: a load of disk waits (Time Machine, 2026-12-09: load 57-74
    /// with the CPU 46-60% idle) holds nothing; a busy CPU under that load holds.
    #[test]
    fn a_high_load_holds_only_while_the_cpu_is_busy() {
        let idle = decide(&GateState::default(), reading("load=74/14,cpu=45"), at(0), &config());
        assert!(hold_of(&idle).is_none(), "{idle:?}");
        let busy = decide(&GateState::default(), reading("load=74/14,cpu=92"), at(0), &config());
        let hold = hold_of(&busy).unwrap();
        assert_eq!(hold.reason, "load average 74.0 over 5 minutes on 14 cores (limit 4 per core: 56), CPU 92% busy over 5 min (holds from 80%)");
        assert_eq!(hold.gate, Gate::Cpu);
        // A held queue whose CPU goes idle settles as for a load under the limit.
        let settling = decide(&busy, reading("load=74/14,cpu=40"), at(30), &config());
        assert!(hold_of(&settling).unwrap().reason.starts_with("memory and load are normal again since "));
        assert!(hold_of(&decide(&settling, reading("load=74/14,cpu=40"), at(150), &config())).is_none());
        // Memory pressure still holds with an idle CPU.
        assert_eq!(hold_of(&decide(&GateState::default(), reading("pressure=warn,load=74/14,cpu=45"), at(0), &config())).unwrap().gate, Gate::Memory);
    }

    /// The CPU use comes from the tick counters the gate keeps over its readings.
    #[test]
    fn the_cpu_use_is_measured_from_the_ticks_of_earlier_readings() {
        let ticks = |busy: u64, total: u64| {
            let mut reading = reading("load=74/14").unwrap();
            reading.cpu = Some(CpuTicks { busy, total });
            Ok(reading)
        };
        // The first reading has nothing to measure from: the load alone decides, as before.
        let first = decide(&GateState::default(), ticks(1_000, 10_000), at(0), &config());
        assert_eq!(hold_of(&first).unwrap().reason, "load average 74.0 over 5 minutes on 14 cores (limit 4 per core: 56)");
        assert_eq!(first.cpu_samples, [CpuSample { at: at(0), busy: 1_000, total: 10_000 }]);
        // 50 s later: 2 000 of 10 000 ticks busy, the CPU 80% idle: the hold settles.
        let idle = decide(&first, ticks(3_000, 20_000), at(50), &config());
        assert!(hold_of(&idle).unwrap().reason.starts_with("memory and load are normal again since "), "{idle:?}");
        assert_eq!(idle.cpu_samples.len(), 2);
        // Within 15 s of the newest sample no new one is kept.
        let soon = decide(&idle, ticks(3_100, 20_100), at(55), &config());
        assert_eq!(soon.cpu_samples.len(), 2);
        // Measured from the newest sample at least 5 minutes old: 9 000 of 10 000 busy holds.
        let old = GateState {
            cpu_samples: vec![CpuSample { at: at(0), busy: 0, total: 0 }, CpuSample { at: at(10), busy: 1_000, total: 10_000 }],
            ..GateState::default()
        };
        let busy = decide(&old, ticks(10_000, 20_000), at(320), &config());
        assert_eq!(
            hold_of(&busy).unwrap().reason,
            "load average 74.0 over 5 minutes on 14 cores (limit 4 per core: 56), CPU 90% busy over 5 min (holds from 80%)"
        );
        // Samples over 6 minutes old, or from before a restart (more ticks than now), are dropped.
        assert_eq!(next_samples(&old.cpu_samples, Some(CpuTicks { busy: 1, total: 5 }), at(370)), [CpuSample { at: at(370), busy: 1, total: 5 }]);
        assert!(next_samples(&old.cpu_samples, None, at(500)).is_empty());
        // A stale status reading measures from the saved samples too.
        let saved = GateState { checked_at: Some(at(10)), held_since: Some(at(0)), reason: Some("load".to_string()), ..old };
        assert!(status_of(saved, || ticks(3_000, 20_000), at(320), &config()).hold.is_none());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn reads_this_machines_cpu_ticks() {
        let ticks = read_cpu().unwrap();
        assert!(ticks.busy <= ticks.total && ticks.total > 0, "{ticks:?}");
    }

    #[test]
    fn parses_cpu_ticks() {
        // Two cores of user, system, idle, nice.
        assert_eq!(cpu_ticks_of(&[10, 5, 80, 5, 20, 10, 70, 0]), Some(CpuTicks { busy: 50, total: 200 }));
        assert_eq!(cpu_ticks_of(&[-1, 0, 1, 0]), Some(CpuTicks { busy: u64::from(u32::MAX), total: u64::from(u32::MAX) + 1 }));
        assert_eq!(cpu_ticks_of(&[1, 2, 3]), None);
        assert_eq!(cpu_ticks_of(&[]), None);
        // iowait counts idle.
        let stat = "cpu  100 10 50 800 40 5 5 0 0 0\ncpu0 50 5 25 400 20 2 3 0 0 0\n";
        assert_eq!(parse_proc_stat(stat), Some(CpuTicks { busy: 170, total: 1010 }));
        assert_eq!(parse_proc_stat("intr 1 2 3\n"), None);
        assert_eq!(parse_fake("cpu=101").unwrap_err().to_string(), "LOTAR_MEMORY_READING: bad cpu '101'");
    }

    #[test]
    fn a_zero_load_limit_skips_the_load_probe_and_keeps_the_memory_gate() {
        let off = AgentMemoryGateConfig { max_load_per_core: 0, ..config() };
        let skipped = with_load(reading("pressure=warn").unwrap(), &off, || panic!("max_load_per_core 0 must not read the load"));
        assert_eq!(skipped.load, None);
        assert_eq!(hold_of(&decide(&GateState::default(), Ok(skipped), at(0), &off)).unwrap().reason, "macOS reports memory pressure warn");
        let read = with_load(reading("normal").unwrap(), &config(), || Some(Load { one_minute: 99.0, five_minutes: 92.4, cores: 14 }));
        assert_eq!(read.load, Some(Load { one_minute: 99.0, five_minutes: 92.4, cores: 14 }));
    }

    #[test]
    fn parses_load_averages() {
        assert_eq!(parse_loadavg("{ 34.55 45.03 61.01 }\n"), Some((34.55, 45.03)));
        assert_eq!(parse_loadavg("34.55 45.03 61.01 3/1200 4242\n"), Some((34.55, 45.03)));
        assert_eq!(parse_loadavg("{ 1.0 }"), None);
        assert_eq!(parse_loadavg(""), None);
    }

    #[test]
    fn a_hold_ends_after_the_settle_time_of_normal_memory() {
        let held = decide(&GateState::default(), reading("pressure=warn"), at(0), &config());
        let settling = decide(&held, reading("normal"), at(30), &config());
        let hold = hold_of(&settling).unwrap();
        assert_eq!(hold.since, at(0));
        assert!(hold.reason.starts_with("memory and load are normal again since "), "{}", hold.reason);
        let still = decide(&settling, reading("normal"), at(149), &config());
        assert!(hold_of(&still).is_some(), "119 s of normal memory are not 120");
        // Short of memory again: the settle time starts over.
        let again = decide(&still, reading("swap=9/10"), at(150), &config());
        assert_eq!(again.normal_since, None);
        assert_eq!(hold_of(&again).unwrap().since, at(0));
        let settled = decide(&decide(&again, reading("normal"), at(180), &config()), reading("normal"), at(300), &config());
        assert!(hold_of(&settled).is_none());
        let ended = EndedHold { reason: "swap 9.0 of 10.0 GB used (90%, limit 85%)".to_string(), since: at(0), until: at(300) };
        assert_eq!(settled, GateState { checked_at: Some(at(300)), last_hold: Some(ended), ..GateState::default() });
    }

    #[test]
    fn a_failed_reading_holds_nothing_and_says_why() {
        let held = decide(&GateState::default(), reading("pressure=warn"), at(0), &config());
        let failed = decide(&held, reading("bogus"), at(30), &config());
        assert!(hold_of(&failed).is_none());
        assert_eq!(failed.error.as_deref(), Some("LOTAR_MEMORY_READING: unknown reading 'bogus'"));
        // The failed reading ends the hold at its own time.
        assert_eq!(failed.last_hold, Some(EndedHold { reason: "macOS reports memory pressure warn".to_string(), since: at(0), until: at(30) }));
    }

    #[test]
    fn hold_log_writes_start_and_end_once_each() {
        let mut log = HoldLog::default();
        let open = decide(&GateState::default(), reading("normal"), at(0), &config());
        assert!(log.lines(&open).is_empty());
        let held = decide(&open, reading("swap=9.5/10"), at(5), &config());
        assert_eq!(log.lines(&held), ["[lotar] memory hold started: swap 9.5 of 10.0 GB used (95%, limit 85%), since 2027-01-15T08:00:05Z"]);
        let still = decide(&held, reading("pressure=warn,swap=9.5/10"), at(35), &config());
        assert!(log.lines(&still).is_empty(), "the same hold with another reason starts once");
        let settling = decide(&still, reading("normal"), at(65), &config());
        assert!(log.lines(&settling).is_empty());
        let settled = decide(&settling, reading("normal"), at(185), &config());
        assert_eq!(
            log.lines(&settled),
            [
                "[lotar] memory hold ended: macOS reports memory pressure warn; swap 9.5 of 10.0 GB used (95%, limit 85%), since 2027-01-15T08:00:05Z, until 2027-01-15T08:03:05Z"
            ]
        );
        let later = decide(&settled, reading("normal"), at(215), &config());
        assert!(log.lines(&later).is_empty(), "an ended hold is logged once");
        // The next hold starts and ends again, here between two reads of the log.
        let next = decide(&later, reading("pressure=critical"), at(300), &config());
        let failed = decide(&next, reading("bogus"), at(310), &config());
        assert_eq!(
            log.lines(&failed),
            [
                "[lotar] memory hold started: macOS reports memory pressure critical, since 2027-01-15T08:05:00Z",
                "[lotar] memory hold ended: macOS reports memory pressure critical, since 2027-01-15T08:05:00Z, until 2027-01-15T08:05:10Z",
            ]
        );
    }

    #[test]
    fn hold_log_skips_a_hold_that_ended_before_serve_started() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: test-local override (nextest runs each test in its own process): the machine's gate state.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  memory_gate:\n    enabled: true\n").unwrap();
        let path = state_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // No state file yet: nothing to log.
        assert!(HoldLog::new().poll(&tasks_dir).is_empty());
        let ended = GateState {
            checked_at: Some(at(100)),
            last_hold: Some(EndedHold { reason: "swap full".to_string(), since: at(0), until: at(90) }),
            ..GateState::default()
        };
        std::fs::write(&path, serde_json::to_string(&ended).unwrap()).unwrap();
        let mut log = HoldLog::new();
        assert!(log.poll(&tasks_dir).is_empty());
        // A hold in effect when serve starts is logged.
        let held =
            GateState { held_since: Some(at(200)), reason: Some("swap full again".to_string()), held_reason: Some("swap full again".to_string()), ..ended };
        std::fs::write(&path, serde_json::to_string(&held).unwrap()).unwrap();
        assert_eq!(HoldLog::new().poll(&tasks_dir), ["[lotar] memory hold started: swap full again, since 2027-01-15T08:03:20Z"]);
        // Gate off: no lines.
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  memory_gate:\n    enabled: false\n").unwrap();
        assert!(HoldLog::new().poll(&tasks_dir).is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn unset_enabled_is_on_only_on_macos() {
        assert_eq!(AgentMemoryGateConfig::default().is_enabled(), cfg!(target_os = "macos"));
        assert!(!AgentMemoryGateConfig { enabled: Some(false), ..AgentMemoryGateConfig::default() }.is_enabled());
        assert!(AgentMemoryGateConfig { enabled: Some(true), ..AgentMemoryGateConfig::default() }.is_enabled());
    }

    #[test]
    fn parses_sysctl_output() {
        let reading = parse_sysctl("2\ntotal = 9216.00M  used = 7894.81M  free = 1321.19M  (encrypted)\n71\n").unwrap();
        assert_eq!(reading.pressure, Some(Pressure::Warn));
        assert_eq!(reading.free_percent, Some(71));
        assert_eq!(reading.swap_total, 9216 * 1024 * 1024);
        assert_eq!(reading.swap_used / (1024 * 1024), 7894);
        let none = parse_sysctl("1\ntotal = 0.00M  used = 0.00M  free = 0.00M  (encrypted)\n90\n").unwrap();
        assert_eq!(
            none,
            MemoryReading { pressure: Some(Pressure::Normal), swap_used: 0, swap_total: 0, free_percent: Some(90), load: None, cpu: None, cpu_busy: None }
        );
        assert_eq!(parse_sysctl("4\ntotal = 1.00G  used = 1.00G  free = 0.00M\n5").unwrap().pressure, Some(Pressure::Critical));
        // Free memory missing or malformed is unknown, and the pressure
        // stays: warn still holds (DEV-1416).
        for output in ["2\ntotal = 1.00G  used = 0.10G  free = 0.90G", "2\ntotal = 1.00G  used = 0.10G  free = 0.90G\nlots"] {
            let reading = parse_sysctl(output).unwrap();
            assert_eq!((reading.pressure, reading.free_percent), (Some(Pressure::Warn), None));
            assert_eq!(hold_of(&decide(&GateState::default(), Ok(reading), at(0), &config())).unwrap().reason, "macOS reports memory pressure warn");
        }
        assert!(parse_sysctl("").is_err());
        assert!(parse_sysctl("x\ntotal = 1M used = 1M").is_err());
        assert!(parse_sysctl("1\nsomething else").is_err());
    }

    #[test]
    fn parses_proc_meminfo() {
        let reading =
            parse_meminfo("MemTotal:       16000000 kB\nMemAvailable:    4000000 kB\nSwapTotal:       2097148 kB\nSwapFree:        1048576 kB\n").unwrap();
        assert_eq!(
            reading,
            MemoryReading {
                pressure: None,
                swap_used: (2_097_148 - 1_048_576) * 1024,
                swap_total: 2_097_148 * 1024,
                free_percent: Some(25),
                load: None,
                cpu: None,
                cpu_busy: None
            }
        );
        // Without MemAvailable free memory is unknown, and full swap alone holds.
        assert_eq!(parse_meminfo("SwapTotal: 2 kB\nSwapFree: 1 kB\n").unwrap().free_percent, None);
        assert!(parse_meminfo("MemTotal: 1 kB\n").is_err());
    }

    #[test]
    fn check_reuses_a_held_reading_for_30_seconds_and_status_shows_it() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: test-local override (nextest runs each test in its own process): the machine's gate state.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  memory_gate:\n    enabled: true\n").unwrap();
        let path = state_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let held = GateState { checked_at: Some(Timestamp::now()), held_since: Some(at(0)), reason: Some("swap full".to_string()), ..GateState::default() };
        std::fs::write(&path, serde_json::to_string(&held).unwrap()).unwrap();
        // The reading in this test build is normal, but the recent hold stands.
        assert_eq!(check(&tasks_dir), Some(MemoryHold { reason: "swap full".to_string(), since: at(0), gate: Gate::Memory }));
        assert_eq!(status(&tasks_dir).hold.unwrap().describe(), "swap full (held since 2027-01-15T08:00:00Z)");
        // Once 30 s old, the next check reads again and starts the settle time.
        let old = GateState { checked_at: Some(Timestamp::now() - SignedDuration::from_secs(31)), ..held };
        std::fs::write(&path, serde_json::to_string(&old).unwrap()).unwrap();
        let settling = check(&tasks_dir).unwrap();
        assert!(settling.reason.starts_with("memory and load are normal again since"), "{}", settling.reason);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_stale_hold_keeps_its_start_and_observes_the_same_each_time() {
        // A worker held new jobs, then stopped reading memory; memory is still short.
        let saved = GateState { checked_at: Some(at(0)), held_since: Some(at(0)), reason: Some("swap 9.4 of 10 GB".to_string()), ..GateState::default() };
        let first = status_of(saved.clone(), || reading("pressure=warn,swap=9.5/10"), at(100), &config());
        let second = status_of(saved.clone(), || reading("pressure=warn,swap=9.6/10"), at(101), &config());
        assert_eq!(first.hold.as_ref().map(|hold| hold.since), Some(at(0)));
        assert_eq!(second.hold.as_ref().map(|hold| hold.since), Some(at(0)));
        // A hold the new reading doesn't find is gone.
        assert_eq!(status_of(saved.clone(), || reading("normal"), at(100), &config()), GateStatus::default());
        // Observed from the saved state alone: it changes once, as the hold goes stale.
        assert_eq!(observe_state(&saved, at(10))["stale"], false);
        assert_eq!(observe_state(&saved, at(100)), observe_state(&saved, at(101)));
        assert_eq!(observe_state(&saved, at(100))["stale"], true);
        assert_eq!(observe_state(&saved, at(100))["hold"]["since"], observe_state(&saved, at(10))["hold"]["since"]);
    }

    #[test]
    fn status_reads_again_once_no_process_reread_a_held_reading() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: test-local override (nextest runs each test in its own process): the machine's gate state.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
        let tasks_dir = dir.path().join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "agent:\n  memory_gate:\n    enabled: true\n").unwrap();
        let path = state_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Hours ago a process held new jobs, then stopped reading memory.
        let hours_ago = Timestamp::now() - SignedDuration::from_hours(3);
        let old = GateState { checked_at: Some(hours_ago), held_since: Some(hours_ago), reason: Some("swap full".to_string()), ..GateState::default() };
        let saved = serde_json::to_string(&old).unwrap();
        std::fs::write(&path, &saved).unwrap();
        // The reading in this test build is normal: no hold, and the saved state stays for `check`.
        assert_eq!(status(&tasks_dir), GateStatus::default());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
        // Read less than 60 s ago, a held worker is still due to read again: the hold stands.
        let recent = GateState { checked_at: Some(Timestamp::now() - seconds(STALE_AFTER_SECS - 5)), ..old };
        std::fs::write(&path, serde_json::to_string(&recent).unwrap()).unwrap();
        assert_eq!(status(&tasks_dir).hold.unwrap().reason, "swap full");
        let _ = std::fs::remove_file(&path);
    }

    /// DEV-1207: the reading is the machine's, so is the hold and its
    /// settle time: a second tasks folder doesn't start jobs while the first
    /// holds, nor hold with a start of its own.
    #[test]
    fn every_tasks_folder_sees_the_machines_one_hold() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: test-local overrides (nextest runs each test in its own process).
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue"));
            std::env::set_var("LOTAR_MEMORY_READING", "pressure=warn");
        }
        let folders = ["one", "two"].map(|name| {
            let tasks_dir = dir.path().join(name).join(".tasks");
            std::fs::create_dir_all(&tasks_dir).unwrap();
            std::fs::write(tasks_dir.join("config.yml"), "agent:\n  memory_gate:\n    enabled: true\n").unwrap();
            tasks_dir
        });
        let first = check(&folders[0]).unwrap();
        // The second folder reads normal memory, but within the reuse time the machine's hold answers.
        unsafe { std::env::set_var("LOTAR_MEMORY_READING", "normal") };
        assert_eq!(check(&folders[1]), Some(first.clone()), "the same hold, with the same start");
        // The next reading of either folder settles the one hold.
        let mut state = load(&state_path());
        state.checked_at = state.checked_at.map(|at| at - seconds(HELD_RECHECK_SECS));
        std::fs::write(state_path(), serde_json::to_string(&state).unwrap()).unwrap();
        let settling = check(&folders[1]).unwrap();
        assert_eq!(settling.since, first.since);
        assert!(settling.reason.starts_with("memory and load are normal again since"), "{settling:?}");
        assert_eq!(status(&folders[0]).hold, Some(settling));
    }

    #[test]
    fn each_ended_hold_goes_to_the_history_once_and_holds_lists_it() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: test-local override (nextest runs each test in its own process): the machine's gate state.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue")) };
        let path = state_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Held from at(0); memory settles and the hold ends at at(200).
        let held = decide(&GateState::default(), reading("pressure=warn"), at(0), &config());
        record_if_ended(&GateState::default(), &held);
        let settling = decide(&held, reading("normal"), at(60), &config());
        let ended = decide(&settling, reading("normal"), at(200), &config());
        record_if_ended(&settling, &ended);
        // The next readings keep the ended hold in the state: not recorded again.
        let open = decide(&ended, reading("normal"), at(205), &config());
        record_if_ended(&ended, &open);
        // A second hold, still in effect.
        let held_again = decide(&open, reading("swap=9.4/10"), at(300), &config());
        std::fs::write(&path, serde_json::to_string(&held_again).unwrap()).unwrap();

        let holds = holds();
        assert_eq!(
            holds,
            vec![
                RecordedHold { reason: "macOS reports memory pressure warn".to_string(), since: at(0), until: Some(at(200)) },
                RecordedHold { reason: "swap 9.4 of 10.0 GB used (94%, limit 85%)".to_string(), since: at(300), until: None },
            ]
        );
        assert_eq!(holds[0].to_json()["seconds"], 200);
        assert!(holds[1].to_json()["until"].is_null());

        // Ended by two processes at once, the hold is listed once; a failed reading ends one too.
        let failed = decide(&held_again, Err("sysctl failed".into()), at(400), &config());
        record_if_ended(&held_again, &failed);
        record_if_ended(&held_again, &failed);
        std::fs::write(&path, serde_json::to_string(&failed).unwrap()).unwrap();
        let holds = super::holds();
        assert_eq!(holds.len(), 2, "{holds:?}");
        assert_eq!(holds[1].until, Some(at(400)));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(history_path());
    }

    #[test]
    fn the_history_keeps_the_last_holds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("holds.jsonl");
        let limit = 10;
        for second in 0..=i64::try_from(limit).unwrap() {
            record_ended(&path, &EndedHold { reason: "r".to_string(), since: at(second), until: at(second + 1) }, limit);
        }
        let lines: Vec<String> = std::fs::read_to_string(&path).unwrap().lines().map(str::to_string).collect();
        assert_eq!(lines.len(), limit);
        assert!(lines[0].contains(&stamp(at(1))), "{}", lines[0]);
    }
}
