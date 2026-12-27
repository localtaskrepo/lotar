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

use crate::api_types::StatusProvider;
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
use crate::utils::time::Rfc3339;

#[cfg(feature = "machine")]
mod usage;
#[cfg(feature = "machine")]
pub use usage::{hold_limit, lifted_providers};

/// The tasks folder's `agent.provider_gate`; the defaults when its config
/// can't be read.
pub fn config(tasks_dir: &Path) -> AgentProviderGateConfig {
    ConfigManager::new_manager_with_tasks_dir_readonly(tasks_dir)
        .map(|config| config.get_resolved_config().agent().agent_provider_gate.clone())
        .unwrap_or_default()
}

/// The usage holds the newest readings call for, one per provider (with
/// feature `machine`). A usage file that can't be read holds nothing.
/// Also the holds of providers whose jobs failed to start or failed fast
/// ([`record_failure`]).
pub fn usage_holds(tasks_dir: &Path) -> Vec<QueuePause> {
    let now = Timestamp::now();
    #[cfg(feature = "machine")]
    let mut holds = usage::holds(tasks_dir, now);
    #[cfg(not(feature = "machine"))]
    let mut holds = Vec::new();
    if health_config(tasks_dir).failures > 0 {
        holds.extend(health_holds(&health_dir(), &folder(tasks_dir), now));
    }
    holds
}

/// Without feature `machine` no usage reading names a provider's limit.
#[cfg(not(feature = "machine"))]
pub fn hold_limit(_tasks_dir: &Path, _provider: &str) -> Option<HoldLimit> {
    None
}

/// Without feature `machine` only an operator lifts a usage hold, or its
/// deadline.
#[cfg(not(feature = "machine"))]
pub fn lifted_providers(_tasks_dir: &Path, _pauses: &[QueuePause]) -> HashSet<String> {
    HashSet::new()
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

/// Each provider with counted jobs, recent failures or a failure hold on this
/// machine, by name, for the status feed (DEV-1595). Counted as
/// [`ProviderSlots::read`] does, also while `max_parallel_jobs` is off.
pub fn providers(tasks_dir: &Path, own: &[OwnJob]) -> Vec<StatusProvider> {
    let health = health_config(tasks_dir);
    let records = if health.failures > 0 { health_records(&health_dir()) } else { Vec::new() };
    provider_list(count(counted_jobs(own, read_ledger().reservations, Timestamp::now())), records, health.window, Timestamp::now())
}

fn provider_list(running: HashMap<String, usize>, records: Vec<Health>, window: u64, now: Timestamp) -> Vec<StatusProvider> {
    let named = |provider: &str| StatusProvider { provider: provider.to_string(), ..StatusProvider::default() };
    let mut list: BTreeMap<String, StatusProvider> = BTreeMap::new();
    for (provider, jobs) in running {
        list.entry(provider.clone()).or_insert_with(|| named(&provider)).running = jobs;
    }
    for health in records {
        let failures = recent(&health.failures, window, now).count();
        let held_until = health.hold.map(|hold| hold.until).filter(|until| until.parse::<Timestamp>().is_ok_and(|until| until > now));
        if failures > 0 || held_until.is_some() {
            let entry = list.entry(health.provider.clone()).or_insert_with(|| named(&health.provider));
            entry.failures = failures;
            entry.held_until = held_until;
        }
    }
    list.into_values().collect()
}

/// The failures within the last `window` minutes.
fn recent(failures: &[String], window: u64, now: Timestamp) -> impl Iterator<Item = &String> {
    let since = now.checked_sub(SignedDuration::from_mins(i64::try_from(window).unwrap_or(i64::MAX))).unwrap_or(Timestamp::MIN);
    failures.iter().filter(move |at| at.parse::<Timestamp>().is_ok_and(|at| at > since))
}

/// The records of every provider in `dir`; an unreadable one is left out.
fn health_records(dir: &Path) -> Vec<Health> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries.filter_map(|entry| std::fs::read(entry.ok()?.path()).ok()).filter_map(|json| serde_json::from_slice(&json).ok()).collect()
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
    health.failures = recent(&health.failures, config.window, now).cloned().collect();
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
    let mut holds: Vec<QueuePause> = health_records(dir)
        .into_iter()
        .filter_map(|health| {
            let hold = health.hold?;
            hold.until.parse::<Timestamp>().ok().filter(|until| *until > now)?;
            let theirs = hold.probe.as_ref().is_some_and(|probe| probe.folder != folder);
            Some(QueuePause {
                reason: PauseReason::Usage,
                provider: Some(health.provider.clone()),
                runner: None,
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
    /// The claim of an entry moved first on this machine (DEV-2143), which
    /// `queue: first` jobs wait behind too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    machine: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Ledger {
    #[serde(default)]
    reservations: Vec<Reservation>,
    /// When a held job may next try each provider under a saved usage hold,
    /// in any tasks folder: one check per provider at a time (DEV-987).
    #[serde(default)]
    rechecks: BTreeMap<String, String>,
    /// The next free slot of a provider, kept for an entry that waits for it:
    /// one of a `queue: first` profile (DEV-1243) or moved first on this
    /// machine (DEV-2143). The jobs ranked below it in every tasks folder
    /// count each claim as a running job.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    first: Vec<Reservation>,
    /// The next places under the load supervisor's allowance, kept the same
    /// way whatever the provider, which is empty here (DEV-2143).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    places: Vec<Reservation>,
}

impl Ledger {
    /// Drop the claims `ends` picks: whether there were any.
    fn drop_claims(&mut self, ends: impl Fn(&Reservation) -> bool) -> bool {
        let before = self.first.len() + self.places.len();
        self.first.retain(|claim| !ends(claim));
        self.places.retain(|claim| !ends(claim));
        self.first.len() + self.places.len() != before
    }
}

/// How long such a claim holds unless its worker renews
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

/// Drop this process's claims for `tasks_dir` whose ticket
/// no longer waits in its queue (DEV-1247): a pass that doesn't look at the
/// queue (it is empty, or this machine's slots are locked) doesn't make them
/// again, and they would hold a slot until [`CLAIM_TTL`].
pub fn drop_left_claims<'a>(tasks_dir: &Path, waiting: impl IntoIterator<Item = &'a str>) {
    let folder = slot_key(tasks_dir, "");
    let waiting: HashSet<String> = waiting.into_iter().map(|ticket| slot_key(tasks_dir, ticket)).collect();
    let pid = std::process::id();
    let left = |claim: &Reservation| claim.pid == pid && claim.key.starts_with(&folder) && !waiting.contains(&claim.key);
    // Read without the lock first: most passes have no claim to drop.
    let ledger = read_ledger();
    if !ledger.first.iter().chain(&ledger.places).any(left) {
        return;
    }
    let Some(lock) = lock_ledger() else {
        return;
    };
    let mut ledger = read_ledger();
    if ledger.drop_claims(left) {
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

/// The running jobs and those that took a slot without recording themselves yet.
fn counted_jobs(own: &[OwnJob], reservations: Vec<Reservation>, now: Timestamp) -> HashMap<String, String> {
    let (mut jobs, _) = running_jobs(own);
    for reservation in live(reservations, &HashSet::new(), now) {
        jobs.entry(reservation.key).or_insert(reservation.provider);
    }
    jobs
}

/// Who takes the next free place on the machine: a claim counts only for
/// the jobs ranked below it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum QueueRank {
    #[default]
    Normal,
    /// Of a `queue: first` profile (DEV-1243).
    First,
    /// Moved first on this machine (DEV-2143).
    Machine,
}

/// A free place kept for the ticket's waiting entry: the jobs ranked below
/// it count it as taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptPlace {
    ticket: String,
    rank: QueueRank,
}

impl From<&Reservation> for KeptPlace {
    fn from(claim: &Reservation) -> Self {
        Self {
            ticket: claim.key.rsplit('\n').next().unwrap_or(&claim.key).to_string(),
            rank: if claim.machine { QueueRank::Machine } else { QueueRank::First },
        }
    }
}

/// The places kept from a job of `rank`: how many, and the end of its wait
/// reason that names them (empty for none).
pub fn kept_from(places: &[KeptPlace], rank: QueueRank) -> (usize, String) {
    let of = |kept: QueueRank| places.iter().filter(|place| place.rank == kept && kept > rank).map(|place| place.ticket.as_str()).collect::<Vec<_>>();
    let (machine, first) = (of(QueueRank::Machine), of(QueueRank::First));
    let mut kept = Vec::new();
    if !machine.is_empty() {
        kept.push(format!("the job of {}, moved first on this machine", machine.join(", ")));
    }
    if !first.is_empty() {
        kept.push(format!("the queue: first job of {}", first.join(", ")));
    }
    let text = if kept.is_empty() { String::new() } else { format!("; the next kept for {}", kept.join(" and ")) };
    (machine.len() + first.len(), text)
}

/// The places under the load supervisor's allowance kept now, read without
/// the ledger's lock, which the caller may hold (DEV-2143).
pub fn kept_places() -> Vec<KeptPlace> {
    live_claims(read_ledger().places, Timestamp::now()).iter().map(KeptPlace::from).collect()
}

/// The per-provider limit and the jobs it counts, for one queue pass.
/// [`ProviderSlots::admit`] holds the machine's ledger until it is dropped:
/// the slots it takes are saved, so the other tasks folders' workers count
/// them before the jobs record themselves.
#[derive(Debug)]
pub struct ProviderSlots {
    limit: usize,
    running: HashMap<String, usize>,
    /// Each provider's kept slots (DEV-1243).
    claims: HashMap<String, Vec<KeptPlace>>,
    /// The job asked about: only the claims ranked over it count.
    rank: QueueRank,
    /// The machine's ledger with its lock; without one, a copy whose changes
    /// aren't saved.
    ledger: Option<(Option<File>, Ledger)>,
    changed: bool,
}

impl ProviderSlots {
    /// The slots as they are, for a preview: nothing is taken.
    pub fn read(tasks_dir: &Path, own: &[OwnJob]) -> Self {
        let limit = config(tasks_dir).max_parallel_jobs;
        let mut ledger = read_ledger();
        let now = Timestamp::now();
        ledger.drop_claims(|claim| !claim_holds(claim, now));
        let mut slots = Self::new(limit, HashMap::new());
        if limit > 0 {
            slots.running = count(counted_jobs(own, std::mem::take(&mut ledger.reservations), now));
            slots.claims = claims_of(&ledger.first);
        }
        slots.ledger = Some((None, ledger));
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
        let now = Timestamp::now();
        let ended = ledger.drop_claims(|claim| !claim_holds(claim, now));
        let changed = ledger.reservations.len() != before || ended;
        let claims = if limit == 0 { HashMap::new() } else { claims_of(&ledger.first) };
        Self { limit, running: count(jobs), claims, rank: QueueRank::Normal, ledger: Some((Some(lock), ledger)), changed }
    }

    /// The machine's ledger alone, for a saved usage hold's recheck
    /// ([`ProviderSlots::recheck_wait`]); it takes no slot.
    pub fn rechecks() -> Self {
        let ledger = lock_ledger().map(|lock| (Some(lock), read_ledger()));
        Self { limit: 0, running: HashMap::new(), claims: HashMap::new(), rank: QueueRank::Normal, ledger, changed: false }
    }

    /// When a held job may next try `provider` under a saved usage hold, if
    /// another tasks folder's job took the check that is due: `None` when
    /// it is free (or no ledger could be locked).
    pub fn recheck_wait(&self, provider: &str) -> Option<String> {
        let (Some(_), ledger) = self.ledger.as_ref()? else {
            return None;
        };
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
        Self { limit, running, claims: HashMap::new(), rank: QueueRank::Normal, ledger: None, changed: false }
    }

    /// Ask for a job of this rank: the claims of waiting entries count only
    /// for the jobs ranked below them (DEV-1243, DEV-2143).
    pub fn set_rank(&mut self, rank: QueueRank) {
        self.rank = rank;
    }

    /// Keep the next free places the ticket's entry of the asked rank waits
    /// for: `provider`'s slot when that is full (DEV-1243), and one under
    /// the load supervisor's allowance when that is used up (`place`,
    /// DEV-2143). Renewed on each pass, they end when the entry takes a
    /// slot, after [`CLAIM_TTL`] without renewal, or with the worker's process.
    pub fn claim_next(&mut self, tasks_dir: &Path, ticket_id: &str, provider: Option<&str>, place: bool) {
        let limited = self.limit > 0;
        let Some((_, ledger)) = self.ledger.as_mut().filter(|_| self.rank > QueueRank::Normal) else {
            return;
        };
        let key = slot_key(tasks_dir, ticket_id);
        let pid = std::process::id();
        ledger.drop_claims(|claim| claim.key == key && claim.pid != pid);
        // One place of each kind per ticket, as one of its entries runs at a
        // time; it keeps the rank of the strongest of them.
        let claim = |claims: &mut Vec<Reservation>, provider: &str| {
            let same = |claim: &Reservation| claim.key == key && claim.provider == provider;
            let machine = self.rank == QueueRank::Machine || claims.iter().any(|claim| same(claim) && claim.machine);
            claims.retain(|claim| !same(claim));
            claims.push(Reservation { key: key.clone(), provider: provider.to_string(), pid, at: Timestamp::now().to_string(), machine });
        };
        if let Some(provider) = provider.filter(|provider| limited && !provider.is_empty()) {
            claim(&mut ledger.first, provider);
        }
        if place {
            claim(&mut ledger.places, "");
        }
        self.claims = claims_of(&ledger.first);
        self.changed = true;
    }

    /// The places under the load supervisor's allowance kept now, with the
    /// claims this pass dropped and made (DEV-2143).
    pub fn kept_places(&self) -> Vec<KeptPlace> {
        self.ledger.as_ref().map_or_else(kept_places, |(_, ledger)| ledger.places.iter().map(KeptPlace::from).collect())
    }

    /// Drop this process's claims for `tasks_dir`, before its queue pass
    /// claims again for the entries that still wait: the others started,
    /// left the queue or wait for something else now. A preview, which may
    /// run in another process than the worker, drops the folder's claims of
    /// any process (DEV-2152).
    pub fn drop_claims(&mut self, tasks_dir: &Path) {
        let Some((lock, ledger)) = self.ledger.as_mut() else {
            return;
        };
        let preview = lock.is_none();
        let folder = slot_key(tasks_dir, "");
        let pid = std::process::id();
        if ledger.drop_claims(|claim| (preview || claim.pid == pid) && claim.key.starts_with(&folder)) {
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

    /// The claims the asked job waits behind, named (DEV-1243).
    fn kept(&self, provider: &str) -> String {
        self.kept_slots(provider).1
    }

    fn kept_slots(&self, provider: &str) -> (usize, String) {
        self.claims.get(provider).map_or_else(Default::default, |places| kept_from(places, self.rank))
    }

    fn running_at_limit(&self, provider: &str) -> Option<usize> {
        let running = self.running.get(provider).copied().unwrap_or(0);
        let (claimed, _) = self.kept_slots(provider);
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
            // An entry that takes its slot ends its claims.
            if ledger.drop_claims(|claim| claim.key == key) {
                self.claims = claims_of(&ledger.first);
            }
            ledger.reservations.push(Reservation {
                key,
                provider: provider.to_string(),
                pid: std::process::id(),
                at: Timestamp::now().to_string(),
                machine: false,
            });
            self.changed = true;
        }
        true
    }
}

impl Drop for ProviderSlots {
    fn drop(&mut self) {
        if let Some((Some(lock), ledger)) = self.ledger.take() {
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
    claims.into_iter().filter(|claim| claim_holds(claim, now)).collect()
}

fn claim_holds(claim: &Reservation, now: Timestamp) -> bool {
    crate::services::agent_active_jobs::process_alive(claim.pid) && claim.at.parse::<Timestamp>().is_ok_and(|at| now.duration_since(at) < CLAIM_TTL)
}

/// Each provider's claimed slots.
fn claims_of(claims: &[Reservation]) -> HashMap<String, Vec<KeptPlace>> {
    let mut by_provider: HashMap<String, Vec<KeptPlace>> = HashMap::new();
    for claim in claims {
        by_provider.entry(claim.provider.clone()).or_default().push(claim.into());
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

    #[test]
    fn the_status_feed_lists_running_failing_and_held_providers() {
        let now = at("2026-12-13T10:00:00Z");
        let failures = vec!["2026-12-13T09:10:00Z".to_string(), "2026-12-13T09:50:00Z".to_string()];
        let failing = Health { provider: "codex".into(), failures, ..Health::default() };
        let held = Health { provider: "claude".into(), hold: Some(new_hold(now, 60)), ..Health::default() };
        let ended = Health { provider: "cursor".into(), hold: Some(new_hold(at("2026-12-13T08:00:00Z"), 60)), ..Health::default() };
        let list = provider_list(HashMap::from([("claude".to_string(), 2)]), vec![failing, held, ended], 30, now);
        assert_eq!(
            list,
            [
                StatusProvider { provider: "claude".into(), running: 2, failures: 0, held_until: Some(plus(now, 60).to_rfc3339()) },
                StatusProvider { provider: "codex".into(), running: 0, failures: 1, held_until: None },
            ],
            "a failure outside the window and an ended hold don't show"
        );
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
