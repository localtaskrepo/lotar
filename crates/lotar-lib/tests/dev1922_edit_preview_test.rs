//! DEV-1922: `edit --dry-run` names what the edit changes, with the old and
//! the new value, and nothing else.

use crate::common::TestFixtures;
use crate::common::cli::{Run, lotar_in};
use serde_json::{Value, json};

const CONFIG: &str = "default:\n  project: ABC\ncustom:\n  fields: [area, old, {name: fixed_in, type: version}]\n";
const TASK: &str = "title: One\nstatus: Todo\npriority: Medium\ntype: Feature\nreporter: ana\nassignee: bob\neffort: 2h\ndue_date: 2030-01-02\ntags: [api, ui]\ndescription: |-\n  Why.\n\n  - [ ] box\ncustom_fields:\n  area: web\n  old: '1'\ncreated: 2026-01-01T00:00:00Z\n";
const BARE: &str = "title: Two\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-01-01T00:00:00Z\n";

/// ABC-1 with every field set, ABC-2 with none that can be empty.
fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    std::fs::create_dir_all(fixtures.tasks_root.join("ABC")).unwrap();
    std::fs::write(fixtures.tasks_root.join("config.yml"), CONFIG).unwrap();
    std::fs::write(fixtures.tasks_root.join("ABC/1.yml"), TASK).unwrap();
    std::fs::write(fixtures.tasks_root.join("ABC/2.yml"), BARE).unwrap();
    fixtures
}

fn files(fixtures: &TestFixtures) -> Vec<(std::path::PathBuf, String)> {
    let mut files: Vec<_> = walkdir(&fixtures.tasks_root).into_iter().map(|path| (path.clone(), std::fs::read_to_string(&path).unwrap())).collect();
    files.sort();
    files
}

fn walkdir(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let paths = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path());
    paths
        .filter(|path| path.is_dir() || path.extension().is_some_and(|ext| ext == "yml"))
        .flat_map(|path| if path.is_dir() { walkdir(&path) } else { vec![path] })
        .collect()
}

/// The lines of the text preview below its first one; nothing is written.
fn preview(id: &str, edit: &[&str]) -> String {
    let fixtures = workspace();
    let before = files(&fixtures);
    let out = lotar_in(fixtures.get_temp_path()).stdout_ok(&[&["task", "edit", id, "--dry-run"], edit].concat());
    assert_eq!(files(&fixtures), before, "{edit:?} wrote something");
    let (first, rest) = out.trim_end().split_once('\n').unwrap_or_else(|| panic!("no changes listed: {out}"));
    assert!(first.ends_with(&format!("DRY RUN: Would update '{id}':")), "{first}");
    rest.to_string()
}

fn json_preview(id: &str, edit: &[&str]) -> Value {
    json_preview_with("", id, edit)
}

/// [`json_preview`] with more lines in the configuration.
fn json_preview_with(config: &str, id: &str, edit: &[&str]) -> Value {
    let fixtures = workspace();
    std::fs::write(fixtures.tasks_root.join("config.yml"), format!("{CONFIG}{config}")).unwrap();
    let before = files(&fixtures);
    let preview = lotar_in(fixtures.get_temp_path()).args(["--format", "json"]).json_ok(&[&["task", "edit", id, "--dry-run"], edit].concat());
    assert_eq!(files(&fixtures), before, "{edit:?} wrote something");
    preview
}

macro_rules! text_previews {
    ($($name:ident: $id:literal $edit:expr => $expected:literal;)*) => {$(
        #[test]
        fn $name() {
            assert_eq!(preview($id, &$edit), $expected);
        }
    )*};
}

text_previews! {
    title: "ABC-1" ["--title", "New\nname"] => "  Title: One → New name";
    task_type: "ABC-1" ["--type", "bug"] => "  Type: Feature → Bug";
    priority: "ABC-1" ["--priority", "high"] => "  Priority: Medium → High";
    reporter: "ABC-1" ["--reporter", "al"] => "  Reporter: ana → al";
    reporter_cleared: "ABC-1" ["--reporter", ""] => "  Reporter: ana → (empty)";
    assignee: "ABC-2" ["--assignee", "al"] => "  Assignee: (empty) → al";
    assignee_cleared: "ABC-1" ["--assignee", ""] => "  Assignee: bob → (empty)";
    effort: "ABC-1" ["--effort", "180m"] => "  Effort: 2h → 3.00h";
    effort_cleared: "ABC-1" ["--effort", ""] => "  Effort: 2h → (empty)";
    due: "ABC-1" ["--due", "2030-02-03"] => "  Due: 2030-01-02 → 2030-02-03";
    due_cleared: "ABC-1" ["--due", ""] => "  Due: 2030-01-02 → (empty)";
    tags: "ABC-1" ["--tag", "new", "--untag", "UI"] => "  Tags: api, ui → api, new";
    tags_cleared: "ABC-1" ["--untag", "api,ui"] => "  Tags: api, ui → (empty)";
    custom_fields: "ABC-1" ["--field", "area=app", "--field", "old=", "--field", "fixed_in=v1.2.0"]
        => "  area: web → app\n  fixed_in: (empty) → 1.2.0\n  old: 1 → (empty)";
    description: "ABC-1" ["--check", "1"] => "  Old description:\nWhy.\n\n- [ ] box\n  New description:\nWhy.\n\n- [x] box";
    description_added: "ABC-2" ["-D", "Text"] => "  Old description: (empty)\n  New description:\nText";
    description_cleared: "ABC-1" ["-D", ""] => "  Old description:\nWhy.\n\n- [ ] box\n  New description: (empty)";
    several_fields_and_unchanged_ones: "ABC-1" ["-T", "New", "-P", "Medium", "-E", "3h", "-a", "bob"] => "  Title: One → New\n  Effort: 2h → 3.00h";
}

#[test]
fn an_edit_that_changes_nothing_says_so() {
    for edit in [&["--untag", "none"][..], &["-T", "One", "-E", "120m", "-R", "Ana", "--tag", "ui", "--field", "area=web"], &["-D", "Why.\n\n- [ ] box"]] {
        let fixtures = workspace();
        let out = lotar_in(fixtures.get_temp_path()).stdout_ok(&[&["edit", "ABC-1", "-n"], edit].concat());
        assert!(out.trim_end().ends_with("DRY RUN: Would change nothing in 'ABC-1'"), "{out}");
        let real = files(&fixtures);
        lotar_in(fixtures.get_temp_path()).succeeds(&[&["edit", "ABC-1"], edit].concat());
        assert_eq!(files(&fixtures), real, "the real edit changes something: {edit:?}");
        assert_eq!(json_preview("ABC-1", edit)["changes"], json!([]));
    }
}

#[test]
fn json_keeps_its_keys_and_adds_the_changes() {
    let edit = ["-T", "New", "-P", "high", "-R", "al", "-a", "", "-E", "3h", "--field", "area=app", "--untag", "ui", "--append", "more"];
    let description = "Why.\n\n- [ ] box";
    let expected = json!({
        "status": "preview",
        "action": "edit",
        "task_id": "ABC-1",
        "task_type": "Feature",
        "priority": "High",
        "assignee": null,
        "due_date": "2030-01-02",
        "tags": ["api"],
        "description": format!("{description}\n\nmore"),
        "changes": [
            {"field": "title", "old": "One", "new": "New"},
            {"field": "priority", "old": "Medium", "new": "High"},
            {"field": "assignee", "old": "bob", "new": null},
            {"field": "reporter", "old": "ana", "new": "al"},
            {"field": "effort", "old": "2h", "new": "3.00h"},
            {"field": "tags", "old": ["api", "ui"], "new": ["api"]},
            {"field": "description", "old": description, "new": format!("{description}\n\nmore")},
            {"field": "custom_fields", "old": {"area": "web"}, "new": {"area": "app"}},
        ],
    });
    assert_eq!(json_preview("ABC-1", &edit), expected);
}

#[test]
fn a_dry_run_refuses_what_the_real_edit_refuses() {
    for edit in [["--title", " "], ["--field", "fixed_in=soon"], ["--field", "nope=1"], ["--type", "Nope"], ["--effort", "much"], ["--due", "whenever"]] {
        let fixtures = workspace();
        let before = files(&fixtures);
        let real = lotar_in(fixtures.get_temp_path()).text(&[&["edit", "ABC-1"][..], &edit].concat());
        let dry = lotar_in(fixtures.get_temp_path()).text(&[&["edit", "ABC-1", "--dry-run"][..], &edit].concat());
        assert!(!real.0, "{edit:?}");
        assert_eq!(dry, real, "{edit:?}");
        assert_eq!(files(&fixtures), before);
    }
}

/// The preview's changes are the ones the real edit records in the history.
#[test]
fn configured_defaults_hide_no_change_the_edit_writes() {
    let defaults = "default.tags: [triage]\ndefault.assignee: bob\ndefault.reporter: ana\ndefault.priority: High\n";
    let bare = "title: Two\nstatus: Todo\ncreated: 2026-01-01T00:00:00Z\n";
    for edit in [
        &["--tag", "triage"][..],
        &["--tag", "new"],
        &["--untag", "none"],
        &["-T", "New"],
        &["-T", "New", "--tag", "triage"],
        &["-a", "bob"],
        &["-T", "New", "-a", "bob"],
        &["-R", "ana"],
        &["-T", "New", "-R", "ana"],
        &["-T", "New", "-P", "High"],
        &["-T", "New", "-t", "Feature"],
    ] {
        let fixtures = workspace();
        std::fs::write(fixtures.tasks_root.join("config.yml"), format!("{CONFIG}{defaults}")).unwrap();
        let file = fixtures.tasks_root.join("ABC/2.yml");
        std::fs::write(&file, bare).unwrap();
        let cli = || lotar_in(fixtures.get_temp_path());
        let json = cli().args(["--format", "json"]).json_ok(&[&["edit", "ABC-2", "-n"], edit].concat());
        let text = cli().stdout_ok(&[&["edit", "ABC-2", "-n"], edit].concat());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), bare);
        cli().succeeds(&[&["edit", "ABC-2"], edit].concat());
        let saved: Value = serde_yaml_ng::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let shown = |value: &Value| match value {
            Value::Array(items) => items.iter().map(|item| item.as_str().unwrap()).collect::<Vec<_>>().join(", "),
            value => value.as_str().unwrap_or_default().to_string(),
        };
        let triples = |changes: &Value| {
            let changes = changes.as_array().cloned().unwrap_or_default();
            changes.iter().map(|change| (shown(&change["field"]), shown(&change["old"]), shown(&change["new"]))).collect::<Vec<_>>()
        };
        let recorded = triples(&saved["history"][0]["changes"]);
        assert_eq!(triples(&json["changes"]), recorded, "{edit:?}");
        assert_eq!(text.contains("Would change nothing"), recorded.is_empty(), "{edit:?}: {text}");
        assert_eq!(text.contains("Tags: (empty) → "), recorded.iter().any(|change| change.0 == "tags"), "{edit:?}: {text}");
    }
}

/// The keys from before `changes` hold the values as the edit gives them.
#[test]
fn json_keeps_the_values_of_its_older_keys() {
    let tags = json_preview_with("default.tags: [triage]\n", "ABC-2", &["-T", "New"]);
    assert_eq!(tags["tags"], json!([]));
    assert_eq!(tags["changes"], json!([{"field": "title", "old": "Two", "new": "New"}]));
    let assignee = json_preview("ABC-1", &["-a", "Bob"]);
    assert_eq!(assignee["assignee"], "Bob");
    assert_eq!(assignee["changes"], json!([]));
}

#[test]
fn a_dry_run_leaves_a_ticket_in_review_to_its_reporter() {
    let fixtures = workspace();
    std::fs::write(fixtures.tasks_root.join("config.yml"), format!("{CONFIG}issue.states: [Todo, NeedsReview, Done]\n")).unwrap();
    std::fs::write(fixtures.tasks_root.join("ABC/1.yml"), TASK.replace("Todo", "NeedsReview")).unwrap();
    let edit = |args: &[&str]| lotar_in(fixtures.get_temp_path()).env("LOTAR_DEFAULT_REPORTER", "eve").text(args);
    let real = edit(&["edit", "ABC-1", "-a", "al"]);
    assert!(!real.0 && real.1.contains("awaiting review"), "{}", real.1);
    assert_eq!(edit(&["edit", "ABC-1", "-a", "al", "--dry-run"]), real);
}
