//! DEV-2184: `lotar stats` and `GET /api/insights` count a tag or custom field value
//! once, whatever its letter case in the ticket files, also for non-English letters.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::Value;
use std::path::Path;

fn write(root: &Path, file: &str, content: &str) {
    let path = root.join(".tasks").join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// A ticket with `fields` as YAML lines; a higher number was changed later.
fn ticket(root: &Path, id: &str, fields: &str) {
    let number: u32 = id.split('/').next_back().unwrap().parse().unwrap();
    let dates = format!("created: 2026-01-01T00:00:00Z\nmodified: 2026-01-{number:02}T00:00:00Z\n");
    write(root, &format!("{id}.yml"), &format!("title: T\neffort: 1h\n{dates}{fields}"));
}

/// `(name, count)` of each row, in the order printed.
fn rows(root: &Path, args: &[&str], name: &str, count: &str) -> Vec<(String, u64)> {
    let out = silent_in(root).json_ok(&[&["--format", "json", "stats"], args].concat());
    let items = out["items"].as_array().unwrap();
    items.iter().map(|item| (item[name].as_str().unwrap().to_string(), item[count].as_u64().unwrap())).collect()
}

fn owned(expected: &[(&str, u64)]) -> Vec<(String, u64)> {
    expected.iter().map(|(key, count)| (key.to_string(), *count)).collect()
}

fn assert_tags(root: &Path, scope: &[&str], expected: &[(&str, u64)]) {
    let expected = owned(expected);
    assert_eq!(rows(root, &[&["tags"], scope].concat(), "tag", "count"), expected, "tags");
    assert_eq!(rows(root, &[&["distribution", "--field", "tag"], scope].concat(), "key", "count"), expected, "distribution");
    assert_eq!(rows(root, &[&["effort", "--by", "tag"], scope].concat(), "key", "tasks"), expected, "effort");
}

/// `component` is declared in `custom.fields`.
fn assert_field(root: &Path, field: &str, expected: &[(&str, u64)]) {
    let expected = owned(expected);
    assert_eq!(rows(root, &["custom-field", "--field", field], "value", "count"), expected, "custom-field");
    assert_eq!(rows(root, &["effort", "--by", field], "key", "tasks"), expected, "effort");
    assert_eq!(rows(root, &["effort", "--by", &format!("field:{field}")], "key", "tasks"), expected, "effort field:");
}

fn open_tasks(root: &Path) -> Vec<Value> {
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &root.join(".tasks").to_string_lossy());
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let query = [("period", "all"), ("tz", "UTC")].map(|(key, value)| (key.to_string(), value.to_string())).into();
    let answer =
        api.handle_request(&HttpRequest { method: "GET".into(), path: "/api/insights".into(), query, headers: std::collections::HashMap::new(), body: vec![] });
    let answer: Value = serde_json::from_slice(&answer.body).unwrap();
    answer["data"]["open"].as_array().unwrap().clone()
}

#[test]
fn a_configured_tag_counts_once_per_ticket_in_the_configured_spelling() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: TEST\nissue:\n  tags: [Infra, '*']\n");
    ticket(root, "TEST/1", "tags: [infra, INFRA, ui]\n");
    ticket(root, "TEST/2", "tags: [Infra]\n");
    ticket(root, "TEST/3", "tags: [INFRA, UI]\n");
    let files = || [1, 2, 3].map(|n| std::fs::read_to_string(root.join(format!(".tasks/TEST/{n}.yml"))).unwrap());
    let before = files();

    assert_tags(root, &[], &[("Infra", 3), ("UI", 2)]);
    let tags: Vec<Value> = open_tasks(root).iter().map(|row| row["tags"].clone()).collect();
    assert_eq!(tags, [serde_json::json!(["Infra", "UI"]), serde_json::json!(["Infra"]), serde_json::json!(["Infra", "UI"])]);
    assert_eq!(files(), before);
}

#[test]
fn the_first_project_that_lists_a_tag_gives_the_spelling() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: AAA\n");
    write(root, "AAA/config.yml", "issue:\n  tags: [Infra]\n");
    write(root, "BBB/config.yml", "issue:\n  tags: [INFRA]\n");
    ticket(root, "AAA/1", "tags: [infra]\n");
    ticket(root, "BBB/2", "tags: [infra]\n");

    assert_tags(root, &["--project", "BBB"], &[("INFRA", 1)]);
    assert_tags(root, &["--global"], &[("Infra", 2)]);
}

#[test]
fn a_custom_field_value_counts_once_per_ticket_in_the_spelling_changed_last() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: TEST\ncustom:\n  fields: [component]\n");
    ticket(root, "TEST/1", "custom_fields:\n  component: [ui, UI, api]\n");
    ticket(root, "TEST/2", "custom_fields:\n  component: ui\n");
    ticket(root, "TEST/3", "custom_fields:\n  component: Ui\n");

    assert_field(root, "component", &[("Ui", 3), ("api", 1)]);
}

#[test]
fn version_values_keep_their_spelling_and_order() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: TEST\ncustom:\n  fields: [{name: fixed, type: version}]\n");
    ticket(root, "TEST/1", "custom_fields:\n  fixed: 1.0.0-rc.1\n");
    ticket(root, "TEST/2", "custom_fields:\n  fixed: 1.0.0-RC.1\n");
    ticket(root, "TEST/3", "custom_fields:\n  fixed: [2.0.0, 2.0.0]\n");

    let listed = rows(root, &["custom-field", "--field", "fixed"], "value", "count");
    assert_eq!(listed.len(), 3, "{listed:?}");
    assert_eq!(listed[0], ("2.0.0".to_string(), 1));
    let mut effort = rows(root, &["effort", "--by", "fixed"], "key", "tasks");
    effort.sort();
    assert_eq!(effort, owned(&[("1.0.0-RC.1", 1), ("1.0.0-rc.1", 1), ("2.0.0", 1)]));
}

#[test]
fn non_english_letters_ignore_case_too() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: TEST\n");
    let all = |value: &str| format!("status: {value}\npriority: {value}\ntype: {value}\nassignee: {value}\nreporter: {value}\ntags: [{value}]\n");
    ticket(root, "TEST/1", &all("örs"));
    ticket(root, "TEST/2", &all("Örs"));

    for field in ["status", "priority", "type", "assignee", "reporter", "tag"] {
        assert_eq!(rows(root, &["distribution", "--field", field], "key", "count"), owned(&[("Örs", 2)]), "distribution {field}");
        assert_eq!(rows(root, &["effort", "--by", field], "key", "tasks"), owned(&[("Örs", 2)]), "effort {field}");
    }
    for row in open_tasks(root) {
        for field in ["status", "priority", "task_type", "assignee"] {
            assert_eq!(row[field], "Örs", "insights {field}");
        }
        assert_eq!(row["tags"], serde_json::json!(["Örs"]));
    }
}
