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
