//! DEV-276: REST bodies, status codes and response shapes follow the
//! documented contract.

use crate::common;
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;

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
        std::fs::write(
            tasks.join("DEMO").join("1.yml"),
            "title: One\nstatus: Todo\npriority: Low\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n",
        )
        .unwrap();
        let guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());
        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        Self { _tmp: tmp, _guard: guard, api }
    }

    fn call(&self, method: &str, path: &str, query: &[(&str, &str)], body: &[u8]) -> (u16, Value) {
        let resp = self.api.handle_request(&HttpRequest {
            method: method.into(),
            path: path.into(),
            query: query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>(),
            headers: HashMap::new(),
            body: body.to_vec(),
        });
        let json = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
        (resp.status, json)
    }
}

#[test]
fn malformed_bodies_and_unknown_fields_are_400s() {
    let api = Api::new();
    let (status, body) = api.call("POST", "/api/tasks/add", &[], b"{not json");
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("Invalid body"), "{body}");
    let (status, _) = api.call("POST", "/api/config/set", &[], b"{oops");
    assert_eq!(status, 400);

    let update = json!({"id": "DEMO-1", "tittle": "typo"}).to_string();
    let (status, body) = api.call("POST", "/api/tasks/update", &[], update.as_bytes());
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("tittle"), "{body}");

    let blank = json!({"id": "DEMO-1", "text": "   "}).to_string();
    let (status, _) = api.call("POST", "/api/tasks/comment", &[], blank.as_bytes());
    assert_eq!(status, 400);
}

#[test]
fn unknown_resources_and_wrong_methods_are_not_200s() {
    let api = Api::new();
    let (status, _) = api.call("GET", "/api/projects/stats", &[("project", "NOPE")], b"");
    assert_eq!(status, 404);
    let (status, _) = api.call("GET", "/api/projects/stats", &[("project", "DEMO")], b"");
    assert_eq!(status, 200);
    let (status, body) = api.call("DELETE", "/api/tasks/get", &[], b"");
    assert_eq!(status, 405, "{body}");
    let (status, _) = api.call("GET", "/api/activity/series", &[("group", "bogus")], b"");
    assert_eq!(status, 400);
    let (status, _) = api.call("GET", "/api/activity/series", &[("since", "garbage")], b"");
    assert_eq!(status, 400);
    // The feed's limit counts items from 1 to 1000 (DEV-1338).
    for bad in ["0", "1001", "many"] {
        let (status, body) = api.call("GET", "/api/activity/feed", &[("limit", bad)], b"");
        assert_eq!(status, 400, "limit={bad}: {body}");
        assert!(body.to_string().contains("Invalid limit"), "limit={bad}: {body}");
    }
}

/// A wrong `limit` is refused, not ignored or answered with an empty list (DEV-1819).
#[test]
fn history_and_suggest_refuse_a_wrong_limit() {
    let api = Api::new();
    for (path, arg) in [("/api/tasks/history", ("id", "DEMO-1")), ("/api/tasks/suggest", ("q", "One"))] {
        for bad in ["0", "-1", "abc"] {
            let (status, body) = api.call("GET", path, &[arg, ("limit", bad)], b"");
            assert_eq!(status, 400, "{path} limit={bad}: {body}");
            assert_eq!(body["error"]["code"], "INVALID_ARGUMENT", "{path} limit={bad}: {body}");
            assert_eq!(body["error"]["message"], format!("Invalid limit '{bad}': use a number of 1 or more"), "{path}");
        }
    }
    // An empty value counts as no limit.
    let (status, body) = api.call("GET", "/api/tasks/suggest", &[("q", "One"), ("limit", "")], b"");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"][0]["id"], "DEMO-1");
}

/// References, sync reports, backlog and velocity refuse a wrong `limit` too (DEV-1821).
#[test]
fn files_reports_backlog_and_velocity_refuse_a_wrong_limit() {
    let api = Api::new();
    for path in ["/api/references/files", "/api/sync/reports/list", "/api/sprints/backlog", "/api/sprints/velocity"] {
        for bad in ["0", "-1", "abc"] {
            let (status, body) = api.call("GET", path, &[("limit", bad)], b"");
            assert_eq!(status, 400, "{path} limit={bad}: {body}");
            assert_eq!(body["error"]["code"], "INVALID_ARGUMENT", "{path} limit={bad}: {body}");
            assert_eq!(body["error"]["message"], format!("Invalid limit '{bad}': use a number of 1 or more"), "{path}");
        }
        for good in ["", "1", "1000"] {
            let (status, body) = api.call("GET", path, &[("limit", good)], b"");
            assert_eq!(status, 200, "{path} limit={good}: {body}");
        }
    }
}

/// The paged lists refuse `limit=0` and still read a limit above 500 as 500 (DEV-2022).
#[test]
fn projects_sprints_and_release_backlog_refuse_limit_0() {
    let api = Api::new();
    for (path, default) in [("/api/projects/list", 200), ("/api/sprints/list", 200), ("/api/releases/backlog", 50)] {
        for bad in ["0", "-1", "abc"] {
            let (status, body) = api.call("GET", path, &[("limit", bad)], b"");
            assert_eq!(status, 400, "{path} limit={bad}: {body}");
            assert_eq!(body["error"]["code"], "INVALID_ARGUMENT", "{path} limit={bad}: {body}");
            let message = body["error"]["message"].as_str().unwrap();
            assert!(message.starts_with(&format!("Invalid limit: {bad}")), "{path}: {message}");
        }
        for (good, expected) in [("", default), ("1", 1), ("500", 500), ("501", 500)] {
            let (status, body) = api.call("GET", path, &[("limit", good)], b"");
            assert_eq!(status, 200, "{path} limit={good}: {body}");
            assert_eq!(body["data"]["limit"], expected, "{path} limit={good}: {body}");
        }
    }
}

/// Velocity refuses an `include_active` it can't read instead of taking it as false (DEV-2022).
#[test]
fn velocity_refuses_a_wrong_include_active() {
    let api = Api::new();
    for bad in ["banana", "2", ""] {
        let (status, body) = api.call("GET", "/api/sprints/velocity", &[("include_active", bad)], b"");
        assert_eq!(status, 400, "include_active={bad}: {body}");
        assert_eq!(body["error"]["code"], "INVALID_ARGUMENT", "{body}");
        assert_eq!(body["error"]["message"], format!("Invalid include_active value: '{bad}' (expected true or false)"));
    }
    for (good, expected) in [("true", true), ("YES", true), ("1", true), ("False", false), ("no", false), ("0", false)] {
        let (status, body) = api.call("GET", "/api/sprints/velocity", &[("include_active", good)], b"");
        assert_eq!(status, 200, "include_active={good}: {body}");
        // The payload leaves the flag out when it is false.
        assert_eq!(body["data"]["include_active"].as_bool().unwrap_or(false), expected, "include_active={good}: {body}");
    }
    let (status, body) = api.call("GET", "/api/sprints/velocity", &[], b"");
    assert_eq!(status, 200, "{body}");
    assert!(body["data"].get("include_active").is_none(), "{body}");
}

/// Snippets refuse context sizes that are no whole number; 0 counts as 1, above 20 as 20 (DEV-2022).
#[test]
fn snippet_refuses_a_wrong_context() {
    let api = Api::new();
    let root = api._tmp.path();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join("lines.txt"), "line\n".repeat(100)).unwrap();
    let code = ("code", "lines.txt#50");
    for key in ["context", "before", "after"] {
        for bad in ["x", "-3", "1.5", ""] {
            let (status, body) = api.call("GET", "/api/references/snippet", &[code, (key, bad)], b"");
            assert_eq!(status, 400, "{key}={bad}: {body}");
            assert_eq!(body["error"]["code"], "INVALID_ARGUMENT", "{key}={bad}: {body}");
            assert_eq!(body["error"]["message"], format!("Invalid {key} '{bad}': use a whole number of 0 or more"));
        }
    }
    let huge = "99999999999999999999999";
    for (query, before, after) in [
        (vec![], 6, 6),
        (vec![("context", "3")], 3, 3),
        (vec![("context", "0")], 1, 1),
        (vec![("context", "21")], 20, 20),
        (vec![("context", huge)], 20, 20),
        (vec![("context", "3"), ("before", "0")], 1, 3),
        (vec![("before", "2"), ("after", "99")], 2, 20),
    ] {
        let mut full = vec![code];
        full.extend(&query);
        let (status, body) = api.call("GET", "/api/references/snippet", &full, b"");
        assert_eq!(status, 200, "{query:?}: {body}");
        assert_eq!((&body["data"]["start_line"], &body["data"]["end_line"]), (&json!(50 - before), &json!(50 + after)), "{query:?}: {body}");
    }
}

/// File suggestions and sync reports: 20 by default, at most 200, a higher limit counts as 200.
#[test]
fn files_and_reports_cap_a_high_limit_at_200() {
    let api = Api::new();
    let root = api._tmp.path();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join(".tasks/@reports")).unwrap();
    for number in 0..205 {
        std::fs::write(root.join(format!("src/file{number}.txt")), "").unwrap();
        let report = json!({
            "id": format!("r{number}"), "created_at": "2026-01-01T00:00:00Z", "status": "ok", "direction": "pull",
            "provider": "github", "remote": "origin", "dry_run": false, "entries": [], "warnings": [],
            "summary": {"created": 0, "updated": 0, "skipped": 0, "failed": 0}
        });
        std::fs::write(root.join(format!(".tasks/@reports/r{number}.json")), report.to_string()).unwrap();
    }
    for (limit, expected) in [(None, 20), (Some("3"), 3), (Some("200"), 200), (Some("201"), 200), (Some("5000"), 200)] {
        let mut query = vec![("q", "file")];
        query.extend(limit.map(|limit| ("limit", limit)));
        let (status, body) = api.call("GET", "/api/references/files", &query, b"");
        assert_eq!(status, 200, "limit={limit:?}: {body}");
        assert_eq!(body["data"].as_array().unwrap().len(), expected, "files limit={limit:?}");
        let (status, body) = api.call("GET", "/api/sync/reports/list", &query[1..], b"");
        assert_eq!(status, 200, "limit={limit:?}: {body}");
        assert_eq!(body["data"]["reports"].as_array().unwrap().len(), expected, "reports limit={limit:?}: {}", body["data"]["total"]);
    }
}

#[test]
fn suggest_returns_20_by_default_and_as_many_as_a_higher_limit_asks_for() {
    let api = Api::new();
    for number in 2..=60 {
        std::fs::write(
            api._tmp.path().join(format!(".tasks/DEMO/{number}.yml")),
            "title: One\nstatus: Todo\npriority: Low\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n",
        )
        .unwrap();
    }
    for (limit, expected) in [(None, 20), (Some("1"), 1), (Some("50"), 50), (Some("55"), 55), (Some("1000"), 60)] {
        let mut query = vec![("q", "One")];
        query.extend(limit.map(|limit| ("limit", limit)));
        let (status, body) = api.call("GET", "/api/tasks/suggest", &query, b"");
        assert_eq!(status, 200, "limit={limit:?}: {body}");
        assert_eq!(body["data"].as_array().unwrap().len(), expected, "limit={limit:?}");
    }
}

#[test]
fn task_collections_are_always_present() {
    let api = Api::new();
    let (status, body) = api.call("GET", "/api/tasks/list", &[], b"");
    assert_eq!(status, 200);
    let task = &body["data"]["tasks"][0];
    for key in ["tags", "relationships", "references", "sprints", "custom_fields"] {
        assert!(task.get(key).is_some(), "missing {key}: {task}");
    }
    let (status, body) = api.call("GET", "/api/tasks/get", &[("id", "DEMO-1")], b"");
    assert_eq!(status, 200);
    let task = &body["data"];
    for key in ["tags", "relationships", "comments", "references", "sprints", "history", "custom_fields"] {
        assert!(task.get(key).is_some(), "missing {key}: {task}");
    }
    let (_, body) = api.call("GET", "/api/projects/list", &[("offset", "999")], b"");
    assert_eq!(body["data"]["projects"], json!([]), "{body}");
}
