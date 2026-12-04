//! DEV-1035: comments write no `comment_added` history marker, yet a commit
//! that only adds a comment still shows in the activity feed, tracked or
//! untracked.
#![cfg(unix)]
use jiff::Timestamp;
use lotar::services::audit_service::AuditService;
use lotar::utils::time;

use crate::common;
use common::TestFixtures;

fn git(root: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git").current_dir(root).env_remove("GIT_DIR").args(args).output().unwrap();
    assert!(out.status.success(), "{:?}", out);
}

fn lotar(root: &std::path::Path, args: &[&str]) {
    let out = common::lotar_cmd().unwrap().current_dir(root).env("LOTAR_DEFAULT_REPORTER", "tester").args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn init_repo(root: &std::path::Path) {
    git(root, &["init", "-q"]);
    git(root, &["config", "user.name", "Dev"]);
    git(root, &["config", "user.email", "dev@example.com"]);
    git(root, &["config", "commit.gpgsign", "false"]);
}

fn comment_items(root: &std::path::Path) -> Vec<lotar::services::audit_service::ActivityFeedItem> {
    let since = Timestamp::now() - time::days(1);
    let until = Timestamp::now() + time::days(1);
    let feed = AuditService::list_activity_feed(root, std::path::Path::new(".tasks"), since, until, None, 200).unwrap();
    feed.into_iter().filter(|item| item.history.iter().any(|entry| entry.changes.iter().any(|change| change.kind == "comment"))).collect()
}

#[test]
fn comment_only_commit_appears_in_tracked_feed() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    init_repo(root);
    lotar(root, &["add", "task", "-p", "DEMO"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "create"]);
    lotar(root, &["comment", "DEMO-1", "a note"]);
    let file = std::fs::read_to_string(root.join(".tasks/DEMO/1.yml")).unwrap();
    assert!(!file.contains("comment_added"), "{file}");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "comment"]);

    let items = comment_items(root);
    assert_eq!(items.len(), 1, "{items:#?}");
    assert_eq!(items[0].message, "comment");
    assert_eq!(items[0].task_id, "DEMO-1");
    let entry = items[0].history.iter().find(|entry| entry.changes.iter().any(|change| change.kind == "comment")).unwrap();
    assert_eq!(entry.actor.as_deref(), Some("tester"));
}

#[test]
fn comment_appears_in_untracked_feed() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    init_repo(root);
    lotar(root, &["add", "task", "-p", "DEMO"]);
    lotar(root, &["comment", "DEMO-1", "a note"]);

    let items = comment_items(root);
    assert_eq!(items.len(), 1, "{items:#?}");
    assert_eq!(items[0].task_id, "DEMO-1");
}
