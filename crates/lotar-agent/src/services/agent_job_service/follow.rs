//! Live events of jobs other processes run (DEV-765). A job streams its events only in the process that runs it
//! (the queue worker, `agent run --wait`, an MCP session); every job also appends them to its log. `lotar serve`
//! follows the logs and sends each new event line as the `agent_job_*` event the job's own process would send.
//! A job this process holds goes out from memory only, so its lines are not sent twice.

use super::{AgentJobEvent, JOB_REGISTRY, job_event_payload, job_log_dirs, saved_job_dto, workspace_root_of};
use crate::api_events::ApiEvent;
use crate::api_types::AgentJobQuestion;
use crate::services::agent_log_service::{JobLogEntry, JobLogHeader, JobLogLine, JobStatusLine, SavedJob, is_job_log, resolve_logs_dir};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Where one log has been read to, and the job as its lines so far tell it.
#[derive(Default)]
struct Followed {
    /// Bytes read up to the end of the last complete line.
    offset: u64,
    /// The log's size when it was last looked at; another size now means `changed` has something to read.
    size: u64,
    /// Lines that end at or before this offset were in the log when the server started: they set the job's fields
    /// but are not sent.
    sent_from: u64,
    /// Set by the first line read. Most followed logs are of ended jobs and are never read, and a server follows
    /// thousands of them, so the job's fields are kept apart from the three numbers above (DEV-1423).
    job: Option<Box<FollowedJob>>,
}

/// The job of a followed log, as the lines read so far tell it.
#[derive(Default)]
struct FollowedJob {
    header: Option<JobLogHeader>,
    status: Option<JobStatusLine>,
    started_at: Option<String>,
    /// Event lines read, the sequence of events logged before DEV-518.
    events: u64,
}

/// The job logs a server follows: the log folders its projects configure, as they are when it starts.
pub struct LogFollower {
    dirs: Vec<PathBuf>,
    logs: HashMap<PathBuf, Followed>,
    /// The logs `unreported` looks at on every call: those written within `QUIET_AFTER` when all were last looked at.
    recent: HashSet<PathBuf>,
    /// Each folder's `settled_change` when `unreported` last listed it, in the order of `dirs`.
    listed: Vec<Option<SystemTime>>,
    /// Calls of `unreported` so far.
    checks: u32,
}

/// A log nobody wrote to for this long is of an ended job, or of one that waits.
const QUIET_AFTER: Duration = Duration::from_secs(60 * 60);

/// `unreported` lists the folders and looks at the quiet logs on every this-many-th call only. A server follows
/// thousands of logs of ended jobs, and listing them and asking for the size of each one every two seconds
/// kept an idle server busy (DEV-1423).
const QUIET_LOG_CHECKS: u32 = 30;

/// When the folder last changed, if a later change is sure to show as another time: file systems count time in
/// steps of up to two seconds, so a folder that changed just now can change again within the same step.
fn settled_change(dir: &Path) -> Option<SystemTime> {
    let modified = std::fs::metadata(dir).and_then(|metadata| metadata.modified()).ok()?;
    SystemTime::now().duration_since(modified).is_ok_and(|age| age > Duration::from_secs(2)).then_some(modified)
}

/// Whether the log was written within `QUIET_AFTER`. An unreadable time counts as written.
fn written_lately(metadata: &std::fs::Metadata) -> bool {
    metadata.modified().ok().and_then(|modified| SystemTime::now().duration_since(modified).ok()).is_none_or(|age| age < QUIET_AFTER)
}

impl LogFollower {
    /// Follow the log folders of `tasks_dir`'s projects; what their logs hold now is not sent.
    pub fn new(tasks_dir: &Path) -> Self {
        let root = workspace_root_of(tasks_dir);
        let mut dirs: Vec<PathBuf> = Vec::new();
        for dir in job_log_dirs(tasks_dir) {
            let resolved = resolve_logs_dir(&root, &dir);
            if !dirs.contains(&resolved) {
                dirs.push(resolved);
            }
        }
        let mut logs = HashMap::new();
        let mut recent = HashSet::new();
        let listed = dirs.iter().map(|dir| settled_change(dir)).collect();
        for dir in &dirs {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            for path in entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| is_job_log(path)) {
                let metadata = std::fs::metadata(&path).ok();
                if metadata.as_ref().is_none_or(written_lately) {
                    recent.insert(path.clone());
                }
                let size = metadata.map_or(0, |metadata| metadata.len());
                logs.insert(path, Followed { size, sent_from: size, ..Followed::default() });
            }
        }
        Self { dirs, logs, recent, listed, checks: 0 }
    }

    /// The folders to watch, as configured.
    pub fn dirs(&self) -> impl Iterator<Item = &Path> {
        self.dirs.iter().map(PathBuf::as_path)
    }

    /// The log `path` names, keyed as configured, when it is a job log in a followed folder.
    fn log_key(&self, path: &Path) -> Option<PathBuf> {
        let parent = path.parent()?;
        let name = path.file_name()?;
        // The watcher may report canonical paths (/private/var for /var on macOS), and a folder made after the
        // server started has no canonical form before.
        let dir = self.dirs.iter().find(|dir| parent == *dir).or_else(|| {
            let parent = parent.canonicalize().ok()?;
            self.dirs.iter().find(|dir| dir.canonicalize().is_ok_and(|dir| dir == parent))
        })?;
        let key = dir.join(name);
        is_job_log(&key).then_some(key)
    }

    /// Whether `path` is a job log this follower reads.
    pub fn follows(&self, path: &Path) -> bool {
        self.log_key(path).is_some()
    }

    /// The events the complete lines appended to `path` since the last call add, in log order. A partial last
    /// line waits for its newline; a log that shrank is read again from its start; a deleted one is forgotten.
    pub fn changed(&mut self, path: &Path) -> Vec<ApiEvent> {
        let Some(key) = self.log_key(path) else { return Vec::new() };
        let Ok(mut file) = File::open(&key) else {
            self.logs.remove(&key);
            return Vec::new();
        };
        let len = file.metadata().map_or(0, |metadata| metadata.len());
        let followed = self.logs.entry(key).or_default();
        if len < followed.offset {
            *followed = Followed::default();
        }
        let mut appended = Vec::new();
        if file.seek(SeekFrom::Start(followed.offset)).is_err() || file.read_to_end(&mut appended).is_err() {
            return Vec::new();
        }
        followed.size = followed.offset + appended.len() as u64;
        let Some(complete) = appended.iter().rposition(|byte| *byte == b'\n').map(|last| last + 1) else {
            return Vec::new();
        };
        let mut events = Vec::new();
        let mut line_end = followed.offset;
        for piece in appended[..complete].split_inclusive(|byte| *byte == b'\n') {
            line_end += piece.len() as u64;
            let job = followed.job.get_or_insert_default();
            if let Some((event, question)) = job.read_line(&piece[..piece.len() - 1])
                && line_end > followed.sent_from
                && let Some(header) = &job.header
                && !holds_job(&header.job_id)
            {
                events.push(job.api_event(header, &event, question));
            }
        }
        followed.offset += complete as u64;
        events
    }

    /// The events of every followed log whose size changed without a call of `changed`: the system can report a
    /// file change late or never (a busy `fseventsd`, DEV-1546). New logs and those written within `QUIET_AFTER`
    /// are looked at on every call, the quiet ones on every `QUIET_LOG_CHECKS`-th.
    pub fn unreported(&mut self) -> Vec<ApiEvent> {
        self.checks = self.checks.wrapping_add(1);
        let all = self.checks.is_multiple_of(QUIET_LOG_CHECKS);
        let mut look_at: Vec<PathBuf> = if all { Vec::new() } else { self.recent.iter().cloned().collect() };
        for (dir, listed) in self.dirs.iter().zip(&mut self.listed) {
            // A new log changes its folder's time, so a folder with the time of the last listing has none.
            let modified = settled_change(dir);
            if !all && modified.is_some() && modified == *listed {
                continue;
            }
            *listed = modified;
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            look_at.extend(entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| is_job_log(path) && (all || !self.logs.contains_key(path))));
        }
        look_at.sort_unstable();
        look_at.dedup();
        let mut grown = Vec::new();
        self.recent.clear();
        for path in look_at {
            let Ok(metadata) = std::fs::metadata(&path) else { continue };
            if self.logs.get(&path).map(|followed| followed.size) != Some(metadata.len()) {
                grown.push(path.clone());
            }
            if written_lately(&metadata) {
                self.recent.insert(path);
            }
        }
        grown.iter().flat_map(|path| self.changed(path)).collect()
    }
}

impl FollowedJob {
    /// Take one log line into the job's fields; an event line is returned to be sent, with the question it names as open.
    fn read_line(&mut self, line: &[u8]) -> Option<(AgentJobEvent, Option<AgentJobQuestion>)> {
        match serde_json::from_slice::<JobLogLine>(line).ok()? {
            JobLogLine::Header(header) => {
                self.header.get_or_insert(header);
                None
            }
            JobLogLine::Status(status) => {
                self.status = Some(status);
                None
            }
            // A run's inputs are read on demand, not sent with its events (DEV-767).
            JobLogLine::RunInputs(_) => None,
            JobLogLine::Event(entry) => {
                self.events += 1;
                if entry.kind == "agent_job_started" && self.started_at.is_none() {
                    self.started_at = Some(entry.at.clone());
                }
                let event = AgentJobEvent {
                    kind: entry.kind,
                    sequence: entry.sequence.unwrap_or(self.events),
                    at: entry.at,
                    message: entry.message,
                    tool: entry.tool.map(|tool| *tool),
                    plan: entry.plan,
                    transcript: entry.transcript.map(|transcript| *transcript),
                };
                Some((event, entry.question.map(|question| *question)))
            }
        }
    }

    /// The event with the job's fields. The event goes in as the job's last log entry, so it carries the same
    /// `question` a reload gives, and an event without one clears it (DEV-826).
    fn api_event(&self, header: &JobLogHeader, event: &AgentJobEvent, question: Option<AgentJobQuestion>) -> ApiEvent {
        let last = JobLogEntry {
            kind: event.kind.clone(),
            at: event.at.clone(),
            message: event.message.clone(),
            sequence: Some(event.sequence),
            tool: None,
            plan: None,
            transcript: None,
            question: question.map(Box::new),
        };
        let mut job = saved_job_dto(&SavedJob { header: header.clone(), events: vec![last], status: self.status.clone(), texts_at: None }, true);
        job.started_at = self.started_at.clone();
        ApiEvent { kind: event.kind.clone(), data: job_event_payload(&job, event) }
    }
}

/// Whether this process holds the job: it sends the job's events from memory.
fn holds_job(job_id: &str) -> bool {
    JOB_REGISTRY.lock().is_ok_and(|registry| registry.jobs.contains_key(job_id))
}

#[cfg(test)]
mod tests {
    use super::{LogFollower, QUIET_AFTER, QUIET_LOG_CHECKS};
    use std::fs::File;
    use std::io::Write;
    use std::path::Path;
    use std::time::Duration;

    /// DEV-1423: a server follows every job log there is, and reads only those that grow. With the job's
    /// fields in each, a log that was never read took about 800 bytes.
    #[test]
    fn a_log_that_was_never_read_keeps_no_room_for_its_job() {
        assert!(std::mem::size_of::<super::Followed>() <= 32, "{} bytes", std::mem::size_of::<super::Followed>());
    }

    const HEADER: &str = r#"{"type":"header","job_id":"JOB","ticket_id":"FOL-1","runner":"claude","created_at":"2026-11-21T10:00:00Z","agent_profile":"fix"}"#;

    fn event(kind: &str, sequence: u64, message: &str) -> String {
        format!(r#"{{"type":"event","kind":"{kind}","at":"2026-11-21T10:00:0{sequence}Z","message":"{message}","sequence":{sequence}}}"#)
    }

    fn append(path: &Path, text: &str) {
        std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(text.as_bytes()).unwrap();
    }

    fn kinds_and_messages(follower: &mut LogFollower, path: &Path) -> Vec<(String, u64, String)> {
        follower
            .changed(path)
            .into_iter()
            .map(|event| (event.kind, event.data["sequence"].as_u64().unwrap(), event.data["message"].as_str().unwrap_or("").to_string()))
            .collect()
    }

    fn tasks_dir() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let tasks = dir.path().join(".tasks");
        std::fs::create_dir_all(tasks.join("@agent-logs")).unwrap();
        (dir, tasks)
    }

    /// DEV-765: complete appended lines go out in order with the job's fields; a partial line waits.
    #[test]
    fn appended_lines_become_events_and_a_partial_line_waits() {
        let (_dir, tasks) = tasks_dir();
        let log = tasks.join("@agent-logs").join("job-follow-a.jsonl");
        let mut follower = LogFollower::new(&tasks);
        append(&log, &format!("{}\n{}\n", HEADER.replace("JOB", "job-follow-a"), event("agent_job_started", 1, "")));
        let started = follower.changed(&log);
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].kind, "agent_job_started");
        assert_eq!(started[0].data["ticket_id"], "FOL-1");
        assert_eq!(started[0].data["agent"], "fix");
        assert_eq!(started[0].data["status"], "running");
        assert_eq!(started[0].data["started_at"], "2026-11-21T10:00:01Z");

        let message = event("agent_job_message", 2, "hello");
        let (first, rest) = message.split_at(20);
        append(&log, first);
        assert!(follower.changed(&log).is_empty(), "a partial line waits for its newline");
        append(&log, &format!("{rest}\n{}\n", event("agent_job_progress", 3, "Bash: ls")));
        assert_eq!(
            kinds_and_messages(&mut follower, &log),
            vec![("agent_job_message".to_string(), 2, "hello".to_string()), ("agent_job_progress".to_string(), 3, "Bash: ls".to_string())]
        );

        append(&log, "not json\n");
        append(&log, &format!("{}\n", r#"{"type":"status","status":"completed","at":"2026-11-21T10:01:00Z","exit_code":0}"#));
        append(&log, &format!("{}\n", event("agent_job_completed", 4, "")));
        let ended = follower.changed(&log);
        assert_eq!(ended.len(), 1, "a malformed line is skipped");
        assert_eq!(ended[0].data["status"], "completed");
        assert_eq!(ended[0].data["finished_at"], "2026-11-21T10:01:00Z");
        assert_eq!(ended[0].data["exit_code"], 0);
        assert!(follower.changed(&log).is_empty(), "nothing is sent twice");
    }

    /// DEV-1546: lines of logs no file event named go out once, also in a new log and one from before the start.
    #[test]
    fn unreported_lines_go_out_once() {
        let (_dir, tasks) = tasks_dir();
        let logs = tasks.join("@agent-logs");
        let (old, new) = (logs.join("job-follow-old.jsonl"), logs.join("job-follow-new.jsonl"));
        append(&old, &format!("{}\n{}\n", HEADER.replace("JOB", "job-follow-old"), event("agent_job_started", 1, "")));
        let mut follower = LogFollower::new(&tasks);
        assert!(follower.unreported().is_empty(), "a log from before the start is not replayed");

        let sent = |events: Vec<crate::api_events::ApiEvent>| events.iter().map(|event| event.data["sequence"].as_u64().unwrap()).collect::<Vec<_>>();
        append(&old, &format!("{}\n", event("agent_job_message", 2, "later")));
        assert_eq!(sent(follower.unreported()), [2]);
        append(&new, &format!("{}\n{}\n", HEADER.replace("JOB", "job-follow-new"), event("agent_job_started", 1, "")));
        assert_eq!(sent(follower.unreported()), [1]);
        assert!(follower.unreported().is_empty());
        assert!(follower.changed(&new).is_empty(), "a late file event sends nothing twice");

        append(&new, &format!("{}\n", event("agent_job_message", 2, "reported")));
        assert_eq!(sent(follower.changed(&new)), [2]);
        assert!(follower.unreported().is_empty(), "nor does the check after a file event");
    }

    /// DEV-1423: a log nobody wrote to for an hour is not asked for its size on every check.
    #[test]
    fn a_quiet_log_is_looked_at_on_every_thirtieth_check_only() {
        let (_dir, tasks) = tasks_dir();
        let log = tasks.join("@agent-logs/job-follow-quiet.jsonl");
        let long_ago = std::time::SystemTime::now() - QUIET_AFTER - Duration::from_secs(60);
        let age = |log: &Path| File::options().append(true).open(log).unwrap().set_modified(long_ago).unwrap();
        append(&log, &format!("{}\n{}\n", HEADER.replace("JOB", "job-follow-quiet"), event("agent_job_started", 1, "")));
        age(&log);
        let mut follower = LogFollower::new(&tasks);

        append(&log, &format!("{}\n", event("agent_job_message", 2, "later")));
        age(&log);
        for check in 1..QUIET_LOG_CHECKS {
            assert!(follower.unreported().is_empty(), "check {check} skips the quiet log");
        }
        let sent: Vec<u64> = follower.unreported().iter().map(|event| event.data["sequence"].as_u64().unwrap()).collect();
        assert_eq!(sent, [2]);

        append(&log, &format!("{}\n", event("agent_job_message", 3, "written just now")));
        assert!(follower.unreported().is_empty(), "the log was quiet when all were last looked at");
        assert_eq!(follower.changed(&log).len(), 1, "a file event still sends its lines at once");
    }

    /// Logs from before the server started are not replayed, but their header still names the job.
    #[test]
    fn logs_from_before_the_start_are_not_replayed() {
        let (_dir, tasks) = tasks_dir();
        let log = tasks.join("@agent-logs").join("job-follow-b.jsonl");
        append(&log, &format!("{}\n{}\n", HEADER.replace("JOB", "job-follow-b"), event("agent_job_started", 1, "")));
        let mut follower = LogFollower::new(&tasks);
        append(&log, &format!("{}\n", event("agent_job_message", 2, "later")));
        let events = follower.changed(&log);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data["message"], "later");
        assert_eq!(events[0].data["ticket_id"], "FOL-1");
        assert_eq!(events[0].data["started_at"], "2026-11-21T10:00:01Z");
    }

    /// DEV-766: a followed `agent_job_tool` line keeps its `tool` object.
    #[test]
    fn a_followed_tool_entry_keeps_its_tool() {
        let (_dir, tasks) = tasks_dir();
        let log = tasks.join("@agent-logs").join("job-follow-tool.jsonl");
        let mut follower = LogFollower::new(&tasks);
        let tool = r#"{"type":"event","kind":"agent_job_tool","at":"2026-11-21T10:00:02Z","message":"Terminal: ls","sequence":2,"tool":{"id":"toolu_1","kind":"execute","title":"Terminal","status":"completed","input":"ls"}}"#;
        append(&log, &format!("{}\n{}\n{tool}\n", HEADER.replace("JOB", "job-follow-tool"), event("agent_job_started", 1, "")));
        let events = follower.changed(&log);
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].kind, "agent_job_tool");
        assert_eq!(events[1].data["tool"]["id"], "toolu_1");
        assert_eq!(events[1].data["tool"]["input"], "ls");
        assert!(events[0].data["tool"].is_null());
    }

    /// DEV-826: a question line without its options (before DEV-2175) carries the title-only question a reload gives;
    /// the next line clears it.
    #[test]
    fn a_followed_question_carries_its_title_and_the_next_line_clears_it() {
        let (_dir, tasks) = tasks_dir();
        let log = tasks.join("@agent-logs").join("job-follow-question.jsonl");
        let mut follower = LogFollower::new(&tasks);
        append(
            &log,
            &format!(
                "{}\n{}\n{}\n",
                HEADER.replace("JOB", "job-follow-question"),
                event("agent_job_started", 1, ""),
                event("agent_job_question", 2, "Run the migration?")
            ),
        );
        let events = follower.changed(&log);
        assert_eq!(events.len(), 2);
        assert!(events[0].data["question"].is_null());
        assert_eq!(events[1].kind, "agent_job_question");
        assert_eq!(events[1].data["question"]["title"], "Run the migration?");
        assert_eq!(events[1].data["question"]["request"], "");
        assert_eq!(events[1].data["question"]["options"], serde_json::json!([]));

        append(&log, &format!("{}\n", event("agent_job_message", 3, "go on")));
        let next = follower.changed(&log);
        assert_eq!(next.len(), 1);
        assert!(next[0].data["question"].is_null(), "the next event clears the question");
    }

    /// DEV-2175: a followed question has the request and options its line carries, so the page can answer it.
    #[test]
    fn a_followed_question_carries_its_request_and_options() {
        let (_dir, tasks) = tasks_dir();
        let log = tasks.join("@agent-logs").join("job-follow-options.jsonl");
        let mut follower = LogFollower::new(&tasks);
        let question = r#"{"request":"p1","title":"Run ls?","options":[{"id":"allow","name":"Allow","kind":"allow_once"}]}"#;
        let asked = event("agent_job_question", 1, "Run ls? (Allow)").replace("\"sequence\"", &format!("\"question\":{question},\"sequence\""));
        append(&log, &format!("{}\n{asked}\n", HEADER.replace("JOB", "job-follow-options")));
        let events = follower.changed(&log);
        assert_eq!(events[0].data["question"], serde_json::from_str::<serde_json::Value>(question).unwrap());
    }

    /// A log that shrank is read again; a deleted one is forgotten; files that are no job logs are not followed.
    #[test]
    fn a_shrunk_log_is_read_again_and_other_files_are_ignored() {
        let (_dir, tasks) = tasks_dir();
        let logs = tasks.join("@agent-logs");
        let log = logs.join("job-follow-c.jsonl");
        let mut follower = LogFollower::new(&tasks);
        append(&log, &format!("{}\n{}\n{}\n", HEADER.replace("JOB", "job-follow-c"), event("agent_job_started", 1, ""), event("agent_job_message", 2, "x")));
        assert_eq!(follower.changed(&log).len(), 2);
        std::fs::write(&log, format!("{}\n{}\n", HEADER.replace("JOB", "job-follow-c"), event("agent_job_started", 1, ""))).unwrap();
        assert_eq!(follower.changed(&log).len(), 1, "read from the start again");
        std::fs::remove_file(&log).unwrap();
        assert!(follower.changed(&log).is_empty());
        assert!(!follower.follows(&logs.join(".gitignore")));
        assert!(!follower.follows(&tasks.join("FOL").join("1.yml")));
    }

    /// Old logs have no sequences: their events count by line, as a reload counts them.
    #[test]
    fn events_without_a_sequence_count_by_line() {
        let (_dir, tasks) = tasks_dir();
        let log = tasks.join("@agent-logs").join("job-follow-d.jsonl");
        let mut follower = LogFollower::new(&tasks);
        let line = |message: &str| format!(r#"{{"type":"event","kind":"agent_job_progress","at":"2026-11-21T10:00:00Z","message":"{message}"}}"#);
        append(&log, &format!("{}\n{}\n{}\n", HEADER.replace("JOB", "job-follow-d"), line("a"), line("b")));
        let sequences: Vec<u64> = kinds_and_messages(&mut follower, &log).into_iter().map(|(_, sequence, _)| sequence).collect();
        assert_eq!(sequences, vec![1, 2]);
    }

    /// A job this process holds streams from memory: its log lines are read but not sent again.
    #[test]
    fn a_job_this_process_holds_is_not_sent_from_its_log() {
        let (_dir, tasks) = tasks_dir();
        let log = tasks.join("@agent-logs").join("job-follow-held.jsonl");
        let mut follower = LogFollower::new(&tasks);
        super::super::JOB_REGISTRY.lock().unwrap().jobs.insert("job-follow-held".to_string(), super::super::tests::unit_job_state("job-follow-held"));
        append(&log, &format!("{}\n{}\n", HEADER.replace("JOB", "job-follow-held"), event("agent_job_started", 1, "")));
        let events = follower.changed(&log);
        super::super::JOB_REGISTRY.lock().unwrap().jobs.remove("job-follow-held");
        assert!(events.is_empty());
    }

    /// A moved log folder is followed; `off` follows none.
    #[test]
    fn the_configured_log_folder_is_followed() {
        let (dir, tasks) = tasks_dir();
        std::fs::write(tasks.join("config.yml"), "agent_logs_dir: elsewhere/logs\n").unwrap();
        let moved = dir.path().join("elsewhere").join("logs");
        let follower = LogFollower::new(&tasks);
        assert!(follower.follows(&moved.join("job-follow-e.jsonl")));
        assert!(!follower.follows(&tasks.join("@agent-logs").join("job-follow-e.jsonl")));

        std::fs::write(tasks.join("config.yml"), "agent_logs_dir: off\n").unwrap();
        assert_eq!(LogFollower::new(&tasks).dirs().count(), 0);
    }
}
