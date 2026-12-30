//! DEV-2202: `parent:` finds an epic's children across repos, whether the
//! child names the epic as `<repo>:<ID>` or only the epic lists the child.
use crate::cli_serve_features_test::{HUB_ARGS, hub_json, spawn_serve};
use crate::common;
use common::cli::{Run, lotar_in};
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const REPOS: &str = "repos:\n  beta: ../b\n  me: .\n";

fn sandbox() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

fn folder(sandbox: &Path, repo: &str, config: &str) -> PathBuf {
    let tasks = sandbox.join(repo).join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), config).unwrap();
    tasks
}

/// A ticket with `links` as its relationships.
fn ticket(tasks: &Path, id: &str, links: &str) {
    let (project, number) = id.rsplit_once('-').unwrap();
    std::fs::create_dir_all(tasks.join(project)).unwrap();
    let links = if links.is_empty() { String::new() } else { format!("relationships:\n  {links}\n") };
    let at = "2026-01-01T00:00:00Z";
    let yaml = format!("title: {id}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: {at}\nmodified: {at}\n{links}");
    std::fs::write(tasks.join(project).join(format!("{number}.yml")), yaml).unwrap();
}

/// `a` (APP) with child APP-2 of `beta:BET-1`, epic APP-4 that lists BET-2 in
/// `b` and its own APP-5, and APP-3 outside both.
fn repos(sandbox: &Path) -> (PathBuf, PathBuf) {
    let a = folder(sandbox, "a", &format!("default:\n  project: APP\n{REPOS}"));
    let b = folder(sandbox, "b", "default:\n  project: BET\n");
    ticket(&a, "APP-2", "parent: beta:BET-1");
    ticket(&a, "APP-3", "");
    ticket(&a, "APP-4", "children: [beta:BET-2, APP-5]");
    ticket(&a, "APP-5", "parent: APP-4");
    ticket(&b, "BET-1", "");
    ticket(&b, "BET-2", "");
    (a, b)
}

fn lotar_at(tasks: &Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(tasks.parent().unwrap());
    cmd.env("LOTAR_TEST_MODE", "1").env_remove("LOTAR_TASKS_DIR").arg("--tasks-dir").arg(tasks);
    cmd
}

fn ids(tasks: &Value) -> Vec<String> {
    let mut ids: Vec<String> = tasks.as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap().to_string()).collect();
    ids.sort();
    ids
}

fn found(tasks: &Path, args: &[&str]) -> Vec<String> {
    ids(&lotar_at(tasks).json_ok(&[&["--format", "json", "list"], args].concat())["tasks"])
}

/// Every file below `root` with its content.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(root).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
    found
}

#[test]
fn a_parent_in_another_repo_is_found_by_reference_and_by_plain_id() {
    let sandbox = sandbox();
    let (a, _) = repos(sandbox.path());
    let before = files(sandbox.path());
    for parent in ["beta:BET-1", "BET-1", "beta:bet-1", "bet-1", "beta:BET-001"] {
        assert_eq!(found(&a, &[&format!("parent:{parent}")]), ["APP-2"], "parent:{parent}");
        assert_eq!(found(&a, &["--", &format!("-parent:{parent}")]), ["APP-3", "APP-4", "APP-5"], "-parent:{parent}");
    }
    assert_eq!(files(sandbox.path()), before, "a listing changes no file");
}

#[test]
fn a_child_only_the_other_repos_epic_lists_is_found() {
    let sandbox = sandbox();
    let (a, b) = repos(sandbox.path());
    std::fs::write(b.join("config.yml"), "default:\n  project: BET\nrepos:\n  alpha: ../a\n").unwrap();
    ticket(&b, "BET-1", "children: [alpha:APP-3, BET-2]");
    assert_eq!(found(&a, &["parent:beta:BET-1"]), ["APP-2", "APP-3"]);
    assert_eq!(found(&b, &["parent:BET-1"]), ["BET-2"]);
    assert_eq!(found(&b, &["parent:alpha:APP-4"]), ["BET-2"]);
}

#[test]
fn all_repos_lists_an_epics_children_in_every_repo() {
    let sandbox = sandbox();
    let (a, _) = repos(sandbox.path());
    // The same ID in another repo is another ticket.
    std::fs::write(a.join("config.yml"), format!("default:\n  project: APP\n{REPOS}  ops: ../ops\n")).unwrap();
    let ops = folder(sandbox.path(), "ops", "default:\n  project: OPS\n");
    ticket(&ops, "APP-4", "");
    ticket(&ops, "APP-6", "parent: APP-4");
    ticket(&ops, "OPS-1", "");
    let before = files(sandbox.path());
    for parent in ["APP-4", "app-4", "me:APP-4"] {
        assert_eq!(found(&a, &["--all-repos", &format!("parent:{parent}")]), ["APP-5", "BET-2"], "parent:{parent}");
    }
    let left = found(&a, &["--all-repos", "--", "-parent:APP-4"]);
    assert_eq!(left, ["APP-2", "APP-3", "APP-4", "APP-4", "APP-6", "BET-1", "OPS-1"]);
    assert_eq!(found(&a, &["--all-repos", "parent:beta:BET-1"]), ["APP-2"]);
    assert_eq!(found(&a, &["--all-repos", "parent:ops:APP-4"]), ["APP-6"]);
    assert_eq!(found(&a, &["--all-repos", "--project", "BET", "parent:APP-4"]), ["BET-2"]);
    assert_eq!(files(sandbox.path()), before, "a listing changes no file");
}

#[test]
fn a_missing_repo_still_finds_the_children_that_name_the_epic() {
    let sandbox = sandbox();
    let (a, b) = repos(sandbox.path());
    std::fs::write(a.join("config.yml"), "default:\n  project: APP\nrepos:\n  beta: ../b\n  gone: ../b/.tasks\n").unwrap();
    std::fs::write(b.join("BET/1.yml"), "title: [broken").unwrap();
    assert_eq!(found(&a, &["parent:beta:BET-1"]), ["APP-2"], "unreadable epic");
    std::fs::remove_dir_all(b.parent().unwrap()).unwrap();
    for parent in ["beta:BET-1", "beta:bet-1", "gone:BET-1"] {
        assert_eq!(found(&a, &[&format!("parent:{parent}")]), ["APP-2"], "parent:{parent}");
        assert_eq!(found(&a, &["--all-repos", &format!("parent:{parent}")]), ["APP-2"], "--all-repos parent:{parent}");
    }
    assert_eq!(found(&a, &["parent:APP-4"]), ["APP-5"]);
}

#[test]
fn a_repo_name_picks_the_folder_and_never_another_one() {
    let sandbox = sandbox();
    let (a, _) = repos(sandbox.path());
    // `b` under a second name, and a BET-1 of its own in `c`.
    std::fs::write(a.join("config.yml"), format!("default:\n  project: APP\n{REPOS}  b-again: ../b/.tasks\n  c: ../c\n")).unwrap();
    let c = folder(sandbox.path(), "c", "default:\n  project: BET\n");
    ticket(&c, "BET-1", "children: [BET-3]");
    ticket(&a, "APP-6", "parent: b-again:BET-1");
    ticket(&a, "APP-7", "parent: c:BET-1");
    ticket(&a, "APP-8", "parent: me:APP-4");
    ticket(&a, "APP-9", "parent: nowhere:APP-4");
    assert_eq!(found(&a, &["parent:beta:BET-1"]), ["APP-2", "APP-6"]);
    assert_eq!(found(&a, &["parent:b-again:BET-1"]), ["APP-2", "APP-6"]);
    assert_eq!(found(&a, &["parent:c:BET-1"]), ["APP-7"]);
    assert_eq!(found(&a, &["parent:BET-1"]), Vec::<String>::new(), "two repos hold BET");
    for parent in ["APP-4", "me:APP-4"] {
        assert_eq!(found(&a, &[&format!("parent:{parent}")]), ["APP-5", "APP-8"], "parent:{parent}");
    }
    // An unregistered name is no local ticket.
    assert_eq!(found(&a, &["parent:other:APP-4"]), Vec::<String>::new());
    assert_eq!(found(&a, &["--all-repos", "parent:other:APP-4"]), Vec::<String>::new());
    assert_eq!(found(&a, &["parent:nowhere:APP-4"]), ["APP-9"]);
    // This folder's own BET-1 comes before the one in `beta`.
    ticket(&a, "BET-1", "children: [APP-3]");
    assert_eq!(found(&a, &["parent:BET-1"]), ["APP-3"]);
    assert_eq!(found(&a, &["parent:beta:BET-1"]), ["APP-2", "APP-6"]);
}

/// DEV-2211: the listed repos don't each read an ambiguous plain ID as their own ticket.
#[test]
fn a_plain_id_two_repos_hold_names_neither_in_all_repos() {
    let sandbox = sandbox();
    let a = folder(sandbox.path(), "a", "default:\n  project: APP\nrepos:\n  b: ../b\n  c: ../c\n");
    ticket(&a, "APP-1", "");
    ticket(&a, "APP-2", "parent: UNKNOWN-1");
    for (repo, child) in [("b", "BET-2"), ("c", "BET-3")] {
        let tasks = folder(sandbox.path(), repo, "default:\n  project: BET\n");
        ticket(&tasks, "BET-1", "");
        ticket(&tasks, child, "parent: BET-1");
    }
    for parent in ["BET-1", "bet-1"] {
        assert_eq!(found(&a, &[&format!("parent:{parent}")]), Vec::<String>::new(), "parent:{parent}");
        assert_eq!(found(&a, &["--all-repos", &format!("parent:{parent}")]), Vec::<String>::new(), "--all-repos parent:{parent}");
    }
    let left = found(&a, &["--all-repos", "--", "-parent:BET-1"]);
    assert_eq!(left, ["APP-1", "APP-2", "BET-1", "BET-1", "BET-2", "BET-3"]);
    assert_eq!(found(&a, &["--all-repos", "parent:b:BET-1"]), ["BET-2"]);
    assert_eq!(found(&a, &["--all-repos", "parent:c:BET-1"]), ["BET-3"]);
    // A parent no repo has still finds the tasks here that name it.
    assert_eq!(found(&a, &["parent:UNKNOWN-1"]), ["APP-2"]);
    assert_eq!(found(&a, &["--all-repos", "parent:UNKNOWN-1"]), ["APP-2"]);
}

#[test]
fn a_parent_in_this_repo_opens_no_other() {
    let sandbox = sandbox();
    let (a, b) = repos(sandbox.path());
    ticket(&a, "APP-4", "children: [APP-5, APP-3]");
    std::fs::remove_dir_all(&b).unwrap();
    std::fs::write(&b, "no folder").unwrap();
    assert_eq!(found(&a, &["parent:APP-4"]), ["APP-3", "APP-5"]);
    assert_eq!(found(&a, &["parent:app-4"]), ["APP-3", "APP-5"]);
    assert_eq!(found(&a, &["--", "-parent:APP-4"]), ["APP-2", "APP-4"]);
}

#[test]
fn every_interface_gives_the_same_children() {
    let sandbox = sandbox();
    let (a, _) = repos(sandbox.path());
    let _tasks = common::env_mutex::EnvVarGuard::set("LOTAR_TASKS_DIR", a.to_str().unwrap());
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let rest = |path: &str, key: &str, value: &str| -> Value {
        let request = HttpRequest {
            method: "GET".to_string(),
            path: path.to_string(),
            query: HashMap::from([(key.to_string(), value.to_string())]),
            headers: HashMap::new(),
            body: Vec::new(),
        };
        let response = api.handle_request(&request);
        assert_eq!(response.status, 200, "{}", String::from_utf8_lossy(&response.body));
        serde_json::from_slice(&response.body).unwrap()
    };
    let mcp = |params: Value| -> Vec<String> {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "task/list", "params": params}).to_string();
        let response: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap();
        ids(&serde_json::from_str::<Value>(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()["tasks"])
    };
    for parent in ["beta:BET-1", "bet-1"] {
        let term = format!("parent:{parent}");
        assert_eq!(ids(&rest("/api/tasks/list", "parent", parent)["data"]["tasks"]), ["APP-2"], "REST {term}");
        assert_eq!(ids(&rest("/api/tasks/list", "query", &term)["data"]["tasks"]), ["APP-2"], "REST query {term}");
        assert_eq!(mcp(json!({"parent": parent})), ["APP-2"], "MCP {term}");
        assert_eq!(mcp(json!({"query": format!("-{term}")})), ["APP-3", "APP-4", "APP-5"], "MCP -{term}");
        assert_eq!(
            lotar_at(&a).json_ok(&["--format", "json", "stats", "distribution", "--field", "status", "--filter", &term])["items"][0]["count"],
            1,
            "--filter {term}"
        );
        let graph = rest("/api/relationships/graph", "filters", &json!({"query": term}).to_string());
        let matching: Vec<&str> =
            graph["data"]["nodes"].as_array().unwrap().iter().filter(|node| node["matches_filter"] == true).map(|node| node["id"].as_str().unwrap()).collect();
        assert_eq!(matching, ["APP-2"], "graph {term}: {graph}");
        let selected = lotar_at(&a).text_ok(&["edit", "--select", &term, "--priority", "High", "--dry-run"]);
        assert!(selected.contains("APP-2") && !selected.contains("APP-3"), "--select {term}: {selected}");
    }
}

#[test]
fn a_hub_lists_an_epics_children_in_both_folders() {
    let sandbox = sandbox();
    let (a, b) = repos(sandbox.path());
    std::fs::write(a.join("config.yml"), format!("default:\n  project: APP\n{REPOS}server:\n  serve: [beta]\n")).unwrap();
    ticket(&b, "BET-3", "parent: BET-1");
    let before = files(&b);
    let mut serve = spawn_serve(a.parent().unwrap(), HUB_ARGS);
    let list = |query: &str| ids(&hub_json(&serve, "GET", &format!("/api/tasks/list?{query}"), None, 200)["data"]["tasks"]);
    assert_eq!(list("parent=APP-4"), ["APP-5", "BET-2"]);
    assert_eq!(list("parent=app-4&project=BET"), ["BET-2"]);
    assert_eq!(list("query=-parent%3AAPP-4"), ["APP-2", "APP-3", "APP-4", "BET-1", "BET-3"]);
    // `b` registers no repo: a plain ID names the ticket in the folder that holds it.
    assert_eq!(list("parent=BET-1"), ["APP-2", "BET-3"]);
    assert_eq!(list("parent=beta%3ABET-1"), ["APP-2", "BET-3"]);
    assert_eq!(list("parent=beta%3ABET-1&project=BET"), ["BET-3"]);
    assert!(serve.stop().success());
    assert_eq!(files(&b), before, "the served folder is only read");
}
