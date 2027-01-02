//! DEV-2462: a list value that starts with `[` or `{` and isn't a readable
//! list is refused, not split at its commas into names such as `[Todo`.

use crate::common::cli::{Run, lotar_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::process::Output;
use tempfile::TempDir;

/// Every list of names, as `config set` spells it and as errors name it.
const NAME_LISTS: &[(&str, &str)] = &[
    ("issue.states", "issue_states"),
    ("issue.done_states", "issue_done_states"),
    ("issue.waiting_states", "issue_waiting_states"),
    ("issue.blocked_states", "issue_blocked_states"),
    ("issue.work_states", "issue_work_states"),
    ("issue.review_states", "issue_review_states"),
    ("issue.merging_states", "issue_merging_states"),
    ("issue.wont_do_states", "issue_wont_do_states"),
    ("issue.types", "issue_types"),
    ("issue.bug_types", "issue_bug_types"),
    ("review.states", "review_states"),
    ("issue.priorities", "issue_priorities"),
    ("issue.tags", "tags"),
    ("default.tags", "default_tags"),
    ("members", "members"),
    ("custom.fields", "custom_fields"),
    ("scan.signal_words", "scan_signal_words"),
];

const UNREADABLE: &[&str] = &["[Todo, Done", "[\"ok\"", "{a: b}", " {Todo"];

const CONFIG: &str = "default:\n  project: DEMO\nissue:\n  tags: [kept]\n";

fn workspace(config: &str) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let project = tmp.path().join(".tasks/DEMO");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("1.yml"), "title: T\nstatus: Todo\npriority: Medium\ntype: Feature\n").unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), config).unwrap();
    tmp
}

fn run(tmp: &TempDir, env: &[(&str, &str)], args: &[&str]) -> Output {
    lotar_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_TEST_SILENT").envs(env.iter().copied()).output_of(args)
}

fn config(tmp: &TempDir) -> String {
    fs::read_to_string(tmp.path().join(".tasks/config.yml")).unwrap()
}

fn assert_refused(out: &Output, field: &str) {
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{field}: {out:?}");
    assert!(text.contains(&format!("{field} must be a list such as [a, b] or a, b")), "{field}: {text}");
}

#[test]
fn config_set_refuses_an_unreadable_list_and_saves_nothing() {
    let tmp = workspace(CONFIG);
    for (key, field) in NAME_LISTS {
        assert_refused(&run(&tmp, &[], &["config", "set", key, "[Todo, Done", "--global"]), field);
    }
    for value in UNREADABLE {
        assert_refused(&run(&tmp, &[], &["config", "set", "issue.states", value, "--global"]), "issue_states");
        assert_refused(&run(&tmp, &[], &["config", "set", "issue.tags", value, "--project=DEMO"]), "tags");
    }
    assert_eq!(config(&tmp), CONFIG);
    assert!(!tmp.path().join(".tasks/DEMO/config.yml").exists());
}

#[test]
fn an_inline_override_with_an_unreadable_list_is_refused() {
    let tmp = workspace(CONFIG);
    for (key, field) in NAME_LISTS {
        let entry = format!("{key}={{a: b}}");
        assert_refused(&run(&tmp, &[], &["--config", &entry, "add", "x"]), field);
    }
    assert!(!tmp.path().join(".tasks/DEMO/2.yml").exists());
}

#[test]
fn a_variable_with_an_unreadable_list_is_ignored_with_a_warning() {
    let tmp = workspace(CONFIG);
    let args = ["--format", "json", "config", "show"];
    let shown = |out: &Output| serde_json::from_slice::<Value>(&out.stdout).unwrap();
    let expected = shown(&run(&tmp, &[], &args));
    for (variable, field) in [("LOTAR_ISSUE_TAGS", "tags"), ("LOTAR_ISSUE_STATES", "issue_states"), ("LOTAR_SCAN_SIGNAL_WORDS", "scan_signal_words")] {
        for value in UNREADABLE {
            let out = run(&tmp, &[(variable, value)], &args);
            let text = String::from_utf8_lossy(&out.stderr);
            let warnings: Vec<&str> = text.lines().filter(|line| line.contains(variable)).collect();
            assert_eq!(warnings.len(), 1, "{variable}={value}: {text}");
            assert!(warnings[0].contains("is ignored") && warnings[0].contains(&format!("{field} must be a list")), "{text}");
            assert_eq!(shown(&out), expected, "{variable}={value}: the config file decides");
        }
    }
}

#[test]
fn rest_and_mcp_refuse_an_unreadable_list() {
    let tmp = workspace(CONFIG);
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tmp.path().join(".tasks").to_string_lossy());
    let arguments = json!({"values": {"issue_states": "[Todo, Done"}, "global": true});

    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".into(),
        path: "/api/config/set".into(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(&arguments).unwrap(),
    });
    let body = String::from_utf8_lossy(&response.body);
    assert_eq!(response.status, 400, "{body}");
    assert!(body.contains("issue_states must be a list"), "{body}");

    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "config_set", "arguments": arguments}});
    let response: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line.to_string())).unwrap();
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert!(response.to_string().contains("issue_states must be a list"), "{response}");
    assert_eq!(config(&tmp), CONFIG);
}

#[test]
fn readable_lists_patterns_and_stored_names_work_as_before() {
    let tmp = workspace(CONFIG);
    let stored = |key: &str, value: &str| {
        let out = run(&tmp, &[], &["config", "set", key, value, "--global"]);
        assert!(out.status.success(), "{key}={value}: {out:?}");
        let yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(&config(&tmp)).unwrap();
        let (section, name) = key.split_once('.').unwrap();
        serde_json::to_value(&yaml[section][name]).unwrap()
    };
    for value in ["ui, api", "[ui, api]", "[\"ui\",\"api\"]", "- ui\n- api"] {
        stored("issue.tags", "other");
        assert_eq!(stored("issue.tags", value), json!(["ui", "api"]), "{value}");
    }
    for value in ["[]", ""] {
        stored("issue.tags", "other");
        assert!(stored("issue.tags", value).as_array().is_none_or(Vec::is_empty), "{value:?}");
    }
    // A pattern may start with a bracket; comma text is still split.
    assert_eq!(stored("scan.ticket_patterns", r"[A-Z]+-\d+"), json!([r"[A-Z]+-\d+"]));
    assert_eq!(stored("scan.ticket_patterns", r"[A-Z]+-\d+, X-\d+"), json!([r"[A-Z]+-\d+", r"X-\d+"]));

    // A config file that already holds such a name still loads and can be changed.
    let tmp = workspace("default:\n  project: DEMO\nissue:\n  tags: ['[\"ok\"', ui]\n");
    let out = run(&tmp, &[], &["add", "x", "--tag", "[\"ok\""]);
    assert!(out.status.success(), "{out:?}");
    let out = run(&tmp, &[], &["config", "set", "issue.tags", "ok, ui", "--global"]);
    assert!(out.status.success(), "{out:?}");
}
