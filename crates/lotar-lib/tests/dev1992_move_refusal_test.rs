//! DEV-1992: `lotar task move`, its preview, REST and MCP ask the refusal
//! rules (`updating` with `refuse`) of the target project about the values a
//! move changes. A refused move leaves every file as it was.
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};
use common::env_mutex::EnvVarGuard;
use common::git::git;

const CONFIG: &str = "default:\n  project: QA\nissue:\n  states: [Todo, InProgress, Done]\n  types: [Feature, Bug]\n  priorities: [Low, Medium, High]\ncustom:\n  fields: [team]\n";

fn rules(rules: &[(&str, &str)]) -> String {
    let rule = |(name, when): &(&str, &str)| {
        format!("    - name: {name}\n      when: {when}\n      on: {{ updating: {{ refuse: \"no {name} for ${{{{ticket.id}}}}\" }} }}\n")
    };
    format!("automation:\n  rules:\n{}", rules.iter().map(rule).collect::<String>())
}

/// QA-1 (Todo) and NEW-1, made before the rules are there.
fn workspace(refusing: &[(&str, &str)]) -> TestFixtures {
    let tf = TestFixtures::new();
    std::fs::write(tf.tasks_root.join("config.yml"), CONFIG).unwrap();
    lotar(&tf).stdout_ok(&["add", "Task", "--assignee", "sam"]);
    std::fs::create_dir(tf.tasks_root.join("NEW")).unwrap();
    lotar(&tf).stdout_ok(&["add", "Other", "--project", "NEW"]);
    std::fs::write(tf.tasks_root.join("automation.yml"), rules(refusing)).unwrap();
    tf
}

fn lotar(tf: &TestFixtures) -> assert_cmd::Command {
    let mut cmd = lotar_in(tf.get_temp_path());
    cmd.env("LOTAR_DEFAULT_REPORTER", "mallox");
    cmd
}

/// Every file below the tasks folder with its content.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
    found
}

/// The move of QA-1 to NEW with `args` fails with `reason`, previewed or
/// not, and changes no file.
fn refused(tf: &TestFixtures, args: &[&str], reason: &str) {
    let before = files(&tf.tasks_root);
    for preview in [&["--dry-run"][..], &[]] {
        let args = [&["task", "move", "QA-1", "--to", "NEW"], args, preview].concat();
        let out = lotar(tf).output_of(&args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && stderr.contains(reason), "{args:?} should be refused: {stderr}");
        assert!(files(&tf.tasks_root) == before, "{args:?} wrote something");
    }
}

#[test]
fn every_value_a_move_changes_is_checked() {
    let tf = workspace(&[
        ("Done", "{ status: Done }"),
        ("High", "{ priority: High }"),
        ("Bug", "{ type: Bug }"),
        ("jane", "{ assignee: jane }"),
        ("red", "{ custom_fields: { team: red } }"),
    ]);
    refused(&tf, &["--status", "Done"], "no Done for QA-1 (automation rule 'Done')");
    refused(&tf, &["--priority", "High"], "no High for QA-1");
    refused(&tf, &["--type", "Bug"], "no Bug for QA-1");
    refused(&tf, &["--assignee", "jane"], "no jane for QA-1");
    refused(&tf, &["--field", "team=red"], "no red for QA-1");
    lotar(&tf).stdout_ok(&["task", "move", "QA-1", "--to", "NEW", "--status", "InProgress"]);
}

/// The ticket keeps its values, so rules on a change to them stay silent.
#[test]
fn a_move_that_changes_only_the_project_is_not_refused() {
    let tf = workspace(&[("Todo", "{ status: Todo }"), ("sam", "{ assignee: sam }"), ("Medium", "{ priority: Medium }")]);
    lotar(&tf).stdout_ok(&["task", "move", "QA-1", "--to", "NEW", "--dry-run"]);
    lotar(&tf).stdout_ok(&["task", "move", "QA-1", "--to", "NEW"]);
}

/// The target's rules decide, also about a value the move fits to it.
#[test]
fn the_target_projects_rules_decide() {
    let tf = workspace(&[]);
    std::fs::write(tf.tasks_root.join("automation.yml"), "automation:\n  rules: []\n").unwrap();
    std::fs::write(tf.tasks_root.join("NEW/config.yml"), "issue:\n  states: [Backlog, Done]\ndefault:\n  status: Backlog\n").unwrap();
    std::fs::write(tf.tasks_root.join("NEW/automation.yml"), rules(&[("Backlog", "{ status: Backlog }")])).unwrap();
    std::fs::write(tf.tasks_root.join("QA/automation.yml"), rules(&[("Done", "{ status: Done }")])).unwrap();
    refused(&tf, &[], "no Backlog for QA-1");
    lotar(&tf).stdout_ok(&["task", "move", "QA-1", "--to", "NEW", "--status", "Done"]);
}

/// A rule on landed work asks git about the ticket's work under its old ID.
#[test]
fn a_rule_on_landed_work_holds_a_move_back() {
    common::require_git();
    let tf = workspace(&[("unlanded", "{ all: [{ status: Done }, { work: { landed: false } }] }")]);
    let root = tf.get_temp_path();
    git(root, &["init", "-q"]);
    for (key, value) in [("user.name", "Tests"), ("user.email", "tests@example.com"), ("commit.gpgsign", "false")] {
        git(root, &["config", key, value]);
    }
    std::fs::write(root.join(".gitignore"), ".tasks/\n").unwrap();
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-qm", "Initial commit"]);
    git(root, &["checkout", "-qb", "agent/QA-1"]);
    std::fs::write(root.join("work.txt"), "work\n").unwrap();
    git(root, &["add", "work.txt"]);
    git(root, &["commit", "-qm", "Work"]);
    git(root, &["checkout", "-q", "-"]);
    refused(&tf, &["--status", "Done"], "no unlanded for QA-1");
    git(root, &["merge", "-q", "--ff-only", "agent/QA-1"]);
    lotar(&tf).stdout_ok(&["task", "move", "QA-1", "--to", "NEW", "--status", "Done"]);
}

#[test]
fn rest_and_mcp_moves_are_refused_alike() {
    let tf = workspace(&[("Done", "{ status: Done }")]);
    let _env = [
        EnvVarGuard::set("LOTAR_TASKS_DIR", tf.tasks_root.to_str().unwrap()),
        EnvVarGuard::set("LOTAR_IGNORE_HOME_CONFIG", "1"),
        EnvVarGuard::clear("LOTAR_PROJECT"),
    ];
    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let before = files(&tf.tasks_root);
    for dry_run in [true, false] {
        let body = json!({"id": "QA-1", "project": "NEW", "status": "Done", "dry_run": dry_run});
        let response = api.handle_request(&HttpRequest {
            method: "POST".into(),
            path: "/api/tasks/move".into(),
            query: Default::default(),
            headers: Default::default(),
            body: serde_json::to_vec(&body).unwrap(),
        });
        let text = String::from_utf8_lossy(&response.body);
        assert_eq!(response.status, 400, "{text}");
        assert!(text.contains("no Done for QA-1"), "{text}");

        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "task_move", "arguments": body}});
        let answer: Value = serde_json::from_str(&lotar::mcp::server::handle_json_line(&call.to_string())).unwrap();
        assert!(answer.to_string().contains("no Done for QA-1"), "{answer}");
        assert!(files(&tf.tasks_root) == before, "a refused move wrote something");
    }
}
