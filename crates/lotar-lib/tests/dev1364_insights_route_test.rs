//! DEV-1364: `GET /api/insights` answers the Insights page's numbers and
//! rejects a bad period, date or time zone.

use crate::common;
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::Value;
use std::collections::HashMap;

fn get(api: &ApiServer, query: &[(&str, &str)]) -> (u16, String) {
    let resp = api.handle_request(&HttpRequest {
        method: "GET".into(),
        path: "/api/insights".into(),
        query: query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>(),
        headers: HashMap::new(),
        body: Vec::new(),
    });
    (resp.status, String::from_utf8_lossy(&resp.body).to_string())
}

#[test]
fn insights_counts_matching_tasks_and_rejects_bad_ranges() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("DEMO")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
    std::fs::create_dir_all(tasks.join("OTHER")).unwrap();
    // OTHER-1 was created InProgress and never moved: no history names its starting status.
    std::fs::write(
        tasks.join("OTHER").join("1.yml"),
        "title: Other\nstatus: InProgress\npriority: Low\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
    )
    .unwrap();
    std::fs::write(
        tasks.join("DEMO").join("4.yml"),
        "title: Gone\nstatus: Todo\npriority: Low\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ndeleted_at: 2026-01-02T00:00:00Z\n",
    )
    .unwrap();
    for (n, status) in [(1, "Todo"), (2, "InProgress"), (3, "Done")] {
        std::fs::write(
            tasks.join("DEMO").join(format!("{n}.yml")),
            format!("title: Task {n}\nstatus: {status}\npriority: Low\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"),
        )
        .unwrap();
    }
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);

    let (status, body) = get(&api, &[("project", "DEMO"), ("period", "all"), ("tz", "UTC")]);
    assert_eq!(status, 200, "{body}");
    let data: Value = serde_json::from_str::<Value>(&body).unwrap()["data"].clone();
    assert_eq!(data["total"], 3, "{body}");
    let open: Vec<&str> = data["open"].as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap()).collect();
    assert_eq!(open.len(), 2, "{body}");
    assert!(!open.contains(&"DEMO-3"), "{body}");

    let (status, body) = get(&api, &[("project", "DEMO"), ("deletion", "deleted"), ("period", "all")]);
    assert_eq!(status, 200, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["data"]["total"], 1, "deletion=deleted counts the deleted task: {body}");

    // All projects: each project falls back to its own first configured status.
    let (status, body) = get(&api, &[("period", "all")]);
    assert_eq!(status, 200, "{body}");
    let data: Value = serde_json::from_str::<Value>(&body).unwrap()["data"].clone();
    for id in ["DEMO-2", "OTHER-1"] {
        let row = data["open"].as_array().unwrap().iter().find(|task| task["id"] == id).unwrap_or_else(|| panic!("{id}: {body}"));
        assert!(row["started_at"].is_number(), "{id} is in progress: {body}");
    }

    let (status, body) = get(&api, &[("project", "DEMO"), ("status", "Todo"), ("period", "all")]);
    assert_eq!(status, 200, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["data"]["total"], 1, "the list filters apply: {body}");

    for query in [
        &[("period", "2d")][..],
        &[("from", "2026-13-01")],
        &[("from", "2026-02-01"), ("to", "2026-01-01")],
        &[("tz", "Mars/Olympus")],
        &[("period", "")],
        &[("tz", "")],
        &[("from", ""), ("to", "")],
        &[("from", "20260101"), ("to", "20260102")],
    ] {
        let (status, body) = get(&api, query);
        assert_eq!(status, 400, "{query:?}: {body}");
    }
}

/// A project folder with its config and one open and one done task of `task_type`.
fn write_project(tasks: &std::path::Path, prefix: &str, config: &str, task_type: &str) {
    let dir = tasks.join(prefix);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.yml"), config).unwrap();
    let task = |title: &str, status: &str, history: &str| {
        format!("title: {title}\nstatus: {status}\npriority: Low\ntype: {task_type}\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-03T00:00:00Z\n{history}")
    };
    let closed = "history:\n  - at: 2026-01-03T00:00:00Z\n    actor: ana\n    changes:\n      - field: status\n        old: Todo\n        new: Done\n";
    std::fs::write(dir.join("1.yml"), task("Open", "Todo", "")).unwrap();
    std::fs::write(dir.join("2.yml"), task("Closed", "Done", closed)).unwrap();
}

/// DEV-1875: `issue.bug_types` says which types are bugs, each project by its own list; unset, it is the type `Bug`.
#[test]
fn bug_figures_follow_each_projects_bug_types() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: PLAIN\n").unwrap();
    write_project(&tasks, "PLAIN", "project:\n  name: Plain\n", "Bug");
    write_project(&tasks, "LOWER", "issue:\n  types: [feature, bug]\n", "bug");
    write_project(&tasks, "FEHL", "issue:\n  types: [Feature, Fehler]\n  bug_types: [fehler]\n", "Fehler");
    write_project(&tasks, "UNSET", "issue:\n  types: [Feature, Bug, Defect]\n", "Defect");
    write_project(&tasks, "OTHER", "issue:\n  types: [Bug, Defect]\n  bug_types: [Defect]\n", "Bug");
    write_project(&tasks, "NONE", "issue:\n  bug_types: []\n", "Bug");
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let answer = |query: &[(&str, &str)]| -> Value {
        let (status, body) = get(&api, query);
        assert_eq!(status, 200, "{body}");
        serde_json::from_str::<Value>(&body).unwrap()["data"].clone()
    };

    for (project, bug_type) in [("PLAIN", Some("Bug")), ("LOWER", Some("bug")), ("FEHL", Some("Fehler")), ("UNSET", None), ("OTHER", None), ("NONE", None)] {
        let data = answer(&[("project", project), ("period", "all"), ("tz", "UTC")]);
        let count = usize::from(bug_type.is_some());
        assert_eq!(data["bug_types"], serde_json::json!(bug_type.into_iter().collect::<Vec<_>>()), "{project}: {data}");
        assert_eq!(data["current"]["bugs_reported"], 2 * count, "{project}: {data}");
        assert_eq!(data["current"]["bugs_fixed"], count, "{project}: {data}");
        assert_eq!(data["series"]["open_bugs"].as_array().unwrap().last().unwrap(), count, "{project}: {data}");
    }

    // One type name, a bug in one project and not in another: each open task says which it is.
    let data = answer(&[("period", "all"), ("tz", "UTC")]);
    let mut bugs: Vec<&str> = data["open"].as_array().unwrap().iter().filter(|task| task["bug"] == true).map(|task| task["id"].as_str().unwrap()).collect();
    bugs.sort_unstable();
    assert_eq!(bugs, ["FEHL-1", "LOWER-1", "PLAIN-1"], "{data}");
    assert_eq!(data["series"]["open_bugs"].as_array().unwrap().last().unwrap(), 3, "{data}");
}
