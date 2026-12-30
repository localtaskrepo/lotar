//! Agent job log persistence.
//!
//! Writes job events to `<logs_dir>/<JOB_ID>.jsonl` files for later retrieval.
//! Uses JSON Lines format so events can be appended incrementally.
//!
//! Logs go to `<tasks dir>/@agent-logs` unless `agent_logs_dir` names another
//! folder (relative to the workspace root, or absolute) or turns logging off
//! with `off`. The folder gets a `.gitignore` so logs are never committed by
//! accident. Job logs are kept by age and size ([`prune_job_logs`], DEV-693).
//! Tickets' event logs live in the same folder (`ticket_event_log`, DEV-1027),
//! and so does the usage history, which job log cleanup keeps
//! (`agent_usage_history`, DEV-1293), and the full output of a merge job's
//! failed checks and pushes, which goes with its job's log (DEV-1872, DEV-2220).

use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::jsonl;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The rare parts are boxed, as every ended job keeps a few entries in memory (DEV-2441).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobLogEntry {
    pub kind: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub message: Option<String>,
    /// The event's sequence, as the live stream sent it (DEV-518). Logs of
    /// older versions have none; their events count by line.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sequence: Option<u64>,
    /// The tool call of an `agent_job_tool` entry (DEV-766).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub tool: Option<Box<crate::api_types::AgentJobTool>>,
    /// The plan of an `agent_job_plan` entry (DEV-774).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub plan: Option<Vec<crate::api_types::AgentJobPlanEntry>>,
    /// The turn of an `agent_job_transcript` entry (DEV-909).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub transcript: Option<Box<crate::api_types::AgentJobTranscriptRef>>,
    /// The question open when the entry was written, so other processes can
    /// show and answer it (DEV-2175).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub question: Option<Box<crate::api_types::AgentJobQuestion>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobLogHeader {
    pub job_id: String,
    pub ticket_id: String,
    /// Empty when the log names none: the job still counts (DEV-1560).
    #[serde(default)]
    pub runner: String,
    pub created_at: String,
    /// When the job was queued, for a job that waited in the queue (DEV-882).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub queued_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub worktree_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub worktree_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort: Option<String>,
    /// The job's agent profile, so a later job continues its own profile's
    /// thread (DEV-472).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_profile: Option<String>,
    /// The agent host the job ran on (DEV-901); none: this machine.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub host: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum JobLogLine {
    #[serde(rename = "header")]
    Header(JobLogHeader),
    #[serde(rename = "event")]
    Event(JobLogEntry),
    #[serde(rename = "status")]
    Status(JobStatusLine),
    /// The prompt and settings of the job's first turn (DEV-767).
    #[serde(rename = "run_inputs")]
    RunInputs(Box<crate::api_types::AgentJobRunInputs>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobStatusLine {
    pub status: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub usage: Option<crate::api_types::AgentJobUsage>,
    /// Round classification at completion, including merges launched without a named profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_kind: Option<String>,
    /// The runner's session (a T3 Code thread id), for a later job that
    /// continues it (DEV-368).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub session_id: Option<String>,
    /// The worktree and branch the job's T3 Code thread ended in: T3 Code
    /// makes them after the header is written (DEV-550).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub worktree_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub worktree_branch: Option<String>,
    /// The commit the job's thread ended on, when the ticket's branch
    /// pointed at it then: a later job that continues the thread may move
    /// the thread's branch on from it to the ticket's branch (DEV-550).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub ticket_commit: Option<String>,
    /// The agent's own session the job ended in (a T3 Code thread id): a
    /// session name outlives it when a job starts a new one (DEV-550).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub agent_session: Option<String>,
    /// When a job paused on a provider's usage limit runs again (DEV-584).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub resumes_at: Option<String>,
}

pub struct AgentLogService;

/// Default log folder inside the tasks directory.
pub const DEFAULT_LOGS_DIR: &str = "@agent-logs";

/// The log folder to use: the configured one, the default
/// `<tasks dir>/@agent-logs` when none is set, or `None` when logging is
/// turned off (`off`, `false` or `none`).
pub fn effective_logs_dir(tasks_dir: &Path, configured: Option<&str>) -> Option<String> {
    match configured.map(str::trim) {
        None | Some("") => Some(tasks_dir.join(DEFAULT_LOGS_DIR).to_string_lossy().to_string()),
        Some(value) if ["off", "false", "none"].iter().any(|off| value.eq_ignore_ascii_case(off)) => None,
        Some(value) => Some(value.to_string()),
    }
}

/// Keep logs out of version control.
pub(crate) fn prepare_logs_dir(dir: &Path) {
    // The `*` .gitignore only goes into a folder that holds nothing but job
    // logs and tickets' event logs (DEV-1027), so pointing agent_logs_dir at
    // an existing folder can't hide its other files from git (DEV-279).
    let ignore = dir.join(".gitignore");
    let only_logs = fs::read_dir(dir).is_ok_and(|entries| {
        entries.filter_map(Result::ok).all(|entry| {
            let path = entry.path();
            is_job_log(&path)
                || log_of_output(&path).is_some()
                || crate::services::ticket_event_log::is_ticket_event_log(&path)
                || crate::services::agent_usage_history::is_usage_history(&path)
        })
    });
    if !ignore.exists() && only_logs {
        let _ = fs::write(&ignore, "# Agent job logs written by LoTaR\n*\n");
    }
}

/// Remove job logs by age and size (DEV-693): a log last written more than
/// `keep_days` ago goes, and while the folder's logs take more than `max_mb`
/// MiB the oldest go first, also younger ones. `keep` is asked once per log
/// that would go, with its header (`None`: the log has none); a log it keeps
/// (an open ticket's or a running job's) stays whatever its age and size.
/// A job's check and push outputs count to its log's size and go with it
/// (DEV-1872, DEV-2220).
/// Unreadable files and failed deletes are skipped. Returns the removed logs.
pub fn prune_job_logs(
    dir: &Path,
    history: &crate::config::types::AgentJobHistoryConfig,
    now: std::time::SystemTime,
    keep: &mut dyn FnMut(Option<&JobLogHeader>) -> bool,
) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut logs: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
    let mut outputs: HashMap<PathBuf, Vec<(u64, PathBuf)>> = HashMap::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let log = log_of_output(&path);
        if log.is_none() && !is_job_log(&path) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else { continue };
        if let Some(log) = log {
            outputs.entry(log).or_default().push((metadata.len(), path));
        } else if let Ok(modified) = metadata.modified() {
            logs.push((modified, metadata.len(), path));
        }
    }
    for (_, len, path) in &mut logs {
        *len += outputs.get(path).into_iter().flatten().map(|(len, _)| len).sum::<u64>();
    }
    logs.sort();
    let cutoff = now.checked_sub(std::time::Duration::from_secs(u64::from(history.keep_days) * 86_400));
    let limit = (history.max_mb > 0).then(|| history.max_mb.saturating_mul(1024 * 1024));
    let mut total: u64 = logs.iter().map(|(_, len, _)| len).sum();
    let mut removed = Vec::new();
    for (modified, len, path) in logs {
        let too_old = cutoff.is_some_and(|cutoff| modified < cutoff);
        let too_big = limit.is_some_and(|limit| total > limit);
        if !too_old && !too_big {
            // Sorted oldest first: the rest are younger and the folder fits.
            break;
        }
        if keep(read_header(&path).as_ref()) {
            continue;
        }
        // The outputs first: one left without its log would never go.
        let outputs_gone = outputs.get(&path).into_iter().flatten().all(|(_, output)| fs::remove_file(output).is_ok());
        if !outputs_gone || fs::remove_file(&path).is_err() {
            continue;
        }
        total = total.saturating_sub(len);
        removed.push(path);
    }
    removed
}

/// A log's header line, `None` when the first line is no header.
fn read_header(path: &Path) -> Option<JobLogHeader> {
    let line = jsonl::lines(BufReader::new(File::open(path).ok()?)).next()?.ok()?;
    match serde_json::from_str::<JobLogLine>(&line).ok()? {
        JobLogLine::Header(header) => Some(header),
        _ => None,
    }
}

impl AgentLogService {
    /// [`prune_job_logs`] on a configured log folder, as of now.
    pub fn prune_logs(
        workspace_root: &Path,
        logs_dir: &str,
        history: &crate::config::types::AgentJobHistoryConfig,
        keep: &mut dyn FnMut(Option<&JobLogHeader>) -> bool,
    ) -> Vec<PathBuf> {
        prune_job_logs(&resolve_logs_dir(workspace_root, logs_dir), history, std::time::SystemTime::now(), keep)
    }

    /// Initialize log file for a new job. Writes header line.
    /// Only writes if logs_dir is provided.
    pub fn init_log(workspace_root: &Path, logs_dir: Option<&str>, header: JobLogHeader) -> LoTaRResult<()> {
        let Some(logs_dir) = logs_dir else {
            return Ok(());
        };

        let path = resolve_log_path(workspace_root, logs_dir, &header.job_id)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            prepare_logs_dir(parent);
        }

        let header = JobLogLine::Header(header);

        let replaces = path.exists();
        let mut file = File::create(&path)?;
        let line = serde_json::to_string(&header).map_err(|e| LoTaRError::SerializationError(e.to_string()))?;
        writeln!(file, "{}", line)?;
        if replaces {
            mark_folder_changed(&path);
        }
        Ok(())
    }

    /// Changes the header of an existing log in place and keeps its events.
    pub fn update_header(workspace_root: &Path, logs_dir: Option<&str>, job_id: &str, change: impl FnOnce(&mut JobLogHeader)) -> LoTaRResult<()> {
        let Some(logs_dir) = logs_dir else {
            return Ok(());
        };
        let path = resolve_log_path(workspace_root, logs_dir, job_id)?;
        if !path.exists() {
            return Ok(());
        }
        let log = fs::read(&path)?;
        let (first, rest) = log.split_at(log.iter().position(|byte| *byte == b'\n').map_or(log.len(), |end| end + 1));
        let Ok(JobLogLine::Header(mut header)) = serde_json::from_slice::<JobLogLine>(first) else {
            return Ok(());
        };
        change(&mut header);
        let line = serde_json::to_string(&JobLogLine::Header(header)).map_err(|e| LoTaRError::SerializationError(e.to_string()))?;
        let staged = path.with_extension("header.tmp");
        fs::write(&staged, [line.as_bytes(), b"\n", rest].concat())?;
        fs::rename(&staged, &path)?;
        Ok(())
    }

    /// Append an event line to the log file.
    /// Only writes if logs_dir is provided.
    pub fn append_event(workspace_root: &Path, logs_dir: Option<&str>, job_id: &str, entry: JobLogEntry) -> LoTaRResult<()> {
        let Some(logs_dir) = logs_dir else {
            return Ok(());
        };

        let path = resolve_log_path(workspace_root, logs_dir, job_id)?;
        if !path.exists() {
            // Log file not initialized, skip
            return Ok(());
        }

        let entry = JobLogLine::Event(entry);

        let line = serde_json::to_string(&entry).map_err(|e| LoTaRError::SerializationError(e.to_string()))?;
        append_line(&path, &line)?;
        Ok(())
    }

    /// Write final status line to the log file.
    /// Only writes if logs_dir is provided.
    pub fn write_status(
        workspace_root: &Path,
        logs_dir: Option<&str>,
        job_id: &str,
        status: &str,
        at: &str,
        exit_code: Option<i32>,
        summary: Option<String>,
    ) -> LoTaRResult<()> {
        Self::write_status_with_usage(
            workspace_root,
            logs_dir,
            job_id,
            JobStatusLine {
                status: status.to_string(),
                at: at.to_string(),
                exit_code,
                summary,
                usage: None,
                round_kind: None,
                session_id: None,
                worktree_path: None,
                worktree_branch: None,
                ticket_commit: None,
                agent_session: None,
                resumes_at: None,
            },
        )
    }

    /// Write the final status line, including what the job used.
    pub fn write_status_with_usage(workspace_root: &Path, logs_dir: Option<&str>, job_id: &str, status_line: JobStatusLine) -> LoTaRResult<()> {
        let Some(logs_dir) = logs_dir else {
            return Ok(());
        };

        let path = resolve_log_path(workspace_root, logs_dir, job_id)?;
        if !path.exists() {
            return Ok(());
        }

        let status_line = JobLogLine::Status(status_line);

        let line = serde_json::to_string(&status_line).map_err(|e| LoTaRError::SerializationError(e.to_string()))?;
        append_line(&path, &line)?;
        // The job's line in the usage history, which outlives the log (DEV-1293); a failed write costs only
        // that line, not the job's end.
        if let Err(err) = crate::services::agent_usage_history::record_job_end(&path) {
            eprintln!("lotar: could not add job {job_id} to the agent usage history: {err}");
        }
        Ok(())
    }

    /// A new file for the full output of a check or push the job runs, next to
    /// its log: `<JOB_ID>.check-<n>.log` (DEV-1872), `<JOB_ID>.push-<n>.log`
    /// (DEV-2220). `None` when the job has no log.
    pub fn create_output(workspace_root: &Path, logs_dir: Option<&str>, job_id: &str, of: OutputOf) -> Option<(PathBuf, File)> {
        let log = resolve_log_path(workspace_root, logs_dir?, job_id).ok().filter(|log| log.exists())?;
        for n in 1u32.. {
            let path = log.with_file_name(format!("{}{}{n}.log", job_id.trim(), of.infix()));
            match File::create_new(&path) {
                Ok(file) => return Some((path, file)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return None,
            }
        }
        None
    }

    /// Append the job's `run_inputs` line (DEV-767). Only writes if logs_dir is provided and the log exists.
    pub fn append_run_inputs(workspace_root: &Path, logs_dir: Option<&str>, job_id: &str, inputs: crate::api_types::AgentJobRunInputs) -> LoTaRResult<()> {
        let Some(logs_dir) = logs_dir else {
            return Ok(());
        };
        let path = resolve_log_path(workspace_root, logs_dir, job_id)?;
        if !path.exists() {
            return Ok(());
        }
        let line = serde_json::to_string(&JobLogLine::RunInputs(Box::new(inputs))).map_err(|e| LoTaRError::SerializationError(e.to_string()))?;
        append_line(&path, &line)?;
        Ok(())
    }

    /// Load all events from a log file.
    pub fn load_events(workspace_root: &Path, logs_dir: &str, job_id: &str) -> LoTaRResult<Vec<JobLogEntry>> {
        let path = resolve_log_path(workspace_root, logs_dir, job_id)?;
        if !path.exists() {
            return Ok(Vec::new());
        }

        let file = File::open(&path)?;
        let reader = BufReader::new(file);
        let mut events = Vec::new();

        for line in jsonl::lines(reader) {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(JobLogLine::Event(entry)) = serde_json::from_str::<JobLogLine>(&line) {
                events.push(entry);
            }
        }

        Ok(events)
    }

    /// The job's `run_inputs` line (DEV-767): `None` when the log is missing or has none, as logs from before it.
    pub fn load_run_inputs(workspace_root: &Path, logs_dir: &str, job_id: &str) -> LoTaRResult<Option<crate::api_types::AgentJobRunInputs>> {
        let path = resolve_log_path(workspace_root, logs_dir, job_id)?;
        if !path.exists() {
            return Ok(None);
        }
        for line in jsonl::lines(BufReader::new(File::open(&path)?)) {
            let line = line?;
            if line.starts_with(r#"{"type":"run_inputs""#)
                && let Ok(JobLogLine::RunInputs(inputs)) = serde_json::from_str::<JobLogLine>(&line)
            {
                return Ok(Some(*inputs));
            }
        }
        Ok(None)
    }

    /// Load header from a log file.
    pub fn load_header(workspace_root: &Path, logs_dir: &str, job_id: &str) -> LoTaRResult<Option<JobLogHeader>> {
        let path = resolve_log_path(workspace_root, logs_dir, job_id)?;
        if !path.exists() {
            return Ok(None);
        }

        let file = File::open(&path)?;
        let reader = BufReader::new(file);

        for line in jsonl::lines(reader) {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(JobLogLine::Header(header)) = serde_json::from_str::<JobLogLine>(&line) {
                return Ok(Some(header));
            }
            // Header should be first line
            break;
        }

        Ok(None)
    }

    /// Load final status from a log file (last status line).
    pub fn load_status(workspace_root: &Path, logs_dir: &str, job_id: &str) -> LoTaRResult<Option<JobStatusLine>> {
        let path = resolve_log_path(workspace_root, logs_dir, job_id)?;
        if !path.exists() {
            return Ok(None);
        }

        let file = File::open(&path)?;
        let reader = BufReader::new(file);
        let mut last_status: Option<JobStatusLine> = None;

        for line in jsonl::lines(reader) {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(JobLogLine::Status(status)) = serde_json::from_str::<JobLogLine>(&line) {
                last_status = Some(status);
            }
        }

        Ok(last_status)
    }

    /// A whole job log: header, events and the last status line (DEV-518).
    /// `None` when the log is missing or has no header.
    pub fn load_job(workspace_root: &Path, logs_dir: &str, job_id: &str) -> LoTaRResult<Option<SavedJob>> {
        let path = resolve_log_path(workspace_root, logs_dir, job_id)?;
        if !path.exists() {
            return Ok(None);
        }
        Ok(read_saved_job(&path))
    }

    /// Every job log in the folder, newest first; logs without a header are skipped.
    pub fn load_jobs(workspace_root: &Path, logs_dir: &str) -> Vec<SavedJob> {
        #[cfg(any(test, feature = "test-support"))]
        WHOLE_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = resolve_logs_dir(workspace_root, logs_dir);
        let Ok(entries) = fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut jobs: Vec<SavedJob> =
            entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| is_job_log(path)).filter_map(|path| read_saved_job(&path)).collect();
        jobs.sort_by(|a, b| b.header.created_at.cmp(&a.header.created_at));
        jobs
    }

    /// [`Self::load_jobs`] for job lists (DEV-962): each log with only the events a list shows (see
    /// [`SavedJob::for_list`]), read again once the file changed (see [`LogStamp`]). A log that couldn't be read
    /// in full is read again on the next list. A list re-read every log in full on every request, slow on a busy
    /// machine with many logs. The jobs are the cache's own, not copies: the server asks every 30 s, and copies of
    /// 11,000 jobs each time left hundreds of megabytes of freed memory behind (DEV-1423). An ended job's texts stay
    /// in its log (see [`SavedJob::texts_at`]).
    pub fn load_job_summaries(workspace_root: &Path, logs_dir: &str) -> Vec<Arc<SavedJob>> {
        Self::summaries_read_with(workspace_root, logs_dir, read_log)
    }

    /// [`Self::load_job_summaries`] with `read` reading each log, so a test can fail a read without changing the
    /// log's metadata (DEV-1043).
    fn summaries_read_with(workspace_root: &Path, logs_dir: &str, read: impl Fn(&Path) -> ReadLog) -> Vec<Arc<SavedJob>> {
        let dir = resolve_logs_dir(workspace_root, logs_dir);
        let Ok(meta) = fs::metadata(&dir) else {
            return Vec::new();
        };
        let Ok(mut cache) = SUMMARY_CACHE.lock() else {
            return Self::load_jobs(workspace_root, logs_dir).into_iter().map(|job| Arc::new(job.for_list())).collect();
        };
        cache.entry(dir.clone()).or_default().list(&dir, &meta, &read)
    }

    /// One job's log as [`Self::load_job_summaries`] lists it, without a look at the other logs (DEV-1611).
    pub fn load_job_summary(workspace_root: &Path, logs_dir: &str, job_id: &str) -> Option<Arc<SavedJob>> {
        let path = resolve_log_path(workspace_root, logs_dir, job_id).ok()?;
        match SUMMARY_CACHE.lock() {
            Ok(mut cache) => cache.entry(path.parent()?.to_path_buf()).or_default().summary(&path, &read_log)?.0,
            Err(_) => read_saved_job(&path).map(|job| Arc::new(job.for_list())),
        }
    }

    /// List all job log files in the logs directory, not the tickets' event logs (DEV-1027).
    pub fn list_logs(workspace_root: &Path, logs_dir: &str) -> LoTaRResult<Vec<String>> {
        let resolved_dir = resolve_logs_dir(workspace_root, logs_dir);
        if !resolved_dir.exists() {
            return Ok(Vec::new());
        }

        let mut job_ids = Vec::new();
        for entry in fs::read_dir(&resolved_dir)? {
            let entry = entry?;
            let path = entry.path();
            if is_job_log(&path)
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                job_ids.push(stem.to_string());
            }
        }

        job_ids.sort();
        job_ids.reverse(); // Newest first
        Ok(job_ids)
    }
}

/// How long after its last write an ended log settles: job lists then look at it again only once its folder changed.
const SETTLES_AFTER: Duration = Duration::from_secs(60);

/// How long a folder's settled logs go without a look when the folder shows no change, for a change by something
/// other than lotar.
const FULL_LOOK_EVERY: Duration = Duration::from_secs(300);

/// A folder changed less than this ago can change again within the same timestamp, so its next list looks at every log.
const FOLDER_TIME_STEP: Duration = Duration::from_secs(2);

/// How long ago `meta`'s file was written; zero when unknown or in the future, so it counts as just written.
fn since_write(meta: &fs::Metadata) -> Duration {
    meta.modified().ok().and_then(|at| at.elapsed().ok()).unwrap_or_default()
}

/// Appends `line` to a job log. A list doesn't look at settled logs (see [`LogFolder`]), so a line for one also
/// marks its folder changed, for every process that lists it. Half of [`SETTLES_AFTER`] leaves room for a list
/// that looks at the log between this check and the write.
fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    let may_be_settled = fs::metadata(path).is_ok_and(|meta| since_write(&meta) >= SETTLES_AFTER / 2);
    let settled = may_be_settled && read_saved_job(path).is_some_and(|job| job.status.is_some());
    jsonl::append(path, false, line)?;
    if settled {
        mark_folder_changed(path);
    }
    Ok(())
}

/// Gives the log's folder a new modification time, as writing into a file doesn't: a file is made and removed.
fn mark_folder_changed(log: &Path) {
    let mark = log.with_extension(format!("changed-{}.tmp", std::process::id()));
    if let Err(err) = File::create(&mark).and_then(|_| fs::remove_file(&mark)) {
        eprintln!("lotar: could not mark {} changed; job lists show it within {} s: {err}", log.display(), FULL_LOOK_EVERY.as_secs());
    }
}

/// One folder's logs as job lists show them. Looking at every log on each list was most of the time of
/// `GET /api/jobs` on a hub with 12,000 logs (DEV-2440), so a list looks at them all only when the folder changed:
/// a new, deleted or replaced log changes it, and lotar marks it when it adds to a settled log ([`append_line`]).
/// Between those, only the logs that aren't settled are looked at.
#[derive(Default)]
struct LogFolder {
    /// Each log's summary with the size and time it was read at.
    logs: HashMap<Arc<Path>, (LogStamp, Option<Arc<SavedJob>>)>,
    /// The folder at the last look at every log, and when that was; `None`: the next list looks at them all.
    looked: Option<(LogStamp, Instant)>,
    /// The logs that ended [`SETTLES_AFTER`] ago or earlier.
    settled: Vec<Arc<SavedJob>>,
    /// The other logs, also those that couldn't be read.
    open: Vec<PathBuf>,
}

impl LogFolder {
    /// The folder's jobs, newest first; `meta` is the folder's, read before its entries.
    fn list(&mut self, dir: &Path, meta: &fs::Metadata, read: &impl Fn(&Path) -> ReadLog) -> Vec<Arc<SavedJob>> {
        let stamp = LogStamp::of(meta);
        let unchanged = self.looked.as_ref().is_some_and(|(seen, at)| *seen == stamp && at.elapsed() < FULL_LOOK_EVERY);
        let paths: Vec<PathBuf> = if unchanged {
            std::mem::take(&mut self.open)
        } else {
            let Ok(entries) = fs::read_dir(dir) else {
                return Vec::new();
            };
            self.looked = (since_write(meta) >= FOLDER_TIME_STEP).then(|| (stamp, Instant::now()));
            self.settled.clear();
            self.open.clear();
            let paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| is_job_log(path)).collect();
            let present: std::collections::HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
            self.logs.retain(|path, _| present.contains(&**path));
            paths
        };
        let mut open_jobs = Vec::new();
        for path in paths {
            let Some((job, age)) = self.summary(&path, read) else { continue };
            match job {
                Some(job) if job.status.is_some() && age >= SETTLES_AFTER && self.logs.contains_key(path.as_path()) => self.settled.push(job),
                job => {
                    self.open.push(path);
                    open_jobs.extend(job);
                }
            }
        }
        let newest_first = |a: &Arc<SavedJob>, b: &Arc<SavedJob>| b.header.created_at.cmp(&a.header.created_at);
        // Kept sorted, so sorting the whole list again is one pass over it.
        self.settled.sort_by(newest_first);
        let mut jobs = self.settled.clone();
        jobs.extend(open_jobs);
        jobs.sort_by(newest_first);
        jobs
    }

    /// The log's list summary, from the cache unless the file changed, and how long ago the log was written;
    /// `None`: there is no such log.
    fn summary(&mut self, path: &Path, read: &impl Fn(&Path) -> ReadLog) -> Option<(Option<Arc<SavedJob>>, Duration)> {
        #[cfg(any(test, feature = "test-support"))]
        SUMMARY_LOOKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let meta = fs::metadata(path).ok()?;
        let (stamp, age) = (LogStamp::of(&meta), since_write(&meta));
        if let Some((cached, job)) = self.logs.get(path)
            && *cached == stamp
        {
            return Some((job.clone(), age));
        }
        #[cfg(any(test, feature = "test-support"))]
        SUMMARY_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let ReadLog { job, whole, summary_at, message_at } = read(path);
        if !whole {
            self.logs.remove(path);
            return Some((job.map(|job| Arc::new(job.for_list())), age));
        }
        let log: Arc<Path> = path.into();
        let job = job.map(|job| {
            Arc::new(if job.status.is_some() {
                job.without_texts(TextsAt { log: log.clone(), summary: summary_at, message: message_at })
            } else {
                job.for_list()
            })
        });
        self.logs.insert(log, (stamp, job.clone()));
        Some((job, age))
    }
}

/// How many logs job lists looked at for a change, for tests of which ones they look at (DEV-2440).
#[cfg(any(test, feature = "test-support"))]
pub static SUMMARY_LOOKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many logs were read for job lists, for tests of what reads them (DEV-1611).
#[cfg(any(test, feature = "test-support"))]
pub static SUMMARY_READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How often [`AgentLogService::load_jobs`] read a folder's logs in full, for tests of what reads them (DEV-1340).
#[cfg(any(test, feature = "test-support"))]
pub static WHOLE_READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A job as its log saved it.
#[derive(Debug, Clone)]
pub struct SavedJob {
    pub header: JobLogHeader,
    pub events: Vec<JobLogEntry>,
    /// The last status line: a job writes one as it ends.
    pub status: Option<JobStatusLine>,
    /// Where the log holds the summary and last message, for the list summary of an ended job: it has them empty, as
    /// the texts of every job that ever ran added up to most of the memory the jobs took (DEV-2441).
    pub texts_at: Option<Arc<TextsAt>>,
}

/// Where a job's log holds the texts a job list shows.
#[derive(Debug)]
pub struct TextsAt {
    log: Arc<Path>,
    /// The last status line, when it has a summary.
    summary: Option<LineAt>,
    /// The event whose message is the job's last message.
    message: Option<LineAt>,
}

/// A line's first byte in its log, and its length.
#[derive(Debug, Clone, Copy)]
struct LineAt {
    start: u64,
    len: usize,
}

impl LineAt {
    fn read(self, log: &mut File) -> Option<JobLogLine> {
        let mut line = vec![0; self.len];
        log.seek(SeekFrom::Start(self.start)).ok()?;
        log.read_exact(&mut line).ok()?;
        serde_json::from_slice(&line).ok()
    }
}

impl TextsAt {
    /// The job's summary and last message; none when its log is gone.
    pub fn read(&self) -> (Option<String>, Option<String>) {
        self.read_lines().unwrap_or_else(|| {
            // The log was rewritten since, as for a new header, so its lines moved.
            let Some(job) = read_saved_job(&self.log) else { return (None, None) };
            let message = job.events.into_iter().rev().find(JobLogEntry::shows_as_last_message).and_then(|entry| entry.message);
            (job.status.and_then(|status| status.summary), message)
        })
    }

    /// `None` when a line isn't where it was.
    fn read_lines(&self) -> Option<(Option<String>, Option<String>)> {
        let mut log = File::open(&self.log).ok()?;
        let summary = match self.summary.map(|line| line.read(&mut log)) {
            Some(Some(JobLogLine::Status(status))) => status.summary,
            Some(_) => return None,
            None => None,
        };
        let message = match self.message.map(|line| line.read(&mut log)) {
            Some(Some(JobLogLine::Event(entry))) => entry.message,
            Some(_) => return None,
            None => None,
        };
        Some((summary, message))
    }
}

/// What tells a log changed: its size and modification time, and on Unix the file itself and its change time,
/// so a log replaced by one of the same size and modification time is read again.
#[derive(Clone, PartialEq, Eq)]
struct LogStamp {
    modified: Option<std::time::SystemTime>,
    len: u64,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl LogStamp {
    fn of(meta: &fs::Metadata) -> LogStamp {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        LogStamp {
            modified: meta.modified().ok(),
            len: meta.len(),
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        }
    }
}

/// [`AgentLogService::load_job_summaries`]'s logs by folder.
static SUMMARY_CACHE: std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, LogFolder>>> = std::sync::LazyLock::new(Default::default);

/// Whether an event's message is the job's last message (DEV-1362): what
/// the agent reports it does (progress, a reply, a tool's start or failure)
/// or how the job ended. Not a takeover or stall note, which is lotar's
/// (DEV-1022), a thought, the prompt, or a tool's completion, which doesn't
/// say what the agent does now (DEV-789). The web UI applies the same rule to
/// live events (`view/features/agents/useAgentActivity.ts`).
pub fn shows_as_last_message(kind: &str, tool: Option<&crate::api_types::AgentJobTool>) -> bool {
    match kind {
        "agent_job_progress"
        | "agent_job_message"
        | "agent_job_result"
        | "agent_job_completed"
        | "agent_job_failed"
        | "agent_job_cancelled"
        | "agent_job_paused" => true,
        "agent_job_tool" => tool.is_none_or(|tool| tool.status != "completed"),
        _ => false,
    }
}

impl JobLogEntry {
    /// Whether the job list shows this entry's message as the job's last message (DEV-1362).
    pub fn shows_as_last_message(&self) -> bool {
        self.message.is_some() && shows_as_last_message(&self.kind, self.tool.as_deref())
    }
}

impl SavedJob {
    /// The job with the events a job list reads: the first start, the last with a message, the last stall or
    /// orphan mark (DEV-1003), the last message it shows (DEV-1362), and the last.
    pub fn for_list(self) -> SavedJob {
        let started = self.events.iter().position(|entry| entry.kind == "agent_job_started");
        let message = self.events.iter().rposition(|entry| entry.message.is_some());
        let marked = self.events.iter().rposition(|entry| matches!(entry.kind.as_str(), "agent_job_stalled" | "agent_job_orphaned"));
        let shown = self.events.iter().rposition(JobLogEntry::shows_as_last_message);
        let last = self.events.len().checked_sub(1);
        let mut keep: Vec<usize> = [started, message, marked, shown, last].into_iter().flatten().collect();
        keep.sort_unstable();
        keep.dedup();
        let mut events: Vec<_> = self.events.into_iter().enumerate().filter(|(index, _)| keep.contains(index)).map(|(_, entry)| entry).collect();
        // Collected in place: without this the list keeps the room of the log's every event (DEV-1423).
        events.shrink_to_fit();
        SavedJob { events, ..self }
    }

    /// An ended job with what a job list reads of it but its texts, which stay in the log at `texts`: the events
    /// without their content, the message of the last one shown empty.
    fn without_texts(self, texts: TextsAt) -> SavedJob {
        let mut job = self.for_list();
        let shown = job.events.iter().rposition(JobLogEntry::shows_as_last_message);
        let mut index = 0;
        job.events.retain_mut(|entry| {
            let is_shown = Some(index) == shown;
            index += 1;
            let JobLogEntry { kind, at, sequence, .. } = entry;
            *entry = JobLogEntry {
                kind: std::mem::take(kind),
                at: std::mem::take(at),
                sequence: *sequence,
                message: is_shown.then(String::new),
                tool: None,
                plan: None,
                transcript: None,
                question: None,
            };
            is_shown || matches!(entry.kind.as_str(), "agent_job_started" | "agent_job_stalled" | "agent_job_orphaned")
        });
        job.events.shrink_to_fit();
        if let Some(status) = &mut job.status {
            status.summary = status.summary.is_some().then(String::new);
        }
        job.texts_at = Some(Arc::new(texts));
        job
    }
}

fn read_saved_job(path: &Path) -> Option<SavedJob> {
    read_log(path).job
}

/// The job a log holds.
#[derive(Default)]
struct ReadLog {
    job: Option<SavedJob>,
    /// Whether the log could be read to its end.
    whole: bool,
    /// The lines of [`TextsAt`].
    summary_at: Option<LineAt>,
    message_at: Option<LineAt>,
}

fn read_log(path: &Path) -> ReadLog {
    let mut log = ReadLog::default();
    let Ok(file) = File::open(path) else {
        return log;
    };
    let mut header = None;
    let mut events = Vec::new();
    let mut status = None;
    log.whole = true;
    let mut next = 0;
    for line in BufReader::new(file).split(b'\n') {
        let Ok(line) = line else {
            log.whole = false;
            break;
        };
        let at = LineAt { start: next, len: line.len() };
        next += line.len() as u64 + 1;
        // A line cut inside a character isn't valid JSON either.
        match serde_json::from_slice::<JobLogLine>(&line) {
            Ok(JobLogLine::Header(found)) if header.is_none() => header = Some(found),
            Ok(JobLogLine::Event(entry)) => {
                if entry.shows_as_last_message() {
                    log.message_at = Some(at);
                }
                events.push(entry);
            }
            Ok(JobLogLine::Status(found)) => {
                log.summary_at = found.summary.is_some().then_some(at);
                status = Some(found);
            }
            _ => {}
        }
    }
    log.job = header.map(|header| SavedJob { header, events, status, texts_at: None });
    log
}

/// Resolve the logs directory path. Supports both relative and absolute paths.
pub fn resolve_logs_dir(workspace_root: &Path, logs_dir: &str) -> PathBuf {
    let logs_path = Path::new(logs_dir);
    let resolved = if logs_path.is_absolute() { logs_path.to_path_buf() } else { workspace_root.join(logs_dir) };
    // Never the workspace root itself: LoTaR writes a `*` .gitignore into
    // its logs folder (DEV-279). `agent_logs_dir: .` gets a subfolder.
    let same = |a: &Path, b: &Path| a.canonicalize().ok().zip(b.canonicalize().ok()).is_some_and(|(a, b)| a == b);
    if same(&resolved, workspace_root) { resolved.join("lotar-agent-logs") } else { resolved }
}

/// A job log LoTaR wrote: `job-<id>.jsonl`.
pub fn is_job_log(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "jsonl") && path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("job-"))
}

/// The step of a merge job whose full output a file holds.
#[derive(Clone, Copy)]
pub enum OutputOf {
    Check,
    Push,
}

impl OutputOf {
    /// Between the job's ID and the number in the file's name.
    fn infix(self) -> &'static str {
        match self {
            Self::Check => ".check-",
            Self::Push => ".push-",
        }
    }
}

/// The job log that `path`, a check's or push's output
/// (`job-<id>.check-<n>.log`), belongs to; `None` for any other file.
fn log_of_output(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?.strip_suffix(".log")?;
    let (job_id, n) = [OutputOf::Check, OutputOf::Push].into_iter().find_map(|of| name.rsplit_once(of.infix()))?;
    (job_id.starts_with("job-") && n.parse::<u32>().is_ok()).then(|| path.with_file_name(format!("{job_id}.jsonl")))
}

fn resolve_log_path(workspace_root: &Path, logs_dir: &str, job_id: &str) -> LoTaRResult<PathBuf> {
    let trimmed = job_id.trim();
    if trimmed.is_empty() {
        return Err(LoTaRError::ValidationError("Missing job id".to_string()));
    }
    // Job IDs have format: job-<timestamp>-<counter>
    // Validate no path traversal
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err(LoTaRError::ValidationError("Invalid job id".to_string()));
    }

    let resolved_dir = resolve_logs_dir(workspace_root, logs_dir);
    let path = resolved_dir.join(format!("{}.jsonl", trimmed));

    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(LoTaRError::ValidationError("Invalid log path".to_string()));
    }

    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// DEV-1423: a server keeps up to five events of every job, and few events carry a tool call, a transcript
    /// or a question. With those in each event, one took 576 bytes.
    #[test]
    fn a_plain_event_keeps_no_room_for_a_tool_call_transcript_or_question() {
        assert!(std::mem::size_of::<JobLogEntry>() <= 136, "{} bytes", std::mem::size_of::<JobLogEntry>());
    }

    fn entry(kind: &str, at: &str, message: Option<&str>) -> JobLogEntry {
        JobLogEntry {
            kind: kind.to_string(),
            at: at.to_string(),
            message: message.map(str::to_string),
            sequence: None,
            tool: None,
            plan: None,
            transcript: None,
            question: None,
        }
    }

    #[test]
    fn logs_default_to_the_tasks_dir_and_can_be_turned_off() {
        let tasks = Path::new("/work/.tasks");
        assert_eq!(effective_logs_dir(tasks, None).as_deref(), Some("/work/.tasks/@agent-logs"));
        assert_eq!(effective_logs_dir(tasks, Some(" ")).as_deref(), Some("/work/.tasks/@agent-logs"));
        assert_eq!(effective_logs_dir(tasks, Some(".logs")).as_deref(), Some(".logs"));
        assert_eq!(effective_logs_dir(tasks, Some("off")), None);
        assert_eq!(effective_logs_dir(tasks, Some("None")), None);
    }

    /// DEV-901: a job whose host setup fails runs on this machine, so its header drops the host and keeps the events.
    #[test]
    fn update_header_changes_the_header_and_keeps_the_events() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let mut first = header("job-1", "T-1");
        first.host = Some("dyson".to_string());
        AgentLogService::init_log(root, Some("logs"), first).unwrap();
        AgentLogService::append_event(root, Some("logs"), "job-1", entry("agent_job_started", "2026-11-26T10:00:00Z", None)).unwrap();
        AgentLogService::update_header(root, Some("logs"), "job-1", |header| header.host = None).unwrap();
        let header = AgentLogService::load_header(root, "logs", "job-1").unwrap().unwrap();
        assert_eq!(header.host, None);
        assert_eq!(header.ticket_id, "T-1");
        let text = fs::read_to_string(resolve_log_path(root, "logs", "job-1").unwrap()).unwrap();
        assert!(text.contains("agent_job_started"), "{text}");
    }

    /// DEV-767: the `run_inputs` line reads back as written; a log without one (older lotar) has none, and the
    /// line doesn't disturb the header, events and status readers.
    #[test]
    fn run_inputs_round_trip_and_older_logs_have_none() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        AgentLogService::init_log(root, Some("logs"), header("job-1", "T-1")).unwrap();
        AgentLogService::init_log(root, Some("logs"), header("job-2", "T-2")).unwrap();
        assert_eq!(AgentLogService::load_run_inputs(root, "logs", "job-1").unwrap(), None);
        let inputs = crate::api_types::AgentJobRunInputs {
            at: "now".to_string(),
            prompt: "User request:\ngo\n".to_string(),
            sections: vec![crate::api_types::AgentJobPromptSection { heading: "User request".to_string(), start: 0, length: 17 }],
            instructions_source: crate::api_types::AgentJobInstructionsSource::default(),
            settings: crate::api_types::AgentJobRunSettings { runner: "claude".to_string(), ..Default::default() },
            env: vec!["LOTAR_BIN".to_string()],
        };
        AgentLogService::append_event(root, Some("logs"), "job-1", entry("agent_job_progress", "now", Some("hi"))).unwrap();
        AgentLogService::append_run_inputs(root, Some("logs"), "job-1", inputs.clone()).unwrap();
        AgentLogService::append_event(root, Some("logs"), "job-1", entry("agent_job_message", "now", Some("done"))).unwrap();
        assert_eq!(AgentLogService::load_run_inputs(root, "logs", "job-1").unwrap(), Some(inputs.clone()));
        assert_eq!(AgentLogService::load_run_inputs(root, "logs", "job-2").unwrap(), None);
        assert_eq!(AgentLogService::load_run_inputs(root, "logs", "job-3").unwrap(), None, "no log");
        assert_eq!(AgentLogService::load_events(root, "logs", "job-1").unwrap().len(), 2);
        assert_eq!(AgentLogService::load_job(root, "logs", "job-1").unwrap().unwrap().events.len(), 2);
        AgentLogService::append_run_inputs(root, None, "job-1", inputs).unwrap();
    }

    fn header(job_id: &str, ticket_id: &str) -> JobLogHeader {
        JobLogHeader {
            job_id: job_id.to_string(),
            ticket_id: ticket_id.to_string(),
            runner: "claude".to_string(),
            created_at: "now".to_string(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: None,
            host: Default::default(),
        }
    }

    /// A job log of `size` bytes last written `days_ago` days before `now`.
    fn old_log(logs: &Path, job_id: &str, ticket_id: &str, size: usize, now: std::time::SystemTime, days_ago: u64) {
        let path = logs.join(format!("{job_id}.jsonl"));
        let line = serde_json::to_string(&JobLogLine::Header(header(job_id, ticket_id))).unwrap();
        fs::write(&path, format!("{line}\n{}", "x".repeat(size.saturating_sub(line.len() + 1)))).unwrap();
        let modified = now - std::time::Duration::from_secs(days_ago * 86_400);
        File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
    }

    #[test]
    fn log_folder_is_git_ignored() {
        let dir = tempdir().unwrap();
        AgentLogService::init_log(dir.path(), Some("logs"), header("job-new", "T-1")).unwrap();
        assert!(fs::read_to_string(dir.path().join("logs").join(".gitignore")).unwrap().contains('*'));
        assert!(dir.path().join("logs").join("job-new.jsonl").exists());
    }

    /// DEV-693: logs go by age; what `keep` keeps stays.
    #[test]
    fn logs_past_keep_days_go_unless_kept() {
        let dir = tempdir().unwrap();
        let now = std::time::SystemTime::now();
        old_log(dir.path(), "job-old-done", "T-1", 100, now, 15);
        old_log(dir.path(), "job-old-open", "T-2", 100, now, 15);
        old_log(dir.path(), "job-young-done", "T-1", 100, now, 13);
        fs::write(dir.path().join("job-headless.jsonl"), "not json\n").unwrap();
        File::options()
            .write(true)
            .open(dir.path().join("job-headless.jsonl"))
            .unwrap()
            .set_modified(now - std::time::Duration::from_secs(20 * 86_400))
            .unwrap();
        fs::write(dir.path().join("notes.jsonl"), "{}\n").unwrap();
        let history = crate::config::types::AgentJobHistoryConfig::default();
        let mut asked = Vec::new();
        let removed = prune_job_logs(dir.path(), &history, now, &mut |header| {
            asked.push(header.map(|h| h.job_id.clone()));
            header.is_some_and(|h| h.ticket_id == "T-2")
        });
        assert_eq!(removed.len(), 2, "{removed:?}");
        assert!(!dir.path().join("job-old-done.jsonl").exists());
        assert!(!dir.path().join("job-headless.jsonl").exists(), "a log without a header goes by age");
        assert!(dir.path().join("job-old-open.jsonl").exists());
        assert!(dir.path().join("job-young-done.jsonl").exists());
        assert!(dir.path().join("notes.jsonl").exists(), "other files stay");
        assert_eq!(asked.len(), 3, "young logs are not read: {asked:?}");
    }

    /// DEV-693: over `max_mb`, the oldest removable logs go, also young ones;
    /// kept logs stay even when the folder stays over.
    #[test]
    fn size_guard_removes_the_oldest_removable_logs_first() {
        let dir = tempdir().unwrap();
        let now = std::time::SystemTime::now();
        let mib = 1024 * 1024;
        old_log(dir.path(), "job-a-open", "T-2", mib, now, 5);
        old_log(dir.path(), "job-b-done", "T-1", mib, now, 4);
        old_log(dir.path(), "job-c-done", "T-1", mib, now, 3);
        old_log(dir.path(), "job-d-done", "T-1", mib, now, 2);
        let history = crate::config::types::AgentJobHistoryConfig { keep_days: 14, max_mb: 2 };
        let mut keep = |header: Option<&JobLogHeader>| header.is_some_and(|h| h.ticket_id == "T-2");
        prune_job_logs(dir.path(), &history, now, &mut keep);
        assert!(dir.path().join("job-a-open.jsonl").exists(), "an open ticket's job stays though it is oldest");
        assert!(!dir.path().join("job-b-done.jsonl").exists());
        assert!(!dir.path().join("job-c-done.jsonl").exists());
        assert!(dir.path().join("job-d-done.jsonl").exists(), "the folder fits again");

        let unlimited = crate::config::types::AgentJobHistoryConfig { keep_days: 14, max_mb: 0 };
        old_log(dir.path(), "job-e-done", "T-1", 3 * mib, now, 1);
        assert!(prune_job_logs(dir.path(), &unlimited, now, &mut keep).is_empty(), "max_mb 0: no size guard");
    }

    /// DEV-2220: a folder that takes no new file leaves the step without one.
    #[test]
    #[cfg(unix)]
    fn an_output_that_cant_be_written_is_left_out() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let logs = dir.path().join("logs");
        fs::create_dir(&logs).unwrap();
        fs::write(logs.join("job-1.jsonl"), "").unwrap();
        fs::set_permissions(&logs, fs::Permissions::from_mode(0o555)).unwrap();
        let output = AgentLogService::create_output(dir.path(), Some("logs"), "job-1", OutputOf::Push);
        fs::set_permissions(&logs, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(output.is_none());
    }

    /// DEV-1872, DEV-2220: the output of a check or push counts to its job log's
    /// size and goes with it.
    #[test]
    fn step_outputs_go_with_their_job_log() {
        let dir = tempdir().unwrap();
        let logs = dir.path().join("logs");
        fs::create_dir(&logs).unwrap();
        let now = std::time::SystemTime::now();
        let mib = 1024 * 1024;
        old_log(&logs, "job-1.2Z-a", "T-1", 100, now, 3);
        old_log(&logs, "job-1.2Z-b", "T-1", 100, now, 2);
        let output = |job: &str, step: OutputOf| {
            let (path, _) = AgentLogService::create_output(dir.path(), Some("logs"), job, step).unwrap();
            fs::write(&path, vec![b'x'; mib]).unwrap();
            path
        };
        let (first, second, other) = (output("job-1.2Z-a", OutputOf::Check), output("job-1.2Z-a", OutputOf::Check), output("job-1.2Z-b", OutputOf::Check));
        let push = output("job-1.2Z-a", OutputOf::Push);
        assert_ne!(first, second, "each check has a file of its own");
        assert!(AgentLogService::create_output(dir.path(), Some("logs"), "job-none", OutputOf::Check).is_none(), "no log, no output");

        let history = crate::config::types::AgentJobHistoryConfig { keep_days: 14, max_mb: 2 };
        assert!(prune_job_logs(&logs, &history, now, &mut |_| true).is_empty());
        assert!(first.exists(), "a kept log keeps its outputs");
        assert_eq!(prune_job_logs(&logs, &history, now, &mut |_| false), vec![logs.join("job-1.2Z-a.jsonl")]);
        assert!(!first.exists() && !second.exists() && !push.exists() && other.exists());
    }

    #[test]
    fn test_log_lifecycle() {
        let dir = tempdir().unwrap();
        let workspace_root = dir.path();
        let logs_dir = ".agent-logs";

        // Init log
        AgentLogService::init_log(
            workspace_root,
            Some(logs_dir),
            JobLogHeader {
                job_id: "job-test-1".to_string(),
                ticket_id: "DICE-1".to_string(),
                runner: "claude".to_string(),
                created_at: "2026-02-03T12:00:00Z".to_string(),
                queued_at: None,
                worktree_path: Some("/tmp/worktree".to_string()),
                worktree_branch: Some("agent/DICE-1".to_string()),
                model: Some("sonnet".to_string()),
                effort: None,
                agent_profile: None,
                host: Default::default(),
            },
        )
        .unwrap();

        // Append events
        AgentLogService::append_event(workspace_root, Some(logs_dir), "job-test-1", entry("agent_job_started", "2026-02-03T12:00:01Z", None)).unwrap();

        AgentLogService::append_event(
            workspace_root,
            Some(logs_dir),
            "job-test-1",
            entry("agent_job_progress", "2026-02-03T12:00:02Z", Some("Reading files...")),
        )
        .unwrap();

        // Write final status
        AgentLogService::write_status(
            workspace_root,
            Some(logs_dir),
            "job-test-1",
            "completed",
            "2026-02-03T12:00:10Z",
            Some(0),
            Some("Created dice roller".to_string()),
        )
        .unwrap();

        // Load and verify
        let header = AgentLogService::load_header(workspace_root, logs_dir, "job-test-1").unwrap().unwrap();
        assert_eq!(header.ticket_id, "DICE-1");
        assert_eq!(header.runner, "claude");
        assert_eq!(header.model.as_deref(), Some("sonnet"));

        let events = AgentLogService::load_events(workspace_root, logs_dir, "job-test-1").unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, "agent_job_started");
        assert_eq!(events[1].kind, "agent_job_progress");
        assert_eq!(events[1].message, Some("Reading files...".to_string()));

        let status = AgentLogService::load_status(workspace_root, logs_dir, "job-test-1").unwrap().unwrap();
        assert_eq!(status.status, "completed");
        assert_eq!(status.exit_code, Some(0));

        // List logs: a ticket's event log (DEV-1027) in the same folder is not a job.
        fs::write(resolve_logs_dir(workspace_root, logs_dir).join("ticket-T-1.jsonl"), "").unwrap();
        let logs = AgentLogService::list_logs(workspace_root, logs_dir).unwrap();
        assert_eq!(logs, vec!["job-test-1".to_string()]);
    }

    #[test]
    fn saved_jobs_are_read_back_newest_first() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        for (id, created) in [("job-a", "2026-01-01T00:00:00Z"), ("job-b", "2026-02-01T00:00:00Z")] {
            let header = JobLogHeader {
                job_id: id.to_string(),
                ticket_id: "T-1".to_string(),
                runner: "claude".to_string(),
                created_at: created.to_string(),
                queued_at: None,
                worktree_path: None,
                worktree_branch: None,
                model: Some("sonnet".to_string()),
                effort: None,
                agent_profile: Some("fix".to_string()),
                host: Default::default(),
            };
            AgentLogService::init_log(root, Some("logs"), header).unwrap();
            AgentLogService::append_event(root, Some("logs"), id, entry("agent_job_message", created, Some("Hello"))).unwrap();
        }
        AgentLogService::write_status(root, Some("logs"), "job-a", "completed", "2026-01-01T00:05:00Z", Some(0), Some("Done".to_string())).unwrap();
        AgentLogService::append_event(root, Some("logs"), "job-a", entry("agent_job_progress", "2026-01-01T00:05:01Z", Some("Moved"))).unwrap();
        fs::write(root.join("logs").join("job-broken.jsonl"), "not json\n").unwrap();

        let jobs = AgentLogService::load_jobs(root, "logs");
        assert_eq!(jobs.iter().map(|job| job.header.job_id.as_str()).collect::<Vec<_>>(), ["job-b", "job-a"]);
        let job_a = AgentLogService::load_job(root, "logs", "job-a").unwrap().unwrap();
        assert_eq!(job_a.events.len(), 2, "events after the status line count too");
        assert_eq!(job_a.status.unwrap().summary.as_deref(), Some("Done"));
        assert!(jobs[0].status.is_none());
        assert!(AgentLogService::load_job(root, "logs", "job-missing").unwrap().is_none());
    }

    #[test]
    fn job_summaries_keep_the_list_events_and_follow_changed_logs() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let header = |id: &str| JobLogHeader {
            job_id: id.to_string(),
            ticket_id: "T-1".to_string(),
            runner: "claude".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: None,
            host: Default::default(),
        };
        AgentLogService::init_log(root, Some("logs"), header("job-a")).unwrap();
        for (kind, message) in
            [("agent_job_started", None), ("agent_job_message", Some("First")), ("agent_job_message", Some("Second")), ("agent_job_tool", None)]
        {
            AgentLogService::append_event(root, Some("logs"), "job-a", entry(kind, "2026-01-01T00:00:01Z", message)).unwrap();
        }
        AgentLogService::init_log(root, Some("logs"), header("job-b")).unwrap();

        let jobs = AgentLogService::load_job_summaries(root, "logs");
        let job_a = jobs.iter().find(|job| job.header.job_id == "job-a").unwrap();
        let kept: Vec<_> = job_a.events.iter().map(|event| (event.kind.as_str(), event.message.as_deref())).collect();
        assert_eq!(kept, [("agent_job_started", None), ("agent_job_message", Some("Second")), ("agent_job_tool", None)]);

        AgentLogService::append_event(root, Some("logs"), "job-a", entry("agent_job_message", "2026-01-01T00:00:02Z", Some("Third"))).unwrap();
        AgentLogService::write_status(root, Some("logs"), "job-a", "completed", "2026-01-01T00:00:03Z", Some(0), None).unwrap();
        fs::remove_file(root.join("logs").join("job-b.jsonl")).unwrap();

        let jobs = AgentLogService::load_job_summaries(root, "logs");
        assert_eq!(jobs.len(), 1, "a removed log leaves the list");
        assert_eq!(shown_message(&jobs[0]).as_deref(), Some("Third"), "a changed log is read again");
        assert_eq!(jobs[0].status.as_ref().map(|status| status.status.as_str()), Some("completed"));
    }

    /// A job log with one message, as [`AgentLogService::load_job_summaries`] reads it.
    fn log_with_message(message: &str) -> String {
        format!(
            "{{\"type\":\"header\",\"job_id\":\"job-a\",\"ticket_id\":\"T-1\",\"runner\":\"claude\",\"created_at\":\"2026-01-01T00:00:00Z\"}}\n\
             {{\"type\":\"event\",\"kind\":\"agent_job_message\",\"at\":\"2026-01-01T00:00:01Z\",\"message\":\"{message}\"}}\n"
        )
    }

    fn listed_message(root: &Path) -> Option<String> {
        let jobs = AgentLogService::load_job_summaries(root, "logs");
        shown_message(jobs.iter().find(|job| job.header.job_id == "job-a")?)
    }

    /// The last message a job list shows, from the log for an ended job.
    fn shown_message(job: &SavedJob) -> Option<String> {
        match &job.texts_at {
            Some(texts) => texts.read().1,
            None => job.events.last()?.message.clone(),
        }
    }

    /// DEV-2441: the texts of every job that ever ran stayed in memory.
    #[test]
    fn an_ended_jobs_texts_stay_in_its_log() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let at = "2026-01-01T00:00:01Z";
        AgentLogService::init_log(root, Some("logs"), header("job-1", "T-1")).unwrap();
        cut_line(root, "job-1");
        for (kind, message) in [("agent_job_started", None), ("agent_job_message", Some("Z\u{fc}rich")), ("agent_job_stalled", Some("No sign"))] {
            AgentLogService::append_event(root, Some("logs"), "job-1", entry(kind, at, message)).unwrap();
        }
        AgentLogService::write_status(root, Some("logs"), "job-1", "completed", at, Some(0), Some("All done".to_string())).unwrap();
        AgentLogService::append_event(root, Some("logs"), "job-1", entry("agent_job_orphaned", at, Some("Taken over"))).unwrap();

        let listed = AgentLogService::load_job_summary(root, "logs", "job-1").unwrap();
        let held: Vec<_> = listed.events.iter().map(|event| (event.kind.as_str(), event.message.as_deref())).collect();
        assert_eq!(held, [("agent_job_started", None), ("agent_job_message", Some("")), ("agent_job_orphaned", None)]);
        assert_eq!(listed.status.as_ref().unwrap().summary.as_deref(), Some(""));
        let texts = listed.texts_at.as_ref().unwrap();
        let expected = (Some("All done".to_string()), Some("Z\u{fc}rich".to_string()));
        assert_eq!(texts.read_lines().unwrap(), expected);

        AgentLogService::update_header(root, Some("logs"), "job-1", |header| header.host = Some("dyson".to_string())).unwrap();
        assert!(texts.read_lines().is_none(), "the lines moved");
        assert_eq!(texts.read(), expected);
        fs::remove_file(root.join("logs/job-1.jsonl")).unwrap();
        assert_eq!(texts.read(), (None, None));
    }

    /// DEV-1423: the server lists the jobs every 30 s, so a list shares them instead of copying them all.
    #[test]
    fn job_summaries_are_shared_with_the_cache() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("logs")).unwrap();
        fs::write(root.join("logs/job-a.jsonl"), log_with_message("hello")).unwrap();
        for _ in 0..50 {
            AgentLogService::append_event(root, Some("logs"), "job-a", entry("agent_job_tool", "2026-01-01T00:00:02Z", None)).unwrap();
        }

        let first = AgentLogService::load_job_summaries(root, "logs");
        let second = AgentLogService::load_job_summaries(root, "logs");
        let one = AgentLogService::load_job_summary(root, "logs", "job-a").unwrap();

        assert!(Arc::ptr_eq(&first[0], &second[0]) && Arc::ptr_eq(&first[0], &one));
        assert_eq!((one.events.len(), one.events.capacity()), (2, 2), "no room for the events it leaves out");
    }

    #[cfg(unix)]
    #[test]
    fn job_summaries_follow_a_log_replaced_with_the_same_size_and_time() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let logs = root.join("logs");
        fs::create_dir_all(&logs).unwrap();
        let log = logs.join("job-a.jsonl");
        fs::write(&log, log_with_message("before")).unwrap();
        assert_eq!(listed_message(root).as_deref(), Some("before"));

        let replacement = logs.join("replacement.tmp");
        fs::write(&replacement, log_with_message("after!")).unwrap();
        let modified = fs::metadata(&log).unwrap().modified().unwrap();
        File::options().write(true).open(&replacement).unwrap().set_modified(modified).unwrap();
        fs::rename(&replacement, &log).unwrap();
        let meta = fs::metadata(&log).unwrap();
        assert_eq!((meta.modified().unwrap(), meta.len()), (modified, log_with_message("before").len() as u64));

        assert_eq!(listed_message(root).as_deref(), Some("after!"));
    }

    #[cfg(unix)]
    #[test]
    fn job_summaries_read_a_log_again_once_it_is_readable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let root = dir.path();
        let logs = root.join("logs");
        fs::create_dir_all(&logs).unwrap();
        let log = logs.join("job-a.jsonl");
        fs::write(&log, log_with_message("hello")).unwrap();
        let readable = fs::metadata(&log).unwrap().permissions();
        fs::set_permissions(&log, fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(&log).is_ok() {
            return; // Root reads it anyway.
        }
        assert_eq!(listed_message(root), None);

        fs::set_permissions(&log, readable).unwrap();
        assert_eq!(listed_message(root).as_deref(), Some("hello"));
    }

    /// Makes the folder and its logs look last written an hour ago.
    #[cfg(unix)]
    fn age_logs(logs: &Path) {
        let paths = fs::read_dir(logs).unwrap().map(|entry| entry.unwrap().path());
        for path in paths.chain([logs.to_path_buf()]) {
            File::open(path).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(3600)).unwrap();
        }
    }

    /// The listed jobs, each with its last message, and how many logs the list looked at.
    #[cfg(unix)]
    fn listed(root: &Path) -> (Vec<(String, String)>, usize) {
        let looks = || SUMMARY_LOOKS.load(std::sync::atomic::Ordering::Relaxed);
        let before = looks();
        let jobs = AgentLogService::load_job_summaries(root, "logs");
        let last = |job: &SavedJob| shown_message(job).unwrap_or_default();
        let mut jobs: Vec<_> = jobs.iter().map(|job| (job.header.job_id.clone(), last(job))).collect();
        jobs.sort();
        (jobs, looks() - before)
    }

    /// DEV-2440: a list looked at every log each time. The changes go to the files only, never to the list's cache,
    /// as another process makes them.
    #[cfg(unix)]
    #[test]
    fn job_summaries_leave_settled_logs_alone_until_something_changes() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let logs = root.join("logs");
        let at = "2026-01-01T00:00:01Z";
        let add = |id: &str| AgentLogService::init_log(root, Some("logs"), header(id, "T-1")).unwrap();
        let say = |id: &str, text: &str| AgentLogService::append_event(root, Some("logs"), id, entry("agent_job_progress", at, Some(text))).unwrap();
        let end = |id: &str| AgentLogService::write_status(root, Some("logs"), id, "completed", at, Some(0), None).unwrap();
        let jobs = |expected: &[(&str, &str)]| expected.iter().map(|(id, text)| ((*id).to_string(), (*text).to_string())).collect::<Vec<_>>();
        for id in ["job-a", "job-b", "job-c", "job-running"] {
            add(id);
            say(id, "one");
        }
        for id in ["job-a", "job-b", "job-c"] {
            end(id);
            // Most ended logs go on with notes after their status.
            say(id, "note");
        }
        age_logs(&logs);
        let all = jobs(&[("job-a", "note"), ("job-b", "note"), ("job-c", "note"), ("job-running", "one")]);
        assert_eq!(listed(root), (all.clone(), 4));
        assert_eq!(listed(root), (all, 1), "only the log without an end is looked at again");

        say("job-running", "two");
        assert_eq!(listed(root), (jobs(&[("job-a", "note"), ("job-b", "note"), ("job-c", "note"), ("job-running", "two")]), 1), "a running job's event");

        say("job-a", "later note");
        assert_eq!(listed(root).0[0], ("job-a".to_string(), "later note".to_string()), "a line added to a settled log");
        age_logs(&logs);
        listed(root);

        AgentLogService::update_header(root, Some("logs"), "job-b", |header| header.job_id = "job-b2".to_string()).unwrap();
        assert_eq!(listed(root).0[1].0, "job-b2", "a replaced log");
        age_logs(&logs);
        listed(root);

        add("job-d");
        fs::remove_file(logs.join("job-c.jsonl")).unwrap();
        assert_eq!(listed(root).0, jobs(&[("job-a", "later note"), ("job-b2", "note"), ("job-d", ""), ("job-running", "two")]), "a new and a deleted log");
        assert!(fs::read_dir(&logs).unwrap().all(|entry| !entry.unwrap().path().to_string_lossy().ends_with(".tmp")), "no mark is left behind");
    }

    /// A read that fails without changing the log, such as too many open files on a busy machine, isn't kept:
    /// the next list reads the log again (DEV-1043).
    #[test]
    fn job_summaries_read_a_log_again_after_a_failed_read() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let logs = root.join("logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("job-a.jsonl"), log_with_message("hello")).unwrap();

        let failed = AgentLogService::summaries_read_with(root, "logs", |_| ReadLog::default());
        assert!(failed.is_empty());

        assert_eq!(listed_message(root).as_deref(), Some("hello"));
    }

    /// Adds an event line cut inside its `é`, as a full disk or a power loss leaves it.
    fn cut_line(root: &Path, job_id: &str) {
        let line = serde_json::to_string(&JobLogLine::Event(entry("agent_job_message", "now", Some("caf\u{e9}")))).unwrap();
        let path = resolve_log_path(root, "logs", job_id).unwrap();
        let mut log = fs::read(&path).unwrap();
        log.extend_from_slice(&line.as_bytes()[..=line.find('\u{e9}').unwrap()]);
        fs::write(&path, log).unwrap();
    }

    /// DEV-1618: each append after a cut line starts its own line, and every reader skips only the cut lines.
    #[test]
    fn a_line_cut_inside_a_character_hides_only_itself() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        AgentLogService::init_log(root, Some("logs"), header("job-1", "T-1")).unwrap();
        cut_line(root, "job-1");
        AgentLogService::append_event(root, Some("logs"), "job-1", entry("agent_job_message", "now", Some("hi"))).unwrap();
        cut_line(root, "job-1");
        let inputs = crate::api_types::AgentJobRunInputs {
            at: "now".to_string(),
            prompt: "go".to_string(),
            sections: Vec::new(),
            instructions_source: Default::default(),
            settings: Default::default(),
            env: Vec::new(),
        };
        AgentLogService::append_run_inputs(root, Some("logs"), "job-1", inputs.clone()).unwrap();
        cut_line(root, "job-1");
        AgentLogService::write_status(root, Some("logs"), "job-1", "completed", "now", Some(0), None).unwrap();
        AgentLogService::update_header(root, Some("logs"), "job-1", |header| header.host = Some("dyson".to_string())).unwrap();

        let events = AgentLogService::load_events(root, "logs", "job-1").unwrap();
        assert_eq!(events.iter().map(|event| event.message.as_deref()).collect::<Vec<_>>(), [Some("hi")]);
        assert_eq!(AgentLogService::load_run_inputs(root, "logs", "job-1").unwrap(), Some(inputs));
        assert_eq!(AgentLogService::load_status(root, "logs", "job-1").unwrap().unwrap().status, "completed");
        assert_eq!(AgentLogService::load_header(root, "logs", "job-1").unwrap().unwrap().host.as_deref(), Some("dyson"));
        let ReadLog { job, whole, .. } = read_log(&resolve_log_path(root, "logs", "job-1").unwrap());
        let saved = job.unwrap();
        assert_eq!((saved.events.len(), saved.status.unwrap().status.as_str(), whole), (1, "completed", true));
    }

    /// A real read error is still reported: a folder opens like a file but can't be read.
    #[cfg(unix)]
    #[test]
    fn a_failed_read_is_reported() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let path = resolve_log_path(root, "logs", "job-1").unwrap();
        fs::create_dir_all(&path).unwrap();
        assert!(!read_log(&path).whole);
        assert!(AgentLogService::load_events(root, "logs", "job-1").is_err());
        assert!(AgentLogService::load_status(root, "logs", "job-1").is_err());
        assert!(AgentLogService::load_run_inputs(root, "logs", "job-1").is_err());
    }

    #[test]
    fn test_no_logs_when_disabled() {
        let dir = tempdir().unwrap();
        let workspace_root = dir.path();

        // Init log with None logs_dir - should do nothing
        AgentLogService::init_log(
            workspace_root,
            None,
            JobLogHeader {
                job_id: "job-test-2".to_string(),
                ticket_id: "DICE-2".to_string(),
                runner: "claude".to_string(),
                created_at: "2026-02-03T12:00:00Z".to_string(),
                queued_at: None,
                worktree_path: None,
                worktree_branch: None,
                model: None,
                effort: None,
                agent_profile: None,
                host: Default::default(),
            },
        )
        .unwrap();

        // Verify no log file was created
        assert!(!workspace_root.join(".agent-logs").exists());
    }
}
