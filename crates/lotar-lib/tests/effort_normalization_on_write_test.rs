use crate::common::cli::silent_in;
use serde_json::Value;

#[test]
fn effort_is_normalized_on_add_and_edit() {
    let temp = crate::common::temp_dir();

    // Create a task with a variety of effort spellings that should normalize to hours
    silent_in(&temp).args(["task", "add", "A", "--effort", "1 hr 30 min"]).assert().success();

    // List as JSON and verify the stored effort is canonical (1.50h)
    let out =
        crate::common::lotar_cmd().unwrap().current_dir(temp.path()).env("LOTAR_TEST_SILENT", "1").args(["task", "list", "--format", "json"]).output().unwrap();
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let tasks = v["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1);
    let effort = tasks[0]["effort"].as_str().unwrap();
    assert_eq!(effort, "1.50h");

    // Now edit with a different shape and confirm it re-normalizes
    let id = tasks[0]["id"].as_str().unwrap();
    silent_in(&temp).args(["task", "edit", id, "--effort", "2 days"]).assert().success();

    let out2 =
        crate::common::lotar_cmd().unwrap().current_dir(temp.path()).env("LOTAR_TEST_SILENT", "1").args(["task", "list", "--format", "json"]).output().unwrap();
    assert!(out2.status.success());
    let v2: Value = serde_json::from_slice(&out2.stdout).unwrap();
    let tasks2 = v2["tasks"].as_array().unwrap();
    assert_eq!(tasks2.len(), 1);
    let effort2 = tasks2[0]["effort"].as_str().unwrap();
    assert_eq!(effort2, "16.00h");
}
