//! DEV-1038: automation rules run on a ticket's lifecycle: archived,
//! unarchived, deleted, restored, moved, and on its sprint starting or
//! closing and its release shipping. Each rule here leaves a comment naming
//! its event, so a test sees which rules ran and with which values.

use lotar::api_types::{TaskCreate, TaskMoveRequest, TaskUpdate};
use lotar::services::automation_service::{AutomationEvent, AutomationService};
use lotar::services::release_service::ReleaseService;
use lotar::services::sprint_service::SprintService;
use lotar::services::task_service::TaskService;
use lotar::storage::manager::Storage;
use lotar::storage::release::Release;
use lotar::storage::sprint::{Sprint, SprintActual, SprintPlan};
use std::path::{Path, PathBuf};
use std::str::FromStr;

const RULES: &str = r#"automation:
  rules:
    - name: Lifecycle
      on:
        archived:
          comment: "archived ${{ticket.id}}"
        unarchived:
          comment: "unarchived ${{ticket.id}}"
        deleted:
          comment: "deleted ${{ticket.id}}"
        restored:
          comment: "restored ${{ticket.id}}"
        moved:
          comment: "moved from ${{previous.id}} to ${{ticket.id}}"
        sprint_started:
          comment: "sprint ${{sprint.id}} ${{sprint.label}} started"
        sprint_closed:
          comment: "sprint ${{sprint.id}} ${{sprint.label}} closed"
        released:
          comment: "released ${{release.version}} ${{release.label}}"
    - name: Archive on close
      when:
        status: Done
      on:
        updated:
          archive: true
"#;

struct Workspace {
    _tmp: tempfile::TempDir,
    tasks: PathBuf,
}

fn workspace() -> Workspace {
    let tmp = tempfile::tempdir_in(Path::new(env!("CARGO_TARGET_TMPDIR"))).unwrap();
    let tasks = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: LC\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
    std::fs::write(tasks.join("automation.yml"), RULES).unwrap();
    Workspace { _tmp: tmp, tasks }
}

fn create(storage: &mut Storage, title: &str) -> String {
    TaskService::create(storage, TaskCreate { title: title.into(), project: Some("LC".into()), ..TaskCreate::default() }).unwrap().id
}

fn comments(tasks: &Path, id: &str) -> Vec<String> {
    TaskService::get(&Storage::new(tasks), id, None).unwrap().comments.into_iter().map(|comment| comment.text).collect()
}

#[test]
fn archive_and_unarchive_run_their_rules_once() {
    let ws = workspace();
    let mut storage = Storage::new(&ws.tasks);
    let id = create(&mut storage, "Archive me");

    TaskService::archive_with_receipt(&mut storage, &id, None, true).unwrap();
    TaskService::archive_with_receipt(&mut storage, &id, None, true).unwrap();
    assert_eq!(comments(&ws.tasks, &id), vec![format!("archived {id}")], "archiving twice runs the rule once");

    TaskService::archive_with_receipt(&mut storage, &id, None, false).unwrap();
    TaskService::archive_with_receipt(&mut storage, &id, None, false).unwrap();
    assert_eq!(comments(&ws.tasks, &id), vec![format!("archived {id}"), format!("unarchived {id}")]);
}

#[test]
fn a_rules_own_archive_action_runs_no_archived_rules() {
    let ws = workspace();
    let mut storage = Storage::new(&ws.tasks);
    let id = create(&mut storage, "Close me");

    TaskService::update(&mut storage, &id, TaskUpdate { status: Some("Done".into()), ..TaskUpdate::default() }).unwrap();
    let task = TaskService::get(&Storage::new(&ws.tasks), &id, None).unwrap();
    assert!(task.archived, "the Archive on close rule archived it");
    assert!(task.comments.is_empty(), "{:?}", task.comments);
}

#[test]
fn delete_and_restore_run_their_rules_once() {
    let ws = workspace();
    let mut storage = Storage::new(&ws.tasks);
    let id = create(&mut storage, "Delete me");

    TaskService::delete_with_receipt(&mut storage, &id, None, false).unwrap();
    TaskService::delete_with_receipt(&mut storage, &id, None, false).unwrap();
    TaskService::restore_with_receipt(&mut storage, &id, None).unwrap();
    TaskService::restore_with_receipt(&mut storage, &id, None).unwrap();
    assert_eq!(comments(&ws.tasks, &id), vec![format!("deleted {id}"), format!("restored {id}")]);
}

/// A hard delete leaves no file to comment on, so the `deleted` rule logs
/// through a command whether the ticket's file was still there.
#[cfg(unix)]
fn hard_delete_workspace() -> (Workspace, PathBuf) {
    let ws = workspace();
    let log = ws.tasks.with_file_name("deleted.log");
    let rules = format!(
        "automation:\n  rules:\n    - name: Log deletes\n      on:\n        deleted:\n          run:\n            command: sh\n            args:\n              - -c\n              - 'f=\"$LOTAR_TASKS_DIR/LC/${{LOTAR_TICKET_ID#LC-}}.yml\"; if [ -f \"$f\" ]; then echo \"$LOTAR_TICKET_ID file\"; else echo \"$LOTAR_TICKET_ID gone\"; fi >> \"$0\"'\n              - '{}'\n",
        log.display()
    );
    std::fs::write(ws.tasks.join("automation.yml"), rules).unwrap();
    (ws, log)
}

#[cfg(unix)]
#[test]
fn a_hard_delete_runs_deleted_rules_before_removing_the_file() {
    let (ws, log) = hard_delete_workspace();
    let mut storage = Storage::new(&ws.tasks);
    let id = create(&mut storage, "Hard delete me");

    TaskService::delete_with_receipt(&mut storage, &id, None, true).unwrap();
    assert_eq!(std::fs::read_to_string(&log).unwrap(), format!("{id} file\n"));
    assert!(TaskService::get(&Storage::new(&ws.tasks), &id, None).is_err(), "the ticket is gone");
}

#[cfg(unix)]
#[test]
fn hard_deleting_a_deleted_ticket_runs_no_deleted_rules() {
    let (ws, log) = hard_delete_workspace();
    let mut storage = Storage::new(&ws.tasks);
    let id = create(&mut storage, "Delete me twice");

    TaskService::delete_with_receipt(&mut storage, &id, None, false).unwrap();
    TaskService::delete_with_receipt(&mut storage, &id, None, true).unwrap();
    assert_eq!(std::fs::read_to_string(&log).unwrap(), format!("{id} file\n"), "only the soft delete ran the rule");
}

#[test]
fn moved_runs_on_the_new_ticket_with_the_old_id_as_previous() {
    let ws = workspace();
    let mut storage = Storage::new(&ws.tasks);
    let id = create(&mut storage, "Move me");
    std::fs::create_dir_all(ws.tasks.join("MV")).unwrap();
    TaskService::create(&mut storage, TaskCreate { title: "Target project".into(), project: Some("MV".into()), ..TaskCreate::default() }).unwrap();

    let dry =
        TaskService::move_task(&mut storage, &TaskMoveRequest { id: id.clone(), project: "MV".into(), dry_run: true, ..TaskMoveRequest::default() }).unwrap();
    assert!(comments(&ws.tasks, &id).is_empty(), "a dry run runs no rules");
    let moved = TaskService::move_task(&mut storage, &TaskMoveRequest { id: id.clone(), project: "MV".into(), ..TaskMoveRequest::default() }).unwrap();
    assert_eq!(dry.to, moved.to);
    assert_eq!(comments(&ws.tasks, &moved.to), vec![format!("moved from {id} to {}", moved.to)]);
}

#[test]
fn sprint_start_and_close_run_on_its_active_tickets_once() {
    let ws = workspace();
    let mut storage = Storage::new(&ws.tasks);
    let sprint = Sprint { plan: Some(SprintPlan { label: Some("Iteration 1".into()), ..SprintPlan::default() }), ..Sprint::default() };
    let sprint_id = SprintService::create(&mut storage, sprint, None).unwrap().record.id;
    let active = create(&mut storage, "In the sprint");
    let archived = create(&mut storage, "Archived in the sprint");
    let outside = create(&mut storage, "Not in the sprint");
    for id in [&active, &archived] {
        TaskService::update(&mut storage, id, TaskUpdate { sprints: Some(vec![sprint_id]), ..TaskUpdate::default() }).unwrap();
    }
    TaskService::archive_with_receipt(&mut storage, &archived, None, true).unwrap();

    let mut record = SprintService::get(&storage, sprint_id).unwrap().sprint;
    record.actual = Some(SprintActual { started_at: Some("2026-12-01T09:00:00Z".into()), closed_at: None });
    SprintService::update(&mut storage, sprint_id, record.clone()).unwrap();
    // Saving the started sprint again starts nothing.
    SprintService::update(&mut storage, sprint_id, record.clone()).unwrap();
    record.actual = Some(SprintActual { started_at: Some("2026-12-01T09:00:00Z".into()), closed_at: Some("2026-12-04T17:00:00Z".into()) });
    SprintService::update(&mut storage, sprint_id, record).unwrap();

    assert_eq!(comments(&ws.tasks, &active), vec![format!("sprint {sprint_id} Iteration 1 started"), format!("sprint {sprint_id} Iteration 1 closed")]);
    assert_eq!(comments(&ws.tasks, &archived), vec![format!("archived {archived}")]);
    assert!(comments(&ws.tasks, &outside).is_empty());
}

#[test]
fn shipping_a_release_runs_on_its_active_tickets_once() {
    let ws = workspace();
    let mut storage = Storage::new(&ws.tasks);
    let release = ReleaseService::create(&ws.tasks, Release { version: "1.4.0".into(), label: Some("Winter".into()), ..Release::default() }).unwrap().id;
    let shipped = create(&mut storage, "Shipped");
    let deleted = create(&mut storage, "Deleted");
    for id in [&shipped, &deleted] {
        TaskService::update(&mut storage, id, TaskUpdate { releases: Some(vec![release]), ..TaskUpdate::default() }).unwrap();
    }
    TaskService::delete_with_receipt(&mut storage, &deleted, None, false).unwrap();

    ReleaseService::mark_released(&ws.tasks, release, None).unwrap();
    ReleaseService::mark_released(&ws.tasks, release, None).unwrap();
    ReleaseService::mark_released(&ws.tasks, release, Some("2026-12-05T00:00:00Z".into())).unwrap();
    assert_eq!(comments(&ws.tasks, &shipped), vec!["released 1.4.0 Winter".to_string()]);
    // A deleted ticket only keeps its tombstone file.
    let number = deleted.trim_start_matches("LC-");
    let tombstone = std::fs::read_to_string(ws.tasks.join(format!("LC/{number}.yml"))).unwrap();
    assert!(tombstone.contains(&format!("deleted {deleted}")) && !tombstone.contains("released"), "{tombstone}");
}

#[test]
fn the_new_events_parse_and_simulate() {
    let ws = workspace();
    let mut storage = Storage::new(&ws.tasks);
    let id = create(&mut storage, "Simulate me");
    for name in ["archived", "unarchived", "deleted", "restored", "moved", "sprint_started", "sprint_closed", "released"] {
        let event = AutomationEvent::from_str(name).unwrap();
        assert_eq!(event.to_string(), name);
        let result = AutomationService::simulate(&ws.tasks, &id, event).unwrap();
        assert_eq!(result.rules.iter().map(|rule| rule.name.as_str()).collect::<Vec<_>>(), vec!["Lifecycle"], "{name}");
    }
}
