use crate::common::git::{git, init_repo};
use serde_json::Value;

/// Tests that need a real Git repository (see `common::require_git`).
/// The `git_required` module path is what the gitless nextest profile
/// excludes when the runtime Git capability probe fails (DEV-79).
mod git_required {
    use super::*;

    #[test]
    fn audit_list_last_change_per_task_smoke() {
        crate::common::require_git();
        let temp = crate::common::temp_dir();
        let root = temp.path();
        init_repo(&temp);

        std::fs::create_dir_all(root.join(".tasks/ABC")).unwrap();
        std::fs::write(root.join(".tasks/ABC/1.yml"), "title: A\n").unwrap();
        git(root, &["add", ".tasks/ABC/1.yml"]);
        git(root, &["commit", "-m", "add 1"]);

        std::fs::write(root.join(".tasks/ABC/2.yml"), "title: B\n").unwrap();
        git(root, &["add", ".tasks/ABC/2.yml"]);
        git(root, &["commit", "-m", "add 2"]);

        // `stats changed` lists the last change per task from git history
        // (`stats stale` uses each task's modified time since DEV-3).
        let out =
            crate::common::lotar_cmd().unwrap().current_dir(root).args(["--format", "json", "stats", "changed", "--global", "--limit", "10"]).output().unwrap();
        assert!(out.status.success());
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["status"], "ok");
        let items = v["items"].as_array().unwrap();
        let ids: Vec<String> = items.iter().map(|i| i["id"].as_str().unwrap().to_string()).collect();
        assert!(ids.contains(&"ABC-1".to_string()));
        assert!(ids.contains(&"ABC-2".to_string()));
    }
}
