//! Fixtures for the tests of the job service and of the runners built on
//! it (crate lotar-agent-t3, DEV-1516): feature `test-support`.

pub use super::session::milestone_message;
use super::{AgentJobRecord, AgentJobState, AgentJobStatus};
use crate::services::agent_queue_service::JobScope;

/// Sets the soft limit on the user's processes and returns the one before:
/// at 1 the system refuses every start, as at the user's process limit.
#[cfg(target_os = "macos")]
pub fn set_process_limit(soft: libc::rlim_t) -> libc::rlim_t {
    // Read anew each time: macOS lowers the hard limit with the first change.
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: both calls only use the struct above, which outlives them.
    unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_NPROC, &raw mut limit), 0);
        let before = std::mem::replace(&mut limit.rlim_cur, soft);
        assert_eq!(libc::setrlimit(libc::RLIMIT_NPROC, &raw const limit), 0);
        before
    }
}

/// A running job `id` of TEST-1 in the registry's shape, with no log.
pub fn unit_job_state(id: &str) -> AgentJobState {
    let tasks_dir = std::env::temp_dir().join("dev108-no-logs").join(".tasks");
    AgentJobState {
        record: AgentJobRecord {
            id: id.to_string(),
            ticket_id: "TEST-1".to_string(),
            tasks_dir,
            workspace_root: std::env::temp_dir().join("dev108-no-logs"),
            // None keeps AgentLogService::append_event a no-op.
            agent_logs_dir: None,
            runner: "command".to_string(),
            agent_profile: None,
            status: AgentJobStatus::Running,
            created_at: crate::utils::time::now_rfc3339(),
            queued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: None,
            last_message: None,
            summary: None,
            session_id: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            usage: None,
            incomplete_token_usage: false,
            question: None,
            stalled_since: None,
            last_message_at: None,
            is_merge_job: false,
        },
        events: Vec::new(),
        next_sequence: 0,
        agent_signs: 0,
        runtime: None,
        cancellation_finalized: false,
        runner_failed: false,
        runner_errors: Vec::new(),
        worker_running: false,
        checks_since: None,
        main_head_at_start: None,
        assignee_at_start: None,
        request: None,
        unrouted_request: None,
        fallback_not_before: None,
        fallback_limited: Vec::new(),
        fallback_note: None,
        commit_retry: None,
        carried_outcome: None,
        after_limit: false,
        scope: JobScope { commits: true, ..JobScope::default() },
        antigravity_usage: None,
        handed_back: false,
        queue_entry: None,
        merge_slot_freed: false,
        checks_begun: false,
    }
}

/// TEST-1, a ticket with a title, a description and a tag.
pub fn sample_task() -> crate::api_types::TaskDTO {
    crate::api_types::TaskDTO {
        url: None,
        task_state: None,
        deleted_at: None,
        archived: false,
        moved_from: Vec::new(),
        id: "TEST-1".to_string(),
        title: "Test task".to_string(),
        status: crate::types::TaskStatus::from("Todo"),
        priority: crate::types::Priority::from("High"),
        task_type: crate::types::TaskType::from("Feature"),
        reporter: None,
        assignee: None,
        created: "now".to_string(),
        modified: "now".to_string(),
        due_date: None,
        effort: None,
        subtitle: None,
        description: Some("Do the thing".to_string()),
        tags: vec!["infra".to_string()],
        relationships: Default::default(),
        comments: vec![],
        references: vec![],
        acceptance_criteria: vec![],
        sprints: vec![],
        sprint_order: Default::default(),
        releases: Vec::new(),
        history: vec![],
        custom_fields: Default::default(),
        child_progress: None,
    }
}
