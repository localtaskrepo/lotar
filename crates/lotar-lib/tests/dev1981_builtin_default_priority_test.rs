//! DEV-1981: the config checks warn about a default priority the list lacks
//! only when a config sets it, not for the built-in `Medium`.

use crate::common::cli::silent_in;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const LISTS: &str = "issue.priorities: [P1, P2]\n";
const SET: &str = "default.priority: Medium\n";

/// A workspace whose global and project config are these.
fn workspace(global: &str, project: &str) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let demo = tmp.path().join(".tasks/DEMO");
    fs::create_dir_all(&demo).unwrap();
    fs::write(tmp.path().join(".tasks/config.yml"), format!("default.project: DEMO\n{global}")).unwrap();
    fs::write(demo.join("config.yml"), format!("project.name: demo\n{project}")).unwrap();
    tmp
}

/// Whether the command's output holds a warning about the default priority.
fn warns_with(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> bool {
    let mut cmd = silent_in(dir);
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT", "LOTAR_DEFAULT_PRIORITY"] {
        cmd.env_remove(var);
    }
    let output = cmd.args(args).envs(env.iter().copied()).output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    let text = [output.stdout, output.stderr].concat();
    String::from_utf8_lossy(&text).to_lowercase().contains("default priority")
}

fn warns(dir: &Path, args: &[&str]) -> bool {
    warns_with(dir, args, &[])
}

const VERIFY: &[&str] = &["verify"];
const VALIDATE_GLOBAL: &[&str] = &["config", "validate", "--global"];
const VALIDATE_PROJECT: &[&str] = &["config", "validate", "--project", "DEMO"];
const SET_GLOBAL: &[&str] = &["config", "set", "issue_types", "Bug,Feature", "--global"];
const SET_PROJECT: &[&str] = &["config", "set", "issue_types", "Bug,Feature", "--project", "DEMO"];

#[test]
fn the_built_in_default_priority_gives_no_warning() {
    for (global, project) in [("", LISTS), (LISTS, "")] {
        for args in [VERIFY, VALIDATE_GLOBAL, VALIDATE_PROJECT, SET_GLOBAL, SET_PROJECT] {
            let tmp = workspace(global, project);
            assert!(!warns(tmp.path(), args), "global {global:?}, project {project:?}: {args:?}");
        }
    }
    let tmp = TempDir::new().unwrap();
    assert!(!warns(tmp.path(), &["init", "--yes", "--global", "--priorities=P1,P2"]));
}

/// Also when the config sets the value that is built in.
#[test]
fn a_configured_default_priority_the_list_lacks_still_warns() {
    let set_global = format!("{LISTS}{SET}");
    let other_global = format!("{LISTS}default.priority: Urgent\n");
    let all = &[VERIFY, VALIDATE_GLOBAL, VALIDATE_PROJECT, SET_GLOBAL, SET_PROJECT][..];
    let project_only = &[VERIFY, VALIDATE_PROJECT, SET_PROJECT][..];
    for (global, project, commands) in [
        (set_global.as_str(), "", all),
        (other_global.as_str(), "", all),
        (SET, LISTS, project_only),
        ("", set_global.as_str(), project_only),
        (LISTS, SET, project_only),
    ] {
        for args in commands {
            let tmp = workspace(global, project);
            assert!(warns(tmp.path(), args), "global {global:?}, project {project:?}: {args:?}");
        }
    }

    let tmp = workspace(LISTS, "");
    for args in [VERIFY, VALIDATE_GLOBAL, VALIDATE_PROJECT, SET_GLOBAL, SET_PROJECT] {
        assert!(warns_with(tmp.path(), args, &[("LOTAR_DEFAULT_PRIORITY", "Medium")]), "{args:?}");
    }
    let tmp = TempDir::new().unwrap();
    assert!(warns(tmp.path(), &["init", "--yes", "--global", "--priorities=P1,P2", "--default-priority=Medium"]));
}

/// `config set` checks the config as the change leaves it.
#[test]
fn setting_the_default_priority_warns_and_clearing_it_does_not() {
    let set = |scope: &[&str], value: &str, global: &str, project: &str| {
        let tmp = workspace(global, project);
        warns(tmp.path(), &[&["config", "set", "default.priority", value], scope].concat())
    };
    let project = &["--project", "DEMO"][..];
    assert!(set(project, "Medium", LISTS, ""));
    assert!(set(&["--global"], "Medium", LISTS, ""));
    assert!(!set(project, "", LISTS, SET));
    assert!(!set(project, "P1", LISTS, SET));
}
