//! DEV-2058: a REST read names a query parameter it does not know with a 400, instead of ignoring it
//! (`/api/activity/feed?porject=CD` returned every project's activity).

use super::cli_serve_features_test::{HUB_ARGS, hub_json, hub_workspace, spawn_serve};
use crate::common;
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};

/// Reads that take task filters: any other name is a custom field there.
const TASK_FILTER_READS: &[&str] = &["/api/tasks/list", "/api/tasks/export", "/api/insights", "/api/sprints/backlog", "/api/releases/backlog"];

/// Read by the connection loop, not by `ApiServer`.
const SERVED_OUTSIDE_API_SERVER: &[&str] = &["/api/events", "/api/openapi.json"];

fn concrete(path: &str) -> String {
    path.replace("{hash}", "0123456789abcdef0123456789abcdef").replace("{filename}", "a.png").replace("{image}", "theme.css")
}

struct Api {
    _tmp: tempfile::TempDir,
    _guard: EnvVarGuard,
    api: ApiServer,
}

impl Api {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let tasks = tmp.path().join(".tasks");
        std::fs::create_dir_all(tasks.join("DEMO")).unwrap();
        std::fs::write(tasks.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
        let guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());
        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        Self { _tmp: tmp, _guard: guard, api }
    }

    fn get(&self, path: &str, query: &[(&str, &str)]) -> (u16, String) {
        let response = self.api.handle_request(&HttpRequest {
            method: "GET".into(),
            path: concrete(path),
            query: query.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect(),
            headers: HashMap::new(),
            body: Vec::new(),
        });
        let body: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
        (response.status, body["error"]["message"].as_str().unwrap_or_default().to_string())
    }
}

/// Every documented GET with a fixed set of parameters, with the names of its query parameters.
fn documented_reads() -> Vec<(String, Vec<String>, Value)> {
    let spec: Value = serde_json::from_str(include_str!(concat!(env!("REPO_ROOT"), "/docs/openapi.json"))).unwrap();
    let reads: Vec<_> = spec["paths"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(path, _)| !TASK_FILTER_READS.contains(&path.as_str()))
        .filter_map(|(path, operations)| Some((path, operations.get("get")?)))
        .map(|(path, operation)| {
            let parameters = operation["parameters"].as_array().into_iter().flatten().map(|parameter| match parameter["$ref"].as_str() {
                Some(reference) => spec.pointer(reference.trim_start_matches('#')).unwrap(),
                None => parameter,
            });
            let names = parameters.filter(|parameter| parameter["in"] == "query").map(|parameter| parameter["name"].as_str().unwrap().to_string()).collect();
            (path.clone(), names, operation["responses"].clone())
        })
        .collect();
    assert!(reads.len() > 35, "{} reads", reads.len());
    reads
}

#[test]
fn a_misspelled_parameter_is_named_with_the_ones_the_read_takes() {
    let api = Api::new();
    for (path, query, message) in [
        ("/api/activity/feed", vec![("porject", "CD")], "Unknown parameter 'porject': use since, until, project, limit"),
        ("/api/activity/series", vec![("gruop", "author")], "Unknown parameter 'gruop': use group, since, until, project"),
        ("/api/tasks/suggest", vec![("q", "a"), ("projct", "CD")], "Unknown parameter 'projct': use q, project, limit"),
        ("/api/sprints/velocity", vec![("metrc", "tasks")], "Unknown parameter 'metrc': use limit, include_active, metric, folder, project"),
        ("/api/tasks/history", vec![("id", "DEMO-1"), ("limt", "1")], "Unknown parameter 'limt': use id, limit, project"),
        ("/api/config/show", vec![("porject", "CD")], "Unknown parameter 'porject': use project"),
        // The first by name, so the answer stays the same.
        ("/api/agent-usage", vec![("zeta", "1"), ("projct", "CD")], "Unknown parameter 'projct': use group, split, project, ticket, since, until"),
        ("/api/jobs/transcript", vec![("session", "s")], "Unknown parameter 'session': use id, after, limit"),
        ("/api/usage", vec![("provider", "claude")], "Unknown parameter 'provider': this endpoint takes none"),
        // Its task filters go inside `filters` (DEV-2406).
        (
            "/api/relationships/graph",
            vec![("porject", "XYZ")],
            "Unknown parameter 'porject': use project, task_id, depth, max_nodes, kinds, include_isolated, filters",
        ),
        (
            "/api/relationships/graph",
            vec![("project", "DEMO"), ("status", "Done")],
            "Unknown parameter 'status': use project, task_id, depth, max_nodes, kinds, include_isolated, filters",
        ),
    ] {
        assert_eq!(api.get(path, &query), (400, message.to_string()), "{path}");
    }
}

#[test]
fn every_read_with_fixed_parameters_refuses_an_unknown_one() {
    let api = Api::new();
    let mut wrong = Vec::new();
    for (path, names, responses) in documented_reads() {
        if responses.get("400").is_none() {
            wrong.push(format!("{path}: docs/openapi.json lists no 400"));
        }
        if SERVED_OUTSIDE_API_SERVER.contains(&path.as_str()) {
            continue;
        }
        let (status, message) = api.get(&path, &[("mispelled", "1")]);
        let Some(known) = message.strip_prefix("Unknown parameter 'mispelled': ").filter(|_| status == 400) else {
            wrong.push(format!("{path}: {status} {message}"));
            continue;
        };
        // What the answer offers and what the spec lists are the same.
        let mut offered: Vec<&str> = known.strip_prefix("use ").map(|names| names.split(", ").collect()).unwrap_or_default();
        let mut documented: Vec<&str> = names.iter().map(String::as_str).collect();
        offered.sort_unstable();
        documented.sort_unstable();
        if offered != documented {
            wrong.push(format!("{path}: offers {offered:?}, docs/openapi.json lists {documented:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn every_documented_parameter_is_accepted() {
    let api = Api::new();
    let mut wrong = Vec::new();
    for (path, names, _) in documented_reads() {
        if SERVED_OUTSIDE_API_SERVER.contains(&path.as_str()) {
            continue;
        }
        for name in names {
            let (_, message) = api.get(&path, &[(&name, "1")]);
            if message.starts_with("Unknown parameter") {
                wrong.push(format!("{path}?{name}=1: {message}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn task_filter_reads_still_take_a_custom_field_or_their_own_error() {
    let api = Api::new();
    for path in TASK_FILTER_READS {
        let (_, message) = api.get(path, &[("mispelled", "1")]);
        assert!(!message.contains(": use ") && !message.contains("takes none"), "{path}: {message}");
    }
}

/// A bare task number is a routing error on a hub; the misspelled name comes first.
#[test]
fn a_hub_names_the_parameter_before_it_picks_a_folder() {
    let (_temp, primary, _second) = hub_workspace();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    for (path, message) in [
        ("/api/tasks/get?task_id=1", "Unknown parameter 'task_id': use id, project, include_deleted"),
        ("/api/tasks/history?id=1&porject=SECOND", "Unknown parameter 'porject': use id, limit, project"),
        ("/api/relationships/graph?status=Done", "Unknown parameter 'status': use project, task_id, depth, max_nodes, kinds, include_isolated, filters"),
        // Known names, or a read with task filters: the routing error stays.
        ("/api/tasks/get?id=1", "A hub request needs a fully qualified task ID or project prefix"),
        ("/api/tasks/list?task_id=1", "A hub request needs a fully qualified task ID or project prefix"),
    ] {
        assert_eq!(hub_json(&serve, "GET", path, None, 400)["error"]["message"], message, "{path}");
    }
    for (path, ..) in documented_reads() {
        let path = concrete(&path);
        let answer = hub_json(&serve, "GET", &format!("{path}?mispelled=1&task_id=1&folder=/nowhere"), None, 400);
        let message = answer["error"]["message"].as_str().unwrap_or_default();
        assert!(message.starts_with("Unknown parameter '"), "{path}: {message}");
    }
    serve.stop();
}

#[test]
fn the_event_stream_the_spec_and_a_hub_check_parameters_too() {
    let (_temp, primary, _second) = hub_workspace();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    for (path, message) in [
        ("/api/events?knds=task_updated", "Unknown parameter 'knds': use debounce_ms, kinds, topic, project, ready"),
        ("/api/openapi.json?x=1", "Unknown parameter 'x': this endpoint takes none"),
        ("/api/status?porject=SECOND", "Unknown parameter 'porject': use project"),
    ] {
        assert_eq!(hub_json(&serve, "GET", path, None, 400)["error"]["message"], message, "{path}");
    }

    let (_, names, _) = documented_reads().into_iter().find(|(path, ..)| path == "/api/events").unwrap();
    for name in names {
        let mut stream = serve.connect();
        write!(stream, "GET /api/events?{name}=1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        let mut status = String::new();
        BufReader::new(stream).read_line(&mut status).unwrap();
        assert!(status.contains(" 200 "), "{name}: {status}");
    }

    // A project picks its folder on a hub, also where it narrows nothing elsewhere.
    for path in ["/api/status?project=SECOND", "/api/waiting-for-you?project=SECOND", "/api/tasks/history?id=SECOND-1&project=SECOND"] {
        let (_, body) = serve.http_request("GET", path, None);
        assert!(!String::from_utf8_lossy(&body).contains("Unknown parameter"), "{path}: {}", String::from_utf8_lossy(&body));
    }
    serve.stop();
}
