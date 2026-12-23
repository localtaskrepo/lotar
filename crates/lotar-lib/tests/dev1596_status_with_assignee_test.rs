//! DEV-1596: `lotar status <ID> <STATUS> --assignee <HANDLE>` sets both
//! fields in one write, and the named assignee wins over the ones lotar
//! would choose. Through a running server: dev1030_writes_through_instance_test.

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};

/// A folder with ALPH-1, unassigned, and these config lines and rules.
fn workspace(config: &str, rules: &str) -> TestFixtures {
    let fixtures = TestFixtures::new();
    std::fs::write(
        fixtures.tasks_root.join("config.yml"),
        format!("default:\n  project: ALPH\n  reporter: tester\nissue:\n  states: [Todo, InProgress, HelpNeeded, Done]\n{config}"),
    )
    .unwrap();
    if !rules.is_empty() {
        std::fs::write(fixtures.tasks_root.join("automation.yml"), format!("automation:\n  rules:\n{rules}")).unwrap();
    }
    run(&fixtures, &["add", "one"]);
    fixtures
}

fn run(fixtures: &TestFixtures, args: &[&str]) -> String {
    lotar_in(fixtures.get_temp_path()).stdout_ok(args)
}

/// The output of a command that must fail.
fn refused(fixtures: &TestFixtures, args: &[&str]) -> String {
    let (ok, text) = lotar_in(fixtures.get_temp_path()).text(args);
    assert!(!ok, "lotar {args:?} succeeded:\n{text}");
    text
}

/// The ticket's status and assignee (empty when nobody has it).
fn fields(fixtures: &TestFixtures) -> (String, String) {
    let task = lotar_in(fixtures.get_temp_path()).json_ok(&["--format", "json", "show", "ALPH-1"]);
    let text = |field: &str| task[field].as_str().unwrap_or_default().to_string();
    (text("status"), text("assignee"))
}

fn is(status: &str, assignee: &str) -> (String, String) {
    (status.to_string(), assignee.to_string())
}

fn stored(fixtures: &TestFixtures) -> String {
    std::fs::read_to_string(fixtures.tasks_root.join("ALPH/1.yml")).unwrap()
}

fn history(fixtures: &TestFixtures) -> Vec<serde_yaml_ng::Value> {
    let task: serde_yaml_ng::Value = serde_yaml_ng::from_str(&stored(fixtures)).unwrap();
    task["history"].as_sequence().cloned().unwrap_or_default()
}

#[test]
fn both_fields_change_in_one_write_and_an_empty_value_clears() {
    let forms: [&[&str]; 2] = [&["status"], &["task", "status"]];
    for form in forms {
        let fixtures = workspace("", "");
        let status = |rest: &[&str]| run(&fixtures, &[form, &["ALPH-1"], rest].concat());
        let entries = history(&fixtures).len();

        let set = status(&["HelpNeeded", "--assignee", "owner"]);
        assert!(set.contains("status changed from Todo to HelpNeeded; assignee changed from - to owner"), "{set}");
        assert_eq!(fields(&fixtures), is("HelpNeeded", "owner"));
        let after = history(&fixtures);
        assert_eq!(after.len(), entries + 1, "one history entry: {after:?}");
        assert_eq!(after.last().unwrap()["changes"].as_sequence().unwrap().len(), 2, "with both changes: {after:?}");

        let cleared = status(&["Todo", "--assignee", ""]);
        assert!(cleared.contains("status changed from HelpNeeded to Todo; assignee cleared (was owner)"), "{cleared}");
        assert_eq!(fields(&fixtures), is("Todo", ""));
        assert_eq!(history(&fixtures).len(), entries + 2);
    }
}

#[test]
fn a_status_the_ticket_already_has_still_changes_the_assignee() {
    let fixtures = workspace("", "");
    let text = run(&fixtures, &["status", "ALPH-1", "Todo", "-a", "owner"]);
    assert!(text.contains("already has status 'Todo'; assignee changed from - to owner"), "{text}");
    assert_eq!(fields(&fixtures), is("Todo", "owner"));

    let before = stored(&fixtures);
    let text = run(&fixtures, &["status", "ALPH-1", "Todo", "-a", "owner"]);
    assert!(text.contains("status and assignee unchanged"), "{text}");
    assert_eq!(stored(&fixtures), before, "nothing left to change");
}

#[test]
fn the_named_assignee_wins_over_auto_assign() {
    for (args, assignee) in [(&["status", "ALPH-1", "InProgress"][..], "tester"), (&["status", "ALPH-1", "InProgress", "--assignee", "owner"], "owner")] {
        let fixtures = workspace("auto:\n  assign_on_status: true\n", "");
        lotar_in(fixtures.get_temp_path()).env("LOTAR_DEFAULT_REPORTER", "tester").stdout_ok(args);
        assert_eq!(fields(&fixtures), is("InProgress", assignee), "{args:?}");
    }
    // Named empty: nobody, not the one auto-assign would choose.
    let fixtures = workspace("auto:\n  assign_on_status: true\n", "");
    run(&fixtures, &["status", "ALPH-1", "InProgress", "--assignee", ""]);
    assert_eq!(fields(&fixtures), is("InProgress", ""));
}

#[test]
fn the_named_assignee_wins_over_a_rule_for_the_change() {
    let rules = "    - name: hand over\n      when:\n        status: InProgress\n      on:\n        updated:\n          set:\n            assignee: robot\n            priority: High\n";
    for (flag, assignee) in [(&[][..], "robot"), (&["--assignee", "owner"], "owner"), (&["--assignee", ""], "")] {
        let fixtures = workspace("", rules);
        run(&fixtures, &[&["status", "ALPH-1", "InProgress"], flag].concat());
        assert_eq!(fields(&fixtures), is("InProgress", assignee), "{flag:?}");
        assert!(stored(&fixtures).contains("priority: High"), "the rule's other fields still apply: {}", stored(&fixtures));
    }
}

#[test]
fn a_refused_change_leaves_both_fields() {
    let rules = "    - name: guard\n      when:\n        status: Done\n      on:\n        updating:\n          refuse: \"Not yet\"\n";
    let fixtures = workspace("auto:\n  populate_members: false\nmembers: [owner, tester]\nstrict_members: true\n", rules);
    let before = stored(&fixtures);
    for (status, assignee, reason) in [("Nope", "owner", "Status validation failed"), ("HelpNeeded", "stranger", "stranger"), ("Done", "owner", "Not yet")] {
        let text = refused(&fixtures, &["status", "ALPH-1", status, "--assignee", assignee]);
        assert!(text.contains(reason), "{status} {assignee}: {text}");
        assert_eq!(stored(&fixtures), before, "{status} {assignee}");
    }
}

#[test]
fn an_assignee_without_a_status_names_the_assignee_command() {
    let fixtures = workspace("", "");
    for args in [&["status", "ALPH-1", "--assignee", "owner"][..], &["task", "status", "ALPH-1", "--assignee", "owner"]] {
        let text = refused(&fixtures, args);
        assert!(text.contains("lotar assignee ALPH-1"), "{args:?}: {text}");
    }
    assert_eq!(fields(&fixtures), is("Todo", ""));
}

#[test]
fn a_status_on_edit_names_the_one_command() {
    let fixtures = workspace("", "");
    let text = refused(&fixtures, &["edit", "ALPH-1", "--status", "Done"]);
    assert!(text.contains("lotar status <ID> Done --assignee"), "{text}");
}

#[test]
fn a_preview_and_json_show_both_changes() {
    let fixtures = workspace("", "");
    let change = ["status", "ALPH-1", "HelpNeeded", "--assignee", "owner"];
    let preview = run(&fixtures, &[&change[..], &["--dry-run", "--explain"]].concat());
    assert!(preview.contains("Would change ALPH-1 status from Todo to HelpNeeded; would change assignee from - to owner"), "{preview}");
    assert!(preview.contains("named assignee wins"), "{preview}");
    let json = |extra: &[&str]| lotar_in(fixtures.get_temp_path()).json_ok(&[&["--format", "json"], &change[..], extra].concat());

    let preview = json(&["--dry-run"]);
    assert_eq!(fields(&fixtures), is("Todo", ""), "a dry run must not write");
    let done = json(&[]);
    for json in [&preview, &done] {
        assert_eq!((&json["old_status"], &json["new_status"], &json["new_assignee"]), (&"Todo".into(), &"HelpNeeded".into(), &"owner".into()), "{json}");
        assert!(json["old_assignee"].is_null() && json.get("old_assignee").is_some(), "{json}");
    }
}
