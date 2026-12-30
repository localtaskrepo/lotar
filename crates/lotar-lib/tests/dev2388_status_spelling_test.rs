//! DEV-2388: a ticket file that spells its status or priority otherwise than
//! the config (`todo` for `Todo`) gets the same owner from `lotar status`,
//! and setting the value it has is no change.
#![cfg(unix)]

use crate::common::cli::Run;
use crate::dev1030_writes_through_instance_test::{Workspace, lotar, serve, workspace};

fn stored(ws: &Workspace) -> String {
    std::fs::read_to_string(ws.fixtures.tasks_root.join("TEST/1.yml")).unwrap()
}

/// TEST-1, unassigned, with `status: todo` and `priority: high` in its file,
/// and a `CODEOWNERS` owner.
fn lowercase_ticket() -> Workspace {
    let ws = workspace();
    let root = ws.fixtures.get_temp_path();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join("CODEOWNERS"), "* @olivia\n").unwrap();
    lotar(&ws).succeeds(&["priority", "TEST-1", "High"]);
    let text = stored(&ws);
    let lower = text.replacen("status: Todo", "status: todo", 1).replacen("priority: High", "priority: high", 1);
    assert!(lower.contains("status: todo") && lower.contains("priority: high"), "{text}");
    std::fs::write(ws.fixtures.tasks_root.join("TEST/1.yml"), lower).unwrap();
    ws
}

/// Run `case` on a fresh ticket, without and with a running instance.
fn both_ways(case: impl Fn(&Workspace)) {
    case(&lowercase_ticket());
    let ws = lowercase_ticket();
    let _server = serve(&ws);
    case(&ws);
}

#[test]
fn the_codeowners_owner_gets_a_ticket_that_leaves_the_default_status() {
    both_ways(|ws| {
        let preview = lotar(ws).stdout_ok(&["status", "TEST-1", "InProgress", "--dry-run"]);
        assert!(preview.contains("would set assignee = olivia"), "{preview}");
        let text = lotar(ws).stdout_ok(&["status", "TEST-1", "InProgress"]);
        assert!(text.contains("status changed from todo to InProgress; assignee is now olivia"), "{text}");
    });
}

#[test]
fn the_value_the_ticket_has_is_no_change() {
    both_ways(|ws| {
        let before = stored(ws);
        for flags in [&[][..], &["--dry-run"]] {
            for (command, value, answer) in [("status", "Todo", "already has status 'todo'"), ("priority", "High", "priority is already high")] {
                let field = if command == "status" { "task_status" } else { command };
                let args = [&[command, "TEST-1", value], flags].concat();
                let text = lotar(ws).text_ok(&args);
                assert!(text.contains(answer), "{args:?}: {text}");
                let json = lotar(ws).json_ok(&[&["--format", "json"], &args[..]].concat());
                assert_eq!(json[field], value.to_lowercase(), "{args:?}: {json}");
                assert!(json.get(format!("new_{command}")).is_none(), "{args:?}: {json}");
            }
        }
        let text = lotar(ws).text_ok(&["status", "TEST-1", "Todo", "--explain"]);
        assert!(text.contains("read as Todo") && !text.contains("auto-assign"), "{text}");
        assert_eq!(stored(ws), before);
    });
}

#[test]
fn a_named_assignee_is_saved_and_the_status_keeps_its_spelling() {
    both_ways(|ws| {
        let preview = lotar(ws).stdout_ok(&["status", "TEST-1", "Todo", "--assignee", "bob", "--dry-run"]);
        assert!(preview.contains("already has status 'todo'; would change assignee from - to bob"), "{preview}");
        let text = lotar(ws).stdout_ok(&["status", "TEST-1", "Todo", "--assignee", "bob"]);
        assert!(text.contains("already has status 'todo'; assignee changed from - to bob"), "{text}");
        let after = stored(ws);
        assert!(after.contains("status: todo") && after.contains("assignee: bob"), "{after}");
        assert!(!after.contains("field: status"), "no status change in the history: {after}");
    });
}
