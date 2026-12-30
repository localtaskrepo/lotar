//! DEV-1947: `sprint add|move|remove <ref> --select*` acts on the sprint named
//! first, and a selection that finds no ticket says so. DEV-2398: a number that
//! names no sprint is refused when a full ticket ID follows it.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use crate::common::mcp::tool_call;
use lotar::services::sprint_service::SprintService;
use lotar::storage::manager::Storage;
use serde_json::{Value, json};
use std::fs;
use tempfile::TempDir;

const NO_MATCH: &str = "No ticket matches the selection.";
const NOTHING_NAMED: &str = "Provide at least one task identifier via arguments or --select filters (REST and MCP: tasks or query).";

fn lotar(tmp: &TempDir) -> assert_cmd::Command {
    let mut cmd = silent_in(tmp.path());
    cmd.env_remove("LOTAR_TASKS_DIR");
    cmd
}

/// GA-1 to GA-3, GA-3 done; sprint 1 active, sprint 2 pending; release 1.0.0.
fn workspace() -> TempDir {
    let tmp = crate::common::temp_dir();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(&tasks_dir).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: GA\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
    for title in ["One", "Two", "Three"] {
        lotar(&tmp).succeeds(&["add", title]);
    }
    lotar(&tmp).succeeds(&["status", "GA-3", "Done"]);
    for label in ["S1", "S2"] {
        lotar(&tmp).succeeds(&["sprint", "create", "--label", label]);
    }
    lotar(&tmp).succeeds(&["sprint", "start", "1"]);
    lotar(&tmp).succeeds(&["release", "create", "1.0.0"]);
    tmp
}

/// The tickets of sprints 1 and 2.
fn members(tmp: &TempDir) -> [Vec<String>; 2] {
    let storage = Storage::new(&tmp.path().join(".tasks"));
    [1, 2].map(|id| SprintService::get(&storage, id).unwrap().sprint.tasks.iter().map(|entry| entry.id.clone()).collect())
}

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(ToString::to_string).collect()
}

#[test]
fn add_move_and_remove_take_the_sprint_first() {
    let tmp = workspace();
    for reference in ["2", "#2", "next"] {
        lotar(&tmp).succeeds(&["sprint", "add", reference, "--select", "status:Done"]);
        assert_eq!(members(&tmp), [ids(&[]), ids(&["GA-3"])], "add {reference}");

        lotar(&tmp).succeeds(&["sprint", "remove", reference, "--select", "status:Done"]);
        assert_eq!(members(&tmp), [ids(&[]), ids(&[])], "remove {reference}");

        lotar(&tmp).succeeds(&["sprint", "add", "--sprint", "1", "GA-3"]);
        lotar(&tmp).succeeds(&["sprint", "move", reference, "--select", "status:Done"]);
        assert_eq!(members(&tmp), [ids(&[]), ids(&["GA-3"])], "move {reference}");
        lotar(&tmp).succeeds(&["sprint", "remove", "--sprint", "2", "GA-3"]);
    }
}

#[test]
fn each_value_flag_alone_takes_the_sprint_first() {
    for (flag, value, found) in [
        ("--select-status", "Done", &["GA-3"][..]),
        ("--select-tag", "ui", &["GA-1"]),
        ("--select-priority", "High", &["GA-1"]),
        ("--select-type", "Bug", &["GA-1"]),
        ("--select-project", "GA", &["GA-1", "GA-2", "GA-3"]),
    ] {
        let tmp = workspace();
        lotar(&tmp).succeeds(&["task", "edit", "GA-1", "--tag", "ui", "--priority", "High", "--type", "Bug"]);
        lotar(&tmp).succeeds(&["sprint", "add", "2", flag, value]);
        assert_eq!(members(&tmp), [ids(&[]), ids(found)], "{flag}");
    }
}

#[test]
fn a_positional_that_names_no_sprint_stays_a_ticket() {
    let tmp = workspace();
    lotar(&tmp).succeeds(&["sprint", "add", "GA-1", "--select", "status:Done"]);
    assert_eq!(members(&tmp), [ids(&["GA-1", "GA-3"]), ids(&[])]);
    lotar(&tmp).succeeds(&["sprint", "remove", "3", "--select", "id:GA-1"]);
    assert_eq!(members(&tmp), [ids(&[]), ids(&[])], "there is no sprint 3");
}

/// Runs `sprint add|move|remove` with `rest` in text and JSON: each is refused
/// for the missing sprint `number` and leaves the memberships alone.
fn refuses_missing_sprint(tmp: &TempDir, number: &str, rest: &[&str]) {
    let before = members(tmp);
    let message = format!("Sprint #{number} not found. Name the sprint with --sprint <id>, or ticket {number} by its full ID.");
    for action in ["add", "move", "remove"] {
        for format in ["text", "json"] {
            let args = [&["--format", format, "sprint", action, number][..], rest].concat();
            let out = lotar(tmp).output_of(&args);
            let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert_eq!(out.status.code(), Some(1), "{args:?}: {text}");
            assert!(text.contains(&message), "{args:?}: {text}");
            assert_eq!(members(tmp), before, "{args:?}");
        }
    }
}

#[test]
fn a_missing_sprint_before_a_full_id_is_refused() {
    let tmp = workspace();
    lotar(&tmp).succeeds(&["sprint", "add", "--sprint", "1", "GA-2"]);
    lotar(&tmp).succeeds(&["sprint", "add", "--sprint", "2", "GA-3"]);
    // Ticket 3 exists, ticket 9 doesn't.
    for number in ["3", "9"] {
        for rest in [&["GA-1"][..], &["GA-2"], &["1", "GA-2"], &["GA-2", "--select", "status:Done"]] {
            refuses_missing_sprint(&tmp, number, rest);
        }
    }
    lotar(&tmp).succeeds(&["sprint", "close", "1"]);
    refuses_missing_sprint(&tmp, "3", &["GA-2"]);
}

#[test]
fn bare_numbers_without_such_a_sprint_stay_tickets() {
    let tmp = workspace();
    lotar(&tmp).succeeds(&["sprint", "add", "3", "1"]);
    assert_eq!(members(&tmp), [ids(&["GA-1", "GA-3"]), ids(&[])]);
    lotar(&tmp).succeeds(&["sprint", "remove", "3"]);
    assert_eq!(members(&tmp), [ids(&["GA-1"]), ids(&[])]);
    lotar(&tmp).succeeds(&["sprint", "add", "--sprint", "2", "3", "GA-2"]);
    assert_eq!(members(&tmp), [ids(&["GA-1"]), ids(&["GA-2", "GA-3"])]);
}

#[test]
fn the_sprint_option_wins_over_the_first_positional() {
    let tmp = workspace();
    lotar(&tmp).succeeds(&["sprint", "add", "--sprint", "1", "2", "--select", "status:Done"]);
    assert_eq!(members(&tmp), [ids(&["GA-2", "GA-3"]), ids(&[])]);
}

#[test]
fn a_number_without_a_selection_stays_a_ticket() {
    let tmp = workspace();
    lotar(&tmp).succeeds(&["sprint", "add", "2"]);
    assert_eq!(members(&tmp), [ids(&["GA-2"]), ids(&[])]);
}

#[test]
fn an_empty_query_does_not_turn_the_sprint_into_a_ticket() {
    let tmp = workspace();
    let (ok, text) = lotar(&tmp).text(&["sprint", "add", "2", "--select", ""]);
    assert!(!ok && text.contains(NOTHING_NAMED), "{text}");
    assert_eq!(members(&tmp), [ids(&[]), ids(&[])]);
}

#[test]
fn a_selection_without_tickets_says_so() {
    let tmp = workspace();
    for command in ["sprint", "release"] {
        for action in ["add", "move", "remove"] {
            for format in ["text", "json"] {
                let args = ["--format", format, command, action, "1", "--select", "title:zzzz"];
                let out = lotar(&tmp).output_of(&args);
                let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
                assert_eq!(out.status.code(), Some(1), "{args:?}: {text}");
                assert!(text.contains(NO_MATCH) && !text.contains(NOTHING_NAMED), "{args:?}: {text}");
            }
        }
    }
    assert_eq!(members(&tmp), [ids(&[]), ids(&[])]);

    for args in [&["sprint", "add"][..], &["release", "add", "1.0.0"]] {
        let (ok, text) = lotar(&tmp).text(args);
        assert!(!ok && text.contains(NOTHING_NAMED), "{args:?}: {text}");
    }
}

fn post(path: &str, body: &Value) -> (u16, String) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let request = lotar::api_server::HttpRequest {
        method: "POST".into(),
        path: path.into(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    };
    let response = api.handle_request(&request);
    (response.status, String::from_utf8_lossy(&response.body).into_owned())
}

#[test]
fn rest_and_mcp_say_that_no_ticket_matches_the_query() {
    let tmp = workspace();
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tmp.path().join(".tasks").to_string_lossy());
    let changes = [("release", "releases", "add"), ("release", "releases", "move"), ("release", "releases", "remove")];
    for (key, route, action) in changes.into_iter().chain([("sprint", "sprints", "add"), ("sprint", "sprints", "remove")]) {
        let body = json!({key: 1, "tasks": [], "query": "title:zzzz"});
        let (status, answer) = post(&format!("/api/{route}/{action}"), &body);
        assert!(status == 400 && answer.contains(NO_MATCH), "{route} {action}: {status} {answer}");
        let answer = tool_call(1, &format!("{key}_{action}"), &body).to_string();
        assert!(answer.contains(NO_MATCH), "{key}_{action}: {answer}");
    }
    let (status, answer) = post("/api/releases/add", &json!({"release": 1, "tasks": []}));
    assert!(status == 400 && answer.contains(NOTHING_NAMED), "{status} {answer}");
    let answer = tool_call(1, "release_add", &json!({"release": 1, "tasks": []})).to_string();
    assert!(answer.contains(NOTHING_NAMED), "{answer}");
}
