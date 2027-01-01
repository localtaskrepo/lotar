//! DEV-2352: adding one spelling of a tag and removing another in the same
//! edit changes the tag's letter case instead of deleting it.

use crate::common::TestFixtures;
use crate::common::cli::{Run, lotar_in};
use serde_json::{Value, json};

/// ABC-1 tagged `bug` and `keep`, ABC-2 tagged `bug`.
fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    std::fs::create_dir_all(fixtures.tasks_root.join("ABC")).unwrap();
    std::fs::write(fixtures.tasks_root.join("config.yml"), "default:\n  project: ABC\n").unwrap();
    for (number, tags) in [(1, "[bug, keep]"), (2, "[bug]")] {
        let task = format!("title: One\nstatus: Todo\npriority: Medium\ntype: Feature\ntags: {tags}\ncreated: 2026-01-01T00:00:00Z\n");
        std::fs::write(fixtures.tasks_root.join(format!("ABC/{number}.yml")), task).unwrap();
    }
    fixtures
}

fn stored(fixtures: &TestFixtures, number: u32) -> Value {
    let text = std::fs::read_to_string(fixtures.tasks_root.join(format!("ABC/{number}.yml"))).unwrap();
    serde_yaml_ng::from_str::<Value>(&text).unwrap()["tags"].clone()
}

#[test]
fn an_edit_changes_the_letter_case_of_a_tag() {
    let fixtures = workspace();
    let edit = |args: &[&str]| lotar_in(fixtures.get_temp_path()).stdout_ok(&[&["edit"], args].concat());

    let preview = edit(&["ABC-2", "--tag", "Bug", "--untag", "bug", "--dry-run"]);
    assert!(preview.contains("bug → Bug"), "{preview}");
    assert_eq!(stored(&fixtures, 2), json!(["bug"]));

    edit(&["ABC-1", "--tag", "Bug", "--untag", "bug"]);
    assert_eq!(stored(&fixtures, 1), json!(["keep", "Bug"]));
    // Both tasks: the one that has the new spelling already stays as it is.
    edit(&["--select", "project:ABC", "--tag", "Bug", "--untag", "bug"]);
    assert_eq!(stored(&fixtures, 1), json!(["keep", "Bug"]));
    assert_eq!(stored(&fixtures, 2), json!(["Bug"]));
}

#[test]
fn one_spelling_in_both_options_or_only_untag_removes_every_spelling() {
    let fixtures = workspace();
    let edit = |args: &[&str]| lotar_in(fixtures.get_temp_path()).stdout_ok(&[&["edit", "ABC-1"], args].concat());
    edit(&["--tag", "Bug"]);
    assert_eq!(stored(&fixtures, 1), json!(["bug", "keep", "Bug"]));
    edit(&["--untag", "BUG"]);
    assert_eq!(stored(&fixtures, 1), json!(["keep"]));
    edit(&["--tag", "bug", "--untag", "bug"]);
    assert_eq!(stored(&fixtures, 1), json!(["keep"]));
}

/// DEV-2540: letter case is ignored for every letter; accents still count.
#[test]
fn untag_ignores_the_letter_case_of_non_english_letters() {
    let fixtures = workspace();
    let edit = |args: &[&str]| lotar_in(fixtures.get_temp_path()).stdout_ok(&[&["edit", "ABC-1"], args].concat());
    edit(&["--tag", "Übung"]);
    edit(&["--untag", "ubung"]);
    assert_eq!(stored(&fixtures, 1), json!(["bug", "keep", "Übung"]));
    edit(&["--tag", "übung", "--untag", "Übung"]);
    assert_eq!(stored(&fixtures, 1), json!(["bug", "keep", "übung"]));
    edit(&["--untag", "ÜBUNG"]);
    assert_eq!(stored(&fixtures, 1), json!(["bug", "keep"]));
}

#[test]
fn a_new_ticket_gets_the_folder_tag_once_whatever_its_letter_case() {
    let fixtures = workspace();
    let config = "default:\n  project: ABC\n  tags: [Übung]\nauto:\n  tags_from_path: true\n";
    std::fs::write(fixtures.tasks_root.join("config.yml"), config).unwrap();
    let folder = fixtures.get_temp_path().join("packages/übung");
    std::fs::create_dir_all(&folder).unwrap();
    lotar_in(&folder).stdout_ok(&["add", "New"]);
    assert_eq!(stored(&fixtures, 3), json!(["Übung"]));
}

#[test]
fn config_validate_finds_a_listed_tag_or_field_whatever_its_letter_case() {
    let fixtures = workspace();
    let validate = |tag: &str| {
        let config = format!(
            "default:\n  project: ABC\n  tags: [{tag}]\nissue:\n  tags: [Übung]\n  tag_properties:\n    {tag}: {{ color: red }}\ncustom:\n  fields: [Übung]\n  field_properties:\n    {tag}: {{ type: version }}\n"
        );
        std::fs::write(fixtures.tasks_root.join("config.yml"), config).unwrap();
        lotar_in(fixtures.get_temp_path()).text(&["config", "validate"]).1
    };
    let other = validate("ubung");
    for finding in ["not in the tag list", "not in custom.fields", "not present in issue.tags"] {
        assert!(other.contains(finding), "{finding}: {other}");
    }
    let same = validate("übung");
    assert!(!same.contains("übung"), "{same}");
}
