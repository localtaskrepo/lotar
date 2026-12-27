//! DEV-1575: a hub lists the releases, sprints and sync reports of every folder it serves, each with its folder,
//! and reads one from the folder it belongs to. Without `server.serve` the answers stay as they were.

use super::cli_serve_features_test::{HUB_ARGS, hub_json, hub_workspace, spawn_serve};
use serde_json::{Value, json};
use std::path::Path;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// One release, one sprint and one sync report in `tasks`, all named after `name`. Both folders number theirs 1.
fn write_records(tasks: &Path, name: &str, project: &str, version: &str, day: &str) {
    write(&tasks.join("@releases/1.yml"), &format!("version: {version}\nlabel: {name}\n"));
    write(&tasks.join("@sprints/1.yml"), &format!("plan:\n  label: {name}\n  starts_at: 2026-12-0{day}T10:00:00Z\n  length: 1w\n"));
    write(
        &tasks.join("@reports").join(format!("{name}.yml")),
        &format!(
            "id: {name}\ncreated_at: 2026-12-0{day}T10:00:00Z\nstatus: ok\ndirection: pull\nprovider: github\nremote: origin\nproject: {project}\ndry_run: false\nsummary:\n  created: 0\n  updated: 0\n  skipped: 0\n  failed: 0\n"
        ),
    );
}

/// `[id or stored path, name, folder]` of each record under `key`.
fn rows(reply: &Value, key: &str, fields: [&str; 3]) -> Value {
    reply["data"][key].as_array().unwrap_or_else(|| panic!("no {key} in {reply}")).iter().map(|item| json!(fields.map(|field| item[field].clone()))).collect()
}

const RECORD: [&str; 3] = ["id", "label", "folder"];
const REPORT: [&str; 3] = ["stored_path", "project", "folder"];

#[test]
fn a_hub_reads_the_records_of_every_served_folder() {
    let (_temp, primary, second) = hub_workspace();
    write_records(&primary.join(".tasks"), "own", "FIRST", "2.0.0", "1");
    write_records(&second.join(".tasks"), "served", "SECOND", "1.0.0", "2");
    let task = |title: &str, extra: &str| {
        format!("title: {title}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-12-02T10:00:00Z\nmodified: 2026-12-02T10:00:00Z\n{extra}")
    };
    write(&second.join(".tasks/SECOND/2.yml"), &task("Planned", "releases: [1]\n"));
    write(&second.join(".tasks/SECOND/3.yml"), &task("Loose", "relationships:\n  related: [SECOND-9]\n"));
    write(&second.join(".tasks/SECOND/9.yml"), &task("Moved", "deleted_at: 2026-12-02T10:00:00Z\nmoved_to: SECOND-2\n"));
    let mut serve = spawn_serve(&primary, HUB_ARGS);
    let get = |path: &str| hub_json(&serve, "GET", path, None, 200);
    let tasks_dir = |root: &Path| root.join(".tasks").canonicalize().unwrap().display().to_string();
    let (own, served) = (tasks_dir(&primary), tasks_dir(&second));

    // Both folders' records, and only one's for its project or folder.
    for (route, key) in [("/api/releases/list", "releases"), ("/api/sprints/list", "sprints")] {
        let all = get(route);
        assert_eq!(rows(&all, key, RECORD), json!([[1, "own", own], [1, "served", served]]), "{route}");
        assert_eq!(all["data"]["total"], 2);
        assert_eq!(all["data"]["folders"][0], json!({"folder": own, "projects": ["FIRST"]}));
        assert_eq!(all["data"]["folders"][1], json!({"folder": served, "projects": ["SECOND"]}));
        for selector in ["?project=SECOND".to_string(), "?project=Second%20repo".to_string(), format!("?folder={served}")] {
            assert_eq!(rows(&get(&format!("{route}{selector}")), key, RECORD), json!([[1, "served", served]]), "{route}{selector}");
        }
        assert_eq!(get(&format!("{route}?project=NOPE"))["data"]["total"], 0, "no folder holds the project");
        hub_json(&serve, "GET", &format!("{route}?folder=/nowhere"), None, 400);
    }

    // A release or sprint is read in its folder; without one, in the first folder that holds it.
    let release = get(&format!("/api/releases/get?release=1&folder={served}"));
    assert_eq!((&release["data"]["release"]["version"], &release["data"]["release"]["folder"]), (&json!("1.0.0"), &json!(served)));
    assert_eq!(release["data"]["tasks"][0]["id"], "SECOND-2");
    assert_eq!(get("/api/releases/get?release=1.0.0")["data"]["release"]["folder"], json!(served));
    assert_eq!(get("/api/releases/get?release=1")["data"]["release"]["folder"], json!(own));
    hub_json(&serve, "GET", "/api/releases/get?release=9", None, 404);
    for route in ["/api/sprints/summary", "/api/sprints/burndown"] {
        assert_eq!(get(&format!("{route}?sprint=1&folder={served}"))["data"]["sprint"]["label"], "served", "{route}");
        assert_eq!(get(&format!("{route}?sprint=1"))["data"]["sprint"]["label"], "own", "{route}");
        hub_json(&serve, "GET", &format!("{route}?sprint=9"), None, 404);
    }
    assert_eq!(get(&format!("/api/sprints/velocity?include_active=true&folder={served}"))["data"]["entries"][0]["summary"]["label"], "served");

    // The backlogs hold both folders' tickets.
    let ids = |reply: &Value| reply["data"]["tasks"].as_array().unwrap().iter().map(|task| task["id"].clone()).collect::<Value>();
    assert_eq!(ids(&get("/api/releases/backlog?sort_by=id&order=asc")), json!(["FIRST-1", "SECOND-3"]));
    assert_eq!(ids(&get("/api/releases/backlog?project=SECOND")), json!(["SECOND-3"]));
    // A link to a moved ticket is followed in its own folder (DEV-2014).
    assert_eq!(get("/api/releases/backlog?sort_by=id&order=asc")["data"]["tasks"][1]["relationships"], json!({"related": ["SECOND-2"]}));
    let named = get("/api/releases/backlog?sort_by=id&order=asc&ids=SECOND-2,SECOND-3");
    assert_eq!(named["data"]["named"].as_array().unwrap().len(), 2, "{named}");
    assert_eq!(named["data"]["positions"], json!({"SECOND-3": 1}));
    assert_eq!(get("/api/sprints/backlog/order")["data"]["tasks"], json!(["FIRST-1", "SECOND-1", "SECOND-2", "SECOND-3"]));
    assert_eq!(ids(&get("/api/sprints/backlog")), json!(["FIRST-1", "SECOND-1", "SECOND-2", "SECOND-3"]));
    assert_eq!(get("/api/sprints/backlog?limit=2")["data"]["truncated"], true);

    // Reports of both, newest first and paged as one list; one opens from its folder.
    let reports = get("/api/sync/reports/list");
    assert_eq!(rows(&reports, "reports", REPORT), json!([["served.yml", "SECOND", served], ["own.yml", "FIRST", own]]));
    let second_page = get("/api/sync/reports/list?limit=1&offset=1");
    assert_eq!((rows(&second_page, "reports", REPORT), &second_page["data"]["total"]), (json!([["own.yml", "FIRST", own]]), &json!(2)));
    assert_eq!(rows(&get("/api/sync/reports/list?project=SECOND"), "reports", REPORT), json!([["served.yml", "SECOND", served]]));
    assert_eq!(get(&format!("/api/sync/reports/get?path=served.yml&folder={served}"))["data"]["id"], "served");
    assert_eq!(get("/api/sync/reports/get?path=served.yml")["data"]["id"], "served");
    hub_json(&serve, "GET", "/api/sync/reports/get?path=none.yml", None, 400);

    // A write answers with the folder it wrote to.
    let update = hub_json(&serve, "POST", &format!("/api/sprints/update?folder={served}"), Some(r#"{"sprint":1,"goal":"Ship"}"#), 200);
    assert_eq!(update["data"]["sprint"]["folder"], json!(served));
    let update = hub_json(&serve, "POST", &format!("/api/releases/update?folder={served}"), Some(r#"{"release":1,"notes":"Ship"}"#), 200);
    assert_eq!(update["data"]["release"]["folder"], json!(served));
    let order = hub_json(&serve, "POST", &format!("/api/sprints/order?folder={served}"), Some(r#"{"task":"SECOND-3","before":"SECOND-1"}"#), 200);
    assert_eq!(order["data"]["tasks"], json!(["SECOND-3", "SECOND-1", "SECOND-2"]));
    assert!(serve.stop().success());
}

#[test]
fn a_single_folder_server_answers_without_folders() {
    let (_temp, _primary, second) = hub_workspace();
    write_records(&second.join(".tasks"), "served", "SECOND", "1.0.0", "2");
    let mut serve = spawn_serve(&second, HUB_ARGS);
    for (route, key) in [("/api/releases/list", "releases"), ("/api/sprints/list", "sprints"), ("/api/sync/reports/list", "reports")] {
        let reply = hub_json(&serve, "GET", route, None, 200);
        assert_eq!(reply["data"][key].as_array().unwrap().len(), 1, "{reply}");
        assert!(reply["data"].get("folders").is_none() && reply["data"][key][0].get("folder").is_none(), "{reply}");
    }
    assert!(serve.stop().success());
}
