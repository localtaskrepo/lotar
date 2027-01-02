//! The variables an agent job's processes carry, and what they tell the
//! task hooks (DEV-1209): whether a write is part of a job's lifecycle,
//! and which job posts a comment.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

/// The variables an agent job's processes carry (DEV-320, DEV-525, DEV-531):
/// its id, its ticket and, in an automation `run` command, the event; a `t3`
/// job's agent only its T3 Code thread (DEV-1356).
pub const JOB_VARS: [&str; 4] = ["LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT", "T3CODE_THREAD_ID"];

/// What a rule's `run` command and a job's agent get about their ticket,
/// event and job, besides the folders. What outlives them (the queue worker)
/// or is work of its own (a merge's push) runs without (DEV-2594).
pub(crate) const RUN_VARS: [&str; 14] = [
    "LOTAR_AUTOMATION_EVENT",
    "LOTAR_TICKET_ID",
    "LOTAR_TICKET_PROJECT",
    "LOTAR_TICKET_STATUS",
    "LOTAR_TICKET_PRIORITY",
    "LOTAR_TICKET_TYPE",
    "LOTAR_TICKET_TITLE",
    "LOTAR_TICKET_ASSIGNEE",
    "LOTAR_TICKET_REPORTER",
    "LOTAR_AGENT_JOB_ID",
    "LOTAR_AGENT_RUNNER",
    "LOTAR_AGENT_PROFILE",
    "LOTAR_AGENT_WORKTREE_PATH",
    "LOTAR_AGENT_WORKTREE_BRANCH",
];

/// Start `cmd` without [`RUN_VARS`].
pub(crate) fn clear_run_vars(cmd: &mut std::process::Command) {
    for name in RUN_VARS {
        cmd.env_remove(name);
    }
}

thread_local! {
    static CALLER_JOB: RefCell<Option<HashMap<String, String>>> = const { RefCell::new(None) };
}

/// While alive, this thread reads the agent-job variables of the process
/// that sent the request, not its own: a write the CLI or MCP sends to the
/// running instance stays part of its job's lifecycle (DEV-1030).
pub struct CallerJobGuard {
    previous: Option<HashMap<String, String>>,
}

impl Drop for CallerJobGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        CALLER_JOB.with(|job| job.replace(previous));
    }
}

/// Read [`JOB_VARS`] from `vars` on this thread until the guard drops; a
/// variable `vars` leaves out is unset.
pub fn act_in_caller_job(vars: HashMap<String, String>) -> CallerJobGuard {
    CallerJobGuard { previous: CALLER_JOB.with(|job| job.replace(Some(vars))) }
}

/// One of [`JOB_VARS`], trimmed and not empty: the caller's while
/// [`act_in_caller_job`] holds, else this process's environment.
pub fn job_var(name: &str) -> Option<String> {
    let value = CALLER_JOB.with(|job| job.borrow().as_ref().map(|vars| vars.get(name).cloned())).unwrap_or_else(|| std::env::var(name).ok());
    value.map(|value| value.trim().to_string()).filter(|value| !value.is_empty())
}

/// Whether this process, or the CLI or MCP process whose write the
/// instance handles (DEV-1030), is part of the job's lifecycle: an
/// automation `run` command started for that job carries its id and
/// ticket in `LOTAR_AGENT_JOB_ID` and `LOTAR_TICKET_ID`, and its event in
/// `LOTAR_AUTOMATION_EVENT`. The job's agent carries the first two but
/// no event (DEV-531), and T3 threads none, so their changes become the
/// job's outcome.
pub fn is_job_lifecycle(job_id: &str, ticket: &str) -> bool {
    // Canonical alias comparison: padded aliases of the ticket match;
    // unparseable values never do.
    job_var("LOTAR_AUTOMATION_EVENT").is_some()
        && job_var("LOTAR_AGENT_JOB_ID").is_some_and(|env_job| env_job == job_id)
        && job_var("LOTAR_TICKET_ID").is_some_and(|id| crate::storage::identity::aliases_match(&id, ticket))
}

/// The job whose agent posts a comment on `ticket` (DEV-1356): the agent of
/// a harnessmux or command job carries `LOTAR_AGENT_JOB_ID` and
/// `LOTAR_TICKET_ID` with an empty `LOTAR_AUTOMATION_EVENT`; a `t3` job's
/// agent carries only its T3 Code thread (`T3CODE_THREAD_ID`), which names
/// the ticket's running job (`running`) when that job runs in the thread. A
/// rule's `run` command (an event) and other processes post no job's comment.
pub(crate) fn posting_job(tasks_dir: &Path, ticket: &str, running: impl FnOnce() -> Option<String>) -> Option<String> {
    if job_var("LOTAR_AUTOMATION_EVENT").is_some() {
        return None;
    }
    if let Some(job) = job_var("LOTAR_AGENT_JOB_ID") {
        return job_var("LOTAR_TICKET_ID").is_some_and(|id| crate::storage::identity::aliases_match(&id, ticket)).then_some(job);
    }
    let thread = job_var("T3CODE_THREAD_ID")?;
    let job = running()?;
    (crate::services::agent_job_service::AgentJobService::job_thread(tasks_dir, &job).as_deref() == Some(thread.as_str())).then_some(job)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_caller_job_replaces_the_process_job_until_its_guard_drops() {
        let outside = super::job_var("LOTAR_AGENT_JOB_ID");
        {
            let _job = super::act_in_caller_job(std::collections::HashMap::from([("LOTAR_AGENT_JOB_ID".to_string(), " job-1 ".to_string())]));
            assert_eq!(super::job_var("LOTAR_AGENT_JOB_ID").as_deref(), Some("job-1"));
            assert_eq!(super::job_var("LOTAR_TICKET_ID"), None, "a variable the caller left out is unset");
            {
                let _none = super::act_in_caller_job(std::collections::HashMap::new());
                assert_eq!(super::job_var("LOTAR_AGENT_JOB_ID"), None);
            }
            assert_eq!(super::job_var("LOTAR_AGENT_JOB_ID").as_deref(), Some("job-1"));
        }
        assert_eq!(super::job_var("LOTAR_AGENT_JOB_ID"), outside);
    }

    #[test]
    fn only_a_run_command_of_the_job_on_its_ticket_is_its_lifecycle() {
        let vars = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        {
            let _run =
                super::act_in_caller_job(vars(&[("LOTAR_AGENT_JOB_ID", "job-1"), ("LOTAR_TICKET_ID", "TP-001"), ("LOTAR_AUTOMATION_EVENT", "job_completed")]));
            assert!(super::is_job_lifecycle("job-1", "TP-1"), "a padded alias of the ticket matches");
            assert!(!super::is_job_lifecycle("job-2", "TP-1"));
            assert!(!super::is_job_lifecycle("job-1", "TP-2"));
        }
        let _agent = super::act_in_caller_job(vars(&[("LOTAR_AGENT_JOB_ID", "job-1"), ("LOTAR_TICKET_ID", "TP-1")]));
        assert!(!super::is_job_lifecycle("job-1", "TP-1"), "the job's agent carries no event: its changes become the outcome");
    }
}
