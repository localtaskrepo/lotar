//! DEV-270: hard delete leaves no sprint memberships for a reused number,
//! nested workspaces sharing a prefix don't allocate one ID twice, and a
//! number stored twice can be renumbered.
#![cfg(unix)]

use crate::common;
use common::TestFixtures;
use common::cli::{Run, lotar_in};
use common::git::git;

fn lotar(dir: &std::path::Path) -> assert_cmd::Command {
    let mut cmd = lotar_in(dir);
    cmd.env("LOTAR_DEFAULT_REPORTER", "tester");
    cmd
}

#[test]
fn hard_delete_drops_sprint_memberships_and_warns_about_reuse() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    for title in ["a", "b", "c"] {
        lotar(root).text_ok(&["add", title, "-p", "HD"]);
    }
    lotar(root).text_ok(&["sprint", "create", "--label", "One"]);
    lotar(root).text_ok(&["sprint", "add", "--sprint", "1", "HD-3"]);
    let out = lotar(root).text_ok(&["task", "delete", "HD-3", "--hard", "--yes"]);
    assert!(out.contains("removed from sprint(s) #1"), "{out}");
    assert!(out.contains("gets this ID again"), "{out}");
    let sprint = std::fs::read_to_string(root.join(".tasks/@sprints/1.yml")).unwrap();
    assert!(!sprint.contains("HD-3"), "{sprint}");

    lotar(root).text_ok(&["add", "brand new", "-p", "HD"]);
    let shown = lotar(root).text_ok(&["show", "HD-3", "--format", "json"]);
    let value: serde_json::Value = serde_json::from_str(shown.trim()).unwrap();
    let sprints = value["task"]["sprints"].as_array().or_else(|| value["sprints"].as_array()).cloned().unwrap_or_default();
    assert!(sprints.is_empty(), "{shown}");
}

#[test]
fn nested_workspaces_sharing_a_prefix_get_distinct_ids() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    lotar(root).text_ok(&["add", "root task", "-p", "DEV"]);
    let pkg = root.join("pkg");
    std::fs::create_dir_all(pkg.join(".tasks")).unwrap();
    let out = lotar(&pkg).text_ok(&["--tasks-dir", ".tasks", "add", "pkg task", "-p", "DEV"]);
    assert!(out.contains("DEV-2"), "{out}");
    let out = lotar(root).text_ok(&["add", "root again", "-p", "DEV"]);
    assert!(out.contains("DEV-3"), "{out}");
    // From the root, every ID resolves to exactly one task.
    for id in ["DEV-1", "DEV-2", "DEV-3"] {
        lotar(root).text_ok(&["show", id]);
    }
}

#[test]
fn renumber_resolves_a_number_stored_twice() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    lotar(root).text_ok(&["add", "first", "-p", "DUP"]);
    lotar(root).text_ok(&["add", "second", "-p", "DUP"]);
    let copy = root.join(".tasks/DUP/merged/1.yml");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    let original = std::fs::read_to_string(root.join(".tasks/DUP/1.yml")).unwrap();
    std::fs::write(&copy, original.replace("title: first", "title: their first")).unwrap();

    // A single copy is not renumbered; a duplicate needs --file.
    let single = lotar(root).output_of(&["task", "renumber", "DUP-2"]);
    assert!(!single.status.success());
    assert!(String::from_utf8_lossy(&single.stderr).contains("one file"));
    let unnamed = lotar(root).output_of(&["task", "renumber", "DUP-1"]);
    assert!(!unnamed.status.success());
    assert!(String::from_utf8_lossy(&unnamed.stderr).contains("--file"));

    let preview = lotar(root).text_ok(&["task", "renumber", "DUP-1", "--file", ".tasks/DUP/merged/1.yml", "-n"]);
    assert!(preview.contains("DUP-3"), "{preview}");
    assert!(copy.exists());

    lotar(root).text_ok(&["task", "renumber", "DUP-1", "--file", ".tasks/DUP/merged/1.yml"]);
    assert!(!copy.exists());
    let renumbered = std::fs::read_to_string(root.join(".tasks/DUP/merged/3.yml")).unwrap();
    assert!(renumbered.contains("their first"), "{renumbered}");
    assert!(renumbered.contains("renumbered"), "{renumbered}");

    let shown = lotar(root).text_ok(&["show", "DUP-1"]);
    assert!(shown.contains("first") && !shown.contains("their first"), "{shown}");
    lotar(root).text_ok(&["status", "DUP-1", "InProgress"]);
    let shown = lotar(root).text_ok(&["show", "DUP-3"]);
    assert!(shown.contains("their first"), "{shown}");
}

// DEV-802: a worktree's .tasks copy predates tickets added in the main
// checkout; a ticket filed in the worktree must not reuse their IDs, and
// one the main checkout files next must not reuse the worktree's.
// DEV-825: a worktree added with --relative-paths counts too.
#[test]
fn checkouts_of_one_repository_get_distinct_ids() {
    let fixtures = TestFixtures::new();
    let root = fixtures.get_temp_path();
    let main = root.join("main");
    std::fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    lotar(&main).text_ok(&["add", "first", "-p", "DEV"]);
    git(&main, &["add", "-A"]);
    git(&main, &["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", "first"]);
    let worktree = root.join("worktrees/DEV-1");
    git(&main, &["worktree", "add", "-q", "-b", "agent/DEV-1", worktree.to_str().unwrap()]);

    let out = lotar(&main).text_ok(&["add", "only in main", "-p", "DEV"]);
    assert!(out.contains("DEV-2"), "{out}");
    let out = lotar(&worktree).text_ok(&["add", "filed in the worktree", "-p", "DEV"]);
    assert!(out.contains("DEV-3"), "{out}");
    let out = lotar(&main).text_ok(&["add", "main again", "-p", "DEV"]);
    assert!(out.contains("DEV-4"), "{out}");

    let relative = root.join("worktrees/DEV-2");
    git(&main, &["worktree", "add", "-q", "--relative-paths", "-b", "agent/DEV-2", relative.to_str().unwrap()]);
    let out = lotar(&relative).text_ok(&["add", "filed in the relative worktree", "-p", "DEV"]);
    assert!(out.contains("DEV-5"), "{out}");
    let out = lotar(&worktree).text_ok(&["add", "worktree again", "-p", "DEV"]);
    assert!(out.contains("DEV-6"), "{out}");
}
