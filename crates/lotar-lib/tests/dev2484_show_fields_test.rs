//! DEV-2484: `lotar show --fields` prints a ticket's fields and nothing else.
use crate::common;
use common::cli::{Run, silent_in};
use serde_json::{Value, json};
use std::path::Path;

/// Exit code, stdout and stderr.
fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = silent_in(dir).output_of(args);
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (out.status.code().unwrap(), text(&out.stdout), text(&out.stderr))
}

fn show(dir: &Path, args: &[&str]) -> String {
    silent_in(dir).stdout_ok(&[&["show"], args].concat())
}

fn show_json(dir: &Path, args: &[&str]) -> Value {
    silent_in(dir).json_ok(&[&["--format", "json", "show"], args].concat())
}

/// SH-1 has every kind of field, two of three checkboxes ticked, a relationship,
/// a reference and a comment; SH-2 has only a title.
fn workspace() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::create_dir_all(dir.join(".tasks")).unwrap();
    std::fs::write(dir.join(".tasks/config.yml"), "default:\n  project: SH\ncustom:\n  fields: [area]\n").unwrap();
    let description = "Status: only text\n\n- [x] one\n- [ ] two\n- [x] three";
    let first = ["add", "First", "-a", "ada", "-R", "bob", "-E", "2d", "-d", "2030-01-02", "-i", "cli,docs", "-F", "area=billing", "-D", description];
    silent_in(dir).succeeds(&first);
    silent_in(dir).succeeds(&["add", "Second"]);
    silent_in(dir).succeeds(&["task", "relationships", "add", "SH-1", "--kind", "related", "SH-2"]);
    silent_in(dir).succeeds(&["task", "reference", "add", "link", "SH-1", "https://example.com"]);
    silent_in(dir).succeeds(&["comment", "SH-1", "-m", "Status is fine"]);
    tmp
}

#[test]
fn prints_the_field_lines_of_plain_show_and_the_checkbox_count() {
    let tmp = workspace();
    let dir = tmp.path();
    let full = show(dir, &["SH-1"]);
    let (fields, rest) = full.split_once("\n\n").unwrap();
    for section in ["Relationships", "Description", "References", "Comments"] {
        assert!(rest.contains(section), "{section}: {full}");
    }
    assert_eq!(show(dir, &["SH-1", "--fields"]), format!("{fields}\nCheckboxes: 2 of 3\n"));
    for line in ["SH-1  First", "Assignee: ada", "Reporter: bob", "Due: 2030-01-02", "Effort: 16.00h", "Tags: cli, docs", "area: billing"] {
        assert!(fields.lines().any(|shown| shown.trim_end() == line), "{line}: {fields}");
    }
    // Without checkboxes or sections it is what plain `show` prints up to its first section.
    let plain = show(dir, &["SH-2"]);
    assert_eq!(show(dir, &["SH-2", "--fields"]).trim_end(), plain.split("\n\n").next().unwrap().trim_end());
}

#[test]
fn several_tickets_print_and_a_missing_one_is_an_error() {
    let tmp = workspace();
    let dir = tmp.path();
    let one = |id: &str| show(dir, &[id, "--fields"]);
    let (code, stdout, stderr) = run(dir, &["show", "SH-2", "SH-99", "SH-1", "--fields"]);
    assert_eq!((code, stdout), (1, format!("{}\n{}", one("SH-2"), one("SH-1"))));
    assert!(stderr.lines().count() == 1 && stderr.contains("SH-99"), "{stderr}");

    let (code, stdout, _) = run(dir, &["--format", "json", "show", "SH-2", "SH-99", "SH-1", "--fields"]);
    let shown: Value = serde_json::from_str(&stdout).unwrap();
    let expected = json!({ "tasks": [show_json(dir, &["SH-2", "--fields"]), show_json(dir, &["SH-1", "--fields"])], "not_found": ["SH-99"] });
    assert_eq!((code, shown), (1, expected));
}

#[test]
fn json_has_the_same_fields_as_the_full_task() {
    let tmp = workspace();
    let dir = tmp.path();
    let full = show_json(dir, &["SH-1"]);
    let mut fields = show_json(dir, &["SH-1", "--fields"]);
    assert_eq!(fields.as_object_mut().unwrap().remove("checkboxes"), Some(json!({ "done": 2, "total": 3 })));
    let mut keys: Vec<_> = fields.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    let expected = [
        "assignee",
        "created",
        "custom_fields",
        "due_date",
        "effort",
        "id",
        "modified",
        "priority",
        "releases",
        "reporter",
        "sprints",
        "status",
        "tags",
        "task_type",
        "title",
    ];
    assert_eq!(keys, expected);
    for (key, value) in fields.as_object().unwrap() {
        assert_eq!(value, &full[key], "{key}");
    }
    assert!(show_json(dir, &["SH-2", "--fields"]).get("checkboxes").is_none());
}

#[test]
fn finds_deleted_and_moved_tickets_and_those_of_another_repo() {
    let sandbox = tempfile::tempdir().unwrap();
    let (app, other) = (sandbox.path().join("app"), sandbox.path().join("other"));
    for (dir, project, config) in [(&app, "APP", "default:\n  project: APP\nrepos:\n  other: ../other\n"), (&other, "OTH", "default:\n  project: OTH\n")] {
        std::fs::create_dir_all(dir.join(".tasks")).unwrap();
        std::fs::write(dir.join(".tasks/config.yml"), config).unwrap();
        silent_in(dir).succeeds(&["add", &format!("In {project}"), "-p", project]);
    }
    let stdout = show(&app, &["OTH-1", "--fields"]);
    assert!(stdout.starts_with("From repo other: ") && stdout.contains("\nOTH-1  In OTH\n"), "{stdout}");

    silent_in(&app).succeeds(&["add", "Gone", "-p", "APP"]);
    silent_in(&app).succeeds(&["task", "delete", "APP-2", "--yes"]);
    let stdout = show(&app, &["APP-2", "--fields"]);
    assert!(stdout.starts_with("APP-2  Gone\n") && stdout.contains("   Deleted\n"), "{stdout}");
    assert!(show_json(&app, &["APP-2", "--fields"])["deleted_at"].is_string());

    std::fs::create_dir(app.join(".tasks/NEW")).unwrap();
    silent_in(&app).succeeds(&["add", "Target", "-p", "NEW"]);
    silent_in(&app).succeeds(&["task", "move", "APP-1", "--to", "NEW"]);
    let stdout = show(&app, &["APP-1", "--fields"]);
    assert!(stdout.starts_with("NEW-2  In APP\n"), "{stdout}");
}

#[test]
fn refuses_the_options_that_print_comments() {
    let tmp = workspace();
    for (option, value) in [("--brief", None), ("--last", Some("1")), ("--comment", Some("1"))] {
        let options: Vec<&str> = std::iter::once(option).chain(value).collect();
        for args in [[&["show", "SH-1", "--fields"][..], &options].concat(), [&["show", "SH-1"][..], &options, &["--fields"]].concat()] {
            let (code, stdout, stderr) = run(tmp.path(), &args);
            assert!(code == 1 && stdout.is_empty(), "{args:?}: {stdout}{stderr}");
            assert!(stderr.contains("--fields") && stderr.contains(option) && stderr.contains("cannot be used with"), "{args:?}: {stderr}");
        }
    }
}

/// DEV-2532: names after `--fields`, in each place they can stand.
#[test]
fn named_fields_print_alone_wherever_the_names_stand() {
    let tmp = workspace();
    let dir = tmp.path();
    let expected = "SH-1  First\nStatus: Todo\nTags: cli, docs\n";
    for args in [
        &["SH-1", "--fields", "status,tags"][..],
        &["SH-1", "--fields=status,tags"],
        &["--fields", "status,tags", "SH-1"],
        &["--fields", "status", "tags", "1"],
        &["--fields=status", "SH-1", "--fields=tags"],
        &["SH-1", "--fields", "STATUS,Tags,status"],
    ] {
        assert_eq!(show(dir, args), expected, "{args:?}");
        assert_eq!(show_json(dir, args), json!({ "id": "SH-1", "title": "First", "status": "Todo", "tags": ["cli", "docs"] }), "{args:?}");
    }

    let args = ["SH-1", "SH-2", "--fields", "assignee,tags"];
    assert_eq!(show(dir, &args), "SH-1  First\nAssignee: ada\nTags: cli, docs\n\nSH-2  Second\nAssignee:\nTags:\n");
    let first = json!({ "id": "SH-1", "title": "First", "assignee": "ada", "tags": ["cli", "docs"] });
    let second = json!({ "id": "SH-2", "title": "Second", "assignee": null, "tags": [] });
    assert_eq!(show_json(dir, &args), json!({ "tasks": [first, second], "not_found": [] }));
}

#[test]
fn without_names_an_id_after_the_option_stays_an_id() {
    let tmp = workspace();
    let dir = tmp.path();
    assert_eq!(show(dir, &["--fields", "SH-1", "SH-2"]), show(dir, &["SH-1", "SH-2", "--fields"]));
    assert_eq!(show(dir, &["--fields", "SH-1"]), show(dir, &["SH-1", "--fields"]));
    assert_eq!(show_json(dir, &["--fields", "SH-1", "SH-2"]), show_json(dir, &["SH-1", "SH-2", "--fields"]));
}

#[test]
fn a_field_goes_by_its_line_its_json_key_or_its_custom_name() {
    let tmp = workspace();
    let dir = tmp.path();
    let line = |id: &str, name: &str| show(dir, &[id, "--fields", name]).lines().nth(1).unwrap_or_default().to_string();
    for (name, set, empty) in [
        ("type", "Type: Feature", "Type: Feature"),
        ("task_type", "Type: Feature", "Type: Feature"),
        ("due", "Due: 2030-01-02", "Due:"),
        ("due_date", "Due: 2030-01-02", "Due:"),
        ("deleted_at", "Deleted:", "Deleted:"),
        ("archived", "Archived: no", "Archived: no"),
        ("sprints", "Sprints:", "Sprints:"),
        ("url", "URL:", "URL:"),
        ("checkboxes", "Checkboxes: 2 of 3", "Checkboxes:"),
        ("AREA", "area: billing", "area:"),
        ("custom_fields", "area: billing", "Custom fields:"),
    ] {
        assert_eq!((line("SH-1", name).as_str(), line("SH-2", name).as_str()), (set, empty), "{name}");
    }
    let names = "area,due,checkboxes,archived";
    let (set, empty) = (show_json(dir, &["SH-1", "--fields", names]), show_json(dir, &["SH-2", "--fields", names]));
    let checkboxes = json!({ "done": 2, "total": 3 });
    let expected = json!({ "id": "SH-1", "title": "First", "custom_fields": { "area": "billing" }, "due_date": "2030-01-02", "checkboxes": checkboxes, "archived": false });
    assert_eq!(set, expected);
    assert_eq!(empty, json!({ "id": "SH-2", "title": "Second", "custom_fields": { "area": null }, "due_date": null, "checkboxes": null, "archived": false }));
    assert_eq!(show_json(dir, &["SH-1", "--fields", "custom_fields"])["custom_fields"], json!({ "area": "billing" }));
}

#[test]
fn a_wrong_name_is_one_error_before_any_ticket() {
    let tmp = workspace();
    let dir = tmp.path();
    for format in ["text", "json"] {
        let error = |args: &[&str]| {
            let (code, stdout, stderr) = run(dir, &[&["--format", format, "show"], args].concat());
            assert_eq!(code, 1, "{args:?}: {stdout}{stderr}");
            assert!(!stdout.contains("First") && !stderr.contains("First"), "{args:?}: {stdout}{stderr}");
            format!("{stdout}{stderr}")
        };
        let wrong = error(&["SH-1", "SH-2", "--fields", "status,nope,wrong"]);
        assert_eq!(wrong.matches("Valid names").count(), 1, "{wrong}");
        for part in ["'nope', 'wrong'", "status, priority, type, deleted,", "custom_fields, checkboxes, area"] {
            assert!(wrong.contains(part), "{part}: {wrong}");
        }
        for (name, command) in
            [("description", "lotar show <ID> --description"), ("comments", "--comment <N> or --last <N>"), ("relationships", "lotar task relationships <ID>")]
        {
            let hint = error(&["SH-1", "--fields", name]);
            assert!(hint.contains(&format!("For {name}: ")) && hint.contains(command), "{hint}");
        }
        assert!(error(&["--fields", "status"]).contains("--fields needs a ticket ID"));
        // Without the option the word is a wrong ID, as before.
        let id = run(dir, &["--format", format, "show", "SH-1", "status"]);
        assert!(id.0 == 1 && format!("{}{}", id.1, id.2).contains("Invalid task ID format: 'status'"), "{id:?}");
    }
}

#[test]
fn a_missing_ticket_is_still_an_error_after_the_named_fields() {
    let tmp = workspace();
    let dir = tmp.path();
    let (code, stdout, stderr) = run(dir, &["show", "SH-99", "SH-1", "--fields", "status"]);
    assert_eq!((code, stdout.as_str()), (1, "SH-1  First\nStatus: Todo\n"));
    assert!(stderr.lines().count() == 1 && stderr.contains("SH-99"), "{stderr}");
}

#[test]
fn a_custom_field_spelled_like_an_id_is_named_with_an_equals_sign() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::create_dir_all(dir.join(".tasks")).unwrap();
    std::fs::write(dir.join(".tasks/config.yml"), "default:\n  project: SH\ncustom:\n  fields: [area-2]\n").unwrap();
    silent_in(dir).succeeds(&["add", "First", "-F", "area-2=north"]);
    assert_eq!(show(dir, &["SH-1", "--fields=area-2"]), "SH-1  First\narea-2: north\n");
    let (code, _, stderr) = run(dir, &["show", "SH-1", "--fields", "area-2"]);
    assert!(code == 1 && stderr.contains("area-2"), "{stderr}");
}
