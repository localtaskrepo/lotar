//! DEV-152 retired `agent.automation`; DEV-1181 removed it. Agent job
//! lifecycle is automation rules (`on.job_started` and friends). A config file
//! that still has the block is refused like any invalid field, and the
//! `agent_on_*` keys of `config set` are gone with a hint.

use std::path::{Path, PathBuf};

use crate::common;
const GLOBAL: &str = "default:\n  project: AB\nagent:\n  automation:\n    on_start:\n      set_status: InProgress\n    on_success:\n      set_status: NeedsReview\n      reassign_to: assignee_or_reporter\n";
const PROJECT: &str = "project:\n  name: AB\nagent:\n  automation:\n    on_failure:\n      set_status: Blocked\n";

fn workspace() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("AB")).unwrap();
    std::fs::write(tasks.join("config.yml"), GLOBAL).unwrap();
    std::fs::write(tasks.join("AB/config.yml"), PROJECT).unwrap();
    (tmp, tasks)
}

fn run(tasks: &Path, args: &[&str]) -> (bool, String) {
    let mut cmd = common::cargo_bin_silent();
    cmd.env("LOTAR_IGNORE_HOME_CONFIG", "1");
    cmd.current_dir(tasks.parent().unwrap());
    cmd.arg("--tasks-dir").arg(tasks);
    let out = cmd.args(args).output().unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

fn assert_refused(out: &str) {
    assert!(out.contains("'agent.automation' was removed"), "{out}");
    assert!(out.contains("on.job_started"), "{out}");
    assert!(out.contains("lotar help automation"), "{out}");
}

#[test]
fn a_global_config_with_the_block_is_refused() {
    let (_tmp, tasks) = workspace();
    std::fs::remove_file(tasks.join("AB/config.yml")).unwrap();
    let (ok, out) = run(&tasks, &["config", "validate"]);
    assert!(!ok, "{out}");
    assert_refused(&out);
    let (ok, out) = run(&tasks, &["add", "Refused"]);
    assert!(!ok, "{out}");
    assert_refused(&out);
}

#[test]
fn a_project_config_with_the_block_is_refused() {
    let (_tmp, tasks) = workspace();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: AB\n").unwrap();
    let (ok, out) = run(&tasks, &["config", "validate", "--project", "AB"]);
    assert!(!ok, "{out}");
    assert_refused(&out);
}

#[test]
fn the_flat_key_is_refused_too() {
    let parsed = lotar::config::normalization::parse_global_from_yaml_str("agent_automation: {on_start: {set_status: Doing}}\n");
    let Err(error) = parsed else { panic!("agent_automation parsed") };
    assert_refused(&error.to_string());
}

#[test]
fn the_old_config_set_keys_are_removed_with_a_hint() {
    let (_tmp, tasks) = workspace();
    for key in ["agent_on_start_status", "agent_on_success_reassign_to", "agent.automation.on_cancel.set_status"] {
        let (ok, out) = run(&tasks, &["config", "set", key, "Todo", "--global"]);
        assert!(!ok, "{key}: {out}");
        assert!(out.contains(&format!("'{key}' was removed")), "{out}");
        assert!(out.contains("job_started"), "{out}");
        assert!(!out.contains("Valid flat fields"), "the hint replaces the list: {out}");
    }
}
