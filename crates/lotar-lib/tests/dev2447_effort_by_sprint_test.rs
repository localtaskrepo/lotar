//! DEV-2447: `stats effort --by sprint` groups by LoTaR's own sprints, unless
//! a covered project declares a custom field of that name.

use crate::common::cli::{Run, silent_in};
use crate::common::git::{git, git_with, init_repo};
use serde_json::{Value, json};
use std::fs;
use tempfile::TempDir;

/// `DEMO-1` (1h) is in sprint #1, `DEMO-2` (2h) in #1 and #2, `DEMO-3` (4h) in
/// none, `OTHER-1` (8h) in #2. `DEMO-3` has a value in a custom field `sprint`.
fn workspace(global: &str) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let tasks = tmp.path().join(".tasks");
    fs::create_dir_all(tasks.join("@sprints")).unwrap();
    fs::write(tasks.join("config.yml"), format!("default:\n  project: DEMO\n{global}")).unwrap();
    for (project, number, effort, fields) in
        [("DEMO", 1, "1h", ""), ("DEMO", 2, "2h", "tags: [ui]\n"), ("DEMO", 3, "4h", "custom_fields:\n  sprint: W35\n"), ("OTHER", 1, "8h", "")]
    {
        fs::create_dir_all(tasks.join(project)).unwrap();
        let task = format!("title: T\nstatus: Todo\npriority: Medium\ntype: Feature\neffort: {effort}\n{fields}");
        fs::write(tasks.join(format!("{project}/{number}.yml")), task).unwrap();
    }
    for sprint in ["1", "2"] {
        fs::write(tasks.join(format!("@sprints/{sprint}.yml")), format!("plan:\n  label: S{sprint}\n")).unwrap();
    }
    run(&tmp, &["sprint", "add", "1", "DEMO-1", "DEMO-2"]);
    run(&tmp, &["sprint", "add", "2", "DEMO-2", "OTHER-1"]);
    tmp
}

fn run(tmp: &TempDir, args: &[&str]) -> String {
    silent_in(tmp.path()).env_remove("LOTAR_TASKS_DIR").stdout_ok(args)
}

fn text(tmp: &TempDir, args: &[&str]) -> String {
    run(tmp, &[&["stats", "effort"], args].concat())
}

/// Key, hours and tickets of each group, in the order listed.
fn groups(tmp: &TempDir, args: &[&str]) -> Value {
    let out = text(tmp, &[args, &["--format", "json"]].concat());
    let stats: Value = serde_json::from_str(&out).unwrap_or_else(|err| panic!("{err}: {out}"));
    stats["items"].as_array().unwrap().iter().map(|row| json!([row["key"], row["hours"], row["tasks"]])).collect()
}

#[test]
fn sprint_groups_by_membership() {
    let tmp = workspace("");
    assert_eq!(groups(&tmp, &["--by", "sprint"]), json!([["", 4.0, 1], ["#1", 3.0, 2], ["#2", 2.0, 1]]));
    assert_eq!(text(&tmp, &["--by", "sprint"]), "    4.00h  (none)\n    3.00h  #1\n    2.00h  #2\n");
    for by in ["Sprint", " sprints "] {
        assert_eq!(groups(&tmp, &["--by", by]), groups(&tmp, &["--by", "sprint"]), "--by {by}");
    }
}

#[test]
fn the_other_options_work_with_sprint() {
    let tmp = workspace("");
    assert_eq!(groups(&tmp, &["--by", "sprint", "--global"]), json!([["#2", 10.0, 2], ["", 4.0, 1], ["#1", 3.0, 2]]));
    assert_eq!(groups(&tmp, &["--by", "sprint", "--limit", "1"]), json!([["", 4.0, 1]]));
    assert_eq!(groups(&tmp, &["--by", "sprint", "--filter", "tag:ui"]), json!([["#1", 2.0, 1], ["#2", 2.0, 1]]));
    assert_eq!(text(&tmp, &["--by", "sprint", "--unit", "days", "--filter", "tag:ui"]), "    0.25d  #1\n    0.25d  #2\n");
}

#[test]
fn transitions_work_with_sprint() {
    let tmp = workspace("");
    let commit = |date: &str| {
        git(tmp.path(), &["add", "."]);
        git_with(tmp.path(), &["commit", "-q", "-m", "x"], &[("GIT_AUTHOR_DATE", date), ("GIT_COMMITTER_DATE", date)]);
    };
    init_repo(tmp.path());
    commit("2025-08-10T10:00:00Z");
    let task = tmp.path().join(".tasks/DEMO/1.yml");
    fs::write(&task, fs::read_to_string(&task).unwrap().replace("Todo", "Done")).unwrap();
    commit("2025-08-12T10:00:00Z");
    let window = ["--transitions", "Done", "--since", "2025-08-11T00:00:00Z", "--until", "2025-08-13T00:00:00Z"];
    assert_eq!(groups(&tmp, &[&["--by", "sprint"], &window[..]].concat()), json!([["#1", 1.0, 1]]));
}

#[test]
fn a_declared_custom_field_wins_and_the_prefix_always_means_it() {
    let by_field = json!([["W35", 4.0, 1], ["", 3.0, 2]]);
    let declared = workspace("custom_fields: [sprint]\n");
    assert_eq!(groups(&declared, &["--by", "sprint"]), by_field);
    assert_eq!(groups(&declared, &["--by", "field:sprint"]), by_field);
    assert_eq!(groups(&declared, &["--by", "sprints"]), json!([["", 4.0, 1], ["#1", 3.0, 2], ["#2", 2.0, 1]]));
    assert_eq!(groups(&workspace(""), &["--by", "field:sprint"]), by_field);
}

/// DEV-2451: each spelling selects its own declared field, also when the two
/// are declared by different projects.
#[test]
fn a_declared_custom_field_sprints_wins_for_the_plural() {
    let tmp = workspace("");
    let tasks = tmp.path().join(".tasks");
    fs::write(tasks.join("DEMO/config.yml"), "custom_fields: [sprint]\n").unwrap();
    let by_membership = json!([["#2", 10.0, 2], ["", 4.0, 1], ["#1", 3.0, 2]]);
    assert_eq!(groups(&tmp, &["--by", "sprints", "--global"]), by_membership);

    fs::write(tasks.join("OTHER/config.yml"), "custom_fields: [sprints]\n").unwrap();
    let task = tasks.join("OTHER/1.yml");
    let content = fs::read_to_string(&task).unwrap();
    fs::write(&task, format!("{content}custom_fields:\n  sprints: Q3\n")).unwrap();
    assert_eq!(groups(&tmp, &["--by", "sprints", "--global"]), json!([["Q3", 8.0, 1], ["", 7.0, 3]]));
    assert_eq!(groups(&tmp, &["--by", "sprint", "--global"]), json!([["", 11.0, 3], ["W35", 4.0, 1]]));
    assert_eq!(groups(&tmp, &["--by", "sprints"]), json!([["", 4.0, 1], ["#1", 3.0, 2], ["#2", 2.0, 1]]));
}
