//! DEV-1656: commands and routes that read git history use the repository that holds the tasks directory, not the
//! one of the folder they start in.

use super::cli_serve_features_test::{HUB_ARGS, hub_json, hub_workspace, spawn_serve};
use crate::common::cli::{Run, lotar_in};
use crate::common::git::{git, git_with, init_repo};
use std::path::{Path, PathBuf};

const ROUTES: [&str; 3] = ["/api/tasks/history?id=PL-1", "/api/activity/feed", "/api/activity/series?group=author"];

const AT: &str = "2026-12-02T10:00:00Z";

/// One change-log entry: the activity feed lists commits that add one.
fn history(status: &str) -> String {
    format!("history:\n- at: {AT}\n  actor: tester\n  changes:\n  - field: status\n    old: Draft\n    new: {status}\n")
}

fn write_task(tasks: &Path, number: u32, title: &str, status: &str) {
    let dir = tasks.join("PL");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(tasks.join("config.yml"), "default:\n  project: PL\n").unwrap();
    std::fs::write(dir.join("config.yml"), "project:\n  name: Plain\n").unwrap();
    let text = format!("title: {title}\nstatus: {status}\npriority: Medium\ntype: Feature\ncreated: {AT}\nmodified: {AT}\n{}", history(status));
    std::fs::write(dir.join(format!("{number}.yml")), text).unwrap();
}

fn commit_all(repo: &Path, author: &str, message: &str) {
    git(repo, &["add", "."]);
    git_with(repo, &["commit", "-q", "-m", message], &[("GIT_AUTHOR_NAME", author)]);
}

/// Repository `w1` with the tasks in `plain/.tasks`: PL-1 has two commits, PL-2 an uncommitted change.
fn write_w1(root: &Path) -> PathBuf {
    let repo = root.join("w1");
    let tasks = repo.join("plain/.tasks");
    write_task(&tasks, 1, "One", "Todo");
    write_task(&tasks, 2, "Two", "Todo");
    init_repo(&repo);
    commit_all(&repo, "First Author", "add tasks");
    write_task(&tasks, 1, "One", "Done");
    commit_all(&repo, "First Author", "finish one");
    write_task(&tasks, 2, "Two", "Done");
    tasks
}

/// Repository `w2`, which has tasks of its own under the same IDs.
fn write_w2(root: &Path) -> PathBuf {
    let repo = root.join("w2");
    write_task(&repo.join(".tasks"), 1, "Other", "Todo");
    init_repo(&repo);
    commit_all(&repo, "Second Author", "other tasks");
    repo
}

fn mkdir(path: PathBuf) -> PathBuf {
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// The history commands, each with a text its answer about `w1` contains.
fn history_commands(first_commit: &str) -> Vec<(Vec<&str>, &'static str)> {
    vec![
        (vec!["task", "history", "PL-1"], "finish one"),
        (vec!["task", "diff", "PL-1"], "+status: Done"),
        (vec!["task", "diff", "PL-1", "--fields"], "Done"),
        (vec!["task", "history-field", "status", "PL-1"], "Done"),
        (vec!["task", "at", "PL-1", first_commit], "title: One"),
        (vec!["changelog"], "PL-2"),
        (vec!["changelog", "HEAD~1"], "PL-1"),
        (vec!["stats", "changed", "--since", "1d"], "PL-1"),
        (vec!["stats", "churn", "--since", "1d"], "PL-1"),
        (vec!["stats", "authors", "--since", "1d"], "First Author"),
        (vec!["stats", "activity", "--since", "1d", "--group-by", "author"], "First Author"),
        (vec!["stats", "time-in-status", "--since", "1d"], "PL-1"),
        (vec!["stats", "status", "PL-1", "--time-in-status", "--since", "1d"], "PL-1"),
        (vec!["stats", "effort", "--by", "status", "--since", "1d", "--transitions", "Done"], "Done"),
    ]
}

/// Every history command, started in `cwd`, answers about `w1`.
fn assert_reads_w1(cwd: &Path, tasks: &Path, first_commit: &str) {
    for (args, expected) in history_commands(first_commit) {
        let text = lotar_in(cwd).arg("--tasks-dir").arg(tasks).text_ok(&args);
        assert!(text.contains(expected), "lotar {args:?} in {} with {}: {text}", cwd.display(), tasks.display());
        assert!(!text.contains("Second Author") && !text.contains("Other"), "lotar {args:?} read the folder's own repository: {text}");
    }
}

/// `lotar serve`, started in `cwd`, answers the history routes about `w1`.
fn assert_serves_w1(cwd: &Path, tasks: &Path) {
    let mut args = vec!["--tasks-dir", tasks.to_str().unwrap()];
    args.extend(HUB_ARGS);
    let mut serve = spawn_serve(cwd, &args);
    for route in ROUTES {
        let text = hub_json(&serve, "GET", route, None, 200).to_string();
        assert!(text.contains("First Author") && !text.contains("Second Author"), "{route} in {}: {text}", cwd.display());
    }
    serve.stop();
}

mod git_required {
    use super::*;

    #[test]
    fn history_commands_read_the_repository_of_the_tasks_directory() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let tasks = write_w1(temp.path());
        let repo = temp.path().join("w1");
        let first = git(&repo, &["rev-parse", "HEAD~1"]);
        for cwd in [repo, write_w2(temp.path()), mkdir(temp.path().join("outside"))] {
            assert_reads_w1(&cwd, &tasks, &first);
        }
    }

    #[test]
    fn history_routes_read_the_repository_of_the_tasks_directory() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let tasks = write_w1(temp.path());
        for cwd in [write_w2(temp.path()), mkdir(temp.path().join("outside"))] {
            assert_serves_w1(&cwd, &tasks);
        }
    }

    /// Tasks outside git get the "no repository" answer, also when the current folder is in a repository.
    #[test]
    fn tasks_outside_git_have_no_history() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let tasks = temp.path().join("loose/.tasks");
        write_task(&tasks, 1, "One", "Todo");
        for cwd in [write_w2(temp.path()), temp.path().join("loose")] {
            for (args, _) in history_commands("HEAD") {
                let (ok, text) = lotar_in(&cwd).arg("--tasks-dir").arg(&tasks).text(&args);
                let (expected_ok, expected) = match (args[0], args[1..].contains(&"effort")) {
                    ("task", _) => (false, "Not in a git repository"),
                    ("changelog", _) => (true, "Not a git repository. No changelog."),
                    (_, true) => (false, "Not in a git repository; --transitions requires git history"),
                    _ => (true, "Not in a git repository; returning empty set"),
                };
                assert_eq!(ok, expected_ok, "lotar {args:?} in {}: {text}", cwd.display());
                assert!(text.contains(expected), "lotar {args:?} in {}: {text}", cwd.display());
            }
            let mut args = vec!["--tasks-dir", tasks.to_str().unwrap()];
            args.extend(HUB_ARGS);
            let mut serve = spawn_serve(&cwd, &args);
            for route in ROUTES {
                let error = hub_json(&serve, "GET", route, None, 400);
                assert_eq!(error["error"]["message"], "Not inside a git repository", "{route}");
            }
            serve.stop();
        }
    }

    /// A tasks directory that is a repository itself is at that repository's root.
    #[test]
    fn a_tasks_directory_can_be_the_repository() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let tasks = temp.path().join("own/.tasks");
        write_task(&tasks, 1, "One", "Todo");
        write_task(&tasks, 2, "Two", "Todo");
        init_repo(&tasks);
        commit_all(&tasks, "First Author", "add tasks");
        write_task(&tasks, 1, "One", "Done");
        commit_all(&tasks, "First Author", "finish one");
        write_task(&tasks, 2, "Two", "Done");
        let first = git(&tasks, &["rev-parse", "HEAD~1"]);
        assert_reads_w1(&temp.path().join("own"), &tasks, &first);
        assert_serves_w1(&temp.path().join("own"), &tasks);
    }

    #[test]
    fn a_linked_worktree_reads_its_own_checkout() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        write_w1(temp.path());
        let linked = temp.path().join("linked");
        git(temp.path().join("w1"), &["worktree", "add", "-q", linked.to_str().unwrap()]);
        let tasks = linked.join("plain/.tasks");
        write_task(&tasks, 1, "One", "InProgress");
        commit_all(&linked, "First Author", "only in the worktree");
        let args = ["task", "history", "PL-1"];
        for cwd in [linked, write_w2(temp.path())] {
            let text = lotar_in(&cwd).arg("--tasks-dir").arg(&tasks).text_ok(&args);
            assert!(text.contains("only in the worktree") && text.contains("add tasks"), "{text}");
        }
        let main = lotar_in(temp.path()).arg("--tasks-dir").arg(temp.path().join("w1/plain/.tasks")).text_ok(&args);
        assert!(!main.contains("only in the worktree"), "{main}");
    }

    /// The link's target decides, whether the link is the tasks directory or a folder above it.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_tasks_path_reads_the_repository_it_points_into() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let tasks = write_w1(temp.path());
        let repo = temp.path().join("w1");
        let first = git(&repo, &["rev-parse", "HEAD~1"]);
        let w2 = write_w2(temp.path());
        let to_tasks = w2.join("linked-tasks");
        std::os::unix::fs::symlink(&tasks, &to_tasks).unwrap();
        let to_repo = temp.path().join("linked-repo");
        std::os::unix::fs::symlink(&repo, &to_repo).unwrap();
        for link in [to_tasks, to_repo.join("plain/.tasks")] {
            for cwd in [&repo, &w2] {
                assert_reads_w1(cwd, &link, &first);
            }
            assert_serves_w1(&w2, &link);
        }
    }

    #[test]
    fn a_hub_reads_the_repository_of_the_served_folder() {
        crate::common::require_git();
        let (_temp, primary, second) = hub_workspace();
        for (repo, author, file) in [(&primary, "First Author", "FIRST/1.yml"), (&second, "Second Author", "SECOND/1.yml")] {
            let file = repo.join(".tasks").join(file);
            let text = std::fs::read_to_string(&file).unwrap();
            std::fs::write(&file, text + &history("Todo")).unwrap();
            init_repo(repo);
            commit_all(repo, author, "add tasks");
        }
        let mut serve = spawn_serve(&primary, HUB_ARGS);
        for (project, author) in [("FIRST", "First Author"), ("SECOND", "Second Author")] {
            for route in [
                format!("/api/tasks/history?id={project}-1&project={project}"),
                format!("/api/activity/feed?project={project}"),
                format!("/api/activity/series?group=author&project={project}"),
            ] {
                let text = hub_json(&serve, "GET", &route, None, 200).to_string();
                assert!(text.contains(author), "{route}: {text}");
            }
        }
        serve.stop();
    }

    #[test]
    fn hooks_install_acts_on_the_current_folder() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let tasks = write_w1(temp.path());
        let w2 = write_w2(temp.path());
        std::fs::create_dir_all(w2.join(".githooks")).unwrap();
        std::fs::write(w2.join(".githooks/pre-commit"), "#!/bin/sh\n").unwrap();
        lotar_in(&w2).arg("--tasks-dir").arg(&tasks).text_ok(&["git", "hooks", "install"]);
        assert!(git(&w2, &["config", "--local", "--list"]).contains("core.hookspath="));
        assert!(!git(temp.path().join("w1"), &["config", "--local", "--list"]).contains("core.hookspath="));
    }
}
