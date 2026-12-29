//! DEV-2260: `lotar status` auto-assigns only a ticket that is still
//! unassigned when the change is written: someone another command assigned
//! after `lotar status` read the ticket stays, with and without a running
//! instance.
#![cfg(unix)]

use crate::common::cli::Run;
use crate::dev1030_writes_through_instance_test::{Workspace, lotar, serve, workspace};
use lotar::storage::transaction::MultiFileTransaction;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

/// Printed when `lotar status` has read the ticket and decided, before it writes.
const DECIDED: &str = "status: persisting change via TaskService";

fn file(ws: &Workspace) -> PathBuf {
    ws.fixtures.tasks_root.join("TEST/1.yml")
}

fn ticket(ws: &Workspace) -> serde_yaml_ng::Value {
    serde_yaml_ng::from_str(&std::fs::read_to_string(file(ws)).unwrap()).unwrap()
}

/// Whom TEST-1 went from and to in each change of its assignee.
fn assignments(ws: &Workspace) -> Vec<(String, String)> {
    let ticket = ticket(ws);
    let entries = ticket["history"].as_sequence().cloned().unwrap_or_default();
    let changes = entries.iter().flat_map(|entry| entry["changes"].as_sequence().cloned().unwrap_or_default());
    let text = |value: &serde_yaml_ng::Value| value.as_str().unwrap_or("-").to_string();
    changes.filter(|change| change["field"].as_str() == Some("assignee")).map(|change| (text(&change["old"]), text(&change["new"]))).collect()
}

fn pair(old: &str, new: &str) -> (String, String) {
    (old.to_string(), new.to_string())
}

/// Run `lotar status TEST-1 InProgress` with `args`, and have `lotar assignee
/// TEST-1 bob` saved after it read the ticket and before it writes. Its stdout.
fn status_while_bob_is_assigned(ws: &Workspace, args: &[&str]) -> String {
    // What `lotar assignee` saves, put in place later under the project's lock.
    let unassigned = std::fs::read(file(ws)).unwrap();
    lotar(ws).succeeds(&["assignee", "TEST-1", "bob"]);
    let assigned = std::fs::read(file(ws)).unwrap();
    std::fs::write(file(ws), unassigned).unwrap();

    let lock = MultiFileTransaction::begin(&ws.fixtures.tasks_root, &["TEST".to_string()]).unwrap();
    let mut command = lotar(ws);
    command.args(["--log-level", "debug", "status", "TEST-1", "InProgress"]).args(args);
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut log = BufReader::new(child.stderr.take().unwrap()).lines().map_while(Result::ok);
    assert!(log.any(|line| line.contains(DECIDED)), "lotar status did not get to its write");
    // Time to send the change to a running instance, which then has to
    // refuse it as made for an older ticket.
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(file(ws), assigned).unwrap();
    drop(lock);

    let log: Vec<String> = log.collect();
    let mut stdout = String::new();
    child.stdout.take().unwrap().read_to_string(&mut stdout).unwrap();
    assert!(child.wait().unwrap().success(), "{stdout}\n{}", log.join("\n"));
    stdout
}

fn someone_assigned_meanwhile_stays(ws: &Workspace) {
    let text = status_while_bob_is_assigned(ws, &[]);
    assert_eq!((ticket(ws)["status"].as_str(), ticket(ws)["assignee"].as_str()), (Some("InProgress"), Some("bob")), "{text}");
    assert_eq!(assignments(ws), [pair("-", "bob")]);
    assert!(text.contains("status changed from Todo to InProgress; assignee is now bob"), "{text}");
}

fn json_names_who_was_saved(ws: &Workspace) {
    let text = status_while_bob_is_assigned(ws, &["--format", "json"]);
    let json: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|err| panic!("{err}: {text}"));
    assert_eq!((json["new_status"].as_str(), json["assignee"].as_str()), (Some("InProgress"), Some("bob")), "{json}");
}

fn a_named_assignee_wins(ws: &Workspace) {
    let text = status_while_bob_is_assigned(ws, &["--assignee", "carol"]);
    assert_eq!((ticket(ws)["status"].as_str(), ticket(ws)["assignee"].as_str()), (Some("InProgress"), Some("carol")), "{text}");
    assert_eq!(assignments(ws), [pair("-", "bob"), pair("bob", "carol")]);
    assert!(text.contains("to carol"), "{text}");
}

/// Nobody else assigns it: the `CODEOWNERS` owner gets it, else the current user.
fn an_unassigned_ticket_gets_an_owner(ws: &Workspace, owner: &str) {
    let text = lotar(ws).stdout_ok(&["status", "TEST-1", "InProgress"]);
    assert!(text.contains(&format!("assignee is now {owner}")), "{text}");
    assert_eq!(assignments(ws), [pair("-", owner)]);
}

fn add_codeowners(ws: &Workspace) {
    let root = ws.fixtures.get_temp_path();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join("CODEOWNERS"), "* @olivia\n").unwrap();
}

/// Run `case` on a fresh ticket, without and with a running instance.
fn both_ways(prepare: impl Fn(&Workspace), case: impl Fn(&Workspace)) {
    let ws = workspace();
    prepare(&ws);
    case(&ws);

    let ws = workspace();
    prepare(&ws);
    let _server = serve(&ws);
    case(&ws);
}

#[test]
fn someone_assigned_between_the_read_and_the_write_stays() {
    both_ways(|_| {}, someone_assigned_meanwhile_stays);
    both_ways(add_codeowners, someone_assigned_meanwhile_stays);
}

#[test]
fn the_json_output_names_the_assignee_that_was_saved() {
    both_ways(|_| {}, json_names_who_was_saved);
}

#[test]
fn a_named_assignee_wins_over_one_assigned_meanwhile() {
    both_ways(|_| {}, a_named_assignee_wins);
}

#[test]
fn an_unassigned_ticket_gets_the_codeowners_owner_else_the_current_user() {
    both_ways(|_| {}, |ws| an_unassigned_ticket_gets_an_owner(ws, "tester"));
    both_ways(add_codeowners, |ws| an_unassigned_ticket_gets_an_owner(ws, "olivia"));
}
