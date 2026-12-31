//! DEV-2461: `attachments.max_upload_mb` takes -1, 0 and positive numbers. Any
//! other negative number is reported, and never turns the upload limit off.

use crate::common::cli::{Run, silent_in};
use crate::common::env_mutex::EnvVarGuard;
use base64::Engine;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const MIB: usize = 1024 * 1024;
const VARIABLE: &str = "LOTAR_ATTACHMENTS_MAX_UPLOAD_MB";
const ACCEPTED: &str = "must be -1 (unlimited), 0 (disabled), or a positive integer";

fn limit(mb: &str) -> String {
    format!("attachments:\n  max_upload_mb: {mb}\n")
}

/// A workspace with ticket APP-1, whose folder is also the home folder.
fn workspace(global: &str, project: &str, home: &str) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let app = tmp.path().join(".tasks/APP");
    fs::create_dir_all(&app).unwrap();
    fs::write(app.join("1.yml"), "title: T\nstatus: Todo\npriority: Medium\ntype: Feature\n").unwrap();
    fs::write(app.join("config.yml"), format!("project:\n  name: App\n{project}")).unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), format!("default:\n  project: APP\n{global}")).unwrap();
    if !home.is_empty() {
        fs::write(tmp.path().join(".lotar"), home).unwrap();
    }
    tmp
}

/// Whether `lotar args` succeeded, and all it printed.
fn run(dir: &Path, env: &[(&str, &str)], args: &[&str]) -> (bool, String) {
    let mut cmd = silent_in(dir);
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT", "LOTAR_TEST_SILENT", VARIABLE] {
        cmd.env_remove(var);
    }
    cmd.env("HOME", dir).env("LOTAR_IGNORE_HOME_CONFIG", "0").envs(env.iter().copied());
    let out = cmd.output_of(args);
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// Upload a file of `size` bytes with the CLI.
fn upload(tmp: &TempDir, env: &[(&str, &str)], size: usize) -> (bool, String) {
    fs::write(tmp.path().join("file.bin"), vec![7u8; size]).unwrap();
    run(tmp.path(), env, &["task", "reference", "add", "upload", "APP-1", "file.bin"])
}

fn assert_limit_of(tmp: &TempDir, env: &[(&str, &str)], mb: usize) {
    let (ok, out) = upload(tmp, env, mb * MIB + 1);
    assert!(!ok && out.contains(&format!("(max {mb} MiB)")), "{out}");
    let (ok, out) = upload(tmp, env, mb * MIB);
    assert!(ok, "{out}");
}

#[test]
fn a_variable_below_minus_one_is_ignored_with_a_warning() {
    for value in ["-5", "-2"] {
        let tmp = workspace("", &limit("1"), "");
        let (_, out) = run(tmp.path(), &[(VARIABLE, value)], &["list"]);
        let lines: Vec<&str> = out.lines().filter(|line| line.contains(VARIABLE)).collect();
        assert_eq!(lines.len(), 1, "{out}");
        assert!(lines[0].contains(&format!("='{value}' is ignored")) && lines[0].contains(ACCEPTED), "{out}");
        assert_limit_of(&tmp, &[(VARIABLE, value)], 1);
    }
}

#[test]
fn a_config_file_below_minus_one_is_an_error_and_keeps_the_default_limit() {
    let bad = limit("-5");
    for (scope, tmp, validate) in
        [("project", workspace("", &bad, ""), "--project=APP"), ("global", workspace(&bad, "", ""), "--global"), ("home", workspace("", "", &bad), "--global")]
    {
        let (ok, out) = run(tmp.path(), &[], &["config", "validate", validate]);
        assert!(!ok && out.contains("attachments.max_upload_mb") && out.contains(ACCEPTED), "{scope}: {out}");
        if scope != "home" {
            let (ok, out) = run(tmp.path(), &[], &["verify"]);
            assert!(!ok && out.contains("attachments.max_upload_mb") && out.contains(ACCEPTED), "{scope}: {out}");
        }
        assert_limit_of(&tmp, &[], 10);
    }
}

#[test]
fn a_valid_value_of_a_higher_layer_still_wins() {
    let tmp = workspace(&limit("-5"), &limit("2"), "");
    assert_limit_of(&tmp, &[], 2);
    assert_limit_of(&tmp, &[(VARIABLE, "1")], 1);
}

#[test]
fn the_accepted_values_work_in_every_layer() {
    for value in ["-1", "0", "1", ""] {
        let set = if value.is_empty() { String::new() } else { limit(value) };
        let variable = [(VARIABLE, value)];
        for (layer, tmp, env) in [
            ("project", workspace("", &set, ""), &[][..]),
            ("global", workspace(&set, "", ""), &[]),
            ("home", workspace("", "", &set), &[]),
            ("env", workspace("", "", ""), if value.is_empty() { &[] } else { &variable }),
        ] {
            let (ok, out) = run(tmp.path(), env, &["config", "validate", "--global", "--project=APP"]);
            assert!(ok && !out.contains(ACCEPTED), "{layer} {value}: {out}");
            let (ok, out) = upload(&tmp, env, 11 * MIB);
            match value {
                "-1" => assert!(ok, "{layer}: {out}"),
                "0" => assert!(!ok && out.contains("disabled"), "{layer}: {out}"),
                "1" => assert!(!ok && out.contains("(max 1 MiB)"), "{layer}: {out}"),
                _ => assert!(!ok && out.contains("(max 10 MiB)"), "{layer}: {out}"),
            }
        }
    }
}

#[test]
fn a_rest_upload_keeps_the_default_limit() {
    for (global, project) in [(limit("-5"), String::new()), (String::new(), limit("-5"))] {
        let tmp = workspace(&global, &project, "");
        let _tasks_dir = EnvVarGuard::set("LOTAR_TASKS_DIR", &tmp.path().join(".tasks").to_string_lossy());
        let mut api = ApiServer::new();
        lotar::routes::initialize(&mut api);
        let send = |size: usize| {
            let content = base64::engine::general_purpose::STANDARD.encode(vec![7u8; size]);
            let response = api.handle_request(&HttpRequest {
                method: "POST".to_string(),
                path: "/api/tasks/attachments/upload".to_string(),
                query: HashMap::new(),
                headers: HashMap::new(),
                body: serde_json::to_vec(&json!({"id": "APP-1", "filename": "file.bin", "content_base64": content})).unwrap(),
            });
            (response.status, String::from_utf8_lossy(&response.body).into_owned())
        };
        let (status, body) = send(10 * MIB + 1);
        assert!(status == 400 && body.contains("(max 10 MiB)"), "{status} {body}");
        let (status, body) = send(MIB);
        assert_eq!(status, 200, "{body}");
    }
}
