//! Running agent jobs, visible to every process (DEV-279).
//!
//! Jobs live in the memory of the process that runs them (`lotar serve`,
//! the queue worker, an MCP session, `agent run --wait`). Each one also
//! leaves a small record next to the agent queue, so other processes can
//! see it (status/assignee guards, `agent list-running`, worktree cleanup)
//! and ask for it to be cancelled, without depending on the
//! `lotar-agent-wrapper` binary. A record whose owning process is gone is
//! an orphan: it no longer counts as running, and stays until the next
//! worker or server [`claim`]s the job and finishes it (DEV-378).

use crate::api_types::JobOutcomeField;
use crate::trust::CommandSource;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveJob {
    pub job_id: String,
    pub ticket_id: String,
    pub runner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Process that runs the job and holds its in-memory state.
    pub owner_pid: u32,
    /// When the owner started ([`process_started`]): with its pid it names
    /// one process, as a pid alone is reused (DEV-1194). Records written
    /// before have none: their pid alone counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_started: Option<u64>,
    /// The runner process (its own process group on Unix).
    pub child_pid: u32,
    /// When `child_pid` started ([`process_started`]), so a takeover ends
    /// that runner and not a later process with its pid (DEV-1188). Records
    /// written before have none: their runner is left alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_started: Option<u64>,
    /// The merge step (a check, a push) lotar runs for the job right now, in
    /// a process group of its own, so a takeover ends it (DEV-1188).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<OwnedProcess>,
    pub started_at: String,
    /// The runner's session (a T3 Code thread id), so a job whose process
    /// died can be finished from the thread's state (DEV-378).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The job started as a merge job, so a takeover runs it as one, also
    /// when the ticket has moved on since (DEV-544).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge: bool,
    /// The ticket's assignee when the job started (empty: none), so a
    /// process that takes the job over sees whether the agent handed the
    /// ticket back (DEV-516) or something moved it on (DEV-566).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_at_start: Option<String>,
    /// The job sets up its worktree and has no job log yet, so a takeover
    /// fails it for that and writes the log (DEV-598).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_setup: bool,
    /// What the job was started with, so a takeover whose session can't be
    /// resumed runs the job again instead of failing it (DEV-734).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<crate::api_types::AgentJobCreateRequest>,
    /// The request before a usage fallback moved the job to another
    /// provider, so a takeover's pause retries on the profile's usual route
    /// (DEV-963).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unrouted_request: Option<crate::api_types::AgentJobCreateRequest>,
    /// The job goes to its usage fallback no earlier than this, so a
    /// takeover's pause doesn't send it there before the fallback provider
    /// resets (DEV-963, DEV-1018).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_not_before: Option<String>,
    /// The fallback providers whose limits the job keeps off, so a
    /// takeover's retry still takes the other fallback entries (DEV-1092,
    /// DEV-1133). Records written before have none: every entry waits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_limited: Vec<crate::services::agent_queue_service::FallbackLimit>,
    /// The agent host the job runs on (DEV-901): it holds a slot there, none
    /// on the Mac.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The provider the job runs on (`claude`, `codex`, else the runner's
    /// name), which `agent.provider_gate` counts (DEV-987). Records written
    /// before have none: their runner is read instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Since when the job has been starting its agent's session; `None` once the session runs, and for a job
    /// without one (`command`) (DEV-1046).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting_since: Option<String>,
}

/// A process lotar started for a job, named by its pid and when it started
/// ([`process_started`]), as a pid alone is reused (DEV-1188).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct OwnedProcess {
    pub pid: u32,
    pub started: u64,
}

impl OwnedProcess {
    /// The running process `pid`, `None` when it is gone or can't be read.
    pub fn of(pid: u32) -> Option<Self> {
        process_started(pid).map(|started| Self { pid, started })
    }

    /// End the process with its process group and every process below it,
    /// when it is still the one started then. Whether it ended it.
    pub fn end(self) -> bool {
        if self.pid == 0 || self.pid == std::process::id() || process_started(self.pid) != Some(self.started) {
            return false;
        }
        crate::utils::git::kill_process_tree(self.pid);
        true
    }
}

/// What a ticket should be when its job ends, set while the job ran
/// (DEV-320). An empty assignee clears it.
pub type JobOutcome = crate::api_types::JobOutcome;

pub(super) fn dir(tasks_dir: &Path) -> PathBuf {
    let canonical = crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir);
    crate::services::agent_queue_service::queue_dir().join(format!("active-{}", crate::services::agent_queue_service::queue_hash(&canonical)))
}

/// A record as written: the job and the tasks folder it belongs to, so
/// `agent list-running --all` can name it (DEV-763). Records written
/// before have no folder.
#[derive(Serialize)]
struct StampedRef<'a> {
    #[serde(flatten)]
    job: &'a ActiveJob,
    tasks_dir: String,
}

#[derive(Clone, Deserialize)]
struct Stamped {
    #[serde(flatten)]
    job: ActiveJob,
    #[serde(default)]
    tasks_dir: Option<String>,
}

fn record_json(tasks_dir: &Path, job: &ActiveJob) -> serde_json::Result<String> {
    let canonical = tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf());
    serde_json::to_string(&StampedRef { job, tasks_dir: canonical.to_string_lossy().into_owned() })
}

fn safe_name(job_id: &str) -> Option<&str> {
    (!job_id.is_empty() && job_id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))).then_some(job_id)
}

pub fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks that the process exists.
        let result = unsafe { libc::kill(pid as i32, 0) };
        (result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)) && !process_zombie(pid)
    }
    #[cfg(not(unix))]
    {
        // If the process list cannot be read, assume the job still runs:
        // a live job is never treated as gone and started twice.
        let Ok(mut system) = sysinfo::System::new() else {
            return true;
        };
        let pid = sysinfo::Pid::from_u32(pid);
        system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
        system.process(pid).is_some()
    }
}

/// Whether the process `pid`, as a test's script wrote it, stops running
/// within ten seconds. An orphan's new parent may reap it late, so a zombie
/// counts as stopped (DEV-1879). A test's process must live longer than that.
#[cfg(all(unix, test))]
pub(crate) fn stops_running(pid: &str) -> bool {
    let pid = pid.trim().parse().expect("a pid");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while process_alive(pid) {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    true
}

/// `pid` has exited and waits for its parent to reap it: `kill(pid, 0)`
/// still succeeds, but it runs nothing and holds nothing (DEV-1350).
#[cfg(target_os = "macos")]
fn process_zombie(pid: u32) -> bool {
    /// `p_stat` in `extern_proc`, the start of `kinfo_proc` (64-bit).
    const P_STAT_OFFSET: usize = 36;
    const SZOMB: u8 = 5;
    macos_kinfo_proc(pid).is_some_and(|(buffer, len)| len > P_STAT_OFFSET && buffer[P_STAT_OFFSET] == SZOMB)
}

/// `pid` has exited and waits for its parent to reap it: state `Z` in
/// `/proc/<pid>/stat` (DEV-1350).
#[cfg(all(unix, not(target_os = "macos")))]
fn process_zombie(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')))
}

/// The process `pid` that started at `started` still runs: its pid is
/// alive and, when its start time is known, that process started then. A
/// pid reused after a crash or reboot is another process (DEV-1052,
/// DEV-1194). A start time that can't be read counts as the same: a live
/// job is never started twice. Start times within
/// `OWNER_START_TOLERANCE_SECS` match: Linux derives them from the boot
/// time, which moves when the wall clock is stepped (DEV-1120).
/// Asked once per process in a [`ReadOnce`] scope: each served folder's
/// queue judges every job of the machine (DEV-2566).
pub fn owner_alive(pid: u32, started: Option<u64>) -> bool {
    once(|reads| &mut reads.owners, &(pid, started), || look_at_owner(pid, started))
}

/// How often a process was looked at for [`owner_alive`], for tests of what
/// asks (DEV-2566).
#[cfg(any(test, feature = "test-support"))]
pub static OWNER_LOOKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn look_at_owner(pid: u32, started: Option<u64>) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    OWNER_LOOKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    process_alive(pid) && started.is_none_or(|started| process_started(pid).is_none_or(|now| now.abs_diff(started) <= OWNER_START_TOLERANCE_SECS))
}

const OWNER_START_TOLERANCE_SECS: u64 = 5;

/// The process `pid` that claimed a record at `claimed` (seconds since the
/// epoch) still runs: its pid is alive and, when both times are known, the
/// process started no later than the claim. For records that store no
/// start time, such as harnessmux sessions (DEV-1230); unknown counts as
/// alive, as in [`owner_alive`].
pub fn owner_alive_since(pid: u32, claimed: Option<u64>) -> bool {
    process_alive(pid) && claimed.is_none_or(|claimed| process_started(pid).is_none_or(|now| now <= claimed.saturating_add(OWNER_START_TOLERANCE_SECS)))
}

/// When this process started ([`process_started`]), read once.
pub fn own_started() -> Option<u64> {
    static STARTED: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *STARTED.get_or_init(|| process_started(std::process::id()))
}

/// The job's owner still runs ([`owner_alive`]).
pub fn job_owner_alive(job: &ActiveJob) -> bool {
    owner_alive(job.owner_pid, job.owner_started)
}

/// When the process `pid` started, in seconds since the epoch: with its
/// pid it names one process, as a pid alone is reused (DEV-1052). `None`
/// when the process is gone or the process list can't be read.
pub fn process_started(pid: u32) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        macos_process_started(pid)
    }
    #[cfg(not(target_os = "macos"))]
    {
        sysinfo_process_started(pid)
    }
}

/// `sysctl(KERN_PROC_PID)`, which also reads processes of other users,
/// root's included, where `proc_pidinfo` (and so `sysinfo`) reads nothing
/// (DEV-1194). The start time leads the record: `kinfo_proc` begins with
/// `extern_proc`, whose first field is `p_starttime`, a `timeval`.
#[cfg(target_os = "macos")]
fn macos_process_started(pid: u32) -> Option<u64> {
    let (buffer, len) = macos_kinfo_proc(pid)?;
    if len < 8 {
        return None;
    }
    let seconds = i64::from_ne_bytes(buffer.get(..8)?.try_into().ok()?);
    u64::try_from(seconds).ok().filter(|&seconds| seconds > 0)
}

/// The raw `kinfo_proc` of `pid` and its length, from `sysctl(KERN_PROC_PID)`;
/// `None` when the call fails. A gone pid yields length 0.
#[cfg(target_os = "macos")]
fn macos_kinfo_proc(pid: u32) -> Option<([u8; 1024], usize)> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, i32::try_from(pid).ok()?];
    let mut buffer = [0u8; 1024];
    let mut len = buffer.len();
    // SAFETY: `buffer` holds `len` writable bytes; sysctl writes at most that many and sets `len`.
    let result = unsafe { libc::sysctl(mib.as_mut_ptr(), 4, buffer.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    (result == 0).then_some((buffer, len))
}

#[cfg(not(target_os = "macos"))]
fn sysinfo_process_started(pid: u32) -> Option<u64> {
    let mut system = sysinfo::System::new().ok()?;
    let pid = sysinfo::Pid::from_u32(pid);
    system.refresh_processes_specifics(sysinfo::ProcessesToUpdate::Some(&[pid]), false, sysinfo::ProcessRefreshKind::nothing());
    system.process(pid).map(sysinfo::Process::start_time)
}

pub fn register(tasks_dir: &Path, job: &ActiveJob) {
    let Some(name) = safe_name(&job.job_id) else {
        return;
    };
    let dir = dir(tasks_dir);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Ok(json) = record_json(tasks_dir, job) {
        let _ = crate::storage::safety::atomic_write_file(&dir.join(format!("{name}.json")), &json);
    }
}

/// Write a `command` runner's prompt to a file only this user can read
/// (`LOTAR_AGENT_PROMPT_FILE`, DEV-542). It stays while the job's program
/// runs, also when this process exits first, and goes with the record.
pub fn write_prompt(tasks_dir: &Path, job_id: &str, prompt: &str) -> std::io::Result<PathBuf> {
    let name = safe_name(job_id).ok_or_else(|| std::io::Error::other(format!("Invalid job id '{job_id}'")))?;
    let dir = dir(tasks_dir);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{name}.prompt"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    std::io::Write::write_all(&mut options.open(&path)?, prompt.as_bytes())?;
    Ok(path)
}

pub fn unregister(tasks_dir: &Path, job_id: &str) {
    crate::services::job_identity::revoke(job_id);
    let Some(name) = safe_name(job_id) else {
        return;
    };
    let dir = dir(tasks_dir);
    let _ = std::fs::remove_file(dir.join(format!("{name}.json")));
    let _ = std::fs::remove_file(dir.join(format!("{name}.cancel")));
    let _ = std::fs::remove_file(dir.join(format!("{name}.prompt")));
    let _ = std::fs::remove_file(dir.join(format!("{name}.queued")));
    let _ = std::fs::remove_file(dir.join(format!("{name}.macwait")));
    let _ = std::fs::remove_file(dir.join(format!("{name}.mergeslot")));
    let _ = std::fs::remove_file(ending_path(&dir, name));
    let _ = std::fs::remove_file(woken_path(&dir, name));
    let _lock = lock_outcome(&dir, name);
    mark_ended(&dir, name);
    let _ = std::fs::remove_file(dir.join(format!("{name}.outcome.json")));
}

fn ending_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.ending"))
}

/// The job's work is over and its end rules run from now on: it doesn't read
/// the ticket again, so an agent assigned by a command of those rules needs
/// a job of its own (DEV-1621).
pub fn mark_ending(tasks_dir: &Path, job_id: &str) {
    if let Some(name) = safe_name(job_id) {
        let dir = dir(tasks_dir);
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(ending_path(&dir, name), b"");
        }
    }
}

/// Whether the job only runs its end rules ([`mark_ending`]).
pub fn is_ending(tasks_dir: &Path, job_id: &str) -> bool {
    safe_name(job_id).is_some_and(|name| ending_path(&dir(tasks_dir), name).exists())
}

fn woken_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.woken"))
}

/// The job follows the thread's run `run`, which a background task started
/// while the job's retry after a usage limit waits in the queue (DEV-2222).
pub fn mark_woken(tasks_dir: &Path, job_id: &str, run: &str) {
    if let Some(name) = safe_name(job_id) {
        let dir = dir(tasks_dir);
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(woken_path(&dir, name), run);
        }
    }
}

/// The run a background task started that the job follows ([`mark_woken`]).
pub fn woken_run(tasks_dir: &Path, job_id: &str) -> Option<String> {
    std::fs::read_to_string(woken_path(&dir(tasks_dir), safe_name(job_id)?)).ok()
}

/// How long an ended job's marker stays: far longer than any update that
/// checked for the job before it ended takes to record its outcome.
const ENDED_MARKER_TTL: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Times a ticket's job may run again after a takeover found it before its
/// session (DEV-1178) within [`TAKEOVER_WINDOW`] of the last one.
pub const MAX_TAKEOVER_RERUNS: u32 = 3;
const TAKEOVER_WINDOW: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Count a takeover's rerun of `ticket_id`'s job: `false` once it ran again
/// [`MAX_TAKEOVER_RERUNS`] times, each within [`TAKEOVER_WINDOW`] of the
/// one before, so a job whose own step ends its lotar process doesn't loop.
pub fn count_takeover_rerun(tasks_dir: &Path, ticket_id: &str) -> bool {
    let Some(name) = safe_name(ticket_id) else {
        return false;
    };
    let dir = dir(tasks_dir);
    let path = dir.join(format!("{name}.takeovers"));
    let recent = std::fs::metadata(&path).and_then(|meta| meta.modified()).is_ok_and(|at| at.elapsed().unwrap_or_default() < TAKEOVER_WINDOW);
    let count = if recent { std::fs::read_to_string(&path).ok().and_then(|text| text.trim().parse::<u32>().ok()).unwrap_or(0) } else { 0 };
    if count >= MAX_TAKEOVER_RERUNS {
        return false;
    }
    std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, (count + 1).to_string())).is_ok()
}

/// Reset `ticket_id`'s takeover reruns: its job ended in its own process,
/// so a later takeover starts counting anew (DEV-1246).
pub fn clear_takeover_reruns(tasks_dir: &Path, ticket_id: &str) {
    if let Some(name) = safe_name(ticket_id) {
        let _ = std::fs::remove_file(dir(tasks_dir).join(format!("{name}.takeovers")));
    }
    clear_setup_rerun(tasks_dir, ticket_id);
    clear_merge_ci_push(tasks_dir, ticket_id);
}

/// The commit a ticket's merge pushed for its CI run, so the merge that runs
/// again after its process exited waits for that run (DEV-2224).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct MergeCiPush {
    pub commit: String,
    pub workflow: String,
    /// The checks the run stands for.
    pub checks: Vec<String>,
    /// RFC 3339.
    pub pushed_at: String,
}

fn merge_ci_path(tasks_dir: &Path, ticket_id: &str) -> Option<PathBuf> {
    safe_name(ticket_id).map(|name| dir(tasks_dir).join(format!("{name}.mergeci")))
}

/// Note `ticket_id`'s push for CI, in place of an earlier one. Without the
/// note, a merge that runs again starts a new run.
pub fn note_merge_ci_push(tasks_dir: &Path, ticket_id: &str, push: &MergeCiPush) {
    if let Some(path) = merge_ci_path(tasks_dir, ticket_id) {
        write_note(tasks_dir, &path, push);
    }
}

/// The push a merge of `ticket_id` that didn't end made for CI, within
/// [`TAKEOVER_WINDOW`].
pub fn merge_ci_push(tasks_dir: &Path, ticket_id: &str) -> Option<MergeCiPush> {
    recent_note(&merge_ci_path(tasks_dir, ticket_id)?)
}

/// What a waiting merge knows of the run that checked it with others
/// (DEV-2243): its own merge lands without another run while its files are
/// `commit`'s.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct MergeGroupCheck {
    /// The ticket's branch when the group was made.
    pub tip: String,
    /// Its commit in the group.
    pub commit: String,
    /// What `commit` was made on: the group's commit before it, or main's.
    pub onto: String,
    /// The group's last commit, which the checks passed on.
    pub checked: String,
    /// The group's tickets, in the order they land.
    pub tickets: Vec<String>,
    /// The checks that passed.
    pub checks: Vec<String>,
}

fn merge_group_path(tasks_dir: &Path, ticket_id: &str) -> Option<PathBuf> {
    safe_name(ticket_id).map(|name| dir(tasks_dir).join(format!("{name}.mergegroup")))
}

/// Note the group run that checked `ticket_id`, in place of an earlier one.
/// Without the note, its merge runs the checks itself.
pub fn note_merge_group_check(tasks_dir: &Path, ticket_id: &str, check: &MergeGroupCheck) {
    if let Some(path) = merge_group_path(tasks_dir, ticket_id) {
        write_note(tasks_dir, &path, check);
    }
}

/// The group run that checked `ticket_id`, within [`TAKEOVER_WINDOW`].
pub fn merge_group_check(tasks_dir: &Path, ticket_id: &str) -> Option<MergeGroupCheck> {
    recent_note(&merge_group_path(tasks_dir, ticket_id)?)
}

/// The ticket's merge ended: a later one is checked anew.
pub fn clear_merge_group_check(tasks_dir: &Path, ticket_id: &str) {
    if let Some(path) = merge_group_path(tasks_dir, ticket_id) {
        let _ = std::fs::remove_file(path);
    }
}

/// The tickets of a group whose checks failed, each with its branch's
/// commit then: at least one of them breaks (DEV-2243).
pub type FailedMergeGroup = Vec<(String, String)>;

fn failed_merge_groups_path(tasks_dir: &Path) -> PathBuf {
    dir(tasks_dir).join("merge-groups.failed")
}

/// The groups of the folder's merges that failed, within
/// [`TAKEOVER_WINDOW`] of the last one.
pub fn failed_merge_groups(tasks_dir: &Path) -> Vec<FailedMergeGroup> {
    recent_note(&failed_merge_groups_path(tasks_dir)).unwrap_or_default()
}

pub fn note_failed_merge_groups(tasks_dir: &Path, groups: &[FailedMergeGroup]) {
    let path = failed_merge_groups_path(tasks_dir);
    if groups.is_empty() {
        let _ = std::fs::remove_file(path);
    } else {
        write_note(tasks_dir, &path, &groups);
    }
}

fn write_note(tasks_dir: &Path, path: &Path, note: &impl Serialize) {
    if let Ok(text) = serde_json::to_string(note) {
        let _ = std::fs::create_dir_all(dir(tasks_dir)).and_then(|()| std::fs::write(path, text));
    }
}

/// The note at `path`, written within [`TAKEOVER_WINDOW`].
fn recent_note<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let recent = std::fs::metadata(path).and_then(|meta| meta.modified()).is_ok_and(|at| at.elapsed().unwrap_or_default() < TAKEOVER_WINDOW);
    if !recent {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The merge is done with that push's run.
pub fn clear_merge_ci_push(tasks_dir: &Path, ticket_id: &str) {
    if let Some(path) = merge_ci_path(tasks_dir, ticket_id) {
        let _ = std::fs::remove_file(path);
    }
}

/// Note that `ticket_id`'s job for `agent` (a profile or runner), cut off in
/// its worktree setup, starts again (DEV-1835): `false` when that rerun was
/// cut off too, within [`TAKEOVER_WINDOW`], so the job doesn't loop. The
/// note goes then, and the ticket's next job counts anew.
pub fn note_setup_rerun(tasks_dir: &Path, ticket_id: &str, agent: &str) -> bool {
    let Some(name) = safe_name(ticket_id) else {
        return false;
    };
    let dir = dir(tasks_dir);
    let path = dir.join(format!("{name}.setups"));
    let recent = std::fs::metadata(&path).and_then(|meta| meta.modified()).is_ok_and(|at| at.elapsed().unwrap_or_default() < TAKEOVER_WINDOW);
    if recent && std::fs::read_to_string(&path).is_ok_and(|noted| noted == agent) {
        let _ = std::fs::remove_file(&path);
        return false;
    }
    std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, agent)).is_ok()
}

/// `ticket_id`'s job got through its worktree setup, or ended there by itself.
pub fn clear_setup_rerun(tasks_dir: &Path, ticket_id: &str) {
    if let Some(name) = safe_name(ticket_id) {
        let _ = std::fs::remove_file(dir(tasks_dir).join(format!("{name}.setups")));
    }
}

fn lock_outcome(dir: &Path, name: &str) -> std::io::Result<crate::storage::safety::StorageLock> {
    crate::storage::safety::acquire_storage_lock_within(dir, &format!("{name}.outcome"), std::time::Duration::from_secs(5))
}

/// Marks the job as ended, so [`record_outcome`] refuses it (DEV-350).
fn mark_ended(dir: &Path, name: &str) {
    if std::fs::create_dir_all(dir).is_ok() {
        let _ = std::fs::write(dir.join(format!("{name}.ended")), b"");
    }
}

/// Record a status and/or assignee change made while the job runs; it is
/// applied when the job ends instead of the end rules' `set` (DEV-320).
/// Later values replace earlier ones per field; a field in `cleared` drops
/// its recorded value (DEV-340). Returns the change as recorded: `cleared`
/// keeps only fields that held a value, or `None` when the job has
/// already ended: nobody would apply the outcome, so the caller applies the
/// change directly (DEV-350).
pub fn record_outcome(tasks_dir: &Path, outcome: &JobOutcome) -> std::io::Result<Option<JobOutcome>> {
    let Some(name) = safe_name(&outcome.holder) else {
        return Err(std::io::Error::other(format!("invalid job id '{}'", outcome.holder)));
    };
    let dir = dir(tasks_dir);
    std::fs::create_dir_all(&dir)?;
    let _lock = lock_outcome(&dir, name)?;
    if dir.join(format!("{name}.ended")).exists() {
        return Ok(None);
    }
    let path = dir.join(format!("{name}.outcome.json"));
    let mut merged = read_outcome(&path).unwrap_or_else(|| JobOutcome { holder: outcome.holder.clone(), ..JobOutcome::default() });
    let mut recorded = outcome.clone();
    recorded.cleared.retain(|field| {
        let slot = match field {
            JobOutcomeField::Status => &mut merged.status,
            JobOutcomeField::Assignee => &mut merged.assignee,
        };
        slot.take().is_some()
    });
    if outcome.status.is_some() {
        merged.status = outcome.status.clone();
    }
    if outcome.assignee.is_some() {
        merged.assignee = outcome.assignee.clone();
        merged.keep_assignee = outcome.keep_assignee;
    }
    if merged.is_empty() {
        match std::fs::remove_file(&path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    } else {
        let json = serde_json::to_string(&merged).map_err(std::io::Error::other)?;
        crate::storage::safety::atomic_write_file(&path, &json)?;
    }
    Ok(Some(recorded))
}

/// The outcome recorded so far, without consuming it.
pub fn peek_outcome(tasks_dir: &Path, job_id: &str) -> Option<JobOutcome> {
    let name = safe_name(job_id)?;
    read_outcome(&dir(tasks_dir).join(format!("{name}.outcome.json")))
}

/// End the job's guard and read its recorded outcome, which stays for the
/// job's end: a paused job's retry carries the outcome, and a change made
/// from now on, while the paused job still ends, applies directly instead
/// of being recorded for a job that no longer reads it (DEV-752).
pub fn close_outcome(tasks_dir: &Path, job_id: &str) -> Option<JobOutcome> {
    let name = safe_name(job_id)?;
    let dir = dir(tasks_dir);
    let _lock = lock_outcome(&dir, name);
    mark_ended(&dir, name);
    read_outcome(&dir.join(format!("{name}.outcome.json")))
}

/// Reopen the guard [`close_outcome`] ended: the job's pause or retry
/// wasn't saved, so it fails and its end applies the outcome after all
/// (DEV-756). `keep` decides what of the outcome still applies (a field the
/// ticket changed in since the close stays as it is); `None` drops it.
pub fn reopen_outcome(tasks_dir: &Path, job_id: &str, keep: impl FnOnce(JobOutcome) -> Option<JobOutcome>) {
    let Some(name) = safe_name(job_id) else {
        return;
    };
    let dir = dir(tasks_dir);
    let _lock = lock_outcome(&dir, name);
    let _ = std::fs::remove_file(dir.join(format!("{name}.ended")));
    let path = dir.join(format!("{name}.outcome.json"));
    let Some(outcome) = read_outcome(&path) else {
        return;
    };
    match keep(outcome).filter(|outcome| !outcome.is_empty()) {
        Some(outcome) => {
            if let Ok(json) = serde_json::to_string(&outcome) {
                let _ = crate::storage::safety::atomic_write_file(&path, &json);
            }
        }
        None => {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// End the job's guard and hand back its recorded outcome. A change that
/// records its outcome after the read below is refused by [`record_outcome`]
/// and applied directly by its caller. The record goes last: a process that
/// exits before the outcome is saved as pending leaves it to the takeover
/// (DEV-2045).
///
/// The outcome stays on disk as pending until [`settle_outcome`] (DEV-467):
/// if its end can't apply it, or its process dies first, a later worker or
/// server applies it ([`pending_outcomes`]). `keep` decides what of it
/// still applies before it is kept (DEV-528's agent-reporter hand-back), so a
/// later worker or server applies only that; `None` drops it.
pub fn end_and_take_outcome(tasks_dir: &Path, job_id: &str, ticket_id: &str, keep: impl FnOnce(JobOutcome) -> Option<JobOutcome>) -> Option<JobOutcome> {
    let name = safe_name(job_id)?;
    let dir = dir(tasks_dir);
    let record = dir.join(format!("{name}.json"));
    let _lock = lock_outcome(&dir, name);
    mark_ended(&dir, name);
    let path = dir.join(format!("{name}.outcome.json"));
    let Some(outcome) = read_outcome(&path).and_then(keep) else {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(record);
        return None;
    };
    let pending = PendingOutcome {
        ticket_id: ticket_id.to_string(),
        outcome: outcome.clone(),
        owner_pid: std::process::id(),
        owner_started: own_started(),
        deferred: false,
        before: None,
    };
    if write_pending(&dir, name, &pending).is_ok() {
        let _ = std::fs::remove_file(&path);
    }
    let _ = std::fs::remove_file(record);
    Some(outcome)
}

/// End the job's guard and take its recorded outcome off disk for a job end
/// that keeps it itself, to run later (DEV-1201): its config or ticket
/// couldn't be read. A change after this applies directly, as for any
/// ended job; [`restore_outcome`] puts it back for the end's replay.
pub fn end_and_hold_outcome(tasks_dir: &Path, job_id: &str) -> Option<JobOutcome> {
    let name = safe_name(job_id)?;
    let dir = dir(tasks_dir);
    let _ = std::fs::remove_file(dir.join(format!("{name}.json")));
    let _lock = lock_outcome(&dir, name);
    mark_ended(&dir, name);
    let path = dir.join(format!("{name}.outcome.json"));
    let outcome = read_outcome(&path);
    let _ = std::fs::remove_file(&path);
    outcome
}

/// Put back an outcome [`end_and_hold_outcome`] took, for its job end's replay.
pub fn restore_outcome(tasks_dir: &Path, outcome: &JobOutcome) -> std::io::Result<()> {
    let Some(name) = safe_name(&outcome.holder) else {
        return Err(std::io::Error::other(format!("invalid job id '{}'", outcome.holder)));
    };
    let dir = dir(tasks_dir);
    std::fs::create_dir_all(&dir)?;
    let _lock = lock_outcome(&dir, name)?;
    let json = serde_json::to_string(outcome).map_err(std::io::Error::other)?;
    crate::storage::safety::atomic_write_file(&dir.join(format!("{name}.outcome.json")), &json)
}

/// Leave the outcome a kept job end still has to a worker or server, as
/// [`end_and_take_outcome`] and [`defer_outcome`] would, and drop the copy
/// [`restore_outcome`] put back for a replay an exit cut off (DEV-2056).
pub fn leave_outcome(tasks_dir: &Path, job_id: &str, ticket_id: &str, outcome: Option<JobOutcome>) -> std::io::Result<()> {
    let Some(name) = safe_name(job_id) else {
        return Err(std::io::Error::other(format!("invalid job id '{job_id}'")));
    };
    let dir = dir(tasks_dir);
    std::fs::create_dir_all(&dir)?;
    let _lock = lock_outcome(&dir, name)?;
    if let Some(outcome) = outcome {
        let pending = PendingOutcome {
            ticket_id: ticket_id.to_string(),
            outcome,
            owner_pid: std::process::id(),
            owner_started: own_started(),
            deferred: true,
            before: None,
        };
        write_pending(&dir, name, &pending)?;
    }
    let _ = std::fs::remove_file(dir.join(format!("{name}.outcome.json")));
    Ok(())
}

/// The ticket right before a job's end changes it, saved first (DEV-2296): a
/// process that finds it knows the change was cut off, and tells what that
/// change did from what happened to the ticket since.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TicketBefore {
    pub ticket: Box<crate::api_types::TaskDTO>,
    pub at: String,
}

impl TicketBefore {
    pub fn of(ticket: crate::api_types::TaskDTO) -> Self {
        Self { ticket: Box::new(ticket), at: crate::utils::time::now_rfc3339() }
    }

    /// The changes of status or assignee since, one list per update.
    pub fn moves<'a>(&self, ticket: &'a crate::api_types::TaskDTO) -> Vec<Vec<&'a crate::types::TaskChange>> {
        let moves = ticket.history.iter().skip(self.ticket.history.len());
        moves
            .map(|entry| entry.changes.iter().filter(|change| matches!(change.field.as_str(), "status" | "assignee")).collect::<Vec<_>>())
            .filter(|changes| !changes.is_empty())
            .collect()
    }
}

/// An outcome its job's end took but hasn't applied yet (DEV-467).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingOutcome {
    pub ticket_id: String,
    pub outcome: JobOutcome,
    /// The process that ended the job and applies the outcome.
    pub owner_pid: u32,
    /// When that process started ([`ActiveJob::owner_started`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_started: Option<u64>,
    /// The owner couldn't apply it and left it to a later worker or server.
    #[serde(default)]
    pub deferred: bool,
    /// Set once the outcome is being applied, until the agent it assigns has
    /// its job (DEV-2296).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<TicketBefore>,
}

fn pending_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.pending.json"))
}

fn write_pending(dir: &Path, name: &str, pending: &PendingOutcome) -> std::io::Result<()> {
    let json = serde_json::to_string(pending).map_err(std::io::Error::other)?;
    crate::storage::safety::atomic_write_file(&pending_path(dir, name), &json)
}

/// The outcome was applied, or can never be: forget it.
pub fn settle_outcome(tasks_dir: &Path, job_id: &str) {
    if let Some(name) = safe_name(job_id) {
        let _ = std::fs::remove_file(pending_path(&dir(tasks_dir), name));
    }
}

/// The outcome couldn't be applied yet: leave it to the next worker or server.
pub fn defer_outcome(tasks_dir: &Path, job_id: &str) {
    let Some(name) = safe_name(job_id) else {
        return;
    };
    let dir = dir(tasks_dir);
    if let Some(pending) = read_pending(&dir, name) {
        let _ = write_pending(&dir, name, &PendingOutcome { deferred: true, before: None, ..pending });
    }
}

/// The outcome is about to change `ticket`: a process that takes it over
/// after an exit goes on from there (DEV-2296).
pub fn note_applying(tasks_dir: &Path, job_id: &str, ticket: &crate::api_types::TaskDTO) -> std::io::Result<()> {
    let dir = dir(tasks_dir);
    match safe_name(job_id).and_then(|name| Some((name, read_pending(&dir, name)?))) {
        Some((name, pending)) => write_pending(&dir, name, &PendingOutcome { before: Some(TicketBefore::of(ticket.clone())), ..pending }),
        None => Ok(()),
    }
}

/// Lock a pending outcome and read it again: `None` when another process
/// settled it meanwhile, or applies it now (DEV-2296).
pub fn lock_pending(tasks_dir: &Path, job_id: &str) -> Option<(crate::storage::safety::StorageLock, PendingOutcome)> {
    let name = safe_name(job_id)?;
    let dir = dir(tasks_dir);
    let lock = crate::storage::safety::acquire_storage_lock(&dir, &format!("{name}.pending")).ok()?;
    Some((lock, read_pending(&dir, name)?))
}

/// Leave the outcome as an exit of its job's process would.
#[cfg(test)]
pub(crate) fn orphan_pending_outcome(tasks_dir: &Path, job_id: &str) {
    let dir = dir(tasks_dir);
    if let Some(pending) = read_pending(&dir, job_id) {
        write_pending(&dir, job_id, &PendingOutcome { owner_pid: 0, owner_started: None, ..pending }).expect("pending outcome");
    }
}

fn read_pending(dir: &Path, name: &str) -> Option<PendingOutcome> {
    std::fs::read_to_string(pending_path(dir, name)).ok().and_then(|json| serde_json::from_str(&json).ok())
}

/// Outcomes left to this process: deferred, or their owner exited first.
pub fn pending_outcomes(tasks_dir: &Path) -> Vec<PendingOutcome> {
    let Ok(entries) = std::fs::read_dir(dir(tasks_dir)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(|name| name.ends_with(".pending.json")))
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok().and_then(|json| serde_json::from_str::<PendingOutcome>(&json).ok()))
        .filter(|pending| pending.deferred || !owner_alive(pending.owner_pid, pending.owner_started))
        .collect()
}

fn read_outcome(path: &Path) -> Option<JobOutcome> {
    std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok())
}

/// Every record, live or orphaned; expired end markers and takeover
/// counters are removed on the way, stale lock files now and then
/// ([`sweep_stale_locks`]).
pub(super) fn records(tasks_dir: &Path) -> Vec<ActiveJob> {
    records_in(&dir(tasks_dir)).into_iter().map(|record| record.job).collect()
}

fn records_in(dir: &Path) -> Vec<Stamped> {
    sweep_stale_locks();
    let folder = folder(dir);
    folder.records.get_or_init(|| read_records(&folder.paths)).clone()
}

fn read_records(paths: &[PathBuf]) -> Vec<Stamped> {
    let mut jobs = Vec::new();
    for path in paths {
        let ttl = match path.extension().and_then(|ext| ext.to_str()) {
            Some("ended") => Some(ENDED_MARKER_TTL),
            Some("takeovers" | "setups" | "mergeci") => Some(TAKEOVER_WINDOW),
            _ => None,
        };
        if let Some(ttl) = ttl {
            let expired = path.symlink_metadata().and_then(|meta| meta.modified()).ok().and_then(|at| at.elapsed().ok()).is_some_and(|age| age > ttl);
            if expired {
                let _ = std::fs::remove_file(path);
            }
            continue;
        }
        if let Some(record) = read_stamped(path) {
            jobs.push(record);
        }
    }
    jobs.sort_by(|a, b| a.job.started_at.cmp(&b.job.started_at));
    jobs
}

/// One reading of a record directory.
struct Folder {
    paths: Vec<PathBuf>,
    records: std::cell::OnceCell<Vec<Stamped>>,
    /// The jobs of its `.macwait` files ([`mac_waiting`]).
    mac_waiting: std::cell::OnceCell<std::collections::HashSet<String>>,
}

/// Running jobs of the machine, each with its tasks folder ([`list_all`]).
pub type MachineJobs = Rc<Vec<(Option<PathBuf>, ActiveJob)>>;

/// What a [`ReadOnce`] has read so far.
#[derive(Default)]
struct Reads {
    scopes: usize,
    dirs: Option<Vec<PathBuf>>,
    folders: std::collections::HashMap<PathBuf, Rc<Folder>>,
    #[cfg(feature = "machine")]
    light: std::collections::HashMap<String, bool>,
    sources: std::collections::HashMap<PathBuf, Rc<Vec<CommandSource>>>,
    /// By tasks folder and agent profile.
    untrusted: std::collections::HashMap<(PathBuf, String), Option<String>>,
    /// By pid and start time ([`owner_alive`]).
    owners: std::collections::HashMap<(u32, Option<u64>), bool>,
    /// By tasks folder ([`canonical_once`]).
    canonical: std::collections::HashMap<PathBuf, PathBuf>,
    machine_jobs: Option<MachineJobs>,
}

thread_local! {
    static READS: RefCell<Reads> = RefCell::default();
}

/// While it lives, this thread reads each record directory of the machine
/// once and answers from that reading: a queue overview counts the slots of
/// all folders for each waiting folder (DEV-1611). For showing the queue,
/// and for one look for a free slot under [`lock_mac_slots`] (DEV-1867);
/// what else starts or ends jobs reads the directories as they are.
/// Scopes nest: the outermost one ends the reading. The config files are
/// checked for a change once in it too, and so is what `lotar trust` covers
/// (DEV-1600).
#[must_use]
pub struct ReadOnce {
    _config: lotar_core::config::resolution::ReadOnce,
}

pub fn read_once() -> ReadOnce {
    READS.with_borrow_mut(|reads| reads.scopes += 1);
    ReadOnce { _config: lotar_core::config::resolution::read_once() }
}

impl Drop for ReadOnce {
    fn drop(&mut self) {
        READS.with_borrow_mut(|reads| {
            reads.scopes -= 1;
            if reads.scopes == 0 {
                *reads = Reads::default();
            }
        });
    }
}

/// The value of `key` a [`ReadOnce`] scope holds, else a new one, kept if a
/// scope is open.
fn once<K: Clone + Eq + std::hash::Hash, V: Clone>(held: impl Fn(&mut Reads) -> &mut std::collections::HashMap<K, V>, key: &K, read: impl FnOnce() -> V) -> V {
    if let Some(value) = READS.with_borrow_mut(|reads| held(reads).get(key).cloned()) {
        return value;
    }
    let value = read();
    READS.with_borrow_mut(|reads| {
        if reads.scopes > 0 {
            held(reads).insert(key.clone(), value.clone());
        }
    });
    value
}

/// The tasks folder's canonical path, resolved once in a [`ReadOnce`] scope:
/// it names the folder's records and queue files (DEV-2566).
pub(super) fn canonical_once(tasks_dir: &Path, resolve: impl FnOnce() -> PathBuf) -> PathBuf {
    once(|reads| &mut reads.canonical, &tasks_dir.to_path_buf(), resolve)
}

/// Whether the job's profile is `light`, resolved once in a [`ReadOnce`]
/// scope: each folder's slots judge every job of the machine.
#[cfg(feature = "machine")]
pub(super) fn light_once(job: &ActiveJob, resolve: impl FnOnce() -> bool) -> bool {
    once(|reads| &mut reads.light, &job.job_id, resolve)
}

/// The folder's command sources, read once in a [`ReadOnce`] scope: a queue
/// overview asks for each queued entry whether its profile is trusted, and
/// each answer parsed every config file of the folder (DEV-1600).
pub(crate) fn sources_once(tasks_dir: &Path, read: impl FnOnce() -> Vec<CommandSource>) -> Rc<Vec<CommandSource>> {
    once(|reads| &mut reads.sources, &tasks_dir.to_path_buf(), || Rc::new(read()))
}

/// Why the folder's agent profile may not run, if so, resolved once in a
/// [`ReadOnce`] scope (DEV-1600).
pub(super) fn untrusted_once(tasks_dir: &Path, profile: &str, resolve: impl FnOnce() -> Option<String>) -> Option<String> {
    once(|reads| &mut reads.untrusted, &(tasks_dir.to_path_buf(), profile.to_string()), resolve)
}

/// How often a record directory was listed, for tests of what reads them (DEV-1611).
#[cfg(any(test, feature = "test-support"))]
pub static FOLDER_READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The directory's reading: the [`ReadOnce`] scope's, else a new one.
fn folder(dir: &Path) -> Rc<Folder> {
    once(
        |reads| &mut reads.folders,
        &dir.to_path_buf(),
        || {
            #[cfg(any(test, feature = "test-support"))]
            FOLDER_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let paths = std::fs::read_dir(dir).map(|entries| entries.flatten().map(|entry| entry.path()).collect()).unwrap_or_default();
            Rc::new(Folder { paths, records: std::cell::OnceCell::new(), mac_waiting: std::cell::OnceCell::new() })
        },
    )
}

/// How often a process sweeps the queue's stale lock files.
const LOCK_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Sweep the queue's stale lock files ([`sweep_stale_locks_in`]) on a thread
/// of its own, at most once per [`LOCK_SWEEP_INTERVAL`] per process.
fn sweep_stale_locks() {
    static LAST: std::sync::Mutex<Option<(PathBuf, std::time::Instant)>> = std::sync::Mutex::new(None);
    let queue = crate::services::agent_queue_service::queue_dir();
    {
        let Ok(mut last) = LAST.lock() else {
            return;
        };
        if last.as_ref().is_some_and(|(swept, at)| *swept == queue && at.elapsed() < LOCK_SWEEP_INTERVAL) {
            return;
        }
        *last = Some((queue.clone(), std::time::Instant::now()));
    }
    let _ = std::thread::Builder::new().name("lock-sweep".into()).spawn(move || sweep_stale_locks_in(&queue));
}

/// Remove the queue's lock files nobody has held for [`ENDED_MARKER_TTL`]
/// (DEV-1342): `.{job}.{kind}.lock` and `.{ticket}.resumed.lock` in the
/// `active-*` folders, `.{hash}.lock` in the `end-actions-*` folders, each
/// only when no other file of its job, ticket or checkpoint is left, and
/// `worker-*.lock`. The Mac's `.mac-slots.lock` stays.
fn sweep_stale_locks_in(queue: &Path) {
    let Ok(entries) = std::fs::read_dir(queue) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with("active-") || name.starts_with("end-actions-") {
            sweep_owned_locks(&path);
            sweep_owned_locks(&path.join("jobs"));
        } else if name.starts_with("worker-") && name.ends_with(".lock") {
            crate::storage::safety::remove_unused_lock_file(&path, ENDED_MARKER_TTL);
        }
    }
}

/// [`sweep_stale_locks_in`] for one folder: a `.{owner}.{kind}.lock` or
/// `.{owner}.lock` goes when no file `{owner}.*` is left beside it.
fn sweep_owned_locks(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let names: Vec<String> = entries.flatten().filter_map(|entry| entry.file_name().to_str().map(str::to_string)).collect();
    // Every name a file belongs to: `job-1.outcome.json` to `job-1` and `job-1.outcome`.
    let owners: std::collections::HashSet<&str> =
        names.iter().filter(|name| !name.starts_with('.')).flat_map(|name| name.match_indices('.').map(|(at, _)| &name[..at])).collect();
    for name in &names {
        let Some(stem) = name.strip_prefix('.').and_then(|name| name.strip_suffix(".lock")) else {
            continue;
        };
        let owner = stem.rsplit_once('.').map_or(stem, |(owner, _)| owner);
        if stem != "mac-slots" && !owners.contains(owner) {
            crate::storage::safety::remove_unused_lock_file(&dir.join(name), ENDED_MARKER_TTL);
        }
    }
}

/// Holds a ticket's lock for its T3 Code threads that run again after their
/// job ended (DEV-626), so one process at a time adopts or reports them.
pub fn lock_resumed_threads(tasks_dir: &Path, ticket_id: &str) -> Option<crate::storage::safety::StorageLock> {
    let name = safe_name(ticket_id)?;
    let dir = dir(tasks_dir);
    std::fs::create_dir_all(&dir).ok()?;
    crate::storage::safety::acquire_storage_lock_within(&dir, &format!("{name}.resumed"), std::time::Duration::from_secs(5)).ok()
}

/// Whether this is the first look at the run `run` of the T3 Code thread
/// `thread` since its job ended (DEV-626); marks it as seen.
pub fn first_look_at_run(tasks_dir: &Path, thread: &str, run: &str) -> bool {
    let dir = dir(tasks_dir);
    let hash = blake3::hash(format!("{thread}\n{run}").as_bytes()).to_hex();
    let path = dir.join(format!("{}.resumed", &hash[..32]));
    std::fs::create_dir_all(&dir).is_ok() && std::fs::OpenOptions::new().write(true).create_new(true).open(path).is_ok()
}

fn read_record(path: &Path) -> Option<ActiveJob> {
    read_stamped(path).map(|record| record.job)
}

fn read_stamped(path: &Path) -> Option<Stamped> {
    let is_record =
        path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".json") && !n.ends_with(".outcome.json") && !n.ends_with(".pending.json"));
    if !is_record {
        return None;
    }
    std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str::<Stamped>(&text).ok())
}

/// Records of running jobs: their owning process is alive.
pub fn list(tasks_dir: &Path) -> Vec<ActiveJob> {
    records(tasks_dir).into_iter().filter(job_owner_alive).collect()
}

/// Whether an orphaned job still runs: a `t3` job's thread keeps running in
/// T3 Code when its lotar process exits, once it left its worktree setup
/// (DEV-944). Other runners' agents stop with the process.
pub fn runs_without_owner(job: &ActiveJob) -> bool {
    job.runner == "t3" && !job.in_setup
}

/// [`list`], plus the orphans that still run ([`runs_without_owner`]), each
/// with whether its owner exited (DEV-944).
pub fn list_still_running(tasks_dir: &Path) -> Vec<(ActiveJob, bool)> {
    records(tasks_dir).into_iter().filter_map(still_running).collect()
}

/// Running jobs of every tasks folder on this machine, oldest first, each
/// with its tasks folder (`None`: written before DEV-763), with
/// [`list_still_running`]'s orphans.
pub fn list_all_still_running() -> Vec<(Option<PathBuf>, ActiveJob, bool)> {
    let mut jobs: Vec<_> = all_dirs()
        .iter()
        .flat_map(|dir| records_in(dir))
        .filter_map(|record| still_running(record.job).map(|(job, orphaned)| (record.tasks_dir.map(PathBuf::from), job, orphaned)))
        .collect();
    jobs.sort_by(|a, b| a.1.started_at.cmp(&b.1.started_at));
    jobs
}

/// Records of running jobs of every tasks folder on this machine: their
/// owning process is alive (DEV-1242). Each with its tasks folder (`None`:
/// written before DEV-763), whose profiles judge the job (DEV-1271). Put
/// together once in a [`ReadOnce`] scope (DEV-2566).
pub fn list_all() -> MachineJobs {
    if let Some(jobs) = READS.with_borrow(|reads| reads.machine_jobs.clone()) {
        return jobs;
    }
    #[cfg(any(test, feature = "test-support"))]
    MACHINE_LISTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let jobs: MachineJobs = Rc::new(
        all_dirs()
            .iter()
            .flat_map(|dir| records_in(dir))
            .filter(|record| job_owner_alive(&record.job))
            .map(|record| (record.tasks_dir.map(PathBuf::from), record.job))
            .collect(),
    );
    READS.with_borrow_mut(|reads| {
        if reads.scopes > 0 {
            reads.machine_jobs = Some(jobs.clone());
        }
    });
    jobs
}

/// How often [`list_all`] put the machine's jobs together, for tests of what
/// asks for them (DEV-2566).
#[cfg(any(test, feature = "test-support"))]
pub static MACHINE_LISTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The record directories of every tasks folder on this machine.
fn all_dirs() -> Vec<PathBuf> {
    if let Some(dirs) = READS.with_borrow(|reads| reads.dirs.clone()) {
        return dirs;
    }
    let dirs = read_all_dirs();
    READS.with_borrow_mut(|reads| {
        if reads.scopes > 0 {
            reads.dirs = Some(dirs.clone());
        }
    });
    dirs
}

fn read_all_dirs() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(crate::services::agent_queue_service::queue_dir()) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(|name| name.starts_with("active-")) && entry.path().is_dir())
        .map(|entry| entry.path())
        .collect()
}

/// The job with whether its owner exited, unless it no longer runs.
fn still_running(job: ActiveJob) -> Option<(ActiveJob, bool)> {
    let orphaned = !job_owner_alive(&job);
    (!orphaned || runs_without_owner(&job)).then_some((job, orphaned))
}

/// Jobs whose owning process exited before they ended (DEV-378).
pub fn orphaned(tasks_dir: &Path) -> Vec<ActiveJob> {
    records(tasks_dir).into_iter().filter(|job| !job_owner_alive(job)).collect()
}

/// Take over an orphaned job: this process becomes its owner, so no other
/// process finishes it too. `None` when its owner is alive (another
/// process claimed it first) or the record is gone.
pub fn claim(tasks_dir: &Path, job_id: &str) -> Option<ActiveJob> {
    let name = safe_name(job_id)?;
    let dir = dir(tasks_dir);
    let _lock = crate::storage::safety::acquire_storage_lock_within(&dir, &format!("{name}.claim"), std::time::Duration::from_secs(5)).ok()?;
    let mut job = read_record(&dir.join(format!("{name}.json")))?;
    if job_owner_alive(&job) {
        return None;
    }
    job.owner_pid = std::process::id();
    job.owner_started = own_started();
    let json = record_json(tasks_dir, &job).ok()?;
    crate::storage::safety::atomic_write_file(&dir.join(format!("{name}.json")), &json).ok()?;
    // The takeover may continue the job; it marks its own end.
    let _ = std::fs::remove_file(ending_path(&dir, name));
    Some(job)
}

pub fn for_ticket(tasks_dir: &Path, ticket_id: &str) -> Option<ActiveJob> {
    list(tasks_dir).into_iter().find(|job| crate::storage::identity::aliases_match(&job.ticket_id, ticket_id))
}

/// A job another process runs for this ticket. This process's own jobs are
/// tracked in memory, which knows when one is finishing.
pub fn for_ticket_elsewhere(tasks_dir: &Path, ticket_id: &str) -> Option<ActiveJob> {
    list(tasks_dir).into_iter().find(|job| job.owner_pid != std::process::id() && crate::storage::identity::aliases_match(&job.ticket_id, ticket_id))
}

pub fn find(tasks_dir: &Path, job_id: &str) -> Option<ActiveJob> {
    list(tasks_dir).into_iter().find(|job| job.job_id == job_id)
}

/// The job's record even if its owner has exited.
pub(super) fn find_record(tasks_dir: &Path, job_id: &str) -> Option<ActiveJob> {
    let name = safe_name(job_id)?;
    read_record(&dir(tasks_dir).join(format!("{name}.json"))).filter(|job| job.job_id == job_id)
}

/// Ask the owning process to cancel the job; it checks while it waits for
/// the runner and then finalizes the job as cancelled (automation included).
pub fn request_cancel(tasks_dir: &Path, job_id: &str) -> bool {
    let Some(name) = safe_name(job_id) else {
        return false;
    };
    if find(tasks_dir, job_id).is_none() {
        return false;
    }
    std::fs::write(dir(tasks_dir).join(format!("{name}.cancel")), b"").is_ok()
}

pub fn cancel_requested(tasks_dir: &Path, job_id: &str) -> bool {
    safe_name(job_id).is_some_and(|name| dir(tasks_dir).join(format!("{name}.cancel")).exists())
}

/// A job waiting in a process's own queue (`lotar agent run --wait` with
/// no slot free), so other processes count it as queued (DEV-871).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueuedJob {
    pub job_id: String,
    pub ticket_id: String,
    pub owner_pid: u32,
    /// When the owner started ([`ActiveJob::owner_started`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_started: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_at: Option<String>,
    /// The agent profile; `None` for a bare runner, and in the record of an
    /// earlier lotar (DEV-1649).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

impl QueuedJob {
    /// Where the job waits, as `lotar agent queue` and `GET /api/status` say it.
    pub fn waits_for(&self) -> String {
        format!("waiting in the memory of lotar process {}, which starts it", self.owner_pid)
    }
}

/// Record that this process queues the job, since `queued_at`. A record that
/// can't be written only hides the job from the other processes.
pub fn register_queued(tasks_dir: &Path, job_id: &str, ticket_id: &str, agent: Option<&str>, queued_at: &str) {
    let Some(name) = safe_name(job_id) else {
        return;
    };
    let dir = dir(tasks_dir);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let record = QueuedJob {
        job_id: job_id.to_string(),
        ticket_id: ticket_id.to_string(),
        owner_pid: std::process::id(),
        owner_started: own_started(),
        queued_at: Some(queued_at.to_string()),
        agent: agent.map(str::to_string),
    };
    if let Ok(json) = serde_json::to_string(&record) {
        let _ = crate::storage::safety::atomic_write_file(&dir.join(format!("{name}.queued")), &json);
    }
}

/// The job left this process's queue: it started or was cancelled.
pub fn unregister_queued(tasks_dir: &Path, job_id: &str) {
    if let Some(name) = safe_name(job_id) {
        let _ = std::fs::remove_file(dir(tasks_dir).join(format!("{name}.queued")));
    }
}

/// Jobs other live processes queue for the tasks directory. Records of
/// processes that are gone are removed.
pub fn queued_elsewhere(tasks_dir: &Path) -> Vec<QueuedJob> {
    let own = std::process::id();
    let mut jobs = Vec::new();
    for path in &folder(&dir(tasks_dir)).paths {
        if path.extension().is_none_or(|ext| ext != "queued") {
            continue;
        }
        let Some(record) = std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str::<QueuedJob>(&text).ok()) else {
            continue;
        };
        if !owner_alive(record.owner_pid, record.owner_started) {
            let _ = std::fs::remove_file(path);
        } else if record.owner_pid != own {
            jobs.push(record);
        }
    }
    jobs
}

/// Record that the job, back from an agent host that couldn't take it,
/// waits for a slot on this machine (DEV-978): every process leaves it out of
/// this machine's slots until it claims one under [`lock_mac_slots`].
pub fn mark_mac_waiting(tasks_dir: &Path, job_id: &str, ticket_id: &str) {
    let Some(name) = safe_name(job_id) else {
        return;
    };
    let dir = dir(tasks_dir);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let record = QueuedJob {
        job_id: job_id.to_string(),
        ticket_id: ticket_id.to_string(),
        owner_pid: std::process::id(),
        owner_started: own_started(),
        queued_at: None,
        agent: None,
    };
    if let Ok(json) = serde_json::to_string(&record) {
        let _ = crate::storage::safety::atomic_write_file(&dir.join(format!("{name}.macwait")), &json);
    }
}

/// The job claimed its slot on this machine, or stopped waiting.
pub fn clear_mac_waiting(tasks_dir: &Path, job_id: &str) {
    if let Some(name) = safe_name(job_id) {
        let _ = std::fs::remove_file(dir(tasks_dir).join(format!("{name}.macwait")));
    }
}

/// The jobs of every live process that wait for a slot on this machine
/// ([`mark_mac_waiting`]). Records of processes that are gone are removed.
pub fn mac_waiting(tasks_dir: &Path) -> std::collections::HashSet<String> {
    mac_waiting_in(&dir(tasks_dir))
}

/// [`mac_waiting`] for every tasks folder on this machine (DEV-1242).
pub fn mac_waiting_all() -> std::collections::HashSet<String> {
    all_dirs().iter().flat_map(|dir| mac_waiting_in(dir)).collect()
}

fn mac_waiting_in(dir: &Path) -> std::collections::HashSet<String> {
    let folder = folder(dir);
    folder.mac_waiting.get_or_init(|| read_mac_waiting(&folder.paths)).clone()
}

fn read_mac_waiting(paths: &[PathBuf]) -> std::collections::HashSet<String> {
    let mut jobs = std::collections::HashSet::new();
    for path in paths {
        if path.extension().is_none_or(|ext| ext != "macwait") {
            continue;
        }
        let Some(record) = std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str::<QueuedJob>(&text).ok()) else {
            continue;
        };
        if owner_alive(record.owner_pid, record.owner_started) {
            jobs.insert(record.job_id);
        } else {
            let _ = std::fs::remove_file(path);
        }
    }
    jobs
}

/// A merge job that holds its repository's merge slot, for the merges of
/// every lotar process on this machine (DEV-2205).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MergeSlot {
    pub job_id: String,
    pub ticket_id: String,
    /// The job's tasks folder, whose repository the merge lands in.
    pub tasks_dir: PathBuf,
    pub owner_pid: u32,
    /// When the owner started ([`ActiveJob::owner_started`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_started: Option<u64>,
}

/// Record that this process's merge job holds its repository's merge slot.
/// Written under [`lock_mac_slots`] by a job that takes the slot. A record that
/// can't be written only hides the merge from the other processes.
pub fn mark_merge_slot(tasks_dir: &Path, job_id: &str, ticket_id: &str) {
    let Some(name) = safe_name(job_id) else {
        return;
    };
    let dir = dir(tasks_dir);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let record = MergeSlot {
        job_id: job_id.to_string(),
        ticket_id: ticket_id.to_string(),
        tasks_dir: crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir),
        owner_pid: std::process::id(),
        owner_started: own_started(),
    };
    if let Ok(json) = serde_json::to_string(&record) {
        let _ = crate::storage::safety::atomic_write_file(&dir.join(format!("{name}.mergeslot")), &json);
    }
}

/// The merge job freed the slot: it waits for its CI run (DEV-1079).
pub fn clear_merge_slot(tasks_dir: &Path, job_id: &str) {
    if let Some(name) = safe_name(job_id) {
        let _ = std::fs::remove_file(dir(tasks_dir).join(format!("{name}.mergeslot")));
    }
}

/// The merge slots held on this machine, by any process and tasks folder.
/// A merge that only runs its end rules landed or handed back already: it
/// holds none. One whose process exited holds it for `tasks_dir` while its
/// agent still runs ([`runs_without_owner`]): the next process of that folder
/// takes the job over. Other folders don't wait for it, as nothing may
/// ever do that.
pub fn merge_slots(tasks_dir: &Path) -> Vec<MergeSlot> {
    let own_dir = dir(tasks_dir);
    let mut slots = Vec::new();
    for dir in all_dirs() {
        for path in &folder(&dir).paths {
            if path.extension().is_none_or(|ext| ext != "mergeslot") {
                continue;
            }
            let Some(slot) = std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str::<MergeSlot>(&text).ok()) else {
                continue;
            };
            let held = if owner_alive(slot.owner_pid, slot.owner_started) {
                !path.with_extension("ending").exists()
            } else {
                match read_record(&path.with_extension("json")) {
                    Some(job) => dir == own_dir && runs_without_owner(&job),
                    None => {
                        let _ = std::fs::remove_file(path);
                        false
                    }
                }
            };
            if held {
                slots.push(slot);
            }
        }
    }
    slots.sort_by(|one, two| one.job_id.cmp(&two.job_id));
    slots
}

thread_local! {
    /// Whether this thread holds this machine's slot lock.
    static MAC_SLOTS_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// This machine's slot lock ([`lock_mac_slots`]); released when dropped.
pub struct MacSlots {
    held: Option<crate::storage::safety::StorageLock>,
    /// Every other start waits for this lock, so its holder never waits for
    /// a free process (DEV-2486).
    _no_wait: crate::utils::spawn::NoStartPatience,
}

impl Drop for MacSlots {
    fn drop(&mut self) {
        if self.held.take().is_some() {
            MAC_SLOTS_HELD.with(|held| held.set(false));
        }
    }
}

/// Held from the check for a free slot on this machine until the job that takes
/// it has its record, by every start that takes one: a job back from its
/// agent host, `lotar serve`'s and the queue worker's starts (DEV-978). So
/// two processes don't take the same slot. A thread that holds it already
/// (the queue worker starting the jobs it took) gets it again. One lock in
/// the queue directory for every tasks folder, as the slots they count are
/// this machine's (DEV-1242, DEV-1267).
pub fn lock_mac_slots() -> Option<MacSlots> {
    if MAC_SLOTS_HELD.with(std::cell::Cell::get) {
        return Some(MacSlots { held: None, _no_wait: crate::utils::spawn::NoStartPatience::new() });
    }
    let dir = crate::services::agent_queue_service::queue_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let file = crate::storage::safety::acquire_storage_lock_within(&dir, "mac-slots", std::time::Duration::from_secs(5)).ok()?;
    MAC_SLOTS_HELD.with(|held| held.set(true));
    Some(MacSlots { held: Some(file), _no_wait: crate::utils::spawn::NoStartPatience::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_visible_until_unregistered_and_stale_ones_vanish() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let tasks = tempfile::tempdir().unwrap();
        let job = ActiveJob {
            job_id: "job-1".into(),
            ticket_id: "T-1".into(),
            runner: "command".into(),
            agent: None,
            owner_pid: std::process::id(),
            owner_started: own_started(),
            child_pid: std::process::id(),
            started_at: "2026-01-01T00:00:00Z".into(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: Default::default(),
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        };
        register(tasks.path(), &job);
        assert_eq!(for_ticket(tasks.path(), "T-1"), Some(job.clone()));
        assert!(request_cancel(tasks.path(), "job-1"));
        assert!(cancel_requested(tasks.path(), "job-1"));
        let prompt = write_prompt(tasks.path(), "job-1", "Do it").unwrap();
        assert_eq!(std::fs::read_to_string(&prompt).unwrap(), "Do it");
        unregister(tasks.path(), "job-1");
        assert!(!prompt.exists(), "the prompt goes with the record");
        assert!(list(tasks.path()).is_empty());
        assert!(!cancel_requested(tasks.path(), "job-1"));

        let orphan = ActiveJob { job_id: "job-2".into(), owner_pid: 0, ..job };
        register(tasks.path(), &orphan);
        assert!(list(tasks.path()).is_empty(), "a job whose owner died is not running");
        assert_eq!(orphaned(tasks.path()), vec![orphan.clone()], "it stays until a process finishes it");
        let claimed = claim(tasks.path(), "job-2").expect("claims the orphan");
        assert_eq!((claimed.owner_pid, claimed.session_id.as_deref()), (std::process::id(), orphan.session_id.as_deref()));
        assert!(claim(tasks.path(), "job-2").is_none(), "a live owner keeps it");
        assert!(orphaned(tasks.path()).is_empty());
    }

    /// DEV-2205: a merge's slot goes with its end rules, its record or, for
    /// other folders and agents that stopped too, its process.
    #[test]
    fn a_merge_slot_is_held_while_its_merge_can_land() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let (tasks, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let held = |folder: &Path| merge_slots(folder).len();
        let job = |runner: &str, in_setup: bool| -> ActiveJob {
            serde_json::from_value(serde_json::json!({
                "job_id": "job-1", "ticket_id": "T-1", "runner": runner, "agent": "merge", "owner_pid": 0,
                "child_pid": 0, "started_at": "2026-12-27T00:00:00Z", "merge": true, "in_setup": in_setup,
            }))
            .unwrap()
        };
        mark_merge_slot(tasks.path(), "job-1", "T-1");
        assert_eq!((held(tasks.path()), held(elsewhere.path())), (1, 1));
        mark_ending(tasks.path(), "job-1");
        assert_eq!(held(tasks.path()), 0, "only its end rules run");
        std::fs::remove_file(ending_path(&dir(tasks.path()), "job-1")).unwrap();

        let path = dir(tasks.path()).join("job-1.mergeslot");
        let exited = MergeSlot { owner_pid: 0, ..merge_slots(tasks.path()).remove(0) };
        std::fs::write(&path, serde_json::to_string(&exited).unwrap()).unwrap();
        register(tasks.path(), &job("t3", false));
        assert_eq!((held(tasks.path()), held(elsewhere.path())), (1, 0), "its T3 Code thread goes on, and its folder's next process takes it over");
        for stopped in [job("claude", false), job("t3", true)] {
            register(tasks.path(), &stopped);
            assert_eq!(held(tasks.path()), 0, "its agent stopped with the process");
        }
        unregister(tasks.path(), "job-1");
        assert!(!path.exists());
        std::fs::write(&path, serde_json::to_string(&exited).unwrap()).unwrap();
        assert_eq!(held(tasks.path()), 0);
        assert!(!path.exists(), "a leftover of a gone job is removed");
    }

    #[cfg(unix)]
    #[test]
    fn queued_records_of_other_live_processes_count() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let tasks = tempfile::tempdir().unwrap();
        let write = |job_id: &str, owner_pid: u32| {
            let record = QueuedJob { job_id: job_id.into(), ticket_id: "T-1".into(), owner_pid, owner_started: None, queued_at: None, agent: None };
            std::fs::create_dir_all(dir(tasks.path())).unwrap();
            std::fs::write(dir(tasks.path()).join(format!("{job_id}.queued")), serde_json::to_string(&record).unwrap()).unwrap();
        };
        register_queued(tasks.path(), "own", "T-1", None, "2026-12-23T00:00:00Z");
        assert!(queued_elsewhere(tasks.path()).is_empty(), "this process counts its own queue");
        // The parent process (the test runner) stands for another live one.
        let other = std::os::unix::process::parent_id();
        write("other", other);
        write("dead", 0);
        let found = queued_elsewhere(tasks.path());
        assert_eq!(
            found,
            vec![QueuedJob { job_id: "other".into(), ticket_id: "T-1".into(), owner_pid: other, owner_started: None, queued_at: None, agent: None }]
        );
        assert!(!dir(tasks.path()).join("dead.queued").exists(), "a dead process's record is removed");
        unregister_queued(tasks.path(), "own");
        assert!(!dir(tasks.path()).join("own.queued").exists());
    }

    #[test]
    fn an_outcome_recorded_after_the_job_ended_is_refused() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let tasks = tempfile::tempdir().unwrap();
        let outcome = |job_id: &str| JobOutcome { holder: job_id.into(), assignee: Some("owner".into()), ..JobOutcome::default() };

        assert_eq!(record_outcome(tasks.path(), &outcome("job-1")).unwrap(), Some(outcome("job-1")));
        assert_eq!(end_and_take_outcome(tasks.path(), "job-1", "T-1", Some), Some(outcome("job-1")));
        assert_eq!(record_outcome(tasks.path(), &outcome("job-1")).unwrap(), None, "after the end took the outcome");
        assert!(peek_outcome(tasks.path(), "job-1").is_none());
        settle_outcome(tasks.path(), "job-1");

        unregister(tasks.path(), "job-2");
        assert_eq!(record_outcome(tasks.path(), &outcome("job-2")).unwrap(), None, "after the job was unregistered");
        assert!(peek_outcome(tasks.path(), "job-2").is_none());

        // A pausing job closes its outcome for the retry; its end still reads it.
        record_outcome(tasks.path(), &outcome("job-3")).unwrap();
        assert_eq!(close_outcome(tasks.path(), "job-3"), Some(outcome("job-3")));
        assert_eq!(record_outcome(tasks.path(), &outcome("job-3")).unwrap(), None, "after the pause closed the outcome");
        assert_eq!(end_and_take_outcome(tasks.path(), "job-3", "T-1", Some), Some(outcome("job-3")));
        settle_outcome(tasks.path(), "job-3");

        // A pause that wasn't saved reopens it: the failed job records and applies it again.
        record_outcome(tasks.path(), &outcome("job-4")).unwrap();
        close_outcome(tasks.path(), "job-4");
        reopen_outcome(tasks.path(), "job-4", Some);
        let sam = JobOutcome { assignee: Some("sam".into()), ..outcome("job-4") };
        assert_eq!(record_outcome(tasks.path(), &sam).unwrap(), Some(sam.clone()), "after the reopen");
        assert_eq!(end_and_take_outcome(tasks.path(), "job-4", "T-1", Some), Some(sam));
        settle_outcome(tasks.path(), "job-4");
    }

    #[test]
    fn a_taken_outcome_stays_pending_until_settled() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let tasks = tempfile::tempdir().unwrap();
        let outcome = JobOutcome { holder: "job-1".into(), status: Some("Done".into()), ..JobOutcome::default() };
        record_outcome(tasks.path(), &outcome).unwrap();
        assert_eq!(end_and_take_outcome(tasks.path(), "job-1", "T-1", Some), Some(outcome.clone()));
        unregister(tasks.path(), "job-1");
        assert!(pending_outcomes(tasks.path()).is_empty(), "its live owner still applies it");

        defer_outcome(tasks.path(), "job-1");
        let pending =
            PendingOutcome { ticket_id: "T-1".into(), outcome, owner_pid: std::process::id(), owner_started: own_started(), deferred: true, before: None };
        let json = |pending: &[PendingOutcome]| serde_json::to_value(pending).unwrap();
        assert_eq!(json(&pending_outcomes(tasks.path())), json(std::slice::from_ref(&pending)), "kept past the job's end");
        assert!(list(tasks.path()).is_empty() && orphaned(tasks.path()).is_empty(), "not a job record");

        write_pending(&dir(tasks.path()), "job-1", &PendingOutcome { owner_pid: 0, deferred: false, ..pending }).unwrap();
        assert_eq!(pending_outcomes(tasks.path()).len(), 1, "its owner exited before applying it");
        settle_outcome(tasks.path(), "job-1");
        assert!(pending_outcomes(tasks.path()).is_empty());
    }

    /// A record whose owner's pid now names another process, as after a
    /// crash or reboot, is an orphan (DEV-1194). Its owner here is pid 1
    /// (launchd/init, EPERM to `kill`), with a start time that isn't its.
    #[cfg(unix)]
    #[test]
    fn a_record_whose_owner_pid_was_reused_is_orphaned() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let tasks = tempfile::tempdir().unwrap();
        let record = |job_id: &str, started: Option<u64>| {
            let mut json = serde_json::json!({
                "job_id": job_id, "ticket_id": "T-1", "runner": "command", "owner_pid": 1, "child_pid": 0, "started_at": "2026-01-01T00:00:00Z",
            });
            if let Some(started) = started {
                json["owner_started"] = started.into();
            }
            std::fs::create_dir_all(dir(tasks.path())).unwrap();
            std::fs::write(dir(tasks.path()).join(format!("{job_id}.json")), json.to_string()).unwrap();
        };
        record("reused", Some(1));
        let ids = |jobs: Vec<ActiveJob>| jobs.into_iter().map(|job| job.job_id).collect::<Vec<_>>();
        assert_eq!(ids(orphaned(tasks.path())), vec!["reused".to_string()], "the pid names another process now");
        assert!(list(tasks.path()).is_empty() && for_ticket(tasks.path(), "T-1").is_none(), "it isn't running");
        assert!(list_still_running(tasks.path()).is_empty());
        let claimed = claim(tasks.path(), "reused").expect("a worker takes it over");
        assert_eq!((claimed.owner_pid, claimed.owner_started), (std::process::id(), own_started()));
        assert!(claim(tasks.path(), "reused").is_none(), "its new owner keeps it");
        unregister(tasks.path(), "reused");

        record("old", None);
        assert_eq!(ids(list(tasks.path())), vec!["old".to_string()], "a record without a start time goes by its pid");
    }

    #[test]
    fn takeover_reruns_reset_when_the_job_ends_and_expire_after_a_day() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let tasks = tempfile::tempdir().unwrap();
        let counter = dir(tasks.path()).join("T-1.takeovers");
        for _ in 0..MAX_TAKEOVER_RERUNS {
            assert!(count_takeover_rerun(tasks.path(), "T-1"));
        }
        assert!(!count_takeover_rerun(tasks.path(), "T-1"), "the limit is reached");

        clear_takeover_reruns(tasks.path(), "T-1");
        assert!(!counter.exists(), "a job that ended in its own process resets the count");
        assert!(count_takeover_rerun(tasks.path(), "T-1"), "a later takeover counts anew");

        let fresh = dir(tasks.path()).join("T-2.takeovers");
        std::fs::write(&fresh, "1").unwrap();
        let day_old = std::time::SystemTime::now() - TAKEOVER_WINDOW - std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(&counter).unwrap().set_modified(day_old).unwrap();
        records(tasks.path());
        assert!(!counter.exists(), "an expired counter is removed like an end marker");
        assert!(fresh.exists(), "a recent one stays");
    }

    /// DEV-2224: the next push replaces the note; it goes with the job's end and after a day.
    #[test]
    fn a_merge_s_ci_push_is_noted_until_its_job_ends_or_a_day_passes() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let tasks = tempfile::tempdir().unwrap();
        let push = |commit: &str| MergeCiPush {
            commit: commit.into(),
            workflow: "ci.yml".into(),
            checks: vec!["test".into()],
            pushed_at: "2026-01-01T00:00:00Z".into(),
        };
        let (first, second) = (push("a"), push("b"));
        note_merge_ci_push(tasks.path(), "T-1", &first);
        note_merge_ci_push(tasks.path(), "T-1", &second);
        assert_eq!(merge_ci_push(tasks.path(), "T-1"), Some(second.clone()));
        assert!(records(tasks.path()).is_empty(), "it isn't a job's record");
        clear_takeover_reruns(tasks.path(), "T-1");
        assert_eq!(merge_ci_push(tasks.path(), "T-1"), None, "its job ended in its own process");

        note_merge_ci_push(tasks.path(), "T-1", &second);
        let path = dir(tasks.path()).join("T-1.mergeci");
        let day_old = std::time::SystemTime::now() - TAKEOVER_WINDOW - std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(day_old).unwrap();
        assert_eq!(merge_ci_push(tasks.path(), "T-1"), None, "too old to wait for");
        records(tasks.path());
        assert!(!path.exists(), "an expired note is removed");
    }

    /// DEV-1835: a second cut-off in the setup of the same agent's job isn't rerun; the next job counts anew.
    #[test]
    fn a_setup_rerun_is_noted_once_per_agent_until_the_setup_is_through() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let tasks = tempfile::tempdir().unwrap();
        let note = |agent: &str| note_setup_rerun(tasks.path(), "T-1", agent);
        assert!(note("fix"));
        assert!(!note("fix"), "cut off again");
        assert!(note("fix"), "the failed job took its note with it");
        assert!(note("review"), "another agent's job starts again itself");
        clear_setup_rerun(tasks.path(), "T-1");
        assert!(note("review"), "its setup was through");

        let path = dir(tasks.path()).join("T-1.setups");
        let day_old = std::time::SystemTime::now() - TAKEOVER_WINDOW - std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(day_old).unwrap();
        records(tasks.path());
        assert!(!path.exists(), "an expired note is removed");
    }

    #[cfg(unix)]
    #[test]
    fn lock_files_of_jobs_gone_for_a_day_are_swept() {
        let _queue = tempfile::tempdir().unwrap();
        // SAFETY: test-local override of the queue directory.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _queue.path()) };
        let tasks = tempfile::tempdir().unwrap();
        let active = dir(tasks.path());
        let queue = crate::services::agent_queue_service::queue_dir();
        let outcome = |job_id: &str| JobOutcome { holder: job_id.into(), status: Some("Done".into()), ..JobOutcome::default() };
        let job = |job_id: &str| ActiveJob {
            job_id: job_id.into(),
            ticket_id: "T-1".into(),
            runner: "command".into(),
            agent: None,
            owner_pid: std::process::id(),
            owner_started: own_started(),
            child_pid: std::process::id(),
            started_at: "2026-01-01T00:00:00Z".into(),
            session_id: None,
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: Default::default(),
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        };
        // A job that ended a day ago: its end marker expired.
        register(tasks.path(), &job("job-1"));
        record_outcome(tasks.path(), &outcome("job-1")).unwrap();
        unregister(tasks.path(), "job-1");
        std::fs::remove_file(active.join("job-1.ended")).unwrap();
        // A job that still runs, one that ended an hour ago, and two tickets' resumed-thread locks, one held.
        register(tasks.path(), &job("job-2"));
        record_outcome(tasks.path(), &outcome("job-2")).unwrap();
        register(tasks.path(), &job("job-3"));
        unregister(tasks.path(), "job-3");
        drop(lock_resumed_threads(tasks.path(), "T-1"));
        let held = lock_resumed_threads(tasks.path(), "T-2").unwrap();
        let worker = queue.join(format!("worker-{}.lock", "a".repeat(64)));
        std::fs::write(&worker, b"").unwrap();
        let mac_slots = lock_mac_slots().unwrap();
        drop(mac_slots);
        let end_actions = queue.join("end-actions-x");
        std::fs::create_dir_all(end_actions.join("jobs")).unwrap();
        for name in [".gone.lock", ".kept.lock", "kept.json", "jobs/.gone.lock"] {
            std::fs::write(end_actions.join(name), b"").unwrap();
        }
        let day_old = std::time::SystemTime::now() - ENDED_MARKER_TTL - std::time::Duration::from_secs(60);
        for path in [
            active.join(".job-1.outcome.lock"),
            active.join(".job-2.outcome.lock"),
            active.join(".job-3.outcome.lock"),
            active.join(".T-1.resumed.lock"),
            active.join(".T-2.resumed.lock"),
            worker.clone(),
            queue.join(".mac-slots.lock"),
            end_actions.join(".gone.lock"),
            end_actions.join(".kept.lock"),
            end_actions.join("jobs/.gone.lock"),
        ] {
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(day_old).unwrap();
        }
        let fresh = active.join(".T-3.resumed.lock");
        drop(lock_resumed_threads(tasks.path(), "T-3"));

        sweep_stale_locks_in(&queue);

        let exists = |path: PathBuf| path.exists();
        assert!(!exists(active.join(".job-1.outcome.lock")), "an ended job's lock goes once its end marker expired");
        assert!(!exists(active.join(".T-1.resumed.lock")), "an unused day-old ticket lock goes");
        assert!(!exists(worker.clone()), "an unused day-old worker lock goes");
        assert!(!exists(end_actions.join(".gone.lock")) && !exists(end_actions.join("jobs/.gone.lock")), "a job end's lock without its checkpoint goes");
        assert!(exists(active.join(".job-2.outcome.lock")), "a running job keeps its lock");
        assert!(exists(active.join(".job-3.outcome.lock")), "a job ended within the day keeps its lock");
        assert!(exists(active.join(".T-2.resumed.lock")), "a held lock stays");
        assert!(exists(fresh), "a lock younger than a day stays");
        assert!(exists(queue.join(".mac-slots.lock")), "the Mac's slot lock is never swept");
        assert!(exists(end_actions.join(".kept.lock")), "a checkpoint keeps its lock");
        drop(held);
        assert!(lock_resumed_threads(tasks.path(), "T-1").is_some(), "a swept lock is taken again");
        assert!(record_outcome(tasks.path(), &outcome("job-2")).unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn an_exited_unreaped_process_is_not_alive() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !process_zombie(pid) {
            assert!(std::time::Instant::now() < deadline, "the child became a zombie");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!process_alive(pid), "a zombie owner holds nothing (DEV-1350)");
        assert!(stops_running(&pid.to_string()), "a killed process nobody reaped yet has stopped (DEV-1879)");
        assert!(!owner_alive_since(pid, None));
        child.wait().unwrap();
        assert!(process_alive(std::process::id()));
    }
}
