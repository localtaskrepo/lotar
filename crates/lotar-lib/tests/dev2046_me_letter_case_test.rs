//! DEV-2046: `@me` is the current user in any letter case, with spaces around
//! it, wherever a ticket's assignee or reporter is written.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use lotar::services::automation_service::{AutomationEvent, AutomationService};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

const SPELLINGS: [&str; 3] = ["@ME", "@Me", " @mE "];
const UNRESOLVED: &str = "Could not resolve @me: no identity configured";

struct Workspace {
    tmp: TempDir,
    tasks_dir: PathBuf,
    _env: [EnvVarGuard; 4],
}

impl Workspace {
    /// DEMO-1, assigned to and reported by bob, as saved before each write.
    fn reset(&self) {
        let ticket = "title: Seeded\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nassignee: bob\nreporter: bob\n";
        fs::write(self.tasks_dir.join("DEMO/1.yml"), ticket).unwrap();
    }

    fn saved(&self, number: u32) -> Value {
        serde_yaml_ng::from_str(&fs::read_to_string(self.tasks_dir.join(format!("DEMO/{number}.yml"))).unwrap()).unwrap()
    }

    fn cli(&self, args: &[&str]) -> (bool, String) {
        silent_in(self.tmp.path()).text(args)
    }
}

/// A workspace whose current user is `user`, or can't be found.
fn workspace(user: Option<&str>, config: &str) -> Workspace {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    let identity = user.is_some();
    let base = format!("default.project: DEMO\nauto.identity: {identity}\nauto.identity_git: false\n{config}");
    fs::write(tasks_dir.join("config.yml"), base).unwrap();
    fs::write(tasks_dir.join("DEMO/config.yml"), "project:\n  name: Demo\n").unwrap();
    let env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_str().unwrap()),
        EnvVarGuard::clear("LOTAR_DEFAULT_REPORTER"),
        user.map_or_else(|| EnvVarGuard::clear("USER"), |user| EnvVarGuard::set("USER", user)),
        EnvVarGuard::clear("USERNAME"),
    ];
    let ws = Workspace { tmp, tasks_dir, _env: env };
    ws.reset();
    ws
}

fn rest(path: &str, body: &Value) -> (u16, Value) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    });
    (resp.status, serde_json::from_slice(&resp.body).unwrap())
}

fn mcp(tool: &str, arguments: &Value) -> String {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}).to_string();
    lotar::mcp::server::handle_json_line(&line)
}

#[test]
fn the_cli_saves_the_current_user() {
    let ws = workspace(Some("carol"), "");
    for me in SPELLINGS {
        for (field, args) in [
            ("assignee", &["assignee", "1", me][..]),
            ("assignee", &["status", "1", "InProgress", "--assignee", me]),
            ("assignee", &["task", "edit", "1", "--assignee", me]),
            ("reporter", &["task", "edit", "1", "--reporter", me]),
        ] {
            ws.reset();
            let (ok, text) = ws.cli(args);
            assert!(ok, "{args:?}: {text}");
            assert_eq!(ws.saved(1)[field], "carol", "{args:?}");
        }
        let added = silent_in(ws.tmp.path()).json_ok(&["-f", "json", "add", "New", "--assignee", me, "--reporter", me]);
        assert_eq!((&added["task"]["assignee"], &added["task"]["reporter"]), (&json!("carol"), &json!("carol")), "{me}: {added}");
    }
}

#[test]
fn rest_and_mcp_save_the_current_user() {
    let ws = workspace(Some("carol"), "");
    for me in SPELLINGS {
        let (status, body) = rest("/api/tasks/add", &json!({"title": "New", "assignee": me, "reporter": me}));
        assert_eq!(status, 201, "{body}");
        assert_eq!((&body["data"]["assignee"], &body["data"]["reporter"]), (&json!("carol"), &json!("carol")), "{me}: {body}");

        ws.reset();
        let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "assignee": me, "reporter": me}));
        assert_eq!(status, 200, "{body}");
        assert_eq!((&ws.saved(1)["assignee"], &ws.saved(1)["reporter"]), (&json!("carol"), &json!("carol")), "{me}");

        ws.reset();
        let reply = mcp("task_update", &json!({"id": "DEMO-1", "patch": {"assignee": me, "reporter": me}}));
        assert_eq!((&ws.saved(1)["assignee"], &ws.saved(1)["reporter"]), (&json!("carol"), &json!("carol")), "{me}: {reply}");

        let reply = mcp("task_create", &json!({"title": "New", "project": "DEMO", "assignee": me, "reporter": me}));
        assert!(reply.matches("carol").count() >= 2 && !reply.contains("\"error\""), "{me}: {reply}");

        ws.reset();
        fs::create_dir_all(ws.tasks_dir.join("NEXT")).unwrap();
        let (status, body) = rest("/api/tasks/move", &json!({"id": "DEMO-1", "project": "NEXT", "assignee": me, "reporter": me}));
        assert_eq!(status, 200, "{body}");
        let moved = body.to_string();
        assert!(moved.contains("\"assignee\":\"carol\"") && moved.contains("\"reporter\":\"carol\""), "{me}: {moved}");
    }
}

#[test]
fn configured_defaults_name_the_current_user() {
    for me in SPELLINGS {
        let ws = workspace(Some("carol"), &format!("default.assignee: \"{me}\"\ndefault.reporter: \"{me}\"\n"));
        let cli = silent_in(ws.tmp.path()).json_ok(&["-f", "json", "add", "From the CLI"]);
        let (_, rest) = rest("/api/tasks/add", &json!({"title": "From REST"}));
        for task in [&cli["task"], &rest["data"]] {
            assert_eq!((&task["assignee"], &task["reporter"]), (&json!("carol"), &json!("carol")), "{me}: {task}");
        }
    }
}

#[test]
fn a_rule_sets_the_current_user_and_the_simulation_says_so() {
    for me in SPELLINGS {
        let ws = workspace(Some("carol"), "");
        let rules = format!(
            "automation:\n  rules:\n    - name: Mine\n      when: {{ priority: High }}\n      on: {{ updated: {{ set: {{ assignee: \"{me}\", reporter: \"{me}\" }} }} }}\n"
        );
        fs::write(ws.tasks_dir.join("automation.yml"), rules).unwrap();

        let (ok, text) = ws.cli(&["priority", "1", "High"]);
        assert!(ok, "{text}");
        assert_eq!((&ws.saved(1)["assignee"], &ws.saved(1)["reporter"]), (&json!("carol"), &json!("carol")), "{me}");

        let preview = AutomationService::simulate(&ws.tasks_dir, "DEMO-1", AutomationEvent::Updated).unwrap();
        let preview = serde_json::to_string(&preview.actions).unwrap();
        for text in ["Set assignee to current user", "Set reporter to current user"] {
            assert!(preview.contains(text), "{me}: {preview}");
        }
    }
}

/// With `strict_members` the current user is checked and added, not `ME`.
#[test]
fn members_get_the_current_user() {
    let ws = workspace(Some("carol"), "strict_members: true\nmembers: [bob]\n");
    let (ok, text) = ws.cli(&["assignee", "1", "@ME"]);
    assert!(ok, "{text}");
    let config = fs::read_to_string(ws.tasks_dir.join("DEMO/config.yml")).unwrap();
    assert!(config.contains("carol") && !config.contains("ME"), "{config}");
}

#[test]
fn without_an_identity_every_spelling_is_refused() {
    let ws = workspace(None, "");
    let before = ws.saved(1);
    for me in SPELLINGS {
        for args in [&["assignee", "1", me][..], &["task", "edit", "1", "--reporter", me], &["add", "New", "--assignee", me]] {
            let (ok, text) = ws.cli(args);
            assert!(!ok && text.contains(UNRESOLVED), "{args:?}: {text}");
        }
        for (path, body) in
            [("/api/tasks/add", json!({"title": "New", "assignee": me})), ("/api/tasks/update", json!({"id": "DEMO-1", "title": "Changed", "reporter": me}))]
        {
            let (status, body) = rest(path, &body);
            assert_eq!(status, 400, "{path}: {body}");
            assert!(body.to_string().contains(UNRESOLVED), "{body}");
        }
        let reply = mcp("task_update", &json!({"id": "DEMO-1", "patch": {"assignee": me}}));
        assert!(reply.contains(UNRESOLVED), "{reply}");
    }
    assert_eq!(ws.saved(1), before);
    assert!(!ws.tasks_dir.join("DEMO/2.yml").exists());
}

/// An option's `@ME` is whoever answers, so asking needs no identity.
#[test]
fn a_question_may_offer_any_spelling_without_an_identity() {
    let ws = workspace(None, "");
    let ask = json!({"id": "DEMO-1", "text": "Who?", "question": {"options": [{"key": "me", "label": "Me", "set": {"assignee": "@ME"}}]}});
    let (status, body) = rest("/api/tasks/comment", &ask);
    assert_eq!(status, 200, "{body}");
    let (status, body) = rest("/api/tasks/comment", &json!({"id": "DEMO-1", "text": "", "answer": {"choice": ["me"]}}));
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains(UNRESOLVED), "{body}");
    assert_eq!(ws.saved(1)["assignee"], "bob");
}

#[test]
fn me_without_the_at_sign_is_a_name() {
    let ws = workspace(Some("carol"), "");
    for name in ["me", "ME"] {
        ws.reset();
        let (ok, text) = ws.cli(&["assignee", "1", name]);
        assert!(ok, "{text}");
        assert_eq!(ws.saved(1)["assignee"], name);
    }
}

/// `@me` stays the current user when an agent profile has that name.
#[test]
fn a_profile_named_me_does_not_take_the_word() {
    let ws = workspace(Some("carol"), "agents:\n  me: claude\n");
    for me in ["@me", "@ME"] {
        ws.reset();
        let (ok, text) = ws.cli(&["assignee", "1", me]);
        assert!(ok, "{text}");
        assert_eq!(ws.saved(1)["assignee"], "carol", "{me}");
    }
}
