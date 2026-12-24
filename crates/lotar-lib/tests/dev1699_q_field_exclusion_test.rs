//! DEV-1699: `-quarter=Q1 merge` excludes the declared custom field `quarter`;
//! any other argument that starts with `-q` stays the flag with its query.

use crate::common;
use common::cli::{Run, silent_in};
use serde_json::Value;
use std::path::Path;

/// AB-1 and AB-2 match the word `merge`; only AB-1 has the field values.
/// `quarter` is declared for the workspace, `quality` only by project AB.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("AB")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: AB\ncustom:\n  fields: [quarter, team, '*']\n").unwrap();
    std::fs::write(tasks.join("AB/config.yml"), "custom:\n  fields: [quarter, team, quality, '*']\n").unwrap();
    for (number, fields) in [
        (1, "title: draft merge quarter:Q1\ncustom_fields:\n  quarter: Q1\n  quality: very good\n  team: a\n"),
        (2, "title: final merge\n"),
        (3, "title: other\n"),
    ] {
        std::fs::write(tasks.join(format!("AB/{number}.yml")), format!("{fields}status: Todo\ncreated: 2026-01-01T00:00:00Z\n")).unwrap();
    }
    tmp
}

fn ids(ws: &Path, args: &[&str]) -> Vec<String> {
    let out = silent_in(ws).succeeds(&[&["--format", "json"], args].concat());
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut ids: Vec<String> =
        json["tasks"].as_array().unwrap_or_else(|| panic!("{json}")).iter().map(|task| task["id"].as_str().unwrap().to_string()).collect();
    ids.sort();
    ids
}

#[test]
fn a_declared_field_starting_with_q_is_excluded() {
    let ws = workspace();
    let list = [&["list"][..], &["ls"], &["task", "list"], &["-p", "AB", "list"], &["list", "--all-repos"]];
    for command in list.into_iter().chain([&["sprint", "backlog"][..], &["release", "backlog"]]) {
        for exclusion in ["-quarter=Q1", "-Quarter=Q1", "-qUARTER=Q1", "-quality=\"very good\"", "-quarter=Q1 -status:Done"] {
            for query in [format!("merge {exclusion}"), format!("{exclusion} merge")] {
                assert_eq!(ids(ws.path(), &[command, &[&query]].concat()), ["AB-2"], "{command:?} {query}");
            }
        }
    }
    // Search text, as behind the word.
    for query in ["merge -quarter:Q1", "-quarter:Q1 merge"] {
        assert_eq!(ids(ws.path(), &["list", query]), ["AB-2"], "{query}");
    }
}

#[test]
fn other_arguments_starting_with_q_stay_the_flag() {
    let ws = workspace();
    for (args, expected) in [
        (&["-qstatus:Todo merge"][..], &["AB-1", "AB-2"][..]),
        (&["-qteam=a merge"], &["AB-1"]),
        (&["-qquarter=Q1 merge"], &["AB-1"]),
        (&["-qfinal merge"], &["AB-2"]),
        (&["-q=team=a merge"], &["AB-1"]),
        (&["-q", "-quarter=Q1 merge"], &["AB-2"]),
        (&["--search", "-quarter=Q1 merge"], &["AB-2"]),
    ] {
        assert_eq!(ids(ws.path(), &[&["list"], args].concat()), expected, "{args:?}");
    }
}
