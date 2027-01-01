//! How a job's agent runs (DEV-503). Every runner but `command` is the harnessmux agent of the same name, run as a
//! harnessmux session that this process owns; harnessmux maps model, effort and permissions onto each agent and
//! turns its output into one event stream. `command` runs a program of the profile's own.

use crate::config::types::{AgentPermissionPolicy, AgentPermissions, AgentProfileDetail, AgentRunnerKind};
use crate::errors::AgentResult;
use crate::errors::{LoTaRError, LoTaRResult};
use crate::services::agent_env;
use crate::utils::time;
use jiff::Timestamp;
use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// A `command` runner's process.
#[derive(Debug, Clone)]
pub struct RunnerCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
}

/// Runs the harnessmux sessions of this process's jobs. Job threads block on it; its own threads drive the agents.
static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("lotar-agents")
        .enable_all()
        .build()
        .expect("the agent session runtime needs two threads and a timer")
});

pub fn block_on<F: std::future::Future>(future: F) -> F::Output {
    RUNTIME.block_on(future)
}

/// [`block_on`] that gives up after `limit`: `None` then, and the future is dropped. For calls that must not hold the
/// thread for good, such as a job's end work (DEV-969).
pub fn block_on_within<F: std::future::Future>(limit: std::time::Duration, future: F) -> Option<F::Output> {
    RUNTIME.block_on(async { tokio::time::timeout(limit, future).await.ok() })
}

/// The sessions live where the harnessmux CLI keeps its own, so `harnessmux list`, `attach` and `send` reach a job's
/// session (`HARNESSMUX_HOME` moves them, for tests).
pub fn registry() -> harnessmux::Registry {
    harnessmux::Registry::default()
}

/// The harnessmux agent table: the crate's built-in one with the user's `agents.toml` over it.
pub fn agent_table() -> LoTaRResult<harnessmux::AgentTable> {
    harnessmux::AgentTable::load().map_err(|err| LoTaRError::ValidationError(format!("harnessmux agent table: {err}")))
}

/// The agent table of a job: [`agent_table`] with the profile's `command` and `args` for its agent (DEV-512). A
/// `command` replaces the agent's program and arguments, and with them its pinned adapter, as a `command` in
/// `agents.toml` does; `args` alone go after the agent's command.
pub fn job_agent_table(agent: &str, profile: &AgentProfileDetail) -> LoTaRResult<harnessmux::AgentTable> {
    with_profile_command(agent_table()?, agent, profile)
}

fn with_profile_command(mut table: harnessmux::AgentTable, agent: &str, profile: &AgentProfileDetail) -> LoTaRResult<harnessmux::AgentTable> {
    let program = profile.command.as_deref().map(str::trim).filter(|program| !program.is_empty());
    if program.is_none() && profile.args.is_empty() {
        return Ok(table);
    }
    let invalid = |err: harnessmux::Error| LoTaRError::ValidationError(format!("harnessmux agent table: {err}"));
    let mut spec = table.get(agent).map_err(invalid)?.clone();
    match program {
        Some(program) => {
            spec.command = std::iter::once(program.to_string()).chain(profile.args.iter().cloned()).collect();
            spec.adapter = None;
        }
        None => spec.command.extend(profile.args.iter().cloned()),
    }
    table.insert(spec).map_err(invalid)?;
    Ok(table)
}

/// The harnessmux agent a runner runs; `None` for `command`.
pub fn harness_agent(kind: AgentRunnerKind) -> Option<&'static str> {
    (kind != AgentRunnerKind::Command).then(|| kind.as_str())
}

/// The repository a job's session belongs to, as harnessmux records it: the main checkout of the tasks directory's git
/// repository (also from a worktree), else the tasks directory's parent.
pub fn session_project(tasks_dir: &std::path::Path) -> std::path::PathBuf {
    let project = harnessmux::registry::project_of(tasks_dir).unwrap_or_else(|| tasks_dir.parent().unwrap_or(tasks_dir).to_path_buf());
    std::fs::canonicalize(&project).unwrap_or(project)
}

fn clean_name(raw: &str) -> String {
    crate::services::text::safe_name(raw, "._-", '-')
}

/// What every session name of a ticket starts with: the repository's folder name and a hash of its path, so two
/// repositories with the same ticket IDs never share a session, then the ticket (`lotar-1a2b3c-DEV-1`).
pub fn session_prefix(project: &std::path::Path, ticket_id: &str) -> String {
    let folder = project.file_name().map(|name| clean_name(&name.to_string_lossy())).unwrap_or_default();
    let folder: String = folder.trim_start_matches('.').chars().take(20).collect();
    let hash = blake3::hash(project.to_string_lossy().as_bytes()).to_hex();
    let repo = if folder.is_empty() { hash[..6].to_string() } else { format!("{folder}-{}", &hash[..6]) };
    format!("{repo}-{}", clean_name(ticket_id))
}

/// A ticket's session for an agent profile: `lotar-1a2b3c-DEV-1-fix`, or `lotar-1a2b3c-DEV-1` for a job without a
/// profile.
pub fn session_name(project: &std::path::Path, ticket_id: &str, agent_profile: Option<&str>) -> String {
    let prefix = session_prefix(project, ticket_id);
    let name = match agent_profile.map(str::trim).filter(|profile| !profile.is_empty()) {
        Some(profile) => format!("{prefix}-{}", clean_name(profile)),
        None => prefix,
    };
    name.chars().take(64).collect()
}

/// The session a `session: continue` job takes its next turn in: the newest of its own profile, else the ticket's
/// newest of any profile (a merge continues the review's T3 Code thread, DEV-368, DEV-565), else its own name.
pub fn session_to_continue(project: &std::path::Path, ticket_id: &str, agent_profile: Option<&str>) -> String {
    let own = session_name(project, ticket_id, agent_profile);
    if registry().load(&own).is_ok() {
        return own;
    }
    earlier_sessions(project, ticket_id, &own).pop().map_or(own, |(record, _)| record.name)
}

/// The ticket's other sessions in this repository, oldest first, for the prompt of a job: their agents' replies and
/// tool calls are in their event logs. Kept rounds ([`keep_session`]) are among them.
pub fn earlier_sessions(project: &std::path::Path, ticket_id: &str, current: &str) -> Vec<(harnessmux::SessionRecord, std::path::PathBuf)> {
    let registry = registry();
    let prefix = session_prefix(project, ticket_id);
    let mut sessions: Vec<_> = registry
        .list(None)
        .unwrap_or_default()
        .into_iter()
        .filter(|record| {
            record.name != current
                && (record.name == prefix || record.name.starts_with(&format!("{prefix}-")) || record.name.starts_with(&format!("{prefix}.")))
        })
        .map(|record| {
            let events = registry.events_path(&record.name);
            (record, events)
        })
        .filter(|(_, events)| events.is_file())
        .collect();
    sessions.sort_by(|a, b| a.0.last_used.cmp(&b.0.last_used));
    sessions
}

/// The characters of a session name a kept copy keeps: `<base>.<stamp>` fits harnessmux's 64.
pub const KEPT_BASE_CHARS: usize = 64 - "YYYYmmddTHHMMSSZ".len() - 1;

/// Keeps a session that a new one of the same name is about to replace (DEV-611): its record and event log move to
/// `<name>.<last used>`, closed, so the next job's prompt can still point at that round. Returns the kept record and
/// its event log.
pub fn keep_session(name: &str) -> AgentResult<(harnessmux::SessionRecord, std::path::PathBuf)> {
    let registry = registry();
    let mut record = registry.load(name).map_err(|err| err.to_string())?;
    let stamp = time::parse_rfc3339(&record.last_used).unwrap_or_else(|_| Timestamp::now()).strftime("%Y%m%dT%H%M%SZ").to_string();
    let base: String = name.chars().take(KEPT_BASE_CHARS).collect();
    let kept = format!("{base}.{stamp}");
    let events = registry.events_path(&kept);
    let old_events = registry.events_path(name);
    if old_events.is_file() {
        std::fs::rename(&old_events, &events).map_err(|err| format!("keeping {}: {err}", old_events.display()))?;
    }
    record.name = kept;
    record.state = harnessmux::SessionState::Ended;
    record.owner_pid = None;
    registry.save(&record).map_err(|err| err.to_string())?;
    registry.remove(name).map_err(|err| err.to_string())?;
    Ok((record, events))
}

/// Hands `request` (a message as the next turn, an answer) to a session another process owns.
pub fn ask_session(name: &str, request: &harnessmux::ipc::Request) -> AgentResult<()> {
    let registry = registry();
    block_on(async {
        if !harnessmux::ipc::owner_running(&registry, name).await {
            return Err("no process owns the job's session".to_string().into());
        }
        harnessmux::client::request(&registry, name, request).await.map(drop).map_err(|err| err.to_string().into())
    })
}

/// The sessions this process owns, by name: a job that continues one while it is still open takes it over.
static OWNED: LazyLock<Mutex<HashMap<String, harnessmux::Session>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The ticket's session a `session: continue` job can take its next turn in, or why it can't (for the job log).
pub fn continuable_session(name: &str, agent: &str, tasks_dir: &std::path::Path) -> AgentResult<harnessmux::SessionRecord> {
    let record = registry().load(name).map_err(|_| format!("No earlier session {name}; this job starts a new one."))?;
    // The repository as harnessmux records it for a session: none outside git.
    let canonical = |path: &std::path::Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let expected = harnessmux::registry::project_of(tasks_dir).map(|project| canonical(&project));
    if record.project.as_deref().map(canonical) != expected {
        let show = |project: Option<&std::path::Path>| project.map_or_else(|| "no repository".to_string(), |project| project.display().to_string());
        return Err(format!(
            "The session {name} belongs to {}, not {}; this job starts a new one.",
            show(record.project.as_deref()),
            show(expected.as_deref())
        )
        .into());
    }
    if record.state == harnessmux::SessionState::Ended {
        return Err(format!("The session {name} was closed; this job starts a new one.").into());
    }
    if record.agent != agent {
        return Err(format!("The session {name} runs the {} agent, not {agent}; this job starts a new one.", record.agent).into());
    }
    if !record.cwd.is_dir() {
        return Err(format!("The working directory {} of the session {name} is gone; this job starts a new one.", record.cwd.display()).into());
    }
    Ok(record)
}

/// Whether a t3 session has no saved T3 Code thread, as when T3 Code refused
/// its launch (DEV-966). On resume harnessmux looks for a thread its last
/// launch may have made (`agent_session_asked`) and, finding none, launches
/// one with the session's profile: a job that continues it launches on its
/// own profile once that lookup found none ([`open_session`]).
pub fn t3_session_without_thread(record: &harnessmux::SessionRecord) -> bool {
    record.agent == harness_agent(AgentRunnerKind::T3).unwrap_or_default() && record.agent_session.is_none()
}

/// Why a job's session didn't open.
#[derive(Debug)]
pub enum OpenSessionError {
    /// The agent refused to resume or load the session, as Claude does when it never wrote the session's transcript:
    /// a new session can take its place (DEV-757).
    NotResumable(String),
    /// The start outlasted [`session_start_limit`]: the agent never answered it (DEV-1177).
    StartTimedOut(String),
    /// The user's process limit refused a start harnessmux made; nothing was started (DEV-2498).
    NoFreeProcess(String),
    /// Anything else: the agent's program, files and sockets.
    Other(String),
    /// LoTaR's own side failed: the session is in use by another process, its harnessmux record couldn't be read or
    /// written, or T3 Code's thread list didn't answer. Not the provider's failure (DEV-1383).
    Local(String),
    /// The job was cancelled while its session started.
    Stopped,
}

impl std::fmt::Display for OpenSessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotResumable(message) | Self::StartTimedOut(message) | Self::NoFreeProcess(message) | Self::Other(message) | Self::Local(message) => {
                f.write_str(message)
            }
            Self::Stopped => f.write_str("the job was cancelled while its session started"),
        }
    }
}

impl OpenSessionError {
    /// harnessmux's failure to start or resume the session `name`.
    fn of_harnessmux(name: &str, err: &harnessmux::Error) -> Self {
        let message = naming_the_agent(name, &err.to_string());
        match err {
            harnessmux::Error::NotResumable(_) => Self::NotResumable(message),
            harnessmux::Error::NoFreeProcess(..) => Self::NoFreeProcess(message),
            _ => Self::Other(message),
        }
    }

    /// Whether the user's process limit refused the agent's start (`EAGAIN`). harnessmux types a start of its own; one
    /// refused to a program it started, `lotar-agent-wrapper` or an agent's launcher (Node's `spawn … EAGAIN`), is
    /// known only by the text that program wrote.
    fn no_free_process(&self) -> bool {
        match self {
            Self::NoFreeProcess(_) => true,
            Self::NotResumable(message) | Self::Other(message) => {
                ["Resource temporarily unavailable", "EAGAIN"].iter().any(|refusal| message.contains(refusal))
            }
            Self::StartTimedOut(_) | Self::Local(_) | Self::Stopped => false,
        }
    }

    /// The failure to count against the session's provider (DEV-1382): the agent's program or socket failing, or its
    /// start outlasting the limit. A session that can only not be resumed, LoTaR's own failures and a cancel don't
    /// count (DEV-1383).
    pub fn provider_failure(&self) -> Option<&str> {
        match self {
            Self::StartTimedOut(message) | Self::Other(message) => Some(message),
            Self::NotResumable(_) | Self::NoFreeProcess(_) | Self::Local(_) | Self::Stopped => None,
        }
    }
}

/// How long harnessmux may take to start or resume a job's agent session before the job fails (DEV-1046): an agent
/// that never answers its start (`agy acp` hung so for hours) would hold the job's slot for good, as the job's
/// `stall_timeout_seconds` only counts once the session runs. `LOTAR_AGENT_SESSION_START_TIMEOUT_SECONDS` sets
/// another limit.
pub fn session_start_limit() -> Duration {
    agent_env::number::<u64>(agent_env::SESSION_START_TIMEOUT_SECONDS).filter(|seconds| *seconds > 0).map_or(Duration::from_secs(300), Duration::from_secs)
}

/// Agents whose session starts on this machine run one at a time (DEV-1046): a burst of Antigravity starts (52 in
/// 7 minutes) left 44 of them hung before their session started.
fn starts_one_at_a_time(agent: &str) -> bool {
    agent == harness_agent(AgentRunnerKind::Antigravity).unwrap_or_default()
}

/// The machine-wide lock of `agent`'s session starts, once `stop` hasn't asked to stop while it waited for it. The wait
/// ends at [`session_start_limit`] too (DEV-1229): behind hung starts, each holding the lock up to the limit, a queued
/// job stayed `starting` for hours and kept its provider slot.
async fn start_turn(agent: &str, stop: &dyn Fn() -> bool) -> Result<Option<std::fs::File>, OpenSessionError> {
    use fs2::FileExt;
    if !starts_one_at_a_time(agent) {
        return Ok(None);
    }
    let dir = crate::services::agent_queue_service::queue_dir();
    let opened = std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(format!("session-start-{agent}.lock"))));
    // Without the lock file the start goes ahead unlocked: the start's own limit still applies.
    let Ok(file) = opened else { return Ok(None) };
    let limit = session_start_limit();
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if file.try_lock_exclusive().is_ok() {
            return Ok(Some(file));
        }
        if stop() {
            return Err(OpenSessionError::Stopped);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(OpenSessionError::Other(format!(
                "the {agent} agent's earlier session starts held its start turn for over {}s (LOTAR_AGENT_SESSION_START_TIMEOUT_SECONDS); LoTaR stopped waiting for it",
                limit.as_secs()
            )));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// `start`, a harnessmux start or resume of `agent`'s session, unless it outlasts [`session_start_limit`] or `stop`
/// asks to stop first. For an agent that [`starts_one_at_a_time`], the limit counts from when its turn came.
/// Dropping `start` then ends the agent's process (harnessmux 0.6.1 and later; DEV-1176).
async fn started<T>(
    agent: &str,
    stop: &dyn Fn() -> bool,
    start: impl std::future::Future<Output = Result<T, OpenSessionError>>,
) -> Result<T, OpenSessionError> {
    let _turn = start_turn(agent, stop).await?;
    let limit = session_start_limit();
    let deadline = tokio::time::Instant::now() + limit;
    let mut start = std::pin::pin!(start);
    loop {
        tokio::select! {
            result = &mut start => return result,
            () = tokio::time::sleep(Duration::from_millis(200)) => {
                if stop() {
                    return Err(OpenSessionError::Stopped);
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err(OpenSessionError::StartTimedOut(format!(
                        "the {agent} agent did not start its session within {}s (LOTAR_AGENT_SESSION_START_TIMEOUT_SECONDS); LoTaR stopped waiting for it",
                        limit.as_secs()
                    )));
                }
            }
        }
    }
}

/// `table` with `agent`, an ACP agent, run under `lotar-agent-wrapper` (Unix, DEV-1237): the agent runs as this
/// process's child, and a worker that exits or is killed (an upgrade, a crash) would leave it running, as 46
/// `antigravity acp` processes under launchd were. The wrapper ends the agent and its processes once this process is
/// gone. It runs the program harnessmux would (the pinned adapter, installed on first use, else the command found on
/// PATH or the agent's paths), so the wrapper's command needs neither. harnessmux makes the wrapper its process
/// group's leader, so closing the session ends the agent as before. Other agents, Windows and a lotar without the
/// wrapper start the agent directly.
async fn ending_with_this_process<'a>(
    table: &'a harnessmux::AgentTable,
    agent: &str,
    session: &str,
) -> Result<std::borrow::Cow<'a, harnessmux::AgentTable>, OpenSessionError> {
    use std::borrow::Cow;
    let Ok(spec) = table.get(agent) else { return Ok(Cow::Borrowed(table)) };
    if !cfg!(unix) || spec.kind != harnessmux::AgentKind::Acp {
        return Ok(Cow::Borrowed(table));
    }
    let Some(wrapper) = crate::services::agent_job_service::resolve_wrapper_program() else { return Ok(Cow::Borrowed(table)) };
    let (program, args) = spec.launch_command().await.map_err(|err| OpenSessionError::of_harnessmux(session, &err))?;
    let program = program.to_string_lossy().into_owned();
    if let Ok(mut wrapped) = WRAPPED.lock() {
        wrapped.insert(session.to_string(), (format!("{wrapper}: "), format!("{program}: ")));
    }
    let mut spec = spec.clone();
    spec.command = [wrapper, "--session".to_string(), session.to_string(), "--".to_string(), program].into_iter().chain(args).collect();
    spec.adapter = None;
    let mut table = table.clone();
    table.insert(spec).map_err(|err| OpenSessionError::Other(format!("harnessmux agent table: {err}")))?;
    Ok(Cow::Owned(table))
}

/// The sessions whose agent runs under `lotar-agent-wrapper` ([`ending_with_this_process`]), by name: the wrapper's
/// and the agent's program, each as harnessmux starts a failure with it (`<program>: `).
static WRAPPED: LazyLock<Mutex<HashMap<String, (String, String)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// `text`, a failure of `session` from harnessmux, naming the agent's program where harnessmux named the wrapper it
/// runs under (DEV-1268): harnessmux names the program it started.
pub fn naming_the_agent(session: &str, text: &str) -> String {
    match WRAPPED.lock().ok().and_then(|wrapped| wrapped.get(session).cloned()) {
        Some((wrapper, program)) => text.replace(&wrapper, &program),
        None => text.to_string(),
    }
}

/// Which session [`open_session`] opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Open {
    /// A new one, which replaces an earlier session of that name nobody runs.
    New,
    /// The existing one (still open in this process, else resumed), for a prompt of its own.
    Resume,
    /// The existing one, to end a job whose process stopped: a t3 session cut off during a turn follows its thread's
    /// run to the end instead of sending the next prompt after it (harnessmux's `resume_following`, DEV-510).
    Follow,
}

/// The job [`open_session`] opens a session for.
#[derive(Clone, Copy)]
pub struct Opener<'a> {
    /// Says the job was cancelled.
    pub stop: &'a dyn Fn() -> bool,
    /// Writes a line to the job's log.
    pub note: &'a dyn Fn(String),
}

/// [`open_session_once`], tried again while the user's process limit refuses the agent's start and this thread's
/// `StartPatience` lasts, as lotar's own starts are (DEV-2494): no prompt was sent yet. A start still refused then is
/// [`OpenSessionError::Local`]: the limit says nothing about the provider, and the session stays resumable.
pub fn open_session(
    name: &str,
    agent: &str,
    cwd: &std::path::Path,
    table: &harnessmux::AgentTable,
    profile: &harnessmux::Profile,
    open: Open,
    opener: Opener<'_>,
) -> Result<harnessmux::Session, OpenSessionError> {
    let mut refused = None;
    let opened = crate::utils::spawn::start_patiently(agent.as_ref(), || {
        if refused.is_some() && (opener.stop)() {
            return Ok(Err(OpenSessionError::Stopped));
        }
        match open_session_once(name, agent, cwd, table, profile.clone(), open, opener) {
            Err(err) if err.no_free_process() => {
                refused = Some(err.to_string());
                Err(std::io::ErrorKind::WouldBlock.into())
            }
            opened => Ok(opened),
        }
    });
    match opened {
        Ok(opened) => opened,
        Err(_) if (opener.stop)() => Err(OpenSessionError::Stopped),
        Err(err) => Err(OpenSessionError::Local(refused.unwrap_or_else(|| err.to_string()))),
    }
}

/// Opens a job's session under `name`, as `open` says, once its last owner let go of it ([`wait_for_owner`]). The
/// agent's start ends as [`started`] says.
fn open_session_once(
    name: &str,
    agent: &str,
    cwd: &std::path::Path,
    table: &harnessmux::AgentTable,
    profile: harnessmux::Profile,
    open: Open,
    opener: Opener<'_>,
) -> Result<harnessmux::Session, OpenSessionError> {
    let Opener { stop, .. } = opener;
    let resume = open != Open::New;
    let registry = registry();
    let owned = OWNED.lock().ok().and_then(|owned| owned.get(name).cloned());
    let session = block_on(async {
        if let Some(session) = owned {
            let open = session.status().await.is_ok();
            let same_env = registry.load(name).is_ok_and(|record| record.profile.env == profile.env);
            if resume && open && same_env {
                return Ok(session);
            }
            let _ = session.close().await;
            // An open session whose agent runs with another job's environment (a merge after the review in this
            // process) stops as at its idle TTL, the same backend close, and stays resumable: it resumes below.
            if resume
                && open
                && let Ok(mut record) = registry.load(name)
            {
                record.state = harnessmux::SessionState::Idle;
                registry.save(&record).map_err(|err| OpenSessionError::Local(err.to_string()))?;
            }
        }
        wait_for_owner(&registry, name, open, opener).await?;
        if resume {
            // Its agent runs with this job's environment (its profile's env and the ticket's LOTAR_ variables), not the
            // one of the job that started it: a merge that continues the review's session runs as the merge profile.
            let resume = |registry: harnessmux::Registry| {
                started(agent, stop, async move {
                    let table = ending_with_this_process(table, agent, name).await?;
                    let idle_ttl = Some(session_idle_ttl());
                    let session = match open {
                        Open::Follow => harnessmux::Session::resume_following(registry, &table, name, idle_ttl).await,
                        Open::New | Open::Resume => harnessmux::Session::resume(registry, &table, name, idle_ttl).await,
                    };
                    session.map_err(|err| OpenSessionError::of_harnessmux(name, &err))
                })
            };
            let save = |record: &harnessmux::SessionRecord| registry.save(record).map_err(|err| OpenSessionError::Local(err.to_string()));
            let Ok(mut record) = registry.load(name) else { return resume(registry.clone()).await };
            let without_thread = t3_session_without_thread(&record);
            // harnessmux looks for a thread the last launch may have made when that launch was asked for, or, in a
            // record from before it noted that, since its last use when its owner stopped during a turn.
            if without_thread
                && record.agent_session_asked.is_none()
                && matches!(record.state, harnessmux::SessionState::Running | harnessmux::SessionState::Waiting)
            {
                record.agent_session_asked = Some(record.last_used.clone());
            }
            let looks = without_thread && record.agent_session_asked.is_some();
            record.profile.env = profile.env.clone();
            // A record from before DEV-1593 holds bans harnessmux refuses to start these agents with.
            if [AgentRunnerKind::T3, AgentRunnerKind::Amp].into_iter().filter_map(harness_agent).any(|unruled| unruled == record.agent) {
                record.profile.rules = profile.rules.clone();
            }
            if !without_thread || looks {
                save(&record)?;
            }
            // A t3 session without a thread launches one on this job's profile, under the title its last launch asked
            // for (DEV-966); once harnessmux's lookup found no thread the last launch made, as a found thread keeps the
            // provider, model and effort it runs on.
            if looks {
                let session = resume(registry.clone()).await?;
                match t3_thread_lookup(&registry, name).await {
                    Some(true) => return Ok(session),
                    // Undecided, harnessmux looks again at the prompt and, finding no thread, launches on the saved
                    // profile: fine when it is this job's, else the job fails and the session stays for a retry (DEV-1042).
                    None if same_launch(&record.profile, &profile) => return Ok(session),
                    None => {
                        let _ = session.close().await;
                        return Err(OpenSessionError::Local(format!(
                            "T3 Code's thread list couldn't be read within {}s, so LoTaR can't tell whether the session's last launch made a thread. It starts none: on this job's provider it could be a second thread, on the last launch's provider T3 Code may refuse it again. Run the job again once `t3 thread list` answers.",
                            T3_THREAD_LOOKUP.as_secs()
                        )));
                    }
                    Some(false) => {}
                }
                let _ = session.close().await;
                record = registry.load(name).map_err(|err| OpenSessionError::Local(err.to_string()))?;
                record.state = harnessmux::SessionState::Idle;
            }
            if without_thread {
                let title = record.profile.title.take().or(profile.title.clone());
                record.profile = harnessmux::Profile { title, ..profile };
                save(&record)?;
            }
            return resume(registry.clone()).await;
        }
        registry.remove(name).map_err(|err| OpenSessionError::Local(err.to_string()))?;
        let options = harnessmux::StartOptions {
            name: Some(name.to_string()),
            agent: agent.to_string(),
            cwd: cwd.to_path_buf(),
            profile,
            idle_ttl: Some(session_idle_ttl()),
        };
        started(agent, stop, async {
            let table = ending_with_this_process(table, agent, name).await?;
            harnessmux::Session::start(registry, &table, options).await.map_err(|err| OpenSessionError::of_harnessmux(name, &err))
        })
        .await
    })?;
    if let Ok(mut owned) = OWNED.lock() {
        // A session that ended normally (idle TTL, agent exit) leaves no job to remove it: without this its handle,
        // with a 1024-event broadcast buffer, stayed for the life of the server (DEV-1423).
        owned.retain(|_, session| !finished(session));
        owned.insert(name.to_string(), session.clone());
    }
    Ok(session)
}

/// Whether the session's owner task has ended it (idle TTL, close, agent exit): this process can't take it over any
/// more. Polls once and doesn't wait.
fn finished(session: &harnessmux::Session) -> bool {
    use std::future::Future;
    let mut wait = std::pin::pin!(session.wait_finished());
    wait.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_ready()
}

/// Waits until the process of the session's last job lets go of it: when that process exits, at the latest once the
/// session has been idle for [`session_idle_ttl`] and its agent stopped. Fails when it is still owned after that, and
/// for [`Open::New`] at once while a turn runs: a new session doesn't take the place of one at work. Reads the record
/// only, as harnessmux counts the idle time anew after each request to the owner, also a status one: asking it kept the
/// session owned until the wait gave up (DEV-1552).
async fn wait_for_owner(registry: &harnessmux::Registry, name: &str, open: Open, opener: Opener<'_>) -> Result<(), OpenSessionError> {
    use harnessmux::SessionState;
    let limit = session_idle_ttl() + SESSION_END_LIMIT;
    let until = tokio::time::Instant::now() + limit;
    let mut waited = false;
    while let Ok(record) = registry.load(name)
        && let Some(pid) = session_owner(registry, &record)
    {
        let at_work = matches!(record.state, SessionState::Running | SessionState::Waiting);
        if (open == Open::New && at_work) || tokio::time::Instant::now() >= until {
            return Err(OpenSessionError::Local(format!("the session {name} is in use by process {pid}; close it with `harnessmux close {name}`")));
        }
        if (opener.stop)() {
            return Err(OpenSessionError::Stopped);
        }
        if !waited {
            waited = true;
            (opener.note)(format!(
                "The session {name} is still held by process {pid}, which ran its last job; this job starts once it lets go (waiting up to {}s).",
                limit.as_secs()
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    if waited {
        // An owner clears its pid in the record just before it drops the session's lock.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(())
}

/// The process that still owns the session, if one does. harnessmux saves the record when an owner claims it, so
/// an owner pid whose process started after the record's last write was reused by another process (DEV-1230).
fn session_owner(registry: &harnessmux::Registry, record: &harnessmux::SessionRecord) -> Option<u32> {
    if record.state == harnessmux::SessionState::Ended {
        return None;
    }
    let written = std::fs::metadata(registry.record_path(&record.name))
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| since.as_secs());
    record.owner_pid.filter(|pid| crate::services::agent_active_jobs::owner_alive_since(*pid, written))
}

/// How long ending a failed or stopped job's session may take ([`end_session`]). The ACP client gives its agent
/// about three seconds to exit before it kills it.
const SESSION_END_LIMIT: Duration = Duration::from_secs(15);

/// Ends the session of a job that failed or stopped (DEV-1195). A cancel only asks the agent to stop its turn: one
/// that is hung or ignores it keeps the turn running, its process runs on, and the next job that continues the session
/// queues behind that turn. Closing ends the agent's process; the session stays resumable, as at its idle TTL, so a
/// later job continues it in a new agent process. The session leaves this process's own sessions either way. Returns
/// a note for the job log when the close didn't finish in time.
pub fn end_session(session: &harnessmux::Session) -> Option<String> {
    let name = session.name();
    if let Ok(mut owned) = OWNED.lock() {
        owned.remove(name);
    }
    let closed = block_on_within(SESSION_END_LIMIT, async { session.status().await.is_ok() && session.close().await.is_ok() });
    match closed {
        None => Some(format!(
            "The session {name} didn't close within {}s; its agent may still run (`harnessmux close {name}` ends it).",
            SESSION_END_LIMIT.as_secs()
        )),
        Some(true) => {
            let registry = registry();
            if let Ok(mut record) = registry.load(name)
                && record.state == harnessmux::SessionState::Ended
            {
                record.state = harnessmux::SessionState::Idle;
                let _ = registry.save(&record);
            }
            None
        }
        Some(false) => None,
    }
}

/// Ends the session `name` as [`end_session`] does, when this process owns it. A job paused on a usage limit lets go
/// of its session this way (DEV-1451): its retry or usage fallback may start in another process, which a session this
/// process still owned refused ("in use by process").
pub fn end_owned_session(name: &str) -> Option<String> {
    let session = OWNED.lock().ok().and_then(|owned| owned.get(name).cloned())?;
    end_session(&session)
}

/// Whether a t3 launch on `a` runs on the same provider, model, effort and model options as one on `b`.
fn same_launch(a: &harnessmux::Profile, b: &harnessmux::Profile) -> bool {
    (&a.provider, &a.model, a.effort, &a.options) == (&b.provider, &b.model, b.effort, &b.options)
}

/// Whether harnessmux, resuming the t3 session `name`, found a thread its last launch made: `None` while its lookup
/// hasn't decided ([`T3_THREAD_LOOKUP`]; T3 Code's thread list unreadable), and the session's next prompt looks again.
async fn t3_thread_lookup(registry: &harnessmux::Registry, name: &str) -> Option<bool> {
    let lookup = agent_env::millis(agent_env::TEST_T3_THREAD_LOOKUP_MS, T3_THREAD_LOOKUP);
    let until = tokio::time::Instant::now() + lookup;
    loop {
        match registry.load(name) {
            Ok(record) if record.agent_session.is_some() => return Some(true),
            Ok(record) if record.agent_session_asked.is_none() => return Some(false),
            _ if tokio::time::Instant::now() >= until => return None,
            _ => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

/// How long a resumed t3 session waits for harnessmux's lookup of the thread its last launch may have made: three
/// reads of T3 Code's thread list, two seconds apart. A test that can't wait sets `LOTAR_TEST_T3_THREAD_LOOKUP_MS`.
const T3_THREAD_LOOKUP: Duration = Duration::from_secs(30);

/// Whether the runner is an ACP agent: not Amp, T3 Code or a command.
pub fn is_acp(kind: AgentRunnerKind) -> bool {
    !matches!(kind, AgentRunnerKind::Command | AgentRunnerKind::Amp | AgentRunnerKind::T3)
}

/// Whether the agent takes MCP servers with its session (ACP agents).
pub fn takes_mcp_servers(kind: AgentRunnerKind) -> bool {
    is_acp(kind)
}

/// How long a session stays open without a turn, also before its job's first prompt; then its agent stops and the
/// session stays resumable. A test that can't wait sets `LOTAR_TEST_SESSION_IDLE_TTL_MS`.
pub fn session_idle_ttl() -> Duration {
    agent_env::millis(agent_env::TEST_SESSION_IDLE_TTL_MS, Duration::from_secs(60))
}

/// Tools of LoTaR's MCP server an agent job may use: reading and updating
/// tickets, not starting agents, deleting tasks or syncing.
pub const LOTAR_MCP_JOB_TOOLS: &[&str] =
    &["task_get", "task_list", "task_update", "task_comment_add", "task_reference_add", "relationship_graph", "config_show", "whoami"];

/// LoTaR's MCP server for a job, bound to its tasks directory and limited to [`LOTAR_MCP_JOB_TOOLS`].
/// `identity` names the job's identity file: not every agent hands its own
/// environment on to its MCP servers.
pub fn lotar_mcp_server(lotar_bin: &str, tasks_dir: &std::path::Path, identity: Option<&str>) -> harnessmux::McpServer {
    harnessmux::McpServer::Stdio {
        command: lotar_bin.to_string(),
        args: vec!["mcp".to_string()],
        env: BTreeMap::from([
            ("LOTAR_TASKS_DIR".to_string(), tasks_dir.to_string_lossy().to_string()),
            ("LOTAR_MCP_TOOLS".to_string(), LOTAR_MCP_JOB_TOOLS.join(",")),
            ("LOTAR_MCP_AUTORELOAD".to_string(), "0".to_string()),
        ])
        .into_iter()
        .chain(identity.map(|file| (crate::services::job_identity::IDENTITY_VAR.to_string(), file.to_string())))
        .collect(),
    }
}

/// Refuses profile settings a harnessmux agent can't take.
pub fn check_agent_profile(kind: AgentRunnerKind, profile: &AgentProfileDetail) -> LoTaRResult<()> {
    if harness_agent(kind).is_none() {
        if !profile.options.is_empty() {
            return Err(LoTaRError::ValidationError(
                "The command runner takes no options: they are ACP config options of a harnessmux agent. Use env for a program of your own.".to_string(),
            ));
        }
        return Ok(());
    }
    if let Some(effort) = profile.effort.as_deref() {
        parse_effort(effort)?;
    }
    Ok(())
}

/// An agent's own effort values (Codex's `ultra`, Copilot's `minimal`) go in `options` under its effort option's id.
fn parse_effort(effort: &str) -> LoTaRResult<harnessmux::Effort> {
    effort.parse::<harnessmux::Effort>().map_err(|err| {
        LoTaRError::ValidationError(format!(
            "Invalid agent effort: {err}. Set a value of the agent's own in the profile's options, under the id `harnessmux capabilities <agent>` lists (for example reasoning_effort: ultra)."
        ))
    })
}

/// What a harnessmux session starts with, from a profile.
pub fn session_profile(profile: &AgentProfileDetail, env: HashMap<String, String>) -> LoTaRResult<harnessmux::Profile> {
    let effort = profile.effort.as_deref().map(parse_effort).transpose()?;
    let permissions = match profile.permissions.unwrap_or_default() {
        AgentPermissions::ReadOnly => harnessmux::Permissions::ReadOnly,
        AgentPermissions::Workspace => harnessmux::Permissions::Workspace,
        AgentPermissions::Full => harnessmux::Permissions::Full,
    };
    let on_permission = profile.on_permission.map(|policy| match policy {
        AgentPermissionPolicy::Deny => harnessmux::PermissionPolicy::Deny,
        AgentPermissionPolicy::AllowReads => harnessmux::PermissionPolicy::AllowReads,
        AgentPermissionPolicy::Allow => harnessmux::PermissionPolicy::Allow,
        AgentPermissionPolicy::Ask => harnessmux::PermissionPolicy::Ask,
    });
    let mut session_env: BTreeMap<String, String> = expand_env_map(&profile.env).into_iter().collect();
    session_env.extend(env);
    let session = harnessmux::Profile {
        model: profile.model.clone(),
        effort,
        permissions,
        on_permission,
        rules: session_rules(profile),
        env: session_env,
        options: profile.options.clone(),
        provider: profile.provider.clone(),
        output_schema: matches!(profile.runner.parse(), Ok(AgentRunnerKind::T3)).then(t3_result_schema),
        ..harnessmux::Profile::default()
    };
    Ok(session)
}

/// The result a t3 job's turns submit with `t3_submit_output` (DEV-877, owner 2026-11-26: "Summary only: {summary}
/// becomes the job's last message; outcomes still come from the ticket").
pub fn t3_result_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {"summary": {"type": "string", "description": "What this turn did and how it left the ticket, in a few sentences."}},
        "required": ["summary"],
        "additionalProperties": false
    })
}

/// The permission rules a session runs with (DEV-509): at workspace no `git push` and no edits outside the session's
/// directories, plus the profile's `tools` lists and `mcp.allow` servers (Claude's `mcp__<server>__*` names).
/// harnessmux can't hold Amp or T3 Code to a ban and refuses to start them with one, so they get none of lotar's own
/// (DEV-1593). `tools.disallowed` still goes to Amp, where the refusal tells its writer; a t3 job's goes into the
/// worktree's Claude settings instead (DEV-618).
fn session_rules(profile: &AgentProfileDetail) -> harnessmux::Rules {
    let runner = profile.runner.parse::<AgentRunnerKind>().ok();
    let confined =
        profile.permissions.unwrap_or_default() == AgentPermissions::Workspace && !matches!(runner, Some(AgentRunnerKind::T3 | AgentRunnerKind::Amp));
    let tools = profile.tools.as_ref();
    let servers = profile.mcp.as_ref().map(|mcp| mcp.allow.as_slice()).unwrap_or_default();
    let antigravity = runner == Some(AgentRunnerKind::Antigravity);
    harnessmux::Rules {
        deny_commands: if confined { vec!["git push".to_string()] } else { Vec::new() },
        allow_tools: tools
            .map(|tools| tools.allowed.clone())
            .unwrap_or_default()
            .into_iter()
            .chain(servers.iter().flat_map(|server| {
                let mut patterns = vec![format!("mcp__{server}__*")];
                // Antigravity flattens MCP tool names with single underscores (`mcp_<server>_<tool>`), so a
                // wildcard `mcp_<server>_*` would collide with other servers sharing a prefix (`git` vs
                // `git_remote`). Expand LoTaR's known job tools explicitly; other servers belong in `tools.allowed`.
                if antigravity && server == "lotar" {
                    patterns.extend(LOTAR_MCP_JOB_TOOLS.iter().map(|tool| format!("mcp_lotar_{tool}")));
                }
                patterns
            }))
            .collect(),
        deny_tools: tools.filter(|_| runner != Some(AgentRunnerKind::T3)).map(|tools| tools.disallowed.clone()).unwrap_or_default(),
        confine_writes: confined,
    }
}

/// The agents (runner names) installed on this machine: the CLI each harnessmux agent signs in with is on PATH.
pub fn installed_agent_clis() -> Vec<&'static str> {
    let Ok(table) = harnessmux::AgentTable::load() else {
        return Vec::new();
    };
    AgentRunnerKind::ALL
        .into_iter()
        .filter_map(harness_agent)
        .filter(|agent| {
            table.get(agent).is_ok_and(|spec| {
                let program = spec.requires.clone().or_else(|| spec.command.first().cloned()).unwrap_or_default();
                harnessmux::paths::find_program(&program, &spec.paths).is_some()
            })
        })
        .collect()
}

/// The longest prompt `LOTAR_AGENT_PROMPT` carries: Linux refuses to start a program with an environment
/// string (`NAME=value` and its NUL) over 128 KiB (MAX_ARG_STRLEN). Longer prompts are only in the file.
const MAX_ENV_PROMPT: usize = 128 * 1024 - "LOTAR_AGENT_PROMPT=".len() - 1;

/// A `command` runner's process: the profile's program and args, with the prompt, model and effort in the
/// environment. `LOTAR_AGENT_PROMPT_FILE` names `prompt_file`, which holds the prompt; `LOTAR_AGENT_PROMPT`
/// holds it too when it fits.
pub fn build_command(profile: &AgentProfileDetail, prompt: &str, prompt_file: &std::path::Path) -> LoTaRResult<RunnerCommand> {
    let program = profile
        .command
        .clone()
        .filter(|program| !program.trim().is_empty())
        .ok_or_else(|| LoTaRError::ValidationError("Command runner requires 'command' in agent profile".to_string()))?;
    let mut env = expand_env_map(&profile.env);
    env.insert("LOTAR_AGENT_PROMPT_FILE".to_string(), prompt_file.to_string_lossy().to_string());
    if prompt.len() <= MAX_ENV_PROMPT {
        env.insert("LOTAR_AGENT_PROMPT".to_string(), prompt.to_string());
    }
    if let Some(model) = profile.model.as_deref() {
        env.insert("LOTAR_AGENT_MODEL".to_string(), model.to_string());
    }
    if let Some(effort) = profile.effort.as_deref() {
        env.insert("LOTAR_AGENT_EFFORT".to_string(), effort.to_string());
    }
    Ok(RunnerCommand { program, args: profile.args.clone(), env })
}

pub fn validate_run_setting(name: &str, value: &str) -> LoTaRResult<()> {
    let valid =
        !value.is_empty() && value.len() <= 100 && !value.starts_with('-') && value.chars().all(|c| c.is_ascii_alphanumeric() || "._-:/@[]".contains(c));
    if valid { Ok(()) } else { Err(LoTaRError::ValidationError(format!("Invalid agent {name} '{value}': use letters, digits and . _ - : / @ [ ] only"))) }
}

pub fn expand_env_map(env: &BTreeMap<String, String>) -> HashMap<String, String> {
    env.iter().map(|(key, value)| (key.clone(), expand_env_value(value))).collect()
}

fn expand_env_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(stripped) = trimmed.strip_prefix("${").and_then(|v| v.strip_suffix('}')) {
        return std::env::var(stripped).unwrap_or_default();
    }
    if let Some(stripped) = trimmed.strip_prefix('$') {
        return std::env::var(stripped).unwrap_or_else(|_| trimmed.to_string());
    }
    raw.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(runner: &str) -> AgentProfileDetail {
        AgentProfileDetail { runner: runner.to_string(), ..Default::default() }
    }

    /// DEV-1268: a failure of a session whose agent runs under the wrapper names the agent's program; other
    /// sessions' failures stay as harnessmux wrote them.
    #[test]
    fn a_wrapped_sessions_failure_names_the_agents_program() {
        let (wrapper, program) = ("/opt/lotar/bin/lotar-agent-wrapper", "/opt/antigravity/bin/antigravity");
        WRAPPED.lock().unwrap().insert("lotar-1a2b3c-DEV-1-fix".into(), (format!("{wrapper}: "), format!("{program}: ")));
        let failure = format!("{wrapper}: Process exited with exit status: 3: agent broke\n\nagent broke");
        assert_eq!(naming_the_agent("lotar-1a2b3c-DEV-1-fix", &failure), format!("{program}: Process exited with exit status: 3: agent broke\n\nagent broke"));
        assert_eq!(naming_the_agent("lotar-1a2b3c-DEV-2-fix", &failure), failure);
    }

    /// DEV-1046: Antigravity sessions start one at a time on this machine; a job waiting for its turn can be
    /// cancelled, and other agents start without waiting.
    #[test]
    fn antigravity_sessions_start_one_at_a_time() {
        let queue = tempfile::tempdir().expect("tempdir");
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
        let agy = harness_agent(AgentRunnerKind::Antigravity).expect("antigravity agent");
        let first = block_on(start_turn(agy, &|| false)).expect("turn").expect("lock");
        let waited = std::cell::Cell::new(0);
        let cancelled = || {
            waited.set(waited.get() + 1);
            waited.get() > 1
        };
        assert!(matches!(block_on(start_turn(agy, &cancelled)), Err(OpenSessionError::Stopped)), "the second start waits its turn");
        assert!(block_on(start_turn("claude", &|| true)).expect("claude").is_none(), "other agents don't wait");
        drop(first);
        assert!(block_on(start_turn(agy, &|| true)).expect("turn").is_some(), "the next start gets its turn");
    }

    /// DEV-1229: a job waiting behind hung Antigravity starts fails at the start limit instead of staying `starting`.
    #[test]
    fn waiting_for_an_antigravity_start_turn_ends_at_the_limit() {
        let queue = tempfile::tempdir().expect("tempdir");
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path());
            std::env::set_var("LOTAR_AGENT_SESSION_START_TIMEOUT_SECONDS", "1");
        }
        let agy = harness_agent(AgentRunnerKind::Antigravity).expect("antigravity agent");
        let _held = block_on(start_turn(agy, &|| false)).expect("turn").expect("lock");
        let waited = std::time::Instant::now();
        let queued = block_on_within(Duration::from_secs(10), start_turn(agy, &|| false)).expect("the wait for a turn ended");
        assert!(matches!(&queued, Err(OpenSessionError::Other(msg)) if msg.contains("held its start turn for over 1s")), "{queued:?}");
        assert!(waited.elapsed() < Duration::from_secs(5));
    }

    /// DEV-1046: a start that never answers ends at the limit, or when the job is cancelled.
    #[test]
    fn a_session_start_ends_at_its_limit_or_on_cancel() {
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("LOTAR_AGENT_SESSION_START_TIMEOUT_SECONDS", "1") };
        let hung = block_on(started("claude", &|| false, std::future::pending::<Result<(), OpenSessionError>>()));
        assert!(matches!(&hung, Err(OpenSessionError::StartTimedOut(msg)) if msg.contains("did not start its session within 1s")), "{hung:?}");
        let cancelled = block_on(started("claude", &|| true, std::future::pending::<Result<(), OpenSessionError>>()));
        assert!(matches!(cancelled, Err(OpenSessionError::Stopped)));
        assert_eq!(block_on(started("claude", &|| false, async { Ok::<_, OpenSessionError>(7) })).ok(), Some(7));
    }

    /// DEV-1176: an agent that never answers its start is gone once the job stopped waiting for it, not left running.
    #[test]
    fn a_session_start_past_its_limit_ends_the_agent_process() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _sockets = crate::test_harnessmux_sockets::HarnessmuxSockets::of(&dir.path().join("harnessmux"));
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("HARNESSMUX_HOME", dir.path().join("harnessmux"));
            std::env::set_var("LOTAR_AGENT_SESSION_START_TIMEOUT_SECONDS", "1");
        }
        let pid_file = dir.path().join("agent.pid");
        let script = dir.path().join("hung-agent.sh");
        std::fs::write(&script, format!("#!/bin/sh\necho $$ > '{}'\nexec sleep 600\n", pid_file.display())).expect("script");
        let detail = AgentProfileDetail { command: Some("/bin/sh".to_string()), args: vec![script.display().to_string()], ..profile("gemini") };
        let table = with_profile_command(harnessmux::AgentTable::parse(harnessmux::agents::BUILTIN, None).expect("table"), "gemini", &detail).expect("table");
        let hung = open_session("lotar-DEV-1176-fix", "gemini", dir.path(), &table, &harnessmux::Profile::default(), Open::New, OPENER);
        assert!(matches!(&hung, Err(OpenSessionError::StartTimedOut(msg)) if msg.contains("did not start its session within 1s")), "{:?}", hung.err());
        #[cfg(unix)]
        let pid = std::fs::read_to_string(&pid_file).expect("the agent started");
        #[cfg(unix)]
        assert!(crate::services::agent_active_jobs::stops_running(&pid), "the agent process {pid} still runs after its start timed out");
    }

    const OPENER: Opener<'static> = Opener { stop: &|| false, note: &|_| {} };

    /// The agent table with `claude` run by a fake ACP agent, written to `dir`.
    fn fake_claude(dir: &std::path::Path) -> harnessmux::AgentTable {
        let script = dir.join("fake-acp.sh");
        std::fs::write(
            &script,
            r#"while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -nE 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
  case "$line" in
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true},"authMethods":[]}}\n' "$id" ;;
    *'"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fake-1"}}\n' "$id" ;;
    *) [ -n "$id" ] && printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
  esac
done
"#,
        )
        .expect("script");
        let detail = AgentProfileDetail { command: Some("/bin/sh".to_string()), args: vec![script.display().to_string()], ..profile("claude") };
        with_profile_command(harnessmux::AgentTable::parse(harnessmux::agents::BUILTIN, None).expect("table"), "claude", &detail).expect("table")
    }

    /// An agent table whose `claude` can't start until `free` exists, as at the user's process limit (DEV-2494): the
    /// text is what harnessmux and the wrapper report then.
    #[cfg(unix)]
    fn refused_claude(dir: &std::path::Path, free: &std::path::Path) -> harnessmux::AgentTable {
        let table = fake_claude(dir);
        let script = dir.join("fake-acp.sh");
        let agent = std::fs::read_to_string(&script).expect("script");
        let refusal = std::io::Error::from_raw_os_error(libc::EAGAIN);
        let tries = dir.join("tries");
        let refuse =
            format!("echo try >> '{}'\n[ -e '{}' ] || {{ echo \"could not start 'claude': {refusal}\" >&2; exit 1; }}\n", tries.display(), free.display());
        std::fs::write(&script, refuse + &agent).expect("script");
        table
    }

    #[cfg(unix)]
    fn tries(dir: &std::path::Path) -> usize {
        std::fs::read_to_string(dir.join("tries")).unwrap_or_default().lines().count()
    }

    /// DEV-2498: harnessmux's typed refusal counts whatever its text says; other failed starts don't.
    #[test]
    fn a_start_harnessmux_was_refused_is_known_by_its_type() {
        let of = |err: harnessmux::Error| OpenSessionError::of_harnessmux("s", &err);
        let refused = of(harnessmux::Error::NoFreeProcess("claude".to_string(), std::io::Error::other("refused")));
        assert!(refused.no_free_process(), "{refused:?}");
        assert_eq!((refused.to_string().as_str(), refused.provider_failure()), ("claude: refused", None));

        let missing = of(harnessmux::Error::Agent("claude: No such file or directory".to_string()));
        assert!(!missing.no_free_process() && missing.provider_failure().is_some(), "{missing:?}");
        assert!(matches!(of(harnessmux::Error::NotResumable("gone".to_string())), OpenSessionError::NotResumable(_)));
    }

    /// DEV-2494: an agent start refused at the process limit failed the job at once, though its setup waits.
    #[test]
    #[cfg(unix)]
    fn a_refused_agent_start_waits_for_a_free_process() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Short names keep the sockets in the test's folder, not in /tmp, which an agent sandbox refuses.
        let _sockets = crate::test_harnessmux_sockets::HarnessmuxSockets::of(&dir.path().join("h"));
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("HARNESSMUX_HOME", dir.path().join("h")) };
        let free = dir.path().join("free");
        let table = refused_claude(dir.path(), &free);
        let open = |open: Open, opener: Opener<'_>| open_session("s", "claude", dir.path(), &table, &harnessmux::Profile::default(), open, opener);

        // Without patience it fails at once, and the provider isn't blamed.
        let refused = open(Open::New, OPENER).expect_err("refused");
        assert!(matches!(&refused, OpenSessionError::Local(message) if message.contains("Resource temporarily unavailable")), "{refused:?}");
        assert_eq!((refused.provider_failure(), tries(dir.path())), (None, 1));

        // A wait that ended because the job was cancelled is no failure.
        let cancelled = open(Open::New, Opener { stop: &|| true, ..OPENER });
        assert!(matches!(cancelled, Err(OpenSessionError::Stopped)), "{:?}", cancelled.err());

        let before = tries(dir.path());
        let _patience = crate::utils::spawn::StartPatience::up_to(Duration::from_secs(60));
        let cancelled = open(Open::New, Opener { stop: &|| tries(dir.path()) > before, ..OPENER });
        assert!(matches!(cancelled, Err(OpenSessionError::Stopped)), "{:?}", cancelled.err());

        // The process gets free after the second refusal of this start.
        let before = tries(dir.path());
        let frees = Opener {
            stop: &|| {
                if tries(dir.path()) >= before + 2 {
                    std::fs::write(&free, "").expect("free");
                }
                false
            },
            ..OPENER
        };
        let session = open(Open::New, frees).expect("the session opens once a process is free");
        assert!(tries(dir.path()) > before + 1);
        block_on(session.close()).expect("close");
        block_on_within(Duration::from_secs(10), session.wait_finished()).expect("the session finished");
    }

    /// DEV-2494, with the system's own refusal. macOS only: Linux counts threads too.
    #[test]
    #[cfg(target_os = "macos")]
    fn an_agent_start_waits_at_the_users_process_limit() {
        fn set_process_limit(soft: libc::rlim_t) -> libc::rlim_t {
            let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            // SAFETY: both calls only use the struct above, which outlives them.
            unsafe {
                assert_eq!(libc::getrlimit(libc::RLIMIT_NPROC, &raw mut limit), 0);
                let before = std::mem::replace(&mut limit.rlim_cur, soft);
                assert_eq!(libc::setrlimit(libc::RLIMIT_NPROC, &raw const limit), 0);
                before
            }
        }
        let dir = tempfile::tempdir().expect("tempdir");
        // Short names keep the sockets in the test's folder, not in /tmp, which an agent sandbox refuses.
        let _sockets = crate::test_harnessmux_sockets::HarnessmuxSockets::of(&dir.path().join("h"));
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("HARNESSMUX_HOME", dir.path().join("h")) };
        let table = fake_claude(dir.path());
        let _patience = crate::utils::spawn::StartPatience::up_to(Duration::from_secs(60));
        let before = set_process_limit(1);
        let freed = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            set_process_limit(before);
        });
        let session = open_session("s", "claude", dir.path(), &table, &harnessmux::Profile::default(), Open::New, OPENER);
        let waited = freed.is_finished();
        freed.join().expect("limit reset");
        let session = session.expect("the session opens once a process is free");
        assert!(waited, "the limit refused no start");
        block_on(session.close()).expect("close");
    }

    /// DEV-1423: a session that ended without a job ending it (idle TTL, agent exit) leaves this process's own
    /// sessions at the next start, with its event buffer, instead of staying for the life of the server.
    #[test]
    fn a_finished_session_leaves_the_owned_sessions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _sockets = crate::test_harnessmux_sockets::HarnessmuxSockets::of(&dir.path().join("harnessmux"));
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("HARNESSMUX_HOME", dir.path().join("harnessmux")) };
        let table = fake_claude(dir.path());
        let open = |name: &str| open_session(name, "claude", dir.path(), &table, &harnessmux::Profile::default(), Open::New, OPENER).expect("session");
        let owned = || OWNED.lock().expect("owned").keys().cloned().collect::<std::collections::BTreeSet<_>>();

        let first = open("lotar-DEV-1423-first");
        block_on(first.close()).expect("close");
        block_on_within(Duration::from_secs(10), first.wait_finished()).expect("the session finished");
        assert!(finished(&first));
        drop(first);
        let second = open("lotar-DEV-1423-second");
        assert!(!finished(&second));
        assert_eq!(owned(), ["lotar-DEV-1423-second".to_string()].into(), "the finished session left, the open one stays");
        block_on(second.close()).expect("close");
    }

    /// DEV-1552: a session whose last job ended a moment ago is still held by the process that ran it until it was idle
    /// for its TTL. The next job, continuing it or starting anew under its name, waits for that and says so in its log.
    #[test]
    fn a_job_waits_until_the_sessions_last_owner_lets_go() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _sockets = crate::test_harnessmux_sockets::HarnessmuxSockets::of(&dir.path().join("harnessmux"));
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("HARNESSMUX_HOME", dir.path().join("harnessmux"));
            std::env::set_var(agent_env::TEST_SESSION_IDLE_TTL_MS, "1000");
        }
        let table = fake_claude(dir.path());
        let name = "lotar-DEV-1552-fix";
        let notes = Mutex::new(Vec::new());
        let note = |line: String| notes.lock().expect("notes").push(line);
        let open = |open: Open| {
            open_session(name, "claude", dir.path(), &table, &harnessmux::Profile::default(), open, Opener { stop: &|| false, note: &note })
                .unwrap_or_else(|err| panic!("the session opens once its owner lets go: {err}"))
        };
        // Forgotten here, the session's owner task runs on as one in another process does.
        let forget = || drop(OWNED.lock().expect("owned").remove(name));

        open(Open::New);
        assert!(notes.lock().expect("notes").is_empty(), "nobody held it");
        forget();
        open(Open::Resume);
        assert_eq!(notes.lock().expect("notes").len(), 1);
        forget();
        let last = open(Open::New);
        let notes = notes.lock().expect("notes");
        assert_eq!(notes.len(), 2);
        assert!(notes[0].contains(&format!("still held by process {}", std::process::id())), "{notes:?}");
        block_on(last.close()).expect("close");
    }

    /// DEV-1552: a job cancelled while it waits for the session's owner stops.
    #[test]
    fn a_cancelled_job_stops_waiting_for_the_sessions_owner() {
        let dir = tempfile::tempdir().expect("tempdir");
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("HARNESSMUX_HOME", dir.path().join("harnessmux")) };
        let mut record = harnessmux::SessionRecord::new("lotar-DEV-1552-review", "claude", dir.path(), harnessmux::Profile::default()).expect("record");
        record.owner_pid = Some(1);
        registry().save(&record).expect("save");
        let table = harnessmux::AgentTable::parse(harnessmux::agents::BUILTIN, None).expect("table");
        let opener = Opener { stop: &|| true, ..OPENER };
        let opened = open_session(&record.name, "claude", dir.path(), &table, &harnessmux::Profile::default(), Open::Resume, opener);
        assert!(matches!(opened, Err(OpenSessionError::Stopped)));
    }

    /// DEV-1230: an owner pid that now names a process started after the record's last write doesn't hold the session.
    #[test]
    fn a_session_owner_whose_pid_was_reused_does_not_hold_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = harnessmux::Registry::new(dir.path().to_path_buf());
        let mut record = harnessmux::SessionRecord::new("lotar-DEV-1230-fix", "claude", dir.path(), harnessmux::Profile::default()).expect("record");
        record.owner_pid = Some(1);
        registry.save(&record).expect("save");
        assert_eq!(session_owner(&registry, &record), Some(1), "an owner that started before the record's write holds it");
        let before_boot = std::time::UNIX_EPOCH + Duration::from_secs(946_684_800);
        std::fs::File::options().write(true).open(registry.record_path(&record.name)).and_then(|file| file.set_modified(before_boot)).expect("mtime");
        assert_eq!(session_owner(&registry, &record), None, "pid 1 started after the record's last write: another process");
        std::fs::remove_file(registry.record_path(&record.name)).expect("remove");
        assert_eq!(session_owner(&registry, &record), Some(1), "no write time: judged by pid");
    }

    /// DEV-1383: a session another process still owns fails the start as LoTaR's own error, which doesn't count
    /// against the provider; the agent's failures and a start timeout do.
    #[test]
    fn a_session_in_use_is_no_provider_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("HARNESSMUX_HOME", dir.path().join("harnessmux")) };
        let mut record = harnessmux::SessionRecord::new("lotar-DEV-1383-fix", "claude", dir.path(), harnessmux::Profile::default()).expect("record");
        record.owner_pid = Some(1);
        record.state = harnessmux::SessionState::Running;
        registry().save(&record).expect("save");
        let table = harnessmux::AgentTable::parse(harnessmux::agents::BUILTIN, None).expect("table");
        let Err(err) = open_session(&record.name, "claude", dir.path(), &table, &harnessmux::Profile::default(), Open::New, OPENER) else {
            panic!("the session is in use");
        };
        assert!(matches!(&err, OpenSessionError::Local(msg) if msg.contains("is in use by process 1")), "{err:?}");
        assert_eq!(err.provider_failure(), None);
        assert_eq!(OpenSessionError::Other("agent broke".into()).provider_failure(), Some("agent broke"));
        assert_eq!(OpenSessionError::StartTimedOut("no answer".into()).provider_failure(), Some("no answer"));
        assert_eq!(OpenSessionError::NotResumable("no transcript".into()).provider_failure(), None);
    }

    /// DEV-969: harnessmux's settle of a T3 Code thread has no time limit, and a job's end work waits on it.
    #[test]
    fn a_call_that_never_answers_gives_up_at_its_limit() {
        assert_eq!(block_on_within(std::time::Duration::from_millis(50), std::future::pending::<()>()), None);
        assert_eq!(block_on_within(std::time::Duration::from_secs(60), async { 7 }), Some(7));
    }

    /// DEV-966: a t3 session whose launch T3 Code refused has no thread, also
    /// with the asked-for mark harnessmux leaves on a refusal.
    #[test]
    fn a_t3_session_without_a_saved_thread_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let mut record = harnessmux::SessionRecord::new("lotar-DEV-1-fix", "t3", dir.path(), harnessmux::Profile::default()).unwrap();
        assert!(t3_session_without_thread(&record));
        record.agent_session_asked = Some("2026-12-01T16:12:21Z".to_string());
        assert!(t3_session_without_thread(&record));
        record.agent_session = Some("thread-1".to_string());
        assert!(!t3_session_without_thread(&record));
        let claude = harnessmux::SessionRecord::new("lotar-DEV-1-fix", "claude", dir.path(), harnessmux::Profile::default()).unwrap();
        assert!(!t3_session_without_thread(&claude));
    }

    #[test]
    fn run_settings_must_be_plain_names() {
        for good in ["sonnet", "gpt-5.5", "claude-opus-5-5[1m]", "us.anthropic/x:1", "xhigh"] {
            assert!(validate_run_setting("model", good).is_ok(), "{good}");
        }
        for bad in ["", "--yolo", "-m", "a b", "x\nlow", "low;rm", "a\"b", &"m".repeat(101)] {
            assert!(validate_run_setting("model", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn command_runner_gets_the_prompt_in_the_environment() {
        let mut detail = profile("command");
        detail.command = Some("my-agent".into());
        let file = std::path::Path::new("/tmp/prompt.txt");
        let cmd = build_command(&detail, "Do it", file).unwrap();
        assert_eq!(cmd.env.get("LOTAR_AGENT_PROMPT").map(String::as_str), Some("Do it"));
        assert_eq!(cmd.env.get("LOTAR_AGENT_PROMPT_FILE").map(String::as_str), Some("/tmp/prompt.txt"));
        assert!(cmd.args.is_empty());
        assert!(build_command(&profile("command"), "Do it", file).is_err());
    }

    /// DEV-542: Linux refuses an environment string over 128 KiB, so a longer prompt is only in the file.
    #[test]
    fn command_runner_leaves_a_prompt_too_long_for_the_environment_to_the_file() {
        let mut detail = profile("command");
        detail.command = Some("my-agent".into());
        let file = std::path::Path::new("/tmp/prompt.txt");
        let fits = "x".repeat(MAX_ENV_PROMPT);
        let cmd = build_command(&detail, &fits, file).unwrap();
        assert_eq!(cmd.env.get("LOTAR_AGENT_PROMPT").map(String::len), Some(MAX_ENV_PROMPT));
        let cmd = build_command(&detail, &"x".repeat(200 * 1024), file).unwrap();
        assert!(!cmd.env.contains_key("LOTAR_AGENT_PROMPT"));
        assert_eq!(cmd.env.get("LOTAR_AGENT_PROMPT_FILE").map(String::as_str), Some("/tmp/prompt.txt"));
    }

    #[test]
    fn every_runner_but_command_is_the_harnessmux_agent_of_its_name() {
        let table = harnessmux::AgentTable::parse(harnessmux::agents::BUILTIN, None).unwrap();
        for kind in AgentRunnerKind::ALL {
            match harness_agent(kind) {
                Some(agent) => assert!(table.get(agent).is_ok(), "{agent} is not a harnessmux agent"),
                None => assert_eq!(kind, AgentRunnerKind::Command),
            }
        }
    }

    #[test]
    fn agent_profiles_take_a_known_effort() {
        let mut claude = profile("claude");
        claude.command = Some("/opt/claude-agent-acp".into());
        assert!(check_agent_profile(AgentRunnerKind::Claude, &claude).is_ok());
        let mut codex = profile("codex");
        codex.effort = Some("ultra".into());
        let err = check_agent_profile(AgentRunnerKind::Codex, &codex).unwrap_err().to_string();
        assert!(err.contains("low, medium, high, xhigh, max") && err.contains("options"), "{err}");
        codex.effort = None;
        codex.options = BTreeMap::from([("reasoning_effort".to_string(), "ultra".to_string())]);
        assert!(check_agent_profile(AgentRunnerKind::Codex, &codex).is_ok());
        let mut command = profile("command");
        command.command = Some("sh".into());
        command.effort = Some("whatever".into());
        assert!(check_agent_profile(AgentRunnerKind::Command, &command).is_ok());
        command.options = BTreeMap::from([("mode".to_string(), "plan".to_string())]);
        assert!(check_agent_profile(AgentRunnerKind::Command, &command).is_err());
    }

    #[test]
    fn a_profile_command_replaces_its_agents_command_and_adapter() {
        let table = || harnessmux::AgentTable::parse(harnessmux::agents::BUILTIN, None).unwrap();
        let unchanged = with_profile_command(table(), "claude", &profile("claude")).unwrap();
        assert_eq!(unchanged.get("claude").unwrap(), table().get("claude").unwrap());

        let mut own = profile("claude");
        own.command = Some(" /opt/claude-agent-acp ".into());
        own.args = vec!["--debug".into()];
        let replaced = with_profile_command(table(), "claude", &own).unwrap();
        let claude = replaced.get("claude").unwrap();
        assert_eq!(claude.command, ["/opt/claude-agent-acp", "--debug"]);
        assert_eq!(claude.adapter, None, "a command of the profile's own runs instead of the pinned adapter");
        assert_eq!(claude.options, table().get("claude").unwrap().options);
        assert_eq!(replaced.get("codex").unwrap(), table().get("codex").unwrap(), "other agents stay");

        let mut args = profile("copilot");
        args.args = vec!["--log-level".into(), "debug".into()];
        let appended = with_profile_command(table(), "copilot", &args).unwrap();
        assert_eq!(appended.get("copilot").unwrap().command, ["copilot", "--acp", "--stdio", "--log-level", "debug"]);
    }

    #[test]
    fn a_profile_becomes_a_session_profile() {
        let mut detail = profile("claude");
        detail.model = Some("sonnet".into());
        detail.effort = Some("high".into());
        detail.permissions = Some(AgentPermissions::ReadOnly);
        detail.on_permission = Some(AgentPermissionPolicy::Ask);
        detail.max_budget_usd = Some(2.0);
        detail.options = BTreeMap::from([("reasoning_effort".to_string(), "ultra".to_string())]);
        detail.tools = Some(crate::config::types::AgentToolsConfig { allowed: vec!["Read".into()], ..Default::default() });
        detail.env = BTreeMap::from([("A".to_string(), "1".to_string())]);
        let session = session_profile(&detail, HashMap::from([("LOTAR_TICKET_ID".to_string(), "DEV-1".to_string())])).unwrap();
        assert_eq!(session.model.as_deref(), Some("sonnet"));
        assert_eq!(session.effort, Some(harnessmux::Effort::High));
        assert_eq!(session.permissions, harnessmux::Permissions::ReadOnly);
        assert_eq!(session.policy(), harnessmux::PermissionPolicy::Ask);
        assert_eq!(session.env["A"], "1");
        assert_eq!(session.env["LOTAR_TICKET_ID"], "DEV-1");
        assert_eq!(session.options["reasoning_effort"], "ultra");
        assert_eq!(session.rules.allow_tools, ["Read"]);
        assert!(session.rules.deny_commands.is_empty() && !session.rules.confine_writes, "read-only adds no workspace rules");
    }

    #[test]
    fn workspace_sessions_refuse_push_and_outside_edits_and_take_the_tool_lists() {
        let mut detail = profile("claude");
        detail.tools = Some(crate::config::types::AgentToolsConfig { allowed: vec!["Bash(cargo:*)".into()], disallowed: vec!["WebFetch".into()] });
        detail.mcp = Some(crate::config::types::AgentMcpConfig { allow: vec!["github".into()], ..Default::default() });
        let session = session_profile(&detail, HashMap::new()).unwrap();
        assert_eq!(session.rules.deny_commands, ["git push"]);
        assert!(session.rules.confine_writes);
        assert_eq!(session.rules.allow_tools, ["Bash(cargo:*)", "mcp__github__*"]);
        assert_eq!(session.rules.deny_tools, ["WebFetch"]);
        let roots = [std::path::PathBuf::from("/work/repo")];
        for line in [
            "git push",
            "git -C . push origin",
            "git -c credential.helper= push",
            "sh -c 'git push'",
            r#"git -C "/tmp/my repo" push"#,
            "echo ${unset:-$(git push)}",
        ] {
            let request = serde_json::json!({"toolCall": {"kind": "execute", "rawInput": {"command": line}}});
            assert_eq!(session.rules.decide(&request, &roots).map(|(allow, _)| allow), Some(false), "{line} is refused");
        }
        detail.permissions = Some(AgentPermissions::Full);
        let full = session_profile(&detail, HashMap::new()).unwrap();
        assert!(full.rules.deny_commands.is_empty() && !full.rules.confine_writes);

        let mut agy = profile("antigravity");
        agy.mcp = Some(crate::config::types::AgentMcpConfig { allow: vec!["lotar".into(), "git".into()], ..Default::default() });
        let agy_session = session_profile(&agy, HashMap::new()).unwrap();
        let lotar_get = serde_json::json!({"toolCall": {"kind": "other", "name": "mcp_lotar_task_get", "title": "Run mcp_lotar_task_get"}});
        assert_eq!(agy_session.rules.decide(&lotar_get, &roots).map(|(allow, _)| allow), Some(true));
        let lotar_other = serde_json::json!({"toolCall": {"kind": "other", "name": "mcp_lotar_extra_delete", "title": "Run mcp_lotar_extra_delete"}});
        assert_eq!(agy_session.rules.decide(&lotar_other, &roots), None, "lotar allow must not match another server");
        let git_remote = serde_json::json!({"toolCall": {"kind": "other", "name": "mcp_git_remote_push", "title": "Run mcp_git_remote_push"}});
        assert_eq!(agy_session.rules.decide(&git_remote, &roots), None, "mcp.allow [git] must not match server git_remote");
    }

    /// DEV-1593: harnessmux can't hold Amp or T3 Code to a ban and refuses to start them with one, so lotar sets none
    /// of its own there. A ban the profile itself writes stays, but for a t3 job's `tools.disallowed`, which lotar
    /// writes into the worktree's Claude settings.
    #[test]
    fn t3_and_amp_sessions_get_no_ban_of_lotars_own() {
        let tools = crate::config::types::AgentToolsConfig { allowed: vec!["Read".into()], disallowed: vec!["WebFetch".into()] };
        for permissions in [None, Some(AgentPermissions::Workspace), Some(AgentPermissions::Full)] {
            for tools in [None, Some(tools.clone())] {
                let rules = |runner: &str, provider: Option<&str>| {
                    let detail = AgentProfileDetail { permissions, tools: tools.clone(), provider: provider.map(str::to_string), ..profile(runner) };
                    session_profile(&detail, HashMap::new()).unwrap().rules
                };
                let allow_tools = tools.as_ref().map(|tools| tools.allowed.clone()).unwrap_or_default();
                for provider in [None, Some("claudeAgent"), Some("codex")] {
                    let expected = harnessmux::Rules { allow_tools: allow_tools.clone(), ..Default::default() };
                    assert_eq!(rules("t3", provider), expected, "{permissions:?} {provider:?}");
                }
                let deny_tools = tools.as_ref().map(|tools| tools.disallowed.clone()).unwrap_or_default();
                assert_eq!(rules("amp", None), harnessmux::Rules { allow_tools, deny_tools, ..Default::default() }, "{permissions:?}");
            }
        }
        for runner in ["t3", "amp"] {
            let detail = AgentProfileDetail { on_permission: Some(AgentPermissionPolicy::Deny), ..profile(runner) };
            assert_eq!(session_profile(&detail, HashMap::new()).unwrap().on_permission, Some(harnessmux::PermissionPolicy::Deny), "{runner}");
        }
    }

    /// DEV-1593: a t3 or amp session saved with lotar's earlier bans resumes with its job's rules, also a t3 one whose
    /// last launch made no thread. An ACP agent's keeps the rules it started with.
    #[test]
    fn a_resumed_t3_or_amp_session_drops_its_saved_bans() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _sockets = crate::test_harnessmux_sockets::HarnessmuxSockets::of(&dir.path().join("harnessmux"));
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("HARNESSMUX_HOME", dir.path().join("harnessmux")) };
        let script = dir.path().join("fake-cli.sh");
        // T3 Code lists no threads.
        std::fs::write(&script, "#!/bin/sh\necho '{\"threads\":[],\"nextCursor\":null}'\n").expect("script");
        let bans = harnessmux::Rules {
            deny_commands: vec!["git push".to_string()],
            deny_tools: vec!["WebFetch".to_string()],
            confine_writes: true,
            ..Default::default()
        };
        let asked = Some("2026-12-01T16:12:21Z");
        let cases = [("t3", Some("thread-1"), None), ("t3", None, None), ("t3", None, asked), ("amp", Some("T-1"), None), ("claude", Some("fake-1"), None)];
        for (index, (agent, thread, asked)) in cases.into_iter().enumerate() {
            let detail = AgentProfileDetail { command: Some("/bin/sh".to_string()), args: vec![script.display().to_string()], ..profile(agent) };
            let table = if agent == "claude" {
                fake_claude(dir.path())
            } else {
                with_profile_command(harnessmux::AgentTable::parse(harnessmux::agents::BUILTIN, None).expect("table"), agent, &detail).expect("table")
            };
            let job = session_profile(&detail, HashMap::new()).expect("profile");
            for open in [Open::Resume, Open::Follow] {
                let name = format!("lotar-DEV-1593-{index}-{open:?}");
                let saved = harnessmux::Profile { rules: bans.clone(), ..job.clone() };
                let mut record = harnessmux::SessionRecord::new(&name, agent, dir.path(), saved).expect("record");
                record.agent_session = thread.map(str::to_string);
                record.agent_session_asked = asked.map(str::to_string);
                record.state = harnessmux::SessionState::Idle;
                registry().save(&record).expect("save");
                let session = open_session(&name, agent, dir.path(), &table, &job, open, OPENER).unwrap_or_else(|err| panic!("{agent} {open:?}: {err}"));
                let expected = if agent == "claude" { &bans } else { &harnessmux::Rules::default() };
                assert_eq!(&registry().load(&name).expect("record").profile.rules, expected, "{agent} thread {thread:?} asked {asked:?} {open:?}");
                block_on(session.close()).expect("close");
            }
        }
    }

    #[test]
    fn sessions_are_named_after_repository_ticket_and_profile() {
        let repo = std::path::Path::new("/work/lotar");
        let prefix = session_prefix(repo, "DEV-12");
        assert!(prefix.starts_with("lotar-") && prefix.ends_with("-DEV-12"), "{prefix}");
        assert_eq!(session_name(repo, "DEV-12", Some("fix")), format!("{prefix}-fix"));
        assert_eq!(session_name(repo, "DEV-12", None), prefix);
        assert_eq!(session_name(repo, "DEV-12", Some("a b/c")), format!("{prefix}-a-b-c"));
        let other = session_name(std::path::Path::new("/elsewhere/lotar"), "DEV-12", Some("fix"));
        assert_ne!(other, session_name(repo, "DEV-12", Some("fix")), "another checkout with the same name and ticket");
        let long = session_name(std::path::Path::new(&format!("/w/{}", "r".repeat(90))), "DEV-1", Some(&"x".repeat(80)));
        assert!(harnessmux::registry::validate_name(&long).is_ok(), "{long}");
    }

    #[test]
    fn lotar_mcp_is_limited_to_the_job_tools() {
        let harnessmux::McpServer::Stdio { command, args, env } = lotar_mcp_server("/bin/lotar", std::path::Path::new("/repo/.tasks"), Some("/repo/job.json"))
        else {
            panic!("stdio server expected");
        };
        assert_eq!((command.as_str(), args.as_slice()), ("/bin/lotar", ["mcp".to_string()].as_slice()));
        assert_eq!(env["LOTAR_TASKS_DIR"], "/repo/.tasks");
        assert_eq!(env["LOTAR_JOB_IDENTITY"], "/repo/job.json");
        assert!(env["LOTAR_MCP_TOOLS"].contains("task_update") && !env["LOTAR_MCP_TOOLS"].contains("agent_"));
    }
}
