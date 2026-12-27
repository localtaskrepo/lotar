//! DEV-2007: a custom field change is recorded per field, with that field's
//! values only, and `lotar task timeline` prints every change on one line.

use crate::common::TestFixtures;
use crate::common::cli::{Run, lotar_in};
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// CD-1 has the custom fields foo, n and s.
fn workspace(automation: &str) -> TestFixtures {
    let fixtures = TestFixtures::new();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: CD\n").unwrap();
    if !automation.is_empty() {
        std::fs::write(fixtures.tasks_root.join("automation.yml"), automation).unwrap();
    }
    lotar_in(fixtures.get_temp_path()).succeeds(&["add", "One", "--field", "foo=qux", "--field", "n=3", "--field", "s=two words"]);
    fixtures
}

fn task_file(fixtures: &TestFixtures) -> PathBuf {
    fixtures.tasks_root.join("CD/1.yml")
}

/// The changes of the newest history entry, as `[field, old, new]`.
fn last_changes(file: &Path) -> Value {
    let task: Value = serde_yaml_ng::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let entry = task["history"].as_array().unwrap().last().unwrap().clone();
    entry["changes"].as_array().unwrap().iter().map(|change| json!([change["field"], change["old"], change["new"]])).collect()
}

/// The lines of the timeline without their time. Every line must start one
/// entry.
fn timeline(fixtures: &TestFixtures) -> Vec<String> {
    let text = lotar_in(fixtures.get_temp_path()).stdout_ok(&["task", "timeline", "1"]);
    text.trim_end().lines().map(|line| line.split_once("Z  ").unwrap_or_else(|| panic!("not an entry of its own: {line:?} in\n{text}")).1.to_string()).collect()
}

#[test]
fn an_edit_records_only_the_fields_it_changes() {
    let fixtures = workspace("");
    let dir = fixtures.get_temp_path();
    let file = task_file(&fixtures);
    for (edit, recorded, shown) in [
        ("foo=zzz", json!([["field:foo", "qux", "zzz"]]), ": foo qux → zzz"),
        ("extra=first", json!([["field:extra", null, "first"]]), ": extra → first"),
        ("n=", json!([["field:n", "3", null]]), ": n 3 → (cleared)"),
        ("s=a\n\nb", json!([["field:s", "two words", "a\n\nb"]]), ": s two words → a b"),
    ] {
        lotar_in(dir).succeeds(&["task", "edit", "1", "--field", edit]);
        assert_eq!(last_changes(&file), recorded, "{edit}");
        let lines = timeline(&fixtures);
        assert!(lines.last().unwrap().ends_with(shown), "{edit}: {lines:?}");
    }
}

#[test]
fn rest_records_lists_and_a_changed_type() {
    let fixtures = workspace("");
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_str().unwrap());
    let body = json!({"id": "CD-1", "custom_fields": {"foo": ["a", "b"], "n": 3, "s": "two words"}});
    let request = HttpRequest {
        method: "POST".into(),
        path: "/api/tasks/update".into(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(&body).unwrap(),
    };
    let answer = api.handle_request(&request);
    assert_eq!(answer.status, 200);
    // A value whose text stays the same shows its type.
    assert_eq!(last_changes(&task_file(&fixtures)), json!([["field:foo", "qux", "[\"a\",\"b\"]"], ["field:n", "\"3\"", "3"]]));
    assert!(timeline(&fixtures).last().unwrap().ends_with(r#": foo qux → ["a","b"]; n "3" → 3"#));
}

#[test]
fn a_rule_records_the_field_it_sets() {
    let rules = "automation:\n  rules:\n    - name: R\n      when: { changes: { foo: { from: qux, to: go } } }\n      on: { updated: { set: { custom_fields: { n: '4' } } } }\n";
    let fixtures = workspace(rules);
    lotar_in(fixtures.get_temp_path()).succeeds(&["task", "edit", "1", "--field", "foo=go"]);
    assert_eq!(last_changes(&task_file(&fixtures)), json!([["field:n", "3", "4"]]));
}

#[test]
fn an_older_entry_stays_as_written_and_prints_on_one_line() {
    let fixtures = workspace("");
    let file = task_file(&fixtures);
    let older = "history:\n- at: 2026-01-02T03:04:05Z\n  actor: ana\n  changes:\n  - field: custom_fields\n    old: |\n      foo: baz\n      n: '3'\n    new: |\n      foo: baz\n      n: '3'\n      s: two words\n";
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("history:"), "{text}");
    std::fs::write(&file, format!("{}\n{older}", text.trim_end())).unwrap();
    assert_eq!(timeline(&fixtures), ["change   ana: custom_fields foo: baz n: '3' → foo: baz n: '3' s: two words"]);

    lotar_in(fixtures.get_temp_path()).succeeds(&["task", "edit", "1", "--field", "foo=zzz"]);
    let task: Value = serde_yaml_ng::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(task["history"][0]["changes"], json!([{"field": "custom_fields", "old": "foo: baz\nn: '3'\n", "new": "foo: baz\nn: '3'\ns: two words\n"}]));
    assert_eq!(last_changes(&file), json!([["field:foo", "qux", "zzz"]]));
}
