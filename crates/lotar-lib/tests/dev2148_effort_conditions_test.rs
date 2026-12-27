//! DEV-2148: an `effort` condition compared text, so `16h` never matched the
//! stored `16.00h`, and a refusal rule let through what it should stop.
use lotar::services::automation_service::{AutomationEvent, AutomationService};

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};

fn workspace(rules: &str) -> TestFixtures {
    let tf = TestFixtures::new();
    std::fs::write(tf.tasks_root.join("config.yml"), "default_project: ABC\n").unwrap();
    std::fs::write(tf.tasks_root.join("automation.yml"), format!("automation:\n  rules:\n{rules}")).unwrap();
    tf
}

/// One rule that tags the ticket, on updates and in a manual run.
fn tagging(when: &str) -> TestFixtures {
    workspace(&format!("    - name: R\n      when: {when}\n      on: {{ updated: {{ add: {{ tags: [fired] }} }}, manual: {{ add: {{ tags: [fired] }} }} }}\n"))
}

fn fired(tf: &TestFixtures) -> bool {
    lotar_in(tf.get_temp_path()).stdout_ok(&["show", "ABC-1"]).contains("fired")
}

/// Whether the rule fires when the ticket's effort goes from 1h to `effort`.
fn fires_on_change(when: &str, effort: &str) -> bool {
    let tf = tagging(when);
    let dir = tf.get_temp_path();
    lotar_in(dir).stdout_ok(&["add", "one", "-p", "ABC", "--effort", "1h"]);
    lotar_in(dir).stdout_ok(&["effort", "ABC-1", effort]);
    fired(&tf)
}

/// Whether the condition holds for a ticket of `effort`: a manual run, its
/// dry run, `simulate` and an update of another field must agree.
fn holds(condition: &str, effort: &str) -> bool {
    let tf = tagging(&format!("{{ current: {condition} }}"));
    let dir = tf.get_temp_path();
    lotar_in(dir).stdout_ok(&["add", "one", "-p", "ABC", "--effort", effort]);
    let simulated = AutomationService::simulate(&tf.tasks_root, "ABC-1", AutomationEvent::Manual).unwrap().matched;
    let dry_run = lotar_in(dir).stdout_ok(&["automation", "run", "--dry-run"]).contains("ABC-1");
    lotar_in(dir).stdout_ok(&["automation", "run"]);
    let ran = fired(&tf);
    lotar_in(dir).stdout_ok(&["task", "edit", "ABC-1", "--untag", "fired"]);
    lotar_in(dir).stdout_ok(&["task", "edit", "ABC-1", "--title", "two"]);
    assert_eq!((simulated, dry_run, fired(&tf)), (ran, ran, ran), "{condition} on {effort}: simulate, dry run, event");
    ran
}

#[test]
fn the_same_effort_matches_however_it_is_written() {
    for condition in [
        "2h",
        "120m",
        "2.00h",
        "'1h 60m'",
        "[8h, 2h]",
        "{ equals: 2h }",
        "{ in: [8h, 120m] }",
        "{ any: [2h] }",
        "{ all: [2h, 120m] }",
        "{ none: [12h, 2pt, '2'] }",
    ] {
        assert!(holds(&format!("{{ effort: {condition} }}"), "2h"), "{condition}");
    }
    for condition in ["2pt", "'2'", "12h", "[12h, 2pt]", "{ equals: 3h }", "{ in: [12h] }", "{ any: [12h] }", "{ all: [2h, 3h] }", "{ none: [120m] }"] {
        assert!(!holds(&format!("{{ effort: {condition} }}"), "2h"), "{condition}");
    }
    for condition in ["2h", "2.00h", "[2h]", "{ any: [2.00h] }"] {
        assert!(!holds(&format!("{{ effort: {condition} }}"), "12h"), "{condition}");
    }
    for (condition, matches) in [("5pt", true), ("5.0pt", true), ("'5'", true), ("5.001pt", true), ("5h", false), ("15pt", false)] {
        assert_eq!(holds(&format!("{{ effort: {condition} }}"), "5pt"), matches, "{condition}");
    }
    // Saved with two decimals: 20m is 0.33h.
    assert!(holds("{ effort: 20m }", "20m"));
    assert!(!holds("{ not: { effort: 2h } }", "2h"));
    assert!(holds("{ not: { effort: 2h } }", "12h"));
}

#[test]
fn a_changed_effort_matches() {
    for when in ["{ effort: 120m }", "{ Effort: [2h] }", "{ changes: { effort: { from: 60m, to: 2h } } }", "{ changes: { effort: { to: { in: [120m] } } } }"] {
        assert!(fires_on_change(when, "2h"), "{when}");
        assert!(!fires_on_change(when, "12h"), "{when}");
    }
    assert!(!fires_on_change("{ changes: { effort: { from: 1pt } } }", "2h"));
}

#[test]
fn text_operators_test_the_stored_text() {
    for condition in ["{ exists: true }", "{ matches: '^2\\.00h$' }", "{ starts_with: '2.0' }", "{ contains: '.00' }"] {
        assert!(holds(&format!("{{ effort: {condition} }}"), "2h"), "{condition}");
    }
    for condition in ["{ exists: false }", "{ matches: '^2h$' }", "{ starts_with: 2h }", "{ contains: 120m }"] {
        assert!(!holds(&format!("{{ effort: {condition} }}"), "2h"), "{condition}");
    }
}

#[test]
fn a_refusal_rule_stops_the_effort() {
    let tf = workspace("    - name: big\n      when: { effort: 16h }\n      on: { updating: { refuse: split it } }\n");
    let dir = tf.get_temp_path();
    lotar_in(dir).stdout_ok(&["add", "one", "-p", "ABC", "--effort", "1h"]);
    for effort in ["16h", "960m", "2d"] {
        let output = lotar_in(dir).args(["effort", "ABC-1", effort]).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success() && stderr.contains("split it"), "{effort}: {stderr}");
    }
    lotar_in(dir).stdout_ok(&["effort", "ABC-1", "15h"]);
}

fn warnings(when: &str) -> Vec<String> {
    let tf = tagging(when);
    let result = AutomationService::validate_scope(&tf.tasks_root, None).unwrap().unwrap();
    assert!(!result.has_errors(), "{result}");
    result.warnings.iter().map(ToString::to_string).collect()
}

#[test]
fn an_unreadable_effort_never_matches_and_gets_a_warning() {
    for when in [
        "{ effort: big }",
        "{ effort: [2h, big] }",
        "{ not: { effort: { equals: big } } }",
        "{ current: { effort: { in: [big] } } }",
        "{ all: [{ effort: { any: [big] } }] }",
        "{ any: [{ effort: { all: [big] } }] }",
        "{ Effort: { none: [big] } }",
        "{ changes: { effort: { from: big } } }",
        "{ changes: { effort: { to: big } } }",
    ] {
        let found = warnings(when);
        assert!(found.len() == 1 && found[0].contains("Rule 'R'") && found[0].contains("'big'"), "{when}: {found:?}");
    }
    for when in ["{ effort: [2h, 5pt, '5'] }", "{ effort: { matches: big, contains: big, starts_with: big } }", "{ title: big }"] {
        assert!(warnings(when).is_empty(), "{when}: {:?}", warnings(when));
    }
    assert!(!holds("{ effort: big }", "2h"));

    // Also when the ticket file holds that text.
    let tf = tagging("{ current: { effort: big } }");
    let dir = tf.get_temp_path();
    lotar_in(dir).stdout_ok(&["add", "one", "-p", "ABC", "--effort", "2h"]);
    let file = tf.tasks_root.join("ABC/1.yml");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("2.00h"), "{text}");
    std::fs::write(&file, text.replace("2.00h", "big")).unwrap();
    lotar_in(dir).stdout_ok(&["automation", "run"]);
    assert!(!fired(&tf));
}

#[test]
fn validate_verify_and_saving_warn() {
    let tf = tagging("{ effort: big }");
    for args in [&["config", "validate"][..], &["verify"][..]] {
        let output = lotar_in(tf.get_temp_path()).args(args).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success() && text.contains("Rule 'R'") && text.contains("'big'"), "{args:?}: {text}");
    }
    let rules = std::fs::read_to_string(tf.tasks_root.join("automation.yml")).unwrap();
    let saved = AutomationService::set(&tf.tasks_root, None, &rules).unwrap();
    assert!(saved.validation.warnings.iter().any(|warning| warning.to_string().contains("'big'")), "{:?}", saved.validation.warnings);
}
