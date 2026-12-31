//! DEV-2454: a rule's `run` command that can't start says what is missing:
//! the program or the folder, waited for or not.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use lotar::api_types::{AgentJobCreateRequest, TaskCreate, TaskUpdate};
use lotar::services::agent_job_service::AgentJobService;
use lotar::services::task_service::TaskService;
use std::time::{Duration, Instant};

const AGENTS: &str = "default:\n  project: RSF\nissue:\n  states: [Todo, Done]\nagents:\n  fix:\n    runner: command\n    command: 'true'\n";

fn ticket(fixtures: &TestFixtures, rules: &str) -> String {
    fixtures.create_config_in_dir(&fixtures.tasks_root, AGENTS);
    std::fs::write(fixtures.tasks_root.join("automation.yml"), format!("automation:\n  rules:\n{rules}")).unwrap();
    let new = TaskCreate { title: "Start failure".into(), project: Some("RSF".into()), ..Default::default() };
    TaskService::create(&mut fixtures.create_storage(), new).unwrap().id
}

fn rule(name: &str, event: &str, run: &str) -> String {
    format!("    - {{ name: {name}, on: {{ {event}: {{ run: {{ {run} }} }} }} }}\n")
}

#[test]
fn a_run_that_cannot_start_names_the_program_or_the_folder() {
    let fixtures = TestFixtures::new();
    let root = fixtures.tasks_root.parent().unwrap().to_path_buf();
    let plain = root.join("not-executable");
    std::fs::write(&plain, "#!/bin/sh\n").unwrap();
    let plain = plain.display().to_string();
    let marker = root.join("ran");
    let mut rules = String::new();
    for (suffix, wait) in [("", "true"), ("-async", "false")] {
        rules += &rule(&format!("prog{suffix}"), "updated", &format!("command: nosuchprog, ignore_failure: true, wait: {wait}"));
        rules += &rule(&format!("dir{suffix}"), "updated", &format!("command: echo, cwd: nosuchdir, wait: {wait}"));
        rules += &rule(&format!("noexec{suffix}"), "updated", &format!("command: '{plain}', wait: {wait}"));
    }
    rules += &rule("after", "updated", &format!("command: touch, args: ['{}']", marker.display()));
    let id = ticket(&fixtures, &rules);

    let events = lotar::api_events::subscribe();
    let done = TaskUpdate { status: Some("Done".into()), ..Default::default() };
    let updated = TaskService::update(&mut fixtures.create_storage(), &id, done).unwrap();
    assert_eq!(updated.status.as_str(), "Done", "the change is kept");
    assert!(marker.exists(), "the rule after them ran");

    let failures: Vec<_> = events.try_iter().filter(|event| event.kind == "automation_failed" && event.data["id"] == id.as_str()).collect();
    let message = |name: &str| {
        let failure = failures.iter().find(|event| event.data["rule"] == name).unwrap_or_else(|| panic!("no failure of '{name}': {failures:?}"));
        failure.data["message"].as_str().unwrap().to_string()
    };
    for suffix in ["", "-async"] {
        let prog = message(&format!("prog{suffix}"));
        assert!(prog.contains("could not start `nosuchprog` in ") && prog.ends_with(": `nosuchprog` is not on this lotar's PATH"), "{prog}");
        let dir = message(&format!("dir{suffix}"));
        assert!(dir.ends_with(&format!("could not start `echo` in {}: the folder doesn't exist", root.join("nosuchdir").display())), "{dir}");
        let noexec = message(&format!("noexec{suffix}"));
        assert!(noexec.contains(&format!("could not start `{plain}` in ")) && noexec.ends_with(": Permission denied (os error 13)"), "{noexec}");
    }
}

#[test]
fn a_jobs_log_names_what_its_rules_could_not_start() {
    let fixtures = TestFixtures::new();
    let rules = rule("prog", "job_started", "command: nosuchprog") + &rule("dir", "job_completed", "command: echo, cwd: nosuchdir, wait: false");
    let id = ticket(&fixtures, &rules);
    let request = AgentJobCreateRequest { ticket_id: id, prompt: "go".into(), agent: Some("fix".into()), ..Default::default() };
    let job = AgentJobService::start_job_with_tasks_dir(request, &fixtures.tasks_root).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let log = loop {
        let log = AgentJobService::events_for(&job.id).into_iter().filter_map(|event| event.message).collect::<Vec<_>>().join("\n");
        if log.contains("nosuchdir") || Instant::now() > deadline {
            break log;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(log.lines().any(|line| line.ends_with(": `nosuchprog` is not on this lotar's PATH")), "{log}");
    assert!(log.contains("nosuchdir: the folder doesn't exist"), "{log}");
}
