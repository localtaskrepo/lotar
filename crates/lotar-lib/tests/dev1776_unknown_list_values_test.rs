//! DEV-1776: `lotar list` lists the statuses, priorities and types it knows,
//! warns about the others, and its value flags take comma lists. Interfaces
//! without a reader for the warning still refuse an unknown value, and an
//! excluded one excludes nothing on every interface.
use crate::common;
use crate::common::env_mutex::EnvVarGuard;
use common::cli::{lotar_in, queue_lotar};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const VALUES: &str = "issue:\n  states: [Todo, In Progress, Done]\n  priorities: [Low, High]\n  types: [Feature, Bug]\n";

fn folder(sandbox: &Path, repo: &str, config: &str) -> PathBuf {
    let tasks = sandbox.join(repo).join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), config).unwrap();
    tasks
}

fn ticket(tasks: &Path, id: &str, status: &str, priority: &str, ty: &str) {
    let (project, number) = id.rsplit_once('-').unwrap();
    std::fs::create_dir_all(tasks.join(project)).unwrap();
    let at = format!("2026-01-0{number}T00:00:00Z");
    let yaml = format!("title: Ticket {number}\nstatus: {status}\npriority: {priority}\ntype: {ty}\ntags: [ready]\ncreated: {at}\nmodified: {at}\n");
    std::fs::write(tasks.join(project).join(format!("{number}.yml")), yaml).unwrap();
}

/// CP-3 holds a status, a priority and a type nothing configures any more.
fn workspace() -> (tempfile::TempDir, PathBuf) {
    let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let tasks = folder(sandbox.path(), "app", &format!("default:\n  project: CP\n{VALUES}"));
    ticket(&tasks, "CP-1", "Todo", "Low", "Feature");
    ticket(&tasks, "CP-2", "In Progress", "High", "Bug");
    ticket(&tasks, "CP-3", "Parked", "Old", "Spike");
    (sandbox, tasks)
}

/// Whether it succeeded, the listed IDs in order, and stderr.
fn list_as(tasks: &Path, command: &[&str], args: &[&str]) -> (bool, Vec<String>, String) {
    let mut cmd = lotar_in(tasks.parent().unwrap());
    cmd.env_remove("LOTAR_TASKS_DIR").env("LOTAR_IGNORE_HOME_CONFIG", "1").arg("--tasks-dir").arg(tasks);
    let out = cmd.args(["--format", "json"]).args(command).args(args).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if !out.status.success() {
        return (false, Vec::new(), format!("{}{stderr}", String::from_utf8_lossy(&out.stdout)));
    }
    let json: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|err| panic!("stdout is not one JSON document: {err}: {out:?}"));
    (true, json["tasks"].as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap().to_string()).collect(), stderr)
}

/// The listed IDs and the one warning, if any.
fn listed(tasks: &Path, args: &[&str]) -> (Vec<String>, Option<String>) {
    let (ok, ids, stderr) = list_as(tasks, &["list"], args);
    assert!(ok, "{args:?}: {stderr}");
    let mut warnings = stderr.lines().filter(|line| line.contains("Skipped"));
    let warning = warnings.next().map(|line| serde_json::from_str::<Value>(line).unwrap()["message"].as_str().unwrap().to_string());
    assert!(warnings.next().is_none(), "{args:?}: {stderr}");
    (ids, warning)
}

fn refused(tasks: &Path, args: &[&str]) -> String {
    let (ok, _, text) = list_as(tasks, &["list"], args);
    assert!(!ok && !text.contains("Skipped"), "{args:?}: {text}");
    text
}

#[test]
fn known_values_are_listed_and_the_others_named_in_one_warning() {
    let (_sandbox, tasks) = workspace();
    let status = "Skipped status 'Review': not enabled for this project. Valid statuses: Todo, In Progress, Done";
    for args in [
        &["status:Todo,Review"][..],
        &["status:Review", "status:Todo"],
        &["-s", "Todo", "-s", "Review"],
        &["--status", "Todo,Review"],
        &["--status", "Review", "status:Todo"],
        &["--project", "CP", "status:Todo,Review,review"],
        &["project:CP status:Todo,Review"],
    ] {
        assert_eq!(listed(&tasks, args), (vec!["CP-1".to_string()], Some(status.to_string())), "{args:?}");
    }
    let priority = "Skipped priority 'P9': not enabled for this project. Valid priorities: Low, High";
    let ty = "Skipped type 'Chore', 'Epic': not enabled for this project. Valid types: Feature, Bug";
    for args in [["priority:High,P9", "type:Bug,Chore,Epic"], ["--priority=High,P9", "--type=Bug,Chore,Epic"]] {
        assert_eq!(listed(&tasks, &args), (vec!["CP-2".to_string()], Some(format!("{priority}. {ty}"))), "{args:?}");
    }
    // `lotar task list` is the same command.
    let (ok, ids, stderr) = list_as(&tasks, &["task", "list"], &["--status", "Todo,Review"]);
    assert!(ok && ids == ["CP-1"] && stderr.contains(status), "{ids:?} {stderr}");
}

#[test]
fn value_flags_take_comma_lists() {
    let (_sandbox, tasks) = workspace();
    let both = (vec!["CP-2".to_string(), "CP-1".to_string()], None);
    for args in [["--status", "todo, in-progress"], ["-P", "High,Low,"], ["-t", "Bug,Feature"]] {
        assert_eq!(listed(&tasks, &args), both, "{args:?}");
    }
}

#[test]
fn a_filter_without_a_known_value_is_an_error() {
    let (_sandbox, tasks) = workspace();
    for args in [&["status:Review"][..], &["status:Review,Blocked"], &["-s", "Review", "-s", "Blocked"], &["status:Todo,Nope", "status=Review"]] {
        let text = refused(&tasks, args);
        assert!(text.contains("Status validation failed: Status 'Review' is not enabled for this project. Valid statuses: Todo, In Progress, Done"), "{text}");
    }
    // Each filter counts on its own, and the error comes without a warning.
    assert!(refused(&tasks, &["status:Todo,Review", "priority:P9"]).contains("Priority 'P9' is not enabled"));
    assert!(refused(&tasks, &["--type", "Chore,Epic"]).contains("Type 'Chore' is not enabled"));
    assert!(refused(&tasks, &["--status", "", "--status", "Todo"]).contains("Status cannot be empty"));
}

#[test]
fn a_status_only_tickets_hold_is_still_found() {
    let (_sandbox, tasks) = workspace();
    assert_eq!(listed(&tasks, &["status:parked"]), (vec!["CP-3".to_string()], None));
    let (ids, warning) = listed(&tasks, &["--status", "Todo,parked,Review"]);
    assert_eq!(ids, ["CP-3", "CP-1"]);
    assert!(warning.unwrap().starts_with("Skipped status 'Review':"));
}

#[test]
fn an_excluded_value_leaves_out_only_tickets_that_hold_it() {
    let (_sandbox, tasks) = workspace();
    let all = ["CP-3", "CP-2", "CP-1"];
    for args in ["-status:Shipped", "-priority:P9", "-type:Epic", "-status:Shipped,Wontdo -priority:P9"] {
        assert_eq!(listed(&tasks, &[args]), (all.map(String::from).to_vec(), None), "{args}");
    }
    assert_eq!(listed(&tasks, &["-status:Todo,Shipped"]).0, ["CP-3", "CP-2"]);
    // Nothing configures these, but CP-3 holds them.
    for args in ["-status:parked", "-priority:old", "-type:spike"] {
        assert_eq!(listed(&tasks, &[args]).0, ["CP-2", "CP-1"], "{args}");
    }
}

#[test]
fn all_repos_skip_what_no_repo_has() {
    let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let app = folder(sandbox.path(), "app", "default:\n  project: APP\nissue:\n  states: [Todo, Done]\nrepos:\n  web: ../web\n");
    let web = folder(sandbox.path(), "web", "default:\n  project: WEB\nissue:\n  states: [Todo, Shipped]\n");
    ticket(&app, "APP-1", "Todo", "Low", "Bug");
    ticket(&web, "WEB-2", "Shipped", "Low", "Bug");
    let (ids, warning) = listed(&app, &["--all-repos", "status:Todo,Shipped,Review"]);
    assert_eq!(ids, ["WEB-2", "APP-1"]);
    assert_eq!(warning.unwrap(), "Skipped status 'Review': not enabled in any listed repo. Valid statuses: Todo, Done, Shipped");
    // A value one repo has is no reason to warn.
    assert_eq!(listed(&app, &["--all-repos", "--status", "Todo,Shipped"]), (vec!["WEB-2".to_string(), "APP-1".to_string()], None));
    assert!(refused(&app, &["--all-repos", "status:Review,Blocked"]).contains("Status 'Review' is not enabled"));
    assert_eq!(listed(&app, &["--all-repos", "-status:Review,Shipped"]), (vec!["APP-1".to_string()], None));
}

#[test]
fn rest_and_mcp_refuse_unknown_values_but_take_excluded_ones() {
    let (_sandbox, tasks) = workspace();
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks.to_string_lossy().as_ref());
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let rest = |query: &str| {
        let resp = api.handle_request(&lotar::api_server::HttpRequest {
            method: "GET".into(),
            path: "/api/tasks/list".into(),
            query: [("query".to_string(), query.to_string())].into(),
            headers: Default::default(),
            body: Vec::new(),
        });
        (resp.status, serde_json::from_slice::<Value>(&resp.body).unwrap())
    };
    let mcp = |query: &str| -> Value {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "task/list", "params": {"query": query}});
        serde_json::from_str(&lotar::mcp::server::handle_json_line(&line.to_string())).unwrap()
    };
    for query in ["status:Todo,Review", "priority:Low,P9", "type:Bug,Chore"] {
        let (status, body) = rest(query);
        assert!(status == 400 && body.to_string().contains("is not enabled"), "{query}: {status} {body}");
        let answer = mcp(query);
        assert!(answer.to_string().contains("is not enabled"), "{query}: {answer}");
    }
    for query in ["-status:Shipped", "-priority:P9", "-type:Epic"] {
        let (status, body) = rest(query);
        assert!(status == 200 && body["data"]["tasks"].as_array().unwrap().len() == 3, "{query}: {status} {body}");
        let answer = mcp(query);
        let payload: Value = serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["tasks"].as_array().unwrap().len(), 3, "{query}: {payload}");
    }
}

#[test]
fn automation_and_planner_refuse_unknown_values_but_take_excluded_ones() {
    let (sandbox, tasks) = workspace();
    let root = tasks.parent().unwrap();
    let run = |args: &[&str]| {
        let mut cmd = queue_lotar(root, sandbox.path().join("queue"));
        let out = cmd.env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1").args(args).output().unwrap();
        (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    };
    std::fs::write(
        tasks.join("automation.yml"),
        "automation:\n  rules:\n    - name: Mark\n      \"on\":\n        manual:\n          add:\n            tags: [marked]\n",
    )
    .unwrap();
    let (ok, text) = run(&["automation", "run", "Mark", "--dry-run", "--select", "status:Todo,Review"]);
    assert!(!ok && text.contains("Status 'Review' is not enabled"), "{text}");
    let (ok, text) = run(&["automation", "run", "Mark", "--dry-run", "--select", "-status:Shipped -priority:P9"]);
    assert!(ok && text.contains("CP-1") && text.contains("CP-2"), "{text}");

    let queue = sandbox.path().join("queue");
    std::fs::create_dir_all(&queue).unwrap();
    let now = jiff::Timestamp::now();
    let reset = now.checked_add(jiff::SignedDuration::from_hours(72)).unwrap();
    let reading = json!({"provider": "claude", "account": null, "window": "seven_day", "status": "allowed", "used_percent": 40.0,
        "resets_at": reset.to_string(), "read_at": now.to_string(), "job_id": null});
    std::fs::write(queue.join("usage.json"), json!({"readings": [reading]}).to_string()).unwrap();
    let plan = |eligible: &str| {
        let planner = format!("agent:\n  planner:\n    claude:\n      eligible: \"{eligible}\"\n      start: {{tag: go}}\n");
        std::fs::write(tasks.join("config.yml"), format!("default:\n  project: CP\n{VALUES}{planner}")).unwrap();
        run(&["--format", "json", "agent", "plan"]).1
    };
    let text = plan("status:Todo,Review");
    assert!(text.contains("Status 'Review' is not enabled"), "{text}");
    let text = plan("tag:ready -status:Shipped -priority:P9");
    assert!(!text.contains("is not enabled") && text.contains("CP-1"), "{text}");
}
