//! DEV-2533: `config validate` warned about a type only some projects list,
//! once per condition and without naming the rule.
use lotar::services::automation_service::AutomationService;

use crate::common;
use common::TestFixtures;
use common::cli::lotar_in;

/// A workspace whose project STD lists its own type, status and priority.
fn workspace(rules: &str) -> TestFixtures {
    let tf = TestFixtures::new();
    let write = |path: &str, text: &str| {
        let path = tf.tasks_root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("config.yml", "default_project: ABC\nissue:\n  types: [Feature, Bug]\n  states: [Todo, Done]\n  priorities: [Low, High]\n");
    write("ABC/config.yml", "project: { name: Abc }\n");
    write("STD/config.yml", "issue:\n  types: [Research]\n  states: [Todo, Parked, Done]\n  priorities: [Low, Urgent]\n");
    write("automation.yml", rules);
    tf
}

fn rule(name: &str, when: &str, set: &str) -> String {
    format!("    - name: {name}\n      when: {when}\n      on: {{ updated: {{ set: {set} }} }}\n")
}

fn rules(rules: &[String]) -> String {
    format!("automation:\n  rules:\n{}", rules.concat())
}

fn warnings(tf: &TestFixtures, project: Option<&str>) -> Vec<String> {
    let result = AutomationService::validate_scope(&tf.tasks_root, project).unwrap().unwrap();
    assert!(!result.has_errors(), "{result}");
    result.warnings.into_iter().map(|warning| warning.message).collect()
}

#[test]
fn a_value_one_project_lists_gives_no_global_warning() {
    let yaml = rules(&[
        rule("a", "{ type: Research, status: parked, changes: { priority: { to: Urgent } } }", "{ status: Parked, priority: Urgent, type: Research }"),
        rule("b", "{ not: { type: { in: [Bug, Research] } } }", "{ status: Done }"),
    ]);
    let tf = workspace(&yaml);
    assert_eq!(warnings(&tf, None), Vec::<String>::new());

    // A project's own rules are checked against that project only.
    std::fs::write(tf.tasks_root.join("ABC/automation.yml"), rules(&[rule("own", "{ type: Research }", "{ status: Parked }")])).unwrap();
    assert_eq!(
        warnings(&tf, Some("ABC")),
        ["Rule 'own' (updated): Automation action sets unknown status 'Parked'.", "Rule 'own': Automation condition references unknown type 'Research'."]
    );
}

#[test]
fn a_value_no_project_lists_names_its_rules_on_one_line() {
    let typo = |name: &str| rule(name, "{ any: [{ type: Reserch }, { not: { type: Reserch } }] }", "{ status: Done }");
    let mut all = vec![typo("a")];
    assert_eq!(warnings(&workspace(&rules(&all)), None), ["Rule 'a': Automation condition references unknown type 'Reserch'."]);
    all.extend([typo("b"), typo("c")]);
    assert_eq!(warnings(&workspace(&rules(&all)), None), ["Rules 'a', 'b', 'c': Automation condition references unknown type 'Reserch'."]);
    all.extend([typo("d"), typo("e"), rule("f", "{ status: Prked }", "{ status: Done }")]);
    let tf = workspace(&rules(&all));
    let expected = [
        "Rules 'a', 'b', 'c' and 2 more: Automation condition references unknown type 'Reserch'.",
        "Rule 'f': Automation condition references unknown status 'Prked'.",
    ];
    assert_eq!(warnings(&tf, None), expected);

    let output = lotar_in(tf.get_temp_path()).args(["config", "validate"]).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success() && expected.iter().all(|line| text.contains(line)), "{text}");
    let output = lotar_in(tf.get_temp_path()).args(["config", "validate", "--errors-only"]).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success() && !text.contains("Reserch"), "{text}");
}

#[test]
fn a_condition_error_names_its_rule_and_refuses_the_save() {
    let tf = workspace("automation: []\n");
    let yaml = rules(&[rule("broken", "{ title: { matches: '(x' } }", "{ status: Done }")]);
    let error = AutomationService::set(&tf.tasks_root, None, &yaml).err().expect("an invalid pattern refuses the save").to_string();
    assert!(error.contains("Rule 'broken': Automation condition on 'title' has an invalid pattern '(x'"), "{error}");
}

#[test]
fn an_unreadable_project_config_lists_nothing() {
    let tf = workspace(&rules(&[rule("a", "{ type: Research }", "{ status: Done }"), rule("b", "{ type: Spike }", "{ status: Done }")]));
    std::fs::create_dir_all(tf.tasks_root.join("NEW")).unwrap();
    std::fs::write(tf.tasks_root.join("NEW/config.yml"), "issue:\n  types: [Spike]\n").unwrap();
    std::fs::write(tf.tasks_root.join("STD/config.yml"), "issue: [unclosed\n").unwrap();
    assert_eq!(warnings(&tf, None), ["Rule 'a': Automation condition references unknown type 'Research'."]);
}
