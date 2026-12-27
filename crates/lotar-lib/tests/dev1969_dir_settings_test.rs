//! DEV-1969: `attachments.dir` and `sync.reports_dir` refuse a relative path
//! with a `..` component where they are set, not first at the upload or report.
//! Values already saved in a config file still load and give a warning.

use crate::common::cli::{Run, lotar_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Dotted name, flat name and environment variable.
const SETTINGS: [(&str, &str, &str); 2] =
    [("attachments.dir", "attachments_dir", "LOTAR_ATTACHMENTS_DIR"), ("sync.reports_dir", "sync_reports_dir", "LOTAR_SYNC_REPORTS_DIR")];

const GLOBAL: &str = "default:\n  project: DEMO\n";
const PROJECT: &str = "project:\n  name: Demo\n";

fn workspace(global: &str, project: &str) -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    fs::create_dir_all(tasks_dir.join("DEMO")).unwrap();
    fs::write(tasks_dir.join("DEMO/1.yml"), "title: T\nstatus: Todo\npriority: Medium\ntype: Feature\n").unwrap();
    fs::write(tasks_dir.join("config.yml"), global).unwrap();
    fs::write(tasks_dir.join("DEMO/config.yml"), project).unwrap();
    (tmp, tasks_dir)
}

fn lotar(tmp: &TempDir) -> assert_cmd::Command {
    let mut cmd = lotar_in(tmp.path());
    cmd.env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_TEST_SILENT");
    cmd
}

fn files(tasks_dir: &Path) -> [String; 2] {
    ["config.yml", "DEMO/config.yml"].map(|file| fs::read_to_string(tasks_dir.join(file)).unwrap())
}

/// The config lines that set `dotted` to `value`.
fn yaml(dotted: &str, value: &str) -> String {
    let (section, key) = dotted.split_once('.').unwrap();
    format!("{section}:\n  {key}: {value}\n")
}

fn assert_explains(text: &str, flat: &str) {
    for part in [flat, "'..'", "absolute path", "folder inside the tasks directory"] {
        assert!(text.contains(part), "`{part}` is missing: {text}");
    }
}

#[test]
fn config_set_refuses_a_relative_parent_path_and_writes_nothing() {
    let (tmp, tasks_dir) = workspace(GLOBAL, PROJECT);
    for (dotted, flat, _) in SETTINGS {
        for value in ["../x", "a/../../x", ".."] {
            for scope in [&["--global"][..], &["--project", "DEMO"], &["--global", "--force"], &["--global", "--dry-run"]] {
                let (ok, text) = lotar(&tmp).args(["config", "set", dotted, value]).text(scope);
                assert!(!ok, "{dotted}={value} {scope:?}: {text}");
                assert_explains(&text, flat);
            }
        }
        let (ok, text) = lotar(&tmp).text(&["--config", &format!("{flat}=../x"), "list"]);
        assert!(!ok, "--config {flat}: {text}");
        assert_explains(&text, flat);
    }
    assert_eq!(files(&tasks_dir), [GLOBAL, PROJECT]);
}

#[test]
fn config_set_accepts_absolute_paths_and_dotted_names() {
    let (tmp, tasks_dir) = workspace(GLOBAL, PROJECT);
    let absolute = tmp.path().join("sub").join("..").join("store").display().to_string();
    for (dotted, _, _) in SETTINGS {
        for value in [absolute.as_str(), "a..b", "..hidden", "DEMO/@files"] {
            for (file, scope) in [&["--global"][..], &["--project", "DEMO"]].into_iter().enumerate() {
                lotar(&tmp).args(["config", "set", dotted, value]).text_ok(scope);
                assert!(files(&tasks_dir)[file].contains(value), "{dotted}={value} {scope:?}");
            }
        }
    }
}

#[test]
fn rest_and_mcp_refuse_a_relative_parent_path() {
    let (_tmp, tasks_dir) = workspace(GLOBAL, PROJECT);
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    for (_, flat, _) in SETTINGS {
        for scope in [json!({"global": true}), json!({"project": "DEMO"})] {
            let mut arguments = scope;
            arguments["values"] = json!({ flat: "../x" });
            let response = api.handle_request(&lotar::api_server::HttpRequest {
                method: "POST".to_string(),
                path: "/api/config/set".to_string(),
                query: Default::default(),
                headers: Default::default(),
                body: serde_json::to_vec(&arguments).unwrap(),
            });
            let body = String::from_utf8_lossy(&response.body).into_owned();
            assert_eq!(response.status, 400, "{body}");
            assert_explains(&body, flat);

            let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "config_set", "arguments": arguments}});
            assert_explains(&lotar::mcp::server::handle_json_line(&call.to_string()), flat);
        }
    }
    assert_eq!(files(&tasks_dir), [GLOBAL, PROJECT]);
}

#[test]
fn a_saved_value_loads_and_gives_a_warning() {
    for (dotted, flat, _) in SETTINGS {
        let bad = yaml(dotted, "../x");
        let home = TempDir::new().unwrap();
        fs::write(home.path().join(".lotar"), &bad).unwrap();
        let global = format!("{GLOBAL}{bad}");
        let project = format!("{PROJECT}{bad}");
        for (global, project, use_home, scope) in [
            (global.as_str(), PROJECT, false, &["--global"][..]),
            (GLOBAL, project.as_str(), false, &["--project", "DEMO"]),
            (GLOBAL, PROJECT, true, &["--global"]),
        ] {
            let (tmp, _tasks_dir) = workspace(global, project);
            let command = || {
                let mut cmd = lotar(&tmp);
                if use_home {
                    cmd.env("HOME", home.path()).env("USERPROFILE", home.path()).env("LOTAR_IGNORE_HOME_CONFIG", "0");
                }
                cmd
            };
            command().text_ok(&["list"]);
            command().args(["config", "set", "default.priority", "High"]).text_ok(scope);
            let validated = command().args(["config", "validate"]).text_ok(scope);
            assert_explains(&validated, flat);
            assert_eq!(validated.matches("'..'").count(), 1, "one warning: {validated}");
            let verified = command().text_ok(&["verify"]);
            assert_explains(&verified, flat);
            assert_eq!(verified.matches("'..'").count(), 1, "one warning: {verified}");
        }
    }
}

#[test]
fn an_environment_value_is_ignored_with_one_warning() {
    for (dotted, flat, variable) in SETTINGS {
        let (tmp, _tasks_dir) = workspace(&format!("{GLOBAL}{}", yaml(dotted, "from-file")), PROJECT);
        let args = ["config", "show", "--full"];
        let out = lotar(&tmp).env(variable, "../x").succeeds(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let lines: Vec<&str> = stderr.lines().filter(|line| line.contains(variable)).collect();
        assert_eq!(lines.len(), 1, "{stderr}");
        assert!(lines[0].contains("is ignored"), "{stderr}");
        assert_explains(lines[0], flat);
        let shown = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(shown.contains("from-file") && !shown.contains("../x"), "{shown}");

        let absolute = tmp.path().join("store").display().to_string();
        let out = lotar(&tmp).env(variable, &absolute).succeeds(&args);
        assert!(!String::from_utf8_lossy(&out.stderr).contains(variable), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stdout).contains(&absolute), "{out:?}");
    }
}

/// Both services apply the same rule to a value that is already saved.
#[test]
fn both_services_resolve_the_folder_by_the_same_rule() {
    use lotar::services::attachment_service::AttachmentService;
    use lotar::services::sync_report_service::SyncReportService;
    let (_tmp, tasks_dir) = workspace(GLOBAL, PROJECT);
    let mut config = lotar::config::resolution::load_and_merge_configs(Some(&tasks_dir)).unwrap();
    let absolute = tasks_dir.join("..").join("store");
    for (value, expected) in [("../x", None), ("a..b", Some(tasks_dir.join("a..b"))), (absolute.to_str().unwrap(), Some(absolute.clone()))] {
        config.attachments_dir = value.to_string();
        config.sync_reports_dir = value.to_string();
        for (flat, root) in [
            ("attachments_dir", AttachmentService::compute_attachments_root(&tasks_dir, &config)),
            ("sync_reports_dir", SyncReportService::compute_reports_root(&tasks_dir, &config)),
        ] {
            match &expected {
                Some(path) => assert_eq!(&root.unwrap(), path),
                None => assert_explains(&root.unwrap_err().to_string(), flat),
            }
        }
    }
}
