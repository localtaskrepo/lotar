//! Option values and config values that start with a dash (DEV-1943): release
//! notes are usually a bullet list, and `-1` is an upload limit.

use crate::common::cli::lotar_in;
use serde_json::Value;
use tempfile::TempDir;

/// `AB-1`, release `1.0` and sprint 1.
fn workspace() -> TempDir {
    let temp = crate::common::temp_dir();
    for args in [&["add", "First", "--project=AB"][..], &["release", "create", "1.0"], &["sprint", "create", "--label", "One"]] {
        lotar_in(&temp).args(args).assert().success();
    }
    temp
}

/// Whether the command succeeded, and what it wrote to stderr.
fn run(temp: &TempDir, args: &[&str]) -> (bool, String) {
    let output = lotar_in(temp).args(args).output().unwrap();
    (output.status.success(), String::from_utf8_lossy(&output.stderr).into_owned())
}

fn json(temp: &TempDir, args: &[&str]) -> Value {
    let output = lotar_in(temp).args(["--format", "json"]).args(args).assert().success().get_output().stdout.clone();
    serde_json::from_slice(&output).unwrap()
}

/// How many strings in `value` are exactly `text`.
fn count(value: &Value, text: &str) -> usize {
    match value {
        Value::String(string) => usize::from(string == text),
        Value::Array(items) => items.iter().map(|item| count(item, text)).sum(),
        Value::Object(fields) => fields.values().map(|field| count(field, text)).sum(),
        _ => 0,
    }
}

fn holds(value: &Value, text: &str) -> bool {
    count(value, text) > 0
}

/// Each command that writes a text option, and the one that shows the result.
const COMMANDS: [(&[&str], &[&str], &[&str]); 4] = [
    (&["release", "create", "3.0"], &["--label", "--notes"], &["release", "show", "3.0"]),
    (&["release", "update", "1.0"], &["--label", "--notes"], &["release", "show", "1.0"]),
    (&["sprint", "create"], &["--label", "--notes", "--goal"], &["sprint", "show", "2"]),
    (&["sprint", "update", "1"], &["--label", "--notes", "--goal"], &["sprint", "show", "1"]),
];

/// Every text option of the command at once, in both forms.
fn check_texts(group: &str) {
    for (command, options, show) in COMMANDS.into_iter().filter(|(command, ..)| command[0] == group) {
        for text in ["- first", "-x", "-1", "-fix the export", "--- heading", "--labels are new"] {
            let separate: Vec<String> = options.iter().flat_map(|option| [option.to_string(), text.to_string()]).collect();
            let joined: Vec<String> = options.iter().map(|option| format!("{option}={text}")).collect();
            for form in [separate, joined] {
                let temp = workspace();
                let args: Vec<&str> = command.iter().copied().chain(form.iter().map(String::as_str)).collect();
                let (ok, stderr) = run(&temp, &args);
                assert!(ok, "{args:?}: {stderr}");
                let shown = json(&temp, show);
                assert!(count(&shown, text) >= options.len(), "{args:?}: {shown}");
            }
        }
    }
}

#[test]
fn release_texts_are_saved_as_typed() {
    check_texts("release");
}

#[test]
fn sprint_texts_are_saved_as_typed() {
    check_texts("sprint");
}

#[test]
fn a_list_of_several_lines_and_options_around_it_are_kept() {
    let list = "- first\n- second\n--label stays text";
    for (command, _, show) in COMMANDS {
        let temp = workspace();
        let (ok, stderr) = run(&temp, &[command, &["--notes", list, "--label", "-x", "--format", "json"]].concat());
        assert!(ok, "{command:?}: {stderr}");
        let shown = json(&temp, show);
        assert!(holds(&shown, list) && holds(&shown, "-x"), "{command:?}: {shown}");
    }
}

#[test]
fn an_option_after_a_text_option_is_not_saved_as_the_text() {
    for (command, _, show) in COMMANDS {
        let temp = workspace();
        let before = run(&temp, show).0.then(|| json(&temp, show));
        for next in [&["--label", "x"][..], &["--label=x"], &["-p", "AB"], &["-v"], &["-fjson"], &["--format", "json"], &["--"]] {
            let (ok, stderr) = run(&temp, &[command, &["--notes"], next].concat());
            assert!(!ok && stderr.contains("a value is required for '--notes"), "{command:?} {next:?}: {stderr}");
            assert_eq!(run(&temp, show).0.then(|| json(&temp, show)), before, "{command:?} {next:?}");
        }
        let (ok, stderr) = run(&temp, &[command, &["--notes", "--lable=x"]].concat());
        assert!(!ok && stderr.contains("a similar argument exists: '--label'"), "{command:?}: {stderr}");
    }
}

#[test]
fn a_question_and_its_options_can_start_with_a_dash() {
    for command in [&["comment", "1"][..], &["task", "comment", "1"], &["c", "1"]] {
        let temp = workspace();
        let ask = ["--question", "-1 or 0?", "--option", "-1: unlimited", "--option", "0: off", "--recommend", "-1", "--set", "-1:priority=High"];
        let (ok, stderr) = run(&temp, &[command, &ask].concat());
        assert!(ok, "{command:?}: {stderr}");
        let task = json(&temp, &["show", "1"]);
        let comment = &task["comments"][0];
        assert!(comment["text"].as_str().unwrap().starts_with("-1 or 0?\n"), "{command:?}: {task}");
        let first = &comment["question"]["options"][0];
        assert_eq!((first["key"].as_str(), first["label"].as_str()), (Some("-1"), Some("unlimited")), "{command:?}: {task}");
        assert_eq!(first["set"]["priority"], "High");
    }
    let temp = workspace();
    let (ok, stderr) = run(&temp, &["comment", "1", "--question", "--option", "a: b"]);
    assert!(!ok && stderr.contains("a value is required for '--question"), "{stderr}");
}

#[test]
fn findings_can_start_with_a_dash() {
    let temp = workspace();
    let (ok, stderr) = run(&temp, &["comment", "1", "Read it", "--review", "block", "--finding", "-1 is refused", "--blocker", "- no test"]);
    assert!(ok, "{stderr}");
    let task = json(&temp, &["show", "1"]);
    assert!(holds(&task, "-1 is refused") && holds(&task, "- no test"), "{task}");
}

const LIMIT: &str = "attachments.max_upload_mb";

fn limit(temp: &TempDir) -> String {
    let shown = lotar_in(temp).args(["config", "show", "--full", "--project=AB"]).assert().success().get_output().stdout.clone();
    let shown = String::from_utf8(shown).unwrap();
    shown.lines().find(|line| line.contains("max_upload_mb")).unwrap_or_else(|| panic!("{shown}")).trim().to_string()
}

#[test]
fn config_set_takes_a_negative_number() {
    for args in [
        &["--global", LIMIT, "-1"][..],
        &[LIMIT, "-1", "--global"],
        &[LIMIT, "--global", "-1"],
        &[LIMIT, "-1", "--project=AB"],
        &["-p", "AB", LIMIT, "-1"],
        &[LIMIT, "-1", "--force", "--global"],
        &["--global", LIMIT, "--", "-1"],
        &[LIMIT, "-1"],
    ] {
        let temp = workspace();
        lotar_in(&temp).args(["config", "set", "default.project", "AB", "--global"]).assert().success();
        let (ok, stderr) = run(&temp, &[&["config", "set"], args].concat());
        assert!(ok, "{args:?}: {stderr}");
        assert!(limit(&temp).ends_with(": -1"), "{args:?}: {}", limit(&temp));
    }
}

#[test]
fn config_set_keeps_its_options_and_refuses_the_rest() {
    let temp = workspace();
    let before = limit(&temp);
    let (ok, stderr) = run(&temp, &["config", "set", LIMIT, "-1", "--dry-run", "--global"]);
    assert!(ok, "{stderr}");
    for (args, error) in [
        (&[LIMIT, "--globl"][..], "--globl"),
        (&[LIMIT, "-1", "--globl"], "--globl"),
        (&[LIMIT, "--globl", "-1"], "--globl"),
        (&[LIMIT, "--global"], "required arguments were not provided"),
        (&[LIMIT, "--dry-run"], "required arguments were not provided"),
        (&[LIMIT, "5", "-1"], "unexpected argument"),
        (&["-1", LIMIT], "unexpected argument"),
        (&[LIMIT, "-x", "--global"], "must be an integer"),
    ] {
        let (ok, stderr) = run(&temp, &[&["config", "set"], args].concat());
        assert!(!ok && stderr.contains(error), "{args:?}: {stderr}");
    }
    assert_eq!(limit(&temp), before);
}

#[test]
fn config_set_answers_minus_two_as_with_the_separator() {
    let (temp, separated) = (workspace(), workspace());
    let given = run(&temp, &["config", "set", "--global", LIMIT, "-2"]);
    assert_eq!(given, run(&separated, &["config", "set", "--global", LIMIT, "--", "-2"]));
    assert!(!given.1.contains("unexpected argument"), "{}", given.1);
    assert_eq!(limit(&temp), limit(&separated));
}
