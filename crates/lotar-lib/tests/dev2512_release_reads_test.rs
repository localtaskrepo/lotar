//! DEV-2512: the release reads answer from memory. They read no unchanged
//! ticket file, answer with list rows instead of whole tickets, and a query
//! and a page narrow what they answer. Only a query that searches
//! descriptions or comments reads the files, as on every list.

use crate::common;
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::storage::search::{StorageSearch, task_file_read_count};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

/// RM-1 to RM-3 are in release 1 (RM-3 done), RM-4 (archived, done) too, RM-5 and RM-6 in none.
fn workspace() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("RM/@archive")).unwrap();
    std::fs::create_dir_all(tasks.join("@releases")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: RM\nissue:\n  states: [Todo, InProgress, Done]\n  types: [Feature]\n").unwrap();
    for (id, version) in [(1, "1.0.0"), (2, "2.0.0")] {
        std::fs::write(tasks.join(format!("@releases/{id}.yml")), format!("version: {version}\n")).unwrap();
    }
    for (file, title, status, releases) in [
        ("1", "Login page", "Todo", "releases: [1]\n"),
        ("2", "Logout page", "InProgress", "releases: [1, 2]\n"),
        ("3", "Login error", "Done", "releases: [1]\n"),
        ("@archive/4", "Old login", "Done", "releases: [1]\n"),
        ("5", "Free ticket", "Todo", ""),
        ("6", "Another free ticket", "Todo", ""),
    ] {
        let text = format!(
            "title: {title}\nstatus: {status}\npriority: Medium\ntype: Feature\ncreated: 2026-11-01T00:00:00Z\n{releases}\
             description: Mentions login in every ticket\ncomments:\n- date: 2026-11-02T00:00:00Z\n  author: alice\n  text: A comment\n\
             history:\n- at: 2026-11-02T00:00:00Z\n  actor: alice\n  changes:\n  - field: status\n    old: Todo\n    new: {status}\n"
        );
        std::fs::write(tasks.join(format!("RM/{file}.yml")), text).unwrap();
    }
    (tmp, tasks)
}

struct Api {
    _guard: EnvVarGuard,
    _tmp: tempfile::TempDir,
    server: ApiServer,
}

impl Api {
    fn new() -> Self {
        let (tmp, tasks) = workspace();
        let guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());
        let mut server = ApiServer::new();
        lotar::routes::initialize(&mut server);
        Self { _guard: guard, _tmp: tmp, server }
    }

    fn call(&self, method: &str, path: &str, query: &[(&str, &str)], body: &Value) -> (u16, Value) {
        let response = self.server.handle_request(&HttpRequest {
            method: method.into(),
            path: path.into(),
            query: query.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect(),
            headers: HashMap::from([("content-type".to_string(), "application/json".to_string())]),
            body: if body.is_null() { Vec::new() } else { body.to_string().into_bytes() },
        });
        (response.status, serde_json::from_slice(&response.body).unwrap())
    }

    fn get(&self, path: &str, query: &[(&str, &str)]) -> Value {
        let (status, body) = self.call("GET", path, query, &Value::Null);
        assert_eq!(status, 200, "{path} {query:?}: {body}");
        body["data"].clone()
    }

    fn refused(&self, path: &str, query: &[(&str, &str)]) -> String {
        let (status, body) = self.call("GET", path, query, &Value::Null);
        assert_eq!(status, 400, "{path} {query:?}: {body}");
        body["error"]["message"].as_str().unwrap().to_string()
    }
}

fn ids(answer: &Value) -> Vec<&str> {
    let mut ids: Vec<_> = answer["tasks"].as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap()).collect();
    ids.sort_unstable();
    ids
}

fn counts(answer: &Value) -> Vec<[u64; 3]> {
    let count = |release: &Value| ["task_count", "done_count", "open_count"].map(|key| release[key].as_u64().unwrap());
    answer["releases"].as_array().unwrap().iter().map(count).collect()
}

#[test]
fn release_reads_and_changes_read_no_unchanged_ticket_file() {
    let api = Api::new();
    StorageSearch::clear_parse_cache();
    // Files changed less than two seconds before they were read are read again.
    std::thread::sleep(std::time::Duration::from_millis(2_100));
    api.get("/api/tasks/list", &[]);
    api.get("/api/releases/list", &[]);
    for (path, query) in [
        ("/api/releases/list", vec![]),
        ("/api/releases/list", vec![("query", "name:login")]),
        ("/api/releases/get", vec![("release", "1")]),
        ("/api/releases/get", vec![("release", "1"), ("query", "-has:open")]),
        ("/api/releases/backlog", vec![]),
        ("/api/sprints/backlog", vec![]),
    ] {
        let before = task_file_read_count();
        api.get(path, &query);
        assert_eq!(task_file_read_count() - before, 0, "{path} {query:?} read ticket files");
    }
    let before = task_file_read_count();
    let (status, body) = api.call("POST", "/api/releases/update", &[], &json!({"release": 1, "label": "Spring"}));
    assert_eq!((status, &body["data"]["release"]["task_count"]), (200, &json!(4)), "{body}");
    assert_eq!(task_file_read_count() - before, 0, "an update read ticket files");
}

#[test]
fn release_tickets_are_list_rows() {
    let api = Api::new();
    for (path, mut query) in [("/api/releases/get", vec![("release", "1")]), ("/api/releases/backlog", vec![])] {
        let listed = |id: &str, include: &[(&str, &str)]| {
            let list = [&[("archived", "all")], include].concat();
            api.get("/api/tasks/list", &list)["tasks"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap().clone()
        };
        for row in api.get(path, &query)["tasks"].as_array().unwrap() {
            assert_eq!(row, &listed(row["id"].as_str().unwrap(), &[]), "{path}");
            assert!(["description", "comments", "history"].iter().all(|field| row.get(field).is_none()), "{path}: {row}");
        }
        query.push(("include", "history"));
        for row in api.get(path, &query)["tasks"].as_array().unwrap() {
            assert_eq!(row, &listed(row["id"].as_str().unwrap(), &[("include", "history")]), "{path}");
            assert_eq!(row["history"].as_array().map(Vec::len), Some(1), "{path}: {row}");
        }
        query.pop();
        query.push(("include", "description"));
        assert_eq!(api.refused(path, &query), "Unknown include 'description': only history can be included");
    }
}

#[test]
fn a_query_and_a_page_narrow_a_releases_tickets() {
    let api = Api::new();
    let get = |query: &[(&str, &str)]| api.get("/api/releases/get", &[&[("release", "1.0.0")], query].concat());

    let all = get(&[]);
    assert_eq!((ids(&all), &all["total"]), (vec!["RM-1", "RM-2", "RM-3", "RM-4"], &json!(4)));
    let done = get(&[("query", "-has:open")]);
    assert_eq!((ids(&done), &done["total"]), (vec!["RM-3", "RM-4"], &json!(2)));
    // The release itself is counted whole.
    assert_eq!(done["release"]["task_count"], 4);

    let first = get(&[("limit", "3")]);
    let second = get(&[("limit", "3"), ("offset", "3")]);
    assert_eq!((ids(&first).len(), &first["total"], ids(&second).len(), &second["total"]), (3, &json!(4), 1, &json!(4)));
    let mut both = [ids(&first), ids(&second)].concat();
    both.sort_unstable();
    assert_eq!(both, ids(&all));

    let (status, body) = api.call("GET", "/api/releases/get", &[("release", "1"), ("limit", "0")], &Value::Null);
    assert_eq!(status, 400, "{body}");
}

#[test]
fn a_query_counts_only_the_tickets_it_selects() {
    let api = Api::new();
    let list = |query: &str| counts(&api.get("/api/releases/list", &[("query", query)]));
    assert_eq!(counts(&api.get("/api/releases/list", &[])), [[4, 2, 2], [1, 0, 1]]);
    assert_eq!(list("project:RM"), [[4, 2, 2], [1, 0, 1]]);
    assert_eq!(list("title:login"), [[3, 2, 1], [0, 0, 0]]);
    assert_eq!(list("has:open"), [[2, 0, 2], [1, 0, 1]]);
}

/// `name:` searches what a list row shows: its ID and title.
#[test]
fn name_searches_the_id_and_the_title() {
    let api = Api::new();
    let search = |query: &str| {
        let found = api.get("/api/tasks/list", &[("query", query), ("archived", "all")]);
        ids(&found).into_iter().map(str::to_string).collect::<Vec<_>>()
    };
    assert_eq!(search("name:login"), ["RM-1", "RM-3", "RM-4"]);
    assert_eq!(search(r#"name:"login page""#), ["RM-1"]);
    assert_eq!(search(r#"name:"rm-2""#), ["RM-2"]);
    assert_eq!(search("login").len(), 6);
    assert_eq!(search("-name:page").len(), 4);
}
