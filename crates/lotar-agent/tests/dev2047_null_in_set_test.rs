//! DEV-2047: a rule that sets a field to null (`~`, or nothing after the
//! colon) clears it, as the empty value does. A field a ticket can't be
//! without is reported and skipped.

use lotar_agent::api_types::{TaskCreate, TaskDTO, TaskUpdate};
use lotar_agent::automation::types::AutomationFile;
use lotar_agent::services::automation_service::{AutomationEvent, AutomationService, SimulateResult};
use lotar_agent::services::task_service::TaskService;
use lotar_agent::storage::manager::Storage;
use lotar_agent::utils::paths;
use std::path::{Path, PathBuf};

const CLEARABLE: [&str; 7] = ["assignee", "reporter", "due_date", "effort", "description", "tags", "labels"];
const REQUIRED: [&str; 4] = ["status", "priority", "type", "title"];

fn workspace() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        paths::global_config_path(&tasks_dir),
        "default.project: TEST\nissue.states: [Todo, InProgress, Done]\nissue.types: [Feature, Bug]\nissue.priorities: [Low, Medium, High]\nauto.set_reporter: false\nauto.assign_on_status: false\n",
    )
    .unwrap();
    (tmp, tasks_dir)
}

/// The validation report of a saved rule that runs when a ticket starts.
fn save_rule(tasks_dir: &Path, set: &str) -> String {
    let yaml = format!("automation:\n  rules:\n    - name: Clean up\n      when: {{ status: InProgress }}\n      on:\n        updated:\n          set:\n{set}");
    AutomationService::set(tasks_dir, Some("TEST"), &yaml).expect("save rule").validation.to_string()
}

/// A ticket with every clearable field filled.
fn full_task(storage: &mut Storage) -> TaskDTO {
    TaskService::create(
        storage,
        TaskCreate {
            title: "Full".to_string(),
            project: Some("TEST".to_string()),
            assignee: Some("alice".to_string()),
            reporter: Some("bob".to_string()),
            due_date: Some("2030-01-02".to_string()),
            effort: Some("2h".to_string()),
            description: Some("Text".to_string()),
            tags: vec!["seed".to_string()],
            ..TaskCreate::default()
        },
    )
    .expect("create task")
}

fn start(storage: &mut Storage, id: &str) -> TaskDTO {
    TaskService::update(storage, id, TaskUpdate { status: Some("InProgress".to_string()), ..TaskUpdate::default() }).expect("update task");
    TaskService::get(storage, id, None).unwrap()
}

/// What the rule would do to a copy of the full ticket that is in progress.
fn preview(storage: &mut Storage, tasks_dir: &Path) -> SimulateResult {
    let id = full_task(storage).id;
    let file = tasks_dir.join("TEST").join(format!("{}.yml", id.trim_start_matches("TEST-")));
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("status: Todo", "status: InProgress")).unwrap();
    AutomationService::simulate(tasks_dir, &id, AutomationEvent::Updated).unwrap()
}

/// The clearable fields of `task` that hold no value.
fn empty_fields(task: &TaskDTO) -> Vec<&'static str> {
    let mut empty = Vec::new();
    for (field, value) in
        [("assignee", &task.assignee), ("reporter", &task.reporter), ("due_date", &task.due_date), ("effort", &task.effort), ("description", &task.description)]
    {
        if value.is_none() {
            empty.push(field);
        }
    }
    if task.tags.is_empty() {
        empty.push("tags");
    }
    empty
}

#[test]
fn a_null_clears_the_field_as_the_empty_value_does() {
    for field in CLEARABLE {
        let blank = if matches!(field, "tags" | "labels") { "[]" } else { "''" };
        let cleared = if field == "labels" { "tags" } else { field };
        for value in [blank, "null", "~", ""] {
            let (_tmp, tasks_dir) = workspace();
            let mut storage = Storage::new(&tasks_dir);
            let task = full_task(&mut storage);
            let report = save_rule(&tasks_dir, &format!("            {field}: {value}\n"));
            assert!(!report.contains("set.") && !report.contains("sets "), "{field}: {value}: {report}");

            let preview = preview(&mut storage, &tasks_dir);
            assert!(!preview.warnings.iter().any(|warning| warning.contains("skip")), "{field}: {value}: {:?}", preview.warnings);
            let shown: Vec<&str> = preview.actions.iter().map(|action| action.description.as_str()).collect();
            assert_eq!(shown, [format!("Clear {}", cleared.replace('_', " "))], "{field}: {value}");
            assert_eq!(empty_fields(preview.task_after.as_ref().unwrap()), [cleared], "{field}: {value}: preview");

            let after = start(&mut storage, &task.id);
            assert_eq!(empty_fields(&after), [cleared], "{field}: {value}");
            assert!(after.comments.is_empty(), "{field}: {value}: {:?}", after.comments);
        }
    }
}

#[test]
fn a_null_for_a_field_every_ticket_has_is_reported_and_skipped() {
    for field in REQUIRED {
        for value in ["''", "null", "~", ""] {
            let (_tmp, tasks_dir) = workspace();
            let mut storage = Storage::new(&tasks_dir);
            let task = full_task(&mut storage);
            let report = save_rule(&tasks_dir, &format!("            {field}: {value}\n            assignee: carol\n"));
            assert!(report.contains("'Clean up'") && report.contains(&format!("set.{field}")), "{field}: {value}: {report}");

            let preview = preview(&mut storage, &tasks_dir);
            assert!(preview.warnings.iter().any(|warning| warning.contains(&format!("{field} can't be empty"))), "{field}: {:?}", preview.warnings);
            let shown: Vec<&str> = preview.actions.iter().map(|action| action.description.as_str()).collect();
            assert_eq!(shown, ["Set assignee to carol"], "{field}: {value}");

            let after = start(&mut storage, &task.id);
            assert_eq!(after.assignee.as_deref(), Some("carol"), "{field}: {value}: the other actions run");
            assert_eq!((after.title.as_str(), &after.priority, &after.task_type), ("Full", &task.priority, &task.task_type), "{field}: {value}");
            assert_eq!(after.status.to_string(), "InProgress");
            let comments: Vec<&str> = after.comments.iter().map(|comment| comment.text.as_str()).collect();
            assert!(comments.len() == 1 && comments[0].contains(&format!("'Clean up' didn't set {field} ''")), "{field}: {value}: {comments:?}");
        }
    }
}

/// A null in `custom_fields` cleared its field before too; the preview says so.
#[test]
fn a_null_custom_field_is_cleared() {
    let (_tmp, tasks_dir) = workspace();
    let config = paths::global_config_path(&tasks_dir);
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, text + "custom.fields: [team]\n").unwrap();
    let mut storage = Storage::new(&tasks_dir);
    let task = full_task(&mut storage);
    let fields = [("team".to_string(), "core".into())].into_iter().collect();
    TaskService::update(&mut storage, &task.id, TaskUpdate { custom_fields: Some(fields), ..TaskUpdate::default() }).unwrap();
    save_rule(&tasks_dir, "            custom_fields: { team: null }\n");
    let preview = preview(&mut storage, &tasks_dir);
    assert_eq!(preview.actions[0].description, "Clear custom field 'team'");
    let after = start(&mut storage, &task.id);
    assert!(after.custom_fields.get("team").is_none_or(|value| lotar_agent::types::custom_value_to_string(value).is_empty()), "{:?}", after.custom_fields);
}

#[test]
fn a_key_the_rule_leaves_out_changes_nothing() {
    let (_tmp, tasks_dir) = workspace();
    let mut storage = Storage::new(&tasks_dir);
    let task = full_task(&mut storage);
    save_rule(&tasks_dir, "            priority: High\n");
    let after = start(&mut storage, &task.id);
    assert_eq!(after.priority.to_string(), "High");
    assert_eq!(empty_fields(&after), Vec::<&str>::new());
}

#[test]
fn saving_a_null_keeps_the_clear_and_adds_none() {
    let (_tmp, tasks_dir) = workspace();
    let nulls: String = CLEARABLE.iter().map(|field| format!("            {field}: null\n")).collect();
    save_rule(&tasks_dir, &nulls);
    let saved = std::fs::read_to_string(paths::project_automation_path(&tasks_dir, "TEST")).unwrap();
    let file: AutomationFile = serde_yaml_ng::from_str(&saved).unwrap();
    let set = serde_json::to_value(&file).unwrap()["automation"]["rules"][0]["on"]["updated"]["set"].clone();
    let mut keys: Vec<&str> = set.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut expected = CLEARABLE;
    expected.sort_unstable();
    assert_eq!(keys, expected, "{saved}");
    for (key, value) in set.as_object().unwrap() {
        assert!(value == "" || value == &serde_json::json!([]), "{key}: {value}");
    }
}
