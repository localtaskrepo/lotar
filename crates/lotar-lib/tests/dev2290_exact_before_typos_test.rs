//! DEV-2290: a search word that a searched task contains finds only the tasks
//! that contain it; one that none contains still tolerates typos. The same on
//! the command line, over several repos, REST, MCP and the quick lookup.

use crate::common;
use common::cli::{Run, lotar_in};
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const TASKS: [(u32, &str); 6] = [
    (1, "title: Show a hint\nstatus: Todo\n"),
    (2, "title: Lint into CI\nstatus: Todo\n"),
    (3, "title: Internal notes\nstatus: Done\n"),
    (4, "title: Print the page\nstatus: Done\ndescription: Hints for the login\n"),
    (5, "title: Redirect after login\nstatus: Todo\n"),
    (6, "title: Point \"hnt\" out\nstatus: Todo\n"),
];

fn folder(root: &Path, repo: &str, config: &str, tasks: &[(u32, &str)]) -> PathBuf {
    let dir = root.join(repo).join(".tasks");
    let project = repo.to_uppercase();
    std::fs::create_dir_all(dir.join(&project)).unwrap();
    std::fs::write(dir.join("config.yml"), format!("default:\n  project: {project}\nissue:\n  states: [Todo, Done]\n{config}")).unwrap();
    for (number, fields) in tasks {
        let at = format!("2026-01-0{number}T00:00:00Z");
        let yaml = format!("{fields}priority: Medium\ntype: Feature\ncreated: {at}\nmodified: {at}\n");
        std::fs::write(dir.join(&project).join(format!("{number}.yml")), yaml).unwrap();
    }
    dir
}

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = folder(tmp.path(), "app", "", &TASKS);
    (tmp, dir)
}

fn numbers(tasks: &Value) -> Vec<u32> {
    let number = |task: &Value| task["id"].as_str().unwrap().rsplit_once('-').unwrap().1.parse().unwrap();
    let mut numbers: Vec<u32> = tasks.as_array().unwrap_or_else(|| panic!("no tasks: {tasks}")).iter().map(number).collect();
    numbers.sort_unstable();
    numbers
}

fn cli(dir: &Path, args: &[&str]) -> Value {
    let mut cmd = lotar_in(dir.parent().unwrap());
    cmd.env("LOTAR_TEST_MODE", "1").env_remove("LOTAR_TASKS_DIR").arg("--tasks-dir").arg(dir);
    cmd.json_ok(&[&["--format", "json", "list"], args].concat())["tasks"].take()
}

fn rest(path: &str, query: &[(&str, &str)]) -> Value {
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let query = query.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect();
    let response = api.handle_request(&HttpRequest { method: "GET".into(), path: path.into(), query, headers: Default::default(), body: Vec::new() });
    assert_eq!(response.status, 200, "{}", String::from_utf8_lossy(&response.body));
    serde_json::from_slice::<Value>(&response.body).unwrap()["data"].take()
}

fn mcp(params: Value) -> Value {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "task/list", "params": params});
    let response: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&request.to_string())).unwrap();
    let text = response["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{response}"));
    serde_json::from_str::<Value>(text).unwrap()["tasks"].take()
}

/// Search text, status filter, and the tasks found.
const SEARCHES: [(&str, Option<&str>, &[u32]); 12] = [
    // Tasks 2, 3 and 6 only have words like it.
    ("hint", None, &[1, 4]),
    ("hnit", None, &[1, 4, 6]),
    // Only the title counts for `title:`, and "Hints" is in a description.
    ("title:hint", None, &[1]),
    ("title:hint", Some("Done"), &[3]),
    // Task 1 is not searched here, but task 4 has "Hints".
    ("hint", Some("Done"), &[4]),
    // Each word on its own: only the mistyped one tolerates typos.
    ("redirct login", None, &[5]),
    ("hint logni", None, &[4]),
    // An excluded task is not searched either.
    ("title:hint -show", None, &[2, 3, 6]),
    // Never tolerant: phrases, patterns, exclusions.
    ("\"hnit\"", None, &[]),
    ("/hnit/", None, &[]),
    ("-hnit", Some("Done"), &[3, 4]),
    ("-hint", None, &[2, 3, 5, 6]),
];

#[test]
fn a_word_that_a_task_contains_finds_no_similar_words() {
    let (_tmp, dir) = fixture();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", dir.to_str().unwrap());
    for (text, status, expected) in SEARCHES {
        let status_term = status.map(|status| format!("status:{status}"));
        let mut args: Vec<&str> = status_term.as_deref().into_iter().collect();
        args.extend(["--", text]);
        assert_eq!(numbers(&cli(&dir, &args)), expected, "command line: {text} {status:?}");

        let mut query = vec![("q", text)];
        query.extend(status.map(|status| ("status", status)));
        assert_eq!(numbers(&rest("/api/tasks/list", &query)["tasks"]), expected, "REST: {text} {status:?}");

        let mut params = json!({"search": text});
        if let Some(status) = status {
            params["status"] = json!(status);
        }
        assert_eq!(numbers(&mcp(params)), expected, "MCP: {text} {status:?}");
    }
}

#[test]
fn repos_listed_together_decide_together() {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let app = folder(tmp.path(), "app", "repos:\n  web: ../web\n", &[(1, "title: Lint into CI\nstatus: Todo\n")]);
    folder(tmp.path(), "web", "", &[(2, "title: Show a hint\nstatus: Todo\n"), (3, "title: Internal notes\nstatus: Todo\n")]);
    assert_eq!(numbers(&cli(&app, &["--all-repos", "hint"])), [2]);
    assert_eq!(numbers(&cli(&app, &["--all-repos", "hnit"])), [2]);
    assert_eq!(numbers(&cli(&app, &["hint"])), [1], "alone, the first repo has no exact match");
    assert_eq!(numbers(&cli(&app, &["--all-repos", "--sort-by", "relevance", "hint"])), [2]);
}

#[test]
fn the_quick_lookup_follows_the_rule_after_id_matches() {
    let (_tmp, dir) = fixture();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", dir.to_str().unwrap());
    let suggested = |text: &str| -> Vec<String> {
        let found = rest("/api/tasks/suggest", &[("q", text), ("limit", "20")]);
        let tasks = found.as_array().cloned().unwrap_or_else(|| panic!("no tasks: {found}"));
        tasks.iter().map(|task| task["id"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(suggested("hint"), ["APP-1", "APP-4"]);
    assert_eq!(suggested("hnit").len(), 3);
    assert_eq!(suggested("APP-3")[0], "APP-3");
}

#[test]
fn a_backlog_decides_over_its_own_tasks() {
    let (_tmp, dir) = fixture();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", dir.to_str().unwrap());
    std::fs::create_dir_all(dir.join("@sprints")).unwrap();
    std::fs::write(dir.join("@sprints/1.yml"), "tasks:\n  - APP-6\n").unwrap();
    // Only task 6 says "point", and it is in a sprint; "Print" is one edit away.
    assert_eq!(numbers(&rest("/api/tasks/list", &[("q", "point")])["tasks"]), [6]);
    assert_eq!(numbers(&rest("/api/sprints/backlog", &[("q", "point")])["tasks"]), [4]);
}
