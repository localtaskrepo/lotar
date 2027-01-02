//! DEV-2580: names people choose ignore letter case, also of non-English
//! letters, in sprint reports, the offered custom fields, field filters,
//! scan words and project names.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use lotar::services::config_service::ConfigService;
use lotar::workspace::{TasksDirectoryResolver, TasksDirectorySource};
use serde_json::Value;
use std::fs;
use tempfile::TempDir;

/// Project AB with one ticket per entry (its status and further lines), all in sprint 1.
fn workspace(config: &str, tickets: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("AB")).unwrap();
    fs::create_dir_all(tasks_dir.join("@sprints")).unwrap();
    fs::write(tasks_dir.join("config.yml"), format!("default.project: AB\nissue.states: [Todo, Örs, Zu, Done]\n{config}")).unwrap();
    let mut members = String::new();
    for (index, (status, extra)) in tickets.iter().enumerate() {
        let id = index + 1;
        let ticket = format!("title: T{id}\nstatus: {status}\npriority: Medium\ntype: Feature\ncreated: 2026-06-01T00:00:00Z\n{extra}");
        fs::write(tasks_dir.join(format!("AB/{id}.yml")), ticket).unwrap();
        members.push_str(&format!("  - id: AB-{id}\n"));
    }
    let sprint = format!(
        "plan:\n  label: S1\n  starts_at: 2026-06-01T00:00:00Z\n  ends_at: 2026-06-05T00:00:00Z\nactual:\n  started_at: 2026-06-01T00:00:00Z\ntasks:\n{members}"
    );
    fs::write(tasks_dir.join("@sprints/1.yml"), sprint).unwrap();
    tmp
}

fn cli(tmp: &TempDir, args: &[&str]) -> String {
    let (ok, text) = silent_in(tmp.path()).text(args);
    assert!(ok, "{args:?}: {text}");
    text
}

fn json(tmp: &TempDir, args: &[&str]) -> Value {
    let text = cli(tmp, &[args, &["--format", "json"]].concat());
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{args:?}: {error}: {text}"))
}

/// The value of the first `key` anywhere in `value`.
fn find<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map.get(key).or_else(|| map.values().find_map(|inner| find(inner, key))),
        Value::Array(items) => items.iter().find_map(|inner| find(inner, key)),
        _ => None,
    }
}

#[test]
fn sprint_reports_count_a_status_once() {
    let tmp = workspace("", &[("Örs", ""), ("örs", ""), ("Todo", "")]);
    for command in ["review", "summary"] {
        let text = cli(&tmp, &["sprint", command, "1"]);
        assert!(text.contains("Örs: 2"), "{command}: {text}");
        assert!(!text.contains("örs: "), "{command}: {text}");
    }
    // The summary's JSON has no list of statuses.
    for command in ["review", "stats"] {
        let report = json(&tmp, &["sprint", command, "1"]);
        let breakdown = find(&report, "status_breakdown").and_then(Value::as_array).unwrap_or_else(|| panic!("{command}: {report}"));
        let counts: Vec<_> = breakdown.iter().map(|row| (row["status"].as_str().unwrap(), row["count"].as_u64().unwrap())).collect();
        assert_eq!(counts, [("Todo", 1), ("Örs", 2)], "{command}");
    }
}

#[test]
fn remaining_sprint_tasks_sort_by_status_without_letter_case() {
    let tmp = workspace("", &[("örs", ""), ("Örs", ""), ("örs", ""), ("zu", ""), ("Todo", "")]);
    let report = json(&tmp, &["sprint", "review", "1"]);
    let remaining = find(&report, "remaining_tasks").and_then(Value::as_array).unwrap_or_else(|| panic!("{report}"));
    let ids: Vec<_> = remaining.iter().map(|task| task["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["AB-5", "AB-4", "AB-1", "AB-2", "AB-3"]);
}

fn offered(tmp: &TempDir) -> Vec<String> {
    let resolver = TasksDirectoryResolver { path: tmp.path().join(".tasks"), source: TasksDirectorySource::CurrentDirectory };
    let show = ConfigService::show(&resolver, Some("AB")).unwrap();
    show["custom_fields_offered"].as_array().unwrap().iter().map(|name| name.as_str().unwrap().to_string()).collect()
}

#[test]
fn a_custom_field_is_offered_once() {
    let used = [("Todo", "custom_fields:\n  übung: a\n"), ("Todo", "custom_fields:\n  übung: b\n")];
    assert_eq!(offered(&workspace("custom.fields: [Übung]\n", &used)), ["Übung"]);
    assert_eq!(offered(&workspace("custom.fields: [Übung, übung]\n", &used)), ["Übung"]);
    assert_eq!(offered(&workspace("custom.fields: [Übung, übung]\nui.custom_fields_from: config\n", &used)), ["Übung"]);
}

#[test]
fn spellings_of_a_custom_field_share_one_filter() {
    let used = [("Todo", "custom_fields:\n  Übung: a\n"), ("Todo", "custom_fields:\n  übung: b\n"), ("Todo", "custom_fields:\n  Übung: c\n")];
    let tmp = workspace("custom.fields: [Übung]\n", &used);
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().join(".tasks").to_str().unwrap());
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&lotar::api_server::HttpRequest {
        method: "GET".to_string(),
        path: "/api/tasks/list".to_string(),
        query: [("Übung".to_string(), "a".to_string()), ("übung".to_string(), "b".to_string())].into_iter().collect(),
        headers: Default::default(),
        body: Vec::new(),
    });
    let text = String::from_utf8(response.body).unwrap();
    assert!(text.contains("\"AB-1\"") && text.contains("\"AB-2\"") && !text.contains("\"AB-3\""), "{text}");
    let text = cli(&tmp, &["show", "AB-2", "--fields", "ÜBUNG"]);
    assert!(text.contains('b'), "{text}");
}

#[test]
fn an_issue_type_word_in_prose_is_no_finding() {
    let tmp = workspace("issue.types: [Feature, Übung]\n", &[]);
    fs::write(tmp.path().join("a.rs"), "// übung macht den Meister\n// Übung: schreiben\n").unwrap();
    let text = cli(&tmp, &["scan", "--dry-run", "."]);
    assert!(text.contains("schreiben") && !text.contains("Meister"), "{text}");
}

#[test]
fn a_project_name_is_taken_in_any_letter_case() {
    let tmp = workspace("", &[]);
    fs::write(tmp.path().join(".tasks/AB/config.yml"), "project.name: Übung\n").unwrap();
    let resolver = TasksDirectoryResolver { path: tmp.path().join(".tasks"), source: TasksDirectorySource::CurrentDirectory };
    let error = ConfigService::create_project(&resolver, "übung", Some("XY"), None).unwrap_err().to_string();
    assert!(error.contains("already exists"), "{error}");
}
