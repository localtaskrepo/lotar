//! Job activity for the status feed. Each saved log is read once and then
//! only its appended lines; the cache keeps the header dates and the last
//! valid status, not the conversation. A run counts from when it was queued,
//! else created: the live record and its saved log record the same queue time.

use super::{AgentJobStatus, JOB_REGISTRY, job_log_dirs, workspace_root_of};
use crate::api_types::{AgentJob, StatusFailedJob, StatusJobActivity};
use crate::services::agent_log_service::{JobLogHeader, is_job_log, resolve_logs_dir};
use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

/// Bytes before `read` compared to tell an append from a rewrite.
const TAIL: u64 = 64;

/// A saved log as far as it was read: up to `read`, the end of its last
/// complete line, which ends with `tail`. `job` is `None` while the log has
/// no valid header.
#[derive(Default)]
struct CachedLog {
    file: FileStamp,
    read: u64,
    tail: Vec<u8>,
    job: Option<SavedJob>,
}

/// What tells a file apart: a replaced log (LoTaR renames a rewritten one
/// over it) gets a new inode.
#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: SystemTime,
    len: u64,
    inode: u64,
}

impl Default for FileStamp {
    fn default() -> Self {
        Self { modified: SystemTime::UNIX_EPOCH, len: 0, inode: 0 }
    }
}

impl FileStamp {
    fn of(meta: &fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(meta);
        #[cfg(not(unix))]
        let inode = 0;
        Some(Self { modified: meta.modified().ok()?, len: meta.len(), inode })
    }
}

struct SavedJob {
    id: String,
    ticket: String,
    profile: Option<String>,
    created: Timestamp,
    end: Option<(String, Timestamp, Option<f64>)>,
}

#[derive(Deserialize)]
struct End {
    status: String,
    at: String,
    usage: Option<Cost>,
}

#[derive(Deserialize)]
struct Cost {
    cost_usd: Option<f64>,
}

#[derive(Deserialize)]
struct LineType<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
}

type FolderLogs = Arc<Mutex<HashMap<PathBuf, CachedLog>>>;

/// The logs read so far, per tasks directory: one process serves a hub's
/// folders in turn, and reading a folder's logs again takes seconds
/// (DEV-1600). Each folder has its own lock, so a first read delays no other.
static LOGS: LazyLock<Mutex<HashMap<PathBuf, FolderLogs>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn running_jobs_in_memory(tasks_dir: &Path) -> Vec<AgentJob> {
    let root = crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir);
    let registry = JOB_REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    registry
        .jobs
        .values()
        .map(|state| &state.record)
        .filter(|job| super::saved::in_folder(&job.tasks_dir, &root) && job.status == AgentJobStatus::Running)
        .map(|job| job.to_dto())
        .collect()
}

/// Whether this process ran the job and it ended. Its running record stays
/// until its end rules and cleanup are done (DEV-2210).
pub fn ended_in_memory(job_id: &str) -> bool {
    let registry = JOB_REGISTRY.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    registry.jobs.get(job_id).is_some_and(|state| !matches!(state.record.status, AgentJobStatus::Queued | AgentJobStatus::Running))
}

pub fn job_activity(tasks_dir: &Path, base: &str, now: Timestamp) -> StatusJobActivity {
    let mut activity = Activity { result: StatusJobActivity::default(), failed: Vec::new(), now, since: now - SignedDuration::from_hours(24), base };
    let mut seen = HashSet::new();
    // The local registry takes precedence even if the saved log says the job ended.
    if let Ok(registry) = JOB_REGISTRY.lock() {
        for job in registry.jobs.values().map(|state| &state.record).filter(|job| job.tasks_dir == tasks_dir) {
            seen.insert(job.id.clone());
            // A record without a valid date is skipped, as a saved one is.
            let Ok(created) = job.queued_at.as_deref().unwrap_or(&job.created_at).parse() else { continue };
            let end = job
                .finished_at
                .as_deref()
                .and_then(|at| at.parse().ok())
                .map(|at| (job.status.as_str(), at, job.usage.as_ref().and_then(|usage| usage.cost_usd)));
            activity.add(&job.id, &job.ticket_id, job.agent_profile.as_deref(), created, end);
        }
    }
    let root = workspace_root_of(tasks_dir);
    let dirs = job_log_dirs(tasks_dir);
    let logs = LOGS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entry(tasks_dir.to_path_buf()).or_default().clone();
    let mut guard = logs.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut previous = std::mem::take(&mut *guard);
    let mut current = HashMap::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(resolve_logs_dir(&root, &dir)) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if !is_job_log(&path) || current.contains_key(&path) {
                continue;
            }
            let Some(stamp) = entry.metadata().ok().filter(|meta| meta.is_file()).and_then(|meta| FileStamp::of(&meta)) else { continue };
            // The file's dates say nothing about the job's: a copied or restored
            // log keeps its recorded ones. File metadata only tells what to reread.
            let log = match previous.remove(&path) {
                Some(log) if log.file == stamp => log,
                Some(log) if log.file.inode == stamp.inode && stamp.len > log.read && ends_with(&path, log.read, &log.tail) => read_log(&path, stamp, log),
                _ => read_log(&path, stamp, CachedLog::default()),
            };
            if let Some(job) = &log.job
                && seen.insert(job.id.clone())
            {
                let end = job.end.as_ref().map(|(status, at, cost)| (status.as_str(), *at, *cost));
                activity.add(&job.id, &job.ticket, job.profile.as_deref(), job.created, end);
            }
            current.insert(path, log);
        }
    }
    *guard = current;
    drop(guard);
    activity.failed.sort_by(|(a, left), (b, right)| b.cmp(a).then_with(|| left.job_url.cmp(&right.job_url)));
    activity.result.failed_jobs = activity.failed.into_iter().map(|(_, job)| job).collect();
    activity.result
}

/// Whether a job records this status; any other status line is skipped.
fn known_status(status: &str) -> bool {
    use AgentJobStatus::*;
    [Queued, Running, Completed, Failed, Cancelled, Paused].iter().any(|known| known.as_str() == status)
}

/// Whether the log still holds `tail` just before `read`: it was appended to,
/// not rewritten.
fn ends_with(path: &Path, read: u64, tail: &[u8]) -> bool {
    let mut bytes = vec![0; tail.len()];
    File::open(path)
        .and_then(|mut file| {
            file.seek(SeekFrom::Start(read - tail.len() as u64))?;
            file.read_exact(&mut bytes)
        })
        .is_ok_and(|()| bytes == tail)
}

/// Reads the log's lines after `log.read`. A header without a valid date
/// leaves the job out; a status line with an unknown status or a malformed
/// date is skipped, so it doesn't replace the last valid one.
fn read_log(path: &Path, stamp: FileStamp, mut log: CachedLog) -> CachedLog {
    log.file = stamp;
    let Ok(mut file) = File::open(path) else { return log };
    if file.seek(SeekFrom::Start(log.read)).is_err() {
        return log;
    }
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    while let Ok(read) = reader.read_until(b'\n', &mut line) {
        // An unfinished last line is read again once the job completes it.
        if read == 0 || line.last() != Some(&b'\n') {
            break;
        }
        log.read += read as u64;
        keep_tail(&mut log.tail, &line);
        match serde_json::from_slice::<LineType<'_>>(&line).ok().map(|line| line.kind) {
            Some("header") if log.job.is_none() => log.job = serde_json::from_slice::<JobLogHeader>(&line).ok().and_then(saved_job),
            Some("status") => {
                if let (Some(job), Some(end)) = (log.job.as_mut(), serde_json::from_slice::<End>(&line).ok())
                    && known_status(&end.status)
                    && let Ok(at) = end.at.parse()
                {
                    job.end = Some((end.status, at, end.usage.and_then(|usage| usage.cost_usd)));
                }
            }
            _ => {}
        }
        line.clear();
    }
    log
}

/// Appends `line` to `tail`, keeping only its last [`TAIL`] bytes. Only those
/// bytes are copied: a long line's capacity would otherwise stay in the cache,
/// which holds a tail per saved log for as long as the server runs (DEV-1423).
fn keep_tail(tail: &mut Vec<u8>, line: &[u8]) {
    let limit = TAIL as usize;
    tail.extend_from_slice(line.get(line.len().saturating_sub(limit)..).unwrap_or(line));
    let keep = tail.len().saturating_sub(limit);
    tail.drain(..keep);
}

fn saved_job(header: JobLogHeader) -> Option<SavedJob> {
    Some(SavedJob {
        created: header.queued_at.as_deref().unwrap_or(&header.created_at).parse().ok()?,
        id: header.job_id,
        ticket: header.ticket_id,
        profile: header.agent_profile,
        end: None,
    })
}

struct Activity<'a> {
    result: StatusJobActivity,
    failed: Vec<(Timestamp, StatusFailedJob)>,
    now: Timestamp,
    since: Timestamp,
    base: &'a str,
}

impl Activity<'_> {
    fn add(&mut self, id: &str, ticket: &str, profile: Option<&str>, created: Timestamp, end: Option<(&str, Timestamp, Option<f64>)>) {
        let profile = profile.unwrap_or_default();
        if created > self.since && created <= self.now {
            let hours = self.now.duration_since(created).as_secs() / 3600;
            if let Ok(hour) = usize::try_from(hours) {
                self.result.profiles.entry(profile.to_string()).or_default().runs_per_hour[hour] += 1;
                *self.result.runs_by_ticket.entry(ticket.to_string()).or_default() += 1;
            }
        }
        let Some((status, at, cost)) = end.filter(|(_, at, _)| *at > self.since && *at <= self.now) else { return };
        if !matches!(status, "completed" | "failed" | "cancelled") {
            return;
        }
        let stats = self.result.profiles.entry(profile.to_string()).or_default();
        stats.cost_usd += cost.unwrap_or_default();
        match status {
            "completed" => stats.finished += 1,
            "cancelled" => stats.cancelled += 1,
            "failed" => {
                stats.failed += 1;
                self.failed.push((
                    at,
                    StatusFailedJob {
                        ticket_id: ticket.to_string(),
                        profile: profile.to_string(),
                        finished_at: at.to_string(),
                        job_url: format!("{}/agents?job={id}", self.base),
                    },
                ));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_log_line_leaves_only_the_tail_in_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.jsonl");
        let long = format!("{{\"type\":\"event\",\"text\":\"{}\"}}\n", "x".repeat(200_000));
        let last = "{\"type\":\"event\",\"text\":\"short\"}\n";
        fs::write(&path, format!("{long}{last}")).unwrap();
        let stamp = FileStamp::of(&fs::metadata(&path).unwrap()).unwrap();

        let log = read_log(&path, stamp, CachedLog::default());

        let content = fs::read(&path).unwrap();
        assert_eq!(log.read, content.len() as u64);
        assert_eq!(log.tail, content[content.len() - TAIL as usize..]);
        assert!(log.tail.capacity() <= 2 * TAIL as usize, "the tail keeps {} bytes of capacity", log.tail.capacity());
        assert!(ends_with(&path, log.read, &log.tail));
    }
}
