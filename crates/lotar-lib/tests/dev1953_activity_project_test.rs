//! DEV-1953: activity by project counts a commit for the project whose folder
//! it touches, also in the archive and in subfolders, and for no other folder.

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;
use common::git::{git, init_repo};
use lotar::api_server::{ApiServer, HttpRequest};
use std::path::Path;

/// One commit per entry, each writing these files below `.tasks`.
const COMMITS: &[&[&str]] = &[
    &["config.yml"],
    &["@sprints/1.yml", "@releases/1.yml", "@attachments/note.yml"],
    &["AB/config.yml"],
    &["AB/1.yml", "AB/2.yml", "AB/web/3.yml", "@sprints/2.yml"],
    &["AB/@archive/4.yml"],
    &["AB/@archive/web/5.yml"],
    &["AB/Büro/6.yml"],
    &["AB/7.yml", "GA/1.yml"],
];

fn workspace() -> tempfile::TempDir {
    let tmp = common::temp_dir();
    init_repo(tmp.path());
    for files in COMMITS {
        for file in *files {
            let path = tmp.path().join(".tasks").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "{}\n").unwrap();
        }
        git(tmp.path(), &["add", "."]);
        git(tmp.path(), &["commit", "-q", "-m", "change"]);
    }
    tmp
}

fn rows(items: &serde_json::Value) -> Vec<(&str, u64)> {
    items.as_array().unwrap().iter().map(|item| (item["key"].as_str().unwrap(), item["count"].as_u64().unwrap())).collect()
}

fn cli(root: &Path, group: &str, scope: &[&str], expected: &[(&str, u64)]) {
    let args = [&["--format", "json", "stats", "activity", "--since", "1d", "--group-by", group], scope].concat();
    let json = silent_in(root).env_remove("LOTAR_TASKS_DIR").json_ok(&args);
    assert_eq!(rows(&json["items"]), expected, "{args:?}");
}

#[test]
fn cli_counts_commits_for_the_project_they_touch() {
    let tmp = workspace();
    cli(tmp.path(), "project", &["--global"], &[("AB", 6), ("GA", 1)]);
    cli(tmp.path(), "project", &["--project", "AB"], &[("AB", 6)]);
    cli(tmp.path(), "author", &["--global"], &[("Test User", 8)]);
}

#[test]
fn rest_counts_commits_for_the_project_they_touch() {
    let tmp = workspace();
    let _guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tmp.path().join(".tasks").to_string_lossy());
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    for (query, expected) in [
        (vec![("group", "project")], vec![("AB", 6), ("GA", 1)]),
        (vec![("group", "project"), ("project", "AB")], vec![("AB", 6)]),
        (vec![("group", "author")], vec![("Test User", 8)]),
    ] {
        let response = api.handle_request(&HttpRequest {
            method: "GET".into(),
            path: "/api/activity/series".into(),
            query: query.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect(),
            headers: Default::default(),
            body: Vec::new(),
        });
        let json: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(rows(&json["data"]), expected, "{query:?}");
    }
}
