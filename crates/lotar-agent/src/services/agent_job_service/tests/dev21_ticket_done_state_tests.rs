use super::{AgentLogService, prune_job_logs, ticket_done_state};

fn write_task(root: &std::path::Path, prefix: &str, num: u32, status: &str) {
    let dir = root.join(".tasks").join(prefix);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{num}.yml")),
        format!("title: t{num}\nstatus: {status}\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ntags: []\n"),
    )
    .unwrap();
}

fn write_config(root: &std::path::Path, done: &str) {
    let tasks = root.join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), format!("issue:\n  states: [Todo, Done, Shipped]\n  done_states: [{done}]\n")).unwrap();
}

/// DEV-21 review F1: cleanup eligibility classifies against the ticket's
/// ACTUAL root policy, not the issuing workspace's policy. Destructive
// guards are elsewhere and unchanged; this covers classification only.
#[test]
fn ticket_done_state_uses_actual_ticket_root() {
    let tmp = tempfile::tempdir().unwrap();
    // Nested-workspace layout (the locator's monorepo discovery): B is a
    // separate tasks root discovered from A.
    let root_a = tmp.path().join("wsa");
    let root_b = tmp.path().join("wsa").join("wsb");
    write_config(&root_a, "Shipped");
    write_config(&root_b, "Done");
    write_task(&root_a, "PX", 1, "Done");
    write_task(&root_b, "PX", 2, "Done");

    let tasks_a = root_a.join(".tasks");
    let tasks_b = root_b.join(".tasks");

    // Issued from A: PX-1 (in A, Done non-terminal) is open; PX-2 (in
    // sibling B, Done terminal under B's policy) is done.
    assert_eq!(ticket_done_state(&tasks_a, "PX-1"), Some(false));
    assert_eq!(ticket_done_state(&tasks_a, "PX-2"), Some(true));

    // Issued from B: the local ticket still classifies under B's
    // policy. The PARENT workspace A is not discoverable from the
    // nested root (locator discovers downward only), so PX-1 stays
    // indeterminate from B — conservatively no cleanup.
    assert_eq!(ticket_done_state(&tasks_b, "PX-1"), None);
    assert_eq!(ticket_done_state(&tasks_b, "PX-2"), Some(true));

    // Unknown identity stays indeterminate (conservatively no cleanup).
    assert_eq!(ticket_done_state(&tasks_a, "PX-99"), None);
}

/// DEV-693: logs go by age, but an open ticket's jobs stay.
#[test]
fn old_job_logs_go_unless_their_ticket_is_open() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_config(root, "Done");
    write_task(root, "PX", 1, "Done");
    write_task(root, "PX", 2, "Todo");
    let tasks = root.join(".tasks");
    let logs = tasks.join("@agent-logs");
    let fifteen_days_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(15 * 86_400);
    for (job, ticket) in [("job-done", "PX-1"), ("job-open", "PX-2"), ("job-gone", "PX-99"), ("job-running", "PX-1")] {
        let header = crate::services::agent_log_service::JobLogHeader {
            job_id: job.to_string(),
            ticket_id: ticket.to_string(),
            runner: "claude".to_string(),
            created_at: "2026-11-01T00:00:00Z".to_string(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: None,
            host: Default::default(),
        };
        AgentLogService::init_log(root, logs.to_str(), header).unwrap();
        let path = logs.join(format!("{job}.jsonl"));
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(fifteen_days_ago).unwrap();
    }

    let history = crate::config::types::AgentJobHistoryConfig::default();
    prune_job_logs(&tasks, root, logs.to_str().unwrap(), &history, "job-running");

    assert!(!logs.join("job-done.jsonl").exists(), "a Done ticket's 15-day-old job goes");
    assert!(!logs.join("job-gone.jsonl").exists(), "a deleted ticket's job goes");
    assert!(logs.join("job-open.jsonl").exists(), "an open ticket's 15-day-old job stays");
    assert!(logs.join("job-running.jsonl").exists(), "a running job stays");
}

/// DEV-697: a ticket ID held by two tasks roots is indeterminate, so its
/// old job stays, also under the size guard.
#[test]
fn old_job_log_of_an_ambiguous_ticket_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let root_a = tmp.path().join("wsa");
    let root_b = root_a.join("wsb");
    write_config(&root_a, "Done");
    write_config(&root_b, "Done");
    write_task(&root_a, "PX", 1, "Done");
    write_task(&root_b, "PX", 1, "Done");
    write_task(&root_a, "PX", 2, "Done");
    let tasks = root_a.join(".tasks");
    assert!(matches!(
        crate::storage::manager::Storage::new(&tasks).resolve_task_location("PX-1"),
        Err(crate::storage::identity::TaskLookupError::Ambiguous { .. })
    ));
    let logs = tasks.join("@agent-logs");
    let fifteen_days_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(15 * 86_400);
    for (job, ticket) in [("job-ambiguous", "PX-1"), ("job-done", "PX-2")] {
        let header = crate::services::agent_log_service::JobLogHeader {
            job_id: job.to_string(),
            ticket_id: ticket.to_string(),
            runner: "claude".to_string(),
            created_at: "2026-11-01T00:00:00Z".to_string(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: None,
            host: Default::default(),
        };
        AgentLogService::init_log(&root_a, logs.to_str(), header).unwrap();
        let path = logs.join(format!("{job}.jsonl"));
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(fifteen_days_ago).unwrap();
    }

    let over_size = crate::config::types::AgentJobHistoryConfig { keep_days: 365, max_mb: 1 };
    let ambiguous_log = logs.join("job-ambiguous.jsonl");
    let mut contents = std::fs::read(&ambiguous_log).unwrap();
    contents.extend(std::iter::repeat_n(b'\n', 2 * 1024 * 1024));
    std::fs::write(&ambiguous_log, contents).unwrap();
    std::fs::File::options().write(true).open(&ambiguous_log).unwrap().set_modified(fifteen_days_ago).unwrap();
    prune_job_logs(&tasks, &root_a, logs.to_str().unwrap(), &over_size, "job-starting");
    assert!(logs.join("job-ambiguous.jsonl").exists(), "the size guard keeps an ambiguous ticket's job");

    let by_age = crate::config::types::AgentJobHistoryConfig::default();
    prune_job_logs(&tasks, &root_a, logs.to_str().unwrap(), &by_age, "job-starting");
    assert!(logs.join("job-ambiguous.jsonl").exists(), "an ambiguous ticket's 15-day-old job stays");
    assert!(!logs.join("job-done.jsonl").exists(), "a Done ticket's 15-day-old job goes");
}

/// DEV-703: an archived ticket's old log goes, also when its status is open,
/// and so does a log whose header names no ticket ID.
#[test]
fn old_job_logs_of_archived_and_malformed_tickets_go() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_config(root, "Done");
    write_task(root, "PX", 1, "Todo");
    write_task(root, "PX", 2, "Todo");
    let project = root.join(".tasks").join("PX");
    let archive = project.join("@archive");
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::rename(project.join("1.yml"), archive.join("1.yml")).unwrap();
    let tasks = root.join(".tasks");
    let logs = tasks.join("@agent-logs");
    let fifteen_days_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(15 * 86_400);
    for (job, ticket) in [("job-archived", "PX-1"), ("job-malformed", "not-a-ticket"), ("job-open", "PX-2")] {
        let header = crate::services::agent_log_service::JobLogHeader {
            job_id: job.to_string(),
            ticket_id: ticket.to_string(),
            runner: "claude".to_string(),
            created_at: "2026-11-01T00:00:00Z".to_string(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: None,
            host: Default::default(),
        };
        AgentLogService::init_log(root, logs.to_str(), header).unwrap();
        let path = logs.join(format!("{job}.jsonl"));
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(fifteen_days_ago).unwrap();
    }

    let history = crate::config::types::AgentJobHistoryConfig::default();
    prune_job_logs(&tasks, root, logs.to_str().unwrap(), &history, "none");

    assert!(!logs.join("job-archived.jsonl").exists(), "an archived ticket's 15-day-old job goes");
    assert!(!logs.join("job-malformed.jsonl").exists(), "a 15-day-old job without a valid ticket ID goes");
    assert!(logs.join("job-open.jsonl").exists(), "an open ticket's 15-day-old job stays");
}
