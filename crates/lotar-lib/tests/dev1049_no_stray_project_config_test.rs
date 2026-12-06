//! DEV-1049: `config set --project <unknown>` and a command on a task that
//! does not exist leave `.tasks` unchanged: no new project folder, no root
//! config.

use crate::common;
use common::lotar_cmd;
use std::path::{Path, PathBuf};

fn lotar(dir: &Path, args: &[&str]) -> std::process::Output {
    lotar_cmd()
        .expect("binary 'lotar' not found")
        .env("LOTAR_TEST_SILENT", "1")
        .env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("failed to run lotar")
}

fn listing(root: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            out.push(path.strip_prefix(root).unwrap().to_path_buf());
            if path.is_dir() {
                walk(root, &path, out);
            }
        }
    }
    let mut paths = Vec::new();
    walk(root, root, &mut paths);
    paths.sort();
    paths
}

fn workspace_with_one_project() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join(".tasks").join("STD");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("config.yml"), "project:\n  name: STD\n").unwrap();
    std::fs::write(
        project.join("1.yml"),
        "title: seed\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-12-05T00:00:00Z\nmodified: 2026-12-05T00:00:00Z\n",
    )
    .unwrap();
    tmp
}

#[test]
fn config_set_on_an_unknown_project_fails_and_writes_nothing() {
    let tmp = workspace_with_one_project();
    let before = listing(tmp.path());

    let output = lotar(tmp.path(), &["config", "set", "issue.types", "Feature", "--project", "Zed"]);
    assert!(!output.status.success(), "config set on an unknown project must fail");
    let stderr = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(stderr.contains("config init --project"), "the error hints how to create the project: {stderr}");
    assert_eq!(listing(tmp.path()), before);

    let output = lotar(tmp.path(), &["config", "set", "issue.types", "Feature", "--project", "STD"]);
    assert!(output.status.success(), "an existing project still takes the change: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn a_failed_task_command_writes_no_config() {
    let tmp = workspace_with_one_project();
    let before = listing(tmp.path());

    for args in [&["comment", "TST-1", "-m", "hi"][..], &["status", "TST-1", "Done"][..]] {
        let output = lotar(tmp.path(), args);
        assert!(!output.status.success(), "lotar {args:?} on a missing task must fail");
        assert_eq!(listing(tmp.path()), before, "lotar {args:?} left files behind");
    }
}

/// DEV-1100: a default project without a folder is refused the same way.
#[test]
fn config_set_on_a_missing_default_project_fails_and_writes_nothing() {
    let tmp = workspace_with_one_project();
    std::fs::write(tmp.path().join(".tasks").join("config.yml"), "default:\n  project: QQQ\n").unwrap();
    let before = listing(tmp.path());

    let output = lotar(tmp.path(), &["config", "set", "issue.types", "Feature"]);
    assert!(!output.status.success(), "config set on a missing default project must fail");
    let stderr = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(stderr.contains("config init --project QQQ"), "the error hints how to create the project: {stderr}");
    assert_eq!(listing(tmp.path()), before);
}
