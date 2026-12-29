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

/// DEV-1652: a text that was given but came out blank is no request to list the comments.
#[test]
fn a_blank_comment_text_is_refused() {
    let fixtures = workspace();
    let blank_file = fixtures.get_temp_path().join("blank.txt");
    std::fs::write(&blank_file, " \n\n").unwrap();
    let blank_file = blank_file.to_str().unwrap();
    let sources = [&[""][..], &["  \n "], &["-m", ""], &["-m", " "], &["-F", blank_file], &["-F", "-"], &["-"], &["", "--dry-run"], &["", "--next", "ship it"]];
    for command in [&["comment"][..], &["c"], &["task", "comment"]] {
        for source in sources {
            for stdin in ["", " \n"] {
                let args = [command, &["SAFE-1"], source].concat();
                let out = lotar_in(fixtures.get_temp_path()).write_stdin(stdin).output_of(&args);
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert_eq!(out.status.code(), Some(1), "{args:?}: {stderr}");
                assert!(stderr.contains("comment on SAFE-1 was not saved") && stderr.contains("Leave the text out to list"), "{args:?}: {stderr}");
                assert!(out.stdout.is_empty(), "{args:?}: {}", String::from_utf8_lossy(&out.stdout));
            }
        }
    }
    let yaml = std::fs::read_to_string(fixtures.tasks_root.join("SAFE").join("1.yml")).unwrap();
    assert!(!yaml.contains("comments:"), "{yaml}");
}

#[test]
fn a_blank_comment_text_has_the_json_error_of_other_comment_errors() {
    let fixtures = workspace();
    let error = |args: &[&str]| {
        let out = lotar_in(fixtures.get_temp_path()).write_stdin("").output_of(&[&["--format", "json", "comment", "SAFE-1"], args].concat());
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let on_stdout = !stdout.trim().is_empty();
        let printed = if on_stdout { stdout } else { stderr };
        let value: serde_json::Value = serde_json::from_str(printed.trim()).unwrap_or_else(|e| panic!("{args:?}: {e}: {printed}"));
        let keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
        (on_stdout, keys, value.to_string())
    };
    let (blank, other) = (error(&["-m", ""]), error(&["--edit", "1", ""]));
    assert_eq!((blank.0, &blank.1), (other.0, &other.1), "{} / {}", blank.2, other.2);
    assert!(blank.2.contains("comment on SAFE-1 was not saved"), "{}", blank.2);
}

/// DEV-1652: without a text, and where a blank one never was a new comment, nothing changed.
/// Next to `--question` a blank text is refused (DEV-2338): the question the rows answer has none.
#[test]
fn blank_text_keeps_its_meaning_elsewhere() {
    let fixtures = workspace();
    let run = |stdin: &str, args: &[&str]| {
        let out = lotar_in(fixtures.get_temp_path()).write_stdin(stdin).output_of(&[&["comment", "SAFE-1"], args].concat());
        (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    };
    for (stdin, args) in [("", &[][..]), (" \n", &[]), ("", &["--deleted"]), ("", &["--deleted", ""])] {
        let (ok, printed) = run(stdin, args);
        assert!(ok && printed.contains("No comments for SAFE-1"), "{args:?}: {printed}");
    }
    for args in [
        &["--question", "Ship?", "--option", "yes: Yes"][..],
        &["--answer", "yes", "--", ""],
        &["--review", "pass", "-m", ""],
        &["--delete", "3", ""],
        &["--restore", "3", ""],
    ] {
        let (ok, printed) = run("", args);
        assert!(ok, "{args:?}: {printed}");
    }
    let (ok, printed) = run("", &["--edit", "3", ""]);
    assert!(!ok && printed.contains("--edit needs the new text"), "{printed}");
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
