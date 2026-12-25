//! DEV-1605, DEV-1789: an effort that is no finite number, or that would be
//! saved as another value than typed, is refused on every way in.
//!
//! The rule sits in `utils::effort` and the task service applies it, so the
//! CLI, REST and MCP refuse the same values and write nothing. A ticket that
//! already holds such a value stays readable and editable.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use lotar::utils::effort::parse_effort;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Efforts nobody may set, each with what the refusal says.
const REFUSED: [(&str, &str); 21] = [
    ("nan", "finite"),
    ("inf", "finite"),
    ("infinity", "finite"),
    ("inf h", "finite"),
    ("nanpt", "finite"),
    ("1e999h", "finite"),
    ("1e999 h", "finite"),
    ("1e308w", "finite"),
    ("1e308h 1e308h", "finite"),
    ("-2h", "negative"),
    ("banana", "unrecognized"),
    ("+1h", "full value, such as 2.5h"),
    ("+ 1h", "full value, such as 2.5h"),
    ("+3", "full value, such as 2.5h"),
    ("1 2", "'1' has no unit"),
    ("1h 30", "'30' has no unit"),
    ("0.004h", "rounds to 0"),
    ("0.2m", "rounds to 0"),
    ("0.001", "rounds to 0"),
    ("1e-20pt", "rounds to 0"),
    ("1h30m", "such as 1h 30m"),
];

fn workspace(effort: &str) -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
    let task = |title: &str, effort: &str| format!("title: {title}\nstatus: Todo\npriority: Medium\ntype: Feature\neffort: {effort}\n");
    fs::write(tasks_dir.join("DEMO/1.yml"), task("One", effort)).unwrap();
    fs::write(tasks_dir.join("DEMO/2.yml"), task("Two", "3pt")).unwrap();
    (tmp, tasks_dir)
}

fn stored(tasks_dir: &Path) -> String {
    fs::read_to_string(tasks_dir.join("DEMO/1.yml")).unwrap()
}

fn ticket_count(tasks_dir: &Path) -> usize {
    fs::read_dir(tasks_dir.join("DEMO")).unwrap().filter(|entry| entry.as_ref().unwrap().path().extension().is_some_and(|ext| ext == "yml")).count()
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

fn mcp(tool: &str, arguments: &Value) -> String {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}).to_string();
    lotar::mcp::server::handle_json_line(&line)
}

#[test]
fn the_parser_refuses_what_is_no_finite_amount_and_keeps_the_rest() {
    for (value, reason) in REFUSED {
        let err = parse_effort(value).expect_err(value);
        assert!(err.contains(reason), "{value}: {err}");
    }
    for (value, canonical) in [
        ("1.5h", "1.50h"),
        ("90m", "1.50h"),
        ("90 min", "1.50h"),
        ("1d 4h", "12.00h"),
        ("1 week", "40.00h"),
        ("3", "3pt"),
        ("3pt", "3pt"),
        ("2.5 points", "2.50pt"),
        ("0", "0pt"),
        ("0h", "0.00h"),
        ("0.005001h", "0.01h"),
        ("0.003h 0.003h", "0.01h"),
        ("1 hr 30 min", "1.50h"),
        ("1d 2h", "10.00h"),
        ("1h 30m", "1.50h"),
        ("1e20", "100000000000000000000pt"),
    ] {
        assert_eq!(parse_effort(value).map(|parsed| parsed.canonical).as_deref(), Ok(canonical), "{value}");
    }
}

#[test]
fn cli_refuses_them_and_writes_nothing() {
    let (tmp, tasks_dir) = workspace("2.00h");
    let before = stored(&tasks_dir);
    for (value, reason) in REFUSED {
        let flag = format!("--effort={value}");
        for args in [vec!["add", "New", &flag], vec!["edit", "DEMO-1", &flag], vec!["effort", "DEMO-1", "--", value]] {
            let (ok, out) = cli(&tmp, &args);
            assert!(!ok && out.contains(reason), "{args:?}: {out}");
        }
    }
    assert_eq!(stored(&tasks_dir), before);
    assert_eq!(ticket_count(&tasks_dir), 2);
}

#[test]
fn rest_and_mcp_refuse_them_and_write_nothing() {
    let (_tmp, tasks_dir) = workspace("2.00h");
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let before = stored(&tasks_dir);
    for (value, reason) in REFUSED {
        for (path, body) in [("add", json!({"title": "New", "effort": value})), ("update", json!({"id": "DEMO-1", "effort": value}))] {
            let (status, answer) = rest(&format!("/api/tasks/{path}"), &body);
            assert_eq!(status, 400, "{path} {value}: {answer}");
            assert!(answer.to_string().contains(reason), "{path} {value}: {answer}");
        }
        let option = json!({"key": "a", "label": "Take it", "set": {"effort": value}});
        let (status, answer) = rest("/api/tasks/comment", &json!({"id": "DEMO-1", "text": "Which?", "question": {"options": [option]}}));
        assert!(status == 400 && answer.to_string().contains(reason), "question {value}: {status} {answer}");
        for (tool, arguments) in
            [("task_create", json!({"title": "New", "effort": value})), ("task_update", json!({"id": "DEMO-1", "patch": {"effort": value}}))]
        {
            let answer = mcp(tool, &arguments);
            assert!(answer.contains("Validation failed") && answer.contains(reason), "{tool} {value}: {answer}");
        }
    }
    assert_eq!(stored(&tasks_dir), before);
    assert_eq!(ticket_count(&tasks_dir), 2);
}

/// A filter bound is compared, not saved, so it may be smaller than the
/// smallest effort a ticket can hold.
#[test]
fn a_filter_takes_a_bound_that_rounds_to_zero_but_no_plus() {
    let (tmp, _tasks_dir) = workspace("0.01h");
    let (ok, out) = cli(&tmp, &["list", "--effort-min", "0.004h"]);
    assert!(ok && out.contains("DEMO-1") && !out.contains("DEMO-2"), "{out}");
    let (ok, out) = cli(&tmp, &["list", "--effort-min", "+1h"]);
    assert!(!ok && out.contains("Invalid effort_min"), "{out}");
}

#[test]
fn a_ticket_that_holds_one_stays_editable_and_counts_as_zero() {
    for held in ["NaNpt", "infh", "infpt", "+1h", "1 2", "0.004h", "1h30m"] {
        let (tmp, tasks_dir) = workspace(held);
        let (ok, out) = cli(&tmp, &["--format", "json", "stats", "effort", "--by", "status"]);
        assert!(ok, "{out}");
        let stats: Value = serde_json::from_str(&out).unwrap_or_else(|err| panic!("{err}: {out}"));
        assert_eq!((&stats["items"][0]["points"], &stats["items"][0]["hours"]), (&json!(3.0), &json!(0.0)), "{held}: {out}");

        let (ok, out) = cli(&tmp, &["edit", "DEMO-1", "--title", "Renamed"]);
        assert!(ok, "{out}");
        assert!(stored(&tasks_dir).contains("Renamed") && stored(&tasks_dir).contains(held), "{}", stored(&tasks_dir));

        // A client that sends the whole ticket back leaves the effort as it is.
        let guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
        let (status, answer) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "title": "Again", "effort": held}));
        assert_eq!(status, 200, "{answer}");
        assert!(stored(&tasks_dir).contains("Again") && stored(&tasks_dir).contains(held), "{}", stored(&tasks_dir));
        drop(guard);

        let (ok, out) = cli(&tmp, &["effort", "DEMO-1", "4h"]);
        assert!(ok, "{out}");
        assert!(stored(&tasks_dir).contains("effort: 4.00h"), "{}", stored(&tasks_dir));
    }
}
