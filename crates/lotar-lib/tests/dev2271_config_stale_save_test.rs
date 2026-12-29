//! DEV-2271: a save that names the version of the config it read is refused
//! when the scope's file is another one by now, so it can't drop a member or
//! another list entry added meanwhile. Without a version, it saves as before.

use crate::common::env_mutex::EnvVarGuard;
use lotar::api_events;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Barrier;
use std::time::Duration;
use tempfile::TempDir;

const SCOPES: [Option<&str>; 2] = [None, Some("ENG")];

/// A config file with these members, for either scope.
fn config(members: &[&str]) -> String {
    format!("default.reporter: ann\nmembers: [{}]\n", members.join(", "))
}

/// A workspace that `LOTAR_TASKS_DIR` names, and the config file of `project` or of all.
fn workspace(project: Option<&str>) -> (TempDir, EnvVarGuard, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks_dir.join("ENG")).unwrap();
    let guard = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let path = tasks_dir.join(project.unwrap_or_default()).join("config.yml");
    (tmp, guard, path)
}

fn request(method: &str, path: &str, project: Option<&str>, body: &Value) -> (u16, Value) {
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

/// The version both reads give.
fn version(project: Option<&str>) -> String {
    let [inspect, show] = ["/api/config/inspect", "/api/config/show"].map(|path| {
        let (status, body) = request("GET", path, project, &Value::Null);
        assert_eq!(status, 200, "{body}");
        body["data"]["version"].as_str().unwrap_or_else(|| panic!("no version: {body}")).to_string()
    });
    assert_eq!(inspect, show);
    inspect
}

fn save(project: Option<&str>, members: &str, expected_version: &Value) -> (u16, Value) {
    let mut body = json!({ "values": { "members": members }, "global": project.is_none(), "expected_version": expected_version });
    if let Some(project) = project {
        body["project"] = project.into();
    }
    request("POST", "/api/config/set", None, &body)
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Load, let `meanwhile` change the file, save `members`: the save must be refused.
fn assert_refused(project: Option<&str>, before: Option<&str>, meanwhile: Option<&str>, members: &str) {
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
    let (status, body) = save(project, members, &json!(loaded));
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "CONFLICT", "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(message.contains("config changed since"), "{message}");
    assert_eq!(read(&path).as_deref(), meanwhile, "the file stays as it is");
    assert!(events.recv_timeout(Duration::from_millis(200)).is_err(), "nothing was saved, so nothing is announced");
}

#[test]
fn a_member_added_since_is_not_lost() {
    for project in SCOPES {
        assert_refused(project, Some(&config(&["ann"])), Some(&config(&["ann", "bob"])), "ann,cleo");
    }
}

#[test]
fn a_save_is_refused_when_the_file_was_created_since() {
    for project in SCOPES {
        assert_refused(project, None, Some(&config(&["bob"])), "ann");
    }
}

#[test]
fn a_save_is_refused_when_the_file_was_deleted_since() {
    for project in SCOPES {
        assert_refused(project, Some(&config(&["ann"])), None, "ann,cleo");
    }
}

/// The caller's values are stale, whatever the file holds now.
#[test]
fn a_changed_file_that_does_not_parse_is_a_conflict_too() {
    for project in SCOPES {
        assert_refused(project, Some(&config(&["ann"])), Some("members: [broken\n"), "ann,cleo");
    }
}

/// Nothing would be written, but the caller still shows old settings.
#[test]
fn a_stale_save_that_would_change_nothing_is_a_conflict_too() {
    for project in SCOPES {
        assert_refused(project, Some(&config(&["ann"])), Some(&config(&["ann", "bob"])), "ann,bob");
    }
}

#[test]
fn each_save_can_send_the_version_the_last_one_answered() {
    for project in SCOPES {
        let (_tmp, _guard, path) = workspace(project);
        let mut current = version(project);
        for (members, updated) in [("ann", true), ("ann,bob", true), ("ann,bob", false), ("bob", true)] {
            let (status, body) = save(project, members, &json!(current));
            assert_eq!(status, 200, "{body}");
            assert_eq!(body["data"]["updated"], updated, "{body}");
            current = body["data"]["version"].as_str().unwrap().to_string();
            assert_eq!(current, version(project), "the answer names the file as saved");
        }
        assert!(!read(&path).unwrap().contains("ann"));
    }
}

#[test]
fn a_save_without_a_version_replaces_the_list() {
    for project in SCOPES {
        let (_tmp, _guard, path) = workspace(project);
        std::fs::write(&path, config(&["ann", "bob"])).unwrap();
        let (status, body) = save(project, "ann", &Value::Null);
        assert_eq!(status, 200, "{body}");
        assert!(!read(&path).unwrap().contains("bob"));
    }
}

#[test]
fn a_version_that_is_no_text_is_refused() {
    let (_tmp, _guard, path) = workspace(None);
    std::fs::write(&path, config(&["ann"])).unwrap();
    let (status, body) = save(None, "ann,bob", &json!(7));
    assert_eq!(status, 400, "{body}");
    assert_eq!(read(&path).unwrap(), config(&["ann"]));
}

#[test]
fn of_two_saves_at_once_with_one_version_one_is_refused() {
    for project in SCOPES {
        let (_tmp, _guard, path) = workspace(project);
        for round in 0..20 {
            std::fs::write(&path, config(&["ann"])).unwrap();
            let loaded = json!(version(project));
            let start = Barrier::new(2);
            let names = [format!("left{round}"), format!("right{round}")];
            let statuses = std::thread::scope(|scope| {
                let saves = names.each_ref().map(|name| {
                    let (start, loaded) = (&start, &loaded);
                    scope.spawn(move || {
                        start.wait();
                        save(project, &format!("ann,{name}"), loaded).0
                    })
                });
                saves.map(|save| save.join().unwrap())
            });
            let mut sorted = statuses;
            sorted.sort_unstable();
            assert_eq!(sorted, [200, 409], "round {round}");
            let saved = read(&path).unwrap();
            for (name, status) in names.iter().zip(statuses) {
                assert_eq!(saved.contains(name.as_str()), status == 200, "round {round}: {saved}");
            }
        }
    }
}
