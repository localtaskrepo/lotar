//! DEV-2086: a ticket change the server makes itself is one event, not a
//! full one and the file watcher's echo of it. The watcher runs here at every
//! moment it could see a file: right after each write, before the handler
//! goes on, and after the answer.

use super::watch::{process_watch_batch, seed_fingerprints};
use crate::api_events::ApiEvent;
use crate::api_server::{ApiServer, HttpRequest};
use crate::storage::transaction::fault;
use crate::test_env::EnvVarGuard;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Receiver;

const RULES: &str = r#"automation:
  rules:
    - name: Lifecycle
      on:
        deleted:
          comment: "deleted"
        restored:
          comment: "restored"
        moved:
          comment: "moved"
"#;

/// The file watcher of one server, run by hand.
struct FileWatcher {
    tasks: PathBuf,
    order_snapshots: HashMap<Option<u32>, Vec<String>>,
    sprint_members: HashMap<Option<u32>, std::collections::HashSet<String>>,
    announced: HashMap<PathBuf, u64>,
    follower: crate::services::agent_job_service::LogFollower,
}

impl FileWatcher {
    fn new(tasks: &Path) -> Self {
        let follower = crate::services::agent_job_service::LogFollower::new(tasks);
        let announced = seed_fingerprints(tasks, &follower);
        Self { tasks: tasks.to_path_buf(), order_snapshots: HashMap::new(), sprint_members: HashMap::new(), announced, follower }
    }

    /// Look at every file there is and every file there was.
    fn look(&mut self) {
        let mut paths: Vec<PathBuf> = self.announced.keys().map(|relative| self.tasks.join(relative)).collect();
        paths.extend(seed_fingerprints(&self.tasks, &self.follower).into_keys().map(|relative| self.tasks.join(relative)));
        paths.sort();
        paths.dedup();
        process_watch_batch(&self.tasks, &paths, &mut self.order_snapshots, &mut self.sprint_members, &mut self.announced, &mut self.follower, None);
    }
}

struct Server {
    _tmp: tempfile::TempDir,
    _env: EnvVarGuard,
    tasks: PathBuf,
    api: ApiServer,
    watcher: Rc<RefCell<FileWatcher>>,
    events: Receiver<ApiEvent>,
}

fn server(automation: &str) -> Server {
    let tmp = tempfile::tempdir().expect("tempdir");
    let tasks = tmp.path().canonicalize().expect("canonical").join(".tasks");
    for project in ["OWN", "OTH"] {
        std::fs::create_dir_all(tasks.join(project)).expect("project dir");
        std::fs::write(tasks.join(project).join("config.yml"), format!("project:\n  name: {project} project\n")).expect("project config");
    }
    std::fs::create_dir_all(tasks.join("@sprints")).expect("sprints dir");
    std::fs::write(tasks.join("@sprints/1.yml"), "plan:\n  label: One\n").expect("sprint");
    std::fs::write(tasks.join("config.yml"), "default:\n  project: OWN\nissue:\n  states: [Todo, InProgress, Done]\n").expect("config");
    if !automation.is_empty() {
        std::fs::write(tasks.join("automation.yml"), automation).expect("rules");
    }
    let env = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());
    let mut api = ApiServer::new();
    crate::routes::initialize(&mut api);
    let watcher = Rc::new(RefCell::new(FileWatcher::new(&tasks)));
    Server { _tmp: tmp, _env: env, tasks, api, watcher, events: crate::api_events::subscribe() }
}

/// `path` may end in `?key=value`.
fn post_request(path: &str, body: &Value) -> HttpRequest {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    HttpRequest {
        method: "POST".into(),
        path: path.into(),
        query: query.split_once('=').into_iter().map(|(key, value)| (key.to_string(), value.to_string())).collect(),
        headers: HashMap::new(),
        body: body.to_string().into_bytes(),
    }
}

impl Server {
    /// The answer to a POST, with the watcher looking after every write.
    fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        let watcher = self.watcher.clone();
        let observer = fault::on_publish(move |_| watcher.borrow_mut().look());
        let request = post_request(path, body);
        let response = self.api.handle_request(&request);
        drop(observer);
        self.watcher.borrow_mut().look();
        (response.status, serde_json::from_slice(&response.body).unwrap_or(Value::Null))
    }

    fn ok(&self, path: &str, body: &Value) -> Value {
        let (status, answer) = self.post(path, body);
        assert!(status == 200 || status == 201, "{path}: {status} {answer}");
        answer
    }

    /// Ticket events since the last call: kind, ID, and whether it holds the whole ticket.
    fn seen(&self) -> Vec<(String, String, bool)> {
        self.events
            .try_iter()
            .filter(|event| ["task_created", "task_updated", "task_deleted", "task_error"].contains(&event.kind.as_str()))
            .map(|event| (event.kind, event.data["id"].as_str().unwrap_or_default().to_string(), event.data["title"].is_string()))
            .collect()
    }

    fn file(&self, relative: &str) -> PathBuf {
        self.tasks.join(relative)
    }

    /// A change by another process, then the watcher.
    fn outside(&self, relative: &str, content: &str) {
        std::fs::write(self.file(relative), content).expect("outside write");
        self.watcher.borrow_mut().look();
    }
}

fn event(kind: &str, id: &str, full: bool) -> (String, String, bool) {
    (kind.to_string(), id.to_string(), full)
}

#[test]
fn each_change_over_rest_is_one_ticket_event() {
    let server = server("");
    let changes = [
        ("/api/tasks/add", json!({"title": "First", "project": "OWN"}), event("task_created", "OWN-1", true)),
        ("/api/tasks/comment", json!({"id": "OWN-1", "text": "hello"}), event("task_updated", "OWN-1", true)),
        ("/api/tasks/comment/update", json!({"id": "OWN-1", "index": 0, "text": "hi"}), event("task_updated", "OWN-1", true)),
        ("/api/tasks/comment/delete", json!({"id": "OWN-1", "index": 0}), event("task_updated", "OWN-1", true)),
        ("/api/tasks/comment/restore", json!({"id": "OWN-1", "index": 0}), event("task_updated", "OWN-1", true)),
        ("/api/tasks/update", json!({"id": "OWN-1", "title": "Renamed"}), event("task_updated", "OWN-1", true)),
        ("/api/tasks/delete", json!({"id": "own-1"}), event("task_deleted", "OWN-1", false)),
        ("/api/tasks/restore", json!({"id": "OWN-1"}), event("task_updated", "OWN-1", true)),
        ("/api/tasks/archive", json!({"id": "OWN-1"}), event("task_updated", "OWN-1", true)),
        ("/api/tasks/unarchive", json!({"id": "OWN-1"}), event("task_updated", "OWN-1", true)),
        ("/api/tasks/delete", json!({"id": "OWN-1", "hard": true}), event("task_deleted", "OWN-1", false)),
    ];
    for (path, body, expected) in changes {
        server.ok(path, &body);
        assert_eq!(server.seen(), [expected], "{path} {body}");
    }
}

#[test]
fn a_ticket_in_a_sprint_is_created_and_deleted_with_one_event() {
    let server = server("");
    server.ok("/api/tasks/add", &json!({"title": "Planned", "project": "OWN", "sprints": [1]}));
    assert_eq!(server.seen(), [event("task_created", "OWN-1", true)]);
    server.ok("/api/tasks/delete", &json!({"id": "OWN-1", "hard": true}));
    assert_eq!(server.seen(), [event("task_deleted", "OWN-1", false)]);
}

#[test]
fn the_event_holds_what_the_rules_of_the_change_wrote() {
    let server = server(RULES);
    server.ok("/api/tasks/add", &json!({"title": "First", "project": "OWN"}));
    server.ok("/api/tasks/delete", &json!({"id": "OWN-1"}));
    assert_eq!(server.seen(), [event("task_created", "OWN-1", true), event("task_deleted", "OWN-1", false)]);

    let comments = |answer: &Value| -> Vec<String> {
        answer["comments"].as_array().into_iter().flatten().filter_map(|comment| comment["text"].as_str().map(str::to_string)).collect()
    };
    let restored = server.ok("/api/tasks/restore", &json!({"id": "OWN-1"}));
    assert_eq!(comments(&restored["data"]), ["deleted", "restored"]);
    assert_eq!(server.seen(), [event("task_updated", "OWN-1", true)]);

    let moved = server.ok("/api/tasks/move", &json!({"id": "OWN-1", "project": "OTH"}));
    assert_eq!(comments(&moved["data"]["task"]), ["deleted", "restored", "moved"]);
    assert_eq!(server.seen(), [event("task_deleted", "OWN-1", false), event("task_created", "OTH-1", true)]);
}

#[test]
fn a_move_is_a_deletion_and_a_creation_without_an_echo() {
    let server = server("");
    server.ok("/api/tasks/add", &json!({"title": "First", "project": "OWN"}));
    server.seen();
    server.ok("/api/tasks/move", &json!({"id": "OWN-1", "project": "OTH"}));
    let events: Vec<ApiEvent> = server.events.try_iter().filter(|event| event.kind.starts_with("task_")).collect();
    let shown: Vec<_> = events.iter().map(|event| (event.kind.as_str(), event.data["id"].as_str(), event.data["moved_to"].as_str())).collect();
    assert_eq!(shown, [("task_deleted", Some("OWN-1"), Some("OTH-1")), ("task_created", Some("OTH-1"), None)]);

    // Back onto its own stub, in the archive now, so the stub's file goes.
    server.ok("/api/tasks/archive", &json!({"id": "OTH-1"}));
    server.seen();
    server.ok("/api/tasks/move?force_archived=true", &json!({"id": "OTH-1", "project": "OWN"}));
    assert!(!server.file("OWN/1.yml").exists() && server.file("OWN/@archive/1.yml").exists());
    assert_eq!(server.seen(), [event("task_deleted", "OTH-1", false), event("task_created", "OWN-1", true)]);
}

#[test]
fn a_change_by_another_process_right_after_an_own_one_is_announced() {
    let server = server("");
    server.ok("/api/tasks/add", &json!({"title": "First", "project": "OWN"}));
    let created = std::fs::read_to_string(server.file("OWN/1.yml")).expect("created");
    server.ok("/api/tasks/comment", &json!({"id": "OWN-1", "text": "hello"}));
    let commented = std::fs::read_to_string(server.file("OWN/1.yml")).expect("commented");
    server.seen();
    let updated = [event("task_updated", "OWN-1", false)];

    // An editor leaves `modified` as it is.
    server.outside("OWN/1.yml", &commented.replace("First", "Edited"));
    assert_eq!(server.seen(), updated, "an editor's change");
    server.outside("OWN/1.yml", &commented);
    assert_eq!(server.seen(), updated, "back to what this server wrote");
    server.outside("OWN/1.yml", &created);
    assert_eq!(server.seen(), updated, "back to an earlier state");

    server.ok("/api/tasks/delete", &json!({"id": "OWN-1", "hard": true}));
    server.seen();
    server.outside("OWN/1.yml", &commented);
    assert_eq!(server.seen(), updated, "brought back");
    std::fs::remove_file(server.file("OWN/1.yml")).expect("outside removal");
    server.watcher.borrow_mut().look();
    assert_eq!(server.seen(), [event("task_deleted", "OWN-1", false)], "removed by another process");
}

#[test]
fn a_change_by_another_process_during_an_own_one_is_announced() {
    let server = server("");
    server.ok("/api/tasks/add", &json!({"title": "First", "project": "OWN"}));
    server.seen();
    let file = server.file("OWN/1.yml");
    let watcher = server.watcher.clone();
    let observer = fault::on_publish(move |_| {
        let own = std::fs::read_to_string(&file).expect("own write");
        std::fs::write(&file, own.replace("First", "Edited")).expect("outside write");
        watcher.borrow_mut().look();
    });
    let request = post_request("/api/tasks/comment", &json!({"id": "OWN-1", "text": "hello"}));
    assert_eq!(server.api.handle_request(&request).status, 200);
    drop(observer);
    assert_eq!(server.seen(), [event("task_updated", "OWN-1", false), event("task_updated", "OWN-1", true)]);
}

#[test]
fn a_failed_write_hides_no_later_change() {
    let server = server("");
    server.ok("/api/tasks/add", &json!({"title": "First", "project": "OWN"}));
    let written = Rc::new(RefCell::new(None));
    let observer = fault::on_publish({
        let written = written.clone();
        move |path| *written.borrow_mut() = Some(std::fs::read_to_string(path).expect("published"))
    });
    // The new file is published, the one left behind fails: both are rolled back.
    fault::fail_publish_at(1);
    let request = post_request("/api/tasks/move", &json!({"id": "OWN-1", "project": "OTH"}));
    assert_ne!(server.api.handle_request(&request).status, 200);
    drop(observer);
    server.watcher.borrow_mut().look();
    server.seen();

    // Another process writes the very same file.
    let content = written.borrow().clone().expect("the first file was published");
    server.outside("OTH/1.yml", &content);
    assert_eq!(server.seen(), [event("task_updated", "OTH-1", false)]);
}

#[test]
fn another_ticket_changed_by_a_rule_is_announced() {
    let server = server("automation:\n  rules:\n    - name: Go\n      on:\n        unblocked:\n          comment: \"go\"\n");
    server.ok("/api/tasks/add", &json!({"title": "First", "project": "OWN"}));
    server.ok("/api/tasks/add", &json!({"title": "Second", "project": "OWN", "relationships": {"depends_on": ["OWN-1"]}}));
    server.seen();
    server.ok("/api/tasks/status", &json!({"id": "OWN-1", "status": "Done"}));
    assert_eq!(server.seen(), [event("task_updated", "OWN-1", true), event("task_updated", "OWN-2", false)]);
}
