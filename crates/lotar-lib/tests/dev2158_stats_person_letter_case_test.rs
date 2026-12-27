//! DEV-2158: `lotar stats` and `GET /api/insights` count a person once, whatever
//! the letter case of the name in the ticket files.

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

/// A ticket assigned to, reported and commented by `person`; a higher number was changed later.
fn ticket(root: &Path, id: &str, person: &str) {
    let number: u32 = id.split('/').next_back().unwrap().parse().unwrap();
    write(
        root,
        &format!("{id}.yml"),
        &format!(
            "title: T\nstatus: Todo\npriority: Low\ntype: Bug\neffort: 1h\nassignee: '{person}'\nreporter: '{person}'\n\
             created: 2026-01-01T00:00:00Z\nmodified: 2026-01-{number:02}T00:00:00Z\n\
             comments:\n  - date: 2026-01-01T00:00:00Z\n    author: '{person}'\n    text: Hi\n"
        ),
    );
}

/// The groups as `(name, count)`, in the order printed.
fn groups(root: &Path, args: &[&str], name: &str, count: &str) -> Vec<(String, u64)> {
    let out = silent_in(root).json_ok(&[&["--format", "json", "stats"], args].concat());
    let items = out["items"].as_array().unwrap();
    items.iter().map(|item| (item[name].as_str().unwrap().to_string(), item[count].as_u64().unwrap())).collect()
}

/// Every command that counts people gives `expected`.
fn assert_people(root: &Path, scope: &[&str], expected: &[(&str, u64)]) {
    let expected: Vec<(String, u64)> = expected.iter().map(|(key, count)| (key.to_string(), *count)).collect();
    for field in ["assignee", "reporter"] {
        assert_eq!(groups(root, &[&["distribution", "--field", field], scope].concat(), "key", "count"), expected, "distribution {field}");
        assert_eq!(groups(root, &[&["effort", "--by", field], scope].concat(), "key", "tasks"), expected, "effort {field}");
    }
    assert_eq!(groups(root, &[&["comments-by-author"], scope].concat(), "author", "comments"), expected, "comments-by-author");
}

#[test]
fn a_member_counts_once_in_the_spelling_of_members() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: TEST\nmembers: [Bob]\n");
    for (id, person) in [("TEST/1", "bob"), ("TEST/2", "Bob"), ("TEST/3", "BOB"), ("TEST/4", "amy")] {
        ticket(root, id, person);
    }
    let files = || [1, 2, 3, 4].map(|n| std::fs::read_to_string(root.join(format!(".tasks/TEST/{n}.yml"))).unwrap());
    let before = files();

    assert_people(root, &[], &[("Bob", 3), ("amy", 1)]);
    assert_eq!(files(), before);
}

#[test]
fn someone_not_in_members_takes_the_spelling_of_the_ticket_changed_last() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: TEST\nmembers: [amy]\n");
    ticket(root, "TEST/1", "bob");
    ticket(root, "TEST/2", "Bob");
    ticket(root, "TEST/10", "BOB");

    assert_people(root, &[], &[("BOB", 3)]);
}

#[test]
fn the_first_project_that_lists_a_member_gives_the_spelling() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: AAA\n");
    write(root, "AAA/config.yml", "members: [Bob]\n");
    write(root, "BBB/config.yml", "members: [BOB]\n");
    ticket(root, "AAA/1", "bob");
    ticket(root, "BBB/2", "bob");

    assert_people(root, &["--project", "BBB"], &[("BOB", 1)]);
    assert_people(root, &["--global"], &[("Bob", 2)]);
}

#[test]
fn an_agent_stays_apart_from_a_person_of_that_name() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: TEST\nmembers: [fix]\nagents:\n  fix: claude\n");
    ticket(root, "TEST/1", "@fix");
    ticket(root, "TEST/2", "@fix");
    ticket(root, "TEST/3", "FIX");

    assert_people(root, &[], &[("@fix", 2), ("fix", 1)]);
}

#[test]
fn insights_names_a_person_once() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: TEST\nmembers: [Bob]\nagents:\n  fix: claude\n");
    for (id, person) in [("TEST/1", "bob"), ("TEST/2", "BOB"), ("TEST/3", "amy"), ("TEST/4", "AMY"), ("TEST/5", "@fix"), ("TEST/6", "fix")] {
        ticket(root, id, person);
    }
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &root.join(".tasks").to_string_lossy());
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let query = [("period", "all"), ("tz", "UTC")].map(|(key, value)| (key.to_string(), value.to_string())).into();
    let answer =
        api.handle_request(&HttpRequest { method: "GET".into(), path: "/api/insights".into(), query, headers: std::collections::HashMap::new(), body: vec![] });
    let answer: Value = serde_json::from_slice(&answer.body).unwrap();
    let mut people: Vec<&str> = answer["data"]["open"].as_array().unwrap().iter().map(|row| row["assignee"].as_str().unwrap()).collect();
    people.sort_unstable();
    assert_eq!(people, ["@fix", "AMY", "AMY", "Bob", "Bob", "fix"]);
}
