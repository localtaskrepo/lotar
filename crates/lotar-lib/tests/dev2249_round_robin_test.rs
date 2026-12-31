//! DEV-2249: `@round_robin` keeps its turn between processes, per tasks
//! folder and project, and a turn that can't be kept never costs the ticket
//! its member.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, silent_in};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const RULES: &str = "automation:\n  rules:\n    - name: Take turns\n      when:\n        assignee: { exists: false }\n      on:\n        created:\n          set:\n            assignee: \"@round_robin\"\n        manual:\n          set:\n            assignee: \"@round_robin\"\n";

fn workspace(members: &str) -> TestFixtures {
    let fixtures = TestFixtures::new();
    set_members(&fixtures, members);
    std::fs::write(fixtures.tasks_root.join("automation.yml"), RULES).unwrap();
    fixtures
}

/// Without `populate_members`, which would add the ticket's reporter to the list.
fn set_members(fixtures: &TestFixtures, members: &str) {
    std::fs::write(fixtures.tasks_root.join("config.yml"), format!("default:\n  project: RR\n  members: [{members}]\nauto:\n  populate_members: false\n"))
        .unwrap();
}

/// The assignee stored for ticket `number` of `project`.
fn assignee(fixtures: &TestFixtures, project: &str, number: u32) -> String {
    let text = std::fs::read_to_string(fixtures.tasks_root.join(project).join(format!("{number}.yml"))).unwrap();
    text.lines().find_map(|line| line.strip_prefix("assignee: ")).unwrap_or_else(|| panic!("no assignee: {text}")).to_string()
}

/// Add ticket `number` to `project` in a new process; its assignee.
fn add(fixtures: &TestFixtures, project: &str, number: u32) -> String {
    silent_in(fixtures.get_temp_path()).succeeds(&["add", "A ticket", "--project", project]);
    assignee(fixtures, project, number)
}

fn state_file() -> PathBuf {
    PathBuf::from(std::env::var("LOTAR_AUTOMATION_STATE_DIR").unwrap()).join("automation-round-robin.json")
}

#[test]
fn each_process_takes_the_next_member() {
    let fixtures = workspace("alice, bob, carol");
    let picked: Vec<String> = (1..=4).map(|number| add(&fixtures, "RR", number)).collect();
    assert_eq!(picked, ["alice", "bob", "carol", "alice"]);
}

#[test]
fn projects_and_tasks_folders_rotate_on_their_own() {
    let one = workspace("alice, bob, carol");
    let two = workspace("alice, bob, carol");
    for project in ["OPS", "RR"] {
        std::fs::create_dir_all(one.tasks_root.join(project)).unwrap();
    }
    std::fs::write(one.tasks_root.join("OPS/config.yml"), "members: [dave, erin]\n").unwrap();
    assert_eq!(add(&one, "RR", 1), "alice");
    assert_eq!(add(&one, "OPS", 1), "dave");
    assert_eq!(add(&two, "RR", 1), "alice");
    assert_eq!(add(&one, "RR", 2), "bob");
    assert_eq!(add(&one, "OPS", 2), "erin");
    assert_eq!(add(&two, "RR", 2), "bob");
}

#[test]
fn a_changed_member_list_gives_a_current_member() {
    let fixtures = workspace("alice, bob, carol");
    assert_eq!(add(&fixtures, "RR", 1), "alice");
    assert_eq!(add(&fixtures, "RR", 2), "bob");
    // The last pick left: the member who took their place is next.
    set_members(&fixtures, "alice, carol");
    assert_eq!(add(&fixtures, "RR", 3), "carol");
    // A new first member doesn't give the last pick a second turn.
    set_members(&fixtures, "zoe, alice, carol, dave");
    assert_eq!(add(&fixtures, "RR", 4), "dave");
    set_members(&fixtures, "erin");
    assert_eq!(add(&fixtures, "RR", 5), "erin");
}

#[test]
fn a_turn_that_cannot_be_read_or_written_still_gives_a_member() {
    let fixtures = workspace("alice, bob");
    let state = state_file();
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(&state, "{not json").unwrap();
    assert_eq!(add(&fixtures, "RR", 1), "alice");
    assert_eq!(add(&fixtures, "RR", 2), "bob", "the unreadable file was replaced");

    // A folder in the file's place can be neither read nor written.
    std::fs::remove_file(&state).unwrap();
    std::fs::create_dir(&state).unwrap();
    let out = silent_in(fixtures.get_temp_path()).succeeds(&["add", "A ticket"]);
    assert_eq!(assignee(&fixtures, "RR", 3), "alice");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("@round_robin"), "the lost turn is reported: {stderr}");
}

#[test]
fn previews_leave_the_turn() {
    let fixtures = workspace("alice, bob, carol");
    assert_eq!(add(&fixtures, "RR", 1), "alice");
    let task = fixtures.tasks_root.join("RR/1.yml");
    let unassigned = std::fs::read_to_string(&task).unwrap().replace("assignee: alice\n", "");
    std::fs::write(&task, unassigned).unwrap();
    let before = std::fs::read_to_string(state_file()).unwrap();
    for args in [
        &["automation", "simulate", "--ticket", "RR-1", "--event", "created"][..],
        &["automation", "simulate", "--ticket", "RR-1", "--event", "manual"],
        &["automation", "run", "Take turns", "--dry-run"],
    ] {
        let shown = silent_in(fixtures.get_temp_path()).text_ok(args);
        assert!(shown.contains("@round_robin"), "{args:?} previews the rule: {shown}");
    }
    assert_eq!(std::fs::read_to_string(state_file()).unwrap(), before);
    assert_eq!(add(&fixtures, "RR", 2), "bob");
}

/// A running `lotar serve`, stopped on drop.
struct Server {
    child: Child,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn lotar(fixtures: &TestFixtures) -> Command {
    let mut cmd = common::cli::queue_lotar(fixtures.get_temp_path(), fixtures.get_temp_path().join("queue"));
    cmd.env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_WORKSPACE_ROOT");
    cmd
}

fn serve(fixtures: &TestFixtures) -> Server {
    let mut child = lotar(fixtures).args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.contains("URL:")
                && let Some(port) = line.trim_end_matches('/').rsplit(':').next().and_then(|port| port.trim().parse().ok())
            {
                let _ = tx.send(port);
            }
        }
    });
    let mut server = Server { child, port: 0 };
    server.port = rx.recv_timeout(Duration::from_secs(60)).expect("lotar serve prints its URL");
    server
}

fn add_over_rest(fixtures: &TestFixtures, server: &Server, number: u32) -> String {
    let body = json!({"title": "Over REST", "project": "RR"}).to_string();
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    write!(
        stream,
        "POST /api/tasks/add HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        server.port,
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 2"), "{response}");
    assignee(fixtures, "RR", number)
}

fn add_over_mcp(fixtures: &TestFixtures, number: u32) -> String {
    let hello = json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}});
    let call = json!({"name": "task_create", "arguments": {"title": "Over MCP", "project": "RR"}});
    let mut child = lotar(fixtures).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": hello})).unwrap();
    writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
    writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": call})).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let file = fixtures.tasks_root.join(format!("RR/{number}.yml"));
    assert!(file.exists(), "{}", String::from_utf8_lossy(&out.stdout));
    assignee(fixtures, "RR", number)
}

#[test]
fn cli_rest_and_mcp_share_the_turn_across_a_restart() {
    let fixtures = workspace("alice, bob, carol, dave, erin");
    assert_eq!(add(&fixtures, "RR", 1), "alice");
    let server = serve(&fixtures);
    assert_eq!(add_over_rest(&fixtures, &server, 2), "bob");
    drop(server);
    assert_eq!(add_over_mcp(&fixtures, 3), "carol");
    let server = serve(&fixtures);
    assert_eq!(add_over_rest(&fixtures, &server, 4), "dave");
    drop(server);
    assert_eq!(add(&fixtures, "RR", 5), "erin");
}
