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

/// DEV-1586: `from`/`to` were the one condition map that let a misspelled key pass.
#[test]
fn a_misspelled_key_under_changes_is_named() {
    let content = "automation:\n  - when: { changes: { status: { form: Todo } } }\n    on: { updated: { note: hi } }\n";
    let (file, skipped) = lotar_agent::automation::persistence::parse_lenient(content).unwrap();
    assert!(file.automation.rules().is_empty());
    assert!(skipped[0].contains("unknown field `form`"), "{skipped:?}");
}

/// A misspelled event, and one misspelled key per action type (DEV-1586): the `on:` map and the key it must name.
const MISSPELLED: [(&str, &str); 14] = [
    ("{ creatd: { add: { tags: [a] } } }", "creatd"),
    ("{ created: { comments: hi } }", "comments"),
    ("{ created: { add_tag: auto } }", "add_tag"),
    ("{ created: { add: { tag: a } } }", "tag"),
    ("{ created: { remove: { tag: a } } }", "tag"),
    ("{ created: { set: { statuss: Done } } }", "statuss"),
    ("{ created: { agent: { efort: high } } }", "efort"),
    ("{ created: { tell_agent: { message: hi, agnt: x } } }", "agnt"),
    ("{ created: { run: { command: 'true', arg: [a] } } }", "arg"),
    ("{ created: { comment: { text: hi, txt: x } } }", "txt"),
    ("{ start: { add: { tag: a } } }", "tag"),
    ("{ job_failed: { set: { statuss: Done } } }", "statuss"),
    ("{ updating: { refus: no } }", "refus"),
    ("{ manual: { archived: true } }", "archived"),
];

fn with_bad_rule(on: &str) -> String {
    format!("automation:\n  rules:\n    - name: Typo\n      on: {on}\n    - name: Tag new\n      on: {{ created: {{ add: {{ tags: [auto] }} }} }}\n")
}

#[test]
fn a_misspelled_event_or_action_key_skips_only_its_rule() {
    for (on, key) in MISSPELLED {
        let (_tmp, tasks_dir) = workspace();
        let content = with_bad_rule(on);
        std::fs::write(paths::global_automation_path(&tasks_dir), &content).unwrap();

        let (file, skipped) = lotar_agent::automation::persistence::parse_lenient(&content).unwrap();
        let names: Vec<_> = file.automation.rules().iter().map(|rule| rule.name.clone().unwrap_or_default()).collect();
        assert_eq!(names, ["Tag new"], "{on}");
        assert_eq!(skipped.len(), 1, "{on}: {skipped:?}");
        assert!(skipped[0].starts_with("rule 1 'Typo' is skipped, the other rules run"), "{on}: {skipped:?}");
        assert!(skipped[0].contains(&format!("unknown field `{key}`")), "{on}: {skipped:?}");

        let error = AutomationService::validate_scope(&tasks_dir, None).expect_err(on).to_string();
        assert!(error.contains("rules[0]") && error.contains(&format!("unknown field `{key}`")), "{on}: {error}");
    }
}

#[test]
fn saving_refuses_a_misspelled_event_or_action_key() {
    for (on, key) in MISSPELLED {
        let (_tmp, tasks_dir) = workspace();
        let error = AutomationService::set(&tasks_dir, None, &with_bad_rule(on)).map(|outcome| outcome.updated).expect_err(on).to_string();
        assert!(error.contains(&format!("unknown field `{key}`")), "{on}: {error}");
        assert!(!paths::global_automation_path(&tasks_dir).exists(), "{on}: nothing is written");
    }
}

#[test]
fn every_documented_event_action_key_and_alias_loads() {
    let events = [
        "start",
        "match",
        "created",
        "updated",
        "assigned",
        "commented",
        "sprint_changed",
        "release_changed",
        "archived",
        "unarchived",
        "deleted",
        "restored",
        "moved",
        "sprint_started",
        "sprint_closed",
        "released",
        "job_started",
        "job_start",
        "job_completed",
        "complete",
        "job_success",
        "success",
        "job_failed",
        "error",
        "job_failure",
        "failure",
        "job_cancelled",
        "cancel",
        "job_cancel",
        "job_paused",
        "pause",
        "job_pause",
        "manual",
        "unblocked",
        "plan_drift",
        "queue_stall",
        "queue_moving",
        "agent_anomaly",
        "updating",
    ];
    let actions = [
        "set: { status: Done, assignee: a, reporter: a, priority: High, type: Bug, due_date: today, effort: 1h, title: t, description: d, tags: [a], custom_fields: { x: 1 } }",
        "set: { labels: a }",
        "set: { label: a }",
        "add: { tags: a, sprint: '@active', release: '@next', depends_on: X-1, blocks: X-2, related: X-3 }",
        "add: { label: a, blocked_by: X-1, references: X-2 }",
        "remove: { labels: [a] }",
        "run: echo hi",
        "run: { command: echo, args: [a], env: { A: b }, cwd: sub, ignore_failure: true, wait: false, timeout: 30s }",
        "comment: hi",
        "comment: { text: Pick, question: { options: [{ key: a, label: A, set: { status: Done } }], recommended: a, multiple: true, other: false } }",
        "note: hi",
        "agent: { model: m, effort: high, provider: p, session: fresh, prompt: p, thread_name: t }",
        "tell_agent: { message: hi, agent: fix }",
        "archive: true",
        "queue: first",
        "queue: machine",
        "refuse: no",
    ];
    for on in events.iter().map(|event| format!("{{ {event}: {{ note: hi }} }}")).chain(actions.iter().map(|action| format!("{{ created: {{ {action} }} }}"))) {
        let content = format!("automation:\n  - on: {on}\n");
        let (file, skipped) = lotar_agent::automation::persistence::parse_lenient(&content).unwrap();
        assert!(skipped.is_empty(), "{on}: {skipped:?}");
        assert_eq!(file.automation.rules()[0].on.actions().count(), 1, "{on}");
    }
}
