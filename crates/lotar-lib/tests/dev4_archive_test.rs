//! DEV-4: tasks may sit in any subfolder of their project folder, and
//! `<project>/@archive` holds archived, read-only tasks.

use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;

struct Workspace {
    _tmp: tempfile::TempDir,
    tasks: PathBuf,
}

fn workspace() -> Workspace {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("RS")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: RS\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
    for (num, status) in [(1, "Done"), (2, "Todo"), (3, "Todo")] {
        write_task(&tasks.join("RS").join(format!("{num}.yml")), num, status);
    }
    Workspace { _tmp: tmp, tasks }
}

fn write_task(path: &Path, num: u64, status: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        format!("title: Task {num}\nstatus: {status}\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\n"),
    )
    .unwrap();
}

fn lotar(ws: &Workspace) -> assert_cmd::Command {
    let mut cmd = silent_in(ws.tasks.parent().unwrap());
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks);
    cmd
}

fn json_ok(ws: &Workspace, args: &[&str]) -> Value {
    let mut all = vec!["--format", "json"];
    all.extend_from_slice(args);
    let out = lotar(ws).output_of(&all);
    assert!(out.status.success(), "{args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

fn listed(ws: &Workspace, query: &[&str]) -> Vec<String> {
    let mut args = vec!["list"];
    args.extend_from_slice(query);
    json_ok(ws, &args)["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_string())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn files(ws: &Workspace) -> Vec<String> {
    let mut found: Vec<String> = walk(&ws.tasks.join("RS"))
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "yml") && !p.ends_with("config.yml"))
        .map(|p| p.strip_prefix(ws.tasks.join("RS")).unwrap().to_string_lossy().into_owned())
        .collect();
    found.sort();
    found
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[test]
fn nested_folders_are_found_and_numbers_are_never_reused() {
    let ws = workspace();
    let rs = ws.tasks.join("RS");
    std::fs::create_dir_all(rs.join("web/deep")).unwrap();
    std::fs::rename(rs.join("2.yml"), rs.join("web/deep/2.yml")).unwrap();
    // The highest number lives in the archive; it must still be reserved.
    write_task(&rs.join("@archive/2025/9.yml"), 9, "Done");
    // Ignored folders.
    write_task(&rs.join("@attachments/50.yml"), 50, "Todo");
    write_task(&rs.join(".hidden/51.yml"), 51, "Todo");

    assert_eq!(listed(&ws, &[]), ["RS-1", "RS-2", "RS-3"]);
    assert_eq!(listed(&ws, &["archived=yes"]), ["RS-9"]);

    // Lookups by ID find nested tasks, and edits write back in place.
    json_ok(&ws, &["status", "RS-2", "Done"]);
    let nested = std::fs::read_to_string(rs.join("web/deep/2.yml")).unwrap();
    assert!(nested.contains("status: Done"), "{nested}");
    assert!(!rs.join("2.yml").exists());

    let added = json_ok(&ws, &["add", "Four", "-p", "RS"]);
    let added_id = added["task"]["id"].as_str().or_else(|| added["id"].as_str()).unwrap().to_string();
    assert_eq!(added_id, "RS-10");
    assert!(rs.join("10.yml").exists());
}

#[test]
fn a_number_stored_twice_is_listed_once_and_refused() {
    let ws = workspace();
    let rs = ws.tasks.join("RS");
    write_task(&rs.join("copy/3.yml"), 3, "Todo");

    let mut cmd = common::lotar_cmd().unwrap();
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks);
    cmd.env_remove("LOTAR_TEST_SILENT");
    cmd.current_dir(ws.tasks.parent().unwrap());
    let out = cmd.args(["--format", "json", "list"]).output().unwrap();
    assert!(out.status.success());
    let ids: Vec<String> =
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(ids.iter().filter(|id| *id == "RS-3").count(), 1, "{ids:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("RS-3 is stored in more than one file"), "{}", String::from_utf8_lossy(&out.stderr));

    let out = lotar(&ws).output_of(&["status", "RS-3", "Done"]);
    assert!(!out.status.success());
    let message = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(message.contains("copy"), "{message}");
    assert!(!std::fs::read_to_string(rs.join("3.yml")).unwrap().contains("Done"));
}

#[test]
fn archive_and_unarchive_from_the_cli() {
    let ws = workspace();
    let rs = ws.tasks.join("RS");
    std::fs::create_dir_all(rs.join("web")).unwrap();
    std::fs::rename(rs.join("3.yml"), rs.join("web/3.yml")).unwrap();

    // Dry run moves nothing.
    let preview = json_ok(&ws, &["task", "archive", "--select", "status:done", "-n"]);
    assert_eq!(preview["changed"], json!(["RS-1"]));
    assert_eq!(files(&ws), ["1.yml", "2.yml", "web/3.yml"]);

    json_ok(&ws, &["task", "archive", "--select", "status:done"]);
    let by_id = json_ok(&ws, &["task", "archive", "RS-3", "RS-1"]);
    assert_eq!(by_id["changed"], json!(["RS-3"]));
    assert_eq!(by_id["unchanged"], json!(["RS-1"]));
    assert_eq!(files(&ws), ["2.yml", "@archive/1.yml", "@archive/web/3.yml"]);

    assert_eq!(listed(&ws, &[]), ["RS-2"]);
    assert_eq!(listed(&ws, &["archived=yes"]), ["RS-1", "RS-3"]);
    let all = json_ok(&ws, &["list", "archived=all"]);
    let flags: HashMap<String, bool> =
        all["tasks"].as_array().unwrap().iter().map(|t| (t["id"].as_str().unwrap().to_string(), t["archived"].as_bool().unwrap_or(false))).collect();
    assert!(flags["RS-1"]);
    assert!(!flags["RS-2"]);

    // Read-only until forced.
    let out = lotar(&ws).output_of(&["status", "RS-1", "Todo"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("archived and read-only"));
    let out = lotar(&ws).output_of(&["task", "delete", "RS-1", "-y"]);
    assert!(!out.status.success());
    json_ok(&ws, &["--force-archived", "comment", "RS-1", "-m", "forced note"]);
    let stored = std::fs::read_to_string(rs.join("@archive/1.yml")).unwrap();
    assert!(stored.contains("forced note"), "{stored}");
    assert!(stored.contains("field: archived"), "{stored}");
    let modified_line = |text: &str| text.lines().find(|line| line.starts_with("modified:")).unwrap().to_string();
    let before_unarchive = modified_line(&stored);

    // Unarchive brings files back to where they came from.
    json_ok(&ws, &["task", "unarchive", "--select", "status:todo"]);
    json_ok(&ws, &["task", "unarchive", "RS-1"]);
    assert_eq!(files(&ws), ["1.yml", "2.yml", "web/3.yml"]);
    let stored = std::fs::read_to_string(rs.join("1.yml")).unwrap();
    assert!(stored.contains("field: unarchived"), "{stored}");
    assert_eq!(modified_line(&stored), before_unarchive, "unarchive must not change modified");
    let untouched = std::fs::read_to_string(rs.join("web/3.yml")).unwrap();
    assert!(untouched.contains("modified: 2026-01-01"), "archive must not change modified: {untouched}");
    json_ok(&ws, &["status", "RS-1", "Todo"]);

    let out = lotar(&ws).output_of(&["task", "archive"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--select"));
}

#[test]
fn unarchive_checks_the_current_config() {
    let ws = workspace();
    json_ok(&ws, &["task", "archive", "RS-1"]);
    // Retiring "Done" is not blocked by the archived task...
    std::fs::write(ws.tasks.join("config.yml"), "default:\n  project: RS\nissue:\n  states: [Todo, InProgress, Closed]\n").unwrap();
    // ...but bringing it back with a retired status is refused.
    let out = lotar(&ws).output_of(&["task", "unarchive", "RS-1"]);
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(format!("{stdout}{stderr}").contains("cannot unarchive"), "{stdout}{stderr}");
    assert!(ws.tasks.join("RS/@archive/1.yml").exists());
}

#[test]
fn automation_action_archives_the_task() {
    let ws = workspace();
    std::fs::write(
        ws.tasks.join("automation.yml"),
        "automation:\n  rules:\n    - name: Archive done work\n      when:\n        status: Done\n      on:\n        updated:\n          comment: archiving\n          archive: true\n",
    )
    .unwrap();
    json_ok(&ws, &["status", "RS-2", "Done"]);
    let archived = ws.tasks.join("RS/@archive/2.yml");
    assert!(archived.exists(), "{:?}", files(&ws));
    assert!(std::fs::read_to_string(archived).unwrap().contains("archiving"));
}

fn request(api: &ApiServer, method: &str, path: &str, query: &[(&str, &str)], body: Value) -> (u16, Value) {
    let response = api.handle_request(&HttpRequest {
        method: method.into(),
        path: path.into(),
        query: query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        headers: HashMap::new(),
        body: serde_json::to_vec(&body).unwrap(),
    });
    let value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
    (response.status, value)
}

#[test]
fn rest_and_mcp_archive_with_force() {
    let ws = workspace();
    let _env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);

    let (status, body) = request(&api, "POST", "/api/tasks/archive", &[], json!({"id": "RS-2"}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["archived"], true);
    assert!(ws.tasks.join("RS/@archive/2.yml").exists());

    let ids = |query: &[(&str, &str)]| {
        let (status, body) = request(&api, "GET", "/api/tasks/list", query, Value::Null);
        assert_eq!(status, 200, "{body}");
        let mut ids: Vec<String> =
            body["data"].as_array().or_else(|| body["data"]["tasks"].as_array()).unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect();
        ids.sort();
        ids
    };
    assert_eq!(ids(&[]), ["RS-1", "RS-3"]);
    assert_eq!(ids(&[("archived", "yes")]), ["RS-2"]);
    assert_eq!(ids(&[("query", "archived=all")]), ["RS-1", "RS-2", "RS-3"]);

    let (status, body) = request(&api, "GET", "/api/tasks/get", &[("id", "RS-2")], Value::Null);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["archived"], true);

    let update = json!({"id": "RS-2", "title": "Renamed"});
    let (status, body) = request(&api, "POST", "/api/tasks/update", &[], update.clone());
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("archived and read-only"), "{body}");
    let (status, body) = request(&api, "POST", "/api/tasks/update", &[("force_archived", "true")], update);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["title"], "Renamed");

    // MCP: the same rules through tools/call.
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
    let is_error = |resp: &Value| resp.get("error").is_some() || resp["result"]["isError"].as_bool() == Some(true);
    let resp = call("task_archive", json!({"id": "RS-3"}));
    assert!(!is_error(&resp), "{resp}");
    assert!(ws.tasks.join("RS/@archive/3.yml").exists());

    let patch = json!({"id": "RS-3", "patch": {"title": "Via MCP"}});
    let resp = call("task_update", patch.clone());
    assert!(is_error(&resp), "{resp}");
    assert!(resp.to_string().contains("archived and read-only"), "{resp}");
    let mut forced = patch;
    forced["force_archived"] = json!(true);
    let resp = call("task_update", forced);
    assert!(!is_error(&resp), "{resp}");

    let resp = call("task_list", json!({"archived": "yes"}));
    let text = resp["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("RS-2") && text.contains("RS-3"), "{resp}");
    assert!(!text.contains("\"RS-1\""), "{resp}");

    let resp = call("task_unarchive", json!({"id": "RS-3"}));
    assert!(!is_error(&resp), "{resp}");
    assert!(ws.tasks.join("RS/3.yml").exists());
    let (status, _) = request(&api, "POST", "/api/tasks/unarchive", &[], json!({"id": "RS-2"}));
    assert_eq!(status, 200);
    assert!(ws.tasks.join("RS/2.yml").exists());
}

/// DEV-2033: a ticket file with a leftover conflict marker; returns its content.
fn make_unreadable(path: &Path) -> String {
    let broken = format!("{}<<<<<<< HEAD\n", std::fs::read_to_string(path).unwrap());
    std::fs::write(path, &broken).unwrap();
    broken
}

#[test]
fn an_unreadable_ticket_is_refused_before_it_moves() {
    let ws = workspace();
    let rs = ws.tasks.join("RS");
    let broken = make_unreadable(&rs.join("2.yml"));
    let refused = |args: &[&str], file: &str| {
        let mut all = vec!["--format", "json", "task"];
        all.extend_from_slice(args);
        let out = lotar(&ws).output_of(&all);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        let body: Value = serde_json::Deserializer::from_slice(&out.stdout).into_iter().next().unwrap().unwrap();
        assert_eq!(body["failed"].as_array().unwrap().len(), 1, "{body}");
        assert_eq!(body["failed"][0]["id"], "RS-2", "{body}");
        let error = body["failed"][0]["error"].as_str().unwrap().to_string();
        assert!(error.contains(file) && error.contains("can't be read") && error.contains("repair the file first"), "{error}");
        (body["changed"].clone(), error)
    };

    let (changed, preview) = refused(&["archive", "RS-2", "--dry-run"], "2.yml");
    assert_eq!(changed, json!([]));
    let (changed, error) = refused(&["archive", "RS-2"], "2.yml");
    assert_eq!(changed, json!([]));
    assert_eq!(preview, error);
    assert!(!rs.join("@archive").exists());

    // The readable tickets of the same command are still archived.
    let (changed, _) = refused(&["archive", "RS-1", "RS-2", "RS-3"], "2.yml");
    assert_eq!(changed, json!(["RS-1", "RS-3"]));
    assert_eq!(files(&ws), ["2.yml", "@archive/1.yml", "@archive/3.yml"]);
    assert_eq!(std::fs::read_to_string(rs.join("2.yml")).unwrap(), broken);

    std::fs::rename(rs.join("2.yml"), rs.join("@archive/2.yml")).unwrap();
    let (_, preview) = refused(&["unarchive", "RS-2", "--dry-run"], "2.yml");
    let (changed, error) = refused(&["unarchive", "RS-2", "RS-1"], "2.yml");
    assert_eq!(changed, json!(["RS-1"]));
    assert_eq!(preview, error);
    assert_eq!(files(&ws), ["1.yml", "@archive/2.yml", "@archive/3.yml"]);
    assert_eq!(std::fs::read_to_string(rs.join("@archive/2.yml")).unwrap(), broken);
}

#[test]
fn rest_and_mcp_refuse_an_unreadable_ticket_before_it_moves() {
    let ws = workspace();
    let rs = ws.tasks.join("RS");
    make_unreadable(&rs.join("2.yml"));
    std::fs::write(
        ws.tasks.join("automation.yml"),
        "automation:\n  rules:\n    - name: Note archived work\n      on:\n        archived:\n          run: touch rule-ran\n",
    )
    .unwrap();
    let _env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let refused = |verb: &str| {
        let (status, body) = request(&api, "POST", &format!("/api/tasks/{verb}"), &[], json!({"id": "RS-2"}));
        assert_eq!(status, 400, "{body}");
        assert!(body.to_string().contains("can't be read"), "{body}");
        let line = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": format!("task_{verb}"), "arguments": {"id": "RS-2"}}
        });
        let answer = lotar::mcp::server::handle_json_line(&line.to_string());
        assert!(answer.contains("can't be read"), "{answer}");
    };

    refused("archive");
    assert_eq!(files(&ws), ["1.yml", "2.yml", "3.yml"]);
    assert!(!rs.join("@archive").exists());
    let rule_ran = ws.tasks.parent().unwrap().join("rule-ran");
    assert!(!rule_ran.exists());
    // The rule does run for a readable ticket.
    let (status, body) = request(&api, "POST", "/api/tasks/archive", &[], json!({"id": "RS-1"}));
    assert_eq!(status, 200, "{body}");
    assert!(rule_ran.exists());

    std::fs::rename(rs.join("2.yml"), rs.join("@archive/2.yml")).unwrap();
    refused("unarchive");
    assert_eq!(files(&ws), ["3.yml", "@archive/1.yml", "@archive/2.yml"]);
}

/// DEV-1405: RS-1 archived, its bytes before any link to it.
fn archived_target(ws: &Workspace) -> Vec<u8> {
    assert!(lotar(ws).output_of(&["task", "archive", "RS-1"]).status.success());
    std::fs::read(ws.tasks.join("RS/@archive/1.yml")).unwrap()
}

fn relationships(ws: &Workspace, id: &str) -> Value {
    json_ok(ws, &["show", id])["relationships"].clone()
}

fn relationship_issues(ws: &Workspace) -> Value {
    json_ok(ws, &["task", "relationships", "check"])["issues"].clone()
}

#[test]
fn links_to_an_archived_task_are_written_on_the_active_side_only() {
    let ws = workspace();
    let archived = archived_target(&ws);

    for (flag, id) in [("--related", "RS-4"), ("--depends-on", "RS-5"), ("--blocks", "RS-6"), ("--parent", "RS-7")] {
        assert_eq!(json_ok(&ws, &["add", "Linked", flag, "RS-1"])["task"]["id"], id);
    }
    assert_eq!(relationships(&ws, "RS-4")["related"], json!(["RS-1"]));
    assert_eq!(relationships(&ws, "RS-5")["depends_on"], json!(["RS-1"]));
    assert_eq!(relationships(&ws, "RS-6")["blocks"], json!(["RS-1"]));
    assert_eq!(relationships(&ws, "RS-7")["parent"], json!("RS-1"));
    assert!(json_ok(&ws, &["task", "relationships", "add", "RS-2", "RS-1", "--kind", "children"])["changed"].as_bool().unwrap());
    assert_eq!(relationships(&ws, "RS-2")["children"], json!(["RS-1"]));

    assert_eq!(std::fs::read(ws.tasks.join("RS/@archive/1.yml")).unwrap(), archived);
    assert!(!ws.tasks.join("RS/1.yml").exists());
    // The missing other side is expected, not an issue to repair.
    assert_eq!(relationship_issues(&ws), json!([]));
    // Nor does a whole-project repair write it into the archive.
    let preview = json_ok(&ws, &["task", "relationships", "repair"]);
    assert_eq!(preview["changed_tasks"], json!([]));
    let revision = preview["revision"].as_str().unwrap();
    let applied = json_ok(&ws, &["task", "relationships", "repair", "--apply", "--expected-revision", revision]);
    assert_eq!(applied["changed_tasks"], json!([]));

    // The archived task's own side is still read-only.
    let out = lotar(&ws).output_of(&["task", "relationships", "add", "RS-1", "RS-3", "--kind", "related"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("archived and read-only"));
    assert_eq!(std::fs::read(ws.tasks.join("RS/@archive/1.yml")).unwrap(), archived);
}

#[test]
fn a_finding_whose_ticket_is_archived_files_again_only_when_done() {
    let ws = workspace();
    std::fs::write(ws.tasks.join("config.yml"), "default:\n  project: RS\nissue:\n  states: [Todo, InProgress, Done, WontDo]\n  wont_do_states: [WontDo]\n")
        .unwrap();
    for (key, status) in [("w:done", "Done"), ("w:wontdo", "WontDo")] {
        let id = json_ok(&ws, &["add", "Leftover", "--finding", key])["task"]["id"].as_str().unwrap().to_string();
        assert!(lotar(&ws).output_of(&["status", &id, status]).status.success());
        assert!(lotar(&ws).output_of(&["task", "archive", &id]).status.success());
    }
    let done = std::fs::read(ws.tasks.join("RS/@archive/4.yml")).unwrap();

    let again = json_ok(&ws, &["add", "Leftover", "--finding", "w:done"]);
    let id = again["task"]["id"].as_str().unwrap();
    assert_eq!(id, "RS-6", "{again}");
    assert_eq!(relationships(&ws, id)["related"], json!(["RS-4"]));
    assert_eq!(std::fs::read(ws.tasks.join("RS/@archive/4.yml")).unwrap(), done);

    let out = lotar(&ws).output_of(&["add", "Leftover", "--finding", "w:wontdo"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!ws.tasks.join("RS/7.yml").exists());
}

#[test]
fn rest_and_mcp_link_new_tasks_to_an_archived_one() {
    let ws = workspace();
    let archived = archived_target(&ws);
    let _env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);

    let (status, body) = request(&api, "POST", "/api/tasks/add", &[], json!({"title": "Via REST", "relationships": {"related": ["RS-1"]}}));
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["data"]["relationships"]["related"], json!(["RS-1"]));
    let (status, body) =
        request(&api, "POST", "/api/relationships/mutate", &[], json!({"source": "RS-2", "target": "RS-1", "kind": "depends_on", "operation": "add"}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(relationships(&ws, "RS-2")["depends_on"], json!(["RS-1"]));

    let call = |name: &str, arguments: Value| -> Value {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}).to_string();
        serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap()
    };
    let is_error = |resp: &Value| resp.get("error").is_some() || resp["result"]["isError"].as_bool() == Some(true);
    let resp = call("task_create", json!({"title": "Via MCP", "project": "RS", "relationships": {"parent": "RS-1"}}));
    assert!(!is_error(&resp), "{resp}");
    assert_eq!(relationships(&ws, "RS-5")["parent"], json!("RS-1"));
    let resp = call("relationship_mutate", json!({"source": "RS-3", "target": "RS-1", "kind": "blocks", "operation": "add"}));
    assert!(!is_error(&resp), "{resp}");
    assert_eq!(relationships(&ws, "RS-3")["blocks"], json!(["RS-1"]));

    assert_eq!(std::fs::read(ws.tasks.join("RS/@archive/1.yml")).unwrap(), archived);
    let (status, body) = request(&api, "GET", "/api/relationships/check", &[], Value::Null);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["issues"], json!([]), "{body}");
}
