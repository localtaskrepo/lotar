//! DEV-2298: refusal rules (`updating` with `refuse`) also check an agent job
//! started by hand, as if the ticket were assigned to its profile, and their
//! conditions see who makes the change (`actor`).
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, queue_lotar};
use common::env_mutex::EnvVarGuard;
use lotar::services::agent_queue_service::AgentQueueService;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;

const CONFIG: &str = "default:
  project: TEST
issue:
  states: [Todo, InProgress, Done]
agent:
  logs_dir: .logs
  worktree:
    enabled: false
agents:
  fix:
    runner: command
    command: echo
  other:
    runner: command
    command: echo
";

struct Workspace {
    fixtures: TestFixtures,
    root: PathBuf,
    _env: [EnvVarGuard; 5],
}

/// One ticket, TEST-1, and refusal rules `name: when`. In-process calls act as `server`.
fn workspace(rules: &[(&str, &str)]) -> Workspace {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path().to_path_buf();
    std::fs::write(fixtures.tasks_root.join("config.yml"), CONFIG).unwrap();
    let env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", fixtures.tasks_root.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", root.join("queue").to_str().unwrap()),
        EnvVarGuard::set("LOTAR_DEFAULT_REPORTER", "server"),
        EnvVarGuard::set("LOTAR_TRUST_ALL", "1"),
        // Its worker would be this test binary.
        EnvVarGuard::set("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1"),
    ];
    let ws = Workspace { fixtures, root, _env: env };
    lotar(&ws, "tester").succeeds(&["add", "first"]);
    let rules: String = rules
        .iter()
        .map(|(name, when)| format!("    - name: {name}\n      when: {when}\n      on: {{ updating: {{ refuse: \"no {name} for ${{{{ticket.id}}}}\" }} }}\n"))
        .collect();
    set_rules(&ws, &rules);
    ws
}

fn set_rules(ws: &Workspace, rules: &str) {
    std::fs::write(ws.fixtures.tasks_root.join("automation.yml"), format!("automation:\n  rules:\n{rules}")).unwrap();
}

fn lotar(ws: &Workspace, actor: &str) -> Command {
    let mut cmd = queue_lotar(&ws.root, ws.root.join("queue"));
    cmd.env_remove("LOTAR_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .env_remove("LOTAR_AGENT_JOB_ID")
        .env_remove("LOTAR_TICKET_ID")
        .env_remove("LOTAR_AUTOMATION_EVENT")
        .env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1")
        .env("LOTAR_TRUST_ALL", "1")
        .env("LOTAR_DEFAULT_REPORTER", actor);
    cmd
}

fn rest(actor: Option<&str>, path: &str, body: &Value) -> (u16, String) {
    let mut api = lotar::api_server::ApiServer::new();
    lotar::routes::initialize(&mut api);
    let resp = api.handle_request(&lotar::api_server::HttpRequest {
        method: "POST".to_string(),
        path: path.to_string(),
        query: Default::default(),
        headers: actor.map(|actor| ("x-lotar-actor".to_string(), actor.to_string())).into_iter().collect(),
        body: serde_json::to_vec(body).unwrap(),
    });
    (resp.status, String::from_utf8(resp.body).unwrap())
}

fn mcp(tool: &str, arguments: &Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": arguments}}).to_string();
    serde_json::from_str(&lotar::mcp::server::handle_json_line(&line)).unwrap()
}

/// The jobs queued or recorded for the workspace.
fn jobs(ws: &Workspace) -> usize {
    AgentQueueService::list_pending(&ws.fixtures.tasks_root).unwrap().len()
        + lotar::services::agent_job_service::AgentJobService::list_jobs_in(&ws.fixtures.tasks_root).len()
}

fn ticket(ws: &Workspace) -> String {
    std::fs::read_to_string(ws.fixtures.tasks_root.join("TEST/1.yml")).unwrap()
}

/// Every way to start `arguments` by hand is refused by rule `name`, and
/// leaves no job and an unchanged ticket.
fn start_refused(ws: &Workspace, how: (&str, &str), name: &str) {
    let reason = format!("no {name} for TEST-1 (automation rule '{name}')");
    let before = ticket(ws);
    let (kind, who) = how;
    let flag = format!("--{kind}");
    for wait in [&[][..], &["--wait"]] {
        let args = [&["agent", "run", "TEST-1", "do it", &flag, who], wait].concat();
        let (ok, text) = lotar(ws, "claude").text(&args);
        assert!(!ok && text.contains(&reason), "{args:?}: {text}");
    }
    let body = json!({"ticket_id": "TEST-1", "prompt": "do it", kind: who});
    let answer = mcp("agent_run", &body);
    assert!(answer["result"]["isError"] == true && answer.to_string().contains(&reason), "{answer}");
    let (status, answer) = rest(None, "/api/jobs", &body);
    assert!(status == 400 && answer.contains(&reason), "{status} {answer}");
    assert_eq!(jobs(ws), 0, "a refused start leaves no job");
    assert_eq!(ticket(ws), before, "a refused start leaves the ticket alone");
}

#[test]
fn a_start_is_checked_as_an_assignment_to_its_profile() {
    let ws = workspace(&[("fixers", "{ assignee: \"@fix\" }")]);
    start_refused(&ws, ("agent", "fix"), "fixers");
    // Also under the ID with leading zeros.
    let (ok, text) = lotar(&ws, "claude").text(&["agent", "run", "TEST-001", "do it", "--agent", "fix"]);
    assert!(!ok && text.contains("no fixers for TEST-1"), "{text}");
    // Another profile isn't what the rule names.
    lotar(&ws, "claude").succeeds(&["agent", "run", "TEST-1", "do it", "--agent", "other"]);
    assert_eq!(jobs(&ws), 1);
}

#[test]
fn a_start_on_a_ticket_the_profile_already_has_is_checked_too() {
    let ws = workspace(&[]);
    std::fs::write(ws.fixtures.tasks_root.join("TEST/1.yml"), format!("{}assignee: \"@fix\"\n", without_assignee(&ticket(&ws)))).unwrap();
    set_rules(
        &ws,
        "    - name: fixers\n      when: { changes: { assignee: { to: \"@fix\" } } }\n      on: { updating: { refuse: \"no fixers for ${{ticket.id}}\" } }\n",
    );
    start_refused(&ws, ("agent", "fix"), "fixers");
}

fn without_assignee(yaml: &str) -> String {
    yaml.lines().filter(|line| !line.starts_with("assignee:")).map(|line| format!("{line}\n")).collect()
}

#[test]
fn a_start_with_only_a_runner_is_an_agents_too() {
    let ws = workspace(&[("agents", "{ assignee: \"@agent\" }")]);
    start_refused(&ws, ("runner", "command"), "agents");
    start_refused(&ws, ("agent", "other"), "agents");
}

#[test]
fn rules_about_people_and_other_fields_leave_starts_alone() {
    let ws = workspace(&[("people", "{ assignee: \"@user\" }"), ("closing", "{ status: Todo }")]);
    lotar(&ws, "claude").succeeds(&["agent", "run", "TEST-1", "do it", "--agent", "fix"]);
    assert_eq!(jobs(&ws), 1);
}

#[test]
fn a_start_is_refused_when_the_rules_cannot_be_read() {
    let ws = workspace(&[]);
    std::fs::write(ws.fixtures.tasks_root.join("automation.yml"), "automation: [\n").unwrap();
    let (ok, text) = lotar(&ws, "claude").text(&["agent", "run", "TEST-1", "do it", "--agent", "fix"]);
    assert!(!ok && text.contains("Failed to read the automation"), "{text}");
    assert_eq!(jobs(&ws), 0);
}

const OWNER_ONLY: &str = "{ all: [ { assignee: \"@agent\" }, { not: { actor: owner } } ] }";

#[test]
fn a_start_sees_who_asks_for_it() {
    let ws = workspace(&[("approval", OWNER_ONLY)]);
    start_refused(&ws, ("agent", "fix"), "approval");
    let body = json!({"ticket_id": "TEST-1", "prompt": "do it", "agent": "fix"});
    let (status, answer) = rest(Some("claude"), "/api/jobs", &body);
    assert!(status == 400 && answer.contains("no approval"), "{answer}");
    lotar(&ws, "Owner").succeeds(&["agent", "run", "TEST-1", "do it", "--agent", "fix"]);
    assert_eq!(jobs(&ws), 1, "names compare without case");
}

#[test]
fn an_mcp_start_by_the_owner_goes_through() {
    let ws = workspace(&[("approval", &OWNER_ONLY.replace("owner", "server"))]);
    let answer = mcp("agent_run", &json!({"ticket_id": "TEST-1", "prompt": "do it", "agent": "fix"}));
    assert!(answer["error"].is_null() && answer["result"]["isError"] != true, "{answer}");
    assert_eq!(jobs(&ws), 1);
}

#[test]
fn a_rest_start_by_the_owner_goes_through() {
    let _ws = workspace(&[("approval", OWNER_ONLY)]);
    let (status, answer) = rest(Some("owner"), "/api/jobs", &json!({"ticket_id": "TEST-1", "prompt": "do it", "agent": "fix"}));
    assert_eq!(status, 201, "{answer}");
}

#[test]
fn an_update_a_new_ticket_and_its_preview_see_their_actor() {
    let ws = workspace(&[("tagging", "{ all: [ { tags: { any: [approved] } }, { not: { actor: owner } } ] }")]);
    let edit = ["task", "edit", "TEST-1", "--tag", "approved"];
    for args in [&edit[..], &["task", "edit", "TEST-1", "--tag", "approved", "--dry-run"], &["add", "second", "--tag", "approved"]] {
        let (ok, text) = lotar(&ws, "claude").text(args);
        assert!(!ok && text.contains("no tagging for TEST-"), "{args:?}: {text}");
    }
    let body = json!({"id": "TEST-1", "tags": ["approved"]});
    let (status, answer) = rest(Some("claude"), "/api/tasks/update", &body);
    assert!(status >= 400 && answer.contains("no tagging"), "{answer}");
    // Without a header it is the server's own user.
    let (status, answer) = rest(None, "/api/tasks/update", &body);
    assert!(status >= 400 && answer.contains("no tagging"), "{answer}");
    let answer = mcp("task_update", &json!({"id": "TEST-1", "patch": {"tags": ["approved"]}}));
    assert!(answer.to_string().contains("no tagging"), "{answer}");
    lotar(&ws, "owner").succeeds(&edit);
    lotar(&ws, "owner").succeeds(&["add", "second", "--tag", "approved"]);
}

#[test]
fn an_actor_condition_takes_the_operators_of_a_name() {
    for (condition, refused) in [
        ("claude", true),
        ("[ravi, claude]", true),
        ("{ starts_with: cla }", true),
        ("{ exists: true }", true),
        ("\"@user\"", true),
        ("{ none: [claude] }", false),
        ("ravi", false),
        ("{ exists: false }", false),
    ] {
        let ws = workspace(&[("done", &format!("{{ status: Done, actor: {condition} }}"))]);
        let (ok, text) = lotar(&ws, "claude").text(&["status", "TEST-1", "Done"]);
        assert_eq!(!ok, refused, "{condition}: {text}");
    }
}

/// A change automation makes has no actor, whoever set it off.
#[test]
fn a_rules_own_change_has_an_unknown_actor() {
    for (condition, refused) in [
        ("not: { actor: owner }", true),
        ("actor: { none: [owner] }", true),
        ("actor: { exists: false }", true),
        ("actor: owner", false),
        ("actor: { exists: true }", false),
        ("actor: \"@any\"", false),
        ("not: { actor: { none: [owner] } }", false),
    ] {
        let ws = workspace(&[]);
        set_rules(
            &ws,
            &format!(
                "    - name: close\n      when: {{ priority: High }}\n      on: {{ updated: {{ set: {{ status: Done }} }} }}\n    - name: closing\n      when: {{ status: Done, {condition} }}\n      on: {{ updating: {{ refuse: \"no closing for ${{{{ticket.id}}}}\" }} }}\n"
            ),
        );
        lotar(&ws, "owner").succeeds(&["priority", "TEST-1", "High"]);
        assert_eq!(!ticket(&ws).contains("status: Done"), refused, "{condition}: {}", ticket(&ws));
        assert_eq!(ticket(&ws).contains("no closing for TEST-1"), refused, "{condition}");
    }
}

/// The epic closes itself: whoever closed its last child didn't close it.
#[test]
fn an_epic_closed_by_its_last_child_has_an_unknown_actor() {
    let ws = workspace(&[]);
    std::fs::write(ws.fixtures.tasks_root.join("config.yml"), CONFIG.replace("[Todo, InProgress, Done]", "[Todo, InProgress, Done]\n  types: [Feature, Epic]"))
        .unwrap();
    lotar(&ws, "owner").succeeds(&["add", "goal", "--type", "Epic"]);
    lotar(&ws, "owner").succeeds(&["task", "relationships", "add", "TEST-1", "TEST-2", "--kind", "parent"]);
    set_rules(
        &ws,
        "    - name: epics\n      when: { status: Done, current: { type: Epic }, not: { actor: owner } }\n      on: { updating: { refuse: \"no epics\" } }\n",
    );
    lotar(&ws, "owner").output_of(&["status", "TEST-1", "Done"]);
    let epic = std::fs::read_to_string(ws.fixtures.tasks_root.join("TEST/2.yml")).unwrap();
    assert!(ticket(&ws).contains("status: Done") && !epic.contains("status: Done"), "{epic}");
    lotar(&ws, "owner").succeeds(&["status", "TEST-2", "Done"]);
}

#[test]
fn an_actor_condition_on_another_hook_is_warned_about() {
    let ws = workspace(&[]);
    set_rules(&ws, "    - name: stray\n      when: { any: [ { not: { actor: owner } } ] }\n      on: { updated: { add: { tags: [seen] } } }\n");
    let (_, text) = lotar(&ws, "claude").text(&["config", "validate"]);
    assert!(text.contains("Rule 'stray': an actor or actor_verified condition never matches"), "{text}");
    set_rules(&ws, "    - name: guard\n      when: { not: { actor: owner } }\n      on: { updating: { refuse: no } }\n");
    let (_, text) = lotar(&ws, "claude").text(&["config", "validate"]);
    assert!(!text.contains("'guard'"), "{text}");
}
