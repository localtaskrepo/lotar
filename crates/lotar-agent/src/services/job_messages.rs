//! Messages to a running agent job from outside it: a finding that joins
//! the bundle a fix job works on (DEV-864). Findings themselves stay with
//! the task services above (DEV-1214).

use crate::services::agent_active_jobs::{self, ActiveJob};
use std::path::Path;

/// The running job on `ticket_id` that can get a message: a session
/// runner's fix job, not a merge, and not the job asking (it files a
/// finding to leave it).
pub fn job_taking_messages(tasks_dir: &Path, ticket_id: &str) -> Option<ActiveJob> {
    agent_active_jobs::for_ticket(tasks_dir, ticket_id).filter(takes_messages)
}

/// Tell `job` that a finding joined ticket `id` while it works on it;
/// `section` is the finding's part of the ticket's description. `false`
/// when the job doesn't take the message.
pub fn tell_joined_finding(job: &ActiveJob, id: &str, section: &str) -> bool {
    let message = format!(
        "A new finding joined {id} while you work on it: its section below is in the ticket's description now. Fix it in this job too, \
         the way the section says; the merge runs the finding check for every key of the bundle.\n\n{section}"
    );
    crate::services::agent_job_service::tell_running_job(job, &message)
}

fn takes_messages(job: &ActiveJob) -> bool {
    let own = crate::job_env::job_var("LOTAR_AGENT_JOB_ID").is_some_and(|id| id == job.job_id);
    !job.merge && !own && (job.owner_pid == std::process::id() || job.session_id.is_some())
}
