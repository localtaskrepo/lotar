//! DEV-1289: every documented GET operation answers 200 with a body that
//! matches the 200 schema `docs/openapi.json` declares for it.
//!
//! One test reads the GET operations from the published spec, calls each on
//! `ApiServer` in an isolated workspace (its own git repository, tasks,
//! sprint, release, attachment, job log, sync report and branding icon), and
//! validates JSON bodies with `SpecValidator`. Non-JSON bodies (CSV, files,
//! images) must be non-empty and carry the declared media type. A GET without
//! a declared 200 schema, or without a request recipe below, fails the test.

use crate::common;
use common::env_mutex::EnvVarGuard;
use common::openapi_semantics::SpecValidator;
use lotar::api_server::{ApiServer, HttpRequest, HttpResponse};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

/// GETs served by the web server's connection loop, not `ApiServer`: their
/// declared 200 schema is still required, the live call is covered elsewhere.
const SERVED_OUTSIDE_HANDLER_MAP: &[(&str, &str)] = &[
    ("/api/events", "SSE stream held open by the connection loop (smoke: webserver.socket)"),
    ("/api/tasks/stream", "alias of /api/events (SSE)"),
    ("/api/openapi.json", "serves docs/openapi.json, validated below against its declared schema"),
];

/// What the fixture created, for the requests that name it.
struct Fixture {
    task: String,
    commit: String,
    sprint: String,
    release: String,
    stored_path: String,
    hash: String,
}

const JOB_ID: &str = "job-dev1289";
const REPORT: &str = "dev1289-report.yml";

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(root).args(args).output().expect("run git");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn request(method: &str, path: &str, query: &[(&str, &str)], body: &Value) -> HttpRequest {
    HttpRequest {
        method: method.to_string(),
        path: path.to_string(),
        query: query.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect(),
        headers: HashMap::new(),
        body: if body.is_null() { Vec::new() } else { serde_json::to_vec(body).unwrap() },
    }
}

fn post(api: &ApiServer, path: &str, body: Value) -> Value {
    let resp = api.handle_request(&request("POST", path, &[], &body));
    assert!(resp.status < 300, "POST {path}: {} {}", resp.status, String::from_utf8_lossy(&resp.body));
    serde_json::from_slice(&resp.body).unwrap()
}

fn seed(api: &ApiServer, root: &Path, tasks_dir: &Path) -> Fixture {
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn one() -> u32 {\n    1\n}\n").unwrap();
    std::fs::write(root.join("favicon.svg"), "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"/>\n").unwrap();

    let task =
        post(api, "/api/tasks/add", json!({"title": "Conformance target", "project": "TEST", "tags": ["api"]}))["data"]["id"].as_str().unwrap().to_string();
    post(api, "/api/tasks/add", json!({"title": "Backlog item", "project": "TEST"}));
    let sprint = post(api, "/api/sprints/create", json!({"label": "Sprint one"}))["data"]["sprint"]["id"].as_u64().unwrap().to_string();
    post(api, "/api/sprints/add", json!({"sprint": sprint.parse::<u64>().unwrap(), "tasks": [task]}));
    let release = "1.0.0".to_string();
    post(api, "/api/releases/create", json!({"version": release}));
    let uploaded = post(api, "/api/tasks/attachments/upload", json!({"id": task, "filename": "note.txt", "content_base64": "aGVsbG8K"}));
    let stored_path = uploaded["data"]["stored_path"].as_str().unwrap().to_string();
    let hash =
        stored_path.split(['.', '-']).find(|part| part.len() == 32 && part.bytes().all(|b| b.is_ascii_hexdigit())).expect("hash in stored path").to_string();

    let logs = tasks_dir.join("@agent-logs");
    std::fs::create_dir_all(&logs).unwrap();
    let header = json!({"type": "header", "job_id": JOB_ID, "ticket_id": task, "runner": "t3", "agent_profile": "fix", "created_at": "2026-12-09T10:00:00Z"});
    std::fs::write(logs.join(format!("{JOB_ID}.jsonl")), format!("{header}\n")).unwrap();
    // DEV-1293: one ended job in the usage history, so /api/agent-usage answers a group.
    let usage = json!({"job_id": "job-dev1293", "ticket_id": task, "project": "TEST", "finished_at": "2026-12-09T10:05:00Z",
        "started_at": "2026-12-09T10:00:00Z", "agent_profile": "fix", "round_kind": "fix", "runner": "claude", "provider": "claude",
        "outcome": "completed", "input_tokens": 1200, "cached_input_tokens": 800, "output_tokens": 300, "cost_usd": 0.12,
        "list_price_cost_usd": 0.12, "turns": 4, "running_secs": 300});
    std::fs::write(logs.join("usage-history.jsonl"), format!("{usage}\n")).unwrap();

    let reports = tasks_dir.join("@reports");
    std::fs::create_dir_all(&reports).unwrap();
    std::fs::write(
        reports.join(REPORT),
        "id: r1\ncreated_at: 2026-12-09T10:00:00Z\nstatus: ok\ndirection: push\nprovider: github\nremote: origin\ndry_run: true\n\
         summary: {created: 0, updated: 1, skipped: 0, failed: 0}\n\
         entries:\n  - {status: updated, at: 2026-12-09T10:00:00Z, task_id: TEST-1}\n",
    )
    .unwrap();

    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "seed"]);
    let commit = git(root, &["rev-parse", "HEAD"]);
    Fixture { task, commit, sprint, release, stored_path, hash }
}

/// The request for a documented GET path: (request path, query).
fn recipe(path: &str, fx: &Fixture) -> Option<(String, Vec<(&'static str, String)>)> {
    let q = |pairs: &[(&'static str, &str)]| pairs.iter().map(|(k, v)| (*k, (*v).to_string())).collect::<Vec<_>>();
    let plain = |p: &str| Some((p.to_string(), Vec::new()));
    match path {
        "/api/relationships/graph" => Some((path.into(), q(&[("task_id", &fx.task)]))),
        "/api/relationships/check" => Some((path.into(), q(&[("project", "TEST")]))),
        "/api/relationships/cross-repo" => plain(path),
        "/api/jobs" => plain(path),
        "/api/jobs/get" | "/api/jobs/logs" | "/api/jobs/inputs" | "/api/jobs/transcript" | "/api/jobs/t3-thread" => Some((path.into(), q(&[("id", JOB_ID)]))),
        "/api/tasks/list" => Some((path.into(), q(&[("project", "TEST")]))),
        "/api/tasks/get" | "/api/tasks/history" | "/api/tasks/timeline" => Some((path.into(), q(&[("id", &fx.task)]))),
        "/api/tasks/values" => Some((path.into(), q(&[("project", "TEST")]))),
        "/api/tasks/suggest" => Some((path.into(), q(&[("q", "Conformance")]))),
        "/api/tasks/commit_diff" => Some((path.into(), q(&[("id", &fx.task), ("commit", &fx.commit)]))),
        "/api/tasks/export" => Some((path.into(), q(&[("project", "TEST")]))),
        "/api/references/snippet" => Some((path.into(), q(&[("code", "src/lib.rs#L1-L2")]))),
        "/api/references/files" => Some((path.into(), q(&[("q", "lib")]))),
        "/api/projects/list" | "/api/releases/list" | "/api/sprints/list" | "/api/config/show" | "/api/automation/show" => plain(path),
        "/api/releases/get" => Some((path.into(), q(&[("release", &fx.release)]))),
        "/api/releases/backlog" => Some((path.into(), q(&[("project", "TEST")]))),
        "/api/projects/stats" => Some((path.into(), q(&[("project", "TEST")]))),
        "/api/sync/reports/list" => plain(path),
        "/api/sync/reports/get" => Some((path.into(), q(&[("path", REPORT)]))),
        "/api/sprints/summary" | "/api/sprints/burndown" => Some((path.into(), q(&[("sprint", &fx.sprint)]))),
        "/api/agent-usage" => Some((path.into(), q(&[("group", "project"), ("split", "outcome")]))),
        "/api/insights" => Some((path.into(), q(&[("project", "TEST"), ("period", "all"), ("tz", "UTC")]))),
        "/api/sprints/velocity" => Some((path.into(), q(&[("include_active", "true")]))),
        "/api/activity/feed" | "/api/activity/series" | "/api/activity/authors" | "/api/activity/changed_tasks" => plain(path),
        "/api/status" | "/api/whoami" | "/api/agents/profiles" | "/api/config/inspect" | "/api/branding" | "/api/usage" => plain(path),
        "/api/sprints/backlog/order" | "/api/sprints/backlog" => plain(path),
        "/api/attachments/get" => Some((path.into(), q(&[("path", &fx.stored_path)]))),
        "/api/files/content" => Some((path.into(), q(&[("path", "src/lib.rs")]))),
        "/api/branding/{image}" => plain("/api/branding/icon"),
        "/api/attachments/h/{hash}/{filename}" => plain(&format!("/api/attachments/h/{}/note.txt", fx.hash)),
        _ => None,
    }
}

/// Every GET operation in the published spec, path-item `$ref`s resolved.
fn get_operations(spec: &SpecValidator) -> Vec<(String, Value)> {
    let paths = spec.root()["paths"].as_object().expect("spec paths");
    paths
        .iter()
        .filter_map(|(path, item)| {
            let mut op = item.get("get")?.clone();
            while let Some(target) = op.get("$ref").and_then(Value::as_str) {
                let pointer = target.strip_prefix('#').unwrap_or_else(|| panic!("GET {path}: only local refs, got {target}"));
                op = spec.root().pointer(pointer).unwrap_or_else(|| panic!("GET {path}: dangling ref {target}")).clone();
            }
            Some((path.clone(), op))
        })
        .collect()
}

fn header<'a>(resp: &'a HttpResponse, name: &str) -> Option<&'a str> {
    resp.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
}

/// Checks one 200 answer against the declared content; `Err` names what differs.
fn conforms(spec: &SpecValidator, content: &serde_json::Map<String, Value>, resp: &HttpResponse) -> Result<(), String> {
    if resp.status != 200 {
        return Err(format!("status {}: {}", resp.status, String::from_utf8_lossy(&resp.body)));
    }
    if let Some(media) = content.get("application/json") {
        let body: Value = serde_json::from_slice(&resp.body).map_err(|e| format!("body is not JSON: {e}"))?;
        return spec.validate(&media["schema"], &body);
    }
    if resp.body.is_empty() {
        return Err("empty body".into());
    }
    let actual = header(resp, "Content-Type").unwrap_or_default();
    let declared = content.keys().any(|media| match media.as_str() {
        // "Content-Type varies by extension" (attachments, repository files).
        "application/octet-stream" => !actual.is_empty(),
        wildcard if wildcard.ends_with("/*") => actual.starts_with(wildcard.trim_end_matches('*')),
        exact => actual.starts_with(exact),
    });
    if declared { Ok(()) } else { Err(format!("Content-Type {actual:?} is none of the declared {:?}", content.keys().collect::<Vec<_>>())) }
}

/// Needs git for history, activity and commit diffs; the `git_required`
/// path lets the gitless nextest profile skip it (DEV-79).
mod git_required {
    use super::*;

    #[test]
    fn every_documented_get_answers_with_its_declared_200_schema() {
        common::require_git();
        let tmp = tempfile::tempdir_in(Path::new(env!("CARGO_TARGET_TMPDIR"))).unwrap();
        let root = tmp.path().join("ws");
        let tasks_dir = root.join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("config.yml"), "default:\n  project: TEST\n").unwrap();
        git(&root, &["init", "-q"]);
        for (key, value) in [("user.name", "Test User"), ("user.email", "test@example.com"), ("commit.gpgsign", "false")] {
            git(&root, &["config", key, value]);
        }
        let _fast = EnvVarGuard::set("LOTAR_TEST_FAST_IO", "1");
        let _home = EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1");
        let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
        let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &tmp.path().join("queue").to_string_lossy());
        let _worker = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1");

        // The commit diff finds its repository from the working directory, as
        // `lotar serve` runs in the repository; nextest runs each test in its own process.
        let previous_dir = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root).unwrap();

        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        let fx = seed(&api, &root, &tasks_dir);
        let spec = SpecValidator::load_published();

        let operations = get_operations(&spec);
        assert!(operations.len() >= 40, "expected the full GET surface, found {}", operations.len());
        let mut failures = Vec::new();
        for (path, op) in &operations {
            let Some(content) = op.pointer("/responses/200/content").and_then(Value::as_object).filter(|c| c.values().all(|m| m.get("schema").is_some()))
            else {
                failures.push(format!("GET {path}: no 200 response schema in docs/openapi.json"));
                continue;
            };
            if SERVED_OUTSIDE_HANDLER_MAP.iter().any(|(outside, _)| outside == path) {
                if path == "/api/openapi.json"
                    && let Err(e) = spec.validate(&content["application/json"]["schema"], spec.root())
                {
                    failures.push(format!("GET {path}: {e}"));
                }
                continue;
            }
            let Some((request_path, query)) = recipe(path, &fx) else {
                failures.push(format!("GET {path}: no request recipe in dev82_get_conformance_test.rs"));
                continue;
            };
            let query: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let resp = api.handle_request(&request("GET", &request_path, &query, &Value::Null));
            if let Err(e) = conforms(&spec, content, &resp) {
                failures.push(format!("GET {path}: {e}"));
            }
        }
        std::env::set_current_dir(previous_dir).unwrap();
        assert!(failures.is_empty(), "{} GET operation(s) break their declared 200 contract:\n{}", failures.len(), failures.join("\n"));
    }
}
