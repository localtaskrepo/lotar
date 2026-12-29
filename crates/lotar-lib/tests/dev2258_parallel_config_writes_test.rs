//! DEV-2258: config changes made at the same time all stay, of the files and
//! through a running instance, also beside a `lotar add` that brings a new
//! member. A busy lock refuses the change and writes nothing.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, queue_lotar};
use fs2::FileExt;
use serde_yaml_ng::Value;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Barrier, mpsc};
use std::time::Duration;

/// Fields both scopes have, each with a value no default has.
const SETTINGS: [(&str, &str); 8] = [
    ("default_assignee", "ann"),
    ("default_reporter", "ben"),
    ("default_priority", "High"),
    ("default_status", "InProgress"),
    ("default_tags", "one,two"),
    ("tags", "one,two,three"),
    ("custom_fields", "alpha,beta"),
    ("issue_priorities", "Low,Medium,High,Urgent"),
];
const ROUNDS: usize = 3;

/// A folder with the project TEST and one ticket.
fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: TEST\n").unwrap();
    lotar(&fixtures).succeeds(&["add", "first"]);
    std::fs::write(project_config(&fixtures), "project:\n  name: TEST\n").unwrap();
    fixtures
}

fn lotar(fixtures: &TestFixtures) -> Command {
    let root = fixtures.get_temp_path();
    let mut cmd = queue_lotar(root, root.join("queue"));
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_AGENT_JOB_ID", "LOTAR_TICKET_ID", "LOTAR_AUTOMATION_EVENT", "LOTAR_STORAGE_LOCK_WAIT_MS"] {
        cmd.env_remove(var);
    }
    cmd
}

fn project_config(fixtures: &TestFixtures) -> PathBuf {
    fixtures.tasks_root.join("TEST/config.yml")
}

fn global_config(fixtures: &TestFixtures) -> PathBuf {
    fixtures.tasks_root.join("config.yml")
}

fn yaml(path: &Path) -> Value {
    serde_yaml_ng::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Run `jobs` at the same moment.
fn together(jobs: Vec<Box<dyn FnOnce() + Send + '_>>) {
    let start = Barrier::new(jobs.len());
    std::thread::scope(|scope| {
        for job in jobs {
            let start = &start;
            scope.spawn(move || {
                start.wait();
                job();
            });
        }
    });
}

/// The settings the config file at `path` lacks.
fn missing(path: &Path) -> Vec<&'static str> {
    let text = std::fs::read_to_string(path).unwrap();
    let parsed = lotar::config::normalization::parse_project_from_yaml_str("TEST", &text).unwrap();
    let set = [
        parsed.default_assignee.as_deref() == Some("ann"),
        parsed.default_reporter.as_deref() == Some("ben"),
        parsed.default_priority.is_some_and(|priority| priority.as_str() == "High"),
        parsed.default_status.is_some_and(|status| status.as_str() == "InProgress"),
        parsed.default_tags.is_some_and(|tags| tags.len() == 2),
        parsed.tags.is_some_and(|tags| tags.values.len() == 3),
        parsed.custom_fields.is_some_and(|fields| fields.values.len() == 2),
        parsed.issue_priorities.is_some_and(|priorities| priorities.values.len() == 4),
    ];
    SETTINGS.iter().zip(set).filter(|(_, set)| !set).map(|((field, _), _)| *field).collect()
}

/// A running `lotar serve`, stopped on drop, and the `host:port` it listens on.
struct Server(Child, String);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Server {
    /// `lock_wait`: how many ms its writes wait for a busy lock.
    fn start(fixtures: &TestFixtures, lock_wait: &str) -> Self {
        let mut child = lotar(fixtures)
            .env("LOTAR_STORAGE_LOCK_WAIT_MS", lock_wait)
            .args(["serve", "--port", "0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut server = Server(child, String::new());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some((_, url)) = line.split_once("URL: http://") {
                    let _ = tx.send(url.trim().to_string());
                }
            }
        });
        server.1 = rx.recv_timeout(Duration::from_secs(60)).expect("lotar serve did not start");
        server
    }

    /// The whole response to a POST of `body`.
    fn post(&self, path: &str, body: &serde_json::Value) -> String {
        let body = body.to_string();
        let mut stream = std::net::TcpStream::connect(&self.1).unwrap();
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.1,
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    fn posts(&self, path: &str, body: &serde_json::Value) {
        let response = self.post(path, body);
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    }
}

fn cli_sets_all_stay(scope: &str, config: fn(&TestFixtures) -> PathBuf) {
    for _ in 0..ROUNDS {
        let fixtures = workspace();
        let set = |field: &'static str, value: &'static str| -> Box<dyn FnOnce() + Send + '_> {
            let fixtures = &fixtures;
            Box::new(move || {
                lotar(fixtures).succeeds(&["config", "set", field, value, scope]);
            })
        };
        together(SETTINGS.iter().map(|(field, value)| set(field, value)).collect());
        assert_eq!(missing(&config(&fixtures)), Vec::<&str>::new(), "lost, though each command reported success");
    }
}

#[test]
fn project_settings_set_together_all_stay() {
    cli_sets_all_stay("--project=TEST", project_config);
}

#[test]
fn global_settings_set_together_all_stay() {
    cli_sets_all_stay("--global", global_config);
}

#[test]
fn settings_posted_together_all_stay() {
    for (scope, config) in
        [(serde_json::json!({"project": "TEST"}), project_config as fn(&TestFixtures) -> PathBuf), (serde_json::json!({"global": true}), global_config)]
    {
        for _ in 0..ROUNDS {
            let fixtures = workspace();
            let server = Server::start(&fixtures, "30000");
            let set = |field: &'static str, value: &'static str| -> Box<dyn FnOnce() + Send + '_> {
                let mut body = scope.clone();
                body["values"] = serde_json::json!({ field: value });
                let server = &server;
                Box::new(move || server.posts("/api/config/set", &body))
            };
            together(SETTINGS.iter().map(|(field, value)| set(field, value)).collect());
            assert_eq!(missing(&config(&fixtures)), Vec::<&str>::new(), "lost, though each request succeeded ({scope})");
        }
    }
}

#[test]
fn a_setting_and_the_new_member_of_an_add_both_stay() {
    for _ in 0..ROUNDS {
        let fixtures = workspace();
        std::fs::write(project_config(&fixtures), "project:\n  name: TEST\nmembers:\n- zoe\n").unwrap();
        let mut jobs: Vec<Box<dyn FnOnce() + Send + '_>> = Vec::new();
        for n in 0..4 {
            let (field, value) = SETTINGS[n + 4];
            let fixtures = &fixtures;
            jobs.push(Box::new(move || {
                lotar(fixtures).succeeds(&["config", "set", field, value, "--project=TEST"]);
            }));
            jobs.push(Box::new(move || {
                lotar(fixtures).succeeds(&["add", "more", "--assignee", &format!("new{n}")]);
            }));
        }
        together(jobs);
        assert_eq!(missing(&project_config(&fixtures)), ["default_assignee", "default_reporter", "default_priority", "default_status"]);
        let saved = lotar::config::persistence::load_project_config_from_dir("TEST", &fixtures.tasks_root).unwrap();
        let mut members = saved.members.unwrap_or_default();
        members.sort();
        // `tester` reports the tickets.
        assert_eq!(members, ["new0", "new1", "new2", "new3", "tester", "zoe"]);
    }
}

#[test]
fn agents_posted_together_all_stay() {
    for _ in 0..ROUNDS {
        let fixtures = workspace();
        let server = Server::start(&fixtures, "30000");
        let add = |n: usize| -> Box<dyn FnOnce() + Send + '_> {
            let server = &server;
            Box::new(move || server.posts("/api/agents/profiles", &serde_json::json!({"name": format!("agent{n}"), "runner": "claude", "project": "TEST"})))
        };
        together((0..6).map(add).collect());
        let saved = std::fs::read_to_string(project_config(&fixtures)).unwrap();
        let lost: Vec<usize> = (0..6).filter(|n| !saved.contains(&format!("agent{n}:"))).collect();
        assert_eq!(lost, Vec::<usize>::new(), "{saved}");
    }
}

/// `init` of another project sets the default project in the global config.
#[test]
fn a_global_setting_beside_an_init_stays() {
    for _ in 0..ROUNDS {
        let fixtures = workspace();
        std::fs::write(global_config(&fixtures), "issue:\n  tags: [old]\n").unwrap();
        let mut jobs: Vec<Box<dyn FnOnce() + Send + '_>> = Vec::new();
        let fixtures_ref = &fixtures;
        jobs.push(Box::new(move || {
            lotar(fixtures_ref).succeeds(&["init", "--yes", "--project", "Other", "--prefix", "OTH"]);
        }));
        for (field, value) in &SETTINGS[..4] {
            jobs.push(Box::new(move || {
                lotar(fixtures_ref).succeeds(&["config", "set", field, value, "--global"]);
            }));
        }
        together(jobs);
        assert_eq!(missing(&global_config(&fixtures)), &SETTINGS[4..].iter().map(|(field, _)| *field).collect::<Vec<_>>()[..]);
        assert_eq!(yaml(&global_config(&fixtures))["default"]["project"].as_str(), Some("OTH"));
    }
}

/// Every file below the tasks folder with its content.
fn files(fixtures: &TestFixtures) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let mut dirs = vec![fixtures.tasks_root.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { dirs.push(path) } else { found.push((path.clone(), std::fs::read_to_string(&path).unwrap())) }
        }
    }
    found.sort();
    found
}

fn hold(path: &Path) -> File {
    let lock = File::options().write(true).create(true).truncate(false).open(path).unwrap();
    lock.lock_exclusive().unwrap();
    lock
}

#[test]
fn a_busy_lock_refuses_the_change_and_writes_nothing() {
    let fixtures = workspace();
    // Not in canonical form, so normalize has something to write.
    std::fs::write(project_config(&fixtures), "# TEST\nproject:\n  name: TEST\n").unwrap();
    std::fs::write(global_config(&fixtures), "# all\ndefault:\n  project: TEST\n").unwrap();
    let server = Server::start(&fixtures, "300");
    for (lock, scope, body) in [
        ("TEST/.task.lock", "--project=TEST", serde_json::json!({"project": "TEST", "values": {"default_assignee": "ann"}})),
        (".config.lock", "--global", serde_json::json!({"global": true, "values": {"default_assignee": "ann"}})),
    ] {
        let _held = hold(&fixtures.tasks_root.join(lock));
        let before = files(&fixtures);
        let refusals = [vec!["config", "set", "default_assignee", "ann", scope], vec!["config", "normalize", "--write", scope]].map(|args| {
            let (ok, said) = lotar(&fixtures).env("LOTAR_STORAGE_LOCK_WAIT_MS", "300").text(&args);
            assert!(!ok, "{args:?}: {said}");
            said
        });
        for said in refusals.into_iter().chain([server.post("/api/config/set", &body)]) {
            assert!(said.contains(&format!("{lock} is still busy after")), "{said}");
            assert!(said.contains("retry after the other writer finishes; mutation was not run"), "{said}");
        }
        assert_eq!(files(&fixtures), before);
    }
}

/// A command that waited for its turn builds on what the file holds by then;
/// of the same field, the last write wins.
#[test]
fn a_command_that_waited_keeps_the_change_made_meanwhile() {
    for (scope, lock, config) in
        [("--project=TEST", "TEST/.task.lock", project_config as fn(&TestFixtures) -> PathBuf), ("--global", ".config.lock", global_config)]
    {
        for args in [["config", "set", "default_assignee", "ben"].as_slice(), &["config", "normalize", "--write"]] {
            let fixtures = workspace();
            let path = config(&fixtures);
            std::fs::write(&path, "# before\ndefault:\n  project: TEST\n  assignee: ann\n").unwrap();
            let held = hold(&fixtures.tasks_root.join(lock));
            let waiting = lotar(&fixtures).args(args).arg(scope).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
            // Long enough to read the file; under load this checks less, but never fails.
            std::thread::sleep(Duration::from_millis(500));
            std::fs::write(&path, "# meanwhile\ndefault:\n  project: TEST\n  assignee: cat\n  reporter: dan\n").unwrap();
            drop(held);
            assert!(waiting.wait_with_output().unwrap().status.success(), "{args:?} {scope}");
            let saved = yaml(&path);
            assert_eq!(saved["default"]["reporter"].as_str(), Some("dan"), "{args:?} {scope}");
            let last = if args[1] == "set" { "ben" } else { "cat" };
            assert_eq!(saved["default"]["assignee"].as_str(), Some(last), "{args:?} {scope}");
        }
    }
}

/// Neither waits for a lock nor leaves a lock file.
#[test]
fn a_dry_run_and_a_change_of_nothing_write_no_file() {
    let fixtures = workspace();
    std::fs::write(project_config(&fixtures), "project:\n  name: TEST\ndefault:\n  assignee: ann\n").unwrap();
    std::fs::write(global_config(&fixtures), "default:\n  project: TEST\n  assignee: ann\n").unwrap();
    std::fs::remove_file(fixtures.tasks_root.join("TEST/.task.lock")).unwrap();
    let _ = std::fs::remove_file(fixtures.tasks_root.join(".config.lock"));
    let before = files(&fixtures);
    for scope in ["--project=TEST", "--global"] {
        lotar(&fixtures).succeeds(&["config", "set", "default_assignee", "ben", scope, "--dry-run"]);
        lotar(&fixtures).succeeds(&["config", "set", "default_assignee", "ann", scope]);
        lotar(&fixtures).succeeds(&["config", "normalize", scope]);
    }
    assert_eq!(files(&fixtures), before);
}
