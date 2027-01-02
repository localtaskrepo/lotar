//! The identity of an agent job (DEV-2516): a secret made when the job
//! starts and gone when it ends. The job's lotar commands and MCP server
//! find it by themselves and send it with their writes, so lotar knows the
//! job whatever name the caller gives.
//!
//! lotar keeps only the secret's hash, in `identities/<job>.json` beside the
//! queue, and there, in `<job>.filed`, which tickets the job filed. The
//! secret itself is in the job's file, readable by this user only: in the
//! Git folder of the job's worktree, which a sandboxed agent can read, else
//! beside the record. `LOTAR_JOB_IDENTITY` names that file; the secret is in
//! no variable, prompt or log. A T3 Code thread gets no variables, so its
//! commands look in the worktree they run in.

use crate::config::types::AgentConfigExt;
use crate::job_env::job_var;
use crate::utils::job_identity::{self, JobCaller, JobLimits};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Names the job's file in the environment of its agent.
pub const IDENTITY_VAR: &str = "LOTAR_JOB_IDENTITY";
/// The job's file in the Git folder of its worktree.
const WORKTREE_FILE: &str = "lotar-job-identity.json";
/// The key a person's terminal shows the instance.
const PERSON_KEY: &str = "person.key";

/// Who the job is, in its record and in its own file.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Job {
    job: String,
    ticket: String,
    tasks_dir: PathBuf,
    /// The folders its instance serves: its identity holds for these.
    folders: Vec<PathBuf>,
    /// The name its writes carry; none for a program without one of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Record {
    #[serde(flatten)]
    who: Job,
    hash: String,
    file: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct JobFile {
    #[serde(flatten)]
    who: Job,
    token: String,
    /// The running instance, for an agent that can't read its record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

/// What the caller's process carries for its writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub token: String,
    pub url: Option<String>,
}

/// A job about to start.
pub struct Start<'a> {
    pub job: &'a str,
    pub ticket: &'a str,
    pub tasks_dir: &'a Path,
    pub agent: Option<&'a str>,
    pub profile: Option<&'a str>,
    pub worktree: Option<&'a Path>,
}

fn records() -> PathBuf {
    crate::services::agent_queue_service::queue_dir().join("identities")
}

fn canonical(path: &Path) -> PathBuf {
    crate::services::agent_queue_service::canonical_tasks_dir(path)
}

fn record_path(job: &str) -> Option<PathBuf> {
    let name = !job.is_empty() && !job.starts_with('.') && job.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    name.then(|| records().join(format!("{job}.json")))
}

/// The folder where lotar notes the tickets the job filed (DEV-2598).
fn filed_path(job: &str) -> Option<PathBuf> {
    record_path(job).map(|record| record.with_extension("filed"))
}

/// A job starts on `ticket`: the jobs that filed it may no longer correct it.
pub(crate) fn end_corrections(tasks_dir: &Path, ticket: &str) -> std::io::Result<()> {
    // A job that ends meanwhile takes its folder along.
    let gone = |err: std::io::Error| if err.kind() == ErrorKind::NotFound { Ok(()) } else { Err(err) };
    let folders = match std::fs::read_dir(records()) {
        Ok(folders) => folders,
        Err(err) => return gone(err),
    };
    for entry in folders {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "filed") {
            job_identity::mark_started(&path, tasks_dir, ticket).or_else(gone)?;
        }
    }
    Ok(())
}

fn secret() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| std::io::Error::other(err.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// A job's secret: the random part, then its ticket in hex. Once the job is
/// over its record is gone, and this tells whose limits refuse it (DEV-2520).
fn job_secret(ticket: &str) -> std::io::Result<String> {
    let ticket: String = ticket.bytes().map(|byte| format!("{byte:02x}")).collect();
    Ok(secret()? + &ticket)
}

/// The ticket [`job_secret`] put into `secret`; unproven, so only for what
/// an ended job may not do. Empty for a secret without one.
fn ticket_in(secret: &str) -> String {
    let hex = secret.as_bytes().get(64..).unwrap_or_default();
    let bytes: Option<Vec<u8>> = hex.chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect();
    bytes.and_then(|bytes| String::from_utf8(bytes).ok()).unwrap_or_default()
}

/// Write a file only this user can read, whole or not at all.
fn write_private(path: &Path, text: &[u8]) -> std::io::Result<()> {
    let part = path.with_extension(format!("{}.part", std::process::id()));
    let _ = std::fs::remove_file(&part);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    std::io::Write::write_all(&mut options.open(&part)?, text)?;
    std::fs::rename(&part, path)
}

fn worktree_file(dir: &Path) -> Option<PathBuf> {
    let entry = dir.ancestors().map(|dir| dir.join(".git")).find(|entry| entry.exists())?;
    let (own, common) = crate::utils::git::metadata_dirs(&entry)?;
    // The main checkout is nobody's worktree.
    (own != common).then(|| own.join(WORKTREE_FILE))
}

/// Give the job its identity; the file its commands find it in. A job that
/// is taken over gets a new one, and the former secret stops working.
pub fn issue(start: &Start<'_>) -> std::io::Result<PathBuf> {
    let record = record_path(start.job).ok_or_else(|| std::io::Error::other(format!("Invalid job id '{}'", start.job)))?;
    std::fs::create_dir_all(records())?;
    let tasks_dir = canonical(start.tasks_dir);
    end_corrections(&tasks_dir, start.ticket)?;
    let folders = crate::services::instance::worker_folders(start.tasks_dir).iter().map(|dir| canonical(dir)).collect();
    // The same file for every job of the ticket: an agent whose session a
    // later job goes on with keeps the variable it started with.
    let shared = || records().join(format!("ticket-{}.key", &blake3::hash(format!("{}\n{}", tasks_dir.display(), start.ticket).as_bytes()).to_hex()[..32]));
    let file = start.worktree.and_then(worktree_file).unwrap_or_else(shared);
    let who = Job {
        job: start.job.to_string(),
        ticket: start.ticket.to_string(),
        tasks_dir,
        folders,
        agent: start.agent.map(str::trim).filter(|name| !name.is_empty()).map(str::to_string),
        profile: start.profile.map(str::to_string),
    };
    let secret = job_secret(start.ticket)?;
    let own = Record { who: who.clone(), hash: blake3::hash(secret.as_bytes()).to_hex().to_string(), file: file.clone() };
    write_private(&record, &serde_json::to_vec(&own)?)?;
    let url = crate::services::instance::served_url(start.tasks_dir);
    write_private(&file, &serde_json::to_vec(&JobFile { who, token: format!("{}.{secret}", start.job), url })?)?;
    Ok(file)
}

/// The job is over: its identity names nobody any more.
pub fn revoke(job: &str) {
    let Some(path) = record_path(job) else { return };
    if let Ok(record) = read::<Record>(&path) {
        // The ticket's next job may have written its own there.
        if read::<JobFile>(&record.file).is_ok_and(|file| file.who.job == job) {
            let _ = std::fs::remove_file(&record.file);
        }
    }
    let _ = std::fs::remove_file(path);
    if let Some(filed) = filed_path(job) {
        let _ = std::fs::remove_dir_all(filed);
    }
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> std::io::Result<T> {
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

/// The limits the job's project sets for its profile.
fn limits(tasks_dir: &Path, ticket: &str, profile: Option<&str>) -> Option<JobLimits> {
    let project = crate::storage::identity::TaskId::parse(ticket).ok().map(|id| id.project);
    let config = crate::config::resolution::config_for_project(tasks_dir, project.as_deref()).ok()?;
    config.agent().agent_job_limits.for_profile(profile.unwrap_or_default())
}

fn caller(who: Job, verified: bool) -> JobCaller {
    let limits = limits(&who.tasks_dir, &who.ticket, who.profile.as_deref());
    // Under limits every write needs a name; without them a program that
    // has none stays the user, as before.
    let agent = who.agent.or_else(|| who.profile.filter(|_| limits.is_some())).unwrap_or_default();
    let filed = filed_path(&who.job).filter(|_| verified);
    JobCaller { job: who.job, ticket: who.ticket, tasks_dir: who.tasks_dir, agent, verified, ended: false, own_process: false, filed, limits }
}

/// An ended job; the limits of `ticket`'s project refuse its writes.
fn over(tasks_dir: &Path, job: Option<String>, ticket: &str) -> JobCaller {
    JobCaller { job: job.unwrap_or_default(), tasks_dir: tasks_dir.to_path_buf(), ended: true, limits: limits(tasks_dir, ticket, None), ..JobCaller::default() }
}

/// The job a token names; one that is over, or a wrong secret, names an ended job.
pub fn verify(token: &str, tasks_dir: &Path) -> JobCaller {
    // A job's id has dots of its own.
    let (job, secret) = token.trim().rsplit_once('.').unwrap_or((token.trim(), ""));
    // Before the id names a file or is shown.
    let Some(path) = record_path(job) else { return over(tasks_dir, None, &ticket_in(secret)) };
    match read::<Record>(&path) {
        // blake3's own comparison takes the same time for every hash.
        Ok(record) if blake3::Hash::from_hex(&record.hash).is_ok_and(|hash| hash == blake3::hash(secret.as_bytes())) => caller(record.who, true),
        _ => over(tasks_dir, Some(job.to_string()), &ticket_in(secret)),
    }
}

/// The job file this process should have, when it runs in an agent job.
fn job_file(tasks_dir: &Path) -> Option<PathBuf> {
    // A rule's `run` command is lotar's own work, not the agent's.
    if job_var("LOTAR_AUTOMATION_EVENT").is_some() {
        return None;
    }
    if let Some(path) = std::env::var_os(IDENTITY_VAR).filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let thread = job_var("T3CODE_THREAD_ID");
    if thread.is_none() && job_var("LOTAR_AGENT_JOB_ID").is_none() {
        return None;
    }
    let thread_of = |tasks_dir: &Path, job: &str| crate::services::agent_job_service::AgentJobService::job_thread(tasks_dir, job);
    let in_worktree = std::env::current_dir().ok().and_then(|dir| worktree_file(&dir));
    if let Some(path) = in_worktree
        && let Ok(file) = read::<JobFile>(&path)
    {
        // Another thread opened in the same worktree is not the job.
        let other = thread.as_ref().is_some_and(|thread| thread_of(&file.who.tasks_dir, &file.who.job).is_some_and(|own| own != *thread));
        return (!other).then_some(path);
    }
    // A thread in the main checkout: its job's record names the file.
    let thread = thread?;
    let running = crate::services::agent_active_jobs::list(tasks_dir).into_iter().find(|job| thread_of(tasks_dir, &job.job_id).as_ref() == Some(&thread))?;
    read::<Record>(&record_path(&running.job_id)?).ok().map(|record| record.file)
}

fn holds_for(who: &Job, tasks_dir: &Path) -> bool {
    let target = canonical(tasks_dir);
    who.tasks_dir == target || who.folders.contains(&target)
}

/// What this process's writes to `tasks_dir` carry, when it runs in an agent job.
pub fn credentials(tasks_dir: &Path) -> Option<Credentials> {
    let file: JobFile = read(&job_file(tasks_dir)?).ok()?;
    holds_for(&file.who, tasks_dir).then_some(Credentials { token: file.token, url: file.url })
}

/// The agent job this process writes to `tasks_dir` for. A folder of
/// another instance, such as a test's own, isn't the job's concern.
pub fn from_process(tasks_dir: &Path) -> Option<JobCaller> {
    let path = job_file(tasks_dir)?;
    let file: JobFile = match read(&path) {
        Ok(file) => file,
        // The job ended and took its file along.
        Err(err) if err.kind() == ErrorKind::NotFound => {
            let own = job_var("LOTAR_TASKS_DIR").is_none_or(|dir| canonical(Path::new(&dir)) == canonical(tasks_dir));
            return own.then(|| over(tasks_dir, job_var("LOTAR_AGENT_JOB_ID"), &job_var("LOTAR_TICKET_ID").unwrap_or_default()));
        }
        Err(_) => return None,
    };
    if !holds_for(&file.who, tasks_dir) {
        return None;
    }
    let record = record_path(&file.who.job)?;
    match std::fs::metadata(&record) {
        // A sandboxed agent can't read lotar's records: its own file says
        // who it is, which proves nothing but keeps its name and limits.
        Err(err) if err.kind() != ErrorKind::NotFound => Some(caller(file.who, false)),
        Ok(_) if read::<Record>(&record).is_err_and(|err| err.kind() == ErrorKind::PermissionDenied) => Some(caller(file.who, false)),
        _ => Some(verify(&file.token, tasks_dir)),
    }
}

/// Holds the caller, and the name of its job, until it drops.
#[must_use = "the caller holds only while the guard lives"]
pub struct CallerGuard {
    _job: Option<job_identity::Guard>,
    _name: Option<crate::utils::identity::CallerGuard>,
}

/// This thread's writes come from `job`, under its name.
pub fn act_as(job: Option<JobCaller>) -> CallerGuard {
    let name = job.as_ref().filter(|job| !job.ended && !job.agent.is_empty()).map(|job| crate::utils::identity::act_as_caller(Some(&job.agent)));
    CallerGuard { _job: job.map(job_identity::act_as_job), _name: name }
}

/// This thread's writes to `tasks_dir` come from whoever started the
/// process: its agent job, else, with `may_be_person`, the trusted service
/// that ran the command or the person who typed it at a terminal.
pub fn act_as_process(tasks_dir: &Path, may_be_person: bool) -> CallerGuard {
    let job = from_process(tasks_dir);
    if job.is_none() && may_be_person {
        let service = crate::services::trusted_services::from_process(tasks_dir).map(job_identity::act_as_service);
        if let Some(guard) = service.or_else(|| at_terminal().then(job_identity::act_as_person)) {
            return CallerGuard { _job: Some(guard), _name: None };
        }
    }
    act_as(job.map(|job| JobCaller { own_process: true, ..job }))
}

/// The key that shows the instance that a person's terminal sent a write;
/// made at first use. A program of the same user can read it too.
pub fn person_key() -> Option<String> {
    let path = records().join(PERSON_KEY);
    let stored = || std::fs::read_to_string(&path).ok().map(|key| key.trim().to_string()).filter(|key| key.len() == 64);
    stored().or_else(|| {
        std::fs::create_dir_all(records()).ok()?;
        write_private(&path, secret().ok()?.as_bytes()).ok()?;
        stored()
    })
}

/// Whether `key` is [`person_key`].
pub fn is_person_key(key: &str) -> bool {
    person_key().is_some_and(|own| blake3::hash(own.as_bytes()) == blake3::hash(key.trim().as_bytes()))
}

/// Whether an agent, or a job of one, started this process.
pub(crate) fn in_agent_shell() -> bool {
    crate::services::agent_queue_service::in_agent_session() || std::env::var_os("LOTAR_AGENT_JOB_ID").is_some()
}

/// Whether a person types this command: at a terminal, and in no agent's shell.
pub fn at_terminal() -> bool {
    use std::io::IsTerminal;
    let named = std::env::var_os(crate::services::agent_job_service::backend::REPORTER_VAR).is_some();
    !named && !in_agent_shell() && std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

#[cfg(test)]
#[path = "job_identity_tests.rs"]
mod tests;
