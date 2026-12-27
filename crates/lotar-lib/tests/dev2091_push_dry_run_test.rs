//! DEV-2091: a push dry run with credentials reads the remote, so it counts what the real push does; without them it
//! works offline and says that it compared nothing.
#![cfg(unix)]

use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;

const PROVIDERS: [&str; 2] = ["jira", "github"];
const NOT_AN_ACCOUNT: &str = "is not an accountId";

/// The requests a remote got, as `METHOD /path?query`.
type Requests = Arc<Mutex<Vec<String>>>;

/// A remote whose issue 1 matches its task, issue 2 has another title, issue 3 is gone and issue 4 never answers.
fn remote() -> (String, Requests) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Requests::default();
    let log = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let (mut first, mut line, mut length) = (String::new(), String::new(), 0);
            let _ = reader.read_line(&mut first);
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or(0);
                }
                line.clear();
            }
            let _ = reader.read_exact(&mut vec![0; length]);
            let request = first.trim().trim_end_matches(" HTTP/1.1").to_string();
            log.lock().unwrap().push(request.clone());
            let Some((status, body)) = reply(&request) else { continue };
            let body = body.to_string();
            let _ = write!(reader.into_inner(), "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    (url, requests)
}

fn reply(request: &str) -> Option<(u16, Value)> {
    let (method, path) = request.split_once(' ').unwrap();
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let answer = match path {
        "/rest/api/3/user/search" if query.contains("al%40x.y") => json!([{"accountId": "557058:al", "displayName": "Al", "emailAddress": "al@x.y"}]),
        "/rest/api/3/user/search" => json!([]),
        "/rest/api/3/project/ENG" => json!({"id": "1"}),
        "/rest/api/3/issuetype/project" => json!([{"name": "Task"}]),
        _ if method != "GET" => json!({}),
        _ => {
            let number = path.rsplit(['-', '/']).next().unwrap().parse::<u64>().unwrap_or(0);
            let title = match number {
                1 => "Ticket 1",
                2 => "Another title",
                4 => return None,
                _ => return Some((404, json!({"message": "gone"}))),
            };
            let user = json!({"accountId": "557058:al", "displayName": "Al"});
            json!({"number": number, "title": title, "assignees": [{"login": "al@x.y"}], "fields": {"summary": title, "assignee": user}})
        }
    };
    Some((200, answer))
}

struct Workspace {
    tmp: tempfile::TempDir,
    tasks: PathBuf,
}

/// TP-1 and so on, each linked to the issue of its number, with a title and an assignee to push.
fn workspace(provider: &str, assignees: &[&str], auth_profile: &str, profile: &str) -> Workspace {
    let tmp = tempfile::tempdir().unwrap();
    let ws = Workspace { tasks: tmp.path().join(".tasks"), tmp };
    let (destination, title, assignee) = if provider == "jira" { ("project: ENG", "summary", "assignee") } else { ("repo: acme/demo", "title", "assignees") };
    write(
        &ws.tasks.join("config.yml"),
        &format!(
            "default:\n  project: TP\nremotes:\n  r:\n    provider: {provider}\n    {destination}\n{auth_profile}    mapping:\n      title: {title}\n      assignee: {assignee}\n"
        ),
    );
    for (number, assignee) in (1..).zip(assignees) {
        let reference = if provider == "jira" { format!("jira: ENG-{number}") } else { format!("github: acme/demo#{number}") };
        write(
            &ws.tasks.join(format!("TP/{number}.yml")),
            &format!(
                "title: Ticket {number}\nstatus: Todo\npriority: Medium\ntype: Feature\nassignee: {assignee}\ncreated: 2026-12-01T00:00:00Z\nreferences:\n  - {reference}\n"
            ),
        );
    }
    let home = ws.tmp.path().join(".lotar");
    write(&home, profile);
    std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    ws
}

fn profile(provider: &str, url: &str, token: &str, email: &str) -> String {
    format!("auth_profiles:\n  fixture:\n    provider: {provider}\n    token_env: {token}\n    email_env: {email}\n    api_url: {url}\n")
}

const FIXTURE: &str = "    auth_profile: fixture\n";

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// Every file below `dir` with its content.
fn files(dir: &Path) -> BTreeMap<PathBuf, String> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.insert(path.clone(), std::fs::read_to_string(&path).unwrap());
        }
    }
    found
}

/// Exit code and answer of `lotar push r args`.
fn push(ws: &Workspace, args: &[&str]) -> (Option<i32>, Value) {
    let mut cmd = silent_in(ws.tmp.path());
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks).env("HOME", ws.tmp.path()).env("LOTAR_IGNORE_HOME_CONFIG", "0").env_remove("LOTAR_PROJECT");
    let out = cmd.output_of(&[&["push", "r", "--format", "json"], args].concat());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout.lines().find(|line| line.contains("\"summary\"")).unwrap_or_else(|| panic!("{stdout}{}", String::from_utf8_lossy(&out.stderr)));
    (out.status.code(), serde_json::from_str(line).unwrap())
}

fn rest_dry_run(ws: &Workspace) -> Value {
    let _env = in_process(ws);
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&HttpRequest {
        method: "POST".into(),
        path: "/api/sync/push".into(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: serde_json::to_vec(&json!({"remote": "r", "dry_run": true, "include_report": true})).unwrap(),
    });
    let body: Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(response.status, 200, "{body}");
    body["data"].clone()
}

fn mcp_dry_run(ws: &Workspace) -> Value {
    let _env = in_process(ws);
    let arguments = json!({"remote": "r", "dry_run": true, "include_report": true});
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "sync_push", "arguments": arguments}});
    let answer: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line.to_string())).unwrap();
    serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{answer}"))).unwrap()
}

fn in_process(ws: &Workspace) -> [EnvVarGuard; 4] {
    [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()),
        EnvVarGuard::set("HOME", ws.tmp.path().to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "0"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ]
}

/// Task, status, message and fields of each entry, by task.
fn entries(answer: &Value) -> Vec<[String; 4]> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let mut entries: Vec<_> = answer["report_entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            let fields: Vec<_> = entry["fields"].as_array().into_iter().flatten().map(&text).collect();
            [text(&entry["task_id"]), text(&entry["status"]), text(&entry["message"]), fields.join(",")]
        })
        .collect();
    entries.sort();
    entries
}

fn warnings(answer: &Value) -> Vec<String> {
    answer["warnings"].as_array().into_iter().flatten().map(|warning| warning.as_str().unwrap().to_string()).collect()
}

fn assert_only_reads(requests: &Requests, case: &str) {
    let requests = requests.lock().unwrap();
    assert!(!requests.is_empty() && requests.iter().all(|request| request.starts_with("GET ")), "{case}: {requests:?}");
}

#[test]
fn a_dry_run_counts_what_the_push_does() {
    for provider in PROVIDERS {
        let (url, requests) = remote();
        let ws = workspace(provider, &["al@x.y", "al@x.y"], FIXTURE, &profile(provider, &url, "dev2091-token", "me@x.y"));
        let before = files(&ws.tasks);
        let (code, preview) = push(&ws, &["--dry-run"]);
        assert_eq!(code, Some(0), "{provider}: {preview}");
        let title = if provider == "jira" { "summary" } else { "title" };
        let expected = [["TP-1", "skipped", "No changes to push", ""].map(String::from), ["TP-2", "updated", "Dry run: would update", title].map(String::from)];
        for (surface, answer) in [("cli", &preview), ("rest", &rest_dry_run(&ws)), ("mcp", &mcp_dry_run(&ws))] {
            assert_eq!(answer["summary"], preview["summary"], "{provider} {surface}");
            assert_eq!(warnings(answer), Vec::<String>::new(), "{provider} {surface}");
            if surface != "cli" {
                assert_eq!(entries(answer), expected, "{provider} {surface}");
            }
        }
        assert_only_reads(&requests, provider);
        assert_eq!(files(&ws.tasks), before, "{provider}: a dry run writes nothing");

        let (code, real) = push(&ws, &[]);
        assert_eq!((code, &real["summary"]), (Some(0), &preview["summary"]), "{provider}: {real}");
    }
}

#[test]
fn a_dry_run_warns_as_the_push_does() {
    // Nobody has the second email, and the third and fourth issue can't be read.
    let (url, requests) = remote();
    let ws = workspace("jira", &["al@x.y", "bo@x.y", "al@x.y", "al@x.y"], FIXTURE, &profile("jira", &url, "dev2091-token", "me@x.y"));
    let (code, preview) = push(&ws, &["--dry-run"]);
    assert_eq!(code, Some(0), "{preview}");
    assert_eq!((&preview["summary"]["updated"], &preview["summary"]["skipped"]), (&json!(3), &json!(1)), "{preview}");
    assert_only_reads(&requests, "jira");
    let found = warnings(&preview);
    assert_eq!(found.len(), 3, "{found:?}");
    for part in ["Skipping Jira assignee assignment; value 'bo@x.y' is not an accountId", "issue ENG-3 fetch failed; skipping diff", "issue ENG-4 fetch failed"]
    {
        assert_eq!(found.iter().filter(|warning| warning.contains(part)).count(), 1, "{part}: {found:?}");
    }
    let (_, real) = push(&ws, &[]);
    let real = warnings(&real);
    assert!(found.iter().all(|warning| real.contains(warning)), "{found:?} {real:?}");
}

#[test]
fn a_github_issue_that_cannot_be_read_counts_as_updated() {
    let (url, requests) = remote();
    let ws = workspace("github", &["al", "al", "al", "al"], FIXTURE, &profile("github", &url, "dev2091-token", "me@x.y"));
    let (code, preview) = push(&ws, &["--dry-run"]);
    assert_eq!((code, &preview["summary"]["updated"]), (Some(0), &json!(4)), "{preview}");
    assert_eq!(warnings(&preview).iter().filter(|warning| warning.contains("fetch failed; skipping diff")).count(), 2, "{preview}");
    assert_only_reads(&requests, "github");
}

#[test]
fn a_dry_run_without_credentials_works_offline() {
    for provider in PROVIDERS {
        let (url, requests) = remote();
        let unset_token = profile(provider, &url, "DEV2091_UNSET_TOKEN", "me@x.y");
        let unset_email = profile(provider, &url, "dev2091-token", "DEV2091_UNSET_EMAIL");
        let mut cases = vec![
            ("", unset_token.as_str(), "Auth profile is required"),
            ("    auth_profile: missing\n", &unset_token, "Auth profile 'missing' not found"),
            (FIXTURE, &unset_token, "'DEV2091_UNSET_TOKEN' is not set"),
        ];
        // GitHub signs in with the token alone.
        if provider == "jira" {
            cases.push((FIXTURE, &unset_email, "'DEV2091_UNSET_EMAIL' is not set"));
        }
        for (auth_profile, home, reason) in cases {
            let case = format!("{provider}, {reason}");
            let ws = workspace(provider, &["al@x.y", "al@x.y"], auth_profile, home);
            let before = files(&ws.tasks);
            let (code, preview) = push(&ws, &["--dry-run"]);
            assert_eq!((code, &preview["summary"]["updated"]), (Some(0), &json!(2)), "{case}: {preview}");
            let found = warnings(&preview);
            assert_eq!(found.len(), 1, "{case}: {found:?}");
            assert!(found[0].contains("unchanged issues count as updated") && found[0].contains(reason), "{case}: {found:?}");
            assert!(!found[0].contains(NOT_AN_ACCOUNT), "{case}: {found:?}");
            // The assignee is still among the fields a push may send.
            let assignee = if provider == "jira" { "assignee" } else { "assignees" };
            for entry in entries(&rest_dry_run(&ws)) {
                assert!(entry[3].split(',').any(|field| field == assignee), "{case}: {entry:?}");
            }
            assert_eq!(files(&ws.tasks), before, "{case}");
        }
        assert_eq!(*requests.lock().unwrap(), Vec::<String>::new(), "{provider}");
    }
}
