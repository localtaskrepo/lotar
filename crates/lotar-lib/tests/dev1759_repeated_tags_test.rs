//! DEV-1759: a ticket holds each tag once, at its first position, and the
//! stats count a ticket once per tag, also when its file repeats one.

use crate::common::TestFixtures;
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

const HEAD: &str = "status: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\neffort: 2h\n";

struct Workspace {
    fixtures: TestFixtures,
    tasks_dir: PathBuf,
    _env: EnvVarGuard,
}

impl Workspace {
    fn new(config: &str) -> Self {
        let fixtures = TestFixtures::new();
        let tasks_dir = fixtures.get_temp_path().join(".tasks");
        fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
        fs::write(tasks_dir.join("config.yml"), format!("default:\n  project: DEMO\n{config}auto:\n  tags_from_path: false\n")).unwrap();
        let env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_str().unwrap());
        Self { fixtures, tasks_dir, _env: env }
    }

    fn seed(&self, number: u32, tags: &str) -> PathBuf {
        let file = self.tasks_dir.join(format!("DEMO/{number}.yml"));
        fs::write(&file, format!("title: Seeded\n{HEAD}tags: {tags}\n")).unwrap();
        file
    }

    fn stored(&self, id: &str) -> Value {
        let file = self.tasks_dir.join("DEMO").join(format!("{}.yml", id.trim_start_matches("DEMO-")));
        let task: Value = serde_yaml_ng::from_str(&fs::read_to_string(file).unwrap()).unwrap();
        task["tags"].clone()
    }

    fn cli(&self, args: &[&str]) -> Value {
        let mut command = crate::common::lotar_cmd().unwrap();
        let output = command.current_dir(self.fixtures.get_temp_path()).args(["-f", "json"]).args(args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

fn rest(path: &str, body: &Value) -> Value {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    });
    let reply: Value = serde_json::from_slice(&resp.body).unwrap();
    assert!(resp.status < 300, "{path} {body}: {reply}");
    reply["data"].clone()
}

fn mcp(tool: &str, arguments: &Value) {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}).to_string();
    let reply: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap();
    assert!(reply["error"].is_null(), "{tool} {arguments}: {reply}");
}

#[test]
fn cli_add_saves_each_tag_once_at_its_first_position() {
    let ws = Workspace::new("");
    let args = ["add", "one", "--tag", "b", "--tag", "a", "--tag", "b", "--tag", "A"];
    let preview = ws.cli(&[&args[..], &["--dry-run"]].concat());
    assert_eq!(preview["tags"], json!(["b", "a", "A"]));
    let added = ws.cli(&args);
    assert_eq!(added["task"]["tags"], json!(["b", "a", "A"]));
    assert_eq!(ws.stored("DEMO-1"), json!(["b", "a", "A"]));
}

#[test]
fn rest_and_mcp_save_each_tag_once_at_its_first_position() {
    let ws = Workspace::new("");
    let tags = json!(["x", "b", " x ", "X", "b"]);
    let once = json!(["x", "b", "X"]);

    let added = rest("/api/tasks/add", &json!({"title": "New", "tags": tags}));
    assert_eq!(added["tags"], once);
    assert_eq!(ws.stored("DEMO-1"), once);
    rest("/api/tasks/update", &json!({"id": "DEMO-1", "tags": ["q", "a", "q"]}));
    assert_eq!(ws.stored("DEMO-1"), json!(["q", "a"]));

    mcp("task_create", &json!({"title": "New", "project": "DEMO", "tags": tags}));
    assert_eq!(ws.stored("DEMO-2"), once);
    mcp("task_update", &json!({"id": "DEMO-2", "patch": {"tags": ["q", "a", "q"]}}));
    assert_eq!(ws.stored("DEMO-2"), json!(["q", "a"]));
}

#[test]
fn repeated_default_tags_reach_a_ticket_once() {
    let ws = Workspace::new("  tags: [b, a, b]\n");
    ws.cli(&["add", "one"]);
    assert_eq!(ws.stored("DEMO-1"), json!(["b", "a"]));
    rest("/api/tasks/add", &json!({"title": "two"}));
    assert_eq!(ws.stored("DEMO-2"), json!(["b", "a"]));
    mcp("task_create", &json!({"title": "three", "project": "DEMO"}));
    assert_eq!(ws.stored("DEMO-3"), json!(["b", "a"]));
    // An update fills in the default tags of a ticket saved without any.
    ws.seed(4, "[]");
    rest("/api/tasks/update", &json!({"id": "DEMO-4", "title": "four"}));
    assert_eq!(ws.stored("DEMO-4"), json!(["b", "a"]));
}

#[test]
fn stats_count_a_ticket_once_per_tag_and_leave_its_file_alone() {
    let ws = Workspace::new("");
    let file = ws.seed(1, "[a, b, a, A]");
    ws.seed(2, "[a]");
    let before = fs::read_to_string(&file).unwrap();

    let tags = ws.cli(&["stats", "tags"]);
    let mut counts: Vec<_> = tags["items"].as_array().unwrap().iter().map(|row| (row["tag"].as_str().unwrap(), row["count"].as_u64().unwrap())).collect();
    counts.sort_unstable();
    assert_eq!(counts, [("A", 1), ("a", 2), ("b", 1)]);

    let tags = ws.cli(&["stats", "distribution", "--field", "tag"]);
    let mut counts: Vec<_> = tags["items"].as_array().unwrap().iter().map(|row| (row["key"].as_str().unwrap(), row["count"].as_u64().unwrap())).collect();
    counts.sort_unstable();
    assert_eq!(counts, [("A", 1), ("a", 2), ("b", 1)]);

    let effort = ws.cli(&["stats", "effort", "--by", "tag"]);
    let row = effort["items"].as_array().unwrap().iter().find(|row| row["key"] == "a").unwrap();
    assert_eq!((row["tasks"].as_u64(), row["hours"].as_f64()), (Some(2), Some(4.0)), "{effort}");

    assert_eq!(ws.cli(&["show", "DEMO-1"])["title"], "Seeded");
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
}

#[test]
fn an_update_that_names_the_tags_removes_a_stored_repeat() {
    let ws = Workspace::new("");
    let file = ws.seed(1, "[a, b, a]");
    rest("/api/tasks/update", &json!({"id": "DEMO-1", "title": "Changed"}));
    assert_eq!(ws.stored("DEMO-1"), json!(["a", "b", "a"]), "untouched tags stay as stored");
    rest("/api/tasks/update", &json!({"id": "DEMO-1", "tags": ["a", "b"]}));
    assert_eq!(ws.stored("DEMO-1"), json!(["a", "b"]));
    let saved = fs::read_to_string(&file).unwrap();
    rest("/api/tasks/update", &json!({"id": "DEMO-1", "tags": ["a", "b", "a"]}));
    assert_eq!(fs::read_to_string(&file).unwrap(), saved, "the same tags change nothing");
}

#[test]
fn project_stats_and_insights_count_a_ticket_once_per_tag() {
    let ws = Workspace::new("");
    ws.seed(1, "[z, z, z, a]");
    ws.seed(2, "[a]");
    let storage = lotar::storage::manager::Storage::open_read_only(&ws.tasks_dir);
    assert_eq!(lotar::services::project_service::ProjectService::stats(&storage, "DEMO").tags_top, ["a", "z"]);

    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "GET".to_string(),
        path: "/api/insights".to_string(),
        query: Default::default(),
        headers: Default::default(),
        body: Vec::new(),
    });
    let reply: Value = serde_json::from_slice(&resp.body).unwrap();
    let open = reply["data"]["open"].as_array().unwrap_or_else(|| panic!("{reply}"));
    let row = open.iter().find(|task| task["id"] == "DEMO-1").unwrap();
    assert_eq!(row["tags"], json!(["z", "a"]));
}
