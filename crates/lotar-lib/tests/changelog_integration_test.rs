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
            write(&project.join("sub dir/3.yml"), "description: moved to another folder\n");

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
            let temp = repo_with_edit(
                "",
                "modified: 2024-02-02T00:00:00Z\nfix_provider: codex\nhistory:\n- at: 2024-02-02T00:00:00Z\n  actor: alice\n  changes: []\n",
            );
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

        /// DEV-1916.
        #[test]
        fn changed_acceptance_criteria_are_a_change() {
            let temp = repo_with_edit("acceptance_criteria: [A works]\n", "acceptance_criteria: [A works, B works]\n");
            let changes = json!([{"field": "acceptance_criteria", "old": ["A works"], "new": ["A works", "B works"]}]);
            assert_changes(&temp, &changes, "TEST-1  acceptance_criteria: changed");
        }

        /// A subtitle, and keys lotar doesn't know, also one JSON can't hold
        /// (DEV-1916).
        #[test]
        fn hand_written_fields_are_a_change() {
            let temp = repo_with_edit("", "subtitle: Sub\nteam_note: hi\n");
            let changes = json!([{"field": "subtitle", "old": null, "new": "Sub"}, {"field": "extra_fields", "old": {}, "new": {"team_note": "hi"}}]);
            assert_changes(&temp, &changes, r#"TEST-1  subtitle: ∅ → "Sub"; extra_fields: {} → {"team_note":"hi"}"#);

            let temp = repo_with_edit("", "team_note:\n  ? [a, b]\n  : pair\n");
            let found = items(temp.path(), None);
            assert_eq!(found[0]["changes"][0]["field"], "extra_fields", "{found:?}");
        }

        #[test]
        fn a_soft_deleted_task_shows_like_a_removed_file() {
            let changes = json!([{"field": "deleted", "old": null, "new": true}]);
            let text = "TEST-1  deleted: ∅ → true";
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
            let changes = json!([{"field": "deleted", "old": null, "new": true}, {"field": "assignee", "old": null, "new": "alice"}]);
            assert_changes(&temp, &changes, r#"TEST-1  deleted: ∅ → true; assignee: ∅ → "alice""#);
        }

        #[test]
        fn a_task_created_and_deleted_shows_both() {
            let temp = repo_with_edit("", "");
            write(&temp.path().join(".tasks/TEST/2.yml"), DELETED);
            let found = items(temp.path(), None);
            assert_eq!(found[0]["id"], "TEST-2");
            assert_eq!(found[0]["changes"], json!([{"field": "created", "old": null, "new": "One"}, {"field": "deleted", "old": null, "new": true}]));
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
            assert_eq!(json["diff"], json!({"deleted": {"old": null, "new": true}}));
            let text = stdout(temp.path(), &["task", "diff", "TEST-1", "--fields"]);
            assert!(text.contains("deleted:\n  - old: none\n  + new: true"), "{text}");
        }

        /// Tickets whose file moved: archived, or moved to another project
        /// (DEV-1785).
        mod archived_and_moved {
            use super::*;

            fn lotar(root: &Path, args: &[&str]) {
                crate::common::lotar_cmd().unwrap().current_dir(root).args(args).assert().success();
            }

            /// TEST-1 and OTH-1 committed; a move to OTH makes OTH-2.
            fn repo(body: &str) -> tempfile::TempDir {
                let temp = repo_with_edit(body, body);
                write(&temp.path().join(".tasks/OTH/1.yml"), "");
                commit(temp.path());
                temp
            }

            /// The text lines for `scope`, checked to list the same changes
            /// in JSON.
            fn lines(root: &Path, scope: &[&str], since: Option<&str>) -> Vec<String> {
                let mut args = vec!["changelog"];
                args.extend(scope);
                args.extend(since);
                let text = stdout(root, &args);
                let lines: Vec<String> = text.lines().filter(|line| !line.ends_with("No task changes.")).map(str::to_string).collect();
                args.splice(0..0, ["--format", "json"]);
                let json: Value = serde_json::from_str(&stdout(root, &args)).unwrap();
                let names = |item: &Value| -> Vec<String> {
                    item["changes"].as_array().unwrap().iter().map(|change| change["field"].as_str().unwrap().to_string()).collect()
                };
                let items = json["items"].as_array().unwrap();
                assert_eq!(items.len(), lines.len(), "{items:?}");
                for (item, line) in items.iter().zip(&lines) {
                    assert!(line.starts_with(item["id"].as_str().unwrap()), "{line}: {item}");
                    assert!(names(item).iter().all(|name| line.contains(&format!("{name}: "))), "{line}: {item}");
                }
                lines
            }

            /// The lines in the working tree, staged, and as a commit range.
            fn assert_lines(root: &Path, scope: &[&str], expected: &[&str]) {
                assert_eq!(lines(root, scope, None), expected, "working tree");
                git(root, &["add", "-A"]);
                assert_eq!(lines(root, scope, None), expected, "staged");
                git(root, &["commit", "-m", "change"]);
                assert_eq!(lines(root, scope, Some("HEAD~1")), expected, "range");
                git(root, &["reset", "--soft", "HEAD~1"]);
                git(root, &["reset"]);
            }

            const GLOBAL: &[&str] = &["--global"];

            #[test]
            fn an_archived_ticket_is_one_line_and_so_is_an_unarchived_one() {
                let temp = repo("");
                let root = temp.path();
                lotar(root, &["task", "archive", "TEST-1"]);
                assert_lines(root, GLOBAL, &["TEST-1  archived: ∅ → true"]);
                let found = items(root, None);
                assert_eq!(found[0]["file"], ".tasks/TEST/@archive/1.yml");
                assert_eq!(found[0]["changes"], json!([{"field": "archived", "old": null, "new": true}]));

                commit(root);
                lotar(root, &["task", "unarchive", "TEST-1"]);
                assert_lines(root, GLOBAL, &["TEST-1  unarchived: ∅ → true"]);
                assert_eq!(items(root, None)[0]["file"], ".tasks/TEST/1.yml");
            }

            #[test]
            fn an_archived_ticket_lists_its_other_changes() {
                let temp = repo("");
                let root = temp.path();
                lotar(root, &["status", "TEST-1", "Done"]);
                lotar(root, &["task", "archive", "TEST-1"]);
                let found = lines(root, GLOBAL, None);
                assert_eq!(found.len(), 1, "{found:?}");
                assert!(found[0].starts_with(r#"TEST-1  archived: ∅ → true; status: "Todo" → "Done""#), "{found:?}");
                assert_lines(root, GLOBAL, &[&found[0]]);
            }

            #[test]
            fn a_ticket_created_and_archived_shows_both() {
                let temp = repo("");
                let root = temp.path();
                write(&root.join(".tasks/TEST/@archive/2.yml"), "");
                assert_lines(root, GLOBAL, &[r#"TEST-2  created: ∅ → "One"; archived: ∅ → true"#]);
            }

            #[test]
            fn a_ticket_in_another_folder_lists_only_its_changes() {
                let temp = repo("");
                let root = temp.path();
                fs::remove_file(root.join(".tasks/TEST/1.yml")).unwrap();
                write(&root.join(".tasks/TEST/web/1.yml"), "");
                assert_lines(root, GLOBAL, &[]);
                write(&root.join(".tasks/TEST/web/1.yml"), "assignee: alice\n");
                assert_lines(root, GLOBAL, &[r#"TEST-1  assignee: ∅ → "alice""#]);
            }

            /// Two files with one ID are two tickets by mistake.
            #[test]
            fn a_second_file_with_the_same_id_shows_as_created() {
                let temp = repo("");
                let root = temp.path();
                write(&root.join(".tasks/TEST/1.yml"), "assignee: alice\n");
                write(&root.join(".tasks/TEST/web/1.yml"), "");
                assert_lines(root, GLOBAL, &[r#"TEST-1  assignee: ∅ → "alice""#, r#"TEST-1  created: ∅ → "One""#]);
            }

            #[test]
            fn a_moved_ticket_names_the_other_id_on_both_sides() {
                let temp = repo("description: text\ntags: [a]\n");
                let root = temp.path();
                lotar(root, &["task", "move", "TEST-1", "--to", "OTH"]);
                let (old, new) = (r#"TEST-1  moved_to: ∅ → "OTH-2""#, r#"OTH-2  moved_from: ∅ → "TEST-1""#);
                assert_lines(root, GLOBAL, &[new, old]);
                assert_lines(root, &["--project", "TEST"], &[old]);
                assert_lines(root, &["--project", "OTH"], &[new]);
            }

            #[test]
            fn a_moved_ticket_lists_its_other_changes_on_the_new_id() {
                let temp = repo("");
                let root = temp.path();
                write(&root.join(".tasks/TEST/1.yml"), "assignee: alice\n");
                lotar(root, &["task", "move", "TEST-1", "--to", "OTH"]);
                assert_lines(root, &["--project", "OTH"], &[r#"OTH-2  moved_from: ∅ → "TEST-1"; assignee: ∅ → "alice""#]);
                lotar(root, &["task", "archive", "OTH-2"]);
                assert_lines(
                    root,
                    GLOBAL,
                    &[r#"OTH-2  moved_from: ∅ → "TEST-1"; archived: ∅ → true; assignee: ∅ → "alice""#, r#"TEST-1  moved_to: ∅ → "OTH-2""#],
                );
            }

            #[test]
            fn a_ticket_moved_twice_came_from_its_first_id() {
                let temp = repo("");
                let root = temp.path();
                write(&root.join(".tasks/WEB/1.yml"), "");
                commit(root);
                lotar(root, &["task", "move", "TEST-1", "--to", "OTH"]);
                lotar(root, &["task", "move", "OTH-2", "--to", "WEB"]);
                assert_lines(root, GLOBAL, &[r#"OTH-2  moved_to: ∅ → "WEB-2""#, r#"TEST-1  moved_to: ∅ → "OTH-2""#, r#"WEB-2  moved_from: ∅ → "TEST-1""#]);
            }

            #[test]
            fn a_ticket_moved_back_shows_like_any_move() {
                let temp = repo("");
                let root = temp.path();
                lotar(root, &["task", "move", "TEST-1", "--to", "OTH"]);
                commit(root);
                lotar(root, &["task", "move", "OTH-2", "--to", "TEST"]);
                assert_lines(root, GLOBAL, &[r#"OTH-2  moved_to: ∅ → "TEST-1""#, r#"TEST-1  moved_from: ∅ → "OTH-2""#]);
            }

            /// The ticket is new: its current ID says so.
            #[test]
            fn a_ticket_created_and_moved_shows_as_created() {
                let temp = repo("");
                let root = temp.path();
                write(&root.join(".tasks/TEST/2.yml"), "");
                lotar(root, &["task", "move", "TEST-2", "--to", "OTH"]);
                assert_lines(root, GLOBAL, &[r#"OTH-2  created: ∅ → "One"; moved_from: ∅ → "TEST-2""#, r#"TEST-2  moved_to: ∅ → "OTH-2""#]);
            }

            /// Only the old project's side was committed.
            #[test]
            fn a_half_committed_move_does_not_look_created() {
                let temp = repo("");
                let root = temp.path();
                lotar(root, &["task", "move", "TEST-1", "--to", "OTH"]);
                git(root, &["add", ".tasks/TEST"]);
                git(root, &["commit", "-m", "old side"]);
                assert_eq!(lines(root, GLOBAL, None), [r#"OTH-2  moved_from: ∅ → "TEST-1""#]);
            }

            /// `lotar task diff <id> --fields` for the newest commit, checked
            /// to be the ticket's changelog entry (DEV-2159).
            fn assert_diff(root: &Path, id: &str, expected: &Value) {
                let json: Value = serde_json::from_str(&stdout(root, &["--format", "json", "task", "diff", id, "--fields", "--commit", "HEAD"])).unwrap();
                assert_eq!(&json["diff"], expected);
                let listed = items(root, Some("HEAD~1"));
                let entry = listed.iter().find(|item| item["id"] == id).expect("a changelog entry");
                let changes: serde_json::Map<String, Value> = entry["changes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|change| (change["field"].as_str().unwrap().to_string(), json!({"old": change["old"], "new": change["new"]})))
                    .collect();
                assert_eq!(&Value::Object(changes), expected, "changelog");
            }

            #[test]
            fn task_diff_fields_shows_archiving_and_its_undoing() {
                let temp = repo("");
                let root = temp.path();
                lotar(root, &["task", "archive", "TEST-1"]);
                commit(root);
                assert_diff(root, "TEST-1", &json!({"archived": {"old": null, "new": true}}));
                let text = stdout(root, &["task", "diff", "TEST-1", "--fields"]);
                assert!(text.contains("archived:\n  - old: none\n  + new: true"), "{text}");

                lotar(root, &["task", "unarchive", "TEST-1"]);
                write(&root.join(".tasks/TEST/1.yml"), "assignee: alice\n");
                commit(root);
                assert_diff(root, "TEST-1", &json!({"unarchived": {"old": null, "new": true}, "assignee": {"old": null, "new": "alice"}}));
            }

            #[test]
            fn task_diff_fields_shows_a_move() {
                let temp = repo("description: text\n");
                let root = temp.path();
                lotar(root, &["task", "move", "TEST-1", "--to", "OTH"]);
                commit(root);
                assert_diff(root, "OTH-2", &json!({"moved_from": {"old": null, "new": "TEST-1"}}));
                let text = stdout(root, &["task", "diff", "OTH-2", "--fields"]);
                assert!(text.contains("moved_from:\n  - old: none\n  + new: TEST-1"), "{text}");
            }

            #[test]
            fn task_diff_fields_shows_a_move_with_other_changes() {
                let temp = repo("");
                let root = temp.path();
                write(&root.join(".tasks/WEB/1.yml"), "");
                write(&root.join(".tasks/TEST/1.yml"), "assignee: alice\n");
                lotar(root, &["task", "move", "TEST-1", "--to", "OTH"]);
                lotar(root, &["task", "move", "OTH-2", "--to", "WEB"]);
                lotar(root, &["task", "archive", "WEB-2"]);
                git(root, &["add", "-A"]);
                git(root, &["commit", "-m", "change"]);
                let set = |new: Value| json!({"old": null, "new": new});
                assert_diff(root, "WEB-2", &json!({"moved_from": set(json!("TEST-1")), "archived": set(json!(true)), "assignee": set(json!("alice"))}));
            }

            /// The move and the edit before the archiving are other commits.
            #[test]
            fn task_diff_fields_shows_only_the_archiving_of_a_moved_ticket() {
                let temp = repo("");
                let root = temp.path();
                lotar(root, &["task", "move", "TEST-1", "--to", "OTH"]);
                commit(root);
                write(&root.join(".tasks/OTH/2.yml"), "assignee: alice\nmoved_from: [TEST-1]\n");
                commit(root);
                lotar(root, &["task", "archive", "OTH-2"]);
                commit(root);
                assert_diff(root, "OTH-2", &json!({"archived": {"old": null, "new": true}}));
            }

            /// The commit before the move back has a redirect under the
            /// ticket's ID of today.
            #[test]
            fn task_diff_fields_shows_a_move_back() {
                let temp = repo("");
                let root = temp.path();
                lotar(root, &["task", "move", "TEST-1", "--to", "OTH"]);
                commit(root);
                lotar(root, &["task", "move", "OTH-2", "--to", "TEST"]);
                commit(root);
                assert_diff(root, "TEST-1", &json!({"moved_from": {"old": null, "new": "OTH-2"}}));
                let away = stdout(root, &["--format", "json", "task", "diff", "TEST-1", "--fields", "--commit", "HEAD~1"]);
                let away: Value = serde_json::from_str(&away).unwrap();
                assert_eq!(away["diff"], json!({"moved_from": {"old": null, "new": "TEST-1"}}));
            }

            /// The old project's side of the move was committed first.
            #[test]
            fn task_diff_fields_shows_a_move_in_two_commits() {
                let temp = repo("");
                let root = temp.path();
                lotar(root, &["task", "move", "TEST-1", "--to", "OTH"]);
                git(root, &["add", ".tasks/TEST"]);
                git(root, &["commit", "-m", "old side"]);
                commit(root);
                assert_diff(root, "OTH-2", &json!({"moved_from": {"old": null, "new": "TEST-1"}}));
                let old_side = stdout(root, &["--format", "json", "task", "diff", "OTH-2", "--fields", "--commit", "HEAD~1"]);
                let old_side: Value = serde_json::from_str(&old_side).unwrap();
                assert_eq!(old_side["diff"], json!({"moved_to": {"old": null, "new": "OTH-2"}}));
            }

            #[test]
            fn task_diff_fields_leaves_out_another_folder() {
                let temp = repo("");
                let root = temp.path();
                fs::create_dir_all(root.join(".tasks/TEST/web")).unwrap();
                fs::rename(root.join(".tasks/TEST/1.yml"), root.join(".tasks/TEST/web/1.yml")).unwrap();
                commit(root);
                let text = stdout(root, &["task", "diff", "TEST-1", "--fields"]);
                assert!(text.contains("No field-level changes"), "{text}");
            }

            /// A ticket file that is there but can't be read, such as one with
            /// merge conflict markers, is neither deleted nor new (DEV-2032).
            mod unreadable {
                use super::*;

                const CONFLICT: &str = "<<<<<<< HEAD\nassignee: alice\n=======\nassignee: bob\n>>>>>>> other\n";
                const NOW: &str = "TEST-1  unreadable: ∅ → true";
                const BEFORE: &str = "TEST-1  unreadable: true → ∅";

                #[test]
                fn a_file_with_conflict_markers_is_listed_as_unreadable_now() {
                    let temp = repo("");
                    let root = temp.path();
                    write(&root.join(".tasks/TEST/1.yml"), CONFLICT);
                    assert_lines(root, GLOBAL, &[NOW]);
                    let found = items(root, None);
                    assert_eq!(
                        found,
                        [json!({
                            "id": "TEST-1",
                            "project": "TEST",
                            "file": ".tasks/TEST/1.yml",
                            "changes": [{"field": "unreadable", "old": null, "new": true}],
                        })]
                    );
                }

                #[test]
                fn a_repaired_file_was_unreadable_before() {
                    let temp = repo(CONFLICT);
                    let root = temp.path();
                    write(&root.join(".tasks/TEST/1.yml"), "assignee: alice\n");
                    assert_lines(root, GLOBAL, &[BEFORE]);
                    assert_eq!(items(root, None)[0]["changes"], json!([{"field": "unreadable", "old": true, "new": null}]));
                    // Whether it was deleted before is not known.
                    write(&root.join(".tasks/TEST/1.yml"), DELETED);
                    assert_lines(root, GLOBAL, &[BEFORE]);
                }

                #[test]
                fn a_file_unreadable_on_both_sides_is_listed() {
                    let temp = repo(CONFLICT);
                    let root = temp.path();
                    write(&root.join(".tasks/TEST/1.yml"), &CONFLICT.replace("bob", "carol"));
                    assert_lines(root, GLOBAL, &["TEST-1  unreadable: true → true"]);
                }

                #[test]
                fn a_new_unreadable_file_is_listed() {
                    let temp = repo("");
                    let root = temp.path();
                    write(&root.join(".tasks/TEST/2.yml"), CONFLICT);
                    assert_lines(root, GLOBAL, &["TEST-2  unreadable: ∅ → true"]);
                }

                #[test]
                fn a_file_that_is_not_text_is_listed() {
                    let temp = repo("");
                    let root = temp.path();
                    fs::write(root.join(".tasks/TEST/1.yml"), [0xff, 0xfe, 0x00]).unwrap();
                    assert_lines(root, GLOBAL, &[NOW]);
                }

                #[test]
                fn a_removed_unreadable_file_is_deleted() {
                    let temp = repo(CONFLICT);
                    let root = temp.path();
                    fs::remove_file(root.join(".tasks/TEST/1.yml")).unwrap();
                    assert_lines(root, GLOBAL, &["TEST-1  deleted: ∅ → true; unreadable: true → ∅"]);
                }

                #[test]
                fn an_archived_unreadable_file_is_one_line() {
                    let temp = repo("");
                    let root = temp.path();
                    fs::remove_file(root.join(".tasks/TEST/1.yml")).unwrap();
                    write(&root.join(".tasks/TEST/@archive/1.yml"), CONFLICT);
                    assert_lines(root, GLOBAL, &["TEST-1  archived: ∅ → true; unreadable: ∅ → true"]);

                    commit(root);
                    fs::remove_file(root.join(".tasks/TEST/@archive/1.yml")).unwrap();
                    write(&root.join(".tasks/TEST/1.yml"), "");
                    assert_lines(root, GLOBAL, &["TEST-1  unarchived: ∅ → true; unreadable: true → ∅"]);
                }

                /// The new ID is compared with the old one's unreadable file.
                #[test]
                fn a_ticket_repaired_and_moved_does_not_look_created() {
                    let temp = repo(CONFLICT);
                    let root = temp.path();
                    write(&root.join(".tasks/TEST/1.yml"), "");
                    lotar(root, &["task", "move", "TEST-1", "--to", "OTH"]);
                    assert_lines(
                        root,
                        GLOBAL,
                        &[r#"OTH-2  moved_from: ∅ → "TEST-1"; unreadable: true → ∅"#, r#"TEST-1  moved_to: ∅ → "OTH-2"; unreadable: true → ∅"#],
                    );
                }
            }
        }
    }
}
