//! DEV-1553: `edit --append/--check/--uncheck` and the MCP patch keys change
//! the stored description without rewriting it.

use crate::common::TestFixtures;
use crate::common::cli::{Run, lotar_in};
use crate::common::env_mutex::EnvVarGuard;
use crate::common::mcp::{tool_call, tool_result};
use serde_json::{Value, json};

const TEXT: &str = "Why.\n\n- [ ] first box\n- [x] second box\n\n```\n- [ ] in a code block\n```";
const BOXES: &str = "The description's checkboxes:\n1. [ ] first box\n2. [x] second box";

/// DESC-1 with [`TEXT`], DESC-2 without checkboxes, DESC-3 without a description.
fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: DESC\n").unwrap();
    lotar(&fixtures).succeeds(&["add", "one", "-D", TEXT]);
    lotar(&fixtures).succeeds(&["add", "two", "-D", "plain"]);
    lotar(&fixtures).succeeds(&["add", "three"]);
    fixtures
}

fn lotar(fixtures: &TestFixtures) -> assert_cmd::Command {
    lotar_in(fixtures.get_temp_path())
}

fn yaml(fixtures: &TestFixtures, id: u32) -> String {
    std::fs::read_to_string(fixtures.tasks_root.join("DESC").join(format!("{id}.yml"))).unwrap()
}

fn description(fixtures: &TestFixtures, id: u32) -> String {
    let task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&yaml(fixtures, id)).unwrap();
    task["description"].as_str().unwrap_or_default().to_string()
}

/// The output of an edit that must fail and leave DESC-1 as it is.
fn refused(fixtures: &TestFixtures, args: &[&str]) -> String {
    let before = yaml(fixtures, 1);
    let (ok, text) = lotar(fixtures).text(args);
    assert!(!ok, "{args:?} should fail: {text}");
    assert_eq!(yaml(fixtures, 1), before, "{args:?} changed the task");
    text
}

#[test]
fn append_adds_to_the_end_in_every_form_of_the_command() {
    let fixtures = workspace();
    lotar(&fixtures).succeeds(&["edit", "DESC-1", "--append", "- one more"]);
    assert_eq!(description(&fixtures, 1), format!("{TEXT}\n\n- one more"));
    lotar(&fixtures).write_stdin("from stdin\n\nlast\n").succeeds(&["task", "edit", "DESC-1", "--append", "-"]);
    assert_eq!(description(&fixtures, 1), format!("{TEXT}\n\n- one more\n\nfrom stdin\n\nlast"));
    lotar(&fixtures).succeeds(&["update", "DESC-3", "--append", "the text"]);
    assert_eq!(description(&fixtures, 3), "the text");

    assert!(refused(&fixtures, &["edit", "DESC-1", "--append", " "]).contains("blank"));
    let (ok, text) = lotar(&fixtures).write_stdin("\n").text(&["edit", "DESC-3", "--append", "-"]);
    assert!(!ok && text.contains("blank"), "{text}");
    assert_eq!(description(&fixtures, 3), "the text");
}

#[test]
fn checkboxes_are_ticked_and_cleared_by_text_or_number() {
    let fixtures = workspace();
    lotar(&fixtures).succeeds(&["edit", "DESC-1", "--check", "first", "--uncheck", "2"]);
    let swapped = TEXT.replace("[ ] first", "[x] first").replace("[x] second", "[ ] second");
    assert_eq!(description(&fixtures, 1), swapped);

    let before = yaml(&fixtures, 1);
    lotar(&fixtures).succeeds(&["edit", "DESC-1", "--check", "first"]);
    assert_eq!(yaml(&fixtures, 1), before, "a box already ticked writes nothing");

    // Matched in the description as it was: the added box doesn't count.
    lotar(&fixtures).succeeds(&["update", "DESC-1", "--check", "1", "--check", "second", "--append", "- [ ] second round"]);
    assert_eq!(description(&fixtures, 1), format!("{}\n\n- [ ] second round", TEXT.replace("[ ] first", "[x] first")));
}

#[test]
fn an_unclear_checkbox_changes_nothing_and_lists_the_boxes() {
    let fixtures = workspace();
    for (wanted, problem) in [
        ("box", "'box' matches checkboxes 1, 2"),
        ("third", "No checkbox matches 'third'"),
        ("in a code", "No checkbox matches 'in a code'"),
        ("3", "No checkbox 3"),
    ] {
        let text = refused(&fixtures, &["edit", "DESC-1", "--check", "first", "--check", wanted, "--append", "more", "-T", "new"]);
        assert!(text.contains(&format!("{problem}. {BOXES}")), "{text}");
    }
    assert!(refused(&fixtures, &["edit", "DESC-1", "--check", "1", "--uncheck", "1"]).contains("both checked and unchecked"));
    for option in ["--append", "--check", "--uncheck"] {
        assert!(refused(&fixtures, &["edit", "DESC-1", "-D", "new", option, "1"]).contains("cannot be used with"));
    }
}

#[test]
fn a_dry_run_shows_the_description_without_saving() {
    let fixtures = workspace();
    let before = yaml(&fixtures, 1);
    let args = ["edit", "DESC-1", "--check", "first", "--append", "more", "--dry-run"];
    let expected = format!("{}\n\nmore", TEXT.replace("[ ] first", "[x] first"));
    let text = lotar(&fixtures).text_ok(&args);
    assert!(text.contains(&expected), "{text}");
    let preview = lotar(&fixtures).args(["--format", "json"]).json_ok(&args);
    assert_eq!(preview["description"], json!(expected));
    assert!(lotar(&fixtures).args(["--format", "json"]).json_ok(&["edit", "DESC-1", "-T", "t", "-n"]).get("description").is_none());
    assert_eq!(yaml(&fixtures, 1), before);
    assert!(refused(&fixtures, &["edit", "DESC-1", "--check", "box", "--dry-run"]).contains(BOXES));
}

#[test]
fn select_appends_to_every_match_and_reports_tickets_without_the_box() {
    let fixtures = workspace();
    lotar(&fixtures).write_stdin("for all\n").succeeds(&["edit", "--select", "status:todo", "--append", "-"]);
    assert_eq!(description(&fixtures, 1), format!("{TEXT}\n\nfor all"));
    assert_eq!(description(&fixtures, 2), "plain\n\nfor all");
    assert_eq!(description(&fixtures, 3), "for all");

    let out = lotar(&fixtures).args(["--format", "json"]).output_of(&["edit", "--select", "status:todo", "--check", "first"]);
    assert!(!out.status.success());
    let result: Value = serde_json::Deserializer::from_slice(&out.stdout).into_iter().next().unwrap().unwrap();
    assert_eq!(result["updated"], json!(["DESC-1"]));
    let failed: Vec<_> = result["failed"].as_array().unwrap().iter().map(|entry| entry["id"].as_str().unwrap()).collect();
    assert_eq!(failed.len(), 2, "{result}");
    assert!(failed.contains(&"DESC-2") && failed.contains(&"DESC-3"), "{result}");
    assert!(description(&fixtures, 1).contains("- [x] first box"));
}

#[test]
fn appends_at_the_same_time_all_stay() {
    let fixtures = workspace();
    std::thread::scope(|scope| {
        for writer in 0..6 {
            let fixtures = &fixtures;
            scope.spawn(move || lotar(fixtures).succeeds(&["edit", "DESC-1", "--append", &format!("writer {writer}")]));
        }
    });
    let text = description(&fixtures, 1);
    assert!(text.starts_with(TEXT), "{text}");
    for writer in 0..6 {
        assert_eq!(text.matches(&format!("\n\nwriter {writer}")).count(), 1, "{text}");
    }
}

#[test]
fn mcp_updates_take_the_same_changes() {
    let fixtures = workspace();
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_string_lossy().as_ref());
    let patch = |patch: Value| json!({"id": "DESC-1", "patch": patch});

    tool_result(1, "task_update", &patch(json!({"description_check": ["first"], "description_uncheck": [2], "description_append": "more"})));
    let changed = format!("{}\n\nmore", TEXT.replace("[ ] first", "[x] first").replace("[x] second", "[ ] second"));
    assert_eq!(description(&fixtures, 1), changed);
    tool_result(2, "task_update", &patch(json!({"description_check": null, "description_append": null, "title": "renamed"})));

    for (bad, message) in [
        (json!({"description_check": ["first", "box"]}), "'box' matches checkboxes 1, 2. The description's checkboxes:\n1. [x] first box\n2. [ ] second box"),
        (json!({"description_uncheck": [7]}), "No checkbox 7"),
        (json!({"description_append": " "}), "blank"),
        (json!({"description_append": "a", "description": "b"}), "can't be combined"),
        (json!({"description_append": "a", "description": null}), "can't be combined"),
        // The tool's schema refuses these.
        (json!({"description_check": "first"}), "Invalid"),
        (json!({"description_check": [1.5]}), "Invalid"),
        (json!({"description_append": 1}), "Invalid"),
    ] {
        let response = tool_call(3, "task_update", &patch(bad.clone()));
        assert_eq!(response["error"]["code"], -32602, "{bad}: {response}");
        assert!(response["error"]["message"].as_str().unwrap().contains(message), "{bad}: {response}");
        assert_eq!(description(&fixtures, 1), changed, "{bad}");
    }

    let bulk = tool_result(4, "task_bulk_update", &json!({"ids": ["DESC-2", "DESC-1"], "patch": {"description_check": [2]}}));
    assert_eq!(bulk["failed"][0]["id"], "DESC-2", "{bulk}");
    assert_eq!(bulk["updated"][0]["id"], "DESC-1", "{bulk}");
    assert_eq!(description(&fixtures, 1), changed.replace("[ ] second", "[x] second"));
}
