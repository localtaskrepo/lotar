use super::*;
use crate::config::AgentConfigExt;

#[test]
fn push_event_writes_the_log_only_when_flushed_after_the_lock() {
    let workspace = tempdir().expect("temp dir");
    let mut state = unit_job_state("job-dev521-log");
    state.record.workspace_root = workspace.path().to_path_buf();
    state.record.agent_logs_dir = Some("logs".to_string());
    AgentLogService::init_log(
        workspace.path(),
        Some("logs"),
        crate::services::agent_log_service::JobLogHeader {
            job_id: state.record.id.clone(),
            ticket_id: "TEST-1".to_string(),
            runner: "command".to_string(),
            created_at: time::now_rfc3339(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: None,
            host: Default::default(),
        },
    )
    .expect("init log");
    push_event(&mut state, "agent_job_started", None);
    push_event(&mut state, "agent_job_progress", Some("second".into()));
    let logged = || AgentLogService::load_events(workspace.path(), "logs", "job-dev521-log").expect("load events");
    assert!(logged().is_empty(), "no file I/O while the registry may be locked");

    flush_event_log();
    let kinds: Vec<String> = logged().into_iter().map(|entry| entry.kind).collect();
    assert_eq!(kinds, vec!["agent_job_started", "agent_job_progress"], "written in sequence order");
}

fn orphan_record(job_id: &str, agent: Option<&str>, merge: bool) -> crate::services::agent_active_jobs::ActiveJob {
    crate::services::agent_active_jobs::ActiveJob {
        job_id: job_id.to_string(),
        ticket_id: "TEST-1".to_string(),
        runner: "t3".to_string(),
        agent: agent.map(str::to_string),
        owner_pid: 0,
        owner_started: None,
        child_pid: 0,
        started_at: time::now_rfc3339(),
        session_id: Some("thread-1".to_string()),
        assignee_at_start: None,
        in_setup: false,
        request: None,
        unrouted_request: None,
        fallback_not_before: None,
        fallback_limited: Vec::new(),
        merge,
        host: Default::default(),
        provider: None,
        starting_since: None,
        child_started: None,
        check: None,
    }
}

/// DEV-1010: a running job's record keeps the quota function it was
/// classified under, so the takeover after a restart holds and retries it
/// under that function, also once the profile's `quota_function` changed.
#[test]
fn a_taken_over_job_keeps_its_quota_function_after_the_profile_changed() {
    let queue = tempdir().expect("queue dir");
    // SAFETY: test-local override of the queue directory.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
    let tasks = tempdir().expect("tasks dir");
    let request = AgentJobCreateRequest {
        ticket_id: "TEST-1".into(),
        prompt: "go".into(),
        agent: Some("research".into()),
        quota_function: Some("research".into()),
        ..Default::default()
    };
    let record = crate::services::agent_active_jobs::ActiveJob {
        request: Some(request.clone()),
        unrouted_request: Some(request),
        ..orphan_record("job-dev1010-restart", Some("research"), false)
    };
    crate::services::agent_active_jobs::register(tasks.path(), &record);

    // What the process that takes the job over reads.
    let saved = crate::services::agent_active_jobs::orphaned(tasks.path()).into_iter().find(|job| job.job_id == "job-dev1010-restart").expect("the record");
    let changed = AgentProfileDetail { runner: "claude".into(), quota_function: Some("ops".into()), ..Default::default() };
    assert_eq!(job_function(saved.request.as_ref(), &changed).as_deref(), Some("research"), "the takeover's hold scope");
    assert_eq!(saved.unrouted_request.and_then(|request| request.quota_function).as_deref(), Some("research"), "its retry on the usual route");
    assert_eq!(job_function(None, &changed).as_deref(), Some("ops"), "a record without one takes the profile's");
}

#[test]
fn a_job_whose_log_ended_is_not_taken_over() {
    let queue = tempdir().expect("queue dir");
    // SAFETY: test-local override of the queue directory.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
    let workspace = tempdir().expect("temp dir");
    let tasks_dir = workspace.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).expect("tasks dir");
    let logs_dir = tasks_dir.join(crate::services::agent_log_service::DEFAULT_LOGS_DIR).to_string_lossy().to_string();
    let job_id = "job-dev544-ended";
    AgentLogService::init_log(
        workspace.path(),
        Some(&logs_dir),
        crate::services::agent_log_service::JobLogHeader {
            job_id: job_id.to_string(),
            ticket_id: "TEST-1".to_string(),
            runner: "t3".to_string(),
            created_at: time::now_rfc3339(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: Some("agent/TEST-1".to_string()),
            model: None,
            effort: None,
            agent_profile: Some("review".to_string()),
            host: Default::default(),
        },
    )
    .expect("init log");
    let status = crate::services::agent_log_service::JobStatusLine {
        status: "completed".to_string(),
        at: time::now_rfc3339(),
        exit_code: Some(0),
        summary: Some("Review passed".to_string()),
        usage: None,
        round_kind: None,
        session_id: None,
        worktree_path: None,
        worktree_branch: None,
        ticket_commit: None,
        agent_session: None,
        resumes_at: None,
    };
    AgentLogService::write_status_with_usage(workspace.path(), Some(&logs_dir), job_id, status).expect("status line");
    crate::services::agent_active_jobs::register(&tasks_dir, &orphan_record(job_id, Some("review"), false));

    AgentJobService::recover_orphaned_jobs(&tasks_dir);

    assert!(crate::services::agent_active_jobs::orphaned(&tasks_dir).is_empty(), "the leftover record is gone");
    assert!(!JOB_REGISTRY.lock().expect("registry").jobs.contains_key(job_id), "the job doesn't run again");
    let events = AgentLogService::load_events(workspace.path(), &logs_dir, job_id).expect("events");
    assert!(events.is_empty(), "nothing is added to the ended job's log: {events:?}");
}

/// Where the process exits once it logged a job's end.
#[derive(Clone, Copy, Debug, PartialEq)]
enum EndExit {
    Never,
    BeforeRules,
    /// While the end rules are matched, before their checkpoint is saved.
    BeforeCheckpoint,
    /// Once the end rules' checkpoint is saved, after this many of their steps.
    AfterSteps(u32),
}

/// Unwinds as an exit would leave the disk: at the end's step after `steps` others.
fn exit_after_steps(steps: u32) {
    crate::services::automation_service::action_read_barrier::install(move || match steps.checked_sub(1) {
        Some(left) => exit_after_steps(left),
        None => panic!("the process exits here"),
    });
}

/// Runs `end` in a process that exits at `exit`; whether it did.
fn cut_off(exit: EndExit, end: impl FnOnce()) -> bool {
    use crate::services::automation_service::checkpoint_fault;
    exit_fault::set_before_end_rules(exit == EndExit::BeforeRules);
    checkpoint_fault::set_exits(exit == EndExit::BeforeCheckpoint);
    if let EndExit::AfterSteps(steps) = exit {
        exit_after_steps(steps);
    }
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(end));
    exit_fault::set_before_end_rules(false);
    checkpoint_fault::set_exits(false);
    ended.is_err()
}

/// DEV-2039, DEV-2045: a process that exits (an upgrade) after it logged a job's end, before or while the end rules
/// run, leaves the rest of them and the outcome recorded during the job to the next process; an end that wasn't cut
/// off runs them itself, once. A paused job's outcome is its retry's. DEV-2056: so does a process that exits while it
/// runs an end the first one left.
#[test]
fn end_rules_an_exit_cut_off_run_once_in_the_next_process() {
    use crate::services::agent_active_jobs;
    let (tmp, tasks_dir) = dev56_workspace();
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        std::env::set_var("LOTAR_AUTOMATION_STATE_DIR", tmp.path().join("state"));
    }
    let hooks =
        ["completed", "failed", "cancelled", "paused"].map(|end| format!("        job_{end}:\n          comment: {end} ${{{{agent.job_id}}}}\n")).concat();
    let assign = "    - name: Assign\n      when:\n        reporter: claude\n      on:\n        job_completed:\n          set:\n            assignee: qa\n";
    fs::write(tasks_dir.join("automation.yml"), format!("automation:\n  rules:\n    - name: End\n      cooldown: 1h\n      on:\n{hooks}{assign}"))
        .expect("rules");
    let config = crate::config::resolution::config_for_project(&tasks_dir, Some("AJB")).expect("config");
    let workspace = tasks_dir.parent().expect("workspace").to_path_buf();
    let logs_dir = tasks_dir.join(crate::services::agent_log_service::DEFAULT_LOGS_DIR).to_string_lossy().to_string();

    // The steps: an empty patch, the comment, and for claude's tickets the assignee.
    let exits = [EndExit::Never, EndExit::BeforeRules, EndExit::BeforeCheckpoint, EndExit::AfterSteps(0), EndExit::AfterSteps(1), EndExit::AfterSteps(2)];
    let mut cases: Vec<_> = ["completed", "failed", "cancelled"].into_iter().flat_map(|end| exits.map(|exit| (end, exit, "ann", Some("bob")))).collect();
    cases.extend([EndExit::Never, EndExit::BeforeRules].map(|exit| ("paused", exit, "ann", None)));
    // A hand-back to an agent as reporter gives way to the rule's assignee, also once that rule ran (DEV-528).
    cases.extend(exits.into_iter().chain([EndExit::AfterSteps(3)]).map(|exit| ("completed", exit, "claude", Some("qa"))));
    // The next process exits too, while it runs the end kept for it.
    let replays = [EndExit::BeforeCheckpoint, EndExit::AfterSteps(0), EndExit::AfterSteps(1), EndExit::AfterSteps(2)];
    let mut cases: Vec<_> = cases.into_iter().map(|case| (case, EndExit::Never)).collect();
    for replay in replays {
        cases.extend(["completed", "failed", "cancelled"].map(|end| ((end, EndExit::BeforeRules, "ann", Some("bob")), replay)));
    }
    cases.extend(replays.into_iter().chain([EndExit::AfterSteps(3)]).map(|replay| (("completed", EndExit::BeforeRules, "claude", Some("qa")), replay)));
    for (number, ((end, exit, reporter, assignee), replay)) in cases.into_iter().enumerate() {
        let case = format!("{end}, exit: {exit:?}, replay's exit: {replay:?}, reporter: {reporter}");
        let task = crate::api_types::TaskCreate { title: case.clone(), project: Some("AJB".into()), reporter: Some(reporter.into()), ..Default::default() };
        let ticket = TaskService::create(&mut Storage::new(&tasks_dir), task).expect("ticket").id;
        let job_id = format!("job-dev2039-{number}");
        let mut state = unit_job_state(&job_id);
        state.record.ticket_id = ticket.clone();
        state.record.tasks_dir = tasks_dir.clone();
        state.record.workspace_root = workspace.clone();
        state.record.agent_logs_dir = Some(logs_dir.clone());
        let header = crate::services::agent_log_service::JobLogHeader {
            job_id: job_id.clone(),
            ticket_id: ticket.clone(),
            runner: "command".to_string(),
            created_at: time::now_rfc3339(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: None,
            host: Default::default(),
        };
        AgentLogService::init_log(&workspace, Some(&logs_dir), header).expect("init log");
        JOB_REGISTRY.lock().expect("registry").jobs.insert(job_id.clone(), state);
        let record =
            agent_active_jobs::ActiveJob { ticket_id: ticket.clone(), runner: "command".into(), session_id: None, ..orphan_record(&job_id, None, false) };
        agent_active_jobs::register(&tasks_dir, &record);
        let recorded = if reporter == "claude" { "claude" } else { "bob" };
        let outcome = crate::api_types::JobOutcome { holder: job_id.clone(), assignee: Some(recorded.into()), ..Default::default() };
        agent_active_jobs::record_outcome(&tasks_dir, &outcome).expect("outcome");

        let exited = cut_off(exit, || match end {
            "completed" => finalize_job(&job_id, &ticket, Some(0), &[], &tasks_dir, &config),
            "failed" | "paused" => end_unfinished_job(&job_id, &ticket, "stalled", end == "paused", None, &tasks_dir),
            _ => {
                update_job(&job_id, |state| state.record.status = AgentJobStatus::Cancelled);
                finalize_cancelled_job(&job_id);
            }
        });
        assert_eq!(exited, matches!(exit, EndExit::BeforeCheckpoint | EndExit::AfterSteps(_)), "{case}: the exit");
        let task = || TaskService::get(&Storage::new(&tasks_dir), &ticket, None).expect("ticket");
        let ran = || task().comments.iter().filter(|comment| comment.text == format!("{end} {job_id}")).count();
        let before = usize::from(matches!(exit, EndExit::Never | EndExit::AfterSteps(2..)));
        assert_eq!(ran(), before, "{case}: before the next process");
        // Another process's look before the takeover runs only a saved checkpoint; without that look, the takeover runs it.
        if exit != EndExit::AfterSteps(1) {
            AutomationService::apply_pending_outcomes(&tasks_dir);
            assert_eq!(ran(), usize::from(!matches!(exit, EndExit::BeforeRules | EndExit::BeforeCheckpoint)), "{case}: a look without the takeover");
        }
        JOB_REGISTRY.lock().expect("registry").jobs.remove(&job_id);

        let exited = cut_off(replay, || AgentJobService::recover_orphaned_jobs(&tasks_dir));
        assert_eq!(exited, replay != EndExit::Never, "{case}: the replay's exit");
        AgentJobService::recover_orphaned_jobs(&tasks_dir);
        AgentJobService::recover_orphaned_jobs(&tasks_dir);

        assert_eq!(ran(), 1, "{case}: {:?}", task().comments);
        assert_eq!(task().assignee.as_deref(), assignee, "{case}: the recorded outcome");
        let assigned = task().history.iter().flat_map(|entry| &entry.changes).filter(|change| change.field == "assignee").count();
        assert_eq!(assigned, usize::from(assignee.is_some()), "{case}: applied once");
        assert!(agent_active_jobs::orphaned(&tasks_dir).is_empty(), "{case}: the record is gone");
        assert!(!crate::services::automation_service::holds_job_end(&tasks_dir, &job_id), "{case}: nothing is left of the end");
    }
}

/// DEV-2296: an exit between a job end's ticket change and queueing the agent it names leaves that job to the next
/// process, which queues it once with the rule's `agent` settings, also when it exits on the way itself, and not on a
/// ticket someone moved meanwhile. The same goes for the agent recorded during the job.
#[test]
fn an_agent_a_job_end_assigned_gets_its_job_from_the_next_process() {
    use crate::services::agent_active_jobs;
    use crate::services::automation_service::checkpoint_fault;
    let (tmp, tasks_dir) = dev56_workspace();
    // SAFETY: nextest runs each test in its own process.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", tmp.path().join("queue"));
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        std::env::set_var("LOTAR_AUTOMATION_STATE_DIR", tmp.path().join("state"));
    }
    let global = crate::utils::paths::global_config_path(&tasks_dir);
    let yaml = fs::read_to_string(&global).expect("config");
    fs::write(&global, format!("{yaml}agents:\n  review:\n    runner: command\n    command: \"true\"\n")).expect("profiles");
    let settings = "          agent:\n            prompt: Review ${{agent.job_id}}\n            session: continue\n";
    let rule = |name: &str, action: &str| format!("    - name: {name}\n      when:\n        reporter: {name}\n      on:\n        job_completed:\n{action}");
    let rules = [
        rule("set", &format!("          set:\n            status: InProgress\n            assignee: \"@review\"\n{settings}          comment: handed over\n")),
        rule("tell", "          tell_agent:\n            message: Look again\n            agent: review\n          comment: handed over\n"),
        rule(
            "both",
            &format!(
                "          set:\n            assignee: \"@review\"\n{settings}          tell_agent:\n            message: Look again\n          comment: handed over\n"
            ),
        ),
        "    - name: Told\n      when:\n        assignee: \"@review\"\n      on:\n        assigned:\n          comment: handed over\n".to_string(),
    ];
    fs::write(tasks_dir.join("automation.yml"), format!("automation:\n  rules:\n{}", rules.concat())).expect("rules");
    let config = crate::config::resolution::config_for_project(&tasks_dir, Some("AJB")).expect("config");
    let workspace = tasks_dir.parent().expect("workspace").to_path_buf();
    let logs_dir = tasks_dir.join(crate::services::agent_log_service::DEFAULT_LOGS_DIR).to_string_lossy().to_string();
    let init_log = |job_id: &str, ticket: &str, agent: Option<&str>| {
        let header = crate::services::agent_log_service::JobLogHeader {
            job_id: job_id.to_string(),
            ticket_id: ticket.to_string(),
            runner: "command".to_string(),
            created_at: time::now_rfc3339(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: agent.map(str::to_string),
            host: Default::default(),
        };
        AgentLogService::init_log(&workspace, Some(&logs_dir), header).expect("init log");
    };

    // Who hands the ticket over, the exits of the first and the next processes, what happens to the ticket between
    // them, and whether it has a queued job in the end.
    let mut cases = Vec::new();
    for by in ["set", "tell", "outcome"] {
        cases.extend([
            (by, vec!["assigned"], "", true),
            (by, vec!["queued"], "", true),
            (by, vec!["assigned", "assigned", "queued"], "", true),
            (by, vec!["queued"], "ran", false),
            (by, vec!["assigned"], "reassigned", false),
            (by, vec!["assigned"], "closed", false),
        ]);
    }
    // DEV-2307: the job waits for the event's other steps or rules, so an exit may come before or between them, or
    // between two starts.
    for by in ["set", "tell", "both"] {
        cases.extend([(by, vec!["step"], "", true), (by, vec!["step", "step", "queued"], "", true)]);
    }
    cases.extend([("set", vec!["step"], "reassigned", false), ("set", vec!["step"], "closed", false)]);
    cases.extend([("both", vec!["queued"], "", true), ("both", vec!["queued", "queued"], "", true)]);
    for exit in ["changed", "rule"] {
        cases.extend([("outcome", vec![exit], "", true), ("outcome", vec![exit, "assigned"], "", true)]);
        cases.extend([("outcome", vec![exit], "reassigned", false), ("outcome", vec![exit], "closed", false)]);
    }
    for (number, (by, exits, meanwhile, queued)) in cases.into_iter().enumerate() {
        let case = format!("{by}, exits: {exits:?}, meanwhile: {meanwhile:?}");
        let task = crate::api_types::TaskCreate { title: case.clone(), project: Some("AJB".into()), reporter: Some(by.into()), ..Default::default() };
        let ticket = TaskService::create(&mut Storage::new(&tasks_dir), task).expect("ticket").id;
        let job_id = format!("job-dev2296-{number}");
        let mut state = unit_job_state(&job_id);
        state.record.ticket_id = ticket.clone();
        state.record.tasks_dir = tasks_dir.clone();
        state.record.workspace_root = workspace.clone();
        state.record.agent_logs_dir = Some(logs_dir.clone());
        init_log(&job_id, &ticket, None);
        JOB_REGISTRY.lock().expect("registry").jobs.insert(job_id.clone(), state);
        let record =
            agent_active_jobs::ActiveJob { ticket_id: ticket.clone(), runner: "command".into(), session_id: None, ..orphan_record(&job_id, None, false) };
        agent_active_jobs::register(&tasks_dir, &record);
        if by == "outcome" {
            let outcome = crate::api_types::JobOutcome { holder: job_id.clone(), assignee: Some("@review".into()), ..Default::default() };
            agent_active_jobs::record_outcome(&tasks_dir, &outcome).expect("outcome");
        }
        let exits_at = |point: &'static str, work: &dyn Fn()| {
            checkpoint_fault::set_exits_at(Some(point));
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
            checkpoint_fault::set_exits_at(None);
            ended.is_err()
        };
        assert!(exits_at(exits[0], &|| finalize_job(&job_id, &ticket, Some(0), &[], &tasks_dir, &config)), "{case}: the exit");
        JOB_REGISTRY.lock().expect("registry").jobs.remove(&job_id);
        let mut pending = agent_active_jobs::pending_outcomes(&tasks_dir);
        pending.retain(|pending| pending.outcome.holder == job_id);
        assert!(pending.is_empty(), "{case}: its owner still lives");
        agent_active_jobs::orphan_pending_outcome(&tasks_dir, &job_id);

        let task = || TaskService::get(&Storage::new(&tasks_dir), &ticket, None).expect("ticket");
        // The first step of `tell` changes nothing yet: the next process runs the one that assigns.
        let early = by == "tell" && exits[0] == "step";
        assert_eq!(task().assignee.as_deref(), (!early).then_some("@review"), "{case}: the ticket has its next agent");
        let patch = |patch: crate::api_types::TaskUpdate| {
            let context = crate::services::task_service::TaskUpdateContext::automation_disabled();
            TaskService::update_with_context(&mut Storage::new(&tasks_dir), &ticket, patch, context).expect("update");
        };
        match meanwhile {
            "ran" => {
                assert!(AgentQueueService::remove(&tasks_dir, &ticket).expect("remove"), "{case}");
                init_log(&format!("{job_id}-next"), &ticket, Some("review"));
            }
            "reassigned" => patch(crate::api_types::TaskUpdate { assignee: Some("ann".into()), ..Default::default() }),
            "closed" => patch(crate::api_types::TaskUpdate { status: Some("Done".into()), ..Default::default() }),
            _ => {}
        }
        let (before, moved) = (task().status, if early { Some("@review".to_string()) } else { task().assignee });
        for exit in &exits[1..] {
            assert!(exits_at(exit, &|| AgentJobService::recover_orphaned_jobs(&tasks_dir)), "{case}: the replay's exit");
        }
        AgentJobService::recover_orphaned_jobs(&tasks_dir);
        AgentJobService::recover_orphaned_jobs(&tasks_dir);

        let entries: Vec<_> = AgentQueueService::list_pending(&tasks_dir).expect("queue").into_iter().filter(|entry| entry.ticket_id == ticket).collect();
        assert_eq!(entries.len(), usize::from(queued), "{case}: {entries:?}");
        if let Some(entry) = entries.first() {
            let (prompt, session) = match by {
                "set" => (format!("Review {job_id}"), Some(AgentSession::Continue)),
                "tell" => ("Look again".to_string(), Some(AgentSession::Continue)),
                // The settings of the rule that assigns the same agent, as for an assignment by hand.
                _ => (entry.prompt.clone(), Some(AgentSession::Continue)),
            };
            assert_eq!((entry.agent.as_str(), &entry.prompt, entry.session), ("review", &prompt, session), "{case}");
        }
        assert_eq!((task().status, task().assignee), (before, moved), "{case}: the ticket stays as it was");
        let comments = task().comments.iter().filter(|comment| comment.text == "handed over").count();
        // Someone's own change ends what the recorded one set off, unless its rules ran before the exit.
        assert_eq!(comments, usize::from(exits[0] != "changed" || meanwhile.is_empty()), "{case}: {:?}", task().comments);
        let events = AgentLogService::load_events(&workspace, &logs_dir, &job_id).expect("events");
        let said = events.iter().filter(|event| event.message.as_deref().is_some_and(|text| text.contains("queued the @review job"))).count();
        assert_eq!(said, usize::from(exits.last() != Some(&"queued") && meanwhile.is_empty() && !early), "{case}: {events:?}");
    }
}

#[test]
fn a_job_saves_its_record_before_its_start_is_logged() {
    let queue = tempdir().expect("queue dir");
    // SAFETY: test-local override of the queue directory.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
    let tasks = tempdir().expect("tasks dir");
    let mut state = unit_job_state("job-dev593-start");
    state.record.status = AgentJobStatus::Queued;

    mark_started(&mut state, tasks.path(), "TEST-1", "2026-11-15T22:00:00Z");

    assert_eq!(state.events.last().map(|event| event.kind.as_str()), Some("agent_job_started"));
    let record = crate::services::agent_active_jobs::find(tasks.path(), "job-dev593-start").expect("the record goes with the start");
    assert_eq!((record.ticket_id.as_str(), record.session_id), ("TEST-1", None), "no session before the runner starts one");
}

/// Killed after it saved its record, before the start reached the log
/// (or during its `job_started` rules): the takeover fails the job and
/// starts no session (DEV-593).
#[test]
fn a_job_killed_before_its_session_started_fails_when_taken_over() {
    let queue = tempdir().expect("queue dir");
    // SAFETY: test-local override of the queue directory.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
    let workspace = tempdir().expect("temp dir");
    let tasks_dir = workspace.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).expect("tasks dir");
    let logs_dir = tasks_dir.join(crate::services::agent_log_service::DEFAULT_LOGS_DIR).to_string_lossy().to_string();
    let job_id = "job-dev593-unstarted";
    AgentLogService::init_log(
        workspace.path(),
        Some(&logs_dir),
        crate::services::agent_log_service::JobLogHeader {
            job_id: job_id.to_string(),
            ticket_id: "TEST-1".to_string(),
            runner: "t3".to_string(),
            created_at: time::now_rfc3339(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: Some("fix".to_string()),
            host: Default::default(),
        },
    )
    .expect("init log");
    let record = crate::services::agent_active_jobs::ActiveJob { session_id: None, ..orphan_record(job_id, Some("fix"), false) };
    crate::services::agent_active_jobs::register(&tasks_dir, &record);

    AgentJobService::recover_orphaned_jobs(&tasks_dir);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while AgentJobService::get_job(job_id).is_none_or(|job| job.status == "running") {
        assert!(std::time::Instant::now() < deadline, "the taken-over job ends");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let job = AgentJobService::get_job(job_id).expect("job");
    assert_eq!(job.status, "failed", "{job:?}");
    assert!(job.orphaned_since.is_none(), "the job has a new owner");
    let events = AgentLogService::load_events(workspace.path(), &logs_dir, job_id).expect("events");
    assert!(events.iter().any(|event| event.kind == "agent_job_orphaned"), "{events:?}");
    let reason = job.summary.or(job.last_message).unwrap_or_default();
    assert!(reason.contains("exited before the job ended, before it started an agent session"), "{reason}");
}

/// A merge whose process exited while it waited for the check lock or its
/// CI run, before any session: the takeover queues it again first, paused,
/// and names its last step, up to a limit (DEV-1178).
#[test]
fn a_job_taken_over_before_its_session_runs_again_first_in_the_queue() {
    let queue = tempdir().expect("queue dir");
    // SAFETY: test-local override of the queue directory.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
    let workspace = tempdir().expect("temp dir");
    let tasks_dir = workspace.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).expect("tasks dir");
    let logs_dir = tasks_dir.join(crate::services::agent_log_service::DEFAULT_LOGS_DIR).to_string_lossy().to_string();
    let request = AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "merge".into(), agent: Some("merge".into()), ..Default::default() };
    let take_over = |job_id: &str| {
        let header = crate::services::agent_log_service::JobLogHeader {
            job_id: job_id.to_string(),
            ticket_id: "TEST-1".to_string(),
            runner: "t3".to_string(),
            created_at: time::now_rfc3339(),
            queued_at: None,
            worktree_path: None,
            worktree_branch: None,
            model: None,
            effort: None,
            agent_profile: Some("merge".to_string()),
            host: Default::default(),
        };
        AgentLogService::init_log(workspace.path(), Some(&logs_dir), header).expect("init log");
        let step = crate::services::agent_log_service::JobLogEntry {
            kind: "agent_job_progress".to_string(),
            at: time::now_rfc3339(),
            message: Some("Waiting for the machine's check lock: 7th in line".to_string()),
            sequence: Some(1),
            tool: None,
            plan: None,
            transcript: None,
            question: None,
        };
        AgentLogService::append_event(workspace.path(), Some(&logs_dir), job_id, step).expect("step");
        let record =
            crate::services::agent_active_jobs::ActiveJob { session_id: None, request: Some(request.clone()), ..orphan_record(job_id, Some("merge"), true) };
        crate::services::agent_active_jobs::register(&tasks_dir, &record);
        AgentJobService::recover_orphaned_jobs(&tasks_dir);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while AgentJobService::get_job(job_id).is_none_or(|job| job.status == "running") {
            assert!(std::time::Instant::now() < deadline, "the taken-over job ends");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let job = AgentJobService::get_job(job_id).expect("job");
        let reason = job.summary.clone().or(job.last_message.clone()).unwrap_or_default();
        (job.status, reason)
    };

    let limit = crate::services::agent_active_jobs::MAX_TAKEOVER_RERUNS;
    for run in 1..=limit {
        let (status, reason) = take_over(&format!("job-dev1178-waiting-{run}"));
        assert_eq!(status, "paused", "{reason}");
        assert!(reason.contains("before it started an agent session, at: Waiting for the machine's check lock: 7th in line"), "{reason}");
        assert!(reason.contains("runs again in a new session, first in the queue"), "{reason}");
        let pending = AgentQueueService::list_pending(&tasks_dir).expect("queue");
        assert_eq!(pending.iter().map(|entry| (entry.ticket_id.as_str(), entry.agent.as_str())).collect::<Vec<_>>(), vec![("TEST-1", "merge")]);
        AgentQueueService::remove(&tasks_dir, "TEST-1").expect("take the entry");
    }
    let (status, reason) = take_over("job-dev1178-waiting-last");
    assert_eq!(status, "failed", "the job that keeps ending its process stops: {reason}");
    assert!(reason.contains("doesn't run again by itself"), "{reason}");
    assert!(AgentQueueService::list_pending(&tasks_dir).expect("queue").is_empty());
}

/// DEV-1835: a job cut off in its worktree setup starts again as it was asked for, unless its ticket was closed,
/// deleted, unassigned or given to someone else meanwhile, or the job was cancelled.
#[test]
fn a_job_cut_off_in_its_setup_starts_again_only_while_its_ticket_wants_it() {
    use crate::services::agent_active_jobs;
    let queue = tempdir().expect("queue dir");
    // SAFETY: test-local overrides of the queue directory and its worker.
    unsafe {
        std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path());
        std::env::set_var("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    }
    let workspace = tempdir().expect("temp dir");
    let tasks_dir = workspace.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("TEST")).expect("tasks dir");
    fs::write(
        tasks_dir.join("config.yml"),
        "default:\n  project: TEST\nissue:\n  states: [Todo, Shipped]\n  done_states: [Shipped]\nagents:\n  fix:\n    runner: codex\n",
    )
    .expect("config");
    let create = |assignee: &str| {
        let task =
            crate::api_types::TaskCreate { title: "Cut off".into(), project: Some("TEST".into()), assignee: Some(assignee.into()), ..Default::default() };
        let id = TaskService::create(&mut Storage::new(&tasks_dir), task).expect("ticket").id;
        // The assignment's own job.
        let _ = AgentQueueService::remove(&tasks_dir, &id);
        id
    };
    let update = |id: &str, patch: crate::api_types::TaskUpdate| {
        TaskService::update(&mut Storage::new(&tasks_dir), id, patch).expect("update");
    };
    // Its status, its reason and the entries it left in the queue.
    let cut_off = |job_id: &str, ticket: &str, at_start: &str, meanwhile: &dyn Fn()| {
        let request = AgentJobCreateRequest {
            ticket_id: ticket.into(),
            prompt: "go".into(),
            agent: Some("fix".into()),
            session: Some(crate::config::types::AgentSession::Continue),
            ..Default::default()
        };
        let record = agent_active_jobs::ActiveJob {
            ticket_id: ticket.into(),
            runner: "codex".into(),
            session_id: None,
            in_setup: true,
            assignee_at_start: Some(at_start.into()),
            request: Some(request),
            ..orphan_record(job_id, Some("fix"), false)
        };
        agent_active_jobs::register(&tasks_dir, &record);
        meanwhile();
        AgentJobService::recover_orphaned_jobs(&tasks_dir);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !AgentJobService::job_settled(job_id) || AgentJobService::get_job(job_id).is_none_or(|job| job.status == "running") {
            assert!(std::time::Instant::now() < deadline, "the taken-over job ends");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let job = AgentJobService::get_job(job_id).expect("job");
        let pending = AgentQueueService::list_pending(&tasks_dir).expect("queue");
        let _ = AgentQueueService::remove(&tasks_dir, ticket);
        (job.status, job.summary.or(job.last_message).unwrap_or_default(), pending)
    };

    let ticket = create("@fix");
    let (status, reason, pending) = cut_off("job-dev1835-first", &ticket, "@fix", &|| {});
    assert_eq!(status, "paused", "{reason}");
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!((pending[0].agent.as_str(), pending[0].prompt.as_str()), ("fix", "go"));
    assert_eq!(pending[0].session, Some(crate::config::types::AgentSession::Continue), "no session was reached, so it still continues");
    assert!(pending[0].for_assignee, "it leaves the queue when the ticket goes to someone else while it waits");
    let (status, reason, pending) = cut_off("job-dev1835-second", &ticket, "@fix", &|| {});
    assert_eq!((status.as_str(), pending.len()), ("failed", 0), "{reason}");
    assert!(reason.contains("doesn't start again by itself"), "{reason}");

    let assign = |to: &str| crate::api_types::TaskUpdate { assignee: Some(to.into()), ..Default::default() };
    let shipped = || crate::api_types::TaskUpdate { status: Some("Shipped".into()), ..Default::default() };
    let ticket = create("@fix");
    let (status, reason, pending) = cut_off("job-dev1835-given", &ticket, "@fix", &|| update(&ticket, assign("someone")));
    assert_eq!((status.as_str(), pending.len()), ("failed", 0), "{reason}");
    assert!(reason.contains(&format!("{ticket} was assigned to someone meanwhile")), "{reason}");

    let ticket = create("@fix");
    let (status, reason, pending) = cut_off("job-dev1835-closed", &ticket, "@fix", &|| update(&ticket, shipped()));
    assert_eq!((status.as_str(), pending.len()), ("failed", 0), "{reason}");
    assert!(reason.contains(&format!("{ticket} went Shipped meanwhile")), "{reason}");

    let ticket = create("@fix");
    let (status, reason, pending) = cut_off("job-dev1835-cancelled", &ticket, "@fix", &|| {
        fs::write(agent_active_jobs::dir(&tasks_dir).join("job-dev1835-cancelled.cancel"), "").expect("cancel request");
    });
    assert_eq!((status.as_str(), pending.len()), ("cancelled", 0), "{reason}");

    // Started on purpose for a ticket someone else has, or one already done.
    let ticket = create("someone");
    update(&ticket, shipped());
    let (status, reason, pending) = cut_off("job-dev1835-on-purpose", &ticket, "someone", &|| {});
    assert_eq!((status.as_str(), pending.len()), ("paused", 1), "{reason}");
    assert!(pending[0].queued_on_done.is_some() && !pending[0].for_assignee, "{pending:?}");
}

/// The exited process held the turns it reported; the continuation's counts alone get no list price (DEV-1006).
#[test]
fn a_taken_over_job_saves_no_list_price() {
    let queue = tempdir().expect("queue dir");
    // SAFETY: test-local override of the queue directory.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
    let workspace = tempdir().expect("temp dir");
    let tasks_dir = workspace.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).expect("tasks dir");
    let job_id = "job-dev1006-taken-over";
    let record = crate::services::agent_active_jobs::ActiveJob { session_id: None, ..orphan_record(job_id, Some("fix"), false) };
    crate::services::agent_active_jobs::register(&tasks_dir, &record);

    AgentJobService::recover_orphaned_jobs(&tasks_dir);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while AgentJobService::get_job(job_id).is_none_or(|job| job.status == "running") {
        assert!(std::time::Instant::now() < deadline, "the taken-over job ends");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let mut record = job_record(job_id).expect("taken over");
    record.model = Some("opus".to_string());
    record.usage = Some(crate::api_types::AgentJobUsage {
        input_tokens: Some(10),
        cached_input_tokens: Some(2),
        cache_write_tokens: Some(3),
        output_tokens: Some(5),
        ..Default::default()
    });
    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    let rate = Some(1.0);
    config
        .agent_mut()
        .agent_model_prices
        .insert("opus".to_string(), crate::config::types::AgentModelPrice { input: rate, cache_read: rate, cache_write: rate, output: rate });
    let mut fresh = AgentJobRecord { incomplete_token_usage: false, ..record.clone() };
    fresh.price_usage(&config);
    assert!(fresh.usage.and_then(|usage| usage.list_price_cost_usd).is_some(), "the same counts in the job's own process get a price");
    record.price_usage(&config);
    assert_eq!(record.usage.and_then(|usage| usage.list_price_cost_usd), None);
}

#[test]
fn a_job_on_a_merging_ticket_is_a_merge_job_only_without_another_profile() {
    let tasks = tempdir().expect("tasks dir");
    let dir = tasks.path();
    std::fs::write(dir.join("config.yml"), "issue:\n  states: [Todo, Lands, Done]\n  merging_states: [Lands]\n").unwrap();
    // The config is the one of the tasks root that holds the ticket.
    std::fs::create_dir_all(dir.join("TEST")).unwrap();
    std::fs::write(
        dir.join("TEST/1.yml"),
        "title: t\nstatus: Lands\npriority: medium\ntype: task\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
    )
    .unwrap();
    let merging = crate::api_types::TaskDTO { status: crate::types::TaskStatus::from("Lands"), ..sample_task() };
    assert!(is_merge_job_candidate(dir, &merging, Some("merge")));
    assert!(is_merge_job_candidate(dir, &merging, None), "no profile: the status decides");
    assert!(is_merge_job_candidate(dir, &merging, Some(" ")), "a blank profile is none");
    assert!(!is_merge_job_candidate(dir, &merging, Some("fix")), "a merge's retry assigns @fix and leaves the merging status (DEV-886)");
    assert!(!is_merge_job_candidate(dir, &merging, Some("review")));
    assert!(is_merge_job_candidate(dir, &sample_task(), Some("Merge")));
    assert!(!is_merge_job_candidate(dir, &sample_task(), None));
    // No `issue.merging_states`: no status makes a merge job (DEV-1495).
    std::fs::write(dir.join("config.yml"), "issue:\n  states: [Todo, Merging, Done]\n").unwrap();
    let named = crate::api_types::TaskDTO { status: crate::types::TaskStatus::from("Merging"), ..sample_task() };
    assert!(!is_merge_job_candidate(dir, &named, None));
}

#[test]
fn a_taken_over_job_keeps_the_kind_it_started_as() {
    assert!(!takes_over_as_merge_job(&orphan_record("job-1", Some("review"), false)), "a review job stays one on a Merging ticket");
    assert!(takes_over_as_merge_job(&orphan_record("job-2", Some("fix"), true)), "a job that started on a Merging ticket");
    assert!(takes_over_as_merge_job(&orphan_record("job-3", Some("merge"), false)), "an older build's record of the merge profile");
    assert!(!takes_over_as_merge_job(&orphan_record("job-4", None, false)));
    let json = serde_json::to_string(&orphan_record("job-5", None, false)).expect("json");
    assert!(!json.contains("merge"), "a record of a job that isn't a merge job stays as older builds wrote it: {json}");
}

#[test]
fn push_event_sequence_survives_event_log_truncation() {
    let mut state = unit_job_state("job-dev108-trunc");
    let total = EVENT_LOG_LIMIT + 25;
    for idx in 0..total {
        push_event(&mut state, "agent_job_progress", Some(format!("m{idx}")));
    }

    assert_eq!(state.events.len(), EVENT_LOG_LIMIT, "snapshot is capped");
    let sequences: Vec<u64> = state.events.iter().map(|event| event.sequence).collect();
    assert!(sequences.windows(2).all(|pair| pair[0] < pair[1]), "capped snapshot stays strictly monotonic");
    assert_eq!(sequences.first(), Some(&((total - EVENT_LOG_LIMIT + 1) as u64)), "oldest entries are trimmed, not renumbered");
    assert_eq!(sequences.last(), Some(&(total as u64)));

    // Sequences are never reused after the cap: the next push continues
    // the lifetime counter instead of deriving from the vec length.
    let next = push_event(&mut state, "agent_job_progress", Some("after-cap".into()));
    assert_eq!(next.sequence, total as u64 + 1);
    assert_eq!(state.events.len(), EVENT_LOG_LIMIT);
    assert_eq!(state.events.last().map(|event| event.sequence), Some(next.sequence));
}

#[test]
fn a_held_job_past_the_event_cap_returns_its_whole_thread_with_live_sequences() {
    // DEV-518 review: a job this process holds gave only its last EVENT_LOG_LIMIT events.
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    let logs_dir = crate::services::agent_log_service::effective_logs_dir(&tasks_dir, None);
    let id = "job-dev518-held";
    let mut state = unit_job_state(id);
    state.record.tasks_dir = tasks_dir.clone();
    state.record.workspace_root = tmp.path().to_path_buf();
    state.record.agent_logs_dir = logs_dir.clone();
    // An event from before the log was opened lives only in memory, and the cap drops it.
    push_event(&mut state, "agent_job_progress", Some("before the log".into()));
    flush_event_log();
    AgentLogService::init_log(
        tmp.path(),
        logs_dir.as_deref(),
        crate::services::agent_log_service::JobLogHeader {
            job_id: id.to_string(),
            ticket_id: "TEST-1".to_string(),
            runner: "command".to_string(),
            created_at: time::now_rfc3339(),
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
    let total = EVENT_LOG_LIMIT + 50;
    for index in 1..total {
        push_event(&mut state, "agent_job_message", Some(format!("m{index}")));
    }
    flush_event_log();
    assert_eq!(state.events.len(), EVENT_LOG_LIMIT);
    JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);

    let thread = AgentJobService::job_with_events_in(&tasks_dir, id).map(|(_, events)| events);
    let full = AgentJobService::full_thread_in(&tasks_dir, id);
    JOB_REGISTRY.lock().unwrap().jobs.remove(id);

    let thread = thread.unwrap();
    assert_eq!(thread.iter().map(|event| event.sequence).collect::<Vec<_>>(), (2..=total as u64).collect::<Vec<_>>());
    assert_eq!(thread[0].message.as_deref(), Some("m1"), "the oldest logged events are back");
    assert_eq!(full.len(), total - 1);
}

#[cfg(unix)]
#[test]
fn output_left_in_the_pipe_at_exit_is_read_however_slow_its_lines_are() {
    let (reader, mut writer) = std::io::pipe().unwrap();
    for index in 0..20 {
        writeln!(writer, "line-{index}").unwrap();
    }
    drop(writer);
    let exited = AtomicBool::new(true);
    let mut lines = Vec::new();
    // Each line takes longer than the whole drain limit (DEV-358).
    let result = read_job_output(reader, &exited, Duration::from_millis(1), |line| {
        thread::sleep(Duration::from_millis(5));
        lines.push(line.trim_end().to_string());
    });
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(lines.len(), 20);
    assert_eq!(lines.last().map(String::as_str), Some("line-19"));
}

/// A pipe a descendant never lets run dry: a real writer thread can be
/// descheduled for longer than the drain limit under load (DEV-559).
struct NeverDryPipe;

impl Read for NeverDryPipe {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let line = b"still-running\n";
        let count = line.len().min(buffer.len());
        buffer[..count].copy_from_slice(&line[..count]);
        Ok(count)
    }
}

impl JobOutputPipe for NeverDryPipe {
    fn output_ready(&self) -> std::io::Result<bool> {
        Ok(true)
    }

    fn output_available(&self) -> std::io::Result<usize> {
        Ok(0)
    }
}

#[test]
fn output_after_exit_is_limited() {
    let exited = AtomicBool::new(true);
    let started = Instant::now();
    let result = read_job_output(NeverDryPipe, &exited, Duration::from_millis(50), |_| thread::sleep(Duration::from_millis(1)));
    assert_eq!(result.map_err(|error| error.kind()), Err(std::io::ErrorKind::TimedOut));
    assert!(started.elapsed() >= Duration::from_millis(50));
}

#[test]
fn a_streamed_reply_splits_at_paragraphs_outside_code_blocks() {
    let mut reply = ReplyStream::default();
    assert_eq!(reply.push("First "), None);
    assert_eq!(reply.push("part.\n\n```sh\nls\n\n"), Some("First part.".to_string()));
    assert_eq!(reply.push("pwd\n```\n\nLast"), Some("```sh\nls\n\npwd\n```".to_string()));
    assert_eq!(reply.flush(), Some("Last".to_string()));
    assert!(reply.streamed);
}

#[test]
fn a_job_costs_what_the_session_total_grew_by() {
    let usage = |cost: f64| harnessmux::Event {
        v: 1,
        ts: String::new(),
        session: "s".to_string(),
        project: None,
        seq: 1,
        turn: None,
        body: harnessmux::EventBody::Usage(harnessmux::Usage { cost_usd: Some(cost), ..Default::default() }),
        raw: None,
    };
    let mut meter = CostMeter::after(&[usage(1.0)]);
    meter.report(1.5);
    assert_eq!((meter.job, meter.turn), (0.5, Some(0.5)));
    // The agent process started again: its total starts over.
    meter.report(0.25);
    assert_eq!(meter.job, 0.75);
}

/// DEV-1362: the job says when the agent reported its last message; a stall
/// or takeover note, a thought or a tool's completion doesn't move that time.
#[test]
fn a_job_records_when_it_reported_its_last_message() {
    let mut state = unit_job_state("job-dev1362-activity");
    assert_eq!(state.record.to_dto().last_message_at, None);
    let progress = push_event(&mut state, "agent_job_progress", Some("Reading".into()));
    std::thread::sleep(std::time::Duration::from_millis(5));
    push_event(&mut state, "agent_job_stalled", Some("no output for 600 s".into()));
    push_event(&mut state, "agent_job_orphaned", None);
    push_event(&mut state, "agent_job_thought", Some("Thinking".into()));
    let done = crate::api_types::AgentJobTool { id: "t1".into(), title: "Read".into(), status: "completed".into(), ..Default::default() };
    record_tool(&mut state, done);
    assert_eq!(state.record.to_dto().last_message_at, Some(progress.at));
    let failed = crate::api_types::AgentJobTool { id: "t2".into(), title: "Run".into(), status: "failed".into(), ..Default::default() };
    let failed = record_tool(&mut state, failed);
    assert_eq!(state.record.to_dto().last_message_at, Some(failed.at));
}

#[test]
fn record_and_emit_carries_exact_pushed_sequence_and_at() {
    static SSE_TEST_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let job_id = format!("job-dev108-sse-{}-{}", std::process::id(), SSE_TEST_COUNTER.fetch_add(1, Ordering::SeqCst));
    let mut state = unit_job_state(&job_id);
    let rx = crate::api_events::subscribe();

    let first = record_and_emit(&mut state, "agent_job_progress", Some("same".into()));
    let second = record_and_emit(&mut state, "agent_job_progress", Some("same".into()));
    // Log-only kinds consume sequence numbers but are never emitted.
    push_event(&mut state, "agent_job_raw", Some("raw line".into()));
    push_event(&mut state, "agent_job_init", None);
    push_event(&mut state, "agent_job_result", None);

    let mut sse = Vec::new();
    while let Ok(event) = rx.recv_timeout(Duration::from_millis(150)) {
        if event.data.get("id").and_then(|id| id.as_str()) == Some(job_id.as_str()) {
            sse.push(event);
        }
    }

    assert_eq!(sse.len(), 2, "only the emitted pair reaches SSE");
    for (received, pushed) in sse.iter().zip([&first, &second]) {
        assert_eq!(received.kind, "agent_job_progress");
        assert_eq!(received.data.get("sequence"), Some(&serde_json::json!(pushed.sequence)));
        assert_eq!(received.data.get("at"), Some(&serde_json::json!(pushed.at)));
        assert_eq!(received.data.get("message"), Some(&serde_json::json!("same")));
    }
    assert_eq!(sse[0].data.get("sequence"), Some(&serde_json::json!(1)));

    // REST snapshot parity: the emitted entries are byte-identical members
    // of the stored log, and push-only kinds hold their own sequences.
    assert_eq!(
        state.events.iter().map(|event| (event.kind.as_str(), event.sequence)).collect::<Vec<_>>(),
        vec![("agent_job_progress", 1), ("agent_job_progress", 2), ("agent_job_raw", 3), ("agent_job_init", 4), ("agent_job_result", 5),]
    );
}

#[test]
fn padded_job_start_registers_canonical_and_holds_back_canonical_updates() {
    let (_tmp, tasks_dir) = dev56_workspace();
    // SAFETY: test-local override of the queue directory (nextest runs
    // each test in its own process).
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", _tmp.path().join("queue")) };

    // Padded alias start registers the CANONICAL ticket (queue mode via
    // max_parallel_jobs: 0 keeps the job pending, so no runner spawns).
    let job = AgentJobService::start_job_with_tasks_dir(dev56_job_request("AJB-001"), &tasks_dir).unwrap();
    assert_eq!(job.ticket_id, "AJB-1", "record carries canonical id");
    assert!(AgentJobService::has_active_job("AJB-1"), "canonical lookup must see the padded-start registration");

    // Duplicate alias jobs are refused.
    let err = AgentJobService::start_job_with_tasks_dir(dev56_job_request("AJB-1"), &tasks_dir).unwrap_err();
    assert_eq!(err.to_string(), "Validation error: Ticket 'AJB-1' already has an active job");
    assert!(matches!(&err, LoTaRError::TicketBusy(busy) if busy.held_by.is_none()), "{err:?}");

    // While it is only queued it holds nothing, unless it goes on with a
    // paused job (DEV-1648, DEV-604).
    assert_eq!(AgentJobService::started_job_id("AJB-1"), None);
    JOB_REGISTRY.lock().unwrap().jobs.get_mut(&job.id).unwrap().after_limit = true;
    assert_eq!(AgentJobService::started_job_id("AJB-1").as_ref(), Some(&job.id));
    assert!(AgentJobService::waiting_jobs_on(&tasks_dir, "AJB-1").is_empty(), "no change drops a paused job's retry");
    {
        let mut registry = JOB_REGISTRY.lock().unwrap();
        registry.jobs.get_mut(&job.id).unwrap().after_limit = false;
        registry.pending_queue.clear();
    }

    // Once it started, canonical and padded status/assignee updates from
    // unrelated callers don't touch the ticket; they become the job's outcome (DEV-320).
    let mut storage = Storage::new(&tasks_dir);
    for (id, status) in [("AJB-1", "InProgress"), ("AJB-001", "Done")] {
        let receipt = crate::services::task_service::TaskService::update_with_receipt(
            &mut storage,
            id,
            crate::api_types::TaskUpdate { status: Some(status.to_string()), ..Default::default() },
            crate::services::task_service::TaskUpdateContext::default(),
        )
        .unwrap();
        assert!(!receipt.changed, "update via {id} must wait for the job");
        assert_eq!(receipt.dto.status.as_str(), "Todo");
        let deferred = receipt.deferred.expect("recorded as the outcome");
        assert_eq!(deferred.holder, job.id);
        assert_eq!(deferred.status.as_deref(), Some(status));
    }
    let recorded = crate::services::agent_active_jobs::peek_outcome(&tasks_dir, &job.id).unwrap();
    assert_eq!(recorded.status.as_deref(), Some("Done"), "the last change wins");
}

#[test]
fn job_start_refuses_cross_root_ticket_before_registration() {
    let (_tmp, tasks_dir) = dev56_workspace();
    // Sibling workspace holding the target ticket.
    let workspace = tasks_dir.parent().unwrap().to_path_buf();
    let sibling = workspace.join("sibling").join(".tasks");
    std::fs::create_dir_all(sibling.join("AJB2")).unwrap();
    std::fs::write(sibling.join("AJB2").join("1.yml"), "title: elsewhere\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n")
        .unwrap();

    let err = AgentJobService::start_job_with_tasks_dir(dev56_job_request("AJB2-1"), &tasks_dir).unwrap_err();
    assert!(err.to_string().contains("cannot be managed from"), "{err}");
    assert!(!AgentJobService::has_active_job("AJB2-1"), "no registration side effect on refusal");
}

#[test]
fn resolve_profile_uses_agent_map() {
    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    config.agent_mut().agent_profiles.insert("codex-default".to_string(), AgentProfileConfig::Runner("codex".to_string()).to_detail());
    let req = AgentJobCreateRequest {
        ticket_id: "TEST-1".to_string(),
        prompt: "hello".to_string(),
        runner: None,
        agent: Some("codex-default".to_string()),
        ..Default::default()
    };
    let profile = resolve_profile(&config, &req).unwrap();
    assert_eq!(profile.runner, "codex");
}

/// A runner whose threads run on, which takes a usage fallback and names
/// providers as T3 Code does, as crate lotar-agent-t3's.
struct ProviderInstances;

impl RunnerBackend for ProviderInstances {
    fn runs_on(&self) -> bool {
        true
    }

    fn takes_usage_fallback(&self) -> bool {
        true
    }

    fn provider_instance(&self, providers: &crate::services::provider_registry::ProviderRegistry, provider: String) -> String {
        providers.t3_instance(provider)
    }
}

/// DEV-966: T3 Code knows Claude only as `claudeAgent`, so a t3 job's
/// `--provider claude` (and a fallback's) launches there; other runners
/// keep the name.
#[test]
fn a_t3_jobs_claude_provider_is_t3s_claude_agent() {
    register_runner_backend(AgentRunnerKind::T3, &ProviderInstances);
    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    let mut t3 = AgentProfileConfig::Runner("t3".to_string()).to_detail();
    t3.provider = Some("codex".to_string());
    t3.usage_fallback = Some(AgentUsageFallbacks::One(AgentUsageFallback { provider: "Claude".to_string(), model: "claude-opus-5-5".to_string() }));
    config.agent_mut().agent_profiles.insert("fix".to_string(), t3);
    config.agent_mut().agent_profiles.insert("headless".to_string(), AgentProfileConfig::Runner("claude".to_string()).to_detail());
    let req = |agent: &str, provider: Option<&str>| AgentJobCreateRequest {
        ticket_id: "TEST-1".to_string(),
        prompt: "hello".to_string(),
        agent: Some(agent.to_string()),
        provider: provider.map(str::to_string),
        ..Default::default()
    };
    let profile = resolve_profile(&config, &req("fix", Some("claude"))).unwrap();
    assert_eq!(profile.provider.as_deref(), Some("claudeAgent"));
    assert_eq!(profile.usage_fallback.map(|fallback| fallback.entries()[0].provider.clone()).as_deref(), Some("claudeAgent"));
    assert_eq!(resolve_profile(&config, &req("fix", None)).unwrap().provider.as_deref(), Some("codex"));
    // A headless runner is its own provider (DEV-986): no `claudeAgent`.
    let headless = resolve_profile(&config, &req("headless", Some("claude"))).unwrap();
    assert_eq!(
        (
            headless.runner.as_str(),
            headless.provider.as_deref(),
            job_provider(&crate::services::provider_registry::ProviderRegistry::builtin(), &headless).as_str()
        ),
        ("claude", None, "claude")
    );
}

/// DEV-986: a headless profile's usage fallback names another
/// headless runner; the job runs there with that runner's own agent, not
/// the profile's command, args and options. Any headless runner, also
/// antigravity, as the profile's or an entry's (DEV-1085).
#[test]
fn a_headless_usage_fallback_switches_the_runner() {
    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    let mut detail = AgentProfileConfig::Runner("codex".to_string()).to_detail();
    detail.model = Some("gpt-6.2-sol".to_string());
    detail.command = Some("/opt/my-codex-acp".to_string());
    detail.args = vec!["--sandbox".to_string()];
    detail.options.insert("reasoning_effort".to_string(), "ultra".to_string());
    detail.usage_fallback = Some(AgentUsageFallbacks::One(AgentUsageFallback { provider: "claudeAgent".to_string(), model: "opus".to_string() }));
    config.agent_mut().agent_profiles.insert("review-after-claude".to_string(), detail.clone());
    let mut req = AgentJobCreateRequest {
        ticket_id: "TEST-1".to_string(),
        prompt: "hello".to_string(),
        agent: Some("review-after-claude".to_string()),
        ..Default::default()
    };
    let regular = resolve_profile(&config, &req).unwrap();
    assert_eq!((regular.runner.as_str(), regular.command.as_deref()), ("codex", Some("/opt/my-codex-acp")));

    AgentJobService::apply_fallback_request(&mut req, &detail.usage_fallback.as_ref().unwrap().entries()[0]);
    let profile = resolve_profile(&config, &req).unwrap();
    assert_eq!((profile.runner.as_str(), profile.provider.as_deref(), profile.model.as_deref()), ("claude", None, Some("opus")));
    assert_eq!(profile.session, Some(AgentSession::Fresh));
    assert_eq!((profile.command.as_deref(), profile.args.len(), profile.options.len()), (None, 0, 0), "codex's own program stays with codex");

    // Naming its own runner as the provider keeps the profile as it is.
    req.provider = Some("codex".to_string());
    let own = resolve_profile(&config, &req).unwrap();
    assert_eq!((own.runner.as_str(), own.provider.as_deref(), own.command.as_deref()), ("codex", None, Some("/opt/my-codex-acp")));

    // Antigravity, as an entry of a list and as the profile's runner.
    let mut listed = detail.clone();
    listed.usage_fallback = Some(AgentUsageFallbacks::List(vec![
        AgentUsageFallback { provider: "antigravity".to_string(), model: "gemini-4-neon".to_string() },
        AgentUsageFallback { provider: "claude".to_string(), model: "opus".to_string() },
    ]));
    config.agent_mut().agent_profiles.insert("review-after-claude".to_string(), listed.clone());
    let mut req = AgentJobCreateRequest {
        ticket_id: "TEST-1".to_string(),
        prompt: "hello".to_string(),
        agent: Some("review-after-claude".to_string()),
        ..Default::default()
    };
    assert!(resolve_profile(&config, &req).is_ok());
    let mut on_agy = req.clone();
    AgentJobService::apply_fallback_request(&mut on_agy, &listed.usage_fallback.as_ref().unwrap().entries()[0]);
    let profile = resolve_profile(&config, &on_agy).unwrap();
    assert_eq!(
        (profile.runner.as_str(), profile.model.as_deref(), job_provider(&crate::services::provider_registry::ProviderRegistry::builtin(), &profile).as_str()),
        ("antigravity", Some("gemini-4-neon"), "antigravity")
    );
    let mut agy = AgentProfileConfig::Runner("antigravity".to_string()).to_detail();
    agy.usage_fallback = Some(AgentUsageFallbacks::One(AgentUsageFallback { provider: "codex".to_string(), model: "gpt-6.2-sol".to_string() }));
    config.agent_mut().agent_profiles.insert("review-gemini".to_string(), agy);
    req.agent = Some("review-gemini".to_string());
    assert!(resolve_profile(&config, &req).is_ok(), "an antigravity profile takes a usage fallback");
    req.agent = Some("review-after-claude".to_string());

    let mut wrong = detail.clone();
    wrong.usage_fallback = Some(AgentUsageFallbacks::One(AgentUsageFallback { provider: "anthropic".to_string(), model: "pro".to_string() }));
    config.agent_mut().agent_profiles.insert("review-after-claude".to_string(), wrong);
    assert!(resolve_profile(&config, &req).is_err(), "a headless entry names a runner");
    let mut empty = detail.clone();
    empty.usage_fallback = Some(AgentUsageFallbacks::List(Vec::new()));
    config.agent_mut().agent_profiles.insert("review-after-claude".to_string(), empty);
    assert!(resolve_profile(&config, &req).is_err(), "an empty list");
    let mut command = AgentProfileConfig::Runner("command".to_string()).to_detail();
    command.usage_fallback = detail.usage_fallback;
    config.agent_mut().agent_profiles.insert("review-after-claude".to_string(), command);
    assert!(resolve_profile(&config, &req).is_err());
}

/// DEV-512: a profile's command and args reach its harnessmux agent
/// instead of being refused (DEV-503).
#[test]
fn agent_profiles_with_a_command_are_accepted() {
    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    let mut detail = AgentProfileConfig::Runner("claude".to_string()).to_detail();
    detail.args = vec!["--verbose".to_string()];
    config.agent_mut().agent_profiles.insert("pinned".to_string(), detail);
    let req = AgentJobCreateRequest { ticket_id: "TEST-1".to_string(), prompt: "hello".to_string(), agent: Some("pinned".to_string()), ..Default::default() };
    let profile = resolve_profile(&config, &req).unwrap();
    assert_eq!(profile.args, ["--verbose"]);
}

/// DEV-619: a run's thread_name (a rule's) wins over the profile's; an empty one keeps the profile's.
#[test]
fn a_runs_thread_name_wins_over_the_profiles() {
    let mut config = ResolvedConfig::from_global(GlobalConfig::default());
    let mut detail = AgentProfileConfig::Runner("t3".to_string()).to_detail();
    detail.thread_name = Some("${{ticket.id}} fix".to_string());
    config.agent_mut().agent_profiles.insert("fix".to_string(), detail);
    let req = |thread_name: &str| AgentJobCreateRequest {
        ticket_id: "TEST-1".to_string(),
        prompt: "hello".to_string(),
        agent: Some("fix".to_string()),
        thread_name: Some(thread_name.to_string()),
        ..Default::default()
    };
    assert_eq!(resolve_profile(&config, &req("${{ticket.id}} merge")).unwrap().thread_name.as_deref(), Some("${{ticket.id}} merge"));
    assert_eq!(resolve_profile(&config, &req("  ")).unwrap().thread_name.as_deref(), Some("${{ticket.id}} fix"));
}

/// A queue directory of the test's own, for the job records it writes.
fn own_queue_dir() -> tempfile::TempDir {
    let queue = tempfile::tempdir().unwrap();
    // SAFETY: nextest runs each test in a process of its own.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", queue.path()) };
    queue
}

/// DEV-1079: a merge job that waits for its CI run frees the merge slot,
/// so the next merge starts and checks at once; after its run it takes
/// the slot back only while no other merge job of its repository holds it, so
/// they land one at a time. This tasks folder's repository can't be determined.
#[test]
fn a_merge_waiting_on_ci_frees_the_merge_slot_and_lands_after_the_other() {
    let _queue = own_queue_dir();
    let merge = |id: &str| {
        let mut state = unit_job_state(id);
        state.record.is_merge_job = true;
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);
    };
    let tasks_dir = unit_job_state("dev1079-first").record.tasks_dir;
    let busy = || has_active_merge_job(&JOB_REGISTRY.lock().unwrap(), &tasks_dir);

    merge("dev1079-first");
    assert!(busy(), "a merge holds the slot while it rebases");
    free_merge_slot("dev1079-first");
    assert!(!busy(), "the next merge starts while the first waits on CI");
    merge("dev1079-second");
    assert!(take_merge_slot_back("dev1079-first").is_err(), "the second rebases and pushes: the first waits to land");
    free_merge_slot("dev1079-second");
    assert!(take_merge_slot_back("dev1079-first").is_ok(), "both wait on CI: the first takes the slot back");
    assert!(busy());
    assert!(take_merge_slot_back("dev1079-second").is_err(), "the first lands or hands off first");
    JOB_REGISTRY.lock().unwrap().jobs.get_mut("dev1079-first").unwrap().record.status = AgentJobStatus::Completed;
    assert!(take_merge_slot_back("dev1079-second").is_ok());
}

/// DEV-1671: each repository has a merge slot of its own. Its tasks folders
/// and linked worktrees share it, and a tasks folder whose repository can't
/// be determined shares every slot.
#[test]
fn merges_of_different_repositories_hold_separate_slots() {
    let _queue = own_queue_dir();
    let temp = tempfile::tempdir().unwrap();
    let folder = |path: &str| {
        let dir = temp.path().join(path);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    };
    let one_git = folder("one/.git/worktrees/linked");
    std::fs::write(one_git.join("commondir"), "../..\n").unwrap();
    folder("two/.git");
    let (one, nested, two) = (folder("one/.tasks"), folder("one/packages/app/.tasks"), folder("two/.tasks"));
    let (linked, unknown) = (folder("linked/.tasks"), folder("plain/.tasks"));
    std::fs::write(temp.path().join("linked/.git"), format!("gitdir: {}\n", one_git.display())).unwrap();
    let merge = |id: &str, ticket: &str, tasks_dir: &std::path::Path| {
        let mut state = unit_job_state(id);
        state.record.is_merge_job = true;
        state.record.ticket_id = ticket.to_string();
        state.record.tasks_dir = tasks_dir.to_path_buf();
        state.merge_slot_freed = true;
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);
    };
    let held_for = |tasks_dir: &std::path::Path| dispatched_merge(&JOB_REGISTRY.lock().unwrap(), tasks_dir).map(|record| record.ticket_id.clone());

    merge("dev1671-one", "ONE-1", &one);
    merge("dev1671-nested", "APP-1", &nested);
    merge("dev1671-linked", "ONE-2", &linked);
    merge("dev1671-two", "TWO-1", &two);
    merge("dev1671-unknown", "ANY-1", &unknown);

    assert_eq!(take_merge_slot_back("dev1671-one"), Ok(()));
    for same in [&one, &nested, &linked, &unknown] {
        assert_eq!(held_for(same).as_deref(), Some("ONE-1"), "{}", same.display());
    }
    assert_eq!(held_for(&two), None, "another repository's merge starts");
    assert_eq!(take_merge_slot_back("dev1671-nested"), Err(Some("ONE-1".to_string())), "another tasks folder of the repository");
    assert_eq!(take_merge_slot_back("dev1671-linked"), Err(Some("ONE-1".to_string())), "a linked worktree of the repository");
    assert_eq!(take_merge_slot_back("dev1671-two"), Ok(()), "another repository's merge lands");

    JOB_REGISTRY.lock().unwrap().jobs.get_mut("dev1671-one").unwrap().record.status = AgentJobStatus::Completed;
    assert_eq!(take_merge_slot_back("dev1671-unknown"), Err(Some("TWO-1".to_string())), "an undetermined repository waits for every merge");
    JOB_REGISTRY.lock().unwrap().jobs.get_mut("dev1671-two").unwrap().record.status = AgentJobStatus::Completed;
    assert_eq!(take_merge_slot_back("dev1671-unknown"), Ok(()));
    assert_eq!(take_merge_slot_back("dev1671-linked"), Err(Some("ANY-1".to_string())), "and every merge waits for it");
}

/// DEV-2205: `lotar serve` and the queue worker run merges side by side, so
/// the merge slot is one for all lotar processes on the machine: a merge of
/// another process holds it, and this process's merges show theirs.
#[cfg(unix)]
#[test]
fn a_merge_of_another_lotar_process_holds_the_merge_slot() {
    let _queue = own_queue_dir();
    let temp = tempfile::tempdir().unwrap();
    let folder = |path: &str| {
        let dir = temp.path().join(path);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    };
    folder("one/.git");
    folder("two/.git");
    let (one, nested, two, unknown) = (folder("one/.tasks"), folder("one/packages/app/.tasks"), folder("two/.tasks"), folder("plain/.tasks"));
    let merge = |id: &str, ticket: &str, tasks_dir: &std::path::Path| {
        let mut state = unit_job_state(id);
        state.record.is_merge_job = true;
        state.record.ticket_id = ticket.to_string();
        state.record.tasks_dir = tasks_dir.to_path_buf();
        state.merge_slot_freed = true;
        JOB_REGISTRY.lock().unwrap().jobs.insert(id.to_string(), state);
    };
    merge("dev2205-nested", "APP-1", &nested);
    merge("dev2205-two", "TWO-1", &two);
    let release = other_process_merge(&one, "dev2205-one", "ONE-1");

    assert_eq!(take_merge_slot_back("dev2205-nested"), Err(Some("ONE-1".to_string())), "its agent resolves a conflict in the other process");
    assert_eq!(take_merge_slot_back("dev2205-two"), Ok(()), "another repository's merge lands");
    assert_eq!(merge_slot_holder(&JOB_REGISTRY.lock().unwrap(), &unknown).as_deref(), Some("TWO-1"), "only this process's merges hold an unknown repository's");

    release();
    assert_eq!(take_merge_slot_back("dev2205-nested"), Ok(()));
    let held =
        |tasks_dir: &std::path::Path| crate::services::agent_active_jobs::merge_slots(tasks_dir).into_iter().map(|slot| slot.ticket_id).collect::<Vec<_>>();
    assert_eq!(held(&one), ["APP-1", "TWO-1"], "the other processes see this one's merges");
    free_merge_slot("dev2205-nested");
    assert_eq!(held(&one), ["TWO-1"], "not while it waits on CI");
}

/// A merge job of another live process, the test's parent, that holds its
/// repository's merge slot; the returned call frees it.
#[cfg(unix)]
fn other_process_merge(tasks_dir: &std::path::Path, job_id: &str, ticket: &str) -> impl Fn() + use<> {
    use crate::services::agent_active_jobs;
    agent_active_jobs::mark_merge_slot(tasks_dir, job_id, ticket);
    let slot = agent_active_jobs::merge_slots(tasks_dir).into_iter().find(|slot| slot.job_id == job_id).unwrap();
    let other = agent_active_jobs::MergeSlot { owner_pid: std::os::unix::process::parent_id(), owner_started: None, ..slot };
    let queue = crate::services::agent_queue_service::queue_dir();
    let hash = crate::services::agent_queue_service::queue_hash(&crate::services::agent_queue_service::canonical_tasks_dir(tasks_dir));
    std::fs::write(queue.join(format!("active-{hash}/{job_id}.mergeslot")), serde_json::to_string(&other).unwrap()).unwrap();
    let (tasks_dir, job_id) = (tasks_dir.to_path_buf(), job_id.to_string());
    move || agent_active_jobs::clear_merge_slot(&tasks_dir, &job_id)
}
