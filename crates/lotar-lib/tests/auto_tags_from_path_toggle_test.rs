use tempfile::TempDir;

use crate::common;
use common::env_mutex::EnvVarGuard;

fn write_global(tasks_dir: &std::path::Path, extra: &str) {
    let base = r#"default.project: TEST
issue.states: [Todo, InProgress, Done]
issue.types: [Feature, Bug, Chore]
issue.priorities: [Low, Medium, High]
issue.tags: [api, web]
"#;
    let mut content = String::from(base);
    if !extra.is_empty() {
        content.push_str(extra);
        if !extra.ends_with('\n') {
            content.push('\n');
        }
    }
    std::fs::write(tasks_dir.join("config.yml"), content).unwrap();
}

#[test]
fn disables_path_tag_when_flag_off() {
    let temp = TempDir::new().unwrap();
    let repo_root = temp.path();
    let tasks_dir = repo_root.join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();

    // Create monorepo-like path
    let pkg_api = repo_root.join("packages").join("api");
    std::fs::create_dir_all(&pkg_api).unwrap();

    write_global(&tasks_dir, "auto.tags_from_path: false\n");

    let _silent = EnvVarGuard::set("LOTAR_TEST_SILENT", "1");
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    // Dry-run JSON to inspect derived tags
    let assert = crate::common::lotar_cmd()
        .unwrap()
        .current_dir(&pkg_api)
        .args(["add", "No path tag", "--project=TEST", "--dry-run", "--format=json"])
        .assert()
        .success();

    let output = String::from_utf8_lossy(&assert.get_output().stdout);
    // Should have no tags when feature disabled (field may be omitted in JSON preview)
    assert!(!output.contains("\"tags\":"), "Expected no derived tags field, got: {output}");

    // restored by guards
}

#[test]
fn enables_path_tag_when_flag_on() {
    let temp = TempDir::new().unwrap();
    let repo_root = temp.path();
    let tasks_dir = repo_root.join(".tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let pkg_api = repo_root.join("packages").join("api");
    std::fs::create_dir_all(&pkg_api).unwrap();

    write_global(&tasks_dir, "auto.tags_from_path: true\n");

    let _silent = EnvVarGuard::set("LOTAR_TEST_SILENT", "1");
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());

    let assert = crate::common::lotar_cmd()
        .unwrap()
        .current_dir(&pkg_api)
        .args(["add", "With path tag", "--project=TEST", "--dry-run", "--format=json"])
        .assert()
        .success();

    let output = String::from_utf8_lossy(&assert.get_output().stdout);
    // When flag on and tag is allowed (api), it should appear
    assert!(output.contains("\"tags\":[\"api\"]"), "Expected derived tag 'api', got: {output}");

    // restored by guards
}

/// Run `lotar add` in `<repo>/apps/web` with `issue.tags: [a]` and `extra` config.
fn add_in_apps_web(extra: &str, args: &[&str]) -> assert_cmd::assert::Assert {
    let temp = TempDir::new().unwrap();
    let tasks_dir = temp.path().join(".tasks");
    let web = temp.path().join("apps").join("web");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(tasks_dir.join("config.yml"), format!("default.project: TEST\nissue.tags: [a]\n{extra}")).unwrap();
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    crate::common::lotar_cmd().unwrap().current_dir(&web).args(["--format=json", "add", "from web"]).args(args).assert()
}

/// DEV-1679: nobody typed the guessed tag, so it can't fail the command.
#[test]
fn a_path_tag_that_is_not_allowed_is_skipped() {
    let assert = add_in_apps_web("", &[]).success();
    let output = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(!output.contains("web\"]"), "{output}");

    let assert = add_in_apps_web("default.tags: [a]\n", &["--dry-run"]).success();
    let output = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(output.contains("\"tags\":[\"a\"]"), "the default tags stay: {output}");
}

#[test]
fn a_typed_or_default_tag_that_is_not_allowed_is_an_error() {
    for (extra, args) in [("", &["--tag", "web"][..]), ("default.tags: [web]\n", &[])] {
        let assert = add_in_apps_web(extra, args).failure();
        let output = assert.get_output();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(text.contains("web") && text.contains("not allowed"), "{extra:?} {args:?}: {text}");
    }
}

/// The `tags` of a ticket added in `cwd`, with any tag allowed.
fn tags_added_in(cwd: &std::path::Path, tasks_dir: &std::path::Path) -> serde_json::Value {
    common::write_minimal_config(tasks_dir, "TEST", "");
    std::fs::create_dir_all(cwd).unwrap();
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &tasks_dir.to_string_lossy());
    let assert = common::lotar_cmd().unwrap().current_dir(cwd).args(["--format=json", "add", "from a folder", "--dry-run"]).assert().success();
    let output: serde_json::Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert_eq!(output["project"], "TEST", "{output}");
    output["tags"].clone()
}

/// DEV-2423: the folders above the repository say nothing about the ticket.
#[test]
fn folders_above_the_repository_give_no_tag() {
    for git in [true, false] {
        let temp = TempDir::new().unwrap();
        let repo = temp.path().join("apps/myrepo");
        std::fs::create_dir_all(if git { repo.join(".git") } else { repo.clone() }).unwrap();
        for cwd in [repo.clone(), repo.join("src")] {
            assert_eq!(tags_added_in(&cwd, &repo.join(".tasks")), serde_json::Value::Null, "git: {git}, in {}", cwd.display());
        }
    }
}

#[test]
fn a_folder_in_the_repository_wins_over_those_above_it() {
    for git in [true, false] {
        let temp = TempDir::new().unwrap();
        let repo = temp.path().join("packages/mono");
        std::fs::create_dir_all(if git { repo.join(".git") } else { repo.clone() }).unwrap();
        for (folder, tag) in [("services/billing", "billing"), ("packages/api/src", "api")] {
            assert_eq!(tags_added_in(&repo.join(folder), &repo.join(".tasks")), serde_json::json!([tag]), "git: {git}, in {folder}");
        }
    }
}

#[test]
fn a_tasks_folder_outside_the_current_folders_parents_gives_no_tag() {
    let temp = TempDir::new().unwrap();
    assert_eq!(tags_added_in(&temp.path().join("code/packages/api"), &temp.path().join("tickets/.tasks")), serde_json::Value::Null);
}

#[cfg(unix)]
#[test]
fn a_symlinked_path_to_the_repository_gives_the_same_tag() {
    let temp = TempDir::new().unwrap();
    let repo = temp.path().join("apps/myrepo");
    let link = temp.path().join("link");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::os::unix::fs::symlink(&repo, &link).unwrap();
    for (cwd_root, tasks_root) in [(&link, &repo), (&repo, &link), (&link, &link)] {
        assert_eq!(tags_added_in(&cwd_root.join("packages/api"), &tasks_root.join(".tasks")), serde_json::json!(["api"]));
        assert_eq!(tags_added_in(cwd_root, &tasks_root.join(".tasks")), serde_json::Value::Null);
    }
}
