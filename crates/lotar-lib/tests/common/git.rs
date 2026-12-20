//! Run `git` in a test's repository (DEV-1219).

use std::path::Path;

/// Run `git args` in `dir` and return its trimmed stdout; panics with the
/// args and stderr when git fails.
pub fn git(dir: impl AsRef<Path>, args: &[&str]) -> String {
    git_with(dir, args, &[])
}

/// [`git`] with extra environment variables, such as commit dates.
pub fn git_with(dir: impl AsRef<Path>, args: &[&str], envs: &[(&str, &str)]) -> String {
    let dir = dir.as_ref();
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .envs(envs.iter().copied())
        .args(args)
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?} in {}: {}", dir.display(), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// `git init` in `dir` with a test identity and unsigned commits.
pub fn init_repo(dir: impl AsRef<Path>) {
    let dir = dir.as_ref();
    git(dir, &["init", "-q"]);
    for (key, value) in [("user.name", "Test User"), ("user.email", "test@example.com"), ("commit.gpgsign", "false")] {
        git(dir, &["config", key, value]);
    }
}
