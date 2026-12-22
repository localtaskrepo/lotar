//! The agent queue starts no new job in a job worktree while the disk is
//! nearly full (DEV-837): free space on the job worktrees' volume, or on the
//! build root's when set and fuller (DEV-1260), is under
//! `agent.disk_gate.min_free_gb`.
//!
//! Under the floor, or under `agent.disk_gate.clean_below_gb` when that is
//! higher (DEV-1083), the queue worker first deletes the build root folders
//! of worktrees that are gone (DEV-1236), then removes the cargo build
//! profiles of idle job worktrees, oldest first, until there is room again
//! ([`clean`]), then, still short, the `incremental` caches of the other
//! job worktrees with no running job (DEV-1131). It never removes a worktree or anything but build output,
//! and it runs outside the job registry's lock: [`check`] only reads free
//! space.
//!
//! The last reading, the hold it found and the last cleanup are kept next to
//! the queue file, as the memory gate's are, so the queue worker, `lotar
//! serve` and `lotar agent queue` in another process see the same hold, and
//! `lotar serve` logs it ([`HoldLog`]).

use crate::config::AgentConfigExt;
use crate::config::types::{AgentDiskGateConfig, ResolvedConfig};
use crate::errors::AgentResult;
use crate::services::agent_job_service as jobs;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// How often a held queue reads free space again.
pub const HELD_RECHECK_SECS: u64 = 30;
/// How long an open gate reuses its reading.
const OPEN_RECHECK_SECS: u64 = 5;
/// A held reading older than this has no process reading it again.
const STALE_AFTER_SECS: u64 = 2 * HELD_RECHECK_SECS;
/// Under the floor, idle builds are looked for at most this often.
const CLEANUP_EVERY_SECS: u64 = 10 * 60;
/// `df -h` counts in powers of 1024.
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct GateState {
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rfc3339")]
    checked_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rfc3339")]
    held_since: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    /// The floor the reading was compared with: a changed floor reads again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    floor_gb: Option<u64>,
    /// The last hold that ended, kept until the next one ends, so `lotar
    /// serve` logs it also when another process ended it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_hold: Option<EndedHold>,
    /// The last look for idle builds, and what it removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_cleanup: Option<Cleanup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct EndedHold {
    reason: String,
    #[serde(with = "rfc3339_required")]
    since: Timestamp,
    #[serde(with = "rfc3339_required")]
    until: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Cleanup {
    #[serde(with = "rfc3339_required")]
    at: Timestamp,
    /// One line per worktree whose build profiles it removed.
    #[serde(default)]
    removed: Vec<String>,
    /// Free space after it, as `12.3 GB free, floor 60 GB`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    free: Option<String>,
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

/// Why new jobs wait for disk space, and since when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskHold {
    pub reason: String,
    pub since: Timestamp,
}

impl DiskHold {
    pub fn describe(&self) -> String {
        format!("{} (held since {})", self.reason, stamp(self.since))
    }

    /// As a launch gate's hold: a merge job passes, as it frees its
    /// worktree; an agent host doesn't take the job, which sets up its
    /// worktree here first (DEV-837, DEV-978).
    pub fn launch_hold(&self) -> crate::services::launch_gate::Hold {
        crate::services::launch_gate::Hold {
            waits_for: "disk space".to_string(),
            description: self.describe(),
            passes_light: false,
            passes_merge: true,
            host_takes: false,
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!(self.to_api())
    }

    pub(crate) fn to_api(&self) -> crate::api_types::AgentMemoryHold {
        crate::api_types::AgentMemoryHold { reason: self.reason.clone(), since: stamp(self.since) }
    }
}

/// What the gate reads for a tasks directory.
struct Gate {
    config: AgentDiskGateConfig,
    /// The folders whose volumes' free space counts: the job worktrees' root
    /// and the build root when set. The one with the least free space holds.
    volumes: Vec<Volume>,
    repo_root: Option<PathBuf>,
    branch_prefix: String,
    /// For the build root sweep.
    resolved: ResolvedConfig,
}

impl Gate {
    /// `None` when jobs don't run in worktrees or the floor is 0.
    fn of(tasks_dir: &Path) -> Option<Self> {
        let config = crate::config::resolution::config_for_project(tasks_dir, None).ok()?;
        Self::from_config(tasks_dir, &config)
    }

    fn from_config(tasks_dir: &Path, config: &ResolvedConfig) -> Option<Self> {
        if !config.agent().agent_worktree.enabled || config.agent().agent_disk_gate.min_free_gb == 0 {
            return None;
        }
        let repo_root = jobs::resolve_repo_root(tasks_dir);
        let mut volumes = Vec::new();
        if let Some(root) = repo_root.as_deref() {
            if let Ok(dir) = jobs::resolve_worktree_root(root, config.agent().agent_worktree.dir.as_deref()) {
                volumes.push(Volume { role: "job worktrees", path: dir });
            }
            if let Ok(Some(dir)) = jobs::resolve_build_root(root, config.agent().agent_worktree.build_root.as_deref()) {
                volumes.push(Volume { role: "build root", path: dir });
            }
        }
        if volumes.is_empty() {
            volumes.push(Volume { role: "job worktrees", path: tasks_dir.to_path_buf() });
        }
        Some(Self {
            config: config.agent().agent_disk_gate.clone(),
            volumes,
            repo_root,
            branch_prefix: config.agent().agent_worktree.branch_prefix.clone(),
            resolved: config.clone(),
        })
    }

    /// Under this, idle builds go: the cleanup threshold, at least the floor.
    fn clean_below_gb(&self) -> u64 {
        self.config.clean_below_gb.max(self.config.min_free_gb)
    }

    /// The fullest volume's reading; a volume that can't be read is skipped,
    /// and only none read is an error.
    fn free(&self) -> AgentResult<Free> {
        let mut readings = self.volumes.iter().map(|volume| read_free(&volume.path).map(|free| free.on(volume)));
        let first = readings.next().unwrap_or_else(|| Err("no folder to read".into()));
        readings.fold(first, |least, next| match (least, next) {
            (Ok(least), Ok(next)) => Ok(if next.bytes < least.bytes { next } else { least }),
            (Err(_), next) => next,
            (least, Err(_)) => least,
        })
    }
}

/// A folder whose volume the gate reads, and what it holds.
struct Volume {
    /// `job worktrees` or `build root`.
    role: &'static str,
    path: PathBuf,
}

/// The folders the disk gate reads for a tasks directory, as `job worktrees:
/// <path>` and `build root: <path>`; empty when it reads none (jobs don't
/// run in worktrees or the floor is 0). For `lotar agent queue`.
pub fn volumes(tasks_dir: &Path) -> Vec<String> {
    Gate::of(tasks_dir).map(|gate| gate.volumes.iter().map(|volume| format!("{}: {}", volume.role, volume.path.display())).collect()).unwrap_or_default()
}

/// Whether new jobs in job worktrees wait for disk space. Reads free space
/// again once the last reading is older than 30 s (held) or 5 s (open), or
/// the floor changed. It only reads: the queue calls it under the job
/// registry's lock, and [`clean`] removes idle builds outside it.
pub fn check(tasks_dir: &Path) -> Option<DiskHold> {
    let gate = Gate::of(tasks_dir)?;
    let path = state_path(tasks_dir);
    let previous = load(&path);
    let now = Timestamp::now();
    let recheck = if previous.held_since.is_some() { HELD_RECHECK_SECS } else { OPEN_RECHECK_SECS };
    if previous.floor_gb == Some(gate.config.min_free_gb) && previous.checked_at.is_some_and(|at| now - at < seconds(recheck)) {
        return hold_of(&previous);
    }
    let next = decide(&previous, gate.free().ok(), now, &gate.config);
    save(&path, &next);
    hold_of(&next)
}

/// Under the cleanup threshold (the floor or `clean_below_gb`, whichever is
/// higher), delete the build root folders of worktrees that are gone (a
/// plain `git worktree remove` leaves them, DEV-1236), then remove the cargo
/// build profiles of idle job worktrees, oldest first, then the incremental caches of recent ones with no running job,
/// until free space is back over it; at most every 10 min.
/// The queue worker calls it before it reads the gate, outside any lock: it
/// may remove many GB. The next [`check`] reads free space again.
pub fn clean(tasks_dir: &Path) {
    let Some(gate) = Gate::of(tasks_dir) else {
        return;
    };
    let Some(root) = gate.repo_root.as_deref() else {
        return;
    };
    let path = state_path(tasks_dir);
    let now = Timestamp::now();
    if load(&path).last_cleanup.is_some_and(|cleanup| now - cleanup.at < seconds(CLEANUP_EVERY_SECS)) {
        return;
    }
    let below = (gate.clean_below_gb() as f64 * GIB) as u64;
    if !gate.free().is_ok_and(|free| free.bytes < below) {
        return;
    }
    let mut removed: Vec<String> = jobs::sweep_build_roots(root, std::slice::from_ref(&gate.resolved), None)
        .into_iter()
        .map(|dir| format!("removed the build folder {} of a removed worktree", dir.display()))
        .collect();
    let running = running_branches(tasks_dir, &gate.branch_prefix);
    let idle = Duration::from_secs(gate.config.idle_hours.saturating_mul(3600));
    removed.extend(clean_idle_builds(root, &gate.branch_prefix, &running, idle, SystemTime::now(), || gate.free().is_ok_and(|free| free.bytes >= below)));
    let free = gate.free().ok().map(|free| cleanup_free_text(&free, &gate.config));
    // Another process may have saved a reading meanwhile: keep it.
    let mut state = load(&path);
    state.last_cleanup = Some(Cleanup { at: now, removed, free });
    state.checked_at = None;
    save(&path, &state);
}

/// The last reading's hold. A hold that no process read again for 60 s is
/// replaced by a reading of its own (no cleanup), which is not saved.
pub fn status(tasks_dir: &Path) -> Option<DiskHold> {
    let gate = Gate::of(tasks_dir)?;
    let state = load(&state_path(tasks_dir));
    let now = Timestamp::now();
    let stale = state.checked_at.is_none_or(|at| now - at > seconds(STALE_AFTER_SECS));
    if stale && state.held_since.is_some() {
        return hold_of(&decide(&GateState::default(), gate.free().ok(), now, &gate.config));
    }
    hold_of(&state)
}

/// The gate against its floor, for the status feed (DEV-1477): reads free
/// space now; saves nothing. It holds when the last reading's hold does, or
/// when free space now is under the floor (DEV-1491): the queue reads only
/// when it starts a job.
pub fn machine(tasks_dir: &Path) -> crate::api_types::StatusGate {
    let Some(gate) = Gate::of(tasks_dir) else {
        return crate::api_types::StatusGate::default();
    };
    machine_of(status(tasks_dir), gate.free(), Timestamp::now(), &gate.config)
}

fn machine_of(saved: Option<DiskHold>, free: AgentResult<Free>, now: Timestamp, config: &AgentDiskGateConfig) -> crate::api_types::StatusGate {
    let hold = saved.or_else(|| hold_of(&decide(&GateState::default(), free.as_ref().ok().cloned(), now, config)));
    let mut machine = crate::api_types::StatusGate {
        enabled: true,
        limit: Some(config.min_free_gb as f64),
        holds: hold.is_some(),
        detail: hold.map(|hold| hold.reason),
        ..crate::api_types::StatusGate::default()
    };
    match free {
        Ok(free) => {
            machine.value = Some(free.bytes as f64 / GIB);
            machine.detail = machine.detail.or_else(|| Some(format!("free on the {}", disk_of(&free))));
        }
        Err(error) => machine.error = Some(error.to_string()),
    }
    machine
}

/// A failed reading holds nothing and ends a hold.
fn decide(previous: &GateState, free: Option<Free>, now: Timestamp, config: &AgentDiskGateConfig) -> GateState {
    let floor = (config.min_free_gb as f64 * GIB) as u64;
    let kept = GateState {
        checked_at: Some(now),
        floor_gb: Some(config.min_free_gb),
        last_hold: previous.last_hold.clone(),
        last_cleanup: previous.last_cleanup.clone(),
        ..GateState::default()
    };
    match free {
        Some(free) if free.bytes < floor => GateState { held_since: previous.held_since.or(Some(now)), reason: Some(free_text(&free, config)), ..kept },
        _ => {
            let ended = previous.held_since.map(|since| EndedHold { reason: previous.reason.clone().unwrap_or_default(), since, until: now });
            GateState { last_hold: ended.or(kept.last_hold.clone()), ..kept }
        }
    }
}

/// `12.3 GB free (statvfs), floor 30 GB`, and `, cleanup under 55 GB` when
/// that is over the floor.
fn cleanup_free_text(free: &Free, config: &AgentDiskGateConfig) -> String {
    let cleanup = if config.clean_below_gb > config.min_free_gb { format!(", cleanup under {} GB", config.clean_below_gb) } else { String::new() };
    format!("{:.1} GB free ({}), floor {} GB{cleanup}", free.bytes as f64 / GIB, free.reading, config.min_free_gb)
}

/// `41.5 GB free on the build root's disk at /Volumes/Builds/jobs (statvfs), under the floor of 60 GB`.
fn free_text(free: &Free, config: &AgentDiskGateConfig) -> String {
    format!("{:.1} GB free on the {} ({}), under the floor of {} GB", free.bytes as f64 / GIB, disk_of(free), free.reading, config.min_free_gb)
}

/// `build root's disk at /Volumes/Builds/jobs`.
fn disk_of(free: &Free) -> String {
    let at = free.folder.as_ref().map(|folder| format!(" at {}", folder.display())).unwrap_or_default();
    let whose = if free.role.ends_with('s') { format!("{}'", free.role) } else { format!("{}'s", free.role) };
    format!("{whose} disk{at}")
}

/// Writes each hold's start and end and each cleanup once, for `lotar
/// serve`'s log (as the memory gate's DEV-827 log): it reads the state file
/// that `check` and `clean` keep in whichever process.
#[derive(Debug, Default)]
pub struct HoldLog {
    started: Option<Timestamp>,
    ended: Option<Timestamp>,
    cleaned: Option<Timestamp>,
}

impl HoldLog {
    /// A hold that ended or a cleanup that ran before now is not logged
    /// again; a hold in effect is.
    pub fn new(tasks_dir: &Path) -> Self {
        let state = load(&state_path(tasks_dir));
        Self { started: None, ended: state.last_hold.map(|hold| hold.since), cleaned: state.last_cleanup.map(|cleanup| cleanup.at) }
    }

    /// The lines for what changed since the last call.
    pub fn poll(&mut self, tasks_dir: &Path) -> Vec<String> {
        if Gate::of(tasks_dir).is_none() {
            return Vec::new();
        }
        self.lines(&load(&state_path(tasks_dir)))
    }

    fn lines(&mut self, state: &GateState) -> Vec<String> {
        let mut lines = Vec::new();
        let started_line = |reason: &str, since: Timestamp| format!("[lotar] disk hold started: {reason}, since {}", stamp(since));
        if let Some(hold) = state.last_hold.as_ref().filter(|hold| self.ended != Some(hold.since)) {
            // Started and ended between two reads: both lines.
            if self.started != Some(hold.since) {
                lines.push(started_line(&hold.reason, hold.since));
            }
            lines.push(format!("[lotar] disk hold ended: {}, since {}, until {}", hold.reason, stamp(hold.since), stamp(hold.until)));
            self.started = Some(hold.since);
            self.ended = Some(hold.since);
        }
        if let Some(cleanup) = state.last_cleanup.as_ref().filter(|cleanup| self.cleaned != Some(cleanup.at)) {
            if cleanup.removed.is_empty() {
                lines.push(format!("[lotar] disk gate: no idle build profiles to remove at {}", stamp(cleanup.at)));
            }
            lines.extend(cleanup.removed.iter().map(|removed| format!("[lotar] disk gate: {removed} at {}", stamp(cleanup.at))));
            if let Some(free) = &cleanup.free {
                lines.push(format!("[lotar] disk gate: after the cleanup, {free}"));
            }
            self.cleaned = Some(cleanup.at);
        }
        if let (Some(since), Some(reason)) = (state.held_since.filter(|since| self.started != Some(*since)), state.reason.as_deref()) {
            lines.push(started_line(reason, since));
            self.started = Some(since);
        }
        lines
    }
}

/// The ticket branches of the jobs running for the tasks directory, in
/// every process.
fn running_branches(tasks_dir: &Path, prefix: &str) -> HashSet<String> {
    crate::services::agent_active_jobs::list(tasks_dir)
        .into_iter()
        .map(|job| jobs::build_worktree_branch(prefix, &jobs::sanitize_worktree_token(&job.ticket_id)))
        .collect()
}

/// Remove the cargo build profiles of job worktrees whose ticket has no
/// running job and in which nothing was built or committed for `idle`,
/// oldest first, until `enough` says there is room. Still short (on a busy
/// day every build is recent, DEV-1131), remove the profiles' `incremental`
/// caches of the other worktrees with no running job, oldest first: cargo
/// rebuilds them, a little slower. Returns what it removed.
fn clean_idle_builds(
    repo_root: &Path,
    prefix: &str,
    running: &HashSet<String>,
    idle: Duration,
    now: SystemTime,
    mut enough: impl FnMut() -> bool,
) -> Vec<String> {
    let Ok(worktrees) = jobs::agent_worktrees(repo_root, prefix) else {
        return Vec::new();
    };
    let mut builds: Vec<(SystemTime, PathBuf, Vec<String>)> = worktrees
        .into_iter()
        .filter(|worktree| !running.contains(&worktree.ticket_branch))
        .filter_map(|worktree| {
            let target = worktree.path.join("target");
            let profiles = cargo_profiles(&target);
            if profiles.is_empty() {
                return None;
            }
            Some((last_work(&worktree.path, &target, &profiles), target, profiles))
        })
        .collect();
    builds.sort_by_key(|(last, _, _)| *last);
    let (idle_builds, recent_builds): (Vec<_>, Vec<_>) =
        builds.into_iter().partition(|(last, _, _)| now.duration_since(*last).is_ok_and(|since| since >= idle));
    let mut removed = Vec::new();
    for (_, target, profiles) in idle_builds {
        if enough() {
            return removed;
        }
        let gone: Vec<String> = profiles.into_iter().filter(|profile| std::fs::remove_dir_all(target.join(profile)).is_ok()).collect();
        if !gone.is_empty() {
            removed.push(format!("removed the cargo build profiles {} from {}", gone.join(", "), target.display()));
        }
    }
    for (_, target, profiles) in recent_builds {
        if enough() {
            break;
        }
        let gone: Vec<String> = profiles.into_iter().filter(|profile| remove_incremental(&target.join(profile))).collect();
        if !gone.is_empty() {
            removed.push(format!("removed the incremental caches of {} from {}", gone.join(", "), target.display()));
        }
    }
    removed
}

/// Remove a profile's `incremental` cache and set the profile folder's
/// modified time back: [`last_work`] counts it, and a removal that looked
/// like a build would spare the profile for another `idle_hours`.
fn remove_incremental(profile: &Path) -> bool {
    let modified = std::fs::metadata(profile).and_then(|meta| meta.modified()).ok();
    let removed = std::fs::remove_dir_all(profile.join("incremental")).is_ok();
    if let Some(modified) = modified {
        let _ = std::fs::File::open(profile).and_then(|dir| dir.set_modified(modified));
    }
    removed
}

/// A profile's per-unit fingerprint folders in cargo's build-dir layout
/// since 1.100: `build/<package>/<hash>/fingerprint` (DEV-1143).
fn unit_fingerprints(profile: &Path) -> impl Iterator<Item = PathBuf> {
    let subdirs = |dir: PathBuf| {
        std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).map(|entry| entry.path())
    };
    subdirs(profile.join("build")).flat_map(subdirs).map(|unit| unit.join("fingerprint")).filter(|path| path.is_dir())
}

/// The folders in a Rust `target/` that `cargo clean --profile` would
/// remove: those with a `.fingerprint` or, in cargo's layout since 1.100,
/// a `build/<package>/<hash>/fingerprint`, also under a target triple.
fn cargo_profiles(target: &Path) -> Vec<String> {
    let is_profile = |path: &Path| {
        std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) && (path.join(".fingerprint").is_dir() || unit_fingerprints(path).next().is_some())
    };
    let dirs = |dir: &Path| -> Vec<String> {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                    .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut profiles: Vec<String> = dirs(target)
        .into_iter()
        .flat_map(|name| {
            if is_profile(&target.join(&name)) {
                vec![name]
            } else {
                dirs(&target.join(&name)).into_iter().map(|sub| format!("{name}/{sub}")).filter(|path| is_profile(&target.join(path))).collect()
            }
        })
        .collect();
    profiles.sort();
    profiles
}

/// When the worktree was last worked in: the newest change to its folder,
/// its git index and HEAD, and its build profiles' folders (cargo rewrites
/// `deps` and `.fingerprint` on every build, since 1.100 the units'
/// `build/<package>/<hash>/fingerprint`).
fn last_work(worktree: &Path, target: &Path, profiles: &[String]) -> SystemTime {
    let git_dir = std::fs::read_to_string(worktree.join(".git")).ok().and_then(|link| link.trim().strip_prefix("gitdir:").map(|dir| PathBuf::from(dir.trim())));
    let mut paths = vec![worktree.to_path_buf()];
    if let Some(git_dir) = git_dir {
        paths.extend(["index", "HEAD", "logs/HEAD"].map(|name| git_dir.join(name)));
    }
    for profile in profiles {
        let dir = target.join(profile);
        paths.extend([".fingerprint", "deps", "build", "incremental"].map(|name| dir.join(name)));
        paths.extend(unit_fingerprints(&dir));
        paths.push(dir);
    }
    paths.iter().filter_map(|path| std::fs::metadata(path).and_then(|meta| meta.modified()).ok()).max().unwrap_or(SystemTime::UNIX_EPOCH)
}

/// A free space reading and which reading it is, for the hold message.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Free {
    bytes: u64,
    reading: String,
    /// Whose disk it is: `job worktrees` unless the build root's is fuller.
    role: &'static str,
    /// The folder read, named in the hold.
    folder: Option<PathBuf>,
}

impl Free {
    fn new(bytes: u64, reading: impl Into<String>) -> Self {
        Self { bytes, reading: reading.into(), role: "job worktrees", folder: None }
    }

    fn on(self, volume: &Volume) -> Self {
        Self { role: volume.role, folder: Some(volume.path.clone()), ..self }
    }
}

/// On macOS the space available for important use, which counts purgeable
/// space (local Time Machine snapshots, caches) that macOS frees by itself
/// when space runs short (DEV-937); statvfs's available space elsewhere, or
/// when macOS gives no such reading. On a volume with a quota, important use
/// reports its APFS container's free space without the purgeable space, so
/// there the reading is what the quota leaves or statvfs plus the container's
/// purgeable space, the lesser (DEV-1413); without a purgeable reading it is
/// at most statvfs's, which counts the quota (DEV-1041). A quota that can't be
/// read counts as none, as most volumes have none (DEV-1204).
/// `LOTAR_DISK_FREE_GB` replaces the reading, for tests: free GB, as `12.5`.
fn read_free(volume: &Path) -> AgentResult<Free> {
    if let Ok(fake) = std::env::var("LOTAR_DISK_FREE_GB") {
        let gb = fake.trim().parse::<f64>().ok().filter(|gb| *gb >= 0.0).ok_or_else(|| format!("LOTAR_DISK_FREE_GB: bad value '{fake}'"))?;
        return Ok(Free::new((gb * GIB) as u64, "LOTAR_DISK_FREE_GB"));
    }
    read_volume(volume)
}

fn read_volume(volume: &Path) -> AgentResult<Free> {
    // The volume folder may not exist yet: its nearest existing parent is on the same disk.
    let existing = volume.ancestors().find(|dir| dir.is_dir()).unwrap_or(volume);
    let statvfs = fs2::available_space(existing).map_err(|err| format!("free space of {}: {err}", existing.display()))?;
    #[cfg(target_os = "macos")]
    if let Some(important) = important_usage::available(existing) {
        return Ok(choose(important, statvfs, important_usage::quota_size(existing), || important_usage::shared(existing)));
    }
    Ok(Free::new(statvfs, "statvfs"))
}

const IMPORTANT_USAGE: &str = "available for important use, purgeable included";
const QUOTA_LEFT: &str = "quota left";
const CONTAINER_IMPORTANT_USE: &str = "important use: statvfs plus the container's purgeable space";

/// What a quota volume's APFS container adds to statvfs's reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shared {
    /// The quota minus the space the volume uses.
    quota_left: u64,
    /// The container's purgeable space: important use minus statvfs on a
    /// volume of the container without a quota.
    purgeable: u64,
}

/// The important-use reading, except on a volume with a quota (`quota` over
/// 0): there important use counts the container's free space without its
/// purgeable space (DEV-1413), so the reading is the quota's rest or statvfs
/// plus the container's purgeable space (`shared`), the lesser: a quota
/// under the floor holds even when an earlier statvfs reading was over it.
/// Without that reading (`shared` fails) it is statvfs's, which the quota
/// limits (DEV-1041), and names the error. A quota that can't be
/// read (`Err`) counts as none and its error goes into the reading's text:
/// capping at statvfs then dropped the purgeable space, about 148 GB (DEV-1204).
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "only macOS reads the important-use figure"))]
fn choose(important: u64, statvfs: u64, quota: AgentResult<i64>, shared: impl FnOnce() -> AgentResult<Shared>) -> Free {
    match quota {
        Ok(size) if size > 0 => match shared() {
            Ok(Shared { quota_left, purgeable }) => {
                let usable = statvfs.saturating_add(purgeable);
                if quota_left <= usable { Free::new(quota_left, QUOTA_LEFT) } else { Free::new(usable, CONTAINER_IMPORTANT_USE) }
            }
            Err(err) => Free::new(statvfs, format!("statvfs, the volume's quota; purgeable unread: {err}")),
        },
        Ok(_) => Free::new(important, IMPORTANT_USAGE),
        Err(err) => Free::new(important, format!("{IMPORTANT_USAGE}; quota unread: {err}")),
    }
}

/// The APFS container of a device as `statfs` names it: `disk3` for
/// `/dev/disk3s7` and `/dev/disk3s1s1`; `None` for another name.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "only macOS reads APFS containers"))]
fn container_of(device: &str) -> Option<&str> {
    let name = device.strip_prefix("/dev/")?;
    let digits = name.strip_prefix("disk")?.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0).then(|| &name[..4 + digits])
}

/// `NSURLVolumeAvailableCapacityForImportantUsageKey`, through CoreFoundation.
#[cfg(target_os = "macos")]
mod important_usage {
    use std::ffi::c_void;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    type CfRef = *const c_void;
    /// `kCFNumberSInt64Type`.
    const SINT64: isize = 4;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFURLVolumeAvailableCapacityForImportantUsageKey: CfRef;
        fn CFURLCreateFromFileSystemRepresentation(allocator: CfRef, buffer: *const u8, len: isize, is_directory: u8) -> CfRef;
        fn CFURLCopyResourcePropertyForKey(url: CfRef, key: CfRef, value: *mut CfRef, error: *mut CfRef) -> u8;
        fn CFGetTypeID(value: CfRef) -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFNumberGetValue(number: CfRef, kind: isize, value: *mut c_void) -> u8;
        fn CFRelease(value: CfRef);
    }

    /// `None` when macOS gives no reading for the volume.
    pub fn available(dir: &Path) -> Option<u64> {
        let path = dir.as_os_str().as_bytes();
        let len = isize::try_from(path.len()).ok()?;
        // SAFETY: the buffer is `len` bytes long; each object created or
        // copied here is released once, and the number is read only after
        // its type is checked.
        unsafe {
            let url = CFURLCreateFromFileSystemRepresentation(std::ptr::null(), path.as_ptr(), len, 1);
            if url.is_null() {
                return None;
            }
            let mut value: CfRef = std::ptr::null();
            let copied = CFURLCopyResourcePropertyForKey(url, kCFURLVolumeAvailableCapacityForImportantUsageKey, &mut value, std::ptr::null_mut());
            CFRelease(url);
            if copied == 0 || value.is_null() {
                return None;
            }
            let mut bytes: i64 = 0;
            let read = CFGetTypeID(value) == CFNumberGetTypeID() && CFNumberGetValue(value, SINT64, (&raw mut bytes).cast()) != 0;
            CFRelease(value);
            if read { u64::try_from(bytes).ok() } else { None }
        }
    }

    /// The volume without a quota whose purgeable space the gate counts on a
    /// quota volume of the same container: the boot disk's Data volume.
    const DATA_VOLUME: &str = "/System/Volumes/Data";

    /// What the quota leaves on `dir`'s volume and the purgeable space of its
    /// container, read on the Data volume when it shares the container.
    pub(super) fn shared(dir: &Path) -> super::AgentResult<super::Shared> {
        let (device, _) = mount(dir)?;
        let data = Path::new(DATA_VOLUME);
        let (data_device, _) = mount(data)?;
        let container = super::container_of(&device).ok_or_else(|| format!("no APFS container for {device}"))?;
        if super::container_of(&data_device) != Some(container) {
            return Err(format!("{DATA_VOLUME} is not in {container}").into());
        }
        if quota_size(data)? > 0 {
            return Err(format!("{DATA_VOLUME} has a quota").into());
        }
        let important = available(data).ok_or_else(|| format!("no important-use reading for {DATA_VOLUME}"))?;
        let statvfs = fs2::available_space(data).map_err(|err| format!("free space of {DATA_VOLUME}: {err}"))?;
        let quota = quota_size(dir)?;
        let used = volume_attr(dir, libc::ATTR_VOL_SPACEUSED)?.ok_or("no space used reading")?;
        let quota_left = u64::try_from(quota.saturating_sub(used)).unwrap_or(0);
        Ok(super::Shared { quota_left, purgeable: important.saturating_sub(statvfs) })
    }

    /// The device and mount point of the volume holding `dir`.
    fn mount(dir: &Path) -> super::AgentResult<(String, std::ffi::CString)> {
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).map_err(|err| err.to_string())?;
        // SAFETY: `fs` is written by the kernel within its size; the names
        // are NUL-terminated by statfs.
        unsafe {
            let mut fs: libc::statfs = std::mem::zeroed();
            if libc::statfs(path.as_ptr(), &raw mut fs) != 0 {
                return Err(format!("statfs: {}", std::io::Error::last_os_error()).into());
            }
            let device = std::ffi::CStr::from_ptr(fs.f_mntfromname.as_ptr()).to_string_lossy().into_owned();
            Ok((device, std::ffi::CStr::from_ptr(fs.f_mntonname.as_ptr()).to_owned()))
        }
    }

    /// The quota of the APFS volume holding `dir` (`ATTR_VOL_QUOTA_SIZE`),
    /// 0 without one, also when the volume doesn't report the attribute;
    /// the error when `statfs` or `getattrlist` fails.
    pub(super) fn quota_size(dir: &Path) -> super::AgentResult<i64> {
        Ok(volume_attr(dir, libc::ATTR_VOL_QUOTA_SIZE)?.unwrap_or(0))
    }

    /// One `off_t` volume attribute of the volume holding `dir`; `None` when
    /// the volume doesn't report it.
    fn volume_attr(dir: &Path, attr: libc::attrgroup_t) -> super::AgentResult<Option<i64>> {
        #[repr(C, packed(4))]
        struct Reply {
            length: u32,
            value: libc::off_t,
        }
        let (_, mount_point) = mount(dir)?;
        // SAFETY: `reply` is written by the kernel within the size passed;
        // the mount point is NUL-terminated.
        unsafe {
            let mut request = libc::attrlist {
                bitmapcount: libc::ATTR_BIT_MAP_COUNT,
                reserved: 0,
                commonattr: 0,
                volattr: libc::ATTR_VOL_INFO | attr,
                dirattr: 0,
                fileattr: 0,
                forkattr: 0,
            };
            let mut reply: Reply = std::mem::zeroed();
            let read = libc::getattrlist(mount_point.as_ptr(), (&raw mut request).cast(), (&raw mut reply).cast(), std::mem::size_of::<Reply>(), 0);
            if read != 0 {
                return Err(format!("getattrlist: {}", std::io::Error::last_os_error()).into());
            }
            // A volume without the attribute leaves it out of the reply.
            if (reply.length as usize) < std::mem::size_of::<Reply>() {
                return Ok(None);
            }
            Ok(Some(reply.value))
        }
    }
}

fn hold_of(state: &GateState) -> Option<DiskHold> {
    Some(DiskHold { reason: state.reason.clone()?, since: state.held_since? })
}

fn seconds(secs: u64) -> SignedDuration {
    SignedDuration::from_secs(i64::try_from(secs).unwrap_or(i64::MAX))
}

/// `2026-11-16T20:57:48Z`.
fn stamp(at: Timestamp) -> String {
    at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn state_path(tasks_dir: &Path) -> PathBuf {
    use crate::services::agent_queue_service::{canonical_tasks_dir, queue_dir, queue_hash};
    queue_dir().join(format!("disk-gate-{}.json", queue_hash(&canonical_tasks_dir(tasks_dir))))
}

fn save(path: &Path, state: &GateState) {
    let _ = crate::storage::safety::atomic_write_file(path, &serde_json::to_string_pretty(state).unwrap_or_default());
}

fn load(path: &Path) -> GateState {
    std::fs::read_to_string(path).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + secs).unwrap()
    }

    fn gb(value: f64) -> Option<Free> {
        Some(Free::new((value * GIB) as u64, "statvfs"))
    }

    /// DEV-1260: the hold names whose disk and which folder it read.
    #[test]
    fn the_hold_names_the_folder_it_read() {
        let config = AgentDiskGateConfig::default();
        let build_root = Volume { role: "build root", path: PathBuf::from("/Volumes/Builds/jobs") };
        let free = Free::new((41.5 * GIB) as u64, "statvfs").on(&build_root);
        assert_eq!(free_text(&free, &config), "41.5 GB free on the build root's disk at /Volumes/Builds/jobs (statvfs), under the floor of 60 GB");
        let worktrees = Volume { role: "job worktrees", path: PathBuf::from("/Volumes/Builds/worktrees/lotar") };
        let free = Free::new((41.5 * GIB) as u64, "statvfs").on(&worktrees);
        assert_eq!(free_text(&free, &config), "41.5 GB free on the job worktrees' disk at /Volumes/Builds/worktrees/lotar (statvfs), under the floor of 60 GB");
    }

    #[test]
    fn the_machine_holds_under_the_floor_without_a_saved_hold() {
        // DEV-1491: no check saved a hold, yet the reading now would hold the next job.
        let config = AgentDiskGateConfig::default();
        let free = gb(41.5).ok_or_else(|| "".into());
        let machine = machine_of(None, free, at(0), &config);
        assert!(machine.holds);
        assert_eq!(machine.detail.as_deref(), Some("41.5 GB free on the job worktrees' disk (statvfs), under the floor of 60 GB"));
        let machine = machine_of(None, gb(60.0).ok_or_else(|| "".into()), at(0), &config);
        assert!(!machine.holds);
        assert_eq!(machine.detail.as_deref(), Some("free on the job worktrees' disk"));
    }

    #[test]
    fn under_the_floor_holds_until_space_is_back() {
        let config = AgentDiskGateConfig::default();
        let held = decide(&GateState::default(), gb(41.5), at(0), &config);
        let hold = hold_of(&held).unwrap();
        assert_eq!(hold.since, at(0));
        assert_eq!(hold.reason, "41.5 GB free on the job worktrees' disk (statvfs), under the floor of 60 GB");
        // Still under: the first since stays.
        let still = decide(&held, gb(59.9), at(30), &config);
        assert_eq!(hold_of(&still).unwrap().since, at(0));
        // At the floor, held jobs start.
        let open = decide(&still, gb(60.0), at(60), &config);
        assert!(hold_of(&open).is_none());
        let ended =
            EndedHold { reason: "59.9 GB free on the job worktrees' disk (statvfs), under the floor of 60 GB".to_string(), since: at(0), until: at(60) };
        assert_eq!(open, GateState { checked_at: Some(at(60)), floor_gb: Some(60), last_hold: Some(ended), ..GateState::default() });
        // A failed reading holds nothing and ends the hold at its time.
        let failed = decide(&held, None, at(90), &config);
        assert!(hold_of(&failed).is_none());
        assert_eq!(failed.last_hold.map(|hold| hold.until), Some(at(90)));
    }

    /// DEV-898: a hold recorded through `.tasks` is read through the
    /// folder's absolute path, like the queue's files (DEV-887).
    #[test]
    fn a_hold_recorded_with_a_relative_tasks_dir_is_read_with_its_absolute_path() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".tasks")).unwrap();
        std::fs::create_dir_all(dir.path().join("queue/agent-queue")).unwrap();
        // nextest runs each test in a process of its own.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue"));
        }
        let previous_cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&repo).unwrap();
        let held = decide(&GateState::default(), gb(41.5), at(0), &AgentDiskGateConfig::default());
        save(&state_path(Path::new(".tasks")), &held);
        std::env::set_current_dir(previous_cwd).unwrap();

        let read = load(&state_path(&repo.join(".tasks")));
        assert_eq!(hold_of(&read).map(|hold| hold.since), Some(at(0)));
    }

    /// The tests' `LOTAR_DISK_FREE_GB` stands in for `read_free`'s reading;
    /// this reads the disk.
    #[test]
    fn the_reading_counts_purgeable_space_on_macos_and_is_statvfs_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let free = read_volume(&dir.path().join("not/yet")).unwrap();
        let statvfs = fs2::available_space(dir.path()).unwrap();
        #[cfg(target_os = "macos")]
        {
            assert_eq!(free.reading, IMPORTANT_USAGE);
            // Purgeable space comes on top; other writers move both a little.
            assert!(free.bytes as f64 >= statvfs as f64 * 0.9, "{free:?}, statvfs {statvfs}");
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(free.reading, "statvfs");
            assert!(free.bytes.abs_diff(statvfs) < 1 << 30, "{free:?}, statvfs {statvfs}");
        }
        assert_eq!(read_free(dir.path()).unwrap().reading, "LOTAR_DISK_FREE_GB");
    }

    fn unread() -> AgentResult<Shared> {
        Err("no important-use reading for /System/Volumes/Data".into())
    }

    /// Without a purgeable reading a quota volume reads statvfs, whichever
    /// side of it important use is; purgeable space on one without a quota
    /// still counts (DEV-937).
    #[test]
    fn on_a_quota_volume_without_a_purgeable_reading_the_reading_is_at_most_statvfs() {
        let gib = 1u64 << 30;
        let quota = choose(182 * gib, 2 * gib, Ok(100 << 30), unread);
        assert_eq!(
            (quota.bytes, quota.reading.as_str()),
            (2 * gib, "statvfs, the volume's quota; purgeable unread: no important-use reading for /System/Volumes/Data")
        );
        let snapshots = choose(182 * gib, 2 * gib, Ok(0), || panic!("read without a quota"));
        assert_eq!((snapshots.bytes, snapshots.reading.as_str()), (182 * gib, IMPORTANT_USAGE));
        let tighter = choose(29 * gib, 31 * gib, Ok(100 << 30), unread);
        assert_eq!(
            (tighter.bytes, tighter.reading.as_str()),
            (31 * gib, "statvfs, the volume's quota; purgeable unread: no important-use reading for /System/Volumes/Data")
        );
        let config = AgentDiskGateConfig { min_free_gb: 30, ..Default::default() };
        assert!(hold_of(&decide(&GateState::default(), Some(tighter), at(0), &config)).is_none());
    }

    /// DEV-1413, 12-08: the container had 29.6 GB free and local snapshots
    /// held about 30 GB; the quota left more. Purgeable space counts.
    #[test]
    fn a_quota_volume_short_only_by_purgeable_space_reads_over_the_floor() {
        let gib = 1u64 << 30;
        let statvfs = (29.6 * GIB) as u64;
        let free = choose(statvfs, statvfs, Ok(250 << 30), || Ok(Shared { quota_left: 100 * gib, purgeable: 30 * gib }));
        assert_eq!((free.bytes, free.reading.as_str()), (statvfs + 30 * gib, CONTAINER_IMPORTANT_USE));
        let config = AgentDiskGateConfig { min_free_gb: 30, ..Default::default() };
        assert!(hold_of(&decide(&GateState::default(), Some(free), at(0), &config)).is_none());
    }

    /// The quota is the tighter limit: purgeable space in the container
    /// doesn't lift it, and the hold names the quota.
    #[test]
    fn a_nearly_used_quota_still_holds_at_the_floor() {
        let gib = 1u64 << 30;
        let free = choose(215 * gib, 20 * gib, Ok(250 << 30), || Ok(Shared { quota_left: 20 * gib, purgeable: 69 * gib }));
        assert_eq!((free.bytes, free.reading.as_str()), (20 * gib, QUOTA_LEFT));
        let config = AgentDiskGateConfig { min_free_gb: 30, ..Default::default() };
        let hold = hold_of(&decide(&GateState::default(), Some(free), at(0), &config)).unwrap();
        assert_eq!(hold.reason, "20.0 GB free on the job worktrees' disk (quota left), under the floor of 30 GB");
        // The quota read under the floor after statvfs read over it (other
        // writers between the two): the newer quota reading holds.
        let raced = choose(215 * gib, 31 * gib, Ok(250 << 30), || Ok(Shared { quota_left: 29 * gib, purgeable: 0 }));
        assert_eq!((raced.bytes, raced.reading.as_str()), (29 * gib, QUOTA_LEFT));
        assert!(hold_of(&decide(&GateState::default(), Some(raced), at(0), &config)).is_some());
    }

    #[test]
    fn the_container_is_the_disk_before_the_slice() {
        assert_eq!(container_of("/dev/disk3s7"), Some("disk3"));
        assert_eq!(container_of("/dev/disk3s1s1"), Some("disk3"));
        assert_eq!(container_of("/dev/disk12s2"), Some("disk12"));
        assert_eq!(container_of("map auto_home"), None);
        assert_eq!(container_of("/dev/diskX"), None);
    }

    /// DEV-1204: a quota that can't be read keeps the purgeable space and
    /// says why in the reason, not "the volume's quota".
    #[test]
    fn an_unreadable_quota_counts_as_none_and_names_its_error() {
        let gib = 1u64 << 30;
        let free = choose(231 * gib, 84 * gib, Err("getattrlist: Operation not permitted (os error 1)".into()), || panic!("read without a quota"));
        assert_eq!(free.bytes, 231 * gib);
        assert_eq!(free.reading, format!("{IMPORTANT_USAGE}; quota unread: getattrlist: Operation not permitted (os error 1)"));
        assert!(hold_of(&decide(&GateState::default(), Some(free), at(0), &AgentDiskGateConfig::default())).is_none());
    }

    /// The macOS calls behind the reading work; on the Data volume, which
    /// has no quota, the quota leaves nothing.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_shared_reading_reads_the_data_volume() {
        let shared = important_usage::shared(Path::new("/System/Volumes/Data")).unwrap();
        assert_eq!(shared.quota_left, 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_boot_volume_has_no_quota() {
        assert_eq!(important_usage::quota_size(Path::new("/")).unwrap(), 0);
    }

    #[test]
    fn hold_log_writes_start_end_and_cleanups_once_each() {
        let config = AgentDiskGateConfig::default();
        let mut log = HoldLog::default();
        let open = decide(&GateState::default(), gb(100.0), at(0), &config);
        assert!(log.lines(&open).is_empty());
        let mut held = decide(&open, gb(41.5), at(5), &config);
        assert_eq!(
            log.lines(&held),
            ["[lotar] disk hold started: 41.5 GB free on the job worktrees' disk (statvfs), under the floor of 60 GB, since 2027-01-15T08:00:05Z"]
        );
        held.last_cleanup = Some(Cleanup {
            at: at(6),
            removed: vec!["removed the cargo build profiles debug from /w/T-1/target".to_string()],
            free: Some("50.0 GB free (statvfs), floor 60 GB".to_string()),
        });
        let still = decide(&held, gb(50.0), at(35), &config);
        assert_eq!(
            log.lines(&still),
            [
                "[lotar] disk gate: removed the cargo build profiles debug from /w/T-1/target at 2027-01-15T08:00:06Z",
                "[lotar] disk gate: after the cleanup, 50.0 GB free (statvfs), floor 60 GB",
            ],
            "the same hold with another reason starts once"
        );
        let mut later = decide(&still, gb(50.0), at(700), &config);
        later.last_cleanup = Some(Cleanup { at: at(650), removed: Vec::new(), free: None });
        assert_eq!(log.lines(&later), ["[lotar] disk gate: no idle build profiles to remove at 2027-01-15T08:10:50Z"]);
        let back = decide(&later, gb(61.0), at(730), &config);
        assert_eq!(
            log.lines(&back),
            [
                "[lotar] disk hold ended: 50.0 GB free on the job worktrees' disk (statvfs), under the floor of 60 GB, since 2027-01-15T08:00:05Z, until 2027-01-15T08:12:10Z"
            ]
        );
        assert!(log.lines(&decide(&back, gb(61.0), at(760), &config)).is_empty(), "an ended hold is logged once");
        // A log started after the hold ended and the cleanup ran logs neither.
        let mut fresh = HoldLog { started: None, ended: back.last_hold.as_ref().map(|hold| hold.since), cleaned: Some(at(650)) };
        assert!(fresh.lines(&back).is_empty());
    }

    #[test]
    fn the_gate_applies_only_to_worktree_jobs_with_a_floor() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = ResolvedConfig::from_global(crate::config::types::GlobalConfig::default());
        assert!(Gate::from_config(dir.path(), &config).is_none(), "no worktrees, no gate");
        config.agent_mut().agent_worktree.enabled = true;
        let gate = Gate::from_config(dir.path(), &config).unwrap();
        assert_eq!(gate.config.min_free_gb, 60);
        config.agent_mut().agent_disk_gate.min_free_gb = 0;
        assert!(Gate::from_config(dir.path(), &config).is_none(), "0 turns it off");
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git").args(args).current_dir(dir).env("GIT_CONFIG_NOSYSTEM", "1").output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    /// A worktree on `agent/<ticket>` with a debug and a triple's release
    /// profile, all last changed `age` ago.
    fn worktree_with_build(repo: &Path, ticket: &str, age: Duration) -> PathBuf {
        let path = repo.parent().unwrap().join(ticket);
        git(repo, &["worktree", "add", "-q", "-b", &format!("agent/{ticket}"), path.to_str().unwrap()]);
        for profile in ["debug", "aarch64-apple-darwin/release"] {
            for sub in [".fingerprint", "deps", "incremental/lotar-1"] {
                std::fs::create_dir_all(path.join("target").join(profile).join(sub)).unwrap();
            }
            std::fs::write(path.join("target").join(profile).join("deps/liblotar.rlib"), "build").unwrap();
            std::fs::write(path.join("target").join(profile).join("incremental/lotar-1/query-cache.bin"), "cache").unwrap();
        }
        std::fs::write(path.join("notes.txt"), "uncommitted work").unwrap();
        let then = SystemTime::now() - age;
        let git_dir = repo.join(".git/worktrees").join(ticket);
        let mut paths = vec![path.clone(), git_dir.join("index"), git_dir.join("HEAD"), git_dir.join("logs/HEAD")];
        for profile in ["debug", "aarch64-apple-darwin/release"] {
            let dir = path.join("target").join(profile);
            paths.extend([dir.join(".fingerprint"), dir.join("deps"), dir.join("incremental/lotar-1"), dir.join("incremental"), dir.clone()]);
        }
        for path in paths.iter().filter(|path| path.exists()) {
            std::fs::File::open(path).unwrap().set_modified(then).unwrap();
        }
        path
    }

    /// A worktree on `agent/<ticket>` with a debug profile in cargo's
    /// build-dir layout since 1.100 (no `.fingerprint`, no `deps`), all last
    /// changed `age` ago (DEV-1143).
    fn worktree_with_unit_build(repo: &Path, ticket: &str, age: Duration) -> PathBuf {
        let path = repo.parent().unwrap().join(ticket);
        git(repo, &["worktree", "add", "-q", "-b", &format!("agent/{ticket}"), path.to_str().unwrap()]);
        let profile = path.join("target/debug");
        let units = ["build/lotar/0123abcd", "build/serde/4567ef01"];
        for unit in units {
            std::fs::create_dir_all(profile.join(unit).join("fingerprint")).unwrap();
            std::fs::create_dir_all(profile.join(unit).join("out")).unwrap();
        }
        std::fs::write(profile.join("lotar"), "binary").unwrap();
        let then = SystemTime::now() - age;
        let git_dir = repo.join(".git/worktrees").join(ticket);
        let mut paths = vec![path.clone(), git_dir.join("index"), git_dir.join("HEAD"), git_dir.join("logs/HEAD"), profile.clone(), profile.join("build")];
        for unit in units {
            paths.extend([profile.join(unit).join("fingerprint"), profile.join(unit), profile.join(unit).parent().unwrap().to_path_buf()]);
        }
        for path in paths.iter().filter(|path| path.exists()) {
            std::fs::File::open(path).unwrap().set_modified(then).unwrap();
        }
        path
    }

    #[test]
    fn cleanup_removes_idle_builds_in_cargos_unit_layout() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "init"]);
        let hours = |h: u64| Duration::from_secs(h * 3600);
        let idle = worktree_with_unit_build(&repo, "T-1", hours(30));
        let rebuilt = worktree_with_unit_build(&repo, "T-2", hours(30));
        let fingerprint = rebuilt.join("target/debug/build/lotar/0123abcd/fingerprint");
        std::fs::File::open(&fingerprint).unwrap().set_modified(SystemTime::now() - hours(1)).unwrap();
        let target = rebuilt.join("target");
        assert_eq!(cargo_profiles(&target), ["debug"]);
        let since = SystemTime::now().duration_since(last_work(&rebuilt, &target, &cargo_profiles(&target))).unwrap();
        assert!(since < hours(2), "a rebuilt unit's fingerprint counts as work: {since:?}");

        let removed = clean_idle_builds(&repo, "agent/", &HashSet::new(), hours(6), SystemTime::now(), || false);
        assert!(removed.iter().any(|line| line.contains("build profiles debug") && line.contains("T-1")), "{removed:?}");
        assert!(!idle.join("target/debug").exists(), "the idle build goes");
        assert!(rebuilt.join("target/debug/build/lotar/0123abcd/fingerprint").exists(), "a build from an hour ago stays");
    }

    #[test]
    fn cleanup_removes_idle_builds_oldest_first_and_spares_running_and_recent_ones() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "init"]);
        let hours = |h: u64| Duration::from_secs(h * 3600);
        let running = worktree_with_build(&repo, "T-1", hours(48));
        let oldest = worktree_with_build(&repo, "T-2", hours(30));
        let older = worktree_with_build(&repo, "T-3", hours(10));
        let recent = worktree_with_build(&repo, "T-4", hours(1));
        let running_branches: HashSet<String> = ["agent/T-1".to_string()].into();

        // Room after the first one: only the oldest idle build goes.
        let mut calls = 0;
        let removed = clean_idle_builds(&repo, "agent/", &running_branches, hours(6), SystemTime::now(), || {
            calls += 1;
            calls > 1
        });
        assert_eq!(removed.len(), 1, "{removed:?}");
        assert!(removed[0].contains("aarch64-apple-darwin/release, debug"), "{removed:?}");
        assert!(!oldest.join("target/debug").exists() && !oldest.join("target/aarch64-apple-darwin/release").exists());
        assert!(older.join("target/debug/deps/liblotar.rlib").exists());
        assert!(recent.join("target/debug/incremental").exists(), "with room after the idle builds, recent caches stay");
        let recent_profiles = cargo_profiles(&recent.join("target"));
        let recent_work = last_work(&recent, &recent.join("target"), &recent_profiles);

        // Never enough: every idle build goes, then the incremental caches of
        // recent builds with no running job (DEV-1131); the running one stays.
        let removed = clean_idle_builds(&repo, "agent/", &running_branches, hours(6), SystemTime::now(), || false);
        assert_eq!(removed.len(), 2, "{removed:?}");
        assert!(!older.join("target/debug").exists());
        assert!(removed[1].contains("incremental caches of aarch64-apple-darwin/release, debug"), "{removed:?}");
        assert!(running.join("target/debug/incremental/lotar-1/query-cache.bin").exists(), "a worktree with a running job stays untouched");
        assert!(recent.join("target/debug/deps/liblotar.rlib").exists(), "a build from an hour ago keeps its profiles");
        assert!(!recent.join("target/debug/incremental").exists() && !recent.join("target/aarch64-apple-darwin/release/incremental").exists());
        assert_eq!(
            last_work(&recent, &recent.join("target"), &recent_profiles),
            recent_work,
            "removing a cache doesn't make the build look newer, so it still goes once idle"
        );
        // The worktrees and their uncommitted work stay.
        for worktree in [&running, &oldest, &older, &recent] {
            assert_eq!(std::fs::read_to_string(worktree.join("notes.txt")).unwrap(), "uncommitted work");
            assert!(worktree.join("target").is_dir());
        }
    }

    /// DEV-1083: with the floor at 30 GB and cleanup at 55 GB, 40 GB free
    /// removes idle builds and holds no job; without the cleanup threshold
    /// nothing is removed over the floor.
    #[test]
    fn between_the_floor_and_the_cleanup_threshold_idle_builds_go_and_jobs_start() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let tasks_dir = repo.join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(repo.join(".gitignore"), ".tasks/\n").unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "init"]);
        let idle = worktree_with_build(&repo, "T-1", Duration::from_secs(30 * 3600));
        let config = crate::utils::paths::global_config_path(&tasks_dir);
        let gate = |clean_below_gb: u64| {
            std::fs::write(
                &config,
                format!(
                    "default:\n  project: T\nagent:\n  worktree:\n    enabled: true\n  disk_gate:\n    min_free_gb: 30\n    clean_below_gb: {clean_below_gb}\n"
                ),
            )
            .unwrap();
        };
        // SAFETY: test-local overrides (nextest runs each test in its own process).
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue"));
            std::env::set_var("LOTAR_DISK_FREE_GB", "40");
        }
        std::fs::create_dir_all(state_path(&tasks_dir).parent().unwrap()).unwrap();

        gate(0);
        clean(&tasks_dir);
        assert!(idle.join("target/debug/deps/liblotar.rlib").exists(), "over the floor with no cleanup threshold, the build stays");
        assert!(load(&state_path(&tasks_dir)).last_cleanup.is_none());

        gate(55);
        clean(&tasks_dir);
        assert!(!idle.join("target/debug").exists(), "under the cleanup threshold, the idle build goes");
        let cleanup = load(&state_path(&tasks_dir)).last_cleanup.unwrap();
        assert_eq!(cleanup.removed.len(), 1, "{cleanup:?}");
        assert_eq!(cleanup.free.as_deref(), Some("40.0 GB free (LOTAR_DISK_FREE_GB), floor 30 GB, cleanup under 55 GB"));
        assert!(check(&tasks_dir).is_none(), "over the floor, jobs start");
        assert_eq!(std::fs::read_to_string(idle.join("notes.txt")).unwrap(), "uncommitted work");
    }

    /// DEV-1236: under the cleanup threshold, the build root folder of a
    /// worktree that `git worktree remove` removed goes; a live worktree's
    /// folder stays.
    #[test]
    fn cleanup_deletes_build_root_folders_of_removed_worktrees() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let tasks_dir = repo.join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(repo.join(".gitignore"), ".tasks/\n").unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "init"]);
        let live = worktree_with_build(&repo, "T-1", Duration::from_secs(60));
        let removed = worktree_with_build(&repo, "T-2", Duration::from_secs(60));
        git(&repo, &["worktree", "remove", "--force", removed.to_str().unwrap()]);
        let builds = dir.path().join("builds");
        for name in ["T-1", "T-2"] {
            std::fs::create_dir_all(builds.join("repo").join(name).join("debug/deps")).unwrap();
        }
        std::fs::write(
            crate::utils::paths::global_config_path(&tasks_dir),
            format!(
                "default:\n  project: T\nagent:\n  worktree:\n    enabled: true\n    build_root: {}\n  disk_gate:\n    min_free_gb: 30\n    clean_below_gb: 55\n",
                builds.display()
            ),
        )
        .unwrap();
        // SAFETY: test-local overrides (nextest runs each test in its own process).
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path().join("queue"));
            std::env::set_var("LOTAR_DISK_FREE_GB", "40");
        }
        std::fs::create_dir_all(state_path(&tasks_dir).parent().unwrap()).unwrap();

        clean(&tasks_dir);
        assert!(!builds.join("repo/T-2").exists(), "the removed worktree's build folder goes");
        assert!(builds.join("repo/T-1/debug/deps").is_dir(), "the live worktree's build folder stays");
        assert_eq!(std::fs::read_to_string(live.join("notes.txt")).unwrap(), "uncommitted work");
        let cleanup = load(&state_path(&tasks_dir)).last_cleanup.unwrap();
        assert!(cleanup.removed.iter().any(|line| line.starts_with("removed the build folder ") && line.ends_with("T-2 of a removed worktree")), "{cleanup:?}");
    }

    #[test]
    fn profiles_are_the_folders_with_a_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        for path in [
            "debug/.fingerprint",
            "x86_64-unknown-linux-gnu/debug/.fingerprint",
            "release/build/lotar/0123abcd/fingerprint",
            "aarch64-apple-darwin/release/build/serde/4567ef01/fingerprint",
            "web/assets",
            "tmp/build/x/y/out",
        ] {
            std::fs::create_dir_all(target.join(path)).unwrap();
        }
        assert_eq!(cargo_profiles(&target), ["aarch64-apple-darwin/release", "debug", "release", "x86_64-unknown-linux-gnu/debug"]);
        assert!(cargo_profiles(&dir.path().join("missing")).is_empty());
    }
}
