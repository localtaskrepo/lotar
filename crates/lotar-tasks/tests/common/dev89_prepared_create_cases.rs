//! DEV-89 fault-injection cases for `TaskService::create_with`: the
//! auto-populated members and the project name the CLI `add` passes commit
//! together with the task file.
//! Included from `task_service.rs` via `#[path]` so `#[cfg(test)]`-only
//! hooks stay unreachable from production code paths.

use super::*;
use crate::storage::transaction::fault;
use crate::utils::paths;

fn write_global_config(tasks_dir: &std::path::Path, extra: &str) {
    let content = format!(
        "default.project: TEST\nissue.states: [Todo, InProgress, Done]\nissue.types: [Feature, Bug, Chore]\nissue.priorities: [Low, Medium, High]\n{extra}"
    );
    std::fs::create_dir_all(tasks_dir).unwrap();
    std::fs::write(paths::global_config_path(tasks_dir), content).unwrap();
}

fn request(project: &str, reporter: &str) -> TaskCreate {
    TaskCreate {
        title: "Prepared".to_string(),
        project: Some(project.to_string()),
        status: Some("Todo".to_string()),
        reporter: Some(reporter.to_string()),
        ..TaskCreate::default()
    }
}

fn named(name: Option<&str>) -> CreateOptions {
    CreateOptions { project_name: name.map(str::to_string), skip_automation: true, ..CreateOptions::default() }
}

#[test]
fn prepared_create_midpublish_failure_rolls_back_config_bytes_and_created_task() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    write_global_config(&tasks_dir, "members: [alice]\nauto.populate_members: true\n");

    let mut storage = Storage::new(&tasks_dir);
    let config_path = tasks_dir.join("TEST").join("config.yml");
    std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
    let original_config = "project_name: TEST\nmembers:\n  - alice\n";
    std::fs::write(&config_path, original_config).unwrap();
    let config_before = std::fs::read(&config_path).unwrap();

    // Stage order is config then the task file; fail at the task file so the
    // rollback has to restore the already published member mutation.
    fault::fail_publish_at(1);
    let err = TaskService::create_with(&mut storage, request("TEST", "bob"), named(None)).unwrap_err();
    assert!(err.to_string().contains("injected publish failure"), "{err}");

    assert_eq!(std::fs::read(&config_path).unwrap(), config_before);
    assert_eq!(String::from_utf8_lossy(&std::fs::read(&config_path).unwrap()), original_config);
    assert!(!tasks_dir.join("TEST").join("1.yml").exists());
    assert!(!tasks_dir.join(crate::storage::transaction::JOURNAL_FILE_NAME).exists());
}

#[test]
fn prepared_create_midpublish_failure_removes_config_file_it_created() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    write_global_config(&tasks_dir, "members: [alice]\nauto.populate_members: true\n");

    let mut storage = Storage::new(&tasks_dir);
    let config_path = tasks_dir.join("FRESH").join("config.yml");

    // The project config does not exist yet: the naming rule plus the member
    // merge stage its creation, and the mid-publish rollback must remove it
    // again together with the task file.
    fault::fail_publish_at(1);
    let err = TaskService::create_with(&mut storage, request("FRESH", "bob"), named(Some("Alpha Tools"))).unwrap_err();
    assert!(err.to_string().contains("injected publish failure"), "{err}");

    assert!(!config_path.exists(), "config file the transaction created must be removed on rollback");
    assert!(!tasks_dir.join("FRESH").join("1.yml").exists());
    assert!(!tasks_dir.join(crate::storage::transaction::JOURNAL_FILE_NAME).exists());
}

#[test]
fn prepared_create_commits_config_members_and_task_together() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    write_global_config(&tasks_dir, "members: [alice]\nauto.populate_members: true\n");

    let mut storage = Storage::new(&tasks_dir);
    let config_path = tasks_dir.join("TEST").join("config.yml");
    std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
    std::fs::write(&config_path, "project_name: TEST\nmembers:\n  - alice\n").unwrap();

    let id = TaskService::create_with(&mut storage, request("TEST", "bob"), named(None)).unwrap().id;

    assert_eq!(id, "TEST-1");
    let committed = std::fs::read_to_string(&config_path).unwrap();
    assert!(committed.contains("bob"), "member merge must be persisted: {committed}");
    assert!(committed.contains("alice"), "{committed}");
    let task_yaml = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&std::fs::read_to_string(tasks_dir.join("TEST").join("1.yml")).unwrap()).unwrap();
    assert_eq!(task_yaml.get("reporter").and_then(|v| v.as_str()), Some("bob"));
}

#[test]
fn create_records_the_name_of_a_project_it_starts() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join(".tasks");
    write_global_config(&tasks_dir, "");
    let mut storage = Storage::new(&tasks_dir);

    let id = TaskService::create_with(&mut storage, request("AT", "bob"), named(Some("Alpha Tools"))).unwrap().id;

    assert_eq!(id, "AT-1");
    let config = std::fs::read_to_string(tasks_dir.join("AT").join("config.yml")).unwrap();
    assert!(config.contains("Alpha Tools"), "{config}");
    // A project that has its name keeps it.
    TaskService::create_with(&mut storage, request("AT", "bob"), named(Some("Other Name"))).unwrap();
    let config = std::fs::read_to_string(tasks_dir.join("AT").join("config.yml")).unwrap();
    assert!(config.contains("Alpha Tools") && !config.contains("Other Name"), "{config}");
}
