//! DEV-1927: without `--prefix`, `lotar init` never takes the folder of a
//! project with another name, with `--force` neither.

use crate::common::cli::silent_in;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use tempfile::TempDir;

fn run(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = silent_in(dir);
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"] {
        cmd.env_remove(var);
    }
    cmd.args(args).output().unwrap()
}

fn ok(dir: &Path, args: &[&str]) {
    let output = run(dir, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
}

/// Every file below `dir` with its content.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    found
}

fn config(dir: &Path, prefix: &str) -> String {
    fs::read_to_string(dir.join(".tasks").join(prefix).join("config.yml")).unwrap()
}

/// `init` for `name` is refused in every form, names `owner` and `free`, and changes no file.
fn assert_refused(dir: &Path, name: &str, owner: &str, free: &str) {
    let project = format!("--project={name}");
    let before = files(dir);
    for command in [&["init"][..], &["config", "init"]] {
        for flags in [&[][..], &["--force"], &["--dry-run"], &["--force", "--dry-run"]] {
            let args = [command, &["--yes", &project], flags].concat();
            let output = run(dir, &args);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "{args:?} succeeded: {output:?}");
            assert!(stderr.contains(&format!("already used by project '{owner}'")), "{args:?}: {stderr}");
            assert!(stderr.contains(&format!("--prefix={free}")), "{args:?}: {stderr}");
            assert!(!stderr.contains("--force"), "{args:?}: {stderr}");
            assert_eq!(files(dir), before, "{args:?} changed files");
        }
    }
}

#[test]
fn init_refuses_the_prefix_of_a_project_with_another_name() {
    for (owner, name, free) in [("team", "team2", "TEAM2"), ("backend", "backoffice", "BACK2"), ("backend", "back", "BACK2")] {
        let tmp = TempDir::new().unwrap();
        ok(tmp.path(), &["init", "--yes", &format!("--project={owner}"), "--states=Todo,Doing,Done"]);
        assert_refused(tmp.path(), name, owner, free);
        // The suggested prefix works.
        ok(tmp.path(), &["init", "--yes", &format!("--project={name}"), &format!("--prefix={free}")]);
    }
}

#[test]
fn the_suggested_prefix_is_neither_a_folder_nor_a_project_name() {
    let tmp = TempDir::new().unwrap();
    ok(tmp.path(), &["init", "--yes", "--project=team"]);
    ok(tmp.path(), &["init", "--yes", "--project=other", "--prefix=TEAM2"]);
    ok(tmp.path(), &["init", "--yes", "--project=team3", "--prefix=THREE"]);
    assert_refused(tmp.path(), "teamwork", "team", "TEAM4");
}

#[test]
fn force_reinitializes_the_same_project_in_any_letter_case() {
    let tmp = TempDir::new().unwrap();
    ok(tmp.path(), &["init", "--yes", "--project=backend"]);
    for name in ["backend", "BackEnd"] {
        ok(tmp.path(), &["init", "--yes", &format!("--project={name}"), "--states=Todo,Doing,Done", "--force"]);
        let text = config(tmp.path(), "BACK");
        assert!(text.contains(name) && text.contains("Doing"), "{text}");
    }
}

#[test]
fn force_takes_a_folder_without_a_config() {
    let tmp = TempDir::new().unwrap();
    fs::create_dir_all(tmp.path().join(".tasks/TEAM")).unwrap();
    ok(tmp.path(), &["init", "--yes", "--project=team2", "--force"]);
    assert!(config(tmp.path(), "TEAM").contains("team2"));
}

#[test]
fn an_explicit_prefix_with_force_still_overwrites() {
    let tmp = TempDir::new().unwrap();
    ok(tmp.path(), &["init", "--yes", "--project=team"]);
    ok(tmp.path(), &["init", "--yes", "--project=team2", "--prefix=TEAM", "--force"]);
    assert!(config(tmp.path(), "TEAM").contains("team2"));
}
