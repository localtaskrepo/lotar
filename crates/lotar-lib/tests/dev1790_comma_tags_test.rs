//! DEV-1790: `--tag a,b` and `--untag a,b` on `add` and `edit` read a comma
//! list, as `--tag a --tag b`; REST and MCP tag arrays stay as sent.

use crate::common::TestFixtures;
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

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

    fn seed(&self, number: u32, tags: &str) {
        let head = "status: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n";
        fs::write(self.file(number), format!("title: Seeded\n{head}tags: {tags}\n")).unwrap();
    }

    fn file(&self, number: u32) -> PathBuf {
        self.tasks_dir.join(format!("DEMO/{number}.yml"))
    }

    fn stored(&self, number: u32) -> Value {
        let task: Value = serde_yaml_ng::from_str(&fs::read_to_string(self.file(number)).unwrap()).unwrap();
        task["tags"].clone()
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        let mut command = crate::common::lotar_cmd().unwrap();
        command.current_dir(self.fixtures.get_temp_path()).args(["-f", "json"]).args(args).output().unwrap()
    }

    fn cli(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn refused(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(!output.status.success(), "{args:?} was accepted");
        format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
    }
}

#[test]
fn add_and_edit_save_each_tag_of_a_comma_list() {
    let ws = Workspace::new("");
    ws.cli(&["add", "one", "--tag", "ui,api"]);
    assert_eq!(ws.stored(1), json!(["ui", "api"]));
    ws.cli(&["task", "add", "two", "--tag", " ui , ,api,ui,", "--tag", "api,web"]);
    assert_eq!(ws.stored(2), json!(["ui", "api", "web"]));
    ws.cli(&["edit", "DEMO-1", "--tag", "api, c,,d,c"]);
    assert_eq!(ws.stored(1), json!(["ui", "api", "c", "d"]));
}

#[test]
fn each_part_is_checked_and_the_error_names_the_wrong_one() {
    let ws = Workspace::new("issue:\n  tags: [ui, api, web]\n");
    ws.cli(&["add", "one", "--tag", "ui,api"]);
    assert_eq!(ws.stored(1), json!(["ui", "api"]));

    let error = ws.refused(&["add", "two", "--tag", "ui,nope"]);
    assert!(error.contains("Tag 'nope' is not allowed"), "{error}");
    assert!(!ws.file(2).exists());
    let error = ws.refused(&["edit", "DEMO-1", "--tag", "web,nope"]);
    assert!(error.contains("Tag 'nope' is not allowed"), "{error}");
    assert_eq!(ws.stored(1), json!(["ui", "api"]));
}

#[test]
fn a_value_without_any_tag_is_refused() {
    let ws = Workspace::new("");
    ws.seed(1, "[a]");
    for blank in ["", " , "] {
        for args in [["add", "two", "--tag", blank], ["edit", "DEMO-1", "--tag", blank]] {
            let error = ws.refused(&args);
            assert!(error.contains("Tag cannot be empty"), "{error}");
        }
    }
    assert!(!ws.file(2).exists());
    assert_eq!(ws.stored(1), json!(["a"]));
}

#[test]
fn untag_removes_a_tag_saved_with_its_comma_before_the_parts() {
    let ws = Workspace::new("");
    ws.seed(1, "['a,b', a, b, c]");
    // Given twice, it still means the one tag the ticket held.
    ws.cli(&["edit", "DEMO-1", "--untag", "a,b", "--untag", "A,B"]);
    assert_eq!(ws.stored(1), json!(["a", "b", "c"]));
    ws.cli(&["edit", "DEMO-1", "--untag", "A, b,"]);
    assert_eq!(ws.stored(1), json!(["c"]));

    // Splits an old tag in one command.
    ws.seed(2, "['a,b']");
    ws.cli(&["edit", "DEMO-2", "--tag", "a,b", "--untag", "a,b"]);
    assert_eq!(ws.stored(2), json!(["a", "b"]));
}

#[test]
fn list_and_default_tags_keep_a_comma_as_part_of_the_tag() {
    let ws = Workspace::new("  tags: ['a,b']\n");
    ws.cli(&["add", "one"]);
    assert_eq!(ws.stored(1), json!(["a,b"]));
    ws.seed(2, "[a, b]");
    let found = ws.cli(&["list", "--tag", "a,b"]);
    let ids: Vec<_> = found["tasks"].as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["DEMO-1"]);
}

#[test]
fn rest_and_mcp_tag_arrays_stay_as_sent() {
    let ws = Workspace::new("");
    let rest = |path: &str, body: Value| {
        let mut api = lotar::api_server::ApiServer::new();
        lotar::routes::initialize(&mut api);
        let resp = api.handle_request(&lotar::api_server::HttpRequest {
            method: "POST".to_string(),
            path: path.to_string(),
            query: Default::default(),
            headers: Default::default(),
            body: serde_json::to_vec(&body).unwrap(),
        });
        assert!(resp.status < 300, "{path}: {}", String::from_utf8_lossy(&resp.body));
    };
    let mcp = |tool: &str, arguments: Value| {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}).to_string();
        let reply: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap();
        assert!(reply["error"].is_null(), "{tool}: {reply}");
    };
    rest("/api/tasks/add", json!({"title": "New", "tags": ["a,b"]}));
    assert_eq!(ws.stored(1), json!(["a,b"]));
    rest("/api/tasks/update", json!({"id": "DEMO-1", "tags": ["c,d"]}));
    assert_eq!(ws.stored(1), json!(["c,d"]));
    mcp("task_create", json!({"title": "New", "project": "DEMO", "tags": ["a,b"]}));
    assert_eq!(ws.stored(2), json!(["a,b"]));
    mcp("task_update", json!({"id": "DEMO-2", "patch": {"tags": ["c,d"]}}));
    assert_eq!(ws.stored(2), json!(["c,d"]));
}
