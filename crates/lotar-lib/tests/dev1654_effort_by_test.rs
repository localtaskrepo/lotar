//! DEV-1654: `stats effort --by` refuses a name that is no field instead of
//! printing one total without a name, and names the row without a value.

use crate::common::cli::{Run, silent_in};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn task(dir: &Path, fields: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("1.yml"), format!("title: T\nstatus: Todo\npriority: Medium\ntype: Feature\neffort: 3h\n{fields}")).unwrap();
}

/// `DEMO` uses the global configuration; `OTHER` declares `squad` itself.
fn workspace(global: &str) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let tasks = tmp.path().join(".tasks");
    task(&tasks.join("DEMO"), "tags: [ui]\nreporter: ann\ncustom_fields:\n  team: red\n");
    task(&tasks.join("OTHER"), "assignee: bob\ncustom_fields:\n  squad: blue\n");
    fs::write(tasks.join("config.yml"), format!("default:\n  project: DEMO\n{global}")).unwrap();
    fs::write(tasks.join("OTHER/config.yml"), "custom_fields: [squad]\n").unwrap();
    tmp
}

fn run(tmp: &TempDir, args: &[&str]) -> std::process::Output {
    silent_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").output_of(&[&["stats", "effort"], args].concat())
}

fn text(tmp: &TempDir, args: &[&str]) -> String {
    let out = run(tmp, args);
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn keys(tmp: &TempDir, args: &[&str]) -> Vec<Value> {
    let out = text(tmp, &[args, &["--format", "json"]].concat());
    let stats: Value = serde_json::from_str(&out).unwrap_or_else(|err| panic!("{err}: {out}"));
    let mut keys: Vec<Value> = stats["items"].as_array().unwrap().iter().map(|row| row["key"].clone()).collect();
    keys.sort_by_key(Value::to_string);
    keys
}

fn refused(tmp: &TempDir, args: &[&str], message: &str) {
    let out = run(tmp, args);
    assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains(message), "{args:?}: {out:?}");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("3.00h"), "{args:?}: {out:?}");
}

#[test]
fn a_name_that_is_no_field_is_an_error() {
    // The default `*` wildcard does not count as a declaration.
    for global in ["", "custom_fields: [team]\n"] {
        let tmp = workspace(global);
        let message = "Invalid --by 'asignee': not a builtin key or declared custom field (use field:asignee for any custom field)";
        refused(&tmp, &["--by", "asignee"], message);
        refused(&tmp, &["--by", "asignee", "--global"], message);
        // A ticket field that is no grouping key had one row without a name too.
        refused(&tmp, &["--by", "title"], "Invalid --by 'title'");
        refused(&tmp, &["--by", ""], "(use field:<name> for any custom field)");
        refused(&tmp, &["--by", "field:"], "(use field:<name> for any custom field)");
        // Also when there is nothing to count.
        refused(&tmp, &["--by", "asignee", "--filter", "status:Done"], message);
    }
}

#[test]
fn builtin_keys_work_in_any_letter_case() {
    let tmp = workspace("");
    for (by, key) in [
        ("reporter", "ann"),
        ("type", "Feature"),
        ("task-type", "Feature"),
        ("status", "Todo"),
        ("PRIORITY", "Medium"),
        ("Project", "DEMO"),
        ("tag", "ui"),
        (" Tags ", "ui"),
    ] {
        assert_eq!(keys(&tmp, &["--by", by]), [json!(key)], "--by {by}");
    }
    assert_eq!(keys(&tmp, &["--by", "Assignee", "--project", "OTHER"]), [json!("bob")]);
}

#[test]
fn declared_fields_and_the_field_prefix_are_accepted() {
    let tmp = workspace("custom_fields: [team]\n");
    assert_eq!(keys(&tmp, &["--by", "Team"]), [json!("red")]);
    assert_eq!(keys(&tmp, &["--by", "field:team"]), [json!("red")]);
    assert_eq!(keys(&tmp, &["--by", "field:nobody_has_it"]), [json!("")]);
    // LoTaR's own fields need no declaration.
    assert_eq!(keys(&tmp, &["--by", "finding"]), [json!("")]);
}

#[test]
fn a_field_counts_as_declared_in_the_projects_the_command_covers() {
    let tmp = workspace("custom_fields: [team]\n");
    assert_eq!(keys(&tmp, &["--by", "squad", "--project", "OTHER"]), [json!("blue")]);
    assert_eq!(keys(&tmp, &["--by", "squad", "--global"]), [json!(""), json!("blue")]);
    refused(&tmp, &["--by", "squad"], "Invalid --by 'squad'");
}

#[test]
fn with_global_the_fields_of_a_nested_workspace_count() {
    let tmp = workspace("custom_fields: [team]\n");
    let nested = tmp.path().join("pkg/.tasks");
    task(&nested.join("PKG"), "custom_fields:\n  crew: green\n");
    fs::write(nested.join("config.yml"), "default:\n  project: PKG\ncustom_fields: [crew]\n").unwrap();
    assert_eq!(keys(&tmp, &["--by", "project", "--global"]), [json!("DEMO"), json!("OTHER"), json!("PKG")]);
    assert_eq!(keys(&tmp, &["--by", "crew", "--global"]), [json!(""), json!("green")]);
}

#[test]
fn the_row_of_tickets_without_a_value_has_a_name() {
    let tmp = workspace("");
    for by in ["assignee", "field:nobody_has_it"] {
        assert_eq!(text(&tmp, &["--by", by]), "    3.00h  (none)\n");
        assert_eq!(keys(&tmp, &["--by", by]), [json!("")], "JSON stays as it was");
    }
}
