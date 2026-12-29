//! DEV-2314: on a hub, a relationship check or graph asked without a project covers every served folder.

use super::cli_serve_features_test::{HUB_ARGS, ServeChild, hub_json, hub_workspace, spawn_serve};
use serde_json::{Value, json};
use std::path::Path;

fn write_task(repo: &Path, project: &str, number: u32, priority: &str, links: &str) {
    let dir = repo.join(".tasks").join(project);
    std::fs::create_dir_all(&dir).unwrap();
    let at = "2026-12-02T10:00:00Z";
    let text = format!("title: {project} {number}\nstatus: Todo\npriority: {priority}\ntype: Feature\ncreated: {at}\nmodified: {at}\n{links}");
    std::fs::write(dir.join(format!("{number}.yml")), text).unwrap();
}

fn get(serve: &ServeChild, path: &str) -> Value {
    hub_json(serve, "GET", path, None, 200)["data"].take()
}

fn graph(serve: &ServeChild, parameters: &str, filters: &Value) -> Value {
    get(serve, &format!("/api/relationships/graph?filters={}{parameters}", encoded(filters)))
}

fn encoded(filters: &Value) -> String {
    filters.to_string().bytes().map(|byte| format!("%{byte:02X}")).collect()
}

fn ids(graph: &Value) -> Vec<&str> {
    graph["nodes"].as_array().unwrap().iter().map(|node| node["id"].as_str().unwrap()).collect()
}

fn codes(answer: &Value) -> Vec<(&str, &str)> {
    answer["issues"].as_array().unwrap().iter().map(|issue| (issue["code"].as_str().unwrap(), issue["tasks"][0].as_str().unwrap())).collect()
}

#[test]
fn check_without_a_project_covers_every_served_folder() {
    let (_temp, primary, second) = hub_workspace();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let clean = get(&serve, "/api/relationships/check");
    assert_eq!((&clean["complete"], &clean["issues"]), (&json!(true), &json!([])));

    write_task(&second, "SECOND", 2, "Medium", "relationships:\n  depends_on: [SECOND-9]\n");
    let broken = get(&serve, "/api/relationships/check");
    assert_eq!(broken["complete"], false, "{broken}");
    assert!(codes(&broken).contains(&("missing", "SECOND-9")), "{broken}");
    assert_ne!(broken["revision"], clean["revision"]);
    assert_eq!(broken["issues"], get(&serve, "/api/relationships/check?project=SECOND")["issues"]);
    assert_eq!(get(&serve, "/api/relationships/check?project=FIRST")["issues"], json!([]));

    // A change in the server's own folder changes the revision too.
    write_task(&primary, "FIRST", 2, "Medium", "relationships:\n  depends_on: [FIRST-9]\n");
    let both = get(&serve, "/api/relationships/check");
    assert_ne!(both["revision"], broken["revision"]);
    assert!(codes(&both).contains(&("missing", "FIRST-9")) && codes(&both).contains(&("missing", "SECOND-9")), "{both}");
    let unknown = hub_json(&serve, "GET", "/api/relationships/check?project=NOPE", None, 400);
    assert!(unknown.to_string().contains("'NOPE' does not exist"), "{unknown}");
    assert!(serve.stop().success());
}

#[test]
fn graph_without_a_project_covers_every_served_folder() {
    let (_temp, primary, second) = hub_workspace();
    write_task(&primary, "FIRST", 2, "Low", "relationships:\n  depends_on: [FIRST-1]\n");
    write_task(&second, "SECOND", 2, "High", "relationships:\n  depends_on: [SECOND-1, SECOND-9]\n");
    let mut serve = spawn_serve(&primary, HUB_ARGS);

    let all = get(&serve, "/api/relationships/graph");
    assert_eq!(ids(&all), ["FIRST-1", "FIRST-2", "SECOND-1", "SECOND-2", "SECOND-9"]);
    let node = |id: &str| all["nodes"].as_array().unwrap().iter().find(|node| node["id"] == id).unwrap().clone();
    // The served folder's own configuration says what is done there.
    assert_eq!((&node("SECOND-1")["is_done"], &node("SECOND-1")["state"]), (&json!(true), &json!("active")));
    assert_eq!(node("SECOND-9")["state"], "missing");
    let edges: Vec<_> = all["edges"].as_array().unwrap().iter().map(|edge| (edge["source"].as_str().unwrap(), edge["target"].as_str().unwrap())).collect();
    assert_eq!(edges, [("FIRST-1", "FIRST-2"), ("SECOND-1", "SECOND-2"), ("SECOND-9", "SECOND-2")]);
    assert!(codes(&all).contains(&("missing", "SECOND-9")), "{all}");
    assert_eq!((&all["complete"], &all["truncated"]), (&json!(false), &json!(false)));

    // One order and one node limit over all folders, in both projections.
    for extra in ["", "&include_isolated=true"] {
        let ordered = graph(&serve, extra, &json!({"sort_by": "priority", "order": "desc"}));
        let matching: Vec<_> =
            ordered["nodes"].as_array().unwrap().iter().filter(|node| node["matches_filter"] == true).map(|node| node["id"].clone()).collect();
        assert_eq!((&matching[0], &matching[3]), (&json!("SECOND-2"), &json!("FIRST-2")), "{extra}: {matching:?}");
        let bounded = graph(&serve, &format!("&max_nodes=3{extra}"), &json!({"sort_by": "priority", "order": "desc"}));
        assert_eq!((ids(&bounded).len(), &bounded["truncated"], &bounded["complete"]), (3, &json!(true), &json!(false)), "{extra}: {bounded}");
        assert_eq!(ids(&bounded)[0], "SECOND-2");
    }

    // A status only the served folder knows matches there and nowhere else.
    assert_eq!(ids(&graph(&serve, "&include_isolated=true&depth=0", &json!({"status": "Shipped"})))[0], "SECOND-1");
    // A typed ID leads, though its text matches no title.
    assert_eq!(ids(&graph(&serve, "&include_isolated=true", &json!({"q": "SECOND-2"})))[0], "SECOND-2");
    let nowhere = encoded(&json!({"status": "Nowhere"}));
    hub_json(&serve, "GET", &format!("/api/relationships/graph?filters={nowhere}"), None, 400);
    assert!(serve.stop().success());
}

#[test]
fn a_project_in_the_graph_filters_finds_a_served_folder() {
    let (_temp, primary, second) = hub_workspace();
    write_task(&primary, "FIRST", 2, "Low", "relationships:\n  depends_on: [FIRST-1]\n");
    write_task(&second, "SECOND", 2, "High", "relationships:\n  depends_on: [SECOND-1]\n");
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    for filters in [json!({"project": "SECOND"}), json!({"project": "second repo"}), json!({"query": "project:second"})] {
        let mut found = graph(&serve, "", &filters);
        found["nodes"].as_array_mut().unwrap().sort_by_key(|node| node["id"].to_string());
        assert_eq!(ids(&found), ["SECOND-1", "SECOND-2"], "{filters}");
    }
    assert!(ids(&graph(&serve, "", &json!({"project": "NOPE"}))).is_empty());
    // The parameter picks the folder and wins over the filter, as before.
    let scoped = graph(&serve, "&project=FIRST", &json!({"project": "SECOND"}));
    assert!(ids(&scoped).iter().all(|id| id.starts_with("FIRST-")) && !ids(&scoped).is_empty(), "{scoped}");
    let focus = get(&serve, "/api/relationships/graph?task_id=SECOND-2");
    assert_eq!(ids(&focus), ["SECOND-1", "SECOND-2"]);
    hub_json(&serve, "GET", "/api/relationships/graph?project=NOPE", None, 400);
    assert!(serve.stop().success());
}

/// A served repo inside the server's workspace is also a source of the server folder's own snapshot.
#[test]
fn a_nested_served_folder_is_reported_once() {
    let (_temp, primary, _) = hub_workspace();
    let nested = primary.join("nested");
    write_task(&nested, "NEST", 1, "Medium", "relationships:\n  depends_on: [NEST-2, NEST-9]\n");
    write_task(&nested, "NEST", 2, "Medium", "");
    std::fs::write(primary.join(".tasks/config.yml"), "repos:\n  nest: nested\nserver:\n  serve: [nest]\n").unwrap();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    for path in ["/api/relationships/check", "/api/relationships/graph"] {
        let whole = get(&serve, path);
        let own = get(&serve, &format!("{path}?project=NEST"));
        assert_eq!(codes(&whole), codes(&own), "{path}");
        // Only the folder that owns the tickets can repair them, and it says so.
        assert_eq!(whole["issues"], own["issues"], "{path}");
        assert!(whole["issues"].as_array().unwrap().iter().any(|issue| issue["repairable"] == true), "{path}: {whole}");
    }
    let whole = get(&serve, "/api/relationships/graph");
    assert_eq!(ids(&whole), ["FIRST-1", "NEST-1", "NEST-2", "NEST-9"]);
    assert_eq!(whole["nodes"][1]["state"], "active");
    assert_eq!(whole["edges"][0]["provenance"].as_array().unwrap().len(), 1, "{whole}");
    assert!(serve.stop().success());
}

#[cfg(unix)]
#[test]
fn an_unreadable_served_folder_fails_the_whole_answer() {
    let (_temp, primary, second) = hub_workspace();
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    get(&serve, "/api/relationships/check");
    // A project configuration that can't be read as a file fails only that folder's snapshot.
    let config = second.join(".tasks/SECOND/config.yml");
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    let folder = second.join(".tasks").canonicalize().unwrap().display().to_string();
    for path in ["/api/relationships/check", "/api/relationships/graph"] {
        let refused = hub_json(&serve, "GET", path, None, 400);
        let message = refused["error"]["message"].as_str().unwrap();
        assert!(message.starts_with(&format!("{folder}: ")), "{path}: {message}");
        hub_json(&serve, "GET", &format!("{path}?project=FIRST"), None, 200);
    }
    assert!(serve.stop().success());
}
