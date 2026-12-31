//! DEV-503: every runner but `command` runs as a harnessmux session. A shell script stands in for the agent's ACP
//! server (harnessmux's `agents.toml` under a scratch `HARNESSMUX_HOME` points the claude agent at it).
#![cfg(unix)]
use jiff::SignedDuration;
use jiff::Timestamp;
use lotar::utils::time;

use crate::common::TestFixtures;
use crate::common::env_mutex::EnvVarGuard;
use crate::common::git::git;
use lotar::api_types::{AgentJobCreateRequest, TaskCreate};
use lotar::services::agent_job_service::{AgentJobService, AgentOrchestratorMode};
use lotar::services::agent_log_service::is_job_log;
use lotar::services::agent_queue_service::AgentQueueService;
use lotar::services::task_service::TaskService;
use predicates::prelude::*;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// An ACP agent on stdio: it answers initialize, session/new, resume and load, and answers each prompt with
/// `$FAKE_REPLY` and a turn number, after a tool call with `$FAKE_TOOL`. It logs every line it reads to `$FAKE_LOG`. `$FAKE_ASK` asks for permission first
/// and says which option it got; `$FAKE_HOLD` (a file it creates) keeps the first prompt running until a cancel;
/// `$FAKE_SLOW` sleeps that many seconds before it answers; `$FAKE_RUN` is a shell command it runs in the session's
/// working directory before it answers. `$FAKE_PREFACE` is a reply chunk it sends as soon as a prompt arrives;
/// `$FAKE_COST` the cost of each turn, reported as the session's total so far; `$FAKE_NO_RESUME` refuses resume and load
/// as Claude does when the session's transcript is gone; while the file `$FAKE_NO_INIT` exists it refuses `initialize`;
/// `$FAKE_MUTE_INIT` never answers it, as an Antigravity start that hangs (DEV-1046). `$FAKE_DEAF_CANCEL` ignores
/// `session/cancel`, as a hung agent does (DEV-1195); `$FAKE_PID` is a file it writes its process id to.
/// `$FAKE_NO_USAGE` ends its turns without usage, as Codex does when the provider refuses its model (DEV-1357).
/// It offers one config option,
/// `reasoning_effort` (`high` or `ultra`).
const FAKE_ACP_AGENT: &str = r#"#!/bin/sh
turn=0
pending=""
[ -n "$FAKE_PID" ] && echo $$ > "$FAKE_PID"
respond() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
reply() {
  turn=$((turn + 1))
  if [ -n "$FAKE_COST" ]; then
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-1","update":{"sessionUpdate":"usage_update","used":10,"size":100,"cost":{"amount":%s,"currency":"USD"}}}}\n' "$(awk "BEGIN { print $turn * $FAKE_COST }")"
  fi
  if [ -n "$FAKE_TOOL" ]; then
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-1","update":{"sessionUpdate":"tool_call","toolCallId":"t%s","title":"Read %s/notes.md","kind":"read","status":"pending"}}}\n' "$turn" "$cwd"
  fi
  printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s %s"}}}}\n' "${FAKE_REPLY:-Done}" "$turn"
  if [ -n "$FAKE_NO_USAGE" ]; then respond "$1" '{"stopReason":"end_turn"}'; return; fi
  respond "$1" "{\"stopReason\":\"end_turn\",\"usage\":{\"inputTokens\":10,\"outputTokens\":5,\"cachedReadTokens\":2,\"cachedWriteTokens\":${FAKE_CACHE_WRITE:-0},\"totalTokens\":$((17 + ${FAKE_CACHE_WRITE:-0}))}}"
}
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$FAKE_LOG"
  id=$(printf '%s' "$line" | sed -nE 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      if [ -n "$FAKE_MUTE_INIT" ]; then continue; fi
      if [ -n "$FAKE_NO_INIT" ] && [ -f "$FAKE_NO_INIT" ]; then
        printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"Authentication required"}}\n' "$id"
        continue
      fi
      respond "$id" '{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{}}},"agentInfo":{"name":"fake-acp","version":"1.0.0"},"authMethods":[]}' ;;
    *'"method":"session/new"'*)
      cwd=$(printf '%s' "$line" | sed -nE 's/.*"cwd":"([^"]*)".*/\1/p')
      respond "$id" '{"sessionId":"fake-1","configOptions":[{"id":"reasoning_effort","name":"Reasoning","type":"select","currentValue":"high","options":[{"value":"high","name":"High"},{"value":"ultra","name":"Ultra"}]}]}' ;;
    *'"method":"session/resume"'*|*'"method":"session/load"'*)
      if [ -n "$FAKE_NO_RESUME" ]; then
        printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32002,"message":"Resource not found: sessionId fake-1"}}\n' "$id"
        continue
      fi
      cwd=$(printf '%s' "$line" | sed -nE 's/.*"cwd":"([^"]*)".*/\1/p')
      respond "$id" '{}' ;;
    *'"method":"session/set_config_option"'*)
      respond "$id" '{"configOptions":[{"id":"reasoning_effort","name":"Reasoning","type":"select","currentValue":"high","options":[{"value":"high","name":"High"},{"value":"ultra","name":"Ultra"}]}]}' ;;
    *'"method":"session/cancel"'*)
      if [ -z "$FAKE_DEAF_CANCEL" ] && [ -n "$pending" ]; then respond "$pending" '{"stopReason":"cancelled"}'; pending=""; fi ;;
    *'"method":"session/prompt"'*)
      if [ -n "$FAKE_PREFACE" ]; then
        printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$FAKE_PREFACE"
      fi
      if [ -n "$FAKE_HOLD" ] && [ ! -f "$FAKE_HOLD" ]; then
        pending=$id
        touch "$FAKE_HOLD"
        continue
      fi
      if [ -n "$FAKE_ASK" ]; then
        printf '{"jsonrpc":"2.0","id":900,"method":"session/request_permission","params":{"sessionId":"fake-1","toolCall":{"toolCallId":"edit-1","title":"Edit notes.md","kind":"edit","locations":[{"path":"%s/notes.md"}]},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"reject","name":"Reject","kind":"reject_once"}]}}\n' "$cwd"
        IFS= read -r answer
        printf 'answer %s\n' "$answer" >> "$FAKE_LOG"
      fi
      if [ -n "$FAKE_SLOW" ]; then sleep "$FAKE_SLOW"; fi
      if [ -n "$FAKE_RUN" ]; then (cd "$cwd" && sh -c "$FAKE_RUN") >/dev/null 2>&1; fi
      reply "$id" ;;
    *'"method":'*) if [ -n "$id" ]; then respond "$id" '{}'; fi ;;
  esac
done
"#;

struct Harness {
    fixtures: TestFixtures,
    log: PathBuf,
    _env: Vec<EnvVarGuard>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        // A test that already failed only waits: a second panic while unwinding aborts the binary and hides its message.
        if std::thread::panicking() {
            settle(|| jobs_ended(&self.fixtures.tasks_root));
        } else {
            wait_for_jobs_to_end(&self.fixtures.tasks_root);
        }
    }
}

/// Wait until no job on the fixture runs, in this process or in a queue worker: a job still writes to the tasks folder
/// after its status reads completed, and a test that ends then has that folder made again after the fixture's removal.
fn wait_for_jobs_to_end(tasks_dir: &Path) {
    wait_for("the jobs' end", || jobs_ended(tasks_dir));
}

fn jobs_ended(tasks_dir: &Path) -> bool {
    AgentJobService::queue_stats().running == 0
        && lotar::services::agent_active_jobs::list(tasks_dir).is_empty()
        && !lotar::services::agent_queue_service::AgentQueueService::is_worker_running(tasks_dir)
}

/// A TEST project with a `fixer` profile on the claude runner, run by the fake agent. `extra` adds profile keys
/// (four spaces deep), `env` the fake's settings.
fn harness(extra: &str, env: &[(&str, String)]) -> Harness {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let agent = root.join("fake-acp.sh");
    std::fs::write(&agent, FAKE_ACP_AGENT).unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let home = root.join("harnessmux");
    std::fs::create_dir_all(home.join("config")).unwrap();
    std::fs::write(home.join("config/agents.toml"), format!("[agents.claude]\ncommand = [\"{0}\"]\n[agents.codex]\ncommand = [\"{0}\"]\n", agent.display()))
        .unwrap();
    let log = root.join("fake.log");
    let mut lines = format!("    env:\n      FAKE_LOG: \"{}\"\n", log.display());
    for (key, value) in env {
        lines.push_str(&format!("      {key}: \"{value}\"\n"));
    }
    fixtures.create_config_in_dir(&fixtures.tasks_root, &format!("default:\n  project: TEST\nagents:\n  fixer:\n    runner: claude\n{extra}{lines}"));
    let guards = vec![
        EnvVarGuard::set("HARNESSMUX_HOME", home.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_TEST_SILENT", "1"),
    ];
    TaskService::create(&mut fixtures.create_storage(), TaskCreate { title: "Session job".into(), project: Some("TEST".into()), ..Default::default() })
        .unwrap();
    Harness { fixtures, log, _env: guards }
}

impl Harness {
    fn root(&self) -> &Path {
        self.fixtures.get_temp_path()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Run one `lotar agent run TEST-1 --agent fixer --wait` job with `extra` flags.
    fn run_agent_job(&self, extra: &[&str]) -> assert_cmd::assert::Assert {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(self.root()).args(["agent", "run", "TEST-1", "Fix it", "--agent", "fixer", "--wait"]).args(extra);
        cmd.assert()
    }

    fn start(&self) -> String {
        AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
        let req = AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "Fix it".into(), agent: Some("fixer".into()), ..Default::default() };
        AgentJobService::start_job_with_tasks_dir(req, self.fixtures.tasks_root.as_path()).unwrap().id
    }
}

fn wait_for(what: &str, done: impl FnMut() -> bool) {
    assert!(settle(done), "timed out waiting for {what}");
}

/// Whether `done` holds within the bound. It ends as soon as it happens; the bound is for a busy machine.
fn settle(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    true
}

fn status(job_id: &str) -> String {
    AgentJobService::get_job(job_id).map(|job| job.status).unwrap_or_default()
}

#[test]
fn a_job_runs_as_the_tickets_harnessmux_session_and_its_reply_is_the_summary() {
    let harness = harness("", &[("FAKE_REPLY", "Fixed it".into())]);
    harness.run_agent_job(&[]).success().stdout(predicate::str::contains("Fixed it 1"));
    let log = harness.log();
    assert!(log.contains("\"method\":\"session/new\""), "{log}");
    assert!(log.contains("User request:"), "the job's prompt reaches the agent: {log}");
    let sessions = harness.root().join("harnessmux/state/sessions");
    let names: Vec<String> = std::fs::read_dir(&sessions).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert!(names.iter().any(|name| name.contains("-TEST-1-fixer")), "named after repository, ticket and profile: {names:?}");
}

#[test]
fn session_continue_resumes_the_tickets_session_from_another_process() {
    let harness = harness("", &[]);
    harness.run_agent_job(&[]).success();
    harness.run_agent_job(&["--session", "continue"]).success().stdout(predicate::str::contains("Done 1"));
    let log = harness.log();
    assert_eq!(log.matches("\"method\":\"session/new\"").count(), 1, "{log}");
    assert!(log.contains("\"method\":\"session/resume\""), "{log}");
    harness.run_agent_job(&[]).success();
    assert_eq!(harness.log().matches("\"method\":\"session/new\"").count(), 2, "without continue a job starts a new session");
}

/// DEV-909: each job records the turn it sent to its harnessmux session, and the transcript reader returns only that
/// turn: a continued session's second job reads turn 2, not turn 1.
#[test]
fn a_job_records_its_turn_and_reads_only_that_turns_conversation() {
    let harness = harness("", &[("FAKE_TOOL", "1".into())]);
    harness.run_agent_job(&[]).success();
    let (second, _) = continue_job_with_id(&harness);
    let tasks = harness.fixtures.tasks_root.as_path();
    let jobs = AgentJobService::list_jobs_in(tasks);
    let first = jobs.iter().find(|job| job.id != second).expect("the first job").id.clone();
    let reference = |job: &str| {
        let (_, events) = AgentJobService::job_with_events_in(tasks, job).expect("a known job");
        events.into_iter().filter_map(|event| event.transcript).collect::<Vec<_>>()
    };
    let (first_refs, second_refs) = (reference(&first), reference(&second));
    assert_eq!(first_refs.iter().map(|r| r.turn).collect::<Vec<_>>(), vec![1], "{first_refs:?}");
    assert_eq!(second_refs.iter().map(|r| r.turn).collect::<Vec<_>>(), vec![2], "{second_refs:?}");
    assert_eq!((second_refs[0].source.as_str(), second_refs[0].format, second_refs[0].agent.as_str()), ("harnessmux", 1, "claude"));
    assert_eq!(first_refs[0].session, second_refs[0].session);
    assert_eq!(second_refs[0].agent_session.as_deref(), Some("fake-1"));

    let read = |job: &str| AgentJobService::transcript_in(tasks, job, 0, None).expect("a known job").expect("a valid session");
    let (one, two) = (read(&first), read(&second));
    assert_eq!((one.state.as_str(), one.turns.clone(), two.turns.clone(), two.session_turns), ("ok", vec![1], vec![2], Some(2)));
    let texts = |transcript: &lotar::api_types::AgentJobTranscript, kind: &str| {
        transcript.events.iter().filter(|event| event.kind == kind).filter_map(|event| event.message.clone()).collect::<Vec<_>>()
    };
    // The fake agent counts the turns of its own process: the resumed session's process answers its first one.
    assert_eq!((texts(&one, "agent_job_message"), texts(&two, "agent_job_message")), (vec!["Done 1".to_string()], vec!["Done 1".to_string()]));
    let (first_input, second_input) = (texts(&one, "agent_job_input").concat(), texts(&two, "agent_job_input").concat());
    assert!(first_input.contains("Fix it") && !first_input.contains("Rework it"), "{first_input}");
    assert!(second_input.trim_end().ends_with("Rework it"), "{second_input}");
    assert!(two.tool_events && two.events.iter().any(|event| event.tool.is_some()), "{:?}", two.events);
    assert!(AgentJobService::transcript_in(tasks, "job-no-such", 0, None).is_none());

    // The route takes a job id only, and its answer is the published shape.
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let get = |query: &[(&str, &str)]| {
        let query = query.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect();
        let request =
            lotar::api_server::HttpRequest { method: "GET".into(), path: "/api/jobs/transcript".into(), query, headers: Default::default(), body: Vec::new() };
        let response = api.handle_request(&request);
        (response.status, serde_json::from_slice::<serde_json::Value>(&response.body).unwrap_or_default())
    };
    let (status, body) = get(&[("id", &second), ("limit", "1")]);
    assert_eq!((status, body["data"]["transcript"]["events"].as_array().map(Vec::len)), (200, Some(1)), "{body}");
    assert!(body["data"]["transcript"]["next_after"].is_u64(), "{body}");
    crate::common::openapi_semantics::SpecValidator::load_published().validate_component("EnvelopeAgentJobTranscriptResponse", &body).unwrap();
    assert_eq!(get(&[("id", "job-no-such")]).0, 404);
    for refused in [
        &[("id", second.as_str()), ("path", "/etc/passwd")][..],
        &[("id", second.as_str()), ("session", "../x")],
        &[("id", second.as_str()), ("after", "-1")],
        &[],
    ] {
        assert_eq!(get(refused).0, 400, "{refused:?}");
    }
}

/// Sets `last_used` of the ticket's fixer session `minutes` ago, as if its last turn ended then.
fn age_session(harness: &Harness, minutes: i64) {
    let sessions = harness.root().join("harnessmux/state/sessions");
    let path = std::fs::read_dir(&sessions)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().ends_with("-TEST-1-fixer.json"))
        .expect("the fixer session");
    let mut record: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let at = Timestamp::now() - SignedDuration::from_mins(minutes);
    record["last_used"] = serde_json::Value::String(at.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string());
    std::fs::write(&path, serde_json::to_string_pretty(&record).unwrap()).unwrap();
}

/// Runs a `session: continue` job in this process and returns its job log's progress notes.
fn continue_job(harness: &Harness) -> Vec<String> {
    continue_job_with_id(harness).1
}

/// [`continue_job`]'s job id and progress notes.
fn continue_job_with_id(harness: &Harness) -> (String, Vec<String>) {
    AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
    let req = AgentJobCreateRequest {
        ticket_id: "TEST-1".into(),
        prompt: "Rework it".into(),
        agent: Some("fixer".into()),
        session: Some(lotar::config::types::AgentSession::Continue),
        ..Default::default()
    };
    let job = AgentJobService::start_job_with_tasks_dir(req, harness.fixtures.tasks_root.as_path()).unwrap().id;
    wait_for("the job's end", || status(&job) == "completed");
    // The ticket's active job ends after its status reads completed; the next job on it would be refused until then.
    wait_for_jobs_to_end(&harness.fixtures.tasks_root);
    let notes = AgentJobService::events_for(&job).into_iter().filter(|event| event.kind == "agent_job_progress").filter_map(|event| event.message).collect();
    (job, notes)
}

/// DEV-767: a job that starts a new session with a handoff records the prompt the agent got, ending in its
/// "Handoff" section, and the session as new.
fn assert_recorded_handoff(harness: &Harness, job: &str) {
    let inputs = AgentJobService::run_inputs_in(&harness.fixtures.tasks_root, job).expect("a known job").expect("recorded");
    let last_sent = harness
        .log()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|line| line["method"] == "session/prompt")
        .filter_map(|line| line["params"]["prompt"][0]["text"].as_str().map(str::to_string))
        .next_back();
    assert_eq!(last_sent.as_deref(), Some(inputs.prompt.as_str()), "the recorded prompt is the one the agent got");
    let last = inputs.sections.last().expect("sections");
    assert_eq!(last.heading, "Handoff", "{:?}", inputs.sections);
    let handoff: String = inputs.prompt.chars().skip(last.start).collect();
    assert!(handoff.starts_with("Handoff:"), "{handoff}");
    assert_eq!(inputs.sections.iter().map(|section| section.length).sum::<usize>(), inputs.prompt.chars().count());
    assert_eq!(inputs.settings.session.as_ref().map(|session| session.mode.as_str()), Some("new"));
}

/// DEV-603: a session idle for less than `continue_within_minutes` (default 55) resumes, and the job log says so.
#[test]
fn session_continue_resumes_a_session_used_within_the_time() {
    let harness = harness("", &[]);
    harness.run_agent_job(&[]).success();
    age_session(&harness, 50);
    let notes = continue_job(&harness);
    assert!(notes.iter().any(|note| note.contains("last used 50 minutes ago (within continue_within_minutes, 55)")), "{notes:?}");
    let log = harness.log();
    assert_eq!(log.matches("\"method\":\"session/new\"").count(), 1, "{log}");
    assert!(log.contains("\"method\":\"session/resume\"") && !log.contains("Handoff:"), "{log}");
}

/// The header of the job's log, where `lotar agent status`, the job list and the timeline read a job of another process.
fn log_header(harness: &Harness, job_id: &str) -> serde_json::Value {
    let logs = harness.fixtures.tasks_root.join("@agent-logs");
    let log = std::fs::read_dir(&logs)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| is_job_log(path))
        .map(|path| std::fs::read_to_string(path).unwrap_or_default())
        .find(|log| log.contains(job_id))
        .expect("the job's log");
    serde_json::from_str(log.lines().next().unwrap_or_default()).unwrap()
}

/// DEV-672: a merge that continued the reviewer's opus session showed the merge profile's sonnet. A job that resumes a
/// session shows the model and effort the session runs on; one that starts its own shows its profile's.
#[test]
fn a_continued_session_shows_the_model_and_effort_it_runs_on() {
    let harness = harness("    model: sonnet\n", &[]);
    harness.run_agent_job(&["--model", "opus", "--effort", "high"]).success();
    let shown = |job: &str| AgentJobService::get_job(job).map(|job| (job.model, job.effort)).unwrap();
    let opus = (Some("opus".to_string()), Some("high".to_string()));
    AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
    let req = AgentJobCreateRequest {
        ticket_id: "TEST-1".into(),
        prompt: "Merge it".into(),
        agent: Some("fixer".into()),
        session: Some(lotar::config::types::AgentSession::Continue),
        ..Default::default()
    };
    let continued = AgentJobService::start_job_with_tasks_dir(req, harness.fixtures.tasks_root.as_path()).unwrap().id;
    wait_for("the job's end", || status(&continued) == "completed");
    wait_for_jobs_to_end(&harness.fixtures.tasks_root);
    assert!(harness.log().contains("\"method\":\"session/resume\""), "{}", harness.log());
    assert_eq!(shown(&continued), opus, "the job shows the session's model, not its profile's");
    let header = log_header(&harness, &continued);
    assert_eq!((header["model"].as_str(), header["effort"].as_str()), (Some("opus"), Some("high")), "{header}");
    let own = harness.start();
    wait_for("the job's end", || status(&own) == "completed");
    assert_eq!(shown(&own), (Some("sonnet".to_string()), None), "a new session runs on the profile's model");
    assert_eq!(log_header(&harness, &own)["model"].as_str(), Some("sonnet"));
}

/// DEV-603: a session idle for longer than `continue_within_minutes` is not resumed: the job starts a new session and
/// its prompt carries a handoff with the ticket's newest comments.
#[test]
fn session_continue_starts_a_new_session_with_a_handoff_after_the_time() {
    let harness = harness("    continue_within_minutes: 30\n", &[]);
    harness.run_agent_job(&[]).success();
    let mut storage = harness.fixtures.create_storage();
    TaskService::add_comment(&mut storage, "TEST-1", "Review: blocking, the test is missing").unwrap();
    age_session(&harness, 31);
    let (job, notes) = continue_job_with_id(&harness);
    let fresh = "last used 31 minutes ago, not within continue_within_minutes (30); this job starts a new one with a handoff";
    assert!(notes.iter().any(|note| note.contains(fresh)), "{notes:?}");
    let log = harness.log();
    assert_eq!(log.matches("\"method\":\"session/new\"").count(), 2, "{log}");
    assert!(!log.contains("\"method\":\"session/resume\""), "{log}");
    assert!(log.contains("Handoff:") && log.contains("Review: blocking, the test is missing"), "the handoff reaches the agent: {log}");
    assert_recorded_handoff(&harness, &job);
}

/// DEV-757: the agent refuses to resume the session (Claude never wrote its transcript), so the continue job starts a
/// new session with the handoff instead of failing, and its log names the session and the error.
#[test]
fn a_continue_job_whose_session_cant_be_resumed_starts_a_new_one_with_a_handoff() {
    let harness = harness("", &[("FAKE_NO_RESUME", "1".into())]);
    harness.run_agent_job(&[]).success();
    let mut storage = harness.fixtures.create_storage();
    TaskService::add_comment(&mut storage, "TEST-1", "Review: blocking, the test is missing").unwrap();
    let (job, notes) = continue_job_with_id(&harness);
    let note = notes.iter().find(|note| note.contains("could not be resumed")).unwrap_or_else(|| panic!("{notes:?}"));
    assert!(note.contains("-TEST-1-fixer") && note.contains("Resource not found: sessionId fake-1"), "{note}");
    let log = harness.log();
    assert!(log.contains("\"method\":\"session/resume\""), "it tried to resume first: {log}");
    assert_eq!(log.matches("\"method\":\"session/new\"").count(), 2, "{log}");
    assert!(log.contains("Handoff:") && log.contains("could not be resumed") && log.contains("Review: blocking, the test is missing"), "{log}");
    let sessions = harness.root().join("harnessmux/state/sessions");
    let kept = std::fs::read_dir(&sessions)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .any(|path| path.to_string_lossy().strip_suffix(".events.jsonl").is_some_and(|name| name.contains("-TEST-1-fixer.")));
    assert!(kept, "the session it couldn't continue keeps its event log");
    assert_recorded_handoff(&harness, &job);
}

/// DEV-734: lotar dies during a claude job's turn and the agent refuses to resume the session, so the job taken over
/// ends paused, not failed, and runs again first in the queue in a new session (`t3` jobs fail there: DEV-738).
#[test]
fn a_taken_over_job_whose_session_cant_be_resumed_runs_again() {
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let hold = std::env::temp_dir().join(format!("lotar-dev738-hold-{}", std::process::id()));
    let _ = std::fs::remove_file(&hold);
    let harness = harness("", &[("FAKE_HOLD", hold.display().to_string()), ("FAKE_NO_RESUME", "1".into())]);
    let mut lotar = std::process::Command::new(crate::common::lotar_bin());
    lotar
        .env_remove("RUST_TEST_THREADS")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .current_dir(harness.root())
        .args(["agent", "run", "TEST-1", "Fix it", "--agent", "fixer", "--wait"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut lotar = lotar.spawn().unwrap();
    let tasks_dir = harness.fixtures.tasks_root.clone();
    let session_known = || lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_some_and(|job| job.session_id.is_some());
    wait_for("the turn to start", || hold.exists() && session_known());
    lotar.kill().unwrap();
    lotar.wait().unwrap();
    let _ = std::fs::remove_file(&hold);
    AgentJobService::recover_orphaned_jobs(&tasks_dir);
    let job_id = lotar::services::agent_active_jobs::list(&tasks_dir).first().map(|job| job.job_id.clone()).unwrap_or_default();
    wait_for("the job's end", || AgentJobService::job_settled(&job_id) && status(&job_id) != "running");
    let job = AgentJobService::get_job(&job_id).unwrap();
    assert_eq!(job.status, "paused", "{job:?}");
    let reason = job.summary.or(job.last_message).unwrap_or_default();
    assert!(reason.contains("could not be resumed") && reason.contains("runs again in a new session"), "{reason}");
    let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
    let retry = pending.iter().find(|entry| entry.ticket_id == "TEST-1").unwrap_or_else(|| panic!("the job is queued again: {pending:?}"));
    assert_eq!((retry.agent.as_str(), retry.prompt.as_str()), ("fixer", "Fix it"), "{retry:?}");
    assert_eq!(retry.session, Some(lotar::config::types::AgentSession::Fresh), "{retry:?}");
}

/// DEV-777: an agent that refuses `initialize` on resume (not `session/resume`) fails the continue job; the session
/// keeps its name and no new one takes its place.
#[test]
fn a_continue_job_whose_agent_refuses_initialize_fails_and_keeps_the_session() {
    let no_init = TestFixtures::new();
    let flag = no_init.get_temp_path().join("no-init");
    let harness = harness("", &[("FAKE_NO_INIT", flag.display().to_string())]);
    harness.run_agent_job(&[]).success();
    std::fs::write(&flag, "").unwrap();
    AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
    let req = AgentJobCreateRequest {
        ticket_id: "TEST-1".into(),
        prompt: "Rework it".into(),
        agent: Some("fixer".into()),
        session: Some(lotar::config::types::AgentSession::Continue),
        ..Default::default()
    };
    let job = AgentJobService::start_job_with_tasks_dir(req, harness.fixtures.tasks_root.as_path()).unwrap().id;
    wait_for("the job's failure", || status(&job) == "failed");
    let message = AgentJobService::get_job(&job).and_then(|job| job.last_message).unwrap_or_default();
    assert!(message.starts_with("Could not start the claude session ") && message.contains("Authentication required"), "{message}");
    let notes: Vec<String> = AgentJobService::events_for(&job).into_iter().filter_map(|event| event.message).collect();
    assert!(!notes.iter().any(|note| note.contains("could not be resumed")), "{notes:?}");
    let log = harness.log();
    assert_eq!(log.matches("\"method\":\"session/new\"").count(), 1, "no new session: {log}");
    let sessions = harness.root().join("harnessmux/state/sessions");
    let files: Vec<String> = std::fs::read_dir(&sessions).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert!(files.iter().any(|file| file.ends_with("-TEST-1-fixer.json")), "the session keeps its name: {files:?}");
    assert!(!files.iter().any(|file| file.contains("-TEST-1-fixer.20")), "not kept as <name>.<last used>: {files:?}");
}

/// DEV-757: a session start that fails for another reason than the session (here the agent's program is gone) still
/// fails the continue job, and no new session takes the old one's place.
#[test]
fn a_continue_job_whose_agent_cant_start_still_fails() {
    let harness = harness("", &[]);
    harness.run_agent_job(&[]).success();
    let agents = harness.root().join("harnessmux/config/agents.toml");
    std::fs::write(&agents, format!("[agents.claude]\ncommand = [\"{}\"]\n", harness.root().join("missing-agent").display())).unwrap();
    AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
    let req = AgentJobCreateRequest {
        ticket_id: "TEST-1".into(),
        prompt: "Rework it".into(),
        agent: Some("fixer".into()),
        session: Some(lotar::config::types::AgentSession::Continue),
        ..Default::default()
    };
    let job = AgentJobService::start_job_with_tasks_dir(req, harness.fixtures.tasks_root.as_path()).unwrap().id;
    wait_for("the job's failure", || status(&job) == "failed");
    let message = AgentJobService::get_job(&job).and_then(|job| job.last_message).unwrap_or_default();
    assert!(message.starts_with("Could not start the claude session "), "{message}");
    let notes: Vec<String> = AgentJobService::events_for(&job).into_iter().filter_map(|event| event.message).collect();
    assert!(!notes.iter().any(|note| note.contains("could not be resumed")), "{notes:?}");
    let sessions = harness.root().join("harnessmux/state/sessions");
    let kept = std::fs::read_dir(&sessions).unwrap().any(|entry| {
        let file = entry.unwrap().file_name().to_string_lossy().to_string();
        file.strip_suffix(".events.jsonl").or_else(|| file.strip_suffix(".json")).is_some_and(|name| name.contains("-TEST-1-fixer."))
    });
    assert!(!kept, "the old session stays as it was");
}

/// DEV-611: the new session takes the skipped one's name, so the skipped round's event log is kept under
/// `<name>.<last used>` first. The handoff names it, and the next job's earlier sessions list it.
#[test]
fn a_skipped_session_is_kept_and_the_handoff_names_its_event_log() {
    let harness = harness("    continue_within_minutes: 30\n", &[("FAKE_REPLY", "First round".into())]);
    harness.run_agent_job(&[]).success();
    age_session(&harness, 31);
    continue_job(&harness);
    let sessions = harness.root().join("harnessmux/state/sessions");
    let kept = std::fs::read_dir(&sessions)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().strip_suffix(".events.jsonl").is_some_and(|name| name.contains("-TEST-1-fixer.")))
        .expect("the skipped session's event log is kept");
    assert!(std::fs::read_to_string(&kept).unwrap().contains("First round 1"), "the kept log holds the first round's reply");
    let kept_name = kept.file_name().unwrap().to_string_lossy().trim_end_matches(".events.jsonl").to_string();
    let record: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(sessions.join(format!("{kept_name}.json"))).unwrap()).unwrap();
    assert_eq!(record["state"], "ended", "nobody resumes a kept round: {record:#}");
    let kept_path = kept.display().to_string();
    let log = harness.log();
    assert!(
        log.contains("Handoff:")
            && log.contains(&format!(
                "Its event log, one JSON object per line (`message` events are the agent's replies, `tool.started` its tool calls): {kept_path}"
            )),
        "{log}"
    );

    // The next job, within the time, resumes the new session and lists the kept round among the earlier ones.
    continue_job(&harness);
    let log = harness.log();
    let last_prompt = log.lines().rfind(|line| line.contains("\"method\":\"session/prompt\"")).unwrap_or_default();
    assert!(last_prompt.contains("Earlier agent sessions on this ticket") && last_prompt.contains(&format!("{kept_name} (claude agent")), "{last_prompt}");
    assert!(!last_prompt.contains("Handoff:"), "{last_prompt}");
}

/// DEV-621: keeping the skipped session fails (its kept event log's name is taken by a folder), so the job fails and
/// starts no session, and the old session's record and event log stay where they are.
#[test]
fn a_failed_keep_fails_the_job_and_starts_no_session() {
    let harness = harness("    continue_within_minutes: 30\n", &[("FAKE_REPLY", "First round".into())]);
    harness.run_agent_job(&[]).success();
    age_session(&harness, 31);
    let sessions = harness.root().join("harnessmux/state/sessions");
    let old = std::fs::read_dir(&sessions)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().ends_with("-TEST-1-fixer.json"))
        .expect("the fixer session");
    let record: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&old).unwrap()).unwrap();
    let name = record["name"].as_str().unwrap().to_string();
    let stamp = time::parse_rfc3339(record["last_used"].as_str().unwrap()).unwrap().strftime("%Y%m%dT%H%M%SZ").to_string();
    let base: String = name.chars().take(64 - stamp.len() - 1).collect();
    std::fs::create_dir(sessions.join(format!("{base}.{stamp}.events.jsonl"))).unwrap();

    AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
    let req = AgentJobCreateRequest {
        ticket_id: "TEST-1".into(),
        prompt: "Rework it".into(),
        agent: Some("fixer".into()),
        session: Some(lotar::config::types::AgentSession::Continue),
        ..Default::default()
    };
    let job = AgentJobService::start_job_with_tasks_dir(req, harness.fixtures.tasks_root.as_path()).unwrap().id;
    wait_for("the job's failure", || status(&job) == "failed");
    let message = AgentJobService::get_job(&job).and_then(|job| job.last_message).unwrap_or_default();
    assert!(message.starts_with(&format!("Could not keep the session {name} before a new one replaces it: ")), "{message}");
    assert_eq!(harness.log().matches("\"method\":\"session/new\"").count(), 1, "no new session starts");
    let records: Vec<PathBuf> =
        std::fs::read_dir(&sessions).unwrap().map(|entry| entry.unwrap().path()).filter(|path| path.extension().is_some_and(|ext| ext == "json")).collect();
    assert_eq!(records, vec![old.clone()], "no new or kept session record");
    let after: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&old).unwrap()).unwrap();
    assert_eq!(after, record, "the old record is unchanged");
    let events = std::fs::read_to_string(sessions.join(format!("{name}.events.jsonl"))).unwrap();
    assert!(events.contains("First round 1"), "the old event log stays: {events}");
}

/// The second review of DEV-503: session names are machine-wide, so two repositories with the same ticket and profile
/// must not share one. `continue` in the second checkout starts its own session.
#[test]
fn checkouts_with_the_same_ticket_and_profile_keep_their_own_sessions() {
    let first = harness("", &[]);
    first.run_agent_job(&[]).success();
    // A second checkout with its own TEST-1 and fixer profile, on the same harnessmux home and fake agent.
    let second = TestFixtures::new();
    let log = second.get_temp_path().join("fake.log");
    second.create_config_in_dir(
        &second.tasks_root,
        &format!("default:\n  project: TEST\nagents:\n  fixer:\n    runner: claude\n    env:\n      FAKE_LOG: \"{}\"\n", log.display()),
    );
    let lotar = |args: &[&str]| {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(second.get_temp_path()).env("LOTAR_TASKS_DIR", &second.tasks_root).args(args);
        cmd.assert().success();
    };
    lotar(&["add", "Session job"]);
    lotar(&["agent", "run", "TEST-1", "Fix it", "--agent", "fixer", "--session", "continue", "--wait"]);
    let log = std::fs::read_to_string(&log).unwrap();
    assert!(log.contains("\"method\":\"session/new\"") && !log.contains("\"method\":\"session/resume\""), "{log}");
    let sessions = std::fs::read_dir(first.root().join("harnessmux/state/sessions"))
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().file_name().to_string_lossy().ends_with("-TEST-1-fixer.json"))
        .count();
    assert_eq!(sessions, 2, "one session per checkout");
}

#[test]
fn an_error_the_agent_sends_as_its_reply_fails_the_job() {
    let harness = harness("", &[("FAKE_REPLY", "Error: model_not_found:".into())]);
    harness.run_agent_job(&[]).failure();
}

/// DEV-512: a profile's `command` and `args` start its agent instead of the agent table's command.
#[test]
fn a_profile_command_starts_the_agent_with_its_args() {
    let scratch = tempfile::tempdir().unwrap();
    let own = scratch.path().join("own-agent.sh");
    let harness = harness(&format!("    command: {}\n    args: [\"from the profile\"]\n", own.display()), &[]);
    let fake = harness.root().join("fake-acp.sh");
    std::fs::write(&own, format!("#!/bin/sh\nFAKE_REPLY=\"Own agent, $1,\" exec \"{}\"\n", fake.display())).unwrap();
    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o755)).unwrap();
    harness.run_agent_job(&[]).success().stdout(predicate::str::contains("Own agent, from the profile, 1"));
}

/// DEV-986, DEV-1381: a review profile on codex, with a codex program of its own and a claude usage fallback. Under a
/// two-hour codex hold the worker runs the review at once on the claude agent, not the profile's codex program, in a
/// fresh session, and the job's record and log say so. A run that names claude itself is no fallback.
#[test]
fn a_held_review_runs_on_its_claude_fallback() {
    let harness = harness("", &[]);
    let root = harness.root().to_path_buf();
    let fake = root.join("fake-acp.sh");
    let wrapper = |name: &str, reply: &str| {
        let path = root.join(name);
        std::fs::write(&path, format!("#!/bin/sh\nFAKE_REPLY=\"{reply}\" exec \"{}\"\n", fake.display())).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let claude = wrapper("claude-agent.sh", "Claude agent");
    let own_codex = wrapper("own-codex.sh", "Own codex");
    std::fs::write(root.join("harnessmux/config/agents.toml"), format!("[agents.claude]\ncommand = [\"{}\"]\n", claude.display())).unwrap();
    harness.fixtures.create_config_in_dir(
        &harness.fixtures.tasks_root,
        &format!(
            "default:\n  project: TEST\nagents:\n  reviewer:\n    runner: codex\n    model: gpt-6.2-sol\n    command: {}\n    usage_fallback:\n      provider: claude\n      model: opus\n    env:\n      FAKE_LOG: \"{}\"\n",
            own_codex.display(),
            harness.log.display()
        ),
    );
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let cli = |args: &[&str]| crate::common::lotar_cmd().unwrap().current_dir(&root).args(args).assert().success();
    let after = |hours: i64| Timestamp::now().saturating_add(SignedDuration::from_hours(hours)).unwrap().to_string();

    cli(&["agent", "queue", "hold", "codex", "--until", &after(2)]);
    cli(&["agent", "run", "TEST-1", "Review it", "--agent", "reviewer"]);
    // The worker runs until the queue is empty.
    let mut worker = std::process::Command::new(crate::common::lotar_bin())
        .current_dir(&root)
        .args(["agent", "worker"])
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env_remove("LOTAR_AGENT_QUEUE_DISABLE_WORKER")
        .spawn()
        .unwrap();
    wait_for("the worker to run the review and exit", || worker.try_wait().unwrap().is_some());
    wait_for_jobs_to_end(&harness.fixtures.tasks_root);
    let log = harness.log();
    assert_eq!(log.matches("\"method\":\"session/new\"").count(), 1, "one fresh session: {log}");
    assert!(!log.contains("session/resume") && !log.contains("session/load"), "{log}");
    let logs = job_logs(&harness.fixtures);
    assert!(logs.contains("Claude agent 1") && !logs.contains("Own codex"), "the claude agent ran, not the codex program: {logs}");
    assert!(logs.contains("Runs on @reviewer's usage fallback, claude with opus") && logs.contains("codex is held"), "{logs}");
    let header: serde_json::Value = serde_json::from_str(logs.lines().find(|line| line.starts_with(r#"{"type":"header""#)).unwrap()).unwrap();
    assert_eq!((header["runner"].as_str(), header["model"].as_str()), (Some("claude"), Some("opus")), "{header}");

    cli(&["agent", "queue", "hold", "codex", "--until", "2000-01-01T00:00:00Z"]);
    cli(&["agent", "run", "TEST-1", "Review it on Claude", "--agent", "reviewer", "--provider", "claude", "--model", "opus", "--wait"]);
    let logs = job_logs(&harness.fixtures);
    assert_eq!(logs.matches("\"summary\":\"Claude agent").count(), 2, "{logs}");
    assert_eq!(logs.matches("usage fallback").count(), 1, "a provider the run names is no fallback: {logs}");
}

#[test]
fn a_message_runs_as_the_next_turn_of_the_same_job() {
    let harness = harness("", &[("FAKE_SLOW", "1".into()), ("FAKE_TOOL", "1".into())]);
    let job = harness.start();
    wait_for("the first prompt", || harness.log().contains("\"method\":\"session/prompt\""));
    AgentJobService::send_message(&job, "pineapple").expect("message accepted");
    wait_for("the job's end", || status(&job) == "completed");
    let log = harness.log();
    assert_eq!(log.matches("\"method\":\"session/prompt\"").count(), 2, "{log}");
    assert!(log.contains("pineapple"));
    let job = AgentJobService::get_job(&job).unwrap();
    assert_eq!(job.last_message.as_deref(), Some("Done 2"));
    assert_eq!(job.usage.as_ref().and_then(|usage| usage.turns), Some(2));
    assert_eq!(job.usage.as_ref().and_then(|usage| usage.input_tokens), Some(24), "input counts cached tokens");
    let events = AgentJobService::events_for(&job.id);
    assert!(events.iter().any(|e| e.kind == "agent_job_input" && e.message.as_deref() == Some("pineapple")));
    let tools: Vec<_> = events.iter().filter(|e| e.kind == "agent_job_tool").filter_map(|e| e.tool.as_ref()).map(|tool| tool.title.clone()).collect();
    assert!(tools.iter().any(|title| title == "Read notes.md"), "tool paths are relative: {tools:?}");
}

#[test]
fn a_permission_request_is_a_question_in_the_job_until_it_is_answered() {
    let harness = harness("    on_permission: ask\n", &[("FAKE_ASK", "1".into())]);
    let job = harness.start();
    wait_for("the question", || AgentJobService::get_job(&job).is_some_and(|job| job.question.is_some()));
    let question = AgentJobService::get_job(&job).unwrap().question.unwrap();
    assert_eq!(question.title, "Edit notes.md");
    assert_eq!(question.options.iter().map(|option| option.id.as_str()).collect::<Vec<_>>(), ["allow", "reject"]);

    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let answer = |id: &str, request: &str, option: &str| {
        let body = serde_json::json!({"id": id, "request": request, "option": option});
        let response = api.handle_request(&lotar::api_server::HttpRequest {
            method: "POST".into(),
            path: "/api/jobs/answer".into(),
            query: Default::default(),
            headers: Default::default(),
            body: serde_json::to_vec(&body).unwrap(),
        });
        (response.status, serde_json::from_slice::<serde_json::Value>(&response.body).unwrap())
    };
    for (id, request, option, reason) in [
        ("no-such-job", question.request.as_str(), "reject", "Job not found"),
        (job.as_str(), "no-such-request", "reject", "no open question with this request id"),
        (job.as_str(), question.request.as_str(), "maybe", "Unknown option 'maybe'; use one of: allow, reject"),
    ] {
        let (code, body) = answer(id, request, option);
        assert_eq!(code, 400, "{body}");
        assert!(body.to_string().contains(reason), "{body}");
        let open = AgentJobService::get_job(&job).unwrap().question.expect("the question stays open");
        assert_eq!(open.request, question.request);
        assert!(!harness.log().contains("optionId"), "the agent got no answer: {}", harness.log());
    }
    let (code, body) = answer(&job, &question.request, "reject");
    assert_eq!(code, 200, "{body}");
    assert_eq!((&body["data"]["accepted"], &body["data"]["job"]["id"]), (&true.into(), &job.as_str().into()), "{body}");
    wait_for("the job's end", || status(&job) == "completed");
    assert!(harness.log().contains("\"optionId\":\"reject\""), "{}", harness.log());
    assert!(AgentJobService::get_job(&job).unwrap().question.is_none());
}

/// Posts `body` to a job route of this process: the status and the JSON answer.
fn post_job(route: &str, body: &serde_json::Value) -> (u16, serde_json::Value) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".into(),
        path: format!("/api/jobs/{route}"),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    });
    (response.status, serde_json::from_slice(&response.body).unwrap())
}

impl Harness {
    /// `lotar agent run TEST-1 --agent <agent> --wait` in a process of its own.
    fn spawn_job(&self, agent: &str) -> std::process::Child {
        std::process::Command::new(crate::common::lotar_bin())
            .env_remove("RUST_TEST_THREADS")
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .current_dir(self.root())
            .args(["agent", "run", "TEST-1", "Fix it", "--agent", agent, "--wait"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    /// The id of the job another process runs, once `ready` holds for its record.
    fn job_elsewhere(&self, ready: impl Fn(&lotar::services::agent_active_jobs::ActiveJob) -> bool) -> String {
        let mut id = String::new();
        wait_for("the other process's job", || {
            let job = lotar::services::agent_active_jobs::list(&self.fixtures.tasks_root).into_iter().find(|job| ready(job));
            id = job.map(|job| job.job_id).unwrap_or_default();
            !id.is_empty()
        });
        id
    }
}

/// DEV-2175: `POST /api/jobs/message` and the MCP `agent_send_message` reach the session of a job another process runs.
#[test]
fn a_message_reaches_the_job_of_another_process() {
    // Each turn waits for its file, so both messages arrive while the job runs.
    let scratch = tempfile::tempdir().unwrap();
    let go = scratch.path().join("go");
    let hold = format!("while [ ! -f {} ] && {}; do sleep 0.05; done", go.display(), crate::common::while_this_test_runs());
    let harness = harness("", &[("FAKE_RUN", hold)]);
    let mut other = harness.spawn_job("fixer");
    let job = harness.job_elsewhere(|job| job.session_id.is_some());
    wait_for("the first prompt", || harness.log().contains("\"method\":\"session/prompt\""));

    let (code, body) = post_job("message", &serde_json::json!({"id": job, "message": " "}));
    assert_eq!(code, 400, "{body}");
    assert!(body.to_string().contains("Message cannot be empty"), "{body}");
    let (code, body) = post_job("message", &serde_json::json!({"id": job, "message": "pineapple"}));
    assert_eq!(code, 200, "{body}");
    assert_eq!(
        (&body["data"]["accepted"], &body["data"]["job"]["id"], &body["data"]["job"]["status"]),
        (&true.into(), &job.as_str().into(), &"running".into())
    );
    let sent = crate::common::mcp::tool_call(1, "agent_send_message", &serde_json::json!({"id": job, "message": "coconut"}));
    assert!(sent.get("error").is_none() && sent.to_string().contains(&job), "{sent}");

    std::fs::write(&go, "").unwrap();
    assert!(other.wait().unwrap().success());
    let log = harness.log();
    assert_eq!(log.matches("\"method\":\"session/prompt\"").count(), 3, "{log}");
    assert!(log.contains("pineapple") && log.contains("coconut"), "{log}");

    // The job ended: it is known, but takes no message or answer.
    for (route, body) in
        [("message", serde_json::json!({"id": job, "message": "late"})), ("answer", serde_json::json!({"id": job, "request": "p1", "option": "allow"}))]
    {
        let (code, body) = post_job(route, &body);
        assert_eq!(code, 400, "{body}");
        assert!(body.to_string().contains("Job is not running"), "{body}");
    }
    let late = crate::common::mcp::tool_call(1, "agent_send_message", &serde_json::json!({"id": job, "message": "late"}));
    assert!(late.to_string().contains("Job is not running"), "{late}");
}

/// DEV-2175: a question of a job another process runs has its options, also after a message, and
/// `POST /api/jobs/answer` hands the choice to its session.
#[test]
fn an_answer_reaches_the_job_of_another_process() {
    let harness = harness("    on_permission: ask\n", &[("FAKE_ASK", "1".into())]);
    let mut other = harness.spawn_job("fixer");
    let job = harness.job_elsewhere(|job| job.session_id.is_some());
    let tasks = harness.fixtures.tasks_root.clone();
    let asked = || AgentJobService::job_with_events_in(&tasks, &job).and_then(|(job, _)| job.question);
    wait_for("the question", || asked().is_some());
    let question = asked().unwrap();
    assert_eq!(question.title, "Edit notes.md");
    assert_eq!(question.options.iter().map(|option| option.id.as_str()).collect::<Vec<_>>(), ["allow", "reject"]);
    let listed = AgentJobService::list_jobs_in(&tasks).into_iter().find(|listed| listed.id == job).expect("listed");
    assert_eq!(listed.question.as_ref(), Some(&question));

    for (id, request, option, reason) in [
        ("no-such-job", question.request.as_str(), "reject", "Job not found"),
        (job.as_str(), "no-such-request", "reject", "no open question with this request id"),
        (job.as_str(), question.request.as_str(), "maybe", "Unknown option 'maybe'; use one of: allow, reject"),
    ] {
        let (code, body) = post_job("answer", &serde_json::json!({"id": id, "request": request, "option": option}));
        assert_eq!(code, 400, "{body}");
        assert!(body.to_string().contains(reason), "{body}");
        assert_eq!(asked().as_ref(), Some(&question), "the question stays open");
    }
    let (code, body) = post_job("answer", &serde_json::json!({"id": job, "request": question.request, "option": "reject"}));
    assert_eq!(code, 200, "{body}");
    assert_eq!((&body["data"]["accepted"], &body["data"]["job"]["id"]), (&true.into(), &job.as_str().into()), "{body}");
    assert!(other.wait().unwrap().success());
    assert!(harness.log().contains("\"optionId\":\"reject\""), "{}", harness.log());
    assert!(asked().is_none());
}

/// DEV-2175: a `command` job takes no messages, whichever process runs it, and a queued job isn't running yet.
#[test]
fn command_and_queued_jobs_of_another_process_say_why_they_take_no_message() {
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let scratch = tempfile::tempdir().unwrap();
    let go = scratch.path().join("go");
    let harness = harness("", &[]);
    let config = harness.fixtures.tasks_root.join("config.yml");
    let yaml = std::fs::read_to_string(&config).unwrap();
    let wait = format!("while [ ! -f {} ] && {}; do sleep 0.05; done", go.display(), crate::common::while_this_test_runs());
    std::fs::write(&config, format!("{yaml}  script:\n    runner: command\n    command: sh\n    args: [\"-c\", \"{wait}\"]\n")).unwrap();
    let refusals = |id: &str| {
        let (message_code, message) = post_job("message", &serde_json::json!({"id": id, "message": "hi"}));
        let (answer_code, answer) = post_job("answer", &serde_json::json!({"id": id, "request": "p1", "option": "allow"}));
        assert_eq!((message_code, answer_code), (400, 400), "{message} {answer}");
        let mcp = crate::common::mcp::tool_call(1, "agent_send_message", &serde_json::json!({"id": id, "message": "hi"}));
        [message.to_string(), answer.to_string(), mcp.to_string()]
    };

    let req = AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "Fix it".into(), agent: Some("fixer".into()), ..Default::default() };
    let id = AgentJobService::queue_job(req, &harness.fixtures.tasks_root).unwrap().id;
    assert!(refusals(&id).iter().all(|text| text.contains("Job is not running")), "{:?}", refusals(&id));
    AgentJobService::cancel_job_in(&harness.fixtures.tasks_root, &id).unwrap();

    let mut other = harness.spawn_job("script");
    let job = harness.job_elsewhere(|job| !job.in_setup);
    assert!(refusals(&job).iter().all(|text| text.contains("The command runner does not take messages")), "{:?}", refusals(&job));
    std::fs::write(&go, "").unwrap();
    assert!(other.wait().unwrap().success());
    assert!(refusals("job-no-such").iter().all(|text| text.contains("Job not found")), "{:?}", refusals("job-no-such"));
}

#[test]
fn cancelling_a_job_cancels_its_sessions_turn() {
    let hold = std::env::temp_dir().join(format!("lotar-dev503-hold-{}", std::process::id()));
    let _ = std::fs::remove_file(&hold);
    let harness = harness("", &[("FAKE_HOLD", hold.to_string_lossy().to_string())]);
    let job = harness.start();
    wait_for("the held prompt", || hold.exists());
    AgentJobService::cancel_job(&job).unwrap();
    wait_for("the cancel", || harness.log().contains("\"method\":\"session/cancel\""));
    assert_eq!(status(&job), "cancelled");
    wait_for("the job's end", || AgentJobService::job_settled(&job));
    let _ = std::fs::remove_file(&hold);
}

/// DEV-682: an agent that sends nothing for the profile's stall_timeout_seconds has its turn cancelled, and the job
/// fails as stalled, so `job_failed` rules decide.
#[test]
fn a_silent_agent_fails_its_job_as_stalled() {
    let root = tempfile::tempdir().unwrap();
    let hold = root.path().join("hold");
    let harness = harness("    stall_timeout_seconds: 1\n", &[("FAKE_HOLD", hold.to_string_lossy().to_string())]);
    let job = harness.start();
    wait_for("the job's failure", || status(&job) == "failed");
    assert!(hold.exists(), "the agent held its prompt");
    let summary = AgentJobService::get_job(&job).unwrap().summary.unwrap_or_default();
    assert!(summary.starts_with("Stalled: the agent sent nothing for 1s"), "{summary}");
    wait_for("the cancel", || harness.log().contains("\"method\":\"session/cancel\""));
}

/// DEV-1195: a stalled job whose agent ignores the cancel ends the agent's process, and a later `session: continue`
/// job resumes the session in a new agent process instead of queuing behind the hung turn.
#[test]
fn a_stalled_job_ends_its_hung_agent_and_a_continue_job_gets_a_turn() {
    let root = tempfile::tempdir().unwrap();
    let hold = root.path().join("hold");
    let pid_file = root.path().join("agent.pid");
    let harness = harness(
        "    stall_timeout_seconds: 1\n",
        &[("FAKE_HOLD", hold.to_string_lossy().to_string()), ("FAKE_DEAF_CANCEL", "1".into()), ("FAKE_PID", pid_file.to_string_lossy().to_string())],
    );
    let job = harness.start();
    wait_for("the job's failure", || status(&job) == "failed");
    wait_for_jobs_to_end(&harness.fixtures.tasks_root);
    let pid = std::fs::read_to_string(&pid_file).expect("the agent started").trim().to_string();
    let running = || std::process::Command::new("kill").args(["-0", &pid]).status().is_ok_and(|status| status.success());
    assert!(settle(|| !running()), "the hung agent {pid} still runs after its job failed");
    let (next, notes) = continue_job_with_id(&harness);
    assert_eq!(status(&next), "completed", "{notes:?}");
    let log = harness.log();
    assert_eq!(log.matches("\"method\":\"session/new\"").count(), 1, "{log}");
    assert!(log.contains("\"method\":\"session/resume\""), "the continue job resumed the session in a new agent: {log}");
}

/// DEV-1046: an agent that never starts its session fails the job after `LOTAR_AGENT_SESSION_START_TIMEOUT_SECONDS`,
/// with its reason, so `job_failed` rules decide; until then the job's record says it is starting. Its provider is
/// held once `agent.provider_health.failures` starts failed, so the next jobs run on their usage fallback (DEV-1177,
/// DEV-1382).
#[test]
fn an_agent_that_never_starts_its_session_fails_its_job() {
    let _limit = EnvVarGuard::set("LOTAR_AGENT_SESSION_START_TIMEOUT_SECONDS", "2");
    let harness = harness("", &[("FAKE_MUTE_INIT", "1".into())]);
    let config = harness.fixtures.tasks_root.join("config.yml");
    let yaml = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{yaml}agent:\n  provider_health:\n    failures: 1\n")).unwrap();
    let job = harness.start();
    let tasks = harness.fixtures.tasks_root.clone();
    let starting = || lotar::services::agent_active_jobs::find(&tasks, &job).and_then(|record| record.starting_since);
    wait_for("the starting state", || starting().is_some() || status(&job) == "failed");
    wait_for("the job's failure", || status(&job) == "failed");
    let summary = AgentJobService::get_job(&job).unwrap().summary.unwrap_or_default();
    assert!(summary.contains("the claude agent did not start its session within 2s"), "{summary}");
    assert!(harness.log().contains("\"method\":\"initialize\""), "the agent was asked to start");
    let held = AgentQueueService::pauses(&tasks);
    let hold = held.iter().find(|pause| pause.start_failed && pause.provider.as_deref() == Some("claude"));
    assert!(hold.is_some_and(|hold| hold.message.starts_with("failing: ") && hold.message.contains("did not start its session")), "{held:?}");
}

/// DEV-1357: a turn whose model the provider refused (the error as the reply, no tool call, no tokens) fails the job
/// as a start that never came: the review rules' start-failure retry matches its error, and its provider is held once
/// `agent.provider_health.failures` failures happen (DEV-1382).
#[test]
fn a_turn_whose_model_the_provider_refused_fails_its_job_as_a_failed_start() {
    let refusal = "The 'gpt-6.3-astra' model is not supported when using Codex with a ChatGPT account.";
    let harness = harness("", &[("FAKE_REPLY", refusal.into()), ("FAKE_NO_USAGE", "1".into())]);
    let config = harness.fixtures.tasks_root.join("config.yml");
    let yaml = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{yaml}agent:\n  provider_health:\n    failures: 1\n")).unwrap();
    let job = harness.start();
    wait_for("the job's failure", || status(&job) == "failed");
    let summary = AgentJobService::get_job(&job).unwrap().summary.unwrap_or_default();
    // `.tasks/DEV/automation.yml`: "Review session did not start: start it once more".
    assert!(summary.contains("the claude agent did not start its session"), "{summary}");
    assert!(summary.contains(refusal), "{summary}");
    let held = AgentQueueService::pauses(&harness.fixtures.tasks_root);
    let hold = held.iter().find(|pause| pause.start_failed && pause.provider.as_deref() == Some("claude"));
    assert!(hold.is_some_and(|hold| hold.message.starts_with("failing: ") && hold.message.contains("did not start its session")), "{held:?}");
}

/// DEV-1357: lotar dies during the turn of a job its claude profile runs on codex (`--provider`, as a usage fallback
/// does), and the turn of the job taken over ends refused: the job fails as a start that never came and codex, the
/// provider it ran on, is held, so the retry takes its usage fallback (DEV-1177, DEV-1382).
#[test]
fn a_taken_over_turn_whose_model_the_provider_refused_holds_its_provider() {
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let refusal = "The 'gpt-6.3-astra' model is not supported when using Codex with a ChatGPT account.";
    let scratch = tempfile::tempdir().unwrap();
    let hold = scratch.path().join("hold");
    let harness = harness("", &[("FAKE_HOLD", hold.display().to_string()), ("FAKE_REPLY", refusal.into()), ("FAKE_NO_USAGE", "1".into())]);
    let config = harness.fixtures.tasks_root.join("config.yml");
    let yaml = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{yaml}agent:\n  provider_health:\n    failures: 1\n")).unwrap();
    let mut lotar = std::process::Command::new(crate::common::lotar_bin());
    lotar
        .env_remove("RUST_TEST_THREADS")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .current_dir(harness.root())
        .args(["agent", "run", "TEST-1", "Fix it", "--agent", "fixer", "--provider", "codex", "--wait"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut lotar = lotar.spawn().unwrap();
    let tasks_dir = harness.fixtures.tasks_root.clone();
    let session_known = || lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_some_and(|job| job.session_id.is_some());
    wait_for("the turn to start", || hold.exists() && session_known());
    lotar.kill().unwrap();
    lotar.wait().unwrap();
    // The hold file stays: the resumed agent answers the prompt that continues the turn at once.
    AgentJobService::recover_orphaned_jobs(&tasks_dir);
    let job_id = lotar::services::agent_active_jobs::list(&tasks_dir).first().map(|job| job.job_id.clone()).unwrap_or_default();
    wait_for("the job's end", || AgentJobService::job_settled(&job_id) && status(&job_id) != "running");
    let job = AgentJobService::get_job(&job_id).unwrap();
    assert_eq!(job.status, "failed", "{job:?}");
    let summary = job.summary.unwrap_or_default();
    assert!(summary.contains("the codex agent did not start its session") && summary.contains(refusal), "{summary}");
    let held = AgentQueueService::pauses(&tasks_dir);
    let codex_hold = held.iter().find(|pause| pause.start_failed && pause.provider.as_deref() == Some("codex"));
    assert!(codex_hold.is_some_and(|hold| hold.message.starts_with("failing: ") && hold.message.contains("did not start its session")), "{held:?}");
    assert!(!held.iter().any(|pause| pause.provider.as_deref() == Some("claude")), "{held:?}");
}

/// DEV-1046: a job cancelled while its agent's session starts ends cancelled at once.
#[test]
fn a_job_cancelled_while_its_session_starts_ends_cancelled() {
    let harness = harness("", &[("FAKE_MUTE_INIT", "1".into())]);
    let job = harness.start();
    let tasks = harness.fixtures.tasks_root.clone();
    wait_for("the starting state", || lotar::services::agent_active_jobs::find(&tasks, &job).and_then(|record| record.starting_since).is_some());
    AgentJobService::cancel_job(&job).unwrap();
    wait_for("the job's end", || AgentJobService::job_settled(&job));
    assert_eq!(status(&job), "cancelled");
}

/// DEV-695: a ticket set Done while its job's agent holds a prompt cancels the job once the grace is over
/// (`LOTAR_TEST_MOVED_ON_GRACE_MS` shortens it from 120s), and the job's log says so twice: when it was seen and
/// at the cancel.
#[test]
fn a_job_whose_ticket_goes_done_mid_run_ends_cancelled() {
    let root = tempfile::tempdir().unwrap();
    let hold = root.path().join("hold");
    let _grace = EnvVarGuard::set("LOTAR_TEST_MOVED_ON_GRACE_MS", "300");
    let harness = harness("", &[("FAKE_HOLD", hold.to_string_lossy().to_string())]);
    let job = harness.start();
    wait_for("the held prompt", || hold.exists());
    let update = lotar::api_types::TaskUpdate { status: Some("Done".into()), ..Default::default() };
    TaskService::update(&mut harness.fixtures.create_storage(), "TEST-1", update).unwrap();
    wait_for("the cancel", || status(&job) == "cancelled");
    wait_for("the agent's cancel", || harness.log().contains("\"method\":\"session/cancel\""));
    let notes: Vec<String> =
        AgentJobService::events_for(&job).into_iter().filter(|event| event.kind == "agent_job_progress").filter_map(|event| event.message).collect();
    assert!(notes.iter().any(|note| note.starts_with("TEST-1 went Done while the job ran; LoTaR cancels the job unless")), "{notes:?}");
    assert!(notes.iter().any(|note| note == "TEST-1 went Done while the job ran: LoTaR cancelled the job."), "{notes:?}");
    wait_for("the job's end", || AgentJobService::job_settled(&job));
}

/// DEV-511: a reply shows in the job log while the agent writes it, not only when its turn ends.
#[test]
fn a_reply_streams_into_the_job_log_as_the_agent_writes_it() {
    let hold = std::env::temp_dir().join(format!("lotar-dev511-hold-{}", std::process::id()));
    let _ = std::fs::remove_file(&hold);
    let held = harness("", &[("FAKE_PREFACE", "Looking at it.\\\\n\\\\n".into()), ("FAKE_HOLD", hold.to_string_lossy().to_string())]);
    let job = held.start();
    let messages =
        |job: &str| AgentJobService::events_for(job).into_iter().filter(|e| e.kind == "agent_job_message").filter_map(|e| e.message).collect::<Vec<_>>();
    wait_for("the first paragraph", || messages(&job) == ["Looking at it."]);
    assert_eq!(status(&job), "running", "the turn is still running");
    AgentJobService::cancel_job(&job).unwrap();
    wait_for("the job's end", || AgentJobService::job_settled(&job));
    let _ = std::fs::remove_file(&hold);
    drop(held);

    // A whole turn: the part before a tool streams, the rest comes with the end of the turn, nothing twice.
    let harness = harness("", &[("FAKE_PREFACE", "Looking at it.".into()), ("FAKE_TOOL", "1".into())]);
    let job = harness.start();
    wait_for("the job's end", || status(&job) == "completed");
    assert_eq!(messages(&job), ["Looking at it.", "Done 1"]);
    assert_eq!(AgentJobService::get_job(&job).unwrap().last_message.as_deref(), Some("Done 1"), "the final message, not the preface (DEV-1418)");
}

#[test]
fn finished_acp_jobs_report_list_price_and_ticket_totals() {
    let harness = harness("", &[]);
    let root = harness.root();
    let tasks = &harness.fixtures.tasks_root;
    let agent = root.join("fake-acp.sh");
    std::fs::write(
        root.join("harnessmux/config/agents.toml"),
        format!("[agents.claude]\ncommand = [\"{0}\"]\n[agents.codex]\ncommand = [\"{0}\"]\n", agent.display()),
    )
    .unwrap();
    let config = format!(
        r#"
default:
  project: TEST
agent:
  model_prices:
    opus: {{input: 4, cache_read: 0.2, cache_write: 8, output: 20}}
    codex-test: {{input: 2, cache_read: 1, cache_write: 0, output: 10}}
agents:
  fix:
    runner: claude
    model: opus
    env:
      FAKE_LOG: "{log}"
      FAKE_CACHE_WRITE: "3"
      FAKE_COST: "0.01"
  review-codex:
    runner: codex
    model: codex-test
    env:
      FAKE_LOG: "{log}"
  triage:
    runner: claude
    model: unpriced
    env:
      FAKE_LOG: "{log}"
"#,
        log = harness.log.display()
    );
    harness.fixtures.create_config_in_dir(tasks, &config);
    harness.fixtures.create_config_in_dir(&tasks.join("TEST"), "agent: {logs_dir: project-logs}\n");
    let cli = |args: &[&str]| {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(root).args(args).assert().success().get_output().stdout.clone()
    };
    let json = |args: &[&str]| serde_json::from_slice::<serde_json::Value>(&cli(args)).unwrap();

    // Logs from before the usage history (DEV-1293): the first job end fills the history from them. Old terminal logs
    // count without a price; a log with no terminal record is excluded.
    let logs = root.join("project-logs");
    std::fs::create_dir_all(&logs).unwrap();
    for (id, terminal) in [("job-old", true), ("job-active", false)] {
        let mut log = format!(
            r#"{{"type":"header","job_id":"{id}","ticket_id":"TEST-1","runner":"claude","created_at":"2026-01-01T00:00:00Z","agent_profile":"merge"}}"#
        );
        log.push('\n');
        if terminal {
            log.push_str("{\"type\":\"status\",\"status\":\"completed\",\"at\":\"2026-01-01T00:01:00Z\"}\n");
        }
        std::fs::write(logs.join(format!("{id}.jsonl")), log).unwrap();
    }
    for profile in ["fix", "review-codex", "triage"] {
        cli(&["agent", "run", "TEST-1", "Test pricing", "--agent", profile, "--wait"]);
    }
    let jobs = json(&["agent", "list-jobs", "--format", "json"]);
    for (runner, model, writes, cost) in [("claude", "opus", 3, 0.0001644), ("codex", "codex-test", 0, 0.000072)] {
        let job = jobs["jobs"].as_array().unwrap().iter().find(|job| job["model"] == model).unwrap();
        let id = job["id"].as_str().unwrap();
        let usage = &job["usage"];
        assert_eq!(usage["provider"], runner);
        assert_eq!(usage["input_tokens"], 12 + writes);
        assert_eq!(usage["cached_input_tokens"], 2);
        assert_eq!(usage["cache_write_tokens"], writes);
        assert_eq!(usage["output_tokens"], 5);
        assert!((usage["list_price_cost_usd"].as_f64().unwrap() - cost).abs() < 1e-12);
        assert_eq!(usage["cost_usd"].as_f64(), (runner == "claude").then_some(0.01));
        assert_eq!(json(&["--format", "json", "agent", "status", id])["job"]["usage"], *usage);
        assert!(String::from_utf8_lossy(&cli(&["agent", "status", id])).contains("list price"));
    }
    // A new CLI process reads the saved prices even after the configuration changes.
    harness.fixtures.create_config_in_dir(tasks, "default: {project: TEST}\n");
    let ticket = json(&["--format", "json", "show", "TEST-1"]);
    let cost = &ticket["agent_cost"];
    assert_eq!(cost["job_count"], 4);
    assert_eq!(cost["by_kind"]["merge"]["job_count"], 1);
    assert_eq!(cost["priced_job_count"], 2);
    assert!((cost["list_price_cost_usd"].as_f64().unwrap() - 0.0002364).abs() < 1e-12);
    assert_eq!(cost["by_kind"]["fix"]["priced_job_count"], 1);
    assert_eq!(cost["by_kind"]["review"]["priced_job_count"], 1);
    assert_eq!(cost["by_kind"]["triage"]["job_count"], 1);
    assert_eq!(cost["by_kind"]["triage"]["priced_job_count"], 0);
    assert!(cost["by_kind"]["triage"]["list_price_cost_usd"].is_null());
    // One project's log folder is a regular file: the other folders' jobs stay listed.
    std::fs::write(root.join("not-a-dir"), "").unwrap();
    std::fs::create_dir_all(tasks.join("OTHER")).unwrap();
    harness.fixtures.create_config_in_dir(&tasks.join("OTHER"), "agent: {logs_dir: not-a-dir}\n");
    assert_eq!(json(&["agent", "list-jobs", "--format", "json"])["jobs"].as_array().unwrap().len(), 5);
}

/// DEV-511: agents report the session's cost so far; the job's cost is what it added, and a job that passes the
/// profile's max_budget_usd is cancelled.
#[test]
fn a_job_records_what_it_cost_and_stops_at_the_profiles_budget() {
    let two_turns = harness("", &[("FAKE_COST", "0.25".into()), ("FAKE_SLOW", "1".into())]);
    let job = two_turns.start();
    wait_for("the first prompt", || two_turns.log().contains("\"method\":\"session/prompt\""));
    AgentJobService::send_message(&job, "and the tests").expect("message accepted");
    wait_for("the job's end", || status(&job) == "completed");
    let usage = AgentJobService::get_job(&job).unwrap().usage.unwrap();
    assert_eq!((usage.turns, usage.cost_usd), (Some(2), Some(0.5)), "two turns of 0.25, not the totals 0.25 + 0.5");
    drop(two_turns);

    let harness = harness("    max_budget_usd: 0.4\n", &[("FAKE_COST", "0.5".into())]);
    let job = harness.start();
    wait_for("the job's failure", || status(&job) == "failed");
    let events = AgentJobService::events_for(&job);
    assert!(events.iter().any(|e| e.message.as_deref().is_some_and(|m| m.contains("$0.50, more than the profile's max_budget_usd of $0.40"))), "{events:?}");
}

/// DEV-511: `options` sets the agent's own config options, such as an effort outside low..max.
#[test]
fn profile_options_set_the_agents_own_config_options() {
    let ultra = harness("    options:\n      reasoning_effort: ultra\n", &[]);
    ultra.run_agent_job(&[]).success();
    let log = ultra.log();
    let set = log.lines().find(|line| line.contains("\"method\":\"session/set_config_option\"")).unwrap_or_else(|| panic!("{log}"));
    assert!(set.contains("\"configId\":\"reasoning_effort\"") && set.contains("\"value\":\"ultra\""), "{set}");
    drop(ultra);
    let refused = harness("    options:\n      reasoning_effort: bogus\n", &[]);
    refused.run_agent_job(&[]).failure().stdout(predicate::str::contains("bogus is not a value"));
}

/// The owner, 2026-11-14: an agent that continues a ticket another CLI worked on needs that work's context, as a T3
/// thread had it. A ticket goes fix (Claude) -> review (Codex, a new session) -> rework (Claude, session: continue)
/// -> merge (Claude, a new session), each step started by a rule. Every agent gets the earlier agents' replies in its
/// prompt and the other sessions' transcripts; the rework is the next turn of its own session.
#[test]
fn a_ticket_hands_its_context_from_harness_to_harness_through_its_states() {
    crate::common::require_git();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let agent = root.join("fake-acp.sh");
    std::fs::write(&agent, FAKE_ACP_AGENT).unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let home = root.join("harnessmux");
    std::fs::create_dir_all(home.join("config")).unwrap();
    let command = format!("command = [\"{}\"]\n", agent.display());
    std::fs::write(home.join("config/agents.toml"), format!("[agents.claude]\n{command}[agents.codex]\n{command}")).unwrap();
    let log = |profile: &str| root.join(format!("{profile}.log"));
    let profile = |name: &str, runner: &str, reply: &str, run: &str| {
        format!(
            "  {name}:\n    runner: {runner}\n    env:\n      FAKE_LOG: \"{}\"\n      FAKE_REPLY: \"{reply}\"\n      FAKE_RUN: \"{run}\"\n",
            log(name).display()
        )
    };
    let commit = "echo fix > fix.txt && git add fix.txt && git -c commit.gpgsign=false commit -qm PIPE-1-fix";
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "default:\n  project: PIPE\nissue:\n  states: [Todo, InProgress, Review, Merging, Done]\nagent:\n  worktree:\n    enabled: true\n    dir: '{}'\nagents:\n{}{}{}",
            root.join("worktrees").display(),
            profile("fix", "claude", "Fixed: fix.txt holds the fix", commit),
            profile("review", "codex", "Review: keep fix.txt but say why", ""),
            profile("merge", "claude", "Merged", ""),
        ),
    );
    lotar::services::automation_service::AutomationService::set(
        &fixtures.tasks_root,
        None,
        r#"automation:
  rules:
    - name: Fixed
      when:
        all:
          - assignee: "@fix"
          - not: { tags: { any: [reviewed] } }
      on:
        job_completed:
          set: { status: Review, assignee: "@review" }
    - name: Reworked
      when:
        all:
          - assignee: "@fix"
          - tags: { any: [reviewed] }
      on:
        job_completed:
          set: { status: Merging, assignee: "@merge" }
    - name: Reviewed
      when:
        assignee: "@review"
      on:
        job_completed:
          set: { status: InProgress, assignee: "@fix" }
          add: { tags: [reviewed] }
          agent: { session: continue, prompt: "Rework after the review" }
    - name: Merged
      when:
        assignee: "@merge"
      on:
        job_completed:
          set: { status: Done, assignee: "@reporter" }
"#,
    )
    .expect("automation rules");
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "Pipeline"]);
    git(&root, &["config", "user.email", "pipeline@example.invalid"]);
    git(&root, &["add", "."]);
    git(&root, &["-c", "commit.gpgsign=false", "commit", "-qm", "init"]);
    let _env = [
        EnvVarGuard::set("HARNESSMUX_HOME", home.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_TEST_SILENT", "1"),
        // The merge agent doesn't wait for the machine's check lock (DEV-908).
        EnvVarGuard::set("LOTAR_CHECK_LOCK_HELD", "1"),
    ];
    AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
    let mut storage = fixtures.create_storage();
    let task = TaskService::create(
        &mut storage,
        TaskCreate { title: "Pipeline".into(), project: Some("PIPE".into()), reporter: Some("owner".into()), ..Default::default() },
    )
    .unwrap();
    TaskService::update(&mut storage, &task.id, lotar::api_types::TaskUpdate { assignee: Some("@fix".into()), ..Default::default() }).unwrap();

    let read = |profile: &str| std::fs::read_to_string(log(profile)).unwrap_or_default();
    let prompts = |profile: &str| read(profile).lines().filter(|line| line.contains("\"method\":\"session/prompt\"")).map(str::to_string).collect::<Vec<_>>();
    // Four jobs run one after another; each step has its own bound, so a busy machine doesn't add them up (DEV-761).
    // A step's prompt stays in its agent's log, where a status the ticket only passes through could be missed.
    for (what, profile, count) in [("the fix", "fix", 1), ("the review", "review", 1), ("the rework", "fix", 2), ("the merge", "merge", 1)] {
        wait_for(what, || prompts(profile).len() >= count);
    }
    wait_for("the merged ticket", || TaskService::get(&storage, &task.id, None).is_ok_and(|task| task.status.to_string() == "Done"));
    let (fix, review, merge) = (prompts("fix"), prompts("review"), prompts("merge"));
    assert_eq!((fix.len(), review.len(), merge.len()), (2, 1, 1), "fix twice, review and merge once");
    assert!(review[0].contains("Fixed: fix.txt holds the fix 1"), "the reviewer gets the fix agent's reply: {}", review[0]);
    assert!(review[0].contains("Earlier agent sessions on this ticket") && review[0].contains("-PIPE-1-fix (claude agent"), "and its session: {}", review[0]);
    assert_eq!(read("fix").matches("\"method\":\"session/new\"").count(), 1, "the rework is the next turn of the fix session");
    assert!(read("fix").contains("\"method\":\"session/resume\""), "resumed with the rework's environment (DEV-565)");
    assert!(fix[1].contains("Review: keep fix.txt but say why 1"), "the rework gets the review: {}", fix[1]);
    // DEV-620: the prompt carries the newest round only; the review reaches the merge through the ticket's
    // comments and the review session's log.
    assert!(
        merge[0].contains("Recent context (the newest 2 of 6 prompts and replies") && merge[0].contains("- assistant: Fixed: fix.txt holds the fix 1"),
        "the merge agent gets the rework: {}",
        merge[0]
    );
    assert!(merge[0].contains("-PIPE-1-review (codex agent"), "and the review session: {}", merge[0]);
    assert!(root.join("fix.txt").is_file(), "the fix reached main");
    wait_for_jobs_to_end(&fixtures.tasks_root);
}

/// `t3` as T3 Code's CLI, next to a [`fake_t3_server`] that keeps its threads in `t3-threads/<id>/` beside the
/// script. `thread show <id>` does a run the server took (a `t3_thread_launch` or `t3_thread_send`) when the call
/// carries a job's env (`$FAKE_LOG`): it logs `<id> <branch> <commit it started from>` for a launch, `send <id> ...`
/// for a send, to `$FAKE_LOG` (a launch's prompt to `$FAKE_LOG.prompt-<n>`), and runs `$FAKE_RUN` in the thread's
/// worktree. Without the env the run still runs. It answers with status `running` while a file `running-<id>` is next
/// to the script, an `activeRunId` while `active-<id>` is, as waiting for an answer while `waiting-<id>` is, and with
/// status `failed` while `failed-<id>` is (the status in `listed-<id>` while that is), and as waiting on a background command (status `waiting`,
/// `pendingBackgroundTasks`) for as many more shows as the number in `background-<id>`; it logs `show <id>` to `t3-show.log` there.
/// While `list-threads` is there, `thread list` lists the threads with those statuses, their title (`title` in the
/// thread's folder), their creation time (`created` there, when it is), their runtime mode (`auto` while a file `auto` is there, else the launch's, in `mode` there, or `full-access`) and whether they are settled,
/// leaving out each thread with a file `hidden-<id>` next to the script, as T3 Code leaves out older settled and archived ones;
/// it fails as many times as the number in `list-fails` says. `auth pairing create` prints
/// the pairing code `pair-1`.
const FAKE_T3: &str = r#"#!/bin/sh
dir=$(dirname "$0")
threads="$dir/t3-threads"
run_pending() {
  t="$threads/$1"
  [ -f "$t/pending" ] && [ -n "$FAKE_LOG" ] || return 0
  tree=$(cat "$t/tree")
  line="$1 $(git -C "$tree" symbolic-ref --short HEAD) $(git -C "$tree" rev-parse HEAD)"
  if [ "$(cat "$t/kind")" = launch ]; then
    echo "$line" >> "$FAKE_LOG"
    cp "$t/message" "$FAKE_LOG.prompt-${1#thread-}"
  else
    echo "send $line" >> "$FAKE_LOG"
  fi
  (cd "$tree" && sh -c "$FAKE_RUN") >/dev/null 2>&1
  mv "$t/pending" "$t/latest"
}
case "$1 $2" in
  "auth pairing") echo '{"credential":"pair-1","expiresAt":"2099-01-01T00:02:00.000Z","id":"p","label":"harnessmux","scopes":[]}'; exit 0 ;;
  "thread show") ;;
  "thread list")
    fails=$(cat "$dir/list-fails" 2>/dev/null || echo 0)
    if [ "$fails" -gt 0 ]; then echo $((fails - 1)) > "$dir/list-fails"; echo "Could not reach the T3 Code server" >&2; exit 1; fi
    [ -f "$dir/list-threads" ] || { echo '{}'; exit 0; }
    printf '['; sep=''
    for t in "$threads"/*; do
      [ -d "$t" ] || continue
      id=$(basename "$t") status=completed settled=false
      [ -f "$dir/hidden-$id" ] && continue
      [ -f "$t/pending" ] && status=running
      [ -f "$dir/running-$id" ] && status=running
      [ -f "$dir/failed-$id" ] && status=failed
      [ -f "$dir/listed-$id" ] && status=$(cat "$dir/listed-$id")
      [ -f "$t/settled" ] && settled=true
      mode=$(cat "$t/mode" 2>/dev/null || echo full-access)
      [ -f "$t/auto" ] && mode=auto
      created=''
      [ -f "$t/created" ] && created=",\"createdAt\":\"$(cat "$t/created")\""
      printf '%s{"threadId":"%s","title":"%s","runtimeMode":"%s","link":"https://t3.test/%s","status":"%s","latestRunId":"%s","settled":%s%s}' "$sep" "$id" "$(cat "$t/title" 2>/dev/null)" "$mode" "$id" "$status" "$(cat "$t/latest" 2>/dev/null)" "$settled" "$created"
      sep=,
    done
    echo ']'; exit 0 ;;
  "auth session") if [ "$3" = issue ]; then echo '{"sessionId":"s1","token":"secret"}'; else echo "$*" >> "$dir/t3-auth.log"; fi; exit 0 ;;
  *) echo '{}'; exit 0 ;;
esac
id=$3
echo "show $id" >> "$dir/t3-show.log"
[ -d "$threads/$id" ] || { echo "No thread $id" >&2; exit 1; }
run_pending "$id"
status=completed active=null pending=0
run=$(cat "$threads/$id/latest" 2>/dev/null)
if [ -f "$threads/$id/pending" ]; then status=running; run=$(cat "$threads/$id/pending"); active="\"$run\""; fi
[ -f "$dir/running-$id" ] && status=running
[ -f "$dir/active-$id" ] && active='"r1"'
[ -f "$dir/waiting-$id" ] && status=running pending=1
[ -f "$dir/failed-$id" ] && status=failed
[ -f "$dir/listed-$id" ] && status=$(cat "$dir/listed-$id")
tasks='[]'
if [ -f "$dir/background-$id" ]; then
  left=$(cat "$dir/background-$id")
  if [ "$left" -gt 0 ]; then status=waiting tasks='["npm test"]'; echo $((left - 1)) > "$dir/background-$id"; else rm "$dir/background-$id"; fi
fi
printf '{"thread":{"threadId":"%s","link":"https://t3.test/%s","status":"%s","activeRunId":%s,"latestRunId":"%s","pendingRequestCount":%s,"pendingBackgroundTasks":%s,"worktreePath":"%s"},"messages":[{"role":"assistant","runId":"%s","text":"Done in %s"}]}\n' \
  "$id" "$id" "$status" "$active" "$run" "$pending" "$tasks" "$(cat "$threads/$id/tree")" "$run" "$id"
"#;

/// A fake T3 Code server for the fake `t3` in `dir`, with one project, the repository at `project`: the MCP OAuth
/// sign-in with the pairing code `pair-1`, and `/mcp`. `t3_thread_launch` makes thread `thread-<n>` in its
/// `existing_worktree`, or in the project without one (the same thread for a repeated `clientRequestId`), or fails with the text in `launch-error` while
/// that file is there, and `t3_thread_send` gives a thread a run;
/// the fake `t3 thread show` does it. `t3_thread_organize` fails with the text in `organize-error` while that file is
/// there; else it marks the thread settled. `t3_thread_read` gives the thread's latest run the error in `limit-<id>` while
/// that file is there. `t3_thread_list` (harnessmux's lookup of a lost launch, HARN-87) lists the project's threads the
/// fake `thread list` lists, with that title, and fails as it does. Each tool call is logged to `t3-mcp.log` (`<tool> <arguments>`). A WebSocket on `/ws` takes T3 Code's
/// internal rename command (DEV-619), logs it there as `ws_rename <payload>` and answers success; a `thread.settle`
/// command it logs as `ws_settle <payload>` and marks the thread settled; `orchestration.subscribeShell` (DEV-941) it
/// logs as `ws_list` and answers with a snapshot of the threads the fake `thread list` lists ([`shell_snapshot`]),
/// failing as long as `list-threads` isn't there; while `ws-refuse` is there, `/ws` answers 404. Returns the origin.
/// What the fake T3 Code server's shell snapshot holds: the project at `project`, a project nested in it, and the
/// threads in `dir`, with the status, title, runtime mode and settled state the fake `thread list` gives them, and one
/// settled thread of the nested project.
fn shell_snapshot(dir: &Path, project: &Path) -> serde_json::Value {
    let read = |path: PathBuf| std::fs::read_to_string(path).ok().map(|text| text.trim().to_string());
    let mut threads: Vec<serde_json::Value> = std::fs::read_dir(dir.join("t3-threads"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir() && !dir.join(format!("hidden-{}", entry.file_name().to_string_lossy())).exists())
        .map(|entry| {
            let (t, id) = (entry.path(), entry.file_name().to_string_lossy().to_string());
            let mut status =
                if t.join("pending").exists() || dir.join(format!("running-{id}")).exists() { "running".to_string() } else { "completed".to_string() };
            if dir.join(format!("failed-{id}")).exists() {
                status = "failed".to_string();
            }
            if let Some(listed) = read(dir.join(format!("listed-{id}"))) {
                status = listed;
            }
            serde_json::json!({
                "id": id, "projectId": "p1", "title": read(t.join("title")).unwrap_or_default(), "status": status,
                "activityRunStatus": null, "latestRunId": read(t.join("latest")), "pendingBackgroundTasks": [],
                "runtimeMode": if t.join("auto").exists() { "auto".to_string() } else { read(t.join("mode")).unwrap_or_else(|| "full-access".to_string()) },
                "settledOverride": if t.join("settled").exists() { serde_json::json!("settled") } else { serde_json::Value::Null },
                "lineage": {"relationshipToParent": null},
            })
        })
        .collect();
    threads.push(serde_json::json!({"id": "nested-0", "projectId": "p2", "title": "TEST-1 Elsewhere", "status": "completed", "runtimeMode": "full-access", "lineage": {}}));
    let default_model = read(dir.join("project-default")).and_then(|value| serde_json::from_str::<serde_json::Value>(&value).ok());
    serde_json::json!({"projects": [
        {"id": "p1", "workspaceRoot": project, "defaultModelSelection": default_model},
        {"id": "p2", "workspaceRoot": project.join("nested")}
    ], "threads": threads})
}

fn fake_t3_server(dir: &Path, project: &Path) -> String {
    use std::collections::{HashMap, HashSet};
    use std::io::{BufRead as _, Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (dir, project) = (dir.to_path_buf(), std::fs::canonicalize(project).unwrap());
    std::thread::spawn(move || {
        let threads = dir.join("t3-threads");
        let (mut tokens, mut codes, mut launched) = (HashSet::new(), HashSet::new(), HashMap::new());
        let mut runs = 0;
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut head = [0; 7];
            if stream.peek(&mut head).is_ok_and(|read| read == head.len()) && &head == b"GET /ws" && !dir.join("ws-refuse").exists() {
                let Ok(mut socket) = tungstenite::accept(stream) else { continue };
                if let Ok(tungstenite::Message::Text(text)) = socket.read() {
                    let request: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
                    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("t3-mcp.log")).unwrap();
                    let payload = &request["payload"];
                    if request["tag"] == "server.getConfig" {
                        // A script the test runs while T3 Code looks up its models.
                        if let Ok(hook) = std::fs::read_to_string(dir.join("on-get-config")) {
                            let _ = std::process::Command::new(hook.trim()).status();
                        }
                        let reasoning =
                            |id| serde_json::json!({"id": id, "type": "select", "label": "Reasoning", "options": [{"id": "medium", "label": "Medium"}]});
                        let catalog = serde_json::json!({"providers": [
                            {"instanceId": "codex", "models": [
                                {"slug": "gpt-6.2-sol", "capabilities": {"optionDescriptors": [reasoning("reasoningEffort")]}},
                                {"slug": "no-effort", "capabilities": {"optionDescriptors": [
                                    {"id": "serviceTier", "type": "select", "label": "Service Tier", "options": [{"id": "default", "label": "Default"}]}
                                ]}}
                            ]},
                            {"instanceId": "claudeAgent", "models": [
                                {"slug": "claude-sonnet-test", "aliases": ["sonnet"], "capabilities": {"optionDescriptors": [reasoning("effort")]}}
                            ]},
                            {"instanceId": "other", "models": [
                                {"slug": "custom-model", "capabilities": {"optionDescriptors": [
                                    {"id": "thought_level", "type": "select", "label": "Thinking level", "role": "reasoning", "options": [{"id": "medium", "label": "Medium"}]}
                                ]}}
                            ]}
                        ]});
                        let answer = serde_json::json!({"_tag": "Exit", "requestId": request["id"], "exit": {"_tag": "Success", "value": catalog}});
                        let _ = socket.send(tungstenite::Message::text(answer.to_string()));
                        let _ = socket.read();
                        continue;
                    }
                    if request["tag"] == "orchestration.subscribeShell" {
                        writeln!(log, "ws_list {payload}").unwrap();
                        let answer = match dir.join("list-threads").exists() {
                            true => {
                                serde_json::json!({"_tag": "Chunk", "requestId": request["id"], "values": [{"kind": "snapshot", "snapshot": shell_snapshot(&dir, &project)}]})
                            }
                            false => {
                                serde_json::json!({"_tag": "Exit", "requestId": request["id"], "exit": {"_tag": "Failure", "cause": [{"_tag": "Fail", "error": {"message": "no list"}}]}})
                            }
                        };
                        let _ = socket.send(tungstenite::Message::text(answer.to_string()));
                        let _ = socket.read();
                        continue;
                    }
                    if request["tag"] == "orchestration.getThreadProjection" {
                        let answer = serde_json::json!({"_tag": "Exit", "requestId": request["id"], "exit": {"_tag": "Failure", "cause": [{"_tag": "Fail", "error": {"message": "no projection"}}]}});
                        let _ = socket.send(tungstenite::Message::text(answer.to_string()));
                        let _ = socket.read();
                        continue;
                    }
                    if payload["type"] == "thread.settle" {
                        settle_delay(&dir);
                        let _ = std::fs::write(threads.join(payload["threadId"].as_str().unwrap_or_default()).join("settled"), "");
                        writeln!(log, "ws_settle {payload}").unwrap();
                    } else {
                        writeln!(log, "ws_rename {payload}").unwrap();
                    }
                    let answer = serde_json::json!({"_tag": "Exit", "requestId": request["id"], "exit": {"_tag": "Success", "value": {"sequence": 1}}});
                    let _ = socket.send(tungstenite::Message::text(answer.to_string()));
                    let _ = socket.read();
                }
                continue;
            }
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let path = request_line.split_whitespace().nth(1).unwrap_or_default().to_string();
            let (mut length, mut bearer) = (0, String::new());
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let line = line.trim_end();
                if line.is_empty() {
                    break;
                }
                let (key, value) = line.split_once(':').unwrap();
                match key.to_ascii_lowercase().as_str() {
                    "content-length" => length = value.trim().parse().unwrap(),
                    "authorization" => bearer = value.trim().trim_start_matches("Bearer ").to_string(),
                    _ => {}
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body = String::from_utf8(body).unwrap();
            let json = |status: u16, value: serde_json::Value| (status, value.to_string());
            let (status, answer) = match path.as_str() {
                "/oauth/mcp/register" => json(201, serde_json::json!({"client_id": "c1"})),
                "/oauth/mcp/decision" => {
                    let request: serde_json::Value = serde_json::from_str(&body).unwrap();
                    if request["decision"]["code"] != "pair-1" {
                        json(400, serde_json::json!({"error": "invalid_grant", "error_description": "Invalid pairing code"}))
                    } else {
                        let code = format!("ac{}", codes.len() + 1);
                        codes.insert(code.clone());
                        json(200, serde_json::json!({"redirectTo": format!("http://127.0.0.1/callback?code={code}&state=s")}))
                    }
                }
                "/oauth/mcp/token" => {
                    let token = format!("tok-{}", tokens.len() + 1);
                    tokens.insert(token.clone());
                    json(200, serde_json::json!({"access_token": token, "token_type": "Bearer", "expires_in": 2_592_000}))
                }
                "/mcp" => {
                    let request: serde_json::Value = serde_json::from_str(&body).unwrap();
                    if !tokens.contains(&bearer) {
                        json(401, serde_json::json!({"error": "invalid_mcp_credential"}))
                    } else if request.get("id").is_none() {
                        (202, String::new())
                    } else if request["method"] == "initialize" {
                        json(200, serde_json::json!({"jsonrpc": "2.0", "id": request["id"], "result": {"protocolVersion": "2025-06-18", "capabilities": {}}}))
                    } else {
                        let (tool, arguments) = (request["params"]["name"].as_str().unwrap(), &request["params"]["arguments"]);
                        let mut log = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("t3-mcp.log")).unwrap();
                        writeln!(log, "{tool} {arguments}").unwrap();
                        let mut run = |id: &str, kind: &str, tree: Option<&str>| {
                            runs += 1;
                            let thread = threads.join(id);
                            std::fs::create_dir_all(&thread).unwrap();
                            if let Some(tree) = tree {
                                std::fs::write(thread.join("tree"), tree).unwrap();
                            } else if kind == "launch" {
                                std::fs::write(thread.join("tree"), project.display().to_string()).unwrap();
                            }
                            std::fs::write(thread.join("kind"), kind).unwrap();
                            if let Some(mode) = arguments["runtimeMode"].as_str() {
                                std::fs::write(thread.join("mode"), mode).unwrap();
                            }
                            if let Some(title) = arguments["title"].as_str() {
                                std::fs::write(thread.join("title"), title).unwrap();
                            }
                            std::fs::write(thread.join("message"), arguments["message"].as_str().unwrap_or_default()).unwrap();
                            std::fs::write(thread.join("pending"), format!("r{runs}")).unwrap();
                            serde_json::json!({"threadId": id, "link": format!("https://t3.test/{id}"), "runId": format!("r{runs}"), "status": "starting"})
                        };
                        let result = match tool {
                            "t3_project_list" => Ok(serde_json::json!({"projects": [{"id": "p1", "workspaceRoot": project}], "nextCursor": null})),
                            "t3_thread_launch" if dir.join("launch-error").exists() => {
                                Err(std::fs::read_to_string(dir.join("launch-error")).unwrap_or_default().trim().to_string())
                            }
                            "t3_thread_launch" => {
                                let request = arguments["clientRequestId"].as_str().unwrap().to_string();
                                match launched.get(&request) {
                                    Some(id) => Ok(serde_json::json!({"threadId": id, "link": format!("https://t3.test/{id}")})),
                                    None => {
                                        let id = format!("thread-{}", std::fs::read_dir(&threads).map_or(0, Iterator::count));
                                        launched.insert(request, id.clone());
                                        Ok(run(&id, "launch", arguments["workspaceStrategy"]["worktreePath"].as_str()))
                                    }
                                }
                            }
                            "t3_thread_list" => {
                                let fails: u32 = std::fs::read_to_string(dir.join("list-fails")).ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0);
                                if fails > 0 {
                                    std::fs::write(dir.join("list-fails"), (fails - 1).to_string()).unwrap();
                                    Err("Could not reach the T3 Code server".to_string())
                                } else if !dir.join("list-threads").exists() {
                                    Err("no list".to_string())
                                } else {
                                    let title = arguments["titleContains"].as_str().unwrap_or_default();
                                    let listed: Vec<serde_json::Value> = shell_snapshot(&dir, &project)["threads"]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .filter(|t| t["projectId"] == "p1" && t["title"].as_str().is_some_and(|t| t.contains(title)))
                                        .map(|t| {
                                            let id = t["id"].as_str().unwrap_or_default();
                                            let created = std::fs::read_to_string(threads.join(id).join("created")).ok().map(|c| c.trim().to_string());
                                            serde_json::json!({"threadId": id, "title": t["title"], "status": t["status"], "createdAt": created})
                                        })
                                        .collect();
                                    Ok(serde_json::json!({"threads": listed}))
                                }
                            }
                            "t3_thread_send" => Ok(run(arguments["threadId"].as_str().unwrap(), "send", None)),
                            "t3_thread_read" => {
                                let id = arguments["threadId"].as_str().unwrap_or_default();
                                let items = std::fs::read_to_string(dir.join(format!("limit-{id}"))).map_or_else(
                                    |_| serde_json::json!([]),
                                    |text| {
                                        let run = std::fs::read_to_string(threads.join(id).join("latest")).unwrap_or_default();
                                        serde_json::json!([{"type": "error", "runId": run.trim(), "text": text.trim()}])
                                    },
                                );
                                Ok(serde_json::json!({"items": items}))
                            }
                            "t3_thread_organize" => std::fs::read_to_string(dir.join("organize-error")).map_or_else(
                                |_| {
                                    settle_delay(&dir);
                                    let _ = std::fs::write(threads.join(arguments["threadId"].as_str().unwrap_or_default()).join("settled"), "");
                                    Ok(serde_json::json!({"sequence": 1}))
                                },
                                Err,
                            ),
                            _ => Ok(serde_json::json!({"sequence": 1})),
                        };
                        let result = match result {
                            Ok(content) => {
                                serde_json::json!({"content": [{"type": "text", "text": content.to_string()}], "structuredContent": content, "isError": false})
                            }
                            Err(error) => serde_json::json!({"content": [{"type": "text", "text": error}], "isError": true}),
                        };
                        json(200, serde_json::json!({"jsonrpc": "2.0", "id": request["id"], "result": result}))
                    }
                }
                _ => (404, String::new()),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\nmcp-session-id: s1\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    origin
}

/// The fake T3 Code server's calls of `tool`, with their arguments.
fn mcp_calls(root: &Path, tool: &str) -> Vec<serde_json::Value> {
    let calls = std::fs::read_to_string(root.join("t3-mcp.log")).unwrap_or_default();
    let prefix = format!("{tool} ");
    calls.lines().filter_map(|line| line.strip_prefix(&prefix)).map(|args| serde_json::from_str(args).unwrap()).collect()
}

/// A repository whose TEST project runs the profiles `fix`, `rework` and `review` as fake T3 Code threads in the
/// ticket's worktree.
fn t3_harness(rework_run: &str) -> (TestFixtures, Vec<EnvVarGuard>) {
    t3_harness_with(&[("fix", "echo fix > fix.txt && git add fix.txt && git commit -qm TEST-1-fix", ""), ("rework", rework_run, ""), ("review", "", "")])
}

/// A repository whose TEST project runs `profiles` (name, `$FAKE_RUN`, more profile keys four spaces deep) as fake
/// T3 Code threads in the ticket's worktree.
fn t3_harness_with(profiles: &[(&str, &str, &str)]) -> (TestFixtures, Vec<EnvVarGuard>) {
    t3_harness_and(profiles, "")
}

/// `t3_harness_with` plus `more_agents`, profiles on other runners (two spaces deep). The ticket's worktree is
/// `worktrees/TEST-1` in the repository ([`ticket_worktree`]).
fn t3_harness_and(profiles: &[(&str, &str, &str)], more_agents: &str) -> (TestFixtures, Vec<EnvVarGuard>) {
    crate::common::require_git();
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let t3 = root.join("fake-t3.sh");
    std::fs::write(&t3, FAKE_T3).unwrap();
    std::fs::set_permissions(&t3, std::fs::Permissions::from_mode(0o755)).unwrap();
    let t3_home = root.join("t3home");
    std::fs::create_dir_all(t3_home.join("userdata")).unwrap();
    let origin = fake_t3_server(&root, &root);
    std::fs::write(t3_home.join("userdata/server-runtime.json"), format!(r#"{{"version":1,"origin":"{origin}"}}"#)).unwrap();
    std::fs::write(t3_home.join("userdata/environment-id"), "env-test\n").unwrap();
    let home = root.join("harnessmux");
    std::fs::create_dir_all(home.join("config")).unwrap();
    std::fs::write(
        home.join("config/agents.toml"),
        format!("[agents.t3]\ncommand = [{:?}]\nenv = {{ T3CODE_HOME = {:?} }}\n", t3.display().to_string(), t3_home.display().to_string()),
    )
    .unwrap();
    let profile = |(name, run, extra): &(&str, &str, &str)| {
        format!("  {name}:\n    runner: t3\n{extra}    env:\n      FAKE_LOG: \"{}\"\n      FAKE_RUN: \"{run}\"\n", root.join("t3.log").display())
    };
    let agents: String = profiles.iter().map(profile).collect::<String>() + more_agents;
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!(
            "default:\n  project: TEST\nissue:\n  states: [Todo, InProgress, HelpNeeded, Done]\n  waiting_states: [HelpNeeded]\nagent:\n  worktree:\n    enabled: true\n    dir: '{}'\nagents:\n{agents}",
            root.join("worktrees").display()
        ),
    );
    TaskService::create(&mut fixtures.create_storage(), TaskCreate { title: "Rework".into(), project: Some("TEST".into()), ..Default::default() }).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "Rework"]);
    git(&root, &["config", "user.email", "rework@example.invalid"]);
    git(&root, &["config", "commit.gpgsign", "false"]);
    std::fs::write(root.join(".gitignore"), "worktrees/\nt3-threads/\nt3home/\nharnessmux/\n*.log\n*.log.*\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "init"]);
    let guards = vec![
        EnvVarGuard::set("HARNESSMUX_HOME", home.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_TEST_SILENT", "1"),
        // A merge job waits for the machine's check lock, which another
        // worktree's suite can hold for minutes (DEV-908).
        EnvVarGuard::set("LOTAR_CHECK_LOCK_HELD", "1"),
    ];
    (fixtures, guards)
}

/// The ticket TEST-1's worktree, where LoTaR runs its jobs.
fn ticket_worktree(fixtures: &TestFixtures) -> PathBuf {
    fixtures.get_temp_path().join("worktrees/TEST-1")
}

fn run_t3(fixtures: &TestFixtures, profile: &str) -> assert_cmd::assert::Assert {
    run_t3_with(fixtures, profile, &[])
}

fn run_t3_with(fixtures: &TestFixtures, profile: &str, extra: &[&str]) -> assert_cmd::assert::Assert {
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(fixtures.get_temp_path()).args(["agent", "run", "TEST-1", "Work on it", "--agent", profile, "--wait"]).args(extra);
    cmd.assert()
}

fn rev(dir: &Path, rev: &str) -> String {
    let output = std::process::Command::new("git").args(["rev-parse", rev]).current_dir(dir).output().unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// The job logs of the fixture, in one string.
fn job_logs(fixtures: &TestFixtures) -> String {
    std::fs::read_dir(fixtures.tasks_root.join("@agent-logs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| is_job_log(path))
        .map(|path| std::fs::read_to_string(path).unwrap_or_default())
        .collect()
}

#[test]
fn t3_codex_launch_uses_the_models_reasoning_effort_option() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "    effort: medium\n")]);
    run_t3_with(&fixtures, "fix", &["--provider", "codex", "--model", "gpt-6.2-sol"]).success();
    let launches = mcp_calls(fixtures.get_temp_path(), "t3_thread_launch");
    assert_eq!(
        launches[0]["modelSelection"],
        serde_json::json!({"instanceId": "codex", "model": "gpt-6.2-sol", "options": [{"id": "reasoningEffort", "value": "medium"}]})
    );

    run_t3_with(&fixtures, "fix", &["--session", "continue", "--effort", "high", "--provider", "codex", "--model", "gpt-6.2-sol"]).success();
    assert_eq!(mcp_calls(fixtures.get_temp_path(), "t3_thread_launch").len(), 1);
    assert_eq!(mcp_calls(fixtures.get_temp_path(), "t3_thread_send").len(), 1);
    let logs = job_logs(&fixtures);
    let resumed = logs
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|line| line["type"] == "run_inputs" && line["settings"]["session"]["mode"] == "resumed")
        .expect("continued job's run inputs");
    assert_eq!(resumed["settings"]["effort"], "medium");
}

/// DEV-966: a t3 job's `--provider claude` launches on T3 Code's `claudeAgent`. A `session: continue` retry after T3
/// Code refused that launch looks for a thread the launch made and, finding none, launches on its own profile's
/// provider and model in the same session, whose event log keeps the refused round.
#[test]
fn dev966_t3_claude_provider_and_a_retry_after_a_refused_launch() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", ""), ("fix-retry", "", "    provider: codex\n    model: gpt-6.2-sol\n    session: continue\n")]);
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("launch-error"), "Provider instance \"claudeAgent\" is disabled for project p1").unwrap();
    run_t3_with(&fixtures, "fix", &["--provider", "claude", "--model", "claude-opus-5-5"]);
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert_eq!(launches[0]["modelSelection"]["instanceId"], "claudeAgent");
    let sessions = root.join("harnessmux/state/sessions");
    let record_path = std::fs::read_dir(&sessions)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().ends_with("-TEST-1-fix.json"))
        .expect("the fix session");
    let record: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert!(record["agent_session"].is_null(), "no thread: {record}");
    assert!(record["agent_session_asked"].is_string(), "harnessmux leaves the asked mark on a refusal: {record}");

    std::fs::remove_file(root.join("launch-error")).unwrap();
    std::fs::write(root.join("list-threads"), "").unwrap();
    run_t3(&fixtures, "fix-retry").success();
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 2, "a new thread: {launches:?}");
    assert_eq!(launches[1]["modelSelection"]["instanceId"], "codex");
    assert_eq!(launches[1]["modelSelection"]["model"], "gpt-6.2-sol");
    assert!(mcp_calls(root, "t3_thread_send").is_empty(), "no thread to send to");
    assert!(job_logs(&fixtures).contains("has no T3 Code thread: unless T3 Code made one for its last launch"), "the job says why");
    let events = std::fs::read_to_string(record_path.with_extension("events.jsonl")).unwrap();
    assert!(events.contains("is disabled for project p1"), "the refused round's log is kept: {events}");
    assert!(events.contains("thread-0"), "the new thread's round follows it");
}

/// DEV-966: a `session: continue` retry of a t3 session whose last launch made a thread but lost its id (harnessmux's
/// `agent_session_asked`) continues that thread on the provider, model and effort it runs on, not the retry's, and the
/// session keeps them, so a later job on another provider doesn't continue it.
#[test]
fn dev966_t3_retry_that_finds_the_lost_thread_keeps_its_provider() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", ""), ("fix-retry", "", "    provider: codex\n    model: gpt-6.2-sol\n    session: continue\n")]);
    let root = fixtures.get_temp_path();
    run_t3_with(&fixtures, "fix", &["--provider", "claude", "--model", "claude-opus-5-5"]).success();
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 1, "{launches:?}");
    let sessions = root.join("harnessmux/state/sessions");
    let record_path = std::fs::read_dir(&sessions)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().ends_with("-TEST-1-fix.json"))
        .expect("the fix session");
    // The launch's answer was lost: harnessmux saved only when it asked for the thread.
    let mut record: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    let thread = record["agent_session"].as_str().expect("the launched thread").to_string();
    record["agent_session"] = serde_json::Value::Null;
    record["agent_session_asked"] = serde_json::json!("2026-01-01T00:00:00.000Z");
    std::fs::write(&record_path, record.to_string()).unwrap();
    std::fs::write(root.join("t3-threads").join(&thread).join("created"), "2026-01-01T00:00:01.000Z").unwrap();
    std::fs::write(root.join("list-threads"), "").unwrap();

    run_t3(&fixtures, "fix-retry").success();
    assert_eq!(mcp_calls(root, "t3_thread_launch").len(), 1, "no second thread");
    let record: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(record["agent_session"], thread.as_str(), "{record}");
    assert_eq!(record["profile"]["provider"], "claudeAgent", "{record}");
    assert_eq!(record["profile"]["model"], "claude-opus-5-5", "{record}");
    let logs = job_logs(&fixtures);
    assert!(logs.contains(&format!("found the T3 Code thread {thread} its last launch made; it continues there on claude-opus-5-5")), "{logs}");
}

/// DEV-1042: a `session: continue` retry on another provider after T3 Code refused a launch, whose wait for harnessmux's
/// lookup of that launch's thread ends while T3 Code's thread list can't be read, launches no thread on the refused
/// provider once the list can be read again and shows no thread: the job fails and says why, and the session stays
/// for the next retry.
#[test]
fn dev1042_t3_retry_whose_thread_list_cant_be_read_launches_nothing_on_the_refused_provider() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", ""), ("fix-retry", "", "    provider: codex\n    model: gpt-6.2-sol\n    session: continue\n")]);
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("launch-error"), "Provider instance \"claudeAgent\" is disabled for project p1").unwrap();
    run_t3_with(&fixtures, "fix", &["--provider", "claude", "--model", "claude-opus-5-5"]);
    assert_eq!(mcp_calls(root, "t3_thread_launch").len(), 1);

    std::fs::remove_file(root.join("launch-error")).unwrap();
    std::fs::write(root.join("list-threads"), "").unwrap();
    // harnessmux's lookup on resume reads the list three times; the turn's lookup reads it fine and finds no thread.
    std::fs::write(root.join("list-fails"), "3").unwrap();
    let _lookup = EnvVarGuard::set("LOTAR_TEST_T3_THREAD_LOOKUP_MS", "300");
    let retry = run_t3(&fixtures, "fix-retry");
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 1, "no launch on the refused provider: {launches:?}");
    retry.failure();
    let logs = job_logs(&fixtures);
    assert!(logs.contains("T3 Code's thread list couldn't be read"), "the job says why: {logs}");

    // The next retry, with the list readable, launches on its own provider.
    run_t3(&fixtures, "fix-retry").success();
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 2, "{launches:?}");
    assert_eq!(launches[1]["modelSelection"]["instanceId"], "codex");
}

#[test]
fn dev956_t3_review_uses_its_own_provider_after_the_hold() {
    let (fixtures, _env) = t3_harness_with(&[
        ("fix", "", "    provider: codex\n    model: gpt-6.2-sol\n"),
        ("review", "", "    provider: claudeAgent\n    model: sonnet\n    session: continue\n"),
    ]);
    let root = fixtures.get_temp_path();
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let cli = |args: &[&str]| crate::common::lotar_cmd().unwrap().current_dir(root).args(args).assert().success();

    run_t3(&fixtures, "fix").success();
    cli(&["agent", "queue", "hold", "claude", "--until", "2099-12-01T16:00:00Z"]);
    cli(&["agent", "run", "TEST-1", "Review the fix", "--agent", "review"]);
    let queue = cli(&["--format", "json", "agent", "queue"]);
    assert!(String::from_utf8_lossy(&queue.get_output().stdout).contains("claude usage hold"));
    assert_eq!(mcp_calls(root, "t3_thread_launch").len(), 1);

    cli(&["agent", "queue", "hold", "claude", "--until", "2000-01-01T00:00:00Z"]);
    cli(&["agent", "worker"]);
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 2, "the review must start a fresh thread");
    assert_eq!(launches[1]["modelSelection"]["instanceId"], "claudeAgent");
    assert!(mcp_calls(root, "t3_thread_send").is_empty(), "the review must not turn the author's thread");
}

#[test]
fn dev956_t3_project_default_is_held_and_used_at_launch() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "")]);
    let root = fixtures.get_temp_path();
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    std::fs::write(root.join("list-threads"), "").unwrap();
    let selection = serde_json::json!({"instanceId": "codex", "model": "gpt-6.2-sol",
        "options": [{"id": "reasoningEffort", "value": "medium"}]});
    std::fs::write(root.join("project-default"), selection.to_string()).unwrap();
    let cli = |args: &[&str]| crate::common::lotar_cmd().unwrap().current_dir(root).args(args).assert().success();

    cli(&["agent", "queue", "hold", "claude", "--until", "2099-12-01T16:00:00Z"]);
    cli(&["agent", "queue", "hold", "codex", "--until", "2099-12-01T16:00:00Z"]);
    cli(&["agent", "run", "TEST-1", "Use the project default", "--agent", "fix"]);
    let queue = cli(&["--format", "json", "agent", "queue"]);
    let queue: serde_json::Value = serde_json::from_slice(&queue.get_output().stdout).unwrap();
    assert!(queue["pending"][0]["waits_for"].as_str().unwrap().contains("codex usage hold"), "{queue}");

    cli(&["agent", "queue", "hold", "codex", "--until", "2000-01-01T00:00:00Z"]);
    cli(&["agent", "worker"]);
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0]["modelSelection"], selection);
}

/// DEV-987 review: with open queues, a T3 Code job that names no provider
/// counts on the one T3 Code's project default runs, beside the jobs routed
/// there by name, so `agent.provider_gate.max_parallel_jobs` (3 by default)
/// paces it too.
#[test]
fn dev987_a_t3_default_job_counts_on_the_default_provider() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "")]);
    let root = fixtures.get_temp_path();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    std::fs::write(root.join("list-threads"), "").unwrap();
    let selection = serde_json::json!({"instanceId": "codex", "model": "gpt-6.2-sol"});
    std::fs::write(root.join("project-default"), selection.to_string()).unwrap();
    for _ in 2..=4 {
        TaskService::create(&mut fixtures.create_storage(), TaskCreate { title: "More".into(), project: Some("TEST".into()), ..Default::default() }).unwrap();
    }
    let cli = |args: &[&str]| crate::common::lotar_cmd().unwrap().current_dir(root).args(args).assert().success();
    for id in 1..=4 {
        cli(&["agent", "run", &format!("TEST-{id}"), "Use the project default", "--agent", "fix"]);
    }
    // A worker holds the queue's lock, so the queue says what each entry waits for.
    let queue_file = std::fs::read_dir(root.join("queue/agent-queue"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .find(|name| name.starts_with("queue-") && name.ends_with(".json") && !name.ends_with(".holds.json"))
        .unwrap();
    let lock = std::fs::File::create(root.join("queue/agent-queue").join(queue_file.replace("queue-", "worker-").replace(".json", ".lock"))).unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    let queue = cli(&["--format", "json", "agent", "queue"]);
    let queue: serde_json::Value = serde_json::from_slice(&queue.get_output().stdout).unwrap();
    assert_eq!(
        queue["pending"][3]["waits_for"].as_str().unwrap(),
        "waiting for a free codex slot (3 of agent.provider_gate.max_parallel_jobs 3 running)",
        "{queue}"
    );
}

/// DEV-964: a usage hold set while a queued job starts (STD-441: its T3 Code lookups took minutes; here its
/// `job_started` rule sets the hold) keeps its runner from launching. The job ends paused, its entry goes back to
/// the queue with its prompt, and it launches once the hold ends.
#[test]
fn a_hold_set_while_a_queued_job_starts_keeps_its_runner_from_launching() {
    hold_set_while_a_queued_job_starts(false);
}

/// DEV-964: the same for a hold set while T3 Code looks up the new thread's models, the last wait before it
/// launches.
#[test]
fn a_hold_set_during_the_t3_model_lookup_keeps_the_thread_from_launching() {
    hold_set_while_a_queued_job_starts(true);
}

/// A queued fix job on codex whose start sets the codex hold: its `job_started` rule, or T3 Code's model lookup
/// (`during_lookup`).
fn hold_set_while_a_queued_job_starts(during_lookup: bool) {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "    provider: codex\n    model: gpt-6.2-sol\n    effort: medium\n")]);
    let root = fixtures.get_temp_path();
    let tasks_dir = fixtures.tasks_root.clone();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let _trust = EnvVarGuard::set("LOTAR_TRUST_ALL", "1");
    // The first job's start sets the hold; the next one's leaves it. The model lookup the queue makes as it takes
    // the entry, before the job starts, leaves it too.
    let hold = root.join("hold.sh");
    std::fs::write(
        &hold,
        format!(
            "#!/bin/sh\n[ -f \"{held}\" ] && exit 0\ngrep -rqs agent_job_started \"{tasks}/@agent-logs\" || exit 0\ntouch \"{held}\"\nexec \"{lotar}\" --tasks-dir \"{tasks}\" agent queue hold codex --until 2099-12-01T16:00:00Z\n",
            held = root.join("held").display(),
            lotar = crate::common::lotar_bin().display(),
            tasks = tasks_dir.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hold, std::fs::Permissions::from_mode(0o755)).unwrap();
    if during_lookup {
        std::fs::write(root.join("on-get-config"), hold.display().to_string()).unwrap();
    } else {
        std::fs::write(
            tasks_dir.join("automation.yml"),
            format!("automation:\n  rules:\n    - name: Hold\n      on:\n        job_started:\n          run: '\"{}\"'\n", hold.display()),
        )
        .unwrap();
    }
    let cli = |args: &[&str]| {
        crate::common::lotar_cmd().unwrap().current_dir(root).args(args).assert().success();
    };
    let request =
        AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "Keep this queued prompt".into(), agent: Some("fix".into()), ..Default::default() };
    assert!(AgentQueueService::enqueue(&tasks_dir, request).unwrap());
    let mut worker = std::process::Command::new(crate::common::lotar_bin())
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .current_dir(root)
        .args(["--tasks-dir", tasks_dir.to_str().unwrap(), "agent", "worker"])
        .spawn()
        .unwrap();
    let logs = || if tasks_dir.join("@agent-logs").is_dir() { job_logs(&fixtures) } else { String::new() };
    assert!(settle(|| logs().contains("before its runner launched")), "the held job pauses before its runner launches:\n{}", logs());
    assert!(root.join("held").exists(), "the start set the hold");
    assert!(mcp_calls(root, "t3_thread_launch").is_empty(), "the held job's runner didn't launch");
    let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
    let back: Vec<_> = pending.iter().map(|entry| (entry.ticket_id.as_str(), entry.agent.as_str(), entry.prompt.as_str())).collect();
    assert_eq!(back, [("TEST-1", "fix", "Keep this queued prompt")]);

    cli(&["agent", "queue", "hold", "codex", "--until", "2000-01-01T00:00:00Z"]);
    assert!(worker.wait().unwrap().success(), "the worker launches the entry once the hold ends, then exits");
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 1, "{}", logs());
    assert_eq!(launches[0]["modelSelection"]["instanceId"], "codex");
    assert!(std::fs::read_to_string(root.join("t3.log.prompt-0")).unwrap().contains("Keep this queued prompt"));
}

#[test]
fn t3_usage_hold_dispatches_the_same_work_on_its_fallback() {
    let (fixtures, _env) = t3_harness_with(&[(
        "fix",
        "",
        "    provider: claudeAgent\n    model: sonnet\n    session: continue\n    effort: medium\n    usage_fallback:\n      provider: codex\n      model: gpt-6.2-sol\n",
    )]);
    let root = fixtures.get_temp_path();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let cli = |args: &[&str]| {
        crate::common::lotar_cmd().unwrap().current_dir(root).args(args).assert().success();
    };

    cli(&["agent", "queue", "hold", "claude", "--until", "2099-12-01T16:00:00Z"]);
    cli(&["agent", "run", "TEST-1", "Keep this queued prompt", "--agent", "fix"]);
    cli(&["agent", "worker"]);
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 1);
    assert_eq!(
        launches[0]["modelSelection"],
        serde_json::json!({"instanceId": "codex", "model": "gpt-6.2-sol", "options": [{"id": "reasoningEffort", "value": "medium"}]})
    );
    assert!(std::fs::read_to_string(root.join("t3.log.prompt-0")).unwrap().contains("Keep this queued prompt"));

    run_t3(&fixtures, "fix").success();
    assert_eq!(mcp_calls(root, "t3_thread_launch")[1]["modelSelection"]["instanceId"], "codex", "a foreground job also uses the fallback");
    cli(&["agent", "queue", "hold", "claude", "--until", "2000-01-01T00:00:00Z"]);
    run_t3(&fixtures, "fix").success();
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.last().unwrap()["modelSelection"]["instanceId"], "claudeAgent", "the regular route resumes after the hold");
    assert_eq!(launches.len(), 3, "returning to Claude starts a new thread");
}

/// DEV-2421: a `fix` job on the T3 Code instance `claude_sandbox`, then, at once, a `session: continue` job of the same
/// profile that names `claudeAgent`. `fallback` is the profile's `usage_fallback`, if any.
fn dev2421_continue_on_another_provider(fallback: &str) -> (TestFixtures, Vec<EnvVarGuard>) {
    let (fixtures, env) =
        t3_harness_with(&[("fix", "", &format!("    provider: claude_sandbox\n    model: sonnet\n    continue_within_minutes: 55\n{fallback}"))]);
    run_t3(&fixtures, "fix").success();
    assert_eq!(dev1839_launched_on(fixtures.get_temp_path()), ["claude_sandbox"]);
    run_t3_with(&fixtures, "fix", &["--session", "continue", "--provider", "claudeAgent"]).success();
    (fixtures, env)
}

#[test]
fn dev2421_a_continued_job_on_another_provider_starts_a_new_thread_with_a_handoff() {
    let (fixtures, _env) = dev2421_continue_on_another_provider("    usage_fallback:\n      provider: codex\n      model: gpt-6.2-sol\n");
    let root = fixtures.get_temp_path();
    let logs = job_logs(&fixtures);
    assert_eq!(dev1839_launched_on(root), ["claude_sandbox", "claudeAgent"], "{logs}");
    assert!(mcp_calls(root, "t3_thread_send").is_empty(), "the job must not turn the claude_sandbox thread");
    assert!(logs.contains("uses claude_sandbox; this job starts a new thread on claudeAgent with a handoff."), "{logs}");
    let prompt = std::fs::read_to_string(root.join("t3.log.prompt-1")).unwrap();
    let (_, handoff) = prompt.split_once("Handoff:").unwrap_or_else(|| panic!("no handoff: {prompt}"));
    assert!(handoff.contains("the job is routed to a different provider"), "{handoff}");
    assert!(handoff.contains("- Its T3 Code thread: thread-0\n"), "{handoff}");
}

/// DEV-2421: without a `usage_fallback` (and no review or usage pause) the job goes on in the old provider's thread.
#[test]
fn dev2421_a_continued_job_without_a_usage_fallback_stays_on_the_threads_provider() {
    let (fixtures, _env) = dev2421_continue_on_another_provider("");
    let root = fixtures.get_temp_path();
    let logs = job_logs(&fixtures);
    assert_eq!(dev1839_launched_on(root), ["claude_sandbox"], "{logs}");
    let sends = mcp_calls(root, "t3_thread_send");
    assert_eq!(sends.len(), 1, "{sends:?}");
    assert_eq!(sends[0]["threadId"], "thread-0", "{sends:?}");
    assert!(logs.contains("Continuing the session ") && !logs.contains("starts a new thread on"), "{logs}");
}

/// DEV-963: a T3 harness whose `fix` profile runs on `provider` (none: T3 Code's project default, Claude) with
/// `session: continue` and a Codex usage fallback. Claude is held, the job moves to Codex and stops at Codex's usage
/// limit. Returns the fixtures, the env guards and the job's retry.
fn dev963_fallback_hits_its_limit(provider: &str) -> (TestFixtures, Vec<EnvVarGuard>, lotar::services::agent_queue_service::AgentQueueEntry) {
    dev963_fallback_hits_its_limit_after(provider, |_| {})
}

/// [`dev963_fallback_hits_its_limit`], with `setup` run on the fixtures before the job.
fn dev963_fallback_hits_its_limit_after(
    provider: &str,
    setup: impl FnOnce(&TestFixtures),
) -> (TestFixtures, Vec<EnvVarGuard>, lotar::services::agent_queue_service::AgentQueueEntry) {
    let (fixtures, mut env) =
        t3_harness_with(&[("fix", "", &format!("{provider}    session: continue\n    usage_fallback:\n      provider: codex\n      model: gpt-6.2-sol\n"))]);
    let root = fixtures.get_temp_path().to_path_buf();
    env.push(EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap()));
    env.push(EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1"));
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("project-default"), r#"{"instanceId": "claudeAgent", "model": "claude-sonnet-test"}"#).unwrap();
    dev963_cli(&root, &["agent", "queue", "hold", "claude", "--until", "2099-12-01T16:00:00Z"]);
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    std::fs::write(root.join("limit-thread-0"), "Codex usage limit reached. Try again later.").unwrap();
    setup(&fixtures);
    let _ = run_t3(&fixtures, "fix");
    assert_eq!(mcp_calls(&root, "t3_thread_launch")[0]["modelSelection"]["instanceId"], "codex");
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    std::fs::remove_file(root.join("limit-thread-0")).unwrap();
    let retry = dev963_retry(&fixtures);
    (fixtures, env, retry)
}

fn dev963_cli(root: &Path, args: &[&str]) {
    crate::common::lotar_cmd().unwrap().current_dir(root).args(args).assert().success();
}

fn dev963_retry(fixtures: &TestFixtures) -> lotar::services::agent_queue_service::AgentQueueEntry {
    let pending = AgentQueueService::list_pending(&fixtures.tasks_root).unwrap();
    pending.into_iter().find(|entry| entry.ticket_id == "TEST-1").unwrap_or_else(|| panic!("the job is queued again"))
}

/// The retry of a job on its fallback: the profile's own route, a fresh thread, no wait for the fallback's reset but
/// kept off the fallback until then; the fallback's thread is settled so T3 Code doesn't resume it at the reset, and
/// the fallback's provider isn't held for other jobs.
fn dev963_assert_rerouted(fixtures: &TestFixtures, retry: &lotar::services::agent_queue_service::AgentQueueEntry) {
    let root = fixtures.get_temp_path();
    assert_eq!((retry.provider.as_deref(), retry.model.as_deref()), (None, None), "{retry:?}");
    assert_eq!(retry.session, Some(lotar::config::types::AgentSession::Fresh), "{retry:?}");
    assert!(retry.not_before.is_none(), "the retry waits for Claude's hold, not Codex's reset: {retry:?}");
    assert!(retry.fallback_not_before.is_some(), "the retry keeps off Codex until its reset: {retry:?}");
    let limited: Vec<_> = retry.fallback_limited.iter().map(|limit| (limit.provider.as_str(), Some(limit.until.as_str()))).collect();
    assert_eq!(limited, [("codex", retry.fallback_not_before.as_deref())], "only Codex, not other fallback entries (DEV-1092): {retry:?}");
    let pauses = AgentQueueService::pauses(&fixtures.tasks_root);
    assert!(pauses.iter().all(|pause| pause.provider.as_deref() != Some("codex")), "other Codex jobs aren't held: {pauses:?}");
    assert!(root.join("t3-threads/thread-0/settled").exists(), "the Codex thread is settled, so T3 Code doesn't resume it");
}

/// DEV-963: a job the Claude hold moved to Codex hit Codex's usage limit, and its retry was queued as a Codex job
/// continuing the Codex thread, so it waited for Codex's reset after Claude's hold ended. Claude's hold ends first:
/// the retry starts on Claude, in a fresh thread.
#[test]
fn dev963_a_fallback_jobs_usage_limit_retry_takes_the_usual_route() {
    let (fixtures, _env, retry) = dev963_fallback_hits_its_limit("    provider: claudeAgent\n    model: sonnet\n");
    let root = fixtures.get_temp_path();
    dev963_assert_rerouted(&fixtures, &retry);

    let queue = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "agent", "queue"]).assert().success();
    let queue: serde_json::Value = serde_json::from_slice(&queue.get_output().stdout).unwrap();
    assert!(queue["pending"][0]["waits_for"].as_str().unwrap_or_default().contains("claude usage hold"), "it keeps off Codex: {queue}");

    dev963_cli(root, &["agent", "queue", "hold", "claude", "--until", "2000-01-01T00:00:00Z"]);
    AgentQueueService::run_worker(&fixtures.tasks_root).unwrap();
    wait_for_jobs_to_end(&fixtures.tasks_root);
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 2, "the retry starts a fresh thread: {launches:?}");
    assert_eq!(launches[1]["modelSelection"]["instanceId"], "claudeAgent");
    assert!(mcp_calls(root, "t3_thread_send").is_empty(), "the retry must not continue the Codex thread");
}

/// DEV-963 review: a profile with its own `T3CODE_HOME` runs on another T3 Code server than harnessmux's agent table
/// names. The Codex thread is settled on the profile's server, so the retry still takes the usual route rather than
/// waiting in that thread for Codex's reset.
#[test]
fn dev963_a_profiles_own_t3_home_settles_the_fallbacks_thread_there() {
    let (fixtures, _env, retry) = dev963_fallback_hits_its_limit_after("    provider: claudeAgent\n    model: sonnet\n", |fixtures| {
        let root = fixtures.get_temp_path();
        let agents = root.join("harnessmux/config/agents.toml");
        let home = root.join("t3home").display().to_string();
        let elsewhere = root.join("no-t3-server").display().to_string();
        std::fs::write(&agents, std::fs::read_to_string(&agents).unwrap().replace(&format!("{home:?}"), &format!("{elsewhere:?}"))).unwrap();
        let config = fixtures.tasks_root.join("config.yml");
        let profile_home = format!("    env:\n      T3CODE_HOME: {home:?}\n");
        std::fs::write(&config, std::fs::read_to_string(&config).unwrap().replacen("    env:\n", &profile_home, 1)).unwrap();
    });
    let root = fixtures.get_temp_path();
    dev963_assert_rerouted(&fixtures, &retry);

    dev963_cli(root, &["agent", "queue", "hold", "claude", "--until", "2000-01-01T00:00:00Z"]);
    AgentQueueService::run_worker(&fixtures.tasks_root).unwrap();
    wait_for_jobs_to_end(&fixtures.tasks_root);
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 2, "the retry starts a fresh thread: {launches:?}");
    assert_eq!(launches[1]["modelSelection"]["instanceId"], "claudeAgent");
    assert!(mcp_calls(root, "t3_thread_send").is_empty(), "the retry must not continue the Codex thread");
}

/// DEV-1020: the retry is parked behind an open dependency and unparked when it closes, while Claude is still held:
/// it keeps off Codex until Codex's reset instead of falling back again.
#[test]
fn dev1020_an_unparked_retry_keeps_off_the_fallback_until_its_reset() {
    let (fixtures, _env, retry) = dev963_fallback_hits_its_limit("    provider: claudeAgent\n    model: sonnet\n");
    let root = fixtures.get_temp_path();
    dev963_assert_rerouted(&fixtures, &retry);

    AgentQueueService::remove(&fixtures.tasks_root, "TEST-1").unwrap();
    AgentQueueService::park(&fixtures.tasks_root, &retry, None).unwrap();
    assert!(AgentQueueService::unpark(&fixtures.tasks_root, "TEST-1").unwrap());
    let unparked = dev963_retry(&fixtures);
    assert_eq!(unparked.fallback_not_before, retry.fallback_not_before);
    assert!(!retry.fallback_limited.is_empty(), "the retry names the fallback that hit its limit");
    assert_eq!(unparked.fallback_limited, retry.fallback_limited, "it keeps off only the fallback that hit its limit");
    let queue = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "agent", "queue"]).assert().success();
    let queue: serde_json::Value = serde_json::from_slice(&queue.get_output().stdout).unwrap();
    assert!(queue["pending"][0]["waits_for"].as_str().unwrap_or_default().contains("claude usage hold"), "it keeps off Codex: {queue}");
}

/// DEV-963: Codex resets while Claude is still held: the retry goes to Codex again, in a fresh thread, and the
/// settled Codex thread is not resumed beside it.
#[test]
fn dev963_a_fallback_jobs_retry_falls_back_again_after_the_fallbacks_reset() {
    let (fixtures, _env, retry) = dev963_fallback_hits_its_limit("    provider: claudeAgent\n    model: sonnet\n");
    let root = fixtures.get_temp_path();
    dev963_assert_rerouted(&fixtures, &retry);

    AgentQueueService::remove(&fixtures.tasks_root, "TEST-1").unwrap();
    let mut reset = retry.clone();
    reset.fallback_not_before = Some("2000-01-01T00:00:00Z".into());
    reset.fallback_limited.iter_mut().for_each(|limit| limit.until = "2000-01-01T00:00:00Z".into());
    AgentQueueService::requeue_first(&fixtures.tasks_root, &reset).unwrap();
    AgentQueueService::run_worker(&fixtures.tasks_root).unwrap();
    wait_for_jobs_to_end(&fixtures.tasks_root);
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 2, "the retry starts a fresh thread: {launches:?}");
    assert_eq!(launches[1]["modelSelection"]["instanceId"], "codex");
    assert!(mcp_calls(root, "t3_thread_send").is_empty(), "the retry must not continue the old Codex thread");
}

/// DEV-963: a profile on T3 Code's project default: once both holds are gone, the retry doesn't continue the Codex
/// thread, the ticket's newest.
#[test]
fn dev963_a_project_default_retry_does_not_continue_the_fallbacks_thread() {
    let (fixtures, _env, retry) = dev963_fallback_hits_its_limit("");
    let root = fixtures.get_temp_path();
    dev963_assert_rerouted(&fixtures, &retry);

    AgentQueueService::remove(&fixtures.tasks_root, "TEST-1").unwrap();
    let mut reset = retry.clone();
    reset.fallback_not_before = Some("2000-01-01T00:00:00Z".into());
    reset.fallback_limited.iter_mut().for_each(|limit| limit.until = "2000-01-01T00:00:00Z".into());
    AgentQueueService::requeue_first(&fixtures.tasks_root, &reset).unwrap();
    dev963_cli(root, &["agent", "queue", "hold", "claude", "--until", "2000-01-01T00:00:00Z"]);
    AgentQueueService::run_worker(&fixtures.tasks_root).unwrap();
    wait_for_jobs_to_end(&fixtures.tasks_root);
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 2, "the retry starts a fresh thread: {launches:?}");
    assert_ne!(launches[1]["modelSelection"]["instanceId"], "codex", "{launches:?}");
    assert!(mcp_calls(root, "t3_thread_send").is_empty(), "the retry must not continue the Codex thread");
}

/// DEV-1839: a T3 harness whose `review` profile runs on Claude with `avoid_author: [claude]` and a Codex usage
/// fallback, plus one on `next`. Its review of a Claude fix runs on Codex and stops at Codex's usage limit, with
/// `setup` run on the harness's folder before.
fn dev1839_codex_limit_on_a_claude_fix(next: Option<&str>, setup: impl FnOnce(&Path)) -> (TestFixtures, Vec<EnvVarGuard>) {
    let entry = next.map(|provider| format!("      - provider: {provider}\n        model: custom-model\n")).unwrap_or_default();
    let (fixtures, mut env) = t3_harness_with(&[(
        "review",
        "",
        &format!(
            "    provider: claudeAgent\n    model: sonnet\n    session: continue\n    avoid_author: [claude]\n    usage_fallback:\n      - provider: codex\n        model: gpt-6.2-sol\n{entry}"
        ),
    )]);
    let root = fixtures.get_temp_path().to_path_buf();
    env.push(EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap()));
    env.push(EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1"));
    let ticket = fixtures.tasks_root.join("TEST/1.yml");
    std::fs::write(&ticket, format!("{}\nfix_provider: claude\n", std::fs::read_to_string(&ticket).unwrap().trim_end())).unwrap();
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    std::fs::write(root.join("limit-thread-0"), "Codex usage limit reached. Try again later.").unwrap();
    setup(&root);
    let _ = run_t3(&fixtures, "review");
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    std::fs::remove_file(root.join("limit-thread-0")).unwrap();
    assert_eq!(dev1839_launched_on(&root), ["codex"]);
    (fixtures, env)
}

/// The provider instance of each thread the harness launched.
fn dev1839_launched_on(root: &Path) -> Vec<String> {
    mcp_calls(root, "t3_thread_launch").iter().map(|launch| launch["modelSelection"]["instanceId"].as_str().unwrap_or_default().to_string()).collect()
}

/// DEV-1839: a review its `avoid_author` moved to Codex hits Codex's limit. The reading, the note and what the retry
/// keeps off name Codex; the retry takes the next entry at once in a fresh thread, or waits for Codex's reset when
/// there is none, and never goes to Claude, the fix's author.
#[test]
fn dev1839_a_limit_on_the_avoid_author_fallback_counts_for_the_provider_the_job_ran_on() {
    for next in [Some("other"), None] {
        let (fixtures, _env) = dev1839_codex_limit_on_a_claude_fix(next, |_| {});
        let root = fixtures.get_temp_path();
        let usage = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "usage"]).assert().success();
        let usage: serde_json::Value = serde_json::from_slice(&usage.get_output().stdout).unwrap();
        let limited: Vec<_> =
            usage["readings"].as_array().unwrap().iter().filter(|reading| reading["status"] == "rejected").map(|reading| &reading["provider"]).collect();
        assert_eq!(limited, ["codex"], "{usage}");
        let logs = job_logs(&fixtures);
        assert!(logs.contains("codex, this job's usage fallback, hit its usage limit"), "{logs}");

        let retry = dev963_retry(&fixtures);
        assert_eq!((retry.provider.as_deref(), retry.session), (None, Some(lotar::config::types::AgentSession::Fresh)), "{retry:?}");
        assert_eq!(retry.fallback_limited.iter().map(|limit| limit.provider.as_str()).collect::<Vec<_>>(), ["codex"], "{retry:?}");
        assert_eq!(retry.not_before.as_deref(), Some(retry.fallback_limited[0].until.as_str()), "without another entry it waits: {retry:?}");
        assert!(root.join("t3-threads/thread-0/settled").exists(), "T3 Code doesn't resume the Codex thread beside the retry");

        if next.is_none() {
            // Codex reset: the review runs there again.
            AgentQueueService::remove(&fixtures.tasks_root, "TEST-1").unwrap();
            let mut reset = retry.clone();
            for at in [&mut reset.not_before, &mut reset.fallback_not_before] {
                *at = Some("2000-01-01T00:00:00Z".into());
            }
            reset.fallback_limited[0].until = "2000-01-01T00:00:00Z".into();
            AgentQueueService::requeue_first(&fixtures.tasks_root, &reset).unwrap();
        }
        AgentQueueService::run_worker(&fixtures.tasks_root).unwrap();
        wait_for_jobs_to_end(&fixtures.tasks_root);
        assert_eq!(dev1839_launched_on(root), ["codex", next.unwrap_or("codex")]);
        assert!(mcp_calls(root, "t3_thread_send").is_empty(), "the retry doesn't continue the Codex thread");
    }
}

/// DEV-1839: T3 Code doesn't settle the Codex thread and resumes it at the reset: the retry waits and continues in it.
#[test]
fn dev1839_a_retry_stays_in_the_avoid_author_fallbacks_thread_it_cannot_settle() {
    let (fixtures, _env) = dev1839_codex_limit_on_a_claude_fix(Some("other"), |root| std::fs::write(root.join("ws-refuse"), "").unwrap());
    let root = fixtures.get_temp_path();
    std::fs::remove_file(root.join("ws-refuse")).unwrap();
    let logs = job_logs(&fixtures);
    assert!(logs.contains("Paused, not failed: codex hit its usage limit"), "{logs}");
    let mut retry = dev963_retry(&fixtures);
    assert_eq!(retry.session, Some(lotar::config::types::AgentSession::Continue), "{retry:?}");
    assert!(retry.not_before.is_some(), "{retry:?}");

    AgentQueueService::remove(&fixtures.tasks_root, "TEST-1").unwrap();
    retry.not_before = Some("2000-01-01T00:00:00Z".into());
    AgentQueueService::requeue_first(&fixtures.tasks_root, &retry).unwrap();
    AgentQueueService::run_worker(&fixtures.tasks_root).unwrap();
    wait_for_jobs_to_end(&fixtures.tasks_root);
    assert_eq!(dev1839_launched_on(root), ["codex"], "no thread runs beside the resumed one");
    assert_eq!(mcp_calls(root, "t3_thread_send").len(), 1);
}

/// DEV-1860: a t3 job that fails because the Mac is offline counts for its provider's health hold
/// (`agent.provider_health`), so the next jobs wait instead of failing one by one.
#[test]
fn a_t3_job_that_cannot_reach_the_api_server_holds_its_provider() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "    provider: claudeAgent\n    model: sonnet\n")]);
    let root = fixtures.get_temp_path().to_path_buf();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let config = fixtures.tasks_root.join("config.yml");
    let yaml = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, yaml.replacen("\nagent:\n", "\nagent:\n  provider_health:\n    failures: 1\n", 1)).unwrap();
    // The text of DEV-1854's jobs on 2026-12-26.
    let offline = "Provider error: API Error: Can't reach the API server — check your internet or DNS (ENOTFOUND)";
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    std::fs::write(root.join("limit-thread-0"), offline).unwrap();
    let _ = run_t3(&fixtures, "fix");
    let held = AgentQueueService::pauses(&fixtures.tasks_root);
    let hold = held.iter().find(|pause| pause.start_failed && pause.provider.as_deref() == Some("claude"));
    assert!(hold.is_some_and(|hold| hold.message.starts_with("failing: ") && hold.message.contains(offline)), "{held:?}");
}

/// DEV-963: the process that ran a fallback job exits, another one takes the job over, and then Codex's limit
/// stops it: the retry still takes the profile's usual route.
#[test]
fn dev963_a_taken_over_fallback_job_keeps_its_usual_route() {
    let (fixtures, _env) = t3_harness_with(&[(
        "fix",
        "",
        "    provider: claudeAgent\n    model: sonnet\n    session: continue\n    usage_fallback:\n      provider: codex\n      model: gpt-6.2-sol\n",
    )]);
    let root = fixtures.get_temp_path().to_path_buf();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let tasks_dir = fixtures.tasks_root.clone();
    // A first job leaves the ticket's session, whose thread the taken-over job runs.
    run_t3(&fixtures, "fix").success();
    let sessions = root.join("harnessmux/state/sessions");
    let session = std::fs::read_dir(&sessions)
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().to_string_lossy().strip_suffix(".json").map(str::to_string))
        .find(|name| name.contains("TEST-1"))
        .unwrap_or_else(|| panic!("the first job's session"));
    let request = |provider: Option<&str>, model: Option<&str>, session| AgentJobCreateRequest {
        ticket_id: "TEST-1".into(),
        prompt: "Work on it".into(),
        agent: Some("fix".into()),
        provider: provider.map(str::to_string),
        model: model.map(str::to_string),
        session,
        ..Default::default()
    };
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    std::fs::write(root.join("limit-thread-0"), "Codex usage limit reached. Try again later.").unwrap();
    lotar::services::agent_active_jobs::register(
        &tasks_dir,
        &lotar::services::agent_active_jobs::ActiveJob {
            job_id: "job-dev963-takeover".into(),
            ticket_id: "TEST-1".into(),
            runner: "t3".into(),
            agent: Some("fix".into()),
            owner_pid: 0,
            owner_started: None,
            child_pid: 0,
            started_at: time::now_rfc3339(),
            session_id: Some(session),
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: Some(request(Some("codex"), Some("gpt-6.2-sol"), Some(lotar::config::types::AgentSession::Fresh))),
            unrouted_request: Some(request(None, None, None)),
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: None,
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        },
    );
    AgentJobService::recover_orphaned_jobs(&tasks_dir);
    wait_for("the taken-over job's end", || AgentJobService::job_settled("job-dev963-takeover"));
    wait_for_jobs_to_end(&tasks_dir);
    let retry = dev963_retry(&fixtures);
    assert_eq!((retry.provider.as_deref(), retry.model.as_deref()), (None, None), "{retry:?}");
    assert_eq!(retry.session, Some(lotar::config::types::AgentSession::Fresh), "{retry:?}");
    assert!(retry.not_before.is_none() && retry.fallback_not_before.is_some(), "{retry:?}");
    assert_eq!(retry.fallback_limited.iter().map(|limit| limit.provider.as_str()).collect::<Vec<_>>(), ["codex"], "{retry:?}");
}

/// DEV-1018: a retry from DEV-963 runs on the usual route while Codex, its fallback, is still out of quota. Its
/// process exits, another one takes it over, and Claude's limit pauses it again: the next retry still keeps off Codex
/// until Codex resets.
#[test]
fn dev1018_a_taken_over_retry_keeps_its_fallback_reset() {
    let (fixtures, _env) = t3_harness_with(&[(
        "fix",
        "",
        "    provider: claudeAgent\n    model: sonnet\n    session: continue\n    usage_fallback:\n      provider: codex\n      model: gpt-6.2-sol\n",
    )]);
    let root = fixtures.get_temp_path().to_path_buf();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let tasks_dir = fixtures.tasks_root.clone();
    // A first job leaves the ticket's session, whose thread the taken-over job runs.
    run_t3(&fixtures, "fix").success();
    let sessions = root.join("harnessmux/state/sessions");
    let session = std::fs::read_dir(&sessions)
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().to_string_lossy().strip_suffix(".json").map(str::to_string))
        .find(|name| name.contains("TEST-1"))
        .unwrap_or_else(|| panic!("the first job's session"));
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    std::fs::write(root.join("limit-thread-0"), "Claude AI usage limit reached. Try again later.").unwrap();
    let codex_resets = "2099-12-01T16:00:00Z";
    lotar::services::agent_active_jobs::register(
        &tasks_dir,
        &lotar::services::agent_active_jobs::ActiveJob {
            job_id: "job-dev1018-takeover".into(),
            ticket_id: "TEST-1".into(),
            runner: "t3".into(),
            agent: Some("fix".into()),
            owner_pid: 0,
            owner_started: None,
            child_pid: 0,
            started_at: time::now_rfc3339(),
            session_id: Some(session),
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: Some(AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "Work on it".into(), agent: Some("fix".into()), ..Default::default() }),
            unrouted_request: None,
            fallback_not_before: Some(codex_resets.into()),
            fallback_limited: Vec::new(),
            host: None,
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        },
    );
    AgentJobService::recover_orphaned_jobs(&tasks_dir);
    wait_for("the taken-over job's end", || AgentJobService::job_settled("job-dev1018-takeover"));
    wait_for_jobs_to_end(&tasks_dir);
    let retry = dev963_retry(&fixtures);
    assert!(retry.not_before.is_some(), "the retry waits for Claude's reset: {retry:?}");
    assert_eq!(retry.fallback_not_before.as_deref(), Some(codex_resets), "the retry keeps off Codex until its reset: {retry:?}");
}

/// DEV-1133: a taken-over retry from DEV-1092 hit Codex's limit, the first of two fallback entries. Its record keeps
/// which providers it keeps off, so Claude's limit pausing it again leaves the second entry free: the next retry runs
/// there while Claude is held, instead of keeping off every entry.
#[test]
fn dev1133_a_taken_over_retry_still_takes_a_second_fallback_entry() {
    let (fixtures, _env) = t3_harness_with(&[(
        "fix",
        "",
        "    provider: claudeAgent\n    model: sonnet\n    session: continue\n    usage_fallback:\n      - provider: codex\n        model: gpt-6.2-sol\n      - provider: other\n        model: custom-model\n",
    )]);
    let root = fixtures.get_temp_path().to_path_buf();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let tasks_dir = fixtures.tasks_root.clone();
    run_t3(&fixtures, "fix").success();
    let sessions = root.join("harnessmux/state/sessions");
    let session = std::fs::read_dir(&sessions)
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().to_string_lossy().strip_suffix(".json").map(str::to_string))
        .find(|name| name.contains("TEST-1"))
        .unwrap_or_else(|| panic!("the first job's session"));
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    std::fs::write(root.join("limit-thread-0"), "Claude AI usage limit reached. Try again later.").unwrap();
    let codex_resets = "2099-12-01T16:00:00Z";
    let codex = lotar::services::agent_queue_service::FallbackLimit { provider: "codex".into(), until: codex_resets.into() };
    lotar::services::agent_active_jobs::register(
        &tasks_dir,
        &lotar::services::agent_active_jobs::ActiveJob {
            job_id: "job-dev1133-takeover".into(),
            ticket_id: "TEST-1".into(),
            runner: "t3".into(),
            agent: Some("fix".into()),
            owner_pid: 0,
            owner_started: None,
            child_pid: 0,
            started_at: time::now_rfc3339(),
            session_id: Some(session),
            merge: false,
            assignee_at_start: None,
            in_setup: false,
            request: Some(AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "Work on it".into(), agent: Some("fix".into()), ..Default::default() }),
            unrouted_request: None,
            fallback_not_before: Some(codex_resets.into()),
            fallback_limited: vec![codex.clone()],
            host: None,
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        },
    );
    AgentJobService::recover_orphaned_jobs(&tasks_dir);
    wait_for("the taken-over job's end", || AgentJobService::job_settled("job-dev1133-takeover"));
    wait_for_jobs_to_end(&tasks_dir);
    let retry = dev963_retry(&fixtures);
    assert_eq!(retry.fallback_limited, [codex], "the retry keeps off only Codex: {retry:?}");

    // Without the thread to resume at Claude's reset, the held retry may fall back: Codex is kept off, the second
    // entry takes it.
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    std::fs::remove_file(root.join("limit-thread-0")).unwrap();
    AgentQueueService::remove(&tasks_dir, "TEST-1").unwrap();
    let mut fresh = retry.clone();
    fresh.not_before = None;
    fresh.session = Some(lotar::config::types::AgentSession::Fresh);
    AgentQueueService::requeue_first(&tasks_dir, &fresh).unwrap();
    dev963_cli(&root, &["agent", "queue", "hold", "claude", "--until", "2099-12-01T17:00:00Z"]);
    let queue = crate::common::lotar_cmd().unwrap().current_dir(&root).args(["--format", "json", "agent", "queue"]).assert().success();
    let queue: serde_json::Value = serde_json::from_slice(&queue.get_output().stdout).unwrap();
    assert!(!queue["pending"][0]["waits_for"].as_str().unwrap_or_default().contains("claude usage hold"), "the second entry takes it: {queue}");
    AgentQueueService::run_worker(&tasks_dir).unwrap();
    wait_for_jobs_to_end(&tasks_dir);
    let launches = mcp_calls(&root, "t3_thread_launch");
    assert_eq!(launches.last().map(|launch| launch["modelSelection"]["instanceId"].clone()), Some("other".into()), "{launches:?}");
}

#[test]
fn t3_launch_uses_advertised_effort_for_claude_and_other_providers() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "    effort: medium\n"), ("review", "", "    effort: medium\n")]);
    run_t3_with(&fixtures, "fix", &["--provider", "claudeAgent", "--model", "sonnet"]).success();
    run_t3_with(&fixtures, "review", &["--provider", "other", "--model", "custom-model"]).success();
    let launches = mcp_calls(fixtures.get_temp_path(), "t3_thread_launch");
    assert_eq!(launches[0]["modelSelection"]["options"], serde_json::json!([{"id": "effort", "value": "medium"}]));
    assert_eq!(launches[1]["modelSelection"]["options"], serde_json::json!([{"id": "thought_level", "value": "medium"}]));
}

/// DEV-2233: with T3 Code's catalog out of reach, only Claude gets the effort as `effort`; another provider's model may
/// call it something else and refuse the launch.
#[test]
fn t3_launch_passes_effort_to_claude_only_when_the_catalog_lookup_fails() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "    effort: medium\n"), ("review", "", "    effort: medium\n")]);
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("ws-refuse"), "").unwrap();
    run_t3_with(&fixtures, "fix", &["--provider", "claudeAgent", "--model", "sonnet"]).success();
    run_t3_with(&fixtures, "review", &["--provider", "other", "--model", "custom-model"]).success();
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches[0]["modelSelection"]["options"], serde_json::json!([{"id": "effort", "value": "medium"}]));
    assert_eq!(launches[1]["modelSelection"], serde_json::json!({"instanceId": "other", "model": "custom-model"}));
    let logs = job_logs(&fixtures);
    assert!(logs.contains("option for claudeAgent/sonnet; passing effort medium as `effort`: "), "{logs}");
    assert!(logs.contains("option for other/custom-model; skipping requested effort medium: "), "{logs}");
}

#[test]
fn t3_launch_omits_effort_when_the_model_has_no_reasoning_option() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "    effort: medium\n    options:\n      serviceTier: default\n")]);
    run_t3_with(&fixtures, "fix", &["--provider", "codex", "--model", "no-effort"]).success();
    let launches = mcp_calls(fixtures.get_temp_path(), "t3_thread_launch");
    assert_eq!(launches[0]["modelSelection"]["options"], serde_json::json!([{"id": "serviceTier", "value": "default"}]));
    assert!(job_logs(&fixtures).contains("model no-effort has no reasoning effort option; skipping requested effort medium"));
}

/// DEV-652: T3 Code made each thread a worktree of its own, on a `t3/*` branch, and LoTaR pointed the ticket's branch
/// at it when the job ended. A t3 job now runs in the ticket's worktree on its branch, as every runner does: the
/// thread starts there (`t3_thread_launch`, `existing_worktree`), each thread of the ticket finds the work of the one
/// before, and T3 Code makes no worktree.
#[test]
fn every_t3_thread_of_a_ticket_runs_in_its_worktree_on_its_branch() {
    let (fixtures, _env) = t3_harness("echo rework > rework.txt");
    let root = fixtures.get_temp_path();
    let start = rev(root, "main");
    run_t3(&fixtures, "fix").success();
    let tree = std::fs::canonicalize(ticket_worktree(&fixtures)).unwrap();
    let fix = rev(root, "agent/TEST-1");
    assert_ne!(fix, start, "the fix thread committed on the ticket's branch");
    run_t3(&fixtures, "rework").success();
    let rework = rev(root, "agent/TEST-1");
    assert!(tree.join("rework.txt").is_file() && rev(&tree, "HEAD~1") == fix, "LoTaR committed the rework on the fix");
    run_t3(&fixtures, "review").success();
    let log = std::fs::read_to_string(root.join("t3.log")).unwrap();
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        vec![format!("thread-0 agent/TEST-1 {start}"), format!("thread-1 agent/TEST-1 {fix}"), format!("thread-2 agent/TEST-1 {rework}")],
        "each thread starts from the work of the one before: {log}"
    );
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 3, "{launches:?}");
    for launch in &launches {
        assert_eq!(launch["workspaceStrategy"], serde_json::json!({"type": "existing_worktree", "worktreePath": tree.display().to_string()}), "{launch}");
        assert_eq!(launch["title"], "TEST-1 Rework", "{launch}");
        assert_eq!(launch["runtimeMode"], "auto-accept-edits", "the runtime mode of workspace permissions: {launch}");
    }
    let worktrees = std::process::Command::new("git").args(["worktree", "list", "--porcelain"]).current_dir(root).output().unwrap();
    let worktrees = String::from_utf8_lossy(&worktrees.stdout).lines().filter(|line| line.starts_with("worktree ")).count();
    assert_eq!(worktrees, 2, "the main checkout and the ticket's worktree, nothing T3 Code made");
    let task = TaskService::get(&fixtures.create_storage(), "TEST-1", None).unwrap();
    for thread in ["thread-0", "thread-1", "thread-2"] {
        let link = format!("https://t3.test/{thread}");
        assert!(task.references.iter().any(|reference| reference.link.as_deref() == Some(link.as_str())), "{thread} is linked: {:?}", task.references);
    }
}

/// DEV-652: a `session: continue` job before DEV-652 ran in the main checkout, its thread in a worktree T3 Code
/// made. The next job doesn't continue it there: it starts a new thread in the ticket's worktree with a handoff.
#[test]
fn a_thread_from_before_ticket_worktrees_hands_off_to_a_new_one_in_the_worktree() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "echo $$ >> work.txt", "    session: continue\n")]);
    let root = fixtures.get_temp_path();
    let config_path = fixtures.tasks_root.join("config.yml");
    let config = std::fs::read_to_string(&config_path).unwrap();
    std::fs::write(&config_path, config.replace("    enabled: true\n", "    enabled: false\n")).unwrap();
    run_t3(&fixtures, "fix").success();
    let launches = mcp_calls(root, "t3_thread_launch");
    assert_eq!(launches.len(), 1, "{launches:?}");
    assert!(launches[0]["workspaceStrategy"]["worktreePath"].is_null(), "the old job's thread started from the main checkout: {launches:?}");
    std::fs::write(&config_path, &config).unwrap();
    run_t3(&fixtures, "fix").success();
    let launches = mcp_calls(root, "t3_thread_launch");
    let tree = std::fs::canonicalize(ticket_worktree(&fixtures)).unwrap();
    assert_eq!(launches.len(), 2, "{launches:?}");
    assert_eq!(launches[1]["workspaceStrategy"]["worktreePath"], tree.display().to_string());
    assert!(
        job_logs(&fixtures).contains("T3 Code thread runs in a worktree T3 Code made; this job starts a new thread in the ticket's worktree, with a handoff."),
        "the job says why"
    );
    let prompt = std::fs::read_to_string(root.join("t3.log.prompt-1")).unwrap();
    assert!(prompt.contains("thread-0"), "the new thread hears of the old one: {prompt}");
    run_t3(&fixtures, "fix").success();
    let log = std::fs::read_to_string(root.join("t3.log")).unwrap();
    assert!(log.lines().last().unwrap_or_default().starts_with("send thread-1 agent/TEST-1 "), "the next job continues the new thread: {log}");
}

/// The owner decided 2026-11-17 (DEV-652): a t3 job that completed settles its thread in T3 Code once the end rules
/// moved the ticket on, so the sidebar keeps only the threads that still need someone.
#[test]
fn a_completed_t3_job_settles_its_thread_once_the_ticket_moves_on() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    lotar::services::automation_service::AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Fixed\n      on:\n        job_completed:\n          set: { status: Done, assignee: mallox }\n",
    )
    .expect("automation rules");
    run_t3(&fixtures, "fix").success();
    let settles = mcp_calls(root, "t3_thread_organize");
    assert_eq!(settles, vec![serde_json::json!({"threadId": "thread-0", "action": "settle"})], "a done ticket waits for nobody, whoever it is assigned to");
    assert!(job_logs(&fixtures).contains("Settled the T3 Code thread https://t3.test/thread-0"), "the job says so");
}

/// DEV-1909 (owner 2026-12-26, "Yes, settle them"): a completed job's thread is settled also while its ticket waits for
/// a person, as the question is on the ticket.
#[test]
fn a_completed_t3_job_settles_its_thread_while_its_ticket_waits_for_a_person() {
    for set in ["{ status: HelpNeeded, assignee: mallox }", "{ status: InProgress, assignee: mallox }"] {
        let (fixtures, _env) = t3_harness("");
        let root = fixtures.get_temp_path();
        lotar::services::automation_service::AutomationService::set(
            &fixtures.tasks_root,
            None,
            &format!("automation:\n  rules:\n    - name: Ask\n      on:\n        job_completed:\n          set: {set}\n"),
        )
        .expect("automation rules");
        run_t3(&fixtures, "review").success();
        assert_eq!(mcp_calls(root, "t3_thread_organize"), vec![serde_json::json!({"threadId": "thread-0", "action": "settle"})], "{set}");
        assert!(job_logs(&fixtures).contains("Settled the T3 Code thread https://t3.test/thread-0"), "{set}: the job says so");
    }
}

/// DEV-652: a thread whose job failed stays active in T3 Code, and a settle T3 Code refuses is a note: the job still
/// completes.
#[test]
fn a_t3_thread_stays_active_when_its_job_failed_or_t3_code_refuses() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    run_t3(&fixtures, "review").failure();
    assert_eq!(mcp_calls(root, "t3_thread_organize"), Vec::<serde_json::Value>::new(), "no thread was settled");
    std::fs::write(root.join("organize-error"), "T3 Code refuses").unwrap();
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    run_t3(&fixtures, "review").success();
    assert!(job_logs(&fixtures).contains("The T3 Code thread was not settled: "), "the refusal is a note");
}

/// A settle in the fake T3 Code server takes the milliseconds its `settle-delay-ms` file names, as a slow T3 Code
/// server did (DEV-1128).
fn settle_delay(dir: &Path) {
    if let Some(ms) = std::fs::read_to_string(dir.join("settle-delay-ms")).ok().and_then(|ms| ms.trim().parse().ok()) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

/// DEV-1128: settling an earlier job's thread took longer than the new session's idle TTL, before the job sent its
/// prompt; the session's agent stopped and the job failed with "session … has ended". The job settles beside its
/// first prompt.
#[test]
fn a_slow_settle_of_an_earlier_thread_does_not_end_the_new_session() {
    let (fixtures, _env) = t3_harness("");
    let _ttl = EnvVarGuard::set("LOTAR_TEST_SESSION_IDLE_TTL_MS", "1000");
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    run_t3(&fixtures, "fix").failure();
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    std::fs::write(root.join("settle-delay-ms"), "2500").unwrap();
    run_t3(&fixtures, "review").success();
    let logs = job_logs(&fixtures);
    assert!(!logs.contains("has ended"), "the prompt reached the new session: {logs}");
    assert_eq!(settled_threads(root)[0], "thread-0", "the earlier thread is still settled");
    assert!(logs.contains("Settled the T3 Code thread https://app.t3.codes/threads/env-test/thread-0"), "the job says so: {logs}");
}

/// The fake T3 Code server's settled threads, in the order it settled them, through `t3_thread_organize` or the
/// internal API's `thread.settle` (DEV-917).
fn settled_threads(root: &Path) -> Vec<String> {
    let calls = std::fs::read_to_string(root.join("t3-mcp.log")).unwrap_or_default();
    let settle = |line: &str| line.strip_prefix("t3_thread_organize ").or_else(|| line.strip_prefix("ws_settle ")).map(str::to_string);
    let threads = calls
        .lines()
        .filter_map(settle)
        .map(|args| serde_json::from_str::<serde_json::Value>(&args).unwrap()["threadId"].as_str().unwrap_or_default().to_string());
    threads.collect()
}

/// DEV-747: a failed job's thread stayed active for good, also after later jobs settled their own threads (DEV-732).
/// It is settled once a later job on the ticket starts (DEV-876), before that job settles its own thread.
#[test]
fn a_failed_jobs_thread_is_settled_once_a_later_job_completes() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    run_t3(&fixtures, "fix").failure();
    assert!(settled_threads(root).is_empty(), "a failed job keeps its thread active");
    // As DEV-729's threads did, the thread completes after its job failed.
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    run_t3(&fixtures, "review").success();
    assert_eq!(settled_threads(root), vec!["thread-0", "thread-1"], "the later job settles the kept thread as it starts, then its own");
    let logs = job_logs(&fixtures);
    assert!(logs.contains("Settled the T3 Code thread https://app.t3.codes/threads/env-test/thread-0"), "the failed job's log says so: {logs}");
}

/// DEV-941: T3 Code's thread list leaves out older settled and archived threads. A later job's thread it leaves out
/// counts as settled, so an open ticket's earlier completed kept thread is settled (DEV-747); the unlisted thread itself
/// is never settled.
#[test]
fn a_later_thread_the_list_leaves_out_counts_as_settled() {
    let (fixtures, _env) = t3_harness("");
    // Each look runs: none waits out the look interval.
    let _look = EnvVarGuard::set("LOTAR_AGENT_RESUMED_LOOK_SECONDS", "0");
    let root = fixtures.get_temp_path();
    // Both jobs fail, so their threads stay active; the threads complete after it, as DEV-729's did.
    // Without a list, the later job's start doesn't settle the earlier thread (DEV-876).
    for (profile, failed) in [("fix", "failed-thread-0"), ("review", "failed-thread-1")] {
        std::fs::write(root.join(failed), "").unwrap();
        run_t3(&fixtures, profile).failure();
        std::fs::remove_file(root.join(failed)).unwrap();
    }
    std::fs::write(root.join("list-threads"), "").unwrap();
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    assert!(settled_threads(root).is_empty(), "the later thread is listed unsettled");
    std::fs::write(root.join("hidden-thread-1"), "").unwrap();
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    assert_eq!(settled_threads(root), vec!["thread-0"], "the unlisted later thread counts as settled, and isn't settled itself");
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    assert_eq!(settled_threads(root), vec!["thread-0"], "a later look settles nothing more");
}

/// DEV-747: a failed job's thread stays active until its ticket is done, however it got there; the look `lotar serve`
/// runs at its start and every 30 seconds settles it then.
#[test]
fn a_failed_jobs_thread_is_settled_once_the_ticket_is_done() {
    let (fixtures, _env) = t3_harness("");
    // Each look runs: none waits out the look interval.
    let _look = EnvVarGuard::set("LOTAR_AGENT_RESUMED_LOOK_SECONDS", "0");
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    run_t3(&fixtures, "review").failure();
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    assert!(settled_threads(root).is_empty(), "the ticket is open and no later job moved it on");
    let update = lotar::api_types::TaskUpdate { status: Some("Done".into()), ..Default::default() };
    TaskService::update(&mut fixtures.create_storage(), "TEST-1", update).unwrap();
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    assert_eq!(settled_threads(root), vec!["thread-0"]);
    assert!(job_logs(&fixtures).contains("Settled the T3 Code thread https://t3.test/thread-0"), "the job's log says so");
}

/// DEV-876: a done ticket's threads are all settled, whatever their run's outcome, not only the completed ones.
#[test]
fn a_done_tickets_ended_threads_are_settled_whatever_their_outcome() {
    for status in ["failed", "interrupted", "cancelled", "idle"] {
        let (fixtures, _env) = t3_harness("");
        let root = fixtures.get_temp_path();
        std::fs::write(root.join("list-threads"), "").unwrap();
        std::fs::write(root.join("failed-thread-0"), "").unwrap();
        run_t3(&fixtures, "fix").failure();
        std::fs::remove_file(root.join("failed-thread-0")).unwrap();
        assert!(settled_threads(root).is_empty(), "{status}: an open ticket keeps its only thread");
        std::fs::write(root.join("listed-thread-0"), status).unwrap();
        let update = lotar::api_types::TaskUpdate { status: Some("Done".into()), ..Default::default() };
        TaskService::update(&mut fixtures.create_storage(), "TEST-1", update).unwrap();
        AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
        assert_eq!(settled_threads(root), vec!["thread-0"], "{status}");
        assert!(job_logs(&fixtures).contains("Settled the T3 Code thread https://app.t3.codes/threads/env-test/thread-0"), "{status}: the job's log says so");
    }
}

/// DEV-754: a kept thread T3 Code refuses to settle is named by the link its thread list shows (T3 Code's hosted link, DEV-941), not by its id.
#[test]
fn a_kept_thread_that_isnt_settled_is_named_by_its_link() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    run_t3(&fixtures, "fix").failure();
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    std::fs::write(root.join("organize-error"), "T3 Code refuses").unwrap();
    let update = lotar::api_types::TaskUpdate { status: Some("Done".into()), ..Default::default() };
    TaskService::update(&mut fixtures.create_storage(), "TEST-1", update).unwrap();
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    let logs = job_logs(&fixtures);
    assert!(logs.contains("The T3 Code thread https://app.t3.codes/threads/env-test/thread-0 was not settled: "), "{logs}");
}

/// DEV-928: a done ticket's `failed` thread, settled through T3 Code's internal API (DEV-917), that the API refuses is
/// noted once per process and settled at the next look once the API answers.
#[test]
fn a_failed_thread_the_internal_api_doesnt_settle_is_noted_once_and_retried() {
    let (fixtures, _env) = t3_harness("");
    // Each look runs: none waits out the look interval.
    let _look = EnvVarGuard::set("LOTAR_AGENT_RESUMED_LOOK_SECONDS", "0");
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    run_t3(&fixtures, "fix").failure();
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    std::fs::write(root.join("listed-thread-0"), "failed").unwrap();
    std::fs::write(root.join("ws-refuse"), "").unwrap();
    let update = lotar::api_types::TaskUpdate { status: Some("Done".into()), ..Default::default() };
    TaskService::update(&mut fixtures.create_storage(), "TEST-1", update).unwrap();
    let refused = "The T3 Code thread https://t3.test/thread-0 was not settled: ";
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    assert!(settled_threads(root).is_empty(), "the API refused it");
    assert_eq!(job_logs(&fixtures).matches(refused).count(), 1, "{}", job_logs(&fixtures));
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    assert_eq!(job_logs(&fixtures).matches(refused).count(), 1, "a second look adds no note");
    std::fs::remove_file(root.join("ws-refuse")).unwrap();
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    assert_eq!(settled_threads(root), vec!["thread-0"]);
    assert!(std::fs::read_to_string(root.join("t3-mcp.log")).unwrap().contains("ws_settle "), "settled through the internal API");
    assert!(job_logs(&fixtures).contains("Settled the T3 Code thread https://app.t3.codes/threads/env-test/thread-0"));
}

/// DEV-810: a ticket's next job reuses its session's name, so the harnessmux record holds only the newest thread. The
/// older thread a failed job kept is settled all the same, as the later job starts (DEV-876). The later job starts its own
/// session (`--session new`): continuing thread-0 would hand off and keep its record as `<name>.<stamp>` (DEV-611).
#[test]
fn a_kept_thread_whose_session_holds_a_newer_thread_is_settled() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    run_t3(&fixtures, "fix").failure();
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    lotar::services::automation_service::AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Fixed\n      on:\n        job_completed:\n          set: { status: Done }\n",
    )
    .expect("automation rules");
    run_t3_with(&fixtures, "fix", &["--session", "new"]).success();
    let logs = job_logs(&fixtures);
    assert_eq!(settled_threads(root), vec!["thread-0", "thread-1"], "{logs}");
    assert!(logs.contains("Settled the T3 Code thread https://app.t3.codes/threads/env-test/thread-0"), "{logs}");
}

/// DEV-810: the session of a kept thread ran in the ticket's worktree, which went with the merge. `t3` runs in the
/// repository's checkout instead, so the thread is still settled once its ticket is done.
#[test]
fn a_kept_thread_whose_worktree_is_gone_is_settled() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    run_t3(&fixtures, "fix").failure();
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    git(root, &["worktree", "remove", "--force", &ticket_worktree(&fixtures).display().to_string()]);
    let update = lotar::api_types::TaskUpdate { status: Some("Done".into()), ..Default::default() };
    TaskService::update(&mut fixtures.create_storage(), "TEST-1", update).unwrap();
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    let logs = job_logs(&fixtures);
    assert_eq!(settled_threads(root), vec!["thread-0"], "{logs}");
    assert!(logs.contains("Settled the T3 Code thread https://t3.test/thread-0"), "{logs}");
}

/// DEV-810: a job thread no job log names any more (logs pruned, harnessmux record gone) is found by its title in
/// `t3 thread list` and settled once its ticket is done, also one whose run failed (DEV-876), in the runtime mode of
/// its profile's permissions (thread-0, `auto-accept-edits`) or in `full-access` (thread-9, before harnessmux 0.6.1,
/// DEV-1096). One of an open ticket,
/// one in auto mode (not a job's), and one that still runs stay as they are.
#[test]
fn a_done_tickets_job_thread_without_a_job_log_is_settled_by_its_title() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    run_t3(&fixtures, "fix").failure();
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    TaskService::create(&mut fixtures.create_storage(), TaskCreate { title: "Open".into(), project: Some("TEST".into()), ..Default::default() }).unwrap();
    let threads = [
        ("thread-7", "TEST-2 fix: Open", false),
        ("thread-8", "TEST-1 Asked by hand", true),
        ("thread-9", "TEST-1 review: Failed", false),
        ("thread-10", "TEST-1 merge: Runs", false),
    ];
    std::fs::write(root.join("listed-thread-9"), "failed").unwrap();
    std::fs::write(root.join("running-thread-10"), "").unwrap();
    for (id, title, auto) in threads {
        let thread = root.join("t3-threads").join(id);
        std::fs::create_dir_all(&thread).unwrap();
        std::fs::write(thread.join("title"), title).unwrap();
        std::fs::write(thread.join("tree"), root.display().to_string()).unwrap();
        if auto {
            std::fs::write(thread.join("auto"), "").unwrap();
        }
    }
    for entry in std::fs::read_dir(fixtures.tasks_root.join("@agent-logs")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "jsonl") {
            std::fs::remove_file(path).unwrap();
        }
    }
    std::fs::remove_dir_all(root.join("harnessmux/state/sessions")).unwrap();
    let update = lotar::api_types::TaskUpdate { status: Some("Done".into()), ..Default::default() };
    TaskService::update(&mut fixtures.create_storage(), "TEST-1", update).unwrap();
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    let mut settled = settled_threads(root);
    settled.sort();
    assert_eq!(settled, vec!["thread-0", "thread-9"]);
}

/// DEV-747: a kept thread whose run still goes is left alone, also on a done ticket.
#[test]
fn a_kept_thread_that_still_runs_is_left_alone() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    run_t3(&fixtures, "fix").failure();
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    std::fs::write(root.join("running-thread-0"), "").unwrap();
    let update = lotar::api_types::TaskUpdate { status: Some("Done".into()), ..Default::default() };
    TaskService::update(&mut fixtures.create_storage(), "TEST-1", update).unwrap();
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    assert!(settled_threads(root).is_empty(), "the thread still runs");
}

/// DEV-729: a thread that ends a turn waiting on its own background command (status `waiting`,
/// `pendingBackgroundTasks`) still works; its job runs on until the thread's run completes, instead of failing with
/// "ended with status 'waiting'" and being retried while the thread still works.
#[test]
fn a_t3_job_runs_on_while_its_thread_waits_on_a_background_command() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    let background = root.join("background-thread-0");
    std::fs::write(&background, "2").unwrap();
    run_t3(&fixtures, "fix").success();
    assert!(!background.exists(), "the job followed the thread through its background wait");
    assert!(ticket_worktree(&fixtures).join("fix.txt").is_file(), "the thread's work landed");
    assert_eq!(mcp_calls(root, "t3_thread_launch").len(), 1, "no second thread started");
    let logs = job_logs(&fixtures);
    assert!(!logs.contains("ended with status 'waiting'") && !logs.contains("agent_job_failed"), "{logs}");
}

/// DEV-618, DEV-652: a job whose profile sets `tools.disallowed` and `env` writes them into the ticket's worktree
/// before its thread starts there; its log says so, and no commit takes the file. A profile on another provider than
/// Claude writes nothing.
#[test]
fn a_t3_job_gives_the_tickets_worktree_the_profiles_tools_and_env() {
    let (fixtures, _env) = t3_harness_with(&[
        ("fix", "echo fix > fix.txt", "    tools:\n      disallowed: [Artifact]\n"),
        ("other", "", "    provider: codex\n    model: m\n    tools:\n      disallowed: [Artifact]\n"),
    ]);
    let root = fixtures.get_temp_path();
    run_t3(&fixtures, "fix").success();
    let file = ticket_worktree(&fixtures).join(".claude/settings.local.json");
    let settings: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(settings["permissions"], serde_json::json!({"deny": ["Artifact"]}));
    assert_eq!(settings["env"]["FAKE_RUN"], "echo fix > fix.txt", "{settings}");
    assert!(job_logs(&fixtures).contains("Wrote .claude/settings.local.json"), "{}", job_logs(&fixtures));
    let committed = std::process::Command::new("git").args(["log", "--name-only", "--format=", "main..agent/TEST-1"]).current_dir(root).output().unwrap();
    let committed = String::from_utf8_lossy(&committed.stdout).to_string();
    assert!(committed.contains("fix.txt") && !committed.contains(".claude"), "{committed}");

    std::fs::remove_file(&file).unwrap();
    run_t3_with(&fixtures, "other", &["--session", "new"]).success();
    assert!(!file.exists(), "a codex thread gets no Claude settings");
}

/// DEV-619: a continued thread is renamed to the profile's thread_name before its turn is sent, with a session token
/// that lotar revokes afterwards.
#[test]
fn a_continued_thread_is_renamed_before_its_turn() {
    let named = "    session: continue\n    thread_name: \"${{ticket.id}} fix: ${{ticket.title}}\"\n";
    let (fixtures, _env) = t3_harness_with(&[("fix", "", named)]);
    let root = fixtures.get_temp_path();
    run_t3(&fixtures, "fix").success();
    assert_eq!(mcp_calls(root, "t3_thread_launch")[0]["title"], "TEST-1 fix: Rework", "a new thread gets the name");
    assert!(mcp_calls(root, "ws_rename").is_empty(), "a new thread isn't renamed");
    run_t3(&fixtures, "fix").success();
    let rename = mcp_calls(root, "ws_rename");
    assert_eq!(rename.len(), 1, "{rename:?}");
    assert_eq!(rename[0]["type"], "thread.metadata.update");
    assert_eq!(rename[0]["threadId"], "thread-0");
    assert_eq!(rename[0]["title"], "TEST-1 fix: Rework");
    let log = std::fs::read_to_string(root.join("t3-mcp.log")).unwrap();
    let (renamed, sent) = (log.find("ws_rename").unwrap(), log.find("t3_thread_send").unwrap());
    assert!(renamed < sent, "the rename comes before the continued turn: {log}");
    assert!(job_logs(&fixtures).contains("Renamed the T3 Code thread thread-0 to \\\"TEST-1 fix: Rework\\\"."), "{}", job_logs(&fixtures));
    assert!(std::fs::read_to_string(root.join("t3-auth.log")).unwrap_or_default().contains("auth session revoke s1"));
}

/// DEV-619: a rename that T3 Code's server refuses is logged and the job runs on.
#[test]
fn a_continued_thread_that_cant_be_renamed_runs_on() {
    let named = "    session: continue\n    thread_name: \"${{ticket.id}} fix: ${{ticket.title}}\"\n";
    let (fixtures, _env) = t3_harness_with(&[("fix", "", named)]);
    let root = fixtures.get_temp_path();
    run_t3(&fixtures, "fix").success();
    std::fs::write(root.join("ws-refuse"), "").unwrap();
    run_t3(&fixtures, "fix").success();
    let logs = job_logs(&fixtures);
    assert!(logs.contains("Could not rename the continued T3 Code thread to \\\"TEST-1 fix: Rework\\\", so it keeps its name: "), "{logs}");
    assert_eq!(mcp_calls(root, "t3_thread_send").len(), 1, "the continued turn was sent");
}

/// DEV-594: a fix job's thread hit the usage limit, so the job failed, and T3 Code resumed the thread on its own when
/// the limit reset. The next fix job started beside it, and both committed. A job now waits while T3 Code still runs
/// an earlier job's thread on the ticket.
#[test]
fn no_job_starts_while_t3_code_still_runs_an_earlier_jobs_thread() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    run_t3(&fixtures, "fix").success();
    let fix = rev(root, "agent/TEST-1");
    let running = root.join("running-thread-0");
    std::fs::write(&running, "").unwrap();
    run_t3(&fixtures, "review").failure().stderr(
        predicate::str::contains("Ticket 'TEST-1' already has an active job: the T3 Code thread thread-0 of the job job-")
            .and(predicate::str::contains(" still runs")),
    );
    assert_eq!(std::fs::read_to_string(root.join("t3.log")).unwrap().lines().count(), 1, "no second thread started");
    std::fs::remove_file(&running).unwrap();
    run_t3(&fixtures, "review").success();
    let log = std::fs::read_to_string(root.join("t3.log")).unwrap();
    assert_eq!(log.lines().nth(1).unwrap_or_default(), format!("thread-1 agent/TEST-1 {fix}"), "the review starts from the fix: {log}");
}

/// DEV-583: a thread from before DEV-652 left uncommitted work in a worktree T3 Code made, on a branch of its own
/// from `agent/TEST-1`. The next job's prompt names it.
#[test]
fn a_t3_job_learns_where_an_earlier_threads_uncommitted_work_is() {
    let elsewhere = tempfile::tempdir().unwrap();
    let (fixtures, _env) = t3_harness_with(&[("fix", "", ""), ("review", "", ""), ("merge", "", "")]);
    let root = fixtures.get_temp_path();
    let earlier = elsewhere.path().join("earlier");
    git(root, &["branch", "agent/TEST-1"]);
    git(root, &["worktree", "add", "-q", "-b", "t3/topic-9", earlier.to_str().unwrap(), "agent/TEST-1"]);
    std::fs::write(earlier.join("half-done.txt"), "work").unwrap();
    run_t3(&fixtures, "fix").success();
    let prompt = std::fs::read_to_string(root.join("t3.log.prompt-0")).unwrap();
    assert!(prompt.contains("You work in a git worktree on branch `agent/TEST-1`, separate from the main checkout."), "{prompt}");
    let earlier = std::fs::canonicalize(&earlier).unwrap();
    assert!(prompt.contains(&format!("uncommitted changes in `{}` (branch `t3/topic-9`)", earlier.display())), "{prompt}");
    assert!(earlier.join("half-done.txt").is_file(), "the earlier work stays where it is");
    // DEV-608: the changes stay there after the retry, so later jobs learn they may be carried over or dropped already,
    // and a merge job doesn't hear of them.
    assert!(prompt.contains("A job that takes the work over (a fix or rework)"), "{prompt}");
    run_t3(&fixtures, "review").success();
    let prompt = std::fs::read_to_string(root.join("t3.log.prompt-1")).unwrap();
    assert!(prompt.contains("carried them over or dropped them already") && prompt.contains("A review job leaves them alone"), "{prompt}");
    run_t3(&fixtures, "merge");
    let prompt = std::fs::read_to_string(root.join("t3.log.prompt-2")).unwrap();
    assert!(prompt.contains("This is a merge job") && !prompt.contains("half-done") && !prompt.contains(&earlier.display().to_string()), "{prompt}");
}

/// DEV-600: harnessmux counts a thread with an `activeRunId` as running whatever its status says, and T3 Code shows a
/// thread that waits for an answer as `running` with a pending request. Only the status was read. Both hold the
/// ticket, and the error says which one it is.
#[test]
fn a_thread_with_an_active_run_or_a_question_holds_the_ticket() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    run_t3(&fixtures, "fix").success();
    let active = root.join("active-thread-0");
    std::fs::write(&active, "").unwrap();
    run_t3(&fixtures, "review")
        .failure()
        .stderr(predicate::str::contains("the T3 Code thread thread-0 of the job job-").and(predicate::str::contains(" still runs")));
    std::fs::remove_file(&active).unwrap();
    let waiting = root.join("waiting-thread-0");
    std::fs::write(&waiting, "").unwrap();
    run_t3(&fixtures, "review")
        .failure()
        .stderr(predicate::str::contains("the T3 Code thread thread-0 of the job job-").and(predicate::str::contains(" waits for an answer")));
    assert_eq!(std::fs::read_to_string(root.join("t3.log")).unwrap().lines().count(), 1, "no second thread started");
}

/// DEV-2425: a harness with a finished `fix` job on `codex` in `thread-0`, for a second job that names `claudeAgent`.
/// The agent's turns copy the machine's records of running jobs to `active-<n>` (n: 0 for the first job).
fn dev2425_codex_thread() -> (TestFixtures, Vec<EnvVarGuard>) {
    let (fixtures, mut env) = t3_harness_with(&[(
        "fix",
        "n=$(ls -d $LOTAR_TEST_ROOT/active-* 2>/dev/null | wc -l | tr -d ' '); cp -R $LOTAR_TEST_ROOT/queue $LOTAR_TEST_ROOT/active-$n",
        "    provider: codex\n    model: gpt-6.2-sol\n    continue_within_minutes: 55\n",
    )]);
    let root = fixtures.get_temp_path().to_path_buf();
    env.push(EnvVarGuard::set("LOTAR_TEST_ROOT", root.to_str().unwrap()));
    env.push(EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap()));
    run_t3(&fixtures, "fix").success();
    assert_eq!(dev1839_launched_on(&root), ["codex"]);
    assert_eq!(dev2425_fix_provider(&fixtures).as_deref(), Some("codex"));
    (fixtures, env)
}

fn dev2425_fix_provider(fixtures: &TestFixtures) -> Option<String> {
    let ticket = std::fs::read_to_string(fixtures.tasks_root.join("TEST/1.yml")).unwrap();
    ticket.lines().find_map(|line| line.strip_prefix("fix_provider: ")).map(str::to_string)
}

const DEV2425_ON_CLAUDE: [&str; 4] = ["--session", "continue", "--provider", "claudeAgent"];

/// DEV-2425: a job that names Claude but goes on in the Codex thread is Codex's: its `fix_provider`, and the provider
/// whose slot it takes while it runs.
#[test]
fn dev2425_a_continued_job_counts_for_the_threads_provider() {
    let (fixtures, _env) = dev2425_codex_thread();
    let root = fixtures.get_temp_path();
    run_t3_with(&fixtures, "fix", &DEV2425_ON_CLAUDE).success();
    assert_eq!(dev1839_launched_on(root), ["codex"], "{}", job_logs(&fixtures));
    assert_eq!(mcp_calls(root, "t3_thread_send").len(), 1);
    let running = std::process::Command::new("grep").args(["-rhoE", r#""provider": ?"[^"]*""#, root.join("active-1").to_str().unwrap()]).output().unwrap();
    let running = String::from_utf8(running.stdout).unwrap();
    assert!(running.contains("codex") && !running.contains("claude"), "{running}");
    assert_eq!(dev2425_fix_provider(&fixtures).as_deref(), Some("codex"));
    let slots = std::fs::read_to_string(root.join("queue/agent-queue/provider-slots.json")).unwrap();
    assert!(!slots.contains("TEST-1"), "the job's end gives its slot back: {slots}");
}

/// DEV-2425: the thread's provider has no free slot: the job runs on the provider it names, in a new thread.
#[test]
fn dev2425_a_full_thread_provider_sends_the_job_to_its_own_in_a_new_thread() {
    let (fixtures, _env) = dev2425_codex_thread();
    let root = fixtures.get_temp_path();
    let slot = |n: u32| {
        serde_json::json!({
            "key": format!("/elsewhere/.tasks\nOTHER-{n}"), "provider": "codex", "pid": std::process::id(), "at": jiff::Timestamp::now().to_string(),
        })
    };
    let ledger = serde_json::json!({ "reservations": [slot(1), slot(2), slot(3)] });
    std::fs::write(root.join("queue/agent-queue/provider-slots.json"), ledger.to_string()).unwrap();
    run_t3_with(&fixtures, "fix", &DEV2425_ON_CLAUDE).success();
    let logs = job_logs(&fixtures);
    assert_eq!(dev1839_launched_on(root), ["codex", "claudeAgent"], "{logs}");
    assert!(mcp_calls(root, "t3_thread_send").is_empty(), "{logs}");
    assert!(logs.contains("its thread runs on codex, which has no free slot (3 of"), "{logs}");
    assert_eq!(dev2425_fix_provider(&fixtures).as_deref(), Some("claude"));
}

/// DEV-2425: a usage limit in the continued Codex thread is Codex's: the retry waits for it there, and Claude, which
/// the job named, isn't held.
#[test]
fn dev2425_a_usage_limit_in_the_continued_thread_is_the_threads_providers() {
    let (fixtures, mut env) = dev2425_codex_thread();
    env.push(EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1"));
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    std::fs::write(root.join("limit-thread-0"), "Codex usage limit reached. Try again later.").unwrap();
    let _ = run_t3_with(&fixtures, "fix", &DEV2425_ON_CLAUDE);
    let logs = job_logs(&fixtures);
    assert!(logs.contains("Paused, not failed: codex hit its usage limit"), "{logs}");
    let retry = dev963_retry(&fixtures);
    assert_eq!((retry.provider.as_deref(), retry.model.as_deref()), (Some("codex"), Some("gpt-6.2-sol")), "{retry:?}");
    assert_eq!(dev2425_fix_provider(&fixtures).as_deref(), Some("codex"));
}

/// DEV-833: each retry of a t3 job paused on a usage limit started one more thread, and T3 Code resumed every one of
/// them at the reset, in the same worktree. The retry now sends its turn to the paused job's thread, also when it
/// waited longer than `continue_within_minutes`.
#[test]
fn a_t3_jobs_retry_after_a_usage_limit_continues_its_thread() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "    continue_within_minutes: 0\n")]);
    let root = fixtures.get_temp_path();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let _wait = EnvVarGuard::set("LOTAR_AGENT_USAGE_LIMIT_WAIT_SECONDS", "1");
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    std::fs::write(root.join("limit-thread-0"), "Claude API rate limit reached. Try again later.").unwrap();
    let _ = run_t3(&fixtures, "fix");
    let tasks_dir = fixtures.tasks_root.clone();
    let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
    let retry = pending.iter().find(|entry| entry.ticket_id == "TEST-1").unwrap_or_else(|| panic!("the job is queued again: {pending:?}"));
    assert_eq!(retry.session, Some(lotar::config::types::AgentSession::Continue), "{retry:?}");
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    std::fs::remove_file(root.join("limit-thread-0")).unwrap();
    AgentQueueService::run_worker(&tasks_dir).unwrap();
    wait_for_jobs_to_end(&tasks_dir);
    assert_eq!(mcp_calls(root, "t3_thread_launch").len(), 1, "one thread for the ticket");
    let sends = mcp_calls(root, "t3_thread_send");
    assert_eq!(sends.len(), 1, "{sends:?}");
    assert_eq!(sends[0]["threadId"], "thread-0", "the retry's turn goes to the paused job's thread");
    assert!(job_logs(&fixtures).contains("in the same T3 Code thread"), "{}", job_logs(&fixtures));
}

/// DEV-912 (local LOCA-631): a job that took over a thread T3 Code ran again (DEV-626) had no request to retry, so a
/// usage limit that stopped its run failed it, into the failure rules, where a job lotar started paused. It now pauses
/// as well, after the work it did, and its retry continues the thread.
#[test]
fn a_taken_over_t3_job_that_hits_a_usage_limit_pauses_and_its_retry_continues_the_thread() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "    continue_within_minutes: 0\n")]);
    let root = fixtures.get_temp_path();
    let tasks_dir = fixtures.tasks_root.clone();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let _wait = EnvVarGuard::set("LOTAR_AGENT_USAGE_LIMIT_WAIT_SECONDS", "1");
    run_t3(&fixtures, "fix").success();
    // T3 Code runs the job's thread again; lotar takes it over, then the run stops on Claude's 5-hour limit.
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("running-thread-0"), "").unwrap();
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);
    let job = lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").expect("a job takes the thread over");
    std::fs::write(root.join("limit-thread-0"), "Claude API rate limit reached. Try again later.").unwrap();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    std::fs::remove_file(root.join("running-thread-0")).unwrap();
    wait_for_jobs_to_end(&tasks_dir);
    let ended = AgentJobService::get_job(&job.job_id).expect("the taken-over job");
    assert_eq!(ended.status, "paused", "{ended:?}\n{}", job_logs(&fixtures));
    assert!(!job_logs(&fixtures).contains("agent_job_failed"), "no job failed: {}", job_logs(&fixtures));
    let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
    let retry = pending.iter().find(|entry| entry.ticket_id == "TEST-1").unwrap_or_else(|| panic!("the job is queued again: {pending:?}"));
    assert_eq!((retry.agent.as_str(), retry.session), ("fix", Some(lotar::config::types::AgentSession::Continue)), "{retry:?}");
    assert!(retry.not_before.is_some(), "the retry waits for the reset: {retry:?}");
    assert_eq!(retry.prompt, "Work on it", "the retry asks what the thread's first job asked");

    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    std::fs::remove_file(root.join("limit-thread-0")).unwrap();
    std::fs::remove_file(root.join("list-threads")).unwrap();
    AgentQueueService::run_worker(&tasks_dir).unwrap();
    wait_for_jobs_to_end(&tasks_dir);
    assert_eq!(mcp_calls(root, "t3_thread_launch").len(), 1, "one thread for the ticket");
    let sends = mcp_calls(root, "t3_thread_send");
    assert_eq!(sends.len(), 1, "{sends:?}");
    assert_eq!(sends[0]["threadId"], "thread-0", "the retry's turn goes to the taken-over thread");
}

/// A `review` profile on a fake T3 Code thread whose turn posts the file `verdict` as the thread's comment, once. The
/// rules are as a repository has them: a started review drops an earlier pass, and one that completes without a verdict
/// gets `no-verdict`. The first review comments `verdict` and then pauses on a usage limit.
fn a_review_paused_after_its_verdict(verdict: &str) -> (TestFixtures, Vec<EnvVarGuard>) {
    let post = format!(
        "[ -e ../../verdict ] && T3CODE_THREAD_ID=thread-0 {} comment TEST-1 -F ../../verdict; rm -f ../../verdict",
        crate::common::lotar_bin().display()
    );
    let (fixtures, mut env) = t3_harness_with(&[("review", &post, "    continue_within_minutes: 0\n"), ("fix", "", "")]);
    let root = fixtures.get_temp_path();
    std::fs::write(
        fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Review starts\n      when:\n        assignee: \"@review\"\n      on:\n        job_started:\n          remove:\n            tags: [review-passed]\n    - name: No verdict\n      when:\n        assignee: \"@review\"\n        not:\n          any:\n            - tags: review-passed\n            - tags: review-blocked\n      on:\n        job_completed:\n          add:\n            tags: [no-verdict]\n",
    )
    .unwrap();
    env.extend([
        EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap()),
        EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1"),
        EnvVarGuard::set("LOTAR_AGENT_USAGE_LIMIT_WAIT_SECONDS", "1"),
    ]);
    let assign = lotar::api_types::TaskUpdate { assignee: Some("@review".into()), ..Default::default() };
    let quiet = lotar::services::task_service::TaskUpdateContext::automation_disabled();
    TaskService::update_with_context(&mut fixtures.create_storage(), "TEST-1", assign, quiet).unwrap();
    std::fs::write(root.join("verdict"), verdict).unwrap();
    std::fs::write(root.join("failed-thread-0"), "").unwrap();
    std::fs::write(root.join("limit-thread-0"), "Claude API rate limit reached. Try again later.").unwrap();
    let _ = run_t3(&fixtures, "review");
    let task = ticket(&fixtures);
    let comment = task.comments.iter().find(|comment| comment.text == verdict).unwrap_or_else(|| panic!("{:?}\n{}", task.comments, job_logs(&fixtures)));
    assert!(comment.job.is_some(), "the comment is the job's: {comment:?}");
    assert_eq!(AgentQueueService::list_pending(&fixtures.tasks_root).unwrap().len(), 1, "the review paused: {}", job_logs(&fixtures));
    assert!(task.tags.is_empty(), "a paused review gets no tag yet: {:?}", task.tags);
    std::fs::remove_file(root.join("failed-thread-0")).unwrap();
    std::fs::remove_file(root.join("limit-thread-0")).unwrap();
    (fixtures, env)
}

fn ticket(fixtures: &TestFixtures) -> lotar::api_types::TaskDTO {
    TaskService::get(&fixtures.create_storage(), "TEST-1", None).unwrap()
}

/// T3 Code runs the ticket's thread again, lotar takes it over, and its run ends without another comment.
fn take_over_and_end(fixtures: &TestFixtures) {
    let root = fixtures.get_temp_path();
    std::fs::write(root.join("list-threads"), "").unwrap();
    std::fs::write(root.join("running-thread-0"), "").unwrap();
    AgentJobService::adopt_resumed_t3_threads(&fixtures.tasks_root);
    assert!(lotar::services::agent_active_jobs::for_ticket(&fixtures.tasks_root, "TEST-1").is_some(), "a job takes the thread over");
    std::fs::remove_file(root.join("running-thread-0")).unwrap();
    wait_for_jobs_to_end(&fixtures.tasks_root);
}

/// DEV-1838 (foundera FND-151): the job that takes over a paused review's thread ended with nothing left to say, and the
/// verdict the paused job had commented didn't count, so the work was reviewed again.
#[test]
fn a_taken_over_reviews_verdict_from_before_its_pause_counts() {
    for (verdict, tag) in [("Review: passed", "review-passed"), ("Review: blocking. No test.", "review-blocked")] {
        let (fixtures, _env) = a_review_paused_after_its_verdict(verdict);
        take_over_and_end(&fixtures);
        assert_eq!(ticket(&fixtures).tags, [tag], "{}", job_logs(&fixtures));
        assert!(AgentQueueService::list_pending(&fixtures.tasks_root).unwrap().is_empty(), "no second review waits");
        assert_eq!(mcp_calls(fixtures.get_temp_path(), "t3_thread_launch").len(), 1, "one review thread");
        assert!(mcp_calls(fixtures.get_temp_path(), "t3_thread_send").is_empty(), "no second turn");
    }
}

/// DEV-1838: the queue's own retry after the pause continues the thread as a new job, with the same gap.
#[test]
fn a_retried_reviews_verdict_from_before_its_pause_counts() {
    let (fixtures, _env) = a_review_paused_after_its_verdict("Review: passed");
    AgentQueueService::run_worker(&fixtures.tasks_root).unwrap();
    wait_for_jobs_to_end(&fixtures.tasks_root);
    assert_eq!(mcp_calls(fixtures.get_temp_path(), "t3_thread_send").len(), 1, "the retry ran in the thread");
    assert_eq!(ticket(&fixtures).tags, ["review-passed"], "{}", job_logs(&fixtures));
}

/// DEV-1838: a ticket moved since the verdict, as for a rework, is in a new review round.
#[test]
fn a_paused_reviews_verdict_from_before_a_rework_does_not_count() {
    let (fixtures, _env) = a_review_paused_after_its_verdict("Review: passed");
    for status in ["InProgress", "Todo"] {
        let quiet = lotar::services::task_service::TaskUpdateContext::automation_disabled();
        let update = lotar::api_types::TaskUpdate { status: Some(status.into()), ..Default::default() };
        TaskService::update_with_context(&mut fixtures.create_storage(), "TEST-1", update, quiet).unwrap();
    }
    take_over_and_end(&fixtures);
    assert_eq!(ticket(&fixtures).tags, ["no-verdict"], "{}", job_logs(&fixtures));
}

/// DEV-920 (local LOCA-631): a job taken over from a taken-over job asked only "Go on with the ticket's work in this
/// thread": a taken-over job writes no prompt to its log, and the usage-limit retry it replaced, which held the
/// request, went unused. It now asks what the thread's first job asked, on its profile, from that retry, else from
/// the earlier job's record.
#[test]
fn a_job_taken_over_from_a_taken_over_job_asks_the_first_jobs_request() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "    continue_within_minutes: 0\n")]);
    let root = fixtures.get_temp_path();
    let tasks_dir = fixtures.tasks_root.clone();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let _wait = EnvVarGuard::set("LOTAR_AGENT_USAGE_LIMIT_WAIT_SECONDS", "1");
    let _look = EnvVarGuard::set("LOTAR_AGENT_RESUMED_LOOK_SECONDS", "0");
    run_t3(&fixtures, "fix").success();
    std::fs::write(root.join("list-threads"), "").unwrap();
    let limit = |on: bool| {
        for file in ["limit-thread-0", "failed-thread-0"] {
            if on {
                std::fs::write(root.join(file), "Claude API rate limit reached. Try again later.").unwrap();
            } else {
                let _ = std::fs::remove_file(root.join(file));
            }
        }
    };
    // T3 Code runs the thread again (a new run each time), lotar takes it over, and the run ends.
    let take_over = |run: &str, limited: bool| {
        std::fs::write(root.join("t3-threads/thread-0/latest"), run).unwrap();
        std::fs::write(root.join("running-thread-0"), "").unwrap();
        AgentJobService::adopt_resumed_t3_threads(&tasks_dir);
        let job = lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").unwrap_or_else(|| panic!("{run}: a job takes the thread over"));
        limit(limited);
        std::fs::remove_file(root.join("running-thread-0")).unwrap();
        wait_for_jobs_to_end(&tasks_dir);
        limit(false);
        // This process keeps the ended job's session open for its idle TTL, a minute, and a session a process owns
        // is followed by a job; T3 Code resumes a thread at a limit's reset, hours later.
        let registry = lotar::services::agent_runner::registry();
        for record in registry.list(None).unwrap() {
            let _ = lotar::services::agent_runner::block_on(harnessmux::client::request(&registry, &record.name, &harnessmux::ipc::Request::Close));
        }
        job.job_id
    };
    let retry = |what: &str| {
        let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
        let retry = pending.iter().find(|entry| entry.ticket_id == "TEST-1").unwrap_or_else(|| panic!("{what}: a retry is queued: {pending:?}"));
        assert_eq!((retry.agent.as_str(), retry.prompt.as_str()), ("fix", "Work on it"), "{what}: the first job's request and profile");
    };
    // The first takeover pauses on a usage limit; its retry holds the request.
    take_over("r1", true);
    retry("the first takeover's retry");
    // At the reset T3 Code resumes the thread: the job that takes it over replaces the retry and asks the same.
    let second = take_over("r2", true);
    assert_eq!(AgentJobService::get_job(&second).map(|job| job.status).as_deref(), Some("paused"), "{}", job_logs(&fixtures));
    retry("the takeover of the paused takeover");
    // Taken over once more, it completes; the next takeover asks the completed job's request.
    assert!(AgentQueueService::remove(&tasks_dir, "TEST-1").unwrap());
    take_over("r3", false);
    take_over("r4", true);
    retry("the takeover of a completed takeover");
}

/// DEV-932: a taken-over job wrote no `run_inputs` line, so once the process that took it over had exited, the next
/// takeover found no request and asked "Go on with the ticket's work". A queue worker in a process of its own takes
/// the thread over here and exits after its run; the takeover in this process, whose registry has no record of that
/// job, asks what the thread's first job asked, on its profile.
#[test]
fn a_takeover_of_a_job_another_process_took_over_asks_the_first_jobs_request() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "    continue_within_minutes: 0\n")]);
    let root = fixtures.get_temp_path();
    let tasks_dir = fixtures.tasks_root.clone();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _wait = EnvVarGuard::set("LOTAR_AGENT_USAGE_LIMIT_WAIT_SECONDS", "1");
    let _look = EnvVarGuard::set("LOTAR_AGENT_RESUMED_LOOK_SECONDS", "0");
    run_t3(&fixtures, "fix").success();
    std::fs::write(root.join("list-threads"), "").unwrap();

    // T3 Code runs the thread again; a queue worker process takes it over, and the run ends without a usage limit.
    std::fs::write(root.join("t3-threads/thread-0/latest"), "r1").unwrap();
    std::fs::write(root.join("running-thread-0"), "").unwrap();
    let mut worker = std::process::Command::new(crate::common::lotar_bin())
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .current_dir(root)
        .args(["--tasks-dir", tasks_dir.to_str().unwrap(), "agent", "worker"])
        .spawn()
        .unwrap();
    wait_for("the worker's takeover", || lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_some());
    let taken = lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").unwrap().job_id;
    std::fs::remove_file(root.join("running-thread-0")).unwrap();
    assert!(worker.wait().unwrap().success(), "the worker exits once the taken-over job ended");
    assert!(AgentJobService::get_job(&taken).is_none(), "this process has no record of the worker's job");
    assert!(AgentQueueService::list_pending(&tasks_dir).unwrap().is_empty(), "no retry is queued");

    // T3 Code runs the thread once more; this process takes it over, and the run stops on a usage limit.
    std::fs::write(root.join("t3-threads/thread-0/latest"), "r2").unwrap();
    std::fs::write(root.join("running-thread-0"), "").unwrap();
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);
    let job = lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").expect("this process takes the thread over");
    assert_ne!(job.job_id, taken);
    for file in ["limit-thread-0", "failed-thread-0"] {
        std::fs::write(root.join(file), "Claude API rate limit reached. Try again later.").unwrap();
    }
    std::fs::remove_file(root.join("running-thread-0")).unwrap();
    wait_for_jobs_to_end(&tasks_dir);
    let pending = AgentQueueService::list_pending(&tasks_dir).unwrap();
    let retry = pending.iter().find(|entry| entry.ticket_id == "TEST-1").unwrap_or_else(|| panic!("a retry is queued: {pending:?}\n{}", job_logs(&fixtures)));
    assert_eq!((retry.agent.as_str(), retry.prompt.as_str()), ("fix", "Work on it"), "the first job's request and profile");
}

/// DEV-600: a queue entry held by an earlier job's T3 Code thread waited without a word, retrying every few hundred
/// milliseconds. Its ticket now gets one comment that says which thread holds it and what lets it go on.
#[test]
fn a_queue_entry_held_by_a_waiting_thread_says_so_once() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    run_t3(&fixtures, "fix").success();
    std::fs::write(root.join("waiting-thread-0"), "").unwrap();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let tasks_dir = fixtures.tasks_root.clone();
    let req = AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "Review it".into(), agent: Some("review".into()), ..Default::default() };
    let refused = AgentJobService::start_job_with_tasks_dir(req.clone(), &tasks_dir).unwrap_err();
    assert!(matches!(&refused, lotar::errors::LoTaRError::TicketBusy(busy) if busy.held_by.is_some()), "{refused:?}");
    assert!(AgentQueueService::enqueue(&tasks_dir, req).unwrap());
    let comments = || {
        let task = TaskService::get(&fixtures.create_storage(), "TEST-1", None).unwrap();
        task.comments.into_iter().filter(|comment| comment.text.starts_with("The queued @review job waits")).map(|comment| comment.text).collect::<Vec<_>>()
    };
    let worker = std::thread::spawn({
        let tasks_dir = tasks_dir.clone();
        move || AgentQueueService::run_worker(&tasks_dir)
    });
    wait_for("the waiting entry's comment", || !comments().is_empty());
    // The entry carries how long T3 Code's answer counts, which another process's listing goes by (DEV-2507).
    wait_for("the waiting entry's hold time", || {
        AgentQueueService::list_pending(&tasks_dir).unwrap().iter().any(|entry| entry.held_by.as_deref() == Some("thread-0") && entry.held_by_until.is_some())
    });
    // Several more retries of the entry.
    std::thread::sleep(Duration::from_millis(1500));
    // A remove also finds the entry while the worker holds it, and its retry then does not queue it again (DEV-661).
    wait_for("the waiting entry's removal", || AgentQueueService::remove(&tasks_dir, "TEST-1").unwrap());
    worker.join().unwrap().unwrap();
    let comments = comments();
    assert_eq!(comments.len(), 1, "{comments:?}");
    assert!(
        comments[0].contains("the T3 Code thread https://t3.test/thread-0 of the job job-")
            && comments[0].contains("waits for an answer. Answer it in T3 Code"),
        "{}",
        comments[0]
    );
    assert_eq!(std::fs::read_to_string(root.join("t3.log")).unwrap().lines().count(), 1, "no second thread started");
}

/// DEV-599: a queue entry waiting for the ticket's running job, or for nothing after its earlier threads ended, asked
/// T3 Code about each earlier thread on every retry. Now the active job is checked first, and the answer that no thread
/// runs counts for a while too.
#[test]
fn a_start_on_a_busy_ticket_or_after_an_idle_answer_asks_t3_code_nothing() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    run_t3(&fixtures, "fix").success();
    let shows = || std::fs::read_to_string(root.join("t3-show.log")).unwrap_or_default().lines().filter(|line| *line == "show thread-0").count();
    let before = shows();
    // No free slot: the job waits in this process's registry, and no thread starts.
    let config = std::fs::read_to_string(fixtures.tasks_root.join("config.yml")).unwrap();
    std::fs::write(fixtures.tasks_root.join("config.yml"), config.replace("    enabled: true\n", "    enabled: true\n    max_parallel_jobs: 0\n")).unwrap();
    AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
    let start = || {
        let req = AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "Review it".into(), agent: Some("review".into()), ..Default::default() };
        AgentJobService::start_job_with_tasks_dir(req, fixtures.tasks_root.as_path())
    };
    let job = start().unwrap();
    assert_eq!(shows(), before + 1, "the first start asks about the fix's thread");
    let err = start().unwrap_err();
    assert!(err.to_string().contains("already has an active job"), "{err}");
    assert_eq!(shows(), before + 1, "a start on a ticket with an active job doesn't ask");
    AgentJobService::cancel_job(&job.id).unwrap();
    let job = start().unwrap();
    assert_eq!(shows(), before + 1, "a start soon after the idle answer doesn't ask again");
    AgentJobService::cancel_job(&job.id).unwrap();
}

/// DEV-609: the idle answer counts only for the threads it was found for. A T3 job that ends on the ticket after it
/// adds a thread, and the next start asks T3 Code again, well within `T3_THREAD_RECHECK`.
#[test]
fn a_t3_job_ending_on_the_ticket_drops_its_cached_idle_answer() {
    let (fixtures, _env) = t3_harness("");
    let root = fixtures.get_temp_path();
    run_t3(&fixtures, "fix").success();
    let shows = || std::fs::read_to_string(root.join("t3-show.log")).unwrap_or_default().lines().count();
    let config_path = fixtures.tasks_root.join("config.yml");
    let config = std::fs::read_to_string(&config_path).unwrap();
    // No free slot: an in-process start only queues its job, and no thread starts.
    let no_slots = || std::fs::write(&config_path, config.replace("    enabled: true\n", "    enabled: true\n    max_parallel_jobs: 0\n")).unwrap();
    AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
    let start = || {
        let req = AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "Review it".into(), agent: Some("review".into()), ..Default::default() };
        AgentJobService::start_job_with_tasks_dir(req, fixtures.tasks_root.as_path()).unwrap()
    };
    no_slots();
    let before = shows();
    AgentJobService::cancel_job(&start().id).unwrap();
    assert_eq!(shows(), before + 1, "the first start asks about the fix's thread and caches the idle answer");
    std::fs::write(&config_path, &config).unwrap();
    run_t3(&fixtures, "review").success();
    no_slots();
    let before = shows();
    AgentJobService::cancel_job(&start().id).unwrap();
    assert_eq!(shows(), before + 2, "with the review's thread added, the next start asks about both threads again");
    AgentJobService::cancel_job(&start().id).unwrap();
    assert_eq!(shows(), before + 2, "and caches that answer");
}

/// DEV-581, DEV-652: headless jobs and T3 Code threads of a ticket share its worktree. The headless review and merge
/// run there, the rework continues the fix's thread there, and Done cleanup removes it.
#[test]
fn headless_jobs_and_t3_threads_of_a_ticket_share_its_worktree() {
    let fix = "if [ -f fix.txt ]; then echo again >> fix.txt && git commit -qam TEST-1-rework; else echo fix > fix.txt && git add fix.txt && git commit -qm TEST-1-fix; fi";
    let (fixtures, _env) = t3_harness_and(
        &[("fix", fix, "    session: continue\n")],
        "  review:\n    runner: command\n    command: /bin/sh\n    args: [\"-c\", \"pwd >> ../../review.log\"]\n  merge:\n    runner: command\n    command: /bin/sh\n    args: [\"-c\", \"pwd >> ../../review.log && git -C ../.. merge -q --ff-only agent/TEST-1\"]\n",
    );
    let root = fixtures.get_temp_path();
    let run = |profile: &str| {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(root).args(["agent", "run", "TEST-1", "Work on it", "--agent", profile, "--wait"]);
        cmd.assert()
    };
    run("fix").success();
    let tree = std::fs::canonicalize(ticket_worktree(&fixtures)).unwrap();
    assert_eq!(rev(&tree, "HEAD"), rev(root, "agent/TEST-1"), "the fix thread works on the ticket's branch");
    run("review").success();
    run("fix").success();
    let log = std::fs::read_to_string(root.join("t3.log")).unwrap();
    assert!(log.lines().last().unwrap_or_default().starts_with("send thread-0 agent/TEST-1 "), "the rework continues the fix thread in the worktree: {log}");
    assert!(std::fs::read_to_string(tree.join("fix.txt")).unwrap().contains("again"));
    run("merge").success();
    let pwds = std::fs::read_to_string(root.join("review.log")).unwrap();
    assert_eq!(pwds.lines().map(|line| std::fs::canonicalize(line).unwrap()).collect::<Vec<_>>(), vec![tree.clone(), tree.clone()], "{pwds}");
    assert_eq!(rev(root, "main"), rev(root, "agent/TEST-1"), "the merge fast-forwarded main");
    for args in [&["config", "set", "agent_worktree_cleanup_on_done", "true", "--global"][..], &["status", "TEST-1", "Done"]] {
        crate::common::lotar_cmd().unwrap().current_dir(root).args(args).assert().success();
    }
    assert!(!tree.exists(), "Done cleanup removed the ticket's worktree");
}

/// A `fix` thread that commits, then amends, and a `merge` thread that hands the ticket back; both continue their
/// threads. The first merge starts its own (`--session new`), else it would continue the fix's.
fn amending_fix_and_merge() -> (TestFixtures, Vec<EnvVarGuard>) {
    t3_harness_with(&[
        (
            "fix",
            "if [ -f fix.txt ]; then echo again >> fix.txt && git commit -qa --amend --no-edit; else echo fix > fix.txt && git add fix.txt && git commit -qm TEST-1-fix; fi",
            "    session: continue\n",
        ),
        ("merge", "lotar assignee TEST-1 mallox", "    session: continue\n"),
    ])
}

/// DEV-550: a merge that continues an earlier merge thread ran at the fix the rework had amended since. A continued
/// thread now runs in the ticket's worktree, at the amended rework.
#[test]
fn a_continued_merge_thread_starts_from_the_rework_that_amended_the_ticket_branch() {
    let (fixtures, _env) = amending_fix_and_merge();
    let root = fixtures.get_temp_path();
    run_t3(&fixtures, "fix").success();
    let fix = rev(root, "agent/TEST-1");
    run_t3_with(&fixtures, "merge", &["--session", "new"]).success();
    assert_ne!(rev(root, "main"), fix, "the merge handed the ticket back and left main alone");
    run_t3(&fixtures, "fix").success();
    let rework = rev(root, "agent/TEST-1");
    assert_ne!(rework, fix, "the rework amended the fix");
    run_t3(&fixtures, "merge").success();
    let log = std::fs::read_to_string(root.join("t3.log")).unwrap();
    let merge = log.lines().last().unwrap_or_default();
    assert_eq!(merge, format!("send thread-1 agent/TEST-1 {rework}"), "the continued merge thread starts from the rework: {log}");
}

/// DEV-565: the owner decided 2026-11-11 that the merge runs in the reviewer's thread (DEV-368). A `session: continue`
/// job without a session of its own profile takes the next turn of the ticket's newest session, whatever profile ran
/// it, as before harnessmux (DEV-503). The review's end rule starts the merge, and its turn runs with the merge
/// profile's env (its `FAKE_RUN`).
#[test]
fn a_continued_merge_without_a_session_of_its_own_takes_the_reviews_thread() {
    let (fixtures, _env) = t3_harness_with(&[("review", "", ""), ("merge", "touch merged", "    session: continue\n")]);
    let root = fixtures.get_temp_path();
    // The review's end rule queues the merge, and a queue worker runs it.
    let _worker = EnvVarGuard::clear("LOTAR_AGENT_QUEUE_DISABLE_WORKER");
    lotar::services::automation_service::AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Reviewed\n      when:\n        not: { assignee: \"@merge\" }\n      on:\n        job_completed:\n          set: { assignee: \"@merge\" }\n          agent: { session: continue, prompt: Merge it }\n",
    )
    .expect("automation rules");
    run_t3(&fixtures, "review").success();
    wait_for("the merge", || root.join("t3.log").is_file() && std::fs::read_to_string(root.join("t3.log")).unwrap().lines().count() == 2);
    let log = std::fs::read_to_string(root.join("t3.log")).unwrap();
    assert!(log.lines().last().unwrap_or_default().starts_with("send thread-0 "), "the merge continues the review's thread: {log}");
    wait_for("the merge's turn", || ticket_worktree(&fixtures).join("merged").is_file());
    wait_for_jobs_to_end(&fixtures.tasks_root);
}

/// DEV-671: a `session: continue` job of a claude profile on a ticket whose only session is a T3 Code thread doesn't
/// take the thread's next turn: it starts a claude session of its own and the job log says why.
#[test]
fn a_continued_job_on_another_runner_starts_a_session_of_its_own() {
    let (fixtures, _env) = t3_harness_and(&[("fix", "", "")], "  review:\n    runner: claude\n    session: continue\n    env:\n      FAKE_LOG: /dev/null\n");
    let root = fixtures.get_temp_path();
    let acp = root.join("fake-acp.sh");
    std::fs::write(&acp, FAKE_ACP_AGENT).unwrap();
    std::fs::set_permissions(&acp, std::fs::Permissions::from_mode(0o755)).unwrap();
    let agents = root.join("harnessmux/config/agents.toml");
    let t3 = std::fs::read_to_string(&agents).unwrap();
    std::fs::write(&agents, format!("{t3}[agents.claude]\ncommand = [\"{}\"]\n", acp.display())).unwrap();
    run_t3(&fixtures, "fix").success();
    run_t3(&fixtures, "review").success();
    let log = std::fs::read_to_string(root.join("t3.log")).unwrap();
    assert_eq!(log.lines().count(), 1, "the review sends the fix thread nothing: {log}");
    let review = std::fs::read_dir(fixtures.tasks_root.join("@agent-logs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| is_job_log(path))
        .map(|path| std::fs::read_to_string(path).unwrap_or_default())
        .find(|job| job.contains("\"agent_profile\":\"review\""))
        .expect("the review's job log");
    assert!(review.contains("\"runner\":\"claude\""), "the review runs on claude: {review}");
    assert!(review.contains("runs the t3 agent, not claude; this job starts a new one."), "the job log says why: {review}");
    wait_for_jobs_to_end(&fixtures.tasks_root);
}

/// DEV-565, in one process (`lotar serve`): the merge takes over the review's session while it is still open there, and
/// its turn runs with the merge profile's env, not the review's.
#[test]
fn a_continued_merge_in_the_reviews_process_runs_with_the_merge_profiles_env() {
    let (fixtures, _env) = t3_harness_with(&[("review", "", ""), ("merge", "touch merged", "    session: continue\n")]);
    let root = fixtures.get_temp_path();
    lotar::services::automation_service::AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Reviewed\n      when:\n        assignee: \"@review\"\n      on:\n        job_completed:\n          set: { assignee: \"@merge\" }\n",
    )
    .expect("automation rules");
    AgentJobService::set_orchestrator_mode(AgentOrchestratorMode::Server);
    let mut storage = fixtures.create_storage();
    TaskService::update(&mut storage, "TEST-1", lotar::api_types::TaskUpdate { assignee: Some("@review".into()), ..Default::default() }).unwrap();
    wait_for("the merge's turn", || ticket_worktree(&fixtures).join("merged").is_file());
    let log = std::fs::read_to_string(root.join("t3.log")).unwrap();
    assert!(log.lines().last().unwrap_or_default().starts_with("send thread-0 "), "the merge continues the review's thread: {log}");
    wait_for_jobs_to_end(&fixtures.tasks_root);
}

/// DEV-602 (standards STD-133): the fix thread committed on an earlier thread's branch `t3/x`, created from
/// `agent/TEST-1`, so the ticket's branch stayed at main. The review and the merge threads found nothing, and the
/// merge counted as landed with the fix not on main. A job now starts from the ticket's branch with the newest work
/// missing from main.
#[test]
fn review_and_merge_start_from_the_branch_that_holds_the_fix() {
    let elsewhere = tempfile::tempdir().unwrap();
    let earlier = elsewhere.path().join("earlier");
    let fix = format!("cd {} && echo fix > fix.txt && git add fix.txt && git commit -qm TEST-1-fix", earlier.display());
    let (fixtures, _env) = t3_harness_with(&[("fix", &fix, ""), ("review", "", ""), ("merge", "", "")]);
    let root = fixtures.get_temp_path();
    git(root, &["branch", "agent/TEST-1"]);
    git(root, &["worktree", "add", "-q", "-b", "t3/x", earlier.to_str().unwrap(), "agent/TEST-1"]);
    let start = rev(root, "main");
    run_t3(&fixtures, "fix").success();
    let fix = rev(root, "t3/x");
    assert_ne!(fix, start, "the fix committed on t3/x");
    run_t3(&fixtures, "review").success();
    let log = std::fs::read_to_string(root.join("t3.log")).unwrap();
    assert_eq!(log.lines().nth(1).unwrap_or_default(), format!("thread-1 agent/TEST-1 {fix}"), "the review starts from the fix: {log}");
    run_t3(&fixtures, "merge").success();
    assert_eq!(rev(root, "main"), fix, "the merge landed the fix on main");
}

/// DEV-602: a merge whose branch has nothing beyond main fails, naming the branch with the ticket's fix, so the
/// ticket can't go Done through the merge step without its fix on main.
#[test]
fn a_merge_that_brings_nothing_while_the_ticket_has_unlanded_work_fails() {
    let elsewhere = tempfile::tempdir().unwrap();
    let earlier = elsewhere.path().join("earlier");
    let fix = format!("cd {} && echo fix > fix.txt && git add fix.txt && git commit -qm TEST-1-fix", earlier.display());
    let (fixtures, _env) = t3_harness_with(&[("fix", &fix, ""), ("merge", "git reset -q --hard main", "")]);
    let root = fixtures.get_temp_path();
    git(root, &["branch", "agent/TEST-1"]);
    git(root, &["worktree", "add", "-q", "-b", "t3/x", earlier.to_str().unwrap(), "agent/TEST-1"]);
    let start = rev(root, "main");
    run_t3(&fixtures, "fix").success();
    run_t3(&fixtures, "merge").failure().stdout(predicate::str::contains(
        "Merge job finished, but agent/TEST-1 has nothing beyond the main checkout's branch, while t3/x holds TEST-1's work that isn't in it",
    ));
    assert_eq!(rev(root, "main"), start, "main stays where it was");
}

/// DEV-602, as the DEV-593 merge left it: main holds the fix rebased and amended under a new hash, and an earlier
/// thread's `t3/old` still holds a copy whose content differs. That copy is not the ticket's newest work: a job
/// leaves the ticket's branch on main, and a merge that brings nothing passes.
#[test]
fn a_leftover_copy_of_a_fix_that_main_supersedes_is_not_unlanded_work() {
    let (fixtures, _env) = t3_harness_with(&[("merge", "", "")]);
    let root = fixtures.get_temp_path();
    let commit = |message: &str, date: &str| {
        let status = std::process::Command::new("git").args(["commit", "-qam", message]).env("GIT_COMMITTER_DATE", date).current_dir(root).status().unwrap();
        assert!(status.success());
    };
    git(root, &["checkout", "-q", "-b", "agent/TEST-1"]);
    std::fs::write(root.join("fix.txt"), "fix\n").unwrap();
    git(root, &["add", "fix.txt"]);
    commit("TEST-1 fix", "2026-11-15T10:00:00Z");
    git(root, &["branch", "t3/old", "agent/TEST-1"]);
    git(root, &["checkout", "-q", "main"]);
    std::fs::write(root.join("fix.txt"), "fix, reworked in the merge\n").unwrap();
    git(root, &["add", "fix.txt"]);
    commit("TEST-1 fix", "2026-11-15T11:00:00Z");
    git(root, &["branch", "-f", "agent/TEST-1", "main"]);
    let main = rev(root, "main");
    run_t3(&fixtures, "merge").success();
    assert_eq!(rev(root, "agent/TEST-1"), main, "the ticket's branch stays on main, not at the old copy");
    assert_eq!(rev(root, "main"), main);
}

/// DEV-1437: a fix commits `TEST-1 fix` on the ticket's branch; the merge lands it reworked on main (the rebase
/// conflicted), later, and the ticket stays open. `then` runs in the ticket's worktree before the next fix job, which
/// runs a thread that commits nothing. Returns the fix's commit, main's and the job logs.
fn landed_reworked_then(then: impl FnOnce(&Path)) -> (String, String, String, String) {
    let (fixtures, _env) = t3_harness_with(&[("fix", "echo fix > fix.txt && git add fix.txt && git commit -qm 'TEST-1 fix'", ""), ("rework", "", "")]);
    let root = fixtures.get_temp_path();
    run_t3(&fixtures, "fix").success();
    let fix = rev(root, "agent/TEST-1");
    std::fs::write(root.join("fix.txt"), "fix, reworked in the merge\n").unwrap();
    git(root, &["add", "fix.txt"]);
    let status = std::process::Command::new("git")
        .args(["commit", "-qm", "TEST-1 fix"])
        .env("GIT_COMMITTER_DATE", "2099-01-01T00:00:00Z")
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success());
    let main = rev(root, "main");
    then(&ticket_worktree(&fixtures));
    run_t3(&fixtures, "rework").success();
    let log = std::fs::read_to_string(root.join("t3.log")).unwrap();
    let started = log.lines().last().unwrap_or_default().to_string();
    let archived = std::process::Command::new("git").args(["for-each-ref", "--format=%(refname)", "refs/archive/"]).current_dir(root).output().unwrap();
    (fix, main, started, format!("{}\n{}", String::from_utf8_lossy(&archived.stdout), job_logs(&fixtures)))
}

/// DEV-1437 (standards STD-914): the next fix job reused the worktree at the pre-merge fix and committed on it, so the
/// branch carried a duplicate of the landed fix that conflicts with main. It now starts from main, and the old tip is
/// kept under `refs/archive/`.
#[test]
fn a_job_after_a_reworked_landing_starts_from_main() {
    let (fix, main, started, logs) = landed_reworked_then(|_| {});
    assert_eq!(started, format!("thread-1 agent/TEST-1 {main}"), "the job starts at main's commit, not the old tip");
    assert!(logs.contains(&format!("refs/archive/TEST-1/agent/TEST-1/{fix}")), "the old tip is kept: {logs}");
    assert!(logs.contains(&format!("Moved agent/TEST-1 from {} to main", &fix[..12])), "the job log says so: {logs}");
}

/// DEV-1437: a branch with a commit made after the landing commit stays, and the job log names the superseded commit
/// under it.
#[test]
fn a_branch_with_work_after_a_reworked_landing_stays_and_names_the_superseded_commits() {
    let mut note = String::new();
    let (fix, _, started, logs) = landed_reworked_then(|tree| {
        std::fs::write(tree.join("README.md"), "note\n").unwrap();
        git(tree, &["add", "README.md"]);
        let status = std::process::Command::new("git")
            .args(["commit", "-qm", "TEST-1 note"])
            .env("GIT_COMMITTER_DATE", "2099-01-02T00:00:00Z")
            .current_dir(tree)
            .status()
            .unwrap();
        assert!(status.success());
        note = rev(tree, "HEAD");
    });
    assert_eq!(started, format!("thread-1 agent/TEST-1 {note}"), "the branch stays at its newer work");
    assert!(logs.contains(&format!("agent/TEST-1 builds on {}, which main supersedes", &fix[..12])), "{logs}");
    assert!(!logs.contains("refs/archive/"), "nothing is archived: {logs}");
}

/// DEV-1437: a reused worktree with uncommitted changes keeps the branch at its old tip, and the job log says why.
#[test]
fn a_worktree_with_uncommitted_changes_keeps_the_superseded_tip() {
    let (fix, _, started, logs) = landed_reworked_then(|tree| std::fs::write(tree.join("notes.txt"), "draft\n").unwrap());
    assert_eq!(started, format!("thread-1 agent/TEST-1 {fix}"), "the job runs as before");
    assert!(logs.contains("has uncommitted changes. This job runs on it as it is."), "{logs}");
    assert!(!logs.contains("refs/archive/"), "nothing is archived: {logs}");
}

/// DEV-612: a fix job before DEV-652 logged its thread's `t3/topic-0`, which landed, and cleanup at Done removed it;
/// T3 Code gave the name to another ticket's thread. The reopened ticket's job log still names it, but it holds none
/// of the ticket's work: a merge leaves the ticket's branch where it is and passes.
#[test]
fn a_logged_branch_name_another_ticket_reuses_is_not_the_tickets_work() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "echo fix > fix.txt && git add fix.txt && git commit -qm TEST-1-fix", ""), ("merge", "", "")]);
    let root = fixtures.get_temp_path();
    run_t3(&fixtures, "fix").success();
    // As a job before DEV-652 logged it: the thread's branch.
    for entry in std::fs::read_dir(fixtures.tasks_root.join("@agent-logs")).unwrap() {
        let path = entry.unwrap().path();
        if is_job_log(&path) {
            let log = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, log.replace("\"worktree_branch\":\"agent/TEST-1\"", "\"worktree_branch\":\"t3/topic-0\"")).unwrap();
        }
    }
    git(root, &["merge", "--ff-only", "-q", "agent/TEST-1"]);
    let elsewhere = tempfile::tempdir().unwrap();
    let tree = elsewhere.path().join("other");
    git(root, &["worktree", "add", "-q", "-b", "t3/topic-0", tree.to_str().unwrap(), "main"]);
    std::fs::write(tree.join("other.txt"), "other\n").unwrap();
    git(&tree, &["add", "other.txt"]);
    let status = std::process::Command::new("git")
        .args(["commit", "-qm", "TEST-10 other work"])
        .env("GIT_COMMITTER_DATE", "2099-01-01T00:00:00Z")
        .current_dir(&tree)
        .status()
        .unwrap();
    assert!(status.success());
    let main = rev(root, "main");
    run_t3(&fixtures, "merge").success();
    assert_eq!(rev(root, "agent/TEST-1"), main, "the ticket's branch doesn't follow the other ticket's work");
    assert_eq!(rev(root, "main"), main, "main stays where it was");
}

/// `t3` whose server stops answering once the thread started: the launch (`thread start` behind
/// [`FakeT3Code`]) names thread-1; `thread show` shows it running once while the file `$FAKE_DOWN.running` exists
/// (and removes it), fails while `$FAKE_DOWN` holds a number above 0, with the error in `$FAKE_DOWN.error`, else
/// T3's error for a server that doesn't answer, then shows it completed.
const FAKE_T3_OUTAGE: &str = r#"#!/bin/sh
case "$1 $2" in
  "auth pairing") echo '{"credential":"pair-1"}' ;;
  "thread start") cat > /dev/null; echo "Thread thread-1" >&2 ;;
  "thread show")
    if [ -e "$FAKE_DOWN.running" ]; then
      rm "$FAKE_DOWN.running"
      echo '{"thread":{"threadId":"thread-1","status":"running","activeRunId":"r1","latestRunId":"r1","pendingRequestCount":0},"messages":[]}'
      exit 0
    fi
    down=$(cat "$FAKE_DOWN" 2>/dev/null || echo 0)
    if [ "$down" -gt 0 ]; then
      echo $((down - 1)) > "$FAKE_DOWN"
      if [ -e "$FAKE_DOWN.error" ]; then cat "$FAKE_DOWN.error" >&2
      else echo "Could not reach the T3 Code server at http://127.0.0.1:3773" >&2; fi
      exit 1
    fi
    echo '{"thread":{"threadId":"thread-1","status":"completed","activeRunId":null,"latestRunId":"r1","pendingRequestCount":0},"messages":[{"role":"assistant","runId":"r1","text":"Fixed while the server was down"}]}' ;;
esac
"#;

/// DEV-467: jobs whose thread finished while the T3 Code server didn't answer failed, so their end rules never ran.
/// The job now follows the thread until the server answers and ends from it.
#[test]
fn a_t3_job_that_loses_the_server_completes_from_its_thread_and_runs_its_end_rules() {
    t3_job_through_an_outage(2, None);
}

/// DEV-1232: harnessmux before 0.6.2 failed a turn after 3 `t3 thread show` reads in a row that failed with an error
/// other than an unreachable server, about 6 seconds, while the agent in the thread still worked, so the job counted
/// as failed and a retry job redid finished work. The job now keeps following the running thread through more failed
/// reads and ends with its reply.
#[test]
fn a_t3_job_keeps_following_a_running_thread_through_more_than_three_failed_reads() {
    t3_job_through_an_outage(4, Some("Error: thread-1 could not be read"));
}

/// Runs a `fix` job on [`FAKE_T3_OUTAGE`] whose `thread show` fails `down_reads` times, and checks the job completes
/// with the thread's reply and runs its end rule. With `read_error`, the reads fail with it, after one read that shows
/// the thread running.
fn t3_job_through_an_outage(down_reads: u32, read_error: Option<&str>) {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let t3 = root.join("fake-t3.sh");
    std::fs::write(&t3, FAKE_T3_OUTAGE).unwrap();
    std::fs::set_permissions(&t3, std::fs::Permissions::from_mode(0o755)).unwrap();
    let home = root.join("harnessmux");
    std::fs::create_dir_all(home.join("config")).unwrap();
    let t3_home = root.join("t3home");
    let _server = crate::common::fake_t3_code::FakeT3Code::start(&t3, &t3_home, &root);
    std::fs::write(
        home.join("config/agents.toml"),
        format!("[agents.t3]\ncommand = [{:?}]\nenv = {{ T3CODE_HOME = {:?} }}\n", t3.display().to_string(), t3_home.display().to_string()),
    )
    .unwrap();
    let down = root.join("down");
    std::fs::write(&down, down_reads.to_string()).unwrap();
    if let Some(error) = read_error {
        std::fs::write(root.join("down.running"), "").unwrap();
        std::fs::write(root.join("down.error"), error).unwrap();
    }
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        &format!("default:\n  project: TEST\nagents:\n  fix:\n    runner: t3\n    env:\n      FAKE_DOWN: \"{}\"\n", down.display()),
    );
    std::fs::write(
        fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Finish\n      on:\n        job_completed:\n          set:\n            status: Done\n",
    )
    .unwrap();
    TaskService::create(&mut fixtures.create_storage(), TaskCreate { title: "Outage".into(), project: Some("TEST".into()), ..Default::default() }).unwrap();
    let _env = [
        EnvVarGuard::set("HARNESSMUX_HOME", home.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_TEST_SILENT", "1"),
    ];
    run_t3(&fixtures, "fix").success().stdout(predicate::str::contains("Fixed while the server was down"));
    assert_eq!(std::fs::read_to_string(&down).unwrap().trim(), "0", "the job read the thread through the outage");
    assert!(!root.join("down.running").exists(), "the job saw the thread running before the outage");
    let task = TaskService::get(&fixtures.create_storage(), "TEST-1", None).unwrap();
    assert_eq!(task.status.as_str(), "Done", "the job_completed rule ran");
}

/// DEV-767: a job records the prompt and settings of its first turn in its log, and `agent logs --inputs` shows
/// them: the prompt as the agent got it, split at its headings, and the environment by name only.
#[test]
fn a_job_records_the_prompt_and_settings_its_run_started_with() {
    let secret = "very-secret-token-767";
    let harness = harness("    model: sonnet\n", &[("FAKE_SECRET", secret.into())]);
    let job = harness.start();
    wait_for("the job's end", || status(&job) == "completed");

    let inputs = AgentJobService::run_inputs_in(&harness.fixtures.tasks_root, &job).expect("a known job").expect("recorded");
    let sent: Vec<String> = harness
        .log()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|line| line["method"] == "session/prompt")
        .filter_map(|line| line["params"]["prompt"][0]["text"].as_str().map(str::to_string))
        .collect();
    assert_eq!(sent, std::slice::from_ref(&inputs.prompt), "the recorded prompt is the one the agent got");
    let headings: Vec<&str> = inputs.sections.iter().map(|section| section.heading.as_str()).collect();
    assert_eq!(headings.first(), Some(&"Agent instructions"), "{headings:?}");
    assert_eq!(headings.last(), Some(&"User request"), "{headings:?}");
    assert_eq!(inputs.sections.iter().map(|section| section.length).sum::<usize>(), inputs.prompt.chars().count());
    assert_eq!(inputs.settings.model.as_deref(), Some("sonnet"));
    assert_eq!(inputs.settings.rules.deny_commands, ["git push"], "workspace permissions refuse a push");
    assert_eq!(inputs.settings.session.as_ref().map(|session| session.mode.as_str()), Some("new"));
    assert_eq!(inputs.instructions_source.base.as_ref().map(|base| base.kind.as_str()), Some("builtin"));
    assert!(inputs.env.iter().any(|name| name == "FAKE_SECRET"), "{:?}", inputs.env);

    let logs = job_logs(&harness.fixtures);
    assert!(logs.contains("\"type\":\"run_inputs\""), "{logs}");
    assert!(!logs.contains(secret), "env values never reach the log");

    let mut cmd = crate::common::lotar_cmd().unwrap();
    let shown = cmd.current_dir(harness.root()).args(["agent", "logs", &job, "--inputs"]).assert().success();
    let out = String::from_utf8_lossy(&shown.get_output().stdout).to_string();
    assert!(out.contains("model: sonnet") && out.contains("FAKE_SECRET") && out.contains(&inputs.prompt), "{out}");
    assert!(!out.contains(secret), "{out}");
}

/// DEV-767: a job whose log has no `run_inputs` line (from before it) says so; an unknown job is an error.
#[test]
fn a_job_from_before_says_its_inputs_were_not_recorded() {
    let harness = harness("", &[]);
    let logs = harness.fixtures.tasks_root.join("@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(
        logs.join("job-old-1.jsonl"),
        "{\"type\":\"header\",\"job_id\":\"job-old-1\",\"ticket_id\":\"TEST-1\",\"runner\":\"claude\",\"created_at\":\"2026-11-01T00:00:00Z\"}\n",
    )
    .unwrap();
    assert_eq!(AgentJobService::run_inputs_in(&harness.fixtures.tasks_root, "job-old-1"), Some(None));
    assert_eq!(AgentJobService::run_inputs_in(&harness.fixtures.tasks_root, "job-none-1"), None);
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(harness.root())
        .args(["agent", "logs", "job-old-1", "--inputs"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Not recorded for this job"));
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(harness.root()).args(["agent", "logs", "job-none-1", "--inputs"]).assert().failure();
}

/// The newest comment's author on TEST-1.
fn last_comment_author(fixtures: &TestFixtures) -> Option<String> {
    let task = TaskService::get(&fixtures.create_storage(), "TEST-1", None).unwrap();
    task.comments.last().and_then(|comment| comment.author.clone())
}

/// DEV-853: a job's agent that runs `lotar comment` without setting `LOTAR_DEFAULT_REPORTER` comments as its agent,
/// not as the person whose lotar runs the job.
#[test]
fn a_jobs_comment_carries_its_agents_name() {
    let harness = harness("", &[("FAKE_RUN", "$LOTAR_BIN comment TEST-1 from-the-agent".into())]);
    let _person = EnvVarGuard::set("LOTAR_DEFAULT_REPORTER", "person");
    harness.run_agent_job(&[]).success();
    assert_eq!(last_comment_author(&harness.fixtures).as_deref(), Some("claude"));
}

/// DEV-853: a profile whose `env` sets `LOTAR_DEFAULT_REPORTER` keeps its own name.
#[test]
fn a_profiles_own_reporter_wins_over_the_agents_name() {
    let harness = harness("", &[("FAKE_RUN", "$LOTAR_BIN comment TEST-1 from-the-bot".into()), ("LOTAR_DEFAULT_REPORTER", "reviewer-bot".into())]);
    harness.run_agent_job(&[]).success();
    assert_eq!(last_comment_author(&harness.fixtures).as_deref(), Some("reviewer-bot"));
}

/// DEV-853: a T3 Code thread gets no job environment, so its prompt names the reporter to set: the provider's agent,
/// or the agent's own name when the profile names no provider.
#[test]
fn a_t3_jobs_prompt_names_the_reporter_to_set() {
    let (fixtures, _guards) = t3_harness_with(&[("fix", "", "    provider: claudeAgent\n    model: sonnet\n"), ("review", "", "")]);
    let root = fixtures.get_temp_path();
    run_t3(&fixtures, "fix").success();
    let prompt = std::fs::read_to_string(root.join("t3.log.prompt-0")).unwrap();
    assert!(prompt.contains("Put `LOTAR_DEFAULT_REPORTER=claude` in front of every lotar command"), "{prompt}");
    run_t3(&fixtures, "review").success();
    let prompt = std::fs::read_to_string(root.join("t3.log.prompt-1")).unwrap();
    assert!(prompt.contains("Put `LOTAR_DEFAULT_REPORTER=<your agent name>` (`claude`, `codex`)"), "{prompt}");
}

/// DEV-858: `GET /api/jobs/t3-thread` over REST. Each t3 job of one ticket answers with its own thread and T3 Code's
/// state of it; a `t3` that fails on a thread answers `unavailable` with its reason; a job of another runner is a 400,
/// a missing id too, and an unknown job a 404.
#[test]
fn the_t3_thread_route_answers_each_jobs_thread_and_refuses_other_jobs() {
    let (fixtures, _env) = t3_harness_and(&[("fix", "", ""), ("rework", "", ""), ("review", "", "")], "  quick:\n    runner: command\n    command: 'true'\n");
    let root = fixtures.get_temp_path();
    for profile in ["fix", "rework", "review", "quick"] {
        run_t3(&fixtures, profile).success();
    }
    let mut jobs = lotar::services::agent_log_service::AgentLogService::load_jobs(root, &fixtures.tasks_root.join("@agent-logs").to_string_lossy());
    jobs.sort_by(|a, b| a.header.created_at.cmp(&b.header.created_at));
    let ids: Vec<(String, String)> = jobs.iter().map(|job| (job.header.runner.clone(), job.header.job_id.clone())).collect();
    let [(_, fix), (_, rework), (_, review), (quick_runner, quick)] = ids.as_slice() else { panic!("four jobs: {ids:?}") };
    assert_eq!(quick_runner, "command", "{ids:?}");
    // T3 Code no longer knows the review's thread: `t3 thread show` exits with an error.
    std::fs::remove_dir_all(root.join("t3-threads/thread-2")).unwrap();

    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let get = |id: Option<&str>| {
        let query = id.map(|id| std::collections::HashMap::from([("id".to_string(), id.to_string())])).unwrap_or_default();
        let response = api.handle_request(&lotar::api_server::HttpRequest {
            method: "GET".into(),
            path: "/api/jobs/t3-thread".into(),
            query,
            headers: std::collections::HashMap::new(),
            body: Vec::new(),
        });
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        (response.status, body)
    };

    for (job, thread) in [(fix, "thread-0"), (rework, "thread-1")] {
        let (status, body) = get(Some(job));
        assert_eq!(status, 200, "{body}");
        let answer = &body["data"]["thread"];
        assert_eq!(answer["thread_id"], thread, "each job of the ticket has its own thread: {body}");
        assert_eq!(answer["link"], format!("https://t3.test/{thread}"), "{body}");
        assert_eq!(answer["state"], "finished", "{body}");
        assert_eq!(answer["t3_status"], "completed", "{body}");
    }

    let (status, body) = get(Some(review));
    assert_eq!(status, 200, "{body}");
    let answer = &body["data"]["thread"];
    assert_eq!(answer["thread_id"], "thread-2", "{body}");
    assert_eq!(answer["state"], "unavailable", "{body}");
    assert!(answer["reason"].as_str().unwrap_or_default().ends_with("No thread thread-2"), "t3's error is the reason: {body}");

    let (status, body) = get(Some(quick));
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("runs on command, not in a T3 Code thread"), "{body}");
    let (status, body) = get(None);
    assert_eq!(status, 400, "{body}");
    let (status, body) = get(Some("job-unknown-1"));
    assert_eq!(status, 404, "{body}");
    assert!(body.to_string().contains("Job 'job-unknown-1' not found"), "{body}");
}

/// DEV-1077: a merge agent holds the machine's check lock only while one of its checks runs, so the process that takes
/// a merge job over (DEV-867) resumes its session at once, also while another merge's checks hold the lock.
#[test]
fn a_taken_over_merge_job_resumes_its_session_without_the_check_lock() {
    use std::io::Write;
    use std::net::{Ipv4Addr, TcpListener};
    let harness = harness("", &[]);
    harness.run_agent_job(&[]).success();
    let sessions = harness.root().join("harnessmux/state/sessions");
    let session = std::fs::read_dir(&sessions)
        .unwrap()
        .filter_map(|entry| entry.unwrap().file_name().to_string_lossy().strip_suffix(".events.jsonl").map(str::to_string))
        .find(|name| name.contains("-TEST-1-fixer"))
        .unwrap_or_else(|| panic!("the first job's session"));
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let _lock_env = (EnvVarGuard::set("LOTAR_CHECK_LOCK_PORT", &port.to_string()), EnvVarGuard::clear("LOTAR_CHECK_LOCK_HELD"));
    // Another merge's checks hold the lock.
    let holder = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    holder.set_nonblocking(true).unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopped = std::sync::Arc::clone(&stop);
    let server = std::thread::spawn(move || {
        while !stopped.load(std::sync::atomic::Ordering::Relaxed) {
            match holder.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = writeln!(stream, "OTHER-9's merge checks (pid 1), since 10:00 UTC");
                }
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    });
    let tasks_dir = harness.fixtures.tasks_root.clone();
    // The merge job of a lotar process that exited (pid 0 never runs).
    lotar::services::agent_active_jobs::register(
        &tasks_dir,
        &lotar::services::agent_active_jobs::ActiveJob {
            job_id: "job-dev867-merge".into(),
            ticket_id: "TEST-1".into(),
            runner: "claude".into(),
            agent: Some("fixer".into()),
            owner_pid: 0,
            owner_started: None,
            child_pid: 0,
            started_at: time::now_rfc3339(),
            session_id: Some(session.clone()),
            merge: true,
            assignee_at_start: None,
            in_setup: false,
            request: None,
            unrouted_request: None,
            fallback_not_before: None,
            fallback_limited: Vec::new(),
            host: None,
            provider: None,
            starting_since: None,
            child_started: None,
            check: None,
        },
    );
    AgentJobService::recover_orphaned_jobs(&tasks_dir);
    let job = "job-dev867-merge";
    let progress = || -> Vec<String> {
        AgentJobService::events_for(job).into_iter().filter(|event| event.kind == "agent_job_progress").filter_map(|event| event.message).collect()
    };
    wait_for("the job's end", || AgentJobService::job_settled(job) && status(job) != "running");
    assert_eq!(status(job), "completed", "{:?}", progress());
    assert!(harness.log().contains("\"method\":\"session/resume\""), "the session went on: {}", harness.log());
    assert!(!progress().iter().any(|line| line.contains("check lock")), "the takeover didn't wait for the lock: {:?}", progress());
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    server.join().unwrap();
}

/// DEV-1094 (standards STD-418, STD-624): `${{agent.provider}}` in a job's end rules names the provider the job ran
/// on. A `claudeAgent` profile held to its Codex usage fallback hands the review to `@review-after-codex`; without the
/// hold, to `@review-after-claude`.
#[test]
fn job_completed_rules_see_the_provider_the_job_ran_on_after_a_usage_fallback() {
    let (fixtures, _env) = t3_harness_with(&[
        ("fix", "", "    provider: claudeAgent\n    model: sonnet\n    usage_fallback:\n      provider: codex\n      model: gpt-6.2-sol\n"),
        ("review-after-codex", "", "    provider: claudeAgent\n    model: sonnet\n"),
        ("review-after-claude", "", "    provider: codex\n    model: gpt-6.2-sol\n"),
    ]);
    let root = fixtures.get_temp_path();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap());
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    lotar::services::automation_service::AutomationService::set(
        &fixtures.tasks_root,
        None,
        "automation:\n  rules:\n    - name: Fix done\n      on:\n        job_completed:\n          set: { assignee: \"@review-after-${{agent.provider}}\" }\n",
    )
    .expect("automation rules");
    let cli = |args: &[&str]| {
        crate::common::lotar_cmd().unwrap().current_dir(root).args(args).assert().success();
    };
    let assignee = || TaskService::get(&fixtures.create_storage(), "TEST-1", None).unwrap().assignee;

    cli(&["agent", "queue", "hold", "claude", "--until", "2099-12-01T16:00:00Z"]);
    run_t3(&fixtures, "fix").success();
    assert_eq!(mcp_calls(root, "t3_thread_launch")[0]["modelSelection"]["instanceId"], "codex");
    assert_eq!(assignee().as_deref(), Some("@review-after-codex"));
    let pending = AgentQueueService::list_pending(&fixtures.tasks_root).unwrap();
    assert_eq!(pending.iter().map(|entry| entry.agent.as_str()).collect::<Vec<_>>(), ["review-after-codex"], "the review queues");

    cli(&["agent", "queue", "hold", "claude", "--until", "2000-01-01T00:00:00Z"]);
    run_t3(&fixtures, "fix").success();
    assert_eq!(mcp_calls(root, "t3_thread_launch").last().unwrap()["modelSelection"]["instanceId"], "claudeAgent");
    assert_eq!(assignee().as_deref(), Some("@review-after-claude"));
}

/// DEV-1094 (standards STD-624): a job started without `--agent` has no profile. Its rules expand
/// `${{agent.profile}}` to an empty string, and `agent list-jobs` shows no `agent` for it (standards' review-author
/// check ignores such a job).
#[test]
fn a_job_without_an_agent_profile_expands_agent_profile_empty_and_lists_no_agent() {
    let (fixtures, _env) = t3_harness_with(&[("fix", "", "")]);
    let root = fixtures.get_temp_path();
    let out = root.join("profile.out");
    lotar::services::automation_service::AutomationService::set(
        &fixtures.tasks_root,
        None,
        &format!(
            "automation:\n  rules:\n    - name: Profile\n      on:\n        job_completed:\n          run: 'printf \"[%s]\" ${{{{agent.profile}}}} > \"{}\"'\n",
            out.display()
        ),
    )
    .expect("automation rules");
    crate::common::lotar_cmd()
        .unwrap()
        .current_dir(root)
        // The fake T3 Code completes a thread only with a log, which a profile's env otherwise sets.
        .env("FAKE_LOG", root.join("t3.log"))
        .args(["agent", "run", "TEST-1", "Work on it", "--runner", "t3", "--provider", "claudeAgent", "--model", "sonnet", "--wait"])
        .assert()
        .success();
    assert_eq!(std::fs::read_to_string(&out).expect("the run action wrote its file"), "[]");
    let output = crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "agent", "list-jobs"]).output().unwrap();
    let jobs: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let jobs = jobs["jobs"].as_array().expect("jobs");
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert!(jobs[0].get("agent").is_none(), "{:?}", jobs[0]);
}
