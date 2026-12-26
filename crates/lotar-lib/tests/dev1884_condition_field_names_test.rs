//! DEV-1884: a condition name that is neither a condition field nor a
//! declared custom field passed every check; under `not:` the rule then acted
//! on the tickets it should skip.
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::routes;
use lotar::services::automation_service::AutomationService;
use std::collections::HashMap;
use std::path::Path;

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};
use common::env_mutex::EnvVarGuard;

const TYPOS: &str = "automation:
  rules:
    - name: skip held
      when: { priority: High, not: { current: { tag: hold } } }
      on: { updated: { set: { assignee: bob } } }
    - when: { asignee: bob }
      on: { updated: { add: { tags: [never] } } }
";

fn workspace(config: &str, rules: &str) -> TestFixtures {
    let tf = TestFixtures::new();
    std::fs::write(tf.tasks_root.join("config.yml"), format!("default_project: ABC\n{config}")).unwrap();
    std::fs::write(tf.tasks_root.join("automation.yml"), rules).unwrap();
    tf
}

/// The name warnings for one rule with this `when:`.
fn warnings_in(tasks_dir: &Path, project: Option<&str>) -> Vec<String> {
    let result = AutomationService::validate_scope(tasks_dir, project).unwrap().unwrap();
    assert!(!result.has_errors(), "{result}");
    result.warnings.iter().map(ToString::to_string).filter(|warning| warning.contains("custom field") || warning.contains("condition field")).collect()
}

fn rule(when: &str) -> String {
    format!("automation:\n  rules:\n    - name: R\n      when: {when}\n      on: {{ updated: {{ comment: x }} }}\n")
}

fn warnings(config: &str, when: &str) -> Vec<String> {
    let tf = workspace(config, &rule(when));
    warnings_in(&tf.tasks_root, None)
}

const AREA: &str = "custom_fields: [area]\n";

#[test]
fn validate_and_verify_name_the_rule_the_field_and_the_closest() {
    let tf = workspace(AREA, TYPOS);
    let dir = tf.get_temp_path();
    lotar_in(dir).stdout_ok(&["add", "one", "-p", "ABC", "--tag", "hold"]);
    for args in [&["config", "validate"][..], &["verify"][..]] {
        let output = lotar_in(dir).args(args).output().unwrap();
        assert!(output.status.success(), "a warning doesn't fail {args:?}");
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        for expected in ["Rule 'skip held'", "'tag'", "did you mean 'tags'?", "Rule 'Rule 2'", "'asignee'", "did you mean 'assignee'?"] {
            assert!(text.contains(expected), "{args:?} lacks {expected}: {text}");
        }
    }
    // The rules keep running.
    lotar_in(dir).stdout_ok(&["priority", "ABC-1", "High"]);
    assert!(lotar_in(dir).stdout_ok(&["show", "ABC-1"]).contains("bob"));
}

#[test]
fn saving_over_rest_answers_with_the_warnings() {
    let tf = workspace(AREA, "automation: []\n");
    let _dir = EnvVarGuard::set("LOTAR_TASKS_DIR", tf.tasks_root.to_string_lossy().as_ref());
    let mut api = ApiServer::new();
    routes::initialize(&mut api);
    let response = api.handle_request(&HttpRequest {
        method: "POST".into(),
        path: "/api/automation/set".into(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: serde_json::to_vec(&serde_json::json!({ "yaml": TYPOS })).unwrap(),
    });
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(response.status, 200, "{body}");
    let warnings = body["data"]["warnings"].to_string();
    assert!(body["data"]["updated"].as_bool().unwrap() && warnings.contains("did you mean 'tags'?"), "{body}");
}

#[test]
fn every_place_a_name_can_stand_is_checked() {
    for when in [
        "{ prioritty: High }",
        "{ all: [{ prioritty: High }] }",
        "{ any: [{ prioritty: High }] }",
        "{ not: { prioritty: High } }",
        "{ current: { prioritty: High } }",
        "{ changes: { prioritty: { to: High } } }",
        "{ not: { any: [{ current: { all: [{ prioritty: High }] } }] } }",
    ] {
        let found = warnings(AREA, when);
        assert!(found.len() == 1 && found[0].contains("'prioritty'") && found[0].contains("did you mean 'priority'?"), "{when}: {found:?}");
    }
    for (when, expected) in [
        ("{ custom_fields: { aera: x } }", "did you mean 'area'?"),
        ("{ 'field:aera': x }", "did you mean 'area'?"),
        ("{ custom_fields: { tags: x } }", "outside custom_fields"),
        ("{ due: x }", "did you mean 'due_date'?"),
        ("{ project: ABC }", "'project'"),
        ("{ zzz: x }", "'zzz'"),
    ] {
        let found = warnings(AREA, when);
        assert!(found.len() == 1 && found[0].contains(expected), "{when}: {found:?}");
    }
    assert!(!warnings(AREA, "{ zzz: x }")[0].contains("did you mean"), "nothing is close");
    // Said once a rule, however often the name stands there.
    assert_eq!(warnings(AREA, "{ all: [{ zzz: x }, { zzz: y }, { current: { zzz: y } }] }").len(), 1);
}

#[test]
fn known_names_get_no_warning() {
    let fields = "status assignee reporter priority type task_type title description due_date effort tags labels sprint sprints release releases \
                  depends_on blocks related children fixes parent duplicate_of area AREA field:Area finding finding_seen finding_bundle Status TAGS";
    for config in [AREA, ""] {
        for field in fields.split_whitespace() {
            for when in [format!("{{ '{field}': {{ exists: true }} }}"), format!("{{ changes: {{ '{field}': {{ to: {{ exists: true }} }} }} }}")] {
                assert!(warnings(config, &when).is_empty(), "{when}: {:?}", warnings(config, &when));
            }
        }
        for field in ["created", "modified", "status_changed"] {
            assert!(warnings(config, &format!("{{ {field}: {{ older_than: 3d }} }}")).is_empty(), "{field}");
        }
        assert!(warnings(config, "{ custom_fields: { Area: x, finding: y } }").is_empty());
        let groups = "{ comment: { author: '@user' }, job: { error: x }, questions: { open: 0 }, work: { landed: true } }";
        assert!(warnings(config, groups).is_empty());
    }
}

#[test]
fn a_global_rule_may_name_a_field_one_project_declares() {
    let tf = workspace(AREA, &rule("{ Rollback: x, custom_fields: { area: y }, not: { rolback: x } }"));
    for (project, config) in [("ABC", "custom_fields: [other]\n"), ("OPS", "custom_fields: [rollback]\n")] {
        std::fs::create_dir_all(tf.tasks_root.join(project)).unwrap();
        std::fs::write(tf.tasks_root.join(project).join("config.yml"), config).unwrap();
    }
    let found = warnings_in(&tf.tasks_root, None);
    assert!(found.len() == 1 && found[0].contains("did you mean 'rollback'?"), "{found:?}");

    // A project's own rules know its own fields only.
    std::fs::write(tf.tasks_root.join("ABC/automation.yml"), rule("{ rollback: x }")).unwrap();
    assert_eq!(warnings_in(&tf.tasks_root, Some("ABC")).len(), 1);
    std::fs::write(tf.tasks_root.join("OPS/automation.yml"), rule("{ rollback: x }")).unwrap();
    assert!(warnings_in(&tf.tasks_root, Some("OPS")).is_empty());
}

#[test]
fn a_hub_that_cant_ask_its_folders_warns_only_about_near_misses() {
    let config = format!("{AREA}server:\n  serve: [app]\nrepos:\n  app: ../app\n");
    assert!(warnings(&config, "{ rollback: x }").is_empty(), "the other folder may declare it");
    assert_eq!(warnings(&config, "{ prioritty: x }").len(), 1);
}

#[test]
fn with_any_field_allowed_only_an_unused_near_miss_warns() {
    let tf = workspace("", &rule("{ statsu: x, rollback: y, custom_fields: { asignee: z } }"));
    let dir = tf.get_temp_path();
    let found = warnings_in(&tf.tasks_root, None);
    assert!(found.len() == 2 && found.iter().all(|warning| !warning.contains("rollback")), "{found:?}");
    // A ticket that has the field, also an archived one, shows it is meant.
    lotar_in(dir).stdout_ok(&["add", "one", "-p", "ABC", "--field", "Statsu=1"]);
    lotar_in(dir).stdout_ok(&["status", "ABC-1", "Done"]);
    lotar_in(dir).stdout_ok(&["task", "archive", "ABC-1"]);
    let found = warnings_in(&tf.tasks_root, None);
    assert!(found.len() == 1 && found[0].contains("'asignee'"), "{found:?}");
}
