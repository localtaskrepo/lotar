//! Paces each provider's jobs (DEV-987): `agent.provider_gate`.
//!
//! - At most `max_parallel_jobs` jobs run on one provider at once, counted
//!   across every tasks folder on this machine, so a lifted hold doesn't
//!   start a burst that spends a window in minutes. Jobs on an agent host
//!   count against its own `max_jobs` instead, so a full Mac never keeps a
//!   host idle (DEV-1101).
//! - A provider whose newest usage reading (`lotar usage`) is at or over
//!   `max_used_percent` of a window starts no new job until it resets: the
//!   queue holds it like an operator's usage hold, so jobs with a
//!   `usage_fallback` move to its first entry that is neither held nor
//!   full; a full provider's jobs move there too (DEV-1085). Within
//!   `reserve_window_hours` of the window's reset only 100% holds it: the
//!   reserve is no longer needed (DEV-1403).
//! - A provider whose jobs fail to start their session, or fail fast with a
//!   provider error, `agent.provider_health.failures` times within its
//!   `window` on this machine is held the same way for its `hold`; after half
//!   of it one job tries it as the probe, whose success ends the hold and
//!   whose failure doubles it (DEV-1177, DEV-1382).

use crate::config::AgentConfigExt;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::config::manager::ConfigManager;
use crate::config::types::{AgentProviderGateConfig, AgentProviderHealthConfig};
use crate::services::agent_active_jobs::ActiveJob;
use crate::services::agent_queue_service::{HoldLimit, PauseReason, QueuePause, USAGE_RECHECK};
use crate::services::provider_usage::UsageReading;
use crate::utils::time::Rfc3339;

/// A reading this old holds nothing: no job ran on the provider since, and
/// its limit may have been reset by hand. The next job reads it again.
const STALE_AFTER: SignedDuration = SignedDuration::from_hours(6);

/// The tasks folder's `agent.provider_gate`; the defaults when its config
/// can't be read.
pub fn config(tasks_dir: &Path) -> AgentProviderGateConfig {
    ConfigManager::new_manager_with_tasks_dir_readonly(tasks_dir)
        .map(|config| config.get_resolved_config().agent().agent_provider_gate.clone())
        .unwrap_or_default()
}

/// A reading with room this much newer than a saved usage hold and than
/// the provider's last reading at its limit lifts the hold: a job that
/// ran into the limit may still report a moment later.
const LIFT_MARGIN: SignedDuration = SignedDuration::from_mins(2);

/// The share of a window a provider keeps back: `max_used_percent`, given
/// up within `reserve_window_hours` of the window's reset (DEV-1403).
#[derive(Debug, Clone, Copy)]
struct Reserve {
    percent: u8,
    window: SignedDuration,
}

impl Reserve {
    fn of(config: &AgentProviderGateConfig) -> Self {
        Self { percent: config.max_used_percent, window: SignedDuration::from_hours(i64::from(config.reserve_window_hours)) }
    }

    /// Whether `reading`'s percent leaves no room: 100 or more, or at or
    /// over `percent` while its reset is more than `window` away. A reading
    /// without a reset time keeps the reserve.
    fn full(self, reading: &UsageReading, now: Timestamp) -> bool {
        let Some(used) = reading.used_percent else {
            return false;
        };
        let resets_soon = || {
            !self.window.is_zero()
                && reading.resets_at.as_deref().and_then(|at| at.parse::<Timestamp>().ok()).is_some_and(|resets| resets.duration_since(now) <= self.window)
        };
        used >= 100.0 || (used >= f64::from(self.percent) && !resets_soon())
    }
}

/// The reserve at which a reading has no room; `max_used_percent` 0: 100.
fn room_reserve(tasks_dir: &Path) -> Reserve {
    let reserve = Reserve::of(&config(tasks_dir));
    match reserve.percent {
        0 => Reserve { percent: 100, ..reserve },
        _ => reserve,
    }
}

/// A reading at the limit holds until its reset; one without a reset time
/// (a paused job's rejection) only until it is [`STALE_AFTER`] old: else a
/// window no newer reading reports stays at its limit for good (DEV-1203).
fn at_limit(reading: &UsageReading, threshold: Reserve, now: Timestamp) -> bool {
    let full = reading.status == "rejected" || threshold.full(reading, now);
    full && match reading.resets_at.as_deref().and_then(|at| at.parse::<Timestamp>().ok()) {
        Some(resets) => resets > now,
        None => reading.read_at.parse::<Timestamp>().is_ok_and(|read| now.duration_since(read) <= STALE_AFTER),
    }
}

/// The provider's newest reading at its limit, which a usage hold set now
/// waits for (DEV-987): its account, window and time. `None`: no reading
/// shows the limit, so nothing but its deadline ends the hold.
pub fn hold_limit(tasks_dir: &Path, provider: &str) -> Option<HoldLimit> {
    limit_of(
        &crate::services::provider_usage::readings(&crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir))).unwrap_or_default(),
        provider,
        room_reserve(tasks_dir),
        Timestamp::now(),
    )
}

fn limit_of(readings: &[UsageReading], provider: &str, threshold: Reserve, now: Timestamp) -> Option<HoldLimit> {
    readings
        .iter()
        .filter(|reading| reading.provider == provider && at_limit(reading, threshold, now))
        .filter_map(|reading| Some((reading.read_at.parse::<Timestamp>().ok()?, reading)))
        .max_by_key(|(read_at, _)| *read_at)
        .map(|(_, reading)| HoldLimit { account: reading.account.clone(), window: reading.window.clone(), read_at: reading.read_at.clone() })
}

/// The provider's newest reading at its limit read by `since` (and
/// [`LIFT_MARGIN`]): the limit a hold saved without one began on.
fn limit_before(readings: &[UsageReading], provider: &str, since: &str, threshold: Reserve, now: Timestamp) -> Option<HoldLimit> {
    let by = since.parse::<Timestamp>().ok()?.saturating_add(LIFT_MARGIN).ok()?;
    let earlier: Vec<UsageReading> = readings.iter().filter(|reading| reading.read_at.parse::<Timestamp>().is_ok_and(|at| at <= by)).cloned().collect();
    limit_of(&earlier, provider, threshold, now)
}

/// The providers whose saved usage holds a newer reading with room lifts
/// (DEV-987): the reading the hold waits for, or a newer one for the same
/// account and window, has room again; the provider was reset by hand or
/// early. Each tasks folder lifts its own on its next look.
pub fn lifted_providers(tasks_dir: &Path, pauses: &[QueuePause]) -> HashSet<String> {
    if !pauses.iter().any(|pause| pause.reason == PauseReason::Usage && !pause.gate && pause.function.is_none()) {
        return HashSet::new();
    }
    lifted_from(
        &crate::services::provider_usage::readings(&crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir))).unwrap_or_default(),
        pauses,
        room_reserve(tasks_dir),
        Timestamp::now(),
    )
}

/// A hold lifts when its account's reading for the window it waits for (any
/// window when the limit named none) has room, more than [`LIFT_MARGIN`]
/// after the hold began and after the account's last reading at the limit.
/// A reading for another account or window proves nothing. A hold saved
/// without its limit (by a version before it saved one) waits for the
/// provider's newest reading at the limit from before it began; when the
/// usage file kept none (a newer reading of that window replaced it), it
/// lifts on any reading with room more than [`LIFT_MARGIN`] after it began
/// while no reading of the provider is at the limit. Within the reserve
/// window of its reset, a reading under 100% has room (DEV-1403).
fn lifted_from(readings: &[UsageReading], pauses: &[QueuePause], threshold: Reserve, now: Timestamp) -> HashSet<String> {
    let has_room = |reading: &UsageReading| reading.status != "rejected" && !threshold.full(reading, now);
    let read_at = |reading: &UsageReading| reading.read_at.parse::<Timestamp>().ok();
    pauses
        .iter()
        // A quota function's hold is the operator's: no reading lifts it (DEV-1010).
        .filter(|pause| pause.reason == PauseReason::Usage && !pause.gate && pause.function.is_none())
        .filter_map(|pause| {
            let provider = pause.provider.as_deref()?;
            let Some(limit) = pause.limit.clone().or_else(|| limit_before(readings, provider, &pause.since, threshold, now)) else {
                if pause.limit_read {
                    return None;
                }
                let began = pause.since.parse::<Timestamp>().ok()?;
                let ours = || readings.iter().filter(|reading| reading.provider == provider);
                if ours().any(|reading| at_limit(reading, threshold, now)) {
                    return None;
                }
                let room = ours().filter(|reading| has_room(reading)).filter_map(read_at).max()?;
                return (room.duration_since(began) > LIFT_MARGIN).then(|| provider.to_string());
            };
            let limit = &limit;
            let began = pause.since.parse::<Timestamp>().ok()?.max(limit.read_at.parse::<Timestamp>().ok()?);
            let account = || readings.iter().filter(|reading| reading.provider == provider && reading.account == limit.account);
            let last_limit = account().filter(|reading| at_limit(reading, threshold, now)).filter_map(read_at).max().map_or(began, |at| at.max(began));
            let room = account()
                .filter(|reading| limit.window.is_none() || reading.window == limit.window)
                .filter(|reading| has_room(reading))
                .filter_map(read_at)
                .max()?;
            (room.duration_since(last_limit) > LIFT_MARGIN).then(|| provider.to_string())
        })
        .collect()
}

/// The usage holds the newest readings call for, one per provider. A usage
/// file that can't be read holds nothing.
/// Also the holds of providers whose jobs failed to start or failed fast
/// ([`record_failure`]).
pub fn usage_holds(tasks_dir: &Path) -> Vec<QueuePause> {
    let threshold = Reserve::of(&config(tasks_dir));
    let now = Timestamp::now();
    let mut holds = if threshold.percent == 0 {
        Vec::new()
    } else {
        holds_from(
            &crate::services::provider_usage::readings(&crate::services::provider_registry::ProviderRegistry::for_tasks_dir(Some(tasks_dir)))
                .unwrap_or_default(),
            threshold,
            now,
        )
    };
    if health_config(tasks_dir).failures > 0 {
        holds.extend(health_holds(&health_dir(), &folder(tasks_dir), now));
    }
    holds
}

/// A job that ends within this of its session's start with a provider
/// error failed fast (DEV-1382).
pub const FAIL_FAST: SignedDuration = SignedDuration::from_mins(10);

/// The longest a health hold doubles to, unless `agent.provider_health.hold`
/// is longer (DEV-1382).
const MAX_HEALTH_HOLD: SignedDuration = SignedDuration::from_hours(6);

/// The tasks folder's `agent.provider_health`; the defaults when its config
/// can't be read.
pub fn health_config(tasks_dir: &Path) -> AgentProviderHealthConfig {
    ConfigManager::new_manager_with_tasks_dir_readonly(tasks_dir)
        .map(|config| config.get_resolved_config().agent().agent_provider_health.clone())
        .unwrap_or_default()
}

/// A provider's recent failures on this machine and its hold (DEV-1382).
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Health {
    provider: String,
    /// When the failures not yet counted into a hold happened.
    #[serde(default)]
    failures: Vec<String>,
    /// The last failure's error.
    #[serde(default)]
    message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hold: Option<HealthHold>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct HealthHold {
    since: String,
    until: String,
    /// Its length, doubled by each failed probe.
    minutes: i64,
    /// When one held job may start as the probe: half the hold.
    probe_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    probe: Option<Probe>,
}

/// The job that tries a held provider: its ticket and tasks folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Probe {
    folder: String,
    ticket: String,
}

fn folder(tasks_dir: &Path) -> String {
    crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir).display().to_string()
}

fn health_dir() -> PathBuf {
    crate::services::agent_queue_service::queue_dir().join("provider-health")
}

fn health_file(dir: &Path, provider: &str) -> PathBuf {
    let name = crate::services::text::safe_name(provider, "-_", '_');
    dir.join(format!("{name}.json"))
}

/// Changes `provider`'s record under the folder's lock; `None` when it
/// can't be locked or written.
fn with_health<R>(provider: &str, change: impl FnOnce(Option<Health>) -> (Option<Health>, R)) -> Option<R> {
    let dir = health_dir();
    let _lock = crate::services::locked_file::lock_file(&dir.join(".lock"), Some(crate::services::locked_file::STATE_LOCK_WAIT)).ok()?;
    let path = health_file(&dir, provider);
    let health = std::fs::read(&path).ok().and_then(|json| serde_json::from_slice::<Health>(&json).ok());
    let before = health.clone();
    let (health, result) = change(health);
    if health != before {
        match &health {
            Some(health) => std::fs::write(&path, serde_json::to_vec(health).ok()?).ok()?,
            None => std::fs::remove_file(&path).ok()?,
        }
    }
    Some(result)
}

fn plus(at: Timestamp, minutes: i64) -> Timestamp {
    at.saturating_add(SignedDuration::from_mins(minutes)).unwrap_or(at)
}

fn new_hold(now: Timestamp, minutes: i64) -> HealthHold {
    HealthHold { since: now.to_rfc3339(), until: plus(now, minutes).to_rfc3339(), minutes, probe_at: plus(now, minutes / 2).to_rfc3339(), probe: None }
}

/// A failure of `provider` that a job of `probe` saw: counts it, and holds
/// the provider when it is the `failures`th within `window`; a failed probe
/// holds it again for twice as long. The hold's deadline when one was set.
fn fail(
    health: Option<Health>,
    config: &AgentProviderHealthConfig,
    provider: &str,
    probe: &Probe,
    message: &str,
    now: Timestamp,
) -> (Option<Health>, Option<Timestamp>) {
    let mut health = health.unwrap_or_else(|| Health { provider: provider.to_string(), ..Health::default() });
    health.message = message.to_string();
    let base = i64::try_from(config.hold).unwrap_or(i64::MAX).max(1);
    if let Some(hold) = health.hold.as_ref().filter(|hold| hold.probe.as_ref() == Some(probe)) {
        let minutes = hold.minutes.saturating_mul(2).min(MAX_HEALTH_HOLD.as_mins().max(base));
        let hold = new_hold(now, minutes);
        let until = hold.until.parse().ok();
        health.hold = Some(hold);
        return (Some(health), until);
    }
    if health.hold.as_ref().is_some_and(|hold| hold.until.parse::<Timestamp>().is_ok_and(|until| until > now)) {
        return (Some(health), None);
    }
    let since = now.checked_sub(SignedDuration::from_mins(i64::try_from(config.window).unwrap_or(i64::MAX))).unwrap_or(Timestamp::MIN);
    health.failures.retain(|at| at.parse::<Timestamp>().is_ok_and(|at| at > since));
    health.failures.push(now.to_rfc3339());
    if health.failures.len() < config.failures {
        return (Some(health), None);
    }
    health.failures.clear();
    let hold = new_hold(now, base);
    let until = hold.until.parse().ok();
    health.hold = Some(hold);
    (Some(health), until)
}

/// Counts a failure of `provider` in a job of `ticket_id` (DEV-1382): its
/// session didn't start, or the job failed fast with a provider error. The
/// note for the job's log when it holds the provider; nothing with
/// `agent.provider_health.failures: 0` or a record that can't be written.
pub fn record_failure(tasks_dir: &Path, provider: &str, ticket_id: &str, message: &str) -> Option<String> {
    let config = health_config(tasks_dir);
    if config.failures == 0 {
        return None;
    }
    let probe = Probe { folder: folder(tasks_dir), ticket: ticket_id.to_string() };
    let until = with_health(provider, |health| fail(health, &config, provider, &probe, message, Timestamp::now()))??;
    Some(format!(
        "{provider} is held on this machine until {}: its jobs failed to start or failed fast (agent.provider_health), so jobs with a usage fallback run there meanwhile, the others wait.",
        until.to_rfc3339()
    ))
}

/// A job of `ticket_id` on `provider` ended without a provider failure: when
/// it was the hold's probe, the hold ends. The note for its log then.
pub fn record_success(tasks_dir: &Path, provider: &str, ticket_id: &str) -> Option<String> {
    let probe = Probe { folder: folder(tasks_dir), ticket: ticket_id.to_string() };
    let released = with_health(provider, |health| match health {
        Some(health) if health.hold.as_ref().and_then(|hold| hold.probe.as_ref()) == Some(&probe) => (None, true),
        health => (health, false),
    })?;
    released.then(|| format!("{provider} works again: this job was its probe, so its hold on this machine ended."))
}

/// Makes the job of `ticket_id` the probe of `provider`'s hold, when the
/// probe is still the one the caller saw (`seen`, a ticket of this tasks
/// folder; `None`: no probe). False when another took it meanwhile.
pub fn claim_probe(tasks_dir: &Path, provider: &str, ticket_id: &str, seen: Option<&str>) -> bool {
    let folder = folder(tasks_dir);
    with_health(provider, |mut health| {
        let Some(hold) = health.as_mut().and_then(|health| health.hold.as_mut()) else {
            return (health, false);
        };
        let current = hold.probe.as_ref().map(|probe| (probe.folder.as_str(), probe.ticket.as_str()));
        if current != seen.map(|ticket| (folder.as_str(), ticket)) {
            return (health, false);
        }
        hold.probe = Some(Probe { folder: folder.clone(), ticket: ticket_id.to_string() });
        (health, true)
    })
    .unwrap_or(false)
}

/// The holds of failing providers, as `folder` sees them: its own probe is
/// the hold's try (`trying`), due at the hold's `probe_at`; another
/// folder's keeps the try for itself.
fn health_holds(dir: &Path, folder: &str, now: Timestamp) -> Vec<QueuePause> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut holds: Vec<QueuePause> = entries
        .filter_map(|entry| std::fs::read(entry.ok()?.path()).ok())
        .filter_map(|json| serde_json::from_slice::<Health>(&json).ok())
        .filter_map(|health| {
            let hold = health.hold?;
            hold.until.parse::<Timestamp>().ok().filter(|until| *until > now)?;
            let theirs = hold.probe.as_ref().is_some_and(|probe| probe.folder != folder);
            Some(QueuePause {
                reason: PauseReason::Usage,
                provider: Some(health.provider.clone()),
                message: format!("failing: {}", health.message),
                since: hold.since,
                next_try_at: hold.until,
                job_id: String::new(),
                ticket_id: String::new(),
                trying: hold.probe.filter(|_| !theirs).map(|probe| probe.ticket),
                gate: true,
                start_failed: true,
                recheck_at: (!theirs).then_some(hold.probe_at),
                limit: None,
                limit_read: true,
                function: None,
            })
        })
        .collect();
    holds.sort_by(|a, b| a.provider.cmp(&b.provider));
    holds
}

/// One hold per provider with a fresh reading over its reserve
/// ([`Reserve::full`]), until its window resets; the latest reset when two
/// windows are over. A reading without a percent (a paused job's) holds
/// nothing.
fn holds_from(readings: &[UsageReading], threshold: Reserve, now: Timestamp) -> Vec<QueuePause> {
    let mut holds: HashMap<&str, (Timestamp, &UsageReading, f64)> = HashMap::new();
    for reading in readings {
        let Some(used) = reading.used_percent.filter(|_| threshold.full(reading, now)) else {
            continue;
        };
        let Some(resets) = reading.resets_at.as_deref().and_then(|at| at.parse::<Timestamp>().ok()).filter(|at| *at > now) else {
            continue;
        };
        if reading.read_at.parse::<Timestamp>().ok().is_none_or(|read| now.duration_since(read) > STALE_AFTER) {
            continue;
        }
        if holds.get(reading.provider.as_str()).is_none_or(|(later, _, _)| resets > *later) {
            holds.insert(&reading.provider, (resets, reading, used));
        }
    }
    let mut holds: Vec<QueuePause> = holds
        .into_values()
        .map(|(resets, reading, used)| QueuePause {
            reason: PauseReason::Usage,
            provider: Some(reading.provider.clone()),
            message: format!(
                "{} used {used}% of its {} window (agent.provider_gate.max_used_percent {})",
                reading.provider,
                reading.window.as_deref().unwrap_or("usage"),
                threshold.percent
            ),
            since: reading.read_at.clone(),
            next_try_at: resets.to_rfc3339(),
            job_id: String::new(),
            ticket_id: String::new(),
            trying: None,
            gate: true,
            start_failed: false,
            recheck_at: None,
            limit: None,
            limit_read: true,
            function: None,
        })
        .collect();
    holds.sort_by(|a, b| a.provider.cmp(&b.provider));
    holds
}

/// A slot's key: one job per ticket and tasks folder.
pub fn slot_key(tasks_dir: &Path, ticket_id: &str) -> String {
    let ticket = crate::storage::TaskId::parse(ticket_id.trim()).map_or_else(|_| ticket_id.trim().to_string(), |id| id.canonical());
    format!("{}\n{ticket}", crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir).display())
}

/// A job this process runs: its [`slot_key`] and provider.
pub type OwnJob = (String, String);

/// How long a slot taken for a starting job holds without the job's record:
/// a job records itself when it starts.
const RESERVATION_TTL: SignedDuration = SignedDuration::from_mins(30);

/// A slot a queue pass took for a job that hasn't recorded itself yet, so
/// the other tasks folders' workers count it (DEV-987).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Reservation {
    key: String,
    provider: String,
    pid: u32,
    at: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Ledger {
    #[serde(default)]
    reservations: Vec<Reservation>,
    /// When a held job may next try each provider under a saved usage hold,
    /// in any tasks folder: one check per provider at a time (DEV-987).
    #[serde(default)]
    rechecks: BTreeMap<String, String>,
    /// The next free slot of a provider, kept for a `queue: first` entry
    /// that waits for it (DEV-1243): the jobs not `first` in every tasks
    /// folder count each claim as a running job.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    first: Vec<Reservation>,
}

/// How long a `queue: first` entry's claim holds unless its worker renews
/// it: each pass of the worker does (DEV-1243).
const CLAIM_TTL: SignedDuration = SignedDuration::from_mins(2);

fn ledger_path() -> PathBuf {
    crate::services::agent_queue_service::queue_dir().join("provider-slots.json")
}

fn read_ledger() -> Ledger {
    std::fs::read(ledger_path()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

/// The ledger's lock, shared by every tasks folder's worker and server.
fn lock_ledger() -> Option<File> {
    crate::services::locked_file::lock_file(&ledger_path().with_extension("lock"), Some(crate::services::locked_file::STATE_LOCK_WAIT)).ok()
}

fn save_ledger(ledger: &Ledger) {
    if let Ok(json) = serde_json::to_string_pretty(ledger) {
        let _ = crate::storage::safety::atomic_write_file(&ledger_path(), &json);
    }
}

/// Give up the slot this process took for the ticket's job: it ended, or
/// didn't start. `taken_by`: only a slot taken by then, so a job that ends
/// leaves the slot of the ticket's next job alone (DEV-987).
pub fn release(tasks_dir: &Path, ticket_id: &str, taken_by: Option<Timestamp>) {
    if !ledger_path().exists() {
        return;
    }
    let key = slot_key(tasks_dir, ticket_id);
    let Some(lock) = lock_ledger() else {
        return;
    };
    let mut ledger = read_ledger();
    let before = ledger.reservations.len();
    let pid = std::process::id();
    ledger.reservations.retain(|reservation| {
        reservation.key != key || reservation.pid != pid || taken_by.is_some_and(|by| reservation.at.parse::<Timestamp>().is_ok_and(|at| at > by))
    });
    if ledger.reservations.len() != before {
        save_ledger(&ledger);
    }
    let _ = lock.unlock();
}

/// Drop this process's `queue: first` claims for `tasks_dir` whose ticket
/// no longer waits in its queue (DEV-1247): a pass that doesn't look at the
/// queue (it is empty, or this machine's slots are locked) doesn't make them
/// again, and they would hold a slot until [`CLAIM_TTL`].
pub fn drop_left_claims<'a>(tasks_dir: &Path, waiting: impl IntoIterator<Item = &'a str>) {
    let folder = slot_key(tasks_dir, "");
    let waiting: HashSet<String> = waiting.into_iter().map(|ticket| slot_key(tasks_dir, ticket)).collect();
    let pid = std::process::id();
    let left = |claim: &Reservation| claim.pid == pid && claim.key.starts_with(&folder) && !waiting.contains(&claim.key);
    // Read without the lock first: most passes have no claim to drop.
    if !read_ledger().first.iter().any(left) {
        return;
    }
    let Some(lock) = lock_ledger() else {
        return;
    };
    let mut ledger = read_ledger();
    let before = ledger.first.len();
    ledger.first.retain(|claim| !left(claim));
    if ledger.first.len() != before {
        save_ledger(&ledger);
    }
    let _ = lock.unlock();
}

/// The provider a job record ran on, also after a usage fallback or a
/// `--provider` that differs from its profile's (DEV-1357); for records
/// written before they saved it: its request's provider, its profile's, its
/// model's maker, else its runner.
pub(crate) fn record_provider(tasks_dir: Option<&Path>, job: &ActiveJob) -> String {
    if let Some(provider) = job.provider.as_deref().filter(|provider| !provider.is_empty()) {
        return provider.to_string();
    }
    crate::services::agent_job_service::recorded_provider(tasks_dir, job)
}

/// The jobs running on each provider on this machine, in every tasks folder,
/// with `own`: this process's jobs, also before they record themselves. A
/// job counts once. A job on an agent host counts against that host's
/// `max_jobs`, not here, and so does one back from its host until it claims
/// a slot on this machine (DEV-1101): `own` leaves out this process's host jobs.
fn running_jobs(own: &[OwnJob]) -> (HashMap<String, String>, HashSet<String>) {
    let mut jobs: HashMap<String, String> = own.iter().cloned().collect();
    let mut recorded = HashSet::new();
    let mut mac_waiting: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    for (tasks_dir, job, _) in crate::services::agent_active_jobs::list_all_still_running() {
        let key = tasks_dir.as_deref().map_or_else(|| format!("job:{}", job.job_id), |dir| slot_key(dir, &job.ticket_id));
        recorded.insert(key.clone());
        let waits = tasks_dir.as_deref().is_some_and(|dir| {
            mac_waiting.entry(dir.to_path_buf()).or_insert_with(|| crate::services::agent_active_jobs::mac_waiting(dir)).contains(&job.job_id)
        });
        if job.host.is_some() || waits {
            jobs.remove(&key);
            continue;
        }
        let provider = record_provider(tasks_dir.as_deref(), &job);
        jobs.entry(key).or_insert(provider);
    }
    (jobs, recorded)
}

/// The per-provider limit and the jobs it counts, for one queue pass.
/// [`ProviderSlots::admit`] holds the machine's ledger until it is dropped:
/// the slots it takes are saved, so the other tasks folders' workers count
/// them before the jobs record themselves.
#[derive(Debug)]
pub struct ProviderSlots {
    limit: usize,
    running: HashMap<String, usize>,
    /// Each provider's tickets with a `queue: first` claim (DEV-1243).
    claims: HashMap<String, Vec<String>>,
    /// The job asked about is `queue: first`: the claims don't count for it.
    first: bool,
    ledger: Option<(File, Ledger)>,
    changed: bool,
}

impl ProviderSlots {
    /// The slots as they are, for a preview: nothing is taken.
    pub fn read(tasks_dir: &Path, own: &[OwnJob]) -> Self {
        let limit = config(tasks_dir).max_parallel_jobs;
        if limit == 0 {
            return Self::new(0, HashMap::new());
        }
        let (mut jobs, _) = running_jobs(own);
        let ledger = read_ledger();
        let now = Timestamp::now();
        for reservation in live(ledger.reservations, &HashSet::new(), now) {
            jobs.entry(reservation.key).or_insert(reservation.provider);
        }
        let mut slots = Self::new(limit, count(jobs));
        slots.claims = claims_of(&live_claims(ledger.first, now));
        slots
    }

    /// The slots under the machine's ledger, to take some with
    /// [`ProviderSlots::reserve`]. Take no job registry lock while it is
    /// held: a server takes the ledger under its registry's.
    pub fn admit(tasks_dir: &Path, own: &[OwnJob]) -> Self {
        let limit = config(tasks_dir).max_parallel_jobs;
        let Some(lock) = lock_ledger() else {
            return Self::read(tasks_dir, own);
        };
        let (mut jobs, recorded) = if limit == 0 { Default::default() } else { running_jobs(own) };
        let mut ledger = read_ledger();
        let before = ledger.reservations.len();
        ledger.reservations = live(ledger.reservations, &recorded, Timestamp::now());
        for reservation in &ledger.reservations {
            jobs.entry(reservation.key.clone()).or_insert_with(|| reservation.provider.clone());
        }
        let claims_before = ledger.first.len();
        ledger.first = live_claims(std::mem::take(&mut ledger.first), Timestamp::now());
        let changed = ledger.reservations.len() != before || ledger.first.len() != claims_before;
        let claims = if limit == 0 { HashMap::new() } else { claims_of(&ledger.first) };
        Self { limit, running: count(jobs), claims, first: false, ledger: Some((lock, ledger)), changed }
    }

    /// The machine's ledger alone, for a saved usage hold's recheck
    /// ([`ProviderSlots::recheck_wait`]); it takes no slot.
    pub fn rechecks() -> Self {
        let ledger = lock_ledger().map(|lock| (lock, read_ledger()));
        Self { limit: 0, running: HashMap::new(), claims: HashMap::new(), first: false, ledger, changed: false }
    }

    /// When a held job may next try `provider` under a saved usage hold, if
    /// another tasks folder's job took the check that is due: `None` when
    /// it is free (or no ledger could be locked).
    pub fn recheck_wait(&self, provider: &str) -> Option<String> {
        let (_, ledger) = self.ledger.as_ref()?;
        let next = ledger.rechecks.get(provider)?;
        next.parse::<Timestamp>().is_ok_and(|at| at > Timestamp::now()).then(|| next.clone())
    }

    /// A held job takes the check on `provider`: the next one in any tasks
    /// folder is due [`USAGE_RECHECK`] later.
    pub fn claim_recheck(&mut self, provider: &str) {
        if let Some((_, ledger)) = self.ledger.as_mut()
            && let Ok(next) = Timestamp::now().checked_add(USAGE_RECHECK)
        {
            ledger.rechecks.insert(provider.to_string(), next.to_rfc3339());
            self.changed = true;
        }
    }

    fn new(limit: usize, running: HashMap<String, usize>) -> Self {
        Self { limit, running, claims: HashMap::new(), first: false, ledger: None, changed: false }
    }

    /// Ask for a job of a `queue: first` profile (`true`) or another one:
    /// the claims of waiting `first` entries count only for the others
    /// (DEV-1243).
    pub fn set_first(&mut self, first: bool) {
        self.first = first;
    }

    /// Keep `provider`'s next free slot for the ticket's `queue: first`
    /// entry, which waits for it (DEV-1243): renewed on each pass, it ends
    /// when the entry takes a slot, after [`CLAIM_TTL`] without renewal, or
    /// with the worker's process.
    pub fn claim_first(&mut self, tasks_dir: &Path, ticket_id: &str, provider: &str) {
        if self.limit == 0 || provider.is_empty() {
            return;
        }
        let Some((_, ledger)) = self.ledger.as_mut() else {
            return;
        };
        let key = slot_key(tasks_dir, ticket_id);
        ledger.first.retain(|claim| claim.key != key);
        ledger.first.push(Reservation { key, provider: provider.to_string(), pid: std::process::id(), at: Timestamp::now().to_string() });
        self.claims = claims_of(&ledger.first);
        self.changed = true;
    }

    /// Drop this process's claims for `tasks_dir`, before its queue pass
    /// claims again for the entries that still wait: the others started,
    /// left the queue or wait for something else now.
    pub fn drop_claims(&mut self, tasks_dir: &Path) {
        let Some((_, ledger)) = self.ledger.as_mut() else {
            return;
        };
        let folder = slot_key(tasks_dir, "");
        let pid = std::process::id();
        let before = ledger.first.len();
        ledger.first.retain(|claim| claim.pid != pid || !claim.key.starts_with(&folder));
        if ledger.first.len() != before {
            self.claims = claims_of(&ledger.first);
            self.changed = true;
        }
    }

    /// Whether the limit is on.
    pub fn limited(&self) -> bool {
        self.limit > 0
    }

    /// Why a job on `provider` waits, or `None` when it has a slot. A job
    /// whose provider is unknown has no limit.
    pub fn wait_reason(&self, provider: &str) -> Option<String> {
        self.running_at_limit(provider).map(|running| {
            format!("waiting for a free {provider} slot ({running} of agent.provider_gate.max_parallel_jobs {} running{})", self.limit, self.kept(provider))
        })
    }

    /// "no free slot (20 of ... running)" when `provider` has none, for a
    /// usage fallback's choice (DEV-1085).
    pub fn full(&self, provider: &str) -> Option<String> {
        self.running_at_limit(provider)
            .map(|running| format!("no free slot ({running} of agent.provider_gate.max_parallel_jobs {} running{})", self.limit, self.kept(provider)))
    }

    /// The claims a job not `first` waits behind, named (DEV-1243).
    fn kept(&self, provider: &str) -> String {
        match self.claims.get(provider).filter(|_| !self.first) {
            Some(tickets) if !tickets.is_empty() => format!("; the next kept for the queue: first job of {}", tickets.join(", ")),
            _ => String::new(),
        }
    }

    fn running_at_limit(&self, provider: &str) -> Option<usize> {
        let running = self.running.get(provider).copied().unwrap_or(0);
        let claimed = if self.first { 0 } else { self.claims.get(provider).map_or(0, Vec::len) };
        (self.limit > 0 && !provider.is_empty() && running + claimed >= self.limit).then_some(running)
    }

    /// Take a slot for a job on `provider` when one is free.
    pub fn take(&mut self, provider: &str) -> bool {
        if self.wait_reason(provider).is_some() {
            return false;
        }
        *self.running.entry(provider.to_string()).or_insert(0) += 1;
        true
    }

    /// Take a slot for the ticket's job on `provider` when one is free, in
    /// the ledger until its job records itself or ends.
    pub fn reserve(&mut self, tasks_dir: &Path, ticket_id: &str, provider: &str) -> bool {
        if !self.take(provider) {
            return false;
        }
        if let Some((_, ledger)) = self.ledger.as_mut()
            && self.limit > 0
            && !provider.is_empty()
        {
            let key = slot_key(tasks_dir, ticket_id);
            ledger.reservations.retain(|reservation| reservation.key != key);
            // A `queue: first` entry that takes its slot ends its claim.
            if ledger.first.iter().any(|claim| claim.key == key) {
                ledger.first.retain(|claim| claim.key != key);
                self.claims = claims_of(&ledger.first);
            }
            ledger.reservations.push(Reservation { key, provider: provider.to_string(), pid: std::process::id(), at: Timestamp::now().to_string() });
            self.changed = true;
        }
        true
    }
}

impl Drop for ProviderSlots {
    fn drop(&mut self) {
        if let Some((lock, ledger)) = self.ledger.take() {
            if self.changed {
                save_ledger(&ledger);
            }
            let _ = lock.unlock();
        }
    }
}

/// The reservations that still hold: their process runs, they are recent,
/// and their job has no record yet.
fn live(reservations: Vec<Reservation>, recorded: &HashSet<String>, now: Timestamp) -> Vec<Reservation> {
    reservations
        .into_iter()
        .filter(|reservation| {
            !recorded.contains(&reservation.key)
                && crate::services::agent_active_jobs::process_alive(reservation.pid)
                && reservation.at.parse::<Timestamp>().is_ok_and(|at| now.duration_since(at) < RESERVATION_TTL)
        })
        .collect()
}

/// The claims that still hold: their process runs and renewed them within
/// [`CLAIM_TTL`].
fn live_claims(claims: Vec<Reservation>, now: Timestamp) -> Vec<Reservation> {
    claims
        .into_iter()
        .filter(|claim| {
            crate::services::agent_active_jobs::process_alive(claim.pid) && claim.at.parse::<Timestamp>().is_ok_and(|at| now.duration_since(at) < CLAIM_TTL)
        })
        .collect()
}

/// Each provider's claimed tickets, by their ID alone.
fn claims_of(claims: &[Reservation]) -> HashMap<String, Vec<String>> {
    let mut by_provider: HashMap<String, Vec<String>> = HashMap::new();
    for claim in claims {
        let ticket = claim.key.rsplit('\n').next().unwrap_or(&claim.key).to_string();
        by_provider.entry(claim.provider.clone()).or_default().push(ticket);
    }
    by_provider
}

fn count(jobs: HashMap<String, String>) -> HashMap<String, usize> {
    let mut running = HashMap::new();
    for provider in jobs.into_values().filter(|provider| !provider.is_empty()) {
        *running.entry(provider).or_insert(0) += 1;
    }
    running
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pct(percent: u8) -> Reserve {
        Reserve { percent, window: SignedDuration::ZERO }
    }

    fn reading(provider: &str, window: &str, used: Option<f64>, resets_at: &str, read_at: &str) -> UsageReading {
        UsageReading {
            provider: provider.into(),
            account: None,
            window: Some(window.into()),
            status: "allowed_warning".into(),
            used_percent: used,
            resets_at: Some(resets_at.into()),
            read_at: read_at.into(),
            job_id: None,
        }
    }

    fn hold(provider: &str, since: &str, limit: Option<HoldLimit>) -> QueuePause {
        QueuePause {
            reason: PauseReason::Usage,
            provider: Some(provider.into()),
            message: format!("{provider} usage hold"),
            since: since.into(),
            next_try_at: "2026-12-08T21:15:00Z".into(),
            job_id: String::new(),
            ticket_id: String::new(),
            trying: None,
            gate: false,
            start_failed: false,
            recheck_at: None,
            limit,
            limit_read: true,
            function: None,
        }
    }

    /// DEV-987 review: a hold remembers the reading it waits for, so a newer
    /// reading for that account and window lifts it after it replaced that
    /// reading, and one for another window or account does not.
    #[test]
    fn a_newer_reading_for_the_held_window_lifts_the_hold() {
        let now: Timestamp = "2026-12-02T06:00:00Z".parse().unwrap();
        let over = reading("codex", "seven_day", Some(92.0), "2026-12-08T21:15:00Z", "2026-12-01T21:15:00Z");
        let limit = limit_of(std::slice::from_ref(&over), "codex", pct(90), now);
        assert_eq!(limit, Some(HoldLimit { account: None, window: Some("seven_day".into()), read_at: "2026-12-01T21:15:00Z".into() }));
        let pauses = [hold("codex", "2026-12-01T21:16:00Z", limit), hold("claude", "2026-12-01T21:15:00Z", None)];
        let room = |window: &str, read_at: &str| reading("codex", window, Some(3.0), "2026-12-09T05:50:00Z", read_at);

        // Codex was reset early: the seven_day reading at 4% replaced the 92%.
        assert_eq!(lifted_from(&[room("seven_day", "2026-12-02T05:50:00Z")], &pauses, pct(90), now), HashSet::from(["codex".to_string()]));
        // Within the margin of the hold: may still be the job that ran into it.
        assert!(lifted_from(&[room("seven_day", "2026-12-01T21:17:00Z")], &pauses, pct(90), now).is_empty());
        // Another window has room; the held one is still over.
        assert!(lifted_from(&[room("five_hour", "2026-12-02T05:50:00Z"), over.clone()], &pauses, pct(90), now).is_empty());
        // Another account's reading proves nothing for this one.
        let other = UsageReading { account: Some("/Users/x/.codex-work".into()), ..room("seven_day", "2026-12-02T05:50:00Z") };
        assert!(lifted_from(&[other, over.clone()], &pauses, pct(90), now).is_empty());
        // A later reading at the limit holds again.
        let mut rejected = reading("codex", "five_hour", None, "2026-12-02T09:00:00Z", "2026-12-02T05:55:00Z");
        rejected.status = "rejected".into();
        assert!(lifted_from(&[room("seven_day", "2026-12-02T05:50:00Z"), rejected], &pauses, pct(90), now).is_empty());
        // At or over the threshold has no room.
        let full = reading("codex", "seven_day", Some(95.0), "2026-12-09T05:50:00Z", "2026-12-02T05:50:00Z");
        assert!(lifted_from(&[full], &pauses, pct(90), now).is_empty());
    }

    /// A limit that named no window (a paused job's rejection) lifts on any
    /// window of its account with room.
    #[test]
    fn a_limit_without_a_window_lifts_on_any_window_with_room() {
        let now: Timestamp = "2026-12-02T06:00:00Z".parse().unwrap();
        let limit = HoldLimit { account: None, window: None, read_at: "2026-12-01T21:15:00Z".into() };
        let pauses = [hold("codex", "2026-12-01T21:15:00Z", Some(limit))];
        let readings = [reading("codex", "five_hour", Some(3.0), "2026-12-02T10:00:00Z", "2026-12-02T05:50:00Z")];
        assert_eq!(lifted_from(&readings, &pauses, pct(90), now), HashSet::from(["codex".to_string()]));
    }

    /// DEV-987 review #17: a hold saved before holds kept their limit lifts
    /// on its window's newer reading with room, from the reading at the limit
    /// it began on.
    #[test]
    fn dev987_a_hold_saved_without_its_limit_lifts_when_its_window_recovers() {
        let now: Timestamp = "2026-12-02T06:00:00Z".parse().unwrap();
        let mut rejected = reading("codex", "seven_day", None, "2026-12-08T21:15:00Z", "2026-12-01T21:15:00Z");
        rejected.status = "rejected".into();
        let legacy: QueuePause = serde_json::from_value(serde_json::json!({
            "reason": "usage",
            "provider": "codex",
            "message": "codex usage limit",
            "since": "2026-12-01T21:15:30Z",
            "next_try_at": "2026-12-08T21:15:00Z",
        }))
        .unwrap();
        assert_eq!(legacy.limit, None);
        let room = reading("codex", "seven_day", Some(4.0), "2026-12-09T05:50:00Z", "2026-12-02T05:50:00Z");
        let lifted = lifted_from(&[rejected.clone(), room.clone()], std::slice::from_ref(&legacy), pct(90), now);
        assert_eq!(lifted, HashSet::from(["codex".to_string()]));
        // Another window's room proves nothing for the held one.
        let five_hour = reading("codex", "five_hour", Some(4.0), "2026-12-02T10:00:00Z", "2026-12-02T05:50:00Z");
        assert!(lifted_from(&[rejected, five_hour], std::slice::from_ref(&legacy), pct(90), now).is_empty());
        // A reading at the limit from after the hold began isn't the one it began on.
        let late = reading("codex", "seven_day", Some(95.0), "2026-12-08T21:15:00Z", "2026-12-01T23:00:00Z");
        assert!(lifted_from(&[late, room], std::slice::from_ref(&legacy), pct(90), now).is_empty());
    }

    /// DEV-1203: a rejection without a reset time stops blocking a legacy
    /// hold's lift once it is stale; fresh, it still holds.
    #[test]
    fn dev1203_a_stale_rejection_without_a_reset_lets_a_legacy_hold_lift() {
        let now: Timestamp = "2026-12-02T06:00:00Z".parse().unwrap();
        let rejected = |read_at: &str| UsageReading { status: "rejected".into(), window: None, resets_at: None, ..reading("codex", "x", None, "-", read_at) };
        let legacy: QueuePause = serde_json::from_value(serde_json::json!({
            "reason": "usage", "provider": "codex", "message": "codex usage limit",
            "since": "2026-12-01T21:15:30Z", "next_try_at": "2026-12-08T21:15:00Z",
        }))
        .unwrap();
        let room = reading("codex", "five_hour", Some(4.0), "2026-12-02T10:00:00Z", "2026-12-02T05:50:00Z");
        let stale = rejected("2026-12-01T21:15:00Z");
        assert_eq!(limit_of(std::slice::from_ref(&stale), "codex", pct(90), now), None);
        assert_eq!(lifted_from(&[stale, room.clone()], std::slice::from_ref(&legacy), pct(90), now), HashSet::from(["codex".to_string()]));
        // Read an hour ago, it is still the limit: no lift.
        let fresh = rejected("2026-12-02T05:00:00Z");
        assert!(limit_of(std::slice::from_ref(&fresh), "codex", pct(90), now).is_some());
        assert!(lifted_from(&[fresh, room], std::slice::from_ref(&legacy), pct(90), now).is_empty());
    }

    #[test]
    fn an_operators_hold_without_a_limit_reading_stays() {
        let now: Timestamp = "2026-12-02T06:00:00Z".parse().unwrap();
        let readings = [reading("claude", "seven_day", Some(60.0), "2026-12-08T16:00:00Z", "2026-12-02T05:50:00Z")];
        assert_eq!(limit_of(&readings, "claude", pct(90), now), None);
        assert!(lifted_from(&readings, &[hold("claude", "2026-12-02T04:00:00Z", None)], pct(90), now).is_empty());
    }

    #[test]
    fn a_fresh_reading_over_the_threshold_holds_its_provider_until_the_reset() {
        let now: Timestamp = "2026-12-01T21:00:00Z".parse().unwrap();
        let readings = [
            reading("codex", "five_hour", Some(40.0), "2026-12-01T23:00:00Z", "2026-12-01T20:55:00Z"),
            reading("codex", "seven_day", Some(92.0), "2026-12-08T19:23:00Z", "2026-12-01T20:55:00Z"),
            reading("claude", "seven_day", Some(28.0), "2026-12-08T16:00:00Z", "2026-12-01T20:55:00Z"),
        ];
        let holds = holds_from(&readings, pct(90), now);
        assert_eq!(holds.len(), 1, "{holds:?}");
        assert_eq!((holds[0].provider.as_deref(), holds[0].next_try_at.as_str()), (Some("codex"), "2026-12-08T19:23:00+00:00"));
        assert!(holds[0].waits_for().contains("codex used 92% of its seven_day window (agent.provider_gate.max_used_percent 90)"), "{}", holds[0].waits_for());
        // At the threshold holds; under it doesn't.
        assert_eq!(holds_from(&readings, pct(92), now).len(), 1);
        assert!(holds_from(&readings, pct(93), now).is_empty());
    }

    /// DEV-1403: within `reserve_window_hours` of its reset, a window
    /// keeps no reserve: only 100% or a rejection holds the provider.
    #[test]
    fn dev1403_a_window_resetting_within_the_reserve_window_keeps_no_reserve() {
        let now: Timestamp = "2026-12-14T16:00:00Z".parse().unwrap();
        let reserve = Reserve { percent: 95, window: SignedDuration::from_hours(24) };
        let claude = |used: f64, resets_at: &str| reading("claude", "seven_day", Some(used), resets_at, "2026-12-14T15:55:00Z");
        // Exactly 24 hours to the reset: inside the window, no hold.
        assert!(holds_from(&[claude(96.0, "2026-12-15T16:00:00Z")], reserve, now).is_empty());
        // A second more than 24 hours: the reserve holds.
        assert_eq!(holds_from(&[claude(96.0, "2026-12-15T16:00:01Z")], reserve, now).len(), 1);
        // 100% holds whatever the reset.
        assert_eq!(holds_from(&[claude(100.0, "2026-12-14T17:00:00Z")], reserve, now).len(), 1);
        // 0 hours: today's behaviour, the reserve always holds.
        assert_eq!(holds_from(&[claude(96.0, "2026-12-14T17:00:00Z")], pct(95), now).len(), 1);
        // A rejection stays the limit; a reading without a reset keeps the reserve.
        let rejected = UsageReading { status: "rejected".into(), ..claude(96.0, "2026-12-14T17:00:00Z") };
        assert!(limit_of(std::slice::from_ref(&rejected), "claude", reserve, now).is_some());
        let no_reset = UsageReading { resets_at: None, ..claude(96.0, "-") };
        assert!(limit_of(std::slice::from_ref(&no_reset), "claude", reserve, now).is_some());
        assert!(limit_of(&[claude(96.0, "2026-12-15T16:00:00Z")], "claude", reserve, now).is_none());

        // A saved hold lifts once the held window's reset comes within the window.
        let limit = HoldLimit { account: None, window: Some("seven_day".into()), read_at: "2026-12-13T10:00:00Z".into() };
        let pauses = [hold("claude", "2026-12-13T10:00:00Z", Some(limit))];
        assert_eq!(lifted_from(&[claude(97.0, "2026-12-15T16:00:00Z")], &pauses, reserve, now), HashSet::from(["claude".to_string()]));
        assert!(lifted_from(&[claude(97.0, "2026-12-15T16:00:01Z")], &pauses, reserve, now).is_empty());
        assert!(lifted_from(&[claude(100.0, "2026-12-14T17:00:00Z")], &pauses, reserve, now).is_empty());
    }

    #[test]
    fn a_rejected_past_or_stale_reading_holds_nothing() {
        let now: Timestamp = "2026-12-01T21:00:00Z".parse().unwrap();
        // A paused job's reading has no percent: a hand reset would else wait a week.
        let rejected = UsageReading { status: "rejected".into(), ..reading("codex", "seven_day", None, "2026-12-08T19:23:00Z", "2026-12-01T20:55:00Z") };
        assert!(holds_from(&[rejected], pct(90), now).is_empty());
        // The window reset already.
        assert!(holds_from(&[reading("codex", "five_hour", Some(99.0), "2026-12-01T20:00:00Z", "2026-12-01T19:00:00Z")], pct(90), now).is_empty());
        // Read more than six hours ago.
        assert!(holds_from(&[reading("codex", "seven_day", Some(99.0), "2026-12-08T19:23:00Z", "2026-12-01T14:00:00Z")], pct(90), now).is_empty());
    }

    #[test]
    fn a_provider_takes_slots_up_to_its_limit() {
        let mut slots = ProviderSlots::new(3, HashMap::from([("codex".to_string(), 1)]));
        assert!(slots.take("codex") && slots.take("codex"));
        assert!(!slots.take("codex"));
        assert_eq!(slots.wait_reason("codex").as_deref(), Some("waiting for a free codex slot (3 of agent.provider_gate.max_parallel_jobs 3 running)"));
        assert!(slots.take("claude"), "another provider has its own slots");
        assert!(slots.take(""), "an unknown provider has no limit");
        let mut off = ProviderSlots::new(0, HashMap::from([("codex".to_string(), 9)]));
        assert!(off.take("codex"), "0 turns the limit off");
    }

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn probe(ticket: &str) -> Probe {
        Probe { folder: "/work/.tasks".into(), ticket: ticket.into() }
    }

    /// DEV-1382: failures count within the window; the `failures`th holds
    /// the provider for `hold` minutes, probe allowed after half of it.
    #[test]
    fn the_nth_failure_within_the_window_holds_the_provider() {
        let config = AgentProviderHealthConfig::default();
        assert_eq!((config.failures, config.window, config.hold), (3, 30, 60));
        let (health, until) = fail(None, &config, "claude", &probe("A-1"), "overloaded", at("2026-12-13T10:00:00Z"));
        assert!(until.is_none());
        // 31 minutes later the first failure no longer counts.
        let (health, until) = fail(health, &config, "claude", &probe("A-2"), "overloaded", at("2026-12-13T10:31:00Z"));
        assert!(until.is_none());
        let (health, until) = fail(health, &config, "claude", &probe("A-3"), "overloaded", at("2026-12-13T10:40:00Z"));
        assert!(until.is_none(), "two within the window");
        let (health, until) = fail(health, &config, "claude", &probe("A-4"), "transport", at("2026-12-13T10:50:00Z"));
        assert_eq!(until, Some(at("2026-12-13T11:50:00Z")));
        let health = health.unwrap();
        assert!(health.failures.is_empty());
        assert_eq!(health.message, "transport");
        let hold = health.hold.unwrap();
        assert_eq!((hold.minutes, hold.probe_at.as_str()), (60, "2026-12-13T11:20:00+00:00"));
    }

    /// DEV-1382: during a hold another job's failure only updates the
    /// message; the probe's failure holds again for twice as long, up to
    /// 6 hours.
    #[test]
    fn a_failed_probe_doubles_the_hold_up_to_six_hours() {
        let config = AgentProviderHealthConfig { failures: 1, ..AgentProviderHealthConfig::default() };
        let now = at("2026-12-13T10:00:00Z");
        let (health, _) = fail(None, &config, "claude", &probe("A-1"), "first", now);
        let (health, until) = fail(health, &config, "claude", &probe("A-2"), "second", at("2026-12-13T10:10:00Z"));
        assert!(until.is_none());
        let mut health = health.unwrap();
        assert_eq!((health.message.as_str(), health.hold.as_ref().unwrap().minutes), ("second", 60));
        let mut minutes = Vec::new();
        for _ in 0..4 {
            health.hold.as_mut().unwrap().probe = Some(probe("A-9"));
            let (next, until) = fail(Some(health), &config, "claude", &probe("A-9"), "probe", now);
            health = next.unwrap();
            let hold = health.hold.as_ref().unwrap();
            assert_eq!(until, Some(plus(now, hold.minutes)));
            assert!(hold.probe.is_none(), "the next probe is claimed anew");
            minutes.push(hold.minutes);
        }
        assert_eq!(minutes, [120, 240, 360, 360]);
    }

    /// DEV-1382: a hold whose probe belongs to another tasks folder offers
    /// no try here; an expired hold or an unreadable record holds nothing.
    #[test]
    fn health_holds_show_only_active_holds_and_their_own_probe() {
        let dir = tempfile::tempdir().unwrap();
        let config = AgentProviderHealthConfig { failures: 1, ..AgentProviderHealthConfig::default() };
        let now = at("2026-12-13T10:00:00Z");
        let (claude, _) = fail(None, &config, "claude", &probe("A-1"), "down", now);
        let mut claude = claude.unwrap();
        claude.hold.as_mut().unwrap().probe = Some(Probe { folder: "/other/.tasks".into(), ticket: "B-1".into() });
        let (codex, _) = fail(None, &config, "codex", &probe("A-1"), "down", at("2026-12-13T08:00:00Z"));
        std::fs::write(health_file(dir.path(), "claude"), serde_json::to_vec(&claude).unwrap()).unwrap();
        std::fs::write(health_file(dir.path(), "codex"), serde_json::to_vec(&codex.unwrap()).unwrap()).unwrap();
        std::fs::write(health_file(dir.path(), "cursor"), "{not json").unwrap();
        std::fs::write(dir.path().join(".lock"), "").unwrap();

        let holds = health_holds(dir.path(), "/work/.tasks", at("2026-12-13T10:30:00Z"));
        assert_eq!(holds.len(), 1, "{holds:?}");
        assert_eq!(holds[0].provider.as_deref(), Some("claude"));
        assert_eq!(holds[0].message, "failing: down");
        assert!(holds[0].start_failed && holds[0].gate);
        assert!(holds[0].trying.is_none() && holds[0].recheck_at.is_none(), "the other folder's probe");
        let holds = health_holds(dir.path(), "/other/.tasks", at("2026-12-13T10:30:00Z"));
        assert_eq!(holds[0].trying.as_deref(), Some("B-1"));
        assert!(holds[0].recheck_at.is_some());
    }
}
