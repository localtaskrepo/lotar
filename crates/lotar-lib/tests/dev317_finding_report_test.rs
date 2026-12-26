//! DEV-317: a finding key reports a problem once, from the CLI, REST and MCP.
use crate::common::env_mutex::EnvVarGuard;
use crate::common::{TestFixtures, cargo_bin_in};
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::routes;
use serde_json::{Value, json};
use std::collections::HashMap;

const CONFIG: &str = "default:\n  project: REPO\nissue:\n  states: [Todo, InProgress, Done, WontDo]\n  done_states: [Done, WontDo]\n  wont_do_states: [WontDo]\ncustom:\n  fields: [product]\n";

fn add(fixtures: &TestFixtures, args: &[&str]) -> std::process::Output {
    cargo_bin_in(fixtures).env("LOTAR_DEFAULT_REPORTER", "scanner").args(["--tasks-dir", fixtures.tasks_root.to_str().unwrap()]).args(args).output().unwrap()
}

fn add_json(fixtures: &TestFixtures, key: &str, description: &str) -> Value {
    let output = add(fixtures, &["--format", "json", "add", "Leftover worktrees", "--finding", key, "-D", description]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

fn set_status(fixtures: &TestFixtures, id: &str, status: &str) {
    let output = add(fixtures, &["status", id, status]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

fn listed_ids(fixtures: &TestFixtures, query: &str) -> Vec<String> {
    let output = add(fixtures, &["--format", "json", "list", query]);
    let listed: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|err| panic!("{err}: {} {}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)));
    listed["tasks"].as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap().to_string()).collect()
}

#[test]
fn cli_finding_is_reported_once_and_the_newest_ticket_decides() {
    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(&fixtures.tasks_root, CONFIG);

    // None: a new ticket that carries the key, even though the project
    // limits custom fields to `product`.
    let first = add_json(&fixtures, "worktrees:lotar", "3 stale worktrees");
    assert_eq!(first["created"], json!(true));
    assert_eq!(first["state"], json!("new"));
    assert_eq!(first["id"], json!("REPO-1"));
    assert_eq!(first["task"]["custom_fields"]["finding"], json!("worktrees:lotar"));

    // Open: a comment with the new report instead of a second ticket.
    let again = add_json(&fixtures, "worktrees:lotar", "now 4 stale worktrees");
    assert_eq!((again["created"].clone(), again["state"].clone(), again["id"].clone()), (json!(false), json!("open"), json!("REPO-1")));
    let comment = again["task"]["comments"][0]["text"].as_str().unwrap();
    assert!(comment.starts_with("Reported again by scanner on "), "{comment}");
    assert!(comment.ends_with("now 4 stale worktrees"), "{comment}");

    // Done: a new ticket related to the fixed one.
    set_status(&fixtures, "REPO-1", "Done");
    let recurred = add_json(&fixtures, "worktrees:lotar", "back again");
    assert_eq!((recurred["created"].clone(), recurred["state"].clone(), recurred["id"].clone()), (json!(true), json!("recurred"), json!("REPO-2")));
    assert_eq!(recurred["task"]["relationships"]["related"], json!(["REPO-1"]));

    // WontDo: the owner decided to live with it; nothing is created.
    set_status(&fixtures, "REPO-2", "WontDo");
    let output = add(&fixtures, &["add", "Leftover worktrees", "--finding", "worktrees:lotar"]);
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("REPO-2"), "{text}");
    assert!(text.contains("won't do"), "{text}");
    let suppressed = add_json(&fixtures, "worktrees:lotar", "still there");
    assert_eq!((suppressed["created"].clone(), suppressed["state"].clone(), suppressed["id"].clone()), (json!(false), json!("suppressed"), json!("REPO-2")));

    // A different key is its own finding, and the key is a list filter.
    let other = add_json(&fixtures, "ci:lotar", "CI is red");
    assert_eq!(other["id"], json!("REPO-3"));
    assert_eq!(listed_ids(&fixtures, "finding=worktrees:lotar"), vec!["REPO-2".to_string(), "REPO-1".to_string()]);
}

const DROPPED: &str = "default:\n  project: REPO\nissue:\n  states: [Todo, InProgress, Rejected, Done, Dropped]\n  done_states: [Done, Dropped]\n";

/// DEV-1856: `issue.wont_do_states` says which statuses drop a finding.
#[test]
fn a_finding_in_a_configured_wont_do_state_is_suppressed() {
    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(&fixtures.tasks_root, &format!("{DROPPED}  wont_do_states: [Dropped]\n"));
    add_json(&fixtures, "worktrees:lotar", "3 stale worktrees");
    set_status(&fixtures, "REPO-1", "Dropped");
    let again = add_json(&fixtures, "worktrees:lotar", "still there");
    assert_eq!((&again["created"], &again["state"], &again["id"]), (&json!(false), &json!("suppressed"), &json!("REPO-1")));

    // Rejected is neither done nor won't do here, whatever its name says.
    add_json(&fixtures, "ci:lotar", "CI is red");
    set_status(&fixtures, "REPO-2", "Rejected");
    let again = add_json(&fixtures, "ci:lotar", "CI is red again");
    assert_eq!((&again["created"], &again["state"], &again["id"]), (&json!(false), &json!("open"), &json!("REPO-2")));
}

/// DEV-1856: a project from before the key has no won't-do states, whatever
/// their names, and `config validate` says so until the key is set.
#[test]
fn without_the_key_no_status_is_wont_do_and_validate_points_at_it() {
    let fixtures = TestFixtures::new();
    let old = CONFIG.replace("  wont_do_states: [WontDo]\n", "");
    fixtures.create_config_in_dir(&fixtures.tasks_root, &old);
    add_json(&fixtures, "worktrees:lotar", "3 stale worktrees");
    set_status(&fixtures, "REPO-1", "WontDo");
    let again = add_json(&fixtures, "worktrees:lotar", "still there");
    assert_eq!((&again["created"], &again["state"], &again["id"]), (&json!(true), &json!("recurred"), &json!("REPO-2")));

    let validate = |args: &[&str]| {
        let output = add(&fixtures, args);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
    };
    let hint = "issue.wont_do_states is not set";
    let text = validate(&["config", "validate"]);
    assert!(text.contains(hint) && text.contains("Done, WontDo"), "{text}");
    assert!(!validate(&["config", "validate", "--errors-only"]).contains(hint));
    for set in ["[WontDo]", "[]"] {
        fixtures.create_config_in_dir(&fixtures.tasks_root, &old.replace("  done_states", &format!("  wont_do_states: {set}\n  done_states")));
        let text = validate(&["config", "validate"]);
        assert!(!text.contains(hint), "{set}: {text}");
    }
    // One done status: nothing to tell apart.
    fixtures.create_config_in_dir(&fixtures.tasks_root, "default:\n  project: REPO\nissue:\n  states: [Todo, Done]\n");
    let text = validate(&["config", "validate"]);
    assert!(!text.contains(hint), "{text}");
}

#[test]
fn recurring_finding_does_not_lock_unrelated_projects() {
    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(&fixtures.tasks_root, CONFIG);
    let first = add_json(&fixtures, "inbox:QIS-230", "Waiting for QIS-230.");
    set_status(&fixtures, first["id"].as_str().unwrap(), "Done");
    let unrelated = fixtures.tasks_root.join("STD");
    std::fs::create_dir(&unrelated).unwrap();
    let _lock = lotar::storage::safety::acquire_storage_lock(&unrelated, "task").unwrap();

    let output = cargo_bin_in(&fixtures)
        .env("LOTAR_STORAGE_LOCK_WAIT_MS", "1")
        .env("LOTAR_DEBUG", "1")
        .args(["--tasks-dir", fixtures.tasks_root.to_str().unwrap()])
        .args(["--format", "json", "add", "Waiting for QIS-230", "-p", "REPO", "--finding", "inbox:QIS-230", "-D", "Waiting for QIS-230."])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(!stderr.contains("STD/.task.lock"), "{stderr}");
    let recurred: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(recurred["state"], "recurred");
    assert_eq!(recurred["task"]["relationships"]["related"], json!(["REPO-1"]));
}

#[test]
fn cli_parallel_reports_of_one_key_create_one_ticket() {
    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(&fixtures.tasks_root, CONFIG);
    let outputs: Vec<std::process::Output> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..6)
            .map(|n| {
                let fixtures = &fixtures;
                scope.spawn(move || {
                    let description = format!("run {n}");
                    add(fixtures, &["--format", "json", "add", "CI is red", "--finding", "ci:main", "-D", &description])
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut states = Vec::new();
    for output in outputs {
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["id"], json!("REPO-1"), "{result}");
        states.push(result["state"].as_str().unwrap().to_string());
    }
    states.sort();
    assert_eq!(states, ["new", "open", "open", "open", "open", "open"]);
    assert_eq!(listed_ids(&fixtures, "finding=ci:main"), ["REPO-1"]);
    let stored = std::fs::read_to_string(fixtures.tasks_root.join("REPO/1.yml")).unwrap();
    assert_eq!(stored.matches("Reported again by scanner").count(), 5, "{stored}");
}

#[test]
fn cli_created_automation_runs_only_for_new_tickets() {
    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(&fixtures.tasks_root, CONFIG);
    std::fs::write(
        fixtures.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Triage\n      on:\n        created:\n          comment: \"Triaged ${{ticket.id}}\"\n",
    )
    .unwrap();
    add_json(&fixtures, "ci:main", "first");
    add_json(&fixtures, "ci:main", "second");
    let stored = std::fs::read_to_string(fixtures.tasks_root.join("REPO/1.yml")).unwrap();
    assert_eq!(stored.matches("Triaged REPO-1").count(), 1, "{stored}");
    assert_eq!(stored.matches("Reported again").count(), 1, "{stored}");
}

#[test]
fn rest_and_mcp_report_findings() {
    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(&fixtures.tasks_root, CONFIG);
    let _env = [EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_str().unwrap()), EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1")];
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let post = |body: Value| {
        let response = api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: "/api/tasks/add".into(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: serde_json::to_vec(&body).unwrap(),
        });
        let parsed: Value = serde_json::from_slice(&response.body).unwrap();
        (response.status, parsed)
    };

    let (status, created) = post(json!({"title": "CI is red", "finding": "ci:main", "reporter": "scanner"}));
    assert_eq!(status, 201, "{created}");
    assert_eq!(created["finding"], json!({"created": true, "state": "new", "id": "REPO-1"}));
    assert_eq!(created["data"]["custom_fields"]["finding"], json!("ci:main"));

    let (status, again) = post(json!({"title": "CI is red", "finding": "ci:main", "description": "still red"}));
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["finding"], json!({"created": false, "state": "open", "id": "REPO-1"}));
    assert_eq!(again["data"]["id"], json!("REPO-1"));

    let (status, invalid) = post(json!({"title": "CI is red", "finding": "  "}));
    assert_eq!(status, 400, "{invalid}");

    let call = |arguments: Value| {
        let request = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "task_create", "arguments": arguments}
        });
        let response: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&serde_json::to_string(&request).unwrap())).unwrap();
        assert!(response.get("error").is_none(), "{response}");
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str::<Value>(text).unwrap()
    };
    let open = call(json!({"title": "CI is red", "finding": "ci:main"}));
    assert_eq!(open["finding"], json!({"created": false, "state": "open", "id": "REPO-1"}));
    assert_eq!(open["task"]["id"], json!("REPO-1"));

    let mut storage = fixtures.create_storage();
    lotar::services::task_service::TaskService::update(
        &mut storage,
        "REPO-1",
        lotar::api_types::TaskUpdate { status: Some("WontDo".to_string()), ..Default::default() },
    )
    .unwrap();
    let suppressed = call(json!({"title": "CI is red", "finding": "ci:main"}));
    assert_eq!(suppressed["finding"], json!({"created": false, "state": "suppressed", "id": "REPO-1"}));
    let plain = call(json!({"title": "No finding"}));
    assert!(plain.get("finding").is_none(), "{plain}");
    assert_eq!(plain["task"]["id"], json!("REPO-2"));
}

/// DEV-321: a daily scan reports the same finding again and again; a report
/// that says nothing new records the date instead of adding a comment.
#[test]
fn cli_repeated_report_without_news_records_the_date_instead_of_a_comment() {
    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(&fixtures.tasks_root, CONFIG);
    let today = jiff::ZonedDateTime::now().strftime("%Y-%m-%d").to_string();
    let comments = |task: &Value| task["comments"].as_array().map_or(0, Vec::len);

    add_json(&fixtures, "deps:jest", "jest 30 breaks the build");

    // Same text as the ticket: no comment, the date is recorded.
    let same = add_json(&fixtures, "deps:jest", "jest 30 breaks the build");
    assert_eq!((same["created"].clone(), same["state"].clone(), same["id"].clone()), (json!(false), json!("open"), json!("REPO-1")));
    assert_eq!(comments(&same["task"]), 0, "{same}");
    assert_eq!(same["task"]["custom_fields"]["finding_seen"], json!(today));
    assert!(same["message"].as_str().unwrap().contains("seen again"), "{same}");

    // A changed description is news: a comment.
    let changed = add_json(&fixtures, "deps:jest", "jest 30.1 still breaks it");
    assert_eq!(comments(&changed["task"]), 1, "{changed}");

    // The same text as the last report comment, or no text: no comment.
    let repeat = add_json(&fixtures, "deps:jest", "jest 30.1 still breaks it");
    assert_eq!(comments(&repeat["task"]), 1, "{repeat}");
    let output = add(&fixtures, &["add", "Outdated jest", "--finding", "deps:jest"]);
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("REPO-1") && text.contains("seen again"), "{text}");
    let stored = std::fs::read_to_string(fixtures.tasks_root.join("REPO/1.yml")).unwrap();
    assert_eq!(stored.matches("Reported again").count(), 1, "{stored}");
    assert!(stored.contains(&format!("finding_seen: '{today}'")) || stored.contains(&format!("finding_seen: {today}")), "{stored}");

    // The field is a list filter, like `finding`.
    assert_eq!(listed_ids(&fixtures, &format!("finding_seen={today}")), ["REPO-1"]);
}

/// DEV-1206: a bundle and the similar-title list work over REST and MCP as
/// they do in `lotar add`.
#[test]
fn rest_and_mcp_bundle_findings_and_name_similar_tickets() {
    let fixtures = TestFixtures::new();
    fixtures.create_config_in_dir(&fixtures.tasks_root, CONFIG);
    let _env = [EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_str().unwrap()), EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1")];
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let post = |body: Value| {
        let response = api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: "/api/tasks/add".into(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: serde_json::to_vec(&body).unwrap(),
        });
        (response.status, serde_json::from_slice::<Value>(&response.body).unwrap())
    };
    let call = |arguments: Value| {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "task_create", "arguments": arguments}});
        let response: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&serde_json::to_string(&request).unwrap())).unwrap();
        assert!(response.get("error").is_none(), "{response}");
        serde_json::from_str::<Value>(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };

    // REST starts today's bundle, MCP joins it.
    let (status, started) = post(json!({"title": "Stale worktree", "finding": "health:worktrees", "bundle": "health"}));
    assert_eq!(status, 201, "{started}");
    assert_eq!(started["finding"], json!({"created": true, "state": "new", "id": "REPO-1"}));
    assert!(started["data"]["title"].as_str().unwrap().starts_with("Health "), "{started}");
    assert!(started.get("similar").is_none(), "{started}");
    let joined = call(json!({"title": "Old branch", "finding": "health:branches", "bundle": "health"}));
    assert_eq!(joined["finding"], json!({"created": false, "state": "bundled", "id": "REPO-1"}));
    let (status, bad) = post(json!({"title": "Stale worktree", "finding": "health:x", "bundle": "two words"}));
    assert_eq!(status, 400, "{bad}");
    let (status, unkeyed) = post(json!({"title": "Stale worktree", "bundle": "health"}));
    assert_eq!(status, 400, "{unkeyed}");

    // A title like an open ticket's: created, and that ticket named.
    let (status, first) = post(json!({"title": "opgate restart while the Mac is locked drops the signing key"}));
    assert_eq!(status, 201, "{first}");
    assert!(first.get("similar").is_none(), "{first}");
    let (_, second) = post(json!({"title": "opgate restart on a locked Mac drops the signing key"}));
    assert_eq!(second["similar"], json!([{"id": "REPO-2", "title": "opgate restart while the Mac is locked drops the signing key"}]));
    let third = call(json!({"title": "opgate restart on a locked Mac drops signing key"}));
    assert_eq!(third["task"]["id"], json!("REPO-4"));
    assert_eq!(third["similar"].as_array().map(Vec::len), Some(2), "{third}");
}
