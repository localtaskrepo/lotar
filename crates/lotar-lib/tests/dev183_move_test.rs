//! DEV-183: moving a task to another project. The task gets the next free
//! number there and its old file becomes a stub (a soft-deleted task with
//! `moved_to`) that keeps the number reserved and redirects the old ID.

use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;
use common::git::{git, init_repo};

struct Workspace {
    _tmp: tempfile::TempDir,
    tasks: PathBuf,
}

/// DEV uses the default workflow; WEB has its own states, a default status
/// and only the `team` custom field.
fn workspace() -> Workspace {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(
        tasks.join("config.yml"),
        "default:\n  project: DEV\nissue:\n  states: [Todo, InProgress, Done]\n  types: [Feature, Bug]\n  priorities: [Low, Medium, High]\n",
    )
    .unwrap();
    std::fs::create_dir_all(tasks.join("WEB")).unwrap();
    std::fs::write(tasks.join("WEB/config.yml"), "issue:\n  states: [Backlog, Doing, Shipped]\ndefault:\n  status: Backlog\ncustom:\n  fields: [team]\n")
        .unwrap();
    std::fs::create_dir_all(tasks.join("OPS")).unwrap();
    for num in 1..=3 {
        write_task(&tasks.join(format!("DEV/{num}.yml")), &format!("Task {num}"), "InProgress");
    }
    write_task(&tasks.join("WEB/1.yml"), "Web task", "Backlog");
    Workspace { _tmp: tmp, tasks }
}

fn write_task(path: &Path, title: &str, status: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        format!("title: {title}\nstatus: {status}\npriority: High\ntype: Bug\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"),
    )
    .unwrap();
}

fn lotar(ws: &Workspace) -> assert_cmd::Command {
    let mut cmd = silent_in(ws.tasks.parent().unwrap());
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks);
    cmd
}

fn ok(ws: &Workspace, args: &[&str]) -> String {
    lotar(ws).text_ok(args)
}

fn fails(ws: &Workspace, args: &[&str]) -> String {
    let (ok, text) = lotar(ws).text(args);
    assert!(!ok, "{args:?} should fail: {text}");
    text
}

fn json_ok(ws: &Workspace, args: &[&str]) -> Value {
    let mut all = vec!["--format", "json"];
    all.extend_from_slice(args);
    let out = ok(ws, &all);
    serde_json::from_str(out.lines().find(|line| line.starts_with('{')).unwrap()).unwrap()
}

fn yaml(ws: &Workspace, rel: &str) -> serde_yaml_ng::Value {
    serde_yaml_ng::from_str(&std::fs::read_to_string(ws.tasks.join(rel)).unwrap()).unwrap()
}

fn listed(ws: &Workspace) -> Vec<String> {
    let mut ids: Vec<String> = json_ok(ws, &["list"])["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect();
    ids.sort();
    ids
}

#[test]
fn move_leaves_a_stub_and_fits_values_to_the_target() {
    let ws = workspace();
    let preview = json_ok(&ws, &["task", "move", "DEV-3", "--to", "WEB", "--dry-run"]);
    assert_eq!(preview["moved"][0]["to"], "WEB-2");
    assert!(ws.tasks.join("DEV/3.yml").exists());
    assert!(!ws.tasks.join("WEB/2.yml").exists(), "a dry run writes nothing");

    let out = ok(&ws, &["task", "move", "DEV-3", "--to", "WEB", "--field", "team=web"]);
    assert!(out.contains("Moved DEV-3 to WEB-2"), "{out}");
    // InProgress does not exist in WEB, so it falls back to WEB's default.
    assert!(out.contains("status: InProgress -> Backlog"), "{out}");

    let moved = yaml(&ws, "WEB/2.yml");
    assert_eq!(moved["title"], "Task 3");
    assert_eq!(moved["status"], "Backlog");
    assert_eq!(moved["priority"], "High");
    assert_eq!(moved["custom_fields"]["team"], "web");
    assert_eq!(moved["moved_from"][0], "DEV-3");
    let history = moved["history"].as_sequence().unwrap();
    let last = &history.last().unwrap()["changes"];
    assert_eq!(last[0]["field"], "moved");
    assert_eq!(last[0]["old"], "DEV-3");
    assert_eq!(last[0]["new"], "WEB-2");

    let stub = yaml(&ws, "DEV/3.yml");
    assert_eq!(stub["title"], "Task 3");
    assert_eq!(stub["moved_to"], "WEB-2");
    assert!(stub["deleted_at"].is_string());
    assert!(stub.get("status").is_none());

    // The stub is hidden, and keeps its number taken.
    assert_eq!(listed(&ws), ["DEV-1", "DEV-2", "WEB-1", "WEB-2"]);
    let added = ok(&ws, &["add", "New after move", "-p", "DEV"]);
    assert!(added.contains("DEV-4"), "{added}");

    // The old ID works everywhere a task ID is typed.
    let out = ok(&ws, &["status", "DEV-3", "Shipped"]);
    assert!(out.contains("WEB-2"), "{out}");
    ok(&ws, &["comment", "DEV-3", "-m", "via the old id"]);
    let moved = yaml(&ws, "WEB/2.yml");
    assert_eq!(moved["status"], "Shipped");
    assert_eq!(moved["comments"][0]["text"], "via the old id");
    let stub_after = yaml(&ws, "DEV/3.yml");
    assert_eq!(stub_after, stub, "the stub never changes");
}

/// DEV-2541: letter case is ignored for non-English letters too; accents count.
#[test]
fn a_field_override_replaces_every_spelling_of_the_stored_field() {
    let ws = workspace();
    std::fs::write(ws.tasks.join("WEB/config.yml"), "custom:\n  fields: [\"*\"]\n").unwrap();
    let moved_fields = |stored: &str, field: &str| {
        let path = ws.tasks.join("DEV/3.yml");
        write_task(&path, "Task 3", "Todo");
        let task = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{task}custom_fields: {stored}\n")).unwrap();
        let out = json_ok(&ws, &["task", "move", "DEV-3", "--to", "WEB", "--field", field]);
        let id = out["moved"][0]["to"].as_str().unwrap().replace('-', "/");
        let moved = yaml(&ws, &format!("{id}.yml"));
        serde_json::to_value(moved.get("custom_fields")).unwrap()
    };
    assert_eq!(moved_fields("{Übung: a, Other: b}", "übung="), json!({"Other": "b"}));
    assert_eq!(moved_fields("{Übung: a}", "übung=c"), json!({"übung": "c"}));
    assert_eq!(moved_fields("{Übung: a, ÜBUNG: b}", "übung=c"), json!({"übung": "c"}));
    assert_eq!(moved_fields("{Übung: a}", "ubung="), json!({"Übung": "a"}));
}

#[test]
fn moves_are_refused_when_they_cannot_be_done_safely() {
    let ws = workspace();
    let out = fails(&ws, &["task", "move", "DEV-1", "--to", "DEV"]);
    assert!(out.contains("already in project 'DEV'"), "{out}");
    let out = fails(&ws, &["task", "move", "DEV-1", "--to", "NOPE"]);
    assert!(out.contains("does not exist"), "{out}");
    let out = fails(&ws, &["task", "move", "DEV-1", "--to", "WEB", "--field", "owner=me"]);
    assert!(out.contains("Custom field 'owner' is not allowed"), "{out}");
    assert!(out.contains("--field name="), "{out}");
    let out = fails(&ws, &["task", "move", "DEV-1", "--to", "WEB", "--status", "Todo"]);
    assert!(out.to_lowercase().contains("status"), "{out}");

    ok(&ws, &["task", "delete", "DEV-2", "--yes"]);
    let out = fails(&ws, &["task", "move", "DEV-2", "--to", "WEB"]);
    assert!(out.contains("deleted"), "{out}");

    ok(&ws, &["task", "archive", "DEV-1"]);
    let out = fails(&ws, &["task", "move", "DEV-1", "--to", "WEB"]);
    assert!(out.contains("archived and read-only"), "{out}");
    ok(&ws, &["--force-archived", "task", "move", "DEV-1", "--to", "WEB"]);
    assert!(ws.tasks.join("WEB/@archive/2.yml").exists());
    assert_eq!(yaml(&ws, "DEV/@archive/1.yml")["moved_to"], "WEB-2");
    // Nothing was half-written by the refused attempts.
    assert!(!ws.tasks.join("WEB/3.yml").exists());
}

#[test]
fn chains_resolve_and_moving_back_takes_the_old_number() {
    let ws = workspace();
    ok(&ws, &["task", "move", "DEV-2", "--to", "WEB"]);
    ok(&ws, &["task", "move", "WEB-2", "--to", "OPS"]);
    assert_eq!(yaml(&ws, "DEV/2.yml")["moved_to"], "WEB-2");
    assert_eq!(yaml(&ws, "WEB/2.yml")["moved_to"], "OPS-1");
    let ops = yaml(&ws, "OPS/1.yml");
    assert_eq!(ops["moved_from"][0], "DEV-2");
    assert_eq!(ops["moved_from"][1], "WEB-2");

    // The oldest ID still reaches the task.
    let shown = json_ok(&ws, &["task", "move", "DEV-2", "--to", "WEB", "--dry-run"]);
    assert_eq!(shown["moved"][0]["from"], "OPS-1");
    // Back to WEB: its own stub's number is reclaimed instead of a new one.
    assert_eq!(shown["moved"][0]["to"], "WEB-2");

    ok(&ws, &["task", "move", "OPS-1", "--to", "DEV"]);
    let back = yaml(&ws, "DEV/2.yml");
    assert!(back.get("moved_to").is_none(), "the stub became the task again");
    assert!(back.get("deleted_at").is_none());
    assert_eq!(back["moved_from"].as_sequence().unwrap().len(), 2);
    assert_eq!(yaml(&ws, "OPS/1.yml")["moved_to"], "DEV-2");
    assert_eq!(yaml(&ws, "WEB/2.yml")["moved_to"], "OPS-1");
    // WEB-2 -> OPS-1 -> DEV-2, all ending at the same task.
    let out = ok(&ws, &["status", "WEB-2", "Done"]);
    assert!(out.contains("DEV-2"), "{out}");
}

/// The files storing `number` in `project`, relative to it.
fn stored(ws: &Workspace, project: &str, number: u64) -> Vec<PathBuf> {
    let dir = ws.tasks.join(project);
    lotar::storage::layout::find(&dir, number).into_iter().map(|file| file.path.strip_prefix(&dir).unwrap().to_path_buf()).collect()
}

/// DEV-1746: the archive holds the stub, not the open ticket coming back.
#[test]
fn an_open_task_moved_back_onto_an_archived_stub_leaves_the_archive() {
    let ws = workspace();
    // A ticket in a subfolder comes back to that subfolder.
    std::fs::create_dir_all(ws.tasks.join("DEV/web")).unwrap();
    std::fs::rename(ws.tasks.join("DEV/3.yml"), ws.tasks.join("DEV/web/3.yml")).unwrap();
    for (number, home) in [(2, "2.yml"), (3, "web/3.yml")] {
        let id = format!("DEV-{number}");
        ok(&ws, &["task", "archive", &id]);
        ok(&ws, &["--force-archived", "task", "move", &id, "--to", "WEB"]);
        assert_eq!(stored(&ws, "DEV", number), [Path::new("@archive").join(home)]);
        let web = format!("WEB-{number}");
        ok(&ws, &["task", "unarchive", &web]);
        ok(&ws, &["task", "move", &web, "--to", "OPS"]);

        // The oldest ID names the task; the preview and the move agree.
        let preview = json_ok(&ws, &["task", "move", &id, "--to", "DEV", "--dry-run"]);
        assert_eq!(preview["moved"][0]["to"], id.as_str());
        assert_eq!(stored(&ws, "DEV", number), [Path::new("@archive").join(home)], "a dry run moves no file");
        let moved = json_ok(&ws, &["task", "move", &id, "--to", "DEV"]);
        assert_eq!(moved["moved"][0]["to"], id.as_str());

        assert_eq!(stored(&ws, "DEV", number), [PathBuf::from(home)]);
        assert!(listed(&ws).contains(&id));
        let out = ok(&ws, &["status", &web, "Done"]);
        assert!(out.contains(&id), "{out}");
        assert_eq!(yaml(&ws, &format!("DEV/{home}"))["status"], "Done");
    }
}

#[test]
fn an_archived_task_moved_back_takes_its_old_number_in_the_archive() {
    let ws = workspace();
    // DEV-2 leaves its stub in the normal folder, DEV-3 in the archive.
    ok(&ws, &["task", "move", "DEV-2", "--to", "WEB"]);
    ok(&ws, &["task", "archive", "WEB-2"]);
    ok(&ws, &["task", "archive", "DEV-3"]);
    ok(&ws, &["--force-archived", "task", "move", "DEV-3", "--to", "WEB"]);
    for number in [2, 3] {
        let (id, web) = (format!("DEV-{number}"), format!("WEB-{number}"));
        let preview = json_ok(&ws, &["--force-archived", "task", "move", &web, "--to", "DEV", "--dry-run"]);
        assert_eq!(preview["moved"][0]["to"], id.as_str());
        let moved = json_ok(&ws, &["--force-archived", "task", "move", &web, "--to", "DEV"]);
        assert_eq!(moved["moved"][0]["to"], id.as_str());

        assert_eq!(stored(&ws, "DEV", number), [PathBuf::from(format!("@archive/{number}.yml"))]);
        assert!(!listed(&ws).contains(&id));
        assert!(yaml(&ws, &format!("DEV/@archive/{number}.yml")).get("moved_to").is_none());
        // The other ID reaches the archived task, which stays read-only.
        let out = fails(&ws, &["status", &web, "Done"]);
        assert!(out.contains(&id) && out.contains("archived and read-only"), "{out}");
    }
}

#[test]
fn a_failed_move_back_leaves_the_task_and_its_archived_stub() {
    use lotar::storage::transaction::fault;

    let ws = workspace();
    ok(&ws, &["task", "archive", "DEV-2"]);
    ok(&ws, &["--force-archived", "task", "move", "DEV-2", "--to", "WEB"]);
    ok(&ws, &["task", "unarchive", "WEB-2"]);
    let read = |rel: &str| std::fs::read_to_string(ws.tasks.join(rel)).unwrap();
    let before = (read("WEB/2.yml"), read("DEV/@archive/2.yml"));

    let _env = EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1");
    let mut storage = lotar::storage::manager::Storage::new(&ws.tasks);
    let request: lotar::api_types::TaskMoveRequest = serde_json::from_value(json!({"id": "WEB-2", "project": "DEV"})).unwrap();
    // Before the old stub is removed, then after it.
    let failures: [fn(); 2] = [|| fault::fail_publish_at(2), || fault::fail_journal_removal_times(1)];
    for fail in failures {
        fail();
        let err = lotar::services::task_service::TaskService::move_task(&mut storage, &request).unwrap_err();
        assert!(err.to_string().contains("injected"), "{err}");
        assert_eq!((read("WEB/2.yml"), read("DEV/@archive/2.yml")), before);
        assert_eq!(stored(&ws, "DEV", 2), [PathBuf::from("@archive/2.yml")]);
    }
}

#[test]
fn broken_chains_and_loops_are_reported() {
    let ws = workspace();
    ok(&ws, &["task", "move", "DEV-1", "--to", "WEB"]);
    ok(&ws, &["task", "delete", "WEB-2", "--hard", "--yes"]);
    let out = fails(&ws, &["status", "DEV-1", "Done"]);
    assert!(out.contains("DEV-1"), "{out}");

    std::fs::write(ws.tasks.join("DEV/2.yml"), "title: A\ncreated: 2026-01-01T00:00:00Z\ndeleted_at: 2026-01-01T00:00:00Z\nmoved_to: OPS-9\n").unwrap();
    std::fs::write(ws.tasks.join("OPS/9.yml"), "title: B\ncreated: 2026-01-01T00:00:00Z\ndeleted_at: 2026-01-01T00:00:00Z\nmoved_to: DEV-2\n").unwrap();
    let out = fails(&ws, &["task", "move", "DEV-2", "--to", "WEB"]);
    assert!(out.contains("loop"), "{out}");
}

fn request(api: &ApiServer, path: &str, body: Value) -> (u16, Value) {
    let response = api.handle_request(&HttpRequest {
        method: if body.is_null() { "GET" } else { "POST" }.into(),
        path: path.split('?').next().unwrap().into(),
        query: path
            .split_once('?')
            .map(|(_, q)| q.split('&').filter_map(|pair| pair.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect())
            .unwrap_or_default(),
        headers: HashMap::new(),
        body: if body.is_null() { Vec::new() } else { serde_json::to_vec(&body).unwrap() },
    });
    (response.status, serde_json::from_slice(&response.body).unwrap_or(Value::Null))
}

#[test]
fn rest_and_mcp_move_and_redirect() {
    let ws = workspace();
    let _env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);

    let (status, body) = request(&api, "/api/tasks/move", json!({"id": "DEV-1", "project": "WEB", "status": "Doing", "dry_run": true}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["to"], "WEB-2");
    assert_eq!(body["data"]["dry_run"], true);
    assert_eq!(body["data"]["task"]["status"], "Doing");
    assert!(!ws.tasks.join("WEB/2.yml").exists());

    let (status, body) = request(&api, "/api/tasks/move", json!({"id": "DEV-1", "project": "WEB", "status": "Doing"}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["task"]["id"], "WEB-2");
    assert_eq!(body["data"]["task"]["moved_from"][0], "DEV-1");

    // GET by the old ID answers with the task under its new ID.
    let (status, body) = request(&api, "/api/tasks/get?id=DEV-1", Value::Null);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["id"], "WEB-2");
    let (status, body) = request(&api, "/api/tasks/update", json!({"id": "DEV-1", "title": "Renamed through the old ID"}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["id"], "WEB-2");
    assert_eq!(yaml(&ws, "WEB/2.yml")["title"], "Renamed through the old ID");

    let (status, body) = request(&api, "/api/tasks/move", json!({"id": "DEV-2", "project": "WEB", "custom_fields": {"owner": "me"}}));
    assert_eq!(status, 400, "{body}");

    let call = |name: &str, arguments: Value| -> Value {
        let line = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        })
        .to_string();
        serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap()
    };
    let resp = call("task_move", json!({"id": "DEV-2", "project": "OPS"}));
    assert!(resp.get("error").is_none(), "{resp}");
    assert!(resp.to_string().contains("OPS-1"), "{resp}");
    assert_eq!(yaml(&ws, "DEV/2.yml")["moved_to"], "OPS-1");
    let resp = call("task_get", json!({"id": "DEV-2"}));
    assert!(resp.to_string().contains("OPS-1"), "{resp}");
}

#[test]
fn sprints_relationships_and_search_follow_moved_tasks() {
    let ws = workspace();
    ok(&ws, &["sprint", "create", "--label", "Now"]);
    ok(&ws, &["sprint", "add", "--sprint", "1", "DEV-1"]);
    ok(&ws, &["task", "relationships", "add", "DEV-2", "DEV-1", "--kind", "depends-on"]);
    ok(&ws, &["task", "move", "DEV-1", "--to", "WEB"]);

    // The sprint file still says DEV-1, but the task is a member as WEB-2.
    let sprint = std::fs::read_to_string(ws.tasks.join("@sprints/1.yml")).unwrap();
    assert!(sprint.contains("DEV-1"), "{sprint}");
    let in_sprint = json_ok(&ws, &["list", "sprint:1"]);
    let ids: Vec<&str> = in_sprint["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["WEB-2"], "{in_sprint}");
    // Adding it again by its new ID does not list it twice.
    let out = ok(&ws, &["sprint", "add", "--sprint", "1", "WEB-2"]);
    let sprint = std::fs::read_to_string(ws.tasks.join("@sprints/1.yml")).unwrap();
    assert!(!sprint.contains("WEB-2"), "{out}\n{sprint}");
    // Removing it by its new ID removes the old entry.
    ok(&ws, &["sprint", "remove", "--sprint", "1", "WEB-2"]);
    let sprint = std::fs::read_to_string(ws.tasks.join("@sprints/1.yml")).unwrap();
    assert!(!sprint.contains("DEV-1"), "{sprint}");

    // DEV-2 still stores DEV-1; the graph treats it as WEB-2 and sees no problem.
    assert_eq!(yaml(&ws, "DEV/2.yml")["relationships"]["depends_on"][0], "DEV-1");
    let check = ok(&ws, &["task", "relationships", "check"]);
    assert!(!check.contains("missing") && !check.contains("deleted"), "{check}");
    let deps = ok(&ws, &["task", "relationships", "DEV-2"]);
    assert!(deps.contains("- WEB-2") && !deps.contains("DEV-1"), "{deps}");

    // Searching the old ID finds the moved task, not the stub.
    let found = json_ok(&ws, &["list", "DEV-1"]);
    let ids: Vec<&str> = found["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids.first(), Some(&"WEB-2"), "{found}");
    assert!(!ids.contains(&"DEV-1"));
    // The trash does not show the stub either.
    let trash = json_ok(&ws, &["list", "--deleted"]);
    assert_eq!(trash["tasks"].as_array().unwrap().len(), 0, "{trash}");
}

#[test]
fn history_spans_the_move_and_hand_moves_can_be_recorded() {
    let ws = workspace();
    let root = ws.tasks.parent().unwrap();
    init_repo(root);
    git(root, &["config", "core.hooksPath", "/dev/null"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "DEV-1 initial"]);
    ok(&ws, &["status", "DEV-1", "Done"]);
    git(root, &["commit", "-q", "-am", "DEV-1 done"]);
    ok(&ws, &["task", "move", "DEV-1", "--to", "WEB"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "Move DEV-1 to WEB"]);

    let history = json_ok(&ws, &["task", "history", "WEB-2"]);
    let text = history.to_string();
    for message in ["DEV-1 initial", "DEV-1 done", "Move DEV-1 to WEB"] {
        assert!(text.contains(message), "{message}: {text}");
    }
    // The old ID shows the same history.
    assert_eq!(json_ok(&ws, &["task", "history", "DEV-1"])["items"], history["items"]);

    // A move made by hand: the file is renamed outside LoTaR.
    std::fs::rename(ws.tasks.join("DEV/3.yml"), ws.tasks.join("OPS/7.yml")).unwrap();
    let out = fails(&ws, &["task", "move", "DEV-2", "--record", "OPS-7"]);
    assert!(out.contains("still exists"), "{out}");
    let out = ok(&ws, &["task", "move", "DEV-3", "--record", "OPS-7"]);
    assert!(out.contains("Recorded the move of DEV-3 to OPS-7"), "{out}");
    assert_eq!(yaml(&ws, "DEV/3.yml")["moved_to"], "OPS-7");
    assert_eq!(yaml(&ws, "OPS/7.yml")["moved_from"][0], "DEV-3");
    let again = ok(&ws, &["task", "move", "DEV-3", "--record", "OPS-7"]);
    assert!(again.contains("already redirects"), "{again}");
    let out = ok(&ws, &["status", "DEV-3", "Done"]);
    assert!(out.contains("OPS-7"), "{out}");
}

/// Every file under the tasks folder with its content, lock files left out.
fn files(ws: &Workspace) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let mut folders = vec![ws.tasks.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.push((path.clone(), String::new()));
                folders.push(path);
            } else if path.extension().is_some_and(|ext| ext == "yml") {
                found.push((path.clone(), std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

/// DEV-1921: macOS finds the folder `WEB` as `web` too, and the redirect was
/// saved with the spelling typed.
#[test]
fn the_target_project_may_be_typed_in_any_case() {
    let ws = workspace();
    let preview = json_ok(&ws, &["task", "move", "DEV-1", "--to", "web", "--dry-run"]);
    assert_eq!(preview["moved"][0]["to"], "WEB-2");

    let out = ok(&ws, &["task", "move", "DEV-1", "--to", "web"]);
    assert!(out.contains("Moved DEV-1 to WEB-2"), "{out}");
    let (stub, moved) = (yaml(&ws, "DEV/1.yml"), yaml(&ws, "WEB/2.yml"));
    assert_eq!(stub["moved_to"], "WEB-2");
    for task in [&stub, &moved] {
        let change = &task["history"].as_sequence().unwrap().last().unwrap()["changes"][0];
        assert_eq!((change["field"].as_str(), change["new"].as_str()), (Some("moved"), Some("WEB-2")));
    }
    assert!(ok(&ws, &["show", "DEV-1"]).contains("WEB-2"));
    // Back again, onto its own stub.
    let out = ok(&ws, &["task", "move", "DEV-1", "--to", "dev"]);
    assert!(out.contains("Moved WEB-2 to DEV-1"), "{out}");
}

#[test]
fn a_move_to_the_same_or_an_unknown_project_writes_nothing() {
    let ws = workspace();
    let before = files(&ws);
    // Waited for its own lock before.
    let out = fails(&ws, &["task", "move", "DEV-3", "--to", "dev"]);
    assert!(out.contains("already in project 'DEV'"), "{out}");
    for unknown in ["nope", "../WEB", "WE"] {
        let out = fails(&ws, &["task", "move", "DEV-3", "--to", unknown]);
        assert!(out.contains(&format!("'{unknown}'")), "{out}");
    }
    assert_eq!(files(&ws), before);
}

#[test]
fn rest_and_mcp_take_the_target_project_in_any_case() {
    let ws = workspace();
    let _env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    for dry_run in [true, false] {
        let (status, body) = request(&api, "/api/tasks/move", json!({"id": "DEV-1", "project": "web", "dry_run": dry_run}));
        assert_eq!((status, &body["data"]["to"]), (200, &json!("WEB-2")), "{body}");
        assert_eq!(body["data"]["task"]["id"], "WEB-2");
    }
    let (status, body) = request(&api, "/api/tasks/get?id=DEV-1", Value::Null);
    assert_eq!((status, &body["data"]["id"]), (200, &json!("WEB-2")), "{body}");
    let (status, body) = request(&api, "/api/tasks/move", json!({"id": "DEV-2", "project": "dev"}));
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("already in project 'DEV'"), "{body}");

    let line = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": "task_move", "arguments": {"id": "DEV-2", "project": "ops"}}
    });
    let resp = lotar::mcp::server::handle_json_line(&line.to_string());
    assert!(resp.contains("OPS-1") && !resp.contains("ops-1"), "{resp}");
    assert_eq!(yaml(&ws, "DEV/2.yml")["moved_to"], "OPS-1");
}

#[test]
fn record_takes_ids_in_any_case_and_repairs_a_redirect_to_a_missing_ticket() {
    let ws = workspace();
    std::fs::rename(ws.tasks.join("DEV/3.yml"), ws.tasks.join("OPS/7.yml")).unwrap();
    let out = ok(&ws, &["task", "move", "dev-3", "--record", "ops-7"]);
    assert!(out.contains("Recorded the move of DEV-3 to OPS-7"), "{out}");
    assert_eq!(yaml(&ws, "DEV/3.yml")["moved_to"], "OPS-7");
    assert_eq!(yaml(&ws, "OPS/7.yml")["moved_from"][0], "DEV-3");

    // As the bug left it: the stub names an ID no ticket has. The rest of
    // the stub, such as its remote issue, stays.
    let path = ws.tasks.join("DEV/3.yml");
    let broken = std::fs::read_to_string(&path).unwrap().replace("OPS-7", "OPS-77") + "references:\n- github: acme/app#4\n";
    std::fs::write(&path, broken).unwrap();
    fails(&ws, &["show", "DEV-3"]);
    let out = ok(&ws, &["task", "move", "DEV-3", "--record", "OPS-7"]);
    assert!(out.contains("Recorded the move of DEV-3 to OPS-7"), "{out}");
    let stub = yaml(&ws, "DEV/3.yml");
    assert_eq!(stub["moved_to"], "OPS-7");
    assert_eq!(stub["references"][0]["github"], "acme/app#4");
    assert_eq!(stub["history"].as_sequence().unwrap().last().unwrap()["changes"][0]["new"], "OPS-7");
    assert_eq!(yaml(&ws, "OPS/7.yml")["moved_from"].as_sequence().unwrap().len(), 1);
    assert!(ok(&ws, &["show", "DEV-3"]).contains("OPS-7"));

    // An empty `moved_to` is no redirect: the ticket is not overwritten.
    let live = std::fs::read_to_string(ws.tasks.join("DEV/2.yml")).unwrap() + "moved_to: ''\n";
    std::fs::write(ws.tasks.join("DEV/2.yml"), &live).unwrap();
    let out = fails(&ws, &["task", "move", "DEV-2", "--record", "WEB-1"]);
    assert!(out.contains("still exists"), "{out}");

    // A redirect to a ticket that exists stays, and a missing target is refused.
    let before = files(&ws);
    let out = fails(&ws, &["task", "move", "DEV-3", "--record", "WEB-1"]);
    assert!(out.contains("already redirects to 'OPS-7'"), "{out}");
    for missing in ["ops-99", "nope-1"] {
        fails(&ws, &["task", "move", "DEV-9", "--record", missing]);
    }
    assert_eq!(files(&ws), before);
}

/// DEV-2012: every read shows the current ID of a linked ticket that moved,
/// each ticket once per kind, and writes nothing.
#[test]
fn relationships_and_lists_show_the_current_id_of_moved_links() {
    let ws = workspace();
    ok(&ws, &["task", "move", "DEV-1", "--to", "WEB"]);
    ok(&ws, &["task", "move", "DEV-3", "--to", "WEB"]);
    let file = ws.tasks.join("DEV/2.yml");
    let mut stored = std::fs::read_to_string(&file).unwrap();
    stored.push_str(
        "relationships:\n  parent: DEV-1\n  duplicate_of: DEV-3\n  depends_on: [DEV-1, WEB-2, DEV-99, 'elsewhere:DEV-1']\n  blocks: [DEV-1]\n  related: [WEB-3, DEV-3]\n  children: [DEV-3]\n  fixes: [DEV-1]\n",
    );
    std::fs::write(&file, &stored).unwrap();
    let expected = json!({
        "parent": "WEB-2",
        "duplicate_of": "WEB-3",
        "depends_on": ["WEB-2", "DEV-99", "elsewhere:DEV-1"],
        "blocks": ["WEB-2"],
        "related": ["WEB-3"],
        "children": ["WEB-3"],
        "fixes": ["WEB-2"],
    });

    // The command sorts each kind.
    let mut sorted = expected.clone();
    sorted["depends_on"] = json!(["DEV-99", "WEB-2", "elsewhere:DEV-1"]);
    assert_eq!(json_ok(&ws, &["task", "relationships", "DEV-2"])["relationships"], sorted);
    let text = ok(&ws, &["task", "relationships", "DEV-2"]);
    assert!(text.contains("parent: WEB-2") && text.contains("duplicate-of: WEB-3") && text.contains("- DEV-99"), "{text}");
    assert_eq!(text.matches("- WEB-3").count(), 2, "once in related, once in children: {text}");
    assert!(!text.contains("- DEV-1") && !text.contains("DEV-3"), "{text}");
    let kind = json_ok(&ws, &["task", "relationships", "DEV-2", "--kind", "related"]);
    assert_eq!(kind["relationships"], json!({"related": ["WEB-3"]}));
    let kind = ok(&ws, &["task", "relationships", "DEV-2", "--kind", "fixes"]);
    assert!(kind.contains("- WEB-2") && !kind.contains("DEV-1"), "{kind}");

    let _env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let of_task =
        |tasks: &Value| -> Value { tasks.as_array().unwrap().iter().find(|task| task["id"] == "DEV-2").expect("DEV-2 is listed")["relationships"].clone() };
    for path in ["/api/tasks/list", "/api/tasks/list?ids=DEV-2"] {
        let (status, body) = request(&api, path, Value::Null);
        assert_eq!(status, 200, "{body}");
        assert_eq!(of_task(&body["data"]["tasks"]), expected, "{path}");
    }
    let (_, single) = request(&api, "/api/tasks/get?id=DEV-2", Value::Null);
    assert_eq!(single["data"]["relationships"], expected);

    let call = |name: &str, arguments: Value| -> Value {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}).to_string();
        let answer: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap();
        serde_json::from_str(answer["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    assert_eq!(of_task(&call("task_list", json!({}))["tasks"]), expected);

    assert_eq!(std::fs::read_to_string(&file).unwrap(), stored, "a read rewrites no ticket");
}

/// DEV-2014: the release lists, the answers to ticket changes and their events
/// show the current ID of a linked ticket that moved; the files and the
/// history keep what was stored.
#[test]
fn release_lists_and_change_answers_show_the_current_id_of_moved_links() {
    let ws = workspace();
    ok(&ws, &["release", "create", "1.0.0"]);
    ok(&ws, &["task", "move", "DEV-1", "--to", "WEB"]);
    let links = "relationships:\n  depends_on: [DEV-1]\n  related: [DEV-1, WEB-2]\n";
    let expected = json!({"depends_on": ["WEB-2"], "related": ["WEB-2"]});
    let backlog_file = ws.tasks.join("DEV/2.yml");
    let released_file = ws.tasks.join("DEV/3.yml");
    for (file, more) in [(&backlog_file, ""), (&released_file, "releases: [1]\n")] {
        let stored = std::fs::read_to_string(file).unwrap();
        std::fs::write(file, format!("{stored}{links}{more}")).unwrap();
    }
    let before = [&backlog_file, &released_file].map(|file| std::fs::read_to_string(file).unwrap());
    let of_task = |tasks: &Value, id: &str| -> Value {
        tasks.as_array().unwrap().iter().find(|task| task["id"] == id).unwrap_or_else(|| panic!("{id} is listed: {tasks}"))["relationships"].clone()
    };

    assert_eq!(of_task(&json_ok(&ws, &["release", "backlog"])["tasks"], "DEV-2"), expected);
    assert_eq!(of_task(&json_ok(&ws, &["release", "show", "1.0.0"])["tasks"], "DEV-3"), expected);

    let _env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let (_, body) = request(&api, "/api/releases/backlog", Value::Null);
    assert_eq!(of_task(&body["data"]["tasks"], "DEV-2"), expected);
    let (_, body) = request(&api, "/api/releases/get?release=1", Value::Null);
    assert_eq!(of_task(&body["data"]["tasks"], "DEV-3"), expected);

    let call = |name: &str, arguments: Value| -> Value {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}).to_string();
        let answer: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap();
        let text = answer["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{name}: {answer}"));
        serde_json::from_str(text).unwrap()
    };
    assert_eq!(of_task(&call("release_backlog", json!({}))["tasks"], "DEV-2"), expected);
    assert_eq!(of_task(&call("release_get", json!({"release": "1.0.0"}))["tasks"], "DEV-3"), expected);
    assert_eq!([&backlog_file, &released_file].map(|file| std::fs::read_to_string(file).unwrap()), before, "a read rewrites no ticket");

    // Every change, its answer and its event.
    let events = lotar::api_events::subscribe();
    let changes = [
        ("/api/tasks/update", json!({"id": "DEV-2", "title": "Renamed"}), true),
        ("/api/tasks/update", json!({"id": "DEV-2", "title": "Renamed"}), false),
        ("/api/tasks/comment", json!({"id": "DEV-2", "text": "Said"}), true),
        ("/api/tasks/comment/update", json!({"id": "DEV-2", "index": 0, "text": "Said again"}), true),
        ("/api/tasks/comment/delete", json!({"id": "DEV-2", "index": 0}), true),
        ("/api/tasks/comment/restore", json!({"id": "DEV-2", "index": 0}), true),
        ("/api/tasks/references/link/add", json!({"id": "DEV-2", "url": "https://example.com/a"}), true),
        ("/api/tasks/references/link/remove", json!({"id": "DEV-2", "url": "https://example.com/a"}), true),
        ("/api/tasks/archive", json!({"id": "DEV-2"}), true),
        ("/api/tasks/unarchive", json!({"id": "DEV-2"}), true),
    ];
    for (path, body, event) in changes {
        let (status, answer) = request(&api, path, body);
        assert_eq!(status, 200, "{path}: {answer}");
        let task = if answer["data"]["task"].is_object() { &answer["data"]["task"] } else { &answer["data"] };
        assert_eq!(task["relationships"], expected, "{path}: {answer}");
        let sent: Vec<Value> = events.try_iter().filter(|event| event.kind == "task_updated" && event.data["id"] == "DEV-2").map(|event| event.data).collect();
        assert_eq!(!sent.is_empty(), event, "{path}");
        assert!(sent.iter().all(|task| task["relationships"] == expected), "{path}: {sent:?}");
    }

    // A linked ticket's own change reaches its counterpart, sent as an event too.
    let (status, answer) = request(&api, "/api/tasks/update", json!({"id": "WEB-1", "relationships": {"blocks": ["DEV-2"]}}));
    assert_eq!(status, 200, "{answer}");
    let counterpart = events.try_iter().filter(|event| event.kind == "task_updated" && event.data["id"] == "DEV-2").last().expect("DEV-2's event");
    assert_eq!(counterpart.data["relationships"], json!({"depends_on": ["WEB-2", "WEB-1"], "related": ["WEB-2"]}));

    let (status, answer) = request(&api, "/api/tasks/move", json!({"id": "DEV-3", "project": "OPS"}));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["data"]["task"]["relationships"], expected);

    let stored = std::fs::read_to_string(&backlog_file).unwrap();
    assert!(stored.contains("- DEV-1\n"), "the file keeps the stored ID: {stored}");
    // Taking the old link away records it as it was stored.
    let (_, answer) = request(&api, "/api/tasks/update", json!({"id": "DEV-2", "relationships": {"depends_on": ["WEB-1"], "related": []}}));
    let history = answer["data"]["history"].to_string();
    assert!(history.contains("DEV-1"), "{history}");
}

/// DEV-2014, DEV-2027: a rule that names a moved ticket's earlier ID still
/// matches, though the answer to the change names the current one.
#[test]
fn rules_still_match_the_earlier_id_of_a_moved_link() {
    let ws = workspace();
    std::fs::write(
        ws.tasks.join("automation.yml"),
        "automation:\n  rules:\n    - name: Linked\n      when:\n        related: DEV-1\n      on:\n        updated:\n          comment: rule saw an update\n        commented:\n          comment: rule saw a comment\n",
    )
    .unwrap();
    ok(&ws, &["task", "move", "DEV-1", "--to", "WEB"]);
    let file = ws.tasks.join("DEV/2.yml");
    let stored = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{stored}relationships:\n  related: [DEV-1]\n")).unwrap();
    let _env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let runs = |text: &str| std::fs::read_to_string(&file).unwrap().matches(text).count();
    // Each change with how often it ran the update and comment rules.
    for (path, body, updates, comments) in [
        ("/api/tasks/update", json!({"id": "DEV-2", "title": "Renamed"}), 1, 0),
        ("/api/tasks/references/link/add", json!({"id": "DEV-2", "url": "https://example.com/a"}), 1, 0),
        ("/api/tasks/comment", json!({"id": "DEV-2", "text": "Which?", "question": {"options": [{"key": "a", "label": "A"}]}}), 0, 1),
        ("/api/tasks/comment", json!({"id": "DEV-2", "text": "", "answer": {"choice": ["a"]}}), 0, 1),
    ] {
        let (status, answer) = request(&api, path, body);
        assert_eq!(status, 200, "{path}: {answer}");
        let task = if answer["data"]["task"].is_object() { &answer["data"]["task"] } else { &answer["data"] };
        assert_eq!(task["relationships"], json!({"related": ["WEB-2"]}), "{path}: {answer}");
        assert_eq!((runs("rule saw an update"), runs("rule saw a comment")), (updates, comments), "{path}");
        // A rule's comment that repeats a recent one is left out.
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace("rule saw", "earlier rule saw").replace("saw a", "had a")).unwrap();
    }
}

/// DEV-2012: a list doesn't search the project's folders once per linked
/// ticket, archived ones included.
#[test]
fn a_list_searches_the_folders_once_however_many_links_it_shows() {
    use lotar::storage::layout::entries_read;
    let ws = workspace();
    let archived: Vec<String> = (100..140).map(|num| format!("DEV-{num}")).collect();
    for num in 100..140 {
        write_task(&ws.tasks.join(format!("DEV/@archive/{num}.yml")), "Old", "Done");
    }
    let file = ws.tasks.join("DEV/2.yml");
    let task = std::fs::read_to_string(&file).unwrap();
    let _env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let cost_of = |links: &[String]| {
        std::fs::write(&file, format!("{task}relationships:\n  related: [{}]\n", links.join(", "))).unwrap();
        let before = entries_read();
        let (status, body) = request(&api, "/api/tasks/list?ids=DEV-2", Value::Null);
        let cost = entries_read() - before;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["data"]["tasks"][0]["relationships"]["related"], json!(links));
        cost
    };
    assert_eq!(cost_of(&archived[..1]), cost_of(&archived), "folder entries read for 1 and for 40 links");
}

/// DEV-2065: every preview of one command promised the same next number.
#[test]
fn a_dry_run_of_several_tasks_shows_the_ids_the_move_gives() {
    let ws = workspace();
    // WEB-2 goes to DEV-4, so moving it back takes the number 2 again.
    write_task(&ws.tasks.join("WEB/2.yml"), "Returning", "Backlog");
    ok(&ws, &["task", "move", "WEB-2", "--to", "DEV", "--status", "Todo"]);
    // WEB has no field `zone`, so DEV-2 can't move.
    let refused = ws.tasks.join("DEV/2.yml");
    let content = std::fs::read_to_string(&refused).unwrap();
    std::fs::write(&refused, format!("{content}custom_fields:\n  zone: north\n")).unwrap();

    let answer = |args: &[&str]| -> Value {
        let out = lotar(&ws).args(["--format", "json", "task", "move", "--to", "WEB"]).args(args).output().unwrap();
        assert!(!out.status.success(), "DEV-2 is refused");
        let text = String::from_utf8(out.stdout).unwrap();
        serde_json::from_str(text.lines().find(|line| line.starts_with('{')).unwrap()).unwrap()
    };
    let named = ["DEV-1", "DEV-2", "DEV-4", "DEV-3"];
    let selected = ["--select", "project=DEV"];
    let before = files(&ws);
    let preview = answer(&[&named[..], &["--dry-run"]].concat());
    let preview_selected = answer(&[&selected[..], &["--dry-run"]].concat());
    let text = fails(&ws, &[&["task", "move", "--to", "WEB", "--dry-run"], &named[..]].concat());
    assert!(files(&ws) == before, "a dry run writes nothing");

    let ids = |answer: &Value| -> Vec<(String, String)> {
        let id = |value: &Value| value.as_str().unwrap().to_string();
        answer["moved"].as_array().unwrap().iter().map(|m| (id(&m["from"]), id(&m["to"]))).collect()
    };
    let expected = [("DEV-1", "WEB-3"), ("DEV-4", "WEB-2"), ("DEV-3", "WEB-4")].map(|(from, to)| (from.to_string(), to.to_string()));
    assert_eq!(ids(&preview), expected);
    for (from, to) in &expected {
        assert!(text.contains(&format!("DRY RUN: Would move {from} to {to}")), "{text}");
    }
    assert!(text.contains("Cannot move DEV-2: "), "{text}");

    // The real command, on a copy of the same files for each way to name them.
    let moved = answer(&named);
    assert_eq!(ids(&moved), expected);
    assert_eq!(moved["failed"], preview["failed"]);
    std::fs::remove_dir_all(&ws.tasks).unwrap();
    for (path, content) in &before {
        if path.extension().is_some_and(|ext| ext == "yml") {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
    }
    let moved = answer(&selected);
    assert_eq!(ids(&moved).len(), 3);
    assert_eq!(ids(&moved), ids(&preview_selected));
    assert_eq!(moved["failed"], preview_selected["failed"]);
}
