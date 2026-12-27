//! DEV-2001: the text output of `lotar agent plan`, `usage`, `queue` and
//! `queue holds`, checked by its values. The other tests of these commands
//! read `--format json`. State files with fixed or far-off times stand in for
//! the machine's readings, so nothing here waits for a job or a worker.

use crate::common;
use common::TestFixtures;
use common::cli::{Run, queue_lotar};
use jiff::{SignedDuration, Timestamp};
use std::path::Path;
use std::process::Command;

fn lotar(root: &Path) -> Command {
    queue_lotar(root, root.join("queue"))
}

/// A workspace with `config` and empty state folders: `queue` keeps the
/// planner's files, `queue/agent-queue` the queue's and the gates'.
fn workspace(config: &str) -> TestFixtures {
    let fixtures = TestFixtures::new();
    std::fs::write(fixtures.tasks_root.join("config.yml"), format!("default:\n  project: TEST\n{config}")).unwrap();
    std::fs::create_dir_all(fixtures.get_temp_path().join("queue/agent-queue")).unwrap();
    fixtures
}

fn write_state(root: &Path, file: &str, text: &str) {
    std::fs::write(root.join("queue").join(file), text).unwrap();
}

/// The one line of `text` that starts with `start`.
fn line<'a>(text: &'a str, start: &str) -> &'a str {
    let lines: Vec<&str> = text.lines().filter(|line| line.starts_with(start)).collect();
    assert_eq!(lines.len(), 1, "lines that start with {start:?} in:\n{text}");
    lines[0]
}

/// `lotar agent queue`'s lines without the emoji an info line starts with.
fn queue_text(cmd: &mut Command) -> String {
    let text = cmd.text_ok(&["agent", "queue"]);
    text.lines().map(|line| line.trim_start_matches(|c: char| !c.is_ascii()).trim_start_matches(' ')).collect::<Vec<_>>().join("\n")
}

// ---------------------------------------------------------------- agent plan

fn planner(settings: &str) -> String {
    format!("agent:\n  planner:\n    claude:\n      eligible: \"tag:ready\"\n      reserve: 10\n      start:\n        tag: go\n{settings}")
}

/// Claude's week, 72 h before its reset, at 40% now and `earlier` percent
/// three hours ago. Returns now and the reset.
fn write_readings(root: &Path, earlier: Option<f64>) -> (Timestamp, Timestamp) {
    let now = Timestamp::now();
    let reset = now + SignedDuration::from_hours(72);
    let reading = |used: f64, at: Timestamp| {
        serde_json::json!({
            "provider": "claude", "account": null, "window": "seven_day", "status": "allowed",
            "used_percent": used, "resets_at": reset.to_string(), "read_at": at.to_string(), "job_id": null
        })
    };
    write_state(root, "usage.json", &serde_json::json!({ "readings": [reading(40.0, now)] }).to_string());
    if let Some(earlier) = earlier {
        write_state(root, "usage-readings.jsonl", &format!("{}\n", reading(earlier, now - SignedDuration::from_hours(3))));
    }
    (now, reset)
}

#[test]
fn agent_plan_prints_the_numbers_and_the_waiting_tickets() {
    let fixtures = workspace(&planner("      dollars_per_percent: 2\n"));
    let root = fixtures.get_temp_path();
    let (now, reset) = write_readings(root, Some(38.2));
    lotar(root).stdout_ok(&["add", "First", "--tag", "ready", "--effort", "4pt"]);
    lotar(root).stdout_ok(&["add", "Late", "--tag", "ready", "--effort", "1pt", "--due", "2020-01-01"]);

    // 50% of the budget is left for 72 h; 40% went in the 96 h so far, 1.8% in the last 3 h.
    let text = lotar(root).stdout_ok(&["agent", "plan"]);
    assert!(text.starts_with("claude (seven_day)\n"), "{text}");
    assert_eq!(line(&text, "  used"), format!("  used 40.0% of 90.0%, reset {reset} (72.0 h left)"));
    assert_eq!(line(&text, "  rate"), "  rate 0.69%/h, background 0.42%/h, pace 0.60%/h, spare 0.28%/h");
    assert_eq!(line(&text, "  $"), "  $ per 1%: $2.00 (setting), cost factor $1.00 per effort unit (default), flight 1.0 h");
    assert_eq!(line(&text, "  in flight"), "  in flight: none (0.0%)");
    assert_eq!(line(&text, "  next"), "  next: TEST-1");
    assert_eq!(line(&text, "  waits"), "  waits: the next ticket needs 0.5%; 0.0% of room is left");
    assert_eq!(line(&text, "  waiting"), "  waiting 2, landing before the reset 2");
    // The first ticket starts now and is in flight for an hour.
    let eta: Timestamp = line(&text, "    TEST-1").strip_prefix("    TEST-1 First cost 2.0%, eta ").expect(&text).parse().unwrap();
    let hour = SignedDuration::from_hours(1);
    assert!(eta >= now + hour && eta <= Timestamp::now() + hour, "{eta} is not an hour from now");
    let late = line(&text, "    TEST-2");
    assert!(late.starts_with("    TEST-2 Late cost 0.5%, eta 20") && late.ends_with(", due 2020-01-01 at risk"), "{late}");
    assert_eq!(line(&text, "  due at risk"), "  due at risk: TEST-2");
    assert_eq!(line(&text, "  projected"), "  projected 83.2% at the reset");
    assert!(!text.contains("started:") && !text.contains("drift:") && !text.contains("error:"), "{text}");

    let started = lotar(root).stdout_ok(&["agent", "plan", "--start"]);
    assert_eq!(line(&started, "  started"), "  started: TEST-1");
    assert!(!started.contains("  next:"), "{started}");
}

#[test]
fn agent_plan_prints_which_way_the_pace_drifts() {
    let fixtures = workspace(&planner("      dollars_per_percent: 2\n"));
    let root = fixtures.get_temp_path();
    for title in ["First", "Second"] {
        lotar(root).stdout_ok(&["add", title, "--tag", "ready", "--effort", "4pt"]);
    }

    write_readings(root, Some(37.0));
    let ahead = lotar(root).stdout_ok(&["agent", "plan"]);
    assert_eq!(line(&ahead, "  drift"), "  drift: ahead (projected 112.0% at the reset)");
    assert_eq!(line(&ahead, "  waits"), "  waits: ahead: the pace of 1.00%/h is over the rate of 0.69%/h");
    assert!(!ahead.contains("  next:"), "{ahead}");

    write_readings(root, Some(38.5));
    let behind = lotar(root).stdout_ok(&["agent", "plan"]);
    assert_eq!(line(&behind, "  drift"), "  drift: behind (projected 76.0% at the reset)");
}

#[test]
fn agent_plan_prints_the_ticket_in_flight_and_unknown_costs() {
    let agents = "agents:\n  fix:\n    runner: command\n    command: 'true'\n";
    let fixtures = workspace(&format!("{}{agents}", planner("      dollars_per_percent: 2\n")));
    let root = fixtures.get_temp_path();
    let (now, _) = write_readings(root, None);
    lotar(root).stdout_ok(&["add", "Running", "--tag", "ready", "--effort", "3pt"]);
    lotar(root).stdout_ok(&["add", "Waiting", "--tag", "ready", "--effort", "3pt"]);
    lotar(root).env("LOTAR_TRUST_ALL", "1").stdout_ok(&["agent", "run", "TEST-1", "go", "--agent", "fix"]);
    write_state(root, "planner.json", &serde_json::json!({"providers": {"claude": {"started": [{"id": "TEST-1", "at": now.to_string()}]}}}).to_string());

    let text = lotar(root).stdout_ok(&["agent", "plan"]);
    assert_eq!(line(&text, "  in flight"), "  in flight: TEST-1 1.5% (1.5%)");
    assert_eq!(line(&text, "  waits"), "  waits: the next ticket needs 1.5%; 0.0% of room is left");
    assert!(line(&text, "  rate").contains(", pace ?, "), "{text}");
    assert!(!text.contains("projected"), "no pace, no projection: {text}");

    // Without dollars per 1% no ticket has a cost.
    std::fs::write(fixtures.tasks_root.join("config.yml"), format!("default:\n  project: TEST\n{}{agents}", planner(""))).unwrap();
    let text = lotar(root).stdout_ok(&["agent", "plan"]);
    assert!(line(&text, "  $").starts_with("  $ per 1%: unknown (unknown), "), "{text}");
    assert_eq!(line(&text, "  in flight"), "  in flight: TEST-1 ? (?)");
    assert_eq!(line(&text, "    TEST-2"), "    TEST-2 Waiting cost ?, eta ?");
}

#[test]
fn agent_plan_prints_why_a_provider_has_no_plan() {
    let fixtures = workspace(&planner(""));
    let root = fixtures.get_temp_path();
    assert_eq!(lotar(root).stdout_ok(&["agent", "plan"]), "claude (seven_day)\n  no current seven_day reading of claude\n");
    let other = lotar(root).stdout_ok(&["agent", "plan", "--provider", "codex"]);
    assert!(other.contains("No budget planner for codex."), "{other}");

    // A search the project can't answer.
    write_readings(root, None);
    std::fs::write(fixtures.tasks_root.join("config.yml"), format!("default:\n  project: TEST\n{}", planner("").replace("tag:ready", "status:nosuch")))
        .unwrap();
    let text = lotar(root).stdout_ok(&["agent", "plan"]);
    let error = line(&text, "  error: ");
    assert!(error.contains("eligible `status:nosuch`"), "{text}");
    assert_eq!(line(&text, "  waits: ").strip_prefix("  waits: "), error.strip_prefix("  error: "));
    assert!(line(&text, "  rate").ends_with(", spare ?"), "{text}");
}

// --------------------------------------------------------------- agent usage

#[test]
fn agent_usage_prints_a_row_per_group_and_the_total() {
    let fixtures = workspace("");
    let root = fixtures.get_temp_path();
    let empty = lotar(root).stdout_ok(&["agent", "usage"]);
    assert!(empty.contains("No ended agent jobs match."), "{empty}");

    let record = |n: u32, model: &str, outcome: &str, tokens: [u64; 3], price: Option<f64>, reported: Option<f64>| {
        serde_json::json!({
            "job_id": format!("job-{n}"), "ticket_id": format!("TEST-{n}"), "round_kind": "fix", "runner": "claude", "model": model,
            "started_at": "2026-12-01T10:00:00Z", "finished_at": "2026-12-01T11:00:00Z", "outcome": outcome,
            "input_tokens": tokens[0], "cached_input_tokens": tokens[1], "output_tokens": tokens[2],
            "list_price_cost_usd": price, "cost_usd": reported
        })
    };
    let logs = fixtures.tasks_root.join("@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    let records = [
        record(1, "alpha", "completed", [1000, 800, 50], Some(1.25), None),
        record(2, "alpha", "failed", [200, 100, 5], Some(0.5), None),
        record(3, "beta", "completed", [30, 20, 10], None, Some(0.0)),
        record(4, "gamma", "completed", [4, 3, 2], None, None),
    ];
    std::fs::write(logs.join("usage-history.jsonl"), records.map(|record| format!("{record}\n")).concat()).unwrap();

    // The row of `key`, its cells apart by the two spaces between columns.
    let cells = |text: &str, key: &str| line(text, key).split("  ").map(str::trim).filter(|cell| !cell.is_empty()).map(str::to_string).collect::<Vec<_>>();
    let text = lotar(root).stdout_ok(&["agent", "usage", "--by", "model"]);
    assert_eq!(cells(&text, "MODEL"), ["MODEL", "JOBS", "FAILED", "TOKENS IN", "CACHED", "OUT", "LIST PRICE", "REPORTED"]);
    assert_eq!(cells(&text, "alpha"), ["alpha", "2", "1", "1200", "900", "55", "$1.75", "-"]);
    // A cost of nothing that was reported is $0.00; a missing one is "-".
    assert_eq!(cells(&text, "beta"), ["beta", "1", "0", "30", "20", "10", "-", "$0.00"]);
    assert_eq!(cells(&text, "gamma"), ["gamma", "1", "0", "4", "3", "2", "-", "-"]);
    assert_eq!(cells(&text, "TOTAL"), ["TOTAL", "4", "1", "1234", "923", "67", "$1.75", "$0.00"]);
    // Each column starts at the same place in every line.
    let header = line(&text, "MODEL");
    for (key, jobs) in [("alpha", "2"), ("TOTAL", "4")] {
        assert!(line(&text, key)[header.find("JOBS").unwrap()..].starts_with(jobs), "{text}");
    }

    let split = lotar(root).stdout_ok(&["agent", "usage", "--by", "model", "--split", "ticket", "--until", "2026-12-02"]);
    assert_eq!(cells(&split, "MODEL")[..3], ["MODEL", "TICKET", "JOBS"]);
    assert_eq!(cells(&split, "beta")[..3], ["beta", "TEST-3", "1"]);
    let ticket = lotar(root).stdout_ok(&["agent", "usage", "--by", "model", "--ticket", "TEST-2"]);
    assert_eq!(cells(&ticket, "TOTAL")[1..3], ["1", "1"], "{ticket}");
}

// --------------------------------------------------------------- agent queue

#[test]
fn queue_holds_prints_the_ended_holds_and_the_one_in_effect() {
    let fixtures = workspace("");
    let root = fixtures.get_temp_path();
    let empty = lotar(root).stdout_ok(&["agent", "queue", "holds"]);
    assert!(empty.contains("The memory gate held no jobs."), "{empty}");

    write_state(
        root,
        "agent-queue/memory-gate-holds.jsonl",
        "{\"reason\":\"swap 9.4 of 10.0 GB used\",\"since\":\"2026-12-01T10:00:00Z\",\"until\":\"2026-12-01T10:01:30Z\"}\n",
    );
    write_state(root, "agent-queue/memory-gate.json", r#"{"held_since":"2026-12-02T08:00:00Z","reason":"settling","held_reason":"memory pressure warn"}"#);
    assert_eq!(
        lotar(root).stdout_ok(&["agent", "queue", "holds"]),
        "since\tuntil\tminutes\treason\n\
         2026-12-01T10:00:00Z\t2026-12-01T10:01:30Z\t1.5\tswap 9.4 of 10.0 GB used\n\
         2026-12-02T08:00:00Z\tnow\t-\tmemory pressure warn\n"
    );
}

#[test]
fn agent_queue_prints_the_load_supervisor_the_holds_and_the_gates() {
    let fixtures = workspace("agent:\n  worktree:\n    enabled: true\n  disk_gate:\n    min_free_gb: 60\n  memory_gate:\n    enabled: true\n");
    let root = fixtures.get_temp_path();
    // Readings from 2099 are never too old.
    write_state(
        root,
        "agent-queue/load-supervisor.json",
        r#"{"jobs":3,"why":"1-minute load 4.0 of 16","adjusted_at":"2099-01-01T00:00:00Z",
            "paused":[{"job_id":"job-7","ticket_id":"TEST-7","since":"2026-12-01T10:00:00Z","why":"1-minute load 40.0 of 16"}]}"#,
    );
    write_state(root, "agent-queue/memory-gate.json", r#"{"checked_at":"2099-01-01T00:00:00Z","error":"vm_stat failed"}"#);
    let hold = lotar(root).stdout_ok(&["agent", "queue", "hold", "claude", "--until", "2099-12-01T16:00:00Z"]);
    let hold = hold.trim_end().split_once("holding ").expect(&hold).1;

    let text = queue_text(&mut lotar(root));
    assert_eq!(line(&text, "Worker"), "Worker: idle  |  Running: 0  |  Queued: 0");
    // Outside a repository the gate reads the disk of the tasks folder.
    let disk = line(&text, "Disk gate").strip_prefix("Disk gate reads free space on: job worktrees: ").expect(&text);
    assert!(Path::new(disk).ends_with(Path::new(root.file_name().unwrap()).join(".tasks")), "{text}");
    assert!(hold.starts_with("claude for usage until 2099-12-01T16:00:00+00:00 (since 20"), "{hold}");
    assert_eq!(line(&text, "holding"), format!("holding {hold}"));
    assert_eq!(line(&text, "Load supervisor"), "Load supervisor: allows 3 jobs now (1-minute load 4.0 of 16)");
    assert_eq!(line(&text, "Paused"), "Paused: TEST-7 (job-7) since 2026-12-01T10:00:00Z by the load supervisor: 1-minute load 40.0 of 16");
    assert!(line(&text, "The memory reading").ends_with("so the queue doesn't wait for memory or CPU: vm_stat failed"), "{text}");
    assert_eq!(line(&text, "No pending"), "No pending entries in queue.");
}

/// The line of runs waiting for the check lock on a test's port, removed with it.
struct WaitingRun(std::path::PathBuf);

impl Drop for WaitingRun {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn agent_queue_prints_who_holds_the_check_lock() {
    let fixtures = workspace("");
    let root = fixtures.get_temp_path();
    // A held port whose core's port after it is free. Its holder doesn't
    // answer with its name: how soon it does depends on the machine's load.
    let bind = |port: u16| std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port));
    let (_holder, port) = (0..200)
        .find_map(|_| {
            let holder = bind(0).ok()?;
            let port = holder.local_addr().ok()?.port();
            bind(port.checked_add(1)?).is_ok().then_some((holder, port))
        })
        .expect("a free port and the one after it");
    let queue = || {
        let mut cmd = lotar(root);
        cmd.env("LOTAR_CHECK_LOCK_PORT", port.to_string()).env("LOTAR_CHECK_LOCK_CORES", "1");
        queue_text(&mut cmd)
    };
    assert_eq!(line(&queue(), "Check lock"), "Check lock: held by another check run");

    let waiting = WaitingRun(lotar::services::state_dir::check_lock_line(port));
    std::fs::create_dir_all(&waiting.0).unwrap();
    let run = std::fs::File::create(waiting.0.join("1-1")).unwrap();
    std::io::Write::write_all(&mut &run, b"the merge of TEST-9\n").unwrap();
    // Touched tomorrow: never one that ended without removing its file.
    run.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(86_400)).unwrap();
    assert_eq!(line(&queue(), "Check lock"), "Check lock: held by another check run; next in line: the merge of TEST-9");
}

#[test]
fn agent_queue_prints_the_jobs_that_wait_for_prerequisites() {
    let fixtures = workspace(
        "issue:\n  states: [Todo, Blocked, InProgress, Done]\n  blocked_states: [Blocked]\n  done_states: [Done]\nagents:\n  fix:\n    runner: command\n    command: 'true'\n",
    );
    let root = fixtures.get_temp_path();
    let run = |args: &[&str]| lotar(root).env("LOTAR_TRUST_ALL", "1").stdout_ok(args);
    run(&["add", "Prerequisite"]);
    run(&["add", "Held"]);
    run(&["task", "relationships", "add", "TEST-2", "TEST-1", "--kind", "depends-on"]);
    run(&["assignee", "TEST-2", "@fix"]);

    let text = queue_text(&mut lotar(root));
    let (_, table) = text.split_once("Waiting for prerequisites (they start once those are done):\n").expect(&text);
    let (header, row) = table.split_once('\n').expect(&text);
    assert_eq!(header, "ticket\tagent\tparked_at");
    let parked_at = row.strip_prefix("TEST-2\tfix\t").expect(&text);
    assert!(parked_at.parse::<Timestamp>().is_ok(), "{text}");
    assert_eq!(line(&text, "No pending"), "No pending entries in queue.");
}
