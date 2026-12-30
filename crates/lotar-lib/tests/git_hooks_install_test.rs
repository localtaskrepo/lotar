use crate::common::cli::{Run, silent_in};
use crate::common::git::git;
use predicates::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

fn copy_dir_all(src: &Path, dst: &Path) {
    assert!(src.exists(), "source directory '{}' does not exist", src.display());

    fs::create_dir_all(dst).expect("failed to create destination directory");
    for entry in fs::read_dir(src).expect("failed to read source directory") {
        let entry = entry.expect("failed to list entry");
        let ty = entry.file_type().expect("failed to get file type");
        let src_path = entry.path();
        let dest_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&src_path, &dest_path);
        } else if ty.is_file() {
            fs::copy(&src_path, &dest_path).expect("failed to copy file");
        }
    }
}

/// Tests that need a real Git repository (see `common::require_git`).
/// The `git_required` module path is what the gitless nextest profile
/// excludes when the runtime Git capability probe fails (DEV-79).
mod git_required {
    use super::*;

    #[test]
    fn installs_git_hooks_and_sets_config() {
        crate::common::require_git();
        let temp = TempDir::new().expect("failed to create temp dir");
        let repo_root = PathBuf::from(env!("REPO_ROOT"));
        let hooks_src = repo_root.join(".githooks");
        let hooks_dest = temp.path().join(".githooks");

        copy_dir_all(&hooks_src, &hooks_dest);

        let status = Command::new("git").current_dir(temp.path()).args(["init", "."]).status().expect("failed to run git init");
        assert!(status.success(), "git init failed");

        lotar(temp.path()).args(["git", "hooks", "install"]).assert().success().stdout(predicate::str::contains("core.hooksPath"));

        let output =
            Command::new("git").current_dir(temp.path()).args(["config", "--local", "--get", "core.hooksPath"]).output().expect("failed to read git config");
        assert!(output.status.success(), "git config --get failed");
        let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
        assert_eq!(value, ".githooks");

        // Second run should be a no-op and still succeed.
        lotar(temp.path()).args(["git", "hooks", "install"]).assert().success().stdout(predicate::str::contains("already configured"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let script_path = temp.path().join(".githooks").join("pre-commit");
            let metadata = fs::metadata(&script_path).expect("missing pre-commit script");
            assert_ne!(metadata.permissions().mode() & 0o111, 0, "script should be executable");
        }
    }

    /// `lotar` in `root` with `home` in it as HOME: git reads its `.gitconfig`,
    /// not the developer's. `GIT_CONFIG_GLOBAL` wouldn't reach the git that
    /// lotar starts.
    fn lotar(root: &Path) -> assert_cmd::Command {
        let mut cmd = silent_in(root);
        cmd.env("HOME", root.join("home")).env_remove("XDG_CONFIG_HOME");
        cmd
    }

    /// Set `core.hooksPath` in the global config [`lotar`] sees.
    fn set_global_hooks_path(root: &Path, value: &str) -> String {
        let config = format!("[core]\n\thooksPath = {value}\n");
        fs::create_dir_all(root.join("home")).expect("create home");
        fs::write(root.join("home/.gitconfig"), &config).expect("write .gitconfig");
        config
    }

    fn json_of(output: std::process::Output) -> serde_json::Value {
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).expect("JSON")
    }

    /// A repository with one `.githooks/pre-commit` that isn't executable.
    fn repo() -> TempDir {
        crate::common::require_git();
        let temp = TempDir::new().expect("temp dir");
        git(temp.path(), &["init", "-q"]);
        fs::create_dir_all(temp.path().join(".githooks")).expect("create .githooks");
        write_hook(&temp.path().join(".githooks/pre-commit"));
        temp
    }

    fn write_hook(path: &Path) {
        fs::write(path, "#!/bin/sh\nexit 0\n").expect("write hook");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).expect("chmod hook");
        }
    }

    /// The git config file and the permissions of the hook script.
    fn state(root: &Path) -> (String, fs::Permissions) {
        let config = fs::read_to_string(root.join(".git/config")).expect("read git config");
        let permissions = fs::metadata(root.join(".githooks/pre-commit")).expect("hook metadata").permissions();
        (config, permissions)
    }

    /// Run `git hooks install --dry-run` with `extra` and check that it changed nothing.
    fn dry_run(root: &Path, extra: &[&str]) -> std::process::Output {
        let before = state(root);
        let out = lotar(root).output_of(&[&["git", "hooks", "install", "--dry-run"], extra].concat());
        assert_eq!(state(root), before, "a dry run changed the repository");
        out
    }

    fn dry_run_ok(root: &Path, extra: &[&str]) -> String {
        let out = dry_run(root, extra);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).expect("UTF-8 stdout")
    }

    /// The dry run fails exactly as the real run does, in text and JSON.
    fn assert_dry_run_refuses_like_the_real_run(root: &Path, expected: &str) {
        for format in [&[][..], &["--format", "json"]] {
            let dry = dry_run(root, format);
            let real = lotar(root).output_of(&[&["git", "hooks", "install"], format].concat());
            assert_eq!(real.status.code(), Some(1), "{real:?}");
            assert_eq!(dry, real);
            let text = format!("{}{}", String::from_utf8_lossy(&dry.stdout), String::from_utf8_lossy(&dry.stderr));
            assert!(text.contains(expected), "{text}");
        }
    }

    #[test]
    fn dry_run_previews_a_change_that_would_succeed() {
        let temp = repo();
        let text = dry_run_ok(temp.path(), &[]);
        assert!(text.contains("Would set git core.hooksPath to '.githooks' (1 hook script detected)."), "{text}");
    }

    #[test]
    fn dry_run_with_another_hooks_path_needs_force() {
        let temp = repo();
        let root = temp.path();
        git(root, &["config", "core.hooksPath", "other"]);
        assert_dry_run_refuses_like_the_real_run(root, "core.hooksPath is currently set to 'other'");

        // Git ignores .git/hooks already, so its hooks aren't lost now.
        write_hook(&root.join(".git/hooks/pre-push"));
        let text = dry_run_ok(root, &["--force"]);
        assert!(text.contains("Would set") && text.contains("replacing 'other'"), "{text}");
        assert!(!text.contains("pre-push"), "{text}");
        let json: serde_json::Value = serde_json::from_str(&dry_run_ok(root, &["--force", "--format", "json"])).expect("JSON");
        assert_eq!(json["state"], "dry_run");
        assert_eq!(json["previous"], "other");
        assert_eq!(json["disabled_hooks"], serde_json::json!([]));
    }

    #[test]
    fn dry_run_with_active_default_hooks_needs_force() {
        let temp = repo();
        let root = temp.path();
        write_hook(&root.join(".git/hooks/pre-push"));
        write_hook(&root.join(".git/hooks/commit-msg"));
        assert_dry_run_refuses_like_the_real_run(root, "commit-msg, pre-push");

        let text = dry_run_ok(root, &["--force"]);
        assert!(text.contains("Would set"), "{text}");
        assert!(text.contains("These hooks in .git/hooks would stop running: commit-msg, pre-push."), "{text}");
        let json: serde_json::Value = serde_json::from_str(&dry_run_ok(root, &["--force", "--format", "json"])).expect("JSON");
        assert_eq!(json["state"], "dry_run");
        assert_eq!(json["previous"], serde_json::Value::Null);
        assert_eq!(json["disabled_hooks"], serde_json::json!(["commit-msg", "pre-push"]));
    }

    #[test]
    fn dry_run_says_when_the_hooks_are_configured_already() {
        let temp = repo();
        let root = temp.path();
        git(root, &["config", "core.hooksPath", ".githooks"]);
        for extra in [&[][..], &["--force"]] {
            let text = dry_run_ok(root, extra);
            assert!(text.contains("already configured for '.githooks'"), "{text}");
            assert!(!text.contains("Would set") && !text.contains("ensured executable"), "{text}");
        }
        let json: serde_json::Value = serde_json::from_str(&dry_run_ok(root, &["--format", "json"])).expect("JSON");
        assert_eq!(json["state"], "unchanged");
    }
    #[test]
    fn a_global_hooks_path_needs_force_and_stays_as_it_is() {
        let temp = repo();
        let root = temp.path();
        let global = set_global_hooks_path(root, "/company/hooks");
        assert_dry_run_refuses_like_the_real_run(root, "core.hooksPath is currently set to '/company/hooks' in the global git config (");
        assert!(!state(root).0.contains("hooksPath"), "a refused install wrote the config");

        let text = dry_run_ok(root, &["--force"]);
        assert!(text.contains("replacing '/company/hooks'"), "{text}");

        let json = json_of(lotar(root).output_of(&["git", "hooks", "install", "--force", "--format", "json"]));
        assert_eq!(json["state"], "updated");
        assert_eq!(json["previous"], "/company/hooks");
        assert_eq!(git(root, &["config", "--local", "--get", "core.hooksPath"]).trim(), ".githooks");
        assert_eq!(fs::read_to_string(root.join("home/.gitconfig")).expect("read .gitconfig"), global);

        // The local value wins over the global one from now on.
        let json = json_of(lotar(root).output_of(&["git", "hooks", "install", "--format", "json"]));
        assert_eq!(json["state"], "unchanged");
    }

    #[test]
    fn an_empty_hooks_path_needs_force() {
        let temp = repo();
        set_global_hooks_path(temp.path(), "");
        assert_dry_run_refuses_like_the_real_run(temp.path(), "core.hooksPath is currently set to ''");
    }

    #[test]
    fn a_worktree_hooks_path_is_refused_also_with_force() {
        let temp = repo();
        let root = temp.path();
        git(root, &["config", "core.hooksPath", ".githooks"]);
        git(root, &["config", "extensions.worktreeConfig", "true"]);
        git(root, &["config", "--worktree", "core.hooksPath", "other"]);
        assert_dry_run_refuses_like_the_real_run(root, "core.hooksPath is currently set to 'other' in the worktree git config (");

        let dry = dry_run(root, &["--force"]);
        let real = lotar(root).output_of(&["git", "hooks", "install", "--force"]);
        assert_eq!(real.status.code(), Some(1), "{real:?}");
        assert_eq!(dry, real);
        let text = String::from_utf8_lossy(&real.stderr);
        assert!(text.contains("git config --worktree --unset-all core.hooksPath"), "{text}");

        // The command the error names clears the way.
        git(root, &["config", "--worktree", "--unset-all", "core.hooksPath"]);
        let json = json_of(lotar(root).output_of(&["git", "hooks", "install", "--format", "json"]));
        assert_eq!(json["state"], "unchanged");
    }

    #[test]
    fn a_value_from_an_included_file_that_still_wins_is_an_error() {
        let temp = repo();
        let root = temp.path();
        fs::write(root.join(".git/shared"), "[core]\n\thooksPath = other\n").expect("write included config");
        git(root, &["config", "include.path", "shared"]);
        let out = lotar(root).output_of(&["git", "hooks", "install", "--force"]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(text.contains("git still uses another value") && text.contains("'other'"), "{text}");
    }

    /// The hooks count as configured: nothing but the script's permissions changes.
    fn assert_configured_as(root: &Path, written: &str) {
        write_hook(&root.join(".githooks/pre-commit"));
        let json: serde_json::Value = serde_json::from_str(&dry_run_ok(root, &["--format", "json"])).expect("JSON");
        assert_eq!(json["state"], "unchanged", "{written}");
        assert_eq!(json["previous"], written);

        let config = state(root).0;
        let json = json_of(lotar(root).output_of(&["git", "hooks", "install", "--format", "json"]));
        assert_eq!(json["state"], "unchanged", "{written}");
        assert_eq!(json["previous"], written);
        let (config_after, permissions) = state(root);
        assert_eq!(config_after, config, "{written}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(permissions.mode() & 0o111, 0o111, "{written}");
        }
        #[cfg(not(unix))]
        let _ = permissions;
    }

    #[test]
    fn other_spellings_of_the_hooks_folder_count_as_configured() {
        let temp = repo();
        let root = temp.path();
        fs::create_dir_all(root.join("home")).expect("create home");
        let absolute = root.join(".githooks");
        for written in ["./.githooks", ".githooks/", "~/../.githooks", absolute.to_str().expect("UTF-8 path")] {
            git(root, &["config", "core.hooksPath", written]);
            assert_configured_as(root, written);
        }

        // Read from the root of the checkout, not from the current folder.
        git(root, &["config", "core.hooksPath", "./.githooks"]);
        let json = json_of(lotar(root).current_dir(root.join("home")).output_of(&["git", "hooks", "install", "--format", "json"]));
        assert_eq!(json["state"], "unchanged");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_the_hooks_folder_counts_as_configured() {
        let temp = repo();
        let root = temp.path();
        std::os::unix::fs::symlink(".githooks", root.join("hooks-link")).expect("symlink");
        git(root, &["config", "core.hooksPath", "hooks-link"]);
        assert_configured_as(root, "hooks-link");
    }

    #[test]
    fn another_spelling_in_the_global_or_worktree_config_counts_as_configured() {
        let temp = repo();
        let root = temp.path();
        let global = set_global_hooks_path(root, "./.githooks");
        assert_configured_as(root, "./.githooks");
        assert_eq!(fs::read_to_string(root.join("home/.gitconfig")).expect("read .gitconfig"), global);

        let absolute = root.join(".githooks");
        let absolute = absolute.to_str().expect("UTF-8 path");
        git(root, &["config", "extensions.worktreeConfig", "true"]);
        git(root, &["config", "--worktree", "core.hooksPath", absolute]);
        assert_configured_as(root, absolute);
        assert_eq!(git(root, &["config", "--worktree", "--get", "core.hooksPath"]).trim(), absolute);
    }

    #[test]
    fn a_linked_worktree_counts_only_its_own_hooks_folder() {
        let temp = repo();
        let root = temp.path();
        git(root, &["add", ".githooks"]);
        git(root, &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", "hooks"]);
        let linked = root.join("linked");
        git(root, &["worktree", "add", "-q", "linked"]);

        // The main checkout's folder, from the config both checkouts share.
        let main_hooks = root.join(".githooks");
        git(root, &["config", "core.hooksPath", main_hooks.to_str().expect("UTF-8 path")]);
        let out = lotar(&linked).output_of(&["git", "hooks", "install"]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("Its hooks would stop running"), "{out:?}");

        for written in ["./.githooks", linked.join(".githooks").to_str().expect("UTF-8 path")] {
            git(root, &["config", "core.hooksPath", written]);
            let json = json_of(lotar(&linked).output_of(&["git", "hooks", "install", "--format", "json"]));
            assert_eq!(json["state"], "unchanged", "{written}");
            assert_eq!(json["previous"], written);
        }
    }

    #[test]
    fn a_hooks_path_that_does_not_exist_needs_force() {
        let temp = repo();
        git(temp.path(), &["config", "core.hooksPath", "./missing/.githooks"]);
        assert_dry_run_refuses_like_the_real_run(temp.path(), "core.hooksPath is currently set to './missing/.githooks'");
    }
}
