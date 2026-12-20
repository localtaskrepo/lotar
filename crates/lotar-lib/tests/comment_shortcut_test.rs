use crate::common::cli::lotar_in;

#[test]
fn comment_shortcut_adds_comment() {
    let temp = crate::common::temp_dir();
    // Create a task
    lotar_in(&temp).args(["--format", "json"]).args(["task", "add", "A"]).assert().success();

    // Resolve created ID by listing
    let out = crate::common::lotar_cmd()
        .unwrap()
        .current_dir(temp.path())
        .args(["--format", "json", "list"]) // get first id
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let s = String::from_utf8_lossy(&out);
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    let id = v["tasks"][0]["id"].as_str().unwrap().to_string();

    // Add a comment
    let out = crate::common::lotar_cmd()
        .unwrap()
        .current_dir(temp.path())
        .args(["--format", "json", "comment", &id, "First comment"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let s = String::from_utf8_lossy(&out);
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["action"], "task.comment");
    assert_eq!(v["task_id"], id);
    assert_eq!(v["comments"], 1);
}
