//! DEV-2172: every length `sprint create`, `sprint update` and the config
//! defaults accept is also read back, so the sprint has an end everywhere.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::Value;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

/// Accepted lengths, and the end each gives a sprint from 2026-06-01.
const LENGTHS: &[(&str, &str)] = &[
    ("2weeks", "2026-06-15"),
    ("1week", "2026-06-08"),
    ("10days", "2026-06-11"),
    ("1day", "2026-06-02"),
    ("2 weeks", "2026-06-15"),
    ("2   Weeks", "2026-06-15"),
    ("2w", "2026-06-15"),
    ("10 d", "2026-06-11"),
];

fn workspace(defaults: &str) -> TempDir {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join(".tasks/@sprints")).unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), format!("default:\n  project: DEMO\n{defaults}")).unwrap();
    tmp
}

fn json(dir: &Path, args: &[&str]) -> Value {
    let mut lotar = silent_in(dir);
    lotar.env_remove("LOTAR_TASKS_DIR").env("TZ", "UTC");
    lotar.json_ok(&[&["--format", "json"], args].concat())
}

/// Sprint 1 has this end, is overdue and has no warning.
fn assert_ends(dir: &Path, end: &str, context: &str) {
    let shown = json(dir, &["sprint", "show", "1"]);
    let computed = shown["sprint"]["computed_end"].as_str().unwrap_or_default();
    assert!(computed.starts_with(end), "{context}: {shown}");
    assert_eq!(shown["sprint"]["status"], "overdue", "{context}: {shown}");
    assert!(!shown.to_string().contains("invalid duration"), "{context}: {shown}");
}

#[test]
fn accepted_lengths_give_created_updated_and_default_sprints_an_end() {
    let create = ["sprint", "create", "--label", "x", "--starts-at", "2026-06-01"];
    for (length, end) in LENGTHS {
        let tmp = workspace("");
        let answer = json(tmp.path(), &[&create[..], &["--length", length]].concat());
        assert_eq!(answer["warnings"], serde_json::json!([]), "{length}: {answer}");
        assert_ends(tmp.path(), end, &format!("create {length}"));

        let tmp = workspace("");
        json(tmp.path(), &[&create[..], &["--length", "3w"]].concat());
        json(tmp.path(), &["sprint", "update", "1", "--length", length]);
        assert_ends(tmp.path(), end, &format!("update {length}"));

        let tmp = workspace(&format!("sprints:\n  defaults:\n    length: {length}\n"));
        json(tmp.path(), &create);
        assert_ends(tmp.path(), end, &format!("default {length}"));
    }
}

/// A file saved before, also with a length longer than `create` allows now.
#[test]
fn saved_lengths_give_the_calendar_burndown_and_rest_list_an_end() {
    for (length, end) in LENGTHS.iter().chain(&[("+2w", "2026-06-15"), ("3651d", "2036-05-30")]) {
        let tmp = workspace("");
        let file = tmp.path().join(".tasks/@sprints/1.yml");
        let text = format!("plan:\n  label: x\n  starts_at: 2026-06-01\n  length: {length}\nactual:\n  started_at: 2026-06-01\n");
        fs::write(&file, &text).unwrap();

        let calendar = json(tmp.path(), &["sprint", "calendar"]);
        assert!(calendar["sprints"][0]["end"].as_str().unwrap_or_default().starts_with(end), "{length}: {calendar}");

        let burndown = json(tmp.path(), &["sprint", "burndown", "1"]);
        assert!(burndown["series"].as_array().is_some_and(|series| !series.is_empty()), "{length}: {burndown}");

        let _tz = EnvVarGuard::set("TZ", "UTC");
        let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tmp.path().join(".tasks").to_string_lossy());
        let mut api = lotar::api_server::ApiServer::new();
        lotar::routes::initialize(&mut api);
        let resp = api.handle_request(&lotar::api_server::HttpRequest {
            method: "GET".to_string(),
            path: "/api/sprints/list".to_string(),
            query: Default::default(),
            headers: Default::default(),
            body: Vec::new(),
        });
        let list: Value = serde_json::from_slice(&resp.body).unwrap();
        let text_list = list.to_string();
        assert!(text_list.contains(&format!("\"computed_end\":\"{end}")), "{length}: {list}");
        assert!(!text_list.contains("invalid duration"), "{length}: {list}");
        assert_eq!(fs::read_to_string(&file).unwrap(), text, "{length}: reading changed the file");
    }
}

#[test]
fn unreadable_lengths_are_refused_on_create_and_update() {
    let tmp = workspace("");
    json(tmp.path(), &["sprint", "create", "--label", "x", "--starts-at", "2026-06-01", "--length", "2w"]);
    let file = tmp.path().join(".tasks/@sprints/1.yml");
    let saved = fs::read_to_string(&file).unwrap();
    for length in ["2 months", "2months", "0d", "0days", "soon"] {
        for args in [["sprint", "create", "--length", length].as_slice(), &["sprint", "update", "1", "--length", length]] {
            let (ok, out) = silent_in(tmp.path()).text(args);
            assert!(!ok && out.contains(length), "{args:?}: {out}");
        }
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), saved);
    assert!(!tmp.path().join(".tasks/@sprints/2.yml").exists());
}
