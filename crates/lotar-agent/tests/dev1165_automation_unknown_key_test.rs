//! DEV-1165: a rule with a key lotar doesn't know is skipped at runtime, but
//! the rule editor's file (`inspect`'s `scope_yaml`) is read strictly, so a
//! save can't drop that rule from the file.

use lotar_agent::services::automation_service::AutomationService;
use lotar_agent::utils::paths;

const FILE: &str = "automation:\n  rules:\n    - name: Described\n      description: extra\n      on:\n        created:\n          add: { tags: [described] }\n    - name: Tag new\n      on:\n        created:\n          add: { tags: [auto] }\n";

fn workspace() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(paths::global_config_path(&tasks_dir), "default.project: TEST\nissue.states: [Todo, Done]\n").unwrap();
    (tmp, tasks_dir)
}

#[test]
fn inspect_refuses_a_file_with_a_skipped_rule_instead_of_leaving_it_out() {
    let (_tmp, tasks_dir) = workspace();
    std::fs::write(paths::global_automation_path(&tasks_dir), FILE).unwrap();

    let error = AutomationService::inspect(&tasks_dir, None).expect_err("the editor must not get the file without rule 1").to_string();
    assert!(error.contains("description"), "names the unknown key: {error}");
    assert!(error.contains("lotar config validate"), "points to validate: {error}");
}

#[test]
fn inspect_refuses_a_project_file_with_a_skipped_rule() {
    let (_tmp, tasks_dir) = workspace();
    let path = paths::project_automation_path(&tasks_dir, "TEST");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, FILE).unwrap();

    let error = AutomationService::inspect(&tasks_dir, Some("TEST")).expect_err("the editor must not get the file without rule 1").to_string();
    assert!(error.contains("description"), "names the unknown key: {error}");
}

#[test]
fn the_rules_that_run_skip_only_the_bad_rule() {
    let (_tmp, tasks_dir) = workspace();
    std::fs::write(paths::global_automation_path(&tasks_dir), FILE).unwrap();

    let file = AutomationService::effective_rules(&tasks_dir, None).expect("the good rule loads");
    let names: Vec<_> = file.automation.rules().iter().map(|rule| rule.name.clone().unwrap_or_default()).collect();
    assert_eq!(names, vec!["Tag new".to_string()]);
}
