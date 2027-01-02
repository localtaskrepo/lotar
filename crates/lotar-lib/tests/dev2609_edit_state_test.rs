//! DEV-2609: the text output of `task edit` says which checkboxes are open and
//! which tags the ticket has after an edit of them.
use crate::common::cli::{Run, silent_in};
use std::path::Path;

const TEXT: &str = "Why.\n\n- [x] one\n- [ ] two\n- [ ] three\n  on two lines";

/// ES-1 with [`TEXT`] and the tag `cli`, ES-2 without checkboxes or tags.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join(".tasks")).unwrap();
    std::fs::write(tmp.path().join(".tasks/config.yml"), "default:\n  project: ES\n").unwrap();
    silent_in(tmp.path()).succeeds(&["add", "One", "-i", "cli", "-D", TEXT]);
    silent_in(tmp.path()).succeeds(&["add", "Two", "-D", "plain"]);
    tmp
}

/// Stdout of an edit without its first line, which must contain `first`.
fn state(dir: &Path, args: &[&str], first: &str) -> String {
    let out = silent_in(dir).stdout_ok(args);
    let (line, rest) = out.split_once('\n').unwrap();
    assert!(line.contains(first), "{args:?}: {out}");
    rest.to_string()
}

const UPDATED: &str = "updated successfully";

#[test]
fn ticking_a_box_prints_the_count_and_the_open_boxes() {
    let tmp = workspace();
    let dir = tmp.path();
    let after_two = "Checkboxes: 2 of 3\n  Open: 3. three on two lines\n";
    assert_eq!(state(dir, &["task", "edit", "ES-1", "--check", "2"], UPDATED), after_two);
    // Nothing changed: the same lines.
    assert_eq!(state(dir, &["edit", "ES-1", "--check", "2"], "Nothing changed in 'ES-1'"), after_two);
    assert_eq!(state(dir, &["edit", "ES-1", "--check", "3", "--tag", "ui"], UPDATED), "Checkboxes: 3 of 3\nTags: cli, ui\n");
    assert_eq!(state(dir, &["edit", "ES-1", "--uncheck", "1"], UPDATED), "Checkboxes: 2 of 3\n  Open: 1. one\n");
}

#[test]
fn many_or_long_open_boxes_are_cut() {
    let tmp = workspace();
    let dir = tmp.path();
    let long = "ü".repeat(101);
    let boxes: String = (1..=12).map(|_| format!("- [ ] {long}\n")).collect();
    // A new description or added text has only the count.
    assert_eq!(state(dir, &["edit", "ES-1", "-D", &boxes], UPDATED), "Checkboxes: 0 of 12\n");
    let lines = |numbers: std::ops::RangeInclusive<u32>| numbers.map(|n| format!("  Open: {n}. {}…\n", "ü".repeat(100))).collect::<String>();
    assert_eq!(state(dir, &["edit", "ES-1", "--check", "1"], UPDATED), format!("Checkboxes: 1 of 12\n{}  and 1 more open\n", lines(2..=11)));
    assert_eq!(state(dir, &["edit", "ES-1", "--check", "2"], UPDATED), format!("Checkboxes: 2 of 12\n{}", lines(3..=12)));
    assert_eq!(state(dir, &["edit", "ES-1", "--append", "- [ ] last"], UPDATED), "Checkboxes: 2 of 13\n");
}

#[test]
fn tags_are_printed_as_show_prints_them() {
    let tmp = workspace();
    let dir = tmp.path();
    for args in [&["edit", "ES-1", "--tag", "ui,api"][..], &["edit", "ES-1", "--untag", "ui"], &["edit", "ES-1", "--untag", "cli,api"]] {
        let shown = silent_in(dir).stdout_ok(&["show", "ES-1", "--fields", "tags"]);
        let printed = state(dir, args, UPDATED);
        let now = silent_in(dir).stdout_ok(&["show", "ES-1", "--fields", "tags"]);
        assert_ne!(shown, now);
        assert_eq!(printed, now.split_once('\n').unwrap().1, "{args:?}");
    }
    assert_eq!(state(dir, &["edit", "ES-1", "--untag", "absent"], "Nothing changed in 'ES-1'"), "Tags:\n");
}

#[test]
fn the_state_includes_what_a_rule_changed() {
    let tmp = workspace();
    let dir = tmp.path();
    let rules = "automation:\n  rules:\n    - name: tidy\n      when: { tags: { any: [again] } }\n      on:\n        updated:\n          add: { tags: [seen] }\n          remove: { tags: [again] }\n";
    std::fs::write(dir.join(".tasks/automation.yml"), rules).unwrap();
    let printed = state(dir, &["edit", "ES-1", "--tag", "again"], UPDATED);
    assert!(printed.starts_with("Tags: cli, seen\n"), "{printed}");
}

#[test]
fn other_edits_print_no_state() {
    let tmp = workspace();
    let dir = tmp.path();
    assert_eq!(state(dir, &["edit", "ES-1", "--title", "New"], UPDATED), "");
    assert_eq!(state(dir, &["edit", "ES-2", "--append", "more"], UPDATED), "");
    for args in [
        &["edit", "ES-1", "--check", "2", "--tag", "ui", "--dry-run"][..],
        &["edit", "--select", "id:ES-1", "--check", "2", "--tag", "ui"],
        &["--format", "json", "edit", "ES-1", "--check", "3", "--tag", "api"],
    ] {
        let out = silent_in(dir).stdout_ok(args);
        assert!(!out.lines().any(|line| line.starts_with("Checkboxes:") || line.starts_with("Tags:") || line.contains("Open:")), "{args:?}: {out}");
    }
}
