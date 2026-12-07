//! DEV-955: an `updating` rule with `refuse` turns an update down before it
//! is saved, from the CLI and from other rules alike: Done waits for the
//! ticket's work to be on main (`work: { landed: false }`) and for its live
//! step (`live-pending`). Tickets without work, and landed work, rebased
//! included, still close.
use serde_json::Value;
use std::path::Path;
use std::process::Command;

use crate::common;
use common::TestFixtures;

const RULES: &str = r#"automation:
  rules:
    - name: Work on main first
      when:
        all:
          - status: Done
          - work: { landed: false }
      on:
        updating:
          refuse: "${{ticket.id}}'s work isn't on main yet"
    - name: Live step first
      when:
        all:
          - status: Done
          - current: { tags: { any: [live-pending] } }
      on:
        updating:
          refuse: "${{ticket.id}} waits for its live step"
    - name: Close on request
      when:
        comment: { answer: close }
      on:
        commented:
          set: { status: Done }
"#;

fn lotar(dir: &Path, args: &[&str]) -> std::process::Output {
    common::lotar_cmd().unwrap().current_dir(dir).env("LOTAR_DEFAULT_REPORTER", "mallox").args(args).output().unwrap()
}

fn run(dir: &Path, args: &[&str]) -> String {
    let out = lotar(dir, args);
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").args(args).current_dir(dir).env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").output().expect("git");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A repository whose main checkout holds `.tasks`, with the rules above.
fn repo() -> TestFixtures {
    common::require_git();
    let tf = TestFixtures::new();
    let root = tf.get_temp_path();
    git(root, &["init", "-q"]);
    for (key, value) in [("user.name", "Tests"), ("user.email", "tests@example.com"), ("commit.gpgsign", "false")] {
        git(root, &["config", key, value]);
    }
    std::fs::write(root.join(".gitignore"), ".tasks/\n").unwrap();
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-qm", "Initial commit"]);
    std::fs::write(tf.tasks_root.join("config.yml"), "default:\n  project: QA\nissue:\n  states: [Todo, InProgress, Done]\n").unwrap();
    std::fs::write(tf.tasks_root.join("automation.yml"), RULES).unwrap();
    tf
}

fn add(dir: &Path, title: &str) -> String {
    let created: Value = serde_json::from_str(&run(dir, &["--format", "json", "add", title])).unwrap();
    created["task"]["id"].as_str().unwrap().to_string()
}

fn status(dir: &Path, id: &str) -> String {
    let task: Value = serde_json::from_str(&run(dir, &["--format", "json", "show", id])).unwrap();
    let task = task.get("task").unwrap_or(&task);
    task["status"].as_str().unwrap().to_string()
}

/// The texts of the comments automation wrote on `id`.
fn automation_comments(dir: &Path, id: &str) -> Vec<String> {
    let task: Value = serde_json::from_str(&run(dir, &["--format", "json", "show", id])).unwrap();
    let task = task.get("task").unwrap_or(&task);
    task["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|comment| comment["author"] == "automation")
        .map(|comment| comment["text"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// `lotar status <id> Done` fails with `reason` and leaves the status.
fn refused(dir: &Path, id: &str, reason: &str) {
    let before = status(dir, id);
    let out = lotar(dir, &["status", id, "Done"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "Done should be refused: {}", String::from_utf8_lossy(&out.stdout));
    assert!(stderr.contains(reason), "{stderr}");
    assert_eq!(status(dir, id), before);
}

/// A commit on `branch`, made from main, that main doesn't have.
fn commit_on(root: &Path, branch: &str, file: &str) -> String {
    git(root, &["checkout", "-q", "-b", branch]);
    std::fs::write(root.join(file), format!("{file}\n")).unwrap();
    git(root, &["add", file]);
    git(root, &["commit", "-qm", &format!("Add {file}")]);
    let commit = git(root, &["rev-parse", "HEAD"]);
    git(root, &["checkout", "-q", "-"]);
    commit
}

#[test]
fn a_ticket_without_work_closes() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Answer a question");
    run(dir, &["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

#[test]
fn done_waits_for_the_agent_branch_and_a_rebased_merge_counts() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    let commit = commit_on(dir, &format!("agent/{id}"), "feature.txt");
    refused(dir, &id, &format!("{id}'s work isn't on main yet (automation rule 'Work on main first')"));

    // Landed rebased: main gets the change as a new commit.
    std::fs::write(dir.join("other.txt"), "other\n").unwrap();
    git(dir, &["add", "other.txt"]);
    git(dir, &["commit", "-qm", "Other work"]);
    git(dir, &["cherry-pick", &commit]);
    assert_ne!(git(dir, &["rev-parse", "HEAD"]), commit);
    run(dir, &["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

#[test]
fn done_waits_for_the_commits_of_the_newest_hand_off() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Fix");
    let commit = commit_on(dir, "elsewhere", "fix.txt");
    // A hash this repository doesn't have doesn't count.
    run(dir, &["comment", &id, "--commit", "0123abc: in another repository", "Earlier hand-off"]);
    run(dir, &["comment", &id, "--commit", &format!("{commit}: Add fix.txt"), "Hand-off"]);
    refused(dir, &id, "isn't on main yet");

    git(dir, &["merge", "-q", "--ff-only", "elsewhere"]);
    run(dir, &["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

#[test]
fn done_waits_for_the_live_step_also_from_a_rule() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Deployed change");
    run(dir, &["task", "edit", &id, "--tag", "live-pending"]);
    refused(dir, &id, &format!("{id} waits for its live step"));
    // A person's refusal goes back to them, not onto the ticket (DEV-1070).
    assert!(automation_comments(dir, &id).is_empty());

    // A rule's own update is refused the same way, and says so on the
    // ticket once (DEV-1070).
    run(dir, &["comment", &id, "--question", "Close it?", "--option", "close: Close", "--option", "keep: Keep"]);
    let _ = lotar(dir, &["comment", &id, "--answer", "close"]);
    assert_eq!(status(dir, &id), "Todo");
    // The update also auto-assigns the ticket, so the change names both.
    let notes = automation_comments(dir, &id);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].starts_with("Automation couldn't set status to Done"), "{notes:?}");
    assert!(notes[0].ends_with(&format!(": {id} waits for its live step (automation rule 'Live step first')")), "{notes:?}");

    // Other changes go through, and Done once the live step ran.
    run(dir, &["status", &id, "InProgress"]);
    run(dir, &["task", "edit", &id, "--untag", "live-pending"]);
    run(dir, &["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

#[test]
fn config_validate_keeps_refuse_on_updating() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let out = lotar(dir, &["config", "validate"]);
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));

    std::fs::write(
        tf.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Wrong hook\n      on:\n        updated:\n          refuse: x\n    - name: Wrong action\n      on:\n        updating:\n          refuse: x\n          comment: x\n",
    )
    .unwrap();
    let out = lotar(dir, &["config", "validate"]);
    let report = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!out.status.success(), "{report}");
    assert!(report.contains("Rule 'Wrong hook': refuse works only on updating"), "{report}");
    assert!(report.contains("Rule 'Wrong action' (updating): its only action is refuse"), "{report}");
}

/// DEV-1112: an edit that can't match a refusal rule's other conditions
/// runs no git; a change to Done still asks it.
#[cfg(unix)]
#[test]
fn only_a_change_that_can_be_refused_asks_git() {
    use std::os::unix::fs::PermissionsExt;
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    commit_on(dir, &format!("agent/{id}"), "feature.txt");

    // A `git` that logs its calls before it runs the real one.
    let real = String::from_utf8(Command::new("sh").args(["-c", "command -v git"]).output().unwrap().stdout).unwrap();
    let bin = dir.join("bin");
    let log = dir.join("git.log");
    std::fs::create_dir(&bin).unwrap();
    let wrapper = bin.join("git");
    std::fs::write(&wrapper, format!("#!/bin/sh\necho \"$*\" >> '{}'\nexec '{}' \"$@\"\n", log.display(), real.trim())).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let logged = |args: &[&str]| {
        let _ = std::fs::remove_file(&log);
        let out = common::lotar_cmd().unwrap().current_dir(dir).env("LOTAR_DEFAULT_REPORTER", "mallox").env("PATH", &path).args(args).output().unwrap();
        (out, std::fs::read_to_string(&log).unwrap_or_default())
    };

    for args in [&["task", "edit", &id, "--tag", "docs"][..], &["task", "edit", &id, "--title", "Feature, renamed"], &["status", &id, "InProgress"]] {
        let (out, calls) = logged(args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(!calls.contains("cherry"), "{args:?} asked whether the work landed:\n{calls}");
    }

    let (out, calls) = logged(&["status", &id, "Done"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("isn't on main yet"));
    assert!(calls.contains("cherry"), "{calls}");
    assert_eq!(status(dir, &id), "InProgress");
}

/// DEV-1138: the ticket's agent branch in another repository its comment
/// names, ahead of that repository's main, is work not on main yet, as the
/// merge sees it (DEV-677).
#[test]
fn done_waits_for_the_agent_branch_in_another_repository() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Fix in another repository");
    let other = tempfile::tempdir().unwrap();
    let other = other.path();
    git(other, &["init", "-q"]);
    for (key, value) in [("user.name", "Tests"), ("user.email", "tests@example.com"), ("commit.gpgsign", "false")] {
        git(other, &["config", key, value]);
    }
    git(other, &["commit", "-q", "--allow-empty", "-m", "Initial commit"]);
    commit_on(other, &format!("agent/{id}"), "fix.txt");
    run(dir, &["comment", &id, &format!("The fix is in `{}`.", other.display())]);
    refused(dir, &id, "isn't on main yet");

    git(other, &["merge", "-q", "--ff-only", &format!("agent/{id}")]);
    run(dir, &["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}
