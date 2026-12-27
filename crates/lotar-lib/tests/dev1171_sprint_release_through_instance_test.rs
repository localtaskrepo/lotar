//! DEV-1171: with a `lotar serve` instance on the folder, the sprint and
//! release writes of the CLI and the MCP server go through its REST API.
//! With no instance the CLI writes the files, as before, and
//! `--format json` prints the same either way.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, queue_lotar};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const NOTE: &str = "Writing through the running instance at";
const ALONE: &str = "No instance serves this folder; writing the task files directly";

struct Workspace {
    fixtures: TestFixtures,
    root: PathBuf,
}

/// Two tickets, TEST-1 and TEST-2.
fn workspace() -> Workspace {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    let ws = Workspace { fixtures, root };
    for title in ["first", "second"] {
        assert!(lotar(&ws).args(["add", title]).status().unwrap().success());
    }
    ws
}

fn lotar(ws: &Workspace) -> Command {
    let mut cmd = queue_lotar(&ws.root, ws.root.join("queue"));
    cmd.env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .env_remove("LOTAR_AGENT_JOB_ID")
        .env_remove("LOTAR_TICKET_ID")
        .env_remove("LOTAR_AUTOMATION_EVENT");
    cmd
}

/// A running `lotar serve`, stopped on drop.
struct Server {
    child: Child,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve(ws: &Workspace) -> Server {
    let mut child = lotar(ws).args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.contains("URL:") {
                let _ = tx.send(());
            }
        }
    });
    let server = Server { child };
    assert!(rx.recv_timeout(Duration::from_secs(60)).is_ok(), "lotar serve did not start");
    server
}

/// `lotar --verbose --format json <args>`: its JSON and stderr.
fn verbose_json(ws: &Workspace, args: &[&str]) -> (serde_json::Value, String) {
    let out = lotar(ws).args(["--verbose", "--format", "json"]).succeeds(args);
    let json = serde_json::from_slice(&out.stdout).unwrap_or_else(|err| panic!("{args:?}: {err}: {}", String::from_utf8_lossy(&out.stdout)));
    (json, String::from_utf8_lossy(&out.stderr).to_string())
}

/// The releases ticket TEST-`id` is in, from its file.
fn releases(ws: &Workspace, id: u32) -> Vec<u64> {
    let text = std::fs::read_to_string(ws.fixtures.tasks_root.join(format!("TEST/{id}.yml"))).unwrap();
    let task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).unwrap();
    task["releases"].as_sequence().map(|ids| ids.iter().filter_map(serde_yaml_ng::Value::as_u64).collect()).unwrap_or_default()
}

/// The tickets sprint 1 holds, from its file.
fn sprint_tasks(ws: &Workspace) -> Vec<String> {
    let text = std::fs::read_to_string(ws.fixtures.tasks_root.join("@sprints/1.yml")).unwrap();
    let sprint: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).unwrap();
    sprint["tasks"].as_sequence().map(|ids| ids.iter().filter_map(|id| id.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// When sprint 1 started and closed, from its file.
fn sprint_actual(ws: &Workspace) -> (serde_yaml_ng::Value, serde_yaml_ng::Value) {
    let text = std::fs::read_to_string(ws.fixtures.tasks_root.join("@sprints/1.yml")).unwrap();
    let sprint: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).unwrap();
    (sprint["actual"]["started_at"].clone(), sprint["actual"]["closed_at"].clone())
}

/// Sprint and release writes, run in `ws`: the JSON of each, and stderr of all.
fn writes(ws: &Workspace) -> (Vec<serde_json::Value>, String) {
    let mut outputs = Vec::new();
    let mut stderr = String::new();
    for args in [
        &["sprint", "create", "--label", "Alpha"][..],
        &["sprint", "add", "--sprint", "1", "TEST-1", "TEST-2"],
        &["sprint", "remove", "--sprint", "1", "TEST-2"],
        &["sprint", "start", "1", "--at", "2026-01-05T09:00:00Z", "--no-warn"],
        &["sprint", "close", "1", "--at", "2026-01-19T17:00:00Z", "--no-warn"],
        &["release", "create", "1.0", "--label", "First"],
        &["release", "add", "1.0", "TEST-1", "TEST-2"],
        &["release", "remove", "1.0", "TEST-2"],
        &["release", "update", "1.0", "--notes", "The first one"],
    ] {
        let (json, err) = verbose_json(ws, args);
        outputs.push(json);
        stderr.push_str(&err);
    }
    (outputs, stderr)
}

/// The JSON fields that don't depend on when the command ran.
fn stable(mut json: serde_json::Value) -> serde_json::Value {
    if let Some(fields) = json.as_object_mut() {
        fields.remove("sprint");
        if let Some(release) = fields.get_mut("release").and_then(serde_json::Value::as_object_mut) {
            release.remove("created");
            release.remove("modified");
        }
    }
    json
}

#[test]
fn sprint_and_release_writes_go_through_the_running_instance() {
    let alone = workspace();
    let (local, local_stderr) = writes(&alone);
    assert!(local_stderr.contains(ALONE), "no instance: {local_stderr}");
    assert!(!local_stderr.contains(NOTE), "no instance: {local_stderr}");
    assert_eq!(sprint_tasks(&alone), ["TEST-1"]);
    assert_eq!(releases(&alone, 1), [1]);

    let ws = workspace();
    let _server = serve(&ws);
    let (forwarded, stderr) = writes(&ws);
    assert_eq!(stderr.matches(NOTE).count(), forwarded.len(), "each command went through the instance: {stderr}");
    assert!(!stderr.contains(ALONE), "{stderr}");
    assert!(sprint_actual(&alone).0.as_str().is_some_and(|at| at.starts_with("2026-01-05")), "{:?}", sprint_actual(&alone));
    assert_eq!(sprint_actual(&ws), sprint_actual(&alone), "the instance started and closed the sprint");
    assert_eq!(sprint_tasks(&ws), ["TEST-1"], "the instance added TEST-1 and TEST-2 to the sprint and took TEST-2 off");
    assert_eq!(releases(&ws, 1), [1], "the instance added TEST-1 to the release");
    assert!(releases(&ws, 2).is_empty(), "the instance took TEST-2 off the release");
    assert_eq!(forwarded[0]["sprint"]["label"], local[0]["sprint"]["label"]);
    assert_eq!(forwarded.into_iter().map(stable).collect::<Vec<_>>(), local.into_iter().map(stable).collect::<Vec<_>>(), "the same JSON either way");

    let out = lotar(&ws).args(["release", "add", "9.9", "TEST-1"]).output().unwrap();
    assert!(!out.status.success(), "an unknown release fails the command");
    let out = lotar(&ws).args(["sprint", "update", "7", "--goal", "nope"]).output().unwrap();
    assert!(!out.status.success(), "an unknown sprint fails the command");
    assert!(String::from_utf8_lossy(&out.stderr).contains("Sprint not found: 7"), "{}", String::from_utf8_lossy(&out.stderr));
}

/// DEV-1970: the warning about a default the instance left out reaches the CLI.
#[test]
fn a_refused_sprint_default_is_reported_through_the_running_instance() {
    let ws = workspace();
    std::fs::write(ws.fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\nsprints:\n  defaults:\n    length: 0d\n").unwrap();
    let (local, _) = verbose_json(&ws, &["sprint", "create", "--label", "Alone"]);
    let _server = serve(&ws);
    let (forwarded, stderr) = verbose_json(&ws, &["sprint", "create", "--label", "Forwarded"]);
    assert!(stderr.contains(NOTE), "{stderr}");
    assert_eq!(forwarded["warnings"].as_array().map(Vec::len), Some(1), "{forwarded}");
    assert_eq!(forwarded["warnings"], local["warnings"]);
    assert_eq!(forwarded["applied_defaults"], serde_json::json!([]));
}

/// DEV-1669: the instance refuses an archived ticket like the CLI alone, and
/// `--force-archived` reaches it.
#[test]
fn force_archived_goes_through_the_running_instance() {
    let ws = workspace();
    let _server = serve(&ws);
    for args in [&["sprint", "create", "--label", "Alpha"][..], &["task", "archive", "TEST-1"]] {
        lotar(&ws).succeeds(args);
    }
    let change = ["sprint", "add", "--sprint", "1", "TEST-1"];
    let out = lotar(&ws).args(change).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Task 'TEST-1' is archived and read-only"), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(sprint_tasks(&ws).is_empty());

    let out = lotar(&ws).args(["--verbose", "--force-archived"]).succeeds(&change);
    assert!(String::from_utf8_lossy(&out.stderr).contains(NOTE), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(sprint_tasks(&ws), ["TEST-1"]);
    lotar(&ws).arg("--force-archived").succeeds(&["comment", "TEST-1", "-m", "forced"]);
}

#[test]
fn mcp_sprint_and_release_writes_go_through_the_running_instance() {
    let ws = workspace();
    let _server = serve(&ws);
    let mut mcp = lotar(&ws).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let mut stdout = BufReader::new(mcp.stdout.take().unwrap());
    let mut line = String::new();
    let initialize = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}
    });
    writeln!(stdin, "{initialize}").unwrap();
    stdout.read_line(&mut line).unwrap();
    writeln!(stdin, "{}", serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
    let calls = [
        ("sprint_create", serde_json::json!({"label": "Alpha"})),
        ("sprint_add", serde_json::json!({"sprint": 1, "tasks": ["TEST-1"]})),
        ("release_create", serde_json::json!({"version": "1.0"})),
        ("release_add", serde_json::json!({"release": "1.0", "tasks": ["TEST-1"]})),
    ];
    for (index, (name, arguments)) in calls.into_iter().enumerate() {
        let request = serde_json::json!({"jsonrpc": "2.0", "id": index + 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
        writeln!(stdin, "{request}").unwrap();
        line.clear();
        stdout.read_line(&mut line).unwrap();
        assert!(!line.contains("\"error\"") && !line.contains("\"isError\":true"), "{name}: {line}");
    }
    drop(stdin);
    let _ = mcp.kill();
    let _ = mcp.wait();
    assert_eq!(sprint_tasks(&ws), ["TEST-1"]);
    assert_eq!(releases(&ws, 1), [1]);
}
