//! DEV-1639: a time span too large to compute with is refused when rules are
//! validated or saved, and never panics in a rule file that already holds one.
//! Hours work for the moments in a task's past, as documented.

use lotar::api_server::{ApiServer, HttpRequest};
use lotar::utils::time;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::common;
use common::cli::{Run, silent_in};
use common::env_mutex::EnvVarGuard;

const HUGE: &str = "99999999999d";

struct Workspace {
    _tmp: tempfile::TempDir,
    tasks: PathBuf,
}

/// AM-1 was created, last changed and moved to its status 20 hours ago and is
/// due today.
fn workspace(rules: &str) -> Workspace {
    let tmp = tempfile::tempdir().unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(tasks.join("AM")).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: AM\nissue:\n  states: [Todo, Done]\n").unwrap();
    let at = jiff::Timestamp::now().checked_sub(jiff::SignedDuration::from_hours(20)).unwrap();
    let due = time::local_today();
    std::fs::write(
        tasks.join("AM/1.yml"),
        format!(
            "title: One\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: {at}\nmodified: {at}\ndue_date: {due}\nhistory:\n- at: {at}\n  actor: me\n  changes:\n  - field: status\n    old: Done\n    new: Todo\n"
        ),
    )
    .unwrap();
    std::fs::write(tasks.join("automation.yml"), rules).unwrap();
    Workspace { _tmp: tmp, tasks }
}

fn lotar(ws: &Workspace) -> assert_cmd::Command {
    let mut cmd = silent_in(ws.tasks.parent().unwrap());
    cmd.env("LOTAR_TASKS_DIR", &ws.tasks);
    cmd
}

fn rule(name: &str, when: &str, event: &str) -> String {
    format!("    - name: {name}\n      when: {{ {when} }}\n      on:\n        {event}:\n          add: {{ tags: [{name}] }}\n")
}

fn rules(rules: &[String]) -> String {
    format!("automation:\n  rules:\n{}", rules.concat())
}

fn save_over_rest(ws: &Workspace, yaml: &str) -> (u16, String) {
    let _env = [EnvVarGuard::set("LOTAR_TASKS_DIR", ws.tasks.to_str().unwrap()), EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1")];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let response = api.handle_request(&HttpRequest {
        method: "POST".into(),
        path: "/api/automation/set".into(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: serde_json::to_vec(&json!({ "yaml": yaml })).unwrap(),
    });
    let body: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
    (response.status, body.to_string())
}

#[test]
fn a_saved_rule_with_a_huge_span_never_matches_and_the_other_rules_run() {
    for (field, operator) in
        [("created", "older_than"), ("modified", "older_than"), ("status_changed", "within"), ("due_date", "within"), ("due_date", "older_than")]
    {
        for span in [HUGE, "-99999999999d", "9223372036854775807w"] {
            let ws = workspace(&rules(&[
                rule("huge", &format!("{field}: {{ {operator}: {span} }}"), "updated"),
                rule("other", "title: { exists: true }", "updated"),
            ]));
            // The second rule needs the title to change.
            let (ok, out) = lotar(&ws).text(&["edit", "AM-1", "--title", "Two", "--priority", "High"]);
            assert!(ok, "{field} {operator} {span}: {out}");
            let task = std::fs::read_to_string(ws.tasks.join("AM/1.yml")).unwrap();
            assert!(task.contains("priority: High"), "{field} {operator} {span}: {task}");
            assert!(!task.contains("- huge"), "{field} {operator} {span}: {task}");
            assert!(task.contains("- other"), "{field} {operator} {span}: {task}");
        }
    }
}

#[test]
fn a_huge_span_is_refused_when_validated_and_when_saved() {
    for (field, operator) in [("created", "older_than"), ("status_changed", "within"), ("due_date", "within"), ("due_date", "older_than")] {
        let yaml = rules(&[rule("huge", &format!("{field}: {{ {operator}: {HUGE} }}"), "updated")]);
        let expected = format!("condition on '{field}' has {operator} '{HUGE}', which is too large");

        let ws = workspace(&yaml);
        let (ok, out) = lotar(&ws).text(&["config", "validate"]);
        assert!(!ok, "{out}");
        assert!(out.contains(&expected), "{out}");

        let ws = workspace("automation:\n  rules: []\n");
        let (_, body) = save_over_rest(&ws, &yaml);
        assert!(body.contains(&expected), "{body}");
        assert_eq!(std::fs::read_to_string(ws.tasks.join("automation.yml")).unwrap(), "automation:\n  rules: []\n");
    }
}

#[test]
fn hours_work_for_past_moments() {
    let mut all = Vec::new();
    for field in ["created", "modified", "status_changed"] {
        all.push(rule(&format!("{field}-older-12h"), &format!("{field}: {{ older_than: 12h }}"), "manual"));
        all.push(rule(&format!("{field}-older-30h"), &format!("{field}: {{ older_than: 30h }}"), "manual"));
        all.push(rule(&format!("{field}-within-12h"), &format!("{field}: {{ within: 12h }}"), "manual"));
        all.push(rule(&format!("{field}-within-30h"), &format!("{field}: {{ within: 30 hours }}"), "manual"));
    }
    let ws = workspace(&rules(&all));
    let (ok, out) = lotar(&ws).text(&["config", "validate"]);
    assert!(ok, "{out}");
    let (ok, out) = lotar(&ws).text(&["automation", "run", "--dry-run"]);
    assert!(ok, "{out}");
    for field in ["created", "modified", "status_changed"] {
        assert!(out.contains(&format!("'{field}-older-12h'")), "{out}");
        assert!(out.contains(&format!("'{field}-within-30h'")), "{out}");
        assert!(!out.contains(&format!("'{field}-older-30h'")), "{out}");
        assert!(!out.contains(&format!("'{field}-within-12h'")), "{out}");
    }
}

#[test]
fn hours_are_refused_for_a_field_compared_by_day() {
    let yaml = rules(&[rule("hours", "due_date: { within: 12h }", "manual")]);
    let ws = workspace(&yaml);
    let (ok, out) = lotar(&ws).text(&["config", "validate"]);
    assert!(!ok, "{out}");
    assert!(out.contains("condition on 'due_date' has an unreadable within '12h'; it is compared by day, so use days or weeks, such as 7d or 2w"), "{out}");
    // A file that already holds it: the rule doesn't match.
    let (ok, out) = lotar(&ws).text(&["automation", "run", "--dry-run"]);
    assert!(ok, "{out}");
    assert!(!out.contains("'hours' on"), "{out}");
}

/// The filters compute with days too; any number of days reads as given.
#[test]
fn list_filters_with_a_huge_number_of_days_match_every_date() {
    let ws = workspace("automation:\n  rules: []\n");
    for filter in ["recent:4000000000d", "due_within:4000000000"] {
        let (ok, out) = lotar(&ws).text(&["list", filter]);
        assert!(ok, "{filter}: {out}");
        assert!(out.contains("AM-1"), "{filter}: {out}");
    }
}

#[test]
fn stats_since_with_a_huge_span_is_an_error() {
    let ws = workspace("automation:\n  rules: []\n");
    for command in ["changed", "churn", "authors", "activity"] {
        let out = lotar(&ws).output_of(&["stats", command, "--since", HUGE]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{command}: {stderr}");
        assert!(stderr.contains("Invalid --since offset: '99999999999d'"), "{command}: {stderr}");
    }
}
