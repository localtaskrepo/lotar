//! Running agent jobs as `agent list-running` and the status guards see them:
//! the shared job records plus the `lotar-agent-wrapper` processes found with
//! sysinfo (DEV-279, DEV-349).

use serde::Serialize;
use sysinfo::{ProcessesToUpdate, System};

#[derive(Debug, Clone, Serialize)]
pub struct RunningAgentJob {
    /// The runner process; 0 for runners that harnessmux runs.
    pub pid: u32,
    /// The lotar process that runs the job (queue worker, server, MCP
    /// session); `None` for a bare `lotar-agent-wrapper` process.
    pub owner_pid: Option<u32>,
    pub job_id: Option<String>,
    pub ticket_id: Option<String>,
    pub runner: Option<String>,
    pub started_at: Option<String>,
    /// Since when the job has been starting its agent's session, which has not answered yet (DEV-1046).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starting_since: Option<String>,
    /// The tasks folder the job belongs to (DEV-763); `None` when unknown.
    pub tasks_dir: Option<String>,
    /// Its lotar process exited, but its T3 Code thread still runs: a
    /// worker or server takes it over (DEV-944).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub orphaned: bool,
}

impl RunningAgentJob {
    fn from_record(job: crate::services::agent_active_jobs::ActiveJob, tasks_dir: Option<String>) -> Self {
        Self {
            pid: job.child_pid,
            owner_pid: Some(job.owner_pid),
            job_id: Some(job.job_id),
            ticket_id: Some(job.ticket_id),
            runner: Some(job.runner),
            started_at: Some(job.started_at),
            starting_since: job.starting_since,
            tasks_dir,
            orphaned: false,
        }
    }

    /// Whether a status/assignee change for this job's ticket can wait for
    /// its end (DEV-320) or is part of its lifecycle. Only a
    /// lotar-agent-wrapper process without a job record can do neither.
    pub fn takes_ticket_changes(&self, tasks_dir: &std::path::Path, ticket_id: &str) -> bool {
        self.job_id
            .as_deref()
            .is_some_and(|job_id| crate::services::agent_active_jobs::find(tasks_dir, job_id).is_some() || crate::job_env::is_job_lifecycle(job_id, ticket_id))
    }
}

/// Alias-aware match between a running job's ticket and the requested one
/// (canonical or padded spelling of the same ticket).
pub fn running_job_matches(job_ticket: &str, needle: &str) -> bool {
    crate::storage::identity::aliases_match(job_ticket, needle)
}

pub fn running_job_for_ticket(tasks_dir: &std::path::Path, ticket_id: &str) -> Option<RunningAgentJob> {
    let needle = ticket_id.trim();
    if needle.is_empty() {
        return None;
    }
    list_running_jobs(Some(tasks_dir)).into_iter().find(|job| job.ticket_id.as_deref().is_some_and(|value| running_job_matches(value, needle)))
}

/// Running jobs: the shared records of this tasks directory (any process,
/// no wrapper needed; DEV-279) plus the `lotar-agent-wrapper` processes
/// running for it (DEV-349).
pub fn list_running_jobs(tasks_dir: Option<&std::path::Path>) -> Vec<RunningAgentJob> {
    let shown = tasks_dir.map(|dir| dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()).to_string_lossy().into_owned());
    let jobs = tasks_dir
        .map(crate::services::agent_active_jobs::list)
        .unwrap_or_default()
        .into_iter()
        .map(|job| RunningAgentJob::from_record(job, shown.clone()))
        .collect();
    with_wrapper_processes(jobs, tasks_dir)
}

/// [`list_running_jobs`] for `agent list-running`: also a `t3` job whose
/// process exited, as its thread still runs (DEV-944).
pub fn list_still_running_jobs(tasks_dir: &std::path::Path) -> Vec<RunningAgentJob> {
    let shown = tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf()).to_string_lossy().into_owned();
    let jobs = crate::services::agent_active_jobs::list_still_running(tasks_dir)
        .into_iter()
        .map(|(job, orphaned)| RunningAgentJob { orphaned, ..RunningAgentJob::from_record(job, Some(shown.clone())) })
        .collect();
    with_wrapper_processes(jobs, Some(tasks_dir))
}

/// Running jobs of every tasks folder on this machine (DEV-763), with
/// [`list_still_running_jobs`]'s `t3` jobs.
pub fn list_running_jobs_everywhere() -> Vec<RunningAgentJob> {
    let jobs = crate::services::agent_active_jobs::list_all_still_running()
        .into_iter()
        .map(|(tasks_dir, job, orphaned)| RunningAgentJob {
            orphaned,
            ..RunningAgentJob::from_record(job, tasks_dir.map(|dir| dir.to_string_lossy().into_owned()))
        })
        .collect();
    with_wrapper_processes(jobs, None)
}

fn with_wrapper_processes(mut jobs: Vec<RunningAgentJob>, tasks_dir: Option<&std::path::Path>) -> Vec<RunningAgentJob> {
    for wrapper in list_wrapper_processes(tasks_dir) {
        let known = wrapper.job_id.is_some() && jobs.iter().any(|job| job.job_id == wrapper.job_id);
        if !known {
            jobs.push(wrapper);
        }
    }
    jobs
}

fn list_wrapper_processes(tasks_dir: Option<&std::path::Path>) -> Vec<RunningAgentJob> {
    // sysinfo 0.40 reports when the process list cannot be read; that is
    // treated as no wrapper processes, as on unsupported platforms before.
    let Ok(mut system) = System::new() else {
        return Vec::new();
    };
    // The command line is not refreshed by default; the wrapper's job and
    // ticket ids are read from it (DEV-279).
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::nothing().with_cmd(sysinfo::UpdateKind::Always).with_exe(sysinfo::UpdateKind::OnlyIfNotSet),
    );

    system
        .processes()
        .iter()
        .filter_map(|(pid, process)| {
            if !is_wrapper_process(process) {
                return None;
            }
            if is_zombie_process(process) {
                return None;
            }
            let cmd: Vec<String> = process.cmd().iter().filter_map(|s| s.to_str().map(String::from)).collect();
            if runs_a_session_agent(&cmd) || tasks_dir.is_some_and(|dir| !wrapper_runs_in(&cmd, dir)) {
                return None;
            }
            let (job_id, ticket_id, runner) = parse_wrapper_metadata(&cmd);
            let tasks_dir = wrapper_tasks_dir(&cmd).map(|dir| dir.to_string_lossy().into_owned());
            Some(RunningAgentJob {
                pid: pid.as_u32(),
                owner_pid: None,
                job_id,
                ticket_id,
                runner,
                started_at: None,
                starting_since: None,
                tasks_dir,
                orphaned: false,
            })
        })
        .collect()
}

fn is_zombie_process(process: &sysinfo::Process) -> bool {
    // Avoid treating already-exited (zombie/defunct) processes as active jobs.
    // On macOS this often shows up as STAT=Z in ps output.
    matches!(process.status(), sysinfo::ProcessStatus::Zombie)
}

fn is_wrapper_process(process: &sysinfo::Process) -> bool {
    if let Some(name) = process.name().to_str()
        && is_wrapper_name(name)
    {
        return true;
    }
    if let Some(exe_name) = process.exe().and_then(|path| path.file_name()).and_then(|name| name.to_str())
        && is_wrapper_name(exe_name)
    {
        return true;
    }
    if let Some(cmd0) = process.cmd().first()
        && let Some(base) = std::path::Path::new(cmd0).file_name().and_then(|name| name.to_str())
        && is_wrapper_name(base)
    {
        return true;
    }
    false
}

fn is_wrapper_name(name: &str) -> bool {
    name == "lotar-agent-wrapper" || name == "lotar-agent-wrapper.exe"
}

/// Whether a wrapper runs a job of this tasks directory: another
/// worktree's wrapper for the same ticket ID is not this one's job. A
/// wrapper without `--tasks-dir` (an older lotar) is not counted; its job's
/// record is (DEV-367).
fn wrapper_runs_in(cmd: &[String], tasks_dir: &std::path::Path) -> bool {
    wrapper_tasks_dir(cmd).is_some_and(|dir| dir == tasks_dir.canonicalize().unwrap_or_else(|_| tasks_dir.to_path_buf()))
}

/// Whether a wrapper runs a session's ACP agent (`--session`, DEV-1237):
/// that agent's job has its record, and the agent may outlive the job.
fn runs_a_session_agent(cmd: &[String]) -> bool {
    cmd.iter().take_while(|arg| *arg != "--").any(|arg| arg == "--session")
}

/// The wrapper's `--tasks-dir` (before `--`), canonicalized when it
/// resolves; `None` for an older wrapper without the flag (DEV-805).
fn wrapper_tasks_dir(cmd: &[String]) -> Option<std::path::PathBuf> {
    let value = std::path::Path::new(cmd.iter().take_while(|arg| *arg != "--").skip_while(|arg| *arg != "--tasks-dir").nth(1)?);
    Some(value.canonicalize().unwrap_or_else(|_| value.to_path_buf()))
}

fn parse_wrapper_metadata(cmd: &[String]) -> (Option<String>, Option<String>, Option<String>) {
    let mut job_id = None;
    let mut ticket_id = None;
    let mut runner = None;
    let mut idx = 0;
    while idx < cmd.len() {
        let arg = &cmd[idx];
        if arg == "--" {
            break;
        }
        match arg.as_str() {
            "--job-id" => {
                job_id = cmd.get(idx + 1).cloned();
                idx += 2;
            }
            "--ticket-id" => {
                ticket_id = cmd.get(idx + 1).cloned();
                idx += 2;
            }
            "--runner" => {
                runner = cmd.get(idx + 1).cloned();
                idx += 2;
            }
            _ => {
                idx += 1;
            }
        }
    }
    (job_id, ticket_id, runner)
}

#[cfg(test)]
mod tests {
    use super::{parse_wrapper_metadata, running_job_matches, runs_a_session_agent, wrapper_runs_in, wrapper_tasks_dir};
    use std::path::Path;

    #[test]
    fn running_job_matches_accepts_padded_spellings() {
        assert!(running_job_matches("TP-1", "TP-001"));
        assert!(running_job_matches("TP-001", "TP-1"));
        assert!(!running_job_matches("TP-1", "TP-2"));
        assert!(!running_job_matches("abc", "TP-1"));
    }

    #[test]
    fn parses_wrapper_metadata() {
        let cmd = vec![
            "lotar-agent-wrapper".to_string(),
            "--job-id".to_string(),
            "job-1".to_string(),
            "--ticket-id".to_string(),
            "TEST-1".to_string(),
            "--runner".to_string(),
            "codex".to_string(),
            "--".to_string(),
            "codex".to_string(),
            "exec".to_string(),
        ];
        let (job_id, ticket_id, runner) = parse_wrapper_metadata(&cmd);
        assert_eq!(job_id.as_deref(), Some("job-1"));
        assert_eq!(ticket_id.as_deref(), Some("TEST-1"));
        assert_eq!(runner.as_deref(), Some("codex"));
    }

    #[test]
    fn wrappers_of_another_tasks_dir_are_not_counted() {
        let cmd: Vec<String> = ["lotar-agent-wrapper", "--job-id", "job-1", "--tasks-dir", "/work/a/.tasks", "--", "codex"].map(String::from).to_vec();
        assert!(wrapper_runs_in(&cmd, Path::new("/work/a/.tasks")));
        assert!(!wrapper_runs_in(&cmd, Path::new("/work/b/.tasks")));
        // A wrapper without the flag (an older lotar, such as another
        // worktree's test run) names no tasks directory and is no one's
        // job; its job's own record still counts (DEV-367).
        let legacy: Vec<String> = ["lotar-agent-wrapper", "--job-id", "job-1", "--", "codex"].map(String::from).to_vec();
        assert!(!wrapper_runs_in(&legacy, Path::new("/work/b/.tasks")));
    }

    #[test]
    fn a_session_agents_wrapper_is_no_job() {
        let session: Vec<String> = ["lotar-agent-wrapper", "--session", "lotar-DEV-1-fix", "--", "antigravity", "acp"].map(String::from).to_vec();
        assert!(runs_a_session_agent(&session));
        let job: Vec<String> = ["lotar-agent-wrapper", "--job-id", "job-1", "--", "agent", "--session", "x"].map(String::from).to_vec();
        assert!(!runs_a_session_agent(&job), "the command's own arguments after `--` don't count");
    }

    #[test]
    fn wrapper_rows_show_their_tasks_dir() {
        let cmd: Vec<String> =
            ["lotar-agent-wrapper", "--job-id", "job-1", "--tasks-dir", "/work/a/.tasks", "--", "codex", "--tasks-dir", "/x"].map(String::from).to_vec();
        assert_eq!(wrapper_tasks_dir(&cmd).as_deref(), Some(Path::new("/work/a/.tasks")));
        // An older wrapper names none (shown as `-`); the agent's own
        // arguments after `--` don't count.
        let legacy: Vec<String> = ["lotar-agent-wrapper", "--job-id", "job-1", "--", "codex", "--tasks-dir", "/x"].map(String::from).to_vec();
        assert_eq!(wrapper_tasks_dir(&legacy), None);
    }
}
