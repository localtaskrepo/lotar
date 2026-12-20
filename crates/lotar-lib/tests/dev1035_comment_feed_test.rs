//! DEV-1035: comments write no `comment_added` history marker, yet a commit
//! that only adds a comment still shows in the activity feed, tracked or
//! untracked.
#![cfg(unix)]
use jiff::Timestamp;
use lotar::services::audit_service::AuditService;
use lotar::utils::time;

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};
use common::git::{git, init_repo};

fn lotar(root: &std::path::Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(root);
    cmd.env("LOTAR_DEFAULT_REPORTER", "tester");
    cmd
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
    lotar(root).succeeds(&["add", "task", "-p", "DEMO"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "create"]);
    lotar(root).succeeds(&["comment", "DEMO-1", "a note"]);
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
    lotar(root).succeeds(&["add", "task", "-p", "DEMO"]);
    lotar(root).succeeds(&["comment", "DEMO-1", "a note"]);

    let items = comment_items(root);
    assert_eq!(items.len(), 1, "{items:#?}");
    assert_eq!(items[0].task_id, "DEMO-1");
}
