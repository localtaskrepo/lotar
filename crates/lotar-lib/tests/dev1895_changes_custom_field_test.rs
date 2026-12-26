//! DEV-1895: `changes:` on a custom field never matched, and nothing said
//! that it can't match a sprint, a release or a relationship.
use lotar::services::automation_service::{AutomationEvent, AutomationService};

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};

const AREA: &str = "custom_fields: [area]\n";
const ANY: &str = "";

fn workspace(config: &str, when: &str) -> TestFixtures {
    let tf = TestFixtures::new();
    std::fs::write(tf.tasks_root.join("config.yml"), format!("default_project: ABC\n{config}")).unwrap();
    let rules = format!("automation:\n  rules:\n    - name: R\n      when: {when}\n      on: {{ updated: {{ add: {{ tags: [fired] }} }} }}\n");
    std::fs::write(tf.tasks_root.join("automation.yml"), rules).unwrap();
    tf
}

/// Whether the rule fires when a ticket's `area` goes from `old` (unset when
/// empty) to `new`, and the warnings of `simulate` on the ticket after it.
fn fires(config: &str, when: &str, old: &str, new: &str) -> (bool, Vec<String>) {
    let tf = workspace(config, when);
    let dir = tf.get_temp_path();
    let field = format!("area={old}");
    let mut add = vec!["add", "one", "-p", "ABC"];
    if !old.is_empty() {
        add.extend(["--field", field.as_str()]);
    }
    lotar_in(dir).stdout_ok(&add);
    lotar_in(dir).stdout_ok(&["task", "edit", "ABC-1", "--field", &format!("area={new}")]);
    let fired = lotar_in(dir).stdout_ok(&["show", "ABC-1"]).contains("fired");
    (fired, AutomationService::simulate(&tf.tasks_root, "ABC-1", AutomationEvent::Updated).unwrap().warnings)
}

#[test]
fn a_changed_custom_field_matches() {
    for config in [AREA, ANY] {
        for when in [
            "{ changes: { area: { to: x } } }",
            "{ changes: { AREA: { from: old, to: x } } }",
            "{ changes: { 'field:Area': { to: x } } }",
            "{ changes: { area: {} } }",
        ] {
            let (fired, simulated) = fires(config, when, "old", "x");
            assert!(fired, "{when} with '{config}'");
            if !when.contains("from") {
                let said = simulated.iter().any(|warning| warning.to_lowercase().contains("area changes in the same update"));
                assert!(said, "{when}: {simulated:?}");
            }
        }
        assert!(fires(config, "{ changes: { area: { from: { exists: false }, to: x } } }", "", "x").0);
        for when in ["{ changes: { area: { to: y } } }", "{ changes: { area: { from: y } } }", "{ not: { changes: { area: { to: x } } } }"] {
            assert!(!fires(config, when, "old", "x").0, "{when} with '{config}'");
        }
        assert!(!fires(config, "{ changes: { area: { to: x } } }", "x", "x").0, "the field did not change");
    }
}

fn warnings(tf: &TestFixtures) -> Vec<String> {
    let result = AutomationService::validate_scope(&tf.tasks_root, None).unwrap().unwrap();
    assert!(!result.has_errors(), "{result}");
    result.warnings.iter().map(ToString::to_string).filter(|warning| warning.contains("never matches")).collect()
}

#[test]
fn a_field_changes_cant_match_gets_a_warning() {
    let unmatched = "sprint Sprints release releases depends_on blocks related children fixes parent duplicate_of \
                     created modified status_changed project id comments";
    for config in [AREA, ANY] {
        for field in unmatched.split_whitespace() {
            let found = warnings(&workspace(config, &format!("{{ not: {{ changes: {{ {field}: {{}} }} }} }}")));
            assert!(found.len() == 1 && found[0].contains(&format!("Rule 'R': changes: can't match '{field}'")), "{field}: {found:?}");
        }
        let matched = "status assignee reporter priority type task_type title description due_date effort tags labels Status \
                       area AREA field:Area finding";
        for field in matched.split_whitespace() {
            let found = warnings(&workspace(config, &format!("{{ changes: {{ '{field}': {{}} }} }}")));
            assert!(found.is_empty(), "{field}: {found:?}");
        }
        let found = warnings(&workspace(config, "{ changes: { due: {} } }"));
        assert!(found.len() == 1 && found[0].contains("did you mean 'due_date'?"), "{found:?}");
    }
    // A custom field of that name is matched.
    assert!(warnings(&workspace("custom_fields: [sprint]\n", "{ changes: { sprint: {} } }")).is_empty());
    let tf = workspace(ANY, "{ changes: { parent: { to: x } } }");
    lotar_in(tf.get_temp_path()).stdout_ok(&["add", "one", "-p", "ABC", "--field", "parent=x"]);
    assert!(warnings(&tf).is_empty());
}

#[test]
fn validate_and_verify_print_the_warning() {
    let tf = workspace(AREA, "{ changes: { sprint: { to: '3' } } }");
    for args in [&["config", "validate"][..], &["verify"][..]] {
        let output = lotar_in(tf.get_temp_path()).args(args).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success() && text.contains("changes: can't match 'sprint'"), "{args:?}: {text}");
    }
}
