//! DEV-1338: the activity feed's limit counts items, not commits, so a small
//! limit returns that many of the newest items, and long change values are
//! cut.
#![cfg(unix)]
use jiff::Timestamp;
use lotar::services::audit_service::{ActivityFeedItem, AuditService};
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

fn feed(root: &std::path::Path, limit: usize) -> Vec<ActivityFeedItem> {
    let since = Timestamp::now() - time::days(1);
    let until = Timestamp::now() + time::days(1);
    AuditService::list_activity_feed(root, std::path::Path::new(".tasks"), since, until, None, limit).unwrap()
}

fn key(item: &ActivityFeedItem) -> (String, String) {
    (item.commit.clone(), item.task_id.clone())
}

#[test]
fn limit_counts_items_newest_first() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.name", "Dev"]);
    git(root, &["config", "user.email", "dev@example.com"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    for i in 0..6 {
        lotar(root, &["add", &format!("task {i}"), "-p", "DEMO"]);
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "create"]);
    for status in ["InProgress", "Done"] {
        for i in 1..=6 {
            lotar(root, &["status", &format!("DEMO-{i}"), status]);
        }
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", &format!("bulk {status}")]);
    }

    let all = feed(root, 1000);
    assert_eq!(all.len(), 12, "{all:#?}");
    // Two commits of six items each answer 8: the limit is items, not commits.
    let some = feed(root, 8);
    assert_eq!(some.len(), 8, "{some:#?}");
    assert_eq!(some.iter().map(key).collect::<Vec<_>>(), all[..8].iter().map(key).collect::<Vec<_>>());
    assert!(some[..6].iter().all(|item| item.message == "bulk Done"), "{some:#?}");
}

#[test]
fn long_change_values_are_cut() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.name", "Dev"]);
    git(root, &["config", "user.email", "dev@example.com"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    lotar(root, &["add", "task", "-p", "DEMO"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "create"]);
    let long = "é".repeat(300);
    lotar(root, &["task", "edit", "DEMO-1", "--title", &long]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "retitle"]);

    let items = feed(root, 50);
    let change = items
        .iter()
        .flat_map(|item| &item.history)
        .flat_map(|entry| &entry.changes)
        .find(|change| change.field == "title")
        .unwrap_or_else(|| panic!("no title change: {items:#?}"));
    assert_eq!(change.old.as_deref(), Some("task"));
    let new = change.new.as_deref().unwrap();
    assert_eq!(new.chars().count(), 200, "{new}");
    assert!(new.ends_with('…') && new.starts_with("éé"), "{new}");
}
