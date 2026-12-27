//! DEV-2150: REST routes take `project=ab` for project `AB`, and answer as
//! they do with `project=AB`.

use crate::common;
use common::env_mutex::EnvVarGuard;
use common::git::{git, init_repo};
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::path::PathBuf;

struct Workspace {
    tmp: tempfile::TempDir,
    tasks: PathBuf,
    api: ApiServer,
    _env: [EnvVarGuard; 3],
}

/// AB-1, AB-2 and CD-1, each in a commit of its own.
fn workspace() -> Workspace {
    let tmp = common::temp_dir();
    init_repo(tmp.path());
    let tasks = tmp.path().join(".tasks");
    let env =
        [EnvVarGuard::set("LOTAR_TASKS_DIR", tasks.to_str().unwrap()), EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let ws = Workspace { tmp, tasks, api, _env: env };
    write(&ws, "config.yml", "default:\n  project: CD\nissue:\n  states: [Todo, Done]\n");
    for id in ["AB/1", "AB/2", "CD/1"] {
        write_task(&ws, id);
        git(ws.tmp.path(), &["add", "."]);
        git(ws.tmp.path(), &["commit", "-q", "-m", "change"]);
    }
    ws
}

fn write(ws: &Workspace, path: &str, content: &str) {
    let path = ws.tasks.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn write_task(ws: &Workspace, id: &str) {
    write(ws, &format!("{id}.yml"), &format!("title: Ticket {id}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-12-01T00:00:00Z\n"));
}

fn text(ws: &Workspace, path: &str) -> String {
    std::fs::read_to_string(ws.tasks.join(path)).unwrap()
}

fn request(ws: &Workspace, path: &str, body: &Value) -> (u16, Value) {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let response = ws.api.handle_request(&HttpRequest {
        method: if body.is_null() { "GET" } else { "POST" }.into(),
        path: path.into(),
        query: query.split('&').filter_map(|pair| pair.split_once('=')).map(|(k, v)| (k.into(), v.into())).collect(),
        headers: Default::default(),
        body: if body.is_null() { Vec::new() } else { serde_json::to_vec(body).unwrap() },
    });
    (response.status, serde_json::from_slice(&response.body).unwrap_or(Value::Null))
}

fn get(ws: &Workspace, path: &str) -> (u16, Value) {
    request(ws, path, &Value::Null)
}

/// Whether the disk keeps `ab` and `AB` apart.
fn write_second_project(ws: &Workspace) -> bool {
    write_task(ws, "ab/1");
    std::fs::read_dir(&ws.tasks).unwrap().flatten().filter(|entry| entry.file_name().eq_ignore_ascii_case("ab")).count() == 2
}

#[test]
fn get_and_timeline_find_the_ticket() {
    let ws = workspace();
    for route in ["get", "timeline"] {
        let expected = get(&ws, &format!("/api/tasks/{route}?id=AB-1&project=AB"));
        assert_eq!(expected.0, 200, "{route}: {}", expected.1);
        for (id, project) in [("AB-1", "ab"), ("ab-1", "ab"), ("ab-1", "AB"), ("aB-1", "Ab")] {
            assert_eq!(get(&ws, &format!("/api/tasks/{route}?id={id}&project={project}")), expected, "{route} {id} {project}");
        }
        assert_eq!(get(&ws, &format!("/api/tasks/{route}?id=AB-9&project=ab")).0, 404);
    }
}

#[test]
fn delete_and_restore_change_the_ticket() {
    let ws = workspace();
    for id in ["AB-1", "ab-1"] {
        let (status, body) = request(&ws, "/api/tasks/delete?project=ab", &json!({"id": id}));
        assert_eq!((status, &body["data"]["deleted"]), (200, &json!(true)), "{body}");
        assert!(text(&ws, "AB/1.yml").contains("deleted_at"));
        let (status, body) = request(&ws, "/api/tasks/restore?project=ab", &json!({"id": id}));
        assert_eq!((status, &body["data"]["id"]), (200, &json!("AB-1")), "{body}");
        assert!(!text(&ws, "AB/1.yml").contains("deleted_at"));
    }
    let (status, body) = request(&ws, "/api/tasks/delete?project=ab", &json!({"id": "AB-1", "hard": true}));
    assert_eq!((status, &body["data"]["hard"]), (200, &json!(true)), "{body}");
    assert!(!ws.tasks.join("AB/1.yml").exists());
    let missing = |project: &str| request(&ws, &format!("/api/tasks/delete?project={project}"), &json!({"id": "AB-1"}));
    assert_eq!(missing("ab"), missing("AB"));
}

#[test]
fn archive_and_unarchive_move_the_ticket() {
    let ws = workspace();
    for id in ["AB-1", "ab-1"] {
        let (status, body) = request(&ws, "/api/tasks/archive?project=ab", &json!({"id": id}));
        assert_eq!((status, &body["data"]["id"]), (200, &json!("AB-1")), "{body}");
        assert!(ws.tasks.join("AB/@archive/1.yml").exists());
        let (status, body) = request(&ws, "/api/tasks/unarchive?project=ab", &json!({"id": id}));
        assert_eq!((status, &body["data"]["id"]), (200, &json!("AB-1")), "{body}");
        assert!(ws.tasks.join("AB/1.yml").exists());
    }
}

#[test]
fn another_project_is_still_refused() {
    let ws = workspace();
    let before = text(&ws, "AB/1.yml");
    for project in ["ZZ", "CD", "cd"] {
        assert_eq!(get(&ws, &format!("/api/tasks/get?id=AB-1&project={project}")).0, 404);
        assert_eq!(get(&ws, &format!("/api/tasks/timeline?id=AB-1&project={project}")).0, 404);
        for route in ["delete", "restore", "archive", "unarchive"] {
            let (status, body) = request(&ws, &format!("/api/tasks/{route}?project={project}"), &json!({"id": "AB-1"}));
            assert_eq!(status, 400, "{route} {project}: {body}");
            assert!(body.to_string().contains("refusing to cross projects"), "{body}");
        }
    }
    assert_eq!(text(&ws, "AB/1.yml"), before);
}

/// On a disk that keeps both folders, the one spelled as typed is meant.
#[test]
fn a_project_spelled_as_typed_wins() {
    let ws = workspace();
    if !write_second_project(&ws) {
        return;
    }
    assert_eq!(get(&ws, "/api/tasks/get?id=AB-1&project=ab").0, 404);
    assert_eq!(request(&ws, "/api/tasks/delete?project=ab", &json!({"id": "AB-1"})).0, 400);
    assert_eq!(get(&ws, "/api/tasks/get?id=ab-1&project=ab").1["data"]["title"], "Ticket ab/1");
    // Only `AB` has commits.
    assert_eq!(get(&ws, "/api/activity/series?project=ab").1["data"], json!([]));
    assert_eq!(get(&ws, "/api/activity/series?project=AB").1["data"][0]["count"], 2);
}

#[test]
fn a_moved_tickets_old_id_finds_it() {
    let ws = workspace();
    let (status, body) = request(&ws, "/api/tasks/move", &json!({"id": "AB-1", "project": "CD"}));
    assert_eq!((status, &body["data"]["to"]), (200, &json!("CD-2")), "{body}");
    // The old project, and the one that has the ticket now.
    for (id, project) in [("AB-1", "AB"), ("AB-1", "ab"), ("ab-1", "ab"), ("AB-1", "CD"), ("AB-1", "cd")] {
        let (status, body) = get(&ws, &format!("/api/tasks/get?id={id}&project={project}"));
        assert_eq!((status, &body["data"]["id"]), (200, &json!("CD-2")), "{id} {project}: {body}");
    }
    assert_eq!(request(&ws, "/api/tasks/archive?project=ab", &json!({"id": "AB-1"})).0, 200);
    assert!(ws.tasks.join("CD/@archive/2.yml").exists());
}

#[test]
fn activity_counts_the_projects_commits() {
    let ws = workspace();
    for group in ["author", "day", "week", "project"] {
        let expected = get(&ws, &format!("/api/activity/series?group={group}&project=AB"));
        assert_eq!((expected.0, &expected.1["data"][0]["count"]), (200, &json!(2)), "{group}: {}", expected.1);
        assert_eq!(get(&ws, &format!("/api/activity/series?group={group}&project=ab")), expected, "{group}");
    }
    assert_eq!(get(&ws, "/api/activity/feed?project=ab"), get(&ws, "/api/activity/feed?project=AB"));
    for route in ["series", "feed"] {
        for project in ["ZZ", "AB/@archive", "..", "AB\\1", "../.tasks/AB"] {
            assert_eq!(get(&ws, &format!("/api/activity/{route}?project={project}")).0, 400, "{route} {project}");
        }
    }
}

#[test]
fn stats_name_the_project() {
    let ws = workspace();
    let expected = get(&ws, "/api/projects/stats?project=AB");
    assert_eq!((expected.0, &expected.1["data"]["name"]), (200, &json!("AB")));
    assert_eq!(get(&ws, "/api/projects/stats?project=ab"), expected);
    assert_eq!(get(&ws, "/api/projects/stats?project=ZZ").0, 404);
}
