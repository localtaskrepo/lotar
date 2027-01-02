//! DEV-2584: setting `notifications.waiting_filter` to a filter that can't be used saves it and warns with what
//! `config validate` says, in the CLI, over REST and over MCP.

use crate::common::cli::lotar_in;
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Output;
use tempfile::TempDir;

const FIELD: &str = "notifications.waiting_filter";
/// An unknown key, a filter without a value and a status no project has.
const BAD: [&str; 3] = ["statuz:x", "tag:", "status:Nope"];
const SCOPES: [(&str, &str); 2] = [("--project=ENG", ".tasks/ENG/config.yml"), ("--global", ".tasks/config.yml")];

/// ENG with the default statuses, and OPS, which alone has the status Parked and the field squad.
fn workspace() -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (prefix, rest) in [("ENG", ""), ("OPS", "issue:\n  states: [Todo, Parked, Done]\ncustom:\n  fields: [squad]\n")] {
        fs::create_dir_all(tmp.path().join(".tasks").join(prefix)).unwrap();
        fs::write(tmp.path().join(".tasks").join(prefix).join("config.yml"), format!("project:\n  name: {prefix} app\n{rest}")).unwrap();
    }
    fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: ENG\n").unwrap();
    tmp
}

fn run(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = lotar_in(dir);
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"] {
        cmd.env_remove(var);
    }
    cmd.args(args).output().unwrap()
}

/// The stderr of a `config set` that succeeds.
fn set(dir: &Path, args: &[&str]) -> String {
    let output = run(dir, &[&["config", "set"], args].concat());
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stderr).unwrap()
}

/// What `config validate` says about the filter, from the field's name on.
fn validated(dir: &Path, scope: &str) -> Option<String> {
    let output = run(dir, &["config", "validate", scope]);
    let text = [output.stdout, output.stderr].concat();
    let text = String::from_utf8(text).unwrap();
    text.lines().find_map(|line| line.find(FIELD).map(|at| line[at..].to_string()))
}

#[test]
fn the_cli_saves_a_filter_that_cannot_be_used_and_warns() {
    for (scope, file) in SCOPES {
        for bad in BAD {
            let tmp = workspace();
            let dir = tmp.path();
            let before = fs::read_to_string(dir.join(file)).unwrap();

            let dry = set(dir, &[FIELD, bad, scope, "--dry-run"]);
            assert_eq!(fs::read_to_string(dir.join(file)).unwrap(), before, "{scope} {bad}");

            let saved = set(dir, &[FIELD, bad, scope]);
            assert!(fs::read_to_string(dir.join(file)).unwrap().contains(bad), "{scope} {bad}");

            let again = set(dir, &[FIELD, bad, scope]);
            let problem = validated(dir, scope).unwrap_or_else(|| panic!("{scope} {bad}: validate says nothing"));
            for stderr in [dry, saved, again] {
                assert!(stderr.contains(&format!("⚠️  {problem}")), "{scope} {bad}: no {problem:?} in {stderr}");
            }
        }
    }
}

#[test]
fn a_filter_that_works_a_cleared_one_and_another_field_do_not_warn() {
    let tmp = workspace();
    let dir = tmp.path();
    for args in [
        // Only OPS has the status and the field.
        &[FIELD, "squad=core", "--global", "--dry-run"][..],
        &[FIELD, "squad=core", "--global"],
        &[FIELD, "status:Parked", "--global", "--dry-run"],
        &[FIELD, "status:Parked", "--global"],
        &[FIELD, "status:Parked", "--project=OPS"],
        &[FIELD, "tag:triaged", "--project=ENG"],
        &[FIELD, "", "--project=ENG"],
        &[FIELD, "", "--global"],
    ] {
        let stderr = set(dir, args);
        assert!(!stderr.contains(FIELD), "{args:?}: {stderr}");
    }
    assert!(set(dir, &[FIELD, "status:Parked", "--project=ENG"]).contains("can't be used"));
    let other = set(dir, &["default.priority", "High", "--project=ENG"]);
    assert!(!other.contains(FIELD), "{other}");
}

/// No project uses a global filter that each of them replaces.
#[test]
fn a_global_filter_that_only_works_where_it_is_replaced_warns() {
    let tmp = workspace();
    set(tmp.path(), &[FIELD, "has:waiting", "--project=OPS"]);
    for args in [&[FIELD, "squad=core", "--global", "--dry-run"][..], &[FIELD, "squad=core", "--global"]] {
        assert!(set(tmp.path(), args).contains("can't be used"), "{args:?}");
    }
    assert!(validated(tmp.path(), "--global").is_some());
}

fn rest(body: &Value) -> Value {
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&HttpRequest {
        method: "POST".into(),
        path: "/api/config/set".into(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: serde_json::to_vec(body).unwrap(),
    });
    assert_eq!(response.status, 200, "{}", String::from_utf8_lossy(&response.body));
    serde_json::from_slice(&response.body).unwrap()
}

fn mcp(arguments: &Value) -> String {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "config_set", "arguments": arguments}});
    let response: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&request.to_string())).unwrap();
    response["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{response}")).to_string()
}

#[test]
fn rest_and_mcp_return_the_warning() {
    let tmp = workspace();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", tmp.path().join(".tasks").to_str().unwrap());
    for scope in [json!({"project": "ENG"}), json!({"global": true})] {
        let body = |values: Value| {
            let mut body = scope.clone();
            body["values"] = values;
            body
        };
        for bad in BAD {
            let problem = format!("{FIELD}: '{bad}' can't be used");
            let answer = rest(&body(json!({ FIELD: bad })));
            let warnings = answer["data"]["warnings"].as_array().unwrap();
            assert_eq!(warnings.iter().filter(|warning| warning.as_str().unwrap().contains(&problem)).count(), 1, "{answer}");
            let said = mcp(&body(json!({ FIELD: bad })));
            assert!(said.contains("Warnings:") && said.contains(&problem), "{said}");
        }
        // A field saved together with the filter that names it counts.
        let good = rest(&body(json!({ FIELD: "squad=core", "custom.fields": "squad" })));
        assert!(!good.to_string().contains("can't be used"), "{good}");
        assert!(!mcp(&body(json!({ FIELD: "" }))).contains("can't be used"));
    }
}
