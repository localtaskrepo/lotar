//! A title or comment that starts with a dash (DEV-1677): saved word for word,
//! or refused with the form that works.

use crate::common::cli::lotar_in;
use tempfile::TempDir;

const TASK: &str = "AB-1";

fn workspace() -> TempDir {
    let temp = crate::common::temp_dir();
    lotar_in(&temp).args(["add", "First", "--project=AB"]).assert().success();
    temp
}

/// Whether the command succeeded, and what it wrote to stderr.
fn run(temp: &TempDir, args: &[&str]) -> (bool, String) {
    let output = lotar_in(temp).args(args).write_stdin("").output().unwrap();
    (output.status.success(), String::from_utf8_lossy(&output.stderr).into_owned())
}

fn show(temp: &TempDir, id: &str) -> serde_json::Value {
    let output = lotar_in(temp).args(["--format", "json", "show", id]).assert().success().get_output().stdout.clone();
    let shown: serde_json::Value = serde_json::from_slice(&output).unwrap();
    shown.get("task").cloned().unwrap_or(shown)
}

/// The newest ticket after `args` created one.
fn added(args: &[&str]) -> serde_json::Value {
    let temp = workspace();
    let (ok, stderr) = run(&temp, args);
    assert!(ok, "{args:?}: {stderr}");
    show(&temp, "AB-2")
}

fn comments(temp: &TempDir) -> Vec<String> {
    let task = show(temp, TASK);
    task["comments"].as_array().map(|all| all.iter().map(|comment| comment["text"].as_str().unwrap().to_string()).collect()).unwrap_or_default()
}

#[test]
fn a_title_that_is_no_option_is_saved_word_for_word() {
    for title in ["--confine-writes allows edits", "- bullet", "-x flag", "-fix: flaky test", "-F is ignored", "-hello world", "--deny=x misses y"] {
        assert_eq!(added(&["add", title, "--project=AB"])["title"], title);
        assert_eq!(added(&["--project=AB", "task", "add", title])["title"], title);
    }
}

#[test]
fn a_title_that_could_be_a_short_option_is_refused_with_the_working_form() {
    for title in ["-p option ignored", "-D flag ignored", "-t flag ignored", "-Dtwo words"] {
        for command in [&["add"][..], &["task", "add"]] {
            let temp = workspace();
            let (ok, stderr) = run(&temp, &[command, &[title]].concat());
            assert!(!ok && stderr.contains("-- \"<text>\"") && stderr.contains(title), "{title}: {stderr}");
            assert!(!run(&temp, &["show", "AB-2"]).0, "{title} created a ticket");
        }
    }
}

#[test]
fn a_comment_that_is_no_option_is_saved_word_for_word() {
    for text in ["- bullet one", "- one\n- two", "--deny misses y", "-x flag", "-list of things", "-5 degrees"] {
        for command in [&["comment"][..], &["c"], &["task", "comment"]] {
            let temp = workspace();
            let (ok, stderr) = run(&temp, &[command, &[TASK, text]].concat());
            assert!(ok, "{text}: {stderr}");
            assert_eq!(comments(&temp), [text]);
        }
    }
    let temp = workspace();
    let (ok, stderr) = run(&temp, &["comment", TASK, "- summary", "--next", "- a step", "--check", "npm test=passed"]);
    assert!(ok, "{stderr}");
    assert_eq!(comments(&temp), ["- summary"]);
}

#[test]
fn a_comment_that_could_be_a_short_option_is_refused_with_the_working_form() {
    let temp = workspace();
    std::fs::write(temp.path().join(" is ignored"), "file text").unwrap();
    for text in ["-F is ignored", "-m is ignored", "-nm is ignored", "-p is ignored", "-pending items remain", "-Fixes the bug"] {
        let (ok, stderr) = run(&temp, &["comment", TASK, text]);
        assert!(!ok && stderr.contains("-m \"<text>\"") && stderr.contains(text), "{text}: {stderr}");
    }
    assert!(comments(&temp).is_empty());
}

#[test]
fn a_misspelled_option_is_still_refused_with_the_suggestion() {
    let temp = workspace();
    for (args, suggestion) in [
        (&["add", "--prioritty"][..], "--priority"),
        (&["add", "A title", "--prioritty", "High"], "--priority"),
        (&["add", "A title", "--descripton=two words"], "--description"),
        (&["add", "--descripton=two words"], "--description"),
        (&["comment", TASK, "--mesage=two words"], "--message"),
    ] {
        let (ok, stderr) = run(&temp, args);
        assert!(!ok && stderr.contains("unexpected argument") && stderr.contains(suggestion), "{args:?}: {stderr}");
    }
    // The error of a value an option refuses stays.
    let (ok, stderr) = run(&temp, &["comment", TASK, "--check=npm test is fine"]);
    assert!(!ok && stderr.contains("--check"), "{stderr}");
    assert!(comments(&temp).is_empty());
    assert!(!run(&temp, &["show", "AB-2"]).0);
}

#[test]
fn attached_values_and_the_separator_work_as_before() {
    let task = added(&["add", "A title", "--project=AB", "-PHigh", "--type=Bug", "--description=two words"]);
    assert_eq!((task["title"].as_str(), task["priority"].as_str()), (Some("A title"), Some("High")));
    assert_eq!((task["task_type"].as_str(), task["description"].as_str()), (Some("Bug"), Some("two words")));
    assert_eq!(added(&["add", "-pAB", "-Dtwo words", "A title"])["description"], "two words");
    assert_eq!(added(&["add", "--project=AB", "--desc", "- item one", "A title"])["description"], "- item one");
    assert_eq!(added(&["add", "--project=AB", "--type=Bug", "--", "--deny misses y"])["title"], "--deny misses y");
    assert_eq!(added(&["add", "--project=AB", "--", "-p option ignored"])["title"], "-p option ignored");

    let temp = workspace();
    std::fs::write(temp.path().join("my notes.txt"), "from the file").unwrap();
    for args in [&["-m", "-x flag"][..], &["-mtwo words"], &["-Fmy notes.txt"], &["--", "- after"]] {
        let (ok, stderr) = run(&temp, &[&["comment", TASK], args].concat());
        assert!(ok, "{args:?}: {stderr}");
    }
    assert_eq!(comments(&temp), ["-x flag", "two words", "from the file", "- after"]);
}

#[test]
fn the_help_shows_text_that_starts_with_a_dash() {
    for (command, example) in [("add", "-- \"-p "), ("comment", "-m \"-F ")] {
        let output = crate::common::lotar_cmd().unwrap().args([command, "--help"]).output().unwrap();
        let help = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(help.contains(example), "{help}");
    }
}
