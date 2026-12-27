//! DEV-1985: `--task` of a push or pull takes a bare number and an ID in any
//! letter case, as other commands do; output, report and journal hold the real ID.
#![cfg(unix)]

use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;

struct Workspace {
    tmp: tempfile::TempDir,
    tasks: PathBuf,
}

/// Answers every request with 500 until the test ends.
fn failing_server() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut length = 0;
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or(0);
                }
                line.clear();
            }
            let _ = reader.read_exact(&mut vec![0; length]);
            let _ = write!(reader.into_inner(), "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
        }
    });
    url
}

/// AB-1, AB-2, ZED-1 and ZED-7, with AB as the default project. AB-1 and ZED-7 are linked to issues.
fn workspace(api_url: &str) -> Workspace {
    let tmp = tempfile::tempdir().unwrap();
    let ws = Workspace { tasks: tmp.path().join(".tasks"), tmp };
    write(
        &ws.tasks.join("config.yml"),
        "default:\n  project: AB\nremotes:\n  gh:\n    provider: github\n    repo: acme/demo\n    auth_profile: fixture\n    mapping:\n      title: title\n",
    );
    for (id, linked) in [("AB/1", true), ("AB/2", false), ("ZED/1", false), ("ZED/7", true)] {
        let reference = if linked { "references:\n  - github: acme/demo#5\n" } else { "" };
        write(
            &ws.tasks.join(format!("{id}.yml")),
            &format!("title: Ticket {id}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-12-01T00:00:00Z\n{reference}"),
        );
    }
    let home = ws.tmp.path().join(".lotar");
    write(&home, &format!("auth_profiles:\n  fixture:\n    provider: github\n    method: token\n    token_env: dev1985-fake-token\n    api_url: {api_url}\n"));
    std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    ws
}

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// Exit code, standard output and standard error of `lotar args`.
fn run(ws: &Workspace, args: &[&str]) -> (Option<i32>, String, String) {
    let mut cmd = silent_in(ws.tmp.path());
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks).env("HOME", ws.tmp.path()).env("LOTAR_IGNORE_HOME_CONFIG", "0").env_remove("LOTAR_PROJECT");
    let out = cmd.output_of(args);
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
}

/// A push of `task` that the remote refuses: what it printed, its report and its journal name `real`.
fn push_names(task: &str, project: &[&str], real: &str) {
    let ws = workspace(&failing_server());
    let case = format!("--task {task} {project:?}");
    let (code, stdout, stderr) = run(&ws, &[&["push", "gh", "--task", task, "--format", "json"], project].concat());
    assert_eq!(code, Some(1), "{case}: {stdout}{stderr}");
    let line = stdout.lines().find(|line| line.contains("\"summary\"")).unwrap_or_else(|| panic!("{case}: {stdout}{stderr}"));
    let answer: Value = serde_json::from_str(line).unwrap();
    assert_eq!(answer["summary"]["failed"], 1, "{case}: {answer}");
    assert_eq!(answer["project"], real.split_once('-').unwrap().0, "{case}: {answer}");
    assert!(answer["warnings"].to_string().contains(real), "{case}: {answer}");

    let report = std::fs::read_to_string(ws.tasks.join("@reports").join(answer["report"]["stored_path"].as_str().unwrap())).unwrap();
    let report: Value = serde_yaml_ng::from_str(&report).unwrap();
    let ids: Vec<_> = report["entries"].as_array().unwrap().iter().map(|entry| &entry["task_id"]).collect();
    assert_eq!(ids, [real], "{case}: {report}");
    let journal: Value = serde_json::from_str(&std::fs::read_to_string(ws.tasks.join(".sync-pending.json")).unwrap()).unwrap();
    assert_eq!((&journal[0]["task_id"], journal.as_array().unwrap().len()), (&json!(real), 1), "{case}: {journal}");
}

#[test]
fn push_takes_a_bare_number() {
    push_names("2", &["-p", "AB"], "AB-2");
    push_names("2", &[], "AB-2");
    push_names("1", &["-p", "zed"], "ZED-1");
}

#[test]
fn push_takes_a_lowercase_id() {
    push_names("ab-2", &["-p", "AB"], "AB-2");
    push_names("ab-2", &[], "AB-2");
    push_names("Ab-002", &["-p", "ab"], "AB-2");
}

/// As in other commands, an ID or number names a ticket outside the default project too.
#[test]
fn without_a_project_the_ticket_says_which() {
    push_names("ZED-1", &[], "ZED-1");
    let ws = workspace("http://127.0.0.1:9");
    let (code, stdout, stderr) = run(&ws, &["push", "gh", "--task", "7", "--dry-run", "--format", "json"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.contains("\"project\":\"ZED\"") && stdout.contains("\"updated\":1"), "{stdout}");
}

/// The pull reaches the ticket's issue, which the server doesn't give.
#[test]
fn pull_takes_a_bare_number_and_a_lowercase_id() {
    let ws = workspace(&failing_server());
    let pull = |task: &str, project: &[&str]| run(&ws, &[&["pull", "gh", "--task", task], project].concat());
    let real = pull("AB-1", &["-p", "AB"]);
    assert!(real.2.contains("500"), "{real:?}");
    for (task, project) in [("1", &["-p", "AB"][..]), ("1", &[]), ("ab-1", &["-p", "AB"]), ("ab-1", &[])] {
        assert_eq!(pull(task, project), real, "{task} {project:?}");
    }
}

#[test]
fn another_projects_ticket_is_refused_and_an_unknown_one_not_found() {
    let ws = workspace("http://127.0.0.1:9");
    for direction in ["push", "pull"] {
        for (task, project, message) in [
            ("ZED-1", &["-p", "AB"][..], "Task 'ZED-1' does not belong to project 'AB'"),
            ("zed-1", &["-p", "AB"], "Task 'ZED-1' does not belong to project 'AB'"),
            ("99", &["-p", "AB"], "Task 'AB-99' not found"),
            ("99", &[], "Task '99' not found"),
            ("AB-99", &["-p", "AB"], "Task not found: AB-99"),
            ("ab-99", &["-p", "AB"], "Task not found: AB-99"),
            ("AB-99", &[], "Task not found: AB-99"),
            ("XY-1", &[], "Task not found: XY-1"),
        ] {
            let (code, _, stderr) = run(&ws, &[&[direction, "gh", "--task", task, "--dry-run"], project].concat());
            assert_eq!(code, Some(1), "{direction} {task}: {stderr}");
            assert!(stderr.contains(message), "{direction} {task} {project:?}: {stderr}");
        }
    }
}

fn in_process(ws: &Workspace) -> [EnvVarGuard; 3] {
    [EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()), EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")]
}

#[test]
fn rest_takes_a_lowercase_id() {
    let ws = workspace("http://127.0.0.1:9");
    let _env = in_process(&ws);
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let request = |method: &str, path: &str, query: &[(&str, &str)], body: Value| {
        let response = api.handle_request(&HttpRequest {
            method: method.into(),
            path: path.into(),
            query: query.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect(),
            headers: HashMap::new(),
            body: serde_json::to_vec(&body).unwrap(),
        });
        (response.status, serde_json::from_slice::<Value>(&response.body).unwrap())
    };
    let push = |task: &str, project: Value| {
        request("POST", "/api/sync/push", &[], json!({"remote": "gh", "task_id": task, "project": project, "dry_run": true, "include_report": true}))
    };
    for project in [json!("AB"), Value::Null] {
        let (status, body) = push("ab-2", project.clone());
        assert_eq!((status, &body["data"]["report_entries"][0]["task_id"]), (200, &json!("AB-2")), "{body}");
        assert_eq!(push("ab-99", project.clone()).0, 404);
        // A bare number is no ID here, as in the other routes.
        let (status, body) = push("2", project);
        assert_eq!(status, request("GET", "/api/tasks/get", &[("id", "2")], Value::Null).0, "{body}");
        assert!(body.to_string().contains("Invalid task ID: 2"), "{body}");
    }
    let (status, body) = push("zed-1", json!("AB"));
    assert!(status == 400 && body.to_string().contains("Task 'ZED-1' does not belong to project 'AB'"), "{body}");
    // The pull gets past the ID, to the home config a test has none of.
    let (_, body) = request("POST", "/api/sync/pull", &[], json!({"remote": "gh", "task_id": "ab-1", "project": "AB"}));
    assert!(body.to_string().contains("Failed to load home config"), "{body}");
}

#[test]
fn mcp_takes_a_lowercase_id() {
    let ws = workspace("http://127.0.0.1:9");
    let _env = in_process(&ws);
    let call = |tool: &str, arguments: Value| {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}});
        lotar::mcp::server::handle_json_line(&line.to_string())
    };
    let pushed = call("sync_push", json!({"remote": "gh", "task_id": "ab-2", "project": "AB", "dry_run": true, "include_report": true}));
    assert!(pushed.contains("AB-2") && !pushed.contains("ab-2"), "{pushed}");
    let pulled = call("sync_pull", json!({"remote": "gh", "task_id": "ab-1", "project": "AB"}));
    assert!(pulled.contains("Failed to load home config"), "{pulled}");
    let number = call("sync_push", json!({"remote": "gh", "task_id": "2", "project": "AB", "dry_run": true}));
    assert!(number.contains("Invalid task ID: 2"), "{number}");
    let unknown = call("sync_push", json!({"remote": "gh", "task_id": "ab-99", "dry_run": true}));
    assert!(unknown.contains("Task not found: AB-99"), "{unknown}");
}
