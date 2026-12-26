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

        let mut cmd = crate::common::lotar_cmd().expect("binary not built");
        cmd.current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["git", "hooks", "install"])
            .assert()
            .success()
            .stdout(predicate::str::contains("core.hooksPath"));

        let output =
            Command::new("git").current_dir(temp.path()).args(["config", "--local", "--get", "core.hooksPath"]).output().expect("failed to read git config");
        assert!(output.status.success(), "git config --get failed");
        let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
        assert_eq!(value, ".githooks");

        // Second run should be a no-op and still succeed.
        let mut second = crate::common::lotar_cmd().expect("binary not built");
        second
            .current_dir(temp.path())
            .env("LOTAR_TEST_SILENT", "1")
            .args(["git", "hooks", "install"])
            .assert()
            .success()
            .stdout(predicate::str::contains("already configured"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let script_path = temp.path().join(".githooks").join("pre-commit");
            let metadata = fs::metadata(&script_path).expect("missing pre-commit script");
            assert_ne!(metadata.permissions().mode() & 0o111, 0, "script should be executable");
        }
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
        let out = silent_in(root).output_of(&[&["git", "hooks", "install", "--dry-run"], extra].concat());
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
            let real = silent_in(root).output_of(&[&["git", "hooks", "install"], format].concat());
            assert!(!real.status.success(), "{real:?}");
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
}
