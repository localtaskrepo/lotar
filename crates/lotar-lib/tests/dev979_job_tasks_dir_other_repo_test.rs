//! DEV-979: in an agent job, `lotar add` run in another repository's checkout
//! filed into the job's repository, because the job's `LOTAR_TASKS_DIR` won
//! over that repository's own `.tasks` (STD-479 instead of a STAF ticket).

use crate::common;
use common::TestFixtures;
use std::fs;
use std::path::Path;
use std::process::Command;

fn repo(dir: &Path, prefix: &str) {
    fs::create_dir_all(dir.join(".git")).unwrap();
    fs::create_dir_all(dir.join(".tasks")).unwrap();
    fs::write(dir.join(".tasks/config.yml"), format!("default:\n  project: {prefix}\n")).unwrap();
}

/// `lotar add` in `cwd` with the environment a job in `job_repo` gets.
fn add_in_job(cwd: &Path, job_repo: &Path, workspace_root: bool, title: &str) {
    let mut cmd = Command::new(common::lotar_bin());
    cmd.current_dir(cwd)
        .env_remove("LOTAR_TEST_MODE")
        .env_remove("RUST_TEST_THREADS")
        .env_remove("LOTAR_IGNORE_ENV_TASKS_DIR")
        .env_remove("LOTAR_WORKSPACE_ROOT")
        .env("LOTAR_TASKS_DIR", job_repo.join(".tasks"))
        .env("LOTAR_IGNORE_HOME_CONFIG", "1")
        .env("LOTAR_AGENT_QUEUE_DISABLE_WORKER", "1")
        .env("LOTAR_DEFAULT_REPORTER", "tester")
        .env("LOTAR_TEST_SILENT", "1");
    if workspace_root {
        cmd.env("LOTAR_WORKSPACE_ROOT", job_repo);
    }
    let out = cmd.args(["add", title]).output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

fn tickets(repo: &Path, prefix: &str) -> usize {
    let Ok(entries) = fs::read_dir(repo.join(".tasks").join(prefix)) else {
        return 0;
    };
    entries
        .filter(|entry| entry.as_ref().is_ok_and(|entry| entry.file_name() != "config.yml" && entry.path().extension().is_some_and(|ext| ext == "yml")))
        .count()
}

#[test]
fn a_job_files_into_the_repository_its_command_runs_in() {
    let fixtures = TestFixtures::new();
    let root = fs::canonicalize(fixtures.get_temp_path()).unwrap();
    let job_repo = root.join("standards");
    let other_repo = root.join("staff");
    repo(&job_repo, "STD");
    repo(&other_repo, "STAF");

    // A worktree of the job's repository keeps the job's tasks folder.
    let worktree = root.join("worktree");
    repo(&worktree, "STD");
    fs::remove_dir_all(worktree.join(".git")).unwrap();
    let worktree_git = job_repo.join(".git/worktrees/worktree");
    fs::create_dir_all(&worktree_git).unwrap();
    fs::write(worktree_git.join("commondir"), "../..\n").unwrap();
    fs::write(worktree.join(".git"), format!("gitdir: {}\n", worktree_git.display())).unwrap();

    add_in_job(&other_repo, &job_repo, true, "Finding in staff");
    assert_eq!((tickets(&other_repo, "STAF"), tickets(&job_repo, "STD")), (1, 0), "another repository files into its own .tasks");

    add_in_job(&worktree, &job_repo, true, "Finding in the job's repository");
    assert_eq!((tickets(&job_repo, "STD"), tickets(&worktree, "STD")), (1, 0), "the job's worktree files into the main checkout");

    // A LOTAR_TASKS_DIR a person sets (no LOTAR_WORKSPACE_ROOT) still wins.
    add_in_job(&other_repo, &job_repo, false, "Set by hand");
    assert_eq!((tickets(&job_repo, "STD"), tickets(&other_repo, "STAF")), (2, 1));
}
