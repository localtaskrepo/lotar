//! DEV-881: `GET /api/status` lists this instance's running jobs, its agent
//! queue (held while memory is short) and the tickets that wait for someone,
//! each with an absolute link into this instance's UI.

use crate::common;
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::services::agent_active_jobs::{self, ActiveJob};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write;

fn status(api: &ApiServer) -> Value {
    let headers = HashMap::from([("host".to_string(), "127.0.0.1:4242".to_string())]);
    let resp = api.handle_request(&HttpRequest { method: "GET".into(), path: "/api/status".into(), query: HashMap::new(), headers, body: Vec::new() });
    assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
    serde_json::from_slice::<Value>(&resp.body).unwrap()["data"].clone()
}

#[test]
fn the_status_feed_shows_running_jobs_a_held_queue_and_who_a_ticket_waits_on() {
    let fixtures = common::TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    let queue_dir = root.join("queue");
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        "default:\n  project: TEST\nissue:\n  states: [Todo, InProgress, NeedsAnswer, OnHold, Done]\n  waiting_states: [NeedsAnswer]\n  blocked_states: [OnHold]\nui:\n  name: Scenario\nagent:\n  memory_gate:\n    enabled: true\nagents:\n  quick:\n    runner: command\n    command: 'true'\n",
    )
    .unwrap();
    let cmd = || {
        let mut cmd = common::cargo_bin_silent();
        cmd.current_dir(&root).env("LOTAR_AGENT_QUEUE_DIR", &queue_dir).env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
        cmd
    };
    let run = |args: &[&str]| {
        let out = cmd().args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    };
    for title in ["queued one", "needs the owner", "running one", "blocked later"] {
        run(&["add", title]);
    }
    run(&["agent", "run", "TEST-1", "go", "--agent", "quick"]);
    run(&["status", "TEST-2", "NeedsAnswer"]);
    run(&["assignee", "TEST-2", "mallox"]);
    // Two different questions: an identical open one posts nothing (DEV-949).
    for question in ["Proceed?", "Proceed now?"] {
        run(&["comment", "TEST-3", "--question", question, "--option", "yes: Yes", "--option", "no: No", "--recommend", "yes"]);
    }
    run(&["comment", "TEST-3", "--answer", "yes"]);
    run(&["comment", "TEST-3", "Plain comment"]);

    let now = jiff::Timestamp::now();
    let ago = |minutes| (now - jiff::SignedDuration::from_mins(minutes)).to_string();
    let logs = fixtures.tasks_root.join("@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    let log = |name: &str, created, finished, state, cost| {
        let id = format!("job-{name}");
        let header = json!({"type": "header", "job_id": id, "ticket_id": "TEST-3", "runner": "command", "agent_profile": "quick", "created_at": ago(created)});
        let end = json!({"type": "status", "status": state, "at": ago(finished), "usage": {"cost_usd": cost}, "summary": "private summary"});
        std::fs::write(logs.join(format!("{id}.jsonl")), format!("{header}\ninvalid line\n{end}\n")).unwrap();
    };
    log("old", 1600, 1500, "failed", 90.0);
    log("spanning", 1600, 10, "failed", 0.5);
    log("finished", 95, 5, "completed", 0.25);
    log("cancelled", 15, 2, "cancelled", 0.0);
    log("paused", 80, 60, "paused", 90.0);
    log("future", -20, -21, "failed", 90.0);
    // A restored log keeps an old file date; its recorded dates count.
    let line = |value: &Value| format!("{value}\n");
    let restored = logs.join("job-restored.jsonl");
    let header =
        json!({"type": "header", "job_id": "job-restored", "ticket_id": "TEST-4", "runner": "command", "agent_profile": "slow", "created_at": ago(30)});
    let done = json!({"type": "status", "status": "completed", "at": ago(5), "usage": {"cost_usd": 0.25}});
    std::fs::write(&restored, line(&header) + &line(&done)).unwrap();
    let two_days_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(48 * 3600);
    std::fs::File::options().write(true).open(&restored).unwrap().set_modified(two_days_ago).unwrap();
    // A malformed creation date leaves the saved job out.
    let header =
        json!({"type": "header", "job_id": "job-undated", "ticket_id": "TEST-4", "runner": "command", "agent_profile": "slow", "created_at": "not a date"});
    std::fs::write(logs.join("job-undated.jsonl"), line(&header) + &line(&done)).unwrap();
    // A queued run counts from its queue time, as its live record does.
    let header = json!({"type": "header", "job_id": "job-queued", "ticket_id": "TEST-4", "runner": "command", "agent_profile": "queued", "created_at": ago(5), "queued_at": ago(25 * 60)});
    std::fs::write(logs.join("job-queued.jsonl"), line(&header) + &line(&done)).unwrap();
    // A log that LoTaR replaces later (by renaming a rewritten copy over it).
    let swapped = logs.join("job-swapped.jsonl");
    let header = json!({"type": "header", "job_id": "job-swapped", "ticket_id": "TEST-4", "runner": "command", "agent_profile": "swap", "created_at": ago(20)});
    let cancelled = json!({"type": "status", "status": "cancelled", "at": ago(4), "usage": {"cost_usd": 0.25}});
    std::fs::write(&swapped, line(&header) + &line(&cancelled)).unwrap();

    let home_config = root.join(".lotar");
    std::fs::write(
        &home_config,
        "agent:\n  hosts:\n    remote:\n      ssh: remote\n      t3_environment: remote\n      hours: '00:00-24:00'\n      timezone: UTC\n    sleeper:\n      ssh: sleeper\n      t3_environment: sleeper\n      wake: wake-sleeper\n    unset:\n      ssh: unset\n      t3_environment: unset\n      wake: ' '\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&home_config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let _home = [
        EnvVarGuard::set("HOME", &root.to_string_lossy()),
        EnvVarGuard::set("USERPROFILE", &root.to_string_lossy()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "0"),
        EnvVarGuard::clear("LOTAR_TEST_MODE"),
        EnvVarGuard::clear("RUST_TEST_THREADS"),
    ];
    let tasks_dir = fixtures.tasks_root.canonicalize().unwrap();
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &queue_dir.to_string_lossy());
    // Memory is short: the queue starts no job.
    let _memory = EnvVarGuard::set("LOTAR_MEMORY_READING", "pressure=warn,swap=9.4/10");
    assert!(lotar::services::memory_gate::check(&tasks_dir).is_some(), "the gate holds");
    // A live process (pid 1) runs a job on TEST-3.
    let elsewhere = ActiveJob {
        job_id: "job-elsewhere".into(),
        ticket_id: "TEST-3".into(),
        runner: "command".into(),
        agent: Some("quick".into()),
        owner_pid: 1,
        owner_started: None,
        child_pid: 1,
        started_at: "2026-11-25T10:00:00Z".into(),
        session_id: None,
        merge: false,
        assignee_at_start: None,
        in_setup: false,
        request: None,
        unrouted_request: None,
        fallback_not_before: None,
        fallback_limited: Vec::new(),
        host: Some("remote".into()),
        provider: None,
        starting_since: None,
        child_started: None,
        check: None,
    };
    agent_active_jobs::register(&fixtures.tasks_root, &elsewhere);

    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let feed = status(&api);

    common::openapi_semantics::SpecValidator::load_published().validate_component("StatusFeed", &feed).unwrap();
    assert_eq!(feed["version"], 6, "{feed}");
    assert_eq!(feed["stall"], serde_json::Value::Null, "no look yet: no stall");
    assert_eq!(feed["instance"], serde_json::json!({"name": "Scenario", "url": "http://127.0.0.1:4242"}), "{feed}");

    let running = feed["running"].as_array().unwrap();
    assert_eq!(running.len(), 1, "{feed}");
    assert_eq!(running[0]["ticket_id"], "TEST-3");
    assert_eq!(running[0]["title"], "running one");
    assert_eq!(running[0]["profile"], "quick");
    assert_eq!(running[0]["started_at"], "2026-11-25T10:00:00Z");
    assert_eq!(running[0]["job_url"], "http://127.0.0.1:4242/agents?job=job-elsewhere");
    assert_eq!(running[0]["ticket_url"], "http://127.0.0.1:4242/task/TEST-3");
    assert_eq!(
        feed["hosts"][0],
        json!({"name": "remote", "hours": "00:00-24:00", "timezone": "UTC", "on_demand": false, "within_hours": true, "reachable": null, "running_job_ids": ["job-elsewhere"]})
    );
    // DEV-2575: only a host with a `wake` command is on demand, a blank one counts as unset; the command stays out of the feed.
    let on_demand: Vec<_> = feed["hosts"].as_array().unwrap().iter().map(|host| (host["name"].as_str().unwrap(), host["on_demand"].as_bool())).collect();
    assert_eq!(on_demand, [("remote", Some(false)), ("sleeper", Some(true)), ("unset", Some(false))], "{feed}");
    assert!(!feed["hosts"].to_string().contains("wake-sleeper"), "{feed}");
    // DEV-1477: the memory gate holds; the fake reading has no free memory or load.
    let machine = &feed["machine"];
    assert_eq!((machine["memory"]["enabled"].as_bool(), machine["memory"]["holds"].as_bool()), (Some(true), Some(true)), "{machine}");
    assert!(machine["memory"]["detail"].as_str().is_some_and(|detail| detail.starts_with("macOS reports memory pressure warn; swap 9.4")), "{machine}");
    assert!(machine["memory"].get("value").is_none(), "{machine}");
    assert_eq!(machine["load"]["error"], "the load can't be read on this system", "{machine}");
    assert_eq!((machine["swap_percent"].as_f64(), machine.get("load_per_core")), (Some(94.0), None), "{machine}");
    assert_eq!(machine["disk"], json!({"enabled": false, "holds": false}), "{machine}");
    let jobs = &feed["jobs_24h"];
    let profile = &jobs["profiles"]["quick"];
    assert_eq!((profile["finished"].as_u64(), profile["failed"].as_u64(), profile["cancelled"].as_u64()), (Some(1), Some(1), Some(1)));
    assert_eq!(profile["cost_usd"], 0.75);
    let mut hours = [0; 24];
    hours[..2].copy_from_slice(&[1, 2]);
    assert_eq!(profile["runs_per_hour"], json!(hours));
    assert_eq!(jobs["runs_by_ticket"], json!({"TEST-3": 3, "TEST-4": 2}));
    let queued = &jobs["profiles"]["queued"];
    assert_eq!((queued["finished"].as_u64(), queued["runs_per_hour"].as_array().map(|hours| hours.iter().all(|n| n == 0))), (Some(1), Some(true)), "{jobs}");
    let swap = &jobs["profiles"]["swap"];
    assert_eq!((swap["cancelled"].as_u64(), swap["cost_usd"].as_f64()), (Some(1), Some(0.25)), "{jobs}");
    let slow = &jobs["profiles"]["slow"];
    assert_eq!((slow["finished"].as_u64(), slow["cost_usd"].as_f64()), (Some(1), Some(0.25)), "{jobs}");
    assert_eq!(slow["runs_per_hour"][0], 1, "{jobs}");
    assert_eq!(
        jobs["failed_jobs"],
        json!([{
            "ticket_id": "TEST-3", "profile": "quick", "finished_at": ago(10), "job_url": "http://127.0.0.1:4242/agents?job=job-spanning"
        }])
    );
    assert_eq!(feed["questions_24h"], json!({"TEST-3": 2}));

    let queue = &feed["queue"];
    assert_eq!(queue["count"], 1, "{queue}");
    assert_eq!(queue["held"], true, "{queue}");
    assert!(queue["held_reason"].as_str().is_some_and(|why| why.starts_with("waiting for memory: macOS reports memory pressure warn")), "{queue}");
    assert_eq!(queue["entries"][0]["ticket_id"], "TEST-1", "{queue}");
    assert_eq!(queue["entries"][0]["profile"], "quick", "{queue}");
    assert_eq!(queue["entries"][0]["ticket_url"], "http://127.0.0.1:4242/task/TEST-1", "{queue}");

    let waiting = feed["waiting"].as_array().unwrap();
    assert_eq!(waiting.len(), 1, "{feed}");
    assert_eq!(waiting[0]["ticket_id"], "TEST-2");
    assert_eq!(waiting[0]["title"], "needs the owner");
    assert_eq!(waiting[0]["status"], "NeedsAnswer");
    assert_eq!(waiting[0]["assignee"], "mallox");
    assert!(waiting[0]["since"].as_str().is_some_and(|since| since.starts_with("20")), "{feed}");
    assert_eq!(waiting[0]["ticket_url"], "http://127.0.0.1:4242/task/TEST-2");
    // DEV-1480: tickets in a configured waiting status (sample config: NeedsAnswer) by assignee.
    assert_eq!(feed["waiting_count"], json!({"mallox": 1}), "{feed}");

    // A new terminal status replaces a pause, and a pruned log drops out.
    let resumed_end = json!({"type": "status", "status": "failed", "at": ago(1), "usage": {"cost_usd": 1.0}});
    writeln!(std::fs::OpenOptions::new().append(true).open(logs.join("job-paused.jsonl")).unwrap(), "{resumed_end}").unwrap();
    std::fs::remove_file(logs.join("job-finished.jsonl")).unwrap();
    // A status with a malformed date doesn't replace the last valid one.
    let undated_end = json!({"type": "status", "status": "failed", "at": "not a date", "usage": {"cost_usd": 9.0}});
    // So does a status LoTaR doesn't know.
    let unknown_end = json!({"type": "status", "status": "invalid-status", "at": ago(1), "usage": {"cost_usd": 9.0}});
    writeln!(std::fs::OpenOptions::new().append(true).open(&restored).unwrap(), "{undated_end}\n{unknown_end}").unwrap();
    // A replaced log is read again from the start, even when it grew.
    let completed = json!({"type": "status", "status": "completed", "at": ago(4), "usage": {"cost_usd": 1.25}});
    let staged = logs.join("job-swapped.header.tmp");
    std::fs::write(&staged, line(&header) + &line(&completed)).unwrap();
    std::fs::rename(&staged, &swapped).unwrap();

    // The file watcher announces both external ticket edits.
    run(&["comment", "TEST-3", "--delete", "1"]);
    lotar::api_events::emit(&lotar::api_events::ApiEvent { kind: "task_updated".into(), data: json!({"id": "TEST-3"}) });
    run(&["status", "TEST-4", "OnHold"]);
    lotar::api_events::emit(&lotar::api_events::ApiEvent { kind: "task_updated".into(), data: serde_json::json!({"id": "TEST-4"}) });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let feed = loop {
        let feed = status(&api);
        if (feed["waiting"].as_array().unwrap().len() == 2 && feed["questions_24h"]["TEST-3"] == 1) || std::time::Instant::now() > deadline {
            break feed;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    agent_active_jobs::unregister(&fixtures.tasks_root, &elsewhere.job_id);
    let tickets: Vec<_> = feed["waiting"].as_array().unwrap().iter().map(|ticket| (ticket["ticket_id"].clone(), ticket["status"].clone())).collect();
    assert_eq!(tickets, [("TEST-2".into(), "NeedsAnswer".into()), ("TEST-4".into(), "OnHold".into())], "{feed}");
    // An OnHold ticket waits too, but only the configured waiting statuses count.
    assert_eq!(feed["waiting_count"], json!({"mallox": 1}), "{feed}");
    assert_eq!(feed["questions_24h"], json!({"TEST-3": 1}));
    let jobs = &feed["jobs_24h"];
    assert_eq!(jobs["profiles"]["quick"]["finished"], 0);
    assert_eq!(jobs["profiles"]["quick"]["failed"], 2);
    assert_eq!(jobs["profiles"]["quick"]["cost_usd"], 1.5);
    assert_eq!(jobs["failed_jobs"][0]["job_url"], "http://127.0.0.1:4242/agents?job=job-paused");
    assert_eq!((jobs["profiles"]["slow"]["finished"].as_u64(), jobs["profiles"]["slow"]["cost_usd"].as_f64()), (Some(1), Some(0.25)), "{jobs}");
    let swap = &jobs["profiles"]["swap"];
    assert_eq!((swap["finished"].as_u64(), swap["cancelled"].as_u64(), swap["cost_usd"].as_f64()), (Some(1), Some(0), Some(1.25)), "{jobs}");
}

/// DEV-1600: a hub serves several folders' feeds in one process. A feed of
/// another folder made the next one read every job log and ticket again.
#[test]
fn another_folders_feed_leaves_the_kept_logs_and_tickets() {
    use lotar::services::status_feed;
    let (first, second) = (common::TestFixtures::new(), common::TestFixtures::new());
    let created = (jiff::Timestamp::now() - jiff::SignedDuration::from_mins(5)).to_string();
    // Each folder: a ticket waiting for someone, and a job log.
    let fill = |fixtures: &common::TestFixtures| {
        let config = "default:\n  project: TEST\nissue:\n  states: [Todo, NeedsAnswer, Done]\n  waiting_states: [NeedsAnswer]\n";
        std::fs::write(fixtures.tasks_root.join("config.yml"), config).unwrap();
        for args in [["add", "before", ""], ["status", "TEST-1", "NeedsAnswer"]] {
            let args = args.iter().filter(|arg| !arg.is_empty());
            let out = common::cargo_bin_silent().current_dir(fixtures.get_temp_path()).args(args).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        let logs = fixtures.tasks_root.join("@agent-logs");
        std::fs::create_dir_all(&logs).unwrap();
        let header = json!({"type": "header", "job_id": "job-1", "ticket_id": "TEST-1", "runner": "command", "agent_profile": "before", "created_at": created});
        std::fs::write(logs.join("job-1.jsonl"), format!("{header}\n")).unwrap();
        fixtures.tasks_root.canonicalize().unwrap()
    };
    let (first_dir, second_dir) = (fill(&first), fill(&second));
    // The waiting ticket's title and the job's profile, as the feed has them.
    let read = |dir: &std::path::Path| {
        let feed = status_feed::build(dir, "http://127.0.0.1");
        (feed.waiting[0].title.clone(), feed.jobs_24h.profiles.keys().cloned().collect::<Vec<_>>())
    };
    let before = ("before".to_string(), vec!["before".to_string()]);
    assert_eq!(read(&first_dir), before);

    // New contents without a new file date or an event: only a feed that reads the files again shows them.
    let replace = |path: &std::path::Path| {
        let modified = std::fs::metadata(path).unwrap().modified().unwrap();
        std::fs::write(path, std::fs::read_to_string(path).unwrap().replace("before", "after!")).unwrap();
        std::fs::File::options().write(true).open(path).unwrap().set_modified(modified).unwrap();
    };
    replace(&first_dir.join("@agent-logs/job-1.jsonl"));
    replace(&first_dir.join("TEST/1.yml"));
    assert_eq!(read(&second_dir), before);
    assert_eq!(read(&first_dir), before, "the first folder's logs and tickets were read again");

    // An event names a ticket, not its folder: each folder reads it again, whichever feed comes first.
    replace(&second_dir.join("TEST/1.yml"));
    lotar::api_events::emit(&lotar::api_events::ApiEvent { kind: "task_updated".into(), data: json!({"id": "TEST-1"}) });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while read(&second_dir).0 != "after!" {
        assert!(std::time::Instant::now() < deadline, "the event reached no feed");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(read(&first_dir).0, "after!");
}

/// DEV-1600: the queue summary resolved the configuration several times for each queued ticket, and each
/// time read and hashed every config file to see whether the cached one still holds: a feed of 100 queued
/// tickets opened thousands of files.
#[test]
fn a_longer_queue_reads_the_config_files_no_more_often() {
    use lotar::config::resolution::FINGERPRINT_READS;
    use lotar::services::agent_queue_service::AgentQueueService;
    use lotar::services::status_feed;
    let fixtures = common::TestFixtures::new();
    let root = fixtures.get_temp_path().canonicalize().unwrap();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &root.join("queue").to_string_lossy());
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let dir = root.join(".tasks");
    std::fs::create_dir_all(dir.join("TEST")).unwrap();
    std::fs::write(dir.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    let enqueue = |numbers: std::ops::Range<u32>| {
        for number in numbers {
            let request = serde_json::from_value(json!({"ticket_id": format!("TEST-{number}"), "prompt": "Go", "runner": "command"})).unwrap();
            AgentQueueService::enqueue(&dir, request).unwrap();
        }
    };
    let reads = || {
        let before = FINGERPRINT_READS.load(std::sync::atomic::Ordering::Relaxed);
        let queued = status_feed::build(&dir, "http://127.0.0.1").queue.count;
        (queued, FINGERPRINT_READS.load(std::sync::atomic::Ordering::Relaxed) - before)
    };
    enqueue(1..3);
    let (few, of_few) = reads();
    enqueue(3..23);
    let (many, of_many) = reads();
    assert_eq!((few, many), (2, 22));
    assert_eq!(of_many, of_few, "each queued ticket had the config files read again");
}

/// DEV-1600: for each queued ticket the summary validated the merged configuration again on every lookup and read the
/// folder's and its instance's command sources to see whether they are trusted: most of a slow feed's time.
#[test]
fn a_longer_queue_validates_the_config_and_reads_the_trust_sources_no_more_often() {
    use lotar::config::resolution::VALIDATIONS;
    use lotar::services::agent_queue_service::AgentQueueService;
    use lotar::services::status_feed;
    use lotar::trust::SOURCE_READS;
    use std::sync::atomic::Ordering::Relaxed;
    let fixtures = common::TestFixtures::new();
    let root = fixtures.get_temp_path().canonicalize().unwrap();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &root.join("queue").to_string_lossy());
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let _trust = EnvVarGuard::set("LOTAR_TRUST_FILE", &root.join("trust.yml").to_string_lossy());
    let dir = root.join(".tasks");
    std::fs::create_dir_all(dir.join("TEST")).unwrap();
    // A provider limit makes the summary work out each entry's route.
    std::fs::write(
        dir.join("config.yml"),
        "default:\n  project: TEST\nagent:\n  provider_gate:\n    max_parallel_jobs: 1\nagents:\n  fix:\n    runner: command\n    command: 'true'\n",
    )
    .unwrap();
    let enqueue = |numbers: std::ops::Range<u32>| {
        for number in numbers {
            let request = serde_json::from_value(json!({"ticket_id": format!("TEST-{number}"), "prompt": "Go", "agent": "fix"})).unwrap();
            AgentQueueService::enqueue(&dir, request).unwrap();
        }
    };
    let work = || {
        let before = (VALIDATIONS.load(Relaxed), SOURCE_READS.load(Relaxed));
        let queued = status_feed::build(&dir, "http://127.0.0.1").queue.count;
        (queued, VALIDATIONS.load(Relaxed) - before.0, SOURCE_READS.load(Relaxed) - before.1)
    };
    enqueue(1..3);
    let (few, few_validations, few_reads) = work();
    enqueue(3..23);
    let (many, many_validations, many_reads) = work();
    assert_eq!((few, many), (2, 22));
    assert!(few_reads > 0, "the summary asked for no profile's trust");
    assert!(
        many_validations <= few_validations && many_reads <= few_reads,
        "each queued ticket cost more: {few_validations} to {many_validations} validations, {few_reads} to {many_reads} readings of the trust sources"
    );
}

/// DEV-1600: a worker's start pass holds a folder's queue lock for seconds. The feed waited for each folder's in turn,
/// and listed every folder's job records again for each folder with waiting jobs.
#[test]
fn a_held_queue_lock_or_many_folders_dont_slow_the_feed() {
    use fs2::FileExt;
    use lotar::services::agent_queue_service::{AgentQueueService, queue_dir, queue_hash};
    use lotar::services::{instance, status_feed};
    let fixtures = common::TestFixtures::new();
    let root = fixtures.get_temp_path().canonicalize().unwrap();
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &root.join("queue").to_string_lossy());
    let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");
    let folders: Vec<_> = ["ONE", "TWO", "TRI"]
        .iter()
        .map(|project| {
            let dir = root.join(project).join(".tasks");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("config.yml"), format!("default:\n  project: {project}\n")).unwrap();
            for number in 1..3 {
                let request = serde_json::from_value(json!({"ticket_id": format!("{project}-{number}"), "prompt": "Go", "runner": "command"})).unwrap();
                AgentQueueService::enqueue(&dir, request).unwrap();
            }
            let job: ActiveJob = serde_json::from_value(json!({
                "job_id": format!("job-{project}"), "ticket_id": format!("{project}-9"), "runner": "command", "agent": "fix",
                "owner_pid": std::process::id(), "child_pid": std::process::id(), "started_at": "2026-12-10T11:00:00Z", "session_id": null,
            }))
            .unwrap();
            agent_active_jobs::register(&dir, &job);
            dir
        })
        .collect();
    instance::record_instance(&folders, None).unwrap();

    let before = agent_active_jobs::FOLDER_READS.load(std::sync::atomic::Ordering::Relaxed);
    let feed = status_feed::build(&folders[0], "http://127.0.0.1");
    let read = agent_active_jobs::FOLDER_READS.load(std::sync::atomic::Ordering::Relaxed) - before;
    assert_eq!((feed.queue.count, feed.running.len()), (6, 3));
    assert_eq!(read, folders.len(), "each folder's job records are listed once");

    let held = std::fs::File::options().read(true).write(true).open(queue_dir().join(format!("queue-{}.json", queue_hash(&folders[1])))).unwrap();
    FileExt::lock_exclusive(&held).unwrap();
    let (answer, answered) = std::sync::mpsc::channel();
    let first = folders[0].clone();
    let reader = std::thread::spawn(move || answer.send(status_feed::build(&first, "http://127.0.0.1").queue));
    let queue = answered.recv_timeout(std::time::Duration::from_secs(20));
    FileExt::unlock(&held).unwrap();
    reader.join().unwrap().unwrap();
    let queue = queue.expect("the feed waited for the queue lock another process holds");
    assert_eq!(queue.count, 6, "the locked queue's entries are listed");
}
