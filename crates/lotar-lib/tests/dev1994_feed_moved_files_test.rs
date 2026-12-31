//! DEV-1994: a commit that archives, restores or moves a ticket shows only
//! the entries new in it, not the ticket's whole history again, and a move
//! only under the new ID.
#![cfg(unix)]
use jiff::Timestamp;
use lotar::services::git_history::GitHistory;
use lotar::utils::time;
use std::path::Path;

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};
use common::git::{git, init_repo};

fn lotar(root: &Path, args: &[&str]) {
    let mut cmd = lotar_in(root);
    cmd.env("LOTAR_DEFAULT_REPORTER", "tester");
    cmd.succeeds(args);
}

fn commit(root: &Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", message]);
}

/// The feed's items of one commit, each as `<ID>: <changed fields>`.
fn items(root: &Path, project: Option<&str>, message: &str) -> Vec<String> {
    let since = Timestamp::now() - time::days(1);
    let until = Timestamp::now() + time::days(1);
    let feed = GitHistory::list_activity_feed(root, Path::new(".tasks"), since, until, project, 200).unwrap();
    feed.iter()
        .filter(|item| item.message == message)
        .map(|item| {
            let fields: Vec<&str> = item.history.iter().flat_map(|entry| &entry.changes).map(|change| change.field.as_str()).collect();
            format!("{}: {}", item.task_id, fields.join(" "))
        })
        .collect()
}

/// AB-1 and AB-2 with a priority change and a comment, and CD-1, in commit `c1`.
fn workspace() -> TestFixtures {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    init_repo(root);
    std::fs::create_dir_all(fixtures.tasks_root.join("CD")).unwrap();
    std::fs::create_dir_all(fixtures.tasks_root.join("AB")).unwrap();
    for (title, project) in [("one", "AB"), ("two", "AB"), ("three", "CD")] {
        lotar(root, &["add", title, "-p", project]);
    }
    for id in ["AB-1", "AB-2"] {
        lotar(root, &["priority", id, "High"]);
        lotar(root, &["comment", id, "note"]);
    }
    commit(root, "c1");
    fixtures
}

#[test]
fn archive_restore_and_move_show_only_their_own_entries() {
    let fixtures = workspace();
    let root = fixtures.get_temp_path();
    lotar(root, &["task", "archive", "AB-2"]);
    commit(root, "archive");
    lotar(root, &["task", "unarchive", "AB-2"]);
    commit(root, "restore");
    lotar(root, &["task", "move", "AB-1", "--to", "CD"]);
    commit(root, "move");
    lotar(root, &["task", "move", "CD-2", "--to", "AB"]);
    commit(root, "move back");

    let created = ["AB-2: priority comment_added", "AB-1: priority comment_added"];
    assert_eq!(items(root, None, "c1"), created);
    assert_eq!(items(root, Some("AB"), "c1"), created);
    for project in [None, Some("AB")] {
        assert_eq!(items(root, project, "archive"), ["AB-2: archived"], "{project:?}");
        assert_eq!(items(root, project, "restore"), ["AB-2: unarchived"], "{project:?}");
        assert_eq!(items(root, project, "move back"), ["AB-1: moved"], "{project:?}");
    }
    for project in [None, Some("CD")] {
        assert_eq!(items(root, project, "move"), ["CD-2: moved"], "{project:?}");
    }
    assert!(items(root, Some("AB"), "move").is_empty());
}

#[test]
fn nested_folders_and_several_steps_in_one_commit() {
    let fixtures = workspace();
    let root = fixtures.get_temp_path();
    let project = root.join(".tasks/AB");
    std::fs::create_dir_all(project.join("web")).unwrap();
    std::fs::rename(project.join("1.yml"), project.join("web/1.yml")).unwrap();
    lotar(root, &["status", "AB-1", "Done"]);
    commit(root, "nest");
    assert_eq!(items(root, None, "nest"), ["AB-1: status assignee"]);

    std::fs::create_dir(root.join(".tasks/EF")).unwrap();
    lotar(root, &["add", "four", "-p", "EF"]);
    lotar(root, &["task", "move", "AB-1", "--to", "CD"]);
    lotar(root, &["task", "move", "CD-2", "--to", "EF"]);
    lotar(root, &["task", "archive", "EF-2"]);
    commit(root, "chain");
    for project in [None, Some("EF")] {
        assert_eq!(items(root, project, "chain"), ["EF-2: moved moved archived"], "{project:?}");
    }
}

/// The new file is committed before the old one's removal.
#[test]
fn old_file_left_out_of_the_commit() {
    let fixtures = workspace();
    let root = fixtures.get_temp_path();
    lotar(root, &["task", "archive", "AB-2"]);
    lotar(root, &["task", "move", "AB-1", "--to", "CD"]);
    git(root, &["add", ".tasks/AB/@archive", ".tasks/CD"]);
    git(root, &["commit", "-qm", "new files"]);
    commit(root, "old files");
    assert_eq!(items(root, None, "new files"), ["CD-2: moved", "AB-2: archived"]);
    assert!(items(root, None, "old files").is_empty());
}

#[test]
fn renumbered_copy_shows_only_the_renumbering() {
    let fixtures = workspace();
    let root = fixtures.get_temp_path();
    let project = root.join(".tasks/AB");
    std::fs::create_dir_all(project.join("web")).unwrap();
    std::fs::copy(project.join("1.yml"), project.join("web/1.yml")).unwrap();
    commit(root, "copy");
    lotar(root, &["task", "renumber", "AB-1", "--file", ".tasks/AB/web/1.yml"]);
    commit(root, "renumber");
    assert_eq!(items(root, None, "renumber"), ["AB-3: renumbered"]);
}

#[test]
fn untracked_feed_lists_a_move_once() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    init_repo(root);
    lotar(root, &["add", "one", "-p", "AB"]);
    std::fs::create_dir(root.join(".tasks/CD")).unwrap();
    lotar(root, &["add", "two", "-p", "CD"]);
    lotar(root, &["task", "move", "AB-1", "--to", "CD"]);
    assert_eq!(items(root, None, "Task update for CD-2"), ["CD-2: moved"]);
    assert!(items(root, None, "Task update for AB-1").is_empty());
}
