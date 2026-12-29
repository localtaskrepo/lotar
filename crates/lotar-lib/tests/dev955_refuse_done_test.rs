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
use common::cli::{Run, lotar_in};
use common::git::git;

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

fn lotar(dir: &Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(dir);
    cmd.env("LOTAR_DEFAULT_REPORTER", "mallox");
    cmd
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
    let created: Value = serde_json::from_str(&lotar(dir).stdout_ok(&["--format", "json", "add", title])).unwrap();
    created["task"]["id"].as_str().unwrap().to_string()
}

fn status(dir: &Path, id: &str) -> String {
    let task: Value = serde_json::from_str(&lotar(dir).stdout_ok(&["--format", "json", "show", id])).unwrap();
    let task = task.get("task").unwrap_or(&task);
    task["status"].as_str().unwrap().to_string()
}

/// The texts of the comments automation wrote on `id`.
fn automation_comments(dir: &Path, id: &str) -> Vec<String> {
    let task: Value = serde_json::from_str(&lotar(dir).stdout_ok(&["--format", "json", "show", id])).unwrap();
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
    let out = lotar(dir).output_of(&["status", id, "Done"]);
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

/// Main's newest commit gets the ticket files as they are now, as lotar's
/// merge amends them in.
fn amend_with_ticket_files(root: &Path) {
    git(root, &["add", "-f", ".tasks"]);
    git(root, &["commit", "-q", "--amend", "--no-edit"]);
}

/// DEV-1749: a branch made from main's tip keeps the tip's old copy when
/// main amends ticket files into it. That copy is no work of the ticket,
/// also after main moved on, and a commit on top of it still is.
#[test]
fn an_old_copy_of_an_amended_main_commit_is_no_work() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    let branch = format!("agent/{id}");
    std::fs::write(dir.join("other.txt"), "other\n").unwrap();
    git(dir, &["add", "other.txt"]);
    git(dir, &["commit", "-qm", "Other work"]);
    amend_with_ticket_files(dir);
    git(dir, &["branch", &branch]);
    lotar(dir).stdout_ok(&["comment", &id, "Progress"]);
    amend_with_ticket_files(dir);
    std::fs::write(dir.join("later.txt"), "later\n").unwrap();
    git(dir, &["add", "later.txt"]);
    git(dir, &["commit", "-qm", "Later work"]);
    assert!(git(dir, &["cherry", "HEAD", &branch]).starts_with('+'), "git itself takes the old copy for work");
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");

    lotar(dir).stdout_ok(&["status", &id, "InProgress"]);
    let worktree = tempfile::tempdir().unwrap();
    let path = worktree.path().join("work");
    git(dir, &["worktree", "add", "-q", &path.to_string_lossy(), &branch]);
    std::fs::write(path.join("feature.txt"), "feature\n").unwrap();
    git(&path, &["add", "feature.txt"]);
    git(&path, &["commit", "-qm", "Add feature.txt"]);
    refused(dir, &id, "isn't on main yet");

    git(dir, &["cherry-pick", &branch]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-1749: a commit that differs from main's outside the tasks directory
/// is work main doesn't have, whatever else the two share.
#[test]
fn an_old_copy_that_differs_outside_the_tasks_directory_is_work() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    std::fs::write(dir.join("other.txt"), "other\n").unwrap();
    git(dir, &["add", "other.txt"]);
    git(dir, &["commit", "-qm", "Other work"]);
    amend_with_ticket_files(dir);
    git(dir, &["branch", &format!("agent/{id}")]);
    std::fs::write(dir.join("other.txt"), "changed\n").unwrap();
    git(dir, &["add", "other.txt"]);
    lotar(dir).stdout_ok(&["comment", &id, "Progress"]);
    amend_with_ticket_files(dir);
    refused(dir, &id, "isn't on main yet");
}

#[test]
fn a_ticket_without_work_closes() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Answer a question");
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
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
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-2339: a later commit on main named for the ticket lands its work
/// reworked only when it changes something outside the tasks directory:
/// one with the ticket's uploads doesn't.
#[test]
fn a_commit_of_ticket_uploads_does_not_land_the_work() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    commit_on(dir, &format!("agent/{id}"), "feature.txt");
    let commit_later = |message: &str| {
        let status = Command::new("git").args(["commit", "-qm", message]).env("GIT_COMMITTER_DATE", "2099-01-01T00:00:00Z").current_dir(dir).status().unwrap();
        assert!(status.success());
    };
    git(dir, &["add", "-f", ".tasks"]);
    commit_later(&format!("{id} Ticket uploads"));
    refused(dir, &id, "isn't on main yet");

    std::fs::write(dir.join("feature.txt"), "feature, reworked\n").unwrap();
    git(dir, &["add", "feature.txt"]);
    commit_later(&format!("{id} Feature"));
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

#[test]
fn done_waits_for_the_commits_of_the_newest_hand_off() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Fix");
    let commit = commit_on(dir, "elsewhere", "fix.txt");
    // A hash this repository doesn't have doesn't count.
    lotar(dir).stdout_ok(&["comment", &id, "--commit", "0123abc: in another repository", "Earlier hand-off"]);
    lotar(dir).stdout_ok(&["comment", &id, "--commit", &format!("{commit}: Add fix.txt"), "Hand-off"]);
    refused(dir, &id, "isn't on main yet");

    git(dir, &["merge", "-q", "--ff-only", "elsewhere"]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-1353: a commit a comment names as dropped on purpose (`--dropped`),
/// such as one a review blocked, no longer holds Done back; the hand-off's
/// other commits still do.
#[test]
fn a_dropped_commit_does_not_hold_done_back_but_the_others_do() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Fix");
    let blocked = commit_on(dir, "blocked", "blocked.txt");
    let kept = commit_on(dir, "kept", "kept.txt");
    lotar(dir).stdout_ok(&["comment", &id, "--commit", &format!("{blocked}: Add blocked.txt"), "--commit", &kept, "Hand-off"]);
    lotar(dir).stdout_ok(&["comment", &id, "--dropped", &format!("{}: the review blocked it", &blocked[..7]), "Dropped the blocked commit"]);
    refused(dir, &id, "isn't on main yet");

    git(dir, &["merge", "-q", "--ff-only", "kept"]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-1353: on the agent branch, a dropped commit doesn't count, and the
/// branch's other commits count once main has their change, also squashed
/// together with other work.
#[test]
fn the_agent_branch_lands_without_its_dropped_commit() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    let branch = format!("agent/{id}");
    let dropped = commit_on(dir, &branch, "dropped.txt");
    lotar(dir).stdout_ok(&["comment", &id, "--dropped", &dropped, "Dropped it"]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");

    lotar(dir).stdout_ok(&["status", &id, "InProgress"]);
    git(dir, &["checkout", "-q", &branch]);
    std::fs::write(dir.join("kept.txt"), "kept\n").unwrap();
    git(dir, &["add", "kept.txt"]);
    git(dir, &["commit", "-qm", "Add kept.txt"]);
    git(dir, &["checkout", "-q", "-"]);
    refused(dir, &id, "isn't on main yet");

    // Main gets the kept change squashed with other work, not the dropped one.
    std::fs::write(dir.join("kept.txt"), "kept\n").unwrap();
    std::fs::write(dir.join("other.txt"), "other\n").unwrap();
    git(dir, &["add", "kept.txt", "other.txt"]);
    git(dir, &["commit", "-qm", "Squashed work"]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

#[test]
fn done_waits_for_the_live_step_also_from_a_rule() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Deployed change");
    lotar(dir).stdout_ok(&["task", "edit", &id, "--tag", "live-pending"]);
    refused(dir, &id, &format!("{id} waits for its live step"));
    // A person's refusal goes back to them, not onto the ticket (DEV-1070).
    assert!(automation_comments(dir, &id).is_empty());

    // A rule's own update is refused the same way, and says so on the
    // ticket once (DEV-1070).
    lotar(dir).stdout_ok(&["comment", &id, "--question", "Close it?", "--option", "close: Close", "--option", "keep: Keep"]);
    let _ = lotar(dir).output_of(&["comment", &id, "--answer", "close"]);
    assert_eq!(status(dir, &id), "Todo");
    // The update also auto-assigns the ticket, so the change names both.
    let notes = automation_comments(dir, &id);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].starts_with("Automation couldn't set status to Done"), "{notes:?}");
    assert!(notes[0].ends_with(&format!(": {id} waits for its live step (automation rule 'Live step first')")), "{notes:?}");

    // Other changes go through, and Done once the live step ran.
    lotar(dir).stdout_ok(&["status", &id, "InProgress"]);
    lotar(dir).stdout_ok(&["task", "edit", &id, "--untag", "live-pending"]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

#[test]
fn config_validate_keeps_refuse_on_updating() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let out = lotar(dir).output_of(&["config", "validate"]);
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));

    std::fs::write(
        tf.tasks_root.join("automation.yml"),
        "automation:\n  rules:\n    - name: Wrong hook\n      on:\n        updated:\n          refuse: x\n    - name: Wrong action\n      on:\n        updating:\n          refuse: x\n          comment: x\n",
    )
    .unwrap();
    let out = lotar(dir).output_of(&["config", "validate"]);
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
    lotar(dir).stdout_ok(&["comment", &id, &format!("The fix is in `{}`.", other.display())]);
    refused(dir, &id, "isn't on main yet");

    git(other, &["merge", "-q", "--ff-only", &format!("agent/{id}")]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-1545: in another repository the ticket names, an agent branch that
/// landed amended with another file is on main, without `--dropped`; one
/// with a change main doesn't hold isn't.
#[test]
fn a_branch_that_landed_amended_in_another_repository_does_not_hold_done_back() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let landed_rule = r#"    - name: Close landed work
      when:
        work: { landed: true }
      on:
        commented:
          set: { status: Done }
"#;
    std::fs::write(tf.tasks_root.join("automation.yml"), format!("{RULES}{landed_rule}")).unwrap();
    let id = add(dir, "Fix in another repository");
    let other = tempfile::tempdir().unwrap();
    let other = other.path();
    git(other, &["init", "-q"]);
    for (key, value) in [("user.name", "Tests"), ("user.email", "tests@example.com"), ("commit.gpgsign", "false")] {
        git(other, &["config", key, value]);
    }
    git(other, &["commit", "-q", "--allow-empty", "-m", "Initial commit"]);
    let branch = format!("agent/{id}");
    git(other, &["checkout", "-q", "-b", &branch]);
    write_commit(other, &[("fix.txt", "fix\n"), ("more.txt", "more\n")], "The fix");
    git(other, &["checkout", "-q", "-"]);
    lotar(dir).stdout_ok(&["comment", &id, &format!("The fix is in `{}`.", other.display())]);

    // Main has only a part of it.
    write_commit(other, &[("fix.txt", "fix\n"), ("ticket.yml", "ticket\n")], "A part of the fix");
    refused(dir, &id, "isn't on main yet");
    lotar(dir).stdout_ok(&["comment", &id, "Is it landed?"]);
    assert_ne!(status(dir, &id), "Done");

    std::fs::write(other.join("more.txt"), "more\n").unwrap();
    git(other, &["add", "more.txt"]);
    git(other, &["commit", "-q", "--amend", "-m", "The fix, with the ticket file"]);
    lotar(dir).stdout_ok(&["comment", &id, "Is it landed?"]);
    assert_eq!(status(dir, &id), "Done", "`landed: true` matches");
    lotar(dir).stdout_ok(&["status", &id, "InProgress"]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-1353: kept commits count together, so main may have them squashed
/// although they edit one line one after the other.
#[test]
fn kept_commits_that_edit_one_line_count_squashed() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    let branch = format!("agent/{id}");
    git(dir, &["checkout", "-q", "-b", &branch]);
    let mut dropped = String::new();
    for (file, text) in [("kept.txt", "first\n"), ("discard.txt", "discard\n"), ("kept.txt", "final\n")] {
        std::fs::write(dir.join(file), text).unwrap();
        git(dir, &["add", file]);
        git(dir, &["commit", "-qm", &format!("Write {file}")]);
        if file == "discard.txt" {
            dropped = git(dir, &["rev-parse", "HEAD"]);
        }
    }
    git(dir, &["checkout", "-q", "-"]);
    lotar(dir).stdout_ok(&["comment", &id, "--dropped", &format!("{dropped}: the review blocked it"), "Dropped it"]);
    refused(dir, &id, "isn't on main yet");

    std::fs::write(dir.join("kept.txt"), "final\n").unwrap();
    git(dir, &["add", "kept.txt"]);
    git(dir, &["commit", "-qm", "Squashed work"]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-1353: in another repository the ticket names, a dropped commit on
/// its agent branch doesn't count either; a kept one does until it lands.
#[test]
fn a_dropped_commit_in_another_repository_does_not_hold_done_back() {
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
    let branch = format!("agent/{id}");
    let dropped = commit_on(other, &branch, "dropped.txt");
    lotar(dir).stdout_ok(&["comment", &id, &format!("The fix is in `{}`.", other.display())]);
    refused(dir, &id, "isn't on main yet");
    lotar(dir).stdout_ok(&["comment", &id, "--dropped", &dropped, "Dropped it"]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");

    lotar(dir).stdout_ok(&["status", &id, "InProgress"]);
    git(other, &["checkout", "-q", &branch]);
    std::fs::write(other.join("kept.txt"), "kept\n").unwrap();
    git(other, &["add", "kept.txt"]);
    git(other, &["commit", "-qm", "Add kept.txt"]);
    git(other, &["checkout", "-q", "-"]);
    refused(dir, &id, "isn't on main yet");

    std::fs::write(other.join("kept.txt"), "kept\n").unwrap();
    git(other, &["add", "kept.txt"]);
    git(other, &["commit", "-qm", "Squashed work"]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-1353: a hand-off that names kept commits of the agent branch counts
/// them together with the branch, so main may have them squashed; a
/// hand-off commit outside the branch still counts on its own.
#[test]
fn kept_hand_off_commits_count_squashed_with_the_branch() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    let branch = format!("agent/{id}");
    let extra = commit_on(dir, "extra", "extra.txt");
    git(dir, &["checkout", "-q", "-b", &branch]);
    let mut commits = Vec::new();
    for (file, text) in [("kept.txt", "first\n"), ("discard.txt", "discard\n"), ("kept.txt", "final\n")] {
        std::fs::write(dir.join(file), text).unwrap();
        git(dir, &["add", file]);
        git(dir, &["commit", "-qm", &format!("Write {file}")]);
        commits.push(git(dir, &["rev-parse", "HEAD"]));
    }
    git(dir, &["checkout", "-q", "-"]);
    lotar(dir).stdout_ok(&["comment", &id, "--commit", &commits[0], "--commit", &commits[2], "--commit", &extra, "Hand-off"]);
    lotar(dir).stdout_ok(&["comment", &id, "--dropped", &format!("{}: the review blocked it", commits[1]), "Dropped it"]);

    std::fs::write(dir.join("kept.txt"), "final\n").unwrap();
    git(dir, &["add", "kept.txt"]);
    git(dir, &["commit", "-qm", "Squashed work"]);
    refused(dir, &id, "isn't on main yet");

    git(dir, &["cherry-pick", &extra]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-1353: a dropped commit that changes the line next to a kept change
/// still lets the kept change count once main has it.
#[test]
fn a_dropped_change_next_to_a_kept_one_does_not_hold_done_back() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    let branch = format!("agent/{id}");
    std::fs::write(dir.join("settings.txt"), "color=blue\nsize=small\n").unwrap();
    git(dir, &["add", "settings.txt"]);
    git(dir, &["commit", "-qm", "Add settings"]);
    git(dir, &["checkout", "-q", "-b", &branch]);
    std::fs::write(dir.join("settings.txt"), "color=red\nsize=small\n").unwrap();
    git(dir, &["commit", "-qam", "Red"]);
    let dropped = git(dir, &["rev-parse", "HEAD"]);
    std::fs::write(dir.join("settings.txt"), "color=red\nsize=large\n").unwrap();
    git(dir, &["commit", "-qam", "Large"]);
    git(dir, &["checkout", "-q", "-"]);
    lotar(dir).stdout_ok(&["comment", &id, "--dropped", &dropped, "Dropped it"]);
    refused(dir, &id, "isn't on main yet");

    std::fs::write(dir.join("settings.txt"), "color=blue\nsize=large\n").unwrap();
    git(dir, &["commit", "-qam", "Large on main"]);
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// Commit `files` (name, text) on the checked-out branch and return the commit.
fn write_commit(dir: &Path, files: &[(&str, &str)], message: &str) -> String {
    for (file, text) in files {
        std::fs::write(dir.join(file), text).unwrap();
        git(dir, &["add", file]);
    }
    git(dir, &["commit", "-qm", message]);
    git(dir, &["rev-parse", "HEAD"])
}

/// DEV-1353: a kept commit that changed the lines on both sides of a
/// dropped edit, here writing the dropped text on the next line, may as well
/// have moved that edit as rewritten it: undoing the drop has no single
/// answer, so Done waits until main has the branch's lines as they are.
#[test]
fn a_dropped_edit_a_kept_change_surrounds_holds_done_back() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    let branch = format!("agent/{id}");
    write_commit(dir, &[("settings.txt", "status=old\nstatus=old\n")], "Add settings");
    git(dir, &["checkout", "-q", "-b", &branch]);
    let dropped = write_commit(dir, &[("settings.txt", "status=drop\nstatus=old\n")], "Drop");
    write_commit(dir, &[("settings.txt", "status=keep\nstatus=drop\n")], "Keep");
    git(dir, &["checkout", "-q", "-"]);
    lotar(dir).stdout_ok(&["comment", &id, "--dropped", &dropped, "Dropped it"]);

    write_commit(dir, &[("settings.txt", "status=keep\nstatus=old\n")], "Line 1 on main");
    refused(dir, &id, "isn't on main yet");

    write_commit(dir, &[("settings.txt", "status=keep\nstatus=drop\n")], "Line 2 on main");
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-1353: a dropped commit whose edit a kept commit overwrote and whose
/// other change survives: the kept edit wins, the surviving change is
/// undone, so main with the kept edit only has the work.
#[test]
fn a_dropped_commit_partly_overwritten_by_a_kept_one_does_not_hold_done_back() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    let branch = format!("agent/{id}");
    write_commit(dir, &[("settings.txt", "status=old\n")], "Add settings");
    git(dir, &["checkout", "-q", "-b", &branch]);
    let dropped = write_commit(dir, &[("settings.txt", "status=drop\n"), ("discard.txt", "discard\n")], "Drop");
    write_commit(dir, &[("settings.txt", "status=keep\n")], "Keep");
    git(dir, &["checkout", "-q", "-"]);
    lotar(dir).stdout_ok(&["comment", &id, "--dropped", &dropped, "Dropped it"]);
    refused(dir, &id, "isn't on main yet");

    write_commit(dir, &[("settings.txt", "status=keep\n")], "Keep on main");
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-1353: without a dropped commit, each hand-off commit still counts on
/// its own: an intermediate edit of the agent branch main only has
/// squashed over holds Done back, as before.
#[test]
fn without_a_drop_each_hand_off_commit_counts_on_its_own() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    let branch = format!("agent/{id}");
    git(dir, &["checkout", "-q", "-b", &branch]);
    let first = write_commit(dir, &[("kept.txt", "first\n")], "First");
    write_commit(dir, &[("kept.txt", "final\n")], "Final");
    git(dir, &["checkout", "-q", "-"]);
    lotar(dir).stdout_ok(&["comment", &id, "--commit", &format!("{first}: first edit"), "Hand-off"]);

    write_commit(dir, &[("kept.txt", "final\n")], "Squashed work");
    refused(dir, &id, "isn't on main yet");
}

/// DEV-1384: a dropped deletion next to a kept edit: undoing the drop puts
/// the deleted line back beside the kept edit, so main with both has the
/// work, and main without the kept edit doesn't.
#[test]
fn a_dropped_deletion_next_to_a_kept_edit_does_not_hold_done_back() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let id = add(dir, "Feature");
    let branch = format!("agent/{id}");
    write_commit(dir, &[("settings.txt", "a\nb\nc\n")], "Add settings");
    git(dir, &["checkout", "-q", "-b", &branch]);
    let dropped = write_commit(dir, &[("settings.txt", "a\nc\n")], "Drop b");
    write_commit(dir, &[("settings.txt", "a\nC\n")], "Keep C");
    git(dir, &["checkout", "-q", "-"]);
    lotar(dir).stdout_ok(&["comment", &id, "--dropped", &dropped, "Dropped it"]);
    refused(dir, &id, "isn't on main yet");

    write_commit(dir, &[("settings.txt", "a\nb\nC\n")], "Keep C on main");
    lotar(dir).stdout_ok(&["status", &id, "Done"]);
    assert_eq!(status(dir, &id), "Done");
}

/// DEV-1463: a new ticket goes through the refusal rules too, every set
/// field counting as changed. A refused create writes nothing, its text
/// names the ID the ticket would get, and the ID stays free. A new ticket
/// has no work, so `work: { landed: false }` lets it close.
#[test]
fn creating_a_ticket_runs_the_refusal_rules() {
    let tf = repo();
    let dir = tf.get_temp_path();
    let seed = add(dir, "Seed");
    let next = seed.replace("-1", "-2");
    // A leftover branch of that name isn't the new ticket's work.
    commit_on(dir, &format!("agent/{next}"), "stale.txt");

    let out = lotar(dir).output_of(&["add", "Live change", "--status", "Done", "--tag", "live-pending"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "the create should be refused: {}", String::from_utf8_lossy(&out.stdout));
    assert!(stderr.contains(&format!("{next} waits for its live step (automation rule 'Live step first')")), "{stderr}");
    assert!(!tf.tasks_root.join("QA").join("2.yml").exists());

    // REST and MCP create through the same service.
    let refused = lotar::services::task_service::TaskService::create(
        &mut tf.create_storage(),
        lotar::api_types::TaskCreate { title: "Live change".into(), status: Some("Done".into()), tags: vec!["live-pending".into()], ..Default::default() },
    )
    .expect_err("the create should be refused");
    assert!(refused.to_string().contains(&format!("{next} waits for its live step")), "{refused}");
    assert!(!tf.tasks_root.join("QA").join("2.yml").exists());

    // Not Done, or Done without the tag: created.
    let pending: Value = serde_json::from_str(&lotar(dir).stdout_ok(&["--format", "json", "add", "Pending", "--tag", "live-pending"])).unwrap();
    assert_eq!(pending["task"]["id"], next.as_str());
    let done: Value = serde_json::from_str(&lotar(dir).stdout_ok(&["--format", "json", "add", "Closed", "--status", "Done"])).unwrap();
    assert_eq!(status(dir, done["task"]["id"].as_str().unwrap()), "Done");
}
