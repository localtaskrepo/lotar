//! DEV-2534: conditions and tag actions ignore the letter case of every
//! letter, not only A to Z, and keep accents, in a real update and in
//! `lotar automation simulate`.

use lotar_agent::api_types::TaskUpdate;
use lotar_agent::services::automation_service::{AutomationEvent, AutomationService};
use lotar_agent::services::task_service::TaskService;
use lotar_agent::storage::manager::Storage;

use crate::common;
use common::env_mutex::EnvVarGuard;

/// The ticket's tags and number of comments after an update that sets what
/// the conditions test, and whether simulate matches the ticket then.
fn run(when: &str, action: &str) -> (Vec<String>, usize, bool) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("SC")).unwrap();
    std::fs::write(
        tasks.join("config.yml"),
        "default:\n  project: SC\nissue:\n  states: [Todo, Done]\n  types: [Feature, Bug]\ncustom:\n  fields: [Größe]\nagents:\n  Örs: codex\n",
    )
    .unwrap();
    std::fs::write(tasks.join("SC/1.yml"), "title: One\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2026-07-01T00:00:00Z\n").unwrap();
    std::fs::write(
        tasks.join("automation.yml"),
        format!("automation:\n  rules:\n    - name: Rule\n      when: {when}\n      on:\n        updated:\n          {action}\n"),
    )
    .unwrap();
    let _env = [EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"), EnvVarGuard::clear("LOTAR_PROJECT")];
    let mut storage = Storage::new(&tasks);
    let update = TaskUpdate {
        title: Some("Überschrift ΟΔΟΣΑ".into()),
        reporter: Some("Änne".into()),
        assignee: Some("Änne".into()),
        tags: Some(vec!["Übung".into(), "plain".into()]),
        custom_fields: Some([("Größe".to_string(), serde_yaml_ng::Value::String("Äußerst".into()))].into_iter().collect()),
        ..TaskUpdate::default()
    };
    TaskService::update(&mut storage, "SC-1", update).unwrap();
    let task = TaskService::get(&storage, "SC-1", None).unwrap();
    let simulated = AutomationService::simulate(&tasks, "SC-1", AutomationEvent::Updated).unwrap();
    (task.tags, task.comments.len(), simulated.matched)
}

#[track_caller]
fn check(when: &str, matches: bool) {
    let (_, comments, simulated) = run(when, "comment: fired");
    assert_eq!((comments, simulated), (usize::from(matches), matches), "{when}");
}

#[test]
fn conditions_ignore_the_case_of_every_letter() {
    for when in [
        "{ tags: { any: [PLAIN] } }",
        "{ tags: { any: [übung] } }",
        "{ tags: { all: [ÜBUNG, plain] } }",
        "{ tags: { contains: übung } }",
        "{ tags: { equals: übung } }",
        "{ tags: { in: [übung] } }",
        "{ tags: { starts_with: üb } }",
        "{ title: { contains: ÜBERSCHRIFT } }",
        "{ title: { any: [überschrift] } }",
        "{ title: { starts_with: über } }",
        "{ title: { contains: ΟΔΟΣ } }",
        "{ title: { contains: οδος } }",
        "{ reporter: änne }",
        "{ reporter: { in: [änne] } }",
        "{ assignee: änne }",
        "{ assignee: { equals: änne } }",
        "{ changes: { assignee: { to: änne } } }",
        "{ custom_fields: { GRÖßE: äußerst } }",
        "{ 'field:GRÖßE': äußerst }",
        "{ GRÖßE: äußerst }",
    ] {
        check(when, true);
    }
}

#[test]
fn none_skips_a_tag_in_another_case() {
    check("{ tags: { none: [übung] } }", false);
    check("{ tags: { none: [ubung] } }", true);
}

#[test]
fn accents_count_and_a_regular_expression_keeps_its_case() {
    for when in
        ["{ reporter: anne }", "{ assignee: anne }", "{ tags: { any: [ubung] } }", "{ title: { starts_with: uber } }", "{ title: { matches: '^überschrift' } }"]
    {
        check(when, false);
    }
    check("{ title: { matches: '^Überschrift' } }", true);
}

#[test]
fn tag_actions_ignore_the_case_of_every_letter() {
    let tags = |action: &str| run("{ tags: { any: [plain] } }", action).0;
    assert_eq!(tags("add: { tags: [übung] }"), ["Übung", "plain"]);
    assert_eq!(tags("remove: { tags: [übung] }"), ["plain"]);
    assert_eq!(tags("add: { tags: [ubung] }"), ["Übung", "plain", "ubung"]);
}
