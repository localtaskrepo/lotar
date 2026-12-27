//! DEV-1682: without `--project` or `default.project`, `stats` and `changelog` cover the projects of the tasks
//! directory, whatever folder they start in.

use crate::common::cli::{Run, lotar_in};
use crate::common::git::{git, init_repo};
use std::path::{Path, PathBuf};

const AT: &str = "2026-12-02T10:00:00Z";

/// Each command prints the ID or the project of every ticket it covers.
const COMMANDS: [&[&str]; 6] = [
    &["changelog"],
    &["changelog", "HEAD~1"],
    &["stats", "changed", "--since", "1d"],
    &["stats", "churn", "--since", "1d"],
    &["stats", "activity", "--since", "1d", "--group-by", "project"],
    &["stats", "distribution", "--field", "project"],
];

fn write_task(tasks: &Path, project: &str, status: &str) {
    let dir = tasks.join(project);
    std::fs::create_dir_all(&dir).unwrap();
    let text = format!("title: One\nstatus: {status}\npriority: Medium\ntype: Feature\ncreated: {AT}\nmodified: {AT}\n");
    std::fs::write(dir.join("1.yml"), text).unwrap();
}

/// Repository `w1` whose tickets, one per project, have two commits and an uncommitted change.
fn write_w1(root: &Path, config: &str, projects: &[&str]) -> PathBuf {
    let repo = root.join("w1");
    let tasks = repo.join(".tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(tasks.join("config.yml"), config).unwrap();
    init_repo(&repo);
    for (status, commit) in [("Todo", true), ("InProgress", true), ("Done", false)] {
        for project in projects {
            write_task(&tasks, project, status);
        }
        if commit {
            git(&repo, &["add", "."]);
            git(&repo, &["commit", "-q", "-m", status]);
        }
    }
    tasks
}

/// Folders to start in: the workspace, one with another project's manifest, and another repository with tasks.
fn start_folders(root: &Path) -> [PathBuf; 3] {
    let named = root.join("w1/site");
    std::fs::create_dir_all(&named).unwrap();
    std::fs::write(named.join("package.json"), r#"{"name": "elsewhere"}"#).unwrap();
    let w2 = root.join("w2");
    write_task(&w2.join(".tasks"), "OTHER", "Todo");
    init_repo(&w2);
    [root.join("w1"), named, w2]
}

/// Every command, with `extra` arguments and `env`, covers exactly `covered` of the projects PL and QA.
fn assert_covers(cwd: &Path, tasks: &Path, extra: &[&str], env: &[(&str, &str)], covered: &[&str]) {
    let root = tasks.ancestors().nth(2).unwrap().to_str().unwrap();
    for args in COMMANDS {
        let text = lotar_in(cwd).envs(env.iter().copied()).arg("--tasks-dir").arg(tasks).args(extra).text_ok(args);
        // A warning names the temp folder, whose random name can hold `PL` or `QA`.
        let text = text.replace(root, "");
        for project in ["PL", "QA"] {
            let expected = covered.contains(&project);
            assert_eq!(text.contains(project), expected, "lotar {extra:?} {args:?} in {} with {env:?}, {project}: {text}", cwd.display());
        }
    }
}

mod git_required {
    use super::*;

    #[test]
    fn the_only_project_of_the_tasks_directory_is_used() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let tasks = write_w1(temp.path(), "{}\n", &["PL"]);
        for cwd in start_folders(temp.path()) {
            assert_covers(&cwd, &tasks, &[], &[], &["PL"]);
            let json = lotar_in(&cwd).arg("--tasks-dir").arg(&tasks).json_ok(&["--format", "json", "stats", "changed"]);
            assert_eq!(json["project"], "PL", "{json}");
            // A bare number is a ticket of that project too.
            let history = lotar_in(&cwd).arg("--tasks-dir").arg(&tasks).text_ok(&["task", "history", "1"]);
            assert!(history.contains("InProgress"), "{history}");
        }
    }

    #[test]
    fn several_projects_are_all_covered() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let tasks = write_w1(temp.path(), "{}\n", &["PL", "QA"]);
        for cwd in start_folders(temp.path()) {
            assert_covers(&cwd, &tasks, &[], &[], &["PL", "QA"]);
            assert_covers(&cwd, &tasks, &["--project", "QA"], &[], &["QA"]);
            for var in ["LOTAR_PROJECT", "LOTAR_DEFAULT_PROJECT"] {
                assert_covers(&cwd, &tasks, &[], &[(var, "QA")], &["QA"]);
            }
        }
    }

    #[test]
    fn the_default_project_wins_over_the_projects_found() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let tasks = write_w1(temp.path(), "default:\n  project: QA\n", &["PL", "QA"]);
        for cwd in start_folders(temp.path()) {
            assert_covers(&cwd, &tasks, &[], &[], &["QA"]);
            assert_covers(&cwd, &tasks, &["--project", "PL"], &[], &["PL"]);
        }
    }

    /// DEV-1707: the scope is the default project `lotar add` uses: `--config`, environment, home, then the tasks directory.
    #[test]
    fn the_default_project_follows_the_configuration_precedence() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let tasks = write_w1(temp.path(), "default:\n  project: PL\n", &["PL", "QA"]);
        let cwd = temp.path().join("w1");
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".lotar"), "default:\n  project: QA\n").unwrap();
        let home = home.to_str().unwrap();
        let with_home = [("LOTAR_IGNORE_HOME_CONFIG", "0"), ("LOTAR_TEST_MODE", "0"), ("HOME", home), ("USERPROFILE", home)];
        let home_and_env = [&with_home[..], &[("LOTAR_PROJECT", "PL")]].concat();
        type Case<'a> = (&'a [&'a str], &'a [(&'a str, &'a str)], &'a str);
        let cases: [Case; 10] = [
            (&[], &[], "PL"),
            (&[], &[("LOTAR_PROJECT", "QA")], "QA"),
            (&[], &[("LOTAR_DEFAULT_PROJECT", "QA")], "QA"),
            (&["--config", "default.project=QA"], &[("LOTAR_PROJECT", "PL")], "QA"),
            (&[], &with_home, "QA"),
            (&[], &home_and_env, "PL"),
            // DEV-2029: a blank variable counts as not set.
            (&[], &[("LOTAR_PROJECT", "")], "PL"),
            (&[], &[("LOTAR_PROJECT", "  ")], "PL"),
            (&[], &[("LOTAR_DEFAULT_PROJECT", "")], "PL"),
            (&[], &[("LOTAR_PROJECT", ""), ("LOTAR_DEFAULT_PROJECT", "QA")], "QA"),
        ];
        for (extra, env, project) in cases {
            let add = lotar_in(&cwd).envs(env.iter().copied()).arg("--tasks-dir").arg(&tasks).args(extra).text_ok(&["add", "New", "--dry-run"]);
            assert!(add.contains(project), "lotar {extra:?} add with {env:?}, {project}: {add}");
            assert_covers(&cwd, &tasks, extra, env, &[project]);
        }
    }

    /// DEV-1707: a config that fails validation keeps its default project, so the report doesn't widen to every project.
    #[test]
    fn an_invalid_done_policy_keeps_the_default_project() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let tasks = write_w1(temp.path(), "default:\n  project: PL\nissue:\n  done_states: [Nope]\n", &["PL", "QA"]);
        let changelog = lotar_in(temp.path().join("w1")).arg("--tasks-dir").arg(&tasks).text_ok(&["changelog"]);
        assert!(changelog.contains("PL") && !changelog.contains("QA"), "{changelog}");
    }
}
