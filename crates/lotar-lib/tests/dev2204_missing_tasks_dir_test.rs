//! DEV-2204: a command that needs an existing workspace refuses a missing
//! `--tasks-dir` or `LOTAR_TASKS_DIR` instead of creating the folder.
use crate::common;
use common::cli::{Run, lotar_in};
use std::path::{Path, PathBuf};

const READS: &[&[&str]] = &[
    &["list"],
    &["list", "--all-repos"],
    &["show", "APP-1"],
    &["status", "APP-1"],
    &["stats", "stale"],
    &["config", "show"],
    &["config", "validate"],
    &["whoami"],
    &["changelog"],
    &["sprint", "list"],
    &["release", "list"],
    &["task", "timeline", "APP-1"],
    &["task", "relationships", "APP-1"],
    &["agent", "queue"],
    &["agent", "list-jobs"],
];

const CHANGES: &[&[&str]] = &[
    &["status", "APP-1", "Done"],
    &["status", "APP-1", "Done", "--dry-run"],
    &["comment", "APP-1", "text"],
    &["priority", "APP-1", "High"],
    &["task", "edit", "APP-1", "--title", "Other"],
    &["task", "delete", "APP-1", "--yes"],
    &["sprint", "add", "1", "APP-1"],
];

/// A folder with its own repository boundary, so no tasks folder above it is found.
fn sandbox() -> tempfile::TempDir {
    let sandbox = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    std::fs::create_dir(sandbox.path().join(".git")).unwrap();
    sandbox
}

fn with_flag(dir: &Path, tasks: &Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(dir);
    cmd.env_remove("LOTAR_TASKS_DIR").env_remove("LOTAR_WORKSPACE_ROOT").arg("--tasks-dir").arg(tasks);
    cmd
}

fn with_env(dir: &Path, tasks: &Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(dir);
    cmd.env_remove("LOTAR_WORKSPACE_ROOT").env("LOTAR_TASKS_DIR", tasks);
    cmd
}

/// A command with its tasks folder set one way or the other.
type Start = fn(&Path, &Path) -> assert_cmd::Command;
const SOURCES: [(&str, Start); 2] = [("--tasks-dir", with_flag), ("LOTAR_TASKS_DIR", with_env)];

/// A workspace `name` with one ticket of `project`.
fn workspace(sandbox: &Path, name: &str, project: &str, config: &str) -> PathBuf {
    let tasks = sandbox.join(name).join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), format!("default:\n  project: {project}\n{config}")).unwrap();
    with_flag(sandbox, &tasks).succeeds(&["add", "First"]);
    tasks
}

#[test]
fn reads_and_changes_refuse_a_missing_folder_and_create_nothing() {
    let sandbox = sandbox();
    let parent = sandbox.path().join("typo");
    let missing = parent.join(".tasks");
    for (source, start) in SOURCES {
        for command in READS.iter().chain(CHANGES) {
            let text = start(sandbox.path(), &missing).output_of(command);
            let stderr = String::from_utf8_lossy(&text.stderr);
            assert_eq!(text.status.code(), Some(1), "{source} {command:?}: {stderr}");
            assert!(stderr.contains(missing.to_str().unwrap()) && stderr.contains(source), "{source} {command:?}: {stderr}");

            let json = start(sandbox.path(), &missing).output_of(&[&["--format", "json"], *command].concat());
            assert_eq!(json.status.code(), Some(1), "{source} {command:?}");
            let error: serde_json::Value = serde_json::from_slice(&json.stderr).unwrap_or_else(|err| panic!("{source} {command:?}: {err}"));
            assert_eq!(error["status"], "error");
            assert!(error["message"].as_str().unwrap().contains(missing.to_str().unwrap()), "{error}");
            assert!(!parent.exists(), "{source} {command:?} created the folder");
        }
    }
}

#[test]
fn a_missing_relative_path_never_means_the_workspace_around() {
    let sandbox = sandbox();
    let tasks = workspace(sandbox.path(), "app", "APP", "");
    let ticket = tasks.join("APP/1.yml");
    let before = std::fs::read_to_string(&ticket).unwrap();
    let sub = tasks.parent().unwrap().join("sub");
    std::fs::create_dir(&sub).unwrap();
    for dir in [tasks.parent().unwrap(), &sub] {
        for path in ["./typo/.tasks", "typo/.tasks", "././typo/.tasks", "./../typo/.tasks"] {
            for command in [&["list"][..], &["--format", "json", "comment", "APP-1", "test"]] {
                let (ok, text) = with_env(dir, Path::new(path)).text(command);
                assert!(!ok && text.contains("does not exist"), "{path} {command:?}: {text}");
            }
        }
        // One folder name is still looked up in the folders above.
        for path in [".tasks", "./.tasks"] {
            assert!(with_env(dir, Path::new(path)).text_ok(&["list"]).contains("APP-1"), "{path}");
        }
    }
    assert_eq!(std::fs::read_to_string(&ticket).unwrap(), before);
}

#[test]
fn verify_keeps_its_exit_code_and_json_error() {
    let sandbox = sandbox();
    let missing = sandbox.path().join("typo");
    for (_, start) in SOURCES {
        assert_eq!(start(sandbox.path(), &missing).output_of(&["verify"]).status.code(), Some(2));
        let json = start(sandbox.path(), &missing).output_of(&["--format", "json", "verify"]);
        assert_eq!(json.status.code(), Some(2));
        let error: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
        assert!(error["message"].as_str().unwrap().contains("typo"), "{error}");
        assert!(!missing.exists());
    }
}

#[test]
fn a_file_is_refused_as_tasks_folder() {
    let sandbox = sandbox();
    let file = sandbox.path().join("file");
    std::fs::write(&file, "").unwrap();
    for (source, start) in SOURCES {
        let (ok, text) = start(sandbox.path(), &file).text(&["list"]);
        assert!(!ok && text.contains("not a folder"), "{source}: {text}");
    }
}

#[test]
fn the_error_names_the_folder_that_holds_the_ticket() {
    let sandbox = sandbox();
    let other = workspace(sandbox.path(), "other", "OTH", "");
    let app = workspace(sandbox.path(), "app", "APP", "repos:\n  other: ../other\n");
    let missing = sandbox.path().join("typo");
    let here = app.parent().unwrap();
    for (source, start) in SOURCES {
        for command in [&["show", "OTH-1"][..], &["status", "OTH-1", "Done"], &["comment", "other:OTH-1", "about APP-1"]] {
            let (ok, text) = start(here, &missing).text(command);
            assert!(!ok && text.contains("belongs to repo other; use --tasks-dir "), "{source} {command:?}: {text}");
        }
        // An option that names a ticket, in both spellings, and one that holds text.
        for command in [
            &["agent", "list-jobs", "--ticket=OTH-1"][..],
            &["agent", "list-jobs", "--ticket", "OTH-1"],
            &["sprint", "add", "1", "OTH-1"],
            &["show", "OTH-1,OTH-2"],
            &["comment", "--message", "APP-1", "OTH-1"],
        ] {
            let (ok, text) = start(here, &missing).text(command);
            assert!(!ok && text.contains("OTH-1 belongs to repo other; use --tasks-dir "), "{source} {command:?}: {text}");
        }
        // The project of the workspace the command runs in.
        let (ok, text) = start(here, &missing).text(&["show", "APP-1"]);
        assert!(!ok && text.contains("APP-1 belongs to ") && text.trim_end().ends_with("app/.tasks"), "{source}: {text}");
        // No repo has the project.
        let (ok, text) = start(here, &missing).text(&["show", "NONE-1"]);
        assert!(!ok && !text.contains("use --tasks-dir"), "{source}: {text}");
    }
    // A mistyped flag: the environment still names the workspace.
    let (ok, text) = with_env(&other, &app).text(&["--tasks-dir", missing.to_str().unwrap(), "show", "OTH-1"]);
    assert!(!ok && text.contains("belongs to repo other"), "{text}");
    assert!(!missing.exists());
}

#[test]
fn commands_that_start_a_workspace_create_the_folder() {
    let starters: [&[&str]; 5] = [
        &["--project", "NEW", "add", "First"],
        &["--project", "NEW", "task", "add", "First"],
        &["init", "--project", "NEW"],
        &["config", "init", "--project", "NEW"],
        &["config", "set", "default.project", "NEW"],
    ];
    for (source, start) in SOURCES {
        for command in starters {
            let sandbox = sandbox();
            let tasks = sandbox.path().join("new/.tasks");
            start(sandbox.path(), &tasks).succeeds(command);
            assert!(tasks.is_dir(), "{source} {command:?}");
        }
    }
}

#[test]
fn a_preview_of_a_new_workspace_creates_nothing() {
    let previews: [&[&str]; 3] = [
        &["--project", "NEW", "add", "First", "--dry-run"],
        &["config", "init", "--project", "NEW", "--dry-run"],
        &["config", "set", "default.project", "NEW", "--dry-run"],
    ];
    for (source, start) in SOURCES {
        for command in previews {
            let sandbox = sandbox();
            let tasks = sandbox.path().join("new");
            start(sandbox.path(), &tasks).succeeds(command);
            assert!(!tasks.exists(), "{source} {command:?} created the folder");
        }
    }
}

#[test]
fn list_in_an_empty_folder_says_that_it_holds_no_project() {
    let sandbox = sandbox();
    let empty = sandbox.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    for (source, start) in SOURCES {
        let text = start(sandbox.path(), &empty).text_ok(&["list", "some words"]);
        assert!(text.contains("holds no project") && text.contains(empty.to_str().unwrap()), "{source}: {text}");
        let json = start(sandbox.path(), &empty).json_ok(&["--format", "json", "list"]);
        assert!(json["message"].as_str().unwrap().contains("holds no project"), "{source}: {json}");
        assert_eq!(json["total"], 0);
    }
    // A folder with a project keeps the usual message.
    let tasks = workspace(sandbox.path(), "app", "APP", "");
    assert!(with_flag(sandbox.path(), &tasks).text_ok(&["list", "nothing-like-it"]).contains("No tasks found"));
}
