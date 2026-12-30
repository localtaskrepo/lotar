//! DEV-1061: a parent shows its children's status and how many are
//! finished, `parent:` lists a task's children, and an Epic closes when its
//! last child finishes.

use serde_json::Value;
use std::path::Path;

use crate::common::cli::{Run, silent_in};

fn lotar(dir: &Path) -> assert_cmd::Command {
    let mut cmd = silent_in(dir);
    cmd.env("LOTAR_DEFAULT_REPORTER", "tester").env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_WORKSPACE_ROOT");
    cmd
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let (ok, out) = lotar(dir).text(args);
    assert!(ok, "lotar {args:?}: {out}");
    out
}

fn show(dir: &Path, id: &str) -> Value {
    serde_json::from_str(ok(dir, &["--format", "json", "show", id]).trim()).unwrap()
}

fn listed(dir: &Path, query: &str) -> Vec<String> {
    let out = ok(dir, &["--format", "json", "list", "--", query]);
    let value: Value = serde_json::from_str(out.trim()).unwrap();
    let mut ids: Vec<String> = value["tasks"].as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap().to_string()).collect();
    ids.sort();
    ids
}

fn comments(task: &Value) -> Vec<String> {
    task["comments"].as_array().map(|items| items.iter().filter_map(|c| c["text"].as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// EP-1 an Epic, EP-2 a Feature, each with two children (EP-3, EP-4 and
/// EP-5, EP-6), and EP-7 without a parent.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("EP")).unwrap();
    std::fs::write(
        tasks.join("config.yml"),
        "default:\n  project: EP\nissue:\n  states: [Todo, InProgress, Done, WontDo]\n  wont_do_states: [WontDo]\n  types: [Feature, Bug, Epic]\n",
    )
    .unwrap();
    let task = |n: u32, title: &str, kind: &str, rel: &str| {
        std::fs::write(
            tasks.join(format!("EP/{n}.yml")),
            format!("title: {title}\nstatus: Todo\npriority: Medium\ntype: {kind}\ncreated: 2026-11-01T00:00:00Z\n{rel}"),
        )
        .unwrap();
    };
    task(1, "Checkout", "Epic", "relationships:\n  children: [EP-3, EP-4]\n");
    task(2, "Settings", "Feature", "relationships:\n  children: [EP-5, EP-6]\n");
    task(3, "Payment form", "Feature", "relationships:\n  parent: EP-1\n");
    task(4, "Address lookup", "Feature", "relationships:\n  parent: EP-1\n");
    task(5, "Email prefs", "Feature", "relationships:\n  parent: EP-2\n");
    task(6, "Two-factor", "Feature", "relationships:\n  parent: EP-2\n");
    task(7, "Footer link", "Bug", "");
    tmp
}

#[test]
fn show_and_list_carry_the_children_and_how_many_are_finished() {
    let tmp = workspace();
    let dir = tmp.path();
    ok(dir, &["status", "EP-3", "Done"]);

    let epic = show(dir, "EP-1");
    let progress = &epic["child_progress"];
    assert_eq!(progress["done"], 1);
    assert_eq!(progress["total"], 2);
    assert_eq!(progress["children"][0], serde_json::json!({"id": "EP-3", "title": "Payment form", "status": "Done", "done": true}));
    assert_eq!(progress["children"][1]["done"], false);
    // A task without children has no progress.
    assert!(show(dir, "EP-7").get("child_progress").is_none());

    let text = ok(dir, &["show", "EP-1"]);
    assert!(text.contains("Children (1 of 2 done)"), "{text}");
    assert!(text.contains("EP-3  Done  Payment form"), "{text}");

    let list = ok(dir, &["list"]);
    let line = list.lines().find(|line| line.contains("EP-1 -")).unwrap();
    assert!(line.ends_with("| children: 1/2 done"), "{line}");
    let json: Value = serde_json::from_str(ok(dir, &["--format", "json", "list"]).trim()).unwrap();
    let row = json["tasks"].as_array().unwrap().iter().find(|task| task["id"] == "EP-1").unwrap();
    assert_eq!(row["child_progress"]["done"], 1);
}

#[test]
fn parent_filter_lists_children_and_excludes_them() {
    let tmp = workspace();
    let dir = tmp.path();
    assert_eq!(listed(dir, "parent:EP-1"), ["EP-3", "EP-4"]);
    assert_eq!(listed(dir, "parent:EP-1,EP-2"), ["EP-3", "EP-4", "EP-5", "EP-6"]);
    assert_eq!(listed(dir, "-parent:EP-1"), ["EP-1", "EP-2", "EP-5", "EP-6", "EP-7"]);
    // An ID that names no task matches nothing.
    assert!(listed(dir, "parent:EP-99").is_empty());
}

/// DEV-2377: a status stored in other letter case comes with the configured
/// spelling, on the child and on the task itself, so a client needs no config.
#[test]
fn a_status_in_other_letter_case_carries_the_configured_spelling() {
    let tmp = workspace();
    let dir = tmp.path();
    let path = dir.join(".tasks/EP/3.yml");
    let yaml = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, yaml.replace("status: Todo", "status: inprogress")).unwrap();

    let json: Value = serde_json::from_str(ok(dir, &["--format", "json", "list"]).trim()).unwrap();
    let row = |id: &str| json["tasks"].as_array().unwrap().iter().find(|task| task["id"] == id).unwrap().clone();
    for epic in [show(dir, "EP-1"), row("EP-1")] {
        let children = &epic["child_progress"]["children"];
        assert_eq!((&children[0]["status"], &children[0]["configured_status"]), (&"inprogress".into(), &"InProgress".into()), "{children}");
        assert!(children[1].get("configured_status").is_none(), "{children}");
    }
    let stored = show(dir, "EP-3");
    assert_eq!((&stored["status"], &stored["task_state"]["configured_status"]), (&"inprogress".into(), &"InProgress".into()), "{stored}");
    assert!(show(dir, "EP-4")["task_state"].get("configured_status").is_none());
}

#[test]
fn an_epic_closes_when_its_last_child_finishes_and_a_feature_does_not() {
    let tmp = workspace();
    let dir = tmp.path();
    ok(dir, &["status", "EP-3", "Done"]);
    assert_eq!(show(dir, "EP-1")["status"], "Todo");

    // Won't do counts as finished.
    ok(dir, &["status", "EP-4", "WontDo"]);
    let epic = show(dir, "EP-1");
    assert_eq!(epic["status"], "Done");
    assert!(epic.get("assignee").is_none_or(Value::is_null), "the close does not assign the epic: {epic}");
    let notes = comments(&epic);
    assert_eq!(notes, ["All children are finished, so this epic is Done: EP-3 (Done), EP-4 (WontDo)."]);
    assert_eq!(epic["comments"][0]["author"], "automation");

    // Reopening a child leaves the epic closed.
    ok(dir, &["status", "EP-4", "Todo"]);
    assert_eq!(show(dir, "EP-1")["status"], "Done");

    // A Feature with children shows progress but does not close.
    ok(dir, &["status", "EP-5", "Done"]);
    ok(dir, &["status", "EP-6", "Done"]);
    let feature = show(dir, "EP-2");
    assert_eq!(feature["status"], "Todo");
    assert_eq!(feature["child_progress"]["done"], 2);
    assert!(comments(&feature).is_empty());
}

/// DEV-1856: `issue.wont_do_states` says which statuses are won't do, never a status name.
#[test]
fn only_the_configured_wont_do_states_finish_a_child() {
    let tmp = workspace();
    let dir = tmp.path();
    let config = |roles: &str| {
        let text = format!("default:\n  project: EP\nissue:\n  states: [Todo, InProgress, Rejected, Done, Dropped]\n  done_states: [Done, Dropped]\n{roles}");
        std::fs::write(dir.join(".tasks/config.yml"), format!("{text}  types: [Feature, Bug, Epic]\n")).unwrap();
    };
    config("");
    ok(dir, &["status", "EP-3", "Done"]);
    ok(dir, &["status", "EP-4", "Rejected"]);
    let epic = show(dir, "EP-1");
    assert_eq!((&epic["status"], &epic["child_progress"]["done"]), (&"Todo".into(), &1.into()), "{epic}");

    // A won't-do state finishes a child, a done state or not.
    ok(dir, &["status", "EP-4", "Todo"]);
    config("  wont_do_states: [Rejected]\n");
    ok(dir, &["status", "EP-4", "Rejected"]);
    let epic = show(dir, "EP-1");
    assert_eq!((&epic["status"], &epic["child_progress"]["done"]), (&"Done".into(), &2.into()), "{epic}");
}

/// With reciprocal links off, a child may name its epic only in its own
/// `parent`: it counts in the progress and keeps the epic open until it
/// finishes too.
#[test]
fn a_child_named_only_by_its_parent_counts_and_blocks_the_close() {
    let tmp = workspace();
    let dir = tmp.path();
    let tasks = dir.join(".tasks/EP");
    let write = |n: u32, title: &str, kind: &str, rel: &str| {
        std::fs::write(
            tasks.join(format!("{n}.yml")),
            format!("title: {title}\nstatus: Todo\npriority: Medium\ntype: {kind}\ncreated: 2026-11-01T00:00:00Z\n{rel}"),
        )
        .unwrap();
    };
    write(8, "Onboarding", "Epic", "relationships:\n  children: [EP-9]\n");
    write(9, "Welcome mail", "Feature", "relationships:\n  parent: EP-8\n");
    write(10, "First-run tour", "Feature", "relationships:\n  parent: EP-8\n");
    write(11, "Billing", "Epic", "");
    write(12, "Invoices", "Feature", "relationships:\n  parent: EP-11\n");

    let progress = &show(dir, "EP-8")["child_progress"];
    assert_eq!(progress["total"], 2, "{progress}");
    let listed_ids: Vec<&str> = progress["children"].as_array().unwrap().iter().map(|child| child["id"].as_str().unwrap()).collect();
    assert_eq!(listed_ids, ["EP-9", "EP-10"]);
    assert_eq!(show(dir, "EP-11")["child_progress"]["total"], 1);
    let list = ok(dir, &["list"]);
    let line = list.lines().find(|line| line.contains("EP-11 -")).unwrap();
    assert!(line.ends_with("| children: 0/1 done"), "{line}");

    // EP-10 is still open, so finishing EP-9 leaves the epic open.
    ok(dir, &["status", "EP-9", "Done"]);
    assert_eq!(show(dir, "EP-8")["status"], "Todo");
    ok(dir, &["status", "EP-10", "Done"]);
    let epic = show(dir, "EP-8");
    assert_eq!(epic["status"], "Done");
    assert_eq!(comments(&epic), ["All children are finished, so this epic is Done: EP-9 (Done), EP-10 (Done)."]);

    // An epic whose only child names it in `parent` closes too.
    ok(dir, &["status", "EP-12", "Done"]);
    assert_eq!(show(dir, "EP-11")["status"], "Done");
}

/// DEV-1067: a close the epic's update refuses (here its project folder is
/// read-only) keeps the child's change, warns on stderr and writes no
/// comment on the epic.
#[cfg(unix)]
#[test]
fn a_refused_close_keeps_the_childs_change_and_warns() {
    use std::os::unix::fs::PermissionsExt;

    /// Makes the folder writable again, also when an assertion fails, so the
    /// temporary workspace can be removed.
    struct Writable<'a>(&'a Path);
    impl Drop for Writable<'_> {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o755));
        }
    }

    let tmp = workspace();
    let dir = tmp.path();
    let op = dir.join(".tasks/OP");
    std::fs::create_dir_all(&op).unwrap();
    std::fs::write(
        op.join("1.yml"),
        "title: Launch\nstatus: Todo\npriority: Medium\ntype: Epic\ncreated: 2026-11-01T00:00:00Z\nrelationships:\n  children: [EP-7]\n",
    )
    .unwrap();
    std::fs::set_permissions(&op, std::fs::Permissions::from_mode(0o555)).unwrap();
    let _restore = Writable(&op);

    let out = ok(dir, &["status", "EP-7", "Done"]);
    assert!(out.contains("[lotar][warn] OP-1: Could not set OP-1 to Done"), "{out}");
    assert_eq!(show(dir, "EP-7")["status"], "Done");
    let epic = show(dir, "OP-1");
    assert_eq!(epic["status"], "Todo");
    assert!(comments(&epic).is_empty(), "{epic}");
}

/// DEV-1127: a child whose number is stored twice in its project counts as
/// `lotar list` shows it, from the first path, though `show` refuses its ID.
#[test]
fn a_child_stored_twice_in_its_project_counts_as_the_listing_shows_it() {
    let tmp = workspace();
    let dir = tmp.path();
    let copy = dir.join(".tasks/EP/web");
    std::fs::create_dir_all(&copy).unwrap();
    std::fs::write(copy.join("3.yml"), "title: Stale copy\nstatus: Done\npriority: Medium\ntype: Feature\ncreated: 2026-11-01T00:00:00Z\n").unwrap();

    let (found, out) = lotar(dir).text(&["show", "EP-3"]);
    assert!(!found, "a duplicated ID is refused: {out}");
    let out = ok(dir, &["--format", "json", "list"]);
    let value: Value = serde_json::from_str(out.trim()).unwrap();
    let listed = value["tasks"].as_array().unwrap().iter().find(|task| task["id"] == "EP-3").cloned().unwrap();
    assert_eq!(listed["title"], "Payment form");

    let progress = &show(dir, "EP-1")["child_progress"];
    assert_eq!(progress["total"], 2);
    assert_eq!(progress["done"], 0);
    assert_eq!(progress["children"][0], serde_json::json!({"id": "EP-3", "title": "Payment form", "status": "Todo", "done": false}));
}
