use std::fs;
use std::path::Path;

use crate::common::git::{git, init_repo};

fn write_task(dir: &Path, proj: &str, id: &str, title: &str) {
    let tasks = dir.join(".tasks").join(proj);
    fs::create_dir_all(&tasks).unwrap();
    let path = tasks.join(format!("{id}.yml"));
    let content = format!("title: {title}\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2024-01-01T00:00:00Z\nmodified: 2024-01-01T00:00:00Z\n");
    fs::write(path, content).unwrap();
}

/// The outside-git contract needs no repository at all: the changelog
/// command must succeed (not crash) in a plain directory. Pure case - kept
/// OUTSIDE `git_required` so Git-denied environments still cover it.
mod smoke {
    #[test]
    fn changelog_outside_git_no_crash() {
        let temp = crate::common::temp_dir();
        // No git repo here; command should not crash
        crate::common::lotar_cmd().unwrap().current_dir(temp.path()).args(["changelog"]).assert().success();
    }
}

/// Tests that need a real Git repository (see `common::require_git`).
/// The `git_required` module path is what the gitless nextest profile
/// excludes when the runtime Git capability probe fails (DEV-79).
mod git_required {
    use super::*;

    mod range {
        use super::*;

        #[test]
        fn changelog_with_ref_range_runs() {
            crate::common::require_git();
            let temp = crate::common::temp_dir();
            let root = temp.path();

            init_repo(root);

            // initial commit
            write_task(root, "TEST", "1", "first");
            git(root, &["add", "."]);
            git(root, &["commit", "-m", "init"]);

            // second change
            write_task(root, "TEST", "1", "second");
            git(root, &["add", "."]);
            git(root, &["commit", "-m", "second"]);

            // run changelog for HEAD~1..HEAD (implicitly via since ref)
            crate::common::lotar_cmd().unwrap().current_dir(root).args(["changelog", "HEAD~1", "--global"]).assert().success();
        }
    }

    mod range_json {
        use super::*;

        #[test]
        fn changelog_range_mode_json() {
            crate::common::require_git();
            let temp = crate::common::temp_dir();
            let root = temp.path();

            init_repo(root);

            write_task(root, "PRJ", "1", "v1");
            git(root, &["add", "."]);
            git(root, &["commit", "-m", "init"]);

            write_task(root, "PRJ", "1", "v2");
            git(root, &["add", "."]);
            git(root, &["commit", "-m", "second"]);

            let out = crate::common::lotar_cmd()
                .unwrap()
                .current_dir(root)
                .args(["--format", "json", "changelog", "HEAD~1", "--global"])
                .assert()
                .success()
                .get_output()
                .stdout
                .clone();

            let text = String::from_utf8_lossy(&out);
            let json: serde_json::Value = serde_json::from_str(&text).expect("valid json");
            assert_eq!(json["status"], "ok");
            assert_eq!(json["action"], "changelog");
            assert_eq!(json["mode"], "range");
            let items = json["items"].as_array().unwrap();
            assert!(items.iter().any(|it| it["id"] == "PRJ-1"));
        }
    }

    mod working_tree {
        use super::*;

        #[test]
        fn changelog_working_tree_modified_json() {
            crate::common::require_git();
            let temp = crate::common::temp_dir();
            let root = temp.path();
            init_repo(root);

            // commit initial task
            write_task(root, "TEST", "1", "first");
            git(root, &["add", "."]);
            git(root, &["commit", "-m", "init"]);

            // modify working tree (not committed)
            write_task(root, "TEST", "1", "changed");

            // run changelog default (working)
            let output = crate::common::lotar_cmd()
                .unwrap()
                .current_dir(root)
                .args(["--format", "json", "changelog", "--global"])
                .assert()
                .success()
                .get_output()
                .stdout
                .clone();
            let text = String::from_utf8_lossy(&output);
            let json: serde_json::Value = serde_json::from_str(&text).expect("valid json");
            assert_eq!(json["status"], "ok");
            assert_eq!(json["action"], "changelog");
            assert_eq!(json["mode"], "working");

            // find TEST-1
            let items = json["items"].as_array().unwrap();
            let found = items.iter().find(|it| it["id"] == "TEST-1").expect("TEST-1 present");
            let changes = found["changes"].as_array().unwrap();
            // expect a title change old:first -> new:changed
            assert!(changes.iter().any(|c| c["field"] == "title" && c["old"] == "first" && c["new"] == "changed"));
        }

        #[test]
        fn changelog_working_tree_created_and_deleted() {
            crate::common::require_git();
            let temp = crate::common::temp_dir();
            let root = temp.path();
            init_repo(root);

            // commit initial task 1
            write_task(root, "TEST", "1", "first");
            git(root, &["add", "."]);
            git(root, &["commit", "-m", "init"]);

            // create new task 2 (uncommitted) and delete 1 from working tree
            write_task(root, "TEST", "2", "new");
            let path1 = root.join(".tasks/TEST/1.yml");
            fs::remove_file(&path1).unwrap();

            let output = crate::common::lotar_cmd()
                .unwrap()
                .current_dir(root)
                .args(["--format", "json", "changelog", "--global"])
                .assert()
                .success()
                .get_output()
                .stdout
                .clone();
            let text = String::from_utf8_lossy(&output);
            let json: serde_json::Value = serde_json::from_str(&text).expect("valid json");

            let items = json["items"].as_array().unwrap();

            // TEST-2 should have a "created" change
            let item2 = items.iter().find(|it| it["id"] == "TEST-2").expect("TEST-2 present");
            let changes2 = item2["changes"].as_array().unwrap();
            assert!(changes2.iter().any(|c| c["field"] == "created"));

            // TEST-1 should have a "deleted" change
            let item1 = items.iter().find(|it| it["id"] == "TEST-1").expect("TEST-1 present");
            let changes1 = item1["changes"].as_array().unwrap();
            assert!(changes1.iter().any(|c| c["field"] == "deleted"));
        }
    }

    /// Paths git quotes without `-z`, and the fields compared (DEV-1657).
    mod paths_and_fields {
        use super::*;
        use serde_json::{Value, json};

        const HEADER: &str = "title: One\nstatus: Todo\npriority: Medium\ntype: Feature\ncreated: 2024-01-01T00:00:00Z\n";

        fn write(path: &Path, body: &str) {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("{HEADER}{body}")).unwrap();
        }

        fn commit(root: &Path) {
            git(root, &["add", "-A"]);
            git(root, &["commit", "-m", "change"]);
        }

        fn stdout(dir: &Path, args: &[&str]) -> String {
            let out = crate::common::lotar_cmd().unwrap().current_dir(dir).args(args).assert().success().get_output().stdout.clone();
            String::from_utf8(out).unwrap()
        }

        fn items(dir: &Path, since: Option<&str>) -> Vec<Value> {
            let mut args = vec!["--format", "json", "changelog", "--global"];
            args.extend(since);
            let json: Value = serde_json::from_str(&stdout(dir, &args)).unwrap();
            json["items"].as_array().unwrap().clone()
        }

        /// One task edited, one created and one renamed below `folder`, seen
        /// from the working tree, then as a commit range.
        fn assert_folder_is_read(folder: &str) {
            crate::common::require_git();
            let temp = crate::common::temp_dir();
            let root = temp.path();
            init_repo(root);
            let app = root.join(folder);
            let project = app.join(".tasks/APP");
            write(&project.join("1.yml"), "");
            write(&project.join("3.yml"), "description: moves to another folder\n");
            commit(root);

            write(&project.join("1.yml"), "assignee: alice\n");
            write(&project.join("2.yml"), "tags: [new]\n");
            fs::create_dir_all(project.join("sub dir")).unwrap();
            git(root, &["mv", &format!("{folder}/.tasks/APP/3.yml"), &format!("{folder}/.tasks/APP/sub dir/3.yml")]);

            let expected = vec![
                ("APP-1".to_string(), format!("{folder}/.tasks/APP/1.yml")),
                ("APP-2".to_string(), format!("{folder}/.tasks/APP/2.yml")),
                ("APP-3".to_string(), format!("{folder}/.tasks/APP/sub dir/3.yml")),
            ];
            let files = |since| -> Vec<(String, String)> {
                let text = |item: &Value, key: &str| item[key].as_str().unwrap().to_string();
                items(&app, since).iter().map(|item| (text(item, "id"), text(item, "file"))).collect()
            };
            assert_eq!(files(None), expected, "working tree");
            commit(root);
            assert_eq!(files(Some("HEAD~1")), expected, "range");
        }

        #[test]
        fn a_folder_with_a_space_is_read() {
            assert_folder_is_read("my app");
        }

        #[test]
        fn a_folder_with_a_non_ascii_letter_is_read() {
            assert_folder_is_read("büro");
        }

        fn repo_with_edit(before: &str, after: &str) -> tempfile::TempDir {
            crate::common::require_git();
            let temp = crate::common::temp_dir();
            init_repo(temp.path());
            let task = temp.path().join(".tasks/TEST/1.yml");
            write(&task, before);
            commit(temp.path());
            write(&task, after);
            temp
        }

        const COMMENT: &str = "- date: 2024-01-02T00:00:00Z\n  text: |\n    first line\n    second line\n";

        #[test]
        fn every_field_is_compared() {
            let after = format!(
                "description: |\n  long\n  text\nrelationships:\n  depends_on: [TEST-2]\ncustom_fields:\n  severity: high\nsprints: [1]\nreleases: [2]\ncomments:\n{COMMENT}references:\n- link: https://example.com\n"
            );
            let temp = repo_with_edit("description: short\n", &after);
            let found = items(temp.path(), None);
            assert_eq!(found.len(), 1, "{found:?}");
            assert_eq!(
                found[0]["changes"],
                json!([
                    {"field": "description", "old": "short", "new": "long\ntext\n"},
                    {"field": "relationships", "old": {}, "new": {"depends_on": ["TEST-2"]}},
                    {"field": "custom_fields", "old": {}, "new": {"severity": "high"}},
                    {"field": "sprints", "old": [], "new": [1]},
                    {"field": "releases", "old": [], "new": [2]},
                    {"field": "comments", "old": [], "new": [{"date": "2024-01-02T00:00:00Z", "text": "first line\nsecond line\n"}]},
                    {"field": "references", "old": [], "new": [{"link": "https://example.com"}]},
                ])
            );
        }

        #[test]
        fn long_values_are_short_notes_in_text() {
            let long = "x".repeat(200);
            let before = format!("description: short\ncomments:\n{COMMENT}references:\n- link: https://a.example\n- link: https://b.example\n");
            let after = format!(
                "description: longer\nrelationships:\n  depends_on: [TEST-2]\ncustom_fields:\n  notes: {long}\ncomments:\n{COMMENT}{COMMENT}references:\n- link: https://a.example\n"
            );
            let temp = repo_with_edit(&before, &after);
            assert_eq!(
                stdout(temp.path(), &["changelog", "--global"]).trim(),
                r#"TEST-1  description: changed; relationships: {} → {"depends_on":["TEST-2"]}; custom_fields: changed; comments: +1; references: -1"#
            );
        }

        #[test]
        fn an_edited_comment_is_a_change() {
            let before = format!("comments:\n{COMMENT}");
            let temp = repo_with_edit(&before, &before.replace("first", "edited"));
            assert_eq!(stdout(temp.path(), &["changelog", "--global"]).trim(), "TEST-1  comments: changed");
        }

        #[test]
        fn a_file_with_only_other_changes_is_left_out() {
            let temp = repo_with_edit("", "modified: 2024-02-02T00:00:00Z\nhistory:\n- at: 2024-02-02T00:00:00Z\n  actor: alice\n  changes: []\n");
            assert_eq!(items(temp.path(), None), Vec::<Value>::new());
        }

        const DELETED: &str = "deleted_at: 2024-02-02T00:00:00Z\n";

        /// The changes and the text line of TEST-1, the same in the working
        /// tree and, once committed, for a ref (DEV-1666).
        fn assert_changes(temp: &tempfile::TempDir, changes: &Value, text: &str) {
            let root = temp.path();
            for since in [None, Some("HEAD~1")] {
                if since.is_some() {
                    commit(root);
                }
                let found = items(root, since);
                assert_eq!(found.len(), 1, "{since:?}: {found:?}");
                assert_eq!(&found[0]["changes"], changes, "{since:?}");
                let mut args = vec!["changelog", "--global"];
                args.extend(since);
                assert_eq!(stdout(root, &args).trim(), text, "{since:?}");
            }
        }

        #[test]
        fn a_soft_deleted_task_shows_like_a_removed_file() {
            let changes = json!([{"field": "deleted", "old": true, "new": null}]);
            let text = "TEST-1  deleted: true → ∅";
            let removed = repo_with_edit("", "");
            fs::remove_file(removed.path().join(".tasks/TEST/1.yml")).unwrap();
            assert_changes(&removed, &changes, text);

            let soft = repo_with_edit("", "");
            crate::common::lotar_cmd().unwrap().current_dir(soft.path()).args(["task", "delete", "TEST-1", "--yes"]).assert().success();
            assert_changes(&soft, &changes, text);
        }

        #[test]
        fn a_restored_task_shows_as_restored() {
            let temp = repo_with_edit(DELETED, DELETED);
            crate::common::lotar_cmd().unwrap().current_dir(temp.path()).args(["task", "restore", "TEST-1"]).assert().success();
            assert_changes(&temp, &json!([{"field": "restored", "old": null, "new": true}]), "TEST-1  restored: ∅ → true");
        }

        #[test]
        fn a_deletion_keeps_the_other_changes() {
            let temp = repo_with_edit("", &format!("assignee: alice\n{DELETED}"));
            let changes = json!([{"field": "deleted", "old": true, "new": null}, {"field": "assignee", "old": null, "new": "alice"}]);
            assert_changes(&temp, &changes, r#"TEST-1  deleted: true → ∅; assignee: ∅ → "alice""#);
        }

        #[test]
        fn a_task_created_and_deleted_shows_both() {
            let temp = repo_with_edit("", "");
            write(&temp.path().join(".tasks/TEST/2.yml"), DELETED);
            let found = items(temp.path(), None);
            assert_eq!(found[0]["id"], "TEST-2");
            assert_eq!(found[0]["changes"], json!([{"field": "created", "old": null, "new": "One"}, {"field": "deleted", "old": true, "new": null}]));
        }

        #[test]
        fn a_changed_deletion_time_is_left_out() {
            let temp = repo_with_edit(DELETED, "deleted_at: 2024-03-03T00:00:00Z\n");
            assert_eq!(items(temp.path(), None), Vec::<Value>::new());
        }

        #[test]
        fn task_diff_fields_shows_a_deletion() {
            let temp = repo_with_edit("", DELETED);
            commit(temp.path());
            let json: Value = serde_json::from_str(&stdout(temp.path(), &["--format", "json", "task", "diff", "TEST-1", "--fields"])).unwrap();
            assert_eq!(json["diff"], json!({"deleted": {"old": true, "new": null}}));
        }
    }
}
