//! DEV-300: `config show` prints reviewers and the sync/agent settings, an
//! unset variable name is not sent as a token, and a sync with failed items
//! exits non-zero with status `partial`. DEV-1569: a pull whose local writes
//! fail reports them and never imports an issue twice.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

fn lotar(dir: &std::path::Path, home: &std::path::Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(dir);
    cmd.env("LOTAR_DEFAULT_REPORTER", "tester").env("HOME", home).env("LOTAR_IGNORE_HOME_CONFIG", "0");
    cmd
}

/// Answers every HTTP request with 500 until the test ends.
pub(super) fn failing_server() -> String {
    server(|| ("500 Internal Server Error", "{\"message\":\"stub failure\"}".into()))
}

/// Answers every HTTP request with the status and body `reply` gives, until the test ends.
fn server(reply: impl Fn() -> (&'static str, String) + Send + 'static) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; length];
            let _ = reader.read_exact(&mut body);
            let (status, reply) = reply();
            let mut stream = reader.into_inner();
            let _ =
                write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", reply.len(), reply);
        }
    });
    url
}

fn sync_workspace(token_env: &str, api_url: &str) -> TestFixtures {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    std::fs::create_dir_all(root.join(".tasks")).unwrap();
    std::fs::write(
        root.join(".tasks/config.yml"),
        "default:\n  project: GH\nremotes:\n  origin:\n    provider: github\n    repo: acme/demo\n    auth_profile: fixture\n    mapping:\n      title: title\n",
    )
    .unwrap();
    std::fs::write(
        root.join(".lotar"),
        format!("auth_profiles:\n  fixture:\n    provider: github\n    method: token\n    token_env: {token_env}\n    api_url: {api_url}\n"),
    )
    .unwrap();
    std::fs::set_permissions(root.join(".lotar"), std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let out = lotar(root, root).output_of(&["add", "push me", "-p", "GH"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    fixtures
}

#[test]
fn config_show_prints_reviewers_and_sync_settings() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    lotar(root, root).output_of(&["add", "a", "-p", "REV"]);
    let set = lotar(root, root).output_of(&["config", "set", "review.reviewers", "alice,bob", "--project", "REV"]);
    assert!(set.status.success(), "{}", String::from_utf8_lossy(&set.stderr));
    let shown = lotar(root, root).output_of(&["config", "show", "--project", "REV"]);
    let text = String::from_utf8_lossy(&shown.stdout);
    assert!(text.contains("review:\n  reviewers:\n    - alice\n    - bob"), "{text}");

    let full = lotar(root, root).output_of(&["config", "show", "--full"]);
    let text = String::from_utf8_lossy(&full.stdout);
    assert!(text.contains("sync:\n  reports_dir: '@reports'"), "{text}");
    assert!(text.contains("agent:\n  context_enabled: true"), "{text}");
}

#[test]
fn an_unset_variable_name_is_not_sent_as_the_token() {
    let fixtures = sync_workspace("LOTAR_DEV300_UNSET_TOKEN", "http://127.0.0.1:9");
    let root = fixtures.get_temp_path();
    let out = lotar(root, root).output_of(&["push", "origin"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Environment variable 'LOTAR_DEV300_UNSET_TOKEN' is not set"), "{stderr}");
}

#[test]
fn a_sync_with_failed_items_exits_non_zero() {
    let url = failing_server();
    let fixtures = sync_workspace("dev300-fake-token", &url);
    let root = fixtures.get_temp_path();

    let out = lotar(root, root).output_of(&["push", "origin", "--format", "json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "{stdout}");
    let json_line = stdout.lines().find(|line| line.contains("\"summary\"")).unwrap_or_else(|| panic!("{stdout}"));
    let value: serde_json::Value = serde_json::from_str(json_line).unwrap();
    assert_eq!(value["status"], "partial", "{value}");
    assert_eq!(value["summary"]["failed"], 1, "{value}");

    // Text output, in a fresh workspace: the failed create above leaves a
    // pending-creation journal that blocks retries on purpose.
    let fixtures = sync_workspace("dev300-fake-token", &url);
    let root = fixtures.get_temp_path();
    let text = lotar(root, root).output_of(&["push", "origin"]);
    assert_eq!(text.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&text.stderr).contains("1 failed item"), "{}", String::from_utf8_lossy(&text.stderr));
}

/// DEV-2170: GitHub's secondary limit is a 403 that says when to retry.
#[test]
fn a_rate_limited_push_keeps_what_it_did_and_blocks_nothing() {
    let requests = Arc::new(Mutex::new(0));
    let sent = requests.clone();
    let url = server(move || {
        let mut sent = sent.lock().unwrap();
        *sent += 1;
        if *sent == 1 { ("200 OK", json!({"number": 1}).to_string()) } else { ("403 Forbidden\r\nretry-after: 60", "{}".into()) }
    });
    let fixtures = sync_workspace("dev2170-fake-token", &url);
    let root = fixtures.get_temp_path();
    for title in ["two", "three", "four"] {
        assert!(lotar(root, root).output_of(&["add", title, "-p", "GH"]).status.success());
    }

    let out = lotar(root, root).output_of(&["push", "origin", "--format", "json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout.lines().find(|line| line.contains("\"summary\"")).unwrap_or_else(|| panic!("{stdout}{}", String::from_utf8_lossy(&out.stderr)));
    let value: Value = serde_json::from_str(line).unwrap();
    assert_eq!(out.status.code(), Some(1), "{value}");
    assert_eq!((&value["status"], &value["summary"]["created"], &value["summary"]["failed"]), (&"partial".into(), &1.into(), &1.into()), "{value}");
    assert_eq!(value["warnings"].to_string().matches("retry in 60 s").count(), 1, "{value}");
    assert_eq!(*requests.lock().unwrap(), 2, "nothing is sent after the limit");
    assert_eq!(std::fs::read_to_string(root.join(".tasks/.sync-pending.json")).unwrap(), "[]");
    let stored = value["report"]["stored_path"].as_str().unwrap_or_else(|| panic!("no stored report: {value}"));
    let report: Value = serde_yaml_ng::from_str(&std::fs::read_to_string(root.join(".tasks/@reports").join(stored)).unwrap()).unwrap();
    assert_eq!((entries(&report, "created").len(), entries(&report, "failed").len()), (1, 1), "{report}");
}

/// DEV-1912: the title is saved, but Jira has no way to the wanted status.
#[test]
fn a_push_whose_jira_status_change_is_refused_exits_non_zero() {
    let url = server(|| ("200 OK", json!({"id": "1", "key": "ENG-1", "fields": {"summary": "Old"}, "transitions": []}).to_string()));
    let fixtures = sync_workspace("dev1912-fake-token", &url);
    let root = fixtures.get_temp_path();
    std::fs::write(
        root.join(".tasks/config.yml"),
        "default:\n  project: GH\nremotes:\n  origin:\n    provider: jira\n    project: ENG\n    auth_profile: fixture\n    mapping:\n      title: summary\n      status: status\n",
    )
    .unwrap();
    let home = root.join(".lotar");
    let profile = std::fs::read_to_string(&home).unwrap().replace("provider: github", "provider: jira");
    std::fs::write(&home, profile).unwrap();
    let ticket = root.join(".tasks/GH/1.yml");
    let linked = std::fs::read_to_string(&ticket).unwrap() + "references:\n  - jira: ENG-1\n";
    std::fs::write(&ticket, linked).unwrap();

    let out = lotar(root, root).output_of(&["push", "origin", "--format", "json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout.lines().find(|line| line.contains("\"summary\"")).unwrap_or_else(|| panic!("{stdout}{}", String::from_utf8_lossy(&out.stderr)));
    let value: Value = serde_json::from_str(line).unwrap();
    assert_eq!(out.status.code(), Some(1), "{value}");
    assert_eq!((&value["status"], &value["summary"]["updated"], &value["summary"]["failed"]), (&"partial".into(), &0.into(), &1.into()), "{value}");
    assert!(value["warnings"].to_string().contains("ENG-1 updated, status not set"), "{value}");
}

/// A workspace that pulls the served issues, with the milestone as the version field `fixed_in`: a milestone that is
/// no version makes saving that ticket fail.
fn pull_workspace(issues: &Arc<Mutex<Value>>) -> TestFixtures {
    let served = issues.clone();
    let url = server(move || ("200 OK", served.lock().unwrap().to_string()));
    let fixtures = sync_workspace("dev1569-fake-token", &url);
    let config = fixtures.get_temp_path().join(".tasks/config.yml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("      fixed_in: milestone\nsync:\n  write_reports: true\ncustom:\n  fields:\n    - { name: fixed_in, type: version }\n");
    std::fs::write(config, text).unwrap();
    fixtures
}

fn issue(number: u32, title: &str, milestone: &str) -> Value {
    json!({"number": number, "title": title, "state": "open", "milestone": {"number": 1, "title": milestone}})
}

/// Pull, and return whether it succeeded, its JSON response and the report it stored.
fn pull(root: &Path) -> (bool, Value, Value) {
    let out = lotar(root, root).output_of(&["pull", "origin", "--format", "json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout.lines().find(|line| line.contains("\"summary\"")).unwrap_or_else(|| panic!("{stdout}{}", String::from_utf8_lossy(&out.stderr)));
    let response: Value = serde_json::from_str(line).unwrap();
    let stored = response["report"]["stored_path"].as_str().unwrap_or_else(|| panic!("no stored report: {response}"));
    let report = std::fs::read_to_string(root.join(".tasks/@reports").join(stored)).unwrap_or_else(|err| panic!("{stored}: {err}"));
    (out.status.success(), response, serde_yaml_ng::from_str(&report).unwrap())
}

/// The report's entries with this status.
fn entries<'a>(report: &'a Value, status: &str) -> Vec<&'a Value> {
    report["entries"].as_array().unwrap().iter().filter(|entry| entry["status"] == status).collect()
}

/// The titles of the project's tickets, sorted.
fn titles(root: &Path) -> Vec<String> {
    let storage = lotar::storage::manager::Storage::new(&root.join(".tasks"));
    let tasks = lotar::services::task_service::TaskService::list(&storage, &Default::default());
    let mut titles: Vec<_> = tasks.into_iter().map(|(_, task)| task.title).collect();
    titles.sort();
    titles
}

#[test]
fn a_pull_that_cannot_update_one_ticket_still_updates_the_others() {
    let issues = Arc::new(Mutex::new(json!([issue(1, "one", "v1.0.0"), issue(2, "two", "v1.0.0"), issue(3, "three", "v1.0.0")])));
    let fixtures = pull_workspace(&issues);
    let root = fixtures.get_temp_path();
    let (ok, response, _) = pull(root);
    assert!(ok && response["summary"]["created"] == 3, "{response}");

    // The failing issue sits between two good ones, so the pull has to go on after it.
    *issues.lock().unwrap() = json!([issue(1, "one new", "v1.1.0"), issue(2, "two new", "someday"), issue(3, "three new", "v1.1.0")]);
    let (ok, response, report) = pull(root);
    assert!(!ok, "a partial pull exits non-zero: {response}");
    assert_eq!((&response["status"], &response["summary"]["updated"], &response["summary"]["failed"]), (&"partial".into(), &2.into(), &1.into()));
    let failed = entries(&report, "failed");
    assert_eq!(failed.len(), 1, "{report}");
    assert_eq!(failed[0]["reference"], "acme/demo#2");
    let reason = failed[0]["message"].as_str().unwrap();
    assert!(reason.contains("Failed to update local task") && reason.contains("someday"), "{reason}");
    assert_eq!(titles(root), ["one new", "push me", "three new", "two"], "the failed ticket keeps its old title");
}

#[test]
fn a_pull_whose_ticket_the_project_refuses_fails_alone_and_is_tried_again() {
    // DEV-1984: refused before anything is written, so there is nothing to reconcile by hand.
    for (refused, reason, fixed) in
        [(issue(1, "one", "someday"), "someday", issue(1, "one", "v1.0.0")), (issue(1, " ", "v1.0.0"), "Title cannot be empty", issue(1, "one", "v1.0.0"))]
    {
        let issues = Arc::new(Mutex::new(json!([refused, issue(2, "two", "v1.0.0")])));
        let fixtures = pull_workspace(&issues);
        let root = fixtures.get_temp_path();
        let journal = || std::fs::read_to_string(root.join(".tasks/.sync-pending.json")).unwrap();
        // The second pull finds the issue still refused.
        for _ in 0..2 {
            let (ok, response, report) = pull(root);
            assert!(!ok && response["status"] == "partial", "a partial pull exits non-zero: {response}");
            let warnings = response["warnings"].to_string();
            assert!(!warnings.contains("Indeterminate"), "{response}");
            assert!(warnings.contains("Failed to create local task for GitHub issue acme/demo#1: "), "{response}");
            let failed = entries(&report, "failed");
            assert_eq!(failed.len(), 1, "{report}");
            assert_eq!(failed[0]["reference"], "acme/demo#1");
            let message = failed[0]["message"].as_str().unwrap();
            assert!(message.contains("Failed to create local task") && message.contains(reason), "{message}");
            assert_eq!(titles(root), ["push me", "two"]);
            assert_eq!(journal(), "[]", "no entry is left for the refused ticket");
        }

        // A pending entry would stop this push too, also as a dry run.
        let push = lotar(root, root).output_of(&["push", "origin", "--task", "GH-2", "--dry-run"]);
        assert!(push.status.success(), "{}", String::from_utf8_lossy(&push.stderr));

        *issues.lock().unwrap() = json!([fixed, issue(2, "two", "v1.0.0")]);
        let (ok, response, _) = pull(root);
        assert!(ok && response["summary"]["created"] == 1, "{response}");
        assert_eq!(titles(root), ["one", "push me", "two"]);
    }
}

/// The exit code and standard error of a push of one ticket.
fn push_one(root: &Path, id: &str) -> (Option<i32>, String) {
    let out = lotar(root, root).output_of(&["push", "origin", "--task", id]);
    (out.status.code(), String::from_utf8_lossy(&out.stderr).into())
}

/// DEV-2262: one ticket the push can't link is no reason to keep the others back.
#[test]
fn a_read_only_ticket_fails_alone() {
    let requests = Arc::new(Mutex::new(0));
    let sent = requests.clone();
    let url = server(move || {
        let mut sent = sent.lock().unwrap();
        *sent += 1;
        ("200 OK", json!({"number": *sent}).to_string())
    });
    let fixtures = sync_workspace("dev2262-fake-token", &url);
    let root = fixtures.get_temp_path();
    for title in ["two", "three"] {
        assert!(lotar(root, root).output_of(&["add", title, "-p", "GH"]).status.success());
    }
    let read_only = std::os::unix::fs::PermissionsExt::from_mode(0o444);
    std::fs::set_permissions(root.join(".tasks/GH/2.yml"), read_only).unwrap();

    let out = lotar(root, root).output_of(&["push", "origin", "--format", "json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout.lines().find(|line| line.contains("\"summary\"")).unwrap_or_else(|| panic!("{stdout}{}", String::from_utf8_lossy(&out.stderr)));
    let value: Value = serde_json::from_str(line).unwrap();
    assert_eq!(out.status.code(), Some(1), "{value}");
    assert_eq!((&value["status"], &value["summary"]["created"], &value["summary"]["failed"]), (&"partial".into(), &2.into(), &1.into()), "{value}");
    assert!(value["warnings"].to_string().contains("GH-2: IO error: Permission denied"), "{value}");
    assert_eq!(*requests.lock().unwrap(), 2, "no issue is created for it");
    let stored = value["report"]["stored_path"].as_str().unwrap_or_else(|| panic!("no stored report: {value}"));
    let report: Value = serde_yaml_ng::from_str(&std::fs::read_to_string(root.join(".tasks/@reports").join(stored)).unwrap()).unwrap();
    let failed = entries(&report, "failed");
    assert_eq!((failed.len(), &failed[0]["task_id"]), (1, &"GH-2".into()), "{report}");

    let (code, stderr) = push_one(root, "GH-2");
    assert!(code == Some(1) && stderr.contains("Permission denied"), "{stderr}");
}

/// DEV-2262: a push of one ticket names what is wrong with it, or follows it to its new project.
#[test]
fn a_push_of_one_ticket_says_why_it_cannot_send_it() {
    let requests = Arc::new(Mutex::new(0));
    let sent = requests.clone();
    let url = server(move || {
        *sent.lock().unwrap() += 1;
        ("200 OK", json!({"number": 1}).to_string())
    });
    let fixtures = sync_workspace("dev2262-fake-token", &url);
    let root = fixtures.get_temp_path();
    std::fs::create_dir_all(root.join(".tasks/OPS")).unwrap();
    for args in [["add", "two", "-p", "GH"], ["add", "three", "-p", "GH"], ["add", "other", "-p", "OPS"]] {
        assert!(lotar(root, root).output_of(&args).status.success());
    }
    let mut storage = lotar::storage::manager::Storage::new(&root.join(".tasks"));
    use lotar::services::task_service::TaskService;
    assert!(TaskService::delete(&mut storage, "GH-1", None).unwrap());
    TaskService::archive_with_receipt(&mut storage, "GH-2", None, true).unwrap();
    let request = lotar::api_types::TaskMoveRequest { id: "GH-3".into(), project: "OPS".into(), ..Default::default() };
    TaskService::move_task(&mut storage, &request).unwrap();

    let (code, stderr) = push_one(root, "GH-1");
    assert!(code == Some(1) && stderr.contains("Task not found: GH-1"), "{stderr}");
    let (code, stderr) = push_one(root, "GH-2");
    assert!(code == Some(1) && stderr.contains("Task 'GH-2' is archived and read-only"), "{stderr}");
    assert_eq!(*requests.lock().unwrap(), 0, "no issue is created that can't be linked");
    let (code, stderr) = push_one(root, "GH-3");
    assert_eq!(code, Some(0), "{stderr}");
    assert!(std::fs::read_to_string(root.join(".tasks/OPS/2.yml")).unwrap().contains("acme/demo#1"));
}
