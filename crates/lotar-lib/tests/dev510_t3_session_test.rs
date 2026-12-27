//! DEV-510: harnessmux's t3 agent gives a job its thread's link, ends a turn that waits for an answer as such, and a
//! taken-over t3 job ends with the thread's run instead of a second turn. A shell script stands in for T3's CLI.
#![cfg(unix)]
use jiff::SignedDuration;
use jiff::Timestamp;

use crate::common::TestFixtures;
use crate::common::env_mutex::EnvVarGuard;
use crate::common::fake_t3_code::FakeT3Code;
use lotar::api_types::TaskCreate;
use lotar::services::agent_job_service::AgentJobService;
use lotar::services::task_service::TaskService;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// `t3 thread start`, which the fake T3 Code server runs for `t3_thread_launch` ([`FakeT3Code`]), appends its prompt to
/// `prompts` and names thread t1; `thread send` prints "Sent."; `thread show` prints `show.json`; `thread list` prints
/// `list.json` (or fails while `list-fail` exists); `auth session issue` prints session s1's token and `auth pairing
/// create` a pairing code. Every call goes to `calls`, with its arguments to `args`.
const FAKE_T3: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$1 $2" >> "$dir/calls"
echo "$*" >> "$dir/args"
case "$1 $2" in
  "thread start") cat >> "$dir/prompts"; echo "Thread t1" >&2 ;;
  "auth pairing") echo '{"credential":"pair-1"}' ;;
  "thread send") cat > /dev/null; echo "Sent." ;;
  "thread show") cat "$dir/show.json" ;;
  "auth session") if [ "$3" = issue ]; then echo '{"sessionId":"s1","token":"secret"}'; else echo "Revoked session $4."; fi ;;
  "thread list") if [ -f "$dir/list-fail" ]; then echo "Could not reach the T3 Code server" >&2; exit 1; fi; cat "$dir/list.json" ;;
esac
"#;

const LINK: &str = "https://app.t3.codes/threads/env/t1";

struct Harness {
    fixtures: TestFixtures,
    dir: PathBuf,
    _env: Vec<EnvVarGuard>,
}

fn harness() -> Harness {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let dir = root.join("t3");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("t3");
    std::fs::write(&script, FAKE_T3).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    FakeT3Code::start(&script, &root.join("t3home"), &root);
    let home = root.join("harnessmux");
    std::fs::create_dir_all(home.join("config")).unwrap();
    std::fs::write(home.join("config/agents.toml"), format!("[agents.t3]\nkind = \"t3\"\ncommand = [\"{}\"]\n", script.display())).unwrap();
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        "default:\n  project: TEST\nissue:\n  states: [Todo, InProgress, NeedsAnswer, Done]\n  waiting_states: [NeedsAnswer]\nagents:\n  fixer:\n    runner: t3\n    provider: claudeAgent\n    model: m\n  named:\n    runner: t3\n    thread_name: \"${{ticket.id}} fix: ${{ticket.title}}\"\n",
    );
    let guards = vec![
        EnvVarGuard::set("HARNESSMUX_HOME", home.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_TEST_SILENT", "1"),
        EnvVarGuard::set("T3CODE_HOME", root.join("t3home").to_string_lossy().as_ref()),
    ];
    let create = TaskCreate { title: "Thread job".into(), project: Some("TEST".into()), reporter: Some("owner".into()), ..Default::default() };
    TaskService::create(&mut fixtures.create_storage(), create).unwrap();
    Harness { fixtures, dir, _env: guards }
}

impl Harness {
    fn show(&self, status: &str, active: &str, pending: u64, reply: &str) {
        let json = format!(
            r#"{{"thread":{{"threadId":"t1","link":"{LINK}","status":"{status}","activeRunId":{active},"latestRunId":"r1","pendingRequestCount":{pending}}},"messages":[{{"role":"assistant","runId":"r1","text":"{reply}"}}]}}"#
        );
        std::fs::write(self.dir.join("show.json"), json).unwrap();
    }

    /// T3 Code's database with run `ordinal` (`r<ordinal>`) of thread t1 completed on `tokens`: input, cached,
    /// cache-write and output.
    fn count_run(&self, ordinal: i64, tokens: [u64; 4]) {
        let db = rusqlite::Connection::open(self.fixtures.get_temp_path().join("t3home/userdata/statev2.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS orchestration_v2_projection_runs (run_id TEXT, thread_id TEXT, ordinal INTEGER, status TEXT, completed_at TEXT, payload_json TEXT);
             CREATE TABLE IF NOT EXISTS orchestration_v2_projection_run_attempts (attempt_id TEXT, thread_id TEXT, run_id TEXT);
             CREATE TABLE IF NOT EXISTS orchestration_v2_projection_provider_turns (provider_turn_id TEXT, thread_id TEXT, run_attempt_id TEXT, payload_json TEXT);",
        )
        .unwrap();
        let [input, cached, written, output] = tokens;
        let (run, attempt) = (format!("r{ordinal}"), format!("a{ordinal}"));
        let payload = serde_json::json!({"startedAt": "2026-12-27T10:00:00.000Z"}).to_string();
        let turn = serde_json::json!({"turnTokenUsage": {
            "usageStatus": "complete", "inputTokens": input, "cachedInputTokens": cached, "cacheCreationTokens": written, "outputTokens": output,
        }});
        db.execute("INSERT INTO orchestration_v2_projection_runs VALUES (?1, 't1', ?2, 'completed', '2026-12-27T10:01:00.000Z', ?3)", (&run, ordinal, payload))
            .unwrap();
        db.execute("INSERT INTO orchestration_v2_projection_run_attempts VALUES (?1, 't1', ?2)", (&attempt, &run)).unwrap();
        db.execute("INSERT INTO orchestration_v2_projection_provider_turns VALUES (?1, 't1', ?1, ?2)", (&attempt, turn.to_string())).unwrap();
    }

    /// Gives the fixer's model `m` a list price.
    fn price_model(&self) {
        let config = self.fixtures.tasks_root.join("config.yml");
        let prices = "agent:\n  model_prices:\n    m: {input: 4, cache_read: 0.2, cache_write: 8, output: 20}\n";
        std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + prices).unwrap();
    }

    /// The usage history's lines, oldest first.
    fn history(&self) -> Vec<serde_json::Value> {
        let text = std::fs::read_to_string(self.fixtures.tasks_root.join("@agent-logs/usage-history.jsonl")).unwrap();
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    fn json(&self, args: &[&str]) -> serde_json::Value {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        let output = cmd.current_dir(self.fixtures.get_temp_path()).args(["--format", "json"]).args(args).assert().success();
        serde_json::from_slice(&output.get_output().stdout).unwrap()
    }

    /// Whether harnessmux saved thread t1 as the session's agent session. Its t3 agent calls `thread show` before
    /// the session's owner saves the thread id, so a process killed at that call resumes without the thread.
    fn thread_saved(&self) -> bool {
        let sessions = self.fixtures.get_temp_path().join("harnessmux/state/sessions");
        std::fs::read_dir(sessions).into_iter().flatten().flatten().any(|entry| {
            let record = std::fs::read_to_string(entry.path()).unwrap_or_default();
            entry.path().extension().is_some_and(|ext| ext == "json")
                && serde_json::from_str::<serde_json::Value>(&record).is_ok_and(|record| record["agent_session"] == "t1")
        })
    }

    /// Remove the saved thread id from the session's record, as if lotar died after T3 made the thread and before
    /// harnessmux saved its id (the record then notes when the thread was asked for), and list the thread in T3 as made
    /// then.
    fn forget_thread(&self) {
        let sessions = self.fixtures.get_temp_path().join("harnessmux/state/sessions");
        for entry in std::fs::read_dir(sessions).unwrap().flatten().filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json")) {
            let mut record: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(entry.path()).unwrap()).unwrap();
            if record["agent_session"] != "t1" {
                continue;
            }
            record.as_object_mut().unwrap().remove("agent_session");
            record["agent_session_asked"] = record["last_used"].clone();
            std::fs::write(entry.path(), record.to_string()).unwrap();
            let list = serde_json::json!([{"threadId": "t1", "title": "TEST-1 Thread job", "createdAt": record["last_used"]}]);
            std::fs::write(self.dir.join("list.json"), list.to_string()).unwrap();
        }
    }

    /// Date the sessions' last use two hours back, past `continue_within_minutes`.
    fn age_sessions(&self) {
        let sessions = self.fixtures.get_temp_path().join("harnessmux/state/sessions");
        for entry in std::fs::read_dir(sessions).unwrap().flatten().filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json")) {
            let mut record: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(entry.path()).unwrap()).unwrap();
            record["last_used"] = (Timestamp::now() - SignedDuration::from_hours(2)).to_string().into();
            std::fs::write(entry.path(), record.to_string()).unwrap();
        }
    }

    fn args(&self) -> String {
        std::fs::read_to_string(self.dir.join("args")).unwrap_or_default()
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default()
    }

    fn command(&self) -> assert_cmd::Command {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(self.fixtures.get_temp_path()).args(["agent", "run", "TEST-1", "Fix it", "--agent", "fixer", "--wait"]);
        cmd
    }

    fn task(&self) -> lotar::api_types::TaskDTO {
        TaskService::get(&self.fixtures.create_storage(), "TEST-1", None).unwrap()
    }

    fn linked(&self) -> bool {
        self.task().references.iter().any(|reference| reference.link.as_deref() == Some(LINK))
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn a_t3_job_links_its_thread_on_the_ticket() {
    let harness = harness();
    harness.show("completed", "null", 0, "Started.");
    harness.command().assert().success();
    assert!(harness.linked(), "{:?}", harness.task().references);
}

/// The token counts in a line of the usage history: input, cached, cache-write and output.
fn tokens(line: &serde_json::Value) -> [Option<u64>; 4] {
    ["input_tokens", "cached_input_tokens", "cache_write_tokens", "output_tokens"].map(|key| line[key].as_u64())
}

/// DEV-2000: a T3 job's tokens, which harnessmux reads from T3 Code's database, reach the usage history, the report and
/// the ticket with a list price. A job that continues the thread counts its own run only.
#[test]
fn a_t3_job_records_the_tokens_and_list_price_of_its_own_runs() {
    let harness = harness();
    harness.price_model();
    harness.show("completed", "null", 0, "Started.");
    harness.count_run(1, [1000, 600, 300, 50]);
    harness.command().assert().success();
    let first = harness.history();
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(tokens(&first[0]), [Some(1000), Some(600), Some(300), Some(50)], "input is the whole prompt already: {first:?}");

    harness.count_run(2, [2000, 1500, 100, 70]);
    let show = std::fs::read_to_string(harness.dir.join("show.json")).unwrap();
    std::fs::write(harness.dir.join("show.json"), show.replace("\"r1\"", "\"r2\"")).unwrap();
    harness.command().args(["--session", "continue"]).assert().success();
    assert!(harness.calls().contains("thread send"), "the job continues the thread: {}", harness.calls());
    let both = harness.history();
    assert_eq!(both.len(), 2, "{both:?}");
    assert_eq!(tokens(&both[1]), [Some(2000), Some(1500), Some(100), Some(70)], "{both:?}");

    // (100 × 4 + 600 × 0.2 + 300 × 8 + 50 × 20 + 400 × 4 + 1500 × 0.2 + 100 × 8 + 70 × 20) / 1,000,000
    let price = 0.00802;
    let report = harness.json(&["agent", "usage"]);
    let cost = harness.json(&["show", "TEST-1"])["agent_cost"].clone();
    for (what, totals) in [("report", &report["totals"]), ("ticket", &cost)] {
        assert_eq!(tokens(totals), [Some(3000), Some(2100), Some(400), Some(120)], "{what}: {totals}");
        assert!(totals["list_price_cost_usd"].as_f64().is_some_and(|cost| (cost - price).abs() < 1e-12), "{what}: {totals}");
    }
}

/// DEV-2000: T3 Code's database can't be read (here there is none): the job completes without tokens or a list price,
/// not with 0.
#[test]
fn a_t3_job_without_readable_token_counts_completes_without_them() {
    let harness = harness();
    harness.price_model();
    harness.show("completed", "null", 0, "Started.");
    harness.command().assert().success();
    let history = harness.history();
    assert_eq!(history.len(), 1, "{history:?}");
    assert_eq!(history[0]["outcome"], "completed");
    assert_eq!(tokens(&history[0]), [None; 4], "{history:?}");
    let cost = harness.json(&["show", "TEST-1"])["agent_cost"].clone();
    assert_eq!((cost["job_count"].as_u64(), tokens(&cost)), (Some(1), [None; 4]), "{cost}");
    assert!(history[0]["list_price_cost_usd"].is_null() && cost["list_price_cost_usd"].is_null(), "{history:?} {cost}");
}

/// DEV-621: a rework past `continue_within_minutes` starts a new thread, and its handoff names the old thread.
#[test]
fn a_t3_handoff_names_the_skipped_sessions_thread() {
    let harness = harness();
    harness.show("completed", "null", 0, "Started.");
    harness.command().assert().success();
    assert!(harness.thread_saved());
    let sessions = harness.fixtures.get_temp_path().join("harnessmux/state/sessions");
    let path = std::fs::read_dir(&sessions)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().ends_with("-TEST-1-fixer.json"))
        .expect("the fixer session");
    let mut record: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let at = Timestamp::now() - SignedDuration::from_mins(56);
    record["last_used"] = serde_json::Value::String(at.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string());
    std::fs::write(&path, record.to_string()).unwrap();

    harness.command().args(["--session", "continue"]).assert().success();
    let prompts = std::fs::read_to_string(harness.dir.join("prompts")).unwrap_or_default();
    let handoff = prompts.split("Handoff:").nth(1).unwrap_or_default();
    assert!(handoff.contains("- Its T3 Code thread: t1\n"), "{prompts}");
    assert_eq!(harness.calls().matches("thread start").count(), 2, "{}", harness.calls());
}

#[test]
fn a_new_thread_is_named_id_and_title_without_thread_name() {
    let harness = harness();
    harness.show("completed", "null", 0, "Started.");
    harness.command().assert().success();
    assert!(harness.args().contains("--title TEST-1 Thread job "), "{}", harness.args());
}

#[test]
fn a_new_thread_takes_the_profiles_thread_name_with_the_tickets_templates_filled_in() {
    let harness = harness();
    harness.show("completed", "null", 0, "Started.");
    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(harness.fixtures.get_temp_path()).args(["agent", "run", "TEST-1", "Fix it", "--agent", "named", "--wait"]);
    cmd.assert().success();
    assert!(harness.args().contains("--title TEST-1 fix: Thread job "), "{}", harness.args());
}

#[test]
fn a_thread_that_waits_for_an_answer_hands_the_ticket_back_with_its_link() {
    let harness = harness();
    harness.show("running", "\"r1\"", 1, "Which one?");
    harness.command().assert().failure();
    let task = harness.task();
    assert_eq!(task.status.as_str(), "NeedsAnswer");
    assert_eq!(task.assignee.as_deref(), Some("owner"));
    let message = format!("The t3 session waits for an answer: {LINK}");
    assert!(task.comments.iter().any(|comment| comment.text == message), "{:?}", task.comments);
    let last = task.comments.last().expect("a comment");
    assert!(last.text.starts_with("Will you answer the thread in T3 Code?"), "{}", last.text);
    assert_waiting_question(last);
    assert!(harness.linked());
}

/// DEV-1407: DEV-1405, filed by `claude`, waited on `claude` for 15 hours, where no queue and no person saw it. A
/// reporter that is an agent hands the waiting ticket to the person whose lotar runs the job, with a question.
#[test]
fn a_waiting_thread_on_an_agent_filed_ticket_goes_to_the_person_running_lotar() {
    let harness = harness();
    let update = lotar::api_types::TaskUpdate { reporter: Some("claude".into()), ..Default::default() };
    TaskService::update(&mut harness.fixtures.create_storage(), "TEST-1", update).unwrap();
    harness.show("running", "\"r1\"", 1, "Which one?");
    harness.command().env("LOTAR_DEFAULT_REPORTER", "person").assert().failure();
    let task = harness.task();
    assert_eq!(task.status.as_str(), "NeedsAnswer");
    assert_eq!(task.assignee.as_deref(), Some("person"));
    let message = format!("The t3 session waits for an answer: {LINK}");
    assert!(task.comments.iter().any(|comment| comment.text == message), "{:?}", task.comments);
    let last = task.comments.last().expect("a comment");
    assert!(last.text.starts_with("Its reporter claude is an agent, so the ticket comes to you: will you answer the thread in T3 Code?"), "{}", last.text);
    assert_waiting_question(last);
}

/// DEV-1408: the hand-back asks with options the owner clicks, recommending one, not in prose (standards
/// `repos.ts` check `ask`).
fn assert_waiting_question(comment: &lotar::types::TaskComment) {
    let question = comment.question.as_ref().unwrap_or_else(|| panic!("not a question comment: {}", comment.text));
    let keys: Vec<&str> = question.options.iter().map(|option| option.key.as_str()).collect();
    assert_eq!(keys, ["thread", "restart"]);
    assert_eq!(question.recommended.as_deref(), Some("thread"));
}

/// DEV-1526: standards runs lotar as `LOTAR_DEFAULT_REPORTER=claude`, so the person running lotar resolved to an agent
/// and STD-988's waiting ticket went back to `claude`. The project's default assignee answers instead.
#[test]
fn a_waiting_thread_run_by_an_agent_goes_to_the_default_assignee() {
    let harness = harness();
    let config = harness.fixtures.tasks_root.join("config.yml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, text.replace("default:\n  project: TEST\n", "default:\n  project: TEST\n  assignee: person\n")).unwrap();
    let update = lotar::api_types::TaskUpdate { reporter: Some("claude".into()), ..Default::default() };
    TaskService::update(&mut harness.fixtures.create_storage(), "TEST-1", update).unwrap();
    harness.show("running", "\"r1\"", 1, "Which one?");
    harness.command().env("LOTAR_DEFAULT_REPORTER", "claude").env("USER", "someone").assert().failure();
    let task = harness.task();
    assert_eq!(task.status.as_str(), "NeedsAnswer");
    assert_eq!(task.assignee.as_deref(), Some("person"));
}

/// DEV-1526: without a default assignee, the person at the machine (the OS account) answers, never the agent.
#[test]
fn a_waiting_thread_run_by_an_agent_goes_to_the_person_at_the_machine() {
    let harness = harness();
    let update = lotar::api_types::TaskUpdate { reporter: Some("claude".into()), ..Default::default() };
    TaskService::update(&mut harness.fixtures.create_storage(), "TEST-1", update).unwrap();
    harness.show("running", "\"r1\"", 1, "Which one?");
    harness.command().env("LOTAR_DEFAULT_REPORTER", "claude").env("USER", "person").assert().failure();
    let task = harness.task();
    assert_eq!(task.status.as_str(), "NeedsAnswer");
    assert_eq!(task.assignee.as_deref(), Some("person"));
    let last = task.comments.last().expect("a comment");
    assert!(last.text.starts_with("Its reporter claude is an agent, so the ticket comes to you"), "{}", last.text);
}

#[test]
fn a_taken_over_t3_job_ends_with_the_threads_run_without_a_second_turn() {
    let (harness, job) = take_over(false, false, false);
    assert_eq!(job.status, "completed", "{job:?}");
    assert_eq!(job.summary.as_deref(), Some("Finished."));
    assert!(harness.linked());
}

#[test]
fn a_t3_job_taken_over_before_its_thread_id_was_saved_ends_with_that_thread() {
    let (harness, job) = take_over(true, false, false);
    assert_eq!(job.status, "completed", "{job:?}");
    assert_eq!(job.summary.as_deref(), Some("Finished."));
    assert!(harness.linked());
}

/// DEV-1871: T3 Code's server is away at the takeover, so nobody can tell whether the job has a thread: the job pauses,
/// and once the server answers its retry looks for that thread and goes on there, also after a long outage. No second
/// thread starts.
#[test]
fn a_t3_job_taken_over_before_its_thread_id_was_saved_waits_for_t3_and_goes_on_in_that_thread() {
    // lotar's wait for harnessmux's lookup of the thread, 30s, ends undecided either way while T3 can't list threads.
    let _lookup = EnvVarGuard::set("LOTAR_TEST_T3_THREAD_LOOKUP_MS", "300");
    let _retry = EnvVarGuard::set("LOTAR_AGENT_PAUSE_RETRY_SECONDS", "1");
    let _ttl = EnvVarGuard::set("LOTAR_TEST_SESSION_IDLE_TTL_MS", "1000");
    let no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let (harness, job) = take_over(true, true, false);
    assert_eq!(job.status, "paused", "{job:?}");
    let reason = job.summary.or(job.last_message).unwrap_or_default();
    assert!(reason.contains("the t3 runner's server doesn't run") && reason.contains("can't tell whether that turn made a thread"), "{reason}");
    assert!(!harness.dir.join("rule-failed").exists(), "no job_failed rule ran");

    harness.age_sessions();
    std::fs::remove_file(harness.dir.join("list-fail")).unwrap();
    drop(no_worker);
    crate::common::lotar_cmd().unwrap().current_dir(harness.fixtures.get_temp_path()).args(["agent", "worker"]).assert().success();
    let starts = || harness.calls().matches("thread start").count();
    wait_for("the retry to send its prompt", || harness.calls().contains("thread send") || starts() > 1);
    wait_for("the retry to end", || lotar::services::agent_active_jobs::for_ticket(&harness.fixtures.tasks_root, "TEST-1").is_none());
    assert_eq!(starts(), 1, "{}", harness.calls());
    assert!(!harness.dir.join("rule-failed").exists(), "no job_failed rule ran");
}

/// DEV-738: a taken-over t3 job whose session can't be resumed (harnessmux's record is gone) fails instead of
/// running again: its thread may still run in T3 Code, and a new session would start a second thread beside it.
#[test]
fn a_taken_over_t3_job_whose_session_cant_be_resumed_fails_without_a_second_thread() {
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let (harness, job) = take_over(false, false, true);
    assert_eq!(job.status, "failed", "{job:?}");
    let reason = job.summary.or(job.last_message).unwrap_or_default();
    assert!(reason.contains("could not be resumed") && reason.contains("a second thread"), "{reason}");
    let pending = lotar::services::agent_queue_service::AgentQueueService::list_pending(&harness.fixtures.tasks_root).unwrap();
    assert!(pending.iter().all(|entry| entry.ticket_id != "TEST-1"), "the job isn't queued again: {pending:?}");
    assert_eq!(std::fs::read_to_string(harness.dir.join("rule-failed")).unwrap_or_default(), "x\n", "its job_failed rule ran once");
}

/// Kill lotar during a t3 job's turn, finish the thread's run and take the job over; the job as it ended. No second
/// thread or turn either way. `forget_thread`: lotar died before harnessmux saved the thread's id; `list_fails`: T3
/// can't list its threads then; `lose_session`: the session's record is gone, so it can't be resumed.
fn take_over(forget_thread: bool, list_fails: bool, lose_session: bool) -> (Harness, lotar::api_types::AgentJob) {
    let harness = harness();
    harness.show("running", "\"r1\"", 0, "Working.");
    // A `job_failed` rule notes each run in `rule-failed`.
    let _trust = EnvVarGuard::set("LOTAR_TRUST_ALL", "1");
    let failed = harness.dir.join("rule-failed");
    let rules =
        format!("automation:\n  rules:\n    - name: Failed\n      on:\n        job_failed:\n          run: \"sh -c 'echo x >> {}'\"\n", failed.display());
    std::fs::write(harness.fixtures.tasks_root.join("automation.yml"), rules).unwrap();
    let mut lotar = std::process::Command::new(crate::common::lotar_bin());
    lotar
        .env_remove("RUST_TEST_THREADS")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .current_dir(harness.fixtures.get_temp_path())
        .args(["agent", "run", "TEST-1", "Fix it", "--agent", "fixer", "--wait"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut lotar = lotar.spawn().unwrap();
    let tasks_dir = harness.fixtures.tasks_root.clone();
    let session_known = || lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_some_and(|job| job.session_id.is_some());
    wait_for("the thread to start", || harness.thread_saved() && session_known());
    lotar.kill().unwrap();
    lotar.wait().unwrap();
    if forget_thread {
        harness.forget_thread();
    }
    if list_fails {
        std::fs::write(harness.dir.join("list-fail"), "").unwrap();
    }
    if lose_session {
        let sessions = harness.fixtures.get_temp_path().join("harnessmux/state/sessions");
        for entry in std::fs::read_dir(sessions).unwrap().flatten().filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json")) {
            std::fs::remove_file(entry.path()).unwrap();
        }
    }

    harness.show("completed", "null", 0, "Finished.");
    AgentJobService::recover_orphaned_jobs(&tasks_dir);
    let job_id = lotar::services::agent_active_jobs::list(&tasks_dir).first().map(|job| job.job_id.clone());
    let job_id = job_id.unwrap_or_default();
    // Settled: its worker has also dropped the job's queue files, which the process scratch cleanup removes (DEV-648).
    let ended = || AgentJobService::job_settled(&job_id) && AgentJobService::get_job(&job_id).is_some_and(|job| job.status != "running");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ended() {
        // DEV-670: a rare timeout here didn't recur; the job's state tells where it stopped next time.
        assert!(
            Instant::now() < deadline,
            "timed out waiting for job {job_id:?} to end: {:?}\nevents: {:#?}\nt3 calls:\n{}",
            AgentJobService::get_job(&job_id),
            AgentJobService::events_for(&job_id),
            harness.calls()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let job = AgentJobService::get_job(&job_id).unwrap();
    assert!(!harness.calls().contains("thread send"), "{}", harness.calls());
    assert_eq!(harness.calls().matches("thread start").count(), 1, "{}", harness.calls());
    (harness, job)
}

/// DEV-593, DEV-1178: lotar killed after `agent_job_started`, while a `job_started` rule runs and before the session
/// starts, leaves the job to the next worker or server, which pauses it with that reason and queues it again first,
/// without its `job_failed` rules or a thread; `agent status` and `list-jobs` show it paused.
#[test]
fn a_t3_job_killed_before_its_session_started_runs_again_once_taken_over() {
    let harness = harness();
    // The queued rerun stays in the queue, so no worker starts its thread here.
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let _trust = EnvVarGuard::set("LOTAR_TRUST_ALL", "1");
    let (started, failed) = (harness.dir.join("rule-started"), harness.dir.join("rule-failed"));
    std::fs::write(
        harness.fixtures.tasks_root.join("automation.yml"),
        format!(
            "automation:\n  rules:\n    - name: Hold\n      on:\n        job_started:\n          run: \"sh -c 'touch {}; sleep 30'\"\n        job_failed:\n          run: \"sh -c 'echo x >> {}'\"\n",
            started.display(),
            failed.display()
        ),
    )
    .unwrap();
    let mut lotar = std::process::Command::new(crate::common::lotar_bin());
    lotar
        .env_remove("RUST_TEST_THREADS")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .current_dir(harness.fixtures.get_temp_path())
        .args(["agent", "run", "TEST-1", "Fix it", "--agent", "fixer", "--wait"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut lotar = lotar.spawn().unwrap();
    wait_for("the job_started rule", || started.exists());
    lotar.kill().unwrap();
    lotar.wait().unwrap();

    let tasks_dir = harness.fixtures.tasks_root.clone();
    let orphans = lotar::services::agent_active_jobs::orphaned(&tasks_dir);
    assert_eq!(orphans.len(), 1, "the killed job leaves its record");
    assert_eq!(orphans[0].session_id, None, "it names no session it never started");
    let job_id = orphans[0].job_id.clone();
    AgentJobService::recover_orphaned_jobs(&tasks_dir);
    wait_for("the job to end", || AgentJobService::job_settled(&job_id) && AgentJobService::get_job(&job_id).is_some_and(|job| job.status != "running"));
    let job = AgentJobService::get_job(&job_id).unwrap();
    assert_eq!(job.status, "paused", "{job:?}");
    let reason = job.summary.or(job.last_message).unwrap_or_default();
    assert!(reason.contains("exited before the job ended, before it started an agent session"), "{reason}");
    assert!(reason.contains("runs again in a new session, first in the queue"), "{reason}");
    let pending = lotar::services::agent_queue_service::AgentQueueService::list_pending(&tasks_dir).unwrap();
    assert_eq!(pending.iter().map(|entry| entry.ticket_id.as_str()).collect::<Vec<_>>(), vec!["TEST-1"], "queued again: {pending:?}");
    AgentJobService::recover_orphaned_jobs(&tasks_dir);
    assert!(!failed.exists(), "no job_failed rule ran");
    assert!(!harness.calls().contains("thread"), "no session was started or resumed: {}", harness.calls());

    let cli = |args: &[&str]| {
        let output = crate::common::lotar_cmd().unwrap().current_dir(harness.fixtures.get_temp_path()).args(args).output().unwrap();
        String::from_utf8_lossy(&output.stdout).to_string()
    };
    let status = cli(&["--format", "json", "agent", "status", &job_id]);
    assert!(status.contains("\"status\":\"paused\"") && status.contains("exited before the job ended"), "{status}");
    let jobs = cli(&["--format", "json", "agent", "list-jobs"]);
    assert!(jobs.contains("\"status\":\"paused\"") && jobs.contains("exited before the job ended"), "{jobs}");
}

/// Turns on agent worktrees and makes the fixture a git repository, so a job sets up its worktree first.
fn with_worktrees(harness: &Harness) {
    let root = harness.fixtures.get_temp_path();
    let config = harness.fixtures.tasks_root.join("config.yml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{text}agent:\n  worktree:\n    enabled: true\n")).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.name", "Setup"],
        &["config", "user.email", "setup@example.invalid"],
        &["config", "commit.gpgsign", "false"],
        &["add", "."],
        &["commit", "-qm", "init"],
    ] {
        assert!(std::process::Command::new("git").args(args).current_dir(root).status().unwrap().success(), "git {args:?}");
    }
}

/// DEV-598, DEV-1835: lotar killed while it sets up the job's worktree (before the job log and `agent_job_started`)
/// leaves the job's record, so the next worker or server queues the job again first, without its `job_failed` rules.
/// Cut off there a second time, the job fails with a reason that names the setup and runs its `job_failed` rules once;
/// `agent status` and `list-jobs` show both. A `git` on PATH holds the setup.
#[test]
fn a_t3_job_killed_during_its_worktree_setup_starts_again_once() {
    let harness = harness();
    with_worktrees(&harness);
    // The queued rerun stays in the queue: the test starts it.
    let _no_worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let _trust = EnvVarGuard::set("LOTAR_TRUST_ALL", "1");
    let (setup, failed) = (harness.dir.join("setup"), harness.dir.join("rule-failed"));
    std::fs::write(
        harness.fixtures.tasks_root.join("automation.yml"),
        format!("automation:\n  rules:\n    - name: Retry\n      on:\n        job_failed:\n          run: \"sh -c 'echo x >> {}'\"\n", failed.display()),
    )
    .unwrap();
    let real_git = String::from_utf8(std::process::Command::new("sh").args(["-c", "command -v git"]).output().unwrap().stdout).unwrap();
    let bin = harness.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("git"),
        format!(
            "#!/bin/sh\nif [ \"$*\" = \"symbolic-ref --quiet --short HEAD\" ]; then touch '{}'; sleep 30; fi\nexec '{}' \"$@\"\n",
            setup.display(),
            real_git.trim()
        ),
    )
    .unwrap();
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let tasks_dir = harness.fixtures.tasks_root.clone();
    let cut_off = || {
        let _ = std::fs::remove_file(&setup);
        let mut lotar = std::process::Command::new(crate::common::lotar_bin())
            .env_remove("RUST_TEST_THREADS")
            .env("LOTAR_IGNORE_HOME_CONFIG", "1")
            .env("PATH", &path)
            .current_dir(harness.fixtures.get_temp_path())
            .args(["agent", "run", "TEST-1", "Fix it", "--agent", "fixer", "--wait"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        wait_for("the worktree setup", || setup.exists());
        lotar.kill().unwrap();
        lotar.wait().unwrap();
        let orphans = lotar::services::agent_active_jobs::orphaned(&tasks_dir);
        assert_eq!(orphans.len(), 1, "the killed job leaves its record");
        assert!(orphans[0].in_setup && orphans[0].session_id.is_none(), "{:?}", orphans[0]);
        assert_eq!(orphans[0].assignee_at_start.as_deref(), Some(""), "it knows whose the ticket was");
        let job_id = orphans[0].job_id.clone();
        AgentJobService::recover_orphaned_jobs(&tasks_dir);
        wait_for("the job to end", || AgentJobService::job_settled(&job_id) && AgentJobService::get_job(&job_id).is_some_and(|job| job.status != "running"));
        let job = AgentJobService::get_job(&job_id).unwrap();
        let reason = job.summary.or(job.last_message).unwrap_or_default();
        assert!(reason.contains("exited while it set up the job's worktree, before the job started."), "{reason}");
        (job_id, job.status, reason)
    };
    let cli = |args: &[&str]| {
        let output = crate::common::lotar_cmd().unwrap().current_dir(harness.fixtures.get_temp_path()).args(args).output().unwrap();
        String::from_utf8_lossy(&output.stdout).to_string()
    };
    let pending = || lotar::services::agent_queue_service::AgentQueueService::list_pending(&tasks_dir).unwrap();

    let (first, status, reason) = cut_off();
    assert_eq!(status, "paused", "{reason}");
    assert!(reason.contains("starts again once, first in the queue"), "{reason}");
    let queued = pending();
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!((queued[0].ticket_id.as_str(), queued[0].agent.as_str(), queued[0].prompt.as_str()), ("TEST-1", "fixer", "Fix it"));
    assert!(!failed.exists(), "no job_failed rule ran");
    let status = cli(&["--format", "json", "agent", "status", &first]);
    assert!(status.contains("\"status\":\"paused\"") && status.contains("starts again once"), "{status}");

    lotar::services::agent_queue_service::AgentQueueService::remove(&tasks_dir, "TEST-1").unwrap();
    let (second, status, reason) = cut_off();
    assert_eq!(status, "failed", "{reason}");
    assert!(pending().is_empty(), "not queued again");
    wait_for("the job_failed rule", || failed.exists());
    AgentJobService::recover_orphaned_jobs(&tasks_dir);
    assert_eq!(std::fs::read_to_string(&failed).unwrap_or_default(), "x\n", "the job_failed rule ran once");
    assert!(!harness.calls().contains("thread"), "no session was started or resumed: {}", harness.calls());
    let status = cli(&["--format", "json", "agent", "status", &second]);
    assert!(status.contains("\"status\":\"failed\"") && status.contains("set up the job's worktree"), "{status}");
    let jobs = cli(&["--format", "json", "agent", "list-jobs"]);
    assert!(jobs.contains("\"status\":\"failed\"") && jobs.contains("set up the job's worktree"), "{jobs}");
}

/// DEV-598: a worktree setup that fails (here: no git repository) leaves a job log, so `agent status` shows why.
#[test]
fn a_job_whose_worktree_setup_fails_logs_the_failure() {
    let harness = harness();
    let config = harness.fixtures.tasks_root.join("config.yml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{text}agent:\n  worktree:\n    enabled: true\n")).unwrap();
    harness.command().output().unwrap();
    let cli = |args: &[&str]| {
        let output = crate::common::lotar_cmd().unwrap().current_dir(harness.fixtures.get_temp_path()).args(args).output().unwrap();
        String::from_utf8_lossy(&output.stdout).to_string()
    };
    let jobs = cli(&["--format", "json", "agent", "list-jobs"]);
    assert!(jobs.contains("\"status\":\"failed\"") && jobs.contains("Worktree setup failed"), "{jobs}");
    assert!(!harness.calls().contains("thread"), "no session was started: {}", harness.calls());
}
