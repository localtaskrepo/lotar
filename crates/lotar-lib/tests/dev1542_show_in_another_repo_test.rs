//! DEV-1542: `show`, `task timeline` and `task relationships` read a ticket
//! of another registered repo by its ID; commands that change one refuse it.
use crate::common;
use common::cli::{Run, lotar_in};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const READS: [&[&str]; 3] = [&["show"], &["task", "timeline"], &["task", "relationships"]];

fn lotar_at(tasks: &Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(tasks.parent().unwrap());
    cmd.env("LOTAR_TEST_MODE", "1").env_remove("LOTAR_TASKS_DIR").arg("--tasks-dir").arg(tasks);
    cmd
}

fn failure(tasks: &Path, args: &[&str]) -> String {
    let (ok, text) = lotar_at(tasks).text(args);
    assert!(!ok, "lotar {args:?} succeeded:\n{text}");
    text
}

fn with<'a>(command: &[&'a str], id: &'a str) -> Vec<&'a str> {
    [command, &[id]].concat()
}

/// Every file below `root` with its content.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(root).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
    found
}

/// `app` (APP-1) registers `other` (OTH-1, OTH-2), `one` and `two` (both
/// with a project DUP), a missing folder and one that is a file.
fn repos(sandbox: &Path) -> (PathBuf, PathBuf) {
    let folder = |repo: &str, config: &str, projects: &[&str]| {
        let tasks = sandbox.join(repo).join(".tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        std::fs::write(tasks.join("config.yml"), config).unwrap();
        for project in projects {
            lotar_at(&tasks).succeeds(&["--project", project, "add", &format!("First of {repo}")]);
        }
        tasks
    };
    std::fs::write(sandbox.join("file"), "").unwrap();
    let app =
        folder("app", "default:\n  project: APP\nrepos:\n  other: ../other\n  one: ../one\n  two: ../two\n  gone: ../missing\n  file: ../file\n", &["APP"]);
    let other = folder("other", "default:\n  project: OTH\n", &["OTH"]);
    folder("one", "default:\n  project: DUP\n", &["DUP"]);
    folder("two", "default:\n  project: DUP\n", &["DUP"]);
    lotar_at(&other).succeeds(&["add", "Second of other", "--depends-on", "OTH-1"]);
    (app, other)
}

#[test]
fn reads_a_ticket_of_another_registered_repo_and_says_where_it_is() {
    let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (app, _) = repos(sandbox.path());
    let before = files(sandbox.path());
    for id in ["OTH-2", "other:OTH-2"] {
        for command in READS {
            let text = lotar_at(&app).stdout_ok(&with(command, id));
            let first = text.lines().next().unwrap();
            assert!(first.starts_with("From repo other: ") && first.ends_with("other/.tasks"), "{command:?} {id}: {text}");

            let json = lotar_at(&app).json_ok(&[&["--format", "json"], with(command, id).as_slice()].concat());
            let shown = json.get("id").or_else(|| json.get("task_id")).unwrap();
            assert_eq!(shown, "OTH-2", "{command:?} {id}: {json}");
        }
        assert!(lotar_at(&app).stdout_ok(&["show", id]).contains("Second of other"));
        assert!(lotar_at(&app).stdout_ok(&["task", "relationships", id]).contains("OTH-1"));
    }
    // A ticket of this folder names no repo.
    assert!(lotar_at(&app).stdout_ok(&["show", "APP-1"]).starts_with("APP-1"));
    assert_eq!(files(sandbox.path()), before);
}

#[test]
fn a_project_of_this_folder_is_never_looked_up_elsewhere() {
    let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (app, other) = repos(sandbox.path());
    // The other repo has an APP-2, this one only APP-1.
    std::fs::create_dir_all(other.join("APP")).unwrap();
    for title in ["Foreign one", "Foreign two"] {
        lotar_at(&other).succeeds(&["--project", "APP", "add", title]);
    }
    assert!(lotar_at(&app).stdout_ok(&["show", "APP-1"]).contains("First of app"));
    for command in READS {
        let text = failure(&app, &with(command, "APP-2"));
        assert!(text.contains("not found") && !text.contains("other"), "{command:?}: {text}");
    }
    assert!(lotar_at(&app).stdout_ok(&["show", "other:APP-2"]).contains("Foreign two"));
}

#[test]
fn commands_that_change_a_ticket_refuse_one_in_another_repo() {
    let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (app, _) = repos(sandbox.path());
    let before = files(sandbox.path());
    for id in ["OTH-1", "other:OTH-1"] {
        for args in [
            vec!["status", id, "Done"],
            vec!["assignee", id, "ann"],
            vec!["assignee", id, "--clear"],
            vec!["comment", id, "-m", "Hello"],
            vec!["task", "edit", id, "--title", "Changed"],
            vec!["task", "delete", id, "--yes"],
        ] {
            let text = failure(&app, &args);
            assert!(text.contains("repo other") && text.contains("--tasks-dir ") && text.contains("other/.tasks"), "{args:?}: {text}");
        }
    }
    assert_eq!(files(sandbox.path()), before);
}

#[test]
fn a_ticket_in_no_repo_or_in_several_is_not_found() {
    let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (app, _) = repos(sandbox.path());
    for command in READS {
        let none = failure(&app, &with(command, "NONE-1"));
        assert!(none.contains("not found") && !none.contains("repo"), "{command:?}: {none}");

        let several = failure(&app, &with(command, "DUP-1"));
        assert!(several.contains("not found") && several.contains("one, two") && several.contains("one:DUP-1"), "{command:?}: {several}");
        lotar_at(&app).succeeds(&with(command, "one:DUP-1"));

        let missing = failure(&app, &with(command, "OTH-9"));
        assert!(missing.contains("not found") && missing.contains("in repo other: "), "{command:?}: {missing}");

        for (id, reason) in [("nope:OTH-1", "not registered"), ("gone:OTH-1", "no tasks folder"), ("file:OTH-1", "no tasks folder")] {
            let text = failure(&app, &with(command, id));
            assert!(text.contains("not found") && text.contains(reason), "{command:?} {id}: {text}");
        }
    }
    assert!(failure(&app, &["status", "DUP-1", "Done"]).contains("one, two"));
}
