//! DEV-1840: with an untracked tasks folder, the activity feed puts a change
//! under the closest commit that names the ticket's whole ID, else under one
//! close in time.
#![cfg(unix)]
use lotar::services::git_history::GitHistory;
use lotar::utils::time;

use crate::common;
use common::TestFixtures;
use common::git::{git, git_with, init_repo};

const NO_COMMIT: &str = "Task update for ABC-1";
const CHANGED: &str = "2026-12-25T12:00:00Z";

/// The message and date the feed shows for one change of ABC-1 (earlier
/// OLD-1) by alice at [`CHANGED`], given commits as (author, date, message).
fn feed_commit(commits: &[(&str, &str, &str)]) -> (String, String) {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    init_repo(root);
    std::fs::create_dir_all(root.join(".tasks/ABC")).unwrap();
    std::fs::write(
        root.join(".tasks/ABC/1.yml"),
        format!(
            "title: One\nstatus: InProgress\nmoved_from: [OLD-1]\nhistory:\n- at: {CHANGED}\n  actor: alice\n  changes:\n  - field: status\n    old: Todo\n    new: InProgress\n"
        ),
    )
    .unwrap();
    for (author, date, message) in commits {
        let author = format!("{author} <{author}@example.com>");
        let dates = [("GIT_AUTHOR_DATE", *date), ("GIT_COMMITTER_DATE", *date)];
        git_with(root, &["commit", "-q", "--allow-empty", "--author", &author, "-m", message], &dates);
    }
    assert_eq!(git(root, &["ls-files"]), "");

    let at = |text: &str| time::parse_rfc3339(text).unwrap();
    let (since, until) = (at("2026-12-01T00:00:00Z"), at("2026-12-31T00:00:00Z"));
    let feed = GitHistory::list_activity_feed(root, std::path::Path::new(".tasks"), since, until, None, 200).unwrap();
    assert_eq!(feed.len(), 1, "{feed:#?}");
    assert_eq!(feed[0].task_id, "ABC-1");
    (feed[0].message.clone(), feed[0].date.to_string())
}

#[test]
fn commit_naming_a_longer_id_is_not_the_tickets() {
    for message in ["ABC-12 Fix the twelfth thing", "XABC-1 fix", "X-ABC-1 fix", "ÉABC-1 fix", "ABC-1a fix", "OLD-12 fix", "XOLD-1 fix"] {
        let shown = feed_commit(&[("ann", "2026-12-20T10:00:00Z", message)]);
        assert_eq!(shown, (NO_COMMIT.to_string(), CHANGED.to_string()), "{message}");
    }
}

#[test]
fn commit_naming_the_whole_id_is_the_tickets() {
    let messages = ["ABC-1", "ABC-1: fix", "Fix it (ABC-1)", "Fix ABC-1.", "Fix abc-1", "ABC-1-fix", "ABC-12 and ABC-1", "OLD-1: fix", "Fix old-1"];
    for message in messages {
        let date = "2026-12-20T10:00:00Z";
        assert_eq!(feed_commit(&[("ann", date, message)]), (message.to_string(), date.to_string()));
    }
}

#[test]
fn closest_commit_naming_the_ticket_wins() {
    let commits = [
        ("ann", "2026-12-20T10:00:00Z", "ABC-1 far before"),
        ("ann", "2026-12-24T10:00:00Z", "ABC-1 closest"),
        ("alice", "2026-12-25T12:01:00Z", "ABC-12 same author, a minute later"),
        ("ann", "2026-12-28T10:00:00Z", "ABC-1 far after"),
    ];
    assert_eq!(feed_commit(&commits).0, "ABC-1 closest");
}

#[test]
fn without_a_named_commit_the_same_author_within_ten_minutes_wins() {
    let commits = [("alice", "2026-12-25T11:50:00Z", "By alice"), ("ann", "2026-12-25T12:01:00Z", "By ann")];
    assert_eq!(feed_commit(&commits).0, "By alice");
    assert_eq!(feed_commit(&[("alice", "2026-12-25T11:49:59Z", "By alice")]).0, NO_COMMIT);
}

#[test]
fn without_a_named_commit_or_author_any_commit_within_five_minutes_counts() {
    let commits = [("ann", "2026-12-25T11:55:00Z", "Five minutes"), ("ann", "2026-12-25T12:04:00Z", "Four minutes")];
    assert_eq!(feed_commit(&commits).0, "Four minutes");
    assert_eq!(feed_commit(&commits[..1]).0, "Five minutes");
    assert_eq!(feed_commit(&[("ann", "2026-12-25T11:54:59Z", "Too early")]).0, NO_COMMIT);
}
