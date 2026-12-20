//! DEV-282: CLI commands refuse unsafe or invalid input instead of acting
//! on everything or reporting success.

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};

fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: SAFE\nissue:\n  tags: [ui, backend]\n").unwrap();
    for title in ["one", "two"] {
        assert!(lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["add", title]).status.success());
    }
    fixtures
}

#[test]
fn blank_select_is_refused() {
    let fixtures = workspace();
    for args in
        [&["task", "archive", "--select", ""][..], &["task", "archive", "--select", "   ", "-n"], &["task", "move", "--select", "", "--to", "OTHER", "-n"]]
    {
        let out = lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(args);
        assert!(!out.status.success(), "{args:?}");
    }
    let listed = String::from_utf8_lossy(&lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["list"]).stdout).to_string();
    assert!(listed.contains("SAFE-1") && listed.contains("SAFE-2"), "{listed}");
}

#[test]
fn edit_validates_effort_and_tags() {
    let fixtures = workspace();
    assert!(!lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["edit", "SAFE-1", "--effort", "banana"]).status.success());
    assert!(!lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["edit", "SAFE-1", "--tag", "notallowed"]).status.success());
    assert!(lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["edit", "SAFE-1", "--effort", "2h", "--tag", "ui"]).status.success());
    let yaml = std::fs::read_to_string(fixtures.tasks_root.join("SAFE").join("1.yml")).unwrap();
    assert!(!yaml.contains("banana") && !yaml.contains("notallowed"), "{yaml}");
}

#[test]
fn comments_fail_loudly_and_never_hang() {
    let fixtures = workspace();
    for args in [&["comment", "SAFE-1", "-F", "/nonexistent/comment.txt"][..], &["task", "comment", "SAFE-1", "-F", "/nonexistent/comment.txt"]] {
        let out = lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(args);
        assert!(!out.status.success(), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("/nonexistent/comment.txt"));
    }
    let out = lotar_in(fixtures.get_temp_path()).write_stdin("from stdin\n").output_of(&["comment", "SAFE-1", "-F", "-"]);
    assert!(out.status.success());
    let shown = String::from_utf8_lossy(&lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["show", "SAFE-1"]).stdout).to_string();
    assert!(shown.contains("from stdin"), "{shown}");
}

/// DEV-791: more than one of -m, -F and TEXT is refused, none silently dropped.
#[test]
fn more_than_one_comment_source_is_refused() {
    let fixtures = workspace();
    for args in [
        &["comment", "SAFE-1", "-m", "msg", "-"][..],
        &["comment", "SAFE-1", "-m", "msg", "other"],
        &["comment", "SAFE-1", "-F", "-", "other"],
        &["task", "comment", "SAFE-1", "-m", "msg", "-F", "-"],
    ] {
        let out = lotar_in(fixtures.get_temp_path()).write_stdin("from stdin\n").output_of(args);
        assert!(!out.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("Give the comment once") && stderr.contains("Hint:"), "{args:?}: {stderr}");
    }
    let yaml = std::fs::read_to_string(fixtures.tasks_root.join("SAFE").join("1.yml")).unwrap();
    assert!(!yaml.contains("msg") && !yaml.contains("from stdin") && !yaml.contains("other"), "{yaml}");
}

/// DEV-776: a lone `-` as the text reads stdin like `-F -`, also with a report.
#[test]
fn a_lone_dash_reads_the_comment_from_stdin() {
    let fixtures = workspace();
    let out = lotar_in(fixtures.get_temp_path()).write_stdin("heredoc text\n").output_of(&["comment", "SAFE-1", "--commit", "abc1234: the fix", "-"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let yaml = std::fs::read_to_string(fixtures.tasks_root.join("SAFE").join("1.yml")).unwrap();
    assert!(yaml.contains("heredoc text"), "{yaml}");
    assert!(!yaml.contains("text: '-'") && !yaml.contains("text: -\n"), "{yaml}");
}

#[test]
fn delete_without_force_fails_when_it_cannot_ask() {
    let fixtures = workspace();
    let out = lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["--format", "json", "task", "delete", "SAFE-2"]);
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("Are you sure"), "no prompt on stdout: {stdout}");
    if !stdout.trim().is_empty() {
        serde_json::from_str::<serde_json::Value>(stdout.trim()).unwrap_or_else(|e| panic!("stdout must stay JSON ({e}): {stdout}"));
    }
    let yaml = std::fs::read_to_string(fixtures.tasks_root.join("SAFE").join("2.yml")).unwrap();
    assert!(!yaml.contains("deleted_at"));
}

#[test]
fn sort_by_typos_are_errors() {
    let fixtures = workspace();
    assert!(!lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["list", "--sort-by", "prority"]).status.success());
    assert!(lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["list", "--sort-by", "field:points"]).status.success());
    assert!(lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&["list", "--sort-by", "priority"]).status.success());
}
