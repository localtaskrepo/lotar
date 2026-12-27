//! DEV-1970: a default sprint length or grace period that `config set` would
//! refuse is not saved on new sprints. The sprint is created without it and
//! one warning names the setting, the value and what is accepted.

use crate::common::cli::{Run, lotar_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::fs;
use std::process::Output;
use tempfile::TempDir;

const LENGTH: &str = "sprints.defaults.length";
const OVERDUE_AFTER: &str = "sprints.defaults.overdue_after";
const LENGTH_VAR: &str = "LOTAR_SPRINTS_DEFAULT_LENGTH";
const OVERDUE_AFTER_VAR: &str = "LOTAR_SPRINTS_DEFAULT_OVERDUE_AFTER";

/// A workspace whose config file has these keys under `sprints.defaults`.
fn workspace(defaults: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join(".tasks/DEMO")).unwrap();
    let mut config = "default:\n  project: DEMO\nsprints:\n  defaults:\n    capacity_points: 8\n".to_string();
    for (key, value) in defaults {
        config.push_str(&format!("    {key}: \"{value}\"\n"));
    }
    fs::write(tmp.path().join(".tasks/config.yml"), config).unwrap();
    tmp
}

fn run(tmp: &TempDir, env: &[(&str, &str)], args: &[&str]) -> Output {
    lotar_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_TEST_SILENT").envs(env.iter().copied()).output_of(args)
}

/// `sprint create` with these extra arguments, as its JSON answer and stderr.
fn create(tmp: &TempDir, env: &[(&str, &str)], extra: &[&str]) -> (Value, String) {
    let mut args = vec!["--format", "json", "sprint", "create", "--label", "x", "--starts-at", "2026-12-01"];
    args.extend(extra);
    let out = run(tmp, env, &args);
    assert!(out.status.success(), "{out:?}");
    (serde_json::from_slice(&out.stdout).unwrap(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// `plan` of sprint 1 as saved.
fn saved_plan(tmp: &TempDir) -> serde_yaml_ng::Value {
    let text = fs::read_to_string(tmp.path().join(".tasks/@sprints/1.yml")).unwrap();
    serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&text).unwrap()["plan"].clone()
}

fn assert_names(message: &str, setting: &str, value: &str, accepted: &str) {
    for part in [setting, &format!("'{value}'"), accepted] {
        assert!(message.contains(part), "`{part}` is missing: {message}");
    }
}

/// The bad defaults: config key, setting, variable, value, what is accepted.
const REFUSED: &[(&str, &str, &str, &str, &str)] = &[
    ("length", LENGTH, LENGTH_VAR, "0d", "14d or 2w"),
    ("length", LENGTH, LENGTH_VAR, "-1d", "14d or 2w"),
    ("length", LENGTH, LENGTH_VAR, "5x", "14d or 2w"),
    ("overdue_after", OVERDUE_AFTER, OVERDUE_AFTER_VAR, "-1d", "12h, 3d or 2w"),
    ("overdue_after", OVERDUE_AFTER, OVERDUE_AFTER_VAR, "5x", "12h, 3d or 2w"),
];

#[test]
fn a_refused_default_in_the_config_file_is_left_out_with_a_warning() {
    for (key, setting, _, value, accepted) in REFUSED {
        let tmp = workspace(&[(key, value)]);
        let (answer, _) = create(&tmp, &[], &[]);
        assert_eq!(answer["applied_defaults"], json!(["capacity_points"]), "{answer}");
        let warnings = answer["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1, "{answer}");
        assert_eq!(warnings[0]["code"], "default_not_applied");
        assert_names(warnings[0]["message"].as_str().unwrap(), setting, value, accepted);
        let plan = saved_plan(&tmp);
        assert!(plan.get(key).is_none(), "{plan:?}");
        assert_eq!(plan["capacity"]["points"], 8);
    }
}

#[test]
fn the_text_output_warns_also_with_sprint_notifications_off() {
    let tmp = workspace(&[("length", "-1d")]);
    let out = run(&tmp, &[("LOTAR_SPRINTS_NOTIFICATIONS_ENABLED", "false")], &["sprint", "create", "--label", "x", "--starts-at", "2026-12-01"]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{text}");
    assert_eq!(text.matches(LENGTH).count(), 1, "{text}");
    assert!(!text.contains("Computed end"), "{text}");
}

#[test]
fn a_value_given_with_the_command_wins_without_a_warning() {
    let tmp = workspace(&[("length", "0d"), ("overdue_after", "5x")]);
    let (answer, _) = create(&tmp, &[], &["--length", "2w", "--overdue-after", "12h"]);
    assert_eq!(answer["warnings"], json!([]), "{answer}");
    let plan = saved_plan(&tmp);
    assert_eq!((plan["length"].as_str(), plan["overdue_after"].as_str()), (Some("2w"), Some("12h")));

    let tmp = workspace(&[("length", "0d")]);
    let (answer, _) = create(&tmp, &[], &["--no-defaults"]);
    assert_eq!(answer["warnings"], json!([]), "{answer}");
}

#[test]
fn a_refused_variable_is_ignored_and_the_config_file_decides() {
    for (key, _, variable, value, accepted) in REFUSED {
        let tmp = workspace(&[(key, "3d")]);
        let (answer, stderr) = create(&tmp, &[(variable, value)], &[]);
        assert_eq!(answer["warnings"], json!([]), "{answer}");
        assert_eq!(saved_plan(&tmp)[key], "3d", "{variable}={value}");
        let lines: Vec<&str> = stderr.lines().filter(|line| line.contains(variable)).collect();
        assert_eq!(lines.len(), 1, "{stderr}");
        assert_names(lines[0], variable, value, accepted);
    }
}

#[test]
fn usable_defaults_are_applied_from_the_file_and_the_variable() {
    for (key, variable, value) in [("length", LENGTH_VAR, "14d"), ("length", LENGTH_VAR, "2w"), ("overdue_after", OVERDUE_AFTER_VAR, "0d")] {
        for (file, env) in [(vec![(key, value)], vec![]), (vec![(key, "9d")], vec![(variable, value)])] {
            let tmp = workspace(&file);
            let (answer, stderr) = create(&tmp, &env, &[]);
            assert_eq!(answer["applied_defaults"], json!(["capacity_points", key]), "{answer}");
            assert_eq!(answer["warnings"], json!([]), "{answer}");
            assert!(!stderr.contains(variable), "{stderr}");
            assert_eq!(saved_plan(&tmp)[key], value);
        }
    }
}

#[test]
fn rest_and_mcp_leave_a_refused_default_out_and_warn() {
    for (key, setting, _, value, accepted) in REFUSED {
        let tmp = workspace(&[(key, value)]);
        let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tmp.path().join(".tasks").to_string_lossy());

        let mut api = lotar::api_server::ApiServer::new();
        lotar::routes::initialize(&mut api);
        let resp = api.handle_request(&lotar::api_server::HttpRequest {
            method: "POST".to_string(),
            path: "/api/sprints/create".to_string(),
            query: Default::default(),
            headers: Default::default(),
            body: serde_json::to_vec(&json!({"label": "x", "starts_at": "2026-12-01"})).unwrap(),
        });
        let rest: Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(resp.status, 200, "{rest}");

        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "sprint_create", "arguments": {"label": "y", "starts_at": "2026-12-01"}}
        });
        let mcp: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&request.to_string())).unwrap();
        let mcp: Value = serde_json::from_str(mcp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();

        for answer in [&rest["data"], &mcp] {
            assert_eq!(answer["applied_defaults"], json!(["capacity_points"]), "{answer}");
            assert_eq!(answer["warnings"].as_array().map(Vec::len), Some(1), "{answer}");
            assert_names(answer["warnings"][0].as_str().unwrap(), setting, value, accepted);
        }
        assert!(saved_plan(&tmp).get(key).is_none());
    }
}
