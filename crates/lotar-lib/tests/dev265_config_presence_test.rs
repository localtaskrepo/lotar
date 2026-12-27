//! DEV-265: a higher config layer that sets a value back to its built-in
//! default must still win over a lower layer's non-default value.

use crate::common;
use common::TestFixtures;
use predicates::prelude::*;

fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: ENV\n  priority: High\nauto:\n  set_reporter: false\n").unwrap();
    fixtures
}

fn add(fixtures: &TestFixtures, args: &[&str], env: &[(&str, &str)]) -> String {
    let mut cmd = common::lotar_cmd().unwrap();
    cmd.current_dir(fixtures.get_temp_path()).env("LOTAR_DEFAULT_REPORTER", "tester");
    for (key, value) in env {
        cmd.env(key, value);
    }
    let output = cmd.args(args).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).to_string()
}

#[test]
fn cli_and_env_can_set_values_back_to_the_default() {
    let fixtures = workspace();

    let plain = add(&fixtures, &["add", "plain"], &[]);
    assert!(plain.contains("Priority: High"), "{plain}");
    assert!(!plain.contains("Reporter:"), "{plain}");

    let cli = add(&fixtures, &["--config", "auto.set_reporter=true", "--config", "default.priority=Medium", "add", "cli"], &[]);
    assert!(cli.contains("Priority: Medium"), "{cli}");
    assert!(cli.contains("Reporter: tester"), "{cli}");

    let env = add(&fixtures, &["add", "env"], &[("LOTAR_DEFAULT_PRIORITY", "Medium"), ("LOTAR_AUTO_SET_REPORTER", "true")]);
    assert!(env.contains("Priority: Medium"), "{env}");
    assert!(env.contains("Reporter: tester"), "{env}");

    common::lotar_cmd()
        .unwrap()
        .current_dir(fixtures.get_temp_path())
        .env("LOTAR_AUTO_SET_REPORTER", "true")
        .args(["config", "show", "--explain"])
        .assert()
        .success()
        .stdout(predicate::str::contains("set_reporter: true # (env)"));
}

#[test]
fn home_config_can_set_values_back_to_the_default() {
    let fixtures = workspace();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(".lotar"), "default:\n  priority: Medium\n").unwrap();
    let out = add(&fixtures, &["add", "home"], &[("HOME", home.path().to_str().unwrap()), ("LOTAR_IGNORE_HOME_CONFIG", "0")]);
    assert!(out.contains("Priority: Medium"), "{out}");
}

/// A config file that exists but does not parse must not make REST/MCP
/// writes validate against built-in defaults (DEV-265 finding 2).
#[test]
fn broken_config_fails_writes_closed() {
    use common::env_mutex::EnvVarGuard;
    use lotar::api_server::{ApiServer, HttpRequest};
    use serde_json::json;

    let fixtures = TestFixtures::new();
    let tasks = fixtures.tasks_root.clone();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: ENV\nissue:\n  states: [Open, Closed]\n").unwrap();
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks.to_string_lossy());
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let post = |api: &ApiServer, path: &str, body: serde_json::Value| {
        api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: path.into(),
            query: Default::default(),
            headers: Default::default(),
            body: serde_json::to_vec(&body).unwrap(),
        })
    };
    let created = post(&api, "/api/tasks/add", json!({"title": "t", "project": "ENV"}));
    assert_eq!(created.status, 201, "{}", String::from_utf8_lossy(&created.body));

    std::fs::write(tasks.join("config.yml"), "default:\n  project: ENV\nissue:\n  states: [Open, Closed\n").unwrap();
    let updated = post(&api, "/api/tasks/update", json!({"id": "ENV-1", "status": "Done"}));
    assert_ne!(updated.status, 200, "{}", String::from_utf8_lossy(&updated.body));
    let stored = std::fs::read_to_string(tasks.join("ENV").join("1.yml")).unwrap();
    assert!(stored.contains("status: Open"), "{stored}");
    let created = post(&api, "/api/tasks/add", json!({"title": "u", "project": "ENV", "status": "Done"}));
    assert_ne!(created.status, 201);
}

/// DEV-905: `agent.worktree` merges key by key. A home section keeps the
/// repository's keys it doesn't set, and a key it sets back to the default
/// still wins.
#[test]
fn home_agent_worktree_section_merges_key_by_key() {
    let fixtures = TestFixtures::new();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        "default:\n  project: ENV\nagent:\n  worktree:\n    enabled: true\n    build_root: /tmp/lotar-builds\n    cleanup_ignored_files: false\n",
    )
    .unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(".lotar"), "agent:\n  worktree:\n    max_parallel_jobs: 2\n    cleanup_ignored_files: true\n").unwrap();
    let output = common::lotar_cmd()
        .unwrap()
        .current_dir(fixtures.get_temp_path())
        .env("HOME", home.path())
        .env("LOTAR_IGNORE_HOME_CONFIG", "0")
        .args(["config", "show", "--format", "json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let worktree = &json["config"]["agent_worktree"];
    assert_eq!(worktree["build_root"], "/tmp/lotar-builds", "{json}");
    assert_eq!(worktree["enabled"], true, "{json}");
    assert_eq!(worktree["max_parallel_jobs"], 2, "{json}");
    assert_eq!(worktree["cleanup_ignored_files"], true, "{json}");
    assert_eq!(json["sources"]["agent.worktree.build_root"], "global", "{json}");
}

/// DEV-1303: a broken instance config fails `add` like a broken own config.
#[test]
fn a_broken_instance_config_fails_add_without_writing() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let hub = root.join("hub/.tasks");
    let app = root.join("app/.tasks");
    std::fs::create_dir_all(&hub).unwrap();
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(hub.join("config.yml"), "default:\n  tags: [shared\n").unwrap();
    std::fs::write(app.join("config.yml"), "instance: ../hub\ndefault:\n  project: APP\n").unwrap();
    common::lotar_cmd()
        .unwrap()
        .current_dir(root.join("app"))
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_INSTANCE_DIR")
        .args(["add", "t"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Invalid instance config"));
    assert!(!app.join("APP").exists(), "no ticket written");
    let output = common::lotar_cmd()
        .unwrap()
        .current_dir(root.join("app"))
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_INSTANCE_DIR")
        .args(["config", "validate"])
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success(), "validate fails too\n{text}");
    let named = hub.canonicalize().unwrap().join("config.yml");
    let message = text.lines().find(|line| line.contains("Invalid instance config: Invalid config YAML at line ")).expect(&text);
    assert_eq!(message.matches(&named.display().to_string()).count(), 1, "names the file once\n{text}");
    assert!(!text.contains("No errors in"), "{text}");
}

/// DEV-1303: a broken instance config fails a comment before it writes.
#[test]
fn a_broken_instance_config_fails_a_comment_without_writing() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let hub = root.join("hub/.tasks");
    let app = root.join("app/.tasks");
    std::fs::create_dir_all(&hub).unwrap();
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(hub.join("config.yml"), "default:\n  tags: [shared]\n").unwrap();
    std::fs::write(app.join("config.yml"), "instance: ../hub\ndefault:\n  project: APP\n").unwrap();
    let lotar = || {
        let mut cmd = common::lotar_cmd().unwrap();
        cmd.current_dir(root.join("app")).env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_INSTANCE_DIR");
        cmd
    };
    lotar().args(["add", "t"]).assert().success();
    let ticket = app.join("APP/1.yml");
    let before = std::fs::read_to_string(&ticket).unwrap();
    std::fs::write(hub.join("config.yml"), "agent: [broken\n").unwrap();
    lotar().args(["comment", "APP-1", "scratch comment"]).assert().failure().stderr(predicate::str::contains("Invalid instance config"));
    assert_eq!(std::fs::read_to_string(&ticket).unwrap(), before, "the ticket stays unchanged");
}

/// DEV-1309: a broken instance config fails archive and restore before they
/// write: the ticket keeps its bytes and its path.
#[test]
fn a_broken_instance_config_fails_archive_and_restore_without_writing() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let hub = root.join("hub/.tasks");
    let app = root.join("app/.tasks");
    std::fs::create_dir_all(&hub).unwrap();
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(hub.join("config.yml"), "default:\n  tags: [shared]\n").unwrap();
    std::fs::write(app.join("config.yml"), "instance: ../hub\ndefault:\n  project: APP\n").unwrap();
    let lotar = || {
        let mut cmd = common::lotar_cmd().unwrap();
        cmd.current_dir(root.join("app")).env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_INSTANCE_DIR");
        cmd
    };
    lotar().args(["add", "archived"]).assert().success();
    lotar().args(["add", "deleted"]).assert().success();
    lotar().args(["task", "delete", "APP-2", "--yes"]).assert().success();
    let ticket = app.join("APP/1.yml");
    let tombstone = app.join("APP/2.yml");
    let archived = std::fs::read(&ticket).unwrap();
    let deleted = std::fs::read(&tombstone).unwrap();
    std::fs::write(hub.join("config.yml"), "agent: [broken\n").unwrap();

    lotar().args(["task", "archive", "APP-1"]).assert().failure().stderr(predicate::str::contains("Invalid instance config"));
    assert_eq!(std::fs::read(&ticket).unwrap(), archived, "the archived ticket keeps its bytes");
    assert!(!app.join("APP/@archive").exists(), "the ticket stays in place");

    lotar().args(["task", "restore", "APP-2"]).assert().failure().stderr(predicate::str::contains("Invalid instance config"));
    assert_eq!(std::fs::read(&tombstone).unwrap(), deleted, "the tombstone keeps its bytes");
}
