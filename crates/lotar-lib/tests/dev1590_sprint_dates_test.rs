//! DEV-1590: sprint dates, lengths and grace periods are checked when they are set.
//!
//! A relative or keyword date is saved as the timestamp it meant, an absolute
//! one as given. A value nobody can read, and an end at or before its start,
//! are refused by the service, so the CLI, REST and MCP refuse them alike and
//! write nothing. Values already in a sprint file stay readable.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use lotar::utils::time;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const START: &str = "2026-12-01T09:00:00Z";
const BEFORE_START: &str = "2026-11-20";

fn workspace() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("@sprints")).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
    (tmp, tasks_dir)
}

fn seed(tasks_dir: &Path, yaml: &str) {
    fs::write(tasks_dir.join("@sprints/1.yml"), yaml).unwrap();
}

fn stored(tasks_dir: &Path) -> String {
    fs::read_to_string(tasks_dir.join("@sprints/1.yml")).unwrap()
}

fn field(tasks_dir: &Path, section: &str, name: &str) -> Option<String> {
    let sprint: serde_yaml_ng::Value = serde_yaml_ng::from_str(&stored(tasks_dir)).unwrap();
    sprint[section][name].as_str().map(str::to_string)
}

fn cli(tmp: &TempDir, args: &[&str]) -> (bool, String) {
    silent_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").text(args)
}

fn rest(path: &str, body: &Value) -> (u16, Value) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    });
    (resp.status, serde_json::from_slice(&resp.body).unwrap())
}

fn mcp(tool: &str, arguments: &Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}).to_string();
    serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap()
}

/// The plan fields nobody may set to these values: request field, CLI flag, value.
const BAD_PLAN: [(&str, &str, &str); 11] = [
    ("starts_at", "--starts-at", "garbage"),
    ("starts_at", "--starts-at", "+99999999999999999w"),
    ("starts_at", "--starts-at", "in 9999999 weeks"),
    ("ends_at", "--ends-at", "2026-13-45"),
    ("ends_at", "--ends-at", "+99999999bd"),
    ("plan_length", "--length", "banana"),
    ("plan_length", "--length", "-2w"),
    ("plan_length", "--length", "0d"),
    ("plan_length", "--length", "12h"),
    ("overdue_after", "--overdue-after", "xx"),
    ("overdue_after", "--overdue-after", "-1d"),
];

#[test]
fn cli_saves_relative_dates_as_timestamps_and_absolute_ones_as_given() {
    let (tmp, tasks_dir) = workspace();
    let (ok, out) = cli(&tmp, &["sprint", "create", "--starts-at", "tomorrow", "--ends-at", "+2w"]);
    assert!(ok, "{out}");
    let day = |days: i64| time::local_today() + time::days(days);
    for (name, date) in [("starts_at", day(1)), ("ends_at", day(14))] {
        let saved = field(&tasks_dir, "plan", name).unwrap();
        let instant = time::parse_rfc3339(&saved).unwrap_or_else(|err| panic!("{name} is saved as {saved:?}: {err}"));
        assert_eq!(time::local_date(instant), date, "{name}");
    }

    let (ok, out) = cli(&tmp, &["sprint", "update", "1", "--actual-started-at", "3 days ago", "--actual-closed-at", "now"]);
    assert!(ok, "{out}");
    for name in ["started_at", "closed_at"] {
        let saved = field(&tasks_dir, "actual", name).unwrap();
        assert!(time::parse_rfc3339(&saved).is_ok(), "{name} is saved as {saved:?}");
    }

    let (ok, out) = cli(&tmp, &["sprint", "update", "1", "--starts-at", "2026-12-20", "--ends-at", "2026-12-24T18:00:00+01:00"]);
    assert!(ok, "{out}");
    assert_eq!(field(&tasks_dir, "plan", "starts_at").as_deref(), Some("2026-12-20"));
    assert_eq!(field(&tasks_dir, "plan", "ends_at").as_deref(), Some("2026-12-24T18:00:00+01:00"));
}

#[test]
fn cli_refuses_bad_values_and_writes_nothing() {
    let (tmp, tasks_dir) = workspace();
    let refused = |args: &[&str], name: &str, value: &str| {
        let out = silent_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").output_of(args);
        let text = String::from_utf8_lossy(&out.stderr).into_owned() + &String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {text}");
        assert!(text.contains(name) && text.contains(value), "{args:?} names {name} and {value}: {text}");
    };
    for (name, flag, value) in BAD_PLAN {
        refused(&["sprint", "create", &format!("{flag}={value}")], name, value);
    }
    refused(&["sprint", "create", "--starts-at", START, "--ends-at", BEFORE_START], "ends_at", BEFORE_START);
    refused(&["sprint", "create", "--starts-at", START, "--ends-at", START], "ends_at", START);
    assert_eq!(fs::read_dir(tasks_dir.join("@sprints")).unwrap().count(), 0, "a refused create writes nothing");

    let sprint = format!("plan:\n  label: One\n  starts_at: {START}\nactual:\n  started_at: {START}\n");
    seed(&tasks_dir, &sprint);
    for (name, flag, value) in BAD_PLAN {
        refused(&["sprint", "update", "1", &format!("{flag}={value}")], name, value);
    }
    refused(&["sprint", "update", "1", "--ends-at", BEFORE_START], "ends_at", BEFORE_START);
    refused(&["sprint", "update", "1", "--actual-started-at", "garbage"], "actual_started_at", "garbage");
    refused(&["sprint", "update", "1", "--actual-closed-at", "garbage"], "actual_closed_at", "garbage");
    refused(&["sprint", "update", "1", "--actual-closed-at", BEFORE_START], "actual_closed_at", BEFORE_START);
    // `sprint close` sets the same field.
    refused(&["sprint", "close", "1", "--at", "2026-11-20T09:00:00Z"], "actual_closed_at", "2026-11-20T09:00:00");
    assert_eq!(stored(&tasks_dir), sprint, "a refused update writes nothing");
}

#[test]
fn rest_and_mcp_refuse_bad_values_and_write_nothing() {
    let (_tmp, tasks_dir) = workspace();
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let mut creates: Vec<(Value, &str, &str)> = BAD_PLAN.iter().map(|(name, _, value)| (json!({ *name: value }), *name, *value)).collect();
    creates.push((json!({"starts_at": START, "ends_at": BEFORE_START}), "ends_at", BEFORE_START));
    let refused = |action: &str, body: &Value, name: &str, value: &str| {
        let (status, answer) = rest(&format!("/api/sprints/{action}"), body);
        assert_eq!(status, 400, "{body}: {answer}");
        assert_eq!(answer["error"]["code"], "INVALID_ARGUMENT", "{body}: {answer}");
        let message = answer["error"]["message"].as_str().unwrap();
        assert!(message.contains(name) && message.contains(value), "{body}: {message}");

        let answer = mcp(&format!("sprint_{action}"), body);
        assert_eq!(answer["error"]["code"], -32602, "{body}: {answer}");
        let error = answer["error"].to_string();
        assert!(error.contains(name) && error.contains(value), "{body}: {error}");
    };
    for (body, name, value) in &creates {
        refused("create", body, name, value);
    }
    assert_eq!(fs::read_dir(tasks_dir.join("@sprints")).unwrap().count(), 0, "a refused create writes nothing");

    let sprint = format!("plan:\n  label: One\nactual:\n  started_at: {START}\n");
    seed(&tasks_dir, &sprint);
    creates.push((json!({"actual_started_at": "garbage"}), "actual_started_at", "garbage"));
    creates.push((json!({"actual_closed_at": BEFORE_START}), "actual_closed_at", BEFORE_START));
    for (mut body, name, value) in creates {
        body["sprint"] = json!(1);
        refused("update", &body, name, value);
    }
    assert_eq!(stored(&tasks_dir), sprint, "a refused update writes nothing");

    let (status, answer) = rest("/api/sprints/update", &json!({"sprint": 1, "starts_at": "next monday"}));
    assert_eq!(status, 200, "{answer}");
    assert!(time::parse_rfc3339(&field(&tasks_dir, "plan", "starts_at").unwrap()).is_ok());
}

#[test]
fn an_old_broken_sprint_can_be_renamed_repaired_and_cleared() {
    let (tmp, tasks_dir) = workspace();
    let broken =
        "plan:\n  label: Old\n  starts_at: garbage\n  length: banana\n  overdue_after: xx\nactual:\n  started_at: 2026-12-10\n  closed_at: 2026-12-01\n";
    seed(&tasks_dir, broken);
    let (ok, out) = cli(&tmp, &["--format", "json", "sprint", "show", "1"]);
    assert!(ok && out.contains("unparseable_timestamp"), "it loads and warns: {out}");

    let (ok, out) = cli(&tmp, &["sprint", "update", "1", "--label", "Renamed"]);
    assert!(ok, "{out}");
    let renamed = stored(&tasks_dir);
    for kept in ["label: Renamed", "starts_at: garbage", "length: banana", "overdue_after: xx", "closed_at: 2026-12-01"] {
        assert!(renamed.contains(kept), "{kept}: {renamed}");
    }
    // An end is only held against a start that can be read.
    let (ok, out) = cli(&tmp, &["sprint", "update", "1", "--ends-at", "2026-12-24"]);
    assert!(ok, "{out}");
    let (ok, out) = cli(&tmp, &["sprint", "update", "1", "--starts-at", "", "--ends-at", "", "--overdue-after", "", "--actual-closed-at", ""]);
    assert!(ok, "{out}");
    let cleared = stored(&tasks_dir);
    for gone in ["starts_at", "ends_at", "overdue_after", "closed_at"] {
        assert!(!cleared.contains(gone), "{gone}: {cleared}");
    }
}

#[test]
fn a_planned_end_may_come_before_the_actual_start() {
    let (tmp, tasks_dir) = workspace();
    seed(&tasks_dir, "plan:\n  starts_at: 2026-11-01\n  ends_at: 2026-11-14\n");
    let (ok, out) = cli(&tmp, &["sprint", "update", "1", "--actual-started-at", "2026-11-20"]);
    assert!(ok, "{out}");
    let (ok, out) = cli(&tmp, &["sprint", "update", "1", "--ends-at", "2026-11-15"]);
    assert!(ok, "{out}");
}

#[test]
fn bad_configured_defaults_do_not_block_a_create() {
    let (tmp, tasks_dir) = workspace();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\nsprints:\n  defaults:\n    length: banana\n    overdue_after: xx\n").unwrap();
    let (ok, out) = cli(&tmp, &["sprint", "create", "--label", "One", "--starts-at", "2026-12-20"]);
    assert!(ok, "{out}");
    assert_eq!(field(&tasks_dir, "plan", "starts_at").as_deref(), Some("2026-12-20"));
}
