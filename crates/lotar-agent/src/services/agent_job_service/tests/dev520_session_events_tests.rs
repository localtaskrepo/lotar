use super::{CostMeter, RunEnd, SessionEvents, TurnControl, TurnSettings, drive_turns, is_agent_sign};
use crate::errors::AgentResult;
use harnessmux::{Event, EventBody, StopReason, Usage};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

struct Idle;

impl TurnControl for Idle {
    fn name(&self) -> &str {
        "s"
    }

    fn cancel(&self) {}

    fn idle(&self) -> bool {
        true
    }
}

fn delta(seq: u64, turn: u64) -> Event {
    event(seq, turn, EventBody::MessageDelta { text: format!("chunk {seq}") })
}

fn event(seq: u64, turn: u64, body: EventBody) -> Event {
    Event { v: harnessmux::event::EVENT_VERSION, ts: String::new(), session: "s".into(), project: None, seq, turn: Some(turn), body, raw: None }
}

/// Opens `log`, then turn 1 ends with `end` at seq 100 and turn 2 sends 1400 more events (each
/// written to `written` first) into harnessmux's 1024-event channel before the job reads one, and the session
/// ends: the channel has dropped turn 1's end, the log has it.
fn lagged(end: EventBody, log: AgentResult<PathBuf>, written: &Path) -> SessionEvents {
    lagged_with(end, log, written, |_| true)
}

/// [`lagged`], with only the events `logged` accepts written whole to the log; the others as a broken line.
fn lagged_with(end: EventBody, log: AgentResult<PathBuf>, written: &Path, logged: impl Fn(u64) -> bool) -> SessionEvents {
    let (tx, rx) = tokio::sync::broadcast::channel(1024);
    let (events, _) = SessionEvents::open(log, || rx);
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(written).unwrap();
    let mut end = Some(end);
    for seq in 1..=1500 {
        let event = match seq {
            ..100 => delta(seq, 1),
            100 => event(seq, 1, end.take().unwrap()),
            _ => delta(seq, 2),
        };
        if logged(seq) {
            writeln!(file, "{}", serde_json::to_string(&event).unwrap()).unwrap();
        } else {
            writeln!(file, "{{\"seq\":{seq},").unwrap();
        }
        tx.send(event).unwrap();
    }
    events
}

fn finished() -> EventBody {
    EventBody::TurnFinished { stop_reason: StopReason::EndTurn, usage: Usage::default() }
}

fn drive(events: &mut SessionEvents, tasks_dir: &Path, job_id: &str) -> RunEnd {
    let usage_source = crate::services::provider_registry::UsageSource { provider: "fake".into(), account: None };
    let settings = TurnSettings {
        first: 1,
        prefixes: &[],
        budget: None,
        stall_timeout_seconds: None,
        max_runtime_minutes: None,
        agent: "fake",
        agent_session: None,
        link: None,
        usage_source: &usage_source,
        asks_result: false,
        acp: true,
    };
    drive_turns(job_id, tasks_dir, &Idle, events, settings, CostMeter::default(), &mut Vec::new())
}

#[test]
fn a_lagging_stream_replays_the_missed_events_from_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    let mut events = lagged(finished(), Ok(path.clone()), &path);
    let mut seen = Vec::new();
    while let Ok(Some(event)) = events.next(Duration::from_millis(50)) {
        assert_eq!(event.body.ends_turn(), event.seq == 100);
        seen.push(event.seq);
    }
    assert_eq!(seen, (1..=1500).collect::<Vec<_>>(), "every event once, in order, the turn's end included");
}

#[test]
fn a_job_whose_turn_end_the_stream_dropped_ends_with_the_turns_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("finished.jsonl");
    let mut events = lagged(finished(), Ok(path.clone()), &path);
    assert!(matches!(drive(&mut events, dir.path(), "dev520-test"), RunEnd::Exited(Some(0))));

    let path = dir.path().join("failed.jsonl");
    let mut events = lagged(EventBody::failed("boom"), Ok(path.clone()), &path);
    assert!(matches!(drive(&mut events, dir.path(), "dev520-test"), RunEnd::Exited(Some(1))));
}

#[test]
fn missed_events_lotar_cannot_read_back_fail_the_job() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    let mut events = lagged(finished(), Err("no status".into()), &path);
    let RunEnd::Failed(why) = drive(&mut events, dir.path(), "dev520-test") else { panic!("an unknown log fails the job") };
    assert!(why.contains("can't read back") && why.contains("no status"), "{why}");

    // A directory where the log should be: reading it fails.
    let unreadable = dir.path().join("unreadable");
    std::fs::create_dir(&unreadable).unwrap();
    let mut events = lagged(finished(), Ok(unreadable), &path);
    let RunEnd::Failed(why) = drive(&mut events, dir.path(), "dev520-test") else { panic!("an unreadable log fails the job") };
    assert!(why.contains("can't read back"), "{why}");

    // harnessmux hasn't created the log, or another one is written.
    let mut events = lagged(finished(), Ok(dir.path().join("missing.jsonl")), &path);
    let RunEnd::Failed(why) = drive(&mut events, dir.path(), "dev520-test") else { panic!("a missing log fails the job") };
    assert!(why.contains("doesn't have them"), "{why}");

    // A broken line where turn 1's end should be: the gap shows.
    let broken = dir.path().join("broken.jsonl");
    let mut events = lagged_with(finished(), Ok(broken.clone()), &broken, |seq| seq != 100);
    let RunEnd::Failed(why) = drive(&mut events, dir.path(), "dev520-test") else { panic!("a log with a gap fails the job") };
    assert!(why.contains("events 100 to 100"), "{why}");

    // Broken lines from the first event through turn 1's end: the gap before the first event lotar sees shows too.
    let broken = dir.path().join("broken-start.jsonl");
    let mut events = lagged_with(finished(), Ok(broken.clone()), &broken, |seq| seq > 100);
    let RunEnd::Failed(why) = drive(&mut events, dir.path(), "dev520-test") else { panic!("a log missing its first events fails the job") };
    assert!(why.contains("events 1 to 100"), "{why}");
}

/// The log holds earlier turns when the job opens it, and events come while it subscribes (in the log only).
#[test]
fn events_start_after_the_logs_last_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    let write = |seqs: std::ops::RangeInclusive<u64>| {
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
        for seq in seqs {
            writeln!(file, "{}", serde_json::to_string(&delta(seq, 1)).unwrap()).unwrap();
        }
    };
    write(1..=10);
    let (tx, rx) = tokio::sync::broadcast::channel(1024);
    let (mut events, earlier) = SessionEvents::open(Ok(path.clone()), || {
        write(11..=15);
        rx
    });
    assert_eq!(earlier.iter().map(|event| event.seq).collect::<Vec<_>>(), (1..=10).collect::<Vec<_>>(), "what the session logged before");
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    for seq in 16..=1515 {
        let event = delta(seq, 2);
        writeln!(file, "{}", serde_json::to_string(&event).unwrap()).unwrap();
        tx.send(event).unwrap();
    }
    drop(tx);
    let mut seen = Vec::new();
    while let Ok(Some(event)) = events.next(Duration::from_millis(50)) {
        seen.push(event.seq);
    }
    assert_eq!(seen, (11..=1515).collect::<Vec<_>>());
}

/// A lotar that took the job over owns the session now; harnessmux's new owner counts on from the count the old one
/// last saved, below the log's last seq (DEV-510's takeover). Its events are new all the same.
#[test]
fn a_new_owner_that_numbers_events_again_is_followed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
    for seq in 1..=3 {
        writeln!(file, "{}", serde_json::to_string(&delta(seq, 1)).unwrap()).unwrap();
    }
    let (tx, rx) = tokio::sync::broadcast::channel(1024);
    let (mut events, _) = SessionEvents::open(Ok(path.clone()), || rx);
    for event in [delta(2, 2), event(3, 2, EventBody::failed("boom"))] {
        writeln!(file, "{}", serde_json::to_string(&event).unwrap()).unwrap();
        tx.send(event).unwrap();
    }
    let mut seen = Vec::new();
    while let Ok(Some(event)) = events.next(Duration::from_millis(50)) {
        seen.push((event.seq, event.turn));
    }
    assert_eq!(seen, [(2, Some(2)), (3, Some(2))]);
}

/// DEV-1389: a new owner that follows a t3 thread's run sends the run's items from its start again; the job hands
/// out only those the previous owner didn't log: a tool it saw start now ends, and a later reply.
#[test]
fn a_new_owner_following_a_t3_run_hands_out_only_items_not_logged() {
    let item = |seq: u64, id: &str, body: EventBody| Event { raw: Some(serde_json::json!({"itemId": id, "position": seq})), ..event(seq, 1, body) };
    let thought = |seq| item(seq, "a", EventBody::ThoughtDelta { text: "thinking".into() });
    let started = |seq| item(seq, "b", EventBody::ToolStarted { id: "b".into(), title: "ls".into(), kind: None, input: None, locations: Vec::new() });
    let ended = |seq| item(seq, "b", EventBody::ToolFinished { id: "b".into(), status: "completed".into(), title: Some("ls".into()), output: None });
    let reply = |seq| item(seq, "c", EventBody::MessageDelta { text: "done".into() });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.jsonl");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
    for event in [thought(1), started(2)] {
        writeln!(file, "{}", serde_json::to_string(&event).unwrap()).unwrap();
    }
    let (tx, rx) = tokio::sync::broadcast::channel(16);
    let (mut events, _) = SessionEvents::open(Ok(path.clone()), || rx);
    for event in [thought(3), started(4), ended(5), reply(6)] {
        writeln!(file, "{}", serde_json::to_string(&event).unwrap()).unwrap();
        tx.send(event).unwrap();
    }
    let mut seen = Vec::new();
    while let Ok(Some(event)) = events.next(Duration::from_millis(50)) {
        seen.push(event.seq);
    }
    assert_eq!(seen, [5, 6]);
}

/// harnessmux still shows the turn when the job asks, so the job waits for the next event.
struct Busy;

impl TurnControl for Busy {
    fn name(&self) -> &str {
        "s"
    }

    fn cancel(&self) {}

    fn idle(&self) -> bool {
        false
    }
}

/// `bodies` from seq 1 in turn 1, then the session ends idle.
fn ends_idle_after(bodies: Vec<EventBody>, tasks_dir: &Path) -> RunEnd {
    let (tx, rx) = tokio::sync::broadcast::channel(16);
    let (mut events, _) = SessionEvents::open(Err("no log".into()), || rx);
    let mut seq = 0;
    for body in bodies {
        seq += 1;
        tx.send(event(seq, 1, body)).unwrap();
    }
    tx.send(Event { turn: None, ..event(seq + 1, 1, EventBody::SessionEnded { reason: "idle".into() }) }).unwrap();
    let usage_source = crate::services::provider_registry::UsageSource { provider: "fake".into(), account: None };
    let settings = TurnSettings {
        first: 1,
        prefixes: &[],
        budget: None,
        stall_timeout_seconds: None,
        max_runtime_minutes: None,
        agent: "fake",
        agent_session: None,
        link: None,
        usage_source: &usage_source,
        asks_result: false,
        acp: true,
    };
    drive_turns("dev644-test", tasks_dir, &Busy, &mut events, settings, CostMeter::default(), &mut Vec::new())
}

#[test]
fn a_session_that_ends_idle_after_its_turn_ended_keeps_the_turns_outcome() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(ends_idle_after(vec![finished()], dir.path()), RunEnd::Exited(Some(0))));
    let failed = EventBody::failed("boom");
    assert!(matches!(ends_idle_after(vec![failed], dir.path()), RunEnd::Exited(Some(1))));

    // A turn that started and didn't end: the session's end fails the job.
    let RunEnd::Failed(why) = ends_idle_after(vec![finished(), EventBody::TurnStarted { prompt: "more".into() }], dir.path()) else {
        panic!("a session that ends during a turn fails the job")
    };
    assert!(why.contains("ended: idle"), "{why}");
    let RunEnd::Failed(_) = ends_idle_after(vec![], dir.path()) else { panic!("a session that ends before the first turn ends fails the job") };
}

/// The agent's usage window goes to `lotar usage` (DEV-862).
#[test]
#[cfg(feature = "machine")]
fn a_usage_window_the_agent_reports_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    // nextest runs each test in its own process.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", dir.path()) };
    let limit = harnessmux::RateLimit {
        status: "allowed_warning".into(),
        window: Some("seven_day".into()),
        resets_at: Some("2026-12-01T16:00:00.000Z".into()),
        utilization: Some(0.89),
    };
    let usage = EventBody::Usage(Usage { rate_limit: Some(limit), ..Usage::default() });
    assert!(matches!(ends_idle_after(vec![usage, finished()], dir.path()), RunEnd::Exited(Some(0))));
    let readings = crate::services::provider_usage::readings(&crate::services::provider_registry::ProviderRegistry::builtin()).unwrap();
    let [reading] = readings.as_slice() else { panic!("one reading: {readings:?}") };
    assert_eq!((reading.provider.as_str(), reading.window.as_deref(), reading.used_percent), ("fake", Some("seven_day"), Some(89.0)));
    assert_eq!((reading.resets_at.as_deref(), reading.job_id.as_deref()), (Some("2026-12-01T16:00:00.000Z"), Some("dev644-test")));
}

/// A turn that fails on a usage limit keeps its error as the job's last message, which becomes its summary;
/// the note that the budget went unchecked is in the log only (DEV-704).
#[test]
fn a_failed_turns_error_stays_the_last_message_when_no_cost_came() {
    let dir = tempfile::tempdir().unwrap();
    let job_id = "job-dev704-limit";
    super::JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.to_string(), super::unit_job_state(job_id));
    let error = "Internal error: You've hit your 5-hour limit · resets 6pm (America/Los_Angeles)";
    let (tx, rx) = tokio::sync::broadcast::channel(16);
    let (mut events, _) = SessionEvents::open(Err("no log".into()), || rx);
    tx.send(event(1, 1, EventBody::failed(error))).unwrap();
    tx.send(Event { turn: None, ..event(2, 1, EventBody::SessionEnded { reason: "idle".into() }) }).unwrap();
    let usage_source = crate::services::provider_registry::UsageSource { provider: "fake".into(), account: None };
    let settings = TurnSettings {
        first: 1,
        prefixes: &[],
        budget: Some(5.0),
        stall_timeout_seconds: None,
        max_runtime_minutes: None,
        agent: "fake",
        agent_session: None,
        link: None,
        usage_source: &usage_source,
        asks_result: false,
        acp: true,
    };
    let end = drive_turns(job_id, dir.path(), &Busy, &mut events, settings, CostMeter::default(), &mut Vec::new());
    let state = super::JOB_REGISTRY.lock().unwrap().jobs.remove(job_id).unwrap();
    assert!(matches!(end, RunEnd::Exited(Some(1))));
    assert_eq!(state.record.last_message.as_deref(), Some(error));
    let messages = state.events.iter().filter_map(|entry| entry.message.as_deref()).collect::<Vec<_>>();
    assert_eq!(messages, [error, "The agent reported no cost, so the profile's max_budget_usd was not checked."]);
}

/// A t3 job's turn: its `{summary}` result is the job's last message, the reply stays in the log; without one the
/// reply is, also after harnessmux's notice, and the log says so (DEV-877). Milestones are in the log.
fn t3_turn(job_id: &str, output: Option<serde_json::Value>) -> super::AgentJobState {
    let dir = tempfile::tempdir().unwrap();
    super::JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.to_string(), super::unit_job_state(job_id));
    let (tx, rx) = tokio::sync::broadcast::channel(16);
    let (mut events, _) = SessionEvents::open(Err("no log".into()), || rx);
    let milestone =
        EventBody::Milestone { name: "thread.run_settled".into(), run: Some("run:1".into()), outcome: Some("completed".into()), request: None, kind: None };
    let mut bodies = vec![milestone, EventBody::Message { text: "Fixed it.\n\nAll tests pass.".into() }];
    match output {
        Some(output) => bodies.push(EventBody::Output { output }),
        None => bodies.push(EventBody::Notice { text: "The T3 Code thread's run submitted no result for its output schema".into() }),
    }
    bodies.push(finished());
    for (seq, body) in (1..).zip(bodies) {
        tx.send(event(seq, 1, body)).unwrap();
    }
    let usage_source = crate::services::provider_registry::UsageSource { provider: "fake".into(), account: None };
    let settings = TurnSettings {
        first: 1,
        prefixes: &[],
        budget: None,
        stall_timeout_seconds: None,
        max_runtime_minutes: None,
        agent: "t3",
        agent_session: None,
        link: None,
        usage_source: &usage_source,
        asks_result: true,
        acp: true,
    };
    assert!(matches!(drive_turns(job_id, dir.path(), &Idle, &mut events, settings, CostMeter::default(), &mut Vec::new()), RunEnd::Exited(Some(0))));
    super::JOB_REGISTRY.lock().unwrap().jobs.remove(job_id).unwrap()
}

#[test]
fn a_t3_turns_submitted_summary_is_the_jobs_last_message() {
    let state = t3_turn("job-dev877-summary", Some(serde_json::json!({"summary": " Fixed the parser; DEV-1 is Done. "})));
    assert_eq!(state.record.last_message.as_deref(), Some("Fixed the parser; DEV-1 is Done."));
    let logged = state.events.iter().map(|entry| (entry.kind.as_str(), entry.message.as_deref().unwrap_or_default())).collect::<Vec<_>>();
    assert_eq!(
        logged,
        [
            ("agent_job_progress", "T3 Code milestone thread.run_settled: run run:1, outcome completed"),
            ("agent_job_message", "Fixed it.\n\nAll tests pass."),
            ("agent_job_progress", "The agent's summary: Fixed the parser; DEV-1 is Done."),
        ]
    );
}

#[test]
fn a_t3_turn_without_a_summary_keeps_its_reply_as_the_last_message() {
    for output in [None, Some(serde_json::json!({"summary": "  "})), Some(serde_json::json!({"status": "Done"}))] {
        let state = t3_turn("job-dev877-missing", output);
        assert_eq!(state.record.last_message.as_deref(), Some("Fixed it.\n\nAll tests pass."));
        let last = state.events.last().and_then(|entry| entry.message.as_deref()).unwrap_or_default();
        assert!(last.starts_with("The agent submitted no result with a summary"), "{last}");
    }
}

/// DEV-766: tool calls are `agent_job_tool` entries with what the raw ACP update holds, thinking is
/// `agent_job_thought` by paragraph, and the context window is the job's latest.
#[test]
fn tool_calls_thinking_and_the_context_window_reach_the_job_and_its_log() {
    let dir = tempfile::tempdir().unwrap();
    let job_id = "job-dev766-tools";
    let mut state = super::unit_job_state(job_id);
    state.record.workspace_root = dir.path().to_path_buf();
    state.record.agent_logs_dir = Some("logs".to_string());
    let header = crate::services::agent_log_service::JobLogHeader {
        job_id: job_id.to_string(),
        ticket_id: "DEV-1".to_string(),
        runner: "claude".to_string(),
        created_at: "2026-11-21T00:00:00Z".to_string(),
        queued_at: None,
        worktree_path: None,
        worktree_branch: None,
        model: None,
        effort: None,
        agent_profile: None,
        host: Default::default(),
    };
    super::AgentLogService::init_log(dir.path(), Some("logs"), header).unwrap();
    super::JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.to_string(), state);

    let usage = |used| EventBody::Usage(Usage { context_used: Some(used), context_size: Some(200_000), ..Usage::default() });
    let mut bodies = vec![
        usage(29_310),
        EventBody::ThoughtDelta { text: "Look at the diff first.\n\nThen ".into() },
        EventBody::ThoughtDelta { text: "the tests.".into() },
        EventBody::Plan {
            entries: vec![
                harnessmux::PlanEntry { content: "Read the diff".into(), status: "completed".into(), priority: "high".into() },
                harnessmux::PlanEntry { content: "Run the tests".into(), status: "in_progress".into(), priority: String::new() },
            ],
        },
    ];
    // 40 Claude Bash calls as harnessmux 0.3 sends them: the command only in `tool.updated`, long coloured output
    // cut at harnessmux's 16 KB.
    let output = harnessmux::acp_map::cap_output(&format!("```console\n\u{1b}[32m{}\u{1b}[0m\n```", "x".repeat(20_000)), 0);
    for call in 0..40 {
        let id = format!("toolu_{call}");
        let command = format!("cargo test case_{call}");
        bodies.push(EventBody::ToolStarted { id: id.clone(), title: "Terminal".into(), kind: Some("execute".into()), input: None, locations: Vec::new() });
        let input = Some(serde_json::json!({"command": command}));
        bodies.push(EventBody::ToolUpdated { id: id.clone(), title: Some(command.clone()), kind: None, input, locations: Vec::new() });
        let input = Some(serde_json::json!({"command": command, "description": "Run one test"}));
        bodies.push(EventBody::ToolUpdated { id: id.clone(), title: None, kind: None, input, locations: Vec::new() });
        bodies.push(EventBody::ToolFinished { id, status: "completed".into(), title: None, output: Some(output.clone()) });
    }
    let input = Some(serde_json::json!({"command": "cat nope", "cwd": "/w"}));
    bodies.push(EventBody::ToolStarted { id: "exec-1".into(), title: "cat nope".into(), kind: Some("execute".into()), input, locations: Vec::new() });
    bodies.push(EventBody::ToolFinished { id: "exec-1".into(), status: "failed".into(), title: None, output: Some("error: no such file".into()) });
    bodies.push(EventBody::Plan { entries: Vec::new() });
    bodies.push(usage(31_000));
    bodies.push(finished());

    let (tx, rx) = tokio::sync::broadcast::channel(256);
    let (mut events, _) = SessionEvents::open(Err("no log".into()), || rx);
    for (seq, body) in (1..).zip(bodies) {
        tx.send(Event { ts: format!("2026-11-21T21:00:{:02}.000Z", seq % 60), ..event(seq, 1, body) }).unwrap();
    }
    let end = drive(&mut events, dir.path(), job_id);
    let state = super::JOB_REGISTRY.lock().unwrap().jobs.remove(job_id).unwrap();
    assert!(matches!(end, RunEnd::Exited(Some(0))));

    let usage = state.record.usage.unwrap();
    assert_eq!((usage.context_used, usage.context_size), (Some(31_000), Some(200_000)), "the latest report, not a sum");
    let thoughts = state.events.iter().filter(|e| e.kind == "agent_job_thought").filter_map(|e| e.message.as_deref()).collect::<Vec<_>>();
    assert_eq!(thoughts, ["Look at the diff first.", "Then the tests."], "by paragraph, the rest before the first tool");

    let log = std::fs::read_to_string(dir.path().join("logs").join(format!("{job_id}.jsonl"))).unwrap();
    assert!(log.len() < 200 * 1024, "40 tool calls with long output: {} bytes", log.len());
    let lines: Vec<crate::services::agent_log_service::JobLogEntry> =
        log.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok()).filter_map(|line| serde_json::from_value(line).ok()).collect();
    let plans: Vec<_> = lines.iter().filter(|line| line.kind == "agent_job_plan").collect();
    assert_eq!(plans.len(), 2);
    assert_eq!(plans[0].message.as_deref(), Some("- [x] Read the diff\n- [ ] Run the tests (in progress)"));
    let plan = plans[0].plan.as_deref().unwrap();
    assert_eq!((plan[1].content.as_str(), plan[1].status.as_str(), plan[0].priority.as_str()), ("Run the tests", "in_progress", "high"));
    assert_eq!((plans[1].message.as_deref(), plans[1].plan.as_deref()), (Some("Plan cleared"), Some(&[][..])));

    let entries: Vec<_> = lines.iter().filter(|line| line.kind == "agent_job_tool").collect();
    assert_eq!(entries.len(), 122, "per Claude call a start, one update that names the command and an end");
    let named = entries[1].tool.as_ref().unwrap();
    assert_eq!((entries[1].message.as_deref(), named.status.as_str()), (Some("cargo test case_0"), "running"));
    let first_end = entries[2].tool.as_ref().unwrap();
    assert_eq!(
        (first_end.status.as_str(), first_end.title.as_str(), first_end.input.as_deref()),
        ("completed", "cargo test case_0", Some("cargo test case_0"))
    );
    assert_eq!(first_end.raw_input.as_deref(), Some(r#"{"command":"cargo test case_0","description":"Run one test"}"#));
    assert_eq!(first_end.output.as_deref().map(str::len), Some(super::tools::OUTPUT_LIMIT));
    assert!(!first_end.output.as_deref().unwrap().contains('\u{1b}') && !first_end.output.as_deref().unwrap().starts_with("```"));
    assert!(first_end.output_bytes.is_some_and(|bytes| (20_000..20_020).contains(&bytes)), "{:?}", first_end.output_bytes);
    assert_eq!(first_end.started_at.as_deref(), Some("2026-11-21T21:00:05.000Z"));
    let failed = entries.last().unwrap();
    assert_eq!(failed.message.as_deref(), Some("Failed: cat nope"));
    let tool = failed.tool.as_ref().unwrap();
    assert_eq!((tool.input.as_deref(), tool.output.as_deref()), (Some("cat nope"), Some("error: no such file")));
}

/// DEV-1207: usage and config reports keep coming while an agent hangs; they don't hold off its stall.
#[test]
fn usage_and_config_reports_are_no_sign_of_the_agent() {
    assert!(!is_agent_sign(&EventBody::Usage(Usage::default())));
    assert!(!is_agent_sign(&EventBody::ConfigChanged { option: "mode".into(), value: "plan".into() }));
    assert!(is_agent_sign(&finished()));
    assert!(is_agent_sign(&delta(1, 1).body));
}

/// Drive a Codex turn that replies `reply` and ends with no tool call and no tokens.
fn drive_codex_turn_without_tokens(job_id: &str, reply: &str) -> RunEnd {
    let dir = tempfile::tempdir().unwrap();
    super::JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.to_string(), super::unit_job_state(job_id));
    let (tx, rx) = tokio::sync::broadcast::channel(16);
    let (mut events, _) = SessionEvents::open(Err("no log".into()), || rx);
    for (seq, body) in (1..).zip([EventBody::Message { text: reply.into() }, finished()]) {
        tx.send(event(seq, 1, body)).unwrap();
    }
    let usage_source = crate::services::provider_registry::UsageSource { provider: "codex".into(), account: None };
    let settings = TurnSettings {
        first: 1,
        prefixes: &[],
        budget: None,
        stall_timeout_seconds: None,
        max_runtime_minutes: None,
        agent: "codex",
        agent_session: None,
        link: None,
        usage_source: &usage_source,
        asks_result: false,
        acp: true,
    };
    let end = drive_turns(job_id, dir.path(), &Idle, &mut events, settings, CostMeter::default(), &mut Vec::new());
    super::JOB_REGISTRY.lock().unwrap().jobs.remove(job_id);
    end
}

/// A Codex turn the provider refused: the error is the reply, then the turn ends normally with no tool call and no
/// tokens. The job fails with the error, not exit 0 (DEV-1357).
#[test]
fn a_codex_turn_whose_model_the_provider_refused_fails_the_job() {
    let refusal = "Warning: Model metadata for `gpt-6.3-astra` not found. Defaulting to fallback metadata; this can degrade performance and cause issues.\n\nThe 'gpt-6.3-astra' model is not supported when using Codex with a ChatGPT account.\n\n";
    let RunEnd::Failed(why) = drive_codex_turn_without_tokens("job-dev1357-refused", refusal) else { panic!("a refused model fails the job") };
    assert!(why.contains(super::MODEL_NOT_RUN), "{why}");
    // The start-failure retry of the review rules (`.tasks/DEV/automation.yml`) matches this.
    assert!(regex::Regex::new("did not start its session").unwrap().is_match(&why), "{why}");
    assert!(why.ends_with("The 'gpt-6.3-astra' model is not supported when using Codex with a ChatGPT account."), "{why}");
}

/// A replacement ACP command may leave out a turn's optional usage (`docs/help/agent.md`): its ordinary reply
/// completes the job, it is no refusal.
#[test]
fn a_reply_without_usage_from_a_replacement_acp_command_completes_the_job() {
    let end = drive_codex_turn_without_tokens("job-dev1357-no-usage", "Done.");
    assert!(matches!(end, RunEnd::Exited(Some(0))), "a reply without usage completes the job");
}

/// A turn that ran the model is not a refusal: tokens, a tool call, or a reply that is no error.
#[test]
fn only_a_turn_without_tool_call_or_tokens_counts_as_refused() {
    use super::model_never_ran;
    let none = Usage::default();
    let tokens = Usage { input_tokens: Some(10), output_tokens: Some(2), ..Usage::default() };
    assert!(model_never_ran("codex", StopReason::EndTurn, &none, false, None).is_some());
    assert!(model_never_ran("claude", StopReason::EndTurn, &none, false, Some("API Error: 404 model not found")).is_some());
    // A replacement ACP command that answers without its optional usage ran the model (`docs/help/agent.md`).
    assert!(model_never_ran("codex", StopReason::EndTurn, &none, false, Some("Done.")).is_none());
    assert!(model_never_ran("claude", StopReason::EndTurn, &none, false, Some("The model is not supported.\n\nFixed it.")).is_none());
    assert!(model_never_ran("codex", StopReason::EndTurn, &tokens, false, Some("Done.")).is_none());
    assert!(model_never_ran("codex", StopReason::EndTurn, &none, true, None).is_none());
    assert!(model_never_ran("codex", StopReason::Cancelled, &none, false, None).is_none());
    // T3 Code and others report no tokens for any turn.
    assert!(model_never_ran("t3", StopReason::EndTurn, &none, false, Some("Done.")).is_none());
}

/// An `agent` turn that streams a plan, runs a tool, then streams its verdict, and ends with `message`: a headless
/// agent's joins both with no separator (DEV-1418).
fn turn_with_tool(job_id: &str, agent: &str, message: &str) -> super::AgentJobState {
    let dir = tempfile::tempdir().unwrap();
    super::JOB_REGISTRY.lock().unwrap().jobs.insert(job_id.to_string(), super::unit_job_state(job_id));
    let (tx, rx) = tokio::sync::broadcast::channel(16);
    let (mut events, _) = SessionEvents::open(Err("no log".into()), || rx);
    let bodies = [
        EventBody::MessageDelta { text: "I'll review ".into() },
        EventBody::MessageDelta { text: "GLIT-170.".into() },
        EventBody::ToolStarted { id: "t1".into(), title: "Terminal".into(), kind: Some("execute".into()), input: None, locations: Vec::new() },
        EventBody::MessageDelta { text: "All 35 tests ".into() },
        EventBody::MessageDelta { text: "passed.".into() },
        EventBody::Message { text: message.into() },
        EventBody::TurnFinished { stop_reason: StopReason::EndTurn, usage: Usage { output_tokens: Some(10), ..Usage::default() } },
    ];
    for (seq, body) in (1..).zip(bodies) {
        tx.send(event(seq, 1, body)).unwrap();
    }
    let usage_source = crate::services::provider_registry::UsageSource { provider: agent.into(), account: None };
    let settings = TurnSettings {
        first: 1,
        prefixes: &[],
        budget: None,
        stall_timeout_seconds: None,
        max_runtime_minutes: None,
        agent,
        agent_session: None,
        link: None,
        usage_source: &usage_source,
        asks_result: agent == "t3",
        acp: !matches!(agent, "t3" | "amp"),
    };
    let end = drive_turns(job_id, dir.path(), &Idle, &mut events, settings, CostMeter::default(), &mut Vec::new());
    assert!(matches!(end, RunEnd::Exited(Some(0))));
    super::JOB_REGISTRY.lock().unwrap().jobs.remove(job_id).unwrap()
}

/// The job's last message, its summary, is the verdict alone; the log keeps both (DEV-1418).
fn assert_summary_is_the_final_message(state: &super::AgentJobState) {
    assert_eq!(state.record.last_message.as_deref(), Some("All 35 tests passed."));
    let replies = state.events.iter().filter(|entry| entry.kind == "agent_job_message").filter_map(|entry| entry.message.as_deref()).collect::<Vec<_>>();
    assert_eq!(replies, ["I'll review GLIT-170.", "All 35 tests passed."]);
}

#[test]
fn a_headless_claude_jobs_summary_is_its_final_message() {
    assert_summary_is_the_final_message(&turn_with_tool("job-dev1418-claude", "claude", "I'll review GLIT-170.All 35 tests passed."));
}

#[test]
fn a_headless_codex_jobs_summary_is_its_final_message() {
    assert_summary_is_the_final_message(&turn_with_tool("job-dev1418-codex", "codex", "I'll review GLIT-170.All 35 tests passed."));
}

/// T3 Code's `Message` is the final reply already: without a submitted summary it stays the job's last message,
/// not what streamed before it (DEV-1418 review).
#[test]
fn a_t3_turn_without_a_summary_keeps_its_final_reply_over_what_streamed() {
    let state = turn_with_tool("job-dev1418-t3", "t3", "I reran the run-mode bot; it passes.");
    assert_eq!(state.record.last_message.as_deref(), Some("I reran the run-mode bot; it passes."));
}

/// Amp's `Message` is its `result`, apart from the streamed text: it stays the job's last message (DEV-1418 review).
#[test]
fn an_amp_turns_result_stays_its_last_message_over_what_streamed() {
    let result = "I'll review GLIT-170.All 35 tests passed. All tests passed.";
    let state = turn_with_tool("job-dev1418-amp", "amp", result);
    assert_eq!(state.record.last_message.as_deref(), Some(result));
}

/// Amp's `result` that matches what streamed is still its result, not cut to the last part (DEV-1418 review).
#[test]
fn an_amp_result_equal_to_what_streamed_stays_whole() {
    let result = "I'll review GLIT-170.All 35 tests passed.";
    let state = turn_with_tool("job-dev1418-amp-joined", "amp", result);
    assert_eq!(state.record.last_message.as_deref(), Some(result));
}
