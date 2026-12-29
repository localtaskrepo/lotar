//! DEV-2214: `POST /api/config/set` takes a list setting as a JSON list, so an
//! entry may contain a comma, and a list gives the same result as comma text.

use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

const GLOBAL: &str = "\
default:
  tags: [ui, api]
issue:
  states: [Todo, Doing, Done]
  types: [Feature, Bug]
  priorities: [Low, High]
  tags: [ui, api]
custom:
  fields: [area, team]
scan:
  signal_words: [TODO, FIXME]
  ticket_patterns: ['ABC-[0-9]+', 'X-[0-9]+']
";

fn workspace(global: &str, project: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("APP")).unwrap();
    fs::write(tmp.path().join("config.yml"), global).unwrap();
    fs::write(tmp.path().join("APP/config.yml"), format!("project:\n  name: App\n{project}")).unwrap();
    tmp
}

fn set(body: Value) {
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&HttpRequest {
        method: "POST".into(),
        path: "/api/config/set".into(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: serde_json::to_vec(&body).unwrap(),
    });
    assert_eq!(response.status, 200, "{body}: {}", String::from_utf8_lossy(&response.body));
}

fn yaml(path: &Path) -> serde_yaml_ng::Value {
    serde_yaml_ng::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn strings(value: &serde_yaml_ng::Value) -> Vec<&str> {
    value.as_sequence().unwrap().iter().map(|entry| entry.as_str().unwrap()).collect()
}

#[test]
fn a_member_with_a_comma_survives_another_member_being_added() {
    let members = "members: ['Doe, Jane', bob]\n";
    for (scope, file) in [(json!({"global": true}), "config.yml"), (json!({"project": "APP"}), "APP/config.yml")] {
        let tmp = workspace(members, members);
        let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().to_str().unwrap());
        let mut body = scope;
        body["values"] = json!({"members": ["Doe, Jane", "bob", "carl"]});
        set(body);
        assert_eq!(strings(&yaml(&tmp.path().join(file))["members"]), ["Doe, Jane", "bob", "carl"], "{file}");
    }
}

/// A project value equal to the global one is stored (DEV-2328), the same in either form.
#[test]
fn a_project_list_equal_to_the_global_one_is_stored_as_list_and_as_text() {
    let cases = [
        ("default", "tags", "default_tags", vec!["ui", "api"]),
        ("issue", "states", "issue_states", vec!["Todo", "Doing", "Done"]),
        ("issue", "types", "issue_types", vec!["Feature", "Bug"]),
        ("issue", "priorities", "issue_priorities", vec!["Low", "High"]),
        ("issue", "tags", "tags", vec!["ui", "api"]),
        ("custom", "fields", "custom_fields", vec!["area", "team"]),
        ("scan", "signal_words", "scan_signal_words", vec!["TODO", "FIXME"]),
        ("scan", "ticket_patterns", "scan_ticket_patterns", vec!["ABC-[0-9]+", "X-[0-9]+"]),
    ];
    for (section, key, field, entries) in cases {
        for value in [json!(entries), json!(entries.join(","))] {
            let tmp = workspace(GLOBAL, "");
            let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().to_str().unwrap());
            set(json!({"project": "APP", "values": {field: value}}));
            assert_eq!(strings(&yaml(&tmp.path().join("APP/config.yml"))[section][key]), entries, "{field}: {value}");
        }
    }
}

#[test]
fn a_project_list_that_differs_only_in_where_a_comma_falls_is_stored() {
    let tmp = workspace("default:\n  tags: ['a,b', c]\n", "");
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().to_str().unwrap());
    set(json!({"project": "APP", "values": {"default_tags": ["a", "b,c"]}}));
    assert_eq!(strings(&yaml(&tmp.path().join("APP/config.yml"))["default"]["tags"]), ["a", "b,c"]);
}

/// `[]` stays an explicit "none", also when the global list is empty too.
#[test]
fn an_explicit_empty_project_list_is_stored() {
    let tmp = workspace("issue:\n  tags: []\ncustom:\n  fields: []\n", "");
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().to_str().unwrap());
    set(json!({"project": "APP", "values": {"tags": "[]", "custom_fields": "[]"}}));
    let saved = yaml(&tmp.path().join("APP/config.yml"));
    assert!(strings(&saved["issue"]["tags"]).is_empty(), "{saved:?}");
    assert!(strings(&saved["custom"]["fields"]).is_empty(), "{saved:?}");
}

/// The length limit counts the entry, not the quotes and brackets of the list.
#[test]
fn an_entry_of_the_maximum_length_is_accepted_in_a_list() {
    let tmp = workspace("", "");
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().to_str().unwrap());
    let (tag, member) = ("t".repeat(50), "m".repeat(100));
    set(json!({"global": true, "values": {"default_tags": [tag], "members": [member]}}));
    let saved = yaml(&tmp.path().join("config.yml"));
    assert_eq!(strings(&saved["default"]["tags"]), [tag]);
    assert_eq!(strings(&saved["members"]), [member]);
}
