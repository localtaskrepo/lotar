//! DEV-2472: `lotar task timeline --last <N>` and `last` of the MCP tool `task_timeline` return only the newest events.

use crate::common;
use common::cli::Run;
use common::cli::lotar_in;
use common::env_mutex::EnvVarGuard;
use common::git::{git, init_repo};
use serde_json::{Value, json};

struct Workspace {
    tmp: tempfile::TempDir,
    _env: [EnvVarGuard; 3],
}

/// TL-1 with a change, a commit, a comment of two lines and, newest, a job with a thread.
fn workspace() -> Workspace {
    let tmp = common::temp_dir();
    init_repo(tmp.path());
    let tasks = tmp.path().join(".tasks");
    let env =
        [EnvVarGuard::set("LOTAR_TASKS_DIR", tasks.to_str().unwrap()), EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")];
    std::fs::create_dir_all(tasks.join("TL")).unwrap();
    std::fs::write(tasks.join("TL/config.yml"), "{}\n").unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: TL\n").unwrap();
    let ws = Workspace { tmp, _env: env };
    let dir = ws.tmp.path();
    lotar_in(dir).succeeds(&["add", "One"]);
    lotar_in(dir).succeeds(&["priority", "TL-1", "High"]);
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "Add ticket"]);
    lotar_in(dir).succeeds(&["comment", "TL-1", "First line\nSecond line"]);
    let logs = tasks.join("@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    let log = [
        json!({"type": "header", "job_id": "job-20990101T000000.000Z-1", "ticket_id": "TL-1", "runner": "claude", "created_at": "2099-01-01T00:00:00Z", "agent_profile": "fix"}),
        json!({"type": "event", "kind": "agent_job_started", "at": "2099-01-01T00:00:01Z"}),
        json!({"type": "event", "kind": "agent_job_message", "at": "2099-01-01T00:00:02Z", "message": "I fixed it"}),
        json!({"type": "status", "status": "completed", "at": "2099-01-01T00:01:00Z", "exit_code": 0, "summary": "Fixed"}),
    ]
    .map(|line| line.to_string())
    .join("\n");
    std::fs::write(logs.join("job-20990101T000000.000Z-1.jsonl"), log).unwrap();
    ws
}

fn text(ws: &Workspace, options: &[&str]) -> String {
    lotar_in(ws.tmp.path()).stdout_ok(&[&["task", "timeline", "TL-1"], options].concat())
}

fn cli_json(ws: &Workspace, options: &[&str]) -> Value {
    serde_json::from_str(&lotar_in(ws.tmp.path()).stdout_ok(&[&["--format", "json", "task", "timeline", "TL-1"], options].concat())).unwrap()
}

/// The tool's answer, or the text of its error.
fn mcp(options: Value) -> Result<Value, String> {
    let mut arguments = options;
    arguments["id"] = json!("TL-1");
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "task_timeline", "arguments": arguments}});
    let answer = lotar::mcp::server::handle_json_line(&line.to_string());
    let parsed: Value = serde_json::from_str(&answer).unwrap();
    match parsed["result"]["content"][0]["text"].as_str() {
        Some(text) if parsed["result"]["isError"] != true => Ok(serde_json::from_str(text).unwrap()),
        _ => Err(answer),
    }
}

#[test]
fn text_prints_the_newest_events_whole_and_says_how_many_are_left_out() {
    let ws = workspace();
    let all = text(&ws, &[]);
    assert!(!all.contains("left out"), "{all}");
    let count = cli_json(&ws, &[])["entries"].as_array().unwrap().len();
    assert!(count >= 4, "{all}");

    let newest = text(&ws, &["--last", "2"]);
    let (note, events) = newest.split_once('\n').unwrap();
    assert_eq!(note, format!("({} older events left out; leave out --last to see all)", count - 2));
    assert!(all.ends_with(events), "the same text as without --last, oldest first: {newest}");
    assert!(events.lines().next().unwrap().contains("  comment  "), "{newest}");
    assert!(events.contains("    First line\n    Second line\n") && events.contains("  job  "), "{newest}");

    let but_one = text(&ws, &["--last", &(count - 1).to_string()]);
    assert!(but_one.starts_with("(1 older event left out; "), "{but_one}");
    for last in [count, 99] {
        assert_eq!(text(&ws, &["--last", &last.to_string()]), all);
    }
}

#[test]
fn json_and_mcp_return_only_the_newest_events() {
    let ws = workspace();
    let all = cli_json(&ws, &[]);
    assert_eq!(mcp(json!({})), Ok(all.clone()));
    assert_eq!(mcp(json!({"last": null})), Ok(all.clone()));
    let entries = all["entries"].as_array().unwrap();
    for last in 1..=entries.len() + 1 {
        let expected = json!({"task_id": "TL-1", "entries": entries[entries.len().saturating_sub(last)..]});
        assert_eq!(cli_json(&ws, &["--last", &last.to_string()]), expected);
        assert_eq!(mcp(json!({"last": last})), Ok(expected));
    }

    let with_thread = cli_json(&ws, &["--threads", "--last", "1"]);
    assert_eq!(with_thread["entries"].as_array().unwrap().len(), 1);
    assert_eq!(with_thread["entries"][0]["thread"].as_array().unwrap().len(), 2, "{with_thread}");
    assert_eq!(with_thread["entries"][0]["thread"][1]["message"], "I fixed it");
    assert_eq!(mcp(json!({"threads": true, "last": 1})), Ok(with_thread));
}

#[test]
fn anything_but_a_whole_number_from_1_is_refused() {
    let ws = workspace();
    for last in ["0", "-1", "abc"] {
        let refusal = |command: &[&str]| {
            let output = lotar_in(ws.tmp.path()).args(command).args(["TL-1", "--last", last]).output().unwrap();
            assert!(output.stdout.is_empty(), "{last}");
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            (output.status.code(), stderr.lines().next().unwrap_or_default().to_string())
        };
        let timeline = refusal(&["task", "timeline"]);
        assert_ne!(timeline.0, Some(0), "{last}");
        assert_eq!(timeline, refusal(&["show"]), "as `lotar show --last`");
    }
    for last in [json!(0), json!(-1), json!("abc"), json!(1.5)] {
        let error = mcp(json!({"last": last})).unwrap_err();
        assert!(error.contains("-32602") && error.contains("last"), "{error}");
    }
}
