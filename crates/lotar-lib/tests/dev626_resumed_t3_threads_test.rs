//! DEV-626: a T3 Code thread that runs again after its job ended (T3 Code resumed a turn a restart cut off) is taken
//! over as a job, whose end rules run once; a second running thread of the ticket gets a comment, and a thread that
//! waits for an answer is left alone. A shell script stands in for T3's CLI.
//! DEV-836: lotar stops a second running thread, and every thread of a Blocked ticket, and a new job settles the
//! failed threads of the ticket's earlier jobs (DEV-876: every ended one), through a fake of T3 Code's internal WebSocket API.
//! DEV-899: a cancelled job stops its thread, and no takeover adopts it as an earlier job's.
//! DEV-2222: a run a background task started in a paused job's thread keeps the job's queued retry.
//! DEV-2241: a verdict given while the job that takes the thread over still starts counts.
#![cfg(unix)]

use crate::common::TestFixtures;
use crate::common::env_mutex::EnvVarGuard;
use crate::common::fake_t3_code::FakeT3Code;
use lotar::api_types::TaskCreate;
use lotar::services::agent_job_service::AgentJobService;
use lotar::services::agent_log_service::is_job_log;
use lotar::services::agent_queue_service::{AgentQueueEntry, AgentQueueService};
use lotar::services::task_service::TaskService;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// `t3 thread start`, which the fake T3 Code server runs for `t3_thread_launch` ([`FakeT3Code`]), names the thread
/// after `thread-id`; it and `thread send` show the thread as `turn-<id>.json` says from then on, when that is there;
/// `thread show <id>` prints `show-<id>.json`, after hanging for 20s when `hang-<id>` and `ended`
/// exist ([`Harness::hang`]); `thread list` prints `list.json`; `auth session issue` prints a session and `auth pairing
/// create` a pairing code. Every call goes to `calls`.
const FAKE_T3: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$1 $2" >> "$dir/calls"
case "$1 $2" in
  "thread start") cat > /dev/null; id=$(cat "$dir/thread-id")
    [ -f "$dir/turn-$id.json" ] && mv "$dir/turn-$id.json" "$dir/show-$id.json"; echo "Thread $id" >&2 ;;
  "auth pairing") echo '{"credential":"pair-1"}' ;;
  "thread send") cat > /dev/null; [ -f "$dir/turn-$3.json" ] && mv "$dir/turn-$3.json" "$dir/show-$3.json"; echo "Sent." ;;
  "thread show") [ -f "$dir/hang-$3" ] && [ -f "$dir/ended" ] && sleep 20; cat "$dir/show-$3.json" ;;
  "thread list") cat "$dir/list.json" ;;
  "auth session") [ "$3" = issue ] && echo '{"sessionId":"s1","token":"secret"}' ;;
esac
"#;

fn link(thread: &str) -> String {
    format!("https://app.t3.codes/threads/env/{thread}")
}

struct Harness {
    fixtures: TestFixtures,
    dir: PathBuf,
    rule_ran: PathBuf,
    t3: FakeT3Code,
    _env: Vec<EnvVarGuard>,
}

/// Profiles `fixer`, `other` and `review` on t3; a `job_completed` rule for tickets assigned to `@fixer` appends to `rule-ran`.
fn harness() -> Harness {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let dir = root.join("t3");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("t3");
    std::fs::write(&script, FAKE_T3).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let home = root.join("harnessmux");
    std::fs::create_dir_all(home.join("config")).unwrap();
    std::fs::write(home.join("config/agents.toml"), format!("[agents.t3]\nkind = \"t3\"\ncommand = [\"{}\"]\n", script.display())).unwrap();
    fixtures.create_config_in_dir(
        &fixtures.tasks_root,
        "default:\n  project: TEST\nissue:\n  states: [Todo, InProgress, HelpNeeded, Blocked, OnHold, Done]\n  waiting_states: [HelpNeeded]\n  blocked_states: [Blocked, OnHold]\nagents:\n  fixer:\n    runner: t3\n  other:\n    runner: t3\n  review:\n    runner: t3\n",
    );
    // T3 Code's server: its internal API answers only where a test serves it ([`Harness::serve_t3`]).
    let t3_home = root.join("t3-home");
    let t3 = FakeT3Code::start(&script, &t3_home, &root);
    let rule_ran = dir.join("rule-ran");
    std::fs::write(
        fixtures.tasks_root.join("automation.yml"),
        format!(
            "automation:\n  rules:\n    - name: Fixer done\n      when:\n        assignee: \"@fixer\"\n      on:\n        job_completed:\n          run: \"sh -c 'echo x >> {}'\"\n",
            rule_ran.display()
        ),
    )
    .unwrap();
    let guards = vec![
        EnvVarGuard::set("HARNESSMUX_HOME", home.to_string_lossy().as_ref()),
        EnvVarGuard::set("T3CODE_HOME", t3_home.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_string_lossy().as_ref()),
        EnvVarGuard::set("LOTAR_TEST_SILENT", "1"),
        EnvVarGuard::set("LOTAR_TRUST_ALL", "1"),
    ];
    let create = TaskCreate { title: "Thread job".into(), project: Some("TEST".into()), reporter: Some("owner".into()), ..Default::default() };
    TaskService::create(&mut fixtures.create_storage(), create).unwrap();
    Harness { fixtures, dir, rule_ran, t3, _env: guards }
}

impl Harness {
    /// How T3 Code shows the thread: its status, its active run, the questions it waits on and its last reply.
    fn show(&self, thread: &str, status: &str, active: Option<&str>, pending: u64, reply: &str) {
        let active = active.map_or("null".to_string(), |run| format!("\"{run}\""));
        let json = serde_json::json!({
            "thread": {"threadId": thread, "link": link(thread), "status": status, "activeRunId": serde_json::from_str::<serde_json::Value>(&active).unwrap(), "latestRunId": "r2", "pendingRequestCount": pending},
            "messages": [{"role": "assistant", "runId": "r2", "text": reply}],
        });
        std::fs::write(self.dir.join(format!("show-{thread}.json")), json.to_string()).unwrap();
    }

    /// The threads `t3 thread list` lists, with their status.
    fn list(&self, threads: &[(&str, &str)]) {
        let listed: Vec<_> = threads
            .iter()
            .map(|(thread, status)| serde_json::json!({"threadId": thread, "title": "TEST-1 Thread job", "link": link(thread), "status": status, "latestRunId": "r2"}))
            .collect();
        std::fs::write(self.dir.join("list.json"), serde_json::Value::Array(listed).to_string()).unwrap();
    }

    /// Run a job of `agent` to its end in its own thread `thread`.
    fn run_job(&self, agent: &str, thread: &str) {
        std::fs::write(self.dir.join("thread-id"), thread).unwrap();
        self.show(thread, "completed", None, 0, "Started.");
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(self.fixtures.get_temp_path()).args(["agent", "run", "TEST-1", "Fix it", "--agent", agent, "--wait"]);
        cmd.assert().success();
    }

    /// Serve T3 Code's internal API: its `/ws` answers each command with success and logs its payload in `commands`;
    /// it refuses the thread list, so lotar falls back to `t3 thread list`. A thread's turn items come from
    /// `items-<thread>.json` ([`Self::run_starts_with`]).
    fn serve_t3(&self) {
        use std::io::Write as _;
        let (log, dir) = (self.dir.join("commands"), self.dir.clone());
        self.t3.serve_ws(move |stream| {
            let Ok(mut socket) = tungstenite::accept(stream) else { return };
            if let Ok(tungstenite::Message::Text(text)) = socket.read() {
                let request: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
                if request["tag"] == "orchestration.subscribeShell" {
                    // No thread list here: lotar lists the threads with the fake `t3 thread list`.
                    let refused = serde_json::json!({"_tag": "Exit", "requestId": request["id"], "exit": {"_tag": "Failure", "cause": [{"_tag": "Fail", "error": {"message": "no list"}}]}});
                    let _ = socket.send(tungstenite::Message::text(refused.to_string()));
                    return;
                }
                if request["tag"] == "orchestration.getThreadProjection" {
                    let thread = request["payload"]["threadId"].as_str().unwrap();
                    let items: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join(format!("items-{thread}.json"))).unwrap()).unwrap();
                    let answer = serde_json::json!({"_tag": "Exit", "requestId": request["id"], "exit": {"_tag": "Success", "value": {"turnItems": items}}});
                    let _ = socket.send(tungstenite::Message::text(answer.to_string()));
                    let _ = socket.read();
                    return;
                }
                let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&log).unwrap();
                writeln!(file, "{}", request["payload"]).unwrap();
                let answer = serde_json::json!({"_tag": "Exit", "requestId": request["id"], "exit": {"_tag": "Success", "value": {"sequence": 1}}});
                let _ = socket.send(tungstenite::Message::text(answer.to_string()));
                let _ = socket.read();
            }
        });
    }

    /// The turn items of the thread's run `r2`, after an earlier run a person's message started.
    fn run_starts_with(&self, thread: &str, items: &[serde_json::Value]) {
        let earlier = [serde_json::json!({"type": "user_message", "runId": "r1", "ordinal": 1_000_001})];
        let run = items.iter().enumerate().map(|(at, item)| {
            let mut item = item.clone();
            item["runId"] = "r2".into();
            item["ordinal"] = (2_000_001 + at).into();
            item
        });
        let items: Vec<_> = earlier.into_iter().chain(run).collect();
        std::fs::write(self.dir.join(format!("items-{thread}.json")), serde_json::Value::Array(items).to_string()).unwrap();
    }

    /// Queue the retry of a job of `agent` that a usage limit paused until `not_before`.
    fn queue_limit_retry(&self, agent: &str, not_before: &str) -> AgentQueueEntry {
        let request = lotar::api_types::AgentJobCreateRequest {
            ticket_id: "TEST-1".into(),
            prompt: "Go on after the limit".into(),
            agent: Some(agent.into()),
            session: Some(lotar::config::types::AgentSession::Continue),
            ..Default::default()
        };
        AgentQueueService::enqueue(&self.fixtures.tasks_root, request).unwrap();
        let mut retry = self.queued().remove(0);
        retry.not_before = Some(not_before.into());
        AgentQueueService::requeue_first(&self.fixtures.tasks_root, &retry).unwrap();
        self.queued().remove(0)
    }

    fn queued(&self) -> Vec<AgentQueueEntry> {
        AgentQueueService::list_pending(&self.fixtures.tasks_root).unwrap()
    }

    /// T3 Code runs the thread again and lotar looks: the job that takes it over.
    fn runs_again(&self, thread: &str) -> String {
        self.list(&[(thread, "running")]);
        self.show(thread, "running", Some("r2"), 0, "Working.");
        AgentJobService::adopt_resumed_t3_threads(&self.fixtures.tasks_root);
        lotar::services::agent_active_jobs::for_ticket(&self.fixtures.tasks_root, "TEST-1").expect("a job follows the thread").job_id
    }

    /// The thread's run ends, and with it the job that follows it: the job's status.
    fn run_ends(&self, thread: &str, job_id: &str) -> String {
        self.show(thread, "completed", None, 0, "Finished.");
        self.list(&[(thread, "completed")]);
        wait_for_end(job_id);
        AgentJobService::get_job(job_id).unwrap().status
    }

    /// The commands the fake T3 Code server took, as `<type> <thread>`.
    fn commands(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.dir.join("commands")).unwrap_or_default();
        log.lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .map(|command| format!("{} {}", command["type"].as_str().unwrap(), command["threadId"].as_str().unwrap()))
            .collect()
    }

    /// Every job log, one event per line.
    fn logs(&self) -> String {
        let logs = self.fixtures.tasks_root.join("@agent-logs");
        std::fs::read_dir(&logs)
            .unwrap()
            .flatten()
            .filter(|entry| is_job_log(&entry.path()))
            .map(|entry| std::fs::read_to_string(entry.path()).unwrap_or_default())
            .collect()
    }

    /// `t3 thread show` of `threads` hangs once a job's end rules ran: in its end work, not while it runs. The T3 Code
    /// calls of a job's end work give up after 500ms, and the end work always ends with a line.
    fn hang(&self, threads: &[&str]) -> [EnvVarGuard; 2] {
        for thread in threads {
            std::fs::write(self.dir.join(format!("hang-{thread}")), "").unwrap();
        }
        let rules = self.fixtures.tasks_root.join("automation.yml");
        let mut text = std::fs::read_to_string(&rules).unwrap();
        text.push_str(&format!("    - name: Any job ends\n      on:\n        job_completed:\n          run: \"touch {}\"\n", self.dir.join("ended").display()));
        std::fs::write(rules, text).unwrap();
        [EnvVarGuard::set("LOTAR_TEST_T3_LIMIT_MS", "500"), EnvVarGuard::set("LOTAR_TEST_END_WORK_REPORT_MS", "0")]
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default()
    }

    fn task(&self) -> lotar::api_types::TaskDTO {
        TaskService::get(&self.fixtures.create_storage(), "TEST-1", None).unwrap()
    }

    fn comments_with(&self, text: &str) -> usize {
        self.task().comments.iter().filter(|comment| comment.text.contains(text)).count()
    }

    fn rule_runs(&self) -> usize {
        std::fs::read_to_string(&self.rule_ran).unwrap_or_default().lines().count()
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

// A taken-over job starts as queued, so wait for an end status, not for "not running". Settled: its worker has also
// dropped the job's queue files, which the process scratch cleanup removes (DEV-648).
fn wait_for_end(job_id: &str) {
    wait_for("the job to end", || {
        AgentJobService::job_settled(job_id)
            && AgentJobService::get_job(job_id).is_some_and(|job| matches!(job.status.as_str(), "completed" | "failed" | "cancelled" | "paused"))
    });
}

#[test]
fn a_thread_t3_code_runs_again_after_its_job_ended_is_taken_over_and_its_end_rules_run_once() {
    let harness = harness();
    harness.run_job("fixer", "t1");
    assert_eq!(harness.rule_runs(), 0, "the ticket wasn't assigned to @fixer while the job ran");
    let sends = harness.calls().matches("thread send").count();

    // T3 Code resumes the thread after a restart; no lotar job follows it.
    harness.list(&[("t1", "running")]);
    harness.show("t1", "running", Some("r2"), 0, "Working.");
    let tasks_dir = harness.fixtures.tasks_root.clone();
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    let task = harness.task();
    assert_eq!(task.assignee.as_deref(), Some("@fixer"), "the ticket goes back to the job's profile");
    assert_eq!(harness.comments_with("lotar takes it over as the job"), 1, "{:?}", task.comments);
    assert!(task.comments.iter().any(|comment| comment.text.contains(&link("t1"))), "the comment names the thread");
    let job = lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").expect("the taken-over job is recorded for other processes");
    assert_eq!(AgentJobService::queue_stats().running, 1, "it counts as a running job");

    harness.show("t1", "completed", None, 0, "Finished.");
    harness.list(&[("t1", "completed")]);
    wait_for_end(&job.job_id);
    let ended = AgentJobService::get_job(&job.job_id).unwrap();
    assert_eq!(ended.status, "completed", "{ended:?}");
    wait_for("the job_completed rule", || harness.rule_runs() > 0);
    assert_eq!(harness.rule_runs(), 1, "the end rule ran once");
    assert_eq!(harness.calls().matches("thread send").count(), sends, "the job follows the thread's run, it sends no turn: {}", harness.calls());
    assert_eq!(harness.calls().matches("thread start").count(), 1, "{}", harness.calls());
}

#[test]
fn a_second_running_thread_of_the_ticket_gets_a_comment_and_only_the_newest_is_taken_over() {
    let harness = harness();
    harness.run_job("other", "t1");
    harness.run_job("fixer", "t2");

    harness.list(&[("t1", "running"), ("t2", "running")]);
    harness.show("t1", "running", Some("r2"), 0, "Working.");
    harness.show("t2", "running", Some("r2"), 0, "Working.");
    let tasks_dir = harness.fixtures.tasks_root.clone();
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    let task = harness.task();
    assert_eq!(task.assignee.as_deref(), Some("@fixer"), "the newest job's thread is taken over");
    let taken = task.comments.iter().find(|comment| comment.text.contains("lotar takes it over")).expect("a takeover comment");
    assert!(taken.text.contains(&link("t2")), "{}", taken.text);
    let beside = task.comments.iter().find(|comment| comment.text.contains("stop it in T3 Code")).expect("a comment on the second thread");
    assert!(beside.text.contains(&link("t1")) && beside.text.contains(&link("t2")), "{}", beside.text);
    assert_eq!(harness.comments_with("stop it in T3 Code"), 1);

    let job = lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").expect("one job runs");
    harness.show("t2", "completed", None, 0, "Finished.");
    wait_for_end(&job.job_id);
}

#[test]
fn a_thread_that_waits_for_an_answer_is_left_alone() {
    let harness = harness();
    harness.run_job("fixer", "t1");
    let comments = harness.task().comments.len();

    harness.list(&[("t1", "running")]);
    harness.show("t1", "running", Some("r2"), 1, "Which one?");
    let tasks_dir = harness.fixtures.tasks_root.clone();
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    assert!(lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_none(), "no job takes it over");
    assert_eq!(harness.task().comments.len(), comments, "{:?}", harness.task().comments);
    assert_eq!(harness.task().assignee, None);
}

#[test]
fn the_thread_of_a_cancelled_job_is_left_alone() {
    let harness = harness();
    harness.run_job("fixer", "t1");
    let logs = harness.fixtures.tasks_root.join("@agent-logs");
    for entry in std::fs::read_dir(&logs).unwrap().flatten().filter(|entry| is_job_log(&entry.path())) {
        let log = std::fs::read_to_string(entry.path()).unwrap();
        std::fs::write(entry.path(), log.replace("\"status\":\"completed\"", "\"status\":\"cancelled\"")).unwrap();
    }
    let comments = harness.task().comments.len();

    harness.list(&[("t1", "running")]);
    harness.show("t1", "running", Some("r2"), 0, "Working.");
    let tasks_dir = harness.fixtures.tasks_root.clone();
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    assert!(lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_none(), "no job takes it over");
    assert_eq!(harness.task().comments.len(), comments);
    // T3 Code is still asked for its threads: a cancelled job's thread is settled once its ticket is done (DEV-747).
}

/// DEV-639: a waiting thread holds the ticket (DEV-600), so lotar takes over no other thread of it.
#[test]
fn no_thread_is_taken_over_while_a_newer_thread_of_the_ticket_waits_for_an_answer() {
    let harness = harness();
    harness.run_job("other", "t1");
    harness.run_job("fixer", "t2");
    let assignee = harness.task().assignee;

    harness.list(&[("t1", "running"), ("t2", "running")]);
    harness.show("t1", "running", Some("r2"), 0, "Working.");
    harness.show("t2", "running", Some("r2"), 1, "Which one?");
    let tasks_dir = harness.fixtures.tasks_root.clone();
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    assert!(lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_none(), "no job takes a thread over");
    assert_eq!(harness.comments_with("lotar takes it over"), 0, "{:?}", harness.task().comments);
    assert_eq!(harness.task().assignee, assignee);
    let beside = harness.task().comments.into_iter().find(|comment| comment.text.contains("stop it in T3 Code")).expect("a comment on the running thread");
    assert!(beside.text.contains(&link("t1")) && beside.text.contains(&link("t2")), "{}", beside.text);

    // Another process looks at the same runs through its own path to the tasks directory.
    let other_path = harness.fixtures.get_temp_path().join("tasks-link");
    std::os::unix::fs::symlink(&tasks_dir, &other_path).unwrap();
    AgentJobService::adopt_resumed_t3_threads(&other_path);
    assert_eq!(harness.comments_with("stop it in T3 Code"), 1, "one comment per thread run");
    assert!(lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_none());
}

#[test]
fn a_thread_t3_code_lists_as_waiting_holds_the_ticket_too() {
    let harness = harness();
    harness.run_job("other", "t1");
    harness.run_job("fixer", "t2");

    harness.list(&[("t1", "waiting"), ("t2", "running")]);
    harness.show("t1", "waiting", Some("r2"), 0, "Which one?");
    harness.show("t2", "running", Some("r2"), 0, "Working.");
    let tasks_dir = harness.fixtures.tasks_root.clone();
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    assert!(lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_none(), "no job takes a thread over");
    let beside = harness.task().comments.into_iter().find(|comment| comment.text.contains("stop it in T3 Code")).expect("a comment on the running thread");
    assert!(beside.text.contains(&link("t2")) && beside.text.contains(&link("t1")), "{}", beside.text);
}

/// DEV-713: `agent worktree run` runs nothing in the ticket's worktree while T3 Code runs the thread of its ended job
/// or the thread waits for an answer; the thread still works there.
#[test]
fn worktree_run_runs_nothing_while_the_ticket_thread_runs_or_waits_for_an_answer() {
    crate::common::require_git();
    let harness = harness();
    harness.run_job("fixer", "t1");
    let root = harness.fixtures.get_temp_path().to_path_buf();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git").args(args).current_dir(&root).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "init"]);
    let wt = root.join("worktrees").join("TEST-1");
    git(&["worktree", "add", "-q", "-b", "agent/TEST-1", wt.to_str().unwrap()]);
    let run = || {
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(&root).args(["agent", "worktree", "run", "TEST-1", "--", "sh", "-c", "touch ran-here"]);
        let output = cmd.output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    harness.show("t1", "running", Some("r2"), 0, "Working.");
    let out = run();
    assert!(out.contains("Ran nothing: the T3 Code thread t1 of the job") && out.contains("still runs"), "{out}");
    assert!(!wt.join("ran-here").exists(), "a running thread's worktree is left alone");

    harness.show("t1", "completed", None, 1, "Which one?");
    let out = run();
    assert!(out.contains("waits for an answer"), "{out}");
    assert!(!wt.join("ran-here").exists(), "a waiting thread's worktree is left alone");

    harness.show("t1", "completed", None, 0, "Finished.");
    run();
    assert!(wt.join("ran-here").exists(), "a finished thread doesn't hold the worktree");
}

/// DEV-2229: a server left running from a done ticket's worktree isn't ended while T3 Code runs a thread on the ticket
/// or the thread waits for an answer.
#[test]
fn cleanup_ends_no_orphan_while_the_ticket_thread_runs_or_waits_for_an_answer() {
    crate::common::require_git();
    let harness = harness();
    harness.run_job("fixer", "t1");
    let root = harness.fixtures.get_temp_path().to_path_buf();
    let git = |args: &[&str]| crate::common::git::git(&root, args);
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "init"]);
    let wt = root.join("worktrees").join("TEST-1");
    git(&["worktree", "add", "-q", "-b", "agent/TEST-1", wt.to_str().unwrap()]);
    std::fs::write(root.join(".git/info/exclude"), "target\n").unwrap();
    std::fs::create_dir(wt.join("target")).unwrap();
    crate::common::copy_sleep(&wt.join("target/sleep"));
    let orphan = crate::common::Orphan::start(&wt.join("target/sleep"), &root);
    let task = harness.fixtures.tasks_root.join("TEST/1.yml");
    let mut done: serde_yaml_ng::Value = serde_yaml_ng::from_str(&std::fs::read_to_string(&task).unwrap()).unwrap();
    done["status"] = "Done".into();
    std::fs::write(&task, serde_yaml_ng::to_string(&done).unwrap()).unwrap();
    let cleanup = || {
        let output = crate::common::lotar_cmd().unwrap().current_dir(&root).args(["agent", "worktree", "cleanup"]).output().unwrap();
        String::from_utf8_lossy(&output.stderr).into_owned()
    };

    harness.show("t1", "running", Some("r2"), 0, "Working.");
    let err = cleanup();
    assert!(err.contains(&format!("process {}", orphan.pid)) && err.contains("the T3 Code thread t1") && err.contains("still runs"), "{err}");
    assert!(orphan.runs() && wt.exists());

    harness.show("t1", "completed", None, 1, "Which one?");
    let err = cleanup();
    assert!(err.contains("waits for an answer"), "{err}");
    assert!(orphan.runs() && wt.exists());

    harness.show("t1", "completed", None, 0, "Finished.");
    let err = cleanup();
    assert!(!orphan.runs() && !wt.exists(), "{err}");
}

/// DEV-584: a job paused on a usage limit queues its retry for after the reset. When T3 Code resumes the paused
/// job's own turn after that reset, the thread is taken over and the retry goes, so the work doesn't run twice.
#[test]
fn a_thread_t3_code_resumes_after_a_usage_limit_is_taken_over_instead_of_its_queued_retry() {
    let harness = harness();
    harness.run_job("fixer", "t1");
    let tasks_dir = harness.fixtures.tasks_root.clone();
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let request =
        lotar::api_types::AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "Fix it".into(), agent: Some("fixer".into()), ..Default::default() };
    AgentQueueService::enqueue(&tasks_dir, request).unwrap();
    let mut retry = AgentQueueService::list_pending(&tasks_dir).unwrap().remove(0);
    retry.not_before = Some("2099-01-01T00:00:00Z".into());
    AgentQueueService::requeue_first(&tasks_dir, &retry).unwrap();

    harness.list(&[("t1", "running")]);
    harness.show("t1", "running", Some("r2"), 0, "Working again after the reset.");
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    assert_eq!(harness.comments_with("lotar takes it over as the job"), 1, "{:?}", harness.task().comments);
    assert!(AgentQueueService::list_pending(&tasks_dir).unwrap().is_empty(), "the retry is dropped");
    let job = lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").expect("the thread is taken over");
    harness.show("t1", "completed", None, 0, "Finished.");
    harness.list(&[("t1", "completed")]);
    wait_for_end(&job.job_id);
    assert_eq!(harness.calls().matches("thread start").count(), 1, "the work ran once: {}", harness.calls());
}

/// What T3 Code adds to a thread when a task the agent left in the background ends, which starts a run.
fn background_task() -> serde_json::Value {
    serde_json::json!({"type": "notification", "source": {"kind": "background_task"}})
}

/// DEV-2222: a background task that ends while the job waits for the limit's reset starts a short run in its thread.
/// That run isn't the paused work: the retry stays as it is, and the job that follows the run doesn't complete.
#[test]
fn a_run_a_background_task_started_keeps_the_paused_jobs_retry() {
    let harness = harness();
    harness.run_job("fixer", "t1");
    harness.serve_t3();
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let retry = harness.queue_limit_retry("fixer", "2099-01-01T00:00:00Z");
    harness.run_starts_with("t1", &[background_task()]);

    let job = harness.runs_again("t1");
    assert_eq!(serde_json::to_value(harness.queued()).unwrap(), serde_json::json!([retry]), "the retry waits while the run goes on");
    assert_eq!(harness.comments_with("a background task"), 1, "{:?}", harness.task().comments);

    assert_eq!(harness.run_ends("t1", &job), "paused", "{}", harness.logs());
    assert_eq!(serde_json::to_value(harness.queued()).unwrap(), serde_json::json!([retry]), "the retry keeps its time and request");
    assert_eq!(harness.rule_runs(), 0, "no job_completed rule ran");
    assert_eq!(harness.calls().matches("thread send").count(), 0, "{}", harness.calls());
}

/// DEV-2222: a retry that comes due while the background task's run goes on waits for its end, then runs in the thread.
#[test]
fn a_due_retry_waits_for_the_run_a_background_task_started() {
    let harness = harness();
    harness.run_job("fixer", "t1");
    harness.serve_t3();
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    harness.queue_limit_retry("fixer", "2020-01-01T00:00:00Z");
    harness.run_starts_with("t1", &[background_task()]);
    let job = harness.runs_again("t1");

    let tasks_dir = harness.fixtures.tasks_root.clone();
    let queue = std::thread::spawn(move || AgentQueueService::run_worker(&tasks_dir).unwrap());
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(harness.calls().matches("thread send").count(), 0, "two runs would work on the ticket: {}", harness.calls());

    assert_eq!(harness.run_ends("t1", &job), "paused", "{}", harness.logs());
    wait_for("the retry's turn", || harness.calls().contains("thread send"));
    queue.join().unwrap();
    wait_for("the retry to end", || harness.rule_runs() > 0);
    assert_eq!(harness.rule_runs(), 1, "only the retry completed");
    assert_eq!(harness.calls().matches("thread send").count(), 1, "{}", harness.calls());
    assert_eq!(harness.calls().matches("thread start").count(), 1, "{}", harness.calls());
}

/// DEV-2222: a review that gives its verdict in the background task's run is done, so its retry goes.
#[test]
fn a_verdict_in_the_run_a_background_task_started_counts() {
    for given in [["comment", "TEST-1", "Review: passed"].as_slice(), &["task", "edit", "TEST-1", "--tag", "review-passed"]] {
        let harness = harness();
        harness.run_job("review", "t1");
        harness.serve_t3();
        let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        harness.queue_limit_retry("review", "2099-01-01T00:00:00Z");
        harness.run_starts_with("t1", &[background_task()]);
        let job = harness.runs_again("t1");

        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(harness.fixtures.get_temp_path()).env("T3CODE_THREAD_ID", "t1").args(given);
        cmd.assert().success();

        assert_eq!(harness.run_ends("t1", &job), "completed", "{given:?}: {}", harness.logs());
        assert_eq!(harness.task().tags, ["review-passed"], "{given:?}");
        assert!(harness.queued().is_empty(), "{given:?}: no second review starts");
    }
}

/// DEV-2241: the thread runs already while the job that takes it over is still in its start rules: a verdict given then
/// is the job's too.
#[test]
fn a_verdict_given_during_the_start_rules_of_the_job_that_takes_the_thread_over_counts() {
    let harness = harness();
    harness.run_job("review", "t1");
    harness.serve_t3();
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    harness.queue_limit_retry("review", "2099-01-01T00:00:00Z");
    harness.run_starts_with("t1", &[background_task()]);
    let (starting, hold) = (harness.dir.join("starting"), harness.dir.join("hold"));
    std::fs::write(&hold, "").unwrap();
    let rules = harness.fixtures.tasks_root.join("automation.yml");
    let mut text = std::fs::read_to_string(&rules).unwrap();
    text.push_str(&format!(
        "    - name: Any job starts\n      on:\n        job_started:\n          run: \"sh -c 'touch {}; while [ -f {} ]; do sleep 0.05; done'\"\n",
        starting.display(),
        hold.display()
    ));
    std::fs::write(rules, text).unwrap();
    let job = harness.runs_again("t1");
    wait_for("the start rules", || starting.exists());

    let mut cmd = crate::common::lotar_cmd().unwrap();
    cmd.current_dir(harness.fixtures.get_temp_path()).env("T3CODE_THREAD_ID", "t1").args(["comment", "TEST-1", "Review: passed"]);
    let commented = cmd.output().unwrap();
    std::fs::remove_file(&hold).unwrap();
    assert!(commented.status.success(), "{commented:?}");

    assert_eq!(harness.run_ends("t1", &job), "completed", "{}", harness.logs());
    assert_eq!(harness.task().tags, ["review-passed"]);
    assert!(harness.queued().is_empty(), "no second review starts");
}

/// DEV-2222: a person's message, also one written into the background task's run, and a turn T3 Code resumes itself
/// take the retry's place, as without a background task.
#[test]
fn a_run_a_person_or_t3_code_itself_started_replaces_the_retry() {
    let message = serde_json::json!({"type": "user_message"});
    let resumed = serde_json::json!({"type": "notification", "source": {"kind": "system"}});
    for (what, items) in
        [("a message", vec![message.clone()]), ("a resumed turn", vec![resumed]), ("a message in the task's run", vec![background_task(), message])]
    {
        let harness = harness();
        harness.run_job("fixer", "t1");
        harness.serve_t3();
        let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        harness.queue_limit_retry("fixer", "2099-01-01T00:00:00Z");
        harness.run_starts_with("t1", &items);
        let job = harness.runs_again("t1");
        assert!(harness.queued().is_empty(), "{what}: the thread's run replaces the retry");
        assert_eq!(harness.run_ends("t1", &job), "completed", "{what}: {}", harness.logs());
        wait_for("the job_completed rule", || harness.rule_runs() > 0);
    }
}

/// DEV-2222: a person who writes while lotar already follows the background task's run takes the work up as well. Only the
/// retry goes: another job queued for the ticket stays.
#[test]
fn a_message_during_the_run_a_background_task_started_replaces_the_retry() {
    let harness = harness();
    harness.run_job("fixer", "t1");
    harness.serve_t3();
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    harness.queue_limit_retry("fixer", "2099-01-01T00:00:00Z");
    harness.run_starts_with("t1", &[background_task()]);
    let job = harness.runs_again("t1");
    assert_eq!(harness.queued().len(), 1);
    let other =
        lotar::api_types::AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "Look".into(), agent: Some("other".into()), ..Default::default() };
    AgentQueueService::enqueue(&harness.fixtures.tasks_root, other).unwrap();

    harness.run_starts_with("t1", &[background_task(), serde_json::json!({"type": "user_message"})]);
    assert_eq!(harness.run_ends("t1", &job), "completed", "{}", harness.logs());
    let left: Vec<_> = harness.queued().into_iter().map(|entry| entry.agent).collect();
    assert_eq!(left, ["other"], "only the retry is dropped");
    wait_for("the job_completed rule", || harness.rule_runs() > 0);
}

/// A retry the owner or a rule queued (no `not_before`) still waits for the thread (DEV-600).
#[test]
fn a_thread_t3_code_resumes_is_left_to_a_queued_job_that_is_no_usage_limit_retry() {
    let harness = harness();
    harness.run_job("fixer", "t1");
    let tasks_dir = harness.fixtures.tasks_root.clone();
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let request =
        lotar::api_types::AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "Fix it".into(), agent: Some("fixer".into()), ..Default::default() };
    AgentQueueService::enqueue(&tasks_dir, request).unwrap();

    harness.list(&[("t1", "running")]);
    harness.show("t1", "running", Some("r2"), 0, "Working.");
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    assert!(lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_none(), "no job takes it over");
    assert_eq!(AgentQueueService::list_pending(&tasks_dir).unwrap().len(), 1, "the queued job stays");
}

/// DEV-836: with a queued job, the newest resumed thread is left for the job to wait on and the others are stopped.
#[test]
fn a_queued_job_waits_for_the_newest_resumed_thread_and_the_others_are_stopped() {
    let harness = harness();
    harness.run_job("other", "t1");
    harness.run_job("fixer", "t2");
    harness.serve_t3();
    let tasks_dir = harness.fixtures.tasks_root.clone();
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let request =
        lotar::api_types::AgentJobCreateRequest { ticket_id: "TEST-1".into(), prompt: "Fix it".into(), agent: Some("fixer".into()), ..Default::default() };
    AgentQueueService::enqueue(&tasks_dir, request).unwrap();

    harness.list(&[("t1", "running"), ("t2", "running")]);
    harness.show("t1", "running", Some("r2"), 0, "Working.");
    harness.show("t2", "running", Some("r2"), 0, "Working.");
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    assert_eq!(harness.commands(), ["thread.stop t1"], "only the older thread is stopped");
    let stopped = harness.task().comments.into_iter().find(|comment| comment.text.contains("lotar stopped it")).expect("a comment on the stopped thread");
    assert!(
        stopped.text.contains(&link("t1")) && stopped.text.contains(&format!("the thread {} that the ticket's queued job waits for", link("t2"))),
        "{}",
        stopped.text
    );
    assert!(lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_none(), "no job takes it over");
    assert_eq!(AgentQueueService::list_pending(&tasks_dir).unwrap().len(), 1, "the queued job stays");
}

/// DEV-836: at a usage limit's reset T3 Code resumes every limited thread of the ticket; lotar takes over the newest
/// and stops the others, which share its worktree.
#[test]
fn lotar_stops_a_second_running_thread_of_the_ticket() {
    let harness = harness();
    harness.run_job("other", "t1");
    harness.run_job("fixer", "t2");
    harness.serve_t3();

    harness.list(&[("t1", "running"), ("t2", "running")]);
    harness.show("t1", "running", Some("r2"), 0, "Working.");
    harness.show("t2", "running", Some("r2"), 0, "Working.");
    let tasks_dir = harness.fixtures.tasks_root.clone();
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    assert_eq!(harness.commands(), ["thread.stop t1"]);
    let stopped = harness.task().comments.into_iter().find(|comment| comment.text.contains("lotar stopped it")).expect("a comment on the stopped thread");
    assert!(stopped.text.contains(&link("t1")) && stopped.text.contains(&link("t2")), "{}", stopped.text);
    assert_eq!(harness.comments_with("stop it in T3 Code"), 0);

    let job = lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").expect("the newest thread is taken over");
    harness.show("t2", "completed", None, 0, "Finished.");
    wait_for_end(&job.job_id);
}

/// DEV-836: a blocked ticket (DEV-1482: in one of `issue.blocked_states`, here OnHold) waits for another one, so lotar takes none of its threads over and stops them all.
#[test]
fn every_thread_of_a_blocked_ticket_is_stopped_and_none_is_taken_over() {
    let harness = harness();
    harness.run_job("other", "t1");
    harness.run_job("fixer", "t2");
    let patch = lotar::api_types::TaskUpdate { status: Some("OnHold".to_string()), ..Default::default() };
    TaskService::update(&mut harness.fixtures.create_storage(), "TEST-1", patch).unwrap();
    harness.serve_t3();

    harness.list(&[("t1", "running"), ("t2", "running")]);
    harness.show("t1", "running", Some("r2"), 0, "Working.");
    harness.show("t2", "running", Some("r2"), 0, "Working.");
    let tasks_dir = harness.fixtures.tasks_root.clone();
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    assert!(lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_none(), "no job takes a thread over");
    let mut commands = harness.commands();
    commands.sort();
    assert_eq!(commands, ["thread.stop t1", "thread.stop t2"]);
    assert_eq!(harness.comments_with("while TEST-1 is OnHold. lotar stopped it"), 2, "{:?}", harness.task().comments);
    assert_eq!(harness.task().status.as_str(), "OnHold");
}

/// DEV-836: a job's retry runs in a new thread; T3 Code would still resume the limited job's failed thread at the
/// limit's reset, so the new job settles it. DEV-876: it settles every earlier thread whose run ended, whatever its
/// outcome, and leaves one whose run still goes to the look.
#[test]
fn a_new_job_settles_the_ended_threads_of_the_earlier_jobs_on_the_ticket() {
    let harness = harness();
    for thread in ["t1", "t2", "t3", "t4"] {
        harness.run_job("fixer", thread);
    }
    harness.serve_t3();
    harness.list(&[("t1", "failed"), ("t2", "completed"), ("t3", "interrupted"), ("t4", "running")]);

    harness.run_job("fixer", "t5");

    let settled: Vec<String> = harness.commands().into_iter().filter(|command| command.starts_with("thread.settle ")).collect();
    assert_eq!(settled, ["thread.settle t1", "thread.settle t2", "thread.settle t3"], "the ended threads, oldest first; t4 still runs");
    let logs = harness.fixtures.tasks_root.join("@agent-logs");
    let logs: String = std::fs::read_dir(&logs)
        .unwrap()
        .flatten()
        .filter(|entry| is_job_log(&entry.path()))
        .map(|entry| std::fs::read_to_string(entry.path()).unwrap_or_default())
        .collect();
    for (thread, status) in [("t1", "failed"), ("t2", "completed"), ("t3", "interrupted")] {
        let noted = logs
            .lines()
            .any(|line| line.contains(&format!("Settled the T3 Code thread {} of the earlier job ", link(thread))) && line.contains(&format!("({status})")));
        assert!(noted, "the new job's log says it settled {thread}: {logs}");
    }
}

/// DEV-969: a job's end work waits on T3 Code, here to settle the job's thread. A call that never answers is given up
/// on at its limit: the job's saved log says so and ends with the end work's line.
#[test]
fn a_hung_t3_code_call_ends_the_end_work_with_lines_in_the_job_log() {
    let harness = harness();
    let _limits = harness.hang(&["t1"]);

    let started = Instant::now();
    harness.run_job("fixer", "t1");

    assert!(started.elapsed() < Duration::from_secs(15), "the end work gave up long before `t3 thread show` ends: {:?}", started.elapsed());
    let logs = harness.logs();
    assert!(logs.contains("The T3 Code thread was not settled: T3 Code did not answer within 500 ms"), "{logs}");
    let messages: Vec<String> = logs
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|event| event["message"].as_str().map(str::to_string))
        .collect();
    let last = messages.last().expect("the job logged messages");
    assert!(last.starts_with("The job's end work took ") && last.contains("settling its T3 Code thread "), "{messages:?}");
}

/// DEV-969: settling the threads earlier jobs kept active stops at its budget as a job ends, so threads whose calls
/// hang don't add up; the next look settles the rest.
#[test]
fn settling_kept_threads_as_a_job_ends_stops_at_its_budget() {
    let harness = harness();
    for thread in ["t1", "t2", "t3"] {
        harness.run_job("fixer", thread);
    }
    harness.list(&[("t1", "completed"), ("t2", "completed"), ("t3", "completed")]);
    let _limits = harness.hang(&["t1", "t2", "t3"]);

    let started = Instant::now();
    harness.run_job("fixer", "t4");

    assert!(started.elapsed() < Duration::from_secs(15), "the end work gave up long before `t3 thread show` ends: {:?}", started.elapsed());
    let logs = harness.logs();
    let given_up: Vec<&str> = logs.lines().filter(|line| line.contains("was not settled: T3 Code did not answer within")).collect();
    assert!(given_up.len() <= 1, "the budget is spent on the first thread at most: {given_up:?}");
    assert!(!logs.contains(&format!("{} was not settled", link("t3"))), "{logs}");
}

/// Start a CLI job of `fixer` on TEST-1 in the thread `thread`, cancel it from another process while its turn runs,
/// and return the `thread.stop` commands T3 Code's server got.
fn cancel_a_job_in(harness: &Harness, thread: &str) -> Vec<String> {
    let tasks_dir = harness.fixtures.tasks_root.clone();
    std::fs::write(harness.dir.join("thread-id"), thread).unwrap();
    // A new thread, or a send to the profile's continued one.
    let turns = || harness.calls().matches("thread start").count() + harness.calls().matches("thread send").count();
    let starts = turns();
    // The job's turn runs until the cancel.
    harness.show(thread, "running", Some("r3"), 0, "Working.");
    std::fs::rename(harness.dir.join(format!("show-{thread}.json")), harness.dir.join(format!("turn-{thread}.json"))).unwrap();
    let mut runner = std::process::Command::new(crate::common::lotar_bin())
        .current_dir(harness.fixtures.get_temp_path())
        .env_remove("RUST_TEST_THREADS")
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .args(["agent", "run", "TEST-1", "Go on", "--agent", "fixer", "--wait"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut job = None;
    wait_for("the job's thread", || {
        job = lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").map(|job| job.job_id);
        turns() == starts + 1
    });
    let job = job.expect("the job runs");
    // T3 Code's server, which takes the stop.
    harness.serve_t3();
    let mut cancel = crate::common::lotar_cmd().unwrap();
    cancel.current_dir(harness.fixtures.get_temp_path()).args(["agent", "cancel", &job]).assert().success();
    wait_for("the job's end", || runner.try_wait().unwrap().is_some());
    harness.commands().into_iter().filter(|command| command.starts_with("thread.stop ")).collect()
}

/// DEV-899: harnessmux can't interrupt a T3 Code thread, so a cancelled job's run went on, and its log named no
/// thread: the look took the thread over as the job's before it, which had ended on the same thread.
#[test]
fn a_cancelled_job_stops_its_thread_and_no_takeover_follows() {
    let harness = harness();
    harness.run_job("fixer", "t1");
    let stops = cancel_a_job_in(&harness, "t1");
    assert_eq!(stops, ["thread.stop t1"], "the cancel stops the thread's run");

    // T3 Code still runs the thread.
    harness.list(&[("t1", "running")]);
    harness.show("t1", "running", Some("r3"), 0, "Working.");
    AgentJobService::adopt_resumed_t3_threads(&harness.fixtures.tasks_root);
    assert!(lotar::services::agent_active_jobs::for_ticket(&harness.fixtures.tasks_root, "TEST-1").is_none(), "no job takes the thread over");
    assert_eq!(harness.comments_with("lotar takes it over"), 0, "{:?}", harness.task().comments);
}

/// DEV-899: the ticket's newest job was cancelled in its own thread t2; T3 Code then runs t1 of the job before it
/// again (a restart resumed it). The cancel stopped the ticket's work, so no job takes t1 over.
#[test]
fn a_cancelled_newest_job_keeps_an_earlier_thread_from_a_takeover() {
    let harness = harness();
    // Another profile's session keeps t1, which a takeover would resume.
    harness.run_job("other", "t1");
    let stops = cancel_a_job_in(&harness, "t2");
    assert_eq!(stops, ["thread.stop t2"], "the cancel stops its own thread's run");

    harness.list(&[("t1", "running")]);
    harness.show("t1", "running", Some("r3"), 0, "Working.");
    AgentJobService::adopt_resumed_t3_threads(&harness.fixtures.tasks_root);
    assert!(lotar::services::agent_active_jobs::for_ticket(&harness.fixtures.tasks_root, "TEST-1").is_none(), "no job takes t1 over");
    assert_eq!(harness.comments_with("T3 Code runs the thread"), 0, "{:?}", harness.task().comments);
}

impl Harness {
    fn assign(&self, assignee: &str) {
        let patch = lotar::api_types::TaskUpdate { assignee: Some(assignee.into()), ..Default::default() };
        TaskService::update(&mut self.fixtures.create_storage(), "TEST-1", patch).unwrap();
    }

    /// Record the ticket's jobs as ended waiting for an answer: the job handed the ticket back (exit code 2).
    fn jobs_waited_for_an_answer(&self) {
        let logs = self.fixtures.tasks_root.join("@agent-logs");
        for entry in std::fs::read_dir(&logs).unwrap().flatten().filter(|entry| is_job_log(&entry.path())) {
            let log = std::fs::read_to_string(entry.path()).unwrap();
            let changed = log.replace("\"status\":\"completed\"", "\"status\":\"failed\"").replace("\"exit_code\":0", "\"exit_code\":2");
            assert_ne!(log, changed, "the log has an end status");
            std::fs::write(entry.path(), changed).unwrap();
        }
    }
}

/// DEV-899: the ticket went to a person; T3 Code runs a thread of an earlier job again (a restart resumed it). The
/// person has the ticket now (owner 2026-12-03), so no job takes the thread over.
#[test]
fn a_ticket_assigned_to_a_person_keeps_its_assignee_and_no_thread_is_taken_over() {
    let harness = harness();
    harness.run_job("fixer", "t1");
    harness.assign("mallox");
    let comments = harness.task().comments.len();

    harness.list(&[("t1", "running")]);
    harness.show("t1", "running", Some("r2"), 0, "Working.");
    let tasks_dir = harness.fixtures.tasks_root.clone();
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    assert!(lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").is_none(), "no job takes the thread over");
    assert_eq!(harness.task().assignee.as_deref(), Some("mallox"));
    assert_eq!(harness.task().comments.len(), comments, "{:?}", harness.task().comments);
}

/// DEV-899: the job handed the ticket back to its reporter to wait for an answer in its thread; the answer there
/// starts a new turn, which a job takes over, so its outcome reaches the ticket (owner 2026-12-03: "Only a thread
/// whose job handed the ticket back for an answer").
#[test]
fn an_answered_thread_on_a_ticket_assigned_to_a_person_is_taken_over() {
    let harness = harness();
    harness.run_job("fixer", "t1");
    harness.jobs_waited_for_an_answer();
    harness.assign("owner");

    harness.list(&[("t1", "running")]);
    harness.show("t1", "running", Some("r2"), 0, "Working.");
    let tasks_dir = harness.fixtures.tasks_root.clone();
    AgentJobService::adopt_resumed_t3_threads(&tasks_dir);

    assert_eq!(harness.task().assignee.as_deref(), Some("@fixer"), "the ticket goes back to the job's profile");
    let job = lotar::services::agent_active_jobs::for_ticket(&tasks_dir, "TEST-1").expect("a job takes the answered thread over");
    harness.show("t1", "completed", None, 0, "Finished.");
    harness.list(&[("t1", "completed")]);
    wait_for_end(&job.job_id);
}
