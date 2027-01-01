//! DEV-2382: a `${{...}}` name no event provides passed every check and became
//! empty text; in `set: { description: ... }` it deleted the description.
use lotar::api_server::{ApiServer, HttpRequest};
use lotar::routes;
use lotar::services::automation_service::AutomationService;
use std::collections::HashMap;
use std::path::Path;

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};
use common::env_mutex::EnvVarGuard;

const AREA: &str = "custom_fields: [area]\n";
const TYPOS: &str = "automation:
  rules:
    - name: notify
      when: { priority: High }
      on: { updated: { set: { description: 'Was ${{ticket.titel}}' } } }
    - on: { created: { comment: 'By ${{ticket.reporter}} ${{zzz.yyy}}' } }
";

fn workspace(config: &str, rules: &str) -> TestFixtures {
    let tf = TestFixtures::new();
    std::fs::write(tf.tasks_root.join("config.yml"), format!("default_project: ABC\n{config}")).unwrap();
    std::fs::write(tf.tasks_root.join("automation.yml"), rules).unwrap();
    tf
}

/// The variable warnings of a scope whose file has no errors.
fn warnings_in(tasks_dir: &Path, project: Option<&str>) -> Vec<String> {
    let result = AutomationService::validate_scope(tasks_dir, project).unwrap().unwrap();
    assert!(!result.has_errors(), "{result}");
    result.warnings.iter().map(ToString::to_string).filter(|warning| warning.contains("becomes empty text")).collect()
}

fn rule(event: &str, action: &str) -> String {
    format!("automation:\n  rules:\n    - name: R\n      on: {{ {event}: {action} }}\n")
}

fn warnings(event: &str, action: &str) -> Vec<String> {
    let tf = workspace(AREA, &rule(event, action));
    warnings_in(&tf.tasks_root, None)
}

/// The warnings for a comment with the variable `name`.
fn named(config: &str, name: &str) -> Vec<String> {
    let tf = workspace(config, &rule("updated", &format!("{{ comment: 'x ${{{{{name}}}}}' }}")));
    warnings_in(&tf.tasks_root, None)
}

#[test]
fn validate_and_verify_name_the_rule_the_event_the_name_and_the_closest() {
    let tf = workspace(AREA, TYPOS);
    let dir = tf.get_temp_path();
    lotar_in(dir).stdout_ok(&["add", "one", "-p", "ABC", "--description", "keep"]);
    for args in [&["config", "validate"][..], &["verify"][..]] {
        let output = lotar_in(dir).args(args).output().unwrap();
        assert!(output.status.success(), "a warning doesn't fail {args:?}");
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        for expected in ["Rule 'notify' (updated): '${{ticket.titel}}'", "did you mean '${{ticket.title}}'?", "Rule 'Rule 2' (created): '${{zzz.yyy}}'"] {
            assert!(text.contains(expected), "{args:?} lacks {expected}: {text}");
        }
        assert!(!text.contains("ticket.reporter"), "{text}");
    }
    // The rules run as before, the name as empty text.
    lotar_in(dir).stdout_ok(&["priority", "ABC-1", "High"]);
    let shown: serde_json::Value = serde_json::from_str(&lotar_in(dir).stdout_ok(&["show", "ABC-1", "--format", "json"])).unwrap();
    let shown = shown.to_string();
    assert!(shown.contains("Was") && !shown.contains("keep") && !shown.contains("titel"), "{shown}");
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
    assert!(body["data"]["updated"].as_bool().unwrap() && warnings.contains("did you mean '${{ticket.title}}'?"), "{body}");
}

#[test]
fn every_action_value_that_takes_variables_is_checked() {
    let bad = "${{ticket.titel}}";
    for (event, action) in [
        ("updated", format!("{{ comment: '{bad}' }}")),
        ("updated", format!("{{ comment: {{ text: '{bad}', question: {{ options: [{{ key: a, label: A }}] }} }} }}")),
        ("updated", format!("{{ comment: {{ text: 'Q?', question: {{ options: [{{ key: a, label: '{bad}' }}] }} }} }}")),
        ("updated", format!("{{ set: {{ assignee: '@fix' }}, note: '{bad}' }}")),
        ("updated", format!("{{ run: 'echo {bad}' }}")),
        ("updated", format!("{{ run: {{ command: '{bad}' }} }}")),
        ("updated", format!("{{ run: {{ command: x, args: ['{bad}'] }} }}")),
        ("updated", format!("{{ run: {{ command: x, env: {{ A: '{bad}' }} }} }}")),
        ("updated", format!("{{ run: {{ command: x, cwd: '{bad}' }} }}")),
        ("updating", format!("{{ refuse: '{bad}' }}")),
        ("updated", format!("{{ tell_agent: {{ message: '{bad}' }} }}")),
    ] {
        let found = warnings(event, &action);
        assert!(found.len() == 1 && found[0].contains(&format!("({event}): '{bad}'")), "{action}: {found:?}");
    }
    for key in ["status", "priority", "type", "title", "description", "due_date", "effort", "assignee", "reporter"] {
        assert_eq!(warnings("updated", &format!("{{ set: {{ {key}: '{bad}' }} }}")).len(), 1, "set.{key}");
    }
    for set in [
        format!("tags: ['a-{bad}']"),
        format!("labels: '{bad}'"),
        format!("custom_fields: {{ area: '{bad}' }}"),
        format!("custom_fields: {{ area: [x, '{bad}'] }}"),
    ] {
        assert_eq!(warnings("updated", &format!("{{ set: {{ {set} }} }}")).len(), 1, "set.{set}");
    }
    for side in ["add", "remove"] {
        for key in ["tags", "labels", "sprint", "release", "depends_on", "blocks", "related"] {
            assert_eq!(warnings("updated", &format!("{{ {side}: {{ {key}: '{bad}' }} }}")).len(), 1, "{side}.{key}");
        }
    }
    for key in ["model", "effort", "provider", "prompt", "thread_name"] {
        let action = format!("{{ set: {{ assignee: '@fix' }}, agent: {{ {key}: '{bad}' }} }}");
        assert_eq!(warnings("updated", &action).len(), 1, "agent.{key}");
    }
    // Said once an event, however often the name stands there; an escaped one is shell text.
    assert_eq!(warnings("updated", &format!("{{ comment: '{bad} {bad}', run: 'echo {bad}' }}")).len(), 1);
    assert!(warnings("updated", r"{ run: 'echo \${{x.y}}' }").is_empty());
}

#[test]
fn an_unknown_name_gets_the_closest_valid_one() {
    for (name, closest) in [
        ("tiket.title", "ticket.title"),
        ("title", "ticket.title"),
        ("ticket.due", "ticket.due_date"),
        ("ticket.parent", "ticket.relationships.parent"),
        ("ticket.area", "ticket.field:area"),
        ("previous.statsu", "previous.status"),
        ("coment.text", "comment.text"),
        ("stall.minuts", "stall.minutes"),
        ("ticket.comments", "ticket.comments[*]"),
        ("ticket.coments[-1].text", "ticket.comments[-1].text"),
        ("ticket.comments[-1].txt", "ticket.comments[-1].text"),
        ("ticket.comments[last].text", "ticket.comments[*].text"),
        ("ticket.title[0]", "ticket.title"),
        ("ticket.field:aera", "ticket.field:area"),
        ("tiket.field:area", "ticket.field:area"),
    ] {
        let found = named(AREA, name);
        assert!(found.len() == 1 && found[0].contains(&format!("did you mean '${{{{{closest}}}}}'?")), "{name}: {found:?}");
    }
    for name in ["job.error", "ticket.xy", "ticket.project", "lotar.bin", "ticket.comments[0].zzz", "ticket.field:zzz"] {
        let found = named(AREA, name);
        assert!(found.len() == 1 && !found[0].contains("did you mean"), "{name}: {found:?}");
    }
}

/// Every variable in the tables of the help page, with each selector.
#[test]
fn documented_variables_get_no_warning() {
    let help = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/help/automation.md")).unwrap();
    let section = help.split("\n### Template variables\n").nth(1).unwrap().split("\n### ").next().unwrap();
    let mut names: Vec<String> = Vec::new();
    // Outside parentheses, which explain a name.
    let quoted = |cell: &str| -> Vec<String> {
        let mut depth = 0;
        let outside: String = cell
            .chars()
            .filter(|letter| {
                depth += i32::from(*letter == '(');
                let keep = depth == 0;
                depth -= i32::from(*letter == ')');
                keep
            })
            .collect();
        outside.split('`').skip(1).step_by(2).map(str::to_string).collect()
    };
    for row in section.lines().filter(|line| line.starts_with("| `")) {
        let cells: Vec<&str> = row.trim_matches('|').split(" | ").collect();
        let (first, second) = (quoted(cells[0]), quoted(cells[1]));
        if let Some(prefix) = first[0].strip_suffix(".*") {
            // The events that have them follow the names.
            let listed = cells[1].split(", on `").next().unwrap();
            names.extend(quoted(listed).iter().filter(|name| !name.contains('*')).map(|name| format!("{prefix}.{}", name.replace("<name>", "Area"))));
            continue;
        }
        let relationships = |name: &String| name.strip_prefix('.').map_or_else(|| name.clone(), |rest| format!("ticket.relationships.{rest}"));
        for list in first.iter().map(relationships) {
            names.extend(["*", "0", "-1"].map(|selector| format!("{list}[{selector}]")));
            names.extend(second.iter().map(|field| format!("{list}[*].{field}")));
        }
    }
    for expected in ["ticket.open_questions", "comment.choice", "comment.note", "comment.review", "comment.commit", "anomaly.text", "unblocked.ids"] {
        assert!(names.iter().any(|name| name == expected), "{expected} isn't documented: {names:?}");
    }
    names.extend(["ticket.relationships.parent", "previous.relationships.duplicate_of", "previous.tags[*]"].map(str::to_string));
    let ticket: Vec<String> = names.iter().filter_map(|name| name.strip_prefix("ticket.")).map(|name| format!("previous.{name}")).collect();
    names.extend(ticket);
    let text: String = names.iter().map(|name| format!("${{{{{name}}}}} ")).collect();
    let found = warnings("updated", &format!("{{ comment: \"{text}\" }}"));
    assert!(names.len() > 100 && found.is_empty(), "{} names: {found:?}", names.len());
}

#[test]
fn a_custom_field_warns_only_when_no_project_of_the_rule_can_have_it() {
    assert!(named(AREA, "ticket.field:AREA").is_empty());
    assert!(named(AREA, "previous.field:Area").is_empty());
    assert!(named("", "ticket.field:anything").is_empty(), "any custom field is allowed");

    let global = "{ comment: '${{ticket.field:Rollback}} ${{ticket.field:area}} ${{ticket.field:rolback}}' }";
    let tf = workspace(AREA, &rule("updated", global));
    for (project, config) in [("ABC", "custom_fields: [other]\n"), ("OPS", "custom_fields: [rollback]\n")] {
        std::fs::create_dir_all(tf.tasks_root.join(project)).unwrap();
        std::fs::write(tf.tasks_root.join(project).join("config.yml"), config).unwrap();
        std::fs::write(tf.tasks_root.join(project).join("automation.yml"), rule("updated", "{ comment: '${{ticket.field:rollback}}' }")).unwrap();
    }
    let found = warnings_in(&tf.tasks_root, None);
    assert!(found.len() == 1 && found[0].contains("did you mean '${{ticket.field:rollback}}'?"), "{found:?}");
    // A project's own rules know its own fields only.
    assert_eq!(warnings_in(&tf.tasks_root, Some("ABC")).len(), 1);
    assert!(warnings_in(&tf.tasks_root, Some("OPS")).is_empty());

    // One project that allows any field is enough for the global rule.
    std::fs::write(tf.tasks_root.join("ABC/config.yml"), "custom_fields: ['*']\n").unwrap();
    assert!(warnings_in(&tf.tasks_root, None).is_empty());
}

#[test]
fn a_notification_is_checked_and_simulated() {
    for notify in ["'${{ticket.titel}}'", "{ title: '${{ticket.titel}}', body: x }", "{ body: '${{ticket.titel}}' }"] {
        let found = warnings("updated", &format!("{{ notify: {notify} }}"));
        assert!(found.len() == 1 && found[0].contains("did you mean '${{ticket.title}}'?"), "{notify}: {found:?}");
    }
    let tf = workspace(AREA, &rule("updated", "{ notify: 'Now ${{ticket.status}}' }"));
    let dir = tf.get_temp_path();
    lotar_in(dir).stdout_ok(&["add", "Ship it", "-p", "ABC"]);
    let simulated = lotar_in(dir).stdout_ok(&["automation", "simulate", "--ticket", "ABC-1", "--event", "updated"]);
    assert!(simulated.contains("Notify the devices with notifications on: ABC-1: Ship it: Now Todo"), "{simulated}");
}
