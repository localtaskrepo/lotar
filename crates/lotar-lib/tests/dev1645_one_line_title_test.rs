//! DEV-1645: a title is saved and shown on one line.
//!
//! Every way of writing turns a run of line breaks and tabs into one space. A
//! file that already holds such a title loads as one line and isn't rewritten
//! by reading it.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// What a title is saved as.
const TITLES: [(&str, &str); 5] = [
    ("One\nABC-9 - Fake [Done] (High)", "One ABC-9 - Fake [Done] (High)"),
    ("One \r\n\r\n  Two", "One Two"),
    ("One\tTwo\t\tThree", "One Two Three"),
    ("One\nTwo\n", "One Two"),
    ("Two  spaces  stay", "Two  spaces  stay"),
];
const EMPTY: &str = " \r\n\t\n ";

fn workspace() -> (TempDir, PathBuf, EnvVarGuard) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::write(tasks_dir.join("config.yml"), "default:\n  project: DEMO\n").unwrap();
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_str().unwrap());
    (tmp, tasks_dir, env)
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

fn mcp(tool: &str, arguments: &Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}).to_string();
    serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap()
}

fn seed(tasks_dir: &Path, title: &str) -> PathBuf {
    let file = tasks_dir.join("DEMO/1.yml");
    let title = serde_json::to_string(title).unwrap();
    fs::write(&file, format!("title: {title}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n")).unwrap();
    file
}

fn stored(file: &Path) -> Value {
    serde_yaml_ng::from_str(&fs::read_to_string(file).unwrap()).unwrap()
}

fn title_changes(file: &Path) -> usize {
    let changes = |entry: &Value| entry["changes"].as_array().unwrap().iter().filter(|change| change["field"] == "title").count();
    stored(file)["history"].as_array().map_or(0, |entries| entries.iter().map(changes).sum())
}

/// Adds and edits through one surface: `add` and `edit` answer whether the
/// title was accepted.
fn check_surface(tasks_dir: &Path, add: impl Fn(&str) -> (bool, String), edit: impl Fn(&str) -> (bool, String)) {
    let seeded = seed(tasks_dir, "Seeded");
    for (index, (title, expected)) in TITLES.into_iter().enumerate() {
        let (ok, out) = add(title);
        assert!(ok, "add {title:?}: {out}");
        assert_eq!(stored(&tasks_dir.join(format!("DEMO/{}.yml", index + 2)))["title"], expected, "add {title:?}");

        for _ in 0..2 {
            let (ok, out) = edit(title);
            assert!(ok, "edit {title:?}: {out}");
            assert_eq!(stored(&seeded)["title"], expected, "edit {title:?}");
            assert_eq!(title_changes(&seeded), index + 1, "saving {title:?} again changes nothing");
        }
    }
    let before = fs::read_to_string(&seeded).unwrap();
    let (added, out) = add(EMPTY);
    assert!(!added, "{out}");
    let (edited, out) = edit(EMPTY);
    assert!(!edited && out.contains("Title cannot be empty"), "{out}");
    assert_eq!(fs::read_to_string(&seeded).unwrap(), before);
    assert!(!tasks_dir.join(format!("DEMO/{}.yml", TITLES.len() + 2)).exists(), "a refused add writes nothing");
}

#[test]
fn cli_saves_a_title_on_one_line() {
    let (tmp, tasks_dir, _env) = workspace();
    let cli = |args: &[&str]| silent_in(tmp.path()).text(args);
    check_surface(&tasks_dir, |title| cli(&["add", title]), |title| cli(&["task", "edit", "DEMO-1", "--title", title]));

    let (ok, out) = cli(&["add", "One\nTwo", "--dry-run"]);
    assert!(ok && out.contains("'One Two'"), "the preview shows what would be saved: {out}");
}

#[test]
fn rest_saves_a_title_on_one_line() {
    let (_tmp, tasks_dir, _env) = workspace();
    let post = |path: &str, body: Value| {
        let (status, body) = rest(path, &body);
        (status < 300, body.to_string())
    };
    check_surface(
        &tasks_dir,
        |title| post("/api/tasks/add", json!({"title": title})),
        |title| post("/api/tasks/update", json!({"id": "DEMO-1", "title": title})),
    );
}

#[test]
fn mcp_saves_a_title_on_one_line() {
    let (_tmp, tasks_dir, _env) = workspace();
    let call = |tool: &str, arguments: Value| {
        let reply = mcp(tool, &arguments);
        (reply["error"].is_null() && reply["result"]["isError"] != true, reply.to_string())
    };
    check_surface(
        &tasks_dir,
        |title| call("task_create", json!({"title": title, "project": "DEMO"})),
        |title| call("task_update", json!({"id": "DEMO-1", "patch": {"title": title}})),
    );
}

#[test]
fn a_bundled_finding_gets_a_one_line_heading() {
    let (tmp, tasks_dir, _env) = workspace();
    for (key, title) in [("a:x", "First\nfinding"), ("a:y", "Second\nfinding")] {
        let (ok, out) = silent_in(tmp.path()).text(&["add", title, "--finding", key, "--bundle", "health"]);
        assert!(ok, "{out}");
    }
    let task = stored(&tasks_dir.join("DEMO/1.yml"));
    assert!(task["title"].as_str().unwrap().ends_with(": First finding and 1 more"), "{task}");
    let description = task["description"].as_str().unwrap();
    assert!(description.contains("## First finding\n") && description.contains("## Second finding\n"), "{description}");
}

#[test]
fn a_stored_multi_line_title_reads_as_one_line_and_the_file_stays() {
    let (tmp, tasks_dir, _env) = workspace();
    let file = seed(&tasks_dir, "One\nABC-9 - Fake [Done] (High)");
    let before = fs::read_to_string(&file).unwrap();
    for args in [["list"].as_slice(), &["show", "DEMO-1"]] {
        let (ok, out) = silent_in(tmp.path()).text(args);
        assert!(ok, "{out}");
        let line = out.lines().find(|line| line.contains("DEMO-1")).unwrap();
        assert!(line.contains("One ABC-9 - Fake [Done] (High)"), "{out}");
        assert!(!out.lines().any(|line| line.starts_with("ABC-9")), "{out}");
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
}

#[test]
fn descriptions_and_comments_keep_their_line_breaks() {
    let (_tmp, tasks_dir, _env) = workspace();
    let text = "One\n\n\tTwo\nThree";
    let file = seed(&tasks_dir, "Seeded");
    let (status, body) = rest("/api/tasks/update", &json!({"id": "DEMO-1", "title": "A\nB", "description": text}));
    assert_eq!(status, 200, "{body}");
    let (status, body) = rest("/api/tasks/comment", &json!({"id": "DEMO-1", "text": text}));
    assert_eq!(status, 200, "{body}");
    let task = stored(&file);
    assert_eq!((&task["title"], &task["description"], &task["comments"][0]["text"]), (&json!("A B"), &json!(text), &json!(text)));
}
