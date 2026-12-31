//! DEV-2356: a top-level folder of the tasks directory that `attachments.dir`
//! or `sync.reports_dir` uses is not a project while it holds neither a
//! `config.yml` nor a ticket, and no project starts in it.

use crate::common::cli::{Run, lotar_in};
use crate::common::env_mutex::EnvVarGuard;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const SETTINGS: [(&str, &str); 2] = [("attachments.dir", "LOTAR_ATTACHMENTS_DIR"), ("sync.reports_dir", "LOTAR_SYNC_REPORTS_DIR")];
const TICKET: &str = "title: T\nstatus: Todo\npriority: Medium\ntype: Feature\n";

/// The config lines that set `dotted` to `value`.
fn yaml(dotted: &str, value: &str) -> String {
    let (section, key) = dotted.split_once('.').unwrap();
    format!("{section}:\n  {key}: '{value}'\n")
}

/// The projects DEMO and XYZ, one ticket each, with these lines added to the global and to XYZ's config.
fn workspace(global: &str, project: &str) -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    for prefix in ["DEMO", "XYZ"] {
        fs::create_dir_all(tasks_dir.join(prefix)).unwrap();
        fs::write(tasks_dir.join(prefix).join("1.yml"), TICKET).unwrap();
    }
    fs::write(tasks_dir.join("config.yml"), format!("default:\n  project: DEMO\n{global}")).unwrap();
    fs::write(tasks_dir.join("DEMO/config.yml"), "project:\n  name: Demo\n").unwrap();
    fs::write(tasks_dir.join("XYZ/config.yml"), format!("project:\n  name: Xyz\n{project}")).unwrap();
    (tmp, tasks_dir)
}

/// [`workspace`] with `dotted` set to `value`, in the global or in XYZ's config.
fn workspace_with(dotted: &str, value: &str, in_project: bool) -> (TempDir, PathBuf) {
    let set = yaml(dotted, value);
    if in_project { workspace("", &set) } else { workspace(&set, "") }
}

fn lotar(tmp: &TempDir) -> assert_cmd::Command {
    let mut cmd = lotar_in(tmp.path());
    cmd.env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_TEST_SILENT");
    cmd
}

fn http(tasks_dir: &Path, method: &str, path: &str, body: &Value) -> (u16, Value) {
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&lotar::api_server::HttpRequest {
        method: method.to_string(),
        path: path.to_string(),
        query: Default::default(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    });
    (response.status, serde_json::from_slice(&response.body).unwrap())
}

fn mcp(tasks_dir: &Path, tool: &str, arguments: Value) -> String {
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}});
    lotar::mcp::server::handle_json_line(&call.to_string())
}

/// The prefixes `GET /api/projects/list` gives.
fn projects(tasks_dir: &Path) -> Vec<String> {
    let (status, body) = http(tasks_dir, "GET", "/api/projects/list", &json!({}));
    assert_eq!(status, 200, "{body}");
    let data = &body["data"];
    let list = data.as_array().or_else(|| data["projects"].as_array()).unwrap_or_else(|| panic!("no project list: {body}"));
    list.iter().map(|project| project["prefix"].as_str().unwrap().to_string()).collect()
}

/// Every file under `dir` with its text, lock files left out.
fn files(dir: &Path) -> BTreeMap<PathBuf, String> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            found.insert(path.clone(), String::new());
            found.extend(files(&path));
        } else if !name.contains("lock") {
            found.insert(path.clone(), String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned());
        }
    }
    found
}

#[test]
fn a_folder_a_setting_uses_is_no_project() {
    for (dotted, _) in SETTINGS {
        for in_project in [false, true] {
            // As written, below it, in another letter case, and as an absolute path.
            for value in ["att-xyz", "./att-xyz", "att-xyz/deep/er", "ATT-xyz", "<abs>"] {
                let (_tmp, tasks_dir) = workspace("", "");
                let value = if value == "<abs>" { tasks_dir.join("att-xyz").display().to_string() } else { value.to_string() };
                let config = tasks_dir.join(if in_project { "XYZ/config.yml" } else { "config.yml" });
                fs::write(&config, format!("{}{}", fs::read_to_string(&config).unwrap(), yaml(dotted, &value))).unwrap();
                fs::create_dir_all(tasks_dir.join("att-xyz/deep/er")).unwrap();
                fs::write(tasks_dir.join("att-xyz/shot.0123.png"), "png").unwrap();

                let label = format!("{dotted}={value} in_project={in_project}");
                assert_eq!(projects(&tasks_dir), ["DEMO", "XYZ"], "{label}");
                let listed = mcp(&tasks_dir, "project_list", json!({}));
                assert!(listed.contains("XYZ") && !listed.contains("att-xyz"), "{label}: {listed}");
            }
        }
    }
}

#[test]
fn verify_does_not_compare_prefixes_with_it() {
    for (dotted, _) in SETTINGS {
        let (tmp, tasks_dir) = workspace_with(dotted, "att-xyz", true);
        fs::create_dir_all(tasks_dir.join("att-xyz")).unwrap();
        let text = lotar(&tmp).text_ok(&["verify"]);
        assert!(!text.to_lowercase().contains("att-xyz"), "{dotted}: {text}");
    }
}

#[test]
fn the_environment_and_the_config_option_count_too() {
    for (dotted, variable) in SETTINGS {
        let (tmp, tasks_dir) = workspace("", "");
        fs::create_dir_all(tasks_dir.join("uploads")).unwrap();
        assert_eq!(projects(&tasks_dir), ["DEMO", "XYZ", "uploads"], "{dotted}: a plain folder is a project");
        let (ok, text) = lotar(&tmp).env(variable, "uploads").text(&["add", "T", "--project", "uploads"]);
        assert!(!ok && text.contains(variable), "{text}");
        let option = format!("{}=uploads", dotted.replace('.', "_"));
        let (ok, text) = lotar(&tmp).text(&["--config", &option, "add", "T", "--project", "uploads"]);
        assert!(!ok && text.contains(dotted) && text.contains("--config"), "{text}");
    }
}

#[test]
fn a_folder_with_a_config_or_tickets_stays_a_project() {
    for (dotted, _) in SETTINGS {
        for in_project in [false, true] {
            for value in ["KEEP", "KEEP/@files", "KEEP/files"] {
                for file in ["config.yml", "1.yml", "web/2.yml", "@archive/3.yml"] {
                    let (tmp, tasks_dir) = workspace_with(dotted, value, in_project);
                    let path = tasks_dir.join("KEEP").join(file);
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(&path, if file == "config.yml" { "project:\n  name: Keep\n" } else { TICKET }).unwrap();
                    assert_eq!(projects(&tasks_dir), ["DEMO", "KEEP", "XYZ"], "{dotted}={value} {file}");
                    lotar(&tmp).text_ok(&["add", "More", "--project", "keep"]);
                    lotar(&tmp).text_ok(&["task", "move", "DEMO-1", "--to", "KEEP"]);
                }
            }
        }
    }
}

/// The store in an `@` folder of a project that has nothing else yet doesn't keep the project from starting.
#[test]
fn a_project_starts_around_its_own_at_folder() {
    let (tmp, tasks_dir) = workspace_with("attachments.dir", "NEW/@attachments", false);
    lotar(&tmp).text_ok(&["config", "init", "--project", "NEW"]);
    lotar(&tmp).text_ok(&["add", "First", "--project", "NEW"]);
    assert_eq!(projects(&tasks_dir), ["DEMO", "NEW", "XYZ"]);
}

#[test]
fn no_ticket_goes_into_it_and_nothing_is_written() {
    for (dotted, _) in SETTINGS {
        for in_project in [false, true] {
            for exists in [true, false] {
                let (tmp, tasks_dir) = workspace_with(dotted, "uploads", in_project);
                if exists {
                    fs::create_dir_all(tasks_dir.join("uploads")).unwrap();
                }
                let before = files(&tasks_dir);
                let refused = |label: &str, text: &str| {
                    assert!(text.contains(dotted) && text.contains("uploads"), "{dotted} in_project={in_project} exists={exists} {label}: {text}");
                    if in_project {
                        assert!(text.contains("XYZ"), "{label} names the project: {text}");
                    }
                    assert_eq!(files(&tasks_dir), before, "{dotted} {label} wrote something");
                };
                for args in [
                    &["add", "T", "--project", "uploads"][..],
                    &["add", "T", "--project", "UPLOADS"],
                    &["add", "T", "--project", "uploads", "--dry-run"],
                    &["add", "T", "--project", "uploads", "--finding", "check:subject"],
                    &["add", "T", "--project", "uploads", "--finding", "check:subject", "--dry-run"],
                    &["task", "move", "DEMO-1", "--to", "uploads"],
                    &["task", "move", "DEMO-1", "--to", "uploads", "--dry-run"],
                    &["config", "init", "--project", "Files", "--prefix", "uploads"],
                    &["config", "init", "--project", "Files", "--prefix", "uploads", "--force"],
                    &["config", "init", "--project", "Files", "--prefix", "uploads", "--dry-run"],
                ] {
                    let (ok, text) = lotar(&tmp).text(args);
                    assert!(!ok, "{args:?}: {text}");
                    refused(&args.join(" "), &text);
                }
                for (path, body) in [
                    ("/api/tasks/add", json!({"title": "T", "project": "uploads"})),
                    ("/api/tasks/add", json!({"title": "T", "project": "uploads", "finding": "check:subject"})),
                    ("/api/tasks/move", json!({"id": "DEMO-1", "project": "uploads"})),
                    ("/api/projects/create", json!({"name": "Files", "prefix": "uploads"})),
                ] {
                    let (status, answer) = http(&tasks_dir, "POST", path, &body);
                    assert_eq!(status, 400, "{path}: {answer}");
                    refused(path, &answer.to_string());
                }
                refused("task_create", &mcp(&tasks_dir, "task_create", json!({"title": "T", "project": "uploads"})));
                refused("task_move", &mcp(&tasks_dir, "task_move", json!({"id": "DEMO-1", "project": "uploads"})));
            }
        }
    }
}

/// A prefix made from another name avoids the folder, as it avoids another project's.
#[test]
fn a_generated_prefix_avoids_it() {
    let (tmp, tasks_dir) = workspace_with("attachments.dir", "FILE", false);
    fs::create_dir_all(tasks_dir.join("FILE")).unwrap();
    let (ok, text) = lotar(&tmp).text(&["add", "T", "--project", "Filesystem"]);
    assert!(!ok && text.contains("lotar config init --project Filesystem --prefix FILE2"), "{text}");
    lotar(&tmp).text_ok(&["config", "init", "--project", "Filesystem", "--prefix", "FILE2"]);
    lotar(&tmp).text_ok(&["add", "T", "--project", "Filesystem"]);
    assert_eq!(projects(&tasks_dir), ["DEMO", "FILE2", "XYZ"]);
}

#[test]
fn uploads_and_reports_go_there_as_before() {
    let (tmp, tasks_dir) = workspace(&format!("{}{}", yaml("attachments.dir", "uploads"), yaml("sync.reports_dir", "reports")), "");
    fs::write(tmp.path().join("note.txt"), "hello").unwrap();
    lotar(&tmp).text_ok(&["task", "reference", "add", "upload", "DEMO-1", "note.txt"]);
    let mut stored: Vec<String> =
        fs::read_dir(tasks_dir.join("uploads")).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    stored.retain(|name| !name.starts_with('.'));
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert!(fs::read_to_string(tasks_dir.join("DEMO/1.yml")).unwrap().contains(&stored[0]));

    let config = lotar::config::resolution::load_and_merge_configs(Some(&tasks_dir)).unwrap();
    let root = lotar::services::sync_report_service::SyncReportService::resolve_reports_root(&tasks_dir, &config).unwrap();
    assert_eq!(root, tasks_dir.join("reports"));
    assert_eq!(projects(&tasks_dir), ["DEMO", "XYZ"]);
    lotar(&tmp).text_ok(&["verify"]);
}
