//! DEV-2266: a save that names the version of the rules it read is refused
//! when the scope's file is another one by now, so it can't drop a rule added
//! meanwhile. Without a version, a save replaces the rules as before.

use crate::common::env_mutex::EnvVarGuard;
use lotar::api_events;
use std::path::{Path, PathBuf};
use std::sync::Barrier;
use std::time::Duration;
use tempfile::TempDir;

fn rule(name: &str) -> String {
    format!("    - name: {name}\n      on: {{ created: {{ add: {{ tags: [{name}] }} }} }}\n")
}

fn rules(names: &[&str]) -> String {
    format!("automation:\n  rules:\n{}", names.iter().map(|name| rule(name)).collect::<String>())
}

/// A workspace that `LOTAR_TASKS_DIR` names, and the automation file of `project` or of all.
fn workspace(project: Option<&str>) -> (TempDir, EnvVarGuard, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("ENG")).unwrap();
    std::fs::write(tasks_dir.join("config.yml"), "default.project: ENG\n").unwrap();
    let guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let path = tasks_dir.join(project.unwrap_or_default()).join("automation.yml");
    (tmp, guard, path)
}

fn request(method: &str, path: &str, project: Option<&str>, body: &serde_json::Value) -> (u16, serde_json::Value) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&lotar::api_server::HttpRequest {
        method: method.to_string(),
        path: path.to_string(),
        query: project.map(|project| ("project".to_string(), project.to_string())).into_iter().collect(),
        headers: Default::default(),
        body: serde_json::to_vec(body).unwrap(),
    });
    (response.status, serde_json::from_slice(&response.body).unwrap_or_default())
}

fn version(project: Option<&str>) -> String {
    let (status, body) = request("GET", "/api/automation/show", project, &serde_json::Value::Null);
    assert_eq!(status, 200, "{body}");
    body["data"]["version"].as_str().unwrap_or_else(|| panic!("no version: {body}")).to_string()
}

fn save(project: Option<&str>, yaml: &str, expected_version: Option<&str>) -> (u16, serde_json::Value) {
    let mut body = serde_json::json!({ "yaml": yaml });
    if let Some(project) = project {
        body["project"] = project.into();
    }
    if let Some(version) = expected_version {
        body["expected_version"] = version.into();
    }
    request("POST", "/api/automation/set", None, &body)
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Load, let `meanwhile` change the file, save: the save must be refused.
fn assert_refused(project: Option<&str>, before: Option<&str>, meanwhile: Option<&str>) {
    let (_tmp, _guard, path) = workspace(project);
    if let Some(before) = before {
        std::fs::write(&path, before).unwrap();
    }
    let loaded = version(project);
    match meanwhile {
        Some(meanwhile) => std::fs::write(&path, meanwhile).unwrap(),
        None => std::fs::remove_file(&path).unwrap(),
    }

    let events = api_events::subscribe();
    let (status, body) = save(project, &rules(&["a", "mine"]), Some(&loaded));
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "CONFLICT", "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(message.contains("rules changed since"), "{message}");
    assert_eq!(read(&path).as_deref(), meanwhile, "the file stays as it is");
    assert!(events.recv_timeout(Duration::from_millis(200)).is_err(), "nothing was saved, so nothing is announced");
}

#[test]
fn a_save_is_refused_when_the_file_changed_since() {
    for project in [None, Some("ENG")] {
        assert_refused(project, Some(&rules(&["a"])), Some(&rules(&["a", "b"])));
    }
}

#[test]
fn a_save_is_refused_when_the_file_was_created_since() {
    for project in [None, Some("ENG")] {
        assert_refused(project, None, Some(&rules(&["b"])));
    }
}

#[test]
fn a_save_is_refused_when_the_file_was_deleted_since() {
    for project in [None, Some("ENG")] {
        assert_refused(project, Some(&rules(&["a"])), None);
    }
}

/// The caller's rules are stale, whatever the file holds now.
#[test]
fn a_changed_file_that_does_not_parse_is_a_conflict_too() {
    assert_refused(None, Some(&rules(&["a"])), Some("automation: [broken\n"));
}

#[test]
fn each_save_with_the_current_version_works() {
    for project in [None, Some("ENG")] {
        let (_tmp, _guard, path) = workspace(project);
        for names in [vec!["a"], vec!["a", "b"], vec!["b"]] {
            let (status, body) = save(project, &rules(&names), Some(&version(project)));
            assert_eq!(status, 200, "{body}");
            assert_eq!(body["data"]["updated"], true);
            let saved = read(&path).unwrap();
            assert!(names.iter().all(|name| saved.contains(&format!("name: {name}"))), "{saved}");
        }
    }
}

#[test]
fn a_save_without_a_version_replaces_the_rules() {
    let (_tmp, _guard, path) = workspace(None);
    std::fs::write(&path, rules(&["a", "b"])).unwrap();
    let (status, body) = save(None, &rules(&["a"]), None);
    assert_eq!(status, 200, "{body}");
    assert!(!read(&path).unwrap().contains("name: b"));
}

#[test]
fn of_two_saves_at_once_with_one_version_one_is_refused() {
    let (_tmp, _guard, path) = workspace(None);
    for round in 0..20 {
        std::fs::write(&path, rules(&["a"])).unwrap();
        let loaded = version(None);
        let start = Barrier::new(2);
        let names = [format!("left{round}"), format!("right{round}")];
        let statuses = std::thread::scope(|scope| {
            let saves = names.each_ref().map(|name| {
                scope.spawn(|| {
                    start.wait();
                    save(None, &rules(&["a", name]), Some(&loaded)).0
                })
            });
            saves.map(|save| save.join().unwrap())
        });
        let mut sorted = statuses;
        sorted.sort_unstable();
        assert_eq!(sorted, [200, 409], "round {round}");
        let saved = read(&path).unwrap();
        for (name, status) in names.iter().zip(statuses) {
            assert_eq!(saved.contains(&format!("name: {name}")), status == 200, "round {round}: {saved}");
        }
    }
}
