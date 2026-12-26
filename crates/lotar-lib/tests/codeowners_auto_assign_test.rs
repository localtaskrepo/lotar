use tempfile::TempDir;

use crate::common;
use common::env_mutex::EnvVarGuard;

use crate::common::write_minimal_config;
use lotar::api_types::TaskCreate;
use lotar::services::task_service::TaskService;
use lotar::storage::manager::Storage;

fn init_fake_repo_with_codeowners(repo_root: &std::path::Path, codeowners: &str) {
    // minimal .git dir so find_repo_root detects
    std::fs::create_dir_all(repo_root.join(".git")).unwrap();
    std::fs::write(repo_root.join("CODEOWNERS"), codeowners).unwrap();
}

/// Tests that need a real Git repository (see `common::require_git`).
/// The `git_required` module path is what the gitless nextest profile
/// excludes when the runtime Git capability probe fails (DEV-79).
mod git_required {
    use super::*;

    #[test]
    fn codeowners_assigns_owner_on_first_status_change() {
        crate::common::require_git();
        // EnvVarGuard will restore LOTAR_TASKS_DIR automatically

        let temp = TempDir::new().unwrap();
        let repo_root = temp.path();
        let tasks_dir = repo_root.join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        init_fake_repo_with_codeowners(repo_root, "* @global\n/src/** @alice\n");

        // Enable codeowners-based assignment
        write_minimal_config(&tasks_dir, "TEST", "auto.codeowners_assign: true\n");

        let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_string_lossy().as_ref());

        // Create a task with a custom field 'path' that matches CODEOWNERS
        let mut storage = Storage::new(&tasks_dir.clone());
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Codeowners assign".to_string(),
                project: Some("TEST".to_string()),
                custom_fields: Some({
                    let mut map = lotar::types::CustomFields::new();
                    map.insert("path".to_string(), serde_yaml_ng::Value::String("src/main.rs".to_string()));
                    map
                }),
                ..TaskCreate::default()
            },
        )
        .expect("create task");

        // Move status via CLI to trigger handler with CODEOWNERS logic
        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(repo_root)
            .args(["status", &created.id, "IN_PROGRESS"]) // first change away from default
            .assert()
            .success();

        // Read back and verify assignee is CODEOWNERS owner 'alice'
        let storage = Storage::new(&tasks_dir);
        let fetched = lotar::services::task_service::TaskService::get(&storage, &created.id, None).expect("get task");
        // Path-based matching removed; default owner should be applied
        assert_eq!(fetched.assignee.as_deref(), Some("global"));

        // guard drops here
    }

    #[test]
    fn codeowners_disabled_falls_back_to_identity() {
        crate::common::require_git();
        // serialize via EnvVarGuard not needed; per-var mutex inside

        let temp = TempDir::new().unwrap();
        let repo_root = temp.path();
        let tasks_dir = repo_root.join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        init_fake_repo_with_codeowners(repo_root, "/src/** @alice\n");

        // Disable codeowners and set default.reporter so identity fallback is deterministic
        write_minimal_config(&tasks_dir, "TEST", "auto.codeowners_assign: false\ndefault.reporter: bob\n");

        let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_string_lossy().as_ref());

        let mut storage = Storage::new(&tasks_dir.clone());
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Disabled codeowners".to_string(),
                project: Some("TEST".to_string()),
                custom_fields: Some({
                    let mut map = lotar::types::CustomFields::new();
                    map.insert("path".to_string(), serde_yaml_ng::Value::String("src/lib.rs".to_string()));
                    map
                }),
                ..TaskCreate::default()
            },
        )
        .expect("create task");

        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(repo_root)
            .args(["status", &created.id, "IN_PROGRESS"]) // first change
            .assert()
            .success();

        let storage = Storage::new(&tasks_dir);
        let fetched = lotar::services::task_service::TaskService::get(&storage, &created.id, None).expect("get task");
        // Should fall back to identity (default.reporter 'bob')
        assert_eq!(fetched.assignee.as_deref(), Some("bob"));

        // guard drops here
    }

    #[test]
    fn codeowners_default_multiple_owners_picks_first() {
        crate::common::require_git();
        // use EnvVarGuard for LOTAR_TASKS_DIR

        let temp = TempDir::new().unwrap();
        let repo_root = temp.path();
        let tasks_dir = repo_root.join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        // Provide a catch-all with multiple owners; first should be chosen
        init_fake_repo_with_codeowners(repo_root, "* @alice @bob @carol\n");

        write_minimal_config(&tasks_dir, "TEST", "auto.codeowners_assign: true\n");

        let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_string_lossy().as_ref());

        let mut storage = Storage::new(&tasks_dir.clone());
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "Multi owners".to_string(),
                project: Some("TEST".to_string()),
                custom_fields: Some({
                    let mut map = lotar::types::CustomFields::new();
                    map.insert("path".to_string(), serde_yaml_ng::Value::String("src/file.rs".to_string()));
                    map
                }),
                ..TaskCreate::default()
            },
        )
        .expect("create task");

        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(repo_root)
            .args(["status", &created.id, "IN_PROGRESS"]) // first change
            .assert()
            .success();

        let storage = Storage::new(&tasks_dir);
        let fetched = lotar::services::task_service::TaskService::get(&storage, &created.id, None).expect("get task");
        // Should pick the first owner from the default owner rule
        assert_eq!(fetched.assignee.as_deref(), Some("alice"));

        // guard drops here
    }

    #[test]
    fn codeowners_no_match_and_no_default_falls_back_to_identity() {
        crate::common::require_git();
        // use EnvVarGuard for LOTAR_TASKS_DIR

        let temp = TempDir::new().unwrap();
        let repo_root = temp.path();
        let tasks_dir = repo_root.join(".tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        // Only docs rule; no default or star catch-all
        init_fake_repo_with_codeowners(repo_root, "/docs/** @docs\n");

        // Keep codeowners assign enabled; set default.reporter for deterministic fallback
        write_minimal_config(&tasks_dir, "TEST", "auto.codeowners_assign: true\ndefault.reporter: bob\n");

        let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_string_lossy().as_ref());

        let mut storage = Storage::new(&tasks_dir.clone());
        let created = TaskService::create(
            &mut storage,
            TaskCreate {
                title: "No match".to_string(),
                project: Some("TEST".to_string()),
                custom_fields: Some({
                    let mut map = lotar::types::CustomFields::new();
                    map.insert("path".to_string(), serde_yaml_ng::Value::String("src/lib.rs".to_string()));
                    map
                }),
                ..TaskCreate::default()
            },
        )
        .expect("create task");

        let mut cmd = crate::common::lotar_cmd().unwrap();
        cmd.current_dir(repo_root)
            .args(["status", &created.id, "IN_PROGRESS"]) // first change
            .assert()
            .success();

        let storage = Storage::new(&tasks_dir);
        let fetched = lotar::services::task_service::TaskService::get(&storage, &created.id, None).expect("get task");
        // With no matching rule and no default owner, should fall back to identity (bob)
        assert_eq!(fetched.assignee.as_deref(), Some("bob"));

        // guard drops here
    }

    /// The assignee and status after the first `lotar status <ID> InProgress`
    /// of an unassigned ticket; `bob` is the current user.
    fn first_status_change(codeowners: &str, extra: &str) -> (Option<String>, String) {
        crate::common::require_git();
        let temp = TempDir::new().unwrap();
        let repo_root = temp.path();
        let tasks_dir = repo_root.join(".tasks");
        init_fake_repo_with_codeowners(repo_root, codeowners);
        write_minimal_config(&tasks_dir, "TEST", &format!("default.reporter: bob\n{extra}"));
        let _guard_tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", tasks_dir.to_string_lossy().as_ref());

        let request = TaskCreate { title: "Owned".to_string(), project: Some("TEST".to_string()), ..TaskCreate::default() };
        let created = TaskService::create(&mut Storage::new(&tasks_dir), request).expect("create task");
        crate::common::lotar_cmd().unwrap().current_dir(repo_root).args(["status", &created.id, "InProgress"]).assert().success();
        let task = TaskService::get(&Storage::new(&tasks_dir), &created.id, None).expect("get task");
        (task.assignee, task.status.to_string())
    }

    /// DEV-1679: words of a comment at the end of a line are not owners.
    #[test]
    fn codeowners_comment_at_the_end_of_a_line_names_no_owner() {
        for (codeowners, assignee) in
            [("* @carol # default\n", "carol"), ("* @org/team # core\n", "bob"), ("*  # nobody yet\n", "bob"), ("* @org/team #core\n", "bob")]
        {
            assert_eq!(first_status_change(codeowners, ""), (Some(assignee.to_string()), "InProgress".to_string()), "{codeowners:?}");
        }
    }

    /// DEV-1679: nobody typed the owner, so one that can't be assigned is
    /// passed over for the next, then for the current user.
    #[test]
    fn codeowners_owner_that_is_no_valid_assignee_is_skipped() {
        let strict = "members: [bob, carol]\nstrict_members: true\nauto.populate_members: false\n";
        for (codeowners, extra, assignee) in
            [("* @bad!name\n", "", "bob"), ("* @bad!name @carol\n", "", "carol"), ("* @stranger\n", strict, "bob"), ("* @stranger @carol\n", strict, "carol")]
        {
            assert_eq!(first_status_change(codeowners, extra), (Some(assignee.to_string()), "InProgress".to_string()), "{codeowners:?} {extra:?}");
        }
    }

    /// DEV-1859: `/*` covers only the files in the repository root, so its
    /// owner is not the default one.
    #[test]
    fn codeowners_owner_of_the_root_files_is_not_the_default() {
        for (codeowners, assignee) in [("* @alice\n/* @carol\n", "alice"), ("/* @carol\n", "bob")] {
            assert_eq!(first_status_change(codeowners, ""), (Some(assignee.to_string()), "InProgress".to_string()), "{codeowners:?}");
        }
    }
}
