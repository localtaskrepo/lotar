//! DEV-1824: a REST write names a body field it does not know with a 400 and
//! changes nothing, instead of ignoring it (`{"dryrun": true}` on a scan
//! created tickets). DEV-2021: the agent job and automation writes too
//! (`{"rule": "one", "dryRun": true}` ran every manual rule).

use super::cli_serve_features_test::{HUB_ARGS, hub_json, hub_workspace, spawn_serve};
use crate::common;
use common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const SOURCE: &str = "// TODO: tidy this up\nfn main() {}\n";
/// Two manual rules that each change every ticket.
const MANUAL_RULES: &str = "automation:\n  rules:\n    - name: one\n      on:\n        manual:\n          add: { tags: [one] }\n    - name: two\n      on:\n        manual:\n          add: { tags: [two] }\n";

struct Api {
    tmp: tempfile::TempDir,
    _guard: EnvVarGuard,
    api: ApiServer,
}

impl Api {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        // The scan reads the working folder; nextest gives each test its own process.
        std::env::set_current_dir(tmp.path()).unwrap();
        let tasks = tmp.path().join(".tasks");
        for dir in [tasks.join("DEMO"), tasks.join("OTHER"), tasks.join("@sprints"), tmp.path().join(".git"), tmp.path().join("src")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(tasks.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
        std::fs::write(tasks.join("OTHER/config.yml"), "project:\n  name: Other\n").unwrap();
        for id in 1..=2 {
            let task = format!(
                "title: Task {id}\nstatus: Todo\npriority: Low\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\ncomments:\n- date: 2026-01-01T00:00:00Z\n  text: First\n"
            );
            std::fs::write(tasks.join(format!("DEMO/{id}.yml")), task).unwrap();
        }
        std::fs::write(tasks.join("@sprints/1.yml"), "plan:\n  label: One\n").unwrap();
        std::fs::write(tmp.path().join("src/main.rs"), SOURCE).unwrap();
        let guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());
        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        Self { tmp, _guard: guard, api }
    }

    fn post(&self, path: &str, body: &[u8]) -> (u16, Value) {
        let response = self.api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: path.into(),
            query: HashMap::new(),
            headers: HashMap::new(),
            body: body.to_vec(),
        });
        (response.status, serde_json::from_slice(&response.body).unwrap_or(Value::Null))
    }

    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        files(self.tmp.path())
    }
}

/// Every file under `root` with its content.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    found
}

/// Each write route with a body that works.
fn writes() -> Vec<(&'static str, Value)> {
    vec![
        ("/api/scan/run", json!({"dry_run": true})),
        ("/api/sprints/create", json!({"label": "Two"})),
        ("/api/sprints/update", json!({"sprint": 1, "goal": "Ship"})),
        ("/api/sprints/add", json!({"sprint": 1, "tasks": ["DEMO-1"]})),
        ("/api/sprints/remove", json!({"sprint": 1, "tasks": ["DEMO-1"]})),
        ("/api/sprints/order", json!({"task": "DEMO-2", "before": "DEMO-1"})),
        ("/api/sprints/delete", json!({"sprint": 1})),
        ("/api/projects/create", json!({"name": "Third", "prefix": "THIRD"})),
        ("/api/relationships/mutate", json!({"source": "DEMO-1", "target": "DEMO-2", "kind": "related", "operation": "add"})),
        ("/api/relationships/add", json!({"source": "DEMO-1", "links": [{"kind": "blocks", "target": "DEMO-2"}]})),
        ("/api/relationships/repair", json!({"apply": false})),
        ("/api/tasks/references/link/add", json!({"id": "DEMO-1", "url": "https://example.test"})),
        ("/api/tasks/references/link/remove", json!({"id": "DEMO-1", "url": "https://example.test"})),
        ("/api/tasks/references/code/add", json!({"id": "DEMO-1", "code": "src/main.rs#2"})),
        ("/api/tasks/references/code/remove", json!({"id": "DEMO-1", "code": "src/main.rs#2"})),
        ("/api/tasks/references/file/add", json!({"id": "DEMO-1", "path": "src/main.rs"})),
        ("/api/tasks/references/file/remove", json!({"id": "DEMO-1", "path": "src/main.rs"})),
        ("/api/tasks/references/add", json!({"id": "DEMO-1", "kind": "github", "value": "example/repo#1"})),
        ("/api/tasks/references/remove", json!({"id": "DEMO-1", "kind": "github", "value": "example/repo#1"})),
        ("/api/tasks/attachments/upload", json!({"id": "DEMO-1", "filename": "a.txt", "content_base64": "aGk="})),
        ("/api/tasks/attachments/upload-set", json!({"id": "DEMO-1", "files": [{"filename": "a.txt", "content_base64": "aGk="}], "replace": []})),
        ("/api/attachments/info", json!({"attachments": []})),
        ("/api/branding/upload", json!({"image": "logo", "filename": "a.png", "content_base64": PNG})),
        ("/api/files/resolve", json!({"references": ["main.rs"]})),
        ("/api/config/set", json!({"values": {"default.priority": "High"}, "global": true})),
        ("/api/tasks/comment", json!({"id": "DEMO-1", "text": "Hello"})),
        ("/api/tasks/comment/update", json!({"id": "DEMO-1", "index": 0, "text": "Changed"})),
        ("/api/tasks/comment/delete", json!({"id": "DEMO-1", "index": 0})),
        ("/api/tasks/comment/restore", json!({"id": "DEMO-1", "index": 0})),
        ("/api/tasks/status", json!({"id": "DEMO-1", "status": "InProgress"})),
        ("/api/tasks/archive", json!({"id": "DEMO-1"})),
        ("/api/tasks/unarchive", json!({"id": "DEMO-1"})),
        ("/api/tasks/delete", json!({"id": "DEMO-1", "hard": false})),
        ("/api/tasks/restore", json!({"id": "DEMO-1"})),
        ("/api/tasks/move", json!({"id": "DEMO-1", "project": "OTHER"})),
        ("/api/automation/set", json!({"yaml": MANUAL_RULES, "project": "DEMO"})),
        ("/api/automation/simulate", json!({"ticket_id": "DEMO-2", "event": "updated", "project": "OTHER"})),
        ("/api/automation/run", json!({"rules": ["one"], "query": "status:todo", "dry_run": true})),
        ("/api/agents/profiles", json!({"name": "fix", "runner": "claude", "project": "DEMO", "effort": "high", "permissions": "read-only"})),
    ]
}

/// Writes that fail here for want of a remote, a stored attachment, a job or an agent profile, but only after their
/// fields were read.
fn unready_writes() -> Vec<(&'static str, Value)> {
    vec![
        ("/api/sync/pull", json!({"remote": "origin", "dry_run": true})),
        ("/api/sync/push", json!({"remote": "origin", "dry_run": true})),
        ("/api/sync/validate", json!({"remote": "origin"})),
        ("/api/tasks/attachments/reorder", json!({"id": "DEMO-1", "attachments": ["a.txt"]})),
        ("/api/tasks/attachments/remove", json!({"id": "DEMO-1", "stored_path": "a.txt"})),
        ("/api/jobs", json!({"ticket_id": "DEMO-1", "prompt": "go", "agent": "missing"})),
        ("/api/jobs/cancel", json!({"id": "job-1"})),
        ("/api/jobs/message", json!({"id": "job-1", "message": "Hi"})),
        ("/api/jobs/answer", json!({"id": "job-1", "request": "r", "option": "yes"})),
        ("/api/agent-queue/move", json!({"ticket_id": "DEMO-1", "agent": "missing", "to": "first"})),
    ]
}

#[test]
fn an_unknown_body_field_is_named_and_changes_nothing() {
    let api = Api::new();
    let before = api.files();
    let mut wrong = Vec::new();
    for (path, mut body) in writes().into_iter().chain(unready_writes()) {
        body["mispelled"] = json!(true);
        let (status, reply) = api.post(path, body.to_string().as_bytes());
        if status != 400 || !reply["error"]["message"].as_str().is_some_and(|message| message.contains("mispelled")) {
            wrong.push(format!("{path}: {status} {reply}"));
        }
        if api.files() != before {
            wrong.push(format!("{path} changed files"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn an_unknown_field_inside_a_target_link_or_answer_is_named() {
    let api = Api::new();
    let before = api.files();
    for (path, body) in [
        ("/api/scan/run", json!({"targets": [{"file": "src/main.rs", "line": 1, "mispelled": 1}]})),
        ("/api/relationships/add", json!({"source": "DEMO-1", "links": [{"kind": "blocks", "target": "DEMO-2", "mispelled": 1}]})),
        ("/api/tasks/comment", json!({"id": "DEMO-1", "answer": {"note": "Yes", "mispelled": 1}})),
    ] {
        let (status, reply) = api.post(path, body.to_string().as_bytes());
        assert_eq!(status, 400, "{path}: {reply}");
        assert!(reply.to_string().contains("mispelled"), "{path}: {reply}");
    }
    assert_eq!(api.files(), before);
}

#[test]
fn a_scan_with_dryrun_writes_no_ticket_and_no_source() {
    let api = Api::new();
    let before = api.files();
    let (status, reply) = api.post("/api/scan/run", br#"{"dryrun":true}"#);
    assert_eq!(status, 400, "{reply}");
    assert!(reply.to_string().contains("dryrun"), "{reply}");
    assert_eq!(api.files(), before);

    // The right spelling previews, and an empty body still scans.
    let (status, reply) = api.post("/api/scan/run", br#"{"dry_run":true}"#);
    assert_eq!((status, &reply["data"]["summary"]["created"]), (200, &json!(1)), "{reply}");
    assert_eq!(api.files(), before);
    let (status, reply) = api.post("/api/scan/run", b"");
    assert_eq!((status, &reply["data"]["summary"]["created"]), (200, &json!(1)), "{reply}");
    assert_ne!(std::fs::read_to_string(api.tmp.path().join("src/main.rs")).unwrap(), SOURCE);
}

#[test]
fn an_automation_run_with_misspelled_fields_changes_no_ticket() {
    let api = Api::new();
    std::fs::write(api.tmp.path().join(".tasks/automation.yml"), MANUAL_RULES).unwrap();
    let before = api.files();
    for (body, field) in [(r#"{"rule":"one","dryRun":true}"#, "rule"), (r#"{"rules":["one"],"dryRun":true}"#, "dryRun")] {
        let (status, reply) = api.post("/api/automation/run", body.as_bytes());
        assert_eq!(status, 400, "{reply}");
        assert!(reply["error"]["message"].as_str().unwrap().contains(&format!("`{field}`")), "{reply}");
        assert_eq!(api.files(), before);
    }

    // The right spelling previews one rule, and an empty body still runs both.
    let (status, reply) = api.post("/api/automation/run", br#"{"rules":["one"],"dry_run":true}"#);
    assert_eq!((status, &reply["data"]["rules"], &reply["data"]["dry_run"]), (200, &json!(["one"]), &json!(true)), "{reply}");
    assert_eq!(api.files(), before);
    let (status, reply) = api.post("/api/automation/run", b"");
    assert_eq!((status, &reply["data"]["rules"], &reply["data"]["dry_run"]), (200, &json!(["one", "two"]), &json!(false)), "{reply}");
    assert_ne!(api.files(), before);
}

#[test]
fn a_job_with_a_misspelled_field_or_a_quota_function_does_not_start() {
    let api = Api::new();
    for (field, value) in [("modle", "opus"), ("quota_function", "ops")] {
        let mut body = json!({"ticket_id": "DEMO-1", "prompt": "go", "runner": "command"});
        body[field] = json!(value);
        let (status, reply) = api.post("/api/jobs", body.to_string().as_bytes());
        assert_eq!(status, 400, "{reply}");
        assert!(reply["error"]["message"].as_str().unwrap().contains(&format!("'{field}'")), "{reply}");
    }
}

#[test]
fn the_known_fields_still_work() {
    let api = Api::new();
    for (path, body) in writes() {
        let (status, reply) = api.post(path, body.to_string().as_bytes());
        assert!((200..300).contains(&status), "{path}: {status} {reply}");
    }
}

/// Each field `docs/openapi.json` documents is one its route knows, and the document refuses the others too.
#[test]
fn every_documented_field_is_known() {
    let api = Api::new();
    let document: Value = serde_json::from_str(include_str!("../../../docs/openapi.json")).unwrap();
    for (path, _) in writes().into_iter().chain(unready_writes()) {
        let schema = &document["paths"][path]["post"]["requestBody"]["content"]["application/json"]["schema"];
        let name = schema["$ref"].as_str().and_then(|name| name.rsplit('/').next()).unwrap_or_else(|| panic!("{path} documents no body"));
        let schema = &document["components"]["schemas"][name];
        assert_eq!(schema["additionalProperties"], json!(false), "{name}");
        for field in schema["properties"].as_object().unwrap().keys() {
            let (_, reply) = api.post(path, json!({field: null}).to_string().as_bytes());
            assert!(!reply.to_string().to_lowercase().contains("unknown field"), "{path} {field}: {reply}");
        }
    }
}

#[test]
fn a_hub_takes_the_known_fields_and_names_the_others() {
    let (_temp, primary, second) = hub_workspace();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let post = |path: &str, body: Value, status| hub_json(&serve, "POST", path, Some(&body.to_string()), status);
    let tasks = second.join(".tasks/SECOND");
    let before = files(&tasks);
    for (path, body) in [
        ("/api/tasks/comment", json!({"id": "SECOND-1", "text": "Hi", "mispelled": 1})),
        ("/api/tasks/status", json!({"id": "SECOND-1", "status": "Todo", "mispelled": 1})),
        ("/api/sprints/create", json!({"label": "One", "mispelled": 1})),
        ("/api/scan/run", json!({"project": "SECOND", "dryrun": true})),
        ("/api/jobs", json!({"ticket_id": "SECOND-1", "prompt": "go", "agent": "quick", "mispelled": 1})),
        ("/api/automation/run", json!({"mispelled": 1})),
    ] {
        let reply = post(path, body, 400);
        assert!(reply.to_string().contains("mispelled") || reply.to_string().contains("dryrun"), "{path}: {reply}");
    }
    assert_eq!(files(&tasks), before);
    let jobs = hub_json(&serve, "GET", "/api/jobs", None, 200);
    assert_eq!((&jobs["data"]["jobs"], &jobs["data"]["queue_stats"]["queued"]), (&json!([]), &json!(0)), "{jobs}");
    let ran = hub_json(&serve, "POST", "/api/automation/run", None, 200);
    assert_eq!(ran["data"]["dry_run"], json!(false), "{ran}");

    post("/api/tasks/comment", json!({"id": "SECOND-1", "text": "Hi"}), 200);
    post("/api/tasks/status", json!({"id": "SECOND-1", "status": "Todo"}), 200);
    post("/api/tasks/references/link/add", json!({"id": "SECOND-1", "url": "https://example.test"}), 200);
    post("/api/attachments/info", json!({"project": "SECOND", "attachments": []}), 200);
    post("/api/scan/run", json!({"project": "SECOND", "dry_run": true}), 200);
    let folder = second.join(".tasks").canonicalize().unwrap().display().to_string();
    post(&format!("/api/sprints/create?folder={folder}"), json!({"label": "One"}), 200);
    assert!(serve.stop().success());
}

/// The MCP tools share the request types; `sprint_id` and `force_archived` are theirs alone.
#[test]
fn mcp_tools_keep_their_own_arguments() {
    let _api = Api::new();
    for (name, arguments) in [
        ("sprint_update", json!({"sprint_id": 1, "goal": "Ship"})),
        ("relationship_mutate", json!({"source": "DEMO-1", "target": "DEMO-2", "kind": "related", "operation": "add", "force_archived": true})),
        ("relationship_repair", json!({"force_archived": true})),
        ("task_move", json!({"id": "DEMO-1", "project": "OTHER", "dry_run": true, "force_archived": true})),
    ] {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
        let reply: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&request.to_string())).unwrap();
        assert!(reply["error"].is_null() && reply["result"]["isError"] != json!(true), "{name}: {reply}");
    }
}
