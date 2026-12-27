//! DEV-2035: a read that goes on without a broken global config says so once
//! on stderr, naming the file and line; a command that fails still fails.

use crate::common::cli::{Run, lotar_in};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use tempfile::TempDir;

const BROKEN: &str = "default:\n  reporter: ann\n   assignee: bob\n";

fn workspace() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let tasks = tmp.path().canonicalize().unwrap().join(".tasks");
    fs::create_dir_all(tasks.join("APP")).unwrap();
    fs::write(tasks.join("config.yml"), BROKEN).unwrap();
    fs::write(tasks.join("APP/config.yml"), "project:\n  name: App\n").unwrap();
    fs::write(tasks.join("APP/1.yml"), "title: One\nstatus: Todo\npriority: Medium\ntask_type: Feature\n").unwrap();
    (tmp, tasks)
}

fn run(tasks: &Path, args: &[&str]) -> Output {
    let mut cmd = lotar_in(tasks.parent().unwrap());
    for var in ["LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT", "LOTAR_TEST_SILENT"] {
        cmd.env_remove(var);
    }
    cmd.env("LOTAR_TASKS_DIR", tasks).output_of(args)
}

fn assert_warned_once(output: &Output, config: &Path, case: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let warning = format!("Global config is ignored: Invalid config YAML at line 3 column 12 ({}). Run lotar config validate.", config.display());
    assert_eq!(stderr.matches(&warning).count(), 1, "{case}: warns once\n{stderr}");
    assert_eq!(stderr.matches("is ignored").count(), 1, "{case}: no other warning\n{stderr}");
}

#[test]
fn reads_warn_once_about_a_broken_global_config() {
    let (_tmp, tasks) = workspace();
    let config = tasks.join("config.yml");
    for command in [&["list", "--project=APP"][..], &["show", "APP-1"], &["config", "show", "--project=APP"]] {
        let text = run(&tasks, command);
        assert!(text.status.success(), "{command:?}: {text:?}");
        assert_warned_once(&text, &config, &format!("{command:?}"));

        let args = [&["--format", "json"], command].concat();
        let json = run(&tasks, &args);
        assert!(json.status.success(), "{args:?}: {json:?}");
        assert_warned_once(&json, &config, &format!("{args:?}"));
        serde_json::from_slice::<Value>(&json.stdout).unwrap_or_else(|err| panic!("{args:?}: stdout is JSON: {err}\n{json:?}"));
    }
}

#[test]
fn commands_that_need_the_global_config_still_fail() {
    let (_tmp, tasks) = workspace();
    for args in [&["list"][..], &["add", "Two", "--project=APP"], &["status", "APP-1", "InProgress"], &["config", "validate"]] {
        let output = run(&tasks, args);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
    }
    assert!(!tasks.join("APP/2.yml").exists());
}

#[test]
fn a_missing_global_config_gives_no_warning() {
    let (_tmp, tasks) = workspace();
    fs::remove_file(tasks.join("config.yml")).unwrap();
    let output = run(&tasks, &["list", "--project=APP"]);
    assert!(output.status.success(), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("is ignored"), "{output:?}");
}

/// A folder that names an instance whose config is broken.
#[test]
fn reads_warn_once_about_a_broken_instance_config() {
    let (tmp, tasks) = workspace();
    let hub = tmp.path().canonicalize().unwrap().join("hub/.tasks");
    fs::create_dir_all(&hub).unwrap();
    fs::write(hub.join("config.yml"), BROKEN).unwrap();
    fs::write(tasks.join("config.yml"), format!("instance: {}\n", hub.display())).unwrap();
    let output = run(&tasks, &["list", "--project=APP"]);
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let warning = format!("Instance config is ignored: Invalid config YAML at line 3 column 12 ({}).", hub.join("config.yml").display());
    assert_eq!(stderr.matches(&warning).count(), 1, "{stderr}");
}
