//! DEV-2053: `lotar init --project` warns about a default status or priority
//! the new project doesn't have, whichever layer its lists come from.

use crate::common::cli::silent_in;
use std::fs;
use std::path::Path;
use std::process::Output;
use tempfile::TempDir;

const STATUS: &str = "default_status: ";
const PRIORITY: &str = "default_priority: ";

fn ok(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = silent_in(dir);
    for var in ["LOTAR_TASKS_DIR", "LOTAR_WORKSPACE_ROOT", "LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"] {
        cmd.env_remove(var);
    }
    let output = cmd.args(args).output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A workspace with `global` as its global config; none when empty.
fn workspace(global: &str) -> TempDir {
    let tmp = TempDir::new().unwrap();
    if !global.is_empty() {
        fs::create_dir(tmp.path().join(".tasks")).unwrap();
        fs::write(tmp.path().join(".tasks/config.yml"), global).unwrap();
    }
    tmp
}

/// Creates project APP with `args` and checks that the dry run, both command names and
/// `config validate` agree on which of the two defaults are wrong, each named once by init.
fn check(dir: &Path, args: &[&str], expected: &[&str]) {
    let args = [&["init", "--yes", "--project=app"], args].concat();
    let preview = text(&ok(dir, &[&args[..], &["--dry-run"]].concat()).stderr);
    let canonical = text(&ok(dir, &[&["config"], &args[..], &["--dry-run"]].concat()).stderr);
    let real = text(&ok(dir, &args).stderr);
    assert_eq!(preview, real, "{args:?}");
    assert_eq!(canonical, real, "{args:?}");
    assert!(dir.join(".tasks/APP/config.yml").exists(), "{args:?}");

    let found = text(&ok(dir, &["config", "validate", "--project=APP"]).stdout);
    for field in [STATUS, PRIORITY] {
        let wrong = expected.contains(&field);
        assert_eq!(real.matches(field).count(), usize::from(wrong), "{args:?}: {real}");
        assert_eq!(found.contains(field), wrong, "{args:?}: {found}");
    }
}

#[test]
fn a_default_outside_the_inherited_list_warns() {
    for (global, args, expected) in [
        ("", &["--default-status=Nope"][..], &[STATUS][..]),
        ("", &["--default-priority=Nope"], &[PRIORITY]),
        ("", &["--default-status=Nope", "--default-priority=Nope"], &[STATUS, PRIORITY]),
        ("issue:\n  states: [Open, Closed]\n", &["--default-status=Todo"], &[STATUS]),
        ("issue:\n  priorities: [P1, P2]\n", &["--default-priority=Medium"], &[PRIORITY]),
        // The project's list, with the default from the global config.
        ("default:\n  status: Todo\n", &["--states=Open,Closed"], &[STATUS]),
    ] {
        check(workspace(global).path(), args, expected);
    }
}

#[test]
fn a_default_outside_the_projects_own_list_warns_once() {
    for (args, expected) in [
        (&["--states=A,B", "--default-status=Nope"][..], &[STATUS][..]),
        (&["--workflow=agile", "--default-status=Nope"], &[STATUS]),
        (&["--priorities=A,B", "--default-priority=Nope"], &[PRIORITY]),
        // One list is the project's own, the other inherited.
        (&["--states=A,B", "--default-status=Nope", "--default-priority=Nope"], &[STATUS, PRIORITY]),
    ] {
        check(workspace("").path(), args, expected);
    }
}

#[test]
fn a_default_the_project_has_gives_no_warning() {
    for (global, args) in [
        ("", &[][..]),
        ("", &["--default-status=todo", "--default-priority=high"]),
        ("", &["--priorities=P1,P2"]),
        ("issue:\n  states: [Open, Closed]\n  priorities: [P1, P2]\n", &["--default-status=Open", "--default-priority=p1"]),
        ("issue:\n  states: [Open, Closed]\n  priorities: [P1, P2]\n", &[]),
    ] {
        check(workspace(global).path(), args, &[]);
    }
}

/// `--force` replaces the project's config, so its old default doesn't count.
#[test]
fn a_reinitialized_project_is_checked_without_its_old_config() {
    let tmp = workspace("issue:\n  priorities: [P1, P2]\n");
    check(tmp.path(), &["--default-priority=Medium"], &[PRIORITY]);
    check(tmp.path(), &["--force"], &[]);
}

/// In a folder that names an instance, the lists can come from that instance.
#[test]
fn the_lists_of_the_folders_instance_count() {
    let hub = workspace("issue:\n  states: [Open, Closed]\n");
    let setting = format!("instance: '{}'\n", hub.path().join(".tasks").display());
    check(workspace(&setting).path(), &["--default-status=Open"], &[]);
    check(workspace(&setting).path(), &["--default-status=Todo"], &[STATUS]);
}
