//! DEV-2307: an event's agent jobs start once all its rules ran, with the
//! provider and model the ticket has then.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::queue_lotar;
use lotar::services::agent_queue_service::{AgentQueueEntry, AgentQueueService};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PICK: &str = "    - name: Pick
      on:
        EVENT:
          set:
            custom_fields: { provider: claudeAgent, model: opus }
";
const START: &str = "    - name: Start
      on:
        EVENT:
          set: { assignee: '@fix' }
          agent:
            provider: '${{ticket.field:provider}}'
            model: '${{ticket.field:model}}'
";

fn command(root: &Path, args: &[&str]) -> Command {
    let mut cmd = queue_lotar(root, root.join("queue"));
    for name in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT"] {
        cmd.env_remove(name);
    }
    cmd.env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1").env("LOTAR_TRUST_ALL", "1").args(args);
    cmd
}

fn lotar(root: &Path, args: &[&str]) -> String {
    let out = command(root, args).output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{args:?}: {said}");
    said
}

/// A workspace whose rules are `rules`; its agents run nothing.
fn workspace(rules: &str) -> (TestFixtures, PathBuf) {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        "default:\n  project: TEST\ncustom_fields: [provider, model]\nagents:\n  fix:\n    runner: command\n    command: 'true'\n  review:\n    runner: command\n    command: 'true'\n",
    )
    .unwrap();
    std::fs::write(fixtures.tasks_root.join("automation.yml"), format!("automation:\n  rules:\n{rules}")).unwrap();
    (fixtures, root)
}

fn queued(root: &Path) -> Vec<AgentQueueEntry> {
    // SAFETY: nextest runs each test in a process of its own.
    unsafe { std::env::set_var("LOTAR_AGENT_QUEUE_DIR", root.join("queue")) };
    AgentQueueService::list_pending(&root.join(".tasks")).unwrap()
}

/// The agent, provider and model of each queued job.
fn settings(root: &Path) -> Vec<(String, Option<String>, Option<String>)> {
    queued(root).into_iter().map(|entry| (entry.agent, entry.provider, entry.model)).collect()
}

fn picked(agent: &str) -> Vec<(String, Option<String>, Option<String>)> {
    vec![(agent.to_string(), Some("claudeAgent".to_string()), Some("opus".to_string()))]
}

#[test]
fn a_rules_job_takes_the_fields_another_rule_of_the_event_set() {
    for event in ["created", "updated"] {
        // The start may come first: the job waits for every rule.
        for rules in [format!("{PICK}{START}"), format!("{START}{PICK}")] {
            let (_fixtures, root) = workspace(&rules.replace("EVENT", event));
            lotar(&root, &["add", "work"]);
            if event == "updated" {
                assert!(queued(&root).is_empty());
                lotar(&root, &["priority", "TEST-1", "High"]);
            }
            assert_eq!(settings(&root), picked("fix"), "{rules}");
        }
    }
}

#[test]
fn an_assignments_job_takes_the_fields_the_rules_set() {
    // The start rule fires on another event: it only gives the settings.
    let (_fixtures, root) = workspace(&format!("{}{}", PICK.replace("EVENT", "created"), START.replace("EVENT", "unblocked")));
    lotar(&root, &["add", "work", "--assignee", "@fix"]);
    assert_eq!(settings(&root), picked("fix"));

    let (_fixtures, root) = workspace(&format!("{}{}", PICK.replace("EVENT", "assigned"), START.replace("EVENT", "unblocked")));
    lotar(&root, &["add", "work"]);
    lotar(&root, &["assignee", "TEST-1", "@fix"]);
    assert_eq!(settings(&root), picked("fix"));
}

#[test]
fn a_manual_run_and_tell_agent_take_the_fields_too() {
    let (_fixtures, root) = workspace(&format!("{PICK}{START}").replace("EVENT", "manual"));
    lotar(&root, &["add", "work"]);
    lotar(&root, &["automation", "run"]);
    assert_eq!(settings(&root), picked("fix"));

    let tell = START.replace("set: { assignee: '@fix' }", "tell_agent: { message: 'Go on with ${{comment.text}}', agent: fix }");
    let (_fixtures, root) = workspace(&format!("{tell}{PICK}").replace("EVENT", "commented"));
    lotar(&root, &["add", "work"]);
    lotar(&root, &["comment", "TEST-1", "the header"]);
    assert_eq!(settings(&root), picked("fix"));
    assert_eq!(queued(&root)[0].prompt, "Go on with the header");
}

/// A `command` job takes no message: the follow-up queued behind it waits for the rules too.
#[test]
fn a_follow_up_to_a_running_job_takes_the_fields_too() {
    let tell = START.replace("set: { assignee: '@fix' }", "tell_agent: { message: 'Go on' }");
    let (fixtures, root) = workspace(&format!("{tell}{PICK}").replace("EVENT", "commented"));
    let go = root.join("GO");
    let config = fixtures.tasks_root.join("config.yml");
    let text = std::fs::read_to_string(&config).unwrap();
    // Ends by itself after three minutes, should the test fail before `go`.
    let wait = format!("command: sh\n    args: ['-c', 'i=0; while [ ! -e \"{}\" ] && [ $i -lt 1800 ]; do sleep 0.1; i=$((i+1)); done']", go.display());
    std::fs::write(&config, text.replacen("command: 'true'", &wait, 1)).unwrap();
    lotar(&root, &["add", "work"]);
    // Not from a second thread: on macOS a process started while another
    // thread starts one can inherit that one's output pipe, whose reader then
    // waits for this job.
    let mut job = command(&root, &["agent", "run", "TEST-1", "go", "--agent", "fix", "--wait"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !lotar(&root, &["--format", "json", "agent", "list-running"]).contains("TEST-1") {
        assert!(Instant::now() < deadline, "the job didn't start");
        std::thread::sleep(Duration::from_millis(100));
    }
    lotar(&root, &["comment", "TEST-1", "more"]);
    let got = settings(&root);
    std::fs::write(&go, "").unwrap();
    assert!(job.wait().unwrap().success());
    assert_eq!(got, picked("fix"));
}

#[test]
fn a_job_ends_next_job_takes_the_fields_the_end_rules_set() {
    let start = START.replace("@fix", "@review");
    let (_fixtures, root) = workspace(&format!("{start}{PICK}").replace("EVENT", "job_completed"));
    lotar(&root, &["add", "work"]);
    lotar(&root, &["agent", "run", "TEST-1", "go", "--agent", "fix", "--wait"]);
    assert_eq!(settings(&root), picked("review"));
}

/// What isn't the ticket's is the event's: the comment, the ticket before.
#[test]
fn the_events_own_values_stay_and_an_empty_one_is_not_set() {
    let start = START.replace("${{ticket.field:provider}}", "${{previous.field:provider}}").replace("${{ticket.field:model}}", "${{ticket.field:none}}");
    let (_fixtures, root) = workspace(&format!("{PICK}{start}").replace("EVENT", "updated"));
    lotar(&root, &["add", "work", "--field", "provider=codex"]);
    lotar(&root, &["priority", "TEST-1", "High"]);
    assert_eq!(settings(&root), [("fix".to_string(), Some("codex".to_string()), None)]);
}

#[test]
fn a_ticket_a_later_rule_took_from_the_agent_starts_only_the_last_one() {
    let review = START.replace("@fix", "@review").replace("name: Start", "name: Review");
    let (_fixtures, root) = workspace(&format!("{START}{review}{PICK}").replace("EVENT", "created"));
    lotar(&root, &["add", "work"]);
    assert_eq!(settings(&root), picked("review"));
    let noted = lotar::services::ticket_event_log::load(&root.join(".tasks"), "TEST-1").pop().map(|event| event.text);
    assert_eq!(noted.as_deref(), Some("No @fix job: TEST-1 is assigned to @review since the event's other rules ran."));

    let clear = "    - name: Clear\n      on:\n        created:\n          set: { assignee: '' }\n";
    let (_fixtures, root) = workspace(&format!("{}{clear}", START.replace("EVENT", "created")));
    lotar(&root, &["add", "work"]);
    assert_eq!(settings(&root), []);
}

#[test]
fn a_failed_rule_holds_no_job_back() {
    for event in ["created", "job_completed"] {
        let broken = format!("    - name: Broken\n      on:\n        {event}:\n          run: {{ command: 'false' }}\n");
        let start = START.replace("@fix", "@review");
        let (_fixtures, root) = workspace(&format!("{}{broken}", format!("{PICK}{start}").replace("EVENT", event)));
        lotar(&root, &["add", "work"]);
        if event == "job_completed" {
            lotar(&root, &["agent", "run", "TEST-1", "go", "--agent", "fix", "--wait"]);
        }
        assert_eq!(settings(&root), picked("review"), "{event}");
    }
}

#[test]
fn simulate_shows_the_settings_the_job_gets() {
    let (_fixtures, root) = workspace(&format!("{START}{PICK}").replace("EVENT", "updated"));
    lotar(&root, &["add", "work"]);
    let shown = lotar(&root, &["automation", "simulate", "--ticket", "TEST-1", "--event", "updated"]);
    assert!(shown.contains("model opus, provider claudeAgent"), "{shown}");
}
