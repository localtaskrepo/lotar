//! DEV-393: releases like sprints. Release records under `@releases/`, a
//! ticket's `releases` list, and the CLI, REST, MCP, search and automation
//! surfaces over them.

use crate::common;
use common::env_mutex::EnvVarGuard;
use common::mcp::tool_result;
use lotar::api_types::{TaskCreate, TaskUpdate};
use lotar::services::release_service::{ReleaseAssignmentAction, ReleaseService};
use lotar::services::task_service::TaskService;
use lotar::storage::manager::Storage;
use lotar::storage::release::Release;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

struct Workspace {
    tmp: tempfile::TempDir,
    tasks_dir: PathBuf,
}

fn workspace() -> Workspace {
    let tmp = tempfile::tempdir_in(Path::new(env!("CARGO_TARGET_TMPDIR"))).unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        tasks_dir.join("config.yml"),
        "default:\n  project: REL\nissue:\n  states: [Todo, InProgress, Done]\n  types: [Feature, Bug]\n  priorities: [Low, Medium, High]\n",
    )
    .unwrap();
    Workspace { tmp, tasks_dir }
}

fn create_task(storage: &mut Storage, title: &str) -> String {
    TaskService::create(storage, TaskCreate { title: title.into(), project: Some("REL".into()), ..TaskCreate::default() }).unwrap().id
}

fn create_release(tasks_dir: &Path, version: &str) -> u32 {
    ReleaseService::create(tasks_dir, Release { version: version.into(), ..Release::default() }).unwrap().id
}

fn cli(ws: &Workspace, args: &[&str]) -> Value {
    let mut cmd = common::lotar_cmd().unwrap();
    let output = cmd.arg("--format").arg("json").args(args).current_dir(ws.tmp.path()).output().unwrap();
    assert!(output.status.success(), "lotar {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("lotar {args:?} printed no JSON ({e}): {}", String::from_utf8_lossy(&output.stdout)))
}

fn task_releases(tasks_dir: &Path, id: &str) -> Vec<u32> {
    TaskService::get(&Storage::new(tasks_dir), id, None).unwrap().releases
}

#[test]
fn old_task_yaml_loads_unchanged_and_releases_round_trip() {
    let ws = workspace();
    std::fs::create_dir_all(ws.tasks_dir.join("REL")).unwrap();
    let legacy = "title: Legacy\nstatus: Todo\npriority: Medium\ntask_type: Feature\ncreated: 2026-01-01T00:00:00Z\n";
    std::fs::write(ws.tasks_dir.join("REL/1.yml"), legacy).unwrap();
    assert!(task_releases(&ws.tasks_dir, "REL-1").is_empty());

    let id = create_release(&ws.tasks_dir, "v1.2.0");
    let mut storage = Storage::new(&ws.tasks_dir);
    TaskService::update(&mut storage, "REL-1", TaskUpdate { releases: Some(vec![id]), ..TaskUpdate::default() }).unwrap();
    let yaml = std::fs::read_to_string(ws.tasks_dir.join("REL/1.yml")).unwrap();
    assert!(yaml.contains("releases:\n- 1"), "{yaml}");
    assert_eq!(task_releases(&ws.tasks_dir, "REL-1"), vec![id]);

    // Unknown release ids are refused.
    let err = TaskService::update(&mut storage, "REL-1", TaskUpdate { releases: Some(vec![99]), ..TaskUpdate::default() }).unwrap_err();
    assert!(err.to_string().contains("#99"), "{err}");
}

#[test]
fn versions_are_unique_without_the_v_and_listed_in_version_order() {
    let ws = workspace();
    create_release(&ws.tasks_dir, "0.10.0");
    create_release(&ws.tasks_dir, "v0.9.1");
    let err = ReleaseService::create(&ws.tasks_dir, Release { version: "0.9.1".into(), ..Release::default() }).unwrap_err();
    assert!(err.to_string().contains("already has version 0.9.1"), "{err}");
    let err = ReleaseService::create(&ws.tasks_dir, Release { version: "next".into(), ..Release::default() }).unwrap_err();
    assert!(err.to_string().contains("is not a version"), "{err}");
    let versions: Vec<String> = ReleaseService::list(&ws.tasks_dir).unwrap().into_iter().map(|r| r.release.version).collect();
    assert_eq!(versions, ["0.9.1", "0.10.0"]);
}

#[test]
fn membership_is_not_exclusive_and_move_replaces_it() {
    let ws = workspace();
    let mut storage = Storage::new(&ws.tasks_dir);
    let task = create_task(&mut storage, "Fix crash");
    let patch = create_release(&ws.tasks_dir, "0.15.1");
    let minor = create_release(&ws.tasks_dir, "0.16.0");

    ReleaseService::assign(&mut storage, "0.15.1", None, std::slice::from_ref(&task), ReleaseAssignmentAction::Add).unwrap();
    ReleaseService::assign(&mut storage, "#2", None, std::slice::from_ref(&task), ReleaseAssignmentAction::Add).unwrap();
    assert_eq!(task_releases(&ws.tasks_dir, &task), vec![patch, minor]);

    let again = ReleaseService::assign(&mut storage, "0.16.0", None, std::slice::from_ref(&task), ReleaseAssignmentAction::Add).unwrap();
    assert_eq!((again.modified.len(), again.unchanged.len()), (0, 1));

    ReleaseService::assign(&mut storage, "0.16.0", None, std::slice::from_ref(&task), ReleaseAssignmentAction::Move).unwrap();
    assert_eq!(task_releases(&ws.tasks_dir, &task), vec![minor]);
    ReleaseService::assign(&mut storage, "0.16.0", None, std::slice::from_ref(&task), ReleaseAssignmentAction::Remove).unwrap();
    assert!(task_releases(&ws.tasks_dir, &task).is_empty());

    let history = TaskService::get(&storage, &task, None).unwrap().history;
    assert!(history.iter().flat_map(|entry| &entry.changes).any(|change| change.field == "releases"));
}

#[test]
fn delete_takes_the_release_off_its_tickets() {
    let ws = workspace();
    let mut storage = Storage::new(&ws.tasks_dir);
    let keep = create_release(&ws.tasks_dir, "1.0.0");
    let gone = create_release(&ws.tasks_dir, "1.1.0");
    let [listed, deleted, archived, both, other] = ["Listed", "Deleted", "Archived", "Both", "Other"].map(|title| create_task(&mut storage, title));
    for task in [&listed, &deleted, &archived, &both] {
        set_releases(&mut storage, task, &[keep, gone]);
    }
    set_releases(&mut storage, &other, &[keep]);
    hide(&mut storage, &[&deleted, &both], &[&archived, &both]);
    // Rules see the listed ticket's change only (DEV-1847).
    std::fs::write(
        ws.tasks_dir.join("automation.yml"),
        "automation:\n  rules:\n    - name: Note\n      on:\n        release_changed: { comment: changed }\n        updated: { comment: saved }\n    - name: Frozen\n      when: { title: { in: [Deleted, Archived, Both] } }\n      on:\n        updating: { refuse: frozen }\n",
    )
    .unwrap();

    let removed = ReleaseService::delete(&mut storage, gone).unwrap();
    assert_eq!(removed, [&listed, &deleted, &archived, &both].map(String::clone));
    assert!(!ws.tasks_dir.join("@releases/2.yml").exists());
    for (task, is_deleted, is_archived) in [(&listed, false, false), (&deleted, true, false), (&archived, false, true), (&both, true, true)] {
        let now = TaskService::get_including_deleted(&storage, task, None).unwrap();
        assert_eq!((now.releases, now.deleted_at.is_some(), now.archived), (vec![keep], is_deleted, is_archived), "{task}");
        let change = now.history.iter().flat_map(|entry| &entry.changes).rfind(|change| change.field == "releases").unwrap();
        assert_eq!((change.old.as_deref(), change.new.as_deref()), (Some("#1, #2"), Some("#1")), "{task}");
        assert_eq!(now.comments.is_empty(), is_deleted || is_archived, "{task}");
    }

    // The next release takes the free ID, and no ticket comes with it.
    assert_eq!(create_release(&ws.tasks_dir, "3.0.0"), gone);
    assert!(ReleaseService::tasks_in(&storage, gone).is_empty());
}

fn set_releases(storage: &mut Storage, task: &str, releases: &[u32]) {
    TaskService::update(storage, task, TaskUpdate { releases: Some(releases.to_vec()), ..TaskUpdate::default() }).unwrap();
}

fn hide(storage: &mut Storage, deleted: &[&String], archived: &[&String]) {
    for task in deleted {
        TaskService::delete(storage, task, None).unwrap();
    }
    for task in archived {
        TaskService::archive_with_receipt(storage, task, None, true).unwrap();
    }
}

/// Tickets REL-1 (listed), REL-2 (deleted) and REL-3 (archived) in release 1.
fn workspace_with_hidden_tickets() -> Workspace {
    let ws = workspace();
    let mut storage = Storage::new(&ws.tasks_dir);
    create_release(&ws.tasks_dir, "1.0.0");
    let tasks = ["Listed", "Deleted", "Archived"].map(|title| create_task(&mut storage, title));
    for task in &tasks {
        set_releases(&mut storage, task, &[1]);
    }
    hide(&mut storage, &[&tasks[1]], &[&tasks[2]]);
    ws
}

#[test]
fn every_surface_names_the_hidden_tickets_a_deleted_release_leaves() {
    let all = json!(["REL-1", "REL-2", "REL-3"]);
    let ws = workspace_with_hidden_tickets();
    assert_eq!(cli(&ws, &["release", "delete", "1.0.0", "--force"])["removed_from"], all);
    let ws = workspace_with_hidden_tickets();
    let output = common::lotar_cmd().unwrap().args(["release", "delete", "1.0.0", "--force"]).current_dir(ws.tmp.path()).output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(said.contains("Taken off: REL-1, REL-2, REL-3"), "{said}");

    let ws = workspace_with_hidden_tickets();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks_dir.to_string_lossy());
    let (status, body) = rest("POST", "/api/releases/delete", &[], json!({"release": 1}));
    assert_eq!((status, &body["data"]["removed_from"]), (200, &all), "{body}");
    drop(_env);
    let ws = workspace_with_hidden_tickets();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks_dir.to_string_lossy());
    assert_eq!(tool_result(1, "release_delete", &json!({"release": 1}))["removed_from"], all);
}

/// DEV-1902: archived tickets count and show in their release, deleted ones don't.
#[test]
fn every_surface_counts_and_lists_archived_tickets() {
    let ws = workspace_with_hidden_tickets();
    let mut storage = Storage::new(&ws.tasks_dir);
    // REL-4 is done and archived, REL-5 archived and deleted.
    for title in ["Shipped", "Both"] {
        let task = create_task(&mut storage, title);
        set_releases(&mut storage, &task, &[1]);
    }
    TaskService::update(&mut storage, "REL-4", TaskUpdate { status: Some("Done".into()), ..TaskUpdate::default() }).unwrap();
    hide(&mut storage, &[&"REL-5".to_string()], &[&"REL-4".to_string(), &"REL-5".to_string()]);

    let counts = |release: &Value| ["task_count", "done_count", "open_count"].map(|key| release[key].as_u64().unwrap());
    let listed = |tasks: &Value| {
        let mut listed: Vec<(String, bool)> =
            tasks.as_array().unwrap().iter().map(|task| (task["id"].as_str().unwrap().to_string(), task["archived"] == true)).collect();
        listed.sort();
        listed
    };
    let expected = [("REL-1", false), ("REL-3", true), ("REL-4", true)].map(|(id, archived)| (id.to_string(), archived));
    let check = |surface: &str, list: &Value, shown: &Value| {
        assert_eq!(counts(&list["releases"][0]), [3, 1, 2], "{surface} list");
        assert_eq!(counts(&shown["release"]), [3, 1, 2], "{surface} show");
        assert_eq!(listed(&shown["tasks"]), expected, "{surface} show");
    };

    check("CLI", &cli(&ws, &["release", "list"]), &cli(&ws, &["release", "show", "1.0.0"]));
    let text = |args: &[&str]| {
        let output = common::lotar_cmd().unwrap().args(args).current_dir(ws.tmp.path()).output().unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    assert!(text(&["release", "list"]).contains("1/3 done"));
    let shown = text(&["release", "show", "1.0.0"]);
    assert!(shown.contains("1/3 done"), "{shown}");
    let marked: Vec<&str> = shown.lines().filter(|line| line.ends_with(" | archived")).filter_map(|line| line.split_whitespace().next()).collect();
    assert_eq!(marked, ["REL-3", "REL-4"], "{shown}");
    assert!(shown.contains("REL-1") && !shown.contains("REL-2") && !shown.contains("REL-5"), "{shown}");

    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks_dir.to_string_lossy());
    let (_, list) = rest("GET", "/api/releases/list", &[], Value::Null);
    let (_, shown) = rest("GET", "/api/releases/get", &[("release", "1")], Value::Null);
    check("REST", &list["data"], &shown["data"]);
    check("MCP", &tool_result(1, "release_list", &json!({})), &tool_result(1, "release_get", &json!({"release": 1})));

    // Changing an archived ticket's releases still needs force.
    let error = ReleaseService::assign(&mut storage, "1.0.0", None, &["REL-3".to_string()], ReleaseAssignmentAction::Remove).unwrap_err();
    assert!(error.to_string().contains("archived"), "{error}");
}

#[test]
fn delete_keeps_the_release_until_every_ticket_is_written() {
    let ws = workspace_with_hidden_tickets();
    let mut storage = Storage::new(&ws.tasks_dir);
    let release = ws.tasks_dir.join("@releases/1.yml");
    // A second file with its number makes a ticket unwritable.
    let copy = |from: &str, to: &str| {
        let to = ws.tasks_dir.join("REL").join(to);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(ws.tasks_dir.join("REL").join(from), &to).unwrap();
        to
    };
    let first = copy("1.yml", "copy/1.yml");
    let archived = copy("@archive/3.yml", "@archive/copy/3.yml");

    let error = ReleaseService::delete(&mut storage, 1).unwrap_err().to_string();
    assert!(error.starts_with("Stopped at REL-1: "), "{error}");
    std::fs::remove_file(first).unwrap();
    let error = ReleaseService::delete(&mut storage, 1).unwrap_err().to_string();
    assert!(error.starts_with("Stopped at REL-3 after changing REL-1, REL-2: "), "{error}");
    assert!(release.exists());

    std::fs::remove_file(archived).unwrap();
    assert_eq!(ReleaseService::delete(&mut storage, 1).unwrap(), ["REL-3"]);
    assert!(!release.exists());
}

#[test]
fn a_new_release_never_takes_an_id_a_ticket_still_has() {
    // What a delete before DEV-1847 left: the file gone, the tickets not.
    let ws = workspace_with_hidden_tickets();
    let mut storage = Storage::new(&ws.tasks_dir);
    set_releases(&mut storage, "REL-1", &[]);
    std::fs::remove_file(ws.tasks_dir.join("@releases/1.yml")).unwrap();
    assert_eq!(create_release(&ws.tasks_dir, "2.0.0"), 2);

    // Nor the ID of a release file lotar can't read.
    std::fs::write(ws.tasks_dir.join("@releases/3.yml"), "version: [").unwrap();
    assert_eq!(create_release(&ws.tasks_dir, "4.0.0"), 4);
    assert_eq!(std::fs::read_to_string(ws.tasks_dir.join("@releases/3.yml")).unwrap(), "version: [");
}

#[test]
fn add_and_remove_drop_the_id_of_a_release_that_is_gone() {
    let ws = workspace();
    let mut storage = Storage::new(&ws.tasks_dir);
    let tasks = ["One", "Two", "Three", "Four"].map(|title| create_task(&mut storage, title));
    for version in ["1.0.0", "2.0.0", "3.0.0"] {
        create_release(&ws.tasks_dir, version);
    }
    set_releases(&mut storage, &tasks[0], &[2]);
    set_releases(&mut storage, &tasks[1], &[1, 2, 3]);
    set_releases(&mut storage, &tasks[2], &[2]);
    set_releases(&mut storage, &tasks[3], &[2, 3]);
    std::fs::remove_file(ws.tasks_dir.join("@releases/2.yml")).unwrap();

    ReleaseService::assign(&mut storage, "1.0.0", None, &tasks[..1], ReleaseAssignmentAction::Add).unwrap();
    assert_eq!(task_releases(&ws.tasks_dir, &tasks[0]), [1]);
    ReleaseService::assign(&mut storage, "1.0.0", None, &tasks[1..2], ReleaseAssignmentAction::Remove).unwrap();
    assert_eq!(task_releases(&ws.tasks_dir, &tasks[1]), [3]);

    // A named release that doesn't exist is an error.
    let error = ReleaseService::assign(&mut storage, "#2", None, &tasks[..1], ReleaseAssignmentAction::Add).unwrap_err();
    assert!(error.to_string().contains("Release not found: #2"), "{error}");
    let update = TaskUpdate { releases: Some(vec![1, 2]), ..TaskUpdate::default() };
    assert!(TaskService::update(&mut storage, &tasks[0], update).unwrap_err().to_string().contains("#2"));

    // A rule's `add: { release }` and a delete pass the stale ID as well.
    let _env = [EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")];
    let rule = "automation:\n  rules:\n    - name: Plan\n      when: { status: Done }\n      on:\n        updated:\n          add: { release: 1.0.0 }\n";
    std::fs::write(ws.tasks_dir.join("automation.yml"), rule).unwrap();
    TaskService::update(&mut storage, &tasks[2], TaskUpdate { status: Some("Done".into()), ..TaskUpdate::default() }).unwrap();
    assert_eq!(task_releases(&ws.tasks_dir, &tasks[2]), [1]);
    assert_eq!(ReleaseService::delete(&mut storage, 3).unwrap(), tasks[1..2].iter().chain(&tasks[3..]).cloned().collect::<Vec<_>>());
    assert!(task_releases(&ws.tasks_dir, &tasks[3]).is_empty());
}

/// DEV-1907: a query without matches says nothing about the other open tickets.
#[test]
fn an_empty_backlog_says_whether_the_query_or_the_releases_emptied_it() {
    const NO_MATCH: &str = "No open ticket without a release matched the query.";
    const ALL_RELEASED: &str = "Every open ticket is in a release.";
    let ws = workspace();
    let id = create_task(&mut Storage::new(&ws.tasks_dir), "First");
    let text = |args: &[&str]| -> String {
        let output = common::lotar_cmd().unwrap().args(["release", "backlog"]).args(args).current_dir(ws.tmp.path()).output().unwrap();
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    assert!(text(&[]).contains(&id));
    for query in ["zzzz", "status:done", "-status:Todo"] {
        let out = text(&[query]);
        assert!(out.contains(NO_MATCH) && !out.contains(ALL_RELEASED), "{query}: {out}");
        let json = cli(&ws, &["release", "backlog", query]);
        assert_eq!((&json["total"], &json["tasks"]), (&json!(0), &json!([])), "{query}");
    }

    create_release(&ws.tasks_dir, "1.0.0");
    cli(&ws, &["release", "add", "1.0.0", &id]);
    for args in [&[][..], &[""]] {
        let out = text(args);
        assert!(out.contains(ALL_RELEASED) && !out.contains(NO_MATCH), "{args:?}: {out}");
    }
}

/// DEV-2177: a `release:` term narrows the backlog, it never adds tickets that are in a release.
#[test]
fn a_release_filter_never_brings_released_tickets_into_the_backlog() {
    let ws = workspace();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks_dir.to_string_lossy());
    let mut storage = Storage::new(&ws.tasks_dir);
    let planned = create_task(&mut storage, "Planned");
    let free = create_task(&mut storage, "Free");
    create_release(&ws.tasks_dir, "1.0.0");
    cli(&ws, &["release", "update", "1.0.0", "--label", "Spring"]);
    set_releases(&mut storage, &planned, &[1]);

    let ids = |reply: &Value| -> Vec<String> { reply["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect() };
    let none: &[&str] = &[];
    let free_only = &[free.as_str()][..];
    for (value, expected) in [("1.0.0", none), ("#1", none), ("spring", none), (">=1.0", none), ("none", free_only), ("none,1.0.0", free_only)] {
        let query = if value.starts_with('>') { format!("release{value}") } else { format!("release:{value}") };
        let replies = [
            ("CLI", cli(&ws, &["release", "backlog", &query])),
            ("REST query", rest("GET", "/api/releases/backlog", &[("query", &query)], Value::Null).1["data"].clone()),
            ("REST releases", rest("GET", "/api/releases/backlog", &[("releases", value)], Value::Null).1["data"].clone()),
            ("MCP", tool_result(1, "release_backlog", &json!({"query": query}))),
        ];
        for (surface, reply) in &replies {
            assert_eq!((ids(reply), &reply["total"]), (expected.iter().map(|id| id.to_string()).collect(), &json!(expected.len())), "{surface} {query}");
        }

        let both = format!("{planned},{free}");
        let (_, named) = rest("GET", "/api/releases/backlog", &[("query", &query), ("ids", &both)], Value::Null);
        // `positions` is left out when none of them is in the backlog.
        let positions = if expected.is_empty() { Value::Null } else { json!({ free.as_str(): 0 }) };
        assert_eq!((&named["data"]["positions"], &named["data"]["total"]), (&positions, &json!(expected.len())), "ids {query}");
        assert_eq!(named["data"]["named"].as_array().map(Vec::len), Some(2), "{named}");
    }

    let output = common::lotar_cmd().unwrap().args(["release", "backlog", "release:1.0.0"]).current_dir(ws.tmp.path()).output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("No open ticket without a release matched the query."), "{output:?}");

    // A value that names no release or range stays an error.
    let output = common::lotar_cmd().unwrap().args(["release", "backlog", "release:nope"]).current_dir(ws.tmp.path()).output().unwrap();
    assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains("release:nope"), "{output:?}");
    let (status, body) = rest("GET", "/api/releases/backlog", &[("query", "release:nope")], Value::Null);
    assert!(status == 400 && body.to_string().contains("release:nope"), "{body}");

    // Elsewhere the values stay alternatives.
    assert_eq!(cli(&ws, &["list", "release:none,1.0.0"])["total"], 2);
}

#[test]
fn cli_creates_fills_releases_and_finds_a_release() {
    let ws = workspace();
    let mut storage = Storage::new(&ws.tasks_dir);
    let first = create_task(&mut storage, "First");
    let second = create_task(&mut storage, "Second");
    let third = create_task(&mut storage, "Third");

    let created = cli(&ws, &["release", "create", "v0.15.0", "--label", "Spring", "--planned", "2026-12-01"]);
    assert_eq!(created["release"]["version"], "0.15.0");
    assert_eq!(created["release"]["state"], "planned");
    cli(&ws, &["release", "create", "0.14.2"]);

    let added = cli(&ws, &["release", "add", "spring", &first, &second]);
    assert_eq!(added["modified"], json!([first, second]));
    cli(&ws, &["release", "add", "0.14.2", "--select", "title:third"]);
    cli(&ws, &["release", "move", "0.14.2", &first]);

    let backlog = cli(&ws, &["release", "backlog"]);
    assert_eq!(backlog["total"], 0);

    let list = cli(&ws, &["release", "list"]);
    let versions: Vec<&str> = list["releases"].as_array().unwrap().iter().map(|r| r["version"].as_str().unwrap()).collect();
    assert_eq!(versions, ["0.14.2", "0.15.0"]);
    assert_eq!(list["releases"][0]["task_count"], 2);

    let released = cli(&ws, &["release", "release", "0.15.0", "--at", "2026-12-02"]);
    assert_eq!(released["release"]["state"], "released");
    assert_eq!(released["release"]["released_at"], "2026-12-02");
    let reopened = cli(&ws, &["release", "reopen", "#1"]);
    assert_eq!(reopened["release"]["state"], "planned");

    let shown = cli(&ws, &["release", "show", "0.14.2"]);
    let ids: Vec<&str> = shown["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&first.as_str()) && ids.contains(&third.as_str()));

    // `release:` finds tickets by version, range, label and `none`.
    let found = |query: &str| -> Vec<String> {
        let out = cli(&ws, &["list", query]);
        let mut ids: Vec<String> = out["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect();
        ids.sort();
        ids
    };
    assert_eq!(found("release:0.15"), vec![second.clone()]);
    assert_eq!(found("release>=0.14 release<0.15").len(), 2);
    assert_eq!(found("release:spring"), vec![second.clone()]);
    cli(&ws, &["release", "remove", "0.15.0", &second]);
    assert_eq!(found("release:none"), vec![second.clone()]);

    let deleted = cli(&ws, &["release", "delete", "0.14.2", "--force"]);
    assert_eq!(deleted["deleted"], true);
    assert_eq!(found("release:none").len(), 3);
}

// REST

fn rest(method: &str, path: &str, query: &[(&str, &str)], body: Value) -> (u16, Value) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let request = lotar::api_server::HttpRequest {
        method: method.into(),
        path: path.into(),
        query: query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        headers: Default::default(),
        body: serde_json::to_vec(&body).unwrap(),
    };
    let response = api.handle_request(&request);
    (response.status, serde_json::from_slice(&response.body).unwrap_or(Value::Null))
}

#[test]
fn rest_creates_fills_releases_and_marks_them_released() {
    let ws = workspace();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks_dir.to_string_lossy());
    let mut storage = Storage::new(&ws.tasks_dir);
    let task = create_task(&mut storage, "Ship it");
    let open = create_task(&mut storage, "Later");

    let (status, body) = rest("POST", "/api/releases/create", &[], json!({"version": "2.0.0", "planned_date": "2000-01-01"}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["release"]["overdue"], true);
    let (status, body) = rest("POST", "/api/releases/create", &[], json!({"version": "v2.0.0"}));
    assert_eq!(status, 400, "{body}");

    let (status, body) = rest("POST", "/api/releases/add", &[], json!({"release": 1, "tasks": [task]}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["modified"], json!([task]));

    let (_, body) = rest("GET", "/api/releases/get", &[("release", "2.0.0")], Value::Null);
    assert_eq!(body["data"]["tasks"][0]["id"], json!(task));
    assert_eq!(body["data"]["tasks"][0]["releases"], json!([1]));

    let (_, body) = rest("GET", "/api/releases/backlog", &[], Value::Null);
    let backlog: Vec<&str> = body["data"]["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(backlog, [open.as_str()]);

    // DEV-1365: `ids` names tickets wherever they stand, with backlog positions and the whole total.
    let ids = format!("{},{task},REL-99", open.to_lowercase());
    let (status, body) = rest("GET", "/api/releases/backlog", &[("ids", ids.as_str())], Value::Null);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["total"], 1, "{body}");
    assert_eq!(body["data"]["positions"], json!({ open.as_str(): 0 }), "{body}");
    let named: Vec<&str> = body["data"]["named"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(named, [open.as_str(), task.as_str()]);
    assert_eq!(body["data"]["named"][1]["releases"], json!([1]));
    assert!(body["data"]["named"][0].get("description").is_none(), "{body}");
    let many = vec!["REL-1"; 101].join(",");
    let (status, _) = rest("GET", "/api/releases/backlog", &[("ids", many.as_str())], Value::Null);
    assert_eq!(status, 400);

    let (_, body) = rest("GET", "/api/tasks/list", &[("query", "release:2.0")], Value::Null);
    assert_eq!(body["data"]["total"], 1, "{body}");

    let (status, body) = rest("POST", "/api/releases/release", &[], json!({"release": "#1"}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["release"]["state"], "released");
    assert_eq!(body["data"]["release"]["overdue"], false);
    let (_, body) = rest("POST", "/api/releases/update", &[], json!({"release": 1, "released_at": ""}));
    assert_eq!(body["data"]["release"]["state"], "planned");
    let (_, body) = rest("POST", "/api/releases/update", &[], json!({"release": 1, "planned_date": ""}));
    assert_eq!(body["data"]["changed"], true);
    assert!(body["data"]["release"].get("planned_date").is_none());

    let (status, _) = rest("POST", "/api/releases/update", &[], json!({"release": 1, "planned_date": "soon"}));
    assert_eq!(status, 400);
    let (status, _) = rest("GET", "/api/releases/get", &[("release", "#9")], Value::Null);
    assert_eq!(status, 404);
    // Assigning says the whole error, and `details` names it (DEV-1218).
    let (status, body) = rest("POST", "/api/releases/add", &[], json!({"release": "9.9", "tasks": [open]}));
    let said = body["error"]["message"].as_str().unwrap_or_default();
    assert!(status == 400 && said.starts_with("Validation error: No release '9.9'"), "{body}");
    let (status, body) = rest("POST", "/api/releases/add", &[], json!({"release": 9, "tasks": [open]}));
    assert_eq!((status, &body["error"]["details"]), (404, &json!({"reason": "release_not_found", "release": 9})), "{body}");

    let (status, body) = rest("POST", "/api/tasks/update", &[], json!({"id": open, "releases": [1]}));
    assert_eq!(status, 200, "{body}");
    let (_, body) = rest("GET", "/api/releases/list", &[], Value::Null);
    assert_eq!(body["data"]["releases"][0]["task_count"], 2);

    let (status, body) = rest("POST", "/api/releases/delete", &[], json!({"release": 1}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["removed_from"].as_array().unwrap().len(), 2);
}

/// DEV-2200: `from` names the one release a move takes the ticket out of.
#[test]
fn rest_move_with_from_leaves_only_that_release() {
    let ws = workspace();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks_dir.to_string_lossy());
    let mut storage = Storage::new(&ws.tasks_dir);
    let shipped = create_release(&ws.tasks_dir, "1.0.0");
    let source = create_release(&ws.tasks_dir, "1.1.0");
    let target = create_release(&ws.tasks_dir, "1.2.0");
    ReleaseService::mark_released(&ws.tasks_dir, shipped, None).unwrap();
    let task = create_task(&mut storage, "In two releases");
    let already = create_task(&mut storage, "In source and target");
    let elsewhere = create_task(&mut storage, "Not in the source");
    set_releases(&mut storage, &task, &[shipped, source]);
    set_releases(&mut storage, &already, &[source, target]);
    set_releases(&mut storage, &elsewhere, &[shipped]);
    let history = |id: &str| TaskService::get(&Storage::new(&ws.tasks_dir), id, None).unwrap().history.len();
    let all = [&task, &already, &elsewhere];
    let releases = || all.map(|id| task_releases(&ws.tasks_dir, id));
    let (releases_before, history_before) = (releases(), all.map(|id| history(id)));

    // An unknown `from`, or one on add and remove, changes no ticket.
    let (status, body) = rest("POST", "/api/releases/move", &[], json!({"release": target, "from": 9, "tasks": all}));
    assert_eq!((status, &body["error"]["details"]), (404, &json!({"reason": "release_not_found", "release": 9})), "{body}");
    let (status, body) = rest("POST", "/api/releases/move", &[], json!({"release": target, "from": "9.9", "tasks": all}));
    assert_eq!(status, 400, "{body}");
    for path in ["/api/releases/add", "/api/releases/remove"] {
        let (status, body) = rest("POST", path, &[], json!({"release": target, "from": source, "tasks": all}));
        assert_eq!(status, 400, "{path} {body}");
    }
    assert_eq!((releases(), all.map(|id| history(id))), (releases_before, history_before));

    let (status, body) = rest("POST", "/api/releases/move", &[], json!({"release": "1.2.0", "from": "1.1.0", "tasks": all}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["modified"], json!(all));
    assert_eq!(releases(), [vec![shipped, target], vec![target], vec![shipped, target]]);
    assert_eq!(all.map(|id| history(id)), history_before.map(|count| count + 1));

    // A released source is left too, and moving again changes nothing.
    let (_, body) = rest("POST", "/api/releases/move", &[], json!({"release": target, "from": shipped, "tasks": [task]}));
    assert_eq!(body["data"]["modified"], json!([task]), "{body}");
    assert_eq!(task_releases(&ws.tasks_dir, &task), [target]);
    let (_, body) = rest("POST", "/api/releases/move", &[], json!({"release": target, "from": target, "tasks": [task]}));
    assert_eq!(body["data"]["unchanged"], json!([task]), "{body}");
    assert_eq!(task_releases(&ws.tasks_dir, &task), [target]);
}

#[test]
fn a_move_without_from_replaces_every_release_on_each_surface() {
    let ws = workspace();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks_dir.to_string_lossy());
    let mut storage = Storage::new(&ws.tasks_dir);
    for version in ["1.0.0", "1.1.0", "1.2.0"] {
        create_release(&ws.tasks_dir, version);
    }
    let task = create_task(&mut storage, "In two releases");
    let moves: [&dyn Fn(); 3] = [
        &|| assert_eq!(rest("POST", "/api/releases/move", &[], json!({"release": 3, "tasks": [task]})).0, 200),
        &|| drop(cli(&ws, &["release", "move", "1.2.0", &task])),
        &|| drop(tool_result(1, "release_move", &json!({"release": 3, "tasks": [task]}))),
    ];
    for run in moves {
        set_releases(&mut storage, &task, &[1, 2]);
        run();
        assert_eq!(task_releases(&ws.tasks_dir, &task), [3]);
    }
}

// Releasing again (DEV-1722)

#[test]
fn cli_releasing_again_keeps_the_date_unless_at_is_given() {
    let ws = workspace();
    create_release(&ws.tasks_dir, "1.0.0");
    cli(&ws, &["release", "release", "1.0.0", "--at", "2026-01-01"]);
    let file = ws.tasks_dir.join("@releases/1.yml");
    let before = std::fs::read_to_string(&file).unwrap();

    let output = common::lotar_cmd().unwrap().args(["release", "release", "1.0.0"]).current_dir(ws.tmp.path()).output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{said}");
    assert!(said.contains("Release #1 (1.0.0) is unchanged: released 2026-01-01."), "{said}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before, "nothing is written");

    let again = cli(&ws, &["release", "release", "1.0.0"]);
    assert_eq!((&again["changed"], &again["release"]["released_at"]), (&json!(false), &json!("2026-01-01")), "{again}");
    let moved = cli(&ws, &["release", "release", "1.0.0", "--at", "2026-01-02"]);
    assert_eq!((&moved["changed"], &moved["release"]["released_at"]), (&json!(true), &json!("2026-01-02")), "{moved}");
}

#[test]
fn rest_and_mcp_releasing_again_keep_the_date_unless_at_is_given() {
    let ws = workspace();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks_dir.to_string_lossy());
    create_release(&ws.tasks_dir, "1.0.0");
    let release = |body: Value| {
        let (status, answer) = rest("POST", "/api/releases/release", &[], body);
        assert_eq!(status, 200, "{answer}");
        (answer["data"]["changed"].clone(), answer["data"]["release"]["released_at"].clone())
    };
    assert_eq!(release(json!({"release": 1, "at": "2026-01-01"})), (json!(true), json!("2026-01-01")));
    let file = ws.tasks_dir.join("@releases/1.yml");
    let before = std::fs::read_to_string(&file).unwrap();

    assert_eq!(release(json!({"release": 1})), (json!(false), json!("2026-01-01")));
    assert_eq!(release(json!({"release": 1, "at": ""})), (json!(false), json!("2026-01-01")));
    let again = tool_result(1, "release_release", &json!({"release": 1}));
    assert_eq!((&again["changed"], &again["release"]["released_at"]), (&json!(false), &json!("2026-01-01")), "{again}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before, "nothing is written");

    assert_eq!(release(json!({"release": 1, "at": "2026-01-02"})), (json!(true), json!("2026-01-02")));
}

#[test]
fn releasing_at_once_keeps_the_first_date() {
    let ws = workspace();
    let id = create_release(&ws.tasks_dir, "1.0.0");
    let start = std::sync::Barrier::new(8);
    let outcomes: Vec<(Option<String>, bool)> = std::thread::scope(|scope| {
        let calls: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    let (record, changed) = ReleaseService::mark_released(&ws.tasks_dir, id, None).unwrap();
                    (record.release.released_at, changed)
                })
            })
            .collect();
        calls.into_iter().map(|call| call.join().unwrap()).collect()
    });
    assert_eq!(outcomes.iter().filter(|(_, changed)| *changed).count(), 1, "{outcomes:?}");
    assert!(outcomes.iter().all(|(at, _)| at.is_some() && *at == outcomes[0].0), "{outcomes:?}");
}

// MCP

#[test]
fn mcp_tools_create_fill_and_find_releases() {
    let ws = workspace();
    let _env = EnvVarGuard::set("LOTAR_TASKS_DIR", &ws.tasks_dir.to_string_lossy());
    let mut storage = Storage::new(&ws.tasks_dir);
    let task = create_task(&mut storage, "MCP task");

    let created = tool_result(1, "release_create", &json!({"version": "3.1.0", "label": "Autumn"}));
    assert_eq!(created["release"]["display_name"], "3.1.0 (Autumn)");
    let added = tool_result(1, "release_add", &json!({"release": "autumn", "query": "title:mcp"}));
    assert_eq!(added["modified"], json!([task]));
    let listed = tool_result(1, "task_list", &json!({"releases": "3.1"}));
    assert_eq!(listed["total"], 1, "{listed}");
    let fetched = tool_result(1, "release_get", &json!({"release": 1}));
    assert_eq!(fetched["release"]["open_count"], 1);
    let released = tool_result(1, "release_release", &json!({"release": "3.1.0"}));
    assert_eq!(released["release"]["state"], "released");
    let backlog = tool_result(1, "release_backlog", &json!({}));
    assert_eq!(backlog["total"], 0);
    tool_result(1, "release_remove", &json!({"release": 1, "tasks": task}));
    assert_eq!(tool_result(1, "release_list", &json!({}))["releases"][0]["task_count"], 0);
    let updated = tool_result(1, "task_update", &json!({"id": task, "patch": {"releases": [1]}}));
    assert_eq!(updated["task"]["releases"].as_array().map(Vec::len).or(updated["releases"].as_array().map(Vec::len)), Some(1), "{updated}");
    assert_eq!(tool_result(1, "release_delete", &json!({"release": "#1"}))["removed_from"], json!([task]));
}

// Automation

#[test]
fn automation_conditions_events_and_actions_on_releases() {
    let ws = workspace();
    let _env = [EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")];
    let mut storage = Storage::new(&ws.tasks_dir);
    let task = create_task(&mut storage, "Automated");
    create_release(&ws.tasks_dir, "1.0.0");
    create_release(&ws.tasks_dir, "1.1.0");
    std::fs::write(
        ws.tasks_dir.join("automation.yml"),
        "automation:\n  rules:\n    - name: Plan done work\n      when: { status: Done, release: { exists: false } }\n      on:\n        updated:\n          add: { release: '@next' }\n    - name: Announce\n      when: { release: { version: '>=1.0 <1.1' } }\n      on:\n        release_changed:\n          comment: 'in ${{ticket.releases[*]}}'\n",
    )
    .unwrap();

    // A condition on the ticket's releases and an add action with `@next`.
    TaskService::update(&mut storage, &task, TaskUpdate { status: Some("Done".into()), ..TaskUpdate::default() }).unwrap();
    assert_eq!(task_releases(&ws.tasks_dir, &task), vec![1], "the next planned release is 1.0.0");

    // `release_changed` fires when a person changes a ticket's releases;
    // a version condition picks the release.
    let other = create_task(&mut storage, "Other");
    TaskService::update(&mut storage, &other, TaskUpdate { releases: Some(vec![2]), ..TaskUpdate::default() }).unwrap();
    assert!(TaskService::get(&storage, &other, None).unwrap().comments.is_empty(), "1.1.0 is outside the range");
    TaskService::update(&mut storage, &other, TaskUpdate { releases: Some(vec![1]), ..TaskUpdate::default() }).unwrap();
    let comments: Vec<String> = TaskService::get(&storage, &other, None).unwrap().comments.into_iter().map(|comment| comment.text).collect();
    assert_eq!(comments, ["in 1"]);
}

/// DEV-1975: the text output shows the day a release went out in the machine's
/// time zone; a value saved as a day, or one that is no date, prints as saved.
#[test]
fn cli_list_and_show_print_the_local_release_day() {
    let ws = workspace();
    let dir = ws.tasks_dir.join("@releases");
    std::fs::create_dir_all(&dir).unwrap();
    let cases = [
        // (released_at, day in Berlin, day in Los Angeles)
        ("2026-12-27T04:15:00+00:00", "2026-12-27", "2026-12-26"),
        ("2026-12-26T23:30:00+00:00", "2026-12-27", "2026-12-26"),
        ("2026-12-26T20:00:00-08:00", "2026-12-27", "2026-12-26"),
        ("2026-12-27T01:00:00+09:00", "2026-12-26", "2026-12-26"),
        ("2026-12-26", "2026-12-26", "2026-12-26"),
        ("some time in December", "some time in December", "some time in December"),
    ];
    for (index, (at, _, _)) in cases.iter().enumerate() {
        std::fs::write(dir.join(format!("{}.yml", index + 1)), format!("version: 1.{index}.0\nreleased_at: {at}\n")).unwrap();
    }

    for west in [false, true] {
        let tz = if west { "America/Los_Angeles" } else { "Europe/Berlin" };
        let run = |args: &[&str]| {
            let output = common::lotar_cmd().unwrap().args(args).env("TZ", tz).current_dir(ws.tmp.path()).output().unwrap();
            assert!(output.status.success(), "lotar {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
            String::from_utf8(output.stdout).unwrap()
        };
        let list = run(&["release", "list"]);
        let json: Value = serde_json::from_str(&run(&["--format", "json", "release", "list"])).unwrap();
        assert_eq!(list.lines().count(), cases.len(), "{list}");
        for (index, (line, (at, berlin, los_angeles))) in list.lines().zip(cases).enumerate() {
            let expected = format!(" released {} ", if west { los_angeles } else { berlin });
            assert!(line.contains(&expected), "{tz}, {at}: {line}");
            let show = run(&["release", "show", &(index + 1).to_string()]);
            assert_eq!(show.lines().next(), Some(line), "{tz}, {at}: show prints the line of list");
            assert_eq!(json["releases"][index]["released_at"], at, "JSON keeps the saved value");
        }
    }
}
