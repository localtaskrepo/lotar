//! DEV-1930: `lotar stats` counts a priority, status or type saved in another
//! letter case with the configured value, not apart from it.

use crate::common::cli::{Run, silent_in};
use std::path::Path;

fn write(root: &Path, file: &str, content: &str) {
    let path = root.join(".tasks").join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// With `created`, as lotar saves it: a file without it is read leniently,
/// which already gives built-in values their usual spelling.
fn ticket(root: &Path, id: &str, value: [&str; 3]) {
    let [status, priority, kind] = value;
    let number: u32 = id.split('/').next_back().unwrap().parse().unwrap();
    let dates = format!("created: 2026-01-01T00:00:00Z\nmodified: 2026-01-{number:02}T00:00:00Z\n");
    write(root, &format!("{id}.yml"), &format!("title: T\nstatus: {status}\npriority: {priority}\ntype: {kind}\neffort: 1h\n{dates}"));
}

/// The groups as `(key, tickets)`, in the order printed.
fn groups(root: &Path, args: &[&str], count: &str) -> Vec<(String, u64)> {
    let out = silent_in(root).json_ok(&[&["--format", "json", "stats"], args].concat());
    let items = out["items"].as_array().unwrap();
    items.iter().map(|item| (item["key"].as_str().unwrap().to_string(), item[count].as_u64().unwrap())).collect()
}

/// `stats distribution` and `stats effort` both give `expected`.
fn assert_groups(root: &Path, field: &str, scope: &[&str], expected: &[(&str, u64)]) {
    let expected: Vec<(String, u64)> = expected.iter().map(|(key, count)| (key.to_string(), *count)).collect();
    assert_eq!(groups(root, &[&["distribution", "--field", field], scope].concat(), "count"), expected, "distribution {field}");
    assert_eq!(groups(root, &[&["effort", "--by", field], scope].concat(), "tasks"), expected, "effort {field}");
}

#[test]
fn letter_case_does_not_split_a_configured_value() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: TEST\n");
    ticket(root, "TEST/1", ["todo", "high", "bug"]);
    ticket(root, "TEST/2", ["TODO", "HIGH", "BUG"]);
    ticket(root, "TEST/3", ["Todo", "High", "Bug"]);
    ticket(root, "TEST/4", ["Done", "Low", "Feature"]);
    let files = || [1, 2, 3, 4].map(|n| std::fs::read_to_string(root.join(format!(".tasks/TEST/{n}.yml"))).unwrap());
    let before = files();

    assert_groups(root, "priority", &[], &[("High", 3), ("Low", 1)]);
    assert_groups(root, "status", &[], &[("Todo", 3), ("Done", 1)]);
    assert_groups(root, "type", &[], &[("Bug", 3), ("Feature", 1)]);
    assert_eq!(files(), before);
}

#[test]
fn an_unlisted_value_keeps_the_spelling_of_the_ticket_changed_last() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: TEST\n");
    ticket(root, "TEST/1", ["Todo", "uRgent", "Bug"]);
    ticket(root, "TEST/2", ["Todo", "Urgent", "Bug"]);
    ticket(root, "TEST/10", ["Todo", "URGENT", "Bug"]);

    assert_groups(root, "priority", &[], &[("URGENT", 3)]);
}

#[test]
fn the_projects_own_list_names_the_value() {
    let temp = crate::common::temp_dir();
    let root = temp.path();
    write(root, "config.yml", "default:\n  project: AAA\n");
    write(root, "AAA/config.yml", "issue:\n  priorities: [low, high]\n");
    write(root, "BBB/config.yml", "issue:\n  priorities: [LOW, HIGH]\n");
    ticket(root, "AAA/1", ["Todo", "High", "Bug"]);
    ticket(root, "BBB/1", ["Todo", "High", "Bug"]);

    assert_groups(root, "priority", &["--project", "AAA"], &[("high", 1)]);
    assert_groups(root, "priority", &["--project", "BBB"], &[("HIGH", 1)]);
    // One bucket across projects, named by the first project by name.
    assert_groups(root, "priority", &["--global"], &[("high", 2)]);
}
